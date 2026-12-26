//! One surface: an engine thread and the views it mounts on the GTK main
//! thread.
//!
//! The engine thread hands each commit to [`Sink`], which queues it and
//! wakes the main loop once, ahead of the frame clock's layout and paint
//! ([`DRAIN_PRIORITY`]); the main thread drains the queue and applies every
//! batch in order ([`Surface::drain`]).
//! Native animations, the platform's own (transitions, screen transitions,
//! scroll glides: [`Surface::add_frame_callback`]) and JS frame requests
//! run on the root view's frame clock (`add_tick_callback`) while there is
//! something to do.
//!
//! The frame clock stops while the window is not shown (minimized, hidden,
//! on a compositor that throttles it), and what an animation's end does
//! (a view detached, a screen settled and reported, `finished` sent to JS,
//! a scroll's end) must still happen on time: [`Surface::keep_deadline`]
//! keeps the next such deadline with a one-shot main-loop timer, which
//! runs a frame only if the clock ran none since it came due.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use gtk4::{self as gtk, gdk, glib, prelude::*};
use nsh_core::{EventKind, EventPayload, MountBatch, MountItem, NodeId, Points, ROOT_ID, Size};
use nsh_engine::{Engine, EngineConfig, EngineControl, Environment, MainThreadTask, MountSink};
use rustc_hash::FxHashMap;

use crate::{animation::UiAnimation, mount::Mounter, text::PangoTextEngine, view::NshView};

/// The main loop's priority for taking what the engine thread sent: after
/// input (`G_PRIORITY_DEFAULT`), before the frame clock lays out and paints
/// (`GDK_PRIORITY_REDRAW`, 120). At GLib's idle priority (200, what
/// `MainContext::invoke` uses) a wake-up waits for the loop to have nothing
/// else to do, and while a frame costs more than a refresh and something
/// animates, the next paint is always due first: no batch was applied and no
/// frame reached JS until a frame came in under a refresh, so an app that
/// drew slowly did not slow down, it stopped.
const DRAIN_PRIORITY: glib::Priority = glib::Priority::HIGH_IDLE;

/// What the engine thread sends the main thread.
enum Message {
    Batch(MountBatch),
    Handled(u64),
    Error(String),
    Frame,
    HotUpdateFailed,
    /// A function the app runs on the main thread
    /// ([`MountSink::run_on_main_thread`]), after the batches before it.
    Run(MainThreadTask),
    /// The engine laid root `id` out at a size ([`MountSink::root_resized`];
    /// [`ROOT_ID`]: the surface's, [`MountSink::resized`]), after the batch
    /// that came of it, at an instant of its thread's.
    RootResized(NodeId, Size<Points>, Instant),
}

thread_local! {
    /// The surfaces of this (main) thread, by key: the sink wakes one by
    /// its key, as `invoke` closures must be `Send`.
    static SURFACES: RefCell<FxHashMap<u64, Weak<Surface>>> = RefCell::default();
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// How long after a deadline the timer that keeps it fires
/// ([`Surface::keep_deadline`], seconds): more than a frame, so while the
/// window shows the frame clock's frame always comes first.
const LATE: f64 = 0.05;

/// A frame clock [`Surface::answer_before_paint`] runs on, and whether
/// input came since its last frame.
type AnsweredClock = (glib::WeakRef<gdk::FrameClock>, Rc<Cell<bool>>);

/// How long a frame with refresh interval `refresh_us` waits for the engine's
/// answer to input ([`Surface::answer_before_paint`]).
///
/// While animations or scroll glides are ticking (`animating`), the wait stays
/// tight (at most 3 ms and 40% of the refresh) so the frame still makes its
/// refresh. When the window is idle, waiting up to 75% of the refresh
/// (clamped to 4–6 ms) lets single-shot click/key responses land in the same
/// frame instead of spilling into the next.
fn answer_budget_for(refresh_us: u64, animating: bool) -> Duration {
    if animating {
        let budget = Duration::from_millis(3);
        if refresh_us == 0 {
            return budget;
        }
        return budget.min(Duration::from_micros(refresh_us * 2 / 5));
    }
    if refresh_us == 0 {
        return Duration::from_millis(6);
    }
    Duration::from_micros((refresh_us * 3 / 4).clamp(4_000, 6_000))
}

/// How long a frame of `clock` waits for the engine's answer to input
/// ([`Surface::answer_before_paint`]).
fn answer_budget(clock: &gdk::FrameClock, animating: bool) -> Duration {
    let refresh = clock
        .current_timings()
        .map_or(0, |t| t.refresh_interval())
        .max(0) as u64;
    answer_budget_for(refresh, animating)
}

/// NSH's frame cost budget: one refresh at 120 Hz, whatever the display's
/// rate (`docs/dev/performance.md`). A resize waits for its layout only in a
/// frame expected to stay within it ([`ResizeCosts::wait`]).
const FRAME_BUDGET: Duration = Duration::from_micros(8_333);

/// What a resize's wait leaves of the frame budget: a frame costs more than
/// the last ones now and then ([`ResizeCosts::wait`]).
const FRAME_MARGIN: Duration = Duration::from_millis(1);

/// A part of what a resize's frame costs, measured on every resize: the
/// last measurement, or more while a larger one before it fades (by a
/// sixteenth a measurement), so that one cheap frame among costly ones does
/// not make the next one wait.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cost(Option<Duration>);

impl Cost {
    fn measured(&mut self, cost: Duration) {
        self.0 = Some(self.0.map_or(cost, |last| cost.max(last - last / 16)));
    }
}

/// What a surface's resizes cost, by which a resize waits for its layout or
/// not ([`Surface::await_layout`]). The resizes that do not wait are
/// measured too, so an app that gets cheaper waits again.
#[derive(Default)]
struct ResizeCosts {
    /// The engine's last answer: from a resize's frame being ready to wait
    /// to the engine's thread reporting the layout. Only the last: a wait it
    /// misjudges ends at its deadline, and the frame still stays within
    /// budget, which the other two keep.
    answer: Option<Duration>,
    /// Applying the batches that came of a resize, in its frame or after.
    apply: Cost,
    /// The rest of a resize's frame: its update, GTK's layout and paint, and
    /// the engine's batches applied since the frame before, which the
    /// frame-rate monitor counts in it too.
    frame: Cost,
    /// The resizes the engine has not reported laid out yet: the root, its
    /// size, and when its frame was ready to wait.
    asked: Vec<(NodeId, Size<Points>, Instant)>,
    /// The batches applied since the last resize was asked or reported.
    applied: Duration,
}

impl ResizeCosts {
    /// How long a resize waits for its layout: what the frame budget leaves,
    /// less [`FRAME_MARGIN`], after applying the batches and painting the
    /// frame, `budget` at most; none if the engine is not expected to answer
    /// in that time, or before a resize was measured.
    fn wait(&self, budget: Duration) -> Option<Duration> {
        let (Some(answer), Some(apply), Some(frame)) = (self.answer, self.apply.0, self.frame.0)
        else {
            return None;
        };
        let left = FRAME_BUDGET - FRAME_MARGIN;
        let wait = budget.min(left.saturating_sub(apply + frame));
        (answer <= wait).then_some(wait)
    }
}

/// A window's frame clock, timing the frames its root resizes in
/// ([`Surface::resize_clock`]).
struct ResizeClock {
    clock: glib::WeakRef<gdk::FrameClock>,
    /// When its frame started (before paint).
    started: Cell<Option<Instant>>,
    /// What the resizes in its frame took: waiting for their layout and
    /// applying it.
    resized: Cell<Option<Duration>>,
    /// What the surface's drains took since its last frame
    /// ([`Surface::drain`]).
    drained: Cell<Duration>,
}

/// Forwards batches from the engine thread to the main thread.
struct Sink {
    key: u64,
    tx: Sender<Message>,
    /// A wake-up is on its way: no need for another.
    pending: Arc<AtomicBool>,
}

impl Sink {
    fn send(&self, message: Message) {
        let _ = self.tx.send(message);
        if !self.pending.swap(true, Ordering::AcqRel) {
            let key = self.key;
            glib::MainContext::default().invoke_with_priority(DRAIN_PRIORITY, move || {
                let surface = SURFACES.with(|s| s.borrow().get(&key).and_then(Weak::upgrade));
                if let Some(surface) = surface {
                    surface.drain();
                }
            });
        }
    }
}

impl MountSink for Sink {
    fn submit(&self, batch: MountBatch) {
        self.send(Message::Batch(batch));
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
        self.send(Message::RootResized(ROOT_ID, size, Instant::now()));
    }

    fn root_resized(&self, id: NodeId, size: Size<Points>) {
        self.send(Message::RootResized(id, size, Instant::now()));
    }
}

/// Called when the app reports a fatal error (development hosts show it).
pub(crate) type ErrorHandler = Box<dyn Fn(&str)>;
type InputReady = Box<dyn FnOnce(Result<(), String>) + Send>;

/// One engine and its views.
pub(crate) struct Surface {
    key: u64,
    generation: Cell<u64>,
    events_handled: Cell<u64>,
    pub(crate) input_paused: Cell<bool>,
    pub(crate) paused_focus: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    pub(crate) outer: glib::WeakRef<gtk::Widget>,
    pending_pastes: Cell<usize>,
    input_ready: RefCell<Vec<InputReady>>,
    /// The root view (node [`ROOT_ID`]): the surface's widget.
    pub(crate) root: NshView,
    /// Views by node id, and what mounting needs between items.
    pub(crate) mounter: RefCell<Mounter>,
    /// The native animation graph.
    pub(crate) anim: RefCell<UiAnimation>,
    /// Stacks, screens and modals.
    pub(crate) nav: RefCell<crate::navigation::Nav>,
    /// The app's own windows (`<Window>`, `Window.open`), by the dialog
    /// root each shows ([`crate::window`]).
    pub(crate) windows: RefCell<rustc_hash::FxHashMap<nsh_core::NodeId, crate::window::AppWindow>>,
    /// What the main window keeps: its attributes, its state's
    /// bookkeeping ([`crate::window`]).
    pub(crate) main_window: RefCell<crate::window::MainWindow>,
    /// The surface is [`crate::run_app`]'s: the standalone app's, filling a
    /// window of its own, not one embedded in another app's.
    pub(crate) standalone: Cell<bool>,
    /// The overlays shown beyond their windows, in popups of their own
    /// ([`crate::popup`]).
    pub(crate) popups: crate::popup::Popups,
    /// The view the screen reader's focus is on while the keyboard focus
    /// is elsewhere ([`crate::access::focus`]).
    pub(crate) reader_focus: RefCell<glib::WeakRef<NshView>>,
    /// Views naming controlled elements ([`crate::access`]).
    pub(crate) relations: RefCell<crate::access::Relations>,
    /// Pointer input state ([`crate::input`]).
    pub(crate) input: crate::input::Input,
    pub(crate) file_drop: crate::file_drop::State,
    engine: RefCell<Option<Engine>>,
    control: RefCell<Option<EngineControl>>,
    /// URLs the app was opened with before its engine started
    /// ([`Surface::open_url`]).
    pending_links: RefCell<Vec<String>>,
    rx: RefCell<Option<Receiver<Message>>>,
    pending: RefCell<Arc<AtomicBool>>,
    /// What a resize's wait took from the engine and left to the next drain,
    /// which applies it before what is still queued ([`Surface::await_layout`]).
    held: RefCell<Vec<Message>>,
    /// The engine's messages are being applied (a drain, a resize's wait):
    /// a resize allocated meanwhile does not wait ([`Surface::await_layout`]).
    draining: Cell<bool>,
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
    /// The embedding app's locale and text size, standing in for the
    /// system's ([`crate::AppView::set_locale`], `set_font_scale`).
    pub(crate) host_environment: Cell<nsh_core::platform::HostEnvironment>,
    /// The embedding app's theme overrides
    /// ([`crate::AppView::set_theme_overrides`]): sent to every engine the
    /// surface starts, before its first frame.
    pub(crate) host_tokens: RefCell<Option<nsh_engine::Tokens>>,
    /// JS asked for a display frame.
    pub(crate) js_frame: Cell<bool>,
    /// The view whose frame clock runs the tick callback
    /// ([`crate::window::tick_root`]), while it runs.
    ticking: RefCell<Option<NshView>>,
    /// The tick callback on `ticking`'s clock, removed when another
    /// clock takes over: a hidden window's never runs it to its end, and
    /// one that maps again before it ticks would otherwise run two.
    tick_callback: RefCell<Option<gtk::TickCallbackId>>,
    /// Counts the tick callbacks added: one whose number is no longer the
    /// latest stops, though its view ticks again.
    tick_id: Cell<u64>,
    /// The frame clocks of the windows the user gave input to, each with
    /// whether input came since its last frame ([`Surface::input_given`]).
    answered_clocks: RefCell<Vec<AnsweredClock>>,
    /// The engine did not answer input within a frame's budget and has not
    /// yet: frames do not wait for it ([`Surface::answer_before_paint`]).
    answer_late: Arc<AtomicBool>,
    /// The engine missed a resize's budget and has not reported a layout
    /// since: resizes do not wait for it ([`Surface::await_layout`]).
    resize_late: Cell<bool>,
    /// What the last resizes cost, by which the next waits for its layout
    /// or not ([`Surface::await_layout`]).
    resize_costs: RefCell<ResizeCosts>,
    /// The frame clocks of the windows whose roots resized, each timing the
    /// frames a root resizes in ([`Surface::resize_clock`]).
    resize_clocks: RefCell<Vec<Rc<ResizeClock>>>,
    /// Frame callbacks of the platform's own animations (transitions,
    /// screen transitions, scroll glides), called on every frame until
    /// they are done, each with its deadline ([`Next::At`]; a new one's is
    /// when it was added).
    frame_callbacks: RefCell<Vec<(FrameCallback, Option<f64>)>>,
    /// The time of the last frame run (seconds, the frame clock's): the
    /// clock's, or one a deadline ran without it. Frames never go back
    /// before it.
    last_frame: Cell<f64>,
    /// The frame running now is the frame clock's, not a deadline's run
    /// without it ([`Surface::display_frame`]).
    drawn: Cell<bool>,
    /// How many frames ran (the clock's and the keeper's): whether one ran
    /// since the keeper's timer was armed ([`Surface::keep_deadline`]).
    frames: Cell<u64>,
    /// The deadline the scheduled timer waits for
    /// ([`Surface::keep_deadline`]).
    keeper: Cell<Option<f64>>,
    on_error: RefCell<Option<ErrorHandler>>,
    on_hot_update_failed: RefCell<Option<Box<dyn Fn()>>>,
    /// The model of the app the agent's steps see: a test session's (`nsh
    /// test --target linux`), or a development session's (`nsh test --attach`).
    #[cfg(feature = "dev")]
    test_model: RefCell<Option<Arc<nsh_testing::agent::Model>>>,
    /// How far the animation clock is from GLib's monotonic one: what the
    /// test's holds of the app's clock left on it, in seconds
    /// ([`Surface::clock`]).
    #[cfg(feature = "dev")]
    held_by: Cell<f64>,
    /// Whether a test drives the app (`nsh test --target linux`), not only an
    /// attached session's steps ([`Surface::testing`]).
    #[cfg(feature = "dev")]
    testing: Cell<bool>,
    /// The GPU device shader views render with, opened when the first
    /// shader is mounted (`None` inside: there is none).
    shader_renderer: std::cell::OnceCell<Option<Rc<nsh_engine::shader::Renderer>>>,
    /// The engine's sounds and players ([`crate::audio`]).
    pub(crate) audio: crate::audio::Speaker,
    /// Where `asset:/` image URIs resolve ([`crate::image::set_asset_base`]).
    pub(crate) asset_base: RefCell<Option<crate::image::AssetBase>>,
    pub(crate) image_assets: RefCell<Option<nsh_core::image::loader::ReadAsset>>,
    /// The disk cache of downloaded images ([`crate::image::set_disk_cache`]).
    pub(crate) image_cache: RefCell<Option<nsh_core::image::DiskCache>>,
    /// The roots the app's `<Image>` files are read under
    /// ([`nsh_engine::Engine::media_files`]).
    pub(crate) media_files: RefCell<Arc<nsh_core::access::MediaFiles>>,
    /// What the running app may reach (checked for image redirects).
    pub(crate) access: RefCell<Arc<nsh_core::access::Access>>,
    /// Videos, web views and registered native components.
    pub(crate) native: crate::native::NativeState,
    /// The app's keyboard shortcuts ([`crate::keymap`]).
    pub(crate) keymap: crate::keymap::KeymapState,
    /// Focused views' keys ([`crate::keyboard`]).
    pub(crate) keyboard: crate::keyboard::Keyboard,
    /// The window's chrome: title bar, menus ([`crate::chrome`]).
    pub(crate) chrome: crate::chrome::Chrome,
    /// Selections across the texts of selectable views
    /// ([`crate::selectable_view`]).
    pub(crate) selection: crate::selectable_view::State,
    /// The performance monitor, while it measures ([`crate::fps`]).
    fps: RefCell<Option<Rc<crate::fps::Fps>>>,
    pub(crate) fps_overlay: RefCell<glib::WeakRef<gtk::Overlay>>,
    /// The GPU views and their render thread ([`crate::gpu`]).
    pub(crate) gpu: RefCell<crate::gpu::SurfaceGpu>,
}

/// A per-frame callback ([`Surface::add_frame_callback`]): gets the frame
/// time in seconds, returns what it has left.
pub(crate) type FrameCallback = Box<dyn FnMut(&Rc<Surface>, f64) -> Next>;

/// What a frame callback has left after a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Next {
    /// Nothing: it is not called again.
    Done,
    /// Drawing only (a scroll indicator's fade, keyframes repeating
    /// forever): the next frame, when there is one.
    Frame,
    /// Something that changes the app's state ends at this time (seconds,
    /// the frame clock's: a view detached, an event sent): it is called by
    /// then even while the frame clock stops ([`Surface::keep_deadline`]),
    /// and on every frame until then.
    At(f64),
}

impl Surface {
    /// The GPU device shader views render with ([`crate::shader`]), opened
    /// the first time one asks; without one the app hears that shader views
    /// draw nothing (`shadersAvailable()`).
    pub(crate) fn shader_renderer(&self) -> Option<Rc<nsh_engine::shader::Renderer>> {
        self.shader_renderer
            .get_or_init(|| {
                let renderer =
                    nsh_engine::shader::Renderer::new(nsh_engine::shader::PixelFormat::Rgba);
                if renderer.is_none() {
                    self.control(EngineControl::shaders_unavailable);
                }
                renderer.map(Rc::new)
            })
            .clone()
    }

    /// Settles [`Surface::shader_renderer`] as opened without a device, as
    /// a machine without one would: the tests open none.
    #[cfg(test)]
    pub(crate) fn without_shader_renderer(&self) {
        let _ = self.shader_renderer.set(None);
    }

    /// A surface with no app yet.
    pub(crate) fn new(environment: Environment) -> Rc<Surface> {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let root = NshView::new(ROOT_ID, nsh_core::ViewKind::View);
        root.set_hexpand(true);
        root.set_vexpand(true);
        let surface = Rc::new(Surface {
            key,
            root: root.clone(),
            mounter: RefCell::new(Mounter::new(root.clone())),
            anim: RefCell::new(UiAnimation::default()),
            nav: RefCell::default(),
            windows: RefCell::default(),
            main_window: RefCell::default(),
            standalone: Cell::new(false),
            popups: Default::default(),
            reader_focus: RefCell::default(),
            relations: Default::default(),
            input: Default::default(),
            file_drop: Default::default(),
            engine: RefCell::new(None),
            control: RefCell::new(None),
            pending_links: RefCell::default(),
            rx: RefCell::new(None),
            pending: RefCell::new(Arc::new(AtomicBool::new(false))),
            held: RefCell::default(),
            draining: Cell::new(false),
            environment: Cell::new(environment),
            appearance: Cell::default(),
            appearance_set: Cell::new(false),
            host_dark: Cell::new(None),
            host_environment: Cell::default(),
            host_tokens: RefCell::new(None),
            js_frame: Cell::new(false),
            ticking: RefCell::new(None),
            tick_callback: RefCell::new(None),
            tick_id: Cell::new(0),
            answered_clocks: RefCell::default(),
            answer_late: Arc::default(),
            resize_late: Cell::new(false),
            resize_costs: RefCell::default(),
            resize_clocks: RefCell::default(),
            frame_callbacks: RefCell::default(),
            last_frame: Cell::new(0.0),
            drawn: Cell::new(false),
            frames: Cell::new(0),
            keeper: Cell::new(None),
            on_error: RefCell::new(None),
            on_hot_update_failed: RefCell::new(None),
            #[cfg(feature = "dev")]
            test_model: RefCell::default(),
            #[cfg(feature = "dev")]
            held_by: Cell::new(0.0),
            #[cfg(feature = "dev")]
            testing: Cell::new(false),
            shader_renderer: std::cell::OnceCell::new(),
            audio: Default::default(),
            asset_base: RefCell::new(None),
            image_assets: RefCell::new(None),
            generation: Cell::new(0),
            events_handled: Cell::new(0),
            input_paused: Cell::new(false),
            paused_focus: RefCell::new(None),
            outer: glib::WeakRef::new(),
            pending_pastes: Cell::new(0),
            input_ready: RefCell::new(Vec::new()),
            image_cache: RefCell::new(None),
            media_files: RefCell::default(),
            access: RefCell::new(Arc::default()),
            native: Default::default(),
            keymap: Default::default(),
            keyboard: Default::default(),
            chrome: Default::default(),
            selection: Default::default(),
            fps: RefCell::new(None),
            fps_overlay: RefCell::default(),
            gpu: RefCell::default(),
        });
        SURFACES.with(|s| s.borrow_mut().insert(key, Rc::downgrade(&surface)));
        let weak = Rc::downgrade(&surface);
        root.on_resize(move |width, height| {
            if let Some(surface) = weak.upgrade()
                && surface.resized(width, height)
            {
                let size = Size::new(Points(width), Points(height));
                surface.await_layout(ROOT_ID, size, surface.root.frame_clock());
            }
        });
        reveal_on_frames(root.upcast_ref());
        // GPU views that came into sight are drawn in the frame that shows them.
        let weak = Rc::downgrade(&surface);
        root.connect_realize(move |root| {
            if let Some(clock) = root.frame_clock() {
                let weak = weak.clone();
                clock.connect_layout(move |_| {
                    if let Some(surface) = weak.upgrade() {
                        crate::gpu::reveal(&surface);
                    }
                });
                crate::fps::log_first_frame(&clock);
            }
        });
        // A GDK frame clock ticks only while its window is mapped: when the
        // main window shows or hides, the frames asked for move to the clock
        // of a window that shows (`tick_root`), or they would wait on one
        // that does not tick. The app's own windows do the same
        // (`window::connect`).
        let weak = Rc::downgrade(&surface);
        root.connect_map(move |_| {
            if let Some(surface) = weak.upgrade() {
                surface.ensure_ticking();
            }
        });
        let weak = Rc::downgrade(&surface);
        root.connect_unmap(move |root| {
            crate::popup::close_menus(root.upcast_ref());
            if let Some(surface) = weak.upgrade() {
                crate::chrome::close_bar_menus(&surface);
                surface.ensure_ticking();
            }
        });
        crate::popup::watch(&surface, &surface.root);
        crate::input::install(&surface);
        crate::text_input::install_keyboard(&surface);
        crate::scroll::install_keyboard(&surface);
        crate::key_focus::install(&surface);
        surface
    }

    /// Measures the surface's frames and commits and logs them once a
    /// second ([`crate::fps`]).
    pub(crate) fn enable_fps(&self) {
        if self.fps.borrow().is_some() {
            return;
        }
        let fps = Rc::new(crate::fps::Fps::new());
        crate::fps::install(self.root.upcast_ref(), &fps);
        crate::fps::start_logging(&fps);
        if let Some(overlay) = self.fps_overlay.borrow().upgrade() {
            crate::fps::show(&overlay, &fps);
        }
        self.control(|c| c.set_perf_monitor(Some(fps.monitor.clone())));
        *self.fps.borrow_mut() = Some(fps);
        crate::window::fps_follow_any(self);
    }

    /// The performance monitor measures and shows in app `<Window>`
    /// `window` (content in `overlay`), or the host window for `None`.
    pub(crate) fn fps_follow(&self, window: Option<(&gtk::Widget, &gtk::Overlay)>) {
        if let Some(fps) = self.fps.borrow().as_ref() {
            crate::fps::follow(fps, window, self.fps_overlay.borrow().upgrade());
        }
    }

    /// The app `<Window>` the performance monitor follows, if any.
    pub(crate) fn fps_window(&self) -> Option<gtk::Widget> {
        self.fps.borrow().as_ref().and_then(|f| f.window())
    }

    #[cfg(test)]
    pub(crate) fn fps_for_test(&self) -> Rc<crate::fps::Fps> {
        self.fps.borrow().as_ref().unwrap().clone()
    }

    /// Stops measuring ([`Surface::enable_fps`]).
    pub(crate) fn disable_fps(&self) {
        if self.fps.take().is_some() {
            self.control(|c| c.set_perf_monitor(None));
        }
    }

    /// Its key ([`Surface::by_key`]).
    pub(crate) fn key(&self) -> u64 {
        self.key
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

    /// Every surface of this thread.
    pub(crate) fn all() -> Vec<Rc<Surface>> {
        SURFACES.with(|s| s.borrow().values().filter_map(Weak::upgrade).collect())
    }

    /// The surface `key` names, while it exists.
    pub(crate) fn by_key(key: u64) -> Option<Rc<Surface>> {
        SURFACES.with(|s| s.borrow().get(&key).and_then(Weak::upgrade))
    }

    /// Whether a native animation runs: the graph's (not one looping
    /// forever, which no test step waits for), or a navigation transition.
    #[cfg(feature = "dev")]
    pub(crate) fn animating(&self) -> bool {
        self.anim.borrow().finishing()
            || self
                .nav
                .try_borrow()
                .map_or(true, |nav| nav.transitioning())
    }

    /// Keeps the model the agent's steps see of the app
    /// ([`nsh_testing::agent::Model`]): every batch applied and every error
    /// go to it from now on. `testing`: a test drives the app (`nsh test
    /// --target`, [`Surface::testing`]); otherwise `nsh test --attach` may
    /// drive it as it runs.
    #[cfg(feature = "dev")]
    pub(crate) fn set_test_model(
        &self,
        model: Option<Arc<nsh_testing::agent::Model>>,
        testing: bool,
    ) {
        self.testing.set(testing && model.is_some());
        *self.test_model.borrow_mut() = model;
    }

    /// Whether `nsh test` drives the app ([`Self::set_test_model`]): then
    /// the agent's pointer is its only one (`input::install_on`).
    pub(crate) fn testing(&self) -> bool {
        #[cfg(feature = "dev")]
        return self.testing.get();
        #[cfg(not(feature = "dev"))]
        false
    }

    /// Starts `config`'s app, replacing what ran.
    pub(crate) fn start(self: &Rc<Self>, config: EngineConfig) {
        let _ = self.try_start(config);
    }

    /// Starts `config`'s app, replacing what ran, returning any engine startup error.
    pub(crate) fn try_start(self: &Rc<Self>, mut config: EngineConfig) -> Result<(), String> {
        self.stop();
        *self.access.borrow_mut() = Arc::new(match &config.app {
            nsh_engine::App::Js(bundle) => bundle.policy.access(),
            nsh_engine::App::Rust(_) => nsh_engine::Policy::default().access(),
        });
        let mut env = self.environment.get();
        // The app that ran may have left an appearance it forced, which is a
        // launch value to the one that starts.
        if self.appearance_set.replace(false) {
            env.color_scheme = self.appearance.get().resolve(env.color_scheme);
            self.environment.set(env);
        }
        config.viewport = Size::new(env.window.width, env.window.height);
        config.environment = env;
        // A test session's app: the test's storage, network and trace.
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.borrow() {
            model.set_up_engine(&mut config);
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let pending = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            key: self.key,
            tx,
            pending: pending.clone(),
        };
        *self.rx.borrow_mut() = Some(rx);
        *self.pending.borrow_mut() = pending;
        let family = crate::text::ui_family();
        crate::text::read_font_rendering();
        // The embedding app's theme overrides are in the first frame, and
        // the links that came before are the app's address when its code
        // first runs (`UrlScheme.url()`).
        let tokens = self.host_tokens.borrow().clone();
        let links = self.pending_links.take();
        // The app reads the displays as it first renders.
        let displays = crate::window::displays();
        let setup = |control: &EngineControl| {
            if tokens.is_some() {
                control.set_tokens(tokens);
            }
            if !displays.is_empty() {
                control.set_displays(displays);
            }
            for url in links {
                control.dispatch_event(ROOT_ID, EventKind::UrlScheme, url_payload(url));
            }
        };
        match Engine::start_with(config, move || PangoTextEngine::new(family), sink, setup) {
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
                crate::window::watch_displays(self);
                // Makes the widgets of the first frame while the engine
                // builds it.
                crate::view::warm_spares();
                Ok(())
            }
            Err(err) => {
                let message = format!("cannot start the engine: {err}");
                log::error!("{message}");
                Err(message)
            }
        }
    }

    /// Stops the app and removes its views.
    pub(crate) fn stop(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.events_handled.set(0);
        self.paused_focus.borrow_mut().take();
        self.pending_pastes.set(0);
        crate::text_input::stopped(self);
        let waiters = self.input_ready.take();
        if !waiters.is_empty() && self.input_paused.get() {
            self.set_outer_sensitive(false);
        }
        for done in waiters {
            done(Err("the UI engine stopped while pausing input".into()));
        }
        crate::global_shortcut::clear(self);
        crate::tray::clear(self);
        crate::quit_request::stopped(self);
        // Dropping the engine joins its thread.
        self.control.borrow_mut().take();
        self.engine.borrow_mut().take();
        self.rx.borrow_mut().take();
        self.held.borrow_mut().clear();
        self.resize_late.set(false);
        *self.resize_costs.borrow_mut() = ResizeCosts::default();
        // The dialogs first, while the windows they show on are known; then
        // the windows, each taking its root view out of its overlay while
        // the view is alive. The mounter unparenting it under the overlay
        // and dropping it left the overlay a freed child (#4690).
        crate::system::clear(self);
        crate::media_session::clear(self);
        crate::window::clear(self);
        self.mounter.borrow_mut().clear();
        self.native.clear();
        *self.anim.borrow_mut() = UiAnimation::default();
        self.nav.borrow_mut().reset();
        crate::input::reset(self);
        crate::access::reset(self);
        crate::selectable_view::reset(self);
        crate::keymap::clear(self);
        crate::keyboard::reset(self);
        self.js_frame.set(false);
    }

    /// Calls `f` with the engine's control, if an app runs.
    pub(crate) fn control(&self, f: impl FnOnce(&EngineControl)) {
        if let Some(control) = &*self.control.borrow() {
            f(control);
        }
    }

    pub(crate) fn admit_paste(&self) -> u64 {
        self.pending_pastes.set(self.pending_pastes.get() + 1);
        self.generation.get()
    }

    pub(crate) fn paste_is_current(&self, generation: u64) -> bool {
        self.generation.get() == generation
    }

    pub(crate) fn finish_paste(self: &Rc<Self>, generation: u64) {
        if !self.paste_is_current(generation) {
            return;
        }
        self.pending_pastes.set(self.pending_pastes.get() - 1);
        if self.pending_pastes.get() == 0 {
            for done in self.input_ready.take() {
                self.input_barrier(done);
            }
        }
    }

    /// Orders admitted native edits before the host's reload transaction.
    pub(crate) fn input_barrier(
        self: &Rc<Self>,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        if self.pending_pastes.get() != 0 {
            self.input_ready.borrow_mut().push(Box::new(done));
            return;
        }
        Self::step_input_barrier(self, self.generation.get(), false, Box::new(done));
    }

    pub(crate) fn set_outer_sensitive(&self, sensitive: bool) {
        if let Some(outer) = self.outer.upgrade() {
            outer.set_sensitive(sensitive);
        }
    }

    fn step_input_barrier(self: &Rc<Self>, generation: u64, blurred: bool, done: InputReady) {
        crate::text_input::flush_changes(self);
        let Some(control) = self.control.borrow().clone() else {
            if self.input_paused.get() {
                self.set_outer_sensitive(false);
            }
            done(Err("the UI engine is not running".into()));
            return;
        };
        let key = self.key;
        let sent_before = control.events_sent();
        control.advance_clock(std::time::Duration::ZERO, move || {
            glib::MainContext::default().invoke(move || {
                let Some(surface) =
                    Self::by_key(key).filter(|surface| surface.generation.get() == generation)
                else {
                    done(Err("the UI engine changed while pausing input".into()));
                    return;
                };
                surface.drain();
                crate::text_input::flush_changes(&surface);
                if surface.pending_pastes.get() != 0 {
                    surface.input_ready.borrow_mut().push(done);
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
                    if surface.input_paused.get() {
                        surface.set_outer_sensitive(false);
                    }
                    done(Err("pending input has no editable focus target".into()));
                    return;
                }
                if !blurred && surface.input_paused.get() {
                    let root = surface.root.upcast_ref::<gtk::Widget>();
                    *surface.paused_focus.borrow_mut() = root
                        .root()
                        .and_then(|r| r.focus())
                        .filter(|f| f == root || f.is_ancestor(root))
                        .map(|f| f.downgrade());
                    crate::text_input::blur_all(&surface);
                    surface.set_outer_sensitive(false);
                    crate::text_input::flush_changes(&surface);
                    if surface.events_sent() != sent_before {
                        Self::step_input_barrier(&surface, generation, true, done);
                        return;
                    }
                }
                if surface.input_paused.get() {
                    surface.set_outer_sensitive(false);
                }
                crate::text_input::disarm(&surface);
                done(Ok(()));
            });
        });
    }

    /// The user gave input on the window whose frames `clock` runs (a
    /// pointer, key or scroll event reached it): that window's next frame
    /// waits for what the engine makes of it
    /// ([`Surface::answer_before_paint`]). Only input: what animations send
    /// every frame is not waited for, which would cost an engine round trip
    /// a frame. A resize waits for its layout where GTK allocates the new
    /// size ([`Surface::await_layout`]).
    pub(crate) fn input_given(self: &Rc<Self>, clock: &gdk::FrameClock) {
        if self.testing() {
            return;
        }
        let mut clocks = self.answered_clocks.borrow_mut();
        clocks.retain(|(c, _)| c.upgrade().is_some());
        if let Some((_, sent)) = clocks
            .iter()
            .find(|(c, _)| c.upgrade().as_ref() == Some(clock))
        {
            sent.set(true);
            return;
        }
        // GDK runs a frame as soon as it has delivered an input event, so
        // the engine's batch for a hover, press or key, a fraction of a
        // millisecond later, missed that frame and waited a whole refresh
        // for the next.
        let sent = Rc::new(Cell::new(true));
        clocks.push((clock.downgrade(), sent.clone()));
        let weak = Rc::downgrade(self);
        clock.connect_before_paint(move |clock| {
            if sent.take()
                && let Some(surface) = weak.upgrade()
            {
                surface.answer_before_paint(clock);
            }
        });
    }

    /// Before a frame of a window the user gave input to paints: waits up
    /// to [`answer_budget`] for the engine to run what came of the input
    /// and applies the batches it made, so the frame shows the answer
    /// instead of the next one. An engine that takes longer (a slow
    /// handler) is not waited for, nor again until it has answered: its
    /// batch comes in a later frame, as before, and the frames meanwhile
    /// keep their time for the platform's own animations.
    fn answer_before_paint(self: &Rc<Self>, clock: &gdk::FrameClock) {
        if self.answer_late.load(Ordering::Acquire) {
            return;
        }
        crate::text_input::flush_pending();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let late = self.answer_late.clone();
        match &*self.control.borrow() {
            Some(control) => control.flush(move |_| {
                late.store(false, Ordering::Release);
                let _ = tx.send(());
            }),
            None => return,
        }
        if rx
            .recv_timeout(answer_budget(clock, self.wants_frames()))
            .is_err()
        {
            // The callback clears it once the engine gets there.
            self.answer_late.store(true, Ordering::Release);
            if rx.try_recv().is_err() {
                return;
            }
            self.answer_late.store(false, Ordering::Release);
        }
        // Batches applied here are laid out and painted by this frame; what
        // they ask of the window itself (a size, a task) comes next frame.
        self.drain();
    }

    /// Sends an event to JS.
    pub(crate) fn event(&self, id: NodeId, kind: EventKind, payload: EventPayload) {
        if kind == EventKind::Press {
            // X11 can move without a GTK resize/focus notification. Publish
            // actual geometry before the action reads its WindowRef state.
            crate::window::main_state_changed(self);
        }
        self.control(|c| c.dispatch_event(id, kind, payload));
    }

    /// Hands the app a URL the system opened it with (`EventKind::UrlScheme`),
    /// kept until the engine starts, which applies it before the app's code
    /// first runs.
    pub(crate) fn open_url(&self, url: &str) {
        if self.control.borrow().is_none() {
            self.pending_links.borrow_mut().push(url.to_owned());
            return;
        }
        self.event(ROOT_ID, EventKind::UrlScheme, url_payload(url.to_owned()));
    }

    /// Shows fatal app errors with `f` (development and `<PluginSurface>` hosts).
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
        let previous = self.environment.replace(environment);
        if previous != environment {
            if previous.color_scheme != environment.color_scheme {
                self.nav.borrow().refresh_background(self);
            }
            self.control(|c| c.set_environment(environment));
            crate::native::sync_plugin_environment(self, environment);
            crate::system::environment_applied(self);
        }
    }

    /// Lays the app out at `width` × `height` before GTK sizes the root,
    /// which it does only as its window shows ([`crate::window::launch_hidden`]).
    pub(crate) fn assume_size(&self, width: f32, height: f32) {
        self.resized(width, height);
    }

    /// The root is `width` × `height` now; whether that is a new size.
    fn resized(&self, width: f32, height: f32) -> bool {
        {
            let mut s = self.root.state_mut();
            if s.frame.size.width.0 == width && s.frame.size.height.0 == height {
                return false;
            }
            s.frame.size.width.0 = width;
            s.frame.size.height.0 = height;
        }
        crate::shader::resized(&self.root);
        self.control(|c| c.resize(Size::new(Points(width), Points(height))));
        crate::system::window_environment(self);
        crate::navigation::surface_resized(self, width, height);
        crate::system::surface_resized(self, width, height);
        crate::window::main_resized(self);
        true
    }

    /// Applies what the engine sent.
    fn drain(self: &Rc<Self>) {
        let started = Instant::now();
        self.drain_messages();
        let cost = started.elapsed();
        if let Some(fps) = &*self.fps.borrow() {
            fps.drained(cost);
        }
        // Main-thread work the next frame of a resizing window counts, as
        // the frame-rate monitor does ([`ResizeCosts::frame`]), unless it
        // ran in that frame's own time.
        if let Ok(clocks) = self.resize_clocks.try_borrow() {
            for clock in clocks.iter().filter(|c| c.started.get().is_none()) {
                clock.drained.set(clock.drained.get() + cost);
            }
        }
    }

    fn drain_messages(self: &Rc<Self>) {
        self.pending.borrow().store(false, Ordering::Release);
        // What a resize's wait left comes before what it did not take.
        let mut messages = self.held.take();
        match &*self.rx.borrow() {
            Some(rx) => messages.extend(rx.try_iter()),
            None => return,
        }
        let draining = self.draining.replace(true);
        let mut applied = false;
        for message in messages {
            applied |= self.handle(message);
        }
        self.draining.set(draining);
        if applied {
            self.batches_applied();
        }
        self.ensure_ticking();
    }

    /// Handles one message from the engine; whether it was a batch, applied.
    fn handle(self: &Rc<Self>, message: Message) -> bool {
        match message {
            Message::Batch(batch) => {
                // While a resize's layout is still to come, what its
                // batches cost is measured ([`ResizeCosts::apply`]).
                let resizing = !self.resize_costs.borrow().asked.is_empty();
                let started = resizing.then(Instant::now);
                self.apply(&batch);
                if let Some(started) = started {
                    self.resize_costs.borrow_mut().applied += started.elapsed();
                }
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
                    model.error(message.clone());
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
            // A module's main-thread function: this surface is current
            // while it runs (`crate::native_view`, `crate::presenting_window`).
            Message::Run(task) => crate::presenting::run_for(Rc::downgrade(self), || task.run()),
            Message::RootResized(id, size, at) => {
                self.resize_late.set(false);
                self.laid_out(id, size, at);
                crate::window::laid_out(self, id, size);
            }
        }
        false
    }

    /// After batches were applied.
    fn batches_applied(self: &Rc<Self>) {
        self.write_animations();
        // A batch may change what a running frame callback has left (a
        // view's removal on top of its transition, a push while a screen
        // transition runs, a scroll command while the indicator fades)
        // without it saying so before its next frame: each is due now,
        // so the next frame comes even while the clock stops.
        let now = self.now();
        for (_, at) in self.frame_callbacks.borrow_mut().iter_mut() {
            *at = Some(now);
        }
    }

    /// Root `id` was allocated a new `size` in the layout phase of a frame
    /// of `clock`: waits for the engine to lay it out at that size and
    /// applies the batches it sent meanwhile, so the frame paints the new
    /// size with its own layout rather than the last size's, which would
    /// leave the content a frame behind the window's edge for as long as a
    /// drag resizes it (the Windows and macOS backends wait too). The root
    /// allocates its children after this, so the batches applied are laid
    /// out and painted by this frame.
    ///
    /// The frame pays for that: the engine's answer and applying its
    /// batches come on top of the frame's own work. A resize waits only in
    /// a frame expected to end a margin within the frame budget
    /// ([`ResizeCosts::wait`], from what the last resizes cost, the ones
    /// that did not wait too), and at most the budget of a frame that
    /// animates ([`answer_budget`]): a drag resizes on every frame. One
    /// that costs more (a large terminal's, in a debug build) resizes as
    /// before: the frame paints the last layout and the next frame catches
    /// up. So does the first resize, before anything was measured.
    ///
    /// The wait ends when the engine reports the layout
    /// ([`MountSink::resized`], [`MountSink::root_resized`]), after the
    /// batch of the turn that applied the size, not when it has run
    /// everything due ([`EngineControl::flush`]: timers, tasks and answers,
    /// again while they queue more, which a busy app such as a terminal's
    /// output keeps doing). An engine that misses it (JS busy) is not
    /// waited for again until it reports a layout.
    ///
    /// GTK is allocating the window meanwhile, so only what lays the frame
    /// out runs here ([`Surface::apply_until_laid_out`]). A resize that
    /// GTK allocates while the engine's messages are applied (a batch shows
    /// a window it opened, which GTK sizes as it shows it) or while the
    /// mounter is in use does not wait: its batches would apply inside the
    /// others, out of order. Nor does one while a message the last wait
    /// held is still to be drained, or one a test makes (`nsh test` moves
    /// the engine's clock itself).
    pub(crate) fn await_layout(
        self: &Rc<Self>,
        id: NodeId,
        size: Size<Points>,
        clock: Option<gdk::FrameClock>,
    ) {
        if self.testing()
            || self.draining.get()
            || size.width.0 <= 0.0
            || size.height.0 <= 0.0
            || self.mounter.try_borrow_mut().is_err()
        {
            return;
        }
        // A window GTK has not realized yet has no clock (one a batch
        // opens, sized while it shows): it shows with its first frame.
        let Some(clock) = clock else {
            return;
        };
        let Some(rx) = self.rx.borrow().clone() else {
            return;
        };
        let ready = Instant::now();
        let wait = {
            let mut costs = self.resize_costs.borrow_mut();
            costs.asked.retain(|&(i, ..)| i != id);
            costs.asked.push((id, size, ready));
            costs.applied = Duration::ZERO;
            costs.wait(answer_budget(&clock, true))
        };
        let frame = self.resize_clock(&clock);
        if let Some(wait) = wait
            && !self.resize_late.get()
            && self.held.borrow().is_empty()
        {
            self.draining.set(true);
            self.apply_until_laid_out(&rx, id, size, ready + wait);
            self.draining.set(false);
            self.ensure_ticking();
        }
        let resized = frame.resized.get().unwrap_or_default() + ready.elapsed();
        frame.resized.set(Some(resized));
    }

    /// The timing of `clock`'s frames, hooked the first time a root of its
    /// window resizes: a frame a root resized in measures the rest of the
    /// frame ([`ResizeCosts::frame`]) as it ends.
    fn resize_clock(self: &Rc<Self>, clock: &gdk::FrameClock) -> Rc<ResizeClock> {
        let mut clocks = self.resize_clocks.borrow_mut();
        clocks.retain(|c| c.clock.upgrade().is_some());
        if let Some(timed) = clocks
            .iter()
            .find(|c| c.clock.upgrade().as_ref() == Some(clock))
        {
            return timed.clone();
        }
        let timed = Rc::new(ResizeClock {
            clock: clock.downgrade(),
            started: Cell::new(None),
            resized: Cell::new(None),
            drained: Cell::new(Duration::ZERO),
        });
        let frame = timed.clone();
        clock.connect_before_paint(move |_| frame.started.set(Some(Instant::now())));
        let frame = timed.clone();
        let weak = Rc::downgrade(self);
        clock.connect_after_paint(move |_| {
            let (started, resized) = (frame.started.take(), frame.resized.take());
            let drained = frame.drained.take();
            if let (Some(started), Some(resized)) = (started, resized)
                && let Some(surface) = weak.upgrade()
                && let Ok(mut costs) = surface.resize_costs.try_borrow_mut()
            {
                costs
                    .frame
                    .measured(started.elapsed().saturating_sub(resized) + drained);
            }
        });
        clocks.push(timed.clone());
        timed
    }

    /// The engine laid root `id` out at `size` at `at` (an instant of its
    /// thread's): when that is the last size asked of it, how long it took
    /// from the frame being ready to wait, waiting or not, and the batches
    /// applied since, are measured ([`ResizeCosts`]).
    fn laid_out(&self, id: NodeId, size: Size<Points>, at: Instant) {
        let mut costs = self.resize_costs.borrow_mut();
        let applied = std::mem::take(&mut costs.applied);
        if let Some(i) = costs
            .asked
            .iter()
            .position(|&(i, s, _)| i == id && s == size)
        {
            let (_, _, asked) = costs.asked.swap_remove(i);
            costs.answer = Some(at.saturating_duration_since(asked));
            costs.apply.measured(applied);
        }
    }

    /// Applies the batches the engine sends until it reports root `id` laid
    /// out at `size`, until `deadline` at most ([`Surface::await_layout`]).
    /// The first message that does more than lay out the frame (a task for
    /// the main thread, an error, a failed hot update, another root's
    /// layout, which may show a window) ends the wait: it is held, and the
    /// next drain, which its arrival scheduled, runs it after the frame,
    /// before what followed it. App code does not run in GTK's allocation.
    fn apply_until_laid_out(
        self: &Rc<Self>,
        rx: &Receiver<Message>,
        id: NodeId,
        size: Size<Points>,
        deadline: Instant,
    ) {
        let fps = self.fps.borrow().clone();
        let mut applying = Duration::ZERO;
        let mut applied = false;
        loop {
            let Ok(message) = rx.recv_deadline(deadline) else {
                self.resize_late.set(true);
                break;
            };
            let lays_out = match &message {
                Message::Batch(_) | Message::Frame => true,
                Message::RootResized(i, ..) => *i == id,
                Message::Handled(_)
                | Message::Error(_)
                | Message::HotUpdateFailed
                | Message::Run(_) => false,
            };
            if !lays_out {
                self.held.borrow_mut().push(message);
                break;
            }
            let done = matches!(message, Message::RootResized(i, s, _) if i == id && s == size);
            let started = fps.is_some().then(nsh_core::time::Instant::now);
            applied |= self.handle(message);
            if let Some(started) = started {
                applying += started.elapsed();
            }
            if done {
                break;
            }
        }
        if applied {
            self.batches_applied();
            if let Some(fps) = &fps {
                fps.drained(applying);
            }
        }
    }

    fn apply(self: &Rc<Self>, batch: &MountBatch) {
        let now = self.now();
        let was_suppressed = self.anim.borrow().animating() && !self.anim_wants_frames();
        let has_anim_ops = batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Animation(_)));
        if was_suppressed && has_anim_ops {
            self.anim.borrow_mut().tick(now);
        }
        crate::access::prepare(batch);
        crate::text_input::begin_batch(self);
        use nsh_core::{Command, ViewKind};

        // Only the latest focus request can still be pending. Remember its last
        // setup item once, rather than rescanning the remaining batch on every item.
        let mut deferred: Option<(NodeId, usize, &MountItem)> = None;
        let mut dismiss_keyboard = false;
        for (idx, item) in batch.items.iter().enumerate() {
            self.anim.borrow_mut().apply(item);
            if let MountItem::Command {
                id,
                command: Command::Focus | Command::FocusInPlace,
            } = item
            {
                deferred = None;
                dismiss_keyboard = false;
                let ready = self.mounter.borrow().views.get(id).is_some_and(|v| {
                    v.root().is_some()
                        && (v.kind() == ViewKind::Input || crate::key_focus::is_stop(v))
                });
                if !ready
                    && let Some(last) = batch.items[idx + 1..].iter().rposition(|later| {
                        matches!(later,
                        MountItem::Create { id: target, .. }
                        | MountItem::Insert { child: target, .. }
                        | MountItem::ViewProps { id: target, .. }
                        | MountItem::Events { id: target, .. } if target == id)
                    })
                {
                    deferred = Some((*id, idx + 1 + last, item));
                    continue;
                }
            }
            if !matches!(
                item,
                MountItem::Animation(_) | MountItem::AnimationBindings { .. }
            ) {
                self.mounter.borrow_mut().apply(self, item);
            }
            let Some((target, last, focus)) = deferred else {
                continue;
            };
            if let MountItem::Command { id, command } = item {
                let mounter = self.mounter.borrow();
                let view = mounter.views.get(id);
                let superseded = match command {
                    Command::Blur if *id == ROOT_ID => {
                        // dismiss_keyboard ends editing, not keyboard focus on a button.
                        dismiss_keyboard = true;
                        false
                    }
                    Command::Blur => *id == target,
                    // SelectAll can take physical focus on the containing selectable
                    // area, even when the command targets one of its text descendants.
                    Command::SelectAll => view
                        .and_then(crate::selectable_view::area_of)
                        .is_some_and(|area| {
                            area.is_focus() && crate::selectable_view::has_selection(self, &area)
                        }),
                    // A reader-only focus leaves the physical keyboard focus alone.
                    Command::AccessibilityFocus => view.is_some_and(|v| {
                        v.is_focus()
                            || (v.kind() == ViewKind::Input
                                && v.root()
                                    .and_then(|r| r.focus())
                                    .is_some_and(|w| w.is_ancestor(v)))
                    }),
                    _ => false,
                };
                if superseded {
                    deferred = None;
                    continue;
                }
            }
            if idx == last {
                let input = || {
                    self.mounter
                        .borrow()
                        .views
                        .get(&target)
                        .is_some_and(|v| v.kind() == ViewKind::Input)
                };
                if !dismiss_keyboard || !input() {
                    self.mounter.borrow_mut().apply(self, focus);
                }
                deferred = None;
            }
        }
        self.mounter.borrow_mut().end_batch(self);
        crate::text_input::end_batch(self);
        self.anim.borrow().invalidate_visibility();
        if was_suppressed && self.anim_wants_frames() {
            self.anim.borrow_mut().mark_bound_dirty();
            if !has_anim_ops {
                self.anim.borrow_mut().tick(now);
            }
        }
        // Overlays shown beyond their windows get their popups.
        crate::popup::sync(self);
        // Windows whose first frame this was show.
        crate::window::batch_applied(self);
        #[cfg(feature = "dev")]
        if let Some(model) = &*self.test_model.borrow() {
            model.apply(batch);
        }
    }

    /// Writes the animated values to the views and reports finished
    /// animations.
    pub(crate) fn write_animations(&self) {
        let (finished, moved) = {
            let mut anim = self.anim.borrow_mut();
            anim.write(&self.mounter.borrow());
            let mut moved = Vec::new();
            anim.write_components(
                |id| crate::native::has_component(self, id) || crate::gpu::has(self, id),
                |id, name, value| moved.push((id, std::sync::Arc::<str>::from(name), value)),
            );
            (std::mem::take(&mut anim.finished), moved)
        };
        let mut moved = moved;
        crate::gpu::animated(self, &mut moved);
        // No surface state borrowed while the app's components run.
        crate::native::component_animated(self, moved);
        crate::scroll::pin_animated_sticky(self);
        if !finished.is_empty() {
            self.control(|c| c.animations_finished(finished));
        }
    }

    /// Calls `f` on every frame until it is done ([`Next`]); the first
    /// time by now even while the frame clock stops.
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

    /// Now on the frame clock's clock (seconds): GDK's frame times are
    /// GLib's monotonic time. Never before the last frame, whose time the
    /// clock may have set a little ahead.
    fn now(&self) -> f64 {
        self.clock(monotonic()).max(self.last_frame.get())
    }

    /// The animation clock at `real` on GLib's monotonic clock (seconds).
    /// While a test holds the app's clock (`nsh test`'s `clock.pause()`,
    /// [`Surface::held_clock`]), it is the engine's clock from where it was
    /// held: the animations stand still until the test moves the clock, and
    /// go on from where they stood once it lets go, the real time that
    /// passed meanwhile not counting ([`Surface::held_by`]).
    fn clock(&self, real: f64) -> f64 {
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
    /// When the hold began is read on GLib's monotonic clock, not on the time
    /// a frame is given: the frame clock may time a frame ahead of it, and
    /// the held time would move by that from one caller to the next.
    #[cfg(feature = "dev")]
    fn held_clock(&self, model: &nsh_testing::agent::Model) -> Option<f64> {
        let held = model.hold()?;
        let began = monotonic() - held.at.elapsed().as_secs_f64();
        let then = began + self.held_by.get() + model.release_by();
        let now = model.clock()?.now();
        Some(then + now.saturating_duration_since(held.clock).as_secs_f64())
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
                if state.style.hidden {
                    return false;
                }
                if state.props.beyond_root && state.props.overlay_anchor.is_some() {
                    return true;
                }
            }
            if cur.id() == ROOT_ID || crate::window::is_window(self, cur.id()) {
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

    /// Whether anything wants frames: animations of the graph, frame
    /// callbacks, a JS frame request.
    fn wants_frames(&self) -> bool {
        self.js_frame.get() || self.anim_wants_frames() || !self.frame_callbacks.borrow().is_empty()
    }

    /// The view ticking now, else the root: where the tick callback stays
    /// while the window list is held ([`crate::window::tick_root`]).
    pub(crate) fn ticking_or_root(&self) -> NshView {
        self.ticking
            .borrow()
            .clone()
            .unwrap_or_else(|| self.root.clone())
    }

    /// Runs the tick callback while animations run, frame callbacks are
    /// left or JS wants a frame, and keeps their deadlines
    /// ([`Surface::keep_deadline`]).
    pub(crate) fn ensure_ticking(self: &Rc<Self>) {
        if !self.wants_frames() {
            if self.anim.borrow().animating() {
                self.keep_deadline();
            }
            return;
        }
        self.keep_deadline();
        // The clock of a window that shows: a hidden window's (the main
        // window under Window Model v2 while only the app's own show)
        // never ticks, which left animations to the deadline timer.
        let root = crate::window::tick_root(self);
        if self.ticking.borrow().as_ref() == Some(&root) {
            return;
        }
        let previous = self.tick_callback.borrow_mut().take();
        if let Some(previous) = previous {
            previous.remove();
        }
        *self.ticking.borrow_mut() = Some(root.clone());
        let id = self.tick_id.get() + 1;
        self.tick_id.set(id);
        let weak = Rc::downgrade(self);
        let callback = root.add_tick_callback(move |_, clock| {
            let Some(surface) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Another window's clock took over.
            if surface.tick_id.get() != id {
                return glib::ControlFlow::Break;
            }
            // GDK frame times are microseconds; the animation graph runs on
            // seconds. Never before a frame a deadline ran meanwhile.
            let now = surface.clock(clock.frame_time() as f64 / 1_000_000.0);
            surface.frame(now.max(surface.last_frame.get()), true);
            // The frame may have moved the callback to another clock.
            if surface.tick_id.get() != id {
                return glib::ControlFlow::Break;
            }
            if surface.wants_frames() {
                glib::ControlFlow::Continue
            } else {
                *surface.ticking.borrow_mut() = None;
                surface.tick_callback.borrow_mut().take();
                glib::ControlFlow::Break
            }
        });
        *self.tick_callback.borrow_mut() = Some(callback);
    }

    /// When the next thing that changes the app's state comes due without
    /// a frame: an animation of the graph or a frame callback ending.
    /// `None` when only drawing is left: an animation looping forever, a
    /// JS frame request.
    fn deadline(&self, now: f64) -> Option<f64> {
        // The graph is in use: look again soon.
        let graph = self
            .anim
            .try_borrow()
            .map_or(Some(now), |a| a.deadline(now));
        let callbacks = self
            .frame_callbacks
            .borrow()
            .iter()
            .filter_map(|(_, at)| *at)
            .reduce(f64::min);
        [graph, callbacks].into_iter().flatten().reduce(f64::min)
    }

    /// Makes what comes due happen on time while the frame clock stops: it
    /// does not tick while the window is minimized or hidden (or a
    /// compositor throttles it), and animations must still end (a
    /// transition detaches its views when it does, a modal reports its
    /// dismissal, an animation its end to JS, a scroll its end). A timer
    /// waits for the next deadline ([`Surface::deadline`]) and a little
    /// more ([`LATE`]); if no frame ran since it was armed, it runs one,
    /// which steps everything to its time, ends what ended and gives the
    /// next deadline. While the window shows, frames always come first and
    /// the timer does nothing. Nothing is scheduled for what only draws (a
    /// spinner, a JS frame request), so a hidden window with an endless
    /// animation does no work.
    fn keep_deadline(self: &Rc<Self>) {
        let now = self.now();
        let Some(at) = self.deadline(now) else {
            return;
        };
        // One timer at a time: the one waiting for an earlier deadline
        // schedules the next when it fires.
        if self.keeper.get().is_some_and(|pending| pending <= at) {
            return;
        }
        self.keeper.set(Some(at));
        let stepped = self.frames.get();
        let weak = Rc::downgrade(self);
        // Whole milliseconds, rounded up: never before the deadline.
        let ms = ((at + LATE - now).max(0.0) * 1000.0).ceil() as u64;
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            let Some(surface) = weak.upgrade() else {
                return;
            };
            // An earlier deadline took its place and schedules on.
            if surface.keeper.get() != Some(at) {
                return;
            }
            surface.keeper.set(None);
            // No frame ran since the timer was armed: run one. Asked of the
            // frames, not of a clock or of the deadline's value: a slow frame
            // is timed before a deadline it runs after, the frame clock may
            // time a frame ahead of the monotonic clock (a callback added
            // after it is due at its time without having run), and the
            // graph's deadlines for what it cannot time move on with `now`
            // (an animation not started yet, a spring checked every 0.1 s).
            // A frame that ran meanwhile without reaching the deadline leaves
            // it due: the timer is armed again at once, and runs the frame
            // on its next turn of the loop, ahead of the paint.
            if surface.frames.get() == stepped {
                surface.frame(surface.now(), false);
            }
            surface.keep_deadline();
        });
    }

    /// True while the frame clock's frame runs, false while a deadline
    /// runs one without it: what a frame callback starting an animation's
    /// clock counts as its first frame (`transition::Live::step_frame`).
    pub(crate) fn display_frame(&self) -> bool {
        self.drawn.get()
    }

    /// One frame at `now` (seconds, the frame clock's): the clock's
    /// (`drawn`), or one a deadline ran without it, which keeps the real
    /// time ([`nsh_core::animation::Animator::tick_frame`]).
    fn frame(self: &Rc<Self>, now: f64, drawn: bool) {
        self.last_frame.set(now);
        self.frames.set(self.frames.get().wrapping_add(1));
        self.drawn.set(drawn);
        if self.anim.borrow().animating() {
            if drawn {
                self.anim.borrow_mut().tick_frame(now);
            } else {
                self.anim.borrow_mut().tick(now);
            }
            self.write_animations();
        }
        let callbacks = std::mem::take(&mut *self.frame_callbacks.borrow_mut());
        let mut kept: Vec<(FrameCallback, Option<f64>)> = callbacks
            .into_iter()
            .filter_map(|(mut f, _)| match f(self, now) {
                Next::Done => None,
                Next::Frame => Some((f, None)),
                Next::At(at) => Some((f, Some(at))),
            })
            .collect();
        {
            // Those added during the frame run from the next one.
            let mut added = self.frame_callbacks.borrow_mut();
            kept.append(&mut added);
            *added = kept;
        }
        if self.js_frame.replace(false) {
            self.control(|c| c.frame());
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        crate::global_shortcut::clear(self);
        crate::tray::clear(self);
        crate::media_session::clear(self);
        let key = self.key;
        crate::text_input::disposed(key);
        let _ = SURFACES.try_with(|s| s.borrow_mut().remove(&key));
    }
}

/// The payload of a `UrlScheme` event reporting `url`.
fn url_payload(url: String) -> EventPayload {
    EventPayload::Map(vec![(
        nsh_core::url_scheme::URL,
        nsh_core::PayloadValue::Str(url),
    )])
}

/// GLib's monotonic time in seconds, the clock GDK's frame times are on.
fn monotonic() -> f64 {
    glib::monotonic_time() as f64 / 1_000_000.0
}

/// Draws the canvases and starts the shader views that came into sight in
/// the frame that shows them, on the frame clock of `toplevel`: the root's
/// window, and each window the app opens, which has a clock of its own.
pub(crate) fn reveal_on_frames(toplevel: &gtk::Widget) {
    toplevel.connect_realize(|toplevel| {
        if let Some(clock) = toplevel.frame_clock() {
            clock.connect_layout(|_| {
                crate::canvas::reveal();
                crate::shader::reveal();
            });
        }
    });
}

/// The widget type a surface is shown in.
pub(crate) fn widget(surface: &Surface) -> gtk::Widget {
    surface.root.clone().upcast()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::gtk_test;

    /// A development session `nsh test --attach` drives keeps the model its
    /// steps see, but the app runs as it does for its user: only a test
    /// session (`nsh test --target linux`) takes the pointer over.
    #[cfg(feature = "dev")]
    #[test]
    fn an_attached_model_is_not_a_test() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            assert!(!surface.testing());
            let model = Arc::new(nsh_testing::agent::Model::default());
            surface.set_test_model(Some(model.clone()), false);
            assert!(surface.test_model.borrow().is_some());
            assert!(!surface.testing());
            surface.set_test_model(Some(model), true);
            assert!(surface.testing());
            surface.set_test_model(None, true);
            assert!(!surface.testing());
        });
    }

    /// Without frames (the root is in no window, as in a hidden one), a
    /// frame callback still runs by its deadline, and one that only draws
    /// is not run again.
    #[test]
    fn deadlines_are_kept_without_frames() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let calls = Rc::new(RefCell::new(Vec::new()));
            let seen = calls.clone();
            surface.add_frame_callback(move |_, now| {
                let mut seen = seen.borrow_mut();
                seen.push(now);
                match seen.len() {
                    1 => Next::At(now + 0.02),
                    2 => Next::Frame,
                    _ => Next::Done,
                }
            });
            assert!(gtk_test::wait_until(|| calls.borrow().len() >= 2));
            let times = calls.borrow().clone();
            assert!(times[1] >= times[0] + 0.02, "{times:?}");
            let until = Instant::now() + Duration::from_millis(200);
            gtk_test::wait_until(|| Instant::now() >= until);
            assert_eq!(calls.borrow().len(), 2, "drawing only, without frames");
        });
    }

    /// A slow frame is timed before a deadline it runs after (the frame
    /// clock's time lags the monotonic clock): the deadline is still the
    /// keeper's to run. Waiting for a frame instead re-armed its timer at
    /// once, at the default priority, for good: nothing below it ran again,
    /// neither the frame clock's paint nor what the engine sent.
    #[test]
    fn a_deadline_a_late_frame_did_not_reach_is_kept() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let calls = Rc::new(Cell::new(0));
            let seen = calls.clone();
            surface.add_frame_callback(move |_, now| {
                seen.set(seen.get() + 1);
                if seen.get() == 1 {
                    Next::At(now + 0.1)
                } else {
                    Next::Done
                }
            });
            // A frame timed half a second ago, as a slow frame's is: the
            // callback comes due 0.1 s after that, already past.
            surface.frame(monotonic() - 0.5, true);
            assert_eq!(calls.get(), 1);
            surface.keep_deadline();
            let below = Rc::new(Cell::new(false));
            let ran = below.clone();
            glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
                ran.set(true);
                glib::ControlFlow::Break
            });
            assert!(
                gtk_test::wait_until(|| calls.get() == 2),
                "the deadline the late frame did not reach ran"
            );
            assert!(
                gtk_test::wait_until(|| below.get()),
                "what runs below the default priority ran"
            );
        });
    }

    /// The frame clock may time a frame ahead of the monotonic clock: a
    /// callback added after such a frame is due at its time without having
    /// run, and while no frame comes (a window not shown) the keeper still
    /// runs it.
    #[test]
    fn a_callback_added_after_a_frame_timed_ahead_is_kept() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let ahead = monotonic() + 0.5;
            surface.frame(ahead, true);
            let called = Rc::new(Cell::new(false));
            let seen = called.clone();
            surface.add_frame_callback(move |_, _| {
                seen.set(true);
                Next::Done
            });
            assert_eq!(surface.last_frame.get(), ahead);
            assert_eq!(
                surface.keeper.get(),
                Some(ahead),
                "due at the last frame's time"
            );
            assert!(
                gtk_test::wait_until(|| called.get()),
                "the callback due at the last frame's time ran"
            );
        });
    }

    /// A frame ran since the keeper's timer was armed and stepped what was
    /// due: the keeper does not run it again.
    #[test]
    fn a_frame_run_since_the_keeper_was_armed_is_not_run_again() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let calls = Rc::new(Cell::new(0));
            let seen = calls.clone();
            // Due at once (the keeper's timer is armed), then drawing only.
            surface.add_frame_callback(move |_, _| {
                seen.set(seen.get() + 1);
                Next::Frame
            });
            surface.frame(monotonic(), true);
            assert_eq!(calls.get(), 1);
            let until = Instant::now() + Duration::from_millis(300);
            gtk_test::wait_until(|| Instant::now() >= until);
            assert_eq!(calls.get(), 1, "the frame that ran was not run again");
        });
    }

    /// An animation not started yet is due "now" whatever `now` is (the
    /// graph's deadline moves on with time): without frames, the keeper
    /// starts it and runs it to its end.
    #[test]
    fn a_timing_animation_starts_and_ends_without_frames() {
        use nsh_core::animation::{AnimationOp, Driver, Easing};
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            {
                let mut anim = surface.anim.borrow_mut();
                anim.apply(&MountItem::Animation(AnimationOp::CreateValue {
                    node: 1,
                    value: 0.0,
                }));
                anim.apply(&MountItem::Animation(AnimationOp::Start {
                    node: 1,
                    animation: 7,
                    driver: Driver::Timing {
                        to: 1.0,
                        duration_ms: 100.0,
                        easing: Easing::Linear,
                        delay_ms: 0.0,
                        frame_rate: None,
                    },
                }));
            }
            assert!(surface.anim.borrow().animating());
            surface.ensure_ticking();
            assert!(
                gtk_test::wait_until(|| !surface.anim.borrow().animating()),
                "the animation ended without frames"
            );
            assert_eq!(surface.anim.borrow().value(1), 1.0);
        });
    }

    /// A running spring is checked every 0.1 s after `now` (its deadline
    /// moves on with time): without frames, the keeper runs it until it
    /// settles.
    #[test]
    fn a_started_spring_settles_without_frames() {
        use nsh_core::animation::{AnimationOp, Driver};
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            {
                let mut anim = surface.anim.borrow_mut();
                anim.apply(&MountItem::Animation(AnimationOp::CreateValue {
                    node: 1,
                    value: 0.0,
                }));
                anim.apply(&MountItem::Animation(AnimationOp::Start {
                    node: 1,
                    animation: 7,
                    driver: Driver::Spring {
                        to: 1.0,
                        stiffness: 200.0,
                        damping: 20.0,
                        mass: 1.0,
                        velocity: None,
                        frame_rate: None,
                    },
                }));
            }
            // Started by a frame: from here its deadline is "checked again".
            surface.frame(monotonic(), true);
            assert!(surface.anim.borrow().animating());
            surface.ensure_ticking();
            assert!(
                gtk_test::wait_until(|| !surface.anim.borrow().animating()),
                "the spring settled without frames"
            );
            assert_eq!(surface.anim.borrow().value(1), 1.0);
        });
    }

    /// What the engine sends is taken while the main loop always has a
    /// paint due: frames that cost more than a refresh, one after another.
    #[test]
    fn the_engines_messages_are_taken_while_a_paint_is_always_due() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let (tx, rx) = crossbeam_channel::unbounded();
            let pending = Arc::new(AtomicBool::new(false));
            *surface.rx.borrow_mut() = Some(rx);
            *surface.pending.borrow_mut() = pending.clone();
            let sink = Sink {
                key: surface.key,
                tx,
                pending,
            };
            // A source at the frame clock's paint priority that is ready at
            // every turn of the loop, as the clock's own is while each frame
            // takes longer than the refresh interval.
            let painting = glib::idle_add_local_full(
                glib::Priority::from(gtk::gdk::PRIORITY_REDRAW as i32),
                || glib::ControlFlow::Continue,
            );
            // From another thread, as the engine's is: JS asks for a frame.
            std::thread::spawn(move || sink.request_frame())
                .join()
                .expect("the request is sent");
            let asked = gtk_test::wait_until(|| surface.js_frame.get());
            painting.remove();
            assert!(asked, "the request waited for the paints to end");
        });
    }

    /// A resize's wait applies the batch the frame is laid out with, and
    /// holds what would run other code inside GTK's allocation (an error
    /// here, as a task for the main thread would be) for the drain after the
    /// frame, which handles it before what followed it: the layout's report.
    #[test]
    fn a_resizes_wait_leaves_what_is_not_layout_to_the_next_drain() {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let (tx, rx) = crossbeam_channel::unbounded();
            let pending = Arc::new(AtomicBool::new(false));
            *surface.rx.borrow_mut() = Some(rx.clone());
            *surface.pending.borrow_mut() = pending.clone();
            let sink = Sink {
                key: surface.key,
                tx,
                pending,
            };
            let errors = Rc::new(Cell::new(0));
            let reported = errors.clone();
            *surface.on_error.borrow_mut() =
                Some(Box::new(move |_| reported.set(reported.get() + 1)));
            let size = Size::new(Points(300.0), Points(200.0));
            // From another thread, as the engine's is: on this one the
            // sink's wake drains at once.
            std::thread::spawn(move || {
                sink.submit(MountBatch {
                    items: vec![MountItem::Create {
                        id: 2,
                        kind: ViewKind::View,
                    }],
                });
                sink.report_error("the app failed");
                sink.resized(size);
            })
            .join()
            .expect("the engine's messages are sent");
            let deadline = Instant::now() + Duration::from_secs(5);
            surface.apply_until_laid_out(&rx, ROOT_ID, size, deadline);
            assert!(
                surface.mounter.borrow().views.contains_key(&2),
                "the batch was applied in the wait"
            );
            assert_eq!(errors.get(), 0, "the error waits for the drain");
            assert!(!surface.resize_late.get(), "the wait was not late");
            assert!(
                gtk_test::wait_until(|| errors.get() == 1),
                "the drain handled the error"
            );
            assert!(rx.is_empty(), "and the report after it");
            assert!(surface.held.borrow().is_empty());
        });
    }

    /// The engine's report of the last size asked of a root measures its
    /// answer, by its thread's instant, from the frame being ready to wait,
    /// and the batches applied since; a report of an older size measures
    /// neither.
    #[test]
    fn a_layout_report_measures_the_answer_and_its_batches() {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let size = Size::new(Points(300.0), Points(200.0));
            let older = Size::new(Points(296.0), Points(200.0));
            let asked = Instant::now();
            surface
                .resize_costs
                .borrow_mut()
                .asked
                .push((ROOT_ID, size, asked));
            surface.handle(Message::RootResized(
                ROOT_ID,
                older,
                asked + Duration::from_millis(1),
            ));
            assert_eq!(surface.resize_costs.borrow().answer, None);
            surface.handle(Message::Batch(MountBatch {
                items: vec![MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                }],
            }));
            surface.handle(Message::RootResized(
                ROOT_ID,
                size,
                asked + Duration::from_millis(2),
            ));
            let costs = surface.resize_costs.borrow();
            assert_eq!(costs.answer, Some(Duration::from_millis(2)));
            assert!(
                costs.apply.0.is_some_and(|a| a > Duration::ZERO),
                "the batch was measured"
            );
            assert!(costs.asked.is_empty());
            assert_eq!(costs.applied, Duration::ZERO);
        });
    }

    #[test]
    fn focus_command_in_same_batch_as_replacement_focuses_the_new_view() {
        use gtk::prelude::{GtkWindowExt, WidgetExt};
        use nsh_core::{Command, MountBatch, MountItem, ViewKind, ViewProps};

        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window = gtk_test::show(&surface);
            let focusable_props = |id| {
                let props = ViewProps {
                    focusable: Some(true),
                    ..Default::default()
                };
                MountItem::ViewProps {
                    id,
                    props: Box::new(props),
                }
            };

            // Mount and focus the initial view (id 2).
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
                    focusable_props(2),
                    MountItem::Frame {
                        id: 2,
                        frame: gtk_test::frame(0.0, 0.0, 100.0, 40.0),
                    },
                    MountItem::Command {
                        id: 2,
                        command: Command::Focus,
                    },
                ],
            });
            let first = gtk_test::view(&surface, 2);
            assert!(first.is_focus(), "initial view should hold focus");

            // Replace view 2 with view 3 in a single batch where Command::Focus arrives
            // before ViewProps/Delete, matching ElementRef::focus() during a swap.
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id: 3,
                        kind: ViewKind::View,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::Focus,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 3,
                        before: None,
                    },
                    focusable_props(3),
                    MountItem::Frame {
                        id: 3,
                        frame: gtk_test::frame(0.0, 0.0, 100.0, 40.0),
                    },
                    MountItem::Delete { id: 2 },
                ],
            });
            let replacement = gtk_test::view(&surface, 3);
            assert!(
                replacement.is_focus(),
                "replacement view should hold focus after same-batch swap, window focus={:?}",
                GtkWindowExt::focus(&window)
            );
        });
    }

    #[test]
    fn focus_then_select_all_on_existing_views_preserves_order() {
        use gtk::prelude::{GtkWindowExt, WidgetExt};
        use nsh_core::{
            AttributedText, Command, MountBatch, MountItem, TextLayout, ViewKind, ViewProps,
        };

        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window = gtk_test::show(&surface);
            let a_props = ViewProps {
                focusable: Some(true),
                ..Default::default()
            };
            let b_props = ViewProps {
                selectable_view: true,
                ..Default::default()
            };

            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::View,
                    },
                    MountItem::Create {
                        id: 3,
                        kind: ViewKind::View,
                    },
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::Text,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 3,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: 3,
                        child: 4,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id: 2,
                        props: Box::new(a_props),
                    },
                    MountItem::ViewProps {
                        id: 3,
                        props: Box::new(b_props),
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: gtk_test::frame(0.0, 0.0, 100.0, 40.0),
                    },
                    MountItem::Frame {
                        id: 3,
                        frame: gtk_test::frame(0.0, 50.0, 200.0, 40.0),
                    },
                    MountItem::Frame {
                        id: 4,
                        frame: gtk_test::frame(0.0, 0.0, 200.0, 40.0),
                    },
                    MountItem::Text {
                        id: 4,
                        text: Arc::new(AttributedText {
                            text: "Selectable text".into(),
                            ..Default::default()
                        }),
                        layout: TextLayout(Arc::new(())),
                        content: gtk_test::frame(0.0, 0.0, 200.0, 40.0),
                    },
                ],
            });

            // On existing targets, Focus(A) followed by SelectAll(B) must preserve command order
            // so B (not A) ends up focused.
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Command {
                        id: 2,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::SelectAll,
                    },
                ],
            });
            let a = gtk_test::view(&surface, 2);
            let b = gtk_test::view(&surface, 3);
            assert!(
                !a.is_focus(),
                "Focus(A) before SelectAll(B) must not steal focus back to A"
            );
            assert!(
                b.is_focus(),
                "SelectAll(B) after Focus(A) should hold focus on B, window focus={:?}",
                GtkWindowExt::focus(&window)
            );

            // Adding an unrelated Remove/Delete(C) in the same batch must not reorder
            // Focus(A) behind SelectAll(B).
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Command {
                        id: 3,
                        command: Command::ClearSelection,
                    },
                    MountItem::Create {
                        id: 5,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 5,
                        before: None,
                    },
                ],
            });
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Command {
                        id: 2,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::SelectAll,
                    },
                    MountItem::Remove { id: 5 },
                    MountItem::Delete { id: 5 },
                ],
            });
            assert!(
                !a.is_focus(),
                "Focus(A); SelectAll(B); Delete(C) must not steal focus back to A"
            );
            assert!(
                b.is_focus(),
                "Focus(A); SelectAll(B); Delete(C) should hold focus on B, window focus={:?}",
                GtkWindowExt::focus(&window)
            );

            // A genuinely deferred Focus must not steal focus back from the
            // selectable area containing the text targeted by SelectAll.
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Command {
                        id: 3,
                        command: Command::ClearSelection,
                    },
                    MountItem::Command {
                        id: 2,
                        command: Command::Focus,
                    },
                ],
            });
            assert!(a.is_focus());
            let props = ViewProps {
                focusable: Some(true),
                ..Default::default()
            };
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id: 6,
                        kind: ViewKind::View,
                    },
                    MountItem::Command {
                        id: 6,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 4,
                        command: Command::SelectAll,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 6,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id: 6,
                        props: Box::new(props),
                    },
                ],
            });
            assert!(crate::selectable_view::has_selection(&surface, &b));
            assert!(b.is_focus(), "the text selection keeps physical focus");
        });
    }

    #[test]
    fn focus_command_keeps_inline_insert_text_before_read_only_and_unrelated_delete() {
        use nsh_core::{Command, InputConfig, MountBatch, MountItem, ROOT_ID, ViewKind, ViewProps};

        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window = gtk_test::show(&surface);
            let a_props = ViewProps {
                focusable: Some(true),
                ..Default::default()
            };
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
                    MountItem::ViewProps {
                        id: 2,
                        props: Box::new(a_props),
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: gtk_test::frame(0.0, 0.0, 100.0, 40.0),
                    },
                    MountItem::Create {
                        id: 3,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 3,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 3,
                        frame: gtk_test::frame(0.0, 50.0, 200.0, 40.0),
                    },
                    MountItem::Input {
                        id: 3,
                        config: Box::new(InputConfig::default()),
                    },
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 4,
                        before: None,
                    },
                ],
            });

            // Focusing A while inserting text into B, making B read-only, and deleting
            // unrelated C in the same batch must run InsertText(B) inline before B becomes
            // read-only rather than deferring the edit past the config change.
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Command {
                        id: 2,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::InsertText("kept".into()),
                    },
                    MountItem::Input {
                        id: 3,
                        config: Box::new(InputConfig {
                            editable: false,
                            ..Default::default()
                        }),
                    },
                    MountItem::Remove { id: 4 },
                    MountItem::Delete { id: 4 },
                ],
            });

            let a = gtk_test::view(&surface, 2);
            let b = gtk_test::view(&surface, 3);
            let mut child = b.first_child();
            let mut text = None;
            while let Some(w) = child {
                if let Ok(editable) = w.clone().downcast::<gtk::Editable>() {
                    text = Some(editable.text().to_string());
                    break;
                }
                child = w.next_sibling();
            }
            assert_eq!(
                text.as_deref(),
                Some("kept"),
                "InsertText(B) must run inline before B becomes read-only"
            );
            assert!(
                a.is_focus(),
                "Focus(A) should hold focus after unrelated Delete(C), window focus={:?}",
                GtkWindowExt::focus(&window)
            );
        });
    }

    #[test]
    fn focus_a_then_focus_b_then_view_props_a_keeps_focus_on_b() {
        use nsh_core::{Command, MountBatch, MountItem, ROOT_ID, ViewKind, ViewProps};

        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window = gtk_test::show(&surface);
            let focusable = ViewProps {
                focusable: Some(true),
                ..Default::default()
            };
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
                    MountItem::ViewProps {
                        id: 2,
                        props: Box::new(focusable.clone()),
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: gtk_test::frame(0.0, 0.0, 100.0, 40.0),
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
                    MountItem::ViewProps {
                        id: 3,
                        props: Box::new(focusable.clone()),
                    },
                    MountItem::Frame {
                        id: 3,
                        frame: gtk_test::frame(0.0, 50.0, 100.0, 40.0),
                    },
                ],
            });

            // 1. Ready target A (GTK is_focusable() is still false until focused) followed by
            //    Focus(B) and ViewProps(A, still focusable): A must focus inline before B and
            //    must not be deferred past Focus(B) to steal focus back.
            let a = gtk_test::view(&surface, 2);
            let b = gtk_test::view(&surface, 3);
            assert!(
                !a.is_focusable() && crate::key_focus::is_stop(&a),
                "mounted stop A starts with GTK is_focusable() == false"
            );
            let focus_log: Rc<RefCell<Vec<NodeId>>> = Rc::new(RefCell::new(Vec::new()));
            let log_ref = focus_log.clone();
            window.connect_focus_widget_notify(move |win| {
                if let Some(widget) = GtkWindowExt::focus(win)
                    && let Ok(view) = widget.downcast::<crate::view::NshView>()
                {
                    log_ref.borrow_mut().push(view.id());
                }
            });
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Command {
                        id: 2,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::Focus,
                    },
                    MountItem::ViewProps {
                        id: 2,
                        props: Box::new(focusable.clone()),
                    },
                ],
            });
            assert_eq!(
                *focus_log.borrow(),
                vec![2, 3],
                "ready A must focus inline before B"
            );
            assert!(
                !a.is_focus() && b.is_focus(),
                "Focus(A); Focus(B); ViewProps(A) must keep focus on B, window focus={:?}",
                GtkWindowExt::focus(&window)
            );

            // 2. Genuinely deferred Focus(C) superseded by Focus(B) before C is mounted:
            //    newer focus intent on B must not be overridden when C finishes mounting.
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::View,
                    },
                    MountItem::Command {
                        id: 4,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::Focus,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 4,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id: 4,
                        props: Box::new(focusable.clone()),
                    },
                    MountItem::Frame {
                        id: 4,
                        frame: gtk_test::frame(0.0, 100.0, 100.0, 40.0),
                    },
                ],
            });
            let c = gtk_test::view(&surface, 4);
            assert!(
                !c.is_focus() && b.is_focus(),
                "deferred Focus(C) superseded by Focus(B) must keep focus on B, window focus={:?}",
                GtkWindowExt::focus(&window)
            );

            // 3. Deferred Focus(D) must survive an unrelated Blur(B) and a no-op SelectAll(B)
            //    on non-input B, then focus D once D finishes mounting.
            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id: 5,
                        kind: ViewKind::View,
                    },
                    MountItem::Command {
                        id: 5,
                        command: Command::Focus,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::Blur,
                    },
                    MountItem::Command {
                        id: 3,
                        command: Command::SelectAll,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 5,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id: 5,
                        props: Box::new(focusable),
                    },
                    MountItem::Frame {
                        id: 5,
                        frame: gtk_test::frame(0.0, 150.0, 100.0, 40.0),
                    },
                ],
            });
            let d = gtk_test::view(&surface, 5);
            assert!(
                d.is_focus() && !b.is_focus(),
                "deferred Focus(D) must survive unrelated Blur(B) and no-op SelectAll(B), window focus={:?}",
                GtkWindowExt::focus(&window)
            );

            let props = ViewProps {
                focusable: Some(true),
                ..Default::default()
            };
            let pending_button = |id, command| MountBatch {
                items: vec![
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Command {
                        id,
                        command: Command::Focus,
                    },
                    command,
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props.clone()),
                    },
                    MountItem::Frame {
                        id,
                        frame: gtk_test::frame(0.0, 0.0, 100.0, 40.0),
                    },
                ],
            };
            let command = |id, command| MountItem::Command { id, command };

            // Dismissing the keyboard only blurs an editor. It must not
            // swallow an already-requested focus on a newly mounted button.
            surface.apply(&pending_button(6, command(ROOT_ID, Command::Blur)));
            assert!(gtk_test::view(&surface, 6).is_focus());

            surface.apply(&MountBatch {
                items: vec![
                    MountItem::Create {
                        id: 7,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 7,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 7,
                        frame: gtk_test::frame(100.0, 0.0, 100.0, 30.0),
                    },
                    MountItem::Input {
                        id: 7,
                        config: Box::default(),
                    },
                ],
            });
            let field = gtk_test::view(&surface, 7);
            let editor = crate::text_input::editor(&field).expect("the input has a native editor");
            assert!(gtk_test::wait_until(|| editor.is_mapped()));
            surface.apply(&pending_button(8, command(7, Command::AccessibilityFocus)));
            assert!(
                GtkWindowExt::focus(&window).is_some_and(|w| w.is_ancestor(&field)),
                "accessibility focus on an editor takes physical focus"
            );
        });
    }

    #[test]
    fn answer_budget_gives_idle_windows_more_headroom_than_animating_ones() {
        // 144 Hz (6_944 us): animating stays at 40% (2_777 us); idle gets 75% (~5_208 us).
        assert_eq!(
            answer_budget_for(6_944, true),
            Duration::from_micros(6_944 * 2 / 5)
        );
        assert_eq!(
            answer_budget_for(6_944, false),
            Duration::from_micros(6_944 * 3 / 4)
        );
        // 60 Hz (16_667 us): animating caps at 3 ms; idle caps at 6 ms.
        assert_eq!(answer_budget_for(16_667, true), Duration::from_millis(3));
        assert_eq!(answer_budget_for(16_667, false), Duration::from_millis(6));
        // 240 Hz (4_167 us): animating stays at 40%; idle floors at 4 ms.
        assert_eq!(
            answer_budget_for(4_167, true),
            Duration::from_micros(4_167 * 2 / 5)
        );
        assert_eq!(answer_budget_for(4_167, false), Duration::from_millis(4));
        // Unknown refresh (0): 3 ms animating, 6 ms idle.
        assert_eq!(answer_budget_for(0, true), Duration::from_millis(3));
        assert_eq!(answer_budget_for(0, false), Duration::from_millis(6));
    }

    /// A resize waits only in a frame expected to stay within the frame
    /// budget, and only as long as the budget leaves: the figures are the
    /// bench's, a 2,000-paragraph list's and the same with a large terminal
    /// (debug build, 60 Hz).
    #[test]
    fn a_resize_waits_only_in_a_frame_expected_to_stay_within_budget() {
        let us = Duration::from_micros;
        let costs = |answer, apply, frame| ResizeCosts {
            answer: Some(us(answer)),
            apply: Cost(Some(us(apply))),
            frame: Cost(Some(us(frame))),
            ..ResizeCosts::default()
        };
        let budget = answer_budget_for(16_667, true);
        assert_eq!(
            ResizeCosts::default().wait(budget),
            None,
            "nothing was measured yet"
        );
        assert_eq!(costs(900, 200, 3_000).wait(budget), Some(budget));
        assert_eq!(
            costs(3_000, 1_000, 4_400).wait(budget),
            None,
            "the large terminal's frame would take 8.4 ms"
        );
        // A quick engine and a costly frame: the wait gets what is left.
        assert_eq!(
            costs(1_000, 500, 5_000).wait(budget),
            Some(FRAME_BUDGET - FRAME_MARGIN - us(5_500))
        );
        assert_eq!(
            costs(1_000, 1_000, 6_000).wait(budget),
            None,
            "7 ms leave too little"
        );
    }

    /// A cost follows a rise at once and a fall slowly.
    #[test]
    fn a_resize_cost_rises_at_once_and_falls_by_a_sixteenth() {
        let ms = Duration::from_millis;
        let mut cost = Cost::default();
        cost.measured(ms(1));
        assert_eq!(cost, Cost(Some(ms(1))));
        cost.measured(ms(4));
        assert_eq!(cost, Cost(Some(ms(4))));
        cost.measured(ms(1));
        assert_eq!(cost, Cost(Some(ms(4) - ms(4) / 16)));
        for _ in 0..64 {
            cost.measured(ms(1));
        }
        assert_eq!(cost, Cost(Some(ms(1))));
    }
}
