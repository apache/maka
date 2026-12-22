//! Dev-server wire protocol (WebSocket at [`WS_PATH`]).
//!
//! Control messages are JSON text frames. A bundle is sent as a
//! [`ServerMessage::Bundle`] text frame immediately followed by one binary
//! frame with the payload and, if announced, one binary frame with the
//! source map (JSON). A [`ServerMessage::Patch`] (a hot update) is framed the
//! same way and precedes the bundle of the same version.
//!
//! `nsh test --target` drives a host's app through the same connection: the
//! server's hello asks for a test session, and each [`ServerMessage::Step`]
//! (a [`TestStep`] with an id) gets one [`ClientMessage::StepDone`] with
//! that id, from the host's test agent (`nsh_testing::agent`).
//!
//! `nsh test --attach` drives the app of a development session (`nsh run`,
//! `nsh dev`) that is already running, through the same steps: it connects
//! to [`ATTACH_PATH`] from this machine with the session's token
//! ([`AttachRequest`], [`AttachReply`]), and the server hands each step to
//! the host it names. A host that takes them says so in its hello
//! (`attach`), and the server's hello tells it to keep the model of its
//! app that steps need from the first bundle on.
//!
//! Every float field decodes through `float` (`deserialize_with`): the
//! messages are internally tagged enums, which serde buffers before it
//! decodes their fields, and a serde_json built with `arbitrary_precision`
//! (which feature unification turns on in a binary that also links a crate
//! asking for it, rolldown's) buffers a number with a fraction as a map,
//! which a plain `f32` / `f64` field rejects.

use serde::{Deserialize, Serialize};

/// Protocol version; bump on incompatible changes.
pub const PROTOCOL_VERSION: u32 = 2;

/// WebSocket endpoint path.
pub const WS_PATH: &str = "/ws";

/// The endpoint `nsh test --attach` connects to (WebSocket), on loopback
/// only ([`AttachRequest`]).
pub const ATTACH_PATH: &str = "/attach";

/// Default dev-server port.
pub const DEFAULT_PORT: u16 = 8790;

/// The largest message either end takes, in one frame or many. Pasted
/// files and screenshots travel inside a single JSON message.
pub(crate) const MAX_MESSAGE_SIZE: usize = 64 << 20;

/// An extension package a development build runs on top of the app
/// (`nsh run --extension`, `docs/dev/extensions.md`): a host gives it to the
/// engine as an installed one, its module named `ext/<id>.js`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DevExtension {
    /// Its id.
    pub id: String,
    /// Its version string.
    pub version: String,
    /// Its build number.
    pub build: u64,
    /// The host API it is built for (`"1.4"`).
    pub api: String,
    /// Its module, as JS source.
    pub source: String,
    /// The source map of `source` (JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_map: Option<String>,
}

impl DevExtension {
    /// Extension `id` at `version` and `build`, built for host API `api`,
    /// its module `source`.
    pub fn new(
        id: impl Into<String>,
        version: impl Into<String>,
        build: u64,
        api: impl Into<String>,
        source: impl Into<String>,
    ) -> DevExtension {
        DevExtension {
            id: id.into(),
            version: version.into(),
            build,
            api: api.into(),
            source: source.into(),
            source_map: None,
        }
    }
}

/// A build a host runs ([`ClientMessage::Hello`]).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunningBuild {
    /// The server run it came from ([`ServerMessage::Hello`]).
    pub session: u64,
    /// Its build number.
    pub version: u64,
}

/// Messages from a dev host to the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// First message after connecting.
    Hello {
        /// [`PROTOCOL_VERSION`] of the client.
        protocol: u32,
        /// Bytecode format the host's engine can load; the server falls back
        /// to JS source when it differs from its own. Empty: the host runs
        /// JS source only (the web host).
        bytecode_version: String,
        /// Human-readable device name, shown in logs.
        device: String,
        /// What kind of host it is, for the command that installs another
        /// (`None`: a host that does not say).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        platform: Option<HostPlatform>,
        /// The UI sets the host serves, by specifier (an
        /// app's own `gallery/native`): bundles importing others are not
        /// sent to it ([`ServerMessage::CannotRun`]). `None`: a host that
        /// does not say, which gets every bundle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ui_sets: Option<Vec<String>>,
        /// The host takes test steps ([`ServerMessage::Step`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tests: bool,
        /// The host takes steps outside a test session too, from `nsh test
        /// --attach` ([`ServerMessage::Hello`]'s `attach`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        attach: bool,
        /// The build the host's app runs, when it reconnects: a server of
        /// the same run sends the hot updates it missed
        /// ([`ServerMessage::Patch`]) before the latest bundle, so the app
        /// keeps its state. `None`: a first connection, or a host that does
        /// not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        running: Option<RunningBuild>,
        /// The host asks the developer before it applies a build: it keeps
        /// updates until they choose to reload, and a change to the app's
        /// Rust code waits for its [`ClientMessage::Reload`]
        /// ([`ServerMessage::RestartReady`]). A test session's host applies
        /// each build as it comes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reload_prompt: bool,
    },
    /// The developer chose to reload a host that asked
    /// ([`ServerMessage::RestartReady`]): the server starts the session
    /// again with the app's Rust code built anew.
    Reload,
    /// The outcome of the [`ServerMessage::Step`] with this id.
    StepDone {
        /// The step's id.
        id: u64,
        /// What it gave, or why it failed.
        outcome: StepOutcome,
    },
    /// A request of a test session's app, which the test answers
    /// ([`ServerMessage::Fetch`] of the same id).
    Fetch {
        /// The request's id, chosen by the host.
        id: u64,
        /// The request.
        request: WireRequest,
    },
    /// The app no longer wants the answer to request `id`.
    FetchCancel {
        /// The request's id.
        id: u64,
    },
    /// A batch a traced test session's app applied
    /// ([`ServerMessage::TestSetup`]): its mount items, a line each, as
    /// `nsh test --trace` prints them.
    Trace {
        /// The items.
        items: Vec<String>,
    },
    /// A log line from the host (JS console or native).
    Log {
        /// Severity.
        level: LogLevel,
        /// Source, e.g. `js` or a Rust module path.
        target: String,
        /// The message.
        message: String,
    },
}

/// What kind of host a dev host is.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum HostPlatform {
    /// The Mac Catalyst host.
    MacCatalyst,
    /// A host in an iOS simulator.
    IosSimulator,
    /// A host on an iOS device.
    Ios,
    /// A host on an Android device or emulator.
    Android,
    /// The Linux (GTK) host.
    Linux,
    /// The macOS (AppKit) host.
    MacOs,
    /// The Windows host.
    Windows,
    /// The web host: a browser page the dev server serves.
    Web,
    /// The GPUI host (macOS, Windows, Linux).
    Gpui,
    /// The terminal host (macOS, Windows, Linux).
    Tui,
    /// A platform this version does not know.
    #[serde(other)]
    Other,
}

/// What a test fixes of its app's environment on a host, whatever the
/// platform reports, and the clipboard its app's calls are served from
/// (`open`'s options; [`ServerMessage::TestSetup`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TestEnvironment {
    /// The text on the test's clipboard at first: the app's clipboard calls
    /// are served from a clipboard of the test's own, never the machine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<String>,
    /// The locale, a BCP 47 tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// The time zone, an IANA name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    /// The preferred languages, BCP 47 tags, most preferred first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
    /// The hour cycle, as `Intl` names it (`h23`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hour_cycle: Option<String>,
    /// The first day of the week: 1 for Monday to 7 for Sunday.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_day_of_week: Option<u8>,
    /// The measurement system: `metric`, `us` or `uk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_system: Option<String>,
    /// The temperature unit: `celsius` or `fahrenheit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_unit: Option<String>,
    /// Whether the user asked for less motion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduced_motion: Option<bool>,
    /// The text size relative to the default (`fontScale()`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "float::option_f64"
    )]
    pub font_scale: Option<f64>,
    /// The embedding app's interface zoom (`Core::set_ui_scale`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "float::option_f64"
    )]
    pub ui_scale: Option<f64>,
    /// The safe area insets in points: top, right, bottom, left.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "float::option_f32x4"
    )]
    pub safe_area: Option<[f32; 4]>,
    /// The app runs on a manual clock standing at this wall time, in
    /// milliseconds since the Unix epoch: its time moves only as the test
    /// moves it ([`TestStep::Clock`]) and by a frame's time with each frame
    /// the platform shows, as a headless app's does.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "float::option_f64"
    )]
    pub clock: Option<f64>,
    /// The launch parameters the app reads as `host.params` (`nsh/host`):
    /// the embedding app's, which the test plays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_params: Option<serde_json::Map<String, serde_json::Value>>,
    /// Whether the app's sockets and WebSockets reach the host's network
    /// (`open`'s `network: "live"`); otherwise the host refuses them, as
    /// the test fails requests no route answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_network: Option<bool>,
    /// The idiom the app starts in, in place of the one the host measures:
    /// `"desktop"` for `open`'s desktop `platform`. Only the web's page
    /// measures one (`nsh.js`'s `idiom` option); the desktops are desktops
    /// and iOS and Android their devices whatever this says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idiom: Option<TestIdiom>,
    /// The content size in points (`[width, height]`) that the test gave
    /// `open()` when both `width` and `height` were set: on a desktop host,
    /// the app's first `WindowKind::Normal` window opens at this size
    /// instead of its `defaultSize` (unless it restores kept bounds),
    /// matching headless runs. `None` when either side was omitted.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "float::option_f32x2"
    )]
    pub viewport: Option<[f32; 2]>,
}

/// The idiom a test starts its app in ([`TestEnvironment::idiom`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TestIdiom {
    /// A desktop: a mouse that hovers, keyboard shortcuts, desktop popups
    /// and scroll bars.
    Desktop,
}

/// How a test moves its app's manual clock ([`TestEnvironment::clock`];
/// `app.clock`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum ClockChange {
    /// Moves it by `ms`, a time at a time: the timers due on the way run
    /// in order, each at its time (`clock.runFor`).
    RunFor {
        /// Milliseconds.
        ms: u64,
    },
    /// Moves it by `ms` at once, as a device waking from sleep does: the
    /// timers due meanwhile run once each (`clock.fastForward`).
    FastForward {
        /// Milliseconds.
        ms: u64,
    },
    /// Sets its wall time (`Date.now()`) without moving its timers
    /// (`clock.setSystemTime`).
    SetSystemTime {
        /// Milliseconds since the Unix epoch.
        #[serde(deserialize_with = "float::f64")]
        unix_ms: f64,
    },
    /// A test holds it from now on: only the test's explicit steps move it
    /// (`clock.pause`). The app's platform decides whether it can: one that
    /// cannot answers with an error.
    Pause,
    /// Lets the steps and the waits move it again (`clock.resume`).
    Resume,
}

/// Messages from the server to dev hosts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Reply to [`ClientMessage::Hello`].
    Hello {
        /// [`PROTOCOL_VERSION`] of the server.
        protocol: u32,
        /// This run of the server: build numbers start at 1 in each run, so
        /// a host still running a build of an earlier run tells them apart
        /// by it.
        #[serde(default)]
        session: u64,
        /// A test session: the host keeps the model of its app that steps
        /// need from the first bundle on ([`ServerMessage::Step`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        test: bool,
        /// A development session `nsh test --attach` may drive: a host
        /// that takes its steps ([`ClientMessage::Hello`]'s `attach`) keeps
        /// the model of its app from the first bundle on, as in a test
        /// session, and leaves the app as it runs (no test's setup).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        attach: bool,
        /// The developer asked for automatic reloads (`nsh run
        /// --auto-reload`): a host that asks before reloading
        /// ([`ClientMessage::Hello`]'s `reload_prompt`) applies each build
        /// as it comes instead, and the server starts the session again
        /// after a change to the app's Rust code without waiting for it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto_reload: bool,
    },
    /// What a test session's app starts with (after [`ServerMessage::Hello`],
    /// before the first bundle): the storage it finds, in place of its
    /// own. Its requests go to the test ([`ClientMessage::Fetch`]).
    TestSetup {
        /// The storage's entries.
        #[serde(default)]
        storage: Vec<(String, String)>,
        /// Trace the app (`nsh test --trace`): its engine logs each
        /// commit's timings, and the host sends each batch it applies
        /// ([`ClientMessage::Trace`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        trace: bool,
        /// What the test fixes of the app's environment, and its clipboard.
        #[serde(default)]
        environment: TestEnvironment,
    },
    /// What the test answers to the app's request `id`
    /// ([`ClientMessage::Fetch`]), a message per event, in order.
    Fetch {
        /// The request's id.
        id: u64,
        /// The event.
        reply: FetchReply,
    },
    /// A step of a test, which the host answers with a
    /// [`ClientMessage::StepDone`] of the same id.
    Step {
        /// Its id.
        id: u64,
        /// What to do.
        step: TestStep,
    },
    /// A test session's app is the host's own Rust root (`nsh.json`
    /// `"root"`, an app of Rust only), which it runs in place of a bundle.
    Root,
    /// A rebuild started.
    Building,
    /// The app's Rust code changed and its hosts are built anew: a host
    /// that asks before reloading ([`ClientMessage::Hello`]'s
    /// `reload_prompt`) keeps the app running and offers the developer to
    /// reload, which it says with [`ClientMessage::Reload`]; the server
    /// then starts its session again.
    RestartReady,
    /// The host cannot run the app: the latest bundle imports UI sets it
    /// does not serve (it was built for another app). No bundle is sent to
    /// it until one needs only what it has; the host shows `message`.
    CannotRun {
        /// The UI sets the app imports that the host does not serve.
        missing: Vec<String>,
        /// What to tell the developer: what is missing, and how to install
        /// the app's host.
        message: String,
    },
    /// The build failed; the host should show the error.
    BuildFailed {
        /// Compiler output.
        message: String,
    },
    /// A hot update from bundle `base` to bundle `version`: the next binary
    /// frame is a script (UTF-8 JS) that replaces the changed modules in
    /// place. Hosts running `base` apply it; the bundle of `version`
    /// follows either way.
    Patch {
        /// Build number after the update.
        version: u64,
        /// Build number the update applies to.
        base: u64,
        /// A second binary frame with the source map follows.
        #[serde(default)]
        source_map: bool,
    },
    /// A new bundle; the next binary frame is its payload.
    Bundle {
        /// Monotonic build number.
        version: u64,
        /// Payload format.
        format: BundleFormat,
        /// A second binary frame with the source map follows.
        #[serde(default)]
        source_map: bool,
        /// What the app declares it may reach (JSON), so development runs
        /// with the same capabilities as the release.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<String>,
        /// The app's id (`nsh.json` `"id"`), which names where it keeps its
        /// data.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app_id: Option<String>,
        /// Checked claims for URL events, also carried by development/test bundles.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        url_schemes: Vec<String>,
        /// The main window's launch-time options (`nsh.json` `"window"`,
        /// JSON): `nsh_engine::Bundle::with_main_window` reads them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
        /// The app's lifecycle (`nsh.json` `"application"`, JSON):
        /// `nsh_engine::Bundle::with_application` reads it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        application: Option<String>,
        /// The VM limits to run the app with, as an embedding app would
        /// set them (`nsh run --limits`, in `nsh_core::js::HostLimits`'
        /// syntax: `memory=128MB,call=500ms`; empty: the embedding
        /// defaults). `None`: none, as an app on its own has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limits: Option<String>,
        /// The extension packages it runs on top of the app
        /// (`nsh run --extension`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extensions: Vec<DevExtension>,
    },
}

/// A file a test pastes ([`TestStep::Paste`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TestFile {
    /// Its name.
    pub name: String,
    /// Its MIME type.
    pub mime: String,
    /// Its bytes, base64 on the wire.
    #[serde(
        serialize_with = "base64_bytes::serialize",
        deserialize_with = "base64_bytes::deserialize_or_numbers"
    )]
    pub data: Vec<u8>,
}

impl TestFile {
    /// A file named `name` of type `mime` holding `data`.
    pub fn new(name: impl Into<String>, mime: impl Into<String>, data: Vec<u8>) -> TestFile {
        TestFile {
            name: name.into(),
            mime: mime.into(),
            data,
        }
    }
}

/// The item on the test's clipboard, as [`TestStep::ClipboardItem`] answers it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TestClipboardItem {
    /// The content as plain text.
    pub text: String,
    /// The content as HTML, when written with it (`Clipboard.write`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

impl TestClipboardItem {
    /// An item holding `text` and optional `html`.
    pub fn new(text: impl Into<String>, html: Option<String>) -> TestClipboardItem {
        TestClipboardItem {
            text: text.into(),
            html,
        }
    }
}

/// Which formats picked images come in ([`TestPick::Images`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestPickFormat {
    /// Formats every browser and server takes (`nsh_core::picker::PickFormat::Compatible`).
    #[default]
    Compatible,
    /// The format the image is stored in (`nsh_core::picker::PickFormat::Current`).
    Current,
}

/// A group of file types a pick of files offers ([`TestPick::Files`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TestPickFilter {
    /// What the picker shows for it (`"Markdown"`).
    pub name: String,
    /// Its file extensions, without the dot, lower case (`"md"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

impl TestPickFilter {
    /// A filter named `name` offering `extensions`.
    pub fn new(
        name: impl Into<String>,
        extensions: impl IntoIterator<Item = impl Into<String>>,
    ) -> TestPickFilter {
        TestPickFilter {
            name: name.into(),
            extensions: extensions.into_iter().map(Into::into).collect(),
        }
    }
}

/// A pick the app asked for (`Picker.pickImages`, `Picker.pickFiles`), as
/// [`TestStep::Picks`] and [`TestStep::PendingPick`] answer it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TestPick {
    /// Images (`nsh_core::picker::Pick::Images`).
    Images {
        /// At most this many images (1 for a single pick).
        limit: u32,
        /// Longer side in device pixels to scale down to, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_dimension: Option<i32>,
        /// JPEG quality from 0 to 1, if given.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "float::option_f32"
        )]
        quality: Option<f32>,
        /// Which formats the images come in.
        #[serde(default)]
        format: TestPickFormat,
    },
    /// Files of any type (`nsh_core::picker::Pick::Files`).
    Files {
        /// At most this many files (1 for a single pick).
        limit: u32,
        /// The file types offered; empty: any file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        filters: Vec<TestPickFilter>,
        /// The largest file read, in bytes; `None` uses the default cap.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_size: Option<u64>,
    },
}

/// A file a test answers a pick with ([`TestStep::AnswerPick`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TestPickedFile {
    /// Its name.
    pub name: String,
    /// Its media type (`image/png`, `text/plain`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mime: String,
    /// Its bytes, base64 on the wire.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "base64_bytes::serialize",
        deserialize_with = "base64_bytes::deserialize_or_numbers"
    )]
    pub data: Vec<u8>,
    /// Its width in device pixels, when known (0 otherwise).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub width: i32,
    /// Its height in device pixels, when known (0 otherwise).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub height: i32,
    /// When it was last changed, in milliseconds since the Unix epoch.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "float::option_f64"
    )]
    pub last_modified_ms: Option<f64>,
    /// Its size in bytes, when not read into `data` (0 otherwise).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub len: u64,
    /// Whether the file was too large to read (`nsh_core::picker::PickedStatus::TooLarge`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub too_large: bool,
}

impl TestPickedFile {
    /// A file named `name` of type `mime` holding `data`.
    pub fn new(name: impl Into<String>, mime: impl Into<String>, data: Vec<u8>) -> TestPickedFile {
        TestPickedFile {
            name: name.into(),
            mime: mime.into(),
            data,
            ..TestPickedFile::default()
        }
    }
}

fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// A character's resolved style, as [`TestStep::SpanStyle`] answers it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct SpanStyle {
    /// Its text color, `0xRRGGBBAA`.
    pub color: u32,
    /// The color of the background a nested text's `backgroundColor` gives
    /// it.
    pub background: Option<u32>,
    /// Its font size, in points.
    pub font_size: f32,
    /// Its font weight (400 regular, 700 bold).
    pub font_weight: u16,
    /// Its line height, in points; zero for the font's natural line height.
    #[serde(default)]
    pub line_height: f32,
    /// The extra space between its characters, in points.
    #[serde(default)]
    pub letter_spacing: f32,
    /// Its `fontFamily` as the app wrote it; `None` for the system font.
    #[serde(default)]
    pub font_family: Option<String>,
    /// Whether it is italic.
    pub italic: bool,
    /// Whether it is underlined.
    pub underline: bool,
    /// Whether it is struck through.
    pub line_through: bool,
}

/// A view's style, as [`TestStep::ViewStyle`] answers it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ViewStyle {
    /// Its `backgroundColor`, `0xRRGGBBAA`; `None` when transparent.
    pub background_color: Option<u32>,
    /// Its own `opacity`.
    pub opacity: f32,
    /// The opacity it shows with: its own times every view's around it.
    pub effective_opacity: f32,
    /// The radii of its corners: top left, top right, bottom right,
    /// bottom left.
    #[serde(default)]
    pub corner_radii: [f32; 4],
    /// Its border widths: top, right, bottom, left.
    #[serde(default)]
    pub border_widths: [f32; 4],
    /// Its border colors, `0xRRGGBBAA`: top, right, bottom, left.
    #[serde(default)]
    pub border_colors: [u32; 4],
    /// Its resolved shadow layers in CSS order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub box_shadow: Vec<ViewBoxShadow>,
}

/// A resolved layer of a view's `boxShadow`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ViewBoxShadow {
    /// Horizontal offset in points.
    pub x: f32,
    /// Vertical offset in points.
    pub y: f32,
    /// Blur radius in points.
    pub blur: f32,
    /// Spread in points.
    pub spread: f32,
    /// Color as `0xRRGGBBAA`.
    pub color: u32,
    /// Whether it is drawn inside the box.
    pub inset: bool,
}

impl Default for ViewStyle {
    fn default() -> Self {
        ViewStyle {
            background_color: None,
            opacity: 1.0,
            effective_opacity: 1.0,
            corner_radii: [0.0; 4],
            border_widths: [0.0; 4],
            border_colors: [0; 4],
            box_shadow: Vec::new(),
        }
    }
}

/// Where layout placed a view, as [`TestStep::Layout`] answers it, in the
/// root's points.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ViewLayout {
    /// Its left edge.
    pub x: f32,
    /// Its top edge.
    pub y: f32,
    /// Its width.
    pub width: f32,
    /// Its height.
    pub height: f32,
    /// It or a view around it is hidden.
    pub hidden: bool,
    /// A view around it that clips cuts part or all of it.
    pub clipped: bool,
}

/// A view on screen as layout placed it, as [`TestStep::LayoutTree`]
/// answers it, in tree order (each view after its parent).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct LayoutNode {
    /// The view's id.
    pub id: u32,
    /// Its kind (`view`, `text`, `image`, `scroll`, `input`, ...).
    pub kind: String,
    /// Its `testID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_id: Option<String>,
    /// The view it is in (`1` for one at the top).
    pub parent: u32,
    /// Its left edge in the root's points.
    #[serde(deserialize_with = "float::f32")]
    pub x: f32,
    /// Its top edge in the root's points.
    #[serde(deserialize_with = "float::f32")]
    pub y: f32,
    /// Its width in points.
    #[serde(deserialize_with = "float::f32")]
    pub width: f32,
    /// Its height in points.
    #[serde(deserialize_with = "float::f32")]
    pub height: f32,
    /// It or a view around it is hidden (`visibility: hidden`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// It clips what it holds (`overflow: hidden`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clips: bool,
    /// It is a scroll view (clips its content to its bounds).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scroll: bool,
}

/// A node of the accessibility tree, as [`TestStep::Accessibility`]
/// answers it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct AccessibilityNode {
    /// Its role's JS name, `None` without one.
    pub role: Option<String>,
    /// Its `accessibilityLabel`.
    pub label: Option<String>,
    /// Its accessible name: its label, else the texts inside it.
    #[serde(default)]
    pub name: String,
    /// It takes no presses.
    pub disabled: bool,
    /// It is selected.
    pub selected: bool,
    /// `"true"`, `"false"` or `"mixed"`.
    pub checked: Option<String>,
    /// Whether it is expanded.
    pub expanded: Option<bool>,
    /// A toggle button's toggle state (`accessibilityState.pressed`):
    /// `"true"`, `"false"` or `"mixed"`; absent when it is unset.
    pub pressed: Option<String>,
    /// The ARIA token for `accessibilityState.current`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Its `accessibilityState.busy`.
    #[serde(default)]
    pub busy: bool,
    /// Its `accessibilityValue.text`.
    #[serde(default)]
    pub value: Option<String>,
    /// Its `accessibilityLevel`.
    pub level: Option<u32>,
    /// Its `accessibilityDescription`.
    pub description: Option<String>,
    /// The nodes inside it, in tree order.
    pub children: Vec<AccessibilityNode>,
}

/// A step of a test on a host's app, named as `nsh/test` names them: views
/// are found by selectors (`id:save`, `text:Add`, `role:button[Save]`), and
/// actions are native input at the view the selector names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "step", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TestStep {
    /// Waits for the app's first render, then until it is quiet.
    Ready {
        /// How long to wait for the first render, in milliseconds.
        timeout_ms: u64,
    },
    /// Presses the view (`app.press`).
    Press {
        /// The view.
        selector: String,
    },
    /// Presses the view at a point in it (`app.press`'s `position`), in
    /// points from its top left corner.
    PressAt {
        /// The view.
        selector: String,
        /// Points right of its left edge.
        #[serde(deserialize_with = "float::f32")]
        x: f32,
        /// Points below its top edge.
        #[serde(deserialize_with = "float::f32")]
        y: f32,
    },
    /// Presses the view with a non-primary mouse `button` (`app.press`'s
    /// `button`), at `x`, `y` points from its top left corner when given,
    /// else at its middle.
    PressButton {
        /// The view.
        selector: String,
        /// The mouse button (middle, back or forward).
        button: TestMouseButton,
        /// Points right of its left edge (middle when omitted).
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "float::option_f32"
        )]
        x: Option<f32>,
        /// Points below its top edge (middle when omitted).
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "float::option_f32"
        )]
        y: Option<f32>,
    },
    /// Holds a press on the view for its long press delay (`app.longPress`).
    LongPress {
        /// The view.
        selector: String,
    },
    /// Types `text` into the input (`app.type`).
    Type {
        /// The input.
        selector: String,
        /// What to type; `\n` is the return key in a single-line input.
        text: String,
    },
    /// The return key in the input (`app.submit`).
    Submit {
        /// The input.
        selector: String,
    },
    /// Empties the input (`app.clear`).
    Clear {
        /// The input.
        selector: String,
    },
    /// Scrolls the scroll view by `distance` points along its axis
    /// (`app.scroll`).
    Scroll {
        /// The scroll view.
        selector: String,
        /// Points; negative scrolls back.
        #[serde(deserialize_with = "float::f32")]
        distance: f32,
    },
    /// Drags the view: a finger (or the mouse) on its middle moves by
    /// `x`, `y` points and lifts (`app.drag`).
    Drag {
        /// The view.
        selector: String,
        /// Points rightwards.
        #[serde(deserialize_with = "float::f32")]
        x: f32,
        /// Points downwards.
        #[serde(deserialize_with = "float::f32")]
        y: f32,
        /// Total milliseconds to rest before moving (100 when omitted).
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "float::option_f64"
        )]
        hold_ms: Option<f64>,
    },
    /// Moves the mouse over the view (`app.hover`).
    Hover {
        /// The view.
        selector: String,
    },
    /// Turns a mouse wheel over the view by `x`, `y` points, with DOM's
    /// signs (`app.wheel`).
    Wheel {
        /// The view.
        selector: String,
        /// Horizontal delta in points (`deltaX`).
        #[serde(deserialize_with = "float::f32")]
        x: f32,
        /// Vertical delta in points (`deltaY`).
        #[serde(deserialize_with = "float::f32")]
        y: f32,
    },
    /// The mouse's secondary button over the view (`app.rightClick`).
    RightClick {
        /// The view.
        selector: String,
    },
    /// Pastes into the input (`app.paste`), as the user's paste does with
    /// this on the clipboard.
    Paste {
        /// The input.
        selector: String,
        /// The text (empty: none).
        text: String,
        /// The same content as HTML (empty: none).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        html: String,
        /// Files with their bytes (images).
        files: Vec<TestFile>,
        /// Local files' `file:` URLs.
        uris: Vec<String>,
    },
    /// The open context menu's actions (`app.menu`): `null` when none is.
    Menu,
    /// The text on the test's clipboard (`app.clipboard`): `null` when it
    /// holds none.
    Clipboard,
    /// The item on the test's clipboard (`app.clipboardItem`): a
    /// [`TestClipboardItem`], or `null` when it holds none.
    ClipboardItem,
    /// The embedding app sends event `name` with `data` to the app
    /// (`app.host.send`; `nsh/host`'s `host.on`), then the app settles.
    HostSend {
        /// The event.
        name: String,
        /// Its data.
        #[serde(default)]
        data: serde_json::Value,
    },
    /// The URLs the app opened (`app.openedUrls`; `openUrl` of
    /// `nsh/device`), in order: recorded, never opened.
    OpenedUrls,
    /// Chooses the open context menu's action (`app.chooseMenuItem`).
    ChooseMenuItem {
        /// Its label (a submenu's: `"Share > Mail"`).
        label: String,
    },
    /// Closes the open context menu with nothing chosen (`app.closeMenu`).
    CloseMenu,
    /// Presses a key with its modifiers, as `nsh/keymap` names it
    /// (`app.keyboard.press`).
    PressKey {
        /// The keystroke: `"mod+k"`, `"escape"`.
        keys: String,
    },
    /// Holds modifier keys down, or lets go of them, for the pointer's
    /// steps until then (`app.keyboard.down` / `up`).
    HoldKeys {
        /// The modifiers: `"mod"`, `"shift"`, `"alt"`, `"ctrl"`, `"meta"`,
        /// joined by `+`.
        keys: String,
        /// Whether they go down (else up).
        down: bool,
    },
    /// Drags as `Drag` does and keeps the pointer down
    /// (`app.dragAndHold`), until `Drop`.
    DragAndHold {
        /// What to drag.
        selector: String,
        /// Rightwards.
        #[serde(deserialize_with = "float::f32")]
        x: f32,
        /// Downwards.
        #[serde(deserialize_with = "float::f32")]
        y: f32,
        /// Total milliseconds to rest before moving (100 when omitted).
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "float::option_f64"
        )]
        hold_ms: Option<f64>,
    },
    /// Lets go of the pointer `DragAndHold` left down (`app.drop`).
    Drop,
    /// An input method composes `text` in the input (`app.compose`):
    /// marked text at the caret, in place of what it composed; empty, the
    /// composition ends with nothing committed.
    Compose {
        /// Which input.
        selector: String,
        /// What it composes.
        text: String,
    },
    /// Drops local files on a view (`app.dropFiles`).
    DropFiles {
        /// Where.
        selector: String,
        /// Their `file:` URLs.
        uris: Vec<String>,
    },
    /// Goes back as the user does (`app.back`).
    Back,
    /// Goes forward in the browser's history (`app.forward`): the web's
    /// alone, the other platforms have no forward.
    Forward,
    /// Lets the app run (`app.wait`).
    Wait {
        /// Milliseconds.
        ms: u64,
    },
    /// Moves the app's manual clock ([`TestEnvironment::clock`]), then
    /// waits until it is quiet.
    Clock {
        /// How.
        change: ClockChange,
    },
    /// Waits until a view matches, or none does (`app.waitFor`). On a
    /// manual clock ([`TestEnvironment::clock`]) the wait moves it, a
    /// display frame at a time, looking after each frame, by `timeout_ms`
    /// at most, and fails once as much real time passed too.
    WaitFor {
        /// The view.
        selector: String,
        /// Milliseconds at most.
        timeout_ms: u64,
        /// Until none matches.
        gone: bool,
    },
    /// Waits for the next batch, `timeout_ms` at most: what polling a
    /// condition waits for between looks (`app.waitUntil`).
    NextChange {
        /// Milliseconds at most.
        timeout_ms: u64,
    },
    /// What polling a condition waits for between looks on a manual clock
    /// (`app.waitUntil`): moves the clock by `ms` (a display frame), then
    /// waits for the next batch a moment; as [`TestStep::NextChange`] on
    /// the system's clock.
    NextFrame {
        /// Milliseconds the clock moves by.
        ms: u64,
    },
    /// The texts on screen, in order (`app.texts()`): a list of strings.
    /// With a selector (`app.texts(selector)`), the text each view it
    /// matches shows, one string per match in [`TestStep::Count`]'s order:
    /// what the texts on screen hold of the view and the views inside it,
    /// joined with nothing between, a text's inline views where they stand
    /// in it; untrimmed, labels and inputs' values aside.
    Texts {
        /// The selector (`None`: every text on screen). Left out of the
        /// wire when `None`, as before it was taken (`{"step":"texts"}`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
    },
    /// How many views match: a number.
    Count {
        /// The selector.
        selector: String,
    },
    /// Whether a view matches: a boolean.
    Shows {
        /// The selector.
        selector: String,
    },
    /// Whether the view takes input: a boolean.
    Enabled {
        /// The selector.
        selector: String,
    },
    /// The text of the input: a string, or null when none matches.
    Value {
        /// The selector.
        selector: String,
    },
    /// The style of the first character `selector` names
    /// (`app.spanStyle`): a [`SpanStyle`].
    SpanStyle {
        /// The selector.
        selector: String,
    },
    /// The style of the view `selector` names (`app.viewStyle`): a
    /// [`ViewStyle`], or null when none matches.
    ViewStyle {
        /// The selector.
        selector: String,
    },
    /// Where layout placed the view `selector` names (`app.layout`): a
    /// [`ViewLayout`], or null when none matches.
    Layout {
        /// The selector.
        selector: String,
    },
    /// Every view on screen as layout placed it (`app.layoutTree`): a list
    /// of [`LayoutNode`]s in tree order.
    LayoutTree,
    /// The accessibility tree (`app.accessibility`): an
    /// [`AccessibilityNode`] for the view `selector` names, or the root
    /// without one; null when none matches.
    Accessibility {
        /// The selector.
        selector: Option<String>,
    },
    /// The dialogs the app showed, in order (`app.dialogs`): a list of
    /// `nsh_core::AlertDialogRequest`s.
    Dialogs,
    /// The oldest dialog not answered yet: an `nsh_core::AlertDialogRequest`, or null.
    PendingDialog,
    /// Answers the oldest dialog not answered yet: presses its button
    /// `button`, or closes it without one.
    AnswerDialog {
        /// The button's text (`None`: close it without one).
        button: Option<String>,
    },
    /// The picks the app asked for, in order (`app.picks`): a list of
    /// [`TestPick`]s.
    Picks,
    /// The oldest pick not answered yet: a [`TestPick`], or null.
    PendingPick,
    /// Answers the oldest pick not answered yet with `files` (empty to cancel).
    AnswerPick {
        /// The files the user picked.
        #[serde(default)]
        files: Vec<TestPickedFile>,
    },
    /// A picture of the app, base64-encoded: PNG on graphical targets, UTF-8
    /// Cell JSON on the terminal target. The test's side saves these bytes.
    Screenshot,
    /// Makes the window `width` × `height` points (`app.setViewport`).
    SetViewport {
        /// Points.
        #[serde(deserialize_with = "float::f32")]
        width: f32,
        /// Points.
        #[serde(deserialize_with = "float::f32")]
        height: f32,
    },
    /// Switches the system's appearance as the app sees it
    /// (`app.setColorScheme`).
    SetColorScheme {
        /// Dark rather than light.
        dark: bool,
    },
    /// Closes the app: the host exits.
    Quit,
    /// The ids of the app's open windows, in opening order
    /// (`app.windowIds()`): an array of strings. Desktops.
    WindowIds,
    /// The state of the app's window `id` as the platform reports it
    /// (`app.window(id).state()`): a `WindowState` object, `null` while it
    /// is not open. Desktops.
    WindowState {
        /// The app's id for the window (`"main"`: the main window).
        id: String,
    },
    /// Presses the close button of the app's window `id` as the user does
    /// (`app.window(id).pressClose()`): the platform reports the press and
    /// closes the window when its `closeOnPress` lets it. Desktops.
    PressWindowClose {
        /// The app's id for the window (`"main"`: the main window).
        id: String,
    },
    /// A picture of the app's window `id` (`app.window(id).screenshot()`):
    /// PNG of its content, base64-encoded, as [`TestStep::Screenshot`] is
    /// of the main window. Desktops.
    WindowScreenshot {
        /// The app's id for the window (`"main"`: the main window).
        id: String,
    },
    /// A question about the host's model of the app or about its views,
    /// from a test agent that runs elsewhere (the web: `nsh` acts through
    /// the browser, the page knows the app).
    Scene {
        /// The question.
        query: SceneQuery,
    },
}

/// What a test agent that runs outside the host asks of it
/// ([`TestStep::Scene`]); the answers' shapes are `nsh_testing::agent`'s.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "query", rename_all = "snake_case")]
pub enum SceneQuery {
    /// The textual accessibility value of a composite input, if supplied.
    InputValueText {
        /// The input selector.
        selector: String,
    },
    /// How many batches the app applied and how long ago the last was.
    Activity,
    /// The app's errors since the last time, taken.
    TakeErrors,
    /// The one view `selector` names for a step on `target`.
    Pick {
        /// The selector.
        selector: String,
        /// What the step acts on.
        target: PickTarget,
    },
    /// The scroll views around view `id`, innermost first.
    ScrollAncestors {
        /// The view.
        id: u32,
    },
    /// The views inside scroll view `id` that take a finger's drag
    /// themselves (responders, pans), where a step's scrolling does not
    /// land.
    DragTakers {
        /// The scroll view.
        id: u32,
    },
    /// View `id`'s long press delay in milliseconds, if it says.
    LongPressDelay {
        /// The view.
        id: u32,
    },
    /// Whether scroll view `id` scrolls horizontally.
    Horizontal {
        /// The view.
        id: u32,
    },
    /// The input `selector` names.
    InputId {
        /// The selector.
        selector: String,
    },
    /// The oldest dialog was answered.
    Answered,
    /// The context menu the app shows (`Menu.popup`): its items, or `null`.
    Menu,
    /// The text on the test's clipboard, or `null`.
    Clipboard,
    /// The item on the test's clipboard ([`TestClipboardItem`]), or `null`.
    ClipboardItem,
    /// The embedding app sends event `name` with `data` to the app
    /// ([`TestStep::HostSend`]).
    HostSend {
        /// The event.
        name: String,
        /// Its data.
        #[serde(default)]
        data: serde_json::Value,
    },
    /// The URLs the app opened, in order ([`TestStep::OpenedUrls`]).
    OpenedUrls,
    /// The open context menu was chosen from or closed.
    MenuClosed,
    /// The app's storage: its entries.
    Storage,
    /// Moves the app's manual clock ([`TestStep::Clock`]).
    Clock {
        /// How.
        change: ClockChange,
    },
    /// The window's content is this size: what lies outside it, and no
    /// scroll view brings in, is not on screen.
    SetViewport {
        /// Width in points.
        #[serde(deserialize_with = "float::f32")]
        width: f32,
        /// Height in points.
        #[serde(deserialize_with = "float::f32")]
        height: f32,
    },
    /// View `id`'s bounds on screen, in points from the viewport's top left.
    Bounds {
        /// The view.
        id: u32,
    },
    /// Where characters `start..end` (UTF-16 units) of text view `id` are
    /// on screen, as [`SceneQuery::Bounds`]: their first box.
    TextBounds {
        /// The text view.
        id: u32,
        /// The first character.
        start: u32,
        /// After the last character.
        end: u32,
    },
    /// The viewport's size in points.
    Viewport,
    /// The text view showing span `id` (a nested text that takes presses)
    /// and where in its text it is: `[view, start, end]` (UTF-16 units),
    /// or `null` for a view.
    Span {
        /// The span.
        id: u32,
    },
    /// The canvas containing the node `selector` names, and its center
    /// in the canvas's coordinates: `[view, {x, y}]`, or `null` for a view.
    CanvasNode {
        /// The canvas node's selector.
        selector: String,
    },
    /// The view `selector` matches inside view `id` (a text in the button a
    /// press goes to), whose middle the press lands on, or `null` when the
    /// match is `id` itself.
    MatchInside {
        /// The step's selector.
        selector: String,
        /// The view the step acts on.
        id: u32,
    },

    /// The text input `id` holds.
    InputText {
        /// The view.
        id: u32,
    },
    /// Whether a native animation runs that ends by itself (not one
    /// looping forever).
    Animating,
    /// Where to press to answer the dialog shown: its button `button`, or
    /// outside it (`None`).
    DialogPoint {
        /// The button's text.
        button: Option<String>,
    },
}

/// An app's HTTP request, as a test session's host forwards it
/// ([`ClientMessage::Fetch`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct WireRequest {
    /// Upper-case method.
    pub method: String,
    /// Absolute URL.
    pub url: String,
    /// Header names and values, in order.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// The body (a streamed one, gathered).
    #[serde(default, with = "base64_bytes")]
    pub body: Vec<u8>,
    /// Follow redirects.
    #[serde(default)]
    pub follow_redirects: bool,
    /// The Fetch cache mode (`"no-store"`, ...; empty: `"default"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cache: String,
}

/// What a test answers to an app's request ([`ServerMessage::Fetch`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum FetchReply {
    /// The host makes the request itself, on its own network (the test
    /// lets requests through).
    Pass,
    /// The response's status and headers.
    Head {
        /// The status code.
        status: u16,
        /// Header names and values.
        headers: Vec<(String, String)>,
        /// The response's URL.
        url: String,
    },
    /// Bytes of the body, in order.
    Data {
        /// The bytes.
        #[serde(with = "base64_bytes")]
        bytes: Vec<u8>,
    },
    /// The body is complete.
    End,
    /// The request failed.
    Failed {
        /// Why.
        message: String,
    },
}

/// What answers the requests of a test session's app (the test's routes):
/// `DevServer::set_test_network`.
pub trait TestNetwork: Send + Sync {
    /// Answers `request` through `reply`, an event at a time in order, from
    /// any thread ([`FetchReply::Pass`]: the host makes it itself). The
    /// function returned cancels it.
    fn fetch(
        &self,
        request: WireRequest,
        reply: Box<dyn FnMut(FetchReply) + Send>,
    ) -> Box<dyn FnOnce() + Send>;
}

/// Bytes as base64 text in JSON.
mod base64_bytes {
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)
    }

    /// Base64 text, or the array of numbers servers sent before files
    /// travelled as base64.
    pub(super) fn deserialize_or_numbers<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<u8>, D::Error> {
        struct Bytes;

        impl<'de> serde::de::Visitor<'de> for Bytes {
            type Value = Vec<u8>;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("base64 text or an array of bytes")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Vec<u8>, E> {
                base64::engine::general_purpose::STANDARD
                    .decode(text)
                    .map_err(E::custom)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Vec<u8>, A::Error> {
                let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(byte) = seq.next_element()? {
                    bytes.push(byte);
                }
                Ok(bytes)
            }
        }

        d.deserialize_any(Bytes)
    }
}

/// Float fields, decoded whatever serde_json's features: as a number, or
/// as the map a serde_json with `arbitrary_precision` buffers a number with
/// a fraction as inside an internally tagged enum
/// (`{"$serde_json::private::Number": "390.5"}`). Encoding is serde's own:
/// a plain JSON number.
mod float {
    use std::fmt;

    use serde::{
        Deserialize, Deserializer,
        de::{self, MapAccess, Visitor},
    };

    /// The key of serde_json's buffered arbitrary-precision number.
    const NUMBER_TOKEN: &str = "$serde_json::private::Number";

    /// A number in either form.
    struct Float(f64);

    impl<'de> Deserialize<'de> for Float {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Float, D::Error> {
            // `deserialize_any`: a buffered map reaches the visitor only
            // this way (serde's `deserialize_f64` of buffered content
            // rejects anything but a number).
            d.deserialize_any(FloatVisitor)
        }
    }

    struct FloatVisitor;

    impl<'de> Visitor<'de> for FloatVisitor {
        type Value = Float;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a number")
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Float, E> {
            Ok(Float(v))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Float, E> {
            Ok(Float(v as f64))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Float, E> {
            Ok(Float(v as f64))
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Float, A::Error> {
            let key: Option<String> = map.next_key()?;
            if key.as_deref() != Some(NUMBER_TOKEN) {
                return Err(de::Error::invalid_type(de::Unexpected::Map, &self));
            }
            let text: String = map.next_value()?;
            let number = text
                .parse()
                .map_err(|_| de::Error::invalid_value(de::Unexpected::Str(&text), &self))?;
            if map.next_key::<de::IgnoredAny>()?.is_some() {
                return Err(de::Error::invalid_type(de::Unexpected::Map, &self));
            }
            Ok(Float(number))
        }
    }

    pub(super) fn f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        Float::deserialize(d).map(|f| f.0)
    }

    pub(super) fn f32<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        Float::deserialize(d).map(|f| f.0 as f32)
    }

    pub(super) fn option_f32<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        Option::<Float>::deserialize(d).map(|f| f.map(|f| f.0 as f32))
    }

    pub(super) fn option_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        Option::<Float>::deserialize(d).map(|f| f.map(|f| f.0))
    }

    pub(super) fn option_f32x2<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<[f32; 2]>, D::Error> {
        Option::<[Float; 2]>::deserialize(d).map(|f| f.map(|f| f.map(|f| f.0 as f32)))
    }

    pub(super) fn option_f32x4<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<[f32; 4]>, D::Error> {
        Option::<[Float; 4]>::deserialize(d).map(|f| f.map(|f| f.map(|f| f.0 as f32)))
    }
}

/// A non-primary mouse button pressed in a [`TestStep::PressButton`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TestMouseButton {
    /// The middle button (usually the wheel click).
    Middle,
    /// The mouse's back side button (X1).
    Back,
    /// The mouse's forward side button (X2).
    Forward,
}

impl TestMouseButton {
    /// The button's name in `nsh/test` and `--trace` output.
    pub fn name(self) -> &'static str {
        match self {
            Self::Middle => "middle",
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }
}

/// What a step acts on, which decides the view a selector names
/// ([`SceneQuery::Pick`]).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PickTarget {
    /// A press: the view, or the nearest around it that hears presses.
    Pressable,
    /// A long press.
    LongPressable,
    /// An input.
    Input,
    /// A scroll view.
    ScrollView,
    /// The view itself (a drag lands on it).
    View,
}

/// How a [`TestStep`] ended.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum StepOutcome {
    /// It was taken; `value` is what a query gives (`null` for actions).
    Done {
        /// The value.
        #[serde(default)]
        value: serde_json::Value,
    },
    /// It could not be taken, or the app threw meanwhile.
    Failed {
        /// Why, with what is on screen.
        message: String,
    },
}

/// Messages from `nsh test --attach` to the dev server, at [`ATTACH_PATH`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachRequest {
    /// First message after connecting; the server answers with
    /// [`AttachReply::Hosts`], or [`AttachReply::Refused`] and closes.
    Hello {
        /// [`PROTOCOL_VERSION`] of the client.
        protocol: u32,
        /// The development session's token, which its command keeps in a
        /// file only its user reads.
        token: String,
    },
    /// Asks host `host` ([`AttachHost::id`]) to take `step`, waiting
    /// `timeout_ms` at most; answered by an [`AttachReply::StepDone`] of
    /// the same id.
    Step {
        /// The request's id, chosen by the client.
        id: u64,
        /// The host's connection.
        host: u64,
        /// What to do.
        step: TestStep,
        /// How long the server waits for the host's outcome.
        timeout_ms: u64,
    },
}

/// Messages from the dev server to `nsh test --attach`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachReply {
    /// The hosts connected now, oldest first.
    Hosts {
        /// The hosts.
        hosts: Vec<AttachHost>,
    },
    /// The outcome of the [`AttachRequest::Step`] with this id.
    StepDone {
        /// The request's id.
        id: u64,
        /// What it gave, or why it failed.
        outcome: StepOutcome,
    },
    /// The server does not take this client: the token or the protocol
    /// differs, or the session takes no attached steps.
    Refused {
        /// Why.
        message: String,
    },
}

/// A host connected to a development session ([`AttachReply::Hosts`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct AttachHost {
    /// Its connection, which [`AttachRequest::Step`] names.
    pub id: u64,
    /// Its name, as the session's terminal shows it.
    pub device: String,
    /// What kind of host it is (`None`: a host that does not say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<HostPlatform>,
    /// Whether it takes steps ([`ClientMessage::Hello`]'s `attach`).
    #[serde(default)]
    pub steps: bool,
}

/// Format of a bundle payload.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BundleFormat {
    /// QuickJS bytecode.
    Bytecode,
    /// UTF-8 JS source.
    Source,
}

/// Log severity.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Errors.
    Error,
    /// Warnings.
    Warn,
    /// Informational.
    Info,
    /// Debugging.
    Debug,
    /// Very verbose.
    Trace,
}

impl From<log::Level> for LogLevel {
    fn from(level: log::Level) -> Self {
        match level {
            log::Level::Error => LogLevel::Error,
            log::Level::Warn => LogLevel::Warn,
            log::Level::Info => LogLevel::Info,
            log::Level::Debug => LogLevel::Debug,
            log::Level::Trace => LogLevel::Trace,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_bundles_have_no_scheme_claims_and_new_claims_round_trip() {
        let old = r#"{"type":"bundle","version":1,"format":"source"}"#;
        let message: ServerMessage = serde_json::from_str(old).unwrap();
        assert!(
            matches!(message, ServerMessage::Bundle { url_schemes, .. } if url_schemes.is_empty())
        );
        let new = r#"{"type":"bundle","version":2,"format":"source","url_schemes":["claim-test"]}"#;
        let message: ServerMessage = serde_json::from_str(new).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&serde_json::to_string(&message).unwrap())
                .unwrap()["url_schemes"],
            serde_json::json!(["claim-test"])
        );
    }

    #[test]
    fn reload_prompt_messages_are_additive() {
        // A host that asks before reloading says so; an older one does not
        // and reads as one that applies each build.
        let hello: ClientMessage = serde_json::from_str(
            r#"{"type":"hello","protocol":2,"bytecode_version":"x","device":"Mac","reload_prompt":true}"#,
        )
        .unwrap();
        assert!(matches!(
            hello,
            ClientMessage::Hello {
                reload_prompt: true,
                ..
            }
        ));
        let hello: ClientMessage = serde_json::from_str(
            r#"{"type":"hello","protocol":2,"bytecode_version":"x","device":"Mac"}"#,
        )
        .unwrap();
        assert!(matches!(
            hello,
            ClientMessage::Hello {
                reload_prompt: false,
                ..
            }
        ));
        assert_eq!(
            serde_json::to_string(&ClientMessage::Reload).unwrap(),
            r#"{"type":"reload"}"#
        );
        assert_eq!(
            serde_json::to_string(&ServerMessage::RestartReady).unwrap(),
            r#"{"type":"restart_ready"}"#
        );
        // A server that does not say keeps the prompt; one that does
        // (`nsh run --auto-reload`) turns it off.
        let hello: ServerMessage =
            serde_json::from_str(r#"{"type":"hello","protocol":2,"session":1}"#).unwrap();
        assert!(matches!(
            hello,
            ServerMessage::Hello {
                auto_reload: false,
                ..
            }
        ));
        let hello: ServerMessage =
            serde_json::from_str(r#"{"type":"hello","protocol":2,"session":1,"auto_reload":true}"#)
                .unwrap();
        assert!(matches!(
            hello,
            ServerMessage::Hello {
                auto_reload: true,
                ..
            }
        ));
    }

    #[test]
    fn wire_format_is_stable() {
        let msg = ServerMessage::Bundle {
            version: 3,
            format: BundleFormat::Bytecode,
            source_map: true,
            capabilities: None,
            app_id: None,
            url_schemes: Vec::new(),
            window: None,
            application: None,
            limits: None,
            extensions: Vec::new(),
        };
        // No declaration: the field is left out (older hosts read the same).
        assert_eq!(
            serde_json::to_string(&msg).unwrap(),
            r#"{"type":"bundle","version":3,"format":"bytecode","source_map":true}"#
        );
        let hello: ClientMessage = serde_json::from_str(
            r#"{"type":"hello","protocol":1,"bytecode_version":"x","device":"Mac"}"#,
        )
        .unwrap();
        // An older host says nothing of its platform or UI sets.
        assert!(matches!(
            hello,
            ClientMessage::Hello {
                protocol: 1,
                platform: None,
                ui_sets: None,
                ..
            }
        ));
        let hello: ClientMessage = serde_json::from_str(
            r#"{"type":"hello","protocol":2,"bytecode_version":"x","device":"Mac","platform":"vision","ui_sets":["app/native","app/charts"]}"#,
        )
        .unwrap();
        assert!(matches!(
            hello,
            ClientMessage::Hello {
                platform: Some(HostPlatform::Other),
                ui_sets: Some(sets),
                ..
            } if sets == ["app/native", "app/charts"]
        ));
    }

    #[test]
    fn clock_pause_and_resume_travel_as_their_own_changes() {
        for (change, wire) in [
            (ClockChange::Pause, r#"{"change":"pause"}"#),
            (ClockChange::Resume, r#"{"change":"resume"}"#),
        ] {
            assert_eq!(serde_json::to_string(&change).unwrap(), wire);
            assert_eq!(serde_json::from_str::<ClockChange>(wire).unwrap(), change);
            // As the clock step's change, where a host reads it.
            let step = serde_json::to_value(TestStep::Clock { change }).unwrap();
            assert_eq!(
                step["change"],
                serde_json::from_str::<serde_json::Value>(wire).unwrap()
            );
        }
    }

    #[test]
    fn attached_sessions_speak_their_own_messages() {
        let step = AttachRequest::Step {
            id: 2,
            host: 5,
            step: TestStep::Texts { selector: None },
            timeout_ms: 30_000,
        };
        assert_eq!(
            serde_json::to_string(&step).unwrap(),
            r#"{"type":"step","id":2,"host":5,"step":{"step":"texts"},"timeout_ms":30000}"#
        );
        let hosts: AttachReply = serde_json::from_str(
            r#"{"type":"hosts","hosts":[{"id":1,"device":"GPUI (macOS)","platform":"gpui","steps":true}]}"#,
        )
        .unwrap();
        let AttachReply::Hosts { hosts } = hosts else {
            panic!("{hosts:?}")
        };
        assert_eq!(
            (hosts[0].platform, hosts[0].steps),
            (Some(HostPlatform::Gpui), true)
        );
        // Hosts and servers that do not say take and send no attached steps.
        let hello: ServerMessage =
            serde_json::from_str(r#"{"type":"hello","protocol":2,"session":1}"#).unwrap();
        assert!(matches!(hello, ServerMessage::Hello { attach: false, .. }));
    }

    #[test]
    fn pasted_files_travel_as_base64() {
        let file = TestFile::new("a.png", "image/png", vec![0, 1, 254, 255]);
        let text = serde_json::to_string(&file).unwrap();
        assert_eq!(
            text,
            r#"{"name":"a.png","mime":"image/png","data":"AAH+/w=="}"#
        );
        assert_eq!(serde_json::from_str::<TestFile>(&text).unwrap(), file);
        // An older server sends the bytes as an array of numbers.
        assert_eq!(
            serde_json::from_str::<TestFile>(
                r#"{"name":"a.png","mime":"image/png","data":[0,1,254,255]}"#
            )
            .unwrap(),
            file
        );
    }

    #[test]
    fn clipboard_item_step_query_and_payload_round_trip() {
        let step = TestStep::ClipboardItem;
        let wire = serde_json::to_string(&step).unwrap();
        assert_eq!(wire, r#"{"step":"clipboard_item"}"#);
        assert_eq!(serde_json::from_str::<TestStep>(&wire).unwrap(), step);

        let scene_step = TestStep::Scene {
            query: SceneQuery::ClipboardItem,
        };
        let scene_wire = serde_json::to_string(&scene_step).unwrap();
        assert_eq!(
            scene_wire,
            r#"{"step":"scene","query":{"query":"clipboard_item"}}"#
        );
        assert_eq!(
            serde_json::from_str::<TestStep>(&scene_wire).unwrap(),
            scene_step
        );

        let plain = TestClipboardItem::new("plain", None);
        let plain_wire = serde_json::to_string(&plain).unwrap();
        assert_eq!(plain_wire, r#"{"text":"plain"}"#);
        assert_eq!(
            serde_json::from_str::<TestClipboardItem>(&plain_wire).unwrap(),
            plain
        );
        assert_eq!(
            serde_json::from_str::<TestClipboardItem>(r#"{"text":"plain","html":null}"#).unwrap(),
            plain
        );

        let rich = TestClipboardItem::new("a b", Some("<p>a <b>b</b></p>".into()));
        let rich_wire = serde_json::to_string(&rich).unwrap();
        assert_eq!(rich_wire, r#"{"text":"a b","html":"<p>a <b>b</b></p>"}"#);
        assert_eq!(
            serde_json::from_str::<TestClipboardItem>(&rich_wire).unwrap(),
            rich
        );

        assert_eq!(
            serde_json::to_string(&None::<TestClipboardItem>).unwrap(),
            "null"
        );
        assert_eq!(
            serde_json::from_str::<Option<TestClipboardItem>>("null").unwrap(),
            None
        );
    }

    #[test]
    fn picks_and_picked_files_round_trip() {
        let images = TestPick::Images {
            limit: 4,
            max_dimension: Some(1024),
            quality: Some(0.85),
            format: TestPickFormat::Current,
        };
        let encoded = serde_json::to_string(&images).unwrap();
        assert_eq!(serde_json::from_str::<TestPick>(&encoded).unwrap(), images);
        // `arbitrary_precision` buffers floats inside internally tagged enums as maps.
        let buffered = r#"{"kind":"images","limit":4,"max_dimension":1024,"quality":{"$serde_json::private::Number":"0.85"},"format":"current"}"#;
        assert_eq!(serde_json::from_str::<TestPick>(buffered).unwrap(), images);

        let files = TestPick::Files {
            limit: 2,
            filters: vec![TestPickFilter::new("Markdown", ["md", "markdown"])],
            max_size: Some(4096),
        };
        let encoded = serde_json::to_string(&files).unwrap();
        assert_eq!(serde_json::from_str::<TestPick>(&encoded).unwrap(), files);

        let mut picked = TestPickedFile::new("cat.png", "image/png", vec![0, 1, 254, 255]);
        picked.width = 12;
        picked.height = 8;
        picked.last_modified_ms = Some(1_761_475_200_000.25);
        let text = serde_json::to_string(&picked).unwrap();
        assert!(text.contains(r#""data":"AAH+/w==""#), "{text}");
        assert_eq!(
            serde_json::from_str::<TestPickedFile>(&text).unwrap(),
            picked
        );
        // Byte array fallback works here too.
        let legacy = r#"{"name":"cat.png","mime":"image/png","data":[0,1,254,255],"width":12,"height":8,"last_modified_ms":1761475200000.25}"#;
        assert_eq!(
            serde_json::from_str::<TestPickedFile>(legacy).unwrap(),
            picked
        );

        let mut too_large = TestPickedFile::new("huge.bin", "application/octet-stream", Vec::new());
        too_large.len = 9_999_999;
        too_large.too_large = true;
        let step = ServerMessage::Step {
            id: 9,
            step: TestStep::AnswerPick {
                files: vec![picked, too_large],
            },
        };
        let encoded = serde_json::to_string(&step).unwrap();
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
            step
        );

        for query in [TestStep::Picks, TestStep::PendingPick] {
            let msg = ServerMessage::Step {
                id: 10,
                step: query,
            };
            let encoded = serde_json::to_string(&msg).unwrap();
            assert_eq!(
                serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
                msg
            );
        }
    }

    /// The messages with float fields, each with fractions.
    fn messages_with_floats() -> Vec<ServerMessage> {
        let step = |step| ServerMessage::Step { id: 7, step };
        vec![
            ServerMessage::TestSetup {
                storage: vec![],
                trace: false,
                environment: TestEnvironment {
                    safe_area: Some([47.5, 0.0, 34.25, 0.1]),
                    clock: Some(1_761_475_200_000.5),
                    viewport: Some([1440.5, 900.25]),
                    ..TestEnvironment::default()
                },
            },
            step(TestStep::Scroll {
                selector: "id:list".into(),
                distance: -120.5,
            }),
            step(TestStep::Wheel {
                selector: "id:canvas".into(),
                x: -12.5,
                y: 48.25,
            }),
            step(TestStep::PressButton {
                selector: "id:tab".into(),
                button: TestMouseButton::Forward,
                x: Some(4.5),
                y: Some(6.25),
            }),
            step(TestStep::Drag {
                hold_ms: Some(600.5),
                selector: "id:knob".into(),
                x: 12.25,
                y: -0.1,
            }),
            step(TestStep::DragAndHold {
                selector: "id:row".into(),
                x: 1.25,
                y: -0.5,
                hold_ms: Some(500.25),
            }),
            step(TestStep::SetViewport {
                width: 390.5,
                height: 844.0,
            }),
            step(TestStep::Clock {
                change: ClockChange::SetSystemTime {
                    unix_ms: 1_761_475_200_000.75,
                },
            }),
            step(TestStep::AnswerPick {
                files: vec![{
                    let mut file = TestPickedFile::new("a.png", "image/png", vec![1, 2, 3]);
                    file.last_modified_ms = Some(1_761_475_200_000.25);
                    file
                }],
            }),
            step(TestStep::Scene {
                query: SceneQuery::SetViewport {
                    width: 1200.5,
                    height: 800.25,
                },
            }),
        ]
    }

    #[test]
    fn floats_round_trip() {
        for msg in messages_with_floats() {
            let text = serde_json::to_string(&msg).unwrap();
            let back: ServerMessage = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("{text} does not decode: {e}"));
            assert_eq!(back, msg, "{text}");
        }
        // Encoded as plain numbers.
        let msg = ServerMessage::Step {
            id: 1,
            step: TestStep::SetViewport {
                width: 390.5,
                height: 844.0,
            },
        };
        assert_eq!(
            serde_json::to_string(&msg).unwrap(),
            r#"{"type":"step","id":1,"step":{"step":"set_viewport","width":390.5,"height":844.0}}"#
        );
        // Optional coordinates on `PressButton` are omitted when absent.
        let middle = ServerMessage::Step {
            id: 2,
            step: TestStep::PressButton {
                selector: "id:tab".into(),
                button: TestMouseButton::Middle,
                x: None,
                y: None,
            },
        };
        let encoded = serde_json::to_string(&middle).unwrap();
        assert_eq!(
            encoded,
            r#"{"type":"step","id":2,"step":{"step":"press_button","selector":"id:tab","button":"middle"}}"#
        );
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
            middle
        );
        // Wheel deltas encode as plain numbers.
        let wheel = ServerMessage::Step {
            id: 3,
            step: TestStep::Wheel {
                selector: "id:canvas".into(),
                x: -12.5,
                y: 48.25,
            },
        };
        let encoded = serde_json::to_string(&wheel).unwrap();
        assert_eq!(
            encoded,
            r#"{"type":"step","id":3,"step":{"step":"wheel","selector":"id:canvas","x":-12.5,"y":48.25}}"#
        );
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
            wheel
        );
    }

    /// A serde_json with `arbitrary_precision` (a host's, when feature
    /// unification turns it on) buffers a number with a fraction inside an
    /// internally tagged enum as this map: the fields take it too, whatever
    /// this build's serde_json.
    #[test]
    fn floats_decode_as_arbitrary_precision_buffers_them() {
        fn buffered(value: &mut serde_json::Value) {
            match value {
                serde_json::Value::Number(n) if !n.is_u64() && !n.is_i64() => {
                    *value = serde_json::json!({ "$serde_json::private::Number": n.to_string() });
                }
                serde_json::Value::Array(items) => items.iter_mut().for_each(buffered),
                serde_json::Value::Object(map) => map.values_mut().for_each(buffered),
                _ => {}
            }
        }
        for msg in messages_with_floats() {
            let mut value = serde_json::to_value(&msg).unwrap();
            buffered(&mut value);
            let text = value.to_string();
            assert!(text.contains("$serde_json::private::Number"), "{text}");
            let back: ServerMessage = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("{text} does not decode: {e}"));
            assert_eq!(back, msg, "{text}");
        }
        // Another map is still no number.
        let odd =
            r#"{"type":"step","id":1,"step":{"step":"set_viewport","width":{"w":1},"height":2}}"#;
        assert!(serde_json::from_str::<ServerMessage>(odd).is_err());
    }

    #[test]
    fn texts_travels_with_a_selector_and_without_one_as_before() {
        let step = TestStep::Texts {
            selector: Some("id:row".into()),
        };
        let wire = serde_json::to_string(&step).unwrap();
        assert_eq!(wire, r#"{"step":"texts","selector":"id:row"}"#);
        assert_eq!(serde_json::from_str::<TestStep>(&wire).unwrap(), step);
        let all = TestStep::Texts { selector: None };
        assert_eq!(serde_json::to_string(&all).unwrap(), r#"{"step":"texts"}"#);
        for wire in [r#"{"step":"texts"}"#, r#"{"step":"texts","selector":null}"#] {
            assert_eq!(serde_json::from_str::<TestStep>(wire).unwrap(), all);
        }
    }

    #[test]
    fn layout_tree_and_layout_nodes_round_trip() {
        let step = ServerMessage::Step {
            id: 9,
            step: TestStep::LayoutTree,
        };
        let wire = serde_json::to_string(&step).unwrap();
        assert_eq!(
            wire,
            r#"{"type":"step","id":9,"step":{"step":"layout_tree"}}"#
        );
        assert_eq!(serde_json::from_str::<ServerMessage>(&wire).unwrap(), step);

        let plain = LayoutNode {
            id: 2,
            kind: "view".into(),
            test_id: None,
            parent: 1,
            x: 0.0,
            y: 0.0,
            width: 390.0,
            height: 844.0,
            hidden: false,
            clips: false,
            scroll: false,
        };
        let plain_wire = serde_json::to_string(&plain).unwrap();
        assert_eq!(
            plain_wire,
            r#"{"id":2,"kind":"view","parent":1,"x":0.0,"y":0.0,"width":390.0,"height":844.0}"#
        );
        assert_eq!(
            serde_json::from_str::<LayoutNode>(&plain_wire).unwrap(),
            plain
        );

        let rich = LayoutNode {
            id: 4,
            kind: "scroll".into(),
            test_id: Some("list".into()),
            parent: 2,
            x: 12.5,
            y: -4.25,
            width: 320.75,
            height: 400.5,
            hidden: true,
            clips: true,
            scroll: true,
        };
        let rich_wire = serde_json::to_string(&rich).unwrap();
        assert_eq!(
            serde_json::from_str::<LayoutNode>(&rich_wire).unwrap(),
            rich
        );

        // Fractional floats decode when buffered by serde_json's
        // `arbitrary_precision` feature too.
        let buffered = r#"{
            "id": 4,
            "kind": "scroll",
            "test_id": "list",
            "parent": 2,
            "x": {"$serde_json::private::Number": "12.5"},
            "y": {"$serde_json::private::Number": "-4.25"},
            "width": {"$serde_json::private::Number": "320.75"},
            "height": {"$serde_json::private::Number": "400.5"},
            "hidden": true,
            "clips": true,
            "scroll": true
        }"#;
        assert_eq!(serde_json::from_str::<LayoutNode>(buffered).unwrap(), rich);
    }

    #[test]
    fn test_environment_viewport_is_optional_and_additive() {
        let default_msg = ServerMessage::TestSetup {
            storage: vec![],
            trace: false,
            environment: TestEnvironment::default(),
        };
        let encoded = serde_json::to_string(&default_msg).unwrap();
        assert!(!encoded.contains("viewport"), "{encoded}");

        // An older server omitting `viewport` decodes with `viewport: None`.
        let legacy = r#"{"type":"test_setup","storage":[],"environment":{}}"#;
        assert_eq!(
            serde_json::from_str::<ServerMessage>(legacy).unwrap(),
            default_msg
        );

        let sized = ServerMessage::TestSetup {
            storage: vec![],
            trace: false,
            environment: TestEnvironment {
                viewport: Some([900.0, 600.0]),
                ..TestEnvironment::default()
            },
        };
        let encoded = serde_json::to_string(&sized).unwrap();
        assert!(encoded.contains(r#""viewport":[900.0,600.0]"#), "{encoded}");
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
            sized
        );
    }
}

#[cfg(test)]
#[path = "tests/protocol_drag.rs"]
mod drag_tests;
