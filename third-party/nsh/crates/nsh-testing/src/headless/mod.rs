//! Headless runs: an app on an engine with no platform, driven by steps a
//! user's hands would take, its mount batches seen as they come.
//!
//! [`Headless`] is the driver: it starts an app on an engine with display
//! frames at 60 Hz ([`start`]), applies its batches to a model of the
//! native views ([`Screen`]) and takes steps on what they show, named by
//! selectors (`id:save`, `label:Close`, `text:+1`, `view:12`, or a bare
//! string): [`Headless::press`], [`Headless::type_text`],
//! [`Headless::submit`], [`Headless::scroll`], [`Headless::wait`],
//! [`Headless::wait_for`]. Each step delivers the events a platform
//! would, in its order, and fails with what is on screen when it cannot
//! be taken or when the app throws. An observer ([`Headless::observe`])
//! sees every batch with the step it came in ([`print_batch`] prints it as
//! `nsh test --trace` does). [`StubNetwork`] and
//! [`MemoryStorage`](crate::MemoryStorage) stand in for the device's
//! network and storage.
//!
//! On a manual clock (`EngineConfig::clock`) the app's time moves only as
//! the driver moves it: display frames come at once, one frame's time
//! apart, while the app asks for them or a native animation that ends by
//! itself runs (so steps finish animations without waiting for them),
//! [`Headless::wait`] and a long press move the clock by their time, and
//! [`Headless::run_for`] / [`Headless::fast_forward`] move it as a test
//! says. A step there settles as soon as the engine says it is idle
//! ([`EngineControl::flush`]), without waiting for a quiet window unless a
//! request is in flight or work keeps coming. A wait for what the app shows
//! ([`Headless::wait_until`], [`Headless::wait_for`]) moves the clock a
//! display frame at a time, looking after each frame, by its timeout at
//! most; it also waits that long in real time for work from outside the app.
//! Native animations that loop forever (a spinner) run in the background on
//! either clock: their values move with the app's time, and no step or wait
//! waits for them (nor moves a manual clock for them).
//!
//! `nsh test` runs apps this way (feature `js`: [`crate::run_file`]),
//! printing the batches under their steps with `--trace`; so do Rust tests
//! of an app's crate, which need no QuickJS for a Rust root.

mod animation;
mod audio;
mod browser;
mod engine_panic;
mod keyboard;
#[cfg(feature = "live")]
mod live;
mod menus;
mod net;
mod pointer;
mod selection;
mod touches;
mod windows;

pub use audio::AudioCall;
pub use browser::{Browser, HistoryEntry};
mod stub;

use std::{
    io::Write,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use nsh_core::{
    AlertDialogRequest, ApproxTextEngine, Command, DialogButtonStyle, EventKind, EventPayload,
    MountBatch, MountItem, NodeId, PayloadValue, Point, Points, PressEvent, ROOT_ID, Size,
    SubmitBehavior, TextEngine,
    geometry::{point, px},
    platform::{InputModality, Os},
    text_edit::{char_len, clip_chars},
};
use nsh_engine::{
    AppError, AppErrorKind, Clock, Engine, EngineConfig, EngineControl, Environment, MountSink,
};

use self::animation::{Animator, FRAME};
#[cfg(feature = "live")]
pub use self::live::UreqNetwork;
pub use self::{
    net::DirectoryAssets,
    stub::{RecordingNetwork, StubHandler, StubNetwork, StubReply, StubResponse, StubRoute},
};
use crate::{
    failure,
    screen::{Back, Pick, Screen, SystemBar},
    selector::Selector,
};

/// How long [`Headless::wait_for`] and [`Headless::wait_until`] wait by
/// default, and a first render at most.
pub const WAIT: Duration = Duration::from_secs(5);
/// How long the app must render nothing after a step for it to be done.
const QUIET: Duration = Duration::from_millis(100);

/// How long a look of [`Headless::next_frame`] waits in real time on a
/// paused clock ([`Headless::pause_clock`]), as `waitUntil` looks on the
/// system's clock.
const PAUSED_LOOK: Duration = Duration::from_millis(50);
/// How long a step waits for the app to be quiet at most: an app with a
/// running timer or animation never is.
const SETTLE: Duration = Duration::from_secs(2);
/// How long a step on a manual clock waits in real time for an engine still
/// running what the step sent it (on a loaded host that can take more than
/// [`SETTLE`]). Nothing on that clock moves meanwhile, so the wait does not
/// end at [`SETTLE`]; an engine busy this long fails the step.
const BUSY: Duration = Duration::from_secs(30);
/// How long [`Headless::idle`] may take at most.
const MAX_IDLE: Duration = Duration::from_secs(10);
/// How far a scroll moves per display frame, in points.
const SCROLL_STEP: Points = Points(10.0);
/// On a manual clock: how long a wait looks in real time for batches
/// between two of its frames, for what the app's clock does not bring (a
/// response a test's function gives).
const FRAME_LOOK: Duration = Duration::from_millis(1);
/// On a manual clock: how far a wait moves the clock between two looks. A
/// display frame would cost a round trip every 16 ms of the app's time
/// (ten seconds: 625 of them); animations still run on the way.
const WAIT_STEP: Duration = Duration::from_millis(100);

struct ChannelSink {
    batches: Sender<MountBatch>,
    errors: Sender<AppError>,
    /// Set once the engine runs; drives `requestAnimationFrame` at 60 Hz.
    control: Arc<OnceLock<EngineControl>>,
    /// On a manual clock: the engine asked for a frame, which the driver
    /// gives it when it moves the clock ([`Headless`]).
    wanted: Option<Arc<AtomicBool>>,
    /// On the system's clock: frames asked for and not yet given.
    frames: Arc<AtomicUsize>,
    /// Why the engine stopped, once its thread panicked ([`Drop`]).
    stopped: Arc<OnceLock<String>>,
}

impl Drop for ChannelSink {
    /// The engine owns its sink on its thread: dropped while that thread
    /// unwinds, the engine is gone. Recorded before the channels close, so
    /// a driver that finds them closed finds why too.
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self
                .stopped
                .set(engine_panic::failure(engine_panic::take()));
        }
    }
}

impl MountSink for ChannelSink {
    fn submit(&self, batch: MountBatch) {
        let _ = self.batches.send(batch);
    }

    fn report(&self, error: &AppError) {
        let _ = self.errors.send(error.clone());
    }

    fn request_frame(&self) {
        if let Some(wanted) = &self.wanted {
            wanted.store(true, Ordering::Relaxed);
            return;
        }
        let control = self.control.clone();
        let frames = self.frames.clone();
        frames.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(FRAME);
            if let Some(control) = control.get() {
                control.frame();
            }
            frames.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Starts `config`'s app on an engine with no platform that gets display
/// frames at 60 Hz while it asks for them, as on screen (timers,
/// animations and what waits for a frame run), laying text out with
/// [`ApproxTextEngine`]: the engine, and the batches it sends.
pub fn start(config: EngineConfig) -> std::io::Result<(Engine, Receiver<MountBatch>)> {
    launch(config, Vec::new(), || ApproxTextEngine, None)
        .map(|launched| (launched.engine, launched.batches))
}

/// A started engine and what it sends.
struct Launched {
    engine: Engine,
    batches: Receiver<MountBatch>,
    errors: Receiver<AppError>,
    /// On a manual clock: it asked for a frame.
    wanted: Option<Arc<AtomicBool>>,
    /// On the system's clock: frames asked for and not yet given.
    frames: Arc<AtomicUsize>,
    /// Why the engine stopped, once it did (`ChannelSink::stopped`).
    stopped: Arc<OnceLock<String>>,
}

/// Reports `url` as a link the system handed the app.
fn send_url_scheme(control: &nsh_engine::EngineControl, url: &str) {
    control.dispatch_event(ROOT_ID, EventKind::UrlScheme, link_payload(url));
}

/// The root's `UrlScheme` payload of `url`, a link the system handed the
/// app.
fn link_payload(url: &str) -> EventPayload {
    EventPayload::Map(vec![(
        nsh_core::url_scheme::URL,
        PayloadValue::Str(url.to_owned()),
    )])
}

/// The header bar `config`'s platform draws over its stacks' screens,
/// placing their header items in it: only iOS and Android draw one;
/// elsewhere a page's `header` sits at its top as wide as the window, as
/// those backends configure the engine.
fn system_bar(config: &EngineConfig) -> Option<SystemBar> {
    let os = config.environment.os;
    matches!(os, Os::Ios | Os::Android).then_some(SystemBar {
        heights: config.header_heights,
        toolbar: os == Os::Android,
    })
}

/// [`start`], the platform reporting `displays` before the app first
/// renders, laying text out with the engine `text_engine` makes; `link`:
/// the root's `UrlScheme` event that launched it (a link, a page's
/// address), there before the app's code runs (as a platform sends it).
fn launch<M, F>(
    mut config: EngineConfig,
    displays: Vec<nsh_core::desktop::Display>,
    text_engine: F,
    link: Option<EventPayload>,
) -> std::io::Result<Launched>
where
    M: TextEngine + 'static,
    F: FnOnce() -> M + Send + 'static,
{
    if system_bar(&config).is_none() {
        config.header_heights = nsh_core::NO_NATIVE_HEADER;
    }
    let (batches, batches_rx) = crossbeam_channel::unbounded();
    let (errors, errors_rx) = crossbeam_channel::unbounded();
    let control = Arc::new(OnceLock::new());
    let wanted = config.clock.is_manual().then(Arc::default);
    let frames = Arc::new(AtomicUsize::new(0));
    let stopped = Arc::new(OnceLock::new());
    let sink = ChannelSink {
        batches,
        errors,
        control: control.clone(),
        wanted: wanted.clone(),
        frames: frames.clone(),
        stopped: stopped.clone(),
    };
    // Made on the engine's thread: its panics are kept for the sink.
    let text_engine = move || {
        engine_panic::watch_this_thread();
        text_engine()
    };
    let engine = Engine::start_with(config, text_engine, sink, |control| {
        // Steps reach every view of a page, below its fold too.
        control.set_content_culling(false);
        if !displays.is_empty() {
            control.set_displays(displays);
        }
        if let Some(payload) = link {
            control.dispatch_event(ROOT_ID, EventKind::UrlScheme, payload);
        }
    })?;
    let _ = control.set(engine.control());
    Ok(Launched {
        engine,
        batches: batches_rx,
        errors: errors_rx,
        wanted,
        frames,
        stopped,
    })
}

/// Sees each batch a [`Headless`] applies, with the step it came in.
type Observer = Box<dyn FnMut(&str, &MountBatch) + Send>;

/// Answers a dialog ([`Headless::on_dialog`]).
type DialogHandler = Box<dyn FnMut(&AlertDialogRequest) -> DialogAnswer + Send>;

/// Takes the app's `nsh/host` calls ([`Headless::on_host_call`]): their
/// id, the host's function and its argument.
#[cfg(feature = "js")]
type HostCalls = Box<dyn FnMut(u64, &str, &nsh_core::JsonValue) + Send>;
#[cfg(feature = "js")]
type HostPosts = Box<dyn FnMut(&str, &nsh_core::JsonValue) + Send>;

/// The answer to a dialog (`AlertDialog.show`, an action sheet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAnswer {
    /// Press the button with this text (its text field, if any, keeps the
    /// text it started with).
    Press(String),
    /// Type `text` into its text field ([`Dialog::input`]), replacing what
    /// the field holds, then press the button `button`.
    TypeAndPress {
        /// What the field holds when the button is pressed.
        text: String,
        /// The text of the button to press.
        button: String,
    },
    /// Close it without a button (tapping outside, the back button).
    Dismiss,
}

/// Answers a pick: the files the user picks for the request (none: the
/// picker cancelled).
type PickHandler =
    Box<dyn FnMut(&nsh_core::picker::Pick) -> Vec<nsh_core::picker::PickedFile> + Send>;

/// Who answers the picks a step asks for.
enum Picks {
    /// Cancelled: no files.
    Default,
    /// A test's handler.
    Handler(PickHandler),
    /// The caller, after the step ([`Headless::answer_pick`]).
    Caller,
}

/// Who answers the dialogs a step shows.
enum Dialogs {
    /// [`default_answer`].
    Default,
    /// A test's handler.
    Handler(DialogHandler),
    /// The caller, after the step ([`Headless::answer_dialog`]).
    Caller,
}

/// What [`Headless::pump`] saw.
enum Pumped {
    /// A batch, applied, or a stub route's function answered: something
    /// came, so the caller looks again. From
    /// [`Headless::pump_unframed`], also a frame the app came to want.
    Batch,
    /// The app threw.
    Error,
    /// The deadline passed, or a frame on the manual clock brought
    /// nothing.
    Timeout,
    /// The app left: nothing more comes.
    Exited,
}

/// How [`Headless::wait_for_route_answers`] ended.
enum RouteWait {
    /// No stub route function owed an answer.
    NoneOwed,
    /// Every owed answer came; what they set off has not run yet.
    Answered,
    /// An answer was still owed at the deadline.
    TimedOut,
    /// The engine's error channel closed: the engine stopped.
    Stopped,
}

/// How soon a press follows the last on the same view to count as its next
/// click: the platforms' default double-click time.
const CLICK_INTERVAL: Duration = Duration::from_millis(500);

/// How far a press may land from the last, along each axis, to count as
/// its next click: GTK's default double-click distance, and the iOS
/// backend's `CLICK_DISTANCE`.
const CLICK_DISTANCE: f32 = 5.0;

/// An app on a headless engine ([`start`]) and what it shows ([`Screen`]),
/// driven by steps: press views, type into inputs, scroll, go back, wait
/// for what it shows.
///
/// ```ignore
/// let mut app =
///     Headless::start(EngineConfig::new(crate::windowed_root::<my_app::App>())).unwrap();
/// app.wait_for("Count: 0")?;
/// app.press("Tap")?;
/// app.wait_for("Count: 1")?;
/// ```
///
/// A step takes the batches that came since the last one first (they
/// belong to it), then names itself the step of the batches that follow:
/// what [`Headless::observe`] sees. Steps that act on the app return once
/// it rendered nothing for 100 ms and no native animation runs that ends
/// by itself (2 s at most; on a manual clock, once the engine is idle,
/// [`Headless::settle`]), and fail when the app threw meanwhile (an exception that
/// escaped a callback, a bundle that did not load, a VM that was stopped)
/// or asked what only a real platform answers (an image from the
/// clipboard).
///
/// It plays the platform's part the NSH protocol defines and nothing
/// else: the native animation graph runs frame by frame (nsh-core's `animation`),
/// a back pops screens and closes modals, dialogs are answered (by the
/// test, else [`default_answer`]), the clipboard holds text, a page's
/// browser history is kept as the web keeps it
/// ([`Headless::start_at_page`], [`Headless::browser`]), and `nsh test`'s
/// web page host answers `nsh/host` calls. Images are
/// not loaded: no `onLoad` comes, nor an error unless the test fails the
/// image ([`Headless::fail_images`]), and `Image.getSize` /
/// `Image.prefetch` fail.
///
/// The native modules of the app's sets answer with their fakes
/// ([`nsh_core::fake`]), which may stand in process-wide: an app whose sets
/// give fakes waits to start until the apps running with other fakes are
/// dropped, so two such apps never overlap in one process (two `#[test]`s
/// that each launch theirs take turns). Apps started with the same fakes,
/// clones of one registry, run together and share them. A thread holding an
/// app with fakes must not start one with others: it would wait for itself.
pub struct Headless {
    engine: Engine,
    /// The stub network's answers still to come, and its route functions'
    /// answers as they come ([`Headless::watch_stub`]).
    stub: Option<(Arc<stub::Awaited>, Receiver<()>)>,
    batches: Receiver<MountBatch>,
    errors: Receiver<AppError>,
    /// The app's errors seen while waiting, for the next check.
    seen: Vec<AppError>,
    /// The modifier keys held down (`keyboard.down`), which presses,
    /// drags and hovers carry.
    held: nsh_core::keymap::Modifiers,
    /// The modals presented on a desktop or the web, oldest first, each
    /// with the input or Tab stop that had the keyboard focus under it
    /// when it came, which gets it back when the modal goes
    /// ([`Headless::modals_closed`]).
    focus_before: Vec<(NodeId, Option<NodeId>)>,
    /// The finger a `dragAndHold` left down, until `drop()`.
    finger: Option<pointer::Finger>,
    /// The fingers `touch` steps put down, in the order they went down.
    touches: Vec<touches::HeldTouch>,
    /// The selection of the selectable view the mouse last pressed in.
    selection: Option<selection::AreaSelection>,
    screen: Screen,
    animator: Animator,
    dialogs: Dialogs,
    /// Who answers the picks.
    picks: Picks,
    /// The color the user picks on the screen ([`Headless::on_screen_color`]).
    screen_color: Option<nsh_core::Hsla>,
    /// The paths the user picks in the open dialog
    /// ([`Headless::on_open_dialog`]).
    picked_paths: Vec<std::path::PathBuf>,
    /// The path the user chooses in the save dialog
    /// ([`Headless::on_save_dialog`]).
    save_path: Option<std::path::PathBuf>,
    /// The URLs whose images fail to load ([`Headless::fail_images`]).
    failing_images: Vec<stub::Url>,
    /// The URLs that fail to open ([`Headless::fail_open_urls`]).
    failing_url_opens: Vec<stub::Url>,
    /// The stand-ins the app's sets give headless runs, by name, installed
    /// when the app started ([`Headless::call_fake`]).
    fakes: Vec<(&'static str, Arc<dyn nsh_core::fake::Fake>)>,
    /// The speaker the app plays to; `None` when the config gave its own
    /// (`EngineConfig::audio`).
    audio: Option<audio::FakeAudio>,
    step: String,
    applied: u64,
    /// How many times finished native animations were reported to the
    /// engine: what their ends set off (a sheet that leaves once its slide
    /// out ends) is work it has not run yet when the report goes.
    reported: u64,
    /// The app left (`process.exit`, `Command::ExitApp`): no more batches
    /// come, and waits end.
    exited: bool,
    /// Why the manual clock can no longer be trusted: a move the engine
    /// took up did not finish, so it may still move the clock under a later
    /// step. Every step fails from then on (`check`).
    clock_lost: Option<String>,
    /// The last flush got no answer by its deadline: the engine was still
    /// running what it was sent ([`Headless::flush_until_due`]).
    flush_timed_out: bool,
    /// The last wait on a manual clock ended while the engine was still
    /// running what the step sent it, [`BUSY`] on: the step fails.
    busy_cut: bool,
    /// Why the step's clock move did not happen: the engine took it up
    /// neither in [`MAX_IDLE`] (it was busy, or stalled), so it was
    /// withdrawn and the clock stayed. The step fails with it (`check`).
    clock_stalled: Option<String>,
    /// Why the engine stopped: its thread panicked. Every step fails with
    /// it from then on (`check`), and no wait waits for the engine.
    stopped: Arc<OnceLock<String>>,
    /// A step failed with `stopped`.
    stop_reported: bool,
    /// The test paused the manual clock ([`Headless::pause_clock`]): only
    /// its explicit steps move it.
    clock_paused: bool,
    /// How long a move of the manual clock is waited for before it is
    /// withdrawn ([`MAX_IDLE`]).
    clock_wait: Duration,
    /// How much longer a move the engine took up by then is waited for
    /// before the clock is lost ([`MAX_IDLE`]).
    clock_grace: Duration,
    /// The surface's environment and size, as the platform last reported.
    environment: Environment,
    viewport: Size<Points>,
    observer: Option<Observer>,
    /// The app's clock.
    clock: Clock,
    /// The origin of the input's timestamps ([`Headless::event_time`]):
    /// the app's time when the driver started.
    epoch: nsh_core::time::Instant,
    /// On a manual clock: the engine asked for a frame.
    wanted: Option<Arc<AtomicBool>>,
    /// On the system's clock: frames the engine asked for, not yet given.
    frames: Arc<AtomicUsize>,
    /// The app's `nsh/host` calls handed to the test so far: their answer
    /// comes from elsewhere, so a step that made one waits for the batches
    /// to stop, as for a request in flight.
    host_calls_sent: u64,
    /// The embedding app's channel with the app (`EngineConfig::host`),
    /// which the test plays.
    host: nsh_engine::HostChannel,
    /// The last press: its view, when, where (in the root) and its click
    /// count, for counting a double press as the platforms do
    /// ([`CLICK_INTERVAL`], [`CLICK_DISTANCE`]).
    last_press: Option<(NodeId, nsh_core::time::Instant, Point<Points>, u32)>,
    /// Where the app's `nsh/host` calls go (the web page's host).
    #[cfg(feature = "js")]
    host_calls: Option<HostCalls>,
    #[cfg(feature = "js")]
    host_posts: Option<HostPosts>,
    /// The app's windows, on a desktop ([`windows`]); `None` elsewhere, and
    /// when the config gives its own windows (`EngineConfig::windows`).
    windows: Option<windows::Windows>,
    /// The page's history, for an app started at a page's address
    /// ([`Headless::start_at_page`]).
    history: Option<browser::History>,
    /// Isolated `<PluginSurface>` slots hosted by this headless run, retaining
    /// props across `Remove` -> `Insert` re-attachments while stopping the
    /// child VM immediately on `Remove`.
    plugin_surfaces: std::collections::HashMap<NodeId, HeadlessPluginSurfaceSlot>,
    /// Safe UI sets (`nsh/base` only) forwarded into child `<PluginSurface>` VMs.
    plugin_ui_sets: Vec<nsh_core::element::Registry>,
    /// The app's turn to have its fakes installed, while its sets give
    /// any; last, so it ends after the engine stopped.
    _fakes_turn: Option<FakesTurn>,
}

struct HeadlessPluginSurfaceSlot {
    props: Option<nsh_core::PluginSurfaceProps>,
    props_dirty: bool,
    size: Option<Size<Points>>,
    running: Option<HeadlessPluginSurface>,
}

struct HeadlessPluginSurface {
    engine: Engine,
    batches: Receiver<MountBatch>,
    errors: Receiver<AppError>,
    screen: Screen,
    size: Size<Points>,
}

struct HeadlessBridgeSink {
    control: EngineControl,
    id: NodeId,
}

impl nsh_core::space_bridge::SpaceBridgeSink for HeadlessBridgeSink {
    fn post_message(&self, data: nsh_core::JsonValue) {
        self.control
            .dispatch_event(self.id, EventKind::Message, EventPayload::Json(data));
    }

    fn post_binary(&self, bytes: Vec<u8>) {
        self.control
            .dispatch_event(self.id, EventKind::Binary, EventPayload::Binary(bytes));
    }
}

/// The fakes installed for the headless apps running in the process, and
/// how many apps run with them; `None` while none does.
struct FakesInUse {
    fakes: Vec<Arc<dyn nsh_core::fake::Fake>>,
    apps: usize,
}

static FAKES_IN_USE: Mutex<Option<FakesInUse>> = Mutex::new(None);
/// Signalled when the last app with the fakes in use is gone.
static FAKES_FREED: Condvar = Condvar::new();

/// A headless app's turn to have `fakes` installed
/// ([`Headless`]): taken before they install, given back when the app is
/// dropped.
struct FakesTurn;

impl FakesTurn {
    /// Waits until no app runs with other fakes than `fakes` (the same
    /// instances, in the same order), then counts the app among those
    /// running with them; `true` with it when no app ran with them, so
    /// they are installed now (an app joining others shares their state).
    /// `None` for no fakes: such an app needs no turn.
    fn take(fakes: &[(&'static str, Arc<dyn nsh_core::fake::Fake>)]) -> Option<(FakesTurn, bool)> {
        if fakes.is_empty() {
            return None;
        }
        let same = |in_use: &FakesInUse| {
            in_use.fakes.len() == fakes.len()
                && in_use
                    .fakes
                    .iter()
                    .zip(fakes)
                    .all(|(a, (_, b))| Arc::ptr_eq(a, b))
        };
        let mut state = FAKES_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        let first = loop {
            match &mut *state {
                None => {
                    *state = Some(FakesInUse {
                        fakes: fakes.iter().map(|(_, fake)| fake.clone()).collect(),
                        apps: 1,
                    });
                    break true;
                }
                Some(in_use) if same(in_use) => {
                    in_use.apps += 1;
                    break false;
                }
                Some(_) => {
                    state = FAKES_FREED.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        };
        Some((FakesTurn, first))
    }
}

impl Drop for FakesTurn {
    fn drop(&mut self) {
        let mut state = FAKES_IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(in_use) = &mut *state {
            in_use.apps -= 1;
            if in_use.apps == 0 {
                *state = None;
                FAKES_FREED.notify_all();
            }
        }
    }
}

impl Headless {
    /// Starts `config`'s app ([`start`]).
    pub fn start(config: EngineConfig) -> std::io::Result<Headless> {
        Self::launched_with(config, || ApproxTextEngine, None, false)
    }

    /// Starts `config`'s app as the link `url` launches it: the app's
    /// first `UrlScheme.url()` reads it, and its first `open` listener
    /// gets it.
    pub fn start_with_link(config: EngineConfig, url: &str) -> std::io::Result<Headless> {
        Self::launched_with(config, || ApproxTextEngine, Some(link_payload(url)), false)
    }

    /// Starts `config`'s app as `open()` does when the test gave the
    /// viewport's size (`width` and `height`): on a desktop, the app's
    /// first window of kind `Normal` opens at that size, not at its
    /// `defaultSize`. `link` as [`Headless::start_with_link`]'s.
    #[cfg(any(feature = "js", test))]
    pub(crate) fn start_sized(
        config: EngineConfig,
        link: Option<&str>,
    ) -> std::io::Result<Headless> {
        Self::launched_with(config, || ApproxTextEngine, link.map(link_payload), true)
    }

    /// Starts `config`'s app laying text out with the engine
    /// `text_engine` makes (on the engine's thread) instead of
    /// [`ApproxTextEngine`]: a platform's, for sizes as on screen.
    pub fn start_with_text_engine<M, F>(
        config: EngineConfig,
        text_engine: F,
    ) -> std::io::Result<Headless>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
    {
        Self::launched_with(config, text_engine, None, false)
    }

    fn launched_with<M, F>(
        mut config: EngineConfig,
        text_engine: F,
        link: Option<EventPayload>,
        window_at_viewport: bool,
    ) -> std::io::Result<Headless>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
    {
        // Before the app runs: its modules answer with their fakes, never
        // with the machine's devices (a microphone), once no app runs with
        // other fakes (they may stand in process-wide).
        let fakes: Vec<_> = config
            .ui_sets
            .iter()
            .flat_map(nsh_core::element::Registry::fakes)
            .collect();
        for (n, (name, _)) in fakes.iter().enumerate() {
            assert!(
                fakes[..n].iter().all(|(other, _)| other != name),
                "two fakes are named `{name}`, by two UI sets"
            );
        }
        // Installed by the first app with them: one joining an app that runs
        // shares their state (its sessions), which a reset would take away.
        let fakes_turn = FakesTurn::take(&fakes).map(|(turn, first)| {
            if first {
                for (_, fake) in &fakes {
                    fake.install();
                }
            }
            turn
        });
        let audio = config.audio.is_none().then(audio::FakeAudio::default);
        if let Some(audio) = &audio {
            config.audio = Some(Arc::new(audio.clone()));
        }
        // A desktop's windows: the invisible app host on one display, and
        // the windows the app opens. The host is never a user window. A
        // terminal app fills the terminal: it has no windows and its root
        // view is the screen.
        let terminal = config.environment.idiom == nsh_core::platform::Idiom::Terminal;
        let windows = (config.environment.os.is_desktop() && !terminal && config.windows.is_none())
            .then(|| {
                let mut windows = windows::Windows::new(config.viewport);
                windows.set_title_bar(config.environment.title_bar);
                windows.start_hidden();
                if window_at_viewport {
                    windows.open_first_at_viewport();
                }
                windows
            });
        if let Some(windows) = &windows
            && config.environment.window_state.is_none()
        {
            config.environment.window_state = Some(windows.main());
        }
        let displays = windows.as_ref().map(|w| w.displays()).unwrap_or_default();
        // The window is the viewport the app opens in, as the engine starts
        // it and as a platform reports it: a later `set_environment` sends
        // this environment whole, so it must not carry an empty window.
        config.environment.window = config.viewport;
        let environment = config.environment;
        let viewport = config.viewport;
        let clock = config.clock.clone();
        let host = config.host.clone();
        let plugin_ui_sets: Vec<nsh_core::element::Registry> = config
            .ui_sets
            .iter()
            .filter(|r| r.specifier() == Some("nsh/base"))
            .cloned()
            .collect();
        let system_bar = system_bar(&config);
        let Launched {
            engine,
            batches,
            errors,
            wanted,
            frames,
            stopped,
        } = launch(config, displays, text_engine, link)?;
        let mut screen = Screen::default();
        screen.set_viewport(viewport);
        if let Some(bar) = system_bar {
            screen.set_system_bar(bar);
        } else {
            screen.set_native_header(false);
        }
        if windows.is_some() {
            // The app host's root is not a user window.
            screen.set_window_hidden(ROOT_ID, true);
        }
        Ok(Headless {
            stub: None,
            engine,
            batches,
            errors,
            seen: Vec::new(),
            held: nsh_core::keymap::Modifiers::default(),
            focus_before: Vec::new(),
            finger: None,
            touches: Vec::new(),
            epoch: clock.now(),
            selection: None,
            screen,
            animator: Animator::new(clock.clone()),
            dialogs: Dialogs::Default,
            picks: Picks::Default,
            screen_color: None,
            picked_paths: Vec::new(),
            save_path: None,
            failing_images: Vec::new(),
            failing_url_opens: Vec::new(),
            fakes,
            audio,
            step: "open".to_owned(),
            applied: 0,
            reported: 0,
            exited: false,
            clock_lost: None,
            flush_timed_out: false,
            busy_cut: false,
            clock_stalled: None,
            stopped,
            stop_reported: false,
            clock_paused: false,
            clock_wait: MAX_IDLE,
            clock_grace: MAX_IDLE,
            environment,
            viewport,
            observer: None,
            clock,
            wanted,
            frames,
            host_calls_sent: 0,
            host,
            last_press: None,
            #[cfg(feature = "js")]
            host_calls: None,
            #[cfg(feature = "js")]
            host_posts: None,
            windows,
            history: None,
            plugin_surfaces: std::collections::HashMap::new(),
            plugin_ui_sets,
            _fakes_turn: fakes_turn,
        })
    }

    /// The app's clock (`EngineConfig::clock`).
    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    /// The step `clock.runFor(<ms>)`: moves the app's manual clock by
    /// `time`, a display frame at a time (timers, frames and native
    /// animations run as they come due), then settles. Before each frame
    /// it waits for a stub route function's answer still owed and runs it
    /// at the present time ([`Headless::await_route_answers`]). A paused clock
    /// ([`Headless::pause_clock`]) stays paused, with a frame the app asks
    /// for after it waiting for the next move.
    pub fn run_for(&mut self, time: Duration) -> Result<(), String> {
        self.manual_clock("runFor")?;
        self.step(format!("clock.runFor({})", time.as_millis()));
        self.elapse(time);
        self.done()
    }

    /// The step `clock.fastForward(<ms>)`: moves the app's manual clock by
    /// `time` at once, as a device waking from sleep does: the timers due
    /// meanwhile run once each, then the app settles. On a paused clock a
    /// frame the app asked for comes once, at the new time.
    pub fn fast_forward(&mut self, time: Duration) -> Result<(), String> {
        self.manual_clock("fastForward")?;
        self.step(format!("clock.fastForward({})", time.as_millis()));
        let at = self
            .clock
            .now()
            .checked_add(time)
            .ok_or_else(crate::duration::clock_range)?;
        self.clock.advance_to(at);
        if self.clock_paused {
            self.frame(Duration::ZERO);
        } else {
            self.advance(Duration::ZERO);
        }
        self.done()
    }

    /// The step `clock.pause()`: from now on only the test's explicit
    /// steps move the app's manual clock (`clock.runFor`,
    /// `clock.fastForward`, and gestures by the time they take). Other
    /// steps and settling run what is due at the current time and leave
    /// the clock where it is: a frame the app asks for waits for the next
    /// move, and native animations keep their values. Waits wait in real
    /// time only and fail at their timeout, as Playwright's
    /// `clock.pauseAt`.
    pub fn pause_clock(&mut self) -> Result<(), String> {
        self.manual_clock("pause")?;
        // Such a clock moves with every frame the engine runs, which a
        // pause cannot hold.
        if self.clock.moves_with_frames() {
            return Err(
                "clock.pause needs a manual clock that moves only when told, not one that moves \
                 with the display's frames (`Clock::with_frames`)"
                    .into(),
            );
        }
        self.step("clock.pause()");
        self.clock_paused = true;
        Ok(())
    }

    /// The step `clock.resume()`: steps and waits move the app's manual
    /// clock again while the app animates ([`Headless::pause_clock`]).
    pub fn resume_clock(&mut self) -> Result<(), String> {
        self.manual_clock("resume")?;
        self.step("clock.resume()");
        self.clock_paused = false;
        Ok(())
    }

    /// Sets the wall time of the app's manual clock (`Date.now()`) to `at`,
    /// without moving its timers.
    pub fn set_system_time(&mut self, at: std::time::SystemTime) -> Result<(), String> {
        self.manual_clock("setSystemTime")?;
        self.clock.set_system_time(at);
        Ok(())
    }

    /// An error unless the app's clock is manual, and still trusted.
    fn manual_clock(&self, what: &str) -> Result<(), String> {
        if let Some(lost) = &self.clock_lost {
            Err(lost.clone())
        } else if self.clock.is_manual() {
            Ok(())
        } else {
            Err(format!(
                "clock.{what} needs a manual clock: open the app with one (`open(entry, {{ clock: {{}} }})`)"
            ))
        }
    }

    /// Moves the manual clock by `by` and waits until the engine got
    /// there (its batches sent), [`MAX_IDLE`] at most.
    ///
    /// A move the engine has not taken up by then is withdrawn: the clock
    /// stays where it is, instead of moving when a stalled engine comes
    /// back, under a later step that holds it still, and the step fails
    /// (`clock_stalled`). One the engine took up is waited for as long
    /// again, so it lands in this step; one that outlasts that leaves the
    /// clock untrusted, and every later step fails (`clock_lost`). False
    /// when the clock did not get there.
    fn advance(&mut self, by: Duration) -> bool {
        // A failed move asks for no more: the step fails at its check.
        if self.clock_failed() {
            return false;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let advance = self
            .engine
            .control()
            .advance_clock_withdrawable(by, move || {
                let _ = tx.send(());
            });
        let mut waited = rx.recv_timeout(self.clock_wait);
        if let Err(crossbeam_channel::RecvTimeoutError::Timeout) = waited {
            if advance.withdraw() {
                self.clock_stalled = Some(format!(
                    "the engine did not take up a {} ms move of the manual clock in {} ms (it \
                     was busy or stalled): the clock stayed where it was",
                    by.as_millis(),
                    self.clock_wait.as_millis()
                ));
                return false;
            }
            // The engine is moving the clock: it gets there in this step.
            waited = rx.recv_timeout(self.clock_grace);
        }
        match waited {
            Ok(()) => true,
            // A gone engine never moves the clock: the steps that wait for
            // it to move would wait for good. Its thread panicked (the sink
            // said why), or it stopped some other way.
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                self.await_stop();
                let _ = self
                    .stopped
                    .set("the app's engine stopped: the manual clock cannot move".to_owned());
                false
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                self.clock_lost = Some(format!(
                    "the engine took up a {} ms move of the manual clock and did not finish it \
                     in {} ms: it may still move the clock under a later step, so this run \
                     cannot go on",
                    by.as_millis(),
                    (self.clock_wait + self.clock_grace).as_millis()
                ));
                false
            }
        }
    }

    /// Has the engine run everything sent to it and due now, its batches
    /// sent ([`EngineControl::flush`]): whether it is idle, nothing left to
    /// run and no request in flight. False if it took until `deadline`.
    fn flush(&mut self, deadline: Instant) -> bool {
        self.flush_until_due(deadline).0
    }

    /// [`Headless::flush`], also with when the engine's next timer is due
    /// and whether it is at work of its own: reading a bundled file
    /// ([`EngineControl::flush_until_due`]), or not done by `deadline`.
    fn flush_until_due(&mut self, deadline: Instant) -> (bool, Option<Instant>, bool) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.flush_timed_out = false;
        self.engine
            .control()
            .flush_until_due(move |idle, due, reading| {
                let _ = tx.send((idle, due, reading));
            });
        match rx.recv_deadline(deadline) {
            Ok(answer) => answer,
            // Still running what it was sent: work of its own, which a
            // manual clock's wait doesn't take for quiet (its limit ends
            // the wait).
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                self.flush_timed_out = true;
                (false, None, true)
            }
            // A gone engine sends nothing more.
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                self.await_stop();
                (true, None, false)
            }
        }
    }

    /// Whether the engine is reading a bundled file (or has not answered
    /// its flush by `deadline`): work of its own that ends in real time.
    fn reading(&mut self, deadline: Instant) -> bool {
        let (_, _, reading) = self.flush_until_due(deadline);
        self.drain();
        reading
    }

    /// Applies a batch or keeps an error that comes by `deadline`, running
    /// no frame meanwhile: the manual clock stays where it is. False if an
    /// error came, which ends the step.
    fn wait_unframed(&mut self, deadline: Instant) -> bool {
        let timeout = deadline.saturating_duration_since(Instant::now());
        crossbeam_channel::select_biased! {
            recv(self.errors) -> error => {
                if let Ok(error) = error {
                    self.seen.push(error);
                    return false;
                }
            }
            recv(self.batches) -> batch => {
                if let Ok(batch) = batch {
                    self.apply(&batch);
                }
            }
            default(timeout) => {}
        }
        true
    }

    /// The engine dropped a reply it owed: its thread is ending. Its
    /// unwinding may drop the reply before the sink, which records why it
    /// stopped (`ChannelSink`'s drop) before its channels close: waits for
    /// them to close, so the step this happened in fails with the panic.
    fn await_stop(&mut self) {
        let deadline = Instant::now() + SETTLE;
        while let Ok(error) = self.errors.recv_deadline(deadline) {
            self.seen.push(error);
        }
    }

    /// A move of the manual clock failed in this step, or for good (the
    /// engine is gone: no move can succeed).
    fn clock_failed(&self) -> bool {
        self.clock_lost.is_some() || self.clock_stalled.is_some() || self.engine_stopped()
    }

    /// The engine's thread is gone (`stopped`): no batch comes
    /// any more, and every step fails.
    fn engine_stopped(&self) -> bool {
        self.stopped.get().is_some()
    }

    /// Why the engine stopped (its thread panicked), when no step failed
    /// with it yet (`check`); given once.
    #[cfg(feature = "js")]
    pub(crate) fn unreported_stop(&mut self) -> Option<String> {
        let stopped = self.stopped.get().filter(|_| !self.stop_reported)?;
        self.stop_reported = true;
        Some(stopped.clone())
    }

    /// One display frame on the manual clock, `by` after the last: the
    /// clock moves, then the frame comes if the engine asked for one, and
    /// the native animations take it. False when a move of the clock failed
    /// (`clock_failed`): a frame whose move was withdrawn is not sent, so it
    /// never runs at the time before.
    fn frame(&mut self, by: Duration) -> bool {
        if !self.advance(by) {
            return false;
        }
        if self
            .wanted
            .as_ref()
            .is_some_and(|w| w.swap(false, Ordering::Relaxed))
        {
            self.engine.control().frame();
            if !self.advance(Duration::ZERO) {
                return false;
            }
        }
        self.animator.tick(&mut self.screen);
        self.report_finished();
        true
    }

    /// Whether, on a manual clock, the app wants frames: it asked for one,
    /// or a native animation that ends by itself runs (one looping forever
    /// would move the clock for as long as the driver waits).
    /// False while the clock is paused: the frames wait for the test's
    /// next move.
    fn wants_frames(&self) -> bool {
        !self.clock_paused
            && (self
                .wanted
                .as_ref()
                .is_some_and(|w| w.load(Ordering::Relaxed))
                || (self.clock.is_manual() && self.animator.finishing()))
    }

    /// Lets the app's time pass by `time`: real time on the system's clock,
    /// the manual clock moved a frame at a time otherwise; batches are
    /// applied as they come.
    fn elapse(&mut self, time: Duration) {
        if !self.clock.is_manual() {
            self.pass_real_time(time);
            return;
        }
        let mut left = time;
        let mut patient = true;
        while !self.exited && !self.clock_failed() && !left.is_zero() {
            // A route function's answer to a request made in the last frame
            // runs before the clock moves on, however long the function
            // takes in real time (`SETTLE` at most, once per move).
            patient = patient && self.await_route_answers(Instant::now() + SETTLE);
            let by = left.min(FRAME);
            self.frame(by);
            self.drain();
            left = left.saturating_sub(by);
        }
    }

    /// On a manual clock, holds the clock while a stub route's function is
    /// still working out an answer, then runs the answers at the clock's
    /// present time: a move never passes a request whose answer is on its
    /// way, so what the answer sets off (its own `delay` included) counts
    /// from the frame it was asked in, not from how far the clock got
    /// meanwhile. False when the answers didn't all come by `deadline` (a
    /// function that holds its answer): the caller then waits for no
    /// answer, that one or a later request's, for the rest of its move.
    fn await_route_answers(&mut self, deadline: Instant) -> bool {
        match self.wait_for_route_answers(deadline) {
            RouteWait::NoneOwed | RouteWait::Stopped => true,
            RouteWait::TimedOut => false,
            RouteWait::Answered => {
                self.flush(Instant::now() + SETTLE);
                self.drain();
                true
            }
        }
    }

    /// Whether a stub route's function has not answered a request yet.
    fn route_answer_owed(&self) -> bool {
        self.stub.as_ref().is_some_and(|(a, _)| a.elsewhere())
    }

    /// Waits, in real time, until every stub route function owed answers,
    /// without running what the answers set off.
    fn wait_for_route_answers(&mut self, deadline: Instant) -> RouteWait {
        let Some((awaited, wake)) = self.stub.clone() else {
            return RouteWait::NoneOwed;
        };
        if !awaited.elsewhere() {
            return RouteWait::NoneOwed;
        }
        while awaited.elsewhere() && !self.exited && !self.engine_stopped() {
            // Checked on every pass: a select with messages ready takes
            // them before its timeout, so a stream of other answers or
            // errors would otherwise keep the wait going past `deadline`.
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return RouteWait::TimedOut;
            }
            crossbeam_channel::select_biased! {
                recv(self.errors) -> error => match error {
                    // Kept for the step's check; the answer is still owed.
                    Ok(error) => self.seen.push(error),
                    Err(_) => return RouteWait::Stopped,
                },
                recv(wake) -> _ => {}
                default(left) => return RouteWait::TimedOut,
            }
        }
        RouteWait::Answered
    }

    /// The embedding app's channel with the app (`nsh/host`): its launch
    /// parameters and handlers, as the engine was given them.
    pub fn host(&self) -> &nsh_engine::HostChannel {
        &self.host
    }

    /// The step `host.send`: the embedding app sends event `name` with
    /// `data` (the app's `host.on(name, ...)` hears it), and the app
    /// settles.
    pub fn send_host_event(&mut self, name: &str, data: nsh_core::JsonValue) -> Result<(), String> {
        self.step(format!("host.send({name})"));
        self.host.send(name, data)?;
        self.done()
    }

    /// The step `nativeEvent(<selector>, <name>)`: the registered native
    /// component the view `selector` names emits its event `name` with
    /// `data`, as its platform view does (`onNativeEvent`); then waits
    /// until the app is quiet. The screen does not see the component's
    /// declared `events`, so `name` is sent as given; a name the component
    /// did not declare finds no `on<Name>` handler and is ignored, as on a
    /// real platform.
    pub fn native_event(
        &mut self,
        selector: &str,
        name: &str,
        data: nsh_core::JsonValue,
    ) -> Result<(), String> {
        self.step(format!("nativeEvent({selector}, {name})"));
        let id = self.screen.native_view(selector)?.ok_or_else(|| {
            format!(
                "{}; {}",
                failure::not_found("view", selector),
                self.on_screen()
            )
        })?;
        if !self.screen.hears(id, EventKind::NativeEvent) {
            return Err(format!("no `onNativeEvent` of `{selector}` listens"));
        }
        self.send(
            id,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        self.done()
    }

    /// The step `openWithUrl(<url>)`: the system hands the app `url`, a
    /// link that opens it, as a platform reports it (`UrlScheme.on("open")`
    /// gets it when the app claims its scheme); then waits until the app
    /// is quiet.
    /// The OS asks the app to show itself: a macOS Dock or Finder reopen,
    /// or a later launch on Windows and Linux. The app's `reopen` listeners
    /// run; nothing shows implicitly.
    pub fn reopen(&mut self) -> Result<(), String> {
        self.step("reopen");
        self.engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(nsh_core::desktop::WindowEvent::Reopen)),
        );
        self.done()
    }

    /// The user asked to quit (`Application.on("quitRequest")`): what a
    /// platform's Quit item or quit key sends.
    pub fn quit_request(&mut self) -> Result<(), String> {
        self.step("quitRequest");
        self.engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(nsh_core::desktop::WindowEvent::QuitRequest)),
        );
        self.done()
    }

    /// The step `open(url)`: the system opens `url` with the app (a link
    /// of one of its schemes), as a press of such a link would.
    pub fn open_with_url(&mut self, url: &str) -> Result<(), String> {
        self.step(format!("openWithUrl({url})"));
        self.send_url_scheme(url);
        self.done()
    }

    /// The images whose source is `url` fail to load from now on, those
    /// loading now included: each image view reports the failure as a
    /// platform does (`on_error` / `onError`). `url` is matched whole and
    /// `*` in it matches anything (`"https://cdn.example.com/avatars/*"`),
    /// as [`StubNetwork`]'s routes are; an asset's is `asset:/<path>`.
    /// Other images go on loading forever, as headless runs load none.
    /// Then waits until the app is quiet.
    pub fn fail_images(&mut self, url: &str) -> Result<(), String> {
        self.step(format!("failImages({url})"));
        self.failing_images.push(stub::Url::of(url));
        self.fail_matching_images();
        self.done()
    }

    /// The URLs the app opens that match `url` fail to open from now on:
    /// the app's `openUrl` resolves to not opened, as on a device with no
    /// app for the URL or a browser that refused it, so a test checks what
    /// the app shows then. Other URLs go on opening. `url` is matched
    /// whole and `*` in it matches anything (`"https://example.com/*"`),
    /// as [`StubNetwork`]'s routes are. The URLs are still recorded
    /// ([`Screen::opened_urls`]): the app asked for them. Then waits until
    /// the app is quiet.
    pub fn fail_open_urls(&mut self, url: &str) -> Result<(), String> {
        self.step(format!("failOpenUrls({url})"));
        self.failing_url_opens.push(stub::Url::of(url));
        self.done()
    }

    /// Fails the loads of the images [`Headless::fail_images`] named.
    fn fail_matching_images(&mut self) {
        if self.failing_images.is_empty() {
            return;
        }
        let failing = &self.failing_images;
        let failed = self
            .screen
            .fail_images(|uri| failing.iter().any(|url| url.matches(uri)));
        let control = self.engine.control();
        for (id, uri) in failed {
            let message = format!("failed to load {uri}");
            control.dispatch_event(id, EventKind::Error, EventPayload::Error { message });
        }
    }

    /// Reports `url` as a link the system handed the app, without a step:
    /// the one that launches it.
    pub fn send_url_scheme(&self, url: &str) {
        send_url_scheme(&self.engine.control(), url);
    }

    /// The step `setViewport(<w>, <h>)`: the surface becomes `size` (a
    /// rotation, a resized window), as a platform reports it.
    pub fn set_viewport(&mut self, size: Size<Points>) -> Result<(), String> {
        // Wait for startup to open any implicit desktop window before resizing,
        // otherwise an in-flight `OpenWindow("main")` would overwrite this size
        // with the launch default_size.
        if self.applied == 0 && self.windows.is_some() {
            self.done()?;
        }
        self.step(format!("setViewport({}, {})", size.width, size.height));
        self.viewport = size;
        self.screen.set_viewport(size);
        self.environment.window = size;
        if let Some(windows) = &mut self.windows {
            // A desktop run shows the app's own window: the viewport step
            // resizes that, not the hidden host. Its report goes on to the
            // app through the usual drain.
            if !windows.resize_focused_own(size) {
                windows.resize_main(size);
                windows.take_reports();
            }
            self.environment.window_state = Some(windows.main());
        }
        self.report_windows();
        self.engine.control().resize(size);
        self.engine.control().set_environment(self.environment);
        self.done()
    }

    /// The step `setEnvironment`: the surface's environment changes as
    /// `change` says (dark mode, the locale), as a platform reports it.
    pub fn set_environment(
        &mut self,
        what: &str,
        change: impl FnOnce(&mut Environment),
    ) -> Result<(), String> {
        self.step(what);
        change(&mut self.environment);
        if let Some(windows) = &mut self.windows {
            windows.set_title_bar(self.environment.title_bar);
        }
        self.report_windows();
        self.engine.control().set_environment(self.environment);
        for slot in self.plugin_surfaces.values() {
            if let Some(child) = &slot.running {
                let mut child_env = self.environment;
                child_env.window = child.size;
                child.engine.control().set_environment(child_env);
            }
        }
        self.done()
    }

    /// The engine: [`Engine::control`] sends it input.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// What is on screen, from the batches applied so far.
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Forgets the commands the app sent so far ([`Screen::clear_commands`]),
    /// for a long test that checks only the commands of its later steps.
    pub fn clear_commands(&mut self) {
        self.screen.clear_commands();
    }

    /// The engine and the batches not applied yet, for a model of the
    /// test's own.
    pub fn into_parts(self) -> (Engine, Receiver<MountBatch>) {
        (self.engine, self.batches)
    }

    /// Calls `observer` with each batch applied from now on and the step
    /// it came in (`open` until the first step).
    pub fn observe(&mut self, observer: impl FnMut(&str, &MountBatch) + Send + 'static) {
        self.observer = Some(Box::new(observer));
    }

    /// Answers the dialogs steps show with `handler`, instead of
    /// [`default_answer`].
    pub fn on_dialog(
        &mut self,
        handler: impl FnMut(&AlertDialogRequest) -> DialogAnswer + Send + 'static,
    ) {
        self.dialogs = Dialogs::Handler(Box::new(handler));
    }

    /// Leaves the dialogs steps show to the caller: a step returns with
    /// one shown ([`Headless::pending_dialog`]) until
    /// [`Headless::answer_dialog`] answers it.
    pub fn answer_dialogs_myself(&mut self) {
        self.dialogs = Dialogs::Caller;
    }

    /// The oldest dialog shown and not answered yet.
    pub fn pending_dialog(&self) -> Option<&AlertDialogRequest> {
        self.screen.pending_dialog()
    }

    /// Answers the oldest dialog not answered yet with `answer`, as the
    /// user would, then waits until the app is quiet; an error for a
    /// button it has not, or a dialog that cannot be dismissed.
    pub fn answer_dialog(&mut self, answer: DialogAnswer) -> Result<(), String> {
        self.answer(answer)?;
        self.done()
    }

    /// Answers the picks steps ask for (`Picker.pickImages`, `Picker.pickFiles`) with
    /// `handler`, the files the user picks, instead of cancelling them.
    pub fn on_pick(
        &mut self,
        handler: impl FnMut(&nsh_core::picker::Pick) -> Vec<nsh_core::picker::PickedFile>
        + Send
        + 'static,
    ) {
        self.picks = Picks::Handler(Box::new(handler));
    }

    /// The platform picks colors from the screen
    /// ([`nsh_core::platform::Environment::screen_color`]), and the user
    /// picks `color` whenever the app asks (`pick_screen_color`, a
    /// `ColorEyeDropper`); `None` cancels.
    pub fn on_screen_color(&mut self, color: Option<nsh_core::Hsla>) -> Result<(), String> {
        self.screen_color = color;
        self.set_environment("onScreenColor", |env| env.screen_color = true)
    }

    /// The platform has file dialogs, a file manager and a trash
    /// ([`nsh_core::platform::Environment::file_requests`]), and the user
    /// picks `paths` whenever the app shows an open dialog
    /// (`FileDialog::open_file` / `open_files` / `open_folder` /
    /// `open_folders`; none cancels). Opening, revealing and trashing paths
    /// then succeed without touching them (trashing says nowhere they went);
    /// every request is in [`Screen::file_requests`].
    pub fn on_open_dialog(&mut self, paths: Vec<std::path::PathBuf>) -> Result<(), String> {
        self.picked_paths = paths;
        self.set_environment("onOpenDialog", |env| env.file_requests = true)
    }

    /// As [`Headless::on_open_dialog`], for the save dialog
    /// (`FileDialog::save_file`): the user chooses `path`; `None` cancels.
    pub fn on_save_dialog(&mut self, path: Option<std::path::PathBuf>) -> Result<(), String> {
        self.save_path = path;
        self.set_environment("onSaveDialog", |env| env.file_requests = true)
    }

    /// Leaves the picks steps ask for to the caller: a step returns with
    /// one asked ([`Headless::pending_pick`]) until [`Headless::answer_pick`]
    /// answers it.
    pub fn answer_picks_myself(&mut self) {
        self.picks = Picks::Caller;
    }

    /// The oldest pick asked and not answered yet.
    pub fn pending_pick(&self) -> Option<nsh_core::picker::Pick> {
        self.screen.pending_pick().map(|(_, request)| request)
    }

    /// The picks the app asked for so far, in order.
    pub fn picks(&self) -> Vec<nsh_core::picker::Pick> {
        self.screen.picks()
    }

    /// Answers the oldest pick not answered yet with `files` (none: the
    /// user cancelled), then waits until the app is quiet.
    pub fn answer_pick(&mut self, files: Vec<nsh_core::picker::PickedFile>) -> Result<(), String> {
        self.pick(files)?;
        self.done()
    }

    /// Answers the oldest pick not answered yet.
    fn pick(&mut self, files: Vec<nsh_core::picker::PickedFile>) -> Result<(), String> {
        let (id, _) = self.screen.pending_pick().ok_or("no pick to answer")?;
        self.screen.picked();
        self.engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Pick,
            EventPayload::Picked { id, files },
        );
        Ok(())
    }

    /// Calls `method` of the fake named `name` with `args` (JSON): a
    /// stand-in a native module of the app's sets gives headless runs in
    /// place of a device ([`nsh_core::fake`]; `"nsh-extra/speech"`'s
    /// `hear` speaks for the user). Its answer, once the app is quiet
    /// after it. Fails when no set gives that fake (the app does not turn
    /// the module on) or the fake refuses the call.
    pub fn call_fake(
        &mut self,
        name: &str,
        method: &str,
        args: &[nsh_core::JsonValue],
    ) -> Result<nsh_core::JsonValue, String> {
        self.catch_up();
        let fake = self
            .fakes
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, fake)| fake.clone())
            .ok_or_else(|| {
                format!("no module of the app gives the fake {name:?}: is the module turned on?")
            })?;
        let answer = fake.call(method, args)?;
        self.done()?;
        Ok(answer)
    }

    /// The work the app's core did since it started
    /// ([`nsh_core::WorkCounts`]), the steps taken so far all of it: counts
    /// that only the app and the steps decide, which a test holds to a
    /// number where a timing would vary with the machine.
    pub fn work_counts(&self) -> Result<nsh_core::WorkCounts, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.engine.control().work_counts(move |counts| {
            let _ = tx.send(counts);
        });
        rx.recv_timeout(WAIT)
            .map_err(|_| "the app's engine did not answer with its work counts".to_string())
    }

    /// What the app asked of the speaker so far (`Sound`, `AudioPlayer`),
    /// in order. Headless apps play sound: sounds decode as WAV, players
    /// play a minute of their source at once and end when the test says
    /// ([`Headless::end_audio`]).
    pub fn audio_calls(&self) -> Vec<AudioCall> {
        self.audio
            .as_ref()
            .map(audio::FakeAudio::calls)
            .unwrap_or_default()
    }

    /// The players playing reach their end (`end`; those that loop start
    /// again), then waits until the app is quiet. Fails when none plays.
    pub fn end_audio(&mut self) -> Result<(), String> {
        self.audio
            .clone()
            .ok_or_else(|| "the app plays sound with EngineConfig::audio".to_owned())?
            .end()?;
        self.done()
    }

    /// Sends the app's `nsh/host` calls (the root's `Command::HostCall`) to
    /// `calls` as their batches are applied; the environment must say the
    /// platform has a host (`Environment::host`), else the core rejects
    /// them before they reach a batch.
    #[cfg(feature = "js")]
    pub(crate) fn on_host_call(
        &mut self,
        calls: impl FnMut(u64, &str, &nsh_core::JsonValue) + Send + 'static,
    ) {
        self.host_calls = Some(Box::new(calls));
    }

    /// Sends the app's `nsh/host` posts (the root's `Command::HostPost`) to
    /// `posts` as their batches are applied, as [`Self::on_host_call`]
    /// does calls.
    #[cfg(feature = "js")]
    pub(crate) fn on_host_post(
        &mut self,
        posts: impl FnMut(&str, &nsh_core::JsonValue) + Send + 'static,
    ) {
        self.host_posts = Some(Box::new(posts));
    }

    /// Puts `text` on the clipboard (`None`: nothing), as the user copying.
    pub fn set_clipboard(&mut self, text: Option<String>) {
        self.screen.set_clipboard(text);
    }

    /// Takes the batches that came, then names the step of those that
    /// follow.
    pub fn step(&mut self, name: impl Into<String>) {
        self.drain();
        self.step = name.into();
    }

    /// Tells the engine what the step gives input with, as a platform
    /// does before acting on it: `focus-visible:` follows it.
    fn input_with(&self, modality: InputModality) {
        self.engine.control().set_input_modality(modality);
    }

    /// The batches applied so far.
    pub fn applied(&self) -> u64 {
        self.applied
    }

    fn apply(&mut self, batch: &MountBatch) {
        let focused = self.screen.focused();
        let before = focused.or(self.screen.key_focus());
        self.stop_detached_plugin_surfaces_in_batch(batch);
        self.screen.apply(batch);
        self.selection_batch_applied();
        for (id, states) in self.screen.take_restated() {
            self.engine.control().set_states(id, states);
        }
        self.focus_calls(batch, focused);
        self.modals_presented(before);
        self.modals_closed();
        self.leave_covered_pages();
        self.leave_disabled_views();
        self.leave_hidden_views();
        self.exited |= batch.items.iter().any(|item| {
            matches!(
                item,
                MountItem::Command {
                    command: Command::ExitApp,
                    ..
                }
            )
        });
        for item in &batch.items {
            self.animator.apply(item);
        }
        self.animator.show(&mut self.screen);
        for item in &batch.items {
            match item {
                MountItem::Command {
                    id,
                    command: Command::InsertText(text),
                } => self.insert_text(*id, text),
                MountItem::Command {
                    id,
                    command: Command::CommitComposition,
                } => self.commit_composition(*id),
                MountItem::Command {
                    id,
                    command: Command::ClearSelection,
                } => self.clear_selection_in(*id),
                MountItem::Command {
                    id,
                    command: Command::SelectAll,
                } => self.select_all_in(*id),
                MountItem::Command {
                    id,
                    command: Command::SetSelection { start, end },
                } => self.set_selection_in(*id, *start, *end),
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::SetAppUrl(url),
                } => self.set_page_url(url, false),
                // `setFpsEnabled`: a performance monitor for the engine, as
                // a platform's. It draws no frames: `perfStats()` reads 0 fps.
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::PerfMonitor(on),
                } => self.engine.control().set_perf_monitor(
                    on.then(|| std::sync::Arc::new(nsh_engine::perf::PerfMonitor::new())),
                ),
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::PushAppUrl(url),
                } => self.set_page_url(url, true),
                MountItem::NativeProps {
                    id,
                    props: nsh_core::NativeProps::PluginSurface(props),
                } => {
                    let slot = self.plugin_surfaces.entry(*id).or_insert_with(|| {
                        HeadlessPluginSurfaceSlot {
                            props: None,
                            props_dirty: false,
                            size: None,
                            running: None,
                        }
                    });
                    if slot.props.as_ref() != Some(props.as_ref()) {
                        slot.props = Some((**props).clone());
                        slot.props_dirty = true;
                    }
                }
                MountItem::Frame { id, frame } => {
                    if let Some(slot) = self.plugin_surfaces.get_mut(id)
                        && frame.size.width.0 > 0.0
                        && frame.size.height.0 > 0.0
                    {
                        slot.size = Some(frame.size);
                    }
                }
                MountItem::Delete { id } => {
                    self.plugin_surfaces.remove(id);
                }
                _ => {}
            }
        }
        self.reconcile_plugin_surfaces();
        for item in &batch.items {
            match item {
                MountItem::Command {
                    id,
                    command: Command::PluginMessage(data),
                } => {
                    if let Some(child) = self
                        .plugin_surfaces
                        .get(id)
                        .and_then(|slot| slot.running.as_ref())
                    {
                        child.engine.control().send_space_message(data.clone());
                    }
                }
                MountItem::Command {
                    id,
                    command: Command::PluginBinary(bytes),
                } => {
                    if let Some(child) = self
                        .plugin_surfaces
                        .get(id)
                        .and_then(|slot| slot.running.as_ref())
                    {
                        child.engine.control().send_space_binary(bytes.clone());
                    }
                }
                _ => {}
            }
        }
        if let Some(windows) = &mut self.windows {
            for item in &batch.items {
                match item {
                    MountItem::Command {
                        id,
                        command: Command::Desktop(command),
                    } => windows.command(*id, command),
                    MountItem::Remove { id } | MountItem::Delete { id } => windows.removed(*id),
                    _ => {}
                }
            }
        }
        #[cfg(feature = "js")]
        if let Some(calls) = &mut self.host_calls {
            for item in &batch.items {
                if let MountItem::Command {
                    id: ROOT_ID,
                    command: Command::HostCall { id, name, args },
                } = item
                {
                    self.host_calls_sent += 1;
                    calls(*id, name, args);
                }
            }
        }
        #[cfg(feature = "js")]
        if let Some(posts) = &mut self.host_posts {
            for item in &batch.items {
                if let MountItem::Command {
                    id: ROOT_ID,
                    command: Command::HostPost { name, args },
                } = item
                {
                    posts(name, args);
                }
            }
        }
        self.applied += 1;
        if let Some(observer) = &mut self.observer {
            observer(&self.step, batch);
        }
        self.react();
    }

    /// Does what a platform does after a batch: reports where commands
    /// moved scroll views, tells modals they show, answers clipboard reads
    /// and the URLs opened, goes back when the app asked, reports finished
    /// animations.
    fn react(&mut self) {
        let control = self.engine.control();
        for id in self.screen.take_scrolled() {
            if let Some(scroll) = self.screen.scroll(id) {
                let (x, y) = (scroll.x, scroll.y);
                control.scroll(id, point(x, y), scroll.applied);
                self.animator.scrolled(id, point(x, y), &mut self.screen);
            }
        }
        for modal in self.screen.take_presented() {
            self.send(modal, EventKind::Show, EventPayload::None);
        }
        for (id, has_only) in self.screen.take_clipboard_reads() {
            let text = self.screen.clipboard().map(str::to_owned);
            let mut fields = vec![
                ("id", PayloadValue::Number(f64::from(id))),
                ("has", PayloadValue::Bool(text.is_some())),
            ];
            if let Some(text) = text.filter(|_| !has_only) {
                fields.push(("text", PayloadValue::Str(text)));
            }
            control.dispatch_event(ROOT_ID, EventKind::Clipboard, EventPayload::Map(fields));
        }
        for id in self.screen.take_image_infos() {
            let fields = vec![
                ("id", PayloadValue::Number(f64::from(id))),
                (
                    "error",
                    PayloadValue::Str("headless runs load no images".into()),
                ),
            ];
            control.dispatch_event(ROOT_ID, EventKind::ImageInfo, EventPayload::Map(fields));
        }
        self.fail_matching_images();
        // URLs are recorded (`Screen::opened_urls`) and reported opened, as
        // a device with an app for every scheme would, but for those the
        // test fails (`fail_open_urls`).
        for (id, url) in self.screen.take_url_opens() {
            let opened = !self.failing_url_opens.iter().any(|u| u.matches(&url));
            let fields = vec![
                ("id", PayloadValue::Number(f64::from(id))),
                ("opened", PayloadValue::Bool(opened)),
            ];
            control.dispatch_event(ROOT_ID, EventKind::OpenUrl, EventPayload::Map(fields));
        }
        for id in self.screen.take_screen_colors() {
            let mut fields = vec![("id", PayloadValue::Number(f64::from(id)))];
            if let Some(color) = self.screen_color {
                let packed = nsh_core::Color::from(color).0;
                fields.push(("color", PayloadValue::Number(f64::from(packed))));
            }
            control.dispatch_event(ROOT_ID, EventKind::ScreenColor, EventPayload::Map(fields));
        }
        for (id, request) in self.screen.take_file_answers() {
            use nsh_core::file_dialog::FileRequest;
            let paths = match request {
                FileRequest::OpenDialog(_) => self.picked_paths.clone(),
                FileRequest::SaveDialog(_) => self.save_path.clone().into_iter().collect(),
                _ => Vec::new(),
            };
            control.dispatch_event(
                ROOT_ID,
                EventKind::FileRequest,
                EventPayload::file_answer(id, paths),
            );
        }
        if let Some(window) = self.screen.take_back_asked() {
            self.go_back_to(self.screen.back_target_in(window));
        }
        // A page's history follows its pages, dialogs and address.
        self.sync_history();
        self.report_windows();
        self.report_finished();
    }

    /// Reports what changed of the app's windows, as a platform does: a
    /// window of the app's own on its root, the main window in the
    /// environment; the views of a window off the screen are not found.
    fn report_windows(&mut self) {
        let Some(windows) = &mut self.windows else {
            return;
        };
        let control = self.engine.control();
        let mut environment = false;
        for report in windows.take_reports() {
            match report {
                windows::Report::Main(state) => {
                    self.environment.window_state = Some(state);
                    environment = true;
                }
                windows::Report::Window(root, event) => control.dispatch_event(
                    root,
                    EventKind::Window,
                    EventPayload::Window(Box::new(event)),
                ),
                windows::Report::Hidden(root, hidden) => {
                    self.screen.set_window_hidden(root, hidden);
                }
                windows::Report::RootSize(root, size) => {
                    self.screen.set_window_size(root, size);
                    control.set_root_size(root, size, Default::default());
                }
            }
        }
        if environment {
            control.set_environment(self.environment);
        }
        // `sizeToContent` on the main window: its viewport becomes that size.
        if let Some(size) = self.windows.as_mut().and_then(|w| w.take_main_resize())
            && size != self.viewport
        {
            self.viewport = size;
            self.screen.set_viewport(size);
            self.environment.window = size;
            if let Some(windows) = &mut self.windows {
                windows.resize_main(size);
                self.environment.window_state = Some(windows.main());
                windows.take_reports();
            }
            control.resize(size);
            control.set_environment(self.environment);
        }
        // `windowSize()` is the app's primary window's size, as on a
        // desktop platform; the hidden host's only while it shows none.
        if let Some(windows) = &self.windows {
            let size = windows.primary_size().unwrap_or(self.viewport);
            if size != self.environment.window {
                self.environment.window = size;
                control.set_environment(self.environment);
            }
        }
    }

    /// A pointer acts in the window view `id` is in: the platform activates
    /// that window first (the one that had the focus loses it).
    fn activate_window_of(&mut self, id: NodeId) {
        let window = self.screen.window_of(id);
        if let Some(windows) = &mut self.windows {
            windows.pressed_in(window);
        }
        self.report_windows();
    }

    /// The ids of the app's open windows, in opening order
    /// (`app.windowIds()`).
    pub fn window_ids(&mut self) -> Result<Vec<String>, String> {
        self.catch_up();
        let windows = self.windows.as_ref().ok_or_else(no_windows)?;
        Ok(windows.ids())
    }

    /// The state of the app's window `id` (`"main"`, or the id it opened
    /// one with) as the platform reports it; `None` while it is not open
    /// (`app.window(id).state()`).
    pub fn window_state(
        &mut self,
        id: &str,
    ) -> Result<Option<nsh_core::desktop::WindowState>, String> {
        self.catch_up();
        let windows = self.windows.as_ref().ok_or_else(no_windows)?;
        Ok(self
            .screen
            .window_root(id)
            .and_then(|root| windows.state(root)))
    }

    /// Whether the app quit (`Application.quit()`, the Quit menu role, or
    /// the core quitting on the last window's close): the headless platform
    /// records it, and the test process goes on.
    pub fn quit(&mut self) -> bool {
        self.catch_up();
        self.windows.as_ref().is_some_and(|windows| windows.quit())
    }

    /// The step `window(<id>).pressClose()`: the user presses the close
    /// button of the app's window `id`: the window reports the press
    /// (`onClosePress`, reason `closeButton`) and closes when its
    /// `closeOnPress` lets it; then waits until the app is quiet.
    pub fn press_window_close(&mut self, id: &str) -> Result<(), String> {
        self.step(format!("window({id}).pressClose"));
        self.catch_up();
        let root = self
            .screen
            .window_root(id)
            .ok_or_else(|| format!("no window {id:?} is open"))?;
        let windows = self.windows.as_mut().ok_or_else(no_windows)?;
        windows
            .press_close(root)
            .map_err(|e| format!("cannot press the close button of window {id:?}: {e}"))?;
        self.report_windows();
        self.done()
    }

    fn report_finished(&mut self) {
        let finished = self.animator.take_finished();
        if !finished.is_empty() {
            self.engine.control().animations_finished(finished);
            self.reported += 1;
        }
    }

    /// Applies the batches that came, without waiting: the screen as it
    /// is now.
    pub fn catch_up(&mut self) {
        self.drain();
    }

    /// Active `<PluginSurface>` node IDs currently attached and running in this headless run.
    pub fn plugin_surface_ids(&self) -> Vec<NodeId> {
        let mut ids: Vec<NodeId> = self
            .plugin_surfaces
            .iter()
            .filter(|(_, slot)| slot.running.is_some())
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Inspects the live native rendered [`Screen`] of a running `<PluginSurface>`.
    pub fn plugin_surface_screen(&mut self, id: NodeId) -> Option<&Screen> {
        self.drain_plugin_surfaces();
        self.plugin_surfaces
            .get(&id)
            .and_then(|slot| slot.running.as_ref())
            .map(|child| &child.screen)
    }

    /// Returns the [`EngineControl`] of a running `<PluginSurface>` (e.g. for dispatching synthetic input).
    pub fn plugin_surface_control(&self, id: NodeId) -> Option<EngineControl> {
        self.plugin_surfaces
            .get(&id)
            .and_then(|slot| slot.running.as_ref())
            .map(|child| child.engine.control())
    }

    /// Consumes logical `Remove` items in batch order before `self.screen.apply`
    /// overwrites parent links, so a same-batch `Remove -> Insert` (including on
    /// an ancestor wrapper) stops the prior child VM and rebuilds cleanly on
    /// reconcile — matching macOS's `MountItem::Remove` behavior.
    fn stop_detached_plugin_surfaces_in_batch(&mut self, batch: &MountBatch) {
        if !self.plugin_surfaces.values().any(|s| s.running.is_some())
            || !batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::Remove { .. }))
        {
            return;
        }
        let mut parent_override: std::collections::HashMap<NodeId, Option<NodeId>> =
            std::collections::HashMap::new();
        let is_in_subtree = |screen: &Screen,
                             overrides: &std::collections::HashMap<NodeId, Option<NodeId>>,
                             mut node: NodeId,
                             ancestor: NodeId| {
            loop {
                if node == ancestor {
                    return true;
                }
                let parent = match overrides.get(&node) {
                    Some(p) => *p,
                    None => screen.parent_of(node),
                };
                let Some(parent) = parent else {
                    return false;
                };
                node = parent;
            }
        };
        for item in &batch.items {
            match item {
                MountItem::Insert { parent, child, .. } => {
                    parent_override.insert(*child, Some(*parent));
                }
                MountItem::Remove { id } => {
                    for (&plugin_id, slot) in &mut self.plugin_surfaces {
                        if slot.running.is_some()
                            && is_in_subtree(&self.screen, &parent_override, plugin_id, *id)
                        {
                            slot.running = None;
                        }
                    }
                    parent_override.insert(*id, None);
                }
                MountItem::Delete { id } => {
                    self.plugin_surfaces.remove(id);
                    parent_override.insert(*id, None);
                }
                _ => {}
            }
        }
    }

    fn reconcile_plugin_surfaces(&mut self) {
        let ids: Vec<NodeId> = self.plugin_surfaces.keys().copied().collect();
        let parent_control = self.engine.control();
        for id in ids {
            let attached = self.screen.is_attached(id);
            let measured_size = self
                .screen
                .bounds_in_root(id)
                .map(|b| b.size)
                .filter(|s| s.width.0 > 0.0 && s.height.0 > 0.0);
            let Some(slot) = self.plugin_surfaces.get_mut(&id) else {
                continue;
            };
            if let Some(size) = measured_size {
                slot.size = Some(size);
            }
            if !attached {
                // Detaching (`Remove`) stops and drops the child engine/VM
                // immediately while retaining `slot.props` for a later `Insert`.
                slot.running = None;
                continue;
            }
            // Align with macOS: never fabricate the parent window's viewport
            // size as the child surface's size before non-zero layout bounds.
            let size = slot.size.unwrap_or_default();
            let has_source = slot.props.as_ref().is_some_and(|p| p.source.is_some());
            if !has_source {
                slot.running = None;
                slot.props_dirty = false;
                continue;
            }
            if slot.running.is_some() && !slot.props_dirty {
                if let Some(child) = slot.running.as_mut()
                    && size != child.size
                    && size.width.0 > 0.0
                    && size.height.0 > 0.0
                {
                    child.size = size;
                    child.screen.set_viewport(size);
                    let mut child_env = self.environment;
                    child_env.window = size;
                    let control = child.engine.control();
                    control.resize(size);
                    control.set_environment(child_env);
                }
                continue;
            }
            // Stop any prior child VM before starting the replacement.
            slot.running = None;
            slot.props_dirty = false;
            let Some(props) = slot.props.as_ref() else {
                continue;
            };
            let bridge: Arc<dyn nsh_core::space_bridge::SpaceBridgeSink> =
                Arc::new(HeadlessBridgeSink {
                    control: parent_control.clone(),
                    id,
                });
            let ready_control = parent_control.clone();
            let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                ready_control.dispatch_event(id, EventKind::Ready, EventPayload::None);
            });
            let mut child_env = self.environment;
            child_env.window = size;
            match nsh_engine::plugin_surface::prepare_plugin_surface(
                props,
                size,
                child_env,
                self.plugin_ui_sets.clone(),
                bridge,
                Some(on_ready),
            ) {
                Ok(config) => match launch(config, Vec::new(), || ApproxTextEngine, None) {
                    Ok(launched) => {
                        let mut screen = Screen::default();
                        screen.set_viewport(size);
                        screen.set_native_header(false);
                        slot.running = Some(HeadlessPluginSurface {
                            engine: launched.engine,
                            batches: launched.batches,
                            errors: launched.errors,
                            screen,
                            size,
                        });
                    }
                    Err(err) => {
                        parent_control.dispatch_event(
                            id,
                            EventKind::Error,
                            EventPayload::Error {
                                message: format!("failed to start plugin surface: {err}"),
                            },
                        );
                    }
                },
                Err(message) => {
                    parent_control.dispatch_event(
                        id,
                        EventKind::Error,
                        EventPayload::Error { message },
                    );
                }
            }
        }
    }

    fn drain_plugin_surfaces(&mut self) -> bool {
        {
            let mut activity = false;
            let mut forwarded_errors: Vec<(NodeId, String)> = Vec::new();
            for (&id, slot) in &mut self.plugin_surfaces {
                let Some(child) = slot.running.as_mut() else {
                    continue;
                };
                while let Ok(batch) = child.batches.try_recv() {
                    child.screen.apply(&batch);
                    activity = true;
                }
                while let Ok(err) = child.errors.try_recv() {
                    forwarded_errors.push((id, err.message));
                    activity = true;
                }
            }
            for (id, message) in forwarded_errors {
                self.engine.control().dispatch_event(
                    id,
                    EventKind::Error,
                    EventPayload::Error { message },
                );
            }
            activity
        }
    }

    /// Applies the batches that came, without waiting.
    fn drain(&mut self) -> bool {
        self.tick_held_press();
        let mut applied = false;
        while let Ok(batch) = self.batches.try_recv() {
            self.apply(&batch);
            applied = true;
        }
        if self.drain_plugin_surfaces() {
            applied = true;
        }
        self.animator.tick(&mut self.screen);
        self.report_finished();
        applied
    }

    /// Applies the next batch, waiting until `deadline` at most, while the
    /// native animations run frame by frame; the app's errors are kept for
    /// the next check.
    fn pump(&mut self, deadline: Instant) -> Pumped {
        self.pump_framing(deadline, true)
    }

    /// As [`Headless::pump`], but a frame the app comes to want is not
    /// run: it returns [`Pumped::Batch`], so a settle on a manual clock
    /// runs its own checks (an owed route answer, a bundled file being
    /// read) before the frame.
    fn pump_unframed(&mut self, deadline: Instant) -> Pumped {
        self.pump_framing(deadline, false)
    }

    fn pump_framing(&mut self, deadline: Instant, may_frame: bool) -> Pumped {
        loop {
            self.tick_held_press();
            if self.exited {
                return Pumped::Exited;
            }
            // Its closed channels would wake the wait at once until the
            // deadline: the caller's check fails with why.
            if self.engine_stopped() {
                return Pumped::Error;
            }
            // On a manual clock a wanted frame comes at once; with no
            // batch from it, the caller looks again (and bounds the frames).
            let framed = self.wants_frames();
            if framed && !may_frame {
                return Pumped::Batch;
            }
            if framed && !self.frame(FRAME) {
                return Pumped::Error;
            }
            let wake = match self.animator.next_frame() {
                _ if framed => Instant::now(),
                Some(frame) if !self.clock.is_manual() => frame.min(deadline),
                _ => deadline,
            };
            let wake = if !self.clock.is_manual() {
                self.held_press_timeout()
                    .map_or(wake, |after| wake.min(Instant::now() + after))
            } else {
                wake
            };
            self.drain_plugin_surfaces();
            let mut timeout = wake.saturating_duration_since(Instant::now());
            if self.plugin_surfaces.values().any(|s| s.running.is_some()) {
                timeout = timeout.min(Duration::from_millis(10));
            }
            crossbeam_channel::select_biased! {
                recv(self.errors) -> error => {
                    if let Ok(error) = error {
                        self.seen.push(error);
                        return Pumped::Error;
                    }
                }
                recv(self.batches) -> batch => match batch {
                    Ok(batch) => {
                        self.apply(&batch);
                        return Pumped::Batch;
                    }
                    Err(_) => return Pumped::Timeout,
                },
                recv(self.stub.as_ref().map_or(&crossbeam_channel::never(), |(_, rx)| rx)) -> _ => {
                    return Pumped::Batch;
                }
                default(timeout) => {}
            }
            if framed {
                return Pumped::Timeout;
            }
            self.animator.tick(&mut self.screen);
            self.report_finished();
            if Instant::now() >= deadline {
                return Pumped::Timeout;
            }
        }
    }

    /// Applies the next batch, waiting `timeout` at most: the batch, or
    /// `None` when none came.
    pub fn next_batch(&mut self, timeout: Duration) -> Option<MountBatch> {
        if self.exited {
            return None;
        }
        let batch = self.batches.recv_timeout(timeout).ok()?;
        self.apply(&batch);
        Some(batch)
    }

    /// Once the quiet window has elapsed, a finite animation can end only
    /// on a frame or with another batch. On the system clock, passing the
    /// elapsed deadline to `pump` would poll and flush the engine between
    /// frames. A manual clock takes its frames immediately.
    fn quiet_deadline(&self, quiet_at: Instant, end: Instant) -> Instant {
        match self.animator.next_frame() {
            Some(frame)
                if frame > quiet_at && !self.clock.is_manual() && self.animator.finishing() =>
            {
                frame.min(end)
            }
            _ => quiet_at.min(end),
        }
    }

    /// Applies batches until none comes for `quiet` and no native
    /// animation that ends by itself runs, or for `limit` at most: false if
    /// the limit ended it.
    fn quiet(&mut self, quiet: Duration, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        // Frames on a manual clock come at once: the limit is its time too.
        let clock_end = self.clock.now() + limit;
        let mut last = Instant::now();
        loop {
            if self.clock.is_manual() && self.clock.now() >= clock_end {
                return false;
            }
            match self.pump(self.quiet_deadline(last + quiet, end)) {
                Pumped::Batch => last = Instant::now(),
                Pumped::Error | Pumped::Exited => return true,
                Pumped::Timeout => {
                    let now = Instant::now();
                    // Paused, a native animation holds its values.
                    let animating = self.animator.finishing() && !self.clock_paused;
                    if !animating && now >= last + quiet {
                        return true;
                    }
                    if now >= end {
                        return false;
                    }
                }
            }
        }
    }

    /// On a manual clock: applies batches until the app is idle, or for
    /// `limit` at most (of real time, and of the clock's while frames move
    /// it): false if the limit ended it. Idle is asked, not waited for:
    /// the engine ran everything sent to it and due now, its batches came
    /// and were applied, it wants no frame and no native animation that
    /// ends by itself runs. While the engine reads a bundled file, which
    /// ends by itself in real time, it waits for the read, `limit` at most.
    /// Before a wanted frame it waits for a stub route function's answer
    /// still owed and runs it, as a move does
    /// ([`Headless::await_route_answers`]). These waits share `SETTLE` of
    /// real time from the start, on top of `limit`; past it, the frames go
    /// on without them.
    /// While a request is in flight (its answer comes from elsewhere) or
    /// work keeps coming, it waits for the batches to stop for [`QUIET`],
    /// as on the system's clock.
    fn idle_on_manual_clock(&mut self, limit: Duration) -> bool {
        let start = Instant::now();
        let mut end = start + limit;
        // While the engine is still running what it was sent, the clock
        // does not move and nothing else can end the wait: real time is
        // not a deterministic limit then, so the wait goes on, `BUSY` at
        // most (#5692).
        let mut busy_end = start + BUSY.max(limit);
        let clock_end = self.clock.now() + limit;
        let mut busy = false;
        // Route function answers are waited for until `SETTLE` after the
        // settle began, a limit all its waits share (a move's waits each
        // get their own), and the answers that came are flushed before
        // the next frame.
        let route_end = start + SETTLE;
        let mut patient = true;
        let mut answered_first = false;
        self.busy_cut = false;
        loop {
            if self.exited || !self.errors.is_empty() || self.clock_failed() {
                return true;
            }
            let now = Instant::now();
            if self.clock.now() >= clock_end || now >= if busy { busy_end } else { end } {
                self.busy_cut = busy;
                return false;
            }
            if self.wants_frames() && !answered_first {
                let routes_answered = self.stub.as_ref().map(|(a, _)| a.answered());
                // A bundled file being read ends in real time: the frames
                // wait for it, so it lands at the clock moment the step
                // began however fast the host runs them (#5727).
                if self.reading(end) {
                    if !self.wait_unframed((Instant::now() + FRAME).min(end)) {
                        return true;
                    }
                    continue;
                }
                // Until the shared deadline, route function answers are
                // run before the clock moves on; past it, frames go on as
                // they did before.
                patient = patient && Instant::now() < route_end;
                // Read before the count: an answer is counted before it
                // stops being owed (`Elsewhere`'s drop), so one that is no
                // longer owed here is in the count read below.
                let owed = patient && self.route_answer_owed();
                // An answer that came while that flush ran may not have run
                // yet (it waits on the engine's queue): the next pass's
                // flush runs it, and what it sets off is looked at, before
                // the clock moves.
                if patient && self.stub.as_ref().map(|(a, _)| a.answered()) != routes_answered {
                    continue;
                }
                // A route function's answer runs before the clock moves
                // on, as in a move (`elapse`): it lands in the frame its
                // request was made in however long the function takes in
                // real time. Once the wait runs out (a function that holds
                // its answer), this settle waits for no more. The clock
                // stands still meanwhile, so the wait does not count against
                // the settle's limits; the flush below runs the answers, and
                // what they set off (a request, a file read, an error) is
                // looked at before a frame runs.
                if owed {
                    let (from, seen) = (Instant::now(), self.seen.len());
                    match self.wait_for_route_answers(route_end) {
                        RouteWait::Stopped => return true,
                        RouteWait::TimedOut => patient = false,
                        RouteWait::NoneOwed | RouteWait::Answered => {}
                    }
                    let waited = from.elapsed();
                    end += waited;
                    busy_end += waited;
                    // An error the app reported meanwhile ends the settle.
                    if self.seen.len() != seen {
                        return true;
                    }
                    answered_first = true;
                    continue;
                }
                self.frame(FRAME);
                self.drain();
                continue;
            }
            answered_first = false;
            let (applied, reported) = (self.applied, self.reported);
            let answered = self.host.calls_answered();
            let routes_answered = self.stub.as_ref().map(|(a, _)| a.answered());
            let (idle, _, own_work) = self.flush_until_due(busy_end);
            busy = self.flush_timed_out;
            self.drain();
            // An animation that ended in the drain was reported after the
            // engine said it was idle: the next flush runs what its end
            // sets off.
            if self.applied != applied
                || self.reported != reported
                || self.wants_frames()
                || !self.errors.is_empty()
            {
                continue;
            }
            if idle && self.host.calls_in_flight() == 0 {
                // An answer that came after the engine said it was idle
                // waits on its queue: the next flush runs it.
                if self.host.calls_answered() != answered {
                    continue;
                }
                return true;
            }
            // A bundled file being read (or a flush not answered yet) ends
            // by itself, and what it sets off may draw nothing: the engine
            // is asked again a frame on.
            if own_work {
                match self.pump_unframed((Instant::now() + FRAME).min(end)) {
                    Pumped::Batch | Pumped::Timeout => continue,
                    Pumped::Error | Pumped::Exited => return true,
                }
            }
            // The stub network's answers all wait for the clock to move, or
            // are held open: waiting in real time brings none of them.
            if self.host.calls_in_flight() == 0
                && let Some((awaited, _)) = &self.stub
                && awaited.none_in_real_time()
            {
                // A route function's answer that came after the flush waits
                // on the engine's queue: the next flush runs it.
                if Some(awaited.answered()) != routes_answered {
                    continue;
                }
                return true;
            }
            // What comes from elsewhere comes in real time.
            match self.pump_unframed((Instant::now() + QUIET).min(end)) {
                Pumped::Batch => {}
                Pumped::Error | Pumped::Exited => return true,
                // Nothing came for `QUIET` (no frame was wanted).
                Pumped::Timeout => return Instant::now() < end,
            }
        }
    }

    /// Settles steps by `network`'s answers still to come: on a manual
    /// clock a step does not wait in real time for answers that wait for
    /// the clock, and a route function's answer ends a wait at once.
    #[cfg(any(feature = "js", test))]
    pub(crate) fn watch_stub(&mut self, network: &StubNetwork) {
        let rx = network.awaited.subscribe();
        self.stub = Some((network.awaited.clone(), rx));
    }

    /// Applies batches until the app is done with a step, or for 2 s at
    /// most (an app updating all the time never is): false if the limit
    /// ended it. On a manual clock with a stub network watched (the
    /// runner's `open` routes), waiting for a route function's answer
    /// before a frame can add up to 2 s more. Either clock asks the engine whether it is idle
    /// ([`EngineControl::flush`]) instead of waiting for the batches to
    /// stop; on the system's clock a timer due within 100 ms, a pending
    /// frame or a native animation that ends by itself is waited for
    /// ([`Headless::idle_on_system_clock`]).
    pub fn settle(&mut self) -> bool {
        if self.clock.is_manual() {
            self.idle_on_manual_clock(SETTLE)
        } else {
            self.idle_on_system_clock(SETTLE)
        }
    }

    /// On the system's clock: applies batches until the app is done with a
    /// step, or for `limit` at most: false if the limit ended it. Done is
    /// asked, as on a manual clock, and means what waiting [`QUIET`] for no
    /// batch meant: the engine ran everything sent to it and its batches
    /// were applied, no frame it asked for is pending, no native animation
    /// that ends by itself runs, and nothing it runs by itself (a timer)
    /// comes due within [`QUIET`]. Something due sooner is waited for, until
    /// no batch came for [`QUIET`] as before. A
    /// request in flight, whose answer comes from elsewhere, is waited for
    /// by the batches stopping for [`QUIET`], as before.
    fn idle_on_system_clock(&mut self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        let mut last = Instant::now();
        let host_calls = self.host_calls_sent;
        loop {
            if self.exited || !self.errors.is_empty() || self.engine_stopped() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            let (applied, reported) = (self.applied, self.reported);
            let answered = self.host.calls_answered();
            let (idle, due, _) = self.flush_until_due(end);
            self.drain();
            if self.applied != applied || !self.errors.is_empty() {
                last = Instant::now();
                continue;
            }
            // An animation that ended in the drain was reported after the
            // engine said it was idle: the next flush runs what its end
            // sets off.
            if self.reported != reported {
                continue;
            }
            let framing = self.frames.load(Ordering::SeqCst) > 0 || self.animator.finishing();
            if !idle || self.host_calls_sent != host_calls {
                return self.quiet(QUIET, end.saturating_duration_since(Instant::now()));
            }
            // A call a handler (the test's) has not answered yet: its answer
            // comes from another thread, in real time.
            if self.host.calls_in_flight() > 0 {
                match self.pump((Instant::now() + FRAME).min(end)) {
                    Pumped::Batch => last = Instant::now(),
                    Pumped::Error | Pumped::Exited => return true,
                    Pumped::Timeout => {}
                }
                continue;
            }
            // One answered after the engine said it was idle (made in this
            // flush, or in flight before it) waits on its queue: the next
            // flush runs it.
            if self.host.calls_answered() != answered {
                continue;
            }
            let now = Instant::now();
            let soon = due.filter(|&at| at < now + QUIET);
            // What the wait for no batch would have ended, it still ends: a
            // timer that keeps coming due and renders nothing.
            let quiet = now >= last + QUIET && !self.animator.finishing();
            if (!framing && soon.is_none()) || quiet {
                return true;
            }
            // Wait for the frame, the animation's next frame or the timer.
            let wake = match soon {
                Some(at) if !framing => at,
                _ => now + FRAME,
            };
            match self.pump(self.quiet_deadline(last + QUIET, wake.min(end))) {
                Pumped::Batch => last = Instant::now(),
                Pumped::Error | Pumped::Exited => return true,
                Pumped::Timeout => {}
            }
        }
    }

    /// The step `idle`: applies batches until none comes for `quiet`, or
    /// for 10 s at most (false then). Long enough, it lets the engine's
    /// idle collection run (every second at most, after 0.3 s without
    /// work), so what the app keeps alive shows.
    pub fn idle(&mut self, quiet: Duration) -> Result<bool, String> {
        self.step("idle");
        let quiet = self.quiet(quiet, MAX_IDLE);
        self.check().map(|()| quiet)
    }

    /// Fails with the app's first error since the last check (an asset's
    /// failure is the log's only), or with what it asked that only a real
    /// platform answers.
    fn check(&mut self) -> Result<(), String> {
        if let Some(stopped) = self.stopped.get() {
            self.stop_reported = true;
            return Err(stopped.clone());
        }
        if let Some(lost) = &self.clock_lost {
            return Err(lost.clone());
        }
        if let Some(stalled) = self.clock_stalled.take() {
            return Err(stalled);
        }
        while let Ok(error) = self.errors.try_recv() {
            self.seen.push(error);
        }
        for error in std::mem::take(&mut self.seen) {
            failure(error)?;
        }
        if let Some(what) = self.screen.take_unsupported().first() {
            return Err(format!(
                "the app asked for {what}, which only a real platform answers: headless runs have none"
            ));
        }
        Ok(())
    }

    /// Settles after a step, answers the dialogs it showed (unless the
    /// caller answers them), and fails if the app threw.
    fn done(&mut self) -> Result<(), String> {
        if !self.settle() && self.busy_cut {
            return Err(format!(
                "the engine was still running what this step sent it after {} s of real \
                 time: the step did not finish",
                BUSY.as_secs()
            ));
        }
        if (!self.errors.is_empty() || !self.seen.is_empty()) && !self.exited {
            // `settle()` stops as soon as an error arrives; do a single flush of
            // events already queued by this step (such as a drag's release) so
            // their errors are drained here rather than leaking into the next step.
            let _ = self.flush(Instant::now() + SETTLE);
            self.drain();
        }
        self.check()?;
        loop {
            match (&mut self.dialogs, self.screen.pending_dialog()) {
                (_, None) | (Dialogs::Caller, _) => {}
                (dialogs, Some(dialog)) => {
                    let answer = match dialogs {
                        Dialogs::Handler(handler) => handler(dialog),
                        _ => default_answer(dialog)?,
                    };
                    self.answer(answer)?;
                    self.settle();
                    self.check()?;
                    continue;
                }
            }
            let files = match (&mut self.picks, self.screen.pending_pick()) {
                (_, None) | (Picks::Caller, _) => return Ok(()),
                (Picks::Default, Some(_)) => Vec::new(),
                (Picks::Handler(handler), Some((_, request))) => handler(&request),
            };
            self.pick(files)?;
            self.settle();
            self.check()?;
        }
    }

    /// Answers the oldest dialog not answered yet.
    fn answer(&mut self, answer: DialogAnswer) -> Result<(), String> {
        let dialog = self.screen.pending_dialog().ok_or("no dialog to answer")?;
        let typed = match &answer {
            DialogAnswer::TypeAndPress { text, .. } if dialog.input.is_none() => {
                return Err(format!(
                    "the dialog {} has no text field to type {text:?} into",
                    describe(dialog)
                ));
            }
            DialogAnswer::TypeAndPress { text, .. } => Some(text.as_str()),
            _ => None,
        };
        // The field's text as the user leaves it.
        let value = dialog
            .input
            .as_ref()
            .map(|input| typed.unwrap_or(&input.text).to_owned());
        let index = match &answer {
            DialogAnswer::Press(text) | DialogAnswer::TypeAndPress { button: text, .. } => {
                let index = dialog
                    .buttons
                    .iter()
                    .position(|b| b.text == *text)
                    .ok_or_else(|| {
                        let buttons: Vec<&str> =
                            dialog.buttons.iter().map(|b| b.text.as_str()).collect();
                        format!(
                            "the dialog {} has no button {text:?}: {buttons:?}",
                            describe(dialog)
                        )
                    })?;
                if let (Some(input), Some(value)) = (&dialog.input, &value)
                    && !input.enables(&dialog.buttons[index], value)
                {
                    return Err(format!(
                        "the button {text:?} of the dialog {} is disabled while its text field is empty",
                        describe(dialog)
                    ));
                }
                index as f64
            }
            DialogAnswer::Dismiss if dialog.cancelable => -1.0,
            DialogAnswer::Dismiss => {
                return Err(format!(
                    "the dialog {} cannot be dismissed: press one of its buttons",
                    describe(dialog)
                ));
            }
        };
        let id = f64::from(dialog.id);
        self.screen.answered();
        let mut payload = vec![
            ("id", PayloadValue::Number(id)),
            ("index", PayloadValue::Number(index)),
        ];
        if let Some(value) = value {
            payload.push(("value", PayloadValue::Str(value)));
        }
        self.engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Dialog,
            EventPayload::Map(payload),
        );
        Ok(())
    }

    /// The step `back`: goes back as the user does (a header's back button,
    /// the back key, or Escape on desktop OSes). On macOS, Windows, and Linux,
    /// Escape keymap bindings (including open `<Overlay onCancel>` components
    /// such as `Popover`, `Menu`, and `Select`) and a focused `closeOnEscape`
    /// app window dismiss first, matching those native hosts (and TUI); on the
    /// web, the real host runs `history.back()`, not Escape, so `back` goes
    /// straight to navigation. Otherwise, in the newest modal, else the whole
    /// screen, the innermost stack that can go back tells its top page
    /// (`onBackPress`, when it listens) and pops it (`onDismiss`) unless the
    /// page keeps the user (`popOnBack={false}`); without one, the newest
    /// dialog gets a close attempt (`onCancel`, reason `"cancel"`) and closes
    /// when `closeOnEscape`. Fails when there is nothing to go back from.
    pub fn back(&mut self) -> Result<(), String> {
        self.step("back");
        if matches!(self.environment.os, Os::MacOs | Os::Windows | Os::Linux)
            && self.desktop_escape_back()
        {
            return self.done();
        }
        if !self.go_back() {
            return Err(format!(
                "{}; {}",
                failure::NOTHING_TO_GO_BACK_FROM,
                self.on_screen()
            ));
        }
        self.done()
    }

    /// Runs [`Self::go_back`] as a settled `"back"` step without re-running
    /// desktop Escape keymap/window checks (for callers like
    /// `keyboard.press("escape")` that have already run them).
    pub(super) fn back_step(&mut self) -> Result<(), String> {
        self.step("back");
        if !self.go_back() {
            return Err(format!(
                "{}; {}",
                failure::NOTHING_TO_GO_BACK_FROM,
                self.on_screen()
            ));
        }
        self.done()
    }

    /// The step `setSheetDetent(<selector>, <detent>)`: the user moves the
    /// dialog `selector` names, presented as an iOS sheet with `detents`,
    /// to `detent`, one of them (a drag, its grabber, a screen reader), as
    /// iOS reports it: it rests there ([`Screen::sheet_detent`]) and the
    /// dialog hears `onDetentChange({ detent })`. Fails for a dialog that
    /// is no such sheet, or a detent not among its `detents`.
    pub fn set_sheet_detent(
        &mut self,
        selector: &str,
        detent: nsh_core::SheetDetent,
    ) -> Result<(), String> {
        self.step(format!("setSheetDetent({selector}, {detent:?})"));
        let id = self.screen.id(selector)?;
        self.screen
            .move_sheet(id, detent)
            .map_err(|e| format!("setSheetDetent({selector}): {e}"))?;
        self.engine
            .control()
            .dispatch_event(id, EventKind::DetentChange, detent.change_payload());
        self.done()
    }

    /// Goes back as a platform does; false when nothing could. The
    /// root's back listener hears it first, outside dialogs (the overlays'
    /// `onCancel`, `BackHandler`; what none takes comes back as the app's
    /// `Command::Back`, which goes back without asking).
    fn go_back(&mut self) -> bool {
        let control = self.engine.control();
        let target = self.screen.back_target();
        if !matches!(target, Back::Close { .. }) && self.screen.hears(ROOT_ID, EventKind::BackPress)
        {
            control.dispatch_event(ROOT_ID, EventKind::BackPress, EventPayload::None);
            return true;
        }
        self.go_back_to(target)
    }

    fn go_back_to(&mut self, target: Back) -> bool {
        let control = self.engine.control();
        match target {
            Back::Pop(screen) => {
                // Platforms tell a page that listens of every back press.
                if self.screen.hears(screen, EventKind::BackRequest) {
                    control.dispatch_event(screen, EventKind::BackRequest, EventPayload::None);
                }
                self.screen.pop(screen);
                self.leave_covered_pages();
                control.dispatch_event(screen, EventKind::Dismiss, EventPayload::None);
            }
            Back::Ask(screen) => {
                control.dispatch_event(screen, EventKind::BackRequest, EventPayload::None);
            }
            Back::Close {
                modal,
                close_on_escape,
            } => {
                let reason =
                    EventPayload::Map(vec![("reason", PayloadValue::Str("cancel".into()))]);
                control.dispatch_event(modal, EventKind::RequestClose, reason);
                if close_on_escape {
                    self.screen.close(modal);
                    self.modals_closed();
                    control.dispatch_event(modal, EventKind::Dismiss, EventPayload::None);
                }
            }
            Back::Nothing => return false,
        }
        true
    }

    /// The texts on screen, for errors: cut to
    /// [`SCREEN_TEXT_LIMIT`](crate::failure::SCREEN_TEXT_LIMIT) so a long
    /// document cannot flood the error.
    fn on_screen(&self) -> String {
        let texts = self.screen.texts();
        format!(
            "on screen: [{}]",
            crate::failure::screen_texts(&texts, Some(crate::failure::SCREEN_TEXT_LIMIT))
        )
    }

    /// The first render: waits for the app's first batch ([`WAIT`] at
    /// most), then until it is quiet.
    pub fn first_render(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + WAIT;
        while self.applied == 0 {
            match self.pump(deadline) {
                Pumped::Batch => {}
                Pumped::Error => self.check()?,
                Pumped::Exited => return self.check(),
                Pumped::Timeout => {
                    if Instant::now() >= deadline {
                        self.check()?;
                        return Err(failure::rendered_nothing(WAIT));
                    }
                }
            }
        }
        self.done()
    }

    /// Applies batches as they come for `time` of real time.
    fn pass_real_time(&mut self, time: Duration) {
        let started = Instant::now();
        while started.elapsed() < time && !self.engine_stopped() {
            let left = time.saturating_sub(started.elapsed());
            let deadline = Instant::now() + left.min(SETTLE);
            if let Pumped::Exited = self.pump(deadline) {
                return;
            }
        }
    }

    /// The step `wait(<ms>)`: applies batches for `time` (timers and
    /// animations run; on a manual clock, as `clock.runFor` moves it). On a paused clock the time is real time only
    /// ([`Headless::pause_clock`]).
    pub fn wait(&mut self, time: Duration) -> Result<(), String> {
        self.step(format!("wait({})", time.as_millis()));
        if self.clock_paused {
            self.pass_real_time(time);
        } else {
            self.elapse(time);
        }
        self.check()
    }

    /// Applies batches until `done` holds for the screen, `timeout` at
    /// most; the error names `what` and the texts on screen. On a manual
    /// clock the wait moves it, a display frame at a time (the timers due
    /// run on the way, as [`Headless::run_for`] runs them), looking after
    /// each frame, by `timeout` at most; it fails once the clock moved that
    /// far and `timeout` of real time passed too, so what comes from
    /// outside the app (a route's function, the network) has that long. On
    /// a paused clock ([`Headless::pause_clock`]) it waits in real time
    /// only, as on the system's clock, and leaves the clock where it is.
    pub fn wait_until(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl Fn(&Screen) -> bool,
    ) -> Result<(), String> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(crate::duration::clock_range)?;
        // A paused clock does not move: the wait is in real time only.
        let clock_end = if self.clock.is_manual() && !self.clock_paused {
            Some(
                self.clock
                    .now()
                    .checked_add(timeout)
                    .ok_or_else(crate::duration::clock_range)?,
            )
        } else {
            None
        };
        self.drain();
        self.check()?;
        while !done(&self.screen) {
            // The clock moves by the timeout at most; then the wait goes on
            // for what comes from outside the app, until as much real time
            // passed.
            let pumped = match clock_end {
                Some(end) if self.clock.now() < end => {
                    let left = end.saturating_duration_since(self.clock.now());
                    self.wait_frame(left.min(WAIT_STEP))
                }
                _ => self.pump(deadline),
            };
            match pumped {
                // An app that keeps rendering does not hold the wait past
                // its timeout: what it rendered is looked at once more.
                Pumped::Batch if done(&self.screen) => break,
                Pumped::Batch | Pumped::Timeout => {}
                Pumped::Error => self.check()?,
                Pumped::Exited => {
                    return Err(format!(
                        "{what} never happened: the app left; {}",
                        self.on_screen()
                    ));
                }
            }
            let over =
                Instant::now() >= deadline && clock_end.is_none_or(|end| self.clock.now() >= end);
            if over {
                return Err(format!(
                    "{}; {}",
                    failure::never_happened(what, timeout),
                    self.on_screen()
                ));
            }
        }
        Ok(())
    }

    /// The step `waitFor(<selector>)`: applies batches until a view on
    /// screen matches `selector` ([`Screen::matches`]), for [`WAIT`] at
    /// most.
    pub fn wait_for(&mut self, selector: &str) -> Result<(), String> {
        self.wait_for_within(selector, WAIT)
    }

    /// [`Headless::wait_for`], waiting `timeout` at most.
    pub fn wait_for_within(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        Selector::parse(selector)?;
        self.step(format!("waitFor({selector})"));
        self.wait_until(&format!("`{selector}` showing"), timeout, |s| {
            s.matches(selector) == Ok(true)
        })
    }

    /// The step `waitFor(<selector>, gone)`: applies batches until no view
    /// on screen matches `selector`, `timeout` at most.
    pub fn wait_for_gone(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        Selector::parse(selector)?;
        self.step(format!("waitFor({selector}, gone)"));
        self.wait_until(&format!("`{selector}` gone"), timeout, |s| {
            s.matches(selector) == Ok(false)
        })
    }

    /// Applies the next batch, or runs the native animations, for `timeout`
    /// at most: what a test polling a condition waits for between looks.
    pub fn next_change(&mut self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(crate::duration::clock_range)?;
        if let Pumped::Error = self.pump(deadline) {
            self.check()?;
        }
        self.check()
    }

    /// What a test polling a condition waits for between looks, as
    /// [`Headless::wait_until`] waits: on a manual clock, moves it by a
    /// display frame (`timeout` of the app's time at most) and applies what
    /// came, giving how far the clock moved; on the system's clock or a
    /// paused one ([`Headless::pause_clock`]), [`Headless::next_change`]
    /// (and zero).
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Duration, String> {
        if !self.clock.is_manual() {
            return self.next_change(timeout).map(|()| Duration::ZERO);
        }
        // A paused clock does not move: a short look in real time, so a
        // condition polled between looks is looked at often.
        if self.clock_paused {
            return self
                .next_change(timeout.min(PAUSED_LOOK))
                .map(|()| Duration::ZERO);
        }
        // The wait looks at the app again only when a step brought
        // something: a timer due ten seconds away must not cost 625 round
        // trips (nor 625 frames of 16 ms).
        let mut moved = Duration::ZERO;
        while moved < timeout {
            // An app that left takes no frame, but the wait's time runs out.
            let by = WAIT_STEP.min(timeout - moved);
            let before = self.clock.now();
            let pumped = self.wait_frame(by);
            // A withdrawn move did not move the clock: it does not count.
            moved += if self.exited {
                by
            } else {
                self.clock.now().saturating_duration_since(before)
            };
            if !matches!(pumped, Pumped::Timeout) {
                break;
            }
        }
        self.check().map(|()| moved)
    }

    /// On a manual clock: a frame of a wait, `by` after the last, and what
    /// it brought; then a batch or an error that comes within
    /// [`FRAME_LOOK`] of real time.
    fn wait_frame(&mut self, by: Duration) -> Pumped {
        if self.exited {
            return Pumped::Exited;
        }
        if self.engine_stopped() {
            return Pumped::Error;
        }
        if !self.frame(by) {
            // The clock did not move: the wait would never see it reach
            // its end. The step fails at its check.
            return Pumped::Error;
        }
        if self.drain() {
            return Pumped::Batch;
        }
        crossbeam_channel::select_biased! {
            recv(self.errors) -> error => match error {
                Ok(error) => {
                    self.seen.push(error);
                    Pumped::Error
                }
                Err(_) => Pumped::Timeout,
            },
            recv(self.batches) -> batch => match batch {
                Ok(batch) => {
                    self.apply(&batch);
                    Pumped::Batch
                }
                Err(_) => Pumped::Timeout,
            },
            default(FRAME_LOOK) => Pumped::Timeout,
        }
    }

    /// The one view `pick` gave for `selector`, or the error a step on
    /// `what` fails with.
    fn picked(&self, pick: Pick, selector: &str, what: &str) -> Result<NodeId, String> {
        match pick {
            Pick::One(id) => Ok(id),
            Pick::None => Err(format!(
                "{}; {}",
                failure::not_found(what, selector),
                self.on_screen()
            )),
            Pick::Many(n) => Err(format!(
                "`{selector}` matches {n} {what}s: say which (`{selector} >> nth=0`), or look inside \
                 a view around it (`id:list >> {selector}`)"
            )),
            Pick::Disabled => Err(format!(
                "{}; {}",
                failure::disabled(selector, what),
                self.on_screen()
            )),
        }
    }

    /// Whether a view on screen shows the text `text`.
    pub fn shows(&self, text: &str) -> bool {
        self.screen.shows(text)
    }

    /// The step `press(<selector>)`: presses what `selector` names, as a
    /// tap does ([`Screen::press_target`]: `"Save"` presses the button
    /// whose test id, label or text it is), sending the view's
    /// `onPressDown` once a finger went down on it, then `onPressUp` and
    /// `onPress` once it lifted, as platforms report it to the views around
    /// it that listen to touches (an overlay's `onPressOutside` hears it;
    /// a responder hears `onResponderRelease` before `onPress`). A
    /// text field that listens to presses takes the focus first, as a tap
    /// in it does.
    pub fn press(&mut self, selector: &str) -> Result<(), String> {
        self.press_with(selector, None)
    }

    /// [`Headless::press`] with the pointer at `at` in the view `selector`
    /// names (its top left corner), else where a tap lands (`None`).
    pub(crate) fn press_with(
        &mut self,
        selector: &str,
        offset: Option<Point<Points>>,
    ) -> Result<(), String> {
        let parsed = Selector::parse(selector)?;
        self.step(match offset {
            Some(at) => format!("press({selector}, {}, {})", at.x.0, at.y.0),
            None => format!("press({selector})"),
        });
        self.input_with(InputModality::Pointer);
        let pick = self.screen.pressable(&parsed);
        let mut id = self.picked(pick, selector, "pressable view")?;
        let mut routed = None;
        // Where on the page the finger lands, when the test gives a point.
        let mut page = None;
        // Where it lands otherwise: the part of the view that is visible.
        let mut landed = None;
        if let Some(offset) = offset {
            let named = match self.screen.resolve(&parsed)[..] {
                [named] => named,
                _ => id,
            };
            // The offset is in the view, where it is drawn.
            let Some(point) = self.screen.point_in_root(named, offset) else {
                return Err(format!(
                    "`{selector}` has no bounds to place a press at {}, {}; {}",
                    offset.x.0,
                    offset.y.0,
                    self.on_screen()
                ));
            };
            page = Some(point);
            // A real finger lands where the view is drawn, so what covers
            // that point takes the press, as it does at the middle.
            if let Some((to, inside)) = self.screen.routed_press(id, point) {
                (id, routed) = (to, Some(inside));
            } else if let Some(cover) = self.screen.covering(id, point) {
                return Err(format!(
                    "{}; {}",
                    failure::covered(selector, &self.screen.selector_of(cover)),
                    self.on_screen()
                ));
            }
        } else if let Some(target) = self.screen.bounds_in_root(id) {
            // A real finger lands where the view is drawn: a view drawn over
            // it there takes the press, so the step fails as the user would.
            // The finger goes on the part of the view that is visible — a
            // view across a scroll view's fold is pressed on the half left
            // visible, its laid-out center lying below the fold, on the bar
            // under it; a view nothing of which is on screen (a target
            // scrolled out of view) keeps its laid-out center, which a press
            // still reaches as before. A view that takes no pointer (in a
            // `pointerEvents: none` subtree, as a data table's cells under
            // its hit layer) is pressed where it is, by the view a pointer
            // there reaches. All of it is where the views are drawn, their
            // transforms (animated ones at their value now) applied.
            let point = self
                .screen
                .press_point(&parsed, id)
                .unwrap_or(target.size.center());
            let point = self
                .screen
                .point_in_root(id, point)
                .unwrap_or(target.origin + point);
            let visible = self.screen.visible_bounds_in_root(id);
            let point = match visible {
                Some(visible) if visible.contains(&point) => point,
                Some(visible) => visible.center(),
                None => point,
            };
            landed = Some(point);
            if let Some((to, inside)) = self.screen.routed_press(id, point) {
                (id, routed) = (to, Some(inside));
            } else if (visible.is_some() || target.is_empty())
                && let Some(cover) = self.screen.covering(id, point)
            {
                return Err(format!(
                    "{}; {}",
                    failure::covered(selector, &self.screen.selector_of(cover)),
                    self.on_screen()
                ));
            }
        }
        let at = page
            .or_else(|| {
                self.screen
                    .canvas_node(&parsed)
                    .and_then(|(canvas, center)| self.screen.point_in_root(canvas, center))
            })
            .or(landed);
        self.activate_window_of(id);
        // The finger, as platforms report it to the views around it that
        // listen to touches (an overlay's `onPressOutside` among them).
        let path = self.screen.touch_path(id);
        let down = self.clock.now();
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::Start, path.clone(), at, down);
        }
        // A text field that listens to presses (a combobox's) takes the
        // focus as a tap's does, then hears the press.
        if self.screen.input(id).is_some_and(|i| i.config.editable)
            && self.screen.focused() != Some(id)
        {
            self.move_focus(Some(id));
        }
        let inside = routed.or_else(|| match page {
            Some(page) => self.screen.local_point(id, page),
            None => self.screen.press_point(&parsed, id),
        });
        let payload = self.press_payload(id, inside);
        self.send(id, EventKind::PressDown, payload.clone());
        // The finger lifts before the press ends, as platforms report it:
        // `onResponderRelease` and `onTouchEnd` come before `onPressUp`
        // and `onPress`.
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::End, path, at, down);
        }
        self.send(id, EventKind::PressUp, payload.clone());
        self.send(id, EventKind::Press, payload);
        self.done()
    }

    /// The step `pressAt(<selector>, <x>, <y>)`: [`Headless::press`] with
    /// the pointer at `at` in the view `selector` names (its top left
    /// corner). The events tell the view where that is in it and in the
    /// root.
    pub fn press_at(&mut self, selector: &str, at: Point<Points>) -> Result<(), String> {
        let parsed = Selector::parse(selector)?;
        self.step(format!("pressAt({selector}, {}, {})", at.x.0, at.y.0));
        self.input_with(InputModality::Pointer);
        let pick = self.screen.pressable(&parsed);
        let id = self.picked(pick, selector, "pressable view")?;
        // `at` is in the view the selector names, which may be inside the
        // pressable the press goes to (a paragraph's text in an editor):
        // it is moved into that view's coordinates. The touch reports it
        // in the root, as `press` reports a canvas node's center.
        let (page, at) = self.press_coordinates(&parsed, id, at);
        self.activate_window_of(id);
        let path = self.screen.touch_path(id);
        let down = self.clock.now();
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::Start, path.clone(), page, down);
        }
        let payload = self.press_payload(id, Some(at));
        self.send(id, EventKind::PressDown, payload.clone());
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::End, path, page, down);
        }
        self.send(id, EventKind::PressUp, payload.clone());
        self.send(id, EventKind::Press, payload);
        self.done()
    }

    /// A press at `at` in `view` (else the view's center), in that view
    /// and in the root, with the modifier keys held (`keyboard.down`). Presses on one view within
    /// [`CLICK_INTERVAL`] and [`CLICK_DISTANCE`] of each other count up (`clicks` 2 is a double
    /// press), as the platforms count them: a press elsewhere on the same view (another cell of a
    /// canvas) is a first click. `None` when the view has no
    /// bounds.
    fn press_payload(&mut self, view: NodeId, at: Option<Point<Points>>) -> EventPayload {
        // In a terminal a press gives the stop it is on (or in) the
        // focus, as terminal apps do, and Tab goes on from there.
        let stop = (self.environment.idiom == nsh_core::platform::Idiom::Terminal)
            .then(|| self.screen.stop_around(view))
            .flatten();
        let desktop = self.environment.idiom == nsh_core::platform::Idiom::Desktop;
        if let Some(stop) = stop {
            self.move_focus(Some(stop));
        } else if self.screen.key_focus().is_some_and(|id| id != view)
            || (desktop
                && self.screen.focused().is_some_and(|id| id != view)
                && !self.screen.keeps_focus(view))
        {
            // A pointer's press takes the keyboard focus off the view Tab
            // gave it to, and on the desktops off a field it is outside of
            // (unless pressed in a `focusable={false}` view).
            self.move_focus(None);
        }
        let Some(bounds) = self.screen.bounds_in_root(view) else {
            return EventPayload::None;
        };
        let position = at.unwrap_or_else(|| {
            point(
                Points(bounds.size.width.0 / 2.0),
                Points(bounds.size.height.0 / 2.0),
            )
        });
        // On the page where the view draws that point, its transforms and
        // those around it applied.
        let page_position = self
            .screen
            .point_in_root(view, position)
            .unwrap_or(bounds.origin + position);
        let now = self.clock.now();
        let clicks = match self.last_press {
            Some((last, at, from, clicks))
                if last == view
                    && now.duration_since(at) < CLICK_INTERVAL
                    && (page_position.x - from.x).abs().0 <= CLICK_DISTANCE
                    && (page_position.y - from.y).abs().0 <= CLICK_DISTANCE =>
            {
                clicks + 1
            }
            _ => 1,
        };
        self.last_press = Some((view, now, page_position, clicks));
        EventPayload::Press(PressEvent {
            position,
            page_position,
            modifiers: self.held,
            clicks,
        })
    }

    fn press_coordinates(
        &self,
        parsed: &Selector,
        id: NodeId,
        at: Point<Points>,
    ) -> (Option<Point<Points>>, Point<Points>) {
        let named = match self.screen.resolve(parsed)[..] {
            [named] => named,
            _ => id,
        };
        let page = self
            .screen
            .bounds_in_root(named)
            .map(|bounds| bounds.origin + at);
        let at = match (page, self.screen.bounds_in_root(id)) {
            (Some(page), Some(target)) => page - target.origin,
            _ => at,
        };
        (page, at)
    }

    /// The step `longPressAt(<selector>, <x>, <y>)`: [`Headless::long_press`]
    /// with the finger at `at` in the view `selector` names (its top left
    /// corner), as [`Headless::press_at`] places a press.
    pub fn long_press_at(&mut self, selector: &str, at: Point<Points>) -> Result<(), String> {
        let parsed = Selector::parse(selector)?;
        self.step(format!("longPressAt({selector}, {}, {})", at.x.0, at.y.0));
        self.input_with(InputModality::Pointer);
        let pick = self.screen.long_pressable(&parsed);
        let id = self.picked(pick, selector, "pressable view")?;
        let delay = self.screen.long_press_delay(id).map_or(
            Ok(Duration::from_millis(500)),
            crate::duration::long_press_delay,
        )?;
        let (page, at) = self.press_coordinates(&parsed, id, at);
        self.activate_window_of(id);
        let path = self.screen.touch_path(id);
        let down = self.clock.now();
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::Start, path.clone(), page, down);
        }
        let payload = self.press_payload(id, Some(at));
        self.send(id, EventKind::PressDown, payload.clone());
        self.elapse(delay);
        self.send(id, EventKind::LongPress, payload.clone());
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::End, path, page, down);
        }
        self.send(id, EventKind::PressUp, payload);
        self.done()
    }

    /// The step `longPress(<selector>)`: holds a finger on what `selector`
    /// names (or the nearest view around it that hears long presses or
    /// presses) for its `delayLongPress` (500 ms), as a long press does:
    /// `onPressDown`, `onLongPress`, then `onPressUp`; no `onPress` follows.
    pub fn long_press(&mut self, selector: &str) -> Result<(), String> {
        self.long_press_position(selector, None)
    }

    fn long_press_position(
        &mut self,
        selector: &str,
        at: Option<Point<Points>>,
    ) -> Result<(), String> {
        let parsed = Selector::parse(selector)?;
        self.step(format!("longPress({selector})"));
        self.input_with(InputModality::Pointer);
        let pick = self.screen.long_pressable(&parsed);
        let id = self.picked(pick, selector, "pressable view")?;
        let delay = self.screen.long_press_delay(id).map_or(
            Ok(Duration::from_millis(500)),
            crate::duration::long_press_delay,
        )?;
        self.activate_window_of(id);
        let path = self.screen.touch_path(id);
        let (page, inside) = at
            .map(|at| self.press_coordinates(&parsed, id, at))
            .map(|(page, inside)| (page, Some(inside)))
            .unwrap_or_else(|| (None, self.screen.press_point(&parsed, id)));
        let down = self.clock.now();
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::Start, path.clone(), page, down);
        }
        let payload = self.press_payload(id, inside);
        self.send(id, EventKind::PressDown, payload.clone());
        self.elapse(delay);
        self.send(id, EventKind::LongPress, payload.clone());
        if !path.is_empty() {
            self.send_touch(id, nsh_core::TouchPhase::End, path, page, down);
        }
        self.send(id, EventKind::PressUp, payload);
        self.done()
    }

    /// Text edits from the on-screen keyboard leave the last input modality
    /// alone. Explicit hardware presses still go through `send_key`.
    fn software_keyboard_visible(&self) -> bool {
        self.environment.keyboard_height > Points::ZERO
    }

    /// The step `clear(<selector>)`: empties the input `selector` names, as
    /// the native drivers do: Select All, then Backspace, both through the
    /// keyboard. A plain input's whole text goes in one `onKeyPress` of
    /// `Backspace` and an edit to nothing; a view that keeps its own
    /// selection (`Editor`) selects and deletes its whole document through
    /// its bindings of those keys, not just what its keyboard sink holds.
    pub fn clear(&mut self, selector: &str) -> Result<(), String> {
        let id = self.input_step(selector, format!("clear({selector})"))?;
        if !self.software_keyboard_visible() {
            self.input_with(InputModality::Keyboard);
        }
        // Each key on the screen as the last left it: the focus' own
        // bindings (an `Editor`'s) are mounted once the focus settles.
        for key in ["mod+a", "backspace"] {
            self.settle();
            if self.screen.focused() != Some(id) {
                break;
            }
            if self.software_keyboard_visible() {
                self.software_edit(id, key)?;
            } else {
                self.send_key(key)?;
            }
        }
        self.done()
    }

    /// The step `type(<selector>, <text>)`: types `text` at the caret of
    /// the input `selector` names (here always the end of its text, or over
    /// it all while `selectTextOnFocus` selected it; a view
    /// that keeps its own selection, such as `Editor`, types over it, as
    /// the native drivers do) (the matching view, or the first input in
    /// it; `text:` also matches what an input holds or its placeholder),
    /// as a keyboard does: the input takes the focus, then each character
    /// is a key (`onKeyPress`) and an edit (`onChange`); a line break
    /// in a single-line input is the return key ([`Headless::submit`]). A
    /// character past `maxLength` is dropped.
    pub fn type_text(&mut self, selector: &str, text: &str) -> Result<(), String> {
        let id = self.input_step(selector, format!("type({selector}, {text:?})"))?;
        if !self.software_keyboard_visible() {
            self.input_with(InputModality::Keyboard);
        }
        for c in text.chars() {
            let multiline = self.screen.input(id).is_some_and(|i| i.config.multiline);
            if c == '\n' && !multiline {
                self.return_key(id);
            } else {
                self.key(id, c);
            }
        }
        self.done()
    }

    /// The step `paste(<selector>, <content>)`: the user pastes `content`
    /// into the input `selector` names, as a paste with it on the clipboard
    /// does: the input takes the focus, `onPaste` reports it, then, while
    /// `pasteBehavior` inserts, its text is inserted at the end (a single
    /// line takes line breaks as spaces; within `maxLength`): one edit
    /// (`onChange`), no keys.
    pub fn paste(&mut self, selector: &str, content: &nsh_core::PasteEvent) -> Result<(), String> {
        let id = self.input_step(selector, format!("paste({selector})"))?;
        self.paste_into(id, content);
        self.done()
    }

    /// The user's paste of `content` into input `id`: it hears `onPaste`,
    /// then its text goes in as `pasteBehavior` says.
    pub(crate) fn paste_into(&mut self, id: NodeId, content: &nsh_core::PasteEvent) {
        self.send(
            id,
            EventKind::Paste,
            EventPayload::Paste(Box::new(content.clone())),
        );
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        if input.config.paste_behavior != nsh_core::PasteBehavior::Insert || content.text.is_empty()
        {
            return;
        }
        self.insert_text(id, &content.text);
    }

    /// `text` goes into input `id` as the user's edit (a paste, the app's
    /// `insertText`): at the end, where the caret is here (a single line
    /// takes line breaks as spaces; within `maxLength`), one `onChange`,
    /// no keys.
    pub(crate) fn insert_text(&mut self, id: NodeId, text: &str) {
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        if !input.config.editable {
            return;
        }
        let mut text = nsh_core::text_edit::pasted(text, input.config.multiline);
        // The selection is replaced.
        let range = input.edit_range();
        let kept = char_len(&input.text) - char_len(&input.text[range.clone()]);
        if let Some(max) = input.config.max_length {
            let room = (max as usize).saturating_sub(kept);
            text.truncate(clip_chars(&text, room).len());
        }
        // Inserting nothing over a selection deletes it, as the platforms
        // do (a terminal empties its hidden input this way).
        if text.is_empty() && range.is_empty() {
            return;
        }
        input.replace(range, &text);
        input.count += 1;
        let payload = EventPayload::Text {
            text: input.text.clone(),
            count: input.count,
        };
        self.report_edit(id, payload);
    }

    /// `commitComposition`: what input `id` composes goes into its text as
    /// the user's commit (one `onChange`), then the composition ends. A
    /// value the app set while it composed stays instead, as the platforms
    /// apply such a value at the composition's end, in place of what was
    /// composed.
    fn commit_composition(&mut self, id: NodeId) {
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        let Some(composed) = input.composition.clone() else {
            return;
        };
        if !input.valued_while_composing {
            let range = input.edit_range();
            input.replace(range, &composed);
            input.count += 1;
            let payload = EventPayload::Text {
                text: input.text.clone(),
                count: input.count,
            };
            self.report_edit(id, payload);
        }
        self.set_composition(id, None);
    }

    /// The step `submit(<selector>)`: the return key in the input
    /// `selector` names, as its `submitBehavior` says: `onSubmit`
    /// (and the focus leaves it, by default in a single line), or a line
    /// break in a multiline input. While an input method is composing,
    /// the return key commits the composition and submits nothing, as
    /// `keyboard.press("enter")` does.
    pub fn submit(&mut self, selector: &str) -> Result<(), String> {
        let id = self.focus_step(selector, format!("submit({selector})"))?;
        if !self.software_keyboard_visible() {
            self.input_with(InputModality::Keyboard);
        }
        self.return_key(id);
        self.done()
    }

    /// Starts a step on the input `selector` names and focuses it; what an
    /// input method composes in it ends, as a key or a paste commits it.
    fn input_step(&mut self, selector: &str, step: String) -> Result<NodeId, String> {
        let id = self.focus_step(selector, step)?;
        self.set_composition(id, None);
        Ok(id)
    }

    /// The step `compose(<selector>, <text>)`: an input method composes
    /// `text` in the input `selector` names, marked at the end of its
    /// text in place of what it composed (`onCompositionChange`), as a
    /// user typing pinyin sees it; empty, the composition ends with
    /// nothing committed. The core measures the input with it.
    pub fn compose(&mut self, selector: &str, text: &str) -> Result<(), String> {
        let id = self.focus_step(selector, format!("compose({selector}, {text:?})"))?;
        self.set_composition(id, (!text.is_empty()).then(|| text.to_owned()));
        self.done()
    }

    /// Input `id`'s composition becomes `marked` (`None`: it ends),
    /// reported to the core and as `onCompositionChange` if it changed.
    fn set_composition(&mut self, id: NodeId, marked: Option<String>) {
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        if input.composition == marked {
            return;
        }
        let shown = marked.as_ref().map(|m| format!("{}{m}", input.text));
        let payload = EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(marked.is_some())),
            (
                "text",
                PayloadValue::Str(marked.clone().unwrap_or_default()),
            ),
        ]);
        input.composition = marked;
        input.valued_while_composing = false;
        self.engine.control().input_composing(id, shown);
        self.send(id, EventKind::CompositionChange, payload);
    }

    /// Starts a step on the input `selector` names and focuses it.
    fn focus_step(&mut self, selector: &str, step: String) -> Result<NodeId, String> {
        let parsed = Selector::parse(selector)?;
        self.step(step);
        let pick = self.screen.input_view(&parsed);
        let id = self.picked(pick, selector, "input")?;
        if self.screen.input(id).is_some_and(|i| !i.config.editable) {
            return Err(format!("the input `{selector}` is not editable"));
        }
        if self.screen.focused() != Some(id) {
            if let Some(old) = self.screen.focused() {
                self.set_focused_state(old, false);
                self.send(old, EventKind::Blur, EventPayload::None);
            }
            self.screen.set_focused(Some(id));
            self.set_focused_state(id, true);
            self.send(id, EventKind::Focus, EventPayload::None);
            self.select_on_focus(id);
        }
        Ok(id)
    }

    /// Sends `kind` to view `id` if it reports it, as platforms do.
    fn send(&self, id: NodeId, kind: EventKind, payload: EventPayload) {
        if self.screen.hears(id, kind) {
            self.engine.control().dispatch_event(id, kind, payload);
        }
    }

    /// The timestamp of input at `at` on the app's clock: milliseconds
    /// since the driver started. Key and touch events share it, as a
    /// platform's do, so a test can compare their times; on a manual clock
    /// it follows the test's moves.
    pub(super) fn event_time(&self, at: nsh_core::time::Instant) -> f64 {
        at.saturating_duration_since(self.epoch).as_secs_f64() * 1000.0
    }

    /// A finger going down on (or lifting from) `target`, reported on the
    /// root with the views around it that listen to touches. Its
    /// `timestamp` is the input's time ([`Headless::event_time`]) when it
    /// went `down`, plus the app's time since: a long press lifts its
    /// delay after it went down.
    fn send_touch(
        &self,
        target: NodeId,
        phase: nsh_core::TouchPhase,
        path: Vec<NodeId>,
        at: Option<Point<Points>>,
        down: nsh_core::time::Instant,
    ) {
        let location = at.and_then(|p| self.screen.local_point(target, p));
        let since = self.clock.now().saturating_duration_since(down);
        let touch = nsh_core::TouchEvent {
            phase,
            timestamp: self.event_time(down) + since.as_secs_f64() * 1000.0,
            points: vec![nsh_core::TouchPoint {
                id: 0,
                target,
                path,
                page: at.unwrap_or_default(),
                location: location.unwrap_or_default(),
                changed: true,
                pointer_type: nsh_core::PointerType::Touch,
                pressure: nsh_core::TouchPoint::default_pressure(phase, true),
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
            modifiers: self.held,
            activated: None,
        };
        self.engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Touch,
            EventPayload::Touch(Box::new(touch)),
        );
    }

    fn key_press(&self, id: NodeId, key: &str) {
        self.send(
            id,
            EventKind::KeyPress,
            EventPayload::Map(vec![("key", PayloadValue::Str(key.to_owned()))]),
        );
    }

    /// The key `c` in input `id`: its text grows by it, within
    /// `maxLength`.
    fn key(&mut self, id: NodeId, c: char) {
        if self.screen.input(id).is_none_or(|i| !i.config.editable) {
            return;
        }
        self.key_press(
            id,
            &if c == '\n' {
                "Enter".into()
            } else {
                c.to_string()
            },
        );
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        // The selection is replaced.
        let range = input.edit_range();
        let kept = char_len(&input.text) - char_len(&input.text[range.clone()]);
        if input
            .config
            .max_length
            .is_some_and(|max| kept + 1 > max as usize)
        {
            return;
        }
        input.replace(range, c.encode_utf8(&mut [0; 4]));
        input.count += 1;
        let payload = EventPayload::Text {
            text: input.text.clone(),
            count: input.count,
        };
        self.report_edit(id, payload);
    }

    /// Input `id` took the focus: with `selectTextOnFocus` its whole text
    /// is selected, reported as the platforms report a selection.
    pub(crate) fn select_on_focus(&mut self, id: NodeId) {
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        if !input.config.select_text_on_focus {
            return;
        }
        self.select_all(id);
    }

    /// Input `id`'s whole text is selected (Select All, or `selectTextOnFocus`),
    /// reported as the platforms report a selection.
    pub(crate) fn select_all(&mut self, id: NodeId) {
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        input.select_all();
        self.report_selected(id);
    }

    /// `setSelection(start, end)` on input `id`: UTF-16 offsets of its text
    /// are selected, so the next edit replaces them, reported as the
    /// platforms report a selection.
    fn set_selection_in(&mut self, id: NodeId, start: u32, end: u32) {
        let Some(input) = self.screen.input_mut(id) else {
            return;
        };
        input.select_utf16(start, end);
        self.report_selected(id);
    }

    /// `onSelectionChange` of input `id` with what is selected in it.
    fn report_selected(&self, id: NodeId) {
        let Some(input) = self.screen.input(id) else {
            return;
        };
        let range = input.edit_range();
        let start = input.text[..range.start].encode_utf16().count() as f64;
        let end = input.text[..range.end].encode_utf16().count() as f64;
        self.send(
            id,
            EventKind::SelectionChange,
            EventPayload::Map(vec![
                ("start", PayloadValue::Number(start)),
                ("end", PayloadValue::Number(end)),
            ]),
        );
    }

    /// The user's edit of input `id`: `onChangeText` with `payload` and
    /// the caret it leaves ([`Self::report_selection`]), in the order the
    /// platform reports them. AppKit and UIKit tell of the selection
    /// (`textViewDidChangeSelection:`) before the text (`textDidChange:`,
    /// `textViewDidChange:`), so an app reads the caret against the text it
    /// set last, not against the value it sets for this edit; Android, GTK
    /// and Win32 report the text first.
    pub(crate) fn report_edit(&self, id: NodeId, payload: EventPayload) {
        let selection_first = matches!(self.environment.os, Os::MacOs | Os::Ios);
        if selection_first {
            self.report_selection(id);
        }
        // Always reported: the engine keeps the text for layout and for
        // dropping stale values, whether JS listens or not.
        self.engine
            .control()
            .dispatch_event(id, EventKind::ChangeText, payload);
        if !selection_first {
            self.report_selection(id);
        }
    }

    /// `onSelectionChange` and `onCaretMove` of input `id` after an edit,
    /// as the platforms report them: the caret at the end of its text
    /// ([`Screen::input_caret`]).
    pub(crate) fn report_selection(&self, id: NodeId) {
        let Some(input) = self.screen.input(id) else {
            return;
        };
        let end = PayloadValue::Number(input.caret_utf16() as f64);
        self.send(
            id,
            EventKind::SelectionChange,
            EventPayload::Map(vec![("start", end.clone()), ("end", end)]),
        );
        let caret = self.screen.input_caret(id).unwrap_or_default();
        self.send(id, EventKind::CaretMove, EventPayload::caret(caret));
    }

    /// The return key in input `id`.
    fn return_key(&mut self, id: NodeId) {
        let Some(input) = self.screen.input(id) else {
            return;
        };
        // The platforms give a Return during a composition to the input
        // method: it commits what is composed and submits nothing.
        if input.composition.is_some() {
            self.commit_composition(id);
            return;
        }
        if !input.config.editable {
            return;
        }
        let behavior = input.config.submit();
        let payload = EventPayload::Text {
            text: input.text.clone(),
            count: input.count,
        };
        if behavior == SubmitBehavior::Newline {
            self.key(id, '\n');
            return;
        }
        self.key_press(id, "Enter");
        self.send(id, EventKind::SubmitEditing, payload);
        if behavior == SubmitBehavior::BlurAndSubmit {
            self.screen.set_focused(None);
            self.set_focused_state(id, false);
            self.send(id, EventKind::Blur, EventPayload::None);
        }
    }

    /// One display frame of a gesture: a frame that needs nothing produces
    /// no batch, and a late one is applied with the next. On the system's
    /// clock it ends at the first batch, so a gesture's touches, timed on
    /// that clock, report the time it really took.
    fn display_frame(&mut self) {
        if self.clock.is_manual() {
            self.frame(FRAME);
            self.drain();
            return;
        }
        let frame = Instant::now() + FRAME;
        while Instant::now() < frame {
            if let Pumped::Batch | Pumped::Exited = self.pump(frame) {
                break;
            }
        }
    }

    /// The step `scroll(<selector>, <distance>)`: drags the scroll view
    /// `selector` names (the matching view, the nearest scroll view around
    /// it, else the first in it) by `distance` points along its axis
    /// (negative: back), 10 points per display frame, within its content.
    /// Fails if it cannot move that way at all, or the user cannot scroll it
    /// (`scrollable={false}`).
    pub fn scroll(&mut self, selector: &str, distance: Points) -> Result<(), String> {
        let parsed = Selector::parse(selector)?;
        self.step(format!("scroll({selector}, {distance})"));
        self.input_with(InputModality::Pointer);
        let pick = self.screen.scroll_view(&parsed);
        let id = self.picked(pick, selector, "scroll view")?;
        let at = |screen: &Screen| {
            screen
                .scroll(id)
                .map_or(Points::ZERO, |s| if s.horizontal { s.x } else { s.y })
        };
        let start = at(&self.screen);
        let mut target = (start + distance).clamp(Points::ZERO, self.screen.scroll_end(id));
        if (target - start).abs() < px(0.5) {
            return Err(format!(
                "`{selector}` cannot scroll by {}: it is at {} of {}",
                distance.0,
                start.0,
                self.screen.scroll_end(id).0
            ));
        }
        let offset = |screen: &Screen| {
            let s = screen.scroll(id);
            EventPayload::Scroll(s.map_or(Point::default(), |s| point(s.x, s.y)))
        };
        self.send(id, EventKind::ScrollDragStart, offset(&self.screen));
        // The core or the app may shift the offset meanwhile (`ScrollBy`,
        // `scrollTo`): as under a finger, the drag's end moves with it.
        let mut frames = ((target - start).abs() / SCROLL_STEP).ceil() as usize * 2 + 10;
        let mut set = start;
        loop {
            let now = at(&self.screen);
            target = (target + now - set).clamp(Points::ZERO, self.screen.scroll_end(id));
            if (target - now).abs() < px(0.5) || frames == 0 {
                break;
            }
            frames -= 1;
            let next = if target > now {
                (now + SCROLL_STEP).min(target)
            } else {
                (now - SCROLL_STEP).max(target)
            };
            set = next;
            let Some(scroll) = self.screen.scroll_mut(id) else {
                break;
            };
            if scroll.horizontal {
                scroll.x = next;
            } else {
                scroll.y = next;
            }
            let (x, y, applied) = (scroll.x, scroll.y, scroll.applied);
            self.engine.control().scroll(id, point(x, y), applied);
            self.animator.scrolled(id, point(x, y), &mut self.screen);
            self.display_frame();
        }
        self.send(id, EventKind::ScrollDragEnd, offset(&self.screen));
        self.animator.scroll_ended(id, &mut self.screen);
        self.send(id, EventKind::ScrollEnd, offset(&self.screen));
        self.done()
    }

    /// The step `wheel(<selector>, <dx>, <dy>)`: a mouse wheel at the center
    /// of the view `selector` names, turning by `dx`/`dy` points (positive:
    /// content moves up / left, as DOM's `deltaY`/`deltaX`). A pointer
    /// there reaches the innermost view at that place (a dialog over the
    /// window first, as the screen model hit-tests a pointer): on Linux and Android
    /// the nearest enabled view around it that listens hears the wheel
    /// (`onWheel`), and, when no scroll view is nearer than it nor is it
    /// one, it takes the wheel — nothing scrolls. A listener that only
    /// observes (a scroll view, or a view around one) lets the scroll view
    /// the platform's own rule picks move — along the wheel's axis (a
    /// vertical wheel over a horizontal carousel scrolls the page around
    /// it), with room left that way (an inner one passing it on at its
    /// edge); a diagonal one also moves the scroll view across that one. A
    /// view that hosts native content scrolls itself: no scroll
    /// view around it moves. Where nothing takes it, nothing moves.
    pub fn wheel(&mut self, selector: &str, delta: Point<Points>) -> Result<(), String> {
        let parsed = Selector::parse(selector)?;
        self.step(format!("wheel({selector}, {}, {})", delta.x.0, delta.y.0));
        let named = match self.screen.resolve(&parsed)[..] {
            [id] => id,
            [] => {
                return Err(format!(
                    "{}; {}",
                    failure::not_found("view", selector),
                    self.on_screen()
                ));
            }
            _ => {
                return Err(format!(
                    "`{selector}` matches more than one view: say which (`{selector} >> nth=0`)"
                ));
            }
        };
        // The pointer's place: the view's center, and the view a pointer
        // there reaches (not the view the selector names: a child over it,
        // or a dialog over the window, takes what comes).
        let Some(page) = self.screen.drawn_center(named) else {
            return Err(format!(
                "`{selector}` has no place on screen to turn the wheel at; {}",
                self.on_screen()
            ));
        };
        let hit = self.screen.hit_pointer_at(page, named);
        // The platforms whose views hear the wheel (`onWheel`: macOS,
        // Windows, Linux, Android and the web) give the nearest enabled
        // listener around the pointer the event.
        let mut took = false;
        if matches!(
            self.environment.os,
            Os::MacOs | Os::Windows | Os::Linux | Os::Android | Os::Web
        ) && let Some((listener, takes)) = self.screen.wheel_listener(hit, delta, self.held.ctrl)
        {
            let local = self.screen.local_point(listener, page).unwrap_or_default();
            let wheel = nsh_core::WheelEvent::new(
                local,
                page,
                nsh_core::WheelDelta::Points(delta),
                self.held,
            );
            self.send(listener, EventKind::Wheel, EventPayload::Wheel(wheel));
            took = takes;
        }
        // A view that hosts native content (a web view, a native component)
        // scrolls itself: the headless screen models no such scroll, and no
        // scroll view around it moves.
        if took || self.screen.native_host(hit).is_some() {
            return self.done();
        }
        // Where nothing listens and no scroll view a wheel by this delta
        // moves is around the pointer, nothing moves.
        let scrolls = self.screen.wheel_scrolls(hit, delta);
        if scrolls.is_empty() {
            return self.done();
        }
        for (scroll, delta) in scrolls {
            self.wheel_by(scroll, delta);
        }
        self.display_frame();
        self.done()
    }

    /// Moves `scroll` by a wheel's `delta`, within its content.
    fn wheel_by(&mut self, scroll: NodeId, delta: Point<Points>) {
        let horizontal = self.screen.scroll(scroll).is_some_and(|s| s.horizontal);
        // A horizontal view moves by a horizontal wheel, or by a vertical
        // one where nothing around it scrolls vertically, as the core's
        // choice ([`nsh_core::input::scroll_target`]) has it.
        let distance = if horizontal && delta.x.0 != 0.0 {
            delta.x
        } else {
            delta.y
        };
        let start = self
            .screen
            .scroll(scroll)
            .map_or(Points::ZERO, |s| if horizontal { s.x } else { s.y });
        let target = (start + distance).clamp(Points::ZERO, self.screen.scroll_end(scroll));
        if let Some(state) = self.screen.scroll_mut(scroll) {
            if horizontal {
                state.x = target;
            } else {
                state.y = target;
            }
            let (x, y, applied) = (state.x, state.y, state.applied);
            self.engine.control().scroll(scroll, point(x, y), applied);
            self.animator
                .scrolled(scroll, point(x, y), &mut self.screen);
        }
    }
}

/// Why a step on windows fails off the desktops.
fn no_windows() -> String {
    "the app has no windows of its own here: open it as a desktop app (`platform: \"macos\"`, \"windows\" or \"linux\")".into()
}

/// How a dialog is answered when the test says nothing, as a user backing
/// out does: its cancel button, else closed when it can be; a dialog that
/// can only be answered by one of its other buttons needs the test's
/// answer ([`Headless::on_dialog`]).
pub fn default_answer(dialog: &AlertDialogRequest) -> Result<DialogAnswer, String> {
    if let Some(cancel) = dialog
        .buttons
        .iter()
        .find(|b| b.style == DialogButtonStyle::Cancel)
    {
        return Ok(DialogAnswer::Press(cancel.text.clone()));
    }
    if dialog.cancelable {
        return Ok(DialogAnswer::Dismiss);
    }
    Err(format!(
        "the dialog {} needs an answer: say which button to press (`onDialog`)",
        describe(dialog)
    ))
}

/// A dialog, as errors name it: its title, else its message.
fn describe(dialog: &AlertDialogRequest) -> String {
    format!(
        "{:?}",
        dialog
            .title
            .as_deref()
            .or(dialog.message.as_deref())
            .unwrap_or("")
    )
}

/// The error a step fails with for `error` of the app: none for an
/// asset's failure, which the log shows.
fn failure(error: AppError) -> Result<(), String> {
    match error.kind {
        AppErrorKind::Asset => Ok(()),
        _ => Err(format!("the app threw: {error}")),
    }
}

/// Prints `batch`, which came in step `step`, as `nsh test --trace` does: a line
/// naming the step and the number of items, then one line per item.
pub fn print_batch(out: &mut dyn Write, step: &str, batch: &MountBatch) {
    crate::trace::print_items(out, step, &crate::trace::item_lines(batch));
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        KeyCapture, WheelDelta,
        element::{Root, input},
        keymap::{Keystroke, When},
        platform::{Idiom, Os},
        prelude::*,
    };

    use super::*;
    use crate::DragOptions;

    /// A paragraph with a link and a marked word.
    #[component]
    fn Linked() -> impl IntoElement {
        text("See ")
            .child(text("the guide").test_id("guide").underline())
            .child(" or ")
            .child(text("this").test_id("marked").bg(rgb(0xfde68a)))
    }

    #[test]
    fn a_long_animation_waits_for_frames_past_the_quiet_window() {
        use nsh_core::animation::{AnimationOp, Driver, Easing};

        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Linked>())).unwrap();
        app.first_render().unwrap();
        let quiet_at = Instant::now();
        let end = quiet_at + SETTLE;
        assert_eq!(app.quiet_deadline(quiet_at, end), quiet_at);
        // A progress bar that runs for the length of a song.
        app.animator
            .apply(&MountItem::Animation(AnimationOp::CreateValue {
                node: 1,
                value: 0.0,
            }));
        app.animator
            .apply(&MountItem::Animation(AnimationOp::Start {
                node: 1,
                animation: 1,
                driver: Driver::Timing {
                    to: 1.0,
                    duration_ms: 240_000.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            }));
        app.animator.tick(&mut app.screen);
        let frame = app.animator.next_frame().unwrap();
        assert!(frame > quiet_at);
        assert_eq!(app.quiet_deadline(quiet_at, end), frame.min(end));
        assert_eq!(app.quiet_deadline(quiet_at, quiet_at), quiet_at);

        // Both ways of settling still respect their limits and leave the
        // animation running for the next step.
        let limit = QUIET + FRAME * 2;
        let started = Instant::now();
        assert!(!app.idle_on_system_clock(limit));
        assert!(started.elapsed() >= limit);
        let started = Instant::now();
        assert!(!app.quiet(QUIET, limit));
        assert!(started.elapsed() >= limit);
        assert!(app.animator.finishing());
    }

    #[test]
    fn span_styles_are_read_by_test_id_or_text() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Linked>())).unwrap();
        app.first_render().unwrap();
        let screen = app.screen();
        assert!(screen.span_style("id:guide").unwrap().decoration.underline);
        assert_eq!(screen.span_style("id:guide").unwrap().background, None);
        let marked = screen.span_style("id:marked").unwrap().background.unwrap();
        assert_eq!(marked.color, nsh_core::Color(0xfde6_8aff));
        assert_eq!(
            screen
                .span_style("text:this")
                .unwrap()
                .background
                .map(|b| b.color),
            Some(marked.color)
        );
    }

    /// A paragraph whose last words hold their place hidden.
    #[component]
    fn Partly() -> impl IntoElement {
        text("Shown ")
            .child(text("not yet").invisible())
            .child(" end")
    }

    #[test]
    fn hidden_spans_are_not_on_screen() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Partly>())).unwrap();
        app.first_render().unwrap();
        let screen = app.screen();
        assert_eq!(screen.texts(), ["Shown  end"]);
        assert!(!screen.shows("not yet"));
        let nodes = screen.layout_nodes();
        let text = nodes.iter().find_map(|n| n.text.as_ref()).unwrap();
        // The characters are still laid out, in the text the platform gets.
        assert_eq!(text.text.text, "Shown not yet end");
        assert!(text.text.spans[1].style.hidden);
    }

    #[component]
    fn EmptySpans() -> impl IntoElement {
        text("before ")
            .child(text("").test_id("middle").underline())
            .child(text("after").italic())
            .child(text("").test_id("end").underline())
            .child(text("").test_id("after"))
    }

    #[test]
    fn empty_span_styles_do_not_read_neighbouring_characters() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<EmptySpans>())).unwrap();
        app.first_render().unwrap();
        let screen = app.screen();
        for name in ["id:middle", "id:end", "middle", "end", "id:after", "after"] {
            assert!(
                screen.span_style(name).is_err(),
                "empty span {name} has no first character"
            );
        }
        assert!(screen.span_style("text:after").unwrap().italic);
    }

    #[component]
    fn TextBeforeSpanId() -> impl IntoElement {
        view()
            .child(text("price"))
            .child(text("Amount: ").child(text("$10").test_id("price").italic()))
    }

    #[component]
    fn SpanIdBeforeText() -> impl IntoElement {
        view()
            .child(text("Amount: ").child(text("$10").test_id("price").italic()))
            .child(text("price"))
    }

    #[test]
    fn span_style_prefers_test_id_across_text_views_over_text() {
        for make_app in [
            || Headless::start(EngineConfig::new(crate::windowed_root::<TextBeforeSpanId>())),
            || Headless::start(EngineConfig::new(crate::windowed_root::<SpanIdBeforeText>())),
        ] {
            let mut app = make_app().unwrap();
            app.first_render().unwrap();
            let screen = app.screen();
            assert!(screen.span_style("price").unwrap().italic);
            assert!(screen.span_style("id:price").unwrap().italic);
            assert!(!screen.span_style("text:price").unwrap().italic);
        }
    }

    #[component]
    fn TextBeforeEmptySpanId() -> impl IntoElement {
        view()
            .child(text("empty").italic())
            .child(text("Other ").child(text("").test_id("empty")))
    }

    #[component]
    fn EmptySpanIdBeforeText() -> impl IntoElement {
        view()
            .child(text("Other ").child(text("").test_id("empty")))
            .child(text("empty").italic())
    }

    #[test]
    fn span_style_prefers_empty_test_id_span_across_text_views_over_text() {
        for make_app in [
            || {
                Headless::start(EngineConfig::new(crate::windowed_root::<
                    TextBeforeEmptySpanId,
                >()))
            },
            || {
                Headless::start(EngineConfig::new(crate::windowed_root::<
                    EmptySpanIdBeforeText,
                >()))
            },
        ] {
            let mut app = make_app().unwrap();
            app.first_render().unwrap();
            let screen = app.screen();
            let err = screen.span_style("empty").unwrap_err();
            assert!(
                err.contains("has no characters"),
                "expected empty-span error, got: {err}"
            );
            assert!(screen.span_style("text:empty").unwrap().italic);
        }
    }

    #[component]
    fn SpanStyleAmbiguityAndScope() -> impl IntoElement {
        view()
            .child(text("A ").child(text("$1").test_id("dup").italic()))
            .child(text("B ").child(text("$2").test_id("dup")))
            .child(text("plain"))
            .child(text("plain"))
            .child(view().test_id("card").child(text("dup").underline()))
    }

    #[test]
    fn span_style_preserves_ambiguity_and_scope_fallback() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<
            SpanStyleAmbiguityAndScope,
        >()))
        .unwrap();
        app.first_render().unwrap();
        let screen = app.screen();
        let dup_err = screen.span_style("dup").unwrap_err();
        assert!(
            dup_err.contains("matches 2 spans"),
            "expected 2 testID matches (excluding text view), got: {dup_err}"
        );
        let plain_err = screen.span_style("plain").unwrap_err();
        assert!(
            plain_err.contains("matches 2 spans"),
            "expected 2 text matches, got: {plain_err}"
        );
        // Inside `id:card`, no span has `testID="dup"`, so fallback matches the text `"dup"`.
        assert!(
            screen
                .span_style("id:card >> dup")
                .unwrap()
                .decoration
                .underline
        );
    }

    /// A count and a button that adds one.
    #[component]
    fn Tally() -> impl IntoElement {
        let count = signal(0_u32);
        view()
            .child(text(move || format!("Count: {}", count.get())))
            .child(
                view()
                    .on_press(move || count.update(|c| *c += 1))
                    .child(text("Add")),
            )
    }

    /// A button that copies how many times it was pressed.
    #[component]
    fn Copier() -> impl IntoElement {
        let count = signal(0_u32);
        view()
            .on_press(move || {
                count.update(|c| *c += 1);
                drop(set_clipboard_text(format!(
                    "copied {}",
                    count.get_untracked()
                )));
            })
            .child(text("Copy"))
    }

    #[test]
    fn cleared_commands_are_forgotten_but_their_effects_stay() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Copier>())).unwrap();
        app.first_render().unwrap();
        let copies = |app: &Headless| {
            app.screen()
                .commands()
                .iter()
                .filter(|(_, c)| matches!(c, Command::SetClipboard(_)))
                .count()
        };
        for _ in 0..3 {
            app.press("Copy").unwrap();
        }
        assert_eq!(copies(&app), 3);
        app.clear_commands();
        assert!(app.screen().commands().is_empty());
        assert!(!app.screen().sent(&Command::SetClipboard("copied 3".into())));
        // What the commands did stays on screen.
        assert_eq!(app.screen().clipboard(), Some("copied 3"));
        app.press("Copy").unwrap();
        assert_eq!(copies(&app), 1);
        assert!(app.screen().sent(&Command::SetClipboard("copied 4".into())));
    }

    /// A button that copies text with its HTML, one that copies text only.
    #[component]
    fn HtmlCopier() -> impl IntoElement {
        view()
            .child(
                view()
                    .on_press(|| {
                        let mut item = ClipboardItem::default();
                        item.text = "a b".into();
                        item.html = Some("<p>a <b>b</b></p>".into());
                        drop(set_clipboard_item(item))
                    })
                    .child(text("Rich")),
            )
            .child(
                view()
                    .on_press(|| drop(set_clipboard_text("plain")))
                    .child(text("Plain")),
            )
    }

    #[test]
    fn the_clipboard_keeps_the_html_written_with_its_text() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<HtmlCopier>())).unwrap();
        app.first_render().unwrap();
        app.press("Rich").unwrap();
        assert_eq!(app.screen().clipboard(), Some("a b"));
        assert_eq!(
            app.screen()
                .clipboard_item()
                .and_then(|item| item.html.as_deref()),
            Some("<p>a <b>b</b></p>")
        );
        // Text alone replaces both.
        app.press("Plain").unwrap();
        assert_eq!(app.screen().clipboard(), Some("plain"));
        assert_eq!(
            app.screen()
                .clipboard_item()
                .and_then(|item| item.html.as_deref()),
            None
        );
    }

    /// A pad under a 10-point strip. A press reports where it was in the
    /// pad and in the root.
    #[component]
    fn PressPoint() -> impl IntoElement {
        let seen = signal(String::from("none"));
        view()
            .child(view().h(px(10.0)))
            .child(view().test_id("pad").w(px(80.0)).h(px(40.0)).on(
                EventKind::Press,
                move |p: &EventPayload| {
                    let EventPayload::Press(e) = p else {
                        seen.set("no position".into());
                        return;
                    };
                    seen.set(format!(
                        "at {:.0} {:.0} in {:.0} {:.0}",
                        e.position.x.0, e.position.y.0, e.page_position.x.0, e.page_position.y.0
                    ));
                },
            ))
            .child(text(move || format!("seen: {}", seen.get())))
    }

    #[component]
    fn EmptyCovered() -> impl IntoElement {
        view()
            .w(px(390.0))
            .h(px(844.0))
            .child(
                view()
                    .w(px(0.0))
                    .h(px(0.0))
                    .on_press(|| {})
                    .child(text("Zero").w(px(120.0)).h(px(20.0))),
            )
            .child(
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(200.0))
                    .h(px(70.0)),
            )
    }

    #[test]
    fn an_empty_press_target_keeps_its_covering_check() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<EmptyCovered>())).unwrap();
        app.first_render().unwrap();
        let target = app.screen().press_target("Zero").unwrap().unwrap();
        assert!(app.screen().bounds_in_root(target).unwrap().is_empty());
        assert!(app.screen().visible_bounds_in_root(target).is_none());
        assert!(
            app.press("Zero")
                .unwrap_err()
                .starts_with("`Zero` is covered:")
        );
    }

    #[test]
    fn presses_carry_where_the_pointer_was() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<PressPoint>())).unwrap();
        app.first_render().unwrap();
        app.press_at("id:pad", point(px(10.0), px(12.0))).unwrap();
        app.wait_for("text:seen: at 10 12 in 10 22").unwrap();
        app.press("id:pad").unwrap();
        app.wait_for("text:seen: at 40 20 in 40 30").unwrap();
    }

    /// A pad that shows the click count of the last press on it.
    #[component]
    fn ClickCount() -> impl IntoElement {
        let seen = signal(0_u32);
        view()
            .child(view().test_id("pad").w(px(200.0)).h(px(40.0)).on(
                EventKind::Press,
                move |p: &EventPayload| {
                    if let EventPayload::Press(e) = p {
                        seen.set(e.clicks);
                    }
                },
            ))
            .child(text(move || format!("clicks: {}", seen.get())))
    }

    /// Two quick presses on one view count as a double press only when the
    /// second lands near the first, as the platforms count them (GTK's
    /// double-click distance): a press on another part of the same view (a
    /// canvas's other cell) is a first click.
    #[test]
    fn a_quick_press_far_from_the_last_is_a_first_click() {
        let mut config = EngineConfig::new(Root::of::<ClickCount>());
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.press_at("id:pad", point(px(10.0), px(10.0))).unwrap();
        app.wait_for("text:clicks: 1").unwrap();
        app.press_at("id:pad", point(px(150.0), px(10.0))).unwrap();
        assert!(app.shows("clicks: 1"), "{:?}", app.screen().texts());
        app.press_at("id:pad", point(px(152.0), px(13.0))).unwrap();
        assert!(app.shows("clicks: 2"), "{:?}", app.screen().texts());
    }

    #[component]
    fn RetainedLayout() -> impl IntoElement {
        let count = signal(0_u32);
        let listener: nsh_core::element::Listener<Bounds<Points>> =
            (move |_: &Bounds<Points>| count.update(|n| *n += 1)).into();
        view().child(dynamic(move || {
            let current = count.get();
            let width = signal(0.0_f32);
            view()
                .w(px(100.0))
                .h(px(40.0))
                .on_layout(listener.clone())
                .on_layout(move |frame: &Bounds<Points>| width.set(frame.size.width.0))
                .child(text(move || {
                    format!("count {current} width {}", width.get())
                }))
        }))
    }

    #[test]
    fn retained_layout_listeners_settle_while_new_runs_learn_the_frame() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<RetainedLayout>())).unwrap();
        app.first_render().unwrap();
        app.wait_for("count 1 width 100").unwrap();
        assert!(!app.shows("count 2 width 100"));
    }

    /// A box whose layout flips a region in it, whose node keeps its width
    /// in a signal of the region's run (#448).
    #[component]
    fn GrowingBox() -> impl IntoElement {
        let width = signal(100.0_f32);
        let wide = signal(false);
        view()
            .child(
                view()
                    .on_press(move || width.update(|w| *w += 100.0))
                    .child(text("Grow")),
            )
            .child(
                view()
                    .w(move || px(width.get()))
                    .h(px(40.0))
                    .on_layout(move |b: &Bounds<Points>| wide.set(b.size.width.0 > 150.0))
                    .child(dynamic(move || {
                        let is_wide = wide.get();
                        let size = signal(0.0_f32);
                        view()
                            .w_full()
                            .h(px(20.0))
                            .on_layout(move |b: &Bounds<Points>| size.set(b.size.width.0))
                            .child(text(move || format!("wide {is_wide} inner {}", size.get())))
                    })),
            )
    }

    #[test]
    fn a_region_run_replaced_in_a_layout_pass_misses_its_nodes_layout() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<GrowingBox>())).unwrap();
        app.first_render().unwrap();
        app.wait_for("wide false inner 100").unwrap();
        // The box's layout flips the region before the old node's, from the
        // same pass, is handed out: its listener, whose `size` went with its
        // run, no longer runs, and the new run's learns the width.
        app.press("Grow").unwrap();
        app.wait_for("wide true inner 200").unwrap();
    }

    /// A page whose `header` holds a back button, a one-line title far
    /// wider than the window and a button after it.
    #[component]
    fn LongTitle() -> impl IntoElement {
        let button = |id: &'static str| view().test_id(id).size(px(44.0)).flex_shrink_0();
        nsh_core::element::stack().flex_1().child(
            nsh_core::element::screen()
                .header(
                    view()
                        .test_id("bar")
                        .flex_row()
                        .child(button("back"))
                        .child(
                            view().test_id("title").flex_1().min_w(px(0.0)).child(
                                text("A title far too long for one line of the header ".repeat(4))
                                    .number_of_lines(1),
                            ),
                        )
                        .child(button("action")),
                )
                .child(view().flex_1()),
        )
    }

    /// On a desktop, as its backends run it, a page's `header` is placed
    /// by NSH as wide as the window: a long title shrinks and the button
    /// after it stays in the window, whatever the window's width.
    #[test]
    fn a_desktop_page_header_is_as_wide_as_the_window() {
        // The first window takes the host's size: a width is a launch size,
        // not a later viewport resize, which the window does not follow.
        for width in [360.0, 600.0] {
            let mut config = EngineConfig::new(crate::windowed_root::<LongTitle>());
            config.viewport = Size::new(px(width), px(600.0));
            config.environment.os = Os::MacOs;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let nodes = app.screen().layout_nodes();
            let bounds = |id: &str| {
                nodes
                    .iter()
                    .find(|n| n.test_id.as_deref() == Some(id))
                    .unwrap_or_else(|| panic!("no {id}"))
                    .bounds
            };
            let header = nodes
                .iter()
                .find(|n| n.kind == nsh_core::ViewKind::HeaderItem)
                .expect("the header")
                .bounds;
            assert_eq!(header.size.width, px(width), "the header at {width}");
            assert_eq!(bounds("bar").size.width, px(width), "its row at {width}");
            let action = bounds("action");
            assert_eq!(
                action.origin.x + action.size.width,
                px(width),
                "the button after the title at {width}"
            );
            assert_eq!(bounds("title").size.width, px(width - 88.0));
        }
    }

    /// A page whose system header holds a button at each end and a title
    /// view with a dot to press, each counting its presses.
    #[component]
    fn HeaderSlots() -> impl IntoElement {
        let presses = signal(String::new());
        let pressable = move |id: &'static str, size: f32| {
            view()
                .test_id(id)
                .size(px(size))
                .on_press(move || presses.update(|p| p.push_str(id)))
        };
        nsh_core::element::stack().flex_1().child(
            nsh_core::element::screen()
                .header_left(pressable("menu", 40.0))
                .header_title(
                    view()
                        .test_id("tabs")
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(text("Tabs"))
                        .child(pressable("dot", 8.0)),
                )
                .header_right(pressable("action", 46.0))
                .child(text(move || format!("pressed {}", presses.get()))),
        )
    }

    /// iOS and Android place a page's header items in their bar side by
    /// side, the leading one at its start, the trailing one at its end and
    /// the title between them: headless runs place them so too, and a
    /// press reaches each of them.
    #[test]
    fn system_header_items_sit_side_by_side() {
        for os in [Os::Ios, Os::Android] {
            let mut config = EngineConfig::new(Root::of::<HeaderSlots>());
            config.viewport = Size::new(px(390.0), px(800.0));
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let nodes = app.screen().layout_nodes();
            let bounds = |id: &str| {
                nodes
                    .iter()
                    .find(|n| n.test_id.as_deref() == Some(id))
                    .unwrap_or_else(|| panic!("no {id} on {os:?}"))
                    .bounds
            };
            let (menu, tabs, action) = (bounds("menu"), bounds("tabs"), bounds("action"));
            let end = |b: Bounds<Points>| b.origin.x + b.size.width;
            assert!(end(menu) <= tabs.origin.x, "{os:?}: {menu:?} {tabs:?}");
            assert!(end(tabs) <= action.origin.x, "{os:?}: {tabs:?} {action:?}");
            assert!(end(action) < px(390.0), "{os:?}: {action:?}");
            assert!(menu.origin.x > px(0.0), "{os:?}: {menu:?}");
            // The bar's height, from the screen's top: each item stands in
            // its middle.
            let bar = 44.0;
            for item in [menu, tabs, action] {
                let middle = item.origin.y + item.size.height / 2.0;
                assert_eq!(middle, px(bar / 2.0), "{os:?}: {item:?}");
            }
            if os == Os::Ios {
                // iOS centers the title in the bar.
                assert_eq!(tabs.origin.x + tabs.size.width / 2.0, px(195.0));
            }
            for (selector, pressed) in [
                ("id:dot", "pressed dot"),
                ("id:action", "pressed dotaction"),
                ("id:menu", "pressed dotactionmenu"),
            ] {
                app.press(selector)
                    .unwrap_or_else(|e| panic!("{os:?}: {selector}: {e}"));
                app.wait_for(pressed)
                    .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            }
        }
    }

    /// Two titled pages in a stack, the second over the first with a
    /// button at the bar's end, and a page with a title item and one with
    /// its header hidden.
    #[component]
    fn TitledPages() -> impl IntoElement {
        let page = signal("message");
        nsh_core::element::stack()
            .flex_1()
            .child(
                nsh_core::element::screen()
                    .title("Inbox")
                    .child(text("inbox list")),
            )
            .child(dynamic(move || match page.get() {
                "message" => nsh_core::element::screen()
                    .title("Message")
                    .header_right(
                        view()
                            .test_id("reply")
                            .size(px(44.0))
                            .on_press(move || page.set("titled")),
                    )
                    .child(text("message body"))
                    .into_element(),
                "titled" => nsh_core::element::screen()
                    .title("Thread")
                    .header_title(text("Thread item"))
                    .child(
                        view()
                            .test_id("hide")
                            .size(px(44.0))
                            .on_press(move || page.set("bare")),
                    )
                    .into_element(),
                _ => nsh_core::element::screen()
                    .title("Bare")
                    .header_visible(false)
                    .child(text("bare body"))
                    .into_element(),
            }))
    }

    /// iOS's and Android's bars show a page's `title` themselves: headless
    /// runs show it in the bar's row, a header on iOS (as its navigation
    /// bar marks it) and plain text on Android, unless a title item stands
    /// in for it or the header is hidden. Desktops show the page's own
    /// header only.
    #[test]
    fn a_system_bar_shows_the_page_title() {
        for os in [Os::Ios, Os::Android] {
            let mut config = EngineConfig::new(Root::of::<TitledPages>());
            config.viewport = Size::new(px(390.0), px(800.0));
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let screen = app.screen();
            assert!(screen.shows("Message"), "{os:?}: {:?}", screen.texts());
            assert!(!screen.shows("Inbox"), "{os:?}: {:?}", screen.texts());
            assert_eq!(
                screen.count("role:header[Message]").unwrap(),
                usize::from(os == Os::Ios),
                "{os:?}"
            );
            // In the bar's row, before the button at its end.
            let title = screen.layout("text:Message").unwrap().expect("the title");
            let reply = screen.layout("id:reply").unwrap().expect("the button");
            assert_eq!(title.bounds.size.height, px(44.0), "{os:?}: {title:?}");
            assert_eq!(title.bounds.origin.y, px(0.0), "{os:?}: {title:?}");
            assert!(
                title.bounds.origin.x + title.bounds.size.width <= reply.bounds.origin.x,
                "{os:?}: {title:?} {reply:?}"
            );
            // A title item stands in for the bar's title.
            app.press("id:reply").unwrap();
            app.wait_for("Thread item").unwrap();
            assert!(!app.shows("Thread"), "{os:?}: {:?}", app.screen().texts());
            // A hidden header shows no title.
            app.press("id:hide").unwrap();
            app.wait_for("bare body").unwrap();
            assert!(!app.shows("Bare"), "{os:?}: {:?}", app.screen().texts());
            // Back on the first page, its title is in the bar.
            app.back().unwrap();
            app.wait_for("inbox list").unwrap();
            assert!(app.shows("Inbox"), "{os:?}: {:?}", app.screen().texts());
        }
        let mut config = EngineConfig::new(crate::windowed_root::<TitledPages>());
        config.viewport = Size::new(px(390.0), px(800.0));
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        assert!(app.shows("message body"), "{:?}", app.screen().texts());
        assert!(!app.shows("Message"), "{:?}", app.screen().texts());
    }

    /// The app's own bar over a stack whose page hides its header.
    #[component]
    fn BarOverStack() -> impl IntoElement {
        view()
            .flex_1()
            .child(view().test_id("bar").h(px(44.0)).on_press(|| {}))
            .child(
                nsh_core::element::stack().flex_1().child(
                    nsh_core::element::screen()
                        .title("Bare")
                        .header_visible(false)
                        .child(text("bare body")),
                ),
            )
    }

    /// A hidden header takes its title with it: iOS and Android draw nothing
    /// above the stack, so a press on what the app shows there reaches it.
    #[test]
    fn a_hidden_header_covers_nothing_above_its_stack() {
        for os in [Os::Ios, Os::Android] {
            let mut config = EngineConfig::new(Root::of::<BarOverStack>());
            config.viewport = Size::new(px(390.0), px(800.0));
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            assert!(!app.shows("Bare"), "{os:?}: {:?}", app.screen().texts());
            app.press("id:bar")
                .unwrap_or_else(|error| panic!("{os:?}: {error}"));
        }
    }

    /// A control over a stack whose page has a large title and shows its
    /// header or hides it.
    #[component]
    fn ControlOverStack() -> impl IntoElement {
        let shown = signal(false);
        let presses = signal(0_u32);
        view()
            .flex_1()
            .child(
                view()
                    .test_id("above")
                    .h(px(44.0))
                    .on_press(move || presses.update(|p| *p += 1))
                    .child(text(move || format!("Presses: {}", presses.get()))),
            )
            .child(
                nsh_core::element::stack().flex_1().child(
                    nsh_core::element::screen()
                        .title("Page")
                        .header_large_title(true)
                        .header_visible(move || shown.get())
                        .child(
                            view()
                                .test_id("toggle")
                                .size(px(44.0))
                                .on_press(move || shown.update(|s| *s = !*s)),
                        ),
                ),
            )
    }

    /// A page's title never stands over a control above the stack: a
    /// hidden header has none, and a shown one keeps it in the bar, which
    /// has a row more for a large title on iOS only.
    #[test]
    fn a_page_title_leaves_the_controls_above_the_stack_pressable() {
        for os in [Os::Ios, Os::Android] {
            let mut config = EngineConfig::new(Root::of::<ControlOverStack>());
            config.viewport = Size::new(px(390.0), px(800.0));
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let press_above = |app: &mut Headless, header: &str, presses: u32| {
                app.press("id:above")
                    .unwrap_or_else(|e| panic!("{os:?}, header {header}: {e}"));
                app.wait_for(&format!("Presses: {presses}")).unwrap();
            };
            assert!(!app.shows("Page"), "{os:?}: {:?}", app.screen().texts());
            press_above(&mut app, "hidden", 1);
            app.press("id:toggle").unwrap();
            app.wait_for("Page").unwrap();
            press_above(&mut app, "shown", 2);
            app.press("id:toggle").unwrap();
            app.wait_for_gone("Page", Duration::from_secs(1)).unwrap();
            press_above(&mut app, "hidden again", 3);
        }
    }

    /// A press whose task finishes a turn later, with no time passing.
    #[component]
    fn Deferred() -> impl IntoElement {
        let presses = signal(0_u32);
        let done = signal(0_u32);
        view()
            .child(text(move || format!("Done: {}", done.get())))
            .child(
                view()
                    .on_press(move || presses.update(|p| *p += 1))
                    .child(text("Go")),
            )
            .child(dynamic(move || {
                let pressed = presses.get();
                spawn(async move {
                    timer(Duration::ZERO).await;
                    done.set(pressed);
                });
                view()
            }))
    }

    #[test]
    fn on_a_manual_clock_a_step_returns_once_the_app_is_idle() {
        const STEPS: u32 = 20;
        let mut config = EngineConfig::new(crate::windowed_root::<Deferred>());
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        assert!(app.shows("Done: 0"));
        let started = Instant::now();
        for step in 1..=STEPS {
            app.press("Go").unwrap();
            // The task the press started ran before the step returned.
            assert!(
                app.shows(&format!("Done: {step}")),
                "{:?}",
                app.screen().texts()
            );
        }
        // No step waited for a quiet window: with one each, the steps take
        // `QUIET` each at least.
        let took = started.elapsed();
        assert!(took < QUIET * STEPS, "{took:?}");
    }

    /// A press that fetches `https://api.test/x`, showing the answer.
    #[component]
    fn Fetcher() -> impl IntoElement {
        let status = signal(String::from("idle"));
        view()
            .child(text(move || format!("Status: {}", status.get())))
            .child(
                view()
                    .on_press(move || {
                        spawn(async move {
                            let answer = nsh_core::element::fetch("https://api.test/x").await;
                            status.set(answer.map_or_else(|e| e, |r| r.text()));
                        });
                    })
                    .child(text("Go")),
            )
            .child(view().on_press(|| {}).child(text("Noop")))
    }

    /// `Fetcher` on a manual clock, its requests answered by `route`.
    fn fetcher_on_stub(route: StubRoute) -> Headless {
        on_stub::<Fetcher>(route)
    }

    /// `Root` on a manual clock, its requests to `https://api.test/x`
    /// answered by `route`.
    fn on_stub<Root: nsh_core::element::Component>(route: StubRoute) -> Headless
    where
        Root::Props: Default,
    {
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let network = Arc::new(
            StubNetwork::new([("GET https://api.test/x".to_owned(), route)])
                .with_clock(clock.clone()),
        );
        let mut config = EngineConfig::new(crate::windowed_root::<Root>());
        config.clock = clock;
        config.network = Some(network.clone());
        let mut app = Headless::start(config).unwrap();
        app.watch_stub(&network);
        app.first_render().unwrap();
        app
    }

    #[test]
    fn on_a_manual_clock_a_step_does_not_wait_for_a_response_due_on_the_clock() {
        const STEPS: u32 = 20;
        let mut app = fetcher_on_stub(StubRoute::Response(StubResponse {
            body: b"done".to_vec(),
            delay: Duration::from_secs(10),
            ..StubResponse::default()
        }));
        let started = Instant::now();
        app.press("Go").unwrap();
        for _ in 0..STEPS {
            app.press("Noop").unwrap();
        }
        // Waiting in real time brings no response the clock holds back:
        // no step waits for a quiet window.
        let took = started.elapsed();
        assert!(took < QUIET * STEPS / 2, "{took:?}");
        assert!(app.shows("Status: idle"), "{:?}", app.screen().texts());
        app.wait(Duration::from_secs(10)).unwrap();
        assert!(app.shows("Status: done"), "{:?}", app.screen().texts());
    }

    #[test]
    fn on_a_manual_clock_a_route_function_answer_ends_the_step() {
        const STEPS: u32 = 20;
        let handler: StubHandler = Arc::new(|_request, reply: StubReply| {
            // Answered from elsewhere, a little later.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(5));
                reply.send(StubResponse {
                    body: b"done".to_vec(),
                    ..StubResponse::default()
                });
            });
        });
        let mut app = fetcher_on_stub(StubRoute::Handler(handler));
        let started = Instant::now();
        for _ in 0..STEPS {
            app.press("Go").unwrap();
            assert!(app.shows("Status: done"), "{:?}", app.screen().texts());
        }
        // Each step ended once the answer came, not a quiet window later
        // (the answers after the first change nothing on screen).
        let took = started.elapsed();
        assert!(took < QUIET * STEPS / 2, "{took:?}");
    }

    /// A press that fetches `https://api.test/slow`, and one that fetches
    /// `https://api.test/fast` and counts its answers.
    #[component]
    fn SlowAndFast() -> impl IntoElement {
        let fast = signal(0u32);
        view()
            .child(text(move || format!("Fast: {}", fast.get())))
            .child(
                view()
                    .on_press(|| {
                        spawn(async {
                            let _ = nsh_core::element::fetch("https://api.test/slow").await;
                        });
                    })
                    .child(text("Slow")),
            )
            .child(
                view()
                    .on_press(move || {
                        spawn(async move {
                            if nsh_core::element::fetch("https://api.test/fast")
                                .await
                                .is_ok()
                            {
                                fast.update(|n| *n += 1);
                            }
                        });
                    })
                    .child(text("Fast")),
            )
    }

    #[test]
    fn on_a_manual_clock_a_step_runs_a_route_function_answer_that_lands_beside_its_flush() {
        const STEPS: u32 = 100;
        let tries = AtomicUsize::new(0);
        let handler: StubHandler = Arc::new(move |_request, reply: StubReply| {
            // Answered from another thread after 0 to 90 µs of real
            // time. The race is between that thread and the step's
            // flush, so only a real delay can put an answer inside the
            // flush or just after it; stepping through the range lands
            // some of the answers there.
            let spin = tries.fetch_add(1, Ordering::SeqCst) % 10;
            std::thread::spawn(move || {
                let until = Instant::now() + Duration::from_micros(10 * spin as u64);
                while Instant::now() < until {
                    std::hint::spin_loop();
                }
                reply.send(StubResponse::default());
            });
        });
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let network = Arc::new(
            StubNetwork::new([
                (
                    "GET https://api.test/slow".to_owned(),
                    StubRoute::Response(StubResponse {
                        delay: Duration::from_secs(60),
                        ..StubResponse::default()
                    }),
                ),
                (
                    "GET https://api.test/fast".to_owned(),
                    StubRoute::Handler(handler),
                ),
            ])
            .with_clock(clock.clone()),
        );
        let mut config = EngineConfig::new(crate::windowed_root::<SlowAndFast>());
        config.clock = clock;
        config.network = Some(network.clone());
        let mut app = Headless::start(config).unwrap();
        app.watch_stub(&network);
        app.first_render().unwrap();
        // Its answer waits on the clock for the whole test.
        app.press("Slow").unwrap();
        let mut early = Vec::new();
        for step in 1..=STEPS {
            app.press("Fast").unwrap();
            if !app.shows(&format!("Fast: {step}")) {
                early.push(step);
                app.wait_for(&format!("Fast: {step}")).unwrap();
            }
        }
        assert!(
            early.is_empty(),
            "steps that ended before their answer ran: {early:?}"
        );
    }

    /// A press that waits 100 ms, fetches `https://api.test/x`, then shows
    /// "followed" 200 ms after the answer.
    #[component]
    fn TimedFetcher() -> impl IntoElement {
        let status = signal(String::from("idle"));
        view()
            .child(text(move || format!("Status: {}", status.get())))
            .child(
                view()
                    .on_press(move || {
                        spawn(async move {
                            timer(Duration::from_millis(100)).await;
                            let _ = nsh_core::element::fetch("https://api.test/x").await;
                            status.set("answered".to_owned());
                            timer(Duration::from_millis(200)).await;
                            status.set("followed".to_owned());
                        });
                    })
                    .child(text("Go")),
            )
    }

    #[test]
    fn on_a_manual_clock_a_move_waits_for_a_route_function_answer() {
        let handler: StubHandler = Arc::new(|_request, reply: StubReply| {
            // Answered from elsewhere, in more real time than the move's
            // remaining frames take to run (the neighbouring tests' 5 ms
            // would let them race).
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                reply.send(StubResponse::default());
            });
        });
        let mut app = on_stub::<TimedFetcher>(StubRoute::Handler(handler));
        app.press("Go").unwrap();
        // The request goes in the frame ending at about 112 ms and its
        // answer runs there: the follow-up is due at about 312 ms, inside
        // the move.
        app.run_for(Duration::from_millis(400)).unwrap();
        assert!(app.shows("Status: followed"), "{:?}", app.screen().texts());
    }

    /// A press that wants frames for 500 ms, as an animation does, and
    /// fetches `https://api.test/x` meanwhile: it shows whether the clock
    /// stood where it was asked when the answer came, and "followed" 200 ms
    /// after it.
    #[component]
    fn MovingFetcher() -> impl IntoElement {
        let status = signal(String::from("idle"));
        // Whether the answer ran at the clock time its request was made.
        let in_time = signal(None::<bool>);
        view()
            .child(text(move || format!("Status: {}", status.get())))
            .child(text(move || match in_time.get() {
                Some(same) => format!("Answered at the asking time: {same}"),
                None => String::new(),
            }))
            .child(
                view()
                    .on_press(move || {
                        spawn(async move {
                            for _ in 0..30 {
                                let _ = nsh_core::element::next_frame().await;
                            }
                        });
                        spawn(async move {
                            let asked = nsh_core::time::now();
                            let _ = nsh_core::element::fetch("https://api.test/x").await;
                            in_time.set(Some(nsh_core::time::now() == asked));
                            status.set("answered".to_owned());
                            timer(Duration::from_millis(200)).await;
                            status.set("followed".to_owned());
                        });
                    })
                    .child(text("Go")),
            )
    }

    #[test]
    fn on_a_manual_clock_a_step_frames_wait_for_a_route_function_answer() {
        let handler: StubHandler = Arc::new(|_request, reply: StubReply| {
            // Answered from elsewhere, in more real time than the step's
            // wanted frames take to run.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                reply.send(StubResponse::default());
            });
        });
        let mut app = on_stub::<MovingFetcher>(StubRoute::Handler(handler));
        // The answer runs in the frame its request was made in, before any
        // of the frames the press wants, so its follow-up is due inside
        // them, not 200 ms after them.
        app.press("Go").unwrap();
        assert!(
            app.shows("Answered at the asking time: true"),
            "{:?}",
            app.screen().texts()
        );
        assert!(app.shows("Status: followed"), "{:?}", app.screen().texts());
    }

    #[test]
    fn on_a_manual_clock_a_step_frames_go_on_after_a_route_function_holds_its_answer() {
        let held: Arc<Mutex<Option<StubReply>>> = Arc::default();
        let handler: StubHandler = {
            let held = held.clone();
            Arc::new(move |_request, reply: StubReply| {
                *held.lock().unwrap() = Some(reply);
            })
        };
        let mut app = on_stub::<MovingFetcher>(StubRoute::Handler(handler));
        let before = app.clock.now();
        let start = Instant::now();
        // Waited for once (`SETTLE`), then the frames the press wants run
        // to their end, as a move goes on after such a wait.
        app.press("Go").unwrap();
        let took = start.elapsed();
        assert!(SETTLE <= took && took < SETTLE * 2, "{took:?}");
        assert!(
            app.clock.now() >= before + Duration::from_millis(500),
            "{:?}",
            app.clock.now() - before
        );
        assert!(app.shows("Status: idle"), "{:?}", app.screen().texts());
        let reply = held.lock().unwrap().take().unwrap();
        reply.send(StubResponse::default());
        app.wait_for("Status: answered").unwrap();
    }

    /// A response that sends its body and stays open.
    fn held_open() -> StubResponse {
        StubResponse {
            body: b"first".to_vec(),
            parts: vec![(Duration::from_millis(100), b"second".to_vec())],
            open: true,
            ..StubResponse::default()
        }
    }

    #[test]
    fn on_a_manual_clock_a_step_does_not_wait_for_a_response_held_open() {
        const STEPS: u32 = 20;
        let mut app = fetcher_on_stub(StubRoute::Response(held_open()));
        app.press("Go").unwrap();
        app.run_for(Duration::from_millis(100)).unwrap();
        let started = Instant::now();
        for _ in 0..STEPS {
            app.press("Noop").unwrap();
        }
        // Its parts came; waiting in real time brings nothing more, so no
        // step waits for a quiet window.
        let took = started.elapsed();
        assert!(took < QUIET * STEPS / 2, "{took:?}");
        assert!(app.shows("Status: idle"), "{:?}", app.screen().texts());
    }

    #[test]
    fn a_response_held_open_closes_with_its_app() {
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let network = Arc::new(
            StubNetwork::new([("GET https://api.test/x".to_owned(), held_open())])
                .with_clock(clock.clone()),
        );
        let mut config = EngineConfig::new(crate::windowed_root::<Fetcher>());
        config.clock = clock;
        config.network = Some(network.clone());
        let mut app = Headless::start(config).unwrap();
        app.watch_stub(&network);
        app.first_render().unwrap();
        app.press("Go").unwrap();
        app.run_for(Duration::from_millis(100)).unwrap();
        // Its parts came, and only the open response is owed.
        assert!(network.awaited.none_in_real_time());
        drop(app);
        assert!(!network.awaited.none_in_real_time());
    }

    /// An avatar that falls back to initials when its picture fails, and a
    /// logo whose `src` a press changes.
    #[component]
    fn Pictures() -> impl IntoElement {
        let avatar_failed = signal(String::new());
        let logo = signal("asset:/logo.png");
        let logo_failed = signal(false);
        view()
            .child(
                image("https://cdn.test/ada.png")
                    .on_error(move |message: &str| avatar_failed.set(message.to_owned())),
            )
            .child(text(move || {
                let message = avatar_failed.get();
                if message.is_empty() {
                    "avatar: picture".to_owned()
                } else {
                    format!("avatar: AL ({message})")
                }
            }))
            .child(image(move || logo.get()).on_error(move |_: &str| logo_failed.set(true)))
            .child(text(move || format!("logo failed: {}", logo_failed.get())))
            .child(
                view()
                    .on_press(move || logo.set("https://cdn.test/logos/b.png"))
                    .child(text("Switch")),
            )
    }

    #[test]
    fn a_test_fails_the_loads_of_the_images_it_names() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<Pictures>())).unwrap();
        app.first_render().unwrap();
        app.wait(Duration::from_millis(50)).unwrap();
        assert!(app.shows("avatar: picture"), "no failure unasked");

        // An image already shown fails when the test names it.
        app.fail_images("https://cdn.test/ada.png").unwrap();
        app.wait_for("text:avatar: AL (failed to load https://cdn.test/ada.png)")
            .unwrap();
        assert!(app.shows("logo failed: false"), "only the URL named");

        // One loaded later fails as it starts loading.
        app.fail_images("https://cdn.test/logos/*").unwrap();
        assert!(app.shows("logo failed: false"));
        app.press("Switch").unwrap();
        app.wait_for("text:logo failed: true").unwrap();
    }

    /// A press whose handler keeps the engine busy for longer than a
    /// step's 2 s real-time limit (as on a loaded host), then shows `Done`.
    #[component]
    fn Busy() -> impl IntoElement {
        let done = signal(false);
        view()
            .child(text(move || format!("Done: {}", done.get())))
            .child(
                view()
                    .on_press(move || {
                        let start = Instant::now();
                        while start.elapsed() < Duration::from_millis(2500) {
                            std::hint::spin_loop();
                        }
                        done.set(true);
                    })
                    .child(text("Work")),
            )
    }

    #[test]
    fn on_a_manual_clock_a_step_waits_for_the_engine_busy_past_the_real_time_limit() {
        let mut config = EngineConfig::new(crate::windowed_root::<Busy>());
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.press("Work").unwrap();
        assert!(app.shows("Done: true"), "{:?}", app.screen().texts());
    }

    /// A press that, 10 ms later, reads the bundled `asset:/data.txt` and
    /// shows it (the timer lets the press's step end before the read
    /// starts), and one that fetches `https://api.test/x`.
    #[component]
    fn Reader() -> impl IntoElement {
        let file = signal(String::from("unread"));
        view()
            .child(text(move || format!("File: {}", file.get())))
            .child(
                view()
                    .on_press(move || {
                        spawn(async move {
                            timer(Duration::from_millis(10)).await;
                            let read = nsh_core::element::fetch("asset:/data.txt").await;
                            file.set(read.map_or_else(|e| e, |r| r.text()));
                        });
                    })
                    .child(text("Read")),
            )
            .child(
                view()
                    .on_press(move || {
                        // Wants a frame for a while, as an animation does.
                        spawn(async {
                            for _ in 0..120 {
                                let _ = nsh_core::element::next_frame().await;
                            }
                        });
                        spawn(async move {
                            let read = nsh_core::element::fetch("asset:/data.txt").await;
                            file.set(read.map_or_else(|e| e, |r| r.text()));
                        });
                    })
                    .child(text("Read moving")),
            )
            .child(
                view()
                    .on_press(|| {
                        spawn(async {
                            let _ = nsh_core::element::fetch("https://api.test/x").await;
                        });
                    })
                    .child(text("Go")),
            )
    }

    /// Bundled files whose `data.txt` reads `loaded` once the sender paired
    /// with the receiver sends, and fails once that sender is dropped.
    struct HeldAssets(crossbeam_channel::Receiver<()>);

    impl nsh_engine::Assets for HeldAssets {
        fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
            if !uri.ends_with("data.txt") {
                return Err(format!("{uri}: no such file"));
            }
            self.0.recv().map_err(|_| "never read".to_owned())?;
            Ok(b"loaded".to_vec())
        }
    }

    /// `Reader` on a manual clock with its `data.txt` held, with no
    /// network stack or with one whose answers to `https://api.test/x` come
    /// a minute later on the clock; and the sender that lets the file be
    /// read. Bind them as `(app, release)`: `release` drops first, so a
    /// failing test ends the read it holds.
    fn reader_with_held_file(network: bool) -> (Headless, crossbeam_channel::Sender<()>) {
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let (release, held) = crossbeam_channel::bounded(1);
        let mut config = EngineConfig::new(crate::windowed_root::<Reader>());
        config.clock = clock.clone();
        config.assets = Some(Arc::new(HeldAssets(held)));
        let stub = network.then(|| {
            Arc::new(
                StubNetwork::new([(
                    "GET https://api.test/x".to_owned(),
                    StubResponse {
                        delay: Duration::from_secs(60),
                        ..StubResponse::default()
                    },
                )])
                .with_clock(clock),
            )
        });
        config.network = stub
            .clone()
            .map(|stub| stub as Arc<dyn nsh_engine::Network>);
        let mut app = Headless::start(config).unwrap();
        if let Some(stub) = &stub {
            app.watch_stub(stub);
        }
        app.first_render().unwrap();
        (app, release)
    }

    /// Starts `Reader`'s read of its file (held until `release` lets it),
    /// checks that a step's wait does not call the app done meanwhile,
    /// then lets the file be read: the wait ends with it shown.
    fn wait_for_held_read(app: &mut Headless, release: &crossbeam_channel::Sender<()>) {
        app.press("Read").unwrap();
        app.elapse(Duration::from_millis(10));
        assert!(
            !app.idle_on_manual_clock(Duration::from_millis(500)),
            "a wait called the app done while it read a file: {:?}",
            app.screen().texts()
        );
        assert!(app.shows("File: unread"), "{:?}", app.screen().texts());
        release.send(()).unwrap();
        assert!(app.idle_on_manual_clock(SETTLE));
        assert!(app.shows("File: loaded"), "{:?}", app.screen().texts());
    }

    #[test]
    fn on_a_manual_clock_a_step_waits_for_a_bundled_file_being_read() {
        let (mut app, release) = reader_with_held_file(true);
        wait_for_held_read(&mut app, &release);
    }

    #[test]
    fn on_a_manual_clock_frames_wait_for_a_bundled_file_being_read() {
        let (mut app, release) = reader_with_held_file(false);
        let before = app.clock.now();
        // The read ends in real time: the frames the app wants wait for it,
        // so it lands at the clock moment of the step whatever the host's
        // speed.
        let _ = app.press("Read moving");
        assert_eq!(app.clock.now(), before, "frames ran during the read");
        assert!(app.shows("File: unread"), "{:?}", app.screen().texts());
        release.send(()).unwrap();
        assert!(app.idle_on_manual_clock(SETTLE * 2));
        assert!(app.shows("File: loaded"), "{:?}", app.screen().texts());
    }

    #[test]
    fn a_bundled_file_read_with_no_network_stack_ends() {
        let (mut app, release) = reader_with_held_file(false);
        wait_for_held_read(&mut app, &release);
        // The read is over: the engine waits on nothing.
        assert!(app.flush(Instant::now() + SETTLE));
    }

    #[test]
    fn on_a_manual_clock_a_response_due_on_the_clock_does_not_end_a_read() {
        let (mut app, release) = reader_with_held_file(true);
        // A request whose answer waits for the clock stays open throughout.
        app.press("Go").unwrap();
        wait_for_held_read(&mut app, &release);
    }

    /// Opens a page or a help address and shows whether it opened.
    #[component]
    fn Links() -> impl IntoElement {
        let result = signal(String::from("nothing"));
        let open = move |url: &'static str| {
            move |_: &()| {
                let opened = open_url(url);
                spawn(async move { result.set(format!("{url} {}", opened.await)) });
            }
        };
        view()
            .child(text(move || result.get()))
            .child(text("Page").on_press(open("https://example.com/docs/a")))
            .child(text("Mail").on_press(open("mailto:help@example.com")))
    }

    #[test]
    fn a_test_fails_the_urls_it_names_to_open() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Links>())).unwrap();
        app.first_render().unwrap();
        app.press("Page").unwrap();
        app.wait_for("text:https://example.com/docs/a true")
            .unwrap();

        app.fail_open_urls("https://example.com/docs/*").unwrap();
        app.press("Page").unwrap();
        app.wait_for("text:https://example.com/docs/a false")
            .unwrap();
        // Only the URLs named.
        app.press("Mail").unwrap();
        app.wait_for("text:mailto:help@example.com true").unwrap();
        // The app asked for each of them.
        assert_eq!(
            app.screen().opened_urls(),
            [
                "https://example.com/docs/a",
                "https://example.com/docs/a",
                "mailto:help@example.com"
            ]
        );
    }

    #[test]
    fn steps_press_what_a_text_is_in_and_wait_for_what_it_shows() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Tally>())).unwrap();
        let steps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = steps.clone();
        app.observe(move |step, _| seen.lock().unwrap().push(step.to_owned()));
        app.first_render().unwrap();
        app.wait_for("Count: 0").unwrap();
        // The text is in the pressable view: the press goes to the view.
        app.press("Add").unwrap();
        app.wait_for("text:Count: 1").unwrap();
        app.press("text:Add").unwrap();
        app.wait_for("Count: 2").unwrap();
        assert!(!app.shows("Count: 1"));
        assert_eq!(app.screen().texts(), ["Count: 2", "Add"]);
        assert_eq!(app.screen().press_target("Nothing"), Ok(None));
        assert!(app.screen().press_target("view:x").is_err());
        let error = app.press("Nothing").unwrap_err();
        assert_eq!(
            error,
            "no pressable view matches `Nothing`; on screen: [\"Count: 2\", \"Add\"]"
        );
        let error = app
            .wait_for_within("Count: 9", Duration::from_millis(50))
            .unwrap_err();
        assert!(error.starts_with("`Count: 9` showing never happened in 50 ms; on screen: "));
        let steps = steps.lock().unwrap();
        assert_eq!(steps.first().map(String::as_str), Some("open"));
        assert!(steps.iter().any(|s| s == "press(Add)"), "{steps:?}");
        assert!(steps.iter().any(|s| s == "press(text:Add)"), "{steps:?}");
    }

    /// A pad under a canvas that takes no touches and draws two cells it
    /// names as nodes. A press on a cell reaches the pad.
    #[component]
    fn Cells() -> impl IntoElement {
        cell_pad(0.0)
    }

    /// [`Cells`] moved `shift` points right by a transform of the box
    /// around the pad and the canvas.
    fn cell_pad(shift: f32) -> impl IntoElement {
        let pressed = signal(0_u32);
        let touched = signal((Point::<Points>::default(), Point::<Points>::default()));
        let cell = |x: f32, label: &str, id: &str| {
            nsh_core::canvas::CanvasNode::new(
                Bounds::new(point(px(x), px(0.0)), size(px(100.0), px(40.0))),
                nsh_core::AccessibilityRole::Text,
                label,
            )
            .test_id(id)
        };
        let drawing = Painter::new()
            .fill_text("12", 4.0, 20.0)
            .fill_text("Total", 104.0, 20.0)
            .node(cell(0.0, "12", "cell-a1"))
            .node(cell(100.0, "Total", "cell-b1").selected(true));
        view()
            .child(text(move || format!("pressed: {}", pressed.get())))
            .child(text(move || {
                format!(
                    "touch x: {} local x: {}",
                    touched.get().0.x.0,
                    touched.get().1.x.0
                )
            }))
            .child(
                view()
                    .w(px(200.0))
                    .h(px(40.0))
                    .translate_x(px(shift))
                    .child(
                        view()
                            .test_id("pad")
                            .absolute()
                            .size_full()
                            .on_touch(move |event: &nsh_core::TouchEvent| {
                                touched.set((event.points[0].page, event.points[0].location))
                            })
                            .on_press(move || pressed.update(|n| *n += 1)),
                    )
                    .child(
                        canvas(drawing)
                            .absolute()
                            .size_full()
                            .pointer_events(PointerEvents::None),
                    ),
            )
    }

    /// [`Cells`] with the box around the canvas moved right by a transform.
    #[component]
    fn MovedCells() -> impl IntoElement {
        cell_pad(300.0)
    }

    #[test]
    fn a_press_on_a_canvas_node_lands_where_its_canvas_is_drawn() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<MovedCells>())).unwrap();
        app.first_render().unwrap();
        app.wait_for("id:cell-b1").unwrap();
        app.press("id:cell-b1").unwrap();
        app.wait_for("text:pressed: 1").unwrap();
        // The page point is where the node shows; the pad hears it in its
        // own box.
        assert!(
            app.shows("touch x: 450 local x: 150"),
            "{:?}",
            app.screen().texts()
        );
    }

    #[test]
    fn a_canvas_nodes_are_found_and_a_press_on_one_reaches_the_view_under_it() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Cells>())).unwrap();
        app.first_render().unwrap();
        app.wait_for("id:cell-b1").unwrap();
        assert_eq!(app.screen().count("label:Total"), Ok(1));
        assert!(app.shows("12"));
        assert_eq!(app.screen().selected("id:cell-b1"), Ok(true));
        assert_eq!(app.screen().selected("id:cell-a1"), Ok(false));
        app.press("id:cell-b1").unwrap();
        app.wait_for("text:pressed: 1").unwrap();
        assert!(
            app.shows("touch x: 150 local x: 150"),
            "{:?}",
            app.screen().texts()
        );
        app.press("text:12").unwrap();
        app.wait_for("text:pressed: 2").unwrap();
        assert!(
            app.shows("touch x: 50 local x: 50"),
            "{:?}",
            app.screen().texts()
        );
    }

    /// A toolbar's group of a toggle button, a heading with its level and
    /// a pagination's current page.
    #[component]
    fn Formatting() -> impl IntoElement {
        let bold = signal(false);
        view()
            .child(
                view()
                    .role(AccessibilityRole::Group)
                    .label("Text style")
                    .child(
                        view()
                            .test_id("bold")
                            .role(AccessibilityRole::Button)
                            .label("Bold")
                            .accessibility_state(move || AccessibilityState {
                                pressed: Some(if bold.get() {
                                    nsh_core::Checked::True
                                } else {
                                    nsh_core::Checked::False
                                }),
                                ..AccessibilityState::default()
                            })
                            .on_press(move || bold.update(|b| *b = !*b))
                            .child(text("B")),
                    ),
            )
            .child(
                text("Details")
                    .test_id("details")
                    .role(AccessibilityRole::Header)
                    .accessibility_level(2_u32),
            )
            .child(
                view()
                    .role(AccessibilityRole::Navigation)
                    .label("Pages")
                    .child(
                        view()
                            .test_id("page-2")
                            .role(AccessibilityRole::Link)
                            .accessibility_state(AccessibilityState {
                                current: Some(nsh_core::AccessibilityCurrent::Page),
                                ..AccessibilityState::default()
                            })
                            .child(text("2")),
                    ),
            )
    }

    #[test]
    fn roles_find_groups_and_states_follow_a_toggle() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<Formatting>())).unwrap();
        app.first_render().unwrap();
        let screen = app.screen();
        assert_eq!(screen.count("role:group[Text style]"), Ok(1));
        assert_eq!(screen.count("role:navigation[Pages] >> role:link"), Ok(1));
        assert_eq!(screen.accessibility_level("id:details"), Ok(Some(2)));
        assert_eq!(
            screen.accessibility_state("id:page-2").map(|s| s.current),
            Ok(Some(nsh_core::AccessibilityCurrent::Page))
        );
        let pressed = |app: &Headless| {
            app.screen()
                .accessibility_state("role:button[Bold]")
                .map(|s| s.pressed)
        };
        assert_eq!(pressed(&app), Ok(Some(nsh_core::Checked::False)));
        app.press("role:button[Bold]").unwrap();
        app.wait(Duration::from_millis(50)).unwrap();
        assert_eq!(pressed(&app), Ok(Some(nsh_core::Checked::True)));
    }

    /// The metrics of a line of text in a canvas font.
    #[component]
    fn Metrics() -> impl IntoElement {
        let m = text_metrics("20px system-ui", "abc");
        text(format!(
            "{} {} {} {}",
            m.width.0, m.ascent.0, m.descent.0, m.height.0
        ))
    }

    /// The approximate engine's unspaced line: characters 0.55 em wide, the
    /// line 1.2 em with its baseline at the bottom, so the ascent is the line
    /// and the descent is 0.
    #[test]
    fn text_metrics_are_the_engines_line() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<Metrics>())).unwrap();
        app.first_render().unwrap();
        app.wait_for("33 24 0 24").unwrap();
    }

    /// A name field that says hello and keeps what was sent.
    #[component]
    fn Form() -> impl IntoElement {
        let name = signal(String::new());
        let sent = signal(String::new());
        let keys = signal(0_u32);
        view()
            .child(
                input()
                    .test_id("name")
                    .placeholder("Your name")
                    .max_length(5_u32)
                    .value(move || name.get())
                    .on_change(move |text: &str| name.set(text.to_owned()))
                    .on_key_press(move |_: &str| keys.update(|k| *k += 1))
                    .on_submit(move |text: &str| {
                        sent.set(text.to_owned());
                        name.set(String::new());
                    }),
            )
            .child(text(move || format!("Hello, {}", name.get())))
            .child(text(move || format!("Sent: {}", sent.get())))
            .child(text(move || format!("Keys: {}", keys.get())))
            .child(input().test_id("note").readonly(true))
    }

    #[test]
    fn typing_edits_an_input_key_by_key_and_submits_it() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Form>())).unwrap();
        app.first_render().unwrap();
        // By its placeholder, while it is empty.
        app.type_text("text:Your name", "Ada").unwrap();
        app.wait_for("Hello, Ada").unwrap();
        assert_eq!(app.screen().input_text("id:name"), Ok(Some("Ada")));
        // At the end of what it holds, cut at maxLength.
        app.type_text("id:name", " Lovelace").unwrap();
        app.wait_for("Hello, Ada L").unwrap();
        app.wait_for("Keys: 12").unwrap();
        app.submit("id:name").unwrap();
        app.wait_for("Sent: Ada L").unwrap();
        // The app cleared it: the value it set wins.
        app.wait_for("Hello, ").unwrap();
        assert_eq!(app.screen().input_text("id:name"), Ok(Some("")));
        // A line break in a single line is the return key.
        app.type_text("id:name", "Bo\n").unwrap();
        app.wait_for("Sent: Bo").unwrap();
        assert_eq!(
            app.type_text("id:note", "x").unwrap_err(),
            "the input `id:note` is not editable"
        );
        assert!(
            app.type_text("id:none", "x")
                .unwrap_err()
                .starts_with("no input matches `id:none`")
        );
    }

    #[component]
    fn ReadonlyFields() -> impl IntoElement {
        let locked = nsh_core::element::reduce_motion;
        let single = signal("Locked".to_owned());
        let multi = signal("Line1".to_owned());
        let keys = signal(0_u32);
        let changes = signal(0_u32);
        let submits = signal(0_u32);
        let blurs = signal(0_u32);
        let selected = signal((0_u32, 0_u32));
        view()
            .child(
                input()
                    .test_id("single")
                    .focusable(true)
                    .readonly(true)
                    .submit_behavior(SubmitBehavior::BlurAndSubmit)
                    .value(move || single.get())
                    .on_change(move |t: &str| {
                        changes.update(|n| *n += 1);
                        single.set(t.to_owned());
                    })
                    .on_key_press(move |_: &str| keys.update(|n| *n += 1))
                    .on_submit(move |_: &str| submits.update(|n| *n += 1))
                    .on_blur(move || blurs.update(|n| *n += 1))
                    .on_selection_change(move |s: &nsh_core::element::Selection| {
                        selected.set((s.start, s.end))
                    }),
            )
            .child(
                input()
                    .test_id("multi")
                    .focusable(true)
                    .multiline(true)
                    .readonly(locked)
                    .value(move || multi.get())
                    .on_change(move |t: &str| {
                        changes.update(|n| *n += 1);
                        multi.set(t.to_owned());
                    })
                    .on_key_press(move |_: &str| keys.update(|n| *n += 1))
                    .on_submit(move |_: &str| submits.update(|n| *n += 1)),
            )
            .child(text(move || {
                format!(
                    "keys={} changes={} submits={} blurs={} sel={}..{}",
                    keys.get(),
                    changes.get(),
                    submits.get(),
                    blurs.get(),
                    selected.get().0,
                    selected.get().1,
                )
            }))
    }

    #[test]
    fn readonly_input_ignores_keyboard_edits_and_return_while_allowing_select_and_escape() {
        let mut config = EngineConfig::new(crate::windowed_root::<ReadonlyFields>());
        config.environment.os = Os::Linux;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let single_id = app.screen().id("id:single").unwrap();

        // Tab focuses the readonly single-line input because it is explicitly focusable.
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().focused(), Some(single_id));

        // Character input, Backspace, and Return must not edit, fire onKeyPress/onSubmit,
        // or blur the readonly field.
        app.press_key("a").unwrap();
        app.press_key("backspace").unwrap();
        app.press_key("enter").unwrap();
        assert_eq!(app.screen().input_text("id:single"), Ok(Some("Locked")));
        assert_eq!(app.screen().focused(), Some(single_id));
        app.wait_for("keys=0 changes=0 submits=0 blurs=0 sel=0..0")
            .unwrap();

        // Select All still works on a readonly input, and edits over the selection stay blocked.
        app.press_key("mod+a").unwrap();
        app.wait_for("keys=0 changes=0 submits=0 blurs=0 sel=0..6")
            .unwrap();
        app.press_key("x").unwrap();
        app.press_key("backspace").unwrap();
        app.press_key("enter").unwrap();
        assert_eq!(app.screen().input_text("id:single"), Ok(Some("Locked")));
        assert_eq!(app.screen().focused(), Some(single_id));
        app.wait_for("keys=0 changes=0 submits=0 blurs=0 sel=0..6")
            .unwrap();

        // Escape still leaves the readonly field (reporting Escape via onKeyPress).
        app.press_key("escape").unwrap();
        assert_eq!(app.screen().focused(), None);
        app.wait_for("keys=1 changes=0 submits=0 blurs=1 sel=0..6")
            .unwrap();

        // Focus editable multiline input, type normally, then flip it to readonly while focused.
        app.type_text("id:multi", "!").unwrap();
        assert_eq!(app.screen().input_text("id:multi"), Ok(Some("Line1!")));
        app.wait_for("keys=2 changes=1 submits=0 blurs=1 sel=0..6")
            .unwrap();

        app.set_environment("lock", |env| env.reduce_motion = true)
            .unwrap();
        app.settle();
        app.press_key("z").unwrap();
        app.press_key("backspace").unwrap();
        app.press_key("enter").unwrap();
        app.press_key("shift+enter").unwrap();
        assert_eq!(app.screen().input_text("id:multi"), Ok(Some("Line1!")));
        app.wait_for("keys=2 changes=1 submits=0 blurs=1 sel=0..6")
            .unwrap();
    }

    /// A chat composer: a multiline input that submits on return, and a
    /// single-line one beside it.
    #[component]
    fn Composer() -> impl IntoElement {
        let draft = signal(String::new());
        let sent = signal(String::new());
        let title = signal(String::new());
        view()
            .child(
                input()
                    .test_id("draft")
                    .multiline(true)
                    .submit_behavior(SubmitBehavior::Submit)
                    .value(move || draft.get())
                    .on_change(move |text: &str| draft.set(text.to_owned()))
                    .on_submit(move |text: &str| sent.set(text.to_owned())),
            )
            .child(
                input()
                    .test_id("title")
                    .on_submit(move |text: &str| title.set(text.to_owned())),
            )
            .child(text(move || format!("Draft: {:?}", draft.get())))
            .child(text(move || format!("Sent: {:?}", sent.get())))
            .child(text(move || format!("Title: {:?}", title.get())))
    }

    #[test]
    fn shift_or_alt_return_breaks_the_line_of_a_multiline_input_that_submits() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<Composer>())).unwrap();
        app.first_render().unwrap();
        app.type_text("id:draft", "Hi").unwrap();
        // Shift+Return and Alt (Option)+Return break the line, as on every
        // platform; Return sends.
        app.press_key("shift+enter").unwrap();
        app.type_text("id:draft", "there").unwrap();
        app.press_key("alt+enter").unwrap();
        app.type_text("id:draft", "!").unwrap();
        app.wait_for(r#"Draft: "Hi\nthere\n!""#).unwrap();
        assert!(app.shows(r#"Sent: """#));
        app.press_key("enter").unwrap();
        app.wait_for(r#"Sent: "Hi\nthere\n!""#).unwrap();
        // A single line holds no line break: Shift+Return submits it.
        app.type_text("id:title", "Plan").unwrap();
        app.press_key("shift+enter").unwrap();
        app.wait_for(r#"Title: "Plan""#).unwrap();
    }

    /// A list of rows taller than the screen, saying where it is.
    #[component]
    fn Rows() -> impl IntoElement {
        let at = signal(0.0_f32);
        view()
            .flex_1()
            .child(text(move || format!("At {}", at.get())))
            .child(
                scroll()
                    .test_id("rows")
                    .flex_1()
                    .on_scroll(move |e: &ScrollEvent| at.set(e.offset.y.0))
                    .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn scrolling_moves_a_scroll_view_within_its_content() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Rows>())).unwrap();
        app.first_render().unwrap();
        // A row names the scroll view it is in.
        app.scroll("Row 3", px(1000.0)).unwrap();
        app.wait_for("At 1000").unwrap();
        app.scroll("id:rows", px(-400.0)).unwrap();
        app.wait_for("At 600").unwrap();
        // Not past the end: 100 rows of 50 in what the screen leaves.
        app.scroll("id:rows", px(100_000.0)).unwrap();
        let Pick::One(rows) = app
            .screen()
            .scroll_view(&Selector::parse("id:rows").unwrap())
        else {
            panic!("one list");
        };
        let end = app.screen().scroll_end(rows);
        assert!(end > px(4000.0) && end < px(5000.0), "{end}");
        app.wait_for(&format!("At {}", end.0)).unwrap();
        let error = app.scroll("id:rows", px(10.0)).unwrap_err();
        assert!(
            error.starts_with("`id:rows` cannot scroll by 10: it is at "),
            "{error}"
        );
    }

    /// Rows whose app moves the list 1000 points on as it passes 100 and
    /// 3000, as a chat does when older messages land above.
    #[component]
    fn ShiftedRows() -> impl IntoElement {
        let rows = element_ref();
        scroll()
            .test_id("rows")
            .flex_1()
            .element_ref(&rows)
            .on_scroll(move |e: &ScrollEvent| {
                let y = e.offset.y.0;
                if (100.0..200.0).contains(&y) || (3000.0..3100.0).contains(&y) {
                    rows.scroll_to(point(px(0.0), e.offset.y + px(1000.0)), false);
                }
            })
            .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}")))))
    }

    #[test]
    fn a_drag_keeps_the_offset_the_app_moved_meanwhile() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<ShiftedRows>())).unwrap();
        app.first_render().unwrap();
        let Pick::One(rows) = app
            .screen()
            .scroll_view(&Selector::parse("id:rows").unwrap())
        else {
            panic!("one list");
        };
        let y = |app: &Headless| app.screen().scroll(rows).unwrap().y;
        // The drag moves 500 on its own, the app 1000 more.
        app.scroll("id:rows", px(500.0)).unwrap();
        assert_eq!(y(&app), px(1500.0));
        // Not past the end: 2000 on its own and 1000 from the app pass it.
        app.scroll("id:rows", px(2000.0)).unwrap();
        assert_eq!(y(&app), app.screen().scroll_end(rows));
    }

    /// A card that pans, a button, a pad listening to touches and a list
    /// that refreshes when pulled, saying what they heard.
    #[component]
    fn Drags() -> impl IntoElement {
        let pan = signal(String::from("none"));
        let presses = signal(0_u32);
        let ups = signal(0_u32);
        let touches = signal(0_u32);
        let refreshes = signal(0_u32);
        view()
            .flex_1()
            .child(text(move || format!("Pan {}", pan.get())))
            .child(text(move || {
                format!("Presses {} ups {}", presses.get(), ups.get())
            }))
            .child(text(move || format!("Touches {}", touches.get())))
            .child(text(move || format!("Refreshes {}", refreshes.get())))
            .child(
                view()
                    .test_id("card")
                    .h(px(80.0))
                    .on_pan_end(move |e: &PanEvent| {
                        pan.set(format!("{} {}", e.translation.x.0, e.translation.y.0))
                    }),
            )
            .child(
                view()
                    .test_id("button")
                    .h(px(40.0))
                    .on_press(move || presses.update(|p| *p += 1))
                    .on_press_up(move |_: &()| ups.update(|u| *u += 1))
                    .child(text("Button")),
            )
            .child(
                view()
                    .test_id("pad")
                    .h(px(60.0))
                    .on_touch(move |_: &nsh_core::TouchEvent| touches.update(|t| *t += 1)),
            )
            .child(
                scroll()
                    .test_id("list")
                    .flex_1()
                    .on_refresh(move |_: &()| refreshes.update(|r| *r += 1))
                    .children((0..30).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn a_drag_goes_to_what_a_finger_would_move() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Drags>())).unwrap();
        app.first_render().unwrap();
        // A pan follows the finger to the end.
        app.drag(
            "id:card",
            point(px(120.0), px(-30.0)),
            DragOptions::default(),
        )
        .unwrap();
        app.wait_for("Pan 120 -30").unwrap();
        // A finger moving off a button cancels its press: up, no press.
        app.drag("Button", point(px(0.0), px(40.0)), DragOptions::default())
            .unwrap();
        app.wait_for("Presses 0 ups 1").unwrap();
        // A small slip still presses it.
        app.drag("Button", point(px(0.0), px(4.0)), DragOptions::default())
            .unwrap();
        app.wait_for("Presses 1 ups 2").unwrap();
        // The views listening to touches hear the finger down, moving, up.
        app.drag("id:pad", point(px(0.0), px(30.0)), DragOptions::default())
            .unwrap();
        assert!(!app.shows("Touches 0"));
        // A list pulled down past its top refreshes; dragged up, it scrolls.
        app.drag("Row 2", point(px(0.0), px(300.0)), DragOptions::default())
            .unwrap();
        app.wait_for("Refreshes 1").unwrap();
        let Pick::One(list) = app
            .screen()
            .scroll_view(&Selector::parse("id:list").unwrap())
        else {
            panic!("one list");
        };
        assert_eq!(app.screen().scroll(list).map(|s| s.y), Some(Points::ZERO));
        // It takes the drag over once the finger passed the slop, a frame
        // in, and follows it from there, as the platforms' scroll views do.
        app.drag("Row 2", point(px(0.0), px(-200.0)), DragOptions::default())
            .unwrap();
        assert_eq!(app.screen().scroll(list).map(|s| s.y), Some(px(190.0)));
        // A short pull does not.
        app.drag("Row 6", point(px(0.0), px(-40.0)), DragOptions::default())
            .unwrap();
        app.drag("Row 6", point(px(0.0), px(100.0)), DragOptions::default())
            .unwrap();
        assert!(app.shows("Refreshes 1"));
        let error = app
            .drag("Nothing", point(px(1.0), px(1.0)), DragOptions::default())
            .unwrap_err();
        assert!(error.starts_with("no view matches `Nothing`"), "{error}");
    }

    /// A pan that hears its touches, saying how long after its last move
    /// the finger lifted (by the touches' `timestamp`) and how fast the pan
    /// ended, and a key that long-presses after 50 ms.
    #[component]
    fn Resting() -> impl IntoElement {
        let moved = signal(0.0_f64);
        let lifted = signal(String::from("none"));
        let speed = signal(String::from("none"));
        let longs = signal(0);
        let presses = signal(0);
        view()
            .flex_1()
            .child(text(move || format!("Lifted {}", lifted.get())))
            .child(text(move || format!("Speed {}", speed.get())))
            .child(text(move || {
                format!("Long presses {} presses {}", longs.get(), presses.get())
            }))
            .child(
                view()
                    .test_id("pad")
                    .h(px(80.0))
                    .on_touch(move |e: &nsh_core::TouchEvent| match e.phase {
                        nsh_core::TouchPhase::End => {
                            lifted.set(format!("{:.0} ms after", e.timestamp - moved.get()))
                        }
                        _ => moved.set(e.timestamp),
                    })
                    .on_pan_end(move |e: &PanEvent| {
                        speed.set(format!("{}", e.velocity_x.round() as i32))
                    }),
            )
            .child(
                view()
                    .h(px(40.0))
                    .long_press_delay(50.0)
                    .on_long_press(move || longs.update(|l| *l += 1))
                    .on_press(move || presses.update(|p| *p += 1))
                    .child(text("Key")),
            )
    }

    /// `Resting` on a manual clock.
    fn resting_app() -> Headless {
        let mut config = EngineConfig::new(crate::windowed_root::<Resting>());
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app
    }

    #[test]
    fn a_held_finger_lifts_at_rest_after_the_time_it_was_held() {
        let mut app = resting_app();
        let shows = |app: &Headless, text: &str| {
            assert!(app.shows(text), "{text}: {:?}", app.screen().texts());
        };
        let right = point(px(100.0), px(0.0));
        // A drag lifts at once, still moving.
        app.drag("id:pad", right, DragOptions::default()).unwrap();
        shows(&app, "Lifted 0 ms after");
        shows(&app, "Speed 600");
        // Held while the test waits, the finger lifts that much later, at
        // rest.
        app.drag_and_hold("id:pad", right, DragOptions::default())
            .unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        app.drop_held().unwrap();
        shows(&app, "Lifted 500 ms after");
        shows(&app, "Speed 0");
        // Dropped at once, it rests out the velocity window first.
        app.drag_and_hold("id:pad", right, DragOptions::default())
            .unwrap();
        app.drop_held().unwrap();
        shows(&app, "Lifted 100 ms after");
        shows(&app, "Speed 0");
        // A new drag lifts it the same way.
        app.drag_and_hold("id:pad", right, DragOptions::default())
            .unwrap();
        app.drag("Key", point(px(0.0), px(0.0)), DragOptions::default())
            .unwrap();
        shows(&app, "Lifted 100 ms after");
        shows(&app, "Speed 0");
        // It rests still down: a long press due meanwhile comes first.
        let pressing = DragOptions::default().hold(Duration::ZERO);
        app.drag_and_hold("Key", point(px(0.0), px(0.0)), pressing)
            .unwrap();
        shows(&app, "Long presses 0 presses 1");
        app.drop_held().unwrap();
        shows(&app, "Long presses 1 presses 1");
    }

    #[test]
    fn the_time_between_touch_steps_passes_for_the_fingers_down() {
        use crate::touch::{TouchAction, TouchPointer};
        let mut app = resting_app();
        let down = TouchAction::Down {
            target: "id:pad".into(),
            position: None,
        };
        app.touch(&[TouchPointer::new(1, vec![down])]).unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        app.touch(&[TouchPointer::new(1, vec![TouchAction::Up])])
            .unwrap();
        // The step that put it down lasted a frame, then the wait.
        assert!(
            app.shows("Lifted 517 ms after"),
            "{:?}",
            app.screen().texts()
        );
    }

    /// A pad that says how long the finger on it was down, from its
    /// touches' timestamps, and what pressed it.
    #[component]
    fn HeldPad() -> impl IntoElement {
        let down = signal(0.0_f64);
        let held = signal(String::from("none"));
        let longs = signal(0);
        let presses = signal(0);
        view()
            .flex_1()
            .child(text(move || format!("Held {}", held.get())))
            .child(text(move || {
                format!("Long presses {} presses {}", longs.get(), presses.get())
            }))
            .child(
                view()
                    .test_id("pad")
                    .h(px(80.0))
                    .long_press_delay(300.0)
                    .on_touch(move |e: &nsh_core::TouchEvent| match e.phase {
                        nsh_core::TouchPhase::Start => down.set(e.timestamp),
                        nsh_core::TouchPhase::End => {
                            held.set(format!("{:.0} ms", e.timestamp - down.get()))
                        }
                        _ => {}
                    })
                    .on_long_press(move || longs.update(|l| *l += 1))
                    .on_press(move || presses.update(|p| *p += 1))
                    .child(text("Pad")),
            )
    }

    #[test]
    fn a_pressing_finger_lifts_after_the_time_it_was_down() {
        let mut config = EngineConfig::new(crate::windowed_root::<HeldPad>());
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        // A long press holds the finger down for the view's delay.
        app.long_press("id:pad").unwrap();
        assert!(app.shows("Held 300 ms"), "{:?}", app.screen().texts());
        assert!(app.shows("Long presses 1 presses 0"));
        // A tap lifts at once.
        app.press("id:pad").unwrap();
        assert!(app.shows("Held 0 ms"), "{:?}", app.screen().texts());
        assert!(app.shows("Long presses 1 presses 1"));
        app.long_press_at("id:pad", point(px(5.0), px(5.0)))
            .unwrap();
        assert!(app.shows("Held 300 ms"), "{:?}", app.screen().texts());
        app.press_at("id:pad", point(px(5.0), px(5.0))).unwrap();
        assert!(app.shows("Held 0 ms"), "{:?}", app.screen().texts());
        assert!(app.shows("Long presses 2 presses 2"));
    }

    /// A pad that lists, in order, the touches and presses it hears.
    #[component]
    fn OrderPad() -> impl IntoElement {
        let heard = signal(Vec::<&'static str>::new());
        let log = move |what| heard.update(|h| h.push(what));
        view()
            .flex_1()
            .child(text(move || heard.get().join(" ")))
            .child(
                view()
                    .test_id("pad")
                    .h(px(80.0))
                    .long_press_delay(300.0)
                    .on_touch(move |e: &nsh_core::TouchEvent| match e.phase {
                        nsh_core::TouchPhase::Start => log("down"),
                        nsh_core::TouchPhase::End => log("lift"),
                        _ => {}
                    })
                    .on_press_down(move || log("pressDown"))
                    .on_long_press(move || log("longPress"))
                    .on_press_up(move || log("pressUp"))
                    .on_press(move || log("press"))
                    .child(text("Pad")),
            )
    }

    #[test]
    fn a_press_ends_after_its_finger_lifts() {
        // As platforms report a tap (macOS, iOS): the finger lifts (a
        // responder's `onResponderRelease`), then the press ends. A view
        // that pairs the two, as a canvas counting clicks does, sees the
        // same order in tests as on a device.
        type Step = fn(&mut Headless) -> Result<(), String>;
        let steps: [(&str, Step, &str); 4] = [
            (
                "press",
                |a| a.press("id:pad"),
                "down pressDown lift pressUp press",
            ),
            (
                "pressAt",
                |a| a.press_at("id:pad", point(px(5.0), px(5.0))),
                "down pressDown lift pressUp press",
            ),
            (
                "longPress",
                |a| a.long_press("id:pad"),
                "down pressDown longPress lift pressUp",
            ),
            (
                "longPressAt",
                |a| a.long_press_at("id:pad", point(px(5.0), px(5.0))),
                "down pressDown longPress lift pressUp",
            ),
        ];
        for (name, step, heard) in steps {
            let mut config = EngineConfig::new(crate::windowed_root::<OrderPad>());
            config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            step(&mut app).unwrap();
            assert!(app.shows(heard), "{name}: {:?}", app.screen().texts());
        }
    }

    /// A drawer's pans: one from the window's left edge across a row (a
    /// strip at the edge, a block in the middle), and one that opens it to
    /// the right over a page of a pager, each saying what it heard.
    #[component]
    fn DrawerPans() -> impl IntoElement {
        let edge = signal(String::from("none"));
        let content = signal(String::from("none"));
        let said = |e: &PanEvent| format!("{} from {}", e.translation.x.0, e.origin.x.0);
        view()
            .flex_1()
            .child(text(move || format!("Edge {}", edge.get())))
            .child(text(move || format!("Content {}", content.get())))
            .child(
                view()
                    .flex_row()
                    .h(px(100.0))
                    .pan_activation(PanActivation::default().edge(PanEdge::Left))
                    .on_pan_end(move |e: &PanEvent| edge.set(said(e)))
                    .child(view().test_id("strip").w(px(16.0)))
                    .child(view().test_id("middle").w(px(100.0))),
            )
            .child(
                scroll().test_id("pager").horizontal().h(px(200.0)).child(
                    view()
                        .test_id("page")
                        .w(px(1200.0))
                        .h(px(200.0))
                        .pan_activation(PanActivation::default().direction(PanDirection::Right))
                        .on_pan_end(move |e: &PanEvent| content.set(said(e))),
                ),
            )
    }

    #[test]
    fn a_pan_takes_only_its_way_and_an_edge_pan_only_its_edge() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<DrawerPans>())).unwrap();
        app.first_render().unwrap();
        let drag = |app: &mut Headless, selector: &str, dx: f32| {
            app.drag(selector, point(px(dx), px(0.0)), DragOptions::default())
                .unwrap();
        };
        // From the edge (the strip's center, 8 points in), the edge pan
        // starts, and says where the finger went down.
        drag(&mut app, "id:strip", 100.0);
        app.wait_for("Edge 100 from 8").unwrap();
        // Further in, it does not; toward the edge, neither.
        drag(&mut app, "id:middle", 100.0);
        drag(&mut app, "id:strip", -6.0);
        assert!(app.shows("Edge 100 from 8"));
        // A drag to the left over the page is the pager's.
        let Pick::One(pager) = app
            .screen()
            .scroll_view(&Selector::parse("id:pager").unwrap())
        else {
            panic!("one pager");
        };
        drag(&mut app, "id:page", -150.0);
        assert!(app.shows("Content none"));
        let scrolled = app.screen().scroll(pager).map(|s| s.x).unwrap();
        assert!(scrolled > px(100.0), "the pager scrolled: {scrolled:?}");
        // One to the right is the page's pan, and the pager stays. The
        // finger goes down at the page's center, as the driver's drags do.
        let Pick::One(page) = app.screen().view(&Selector::parse("id:page").unwrap()) else {
            panic!("one page");
        };
        let center = app.screen().bounds_in_root(page).unwrap().center();
        drag(&mut app, "id:page", 120.0);
        app.wait_for(&format!("Content 120 from {}", center.x.0))
            .unwrap();
        assert_eq!(app.screen().scroll(pager).map(|s| s.x), Some(scrolled));
    }

    /// A list with a refresh indicator of its own, 100 tall.
    #[component]
    fn FarPull() -> impl IntoElement {
        let refreshes = signal(0_u32);
        view()
            .flex_1()
            .child(text(move || format!("Refreshes {}", refreshes.get())))
            .child(
                scroll()
                    .test_id("list")
                    .flex_1()
                    .refresh_indicator(Some(px(100.0)))
                    .on_refresh(move |_: &()| refreshes.update(|r| *r += 1))
                    .children((0..30).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn a_pull_refreshes_at_its_threshold() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<FarPull>())).unwrap();
        app.first_render().unwrap();
        // 150 points of finger rubber-band to less than 100 (past 64).
        app.drag("Row 2", point(px(0.0), px(150.0)), DragOptions::default())
            .unwrap();
        assert!(app.shows("Refreshes 0"));
        app.drag("Row 2", point(px(0.0), px(1000.0)), DragOptions::default())
            .unwrap();
        app.wait_for("Refreshes 1").unwrap();
    }

    /// A shortcut counting its presses, and a field.
    #[component]
    fn Shortcuts() -> impl IntoElement {
        let palette = signal(0_u32);
        let name = signal(String::new());
        on_key("mod+k", move |_| palette.update(|p| *p += 1));
        view()
            .child(text(move || format!("Palette {}", palette.get())))
            .child(
                input()
                    .test_id("name")
                    .value(move || name.get())
                    .on_change(move |text: &str| name.set(text.to_owned())),
            )
            .child(text(move || format!("Name {}", name.get())))
    }

    fn open_shortcuts(os: nsh_core::platform::Os) -> Headless {
        let mut config = EngineConfig::new(crate::windowed_root::<Shortcuts>());
        config.environment.os = os;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app
    }

    #[test]
    fn a_keyboard_presses_shortcuts_and_types_into_the_focus() {
        let mut app = open_shortcuts(nsh_core::platform::Os::MacOs);
        // `mod` is Command on macOS.
        app.press_key("cmd+k").unwrap();
        app.wait_for("Palette 1").unwrap();
        app.press_key("ctrl+k").unwrap();
        assert!(app.shows("Palette 1"));
        // The focused field takes the keys it edits.
        app.type_text("id:name", "Ad").unwrap();
        app.press_key("shift+a").unwrap();
        app.press_key("backspace").unwrap();
        app.press_key("a").unwrap();
        app.wait_for("Name Ada").unwrap();
        // The shortcut fires in it too: Command+K edits no text.
        app.press_key("mod+k").unwrap();
        app.wait_for("Palette 2").unwrap();
        assert!(
            app.press_key("mod+nothing")
                .unwrap_err()
                .contains("nothing")
        );
        // Phones and tablets fire them from a hardware keyboard too; on
        // Android `mod` is Control.
        let mut phone = open_shortcuts(nsh_core::platform::Os::Ios);
        phone.press_key("cmd+k").unwrap();
        phone.wait_for("Palette 1").unwrap();
        let mut android = open_shortcuts(nsh_core::platform::Os::Android);
        android.press_key("ctrl+k").unwrap();
        android.wait_for("Palette 1").unwrap();
    }

    /// A card that opens something when pressed, a chart in it that is a
    /// stop of Tab without taking presses (its arrow key steps while it
    /// has the focus), and a button.
    #[component]
    fn FocusStops() -> impl IntoElement {
        let opens = signal(0_u32);
        let presses = signal(0_u32);
        let steps = signal(0_u32);
        let focused = signal(false);
        effect(move || {
            if focused.get() {
                on_key("right", move |_| steps.update(|s| *s += 1));
            }
        });
        view()
            .flex_1()
            .child(
                view()
                    .test_id("card")
                    .on_press(move || opens.update(|o| *o += 1))
                    .child(
                        view()
                            .test_id("chart")
                            .h(px(40.0))
                            .focusable(true)
                            .on_focus(move || focused.set(true))
                            .on_blur(move || focused.set(false)),
                    ),
            )
            .child(
                view()
                    .test_id("button")
                    .on_press(move || presses.update(|p| *p += 1))
                    .child(text("Button")),
            )
            .child(text(move || {
                format!(
                    "Opens {} presses {} steps {} focused {}",
                    opens.get(),
                    presses.get(),
                    steps.get(),
                    focused.get()
                )
            }))
    }

    /// Four inputs, the second disabled and the third not `focusable`.
    #[component]
    fn InputStops() -> impl IntoElement {
        view()
            .child(input().test_id("first"))
            .child(input().test_id("disabled").disabled(true))
            .child(input().test_id("unfocusable").focusable(false))
            .child(input().test_id("last"))
    }

    #[test]
    fn tab_passes_over_disabled_and_unfocusable_inputs() {
        let mut config = EngineConfig::new(crate::windowed_root::<InputStops>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            crate::screen::Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (first, last) = (id(&app, "id:first"), id(&app, "id:last"));
        let focus = |app: &Headless| app.screen().focused();
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(first));
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(last));
        app.press_key("shift+tab").unwrap();
        assert_eq!(focus(&app), Some(first));
    }

    /// A region with a button and an input between two buttons; `d`
    /// toggles the region's `disabled`, `f`/`g` call `focus()` on the
    /// input and the button in it, `a` mounts an `autoFocus` input in it.
    #[component]
    fn DisabledRegion() -> impl IntoElement {
        let off = signal(false);
        let late = signal(false);
        let presses = signal(0_u32);
        let field = element_ref();
        let inner = element_ref();
        on_key("f1", move |_| off.update(|d| *d = !*d));
        on_key("f2", move |_| field.focus());
        on_key("f3", move |_| inner.focus());
        on_key("f4", move |_| late.set(true));
        let dialog = signal(false);
        let focuses = signal(0_u32);
        on_key("f5", move |_| dialog.set(true));
        view()
            .flex_1()
            .child(text(move || format!("focuses {}", focuses.get())))
            .child(text(move || format!("presses {}", presses.get())))
            .child(
                view()
                    .test_id("before")
                    .on_press(move || {})
                    .child(text("before")),
            )
            .child(
                view()
                    .test_id("region")
                    .disabled(move || off.get())
                    .child(
                        view()
                            .test_id("inner")
                            .element_ref(&inner)
                            .on_press(move || presses.update(|n| *n += 1))
                            .child(text("inner")),
                    )
                    .child(
                        input()
                            .test_id("field")
                            .element_ref(&field)
                            .on_focus(move |_: &()| focuses.update(|n| *n += 1)),
                    )
                    .child(dynamic(move || {
                        late.get().then(|| input().test_id("late").auto_focus(true))
                    })),
            )
            .child(
                view()
                    .test_id("after")
                    .on_press(move || {})
                    .child(text("after")),
            )
            .child(dynamic(move || {
                dialog.get().then(|| {
                    nsh_base::dialog()
                        .close_on_escape(true)
                        .on_close(move || dialog.set(false))
                        .child(view().test_id("ok").on_press(move || {}).child(text("ok")))
                })
            }))
    }

    #[test]
    fn focus_on_an_input_in_a_disabled_view_does_nothing() {
        let mut app = start_linux(crate::windowed_root::<DisabledRegion>());
        app.first_render().unwrap();
        let Pick::One(field) = app.screen().view(&Selector::parse("id:field").unwrap()) else {
            panic!("one field");
        };
        app.press_key("f1").unwrap();
        app.press_key("f2").unwrap();
        assert_eq!(app.screen().focused(), None);
        app.press_key("z").unwrap();
        assert_eq!(app.screen().input(field).map(|i| i.text.as_str()), Some(""));
        assert_eq!(app.screen().count("text:focuses 0"), Ok(1));
    }

    #[test]
    fn an_auto_focused_input_keeps_the_focus_over_the_calls_before_it() {
        // A menu's trigger given the focus back, then the field its choice
        // made (#7994).
        let mut app = start_linux(crate::windowed_root::<DisabledRegion>());
        app.first_render().unwrap();
        let Pick::One(trigger) = app.screen().view(&Selector::parse("id:after").unwrap()) else {
            panic!("one view after the region");
        };
        let field = 9001;
        app.apply(&MountBatch {
            items: vec![
                MountItem::Command {
                    id: trigger,
                    command: Command::Focus,
                },
                MountItem::Create {
                    id: field,
                    kind: nsh_core::ViewKind::Input,
                },
                MountItem::Input {
                    id: field,
                    config: Box::new(nsh_core::InputConfig {
                        auto_focus: true,
                        ..Default::default()
                    }),
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: field,
                    before: None,
                },
                MountItem::Frame {
                    id: field,
                    frame: nsh_core::Bounds::new(
                        nsh_core::Point::new(Points(0.0), Points(0.0)),
                        nsh_core::Size::new(Points(120.0), Points(30.0)),
                    ),
                },
            ],
        });
        assert_eq!(app.screen().focused(), Some(field));
        assert_eq!(app.screen().key_focus(), None);
    }

    #[test]
    fn a_closed_dialog_gives_no_focus_back_into_a_view_that_turned_disabled() {
        let mut app = start_linux(crate::windowed_root::<DisabledRegion>());
        app.first_render().unwrap();
        app.press_key("f2").unwrap();
        assert_eq!(app.screen().count("text:focuses 1"), Ok(1));
        app.press_key("f5").unwrap();
        app.wait_for("id:ok").unwrap();
        app.press_key("f1").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for_gone("id:ok", Duration::from_secs(2)).unwrap();
        // The input it would give the focus back to is in a disabled view:
        // it hears no focus, and nothing takes it.
        assert_eq!(app.screen().focused().or(app.screen().key_focus()), None);
        assert_eq!(app.screen().count("text:focuses 1"), Ok(1));
    }

    #[test]
    fn a_disabled_view_keeps_the_focus_out_of_its_subtree_as_a_fieldset() {
        let mut app = start_linux(crate::windowed_root::<DisabledRegion>());
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (before, after) = (id(&app, "id:before"), id(&app, "id:after"));
        let (inner, field) = (id(&app, "id:inner"), id(&app, "id:field"));
        let focus = |app: &Headless| app.screen().focused().or(app.screen().key_focus());
        let text = |app: &Headless, id| app.screen().input(id).map(|i| i.text.clone());
        // Enabled: Tab goes through the region, `focus()` reaches the input.
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(before));
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(inner));
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(field));
        app.press_key("x").unwrap();
        assert_eq!(text(&app, field).as_deref(), Some("x"));
        // Turns disabled with the focus in the input: it leaves, and keys
        // no longer edit it.
        app.press_key("f1").unwrap();
        assert_eq!(focus(&app), None);
        app.press_key("y").unwrap();
        assert_eq!(text(&app, field).as_deref(), Some("x"));
        // Tab and Shift+Tab pass over the region.
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(before));
        app.press_key("tab").unwrap();
        assert_eq!(focus(&app), Some(after));
        app.press_key("shift+tab").unwrap();
        assert_eq!(focus(&app), Some(before));
        // `focus()` on the input or the button inside does nothing.
        app.press_key("f2").unwrap();
        assert_eq!(focus(&app), Some(before));
        app.press_key("z").unwrap();
        assert_eq!(text(&app, field).as_deref(), Some("x"));
        app.press_key("f3").unwrap();
        assert_eq!(focus(&app), Some(before));
        // An `autoFocus` input mounting inside takes no focus.
        app.press_key("f4").unwrap();
        app.wait_for("id:late").unwrap();
        assert_eq!(focus(&app), Some(before));
        // Enabled again: the controls take the focus.
        app.press_key("f1").unwrap();
        app.press_key("f2").unwrap();
        assert_eq!(focus(&app), Some(field));
        app.press_key("f3").unwrap();
        assert_eq!(focus(&app), Some(inner));
        // Turns disabled with the focus on the button inside: it leaves,
        // and Enter presses nothing.
        app.press_key("f1").unwrap();
        assert_eq!(focus(&app), None);
        app.press_key("return").unwrap();
        assert_eq!(app.screen().count("text:presses 0"), Ok(1));
    }

    /// A pane with a button and an input: F1 toggles its `visibility`, F2
    /// its `display`. The text says how often what it holds was blurred.
    #[component]
    fn HidingPane() -> impl IntoElement {
        let unseen = signal(false);
        let gone = signal(false);
        let blurs = signal(0_u32);
        on_key("f1", move |_| unseen.update(|h| *h = !*h));
        on_key("f2", move |_| gone.update(|h| *h = !*h));
        view()
            .flex_1()
            .child(text(move || format!("blurs {}", blurs.get())))
            .child(
                view()
                    .style_when(move || unseen.get(), |s| s.invisible())
                    .style_when(move || gone.get(), |s| s.hidden())
                    .child(
                        view()
                            .test_id("inner")
                            .h(px(20.0))
                            .on_press(|| {})
                            .on_blur(move || blurs.update(|n| *n += 1))
                            .child(text("inner")),
                    )
                    .child(
                        input()
                            .test_id("field")
                            .h(px(20.0))
                            .on_blur(move |_: &()| blurs.update(|n| *n += 1)),
                    ),
            )
    }

    /// Hides [`HidingPane`]'s pane both ways with the focus on its button,
    /// then in its input: whether the focus left each time.
    fn focus_leaves_a_hiding_pane(os: Os, idiom: Idiom) -> [bool; 4] {
        let mut config = EngineConfig::new(crate::windowed_root::<HidingPane>());
        config.environment.os = os;
        config.environment.idiom = idiom;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let mut blurs = 0;
        [
            ("inner", "f1"),
            ("inner", "f2"),
            ("field", "f1"),
            ("field", "f2"),
        ]
        .map(|(id, hide)| {
            let Pick::One(id) = app
                .screen()
                .view(&Selector::parse(&format!("id:{id}")).unwrap())
            else {
                panic!("{id} is shown");
            };
            app.move_focus(Some(id));
            app.settle();
            app.press_key(hide).unwrap();
            let left = app
                .screen()
                .focused()
                .or(app.screen().key_focus())
                .is_none();
            blurs += u32::from(left);
            let told = format!("text:blurs {blurs}");
            assert_eq!(app.screen().count(&told), Ok(1), "{os:?} {hide}");
            app.press_key(hide).unwrap();
            app.move_focus(None);
            app.settle();
            blurs += u32::from(!left);
            left
        })
    }

    #[test]
    fn a_view_that_hides_gives_up_the_focus_as_on_the_desktops_and_the_web() {
        for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
            assert_eq!(
                focus_leaves_a_hiding_pane(os, Idiom::Desktop),
                [true; 4],
                "{os:?}"
            );
        }
        // UIKit keeps the first responder in a view that hides.
        assert_eq!(
            focus_leaves_a_hiding_pane(Os::Ios, Idiom::Phone),
            [false; 4]
        );
    }

    /// A page with two buttons and a dialog over it, open at first, with
    /// two buttons of its own.
    #[component]
    fn PageUnderDialog() -> impl IntoElement {
        let open = signal(true);
        let button = move |id: &'static str| {
            view()
                .test_id(id)
                .on_press(move || {
                    if id == "close" {
                        open.set(false);
                    }
                })
                .child(text(id))
        };
        view()
            .flex_1()
            .child(button("settings"))
            .child(button("help"))
            .child(dynamic(move || {
                open.get().then(|| {
                    nsh_base::dialog()
                        .child(button("confirm"))
                        .child(button("close"))
                })
            }))
    }

    #[test]
    fn tab_stays_in_the_newest_dialog_as_on_the_desktops() {
        let mut config = EngineConfig::new(crate::windowed_root::<PageUnderDialog>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            crate::screen::Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (confirm, close) = (id(&app, "id:confirm"), id(&app, "id:close"));
        // Opened with its first control focused, Tab goes around inside
        // it, never to the page under it.
        assert_eq!(app.screen().key_focus(), Some(confirm));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(close));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(confirm));
        app.press_key("shift+tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(close));
        // Closed: Tab goes through the page again.
        app.press_key("return").unwrap();
        app.wait_for_gone("id:close", Duration::from_secs(2))
            .unwrap();
        let (settings, help) = (id(&app, "id:settings"), id(&app, "id:help"));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(settings));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(help));
    }

    /// A page with a button before the one that opens a dialog, which
    /// closes on Escape or on its own `close` button.
    #[component]
    fn DialogFromButton() -> impl IntoElement {
        let open = signal(false);
        let button = move |id: &'static str| {
            view()
                .test_id(id)
                .on_press(move || open.set(id == "open"))
                .child(text(id))
        };
        view()
            .flex_1()
            .child(button("other"))
            .child(button("open"))
            .child(dynamic(move || {
                open.get().then(|| {
                    nsh_base::dialog()
                        .close_on_escape(true)
                        .on_close(move || open.set(false))
                        .child(button("confirm"))
                        .child(button("close"))
                })
            }))
    }

    #[test]
    fn a_closed_dialog_gives_the_focus_back_as_on_the_desktops() {
        for os in [Os::MacOs, Os::Linux, Os::Web] {
            let mut config = EngineConfig::new(crate::windowed_root::<DialogFromButton>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap())
            {
                crate::screen::Pick::One(id) => id,
                _ => panic!("{s} is shown"),
            };
            let opener = id(&app, "id:open");
            app.press_key("tab").unwrap();
            app.press_key("tab").unwrap();
            for close in ["escape", "app"] {
                assert_eq!(app.screen().key_focus(), Some(opener), "{os:?}");
                app.press_key("return").unwrap();
                app.wait_for("id:close").unwrap();
                // The focus leaves the page under the dialog for the
                // dialog's first control.
                let (confirm, closer) = (id(&app, "id:confirm"), id(&app, "id:close"));
                assert_eq!(app.screen().key_focus(), Some(confirm), "{os:?}");
                app.press_key("tab").unwrap();
                assert_eq!(app.screen().key_focus(), Some(closer), "{os:?}");
                app.press_key("tab").unwrap();
                assert_eq!(app.screen().key_focus(), Some(confirm), "{os:?}");
                app.press_key("shift+tab").unwrap();
                assert_eq!(app.screen().key_focus(), Some(closer), "{os:?}");
                if close == "escape" {
                    app.press_key("escape").unwrap();
                } else {
                    app.press_key("return").unwrap();
                }
                app.wait_for_gone("id:close", Duration::from_secs(2))
                    .unwrap();
                // Back on the button that opened it, whichever way it
                // closed.
                assert_eq!(app.screen().key_focus(), Some(opener), "{os:?} {close}");
            }
        }
    }

    /// A button that opens a dialog with a field, which takes the focus as
    /// the dialog opens; the dialog closes on its close attempt.
    #[component]
    fn DialogWithField() -> impl IntoElement {
        let open = signal(false);
        view()
            .flex_1()
            .child(
                view()
                    .test_id("open")
                    .on_press(move || open.set(true))
                    .child(text("Open")),
            )
            .child(dynamic(move || {
                open.get().then(|| {
                    nsh_base::dialog()
                        .on_close(move || open.set(false))
                        .child(input().test_id("field").auto_focus(true))
                })
            }))
    }

    /// One Escape in a dialog's focused field closes the dialog on the
    /// desktops and the web, as native dialogs do.
    #[test]
    fn escape_in_a_dialogs_field_closes_the_dialog() {
        for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
            let mut config = EngineConfig::new(crate::windowed_root::<DialogWithField>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            app.press("id:open").unwrap();
            app.wait_for("id:field").unwrap();
            let crate::screen::Pick::One(field) =
                app.screen().view(&Selector::parse("id:field").unwrap())
            else {
                panic!("one field");
            };
            assert_eq!(app.screen().focused(), Some(field), "{os:?}");
            app.press_key("escape").unwrap();
            app.wait_for_gone("id:field", Duration::from_secs(2))
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
        }
    }

    /// A page with a button before the one that opens a dialog that
    /// focuses nothing as it opens; the dialog counts its confirmations
    /// and closes on Escape.
    #[component]
    fn QuietDialogFromButton() -> impl IntoElement {
        let open = signal(false);
        let confirms = signal(0);
        let button = move |id: &'static str| {
            view()
                .test_id(id)
                .on_press(move || match id {
                    "confirm" => confirms.update(|n| *n += 1),
                    _ => open.set(id == "open"),
                })
                .child(text(id))
        };
        view()
            .flex_1()
            .child(text(move || format!("confirms {}", confirms.get())))
            .child(button("other"))
            .child(button("open"))
            .child(dynamic(move || {
                open.get().then(|| {
                    nsh_base::dialog()
                        .auto_focus(false)
                        .close_on_escape(true)
                        .on_close(move || open.set(false))
                        .child(button("confirm"))
                        .child(button("close"))
                })
            }))
    }

    #[test]
    fn a_dialog_without_auto_focus_waits_for_tab_and_gives_the_focus_back() {
        for os in [Os::MacOs, Os::Linux, Os::Web] {
            let mut config = EngineConfig::new(crate::windowed_root::<QuietDialogFromButton>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap())
            {
                crate::screen::Pick::One(id) => id,
                _ => panic!("{s} is shown"),
            };
            let opener = id(&app, "id:open");
            app.press_key("tab").unwrap();
            app.press_key("tab").unwrap();
            assert_eq!(app.screen().key_focus(), Some(opener), "{os:?}");
            app.press_key("return").unwrap();
            app.wait_for("id:close").unwrap();
            // No control of the dialog has the focus: a second Return,
            // the key the user was pressing, confirms nothing.
            let (confirm, closer) = (id(&app, "id:confirm"), id(&app, "id:close"));
            let focus = app.screen().key_focus();
            assert!(
                focus != Some(confirm) && focus != Some(closer),
                "{os:?}: {focus:?}"
            );
            app.press_key("return").unwrap();
            app.wait(Duration::from_millis(100)).unwrap();
            assert_eq!(app.screen().count("text:confirms 0"), Ok(1), "{os:?}");
            // Tab goes into the dialog and round inside it.
            app.press_key("tab").unwrap();
            assert_eq!(app.screen().key_focus(), Some(confirm), "{os:?}");
            app.press_key("tab").unwrap();
            assert_eq!(app.screen().key_focus(), Some(closer), "{os:?}");
            app.press_key("tab").unwrap();
            assert_eq!(app.screen().key_focus(), Some(confirm), "{os:?}");
            app.press_key("shift+tab").unwrap();
            assert_eq!(app.screen().key_focus(), Some(closer), "{os:?}");
            // Closed, the button that opened it has the focus again.
            app.press_key("escape").unwrap();
            app.wait_for_gone("id:close", Duration::from_secs(2))
                .unwrap();
            assert_eq!(app.screen().key_focus(), Some(opener), "{os:?}");
        }
    }

    /// A page whose button opens a dialog with a tooltip on its first
    /// control, its close button. The dialog closes on Escape itself
    /// (`by_app` false) or by the app's Escape binding (`by_app`).
    fn dialog_with_tooltip_button(by_app: bool) -> impl IntoElement {
        let open = signal(false);
        if by_app {
            on_key_with(
                "escape",
                KeyOptions {
                    when: nsh_core::keymap::When::Always,
                    ..Default::default()
                },
                move |_| open.set(false),
            );
        }
        view()
            .flex_1()
            .child(
                view()
                    .test_id("open")
                    .on_press(move || open.set(true))
                    .child(text("Open")),
            )
            .child(dynamic(move || {
                open.get().then(|| {
                    nsh_base::dialog()
                        .close_on_escape(!by_app)
                        .on_close(move || open.set(false))
                        .child(
                            view()
                                .test_id("close")
                                .on_press(move || open.set(false))
                                .tooltip(nsh_base::tooltip().child(text("Close tip")))
                                .child(text("Close")),
                        )
                })
            }))
    }

    #[component]
    fn DialogClosingOnEscape() -> impl IntoElement {
        dialog_with_tooltip_button(false)
    }

    #[component]
    fn DialogClosedByAppEscape() -> impl IntoElement {
        dialog_with_tooltip_button(true)
    }

    /// Opens the dialog from the keyboard, then one Escape closes it.
    fn escape_closes_dialog_with_tooltip(config: impl Fn() -> EngineConfig) {
        for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
            let mut config = config();
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            // Opened from the keyboard: the dialog's close button takes
            // the focus as it opens, and its tooltip stays hidden.
            app.press_key("tab").unwrap();
            app.press_key("return").unwrap();
            app.wait_for("id:close").unwrap();
            let crate::screen::Pick::One(close) =
                app.screen().view(&Selector::parse("id:close").unwrap())
            else {
                panic!("one close button");
            };
            assert_eq!(app.screen().key_focus(), Some(close), "{os:?}");
            assert!(
                app.wait_for_within("Close tip", Duration::from_millis(300))
                    .is_err(),
                "{os:?}: the tooltip shows for the focus the dialog gave"
            );
            // The first Escape closes the dialog: no tooltip takes it.
            app.press_key("escape").unwrap();
            app.wait_for_gone("id:close", Duration::from_secs(2))
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
        }
    }

    #[test]
    fn escape_closes_a_dialog_whose_first_control_has_a_tooltip() {
        escape_closes_dialog_with_tooltip(|| {
            EngineConfig::new(crate::windowed_root::<DialogClosingOnEscape>())
        });
    }

    #[test]
    fn the_apps_escape_binding_closes_a_dialog_whose_first_control_has_a_tooltip() {
        escape_closes_dialog_with_tooltip(|| {
            EngineConfig::new(crate::windowed_root::<DialogClosedByAppEscape>())
        });
    }

    /// A stack whose first page has a button with a tooltip that pushes
    /// the next page, which has a button of its own; it counts the pages,
    /// the presses of the first page's button and the buttons' blurs.
    #[component]
    fn PushFromButton() -> impl IntoElement {
        let pages = signal(vec![0_u32]);
        let nexts = signal(0_u32);
        let blurs = signal(0_u32);
        view()
            .flex_1()
            .child(text(move || {
                format!(
                    "pages {} nexts {} blurs {}",
                    pages.get().len(),
                    nexts.get(),
                    blurs.get()
                )
            }))
            .child(nsh_base::nav_stack().flex_1().child(each(
                move || pages.get(),
                |&page: &u32| page,
                move |page, _| {
                    let page = page.get_untracked();
                    let content = if page == 0 {
                        view().child(
                            view()
                                .test_id("next")
                                .on_press(move || {
                                    nexts.update(|n| *n += 1);
                                    pages.update(|p| p.push(1));
                                })
                                .on_blur(move || blurs.update(|n| *n += 1))
                                .tooltip(nsh_base::tooltip().child(text("Opens the next page")))
                                .child(text("Next")),
                        )
                    } else {
                        view().child(text("Second page")).child(
                            view()
                                .test_id("done")
                                .on_press(|| {})
                                .on_blur(move || blurs.update(|n| *n += 1))
                                .child(text("Done")),
                        )
                    };
                    nsh_base::nav_page()
                        .on_dismiss(move |_: &()| pages.update(|p| p.retain(|p| *p < page)))
                        .child(content)
                },
            )))
    }

    #[test]
    fn a_pushed_page_takes_the_keyboard_focus_off_the_page_it_covers() {
        for os in [Os::MacOs, Os::Linux, Os::Web] {
            let mut config = EngineConfig::new(crate::windowed_root::<PushFromButton>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            // Tab to the button: its tooltip shows for the keyboard's focus
            // (not on macOS, whose tooltips follow only the pointer).
            app.press_key("tab").unwrap();
            if os != Os::MacOs {
                app.wait_for("Opens the next page")
                    .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            }
            app.press_key("return").unwrap();
            app.wait_for("Second page").unwrap();
            // The covered page's button lost the focus, as the platforms
            // hand it to the window before they hide the page: it heard
            // its blur and its tooltip went.
            assert_eq!(app.screen().key_focus(), None, "{os:?}");
            app.wait_for("pages 2 nexts 1 blurs 1")
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            app.wait_for_gone("Opens the next page", Duration::from_secs(2))
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            // Return presses nothing on the page nobody sees.
            app.press_key("return").unwrap();
            app.wait_for("pages 2 nexts 1 blurs 1").unwrap();
            // The first Escape goes back: no tooltip is left to take it.
            app.press_key("escape").unwrap();
            app.wait_for_gone("Second page", Duration::from_secs(2))
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            app.wait_for("pages 1 nexts 1 blurs 1").unwrap();
        }
    }

    #[test]
    fn a_back_takes_the_keyboard_focus_off_the_page_it_pops() {
        for os in [Os::MacOs, Os::Linux, Os::Web] {
            let mut config = EngineConfig::new(crate::windowed_root::<PushFromButton>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            app.press_key("tab").unwrap();
            app.press_key("return").unwrap();
            app.wait_for("Second page").unwrap();
            app.press_key("tab").unwrap();
            let crate::screen::Pick::One(done) =
                app.screen().view(&Selector::parse("id:done").unwrap())
            else {
                panic!("one done button");
            };
            assert_eq!(app.screen().key_focus(), Some(done), "{os:?}");
            // Escape pops the page natively: the focus leaves it first,
            // and its button hears that, as before the platforms take
            // the page away.
            app.press_key("escape").unwrap();
            app.wait_for_gone("Second page", Duration::from_secs(2))
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            assert_eq!(app.screen().key_focus(), None, "{os:?}");
            app.wait_for("pages 1 nexts 1 blurs 2")
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
        }
    }

    /// A page with a button that opens a dialog, which has a button that
    /// moves the focus back to the page's button (the app's `focus()`)
    /// while the dialog stays, and a binding of Return that confirms.
    #[component]
    fn FocusUnderDialog() -> impl IntoElement {
        let open = signal(false);
        let opens = signal(0_u32);
        let confirms = signal(0_u32);
        let opener = element_ref();
        on_key_with(
            "enter",
            KeyOptions {
                when: When::NotEditing,
                ..Default::default()
            },
            move |_| {
                if open.get_untracked() {
                    confirms.update(|n| *n += 1);
                }
            },
        );
        view()
            .flex_1()
            .child(text(move || {
                format!("opens {} confirms {}", opens.get(), confirms.get())
            }))
            .child(
                view()
                    .test_id("open")
                    .element_ref(&opener)
                    .on_press(move || {
                        opens.update(|n| *n += 1);
                        open.set(true);
                    })
                    .child(text("Open")),
            )
            .child(dynamic(move || {
                open.get().then(|| {
                    nsh_base::dialog().child(
                        view()
                            .test_id("refocus")
                            .on_press(move || opener.focus())
                            .child(text("Refocus")),
                    )
                })
            }))
    }

    #[test]
    fn return_presses_no_control_outside_the_newest_dialog() {
        for os in [Os::MacOs, Os::Linux, Os::Web] {
            let mut config = EngineConfig::new(crate::windowed_root::<FocusUnderDialog>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            app.press("id:open").unwrap();
            app.wait_for("id:refocus").unwrap();
            // The app gives the focus to the button under the dialog.
            app.press("id:refocus").unwrap();
            let crate::screen::Pick::One(opener) =
                app.screen().view(&Selector::parse("id:open").unwrap())
            else {
                panic!("one open button");
            };
            assert_eq!(app.screen().key_focus(), Some(opener), "{os:?}");
            // Return leaves that button alone and goes to the bindings, as
            // the platforms press only a control in the newest dialog.
            app.press_key("return").unwrap();
            app.wait_for("opens 1 confirms 1")
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            app.press_key("space").unwrap();
            app.wait_for("opens 1 confirms 1").unwrap();
        }
    }

    #[test]
    fn tab_stops_at_a_focusable_view_that_takes_no_presses() {
        let mut config = EngineConfig::new(crate::windowed_root::<FocusStops>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            crate::screen::Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (card, chart, button) = (
            id(&app, "id:card"),
            id(&app, "id:chart"),
            id(&app, "id:button"),
        );
        assert_eq!(app.screen().tab_stops(), [card, chart, button]);
        // In tree order: the card, then the chart inside it.
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(card));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(chart));
        app.wait_for("Opens 0 presses 0 steps 0 focused true")
            .unwrap();
        // Return presses nothing there; its keys reach it through the
        // keymap while it has the focus.
        app.press_key("enter").unwrap();
        app.press_key("right").unwrap();
        app.wait_for("Opens 0 presses 0 steps 1 focused true")
            .unwrap();
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(button));
        app.wait_for("Opens 0 presses 0 steps 1 focused false")
            .unwrap();
        app.press_key("right").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("Opens 0 presses 1 steps 1 focused false")
            .unwrap();
        app.press_key("shift+tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(chart));
        app.wait_for("Opens 0 presses 1 steps 1 focused true")
            .unwrap();
        // A press on the chart is the card's: being focusable takes none.
        app.press("id:chart").unwrap();
        app.wait_for("Opens 1 presses 1 steps 1 focused false")
            .unwrap();
    }

    /// A dialog whose Return allows (a global binding, outside text
    /// fields), Mod+Return too, with an input and two buttons.
    #[component]
    fn ReturnAllows() -> impl IntoElement {
        let allows = signal(0_u32);
        let denies = signal(0_u32);
        let cancels = signal(0_u32);
        let sends = signal(0_u32);
        on_key_with(
            "enter",
            KeyOptions {
                when: nsh_core::keymap::When::NotEditing,
                ..Default::default()
            },
            move |_| allows.update(|a| *a += 1),
        );
        on_key("mod+enter", move |_| sends.update(|s| *s += 1));
        view()
            .flex_1()
            .child(input().test_id("note"))
            .child(
                view()
                    .test_id("deny")
                    .on_press(move || denies.update(|d| *d += 1))
                    .child(text("Deny")),
            )
            .child(
                view()
                    .test_id("cancel")
                    .on_press(move || cancels.update(|c| *c += 1))
                    .child(text("Cancel")),
            )
            .child(text(move || {
                format!(
                    "Allows {} denies {} cancels {} sends {}",
                    allows.get(),
                    denies.get(),
                    cancels.get(),
                    sends.get()
                )
            }))
    }

    #[test]
    fn return_and_space_press_the_focused_control_before_the_shortcuts() {
        for os in [Os::MacOs, Os::Web, Os::Linux] {
            let mut config = EngineConfig::new(crate::windowed_root::<ReturnAllows>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            // The focus on no control: Return is the dialog's.
            app.press_key("enter").unwrap();
            app.wait_for("Allows 1 denies 0 cancels 0 sends 0").unwrap();
            // Tab to Deny, then Cancel: Return and Space press the control
            // the focus is on, not the binding.
            app.press_key("tab").unwrap();
            app.press_key("tab").unwrap();
            app.press_key("enter").unwrap();
            app.wait_for("Allows 1 denies 1 cancels 0 sends 0")
                .unwrap_or_else(|e| panic!("{os:?}: {e}"));
            app.press_key("space").unwrap();
            app.wait_for("Allows 1 denies 2 cancels 0 sends 0").unwrap();
            app.press_key("tab").unwrap();
            app.press_key("enter").unwrap();
            app.wait_for("Allows 1 denies 2 cancels 1 sends 0").unwrap();
            // With Mod held the binding of that keystroke fires.
            app.press_key("mod+enter").unwrap();
            app.wait_for("Allows 1 denies 2 cancels 1 sends 1").unwrap();
            // In the text field Return is the field's: no binding (it fires
            // outside text fields), no control.
            app.type_text("id:note", "Hi").unwrap();
            app.press_key("enter").unwrap();
            app.wait_for("Allows 1 denies 2 cancels 1 sends 1").unwrap();
            app.press_key("mod+enter").unwrap();
            app.wait_for("Allows 1 denies 2 cancels 1 sends 2").unwrap();
        }
    }

    #[test]
    fn tab_stops_at_fields_and_controls_on_windows() {
        let mut config = EngineConfig::new(crate::windowed_root::<ReturnAllows>());
        config.environment.os = Os::Windows;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            crate::screen::Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (note, deny, cancel) = (
            id(&app, "id:note"),
            id(&app, "id:deny"),
            id(&app, "id:cancel"),
        );
        // The field, then the views that take presses, in tree order, as
        // the Windows backend's traversal (`keyboard::is_stop`) runs it.
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().focused(), Some(note));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().focused(), None);
        assert_eq!(app.screen().key_focus(), Some(deny));
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(cancel));
        app.press_key("shift+tab").unwrap();
        assert_eq!(app.screen().key_focus(), Some(deny));
        // Around from the last stop to the field.
        app.press_key("tab").unwrap();
        app.press_key("tab").unwrap();
        assert_eq!(app.screen().focused(), Some(note));
        assert_eq!(app.screen().key_focus(), None);
    }

    /// A list of 200 rows of its own, each a button showing its row.
    #[component]
    fn LongList() -> impl IntoElement {
        list(200, |at| {
            view()
                .h(px(40.0))
                .on_press(|| {})
                .child(text(move || format!("Row {}", at.index())))
        })
        .test_id("list")
        .estimated_item_size(px(40.0))
        .flex_1()
    }

    /// Scrolled back and forth, a list's cells are recycled out of the order
    /// they were made in: what reads the screen, Tab and `nth=` still find
    /// its rows in the order they show.
    #[test]
    fn a_lists_recycled_rows_are_found_in_screen_order() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<LongList>())).unwrap();
        app.first_render().unwrap();
        for distance in [
            300.0, 500.0, -200.0, 900.0, -700.0, 1300.0, -400.0, 250.0, -1100.0, 800.0,
        ] {
            app.scroll("id:list", px(distance)).unwrap();
        }
        let rows: Vec<u32> = app
            .screen()
            .texts()
            .iter()
            .filter_map(|t| t.strip_prefix("Row ")?.parse().ok())
            .collect();
        assert!(rows.len() > 10, "{rows:?}");
        assert!(rows.windows(2).all(|w| w[1] == w[0] + 1), "{rows:?}");
        // Tab's stops are the rows' buttons, in the same order.
        assert_eq!(app.screen().tab_stops().len(), rows.len());
    }

    /// A page: a header and a list of 200 rows in the page's viewport.
    #[component]
    fn LongPage() -> impl IntoElement {
        scroll()
            .test_id("page")
            .flex_1()
            .child(text("Header").h(px(120.0)))
            .child(
                list(200, |at| {
                    view()
                        .h(px(40.0))
                        .on_press(|| {})
                        .child(text(move || format!("Row {}", at.index())))
                })
                .viewport(nsh_core::ListViewport::Parent)
                .estimated_item_size(px(40.0)),
            )
    }

    /// The same for a list in its parent's viewport: a plain view in the
    /// page, its cells read in screen order all the same.
    #[test]
    fn a_page_lists_recycled_rows_are_found_in_screen_order() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<LongPage>())).unwrap();
        app.first_render().unwrap();
        for distance in [
            300.0, 500.0, -200.0, 900.0, -700.0, 1300.0, -400.0, 250.0, -1100.0, 800.0,
        ] {
            app.scroll("id:page", px(distance)).unwrap();
        }
        let rows: Vec<u32> = app
            .screen()
            .texts()
            .iter()
            .filter_map(|t| t.strip_prefix("Row ")?.parse().ok())
            .collect();
        assert!(rows.len() > 10, "{rows:?}");
        assert!(rows.windows(2).all(|w| w[1] == w[0] + 1), "{rows:?}");
        assert_eq!(app.screen().tab_stops().len(), rows.len());
    }

    /// A short list of 30 rows of its own, four on screen, each a button
    /// that says when it has the focus, and a button after it.
    #[component]
    fn TabbedList() -> impl IntoElement {
        let focused = signal(String::from("none"));
        view()
            .flex_1()
            .child(
                list(30, move |at| {
                    view()
                        .h(px(40.0))
                        .on_press(|| {})
                        .on_focus(move || focused.set(format!("row {}", at.index())))
                        .child(text(move || format!("Row {}", at.index())))
                })
                .test_id("list")
                .estimated_item_size(px(40.0))
                .h(px(160.0)),
            )
            .child(
                view()
                    .test_id("after")
                    .h(px(40.0))
                    .on_press(|| {})
                    .on_focus(move || focused.set("after".into()))
                    .child(text("After")),
            )
            .child(text(move || format!("Focused {}.", focused.get())))
    }

    /// Tab walks a list's rows one by one, those not rendered yet too, the
    /// list scrolling each into view, and leaves it after its last row;
    /// Shift+Tab walks them back.
    #[test]
    fn tab_walks_every_row_of_a_list() {
        let mut config = EngineConfig::new(crate::windowed_root::<TabbedList>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            crate::screen::Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let list = id(&app, "id:list");
        let shows = |app: &Headless| {
            let view = app.screen().key_focus().expect("a focus");
            let (Some(row), Some(list)) = (
                app.screen().bounds_in_root(view),
                app.screen().bounds_in_root(list),
            ) else {
                return false;
            };
            row.origin.y >= list.origin.y
                && row.origin.y + row.size.height <= list.origin.y + list.size.height
        };
        let rows = (0..30).map(|i| format!("row {i}"));
        for row in rows.clone() {
            app.press_key("tab").unwrap();
            app.wait_for(&format!("Focused {row}.")).unwrap();
            assert!(shows(&app), "{row} is scrolled into view");
        }
        app.press_key("tab").unwrap();
        app.wait_for("Focused after.").unwrap();
        for row in rows.rev() {
            app.press_key("shift+tab").unwrap();
            app.wait_for(&format!("Focused {row}.")).unwrap();
            assert!(shows(&app), "{row} is scrolled into view");
        }
        // Scrolled far from the focus, Tab goes on from it, to the row
        // after it, not to the rows on screen.
        app.scroll("id:list", px(900.0)).unwrap();
        assert!(!shows(&app));
        app.press_key("tab").unwrap();
        app.wait_for("Focused row 1.").unwrap();
        assert!(shows(&app), "row 1 is scrolled into view");
    }

    /// A card's height once its content is loaded: never the list's
    /// estimate, cards before the 50th growing by `grown` once "Grow" is
    /// pressed. Before, a placeholder of 30 points.
    fn card_height(i: usize, loaded: bool, grown: f32) -> f32 {
        if !loaded {
            return 30.0;
        }
        60.0 + (i % 4) as f32 * 50.0 + if i < 50 { grown } else { 0.0 }
    }

    /// 200 cards estimated at 40 points, placeholders until "Load" is
    /// pressed, in a list of its own or in a page's viewport (below a
    /// header); "Go" scrolls the list to card 50, "Grow" makes the cards
    /// before it taller.
    fn cards(viewport: nsh_core::ListViewport, alignment: nsh_core::ListAlignment) -> AnyElement {
        let list = element_ref();
        let loaded = signal(false);
        let grown = signal(0.0f32);
        let cards = nsh_core::element::list(200, move |at| {
            view()
                .h(move || Length::from(px(card_height(at.index(), loaded.get(), grown.get()))))
                .child(text(move || format!("Card {}", at.index())))
        })
        .element_ref(&list)
        .estimated_item_size(px(40.0))
        .viewport(viewport)
        .alignment(alignment);
        let controls =
            view()
                .flex_row()
                .child(text("Go").on_press(move |_: &()| {
                    list.scroll_to_index(50, percentage(0.0), px(0.0), false)
                }))
                .child(text("Load").on_press(move |_: &()| loaded.set(true)))
                .child(text("Grow").on_press(move |_: &()| grown.set(40.0)));
        match viewport {
            nsh_core::ListViewport::Own => view()
                .flex_1()
                .child(controls)
                .child(cards.test_id("viewport").flex_1())
                .into_element(),
            _ => view()
                .flex_1()
                .child(controls)
                .child(
                    scroll()
                        .test_id("viewport")
                        .flex_1()
                        .child(text("Header").h(px(120.0)))
                        .child(cards),
                )
                .into_element(),
        }
    }

    #[component]
    fn OwnCards() -> impl IntoElement {
        cards(nsh_core::ListViewport::Own, nsh_core::ListAlignment::Top)
    }

    #[component]
    fn PageCards() -> impl IntoElement {
        cards(nsh_core::ListViewport::Parent, nsh_core::ListAlignment::Top)
    }

    #[component]
    fn BottomCards() -> impl IntoElement {
        cards(nsh_core::ListViewport::Own, nsh_core::ListAlignment::Bottom)
    }

    /// The distance from the top of the viewport to the top of `label`'s
    /// text, `None` while it is not shown.
    fn from_top(app: &Headless, label: &str) -> Option<f32> {
        let pick = |s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            crate::screen::Pick::One(id) => app.screen().bounds_in_root(id),
            _ => None,
        };
        let viewport = pick("id:viewport")?;
        let card = pick(label)?;
        Some(card.origin.y.0 - viewport.origin.y.0)
    }

    /// Scrolled to a card, a list keeps it at the top of its viewport as
    /// the cards above it are measured at heights other than the estimate,
    /// as their content loads after the scroll (all the cards around the
    /// viewport changing in one layout) and as they grow later: the rows
    /// above the viewport anchor the visible ones, whether the list scrolls
    /// itself or its page does.
    #[test]
    fn rows_measured_above_the_viewport_keep_the_visible_row_in_place() {
        let at_top = |app: &Headless, by: f32, what: &str| {
            let at = from_top(app, "Card 50");
            assert!(
                at.is_some_and(|y| (y + by).abs() < 1.0),
                "{what}: card 50 at {at:?}"
            );
        };
        for (name, root) in [
            ("own", Root::of::<OwnCards> as fn() -> Root),
            ("page", Root::of::<PageCards>),
        ] {
            // Measured from the estimate.
            let mut app = Headless::start(EngineConfig::new(root())).unwrap();
            app.first_render().unwrap();
            app.press("Load").unwrap();
            app.press("Go").unwrap();
            app.wait(Duration::from_millis(500)).unwrap();
            at_top(&app, 0.0, &format!("{name}, measured"));

            // Placeholders, then content.
            let mut app = Headless::start(EngineConfig::new(root())).unwrap();
            app.first_render().unwrap();
            app.press("Go").unwrap();
            app.wait(Duration::from_millis(500)).unwrap();
            at_top(&app, 0.0, &format!("{name}, placeholders"));
            // Scrolled a little, the scroll command's target is let go.
            app.scroll("id:viewport", px(10.0)).unwrap();
            app.wait(Duration::from_millis(200)).unwrap();
            at_top(&app, 10.0, &format!("{name}, scrolled"));
            app.press("Load").unwrap();
            app.wait(Duration::from_millis(500)).unwrap();
            at_top(&app, 10.0, &format!("{name}, loaded"));
            // The cards above it grow: it stays where it is.
            app.press("Grow").unwrap();
            app.wait(Duration::from_millis(500)).unwrap();
            at_top(&app, 10.0, &format!("{name}, grown"));
        }
    }

    /// 100 rows of 46 points estimated at 50; "Insert" adds one right
    /// after item 20.
    #[component]
    fn InsertedRows() -> impl IntoElement {
        let rows = signal((0..100u32).collect::<Vec<_>>());
        let list = list(
            move || rows.with(Vec::len),
            move |at| {
                view().h(px(46.0)).child(text(move || {
                    let id = rows.with(|r| r.get(at.index()).copied().unwrap_or_default());
                    format!("Item {id}")
                }))
            },
        )
        .keys(move || rows.get())
        .estimated_item_size(px(50.0));
        view()
            .flex_1()
            .child(text("Insert").on_press(move |_: &()| rows.update(|r| r.insert(21, 1000))))
            .child(list.test_id("viewport").flex_1())
    }

    /// A row inserted right after a row the viewport's start cuts through
    /// moves that row up, out of view, instead of the rows being read; it
    /// is cut in turn, at its estimate, and once it is measured at another
    /// height the rows being read still stay in place.
    #[test]
    fn a_row_inserted_after_a_cut_top_row_keeps_the_rows_below_once_measured() {
        let mut app = Headless::start(EngineConfig::new(Root::of::<InsertedRows>())).unwrap();
        app.first_render().unwrap();
        // Item 20 at the top, showing its last 22 points.
        app.scroll("id:viewport", px(20.0 * 46.0 + 24.0)).unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        let before = from_top(&app, "Item 21").unwrap();
        assert!((1.0..46.0).contains(&before), "item 21 at {before}");
        app.press("Insert").unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        let after = from_top(&app, "Item 21");
        assert!(
            after.is_some_and(|y| (y - before).abs() < 0.5),
            "item 21 from {before} to {after:?}"
        );
    }

    /// A bottom-aligned list rests at its end while the cards above the
    /// viewport are measured and their content loads: it anchors to its
    /// end, not to its first visible row.
    #[test]
    fn a_bottom_aligned_list_stays_at_its_end_as_rows_above_are_measured() {
        let mut app =
            Headless::start(EngineConfig::new(crate::windowed_root::<BottomCards>())).unwrap();
        app.first_render().unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        // How far above the viewport's end card 199's text starts: at the
        // top of its card.
        let from_end = |app: &Headless| {
            let pick = |s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
                crate::screen::Pick::One(id) => app.screen().bounds_in_root(id),
                _ => None,
            };
            let viewport = pick("id:viewport")?;
            let card = pick("Card 199")?;
            Some(viewport.origin.y.0 + viewport.size.height.0 - card.origin.y.0)
        };
        let at = from_end(&app);
        assert!(
            at.is_some_and(|d| (d - 30.0).abs() < 1.0),
            "placeholder {at:?} above the end"
        );
        app.press("Load").unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        // 210 points tall loaded.
        let at = from_end(&app);
        assert!(
            at.is_some_and(|d| (d - 210.0).abs() < 1.0),
            "card 199 {at:?} above the end"
        );
    }

    #[cfg(feature = "js")]
    #[test]
    fn a_step_fails_when_the_app_throws() {
        let app = nsh_engine::Bundle::source("throw new Error('boom')".into());
        let mut app = Headless::start(EngineConfig::new(app)).unwrap();
        let error = app.first_render().unwrap_err();
        assert!(error.starts_with("the app threw: Error: boom"), "{error}");
    }

    #[cfg(feature = "js")]
    #[test]
    fn process_exit_ends_a_timed_headless_wait() {
        use nsh_core::platform::Os;

        let bundle = nsh_engine::Bundle::source(
            "import process from 'process'; setTimeout(() => process.exit(0), 10);".into(),
        )
        .with_capabilities_json(Some(r#"{"process":{"exit":true}}"#))
        .unwrap();
        let mut config = EngineConfig::new(bundle);
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        let started = Instant::now();
        app.wait(Duration::from_secs(5)).unwrap();
        assert!(app.screen().sent(&Command::ExitApp));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// Saves to the path the user chooses and shows it in the file manager.
    #[component]
    fn SaveAs() -> impl IntoElement {
        let saved = signal(String::from("none"));
        view()
            .child(text(move || format!("Saved {}", saved.get())))
            .child(text("Save").on_press(move |_: &()| {
                let path = file_dialog().file_name("Untitled.md").save_file();
                spawn(async move {
                    let path = match path.await {
                        Ok(Some(path)) => path,
                        Ok(None) => return saved.set("cancelled".into()),
                        Err(_) => return saved.set("unavailable".into()),
                    };
                    let shown = reveal_path(path.clone()).await.is_ok();
                    saved.set(format!("{} {shown}", path.display()));
                });
            }))
    }

    #[test]
    fn the_save_dialog_answers_with_the_path_the_test_chose() {
        use nsh_core::file_dialog::FileRequest;
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<SaveAs>())).unwrap();
        app.first_render().unwrap();
        // No file dialogs on this platform: unavailable at once.
        app.press("Save").unwrap();
        app.wait_for("Saved unavailable").unwrap();
        assert!(app.screen().file_requests().is_empty());
        app.on_save_dialog(None).unwrap();
        app.press("Save").unwrap();
        app.wait_for("Saved cancelled").unwrap();
        // Absolute on every OS the tests run on: reveal refuses the rest.
        let docs = if cfg!(windows) {
            "C:\\docs\\a.md"
        } else {
            "/docs/a.md"
        };
        app.on_save_dialog(Some(docs.into())).unwrap();
        app.press("Save").unwrap();
        app.wait_for(&format!("Saved {docs} true")).unwrap();
        let requests = app.screen().file_requests();
        assert_eq!(requests.len(), 3);
        assert!(matches!(
            &requests[1],
            FileRequest::SaveDialog(save) if save.file_name.as_deref() == Some("Untitled.md")
        ));
        assert_eq!(requests[2], FileRequest::RevealPath(docs.into()));
    }

    /// A clipping box with padding that holds a label, a box wider than it,
    /// a hidden box and a horizontal scroll view.
    #[component]
    fn Laid() -> impl IntoElement {
        view()
            .test_id("outer")
            .w(px(200.0))
            .h(px(100.0))
            .p(px(10.0))
            .overflow_hidden()
            .child(text("Label").test_id("label"))
            .child(view().test_id("wide").w(px(300.0)).h(px(20.0)))
            .child(view().test_id("ghost").w(px(10.0)).h(px(10.0)).invisible())
            .child(
                scroll()
                    .test_id("strip")
                    .horizontal()
                    .w(px(100.0))
                    .h(px(30.0))
                    .child(view().test_id("long").w(px(400.0)).h(px(30.0))),
            )
    }

    fn node<'a>(nodes: &'a [crate::LayoutNode], test_id: &str) -> &'a crate::LayoutNode {
        nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(test_id))
            .unwrap_or_else(|| panic!("no {test_id} in {nodes:?}"))
    }

    #[test]
    fn layout_nodes_give_each_views_box_parent_clip_and_text_box() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Laid>())).unwrap();
        app.first_render().unwrap();
        let nodes = app.screen().layout_nodes();

        // Tree order, the root left out, and every parent is in the list.
        let ids: Vec<_> = nodes.iter().map(|n| n.id).collect();
        let outer = node(&nodes, "outer");
        assert_eq!(outer.parent, ROOT_ID);
        assert_eq!(outer.kind, nsh_core::ViewKind::View);
        assert_eq!(ids[0], outer.id);
        for n in nodes.iter().filter(|n| n.id != outer.id) {
            assert!(ids.contains(&n.parent), "{n:?}");
        }

        // Boxes are in the root's points; padding moves the children.
        assert_eq!(outer.bounds.size, Size::new(px(200.0), px(100.0)));
        assert!(outer.clips);
        assert!(outer.scroll.is_none() && outer.text.is_none() && !outer.hidden);
        let wide = node(&nodes, "wide");
        assert_eq!(wide.parent, outer.id);
        assert_eq!(wide.bounds.origin.x, outer.bounds.origin.x + px(10.0));
        // It is wider than the box that clips it: the audit's evidence.
        assert!(wide.bounds.right() > outer.bounds.right());

        // A hidden view keeps its box; a scroll view says which way it
        // scrolls and how large its content is.
        assert!(node(&nodes, "ghost").hidden);
        let strip = node(&nodes, "strip");
        let scrolling = strip.scroll.as_ref().unwrap();
        assert!(scrolling.horizontal);
        assert_eq!(scrolling.content_size.map(|s| s.width), Some(px(400.0)));
        assert_eq!(node(&nodes, "long").parent, strip.id);

        // A text keeps its attributed text and the box it was laid out in,
        // in the root's points as its own box.
        let label = node(&nodes, "label");
        let text = label.text.as_ref().unwrap();
        assert_eq!(text.text.text, "Label");
        assert!(text.content.size.width.0 > 0.0);
        assert!(text.content.origin.x >= label.bounds.origin.x);
        assert!(text.content.right() <= label.bounds.right());
    }

    #[test]
    fn layout_nodes_follow_scroll_offsets() {
        let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<Rows>())).unwrap();
        app.first_render().unwrap();
        let row = |app: &Headless| {
            let nodes = app.screen().layout_nodes();
            let text = nodes
                .iter()
                .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == "Row 3"))
                .unwrap()
                .clone();
            // The row's box is the text's parent.
            let parent = nodes.iter().find(|n| n.id == text.parent).unwrap();
            parent.bounds.origin.y
        };
        let before = row(&app);
        app.scroll("Row 3", px(100.0)).unwrap();
        app.wait_for("At 100").unwrap();
        assert_eq!(row(&app), before - px(100.0));
    }

    /// Counts the texts it prepares, so a test sees which engine laid out.
    #[derive(Clone, Default)]
    struct Counting(Arc<std::sync::atomic::AtomicUsize>);

    impl TextEngine for Counting {
        type Prepared = <ApproxTextEngine as TextEngine>::Prepared;

        fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
            self.0.fetch_add(1, Ordering::Relaxed);
            ApproxTextEngine.prepare(text)
        }

        fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
            ApproxTextEngine.measure(prepared, max_width)
        }

        fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> nsh_core::TextLayout {
            ApproxTextEngine.layout(prepared, size)
        }
    }

    #[test]
    fn start_with_text_engine_lays_text_out_with_the_given_engine() {
        let counting = Counting::default();
        let seen = counting.0.clone();
        let mut app = Headless::start_with_text_engine(
            EngineConfig::new(crate::windowed_root::<Laid>()),
            move || counting,
        )
        .unwrap();
        app.first_render().unwrap();
        assert!(seen.load(Ordering::Relaxed) > 0);
        assert!(app.shows("Label"));
    }

    // Escape bound in the main window and in a window of the app's own.
    #[component]
    fn WindowKeys() -> impl IntoElement {
        let main = signal(0);
        let settings = signal(0);
        on_key("escape", move |_| main.update(|n| *n += 1));
        view()
            .child(
                text(move || format!("keys {} {}", main.get(), settings.get()))
                    .test_id("in-main")
                    .on_press(|_: &()| {}),
            )
            .child(
                nsh_core::element::desktop::window()
                    .id("settings")
                    .default_size(size(px(300.0), px(100.0)))
                    .content(move || {
                        on_key("escape", move |_| settings.update(|n| *n += 1));
                        view()
                            .test_id("in-settings")
                            .on_press(|_: &()| {})
                            .w(px(100.0))
                            .h(px(40.0))
                    }),
            )
    }

    #[test]
    fn a_key_fires_the_bindings_of_the_focused_window() {
        let mut config = EngineConfig::new(crate::windowed_root::<WindowKeys>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.wait_for("keys 0 0").unwrap();
        // Settings opened focused: its binding takes the key, main's not.
        app.press_key("escape").unwrap();
        app.wait_for("keys 0 1").unwrap();
        // A press in the main window focuses it, and then its binding.
        app.press("id:in-main").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("keys 1 1").unwrap();
        app.press("id:in-settings").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("keys 1 2").unwrap();
    }

    /// A layout chosen by the window's width, and the color scheme.
    #[component]
    fn ByWidth() -> impl IntoElement {
        text(move || {
            let width = nsh_core::element::window().width.0;
            let layout = if width < 600.0 { "narrow" } else { "wide" };
            let scheme = if nsh_core::element::dark() {
                "dark"
            } else {
                "light"
            };
            format!("{layout} {width} {scheme}")
        })
    }

    fn open_by_width(os: nsh_core::platform::Os) -> Headless {
        let mut config = EngineConfig::new(crate::windowed_root::<ByWidth>());
        config.environment.os = os;
        config.viewport = Size::new(px(800.0), px(600.0));
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app
    }

    #[test]
    fn a_changed_environment_keeps_the_window_size() {
        for os in [nsh_core::platform::Os::Ios, nsh_core::platform::Os::MacOs] {
            let mut app = open_by_width(os);
            app.wait_for("wide 800 light").unwrap();
            // A step that changes only the color scheme keeps the window.
            app.set_environment("setColorScheme(dark)", |env| {
                env.color_scheme = nsh_core::platform::ColorScheme::Dark;
            })
            .unwrap();
            app.wait_for("wide 800 dark").unwrap();
            // A resized window, then another change of the environment.
            app.set_viewport(Size::new(px(390.0), px(844.0))).unwrap();
            app.wait_for("narrow 390 dark").unwrap();
            app.set_environment("setColorScheme(light)", |env| {
                env.color_scheme = nsh_core::platform::ColorScheme::Light;
            })
            .unwrap();
            app.wait_for("narrow 390 light").unwrap();
        }
    }

    /// A desktop app whose main window says its own size, as apps do
    /// (`<Window id="main" defaultSize>`).
    #[component]
    fn SizedWindow() -> impl IntoElement {
        nsh_core::element::desktop::window()
            .id("main")
            .default_size(Size::new(px(1280.0), px(820.0)))
            .content(|| {
                view().flex_1().test_id("root").child(text(|| {
                    let size = nsh_core::element::window();
                    format!("window {}x{}", size.width.0, size.height.0)
                }))
            })
    }

    /// Waits for view `selector` to be laid out at `want`, and fails with
    /// the size it has.
    fn laid_out_at(app: &mut Headless, selector: &str, want: Size<Points>) {
        let size =
            |s: &crate::screen::Screen| s.layout(selector).ok().flatten().map(|l| l.bounds.size);
        let waited = app.wait_until(selector, Duration::from_secs(2), |s| size(s) == Some(want));
        assert!(
            waited.is_ok(),
            "{selector} is {:?}, not {want:?}",
            size(app.screen())
        );
    }

    #[test]
    fn a_desktop_window_opens_at_the_size_the_test_gave() {
        let start = |sized: bool| {
            let mut config = EngineConfig::new(Root::of::<SizedWindow>());
            config.environment.os = Os::MacOs;
            config.viewport = Size::new(px(1440.0), px(1200.0));
            let mut app = if sized {
                Headless::start_sized(config, None).unwrap()
            } else {
                Headless::start(config).unwrap()
            };
            app.first_render().unwrap();
            app
        };
        // No size given: the window's own default size.
        let mut app = start(false);
        laid_out_at(&mut app, "id:root", Size::new(px(1280.0), px(820.0)));
        // `windowSize()` is that window's, not the hidden host's.
        reports_window(&mut app, "window 1280x820");

        // A size given: the window is that size, as laid out and as the
        // platform reports it.
        let mut app = start(true);
        let viewport = Size::new(px(1440.0), px(1200.0));
        laid_out_at(&mut app, "id:root", viewport);
        reports_window(&mut app, "window 1440x1200");
        let state = app.window_state("main").unwrap().unwrap();
        assert_eq!(state.content_bounds.size, viewport);

        // `setViewport` resizes it as before.
        let short = Size::new(px(1440.0), px(700.0));
        app.set_viewport(short).unwrap();
        laid_out_at(&mut app, "id:root", short);
        reports_window(&mut app, "window 1440x700");
    }

    /// Waits for the app to show `want` (its `windowSize()`), and fails with
    /// what it shows.
    fn reports_window(app: &mut Headless, want: &str) {
        let selector = format!("text:{want}");
        let waited = app.wait_until(&selector, Duration::from_secs(2), |s| {
            s.layout(&selector).ok().flatten().is_some()
        });
        assert!(waited.is_ok(), "the app does not show {want:?}");
    }

    /// `root` on a Linux desktop.
    fn start_linux(root: Root) -> Headless {
        start_as(root, Os::Linux, Idiom::Desktop)
    }

    /// `root` on `os`, in a window or on a screen of `idiom`.
    fn start_as(root: Root, os: Os, idiom: Idiom) -> Headless {
        let mut config = EngineConfig::new(root);
        config.environment.os = os;
        config.environment.idiom = idiom;
        Headless::start(config).unwrap()
    }

    /// `event`'s key as a test names it (`"a"`, `"Enter"`, `"Space"`); a
    /// space is `"Space"` here, not the `" "` a payload calls it.
    fn key_name(event: &KeyEvent) -> String {
        match event.key.as_ref() {
            " " => "Space".to_owned(),
            name => name.to_owned(),
        }
    }

    /// Two focusable pads, each focused through its ref; what each heard.
    #[component]
    fn FocusPads() -> impl IntoElement {
        let first = element_ref();
        let second = element_ref();
        let first_focus = signal(0_u32);
        let second_focus = signal(0_u32);
        let key = signal(String::from("none"));
        view()
            .flex_1()
            .child(text(move || format!("first {}", first_focus.get())))
            .child(text(move || format!("second {}", second_focus.get())))
            .child(text(move || format!("key {}", key.get())))
            .child(
                view()
                    .test_id("first")
                    .h(px(40.0))
                    .focusable(true)
                    .element_ref(&first)
                    .on_press(move |_: &()| {})
                    .on_focus(move |_: &()| first_focus.update(|n| *n += 1))
                    .on_key_down(move |e: &KeyEvent| {
                        key.set(format!("first {}", e.key.as_ref()));
                    }),
            )
            .child(
                view()
                    .test_id("second")
                    .h(px(40.0))
                    .focusable(true)
                    .element_ref(&second)
                    .on_focus(move |_: &()| second_focus.update(|n| *n += 1))
                    .on_key_down(move |e: &KeyEvent| {
                        key.set(format!("second {}", e.key.as_ref()));
                    }),
            )
            .child(
                view()
                    .test_id("focus-first")
                    .on_press(move |_: &()| first.focus())
                    .child(text("Focus first")),
            )
            .child(
                view()
                    .test_id("take")
                    .on_press(move |_: &()| second.focus())
                    .child(text("Take")),
            )
    }

    #[test]
    fn a_ref_focuses_a_focusable_view_and_its_keys_reach_it() {
        let mut app = start_linux(crate::windowed_root::<FocusPads>());
        app.first_render().unwrap();
        // `focus()` on the first pad's ref takes the keyboard focus there,
        // and the pad hears the keys while it has it.
        app.press("id:focus-first").unwrap();
        app.wait_for("first 1").unwrap();
        app.press_key("j").unwrap();
        app.wait_for("key first j").unwrap();
        // `focus()` on the other pad's ref moves it there.
        app.press("id:take").unwrap();
        app.wait_for("second 1").unwrap();
        app.press_key("k").unwrap();
        app.wait_for("key second k").unwrap();
        let Pick::One(second) = app.screen().view(&Selector::parse("id:second").unwrap()) else {
            panic!("one second pad");
        };
        assert_eq!(app.screen().key_focus(), Some(second));
    }

    /// A focusable pad in a view that hears the keys it lets through.
    #[component]
    fn KeyBubble() -> impl IntoElement {
        let down = signal(String::from("none"));
        let up = signal(String::from("none"));
        let prevented = signal(false);
        let ancestor = signal(String::from("none"));
        view()
            .flex_1()
            .on_key_down(move |e: &KeyEvent| {
                ancestor.set(format!("{} {}", e.key.as_ref(), e.default_prevented));
            })
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .on_key_down(move |e: &KeyEvent| {
                        down.set(e.key.as_ref().to_owned());
                        prevented.set(e.default_prevented);
                    })
                    .on_key_up(move |e: &KeyEvent| up.set(e.key.as_ref().to_owned())),
            )
            .child(text(move || format!("down {}", down.get())))
            .child(text(move || format!("prevented {}", prevented.get())))
            .child(text(move || format!("up {}", up.get())))
            .child(text(move || format!("ancestor {}", ancestor.get())))
    }

    #[test]
    fn key_downs_reach_the_focused_view_then_its_ancestors_and_key_ups_come_back() {
        let mut app = start_linux(crate::windowed_root::<KeyBubble>());
        app.first_render().unwrap();
        // Tab stops at the pad: it has the keyboard focus.
        app.press_key("tab").unwrap();
        app.press_key("a").unwrap();
        app.wait_for("down a").unwrap();
        // It captures nothing: the press is not the platform's, and its
        // ancestor hears the same key.
        app.wait_for("prevented false").unwrap();
        app.wait_for("ancestor a false").unwrap();
        // The key came up on the focused view.
        app.wait_for("up a").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("down b").unwrap();
        app.wait_for("ancestor b false").unwrap();
        app.wait_for("up b").unwrap();
    }

    /// A focusable pad that says when its keys and touches happened.
    #[component]
    fn TimedPad() -> impl IntoElement {
        let down = signal(-1.0_f64);
        let times = signal(String::from("none"));
        view()
            .flex_1()
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .on_key_down(move |e: &KeyEvent| down.set(e.timestamp))
                    .on_key_up(move |e: &KeyEvent| {
                        times.set(format!("held {:.0} ms", e.timestamp - down.get()))
                    })
                    .on_touch(move |e: &nsh_core::TouchEvent| {
                        if e.phase == nsh_core::TouchPhase::Start {
                            times.set(format!("touched {:.0} ms after", e.timestamp - down.get()))
                        }
                    }),
            )
            .child(text(move || times.get()))
    }

    #[test]
    fn key_and_touch_timestamps_share_the_app_clock() {
        let mut config = EngineConfig::new(crate::windowed_root::<TimedPad>());
        config.environment.os = nsh_core::platform::Os::Linux;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.pause_clock().unwrap();
        app.press_key("tab").unwrap();
        app.run_for(Duration::from_millis(1000)).unwrap();
        // A press goes down and up at one moment of the app's time.
        app.press_key("a").unwrap();
        assert!(app.shows("held 0 ms"), "{:?}", app.screen().texts());
        // A touch 250 ms later is 250 ms later by its timestamp too.
        app.run_for(Duration::from_millis(250)).unwrap();
        app.press("id:pad").unwrap();
        assert!(
            app.shows("touched 250 ms after"),
            "{:?}",
            app.screen().texts()
        );
    }

    /// Two pads, each telling which view heard a key up.
    #[component]
    fn ReleaseFocus() -> impl IntoElement {
        let up = signal(String::from("none"));
        view()
            .flex_1()
            .child(
                view()
                    .test_id("first")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .on_key_up(move |_: &KeyEvent| up.set("first".into())),
            )
            .child(
                view()
                    .test_id("second")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .on_key_up(move |_: &KeyEvent| up.set("second".into())),
            )
            .child(text(move || format!("up {}", up.get())))
    }

    #[test]
    fn a_key_up_goes_to_the_view_focused_when_the_source_reports_it() {
        let mut app = start_linux(crate::windowed_root::<ReleaseFocus>());
        app.first_render().unwrap();
        // Tab focuses the first pad; the next Tab is heard by it, moves the
        // focus to the second pad, and its release belongs to that one.
        app.press_key("tab").unwrap();
        app.press_key("tab").unwrap();
        app.wait_for("up second").unwrap();
    }

    /// A pad reporting the raw key event's logical key and its code.
    #[component]
    fn RawKey() -> impl IntoElement {
        let heard = signal(String::from("none"));
        view()
            .flex_1()
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .on_key_down(move |e: &KeyEvent| {
                        heard.set(format!("{} {:?}", e.key, e.code.as_str()));
                    }),
            )
            .child(text(move || format!("heard {}", heard.get())))
    }

    #[test]
    fn a_raw_key_reports_the_simulated_source_without_inventing_a_code() {
        let mut app = start_linux(crate::windowed_root::<RawKey>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // Shift's case is the reported logical key, and the simulation has
        // no hardware identity to report.
        app.press_key("shift+k").unwrap();
        app.wait_for("heard K \"\"").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("heard Enter \"\"").unwrap();
    }

    /// A view that hears raw keys around a text input.
    #[component]
    fn InputOwnsKeys() -> impl IntoElement {
        let heard = signal(String::from("none"));
        let value = signal(String::new());
        view()
            .flex_1()
            .on_key_down(move |e: &KeyEvent| heard.set(e.key.as_ref().to_owned()))
            .child(
                input()
                    .test_id("name")
                    .value(move || value.get())
                    .on_change(move |text: &str| value.set(text.to_owned())),
            )
            .child(text(move || format!("heard {}", heard.get())))
            .child(text(move || format!("text {}", value.get())))
    }

    #[test]
    fn a_native_input_owns_its_keys_and_a_listener_around_it_hears_none() {
        let mut app = start_linux(crate::windowed_root::<InputOwnsKeys>());
        app.first_render().unwrap();
        app.type_text("id:name", "x").unwrap();
        // The press edits the focused input; the ancestor's raw listener
        // never intercepts it.
        app.press_key("a").unwrap();
        app.wait_for("text xa").unwrap();
        app.wait_for("heard none").unwrap();
    }

    /// A pad that captures "a", in a view that hears the keys it lets
    /// through.
    #[component]
    fn KeyCaptured() -> impl IntoElement {
        let down = signal(String::from("none"));
        let up = signal(String::from("none"));
        let ancestor = signal(String::from("none"));
        view()
            .flex_1()
            .on_key_down(move |e: &KeyEvent| {
                ancestor.set(format!("{} {}", e.key.as_ref(), e.default_prevented));
            })
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .capture_keys(KeyCapture::keys([
                        Keystroke::parse("a", Os::Linux).unwrap(),
                        Keystroke::parse("shift+a", Os::Linux).unwrap(),
                    ]))
                    .on_key_down(move |e: &KeyEvent| {
                        down.set(format!("{} {}", e.key.as_ref(), e.default_prevented));
                    })
                    .on_key_up(move |e: &KeyEvent| {
                        up.set(format!("{} {}", key_name(e), e.default_prevented));
                    }),
            )
            .child(text(move || format!("down {}", down.get())))
            .child(text(move || format!("up {}", up.get())))
            .child(text(move || format!("ancestor {}", ancestor.get())))
    }

    #[test]
    fn a_captured_key_is_marked_and_its_ancestors_hear_it_too() {
        let mut app = start_linux(crate::windowed_root::<KeyCaptured>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // Captured: the view and its ancestor hear it, marked captured, so
        // no default follows. The release says the same.
        app.press_key("a").unwrap();
        app.wait_for("down a true").unwrap();
        app.wait_for("up a true").unwrap();
        app.wait_for("ancestor a true").unwrap();
        // The raw key reports Shift's case ("A"), while the mounted capture
        // rule is the canonical shortcut "shift+a": matching is over the
        // keystroke, not the raw key text.
        app.press_key("shift+a").unwrap();
        app.wait_for("down A true").unwrap();
        app.wait_for("up A true").unwrap();
        app.wait_for("ancestor A true").unwrap();
        // Not captured: the notification says so, the release too, and the
        // platform runs its defaults.
        app.press_key("b").unwrap();
        app.wait_for("down b false").unwrap();
        app.wait_for("up b false").unwrap();
        app.wait_for("ancestor b false").unwrap();
    }

    /// Two panels around inputs (#5471): panel A captures Tab, Shift+Tab
    /// and F6 and logs what it hears; panel B's input notes its focus.
    #[component]
    fn InputPanels() -> impl IntoElement {
        let log = signal(String::from("keys:"));
        let b_focused = signal(false);
        view()
            .flex_1()
            .child(
                view()
                    .capture_keys(KeyCapture::keys(
                        ["tab", "shift+tab", "f6"].map(|k| Keystroke::parse(k, Os::Linux).unwrap()),
                    ))
                    .on_key_down(move |e: &KeyEvent| {
                        log.update(|l| {
                            l.push_str(&format!(" A:{}:{}", e.key.as_ref(), e.default_prevented))
                        });
                    })
                    .child(input().test_id("a-input").h(px(28.0)))
                    .child(input().test_id("a-notes").multiline(true).h(px(60.0))),
            )
            .child(
                input()
                    .test_id("b-input")
                    .h(px(28.0))
                    .on_focus(move |_: &()| b_focused.set(true)),
            )
            .child(text(move || log.get()))
            .child(text(move || format!("b focused {}", b_focused.get())))
    }

    #[test]
    fn a_single_line_input_lets_tab_and_function_keys_reach_a_capture_rule() {
        let mut app = start_linux(crate::windowed_root::<InputPanels>());
        app.first_render().unwrap();
        app.type_text("id:a-input", "x").unwrap();
        // Typing stays the field's: the panel hears none of it.
        app.wait_for("text:keys:").unwrap();
        // Tab and F6 are not the field's: the panel's rule takes them, so
        // the focus stays in the panel.
        app.press_key("tab").unwrap();
        app.wait_for("text:keys: A:Tab:true").unwrap();
        app.press_key("f6").unwrap();
        app.wait_for("text:keys: A:Tab:true A:F6:true").unwrap();
        app.press_key("shift+tab").unwrap();
        app.wait_for("text:keys: A:Tab:true A:F6:true A:Tab:true")
            .unwrap();
        // Editing keys still edit, unheard.
        app.type_text("id:a-input", "y").unwrap();
        app.press_key("left").unwrap();
        assert_eq!(app.screen().input_text("id:a-input"), Ok(Some("xy")));
        app.wait_for("b focused false").unwrap();
        assert!(
            app.screen()
                .texts()
                .contains(&"keys: A:Tab:true A:F6:true A:Tab:true"),
        );
    }

    /// A rule around an input takes the keys the input lets on wherever the
    /// platform's fields let them on (#7672); a phone's keep them all.
    #[test]
    fn a_capture_rule_around_an_input_works_as_on_the_platform() {
        for (os, idiom, captures) in [
            (Os::MacOs, Idiom::Desktop, true),
            (Os::Windows, Idiom::Desktop, true),
            (Os::Linux, Idiom::Desktop, true),
            (Os::Web, Idiom::Desktop, true),
            (Os::Ios, Idiom::Phone, false),
            (Os::Android, Idiom::Phone, false),
        ] {
            let mut app = start_as(crate::windowed_root::<InputPanels>(), os, idiom);
            app.first_render().unwrap();
            app.type_text("id:a-input", "x").unwrap();
            app.press_key("f6").unwrap();
            app.press_key("tab").unwrap();
            let heard = if captures {
                "keys: A:F6:true A:Tab:true"
            } else {
                "keys:"
            };
            let texts = app.screen().texts();
            assert!(texts.contains(&heard), "{os:?}: {texts:?}");
            assert!(app.shows("b focused false"), "{os:?}: {texts:?}");
        }
    }

    /// A focused view hears its keys and its rule takes them on every
    /// platform, as a hardware keyboard's reach one on a phone too.
    #[test]
    fn a_focused_view_hears_and_captures_its_keys_on_every_platform() {
        for (os, idiom) in [
            (Os::MacOs, Idiom::Desktop),
            (Os::Windows, Idiom::Desktop),
            (Os::Linux, Idiom::Desktop),
            (Os::Web, Idiom::Desktop),
            (Os::Ios, Idiom::Phone),
            (Os::Android, Idiom::Phone),
        ] {
            let mut app = start_as(crate::windowed_root::<FocusPads>(), os, idiom);
            app.first_render().unwrap();
            app.press("id:focus-first").unwrap();
            app.press_key("j").unwrap();
            assert!(
                app.shows("key first j"),
                "{os:?}: {:?}",
                app.screen().texts()
            );
        }
    }

    /// A terminal's host reads and delivers the keys itself: the driver
    /// gives a focused view none there, unlike in a desktop's window.
    #[test]
    fn a_terminal_leaves_the_focused_views_keys_to_its_host() {
        for os in [Os::MacOs, Os::Windows, Os::Linux] {
            for (idiom, hears) in [(Idiom::Desktop, true), (Idiom::Terminal, false)] {
                let mut app = start_as(crate::windowed_root::<KeyBubble>(), os, idiom);
                app.first_render().unwrap();
                app.press_key("tab").unwrap();
                assert!(app.screen().key_focus().is_some(), "{os:?} {idiom:?}");
                assert!(app.shows("down none"), "{os:?} {idiom:?}");
                app.press_key("left").unwrap();
                for heard in ["down ArrowLeft", "ancestor ArrowLeft false", "up ArrowLeft"] {
                    assert_eq!(app.shows(heard), hears, "{heard} on {os:?} {idiom:?}");
                }
            }
        }
    }

    /// A pad that captures every key and logs its presses (`+`, a repeat
    /// `*`) and releases (`-`), with `!` for a captured one; Mod+K is the
    /// app's. `typing`: it takes typed text too.
    fn pad_capturing_all(typing: bool) -> impl IntoElement {
        let pad = element_ref();
        let presses = signal(0);
        let heard = signal(String::from("keys:"));
        let log = move |mark: &str, e: &KeyEvent| {
            let captured = if e.default_prevented { "!" } else { "" };
            heard.update(|h| h.push_str(&format!(" {mark}{}{captured}", e.key.as_ref())));
        };
        on_key("mod+k", |_| {});
        view()
            .flex_1()
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .element_ref(&pad)
                    .capture_keys(KeyCapture::All)
                    .on_press(move |_: &()| {
                        pad.focus();
                        presses.update(|n| *n += 1);
                    })
                    .on_key_down(move |e: &KeyEvent| log(if e.repeat { "*" } else { "+" }, e))
                    .on_key_up(move |e: &KeyEvent| log("-", e))
                    .when(typing, |pad| pad.on_text_input(|_: &str| {})),
            )
            .child(text(move || heard.get()))
            .child(text(move || format!("pressed {}", presses.get())))
    }

    #[component]
    fn CapturesAll() -> impl IntoElement {
        pad_capturing_all(false)
    }

    #[component]
    fn TypesAndCaptures() -> impl IntoElement {
        pad_capturing_all(true)
    }

    /// What the pad heard of `keys`, on `os`.
    fn pad_hears(root: Root, os: Os, keys: &[&str], repeats: usize) -> String {
        let idiom = if matches!(os, Os::Ios | Os::Android) {
            Idiom::Phone
        } else {
            Idiom::Desktop
        };
        let mut app = start_as(root, os, idiom);
        app.first_render().unwrap();
        app.press("id:pad").unwrap();
        for key in keys {
            app.hold_key(key, repeats).unwrap();
        }
        // Only the press that focused it.
        assert!(app.shows("pressed 1"), "{:?}", app.screen().texts());
        let texts = app.screen().texts();
        texts[0].trim_start_matches("keys:").trim().to_owned()
    }

    #[test]
    fn capturing_every_key_leaves_the_platform_its_own() {
        let hears = |os, key| pad_hears(crate::windowed_root::<CapturesAll>(), os, &[key], 0);
        assert_eq!(hears(Os::MacOs, "cmd+j"), "+j! -j!");
        assert_eq!(hears(Os::MacOs, "cmd+h"), "+h -h");
        assert_eq!(hears(Os::Windows, "alt+f4"), "+F4 -F4");
        assert_eq!(hears(Os::Windows, "ctrl+q"), "+q! -q!");
    }

    /// UIKit gives a held key once, no release of a key the keymap took and
    /// none of a captured Tab, a key command there.
    #[test]
    fn ios_reports_the_transitions_uikit_gives() {
        let root = crate::windowed_root::<CapturesAll>;
        let keys = &["j", "mod+k", "tab"];
        assert_eq!(pad_hears(root(), Os::Ios, keys, 1), "+j! -j! +Tab!");
        assert_eq!(
            pad_hears(root(), Os::Android, keys, 1),
            "+j! *j! -j! -k! +Tab! *Tab! -Tab!"
        );
    }

    /// Typed text goes to `onTextInput` through the input method, which
    /// leaves the view its release (not on Android); Space presses nothing
    /// there. The other keys are raw.
    #[test]
    fn a_view_taking_text_hears_no_raw_press_of_what_it_types() {
        let root = crate::windowed_root::<TypesAndCaptures>;
        let keys = &["j", "space", "left"];
        for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web, Os::Ios] {
            assert_eq!(
                pad_hears(root(), os, keys, 0),
                "-j! - ! +ArrowLeft! -ArrowLeft!",
                "{os:?}"
            );
        }
        assert_eq!(
            pad_hears(root(), Os::Android, keys, 0),
            "+ArrowLeft! -ArrowLeft!"
        );
        assert_eq!(pad_hears(root(), Os::MacOs, &["alt+j"], 0), "-j!");
        assert_eq!(pad_hears(root(), Os::Windows, &["alt+j"], 0), "+j! -j!");
    }

    #[test]
    fn a_multiline_input_keeps_tab_but_lets_function_keys_go() {
        let mut app = start_linux(crate::windowed_root::<InputPanels>());
        app.first_render().unwrap();
        app.type_text("id:a-notes", "x").unwrap();
        app.press_key("f6").unwrap();
        app.wait_for("text:keys: A:F6:true").unwrap();
        app.press_key("tab").unwrap();
        app.type_text("id:a-notes", "y").unwrap();
        app.press_key("f6").unwrap();
        // Tab was the field's: only the second F6 joins the log.
        app.wait_for("text:keys: A:F6:true A:F6:true").unwrap();
    }

    /// A portaled pad in a view that hears and captures "a", and a second
    /// portal under an unrelated view.
    #[component]
    fn PortalKeys() -> impl IntoElement {
        let heard = signal(String::from("none"));
        let sibling = signal(String::from("none"));
        view()
            .flex_1()
            .child(
                view()
                    .test_id("host")
                    .on_key_down(move |e: &KeyEvent| {
                        heard.set(format!("{} {}", e.key.as_ref(), e.default_prevented));
                    })
                    .capture_keys(KeyCapture::keys(
                        [Keystroke::parse("a", Os::Linux).unwrap()],
                    ))
                    .child(text("host"))
                    .child(
                        overlay().child(
                            view()
                                .test_id("pad")
                                .w(px(120.0))
                                .h(px(40.0))
                                .focusable(true)
                                .on_press(move |_: &()| {}),
                        ),
                    ),
            )
            .child(
                view().test_id("other").child(text("other")).child(
                    overlay().child(
                        view()
                            .test_id("sibling")
                            .w(px(120.0))
                            .h(px(40.0))
                            .focusable(true)
                            .on_press(move |_: &()| {})
                            .on_key_down(move |e: &KeyEvent| {
                                sibling.set(format!("{} {}", e.key.as_ref(), e.default_prevented));
                            }),
                    ),
                ),
            )
            .child(text(move || format!("heard {}", heard.get())))
            .child(text(move || format!("sibling {}", sibling.get())))
    }

    #[test]
    fn a_portaled_view_uses_its_logical_parent_for_keys_and_capture() {
        let mut app = start_linux(crate::windowed_root::<PortalKeys>());
        app.first_render().unwrap();
        // Tab enters the first portal: its pad has no listener, but the
        // view around the Overlay hears the key and its capture applies.
        app.press_key("tab").unwrap();
        app.press_key("a").unwrap();
        app.wait_for("heard a true").unwrap();
        // Tab moves to the unrelated portal; its key is not captured by the
        // first portal's rule.
        app.press_key("tab").unwrap();
        app.wait_for("heard Tab false").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("sibling b false").unwrap();
        app.wait_for("heard Tab false").unwrap();
    }

    /// A focusable pad with no key listener of its own, under a view that
    /// hears keys and captures "a".
    #[component]
    fn KeyAncestorOnly() -> impl IntoElement {
        let heard = signal(String::from("none"));
        view()
            .flex_1()
            .capture_keys(KeyCapture::keys(
                [Keystroke::parse("a", Os::Linux).unwrap()],
            ))
            .on_key_down(move |e: &KeyEvent| {
                heard.set(format!("{} {}", key_name(e), e.default_prevented));
            })
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {}),
            )
            .child(text(move || format!("heard {}", heard.get())))
    }

    #[test]
    fn a_listener_above_a_silent_view_hears_the_key_captured_or_not() {
        let mut app = start_linux(crate::windowed_root::<KeyAncestorOnly>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // The pad itself listens to nothing: the view around it hears the
        // press anyway, and its capture rule marks it.
        app.press_key("a").unwrap();
        app.wait_for("heard a true").unwrap();
        // An uncaptured key reaches the listener too.
        app.press_key("b").unwrap();
        app.wait_for("heard b false").unwrap();
    }

    /// A pad that captures every key, with a shortcut on "a" that takes the
    /// key and one on "b" that passes it through.
    #[component]
    fn KeyPrecedence() -> impl IntoElement {
        let heard = signal(String::from("none"));
        let fired = signal(String::from("none"));
        on_key_with(
            "a",
            KeyOptions {
                when: When::Auto,
                repeat: false,
                pass_through: false,
                ..Default::default()
            },
            move |_| fired.set("a".into()),
        );
        on_key_with(
            "b",
            KeyOptions {
                when: When::Always,
                repeat: false,
                pass_through: true,
                ..Default::default()
            },
            move |_| fired.set("b".into()),
        );
        view()
            .flex_1()
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .capture_keys(KeyCapture::All)
                    .on_key_down(move |e: &KeyEvent| {
                        heard.set(format!("{} {}", e.key.as_ref(), e.default_prevented));
                    }),
            )
            .child(text(move || format!("heard {}", heard.get())))
            .child(text(move || format!("fired {}", fired.get())))
    }

    #[test]
    fn an_app_shortcut_beats_a_capture_and_a_passing_one_lets_it_through() {
        let mut app = start_linux(crate::windowed_root::<KeyPrecedence>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // The shortcut on "a" takes the key first: the view never hears it,
        // though it captures every key.
        app.press_key("a").unwrap();
        app.wait_for("fired a").unwrap();
        app.wait_for("heard none").unwrap();
        // The one on "b" passes the key through: the view hears it, marked
        // captured by its own rule.
        app.press_key("b").unwrap();
        app.wait_for("fired b").unwrap();
        app.wait_for("heard b true").unwrap();
    }

    /// A wheel listener in a scroll view of tall rows (and rows it does
    /// not cover, without one).
    #[component]
    fn Wheeled() -> impl IntoElement {
        let wheel = signal(String::from("none"));
        view()
            .flex_1()
            .child(text(move || format!("wheel {}", wheel.get())))
            .child(
                scroll()
                    .test_id("rows")
                    .flex_1()
                    .child(
                        view()
                            .test_id("pad")
                            .h(px(40.0))
                            .on_wheel(move |e: &WheelEvent| {
                                let WheelDelta::Points(delta) = &e.delta else {
                                    return;
                                };
                                wheel.set(format!("{:.0} {:.0}", delta.x.0, delta.y.0));
                            }),
                    )
                    .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn the_wheel_reaches_a_listener_and_otherwise_scrolls_the_scroll_view() {
        check_wheel(start_linux(crate::windowed_root::<Wheeled>()));
    }

    #[test]
    fn android_wheel_reaches_a_listener_and_otherwise_scrolls() {
        let mut config = EngineConfig::new(crate::windowed_root::<Wheeled>());
        config.environment.os = nsh_core::platform::Os::Android;
        check_wheel(Headless::start(config).unwrap());
    }

    fn check_wheel(mut app: Headless) {
        app.first_render().unwrap();
        let Pick::One(rows) = app
            .screen()
            .scroll_view(&Selector::parse("id:rows").unwrap())
        else {
            panic!("one scroll view");
        };
        // The innermost view that listens takes the wheel: the scroll
        // view around it does not scroll.
        app.wheel("id:pad", point(px(0.0), px(3.0))).unwrap();
        app.wait_for("wheel 0 3").unwrap();
        assert_eq!(app.screen().scroll(rows).unwrap().y, Points::ZERO);
        // No listener around Row 3: the nearest scroll view scrolls.
        app.wheel("Row 3", point(px(0.0), px(120.0))).unwrap();
        assert_eq!(app.screen().scroll(rows).unwrap().y, px(120.0));
    }

    /// A horizontal timeline (a wheel listener with a horizontal pan) in a
    /// scroll view of tall rows.
    #[component]
    fn WheeledTimeline() -> impl IntoElement {
        let wheel = signal(String::from("none"));
        view()
            .flex_1()
            .child(text(move || format!("wheel {}", wheel.get())))
            .child(
                scroll()
                    .test_id("rows")
                    .flex_1()
                    .child(
                        view()
                            .test_id("timeline")
                            .h(px(40.0))
                            .claim_touches(TouchClaim::on_pan(PanActivation::horizontal(
                                px(10.0),
                                px(10.0),
                            )))
                            .on_wheel(move |e: &WheelEvent| {
                                let WheelDelta::Points(delta) = &e.delta else {
                                    return;
                                };
                                wheel.set(format!("{:.0} {:.0}", delta.x.0, delta.y.0));
                            }),
                    )
                    .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn a_listener_with_a_pan_axis_takes_only_wheels_along_it() {
        let mut app = start_linux(crate::windowed_root::<WheeledTimeline>());
        app.first_render().unwrap();
        let Pick::One(rows) = app
            .screen()
            .scroll_view(&Selector::parse("id:rows").unwrap())
        else {
            panic!("one scroll view");
        };
        // A horizontal wheel is the timeline's: the page stays.
        app.wheel("id:timeline", point(px(30.0), px(0.0))).unwrap();
        app.wait_for("wheel 30 0").unwrap();
        assert_eq!(app.screen().scroll(rows).unwrap().y, Points::ZERO);
        // A vertical one scrolls the page; the timeline only hears it.
        app.wheel("id:timeline", point(px(0.0), px(40.0))).unwrap();
        app.wait_for("wheel 0 40").unwrap();
        assert_eq!(app.screen().scroll(rows).unwrap().y, px(40.0));
    }

    /// A root that listens to the wheel around a scroll view of tall rows.
    #[component]
    fn WheelRootObserver() -> impl IntoElement {
        let wheel = signal(String::from("none"));
        view()
            .flex_1()
            .on_wheel(move |e: &WheelEvent| {
                let WheelDelta::Points(delta) = &e.delta else {
                    return;
                };
                wheel.set(format!("{:.0} {:.0}", delta.x.0, delta.y.0));
            })
            .child(text(move || format!("wheel {}", wheel.get())))
            .child(
                scroll()
                    .test_id("rows")
                    .flex_1()
                    .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn a_listener_around_a_scroll_view_observes_the_wheel_and_the_scroll_happens() {
        let mut app = start_linux(crate::windowed_root::<WheelRootObserver>());
        app.first_render().unwrap();
        let Pick::One(rows) = app
            .screen()
            .scroll_view(&Selector::parse("id:rows").unwrap())
        else {
            panic!("one scroll view");
        };
        // The listener is around the scroll view, so it only observes: the
        // wheel reaches it and the scroll view still scrolls by the same
        // 120 points.
        app.wheel("Row 3", point(px(0.0), px(120.0))).unwrap();
        app.wait_for("wheel 0 120").unwrap();
        assert_eq!(app.screen().scroll(rows).unwrap().y, px(120.0));
    }

    /// A scroll view of tall rows with a disabled wheel listener over the
    /// first row.
    #[component]
    fn WheelDisabled() -> impl IntoElement {
        let wheel = signal(String::from("none"));
        view()
            .flex_1()
            .child(text(move || format!("wheel {}", wheel.get())))
            .child(
                scroll()
                    .test_id("rows")
                    .flex_1()
                    .child(
                        view()
                            .test_id("off")
                            .h(px(40.0))
                            .disabled(true)
                            .on_wheel(move |_: &WheelEvent| wheel.set("off".into())),
                    )
                    .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
            )
    }

    #[test]
    fn a_disabled_wheel_listener_lets_the_scroll_view_scroll() {
        let mut app = start_linux(crate::windowed_root::<WheelDisabled>());
        app.first_render().unwrap();
        let Pick::One(rows) = app
            .screen()
            .scroll_view(&Selector::parse("id:rows").unwrap())
        else {
            panic!("one scroll view");
        };
        // A disabled view takes nothing: the wheel scrolls the view around
        // it instead.
        app.wheel("id:off", point(px(0.0), px(60.0))).unwrap();
        assert_eq!(app.screen().scroll(rows).unwrap().y, px(60.0));
        app.wait_for("wheel none").unwrap();
    }

    /// A pad whose capture rule is there while a signal holds, built by a
    /// region that rebuilds it without the rule when the signal stops:
    /// what it heard.
    #[component]
    fn KeyCaptureLive() -> impl IntoElement {
        let armed = signal(true);
        let heard = signal(String::from("none"));
        view()
            .flex_1()
            .child(dynamic(move || {
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    // The rule is left out of the view's props, not turned
                    // to `None`: the view stays mounted as the region
                    // rebuilds it.
                    .when(armed.get(), |pad| pad.capture_keys(KeyCapture::All))
                    .on_key_down(move |e: &KeyEvent| {
                        heard.set(format!("{} {}", key_name(e), e.default_prevented));
                    })
            }))
            .child(
                view()
                    .test_id("toggle")
                    .on_press(move |_: &()| armed.update(|a| *a = !*a))
                    .child(text("Capture")),
            )
            .child(text(move || format!("armed {}", armed.get())))
            .child(text(move || format!("heard {}", heard.get())))
    }

    #[test]
    fn capture_stops_when_the_view_is_built_without_it() {
        let mut app = start_linux(crate::windowed_root::<KeyCaptureLive>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // The rule is in the view's props: the press is the platform's.
        // `.All` keeps Tab from moving the focus too.
        app.press_key("tab").unwrap();
        app.wait_for("heard Tab true").unwrap();
        let Pick::One(pad) = app.screen().view(&Selector::parse("id:pad").unwrap()) else {
            panic!("one pad");
        };
        assert_eq!(app.screen().key_focus(), Some(pad));
        app.press_key("a").unwrap();
        app.wait_for("heard a true").unwrap();
        // The region rebuilds the same view without the rule (the press on
        // the toggle takes the focus off the pad): the next key is the
        // platform's defaults again.
        app.press("id:toggle").unwrap();
        app.wait_for("armed false").unwrap();
        app.press_key("tab").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("heard b false").unwrap();
    }

    /// A pad under a view that captures every key, a second pad after it,
    /// and a press that unmounts the capturing view with its pad.
    #[component]
    fn KeyCaptureUnmounted() -> impl IntoElement {
        let mounted = signal(true);
        let heard = signal(String::from("none"));
        view()
            .flex_1()
            .child(when(
                move || mounted.get(),
                move || {
                    view().capture_keys(KeyCapture::All).child(
                        view()
                            .test_id("first")
                            .h(px(40.0))
                            .focusable(true)
                            .on_press(move |_: &()| {})
                            .on_key_down(move |e: &KeyEvent| {
                                heard.set(format!("first {} {}", key_name(e), e.default_prevented));
                            }),
                    )
                },
            ))
            .child(
                view()
                    .test_id("second")
                    .h(px(20.0))
                    .focusable(true)
                    .on_press(move |_: &()| {})
                    .on_key_down(move |e: &KeyEvent| {
                        heard.set(format!("second {} {}", key_name(e), e.default_prevented));
                    }),
            )
            .child(
                view()
                    .test_id("drop")
                    .on_press(move |_: &()| mounted.set(false))
                    .child(text("Drop")),
            )
            .child(text(move || format!("mounted {}", mounted.get())))
            .child(text(move || format!("heard {}", heard.get())))
    }

    #[test]
    fn a_capture_rule_goes_away_with_the_view_that_holds_it() {
        let mut app = start_linux(crate::windowed_root::<KeyCaptureUnmounted>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        app.press_key("a").unwrap();
        app.wait_for("heard first a true").unwrap();
        // The capturing view and its pad unmount: the next pad stays, and
        // no rule is over it.
        app.press("id:drop").unwrap();
        app.wait_for("mounted false").unwrap();
        app.press_key("tab").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("heard second b false").unwrap();
    }

    /// A pad that listens to keys without capturing them, a next stop, and
    /// a view around it that hears context menus.
    #[component]
    fn KeyDefaults() -> impl IntoElement {
        let presses = signal(0_u32);
        let heard = signal(String::from("none"));
        let next = signal(false);
        let menu = signal(false);
        view()
            .flex_1()
            .on_context_menu(move |_: &ContextMenuEvent| menu.set(true))
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_press(move |_: &()| presses.update(|p| *p += 1))
                    .on_key_down(move |e: &KeyEvent| heard.set(key_name(e))),
            )
            .child(
                view()
                    .test_id("next")
                    .h(px(20.0))
                    .focusable(true)
                    .on_focus(move |_: &()| next.set(true)),
            )
            .child(text(move || format!("presses {}", presses.get())))
            .child(text(move || format!("heard {}", heard.get())))
            .child(text(move || format!("next {}", next.get())))
            .child(text(move || format!("menu {}", menu.get())))
    }

    #[test]
    fn a_listening_view_keeps_tabs_enters_spaces_and_context_menu_keys() {
        let mut app = start_linux(crate::windowed_root::<KeyDefaults>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // Enter and Space press the pad, as the platform does: merely
        // hearing a key takes nothing from what it does with it.
        app.press_key("enter").unwrap();
        app.wait_for("presses 1").unwrap();
        app.wait_for("heard Enter").unwrap();
        app.press_key("space").unwrap();
        app.wait_for("presses 2").unwrap();
        app.wait_for("heard Space").unwrap();
        // Shift+F10 asks the view around it for its context menu.
        app.press_key("shift+f10").unwrap();
        app.wait_for("menu true").unwrap();
        // Tab still moves on to the next stop.
        app.press_key("tab").unwrap();
        app.wait_for("next true").unwrap();
    }

    #[test]
    fn shift_f10_opens_the_context_menu_on_windows() {
        let mut config = EngineConfig::new(crate::windowed_root::<KeyDefaults>());
        config.environment.os = nsh_core::platform::Os::Windows;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        app.wait_for("menu false").unwrap();
        // As the Windows host does, Shift+F10 asks the view around the
        // focus for its context menu.
        app.press_key("shift+f10").unwrap();
        app.wait_for("menu true").unwrap();
    }

    /// A pad that disables itself on Delete while it has the keyboard
    /// focus, and a button that enables it again.
    #[component]
    fn KeyDisabled() -> impl IntoElement {
        let disabled = signal(false);
        let downs = signal(0_u32);
        view()
            .flex_1()
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .disabled(move || disabled.get())
                    .on_press(move |_: &()| {})
                    .on_key_down(move |e: &KeyEvent| {
                        downs.update(|n| *n += 1);
                        if e.key == "Delete" {
                            disabled.set(true);
                        }
                    }),
            )
            .child(
                view()
                    .test_id("enable")
                    .on_press(move |_: &()| disabled.set(false))
                    .child(text("Enable")),
            )
            .child(text(move || format!("downs {}", downs.get())))
    }

    #[test]
    fn a_view_that_loses_the_focus_to_disabling_takes_no_input_and_comes_back() {
        let mut app = start_linux(crate::windowed_root::<KeyDisabled>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // Its keys reach it while it can hold the focus.
        app.press_key("a").unwrap();
        app.wait_for("downs 1").unwrap();
        // Delete disables it while it has the focus: from then on it hears
        // no key down.
        app.press_key("delete").unwrap();
        app.wait_for("downs 2").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("downs 2").unwrap();
        // Enabled again, Tab takes the focus back and its keys reach it.
        app.press("id:enable").unwrap();
        app.press_key("tab").unwrap();
        app.press_key("c").unwrap();
        app.wait_for("downs 3").unwrap();
    }

    /// The main window captures every key; a window of the app's own holds
    /// a pad, whose own view in that window captures too when asked.
    #[component]
    fn KeyWindows() -> impl IntoElement {
        let inner_capture = signal(false);
        let main_heard = signal(String::from("none"));
        let pad_heard = signal(String::from("none"));
        let pad = element_ref();
        view()
            .flex_1()
            .capture_keys(KeyCapture::All)
            .on_key_down(move |e: &KeyEvent| {
                main_heard.set(key_name(e));
            })
            .child(
                nsh_core::element::desktop::window()
                    .id("own")
                    .default_size(size(px(300.0), px(200.0)))
                    .content(move || {
                        dynamic(move || {
                            view()
                                .when(inner_capture.get(), |view| {
                                    view.capture_keys(KeyCapture::All)
                                })
                                .child(
                                    view()
                                        .test_id("pad")
                                        .h(px(40.0))
                                        .focusable(true)
                                        .element_ref(&pad)
                                        .on_press(move || pad.focus())
                                        .on_key_down(move |e: &KeyEvent| {
                                            pad_heard.set(format!(
                                                "{} {}",
                                                key_name(e),
                                                e.default_prevented
                                            ));
                                        }),
                                )
                        })
                    }),
            )
            .child(
                view()
                    .test_id("toggle")
                    .on_press(move |_: &()| inner_capture.update(|c| *c = !*c))
                    .child(text("Capture")),
            )
            .child(text(move || format!("main {}", main_heard.get())))
            .child(text(move || format!("pad {}", pad_heard.get())))
    }

    #[test]
    fn a_capture_rule_stops_at_the_root_of_its_window() {
        let mut app = start_linux(crate::windowed_root::<KeyWindows>());
        app.first_render().unwrap();
        app.press("id:pad").unwrap();
        // The main window captures every key, but the pad is in a window
        // of its own: that window's views are not under the main window's
        // rule, so the key is not captured.
        app.press_key("a").unwrap();
        app.wait_for("pad a false").unwrap();
        app.wait_for("main none").unwrap();
        // A rule inside the window still captures it.
        app.press("id:toggle").unwrap();
        app.press("id:pad").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("pad b true").unwrap();
        app.wait_for("main none").unwrap();
    }

    /// A container that listens to the wheel with a child that fills it and
    /// listens too.
    #[component]
    fn WheelNested() -> impl IntoElement {
        let outer = signal(String::from("none"));
        let inner = signal(String::from("none"));
        view()
            .flex_1()
            .child(text(move || format!("outer {}", outer.get())))
            .child(text(move || format!("inner {}", inner.get())))
            .child(
                view()
                    .test_id("box")
                    .flex_1()
                    .on_wheel(move |_: &WheelEvent| outer.set("outer".into()))
                    .child(
                        view()
                            .test_id("pad")
                            .flex_1()
                            .on_wheel(move |_: &WheelEvent| inner.set("inner".into())),
                    ),
            )
    }

    #[test]
    fn the_wheel_goes_to_the_view_a_pointer_over_the_selector_reaches() {
        let mut app = start_linux(crate::windowed_root::<WheelNested>());
        app.first_render().unwrap();
        // The selector names the container, but a pointer at its center is
        // over the child: the child's listener takes the wheel.
        app.wheel("id:box", point(px(0.0), px(2.0))).unwrap();
        app.wait_for("inner inner").unwrap();
        app.wait_for("outer none").unwrap();
        // No listener or scroll view at that place: nothing moves, and the
        // step is not an error.
        app.wheel("inner inner", point(px(0.0), px(2.0))).unwrap();
    }

    /// A scroll view the user cannot scroll, inside one they can.
    #[component]
    fn WheelLocked() -> impl IntoElement {
        view().flex_1().child(
            scroll()
                .test_id("outer")
                .flex_1()
                .child(
                    scroll()
                        .test_id("locked")
                        .h(px(100.0))
                        .scrollable(false)
                        .child(view().test_id("inside").h(px(40.0))),
                )
                .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
        )
    }

    #[test]
    fn a_locked_scroll_view_leaves_the_wheel_to_one_around_it() {
        let mut app = start_linux(crate::windowed_root::<WheelLocked>());
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (outer, locked) = (id(&app, "id:outer"), id(&app, "id:locked"));
        // The scroll view under the pointer cannot scroll: the one around
        // it moves, and the locked one stays where it is.
        app.wheel("id:inside", point(px(0.0), px(70.0))).unwrap();
        assert_eq!(app.screen().scroll(locked).unwrap().y, Points::ZERO);
        assert_eq!(app.screen().scroll(outer).unwrap().y, px(70.0));
    }

    /// A pad whose press reads whether its key is still down, and one whose
    /// release it reads.
    #[component]
    fn KeyHeld() -> impl IntoElement {
        let held = signal(false);
        let presses = signal(0_u32);
        let released = signal(0_u32);
        view()
            .flex_1()
            .child(
                view()
                    .test_id("pad")
                    .h(px(40.0))
                    .focusable(true)
                    .on_key_down(move |_: &KeyEvent| held.set(true))
                    .on_key_up(move |_: &KeyEvent| {
                        held.set(false);
                        released.update(|n| *n += 1);
                    })
                    .on_press(move |_: &()| {
                        if held.get() {
                            presses.update(|n| *n += 1);
                        }
                    }),
            )
            .child(text(move || format!("pressed down {}", presses.get())))
            .child(text(move || format!("released {}", released.get())))
    }

    #[test]
    fn the_release_follows_the_press_it_belongs_to() {
        let mut app = start_linux(crate::windowed_root::<KeyHeld>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        // Enter and Space press the pad while their key is down; the
        // release comes after what the key did, never before it.
        app.press_key("enter").unwrap();
        app.wait_for("pressed down 1").unwrap();
        app.wait_for("released 1").unwrap();
        app.press_key("space").unwrap();
        app.wait_for("pressed down 2").unwrap();
        app.wait_for("released 2").unwrap();
    }

    /// A disabled view in the main window around a window of the app's own,
    /// whose pad disables itself on Delete.
    #[component]
    fn KeyWindowFocus() -> impl IntoElement {
        let pad_disabled = signal(false);
        let downs = signal(0_u32);
        let pad = element_ref();
        view()
            .flex_1()
            .child(
                view().disabled(true).child(
                    nsh_core::element::desktop::window()
                        .id("own")
                        .default_size(size(px(300.0), px(200.0)))
                        .content(move || {
                            view().child(
                                view()
                                    .test_id("pad")
                                    .element_ref(&pad)
                                    .h(px(40.0))
                                    .focusable(true)
                                    .disabled(move || pad_disabled.get())
                                    .on_press(move |_: &()| pad.focus())
                                    .on_key_down(move |e: &KeyEvent| {
                                        downs.update(|n| *n += 1);
                                        if e.key == "Delete" {
                                            pad_disabled.set(true);
                                        }
                                    }),
                            )
                        }),
                ),
            )
            .child(
                view()
                    .test_id("enable")
                    .on_press(move |_: &()| pad_disabled.set(false))
                    .child(text("Enable")),
            )
            .child(text(move || format!("downs {}", downs.get())))
    }

    #[test]
    fn a_disabled_view_in_the_main_window_is_not_over_another_windows_pad() {
        let mut app = start_linux(crate::windowed_root::<KeyWindowFocus>());
        app.first_render().unwrap();
        // Activate the pad's own window; Tab stays within the active window.
        // The disabled ancestor in the main window must not suppress it.
        app.press("id:pad").unwrap();
        app.press_key("a").unwrap();
        app.wait_for("downs 1").unwrap();
        // The pad disables itself on Delete; it takes no subsequent key
        // down.
        app.press_key("delete").unwrap();
        app.wait_for("downs 2").unwrap();
        app.press_key("b").unwrap();
        app.wait_for("downs 2").unwrap();
        // Enable it from the main window, then activate its own window again.
        app.press("id:enable").unwrap();
        app.press("id:pad").unwrap();
        app.press_key("c").unwrap();
        app.wait_for("downs 3").unwrap();
    }

    /// A web view in a view that listens to the wheel itself.
    #[component]
    fn WheelWebView() -> impl IntoElement {
        let wrapper = signal(String::from("none"));
        view()
            .flex_1()
            .child(text(move || format!("wrapper {}", wrapper.get())))
            .child(
                view()
                    .test_id("wrap")
                    .h(px(200.0))
                    .on_wheel(move |_: &WheelEvent| wrapper.set("wheel".into()))
                    .child(
                        web_view("https://example.com")
                            .test_id("page")
                            .w(px(100.0))
                            .h(px(60.0)),
                    )
                    .child(view().test_id("plain").h(px(30.0))),
            )
    }

    #[test]
    fn a_native_view_does_not_hide_a_listener_around_it_from_the_wheel() {
        let mut app = start_linux(crate::windowed_root::<WheelWebView>());
        app.first_render().unwrap();
        // A web view over the pointer scrolls itself, but the nearest
        // listener around it still hears the wheel: it observes, and no
        // scroll view around it moves.
        app.wheel("id:page", point(px(0.0), px(40.0))).unwrap();
        app.wait_for("wrapper wheel").unwrap();
        // The view around it hears the wheel over its ordinary child too.
        app.wheel("id:wrap", point(px(0.0), px(40.0))).unwrap();
        app.wait_for("wrapper wheel").unwrap();
    }

    /// A horizontal scroll view in a vertical one, and a short vertical one
    /// in that too.
    #[component]
    fn WheelAxes() -> impl IntoElement {
        view().flex_1().child(
            scroll()
                .test_id("page")
                .flex_1()
                .child(
                    scroll()
                        .test_id("strip")
                        .horizontal()
                        .h(px(60.0))
                        .child(view().test_id("slide").w(px(400.0)).h(px(60.0))),
                )
                .child(
                    scroll()
                        .test_id("inner")
                        .h(px(100.0))
                        .child(view().test_id("short").h(px(120.0))),
                )
                .children((0..100).map(|i| view().h(px(50.0)).child(text(format!("Row {i}"))))),
        )
    }

    #[test]
    fn the_wheel_scrolls_along_its_axis_and_passes_on_at_an_edge() {
        let mut app = start_linux(crate::windowed_root::<WheelAxes>());
        app.first_render().unwrap();
        let id = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            Pick::One(id) => id,
            _ => panic!("{s} is shown"),
        };
        let (page, strip, inner) = (
            id(&app, "id:page"),
            id(&app, "id:strip"),
            id(&app, "id:inner"),
        );
        // A vertical wheel over the horizontal strip scrolls the page
        // around it, not the strip.
        app.wheel("id:slide", point(px(0.0), px(30.0))).unwrap();
        assert_eq!(app.screen().scroll(strip).unwrap().x, Points::ZERO);
        assert_eq!(app.screen().scroll(page).unwrap().y, px(30.0));
        // The inner vertical view moves first, up to its end; then the page
        // around it takes the wheel.
        app.wheel("id:short", point(px(0.0), px(30.0))).unwrap();
        assert_eq!(app.screen().scroll(inner).unwrap().y, px(20.0));
        app.wheel("id:short", point(px(0.0), px(30.0))).unwrap();
        assert_eq!(app.screen().scroll(inner).unwrap().y, px(20.0));
        assert_eq!(app.screen().scroll(page).unwrap().y, px(60.0));
    }

    #[test]
    fn a_diagonal_wheel_scrolls_a_view_along_each_axis() {
        let mut app = start_linux(crate::windowed_root::<WheelAxes>());
        app.first_render().unwrap();
        let at = |app: &Headless, s: &str| match app.screen().view(&Selector::parse(s).unwrap()) {
            Pick::One(id) => {
                let scroll = app.screen().scroll(id).unwrap();
                (scroll.x, scroll.y)
            }
            _ => panic!("{s} is shown"),
        };
        // One that drifts sideways moves the page only.
        app.wheel("id:slide", point(px(5.0), px(12.0))).unwrap();
        assert_eq!(at(&app, "id:strip").0, Points::ZERO);
        assert_eq!(at(&app, "id:page").1, px(12.0));
        app.wheel("id:slide", point(px(8.0), px(3.0))).unwrap();
        assert_eq!(at(&app, "id:strip").0, px(8.0));
        assert_eq!(at(&app, "id:page").1, px(12.0));
        app.wheel("id:slide", point(px(-6.0), px(-12.0))).unwrap();
        assert_eq!(at(&app, "id:strip").0, px(2.0));
        assert_eq!(at(&app, "id:page").1, Points::ZERO);
    }

    #[component]
    fn KeyBack() -> impl IntoElement {
        let held = signal(false);
        let canceled_while_held = signal(false);
        nsh_base::dialog()
            .close_on_escape(false)
            .on_cancel(move || canceled_while_held.set(held.get()))
            .child(
                view()
                    .focusable(true)
                    .h(px(40.0))
                    .on_key_down(move |_: &KeyEvent| held.set(true))
                    .on_key_up(move |_: &KeyEvent| held.set(false)),
            )
            .child(text(move || {
                format!("cancel while held {}", canceled_while_held.get())
            }))
            .child(text(move || format!("held {}", held.get())))
    }

    #[test]
    fn a_back_attempt_precedes_the_keys_release() {
        let mut app = start_linux(crate::windowed_root::<KeyBack>());
        app.first_render().unwrap();
        app.press_key("tab").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("cancel while held true").unwrap();
        app.wait_for("held false").unwrap();
    }

    /// A Rust component's own list of rows in a selectable view, saying
    /// which rows its selection's ends are in.
    #[component]
    fn SelectedRows() -> impl IntoElement {
        let ends = signal(String::from("none"));
        let end = |e: &Option<nsh_core::element::TextSelectionEndpoint>| {
            e.as_ref()
                .map_or_else(|| String::from("-"), |e| format!("{}@{}", e.key, e.offset))
        };
        view()
            .flex_1()
            .child(
                view()
                    .selectable(true)
                    .h(px(300.0))
                    .on_text_selection_change(move |e: &nsh_core::element::TextSelectionEvent| {
                        ends.set(if e.text.is_empty() {
                            String::from("none")
                        } else {
                            format!("{} {}", end(&e.anchor), end(&e.focus))
                        });
                    })
                    .child(
                        list(50, |at| {
                            view()
                                .h(px(40.0))
                                .items_start()
                                .child(text(move || format!("Row number {}", at.index())))
                        })
                        .estimated_item_size(px(40.0))
                        .flex_1(),
                    ),
            )
            .child(text(move || format!("Ends {}", ends.get())))
    }

    /// A Rust listener hears the rows of a Rust list by their index, as a
    /// TSX list without keys names its items.
    #[test]
    fn a_rust_lists_rows_are_named_by_their_index_in_a_selection() {
        // A desktop's mouse drags select (a phone's finger scrolls).
        let mut config = EngineConfig::new(crate::windowed_root::<SelectedRows>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        // "Row number 3" is 12 characters of the test engine (7.7 points
        // each): the drag starts at its middle (offset 6) and goes back
        // 20 points (offset 3).
        app.drag(
            "Row number 3",
            point(px(-20.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
        app.wait_for("Ends 3@6 3@3").unwrap();
        // Down across rows: the focus is in the row below.
        app.drag(
            "Row number 3",
            point(px(0.0), px(40.0)),
            DragOptions::default(),
        )
        .unwrap();
        app.wait_for("Ends 3@6 4@6").unwrap();
    }

    /// A line wrapped into two texts, the second continuing the first
    /// (`continues_text`, DiffView's soft wrap), in a selectable view.
    #[component]
    fn WrappedLine() -> impl IntoElement {
        let copied = signal(String::new());
        let area = element_ref();
        view()
            .flex_1()
            .items_start()
            .child(text("Select all").on_press(move || area.select_all()))
            .child(
                view()
                    .selectable(true)
                    .element_ref(&area)
                    .on_text_selection_change(move |e: &nsh_core::element::TextSelectionEvent| {
                        copied.set(e.text.to_string());
                    })
                    .child(text("time zone "))
                    .child(text("DEFAULT now()").continues_text(true)),
            )
            .child(text(move || format!("Copied [{}]", copied.get())))
    }

    /// The selected text joins a wrapped line's parts as the platforms'
    /// copies do: with nothing between them, the space it wrapped at kept
    /// (#6110).
    #[test]
    fn a_selection_joins_a_wrapped_lines_parts() {
        let mut config = EngineConfig::new(crate::windowed_root::<WrappedLine>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app.press("Select all").unwrap();
        app.wait_for("Copied [time zone DEFAULT now()]").unwrap();
    }

    /// A gate a stalled engine waits at until the test opens it (30 s at
    /// most, so a failing test cannot hang the run).
    struct Gate {
        open: std::sync::Mutex<bool>,
        opened: std::sync::Condvar,
    }

    impl Gate {
        const fn new() -> Self {
            Self {
                open: std::sync::Mutex::new(false),
                opened: std::sync::Condvar::new(),
            }
        }

        fn wait(&self) {
            let open = self.open.lock().unwrap();
            let _ = self
                .opened
                .wait_timeout_while(open, Duration::from_secs(30), |open| !*open)
                .unwrap();
        }

        /// Opens the gate `after` from now, from another thread.
        fn open_after(&'static self, after: Duration) -> std::thread::JoinHandle<()> {
            std::thread::spawn(move || {
                std::thread::sleep(after);
                *self.open.lock().unwrap() = true;
                self.opened.notify_all();
            })
        }
    }

    /// One gate per test that stalls the engine inside a move of the clock.
    static STALLS: [Gate; 3] = [Gate::new(), Gate::new(), Gate::new()];

    /// "Stall <n>" starts a 5 ms timer that holds the engine at gate
    /// [`STALLS`]`[n]`: the next move of the clock past it stalls midway.
    #[component]
    fn StallingTimer() -> impl IntoElement {
        let mut root = view();
        for (n, gate) in STALLS.iter().enumerate() {
            root = root.child(text(format!("Stall {n}")).on_press(move || {
                set_timeout(Duration::from_millis(5), move || gate.wait());
            }));
        }
        root
    }

    fn open_stalling_timer() -> Headless {
        let mut config = EngineConfig::new(crate::windowed_root::<StallingTimer>());
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        app
    }

    /// Opens [`StallingTimer`] with stall `n`'s timer started but not due:
    /// the next move of the clock stalls at its gate.
    fn start_stalling(n: usize) -> Headless {
        let app = open_stalling_timer();
        // Pressed without a step, whose settling could move the clock past
        // the timer; the flush answers once the press ran.
        let id = app.screen().id(&format!("Stall {n}")).unwrap();
        let control = app.engine().control();
        control.dispatch_event(id, EventKind::Press, EventPayload::None);
        let (tx, rx) = crossbeam_channel::bounded(1);
        control.flush(move |_| {
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app
    }

    /// Stalls the engine on its thread (a flush's callback) until the
    /// returned sender sends, or 30 s pass.
    fn stall_engine(app: &Headless) -> crossbeam_channel::Sender<()> {
        let (release, gate) = crossbeam_channel::bounded::<()>(1);
        let (entered, stalled) = crossbeam_channel::bounded::<()>(1);
        app.engine().control().flush(move |_| {
            let _ = entered.send(());
            let _ = gate.recv_timeout(Duration::from_secs(30));
        });
        stalled.recv_timeout(Duration::from_secs(5)).unwrap();
        release
    }

    #[test]
    fn a_clock_move_withdrawn_at_its_timeout_fails_its_step_and_never_lands() {
        let mut app = open_stalling_timer();
        app.clock_wait = Duration::from_millis(50);
        let release = stall_engine(&app);
        let before = app.clock().now();
        let err = app.run_for(FRAME).unwrap_err();
        assert!(err.contains("did not take up"), "{err}");
        assert_eq!(app.clock().now(), before);
        // A wait fails the same way, counting no time it did not move.
        let err = app.next_frame(FRAME).unwrap_err();
        assert!(err.contains("did not take up"), "{err}");
        let err = app
            .wait_until("never", Duration::from_secs(5), |_| false)
            .unwrap_err();
        assert!(err.contains("did not take up"), "{err}");
        assert_eq!(app.clock().now(), before);

        // The engine comes back: the withdrawn moves never land, and the
        // next steps move the clock as asked.
        release.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(app.settle());
        assert_eq!(app.clock().now(), before);
        app.run_for(FRAME).unwrap();
        assert_eq!(app.clock().now(), before + FRAME);
        assert_eq!(app.next_frame(FRAME).unwrap(), FRAME);
        assert_eq!(app.clock().now(), before + FRAME * 2);
    }

    #[test]
    fn a_clock_move_already_taken_up_at_its_timeout_finishes_in_its_step() {
        let mut app = start_stalling(0);
        app.clock_wait = Duration::from_millis(50);
        let before = app.clock().now();
        let opener = STALLS[0].open_after(Duration::from_millis(300));
        let started = Instant::now();
        // One move, not a step that would ask again: it returns only once
        // the move it timed out on got there.
        assert!(app.advance(FRAME), "the move was withdrawn");
        let took = started.elapsed();
        assert_eq!(app.clock().now(), before + FRAME);
        opener.join().unwrap();
        assert!(
            took >= Duration::from_millis(250),
            "the move returned while it ran ({took:?})"
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(app.settle());
        assert_eq!(app.clock().now(), before + FRAME);
    }

    #[test]
    fn a_wait_whose_clock_move_never_finishes_fails_at_once() {
        let mut app = start_stalling(2);
        app.clock_wait = Duration::from_millis(50);
        app.clock_grace = Duration::from_millis(100);
        let opener = STALLS[2].open_after(Duration::from_millis(500));
        let started = Instant::now();
        let err = app
            .wait_until("never", Duration::from_secs(5), |_| false)
            .unwrap_err();
        assert!(err.contains("cannot go on"), "{err}");
        assert!(
            started.elapsed() < Duration::from_millis(450),
            "the wait went on"
        );
        opener.join().unwrap();
    }

    #[test]
    fn a_clock_move_that_never_finishes_fails_every_later_step() {
        let mut app = start_stalling(1);
        app.clock_wait = Duration::from_millis(50);
        app.clock_grace = Duration::from_millis(100);
        let opener = STALLS[1].open_after(Duration::from_millis(500));
        let err = app.run_for(FRAME).unwrap_err();
        assert!(err.contains("cannot go on"), "{err}");

        // Even once the engine finished the move, the run stays failed.
        opener.join().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(app.press("Stall 1").is_err());
        // Steps that move the clock fail at once instead of asking again,
        // or waiting for a clock that no longer moves.
        let started = Instant::now();
        let err = app.run_for(Duration::from_secs(1)).unwrap_err();
        assert!(err.contains("cannot go on"), "{err}");
        let err = app
            .wait_until("never", Duration::from_secs(5), |_| false)
            .unwrap_err();
        assert!(err.contains("cannot go on"), "{err}");
        assert!(app.next_frame(Duration::from_secs(5)).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a step kept asking or waiting"
        );
        // Nor do the other clock changes go through.
        let now = app.clock().now();
        assert!(app.fast_forward(Duration::from_secs(1)).is_err());
        assert!(app.set_system_time(std::time::SystemTime::now()).is_err());
        assert_eq!(app.clock().now(), now);
    }

    #[component]
    fn QuotedReply() -> impl IntoElement {
        let selected = signal(String::new());
        let quoted = signal(String::from("nothing"));
        view()
            .flex_1()
            .items_start()
            .child(
                view()
                    .selectable(true)
                    .on_text_selection_change(move |e: &nsh_core::element::TextSelectionEvent| {
                        selected.set(e.text.clone());
                    })
                    .child(text("alpha beta gamma")),
            )
            .child(
                view()
                    .on_press(move || quoted.set(selected.get_untracked()))
                    .child(text("Reply")),
            )
            .child(
                nsh_base::editor()
                    .test_id("editor")
                    .default_value("let x = 1;")
                    .w(px(200.0))
                    .h(px(60.0)),
            )
            .child(text("outside"))
            .child(text(move || {
                format!("Selected {}; quoted {}", selected.get(), quoted.get())
            }))
    }

    #[test]
    fn a_press_on_a_button_keeps_the_selection_it_acts_on() {
        let mut config = EngineConfig::new(crate::windowed_root::<QuotedReply>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let select = |app: &mut Headless| {
            app.drag(
                "alpha beta gamma",
                point(px(-200.0), px(0.0)),
                DragOptions::default(),
            )
            .unwrap();
        };
        let state = |app: &Headless| -> String {
            let texts = app.screen().texts();
            texts
                .into_iter()
                .find(|t| t.starts_with("Selected "))
                .unwrap()
                .to_string()
        };
        // A real click: the pointer goes down and up, a hair apart.
        let click = |app: &mut Headless, target: &str| {
            app.drag(target, point(px(1.0), px(0.0)), DragOptions::default())
                .unwrap();
        };
        select(&mut app);
        let passage = state(&app)
            .trim_start_matches("Selected ")
            .trim_end_matches("; quoted nothing")
            .to_string();
        assert!(!passage.is_empty());

        click(&mut app, "Reply");
        assert_eq!(state(&app), format!("Selected {passage}; quoted {passage}"));

        // A view that takes the keyboard, and blank space, still end it.
        click(&mut app, "text:let x = 1;");
        assert_eq!(state(&app), format!("Selected ; quoted {passage}"));
        select(&mut app);
        click(&mut app, "outside");
        assert_eq!(state(&app), format!("Selected ; quoted {passage}"));
    }

    #[component]
    fn DraggingSelection() -> impl IntoElement {
        let state = signal(String::from("none"));
        let nested_input = element_ref();
        view()
            .flex_1()
            .items_start()
            .child(
                view()
                    .selectable(true)
                    .on_text_selection_change(move |e: &nsh_core::element::TextSelectionEvent| {
                        state.set(format!("{}:{}", e.text, e.dragging));
                    })
                    .child(text("alpha beta gamma"))
                    .child(
                        input()
                            .element_ref(&nested_input)
                            .test_id("nested-input")
                            .value("inside field"),
                    ),
            )
            .child(
                view()
                    .test_id("select-from-input")
                    .on_press(move || nested_input.select_all())
                    .child(text("Select from input")),
            )
            .child(text("outside"))
            .child(text(move || format!("State {}", state.get())))
    }

    #[test]
    fn selection_drag_reports_dragging_until_release() {
        let mut config = EngineConfig::new(crate::windowed_root::<DraggingSelection>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let read_state = |app: &Headless| -> String {
            app.screen()
                .texts()
                .into_iter()
                .find(|t| t.starts_with("State "))
                .expect("state text")
                .trim_start_matches("State ")
                .to_string()
        };

        // Dragging inside a nested Input must not claim the outer selectable view.
        app.drag_and_hold(
            "id:nested-input",
            point(px(30.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
        assert_eq!(read_state(&app), "none");
        app.drop_held().unwrap();
        assert_eq!(read_state(&app), "none");

        // While the mouse is held mid-drag, dragging is true; releasing flips it to false
        // while keeping the exact same selected text.
        app.drag_and_hold(
            "alpha beta gamma",
            point(px(40.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
        let held = read_state(&app);
        let (held_text, held_dragging) = held.rsplit_once(':').unwrap();
        assert!(
            !held_text.is_empty(),
            "expected non-empty selection, got {held:?}"
        );
        assert_eq!(
            held_dragging, "true",
            "expected dragging=true while held, got {held:?}"
        );

        app.drop_held().unwrap();
        assert_eq!(
            read_state(&app),
            format!("{held_text}:false"),
            "expected dragging=false with same text after release"
        );

        app.drag("outside", point(px(20.0), px(0.0)), DragOptions::default())
            .unwrap();
        assert_eq!(read_state(&app), ":false");

        // Programmatic ref.selectAll() on the nested Input still selects the enclosing area.
        app.press("id:select-from-input").unwrap();
        assert_eq!(read_state(&app), "alpha beta gamma:false");
    }

    #[component]
    fn CompositionSubmitField() -> impl IntoElement {
        let submits = signal(0_u32);
        let events = signal(Vec::<String>::new());
        let record = move |entry: String| events.update(|log| log.push(entry));
        view()
            .child(
                input()
                    .test_id("raw")
                    .on_focus(move |_: &()| record("focus".into()))
                    .on_blur(move |_: &()| record("blur".into()))
                    .on_change(move |value: &str| record(format!("change:{value}")))
                    .on_selection_change(move |s: &nsh_core::element::Selection| {
                        record(format!("sel:{}-{}", s.start, s.end))
                    })
                    .on_composition_change(move |c: &nsh_core::element::Composition| {
                        record(if c.composing {
                            format!("comp:{}", c.text)
                        } else {
                            "comp:end".into()
                        })
                    })
                    .on_key_press(move |key: &str| record(format!("key:{key}")))
                    .on_submit(move |value: &str| {
                        record(format!("submit:{value}"));
                        submits.update(|n| *n += 1);
                    }),
            )
            .child(text(move || format!("raw={}", submits.get())))
            .child(text(move || format!("events={}", events.get().join(","))).test_id("log"))
    }

    #[test]
    fn submit_during_a_composition_commits_then_submits_like_enter() {
        let run = |os: Os, via_submit: bool| {
            let mut config = EngineConfig::new(crate::windowed_root::<CompositionSubmitField>());
            config.environment.os = os;
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            let mut app = Headless::start(config).unwrap();
            app.first_render().unwrap();
            let raw_id = app.screen().id("id:raw").unwrap();
            let read_events = |app: &Headless| {
                app.screen()
                    .texts()
                    .into_iter()
                    .find(|t| t.starts_with("events="))
                    .expect("events text")
                    .trim_start_matches("events=")
                    .to_owned()
            };
            let press_return = |app: &mut Headless| {
                if via_submit {
                    app.submit("id:raw").unwrap();
                } else {
                    app.press_key("enter").unwrap();
                }
            };

            app.type_text("id:raw", "hel").unwrap();
            app.compose("id:raw", "ni").unwrap();

            press_return(&mut app);
            let after_first = read_events(&app);
            assert_eq!(app.screen().input_text("id:raw"), Ok(Some("helni")));
            assert_eq!(app.screen().count("text:raw=0"), Ok(1));
            assert_eq!(app.screen().focused(), Some(raw_id));

            press_return(&mut app);
            let after_second = read_events(&app);
            assert_eq!(app.screen().input_text("id:raw"), Ok(Some("helni")));
            assert_eq!(app.screen().count("text:raw=1"), Ok(1));
            assert_eq!(app.screen().focused(), None);

            (after_first, after_second)
        };

        for (os, commit_suffix) in [
            (Os::MacOs, "comp:ni,sel:5-5,change:helni,comp:end"),
            (Os::Windows, "comp:ni,change:helni,sel:5-5,comp:end"),
        ] {
            let (submit_first, submit_second) = run(os, true);
            let (enter_first, enter_second) = run(os, false);

            assert_eq!(submit_first, enter_first, "{os:?}");
            assert_eq!(submit_second, enter_second, "{os:?}");
            assert!(
                submit_first.ends_with(commit_suffix),
                "{os:?}: {submit_first}"
            );
            assert_eq!(
                submit_second,
                format!("{submit_first},key:Enter,submit:helni,blur"),
                "{os:?}"
            );
        }
    }
}
