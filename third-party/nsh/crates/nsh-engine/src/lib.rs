//! The engine thread of one surface.
//!
//! The engine owns a [`nsh_core::Core`] on a dedicated thread and runs one
//! app ([`App`]): a Rust app's root component, or a JS bundle in a QuickJS
//! VM (`nsh_js::Host`, feature `js-core`; `js` adds the standard modules
//! `zlib` and `crypto`). Each wake-up (input event, timer,
//! resize) runs the app's code (component tasks; JS and its microtasks),
//! applies what JS committed, lays out, and hands one [`MountBatch`] to the
//! platform through a [`MountSink`]. The platform thread never blocks on
//! the engine.

#[cfg(all(feature = "browser", target_arch = "wasm32", not(feature = "js-core")))]
pub mod browser;

mod access;
mod app_directory;
mod cache;
#[cfg(not(target_arch = "wasm32"))]
mod chunks;
mod error;
#[cfg_attr(not(feature = "shader"), path = "gpu_off.rs")]
pub mod gpu;
// Where shader frames go: read back, or on surfaces the backend shows.
#[cfg(feature = "shader")]
mod frames;
mod host_channel;
mod host_profile;
mod local_storage;
#[cfg(not(target_arch = "wasm32"))]
pub mod logging;
#[cfg(feature = "net")]
pub mod net;
pub mod perf;
pub mod plugin_surface;
mod script;
#[cfg_attr(not(feature = "shader"), path = "shader_off.rs")]
pub mod shader;
mod shader_frame;
#[cfg(all(feature = "shader", any(target_vendor = "apple", windows)))]
#[cfg_attr(windows, path = "shader_surfaces_windows.rs")]
mod shader_surfaces;
#[cfg(not(target_arch = "wasm32"))]
mod storage;
#[cfg(feature = "js-core")]
mod symbolicate;
#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
pub mod updates;
#[cfg(feature = "shader")]
mod vulkan_guard;

// The typed API check (docs/dev/geometry.md, "Typed API"): the scan is
// nsh-core's; this crate's lists are `unitless.txt` and `untyped.txt`.
#[cfg(test)]
#[path = "../../nsh-core/src/geometry/unit_scan.rs"]
mod unit_scan;

#[cfg(test)]
#[test]
fn public_api_is_typed() {
    unit_scan::check(std::path::Path::new(env!("CARGO_MANIFEST_DIR")), &[]);
}

use std::{
    io,
    mem::ManuallyDrop,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

pub use app_directory::app_dir_name;
#[cfg(not(target_arch = "wasm32"))]
pub use chunks::{ChunkLoad, ChunkLoader, ChunkSource};
use crossbeam_channel::{Receiver, Sender};
pub use host_profile::HOST_PARTS;
#[cfg(feature = "js-core")]
pub use host_profile::host_profile;
pub use local_storage::local_storage_prefix;
use nsh_core::{
    ApplyError, Core, EdgeInsets, EventKind, EventPayload, ListBind, MountBatch, NodeId, Op,
    PayloadValue, TextEngine,
    element::{JsEvent, header::MenuLifetime},
    platform::content_type,
    time::Instant,
};
pub use nsh_core::{
    JsonValue,
    access::{Access, Capabilities},
    element::{EngineContext, Root, Tokens},
    geometry::{self, Bounds, Edges, Point, Points, Size},
    js::{HostLimits, Limits},
    main_thread::MainThreadTask,
    platform::{
        ColorScheme, DatePattern, Environment, FetchEvent, FetchOp, HostEnvironment, HourCycle,
        HttpBody, HttpCache, HttpHead, HttpRequest, Idiom, Languages, Lifecycle, Locale,
        LocaleSettings, MeasurementSystem, Os, TemperatureUnit, TimeZone, Weekday,
    },
    storage::{StorageBackend, StorageChange},
    time::Clock,
};
#[cfg(feature = "js-core")]
pub use nsh_js::BYTECODE_VERSION;
#[cfg(feature = "js-core")]
#[doc(hidden)]
pub use nsh_js::with_inline_root;
#[cfg(feature = "js-core")]
#[doc(hidden)]
pub use nsh_js::{CoverageSink, CoverageSnapshot};
/// Signed packages, release-key certificates, revocations and trust stores.
#[cfg(feature = "js-core")]
pub use nsh_package as package;
use rustc_hash::FxHashMap;
#[cfg(not(target_arch = "wasm32"))]
pub use storage::{FileStorage, resolve_data_dir, support_dir};

pub use crate::{
    cache::{ByteSize, CacheLocation, CacheOptions, CachePolicy},
    error::{AppError, AppErrorKind, PackageInfo},
    host_channel::{
        HostCall, HostChannel, HostReply, HostSender, HostSenderClosed, OpenUrlRequest,
    },
};
use crate::{
    host_channel::HostRefusal,
    script::{NetworkQueue, RequestId, Script},
};

#[cfg(not(target_arch = "wasm32"))]
/// Stack size of the engine thread. QuickJS recursion (and deep Solid
/// component trees) needs more than the 512 KiB default of secondary
/// threads on Apple platforms.
const ENGINE_STACK_SIZE: usize = 8 * 1024 * 1024;

/// How often the performance monitor is read for `perfStats()` while it
/// measures.
const PERF_STATS_INTERVAL: Duration = Duration::from_secs(1);
/// How often the performance monitor reads what the app holds (a walk of
/// the JS heap) when no idle collection read it: an app that only changes
/// what its nodes show collects nothing.
const PERF_MEMORY_INTERVAL: Duration = IDLE_GC_LONGEST;
/// Minimum time between idle cycle collections. QuickJS frees acyclic
/// garbage immediately; only cycles (such as detached node subtrees, whose
/// parent/child links reference each other) wait for the collector. The
/// engine collects only after commits that made or detached nodes
/// ([`State::nodes_changed_since_gc`]): other garbage holds no native view
/// and is left to QuickJS's own collections, which run as the heap grows.
const IDLE_GC_INTERVAL: Duration = Duration::from_secs(1);

/// How long the engine has had nothing to do (no message, no timer due)
/// before an idle collection: a collection walks every object of the VM,
/// tens of milliseconds for an app holding a lot of data, so it waits for
/// a pause rather than land between the turns of a paste held down or of
/// work done in slices on timers. An engine never quiet that long (a
/// timer every few frames) still collects every [`IDLE_GC_LONGEST`].
const IDLE_GC_QUIET: Duration = Duration::from_millis(300);

/// The longest time between idle collections, quiet or not.
const IDLE_GC_LONGEST: Duration = Duration::from_secs(5);

/// Maximum backoff when repeated collections cannot free cached unparented nodes.
const IDLE_GC_MAX_BACKOFF: Duration = Duration::from_secs(60);

/// The longest time between idle collections while the engine answers one
/// display frame after another ([`Message::paces_frames`]: an animation, a
/// frame callback every frame, a scroll or a drag): a collection there
/// costs frames, one per [frame budget] it takes, so it waits for them to
/// stop (then [`IDLE_GC_QUIET`]) up to this long.
/// Detached subtrees keep their views until then.
///
/// [frame budget]: nsh_core::time::FRAME
const IDLE_GC_LONGEST_ANIMATING: Duration = Duration::from_secs(30);

/// How much the JS heap must grow after an idle collection before one runs
/// between display frames: a collection there walks the whole heap (about
/// 12 ms for 300k objects), and a heap that has not grown holds no garbage
/// worth that frame, since acyclic garbage is already freed by reference
/// counting. The larger of this and an eighth of the heap.
const IDLE_GC_ANIMATING_GROWTH: u64 = 1 << 20;

/// The longest an animation that never stops may put off an idle
/// collection whose heap has not grown: cycles holding detached native
/// views weigh little in the JS heap.
const IDLE_GC_ANIMATING_CEILING: Duration = Duration::from_secs(300);

/// How long after a display frame frames still count as continuous: a few
/// frames at 60 Hz, so a frame skipped under load does not end it.
const ANIMATING_GAP: Duration = Duration::from_millis(100);

/// Appends what a host handed over to the engine's op queue and its runs,
/// which move to where the ops now are.
#[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
pub(crate) fn append_taken(
    out: &mut Vec<Op>,
    runs: &mut Vec<std::ops::Range<usize>>,
    taken: nsh_core::TakenOps,
) {
    let base = out.len();
    runs.extend(taken.runs.into_iter().map(|r| base + r.start..base + r.end));
    if out.is_empty() {
        *out = taken.ops;
    } else {
        out.extend(taken.ops);
    }
}

/// How long the loop goes on taking messages already queued before it turns
/// ([`drive`]): what arrived together is coalesced into one turn, but a
/// stream of messages each handled more slowly than the next arrives, so
/// that the queue never empties, no longer holds the turn off (its timers,
/// its commit, its collection) for as long as the stream lasts.
#[cfg(not(target_arch = "wasm32"))]
const COALESCE_LONGEST: Duration = nsh_core::time::FRAME;

/// The shortest time between two deliveries of mouse motion: a frame at
/// 120 Hz. Mice report moves far more often (up to 1000 Hz), and a handler
/// that redraws a crosshair needs no more than one per frame.
const MOUSE_MOVE_INTERVAL: Duration = Duration::from_millis(8);

/// The app an engine runs.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "one app per surface; keep the public constructor API without allocation"
)]
pub enum App {
    /// A Rust app: its root component, mounted as the surface's content.
    Rust(Root),
    /// A JS app (feature `js-core`).
    Js(Bundle),
}

impl From<Bundle> for App {
    fn from(bundle: Bundle) -> Self {
        App::Js(bundle)
    }
}

/// Give a desktop development host's app only its own arguments. The
/// platform copies the launch into the standalone engine's context.
#[doc(hidden)]
pub fn dev_launch(args: impl Iterator<Item = String>) -> nsh_core::element::EngineContextGuard {
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    EngineContext::default()
        .with(nsh_core::single_instance::SecondInstance::new(
            args.collect(),
            cwd,
        ))
        .enter()
}

/// Only the standalone desktop app owns the launch. An embedded view
/// mounts a plain JS root in itself rather than an implicit main window
/// (#3514, #4143), and must never see its host's command line.
#[doc(hidden)]
pub fn desktop_context(standalone: bool) -> EngineContext {
    use nsh_core::single_instance::SecondInstance;

    let context = EngineContext::default();
    if standalone {
        let launch = nsh_core::element::engine_context::<SecondInstance>()
            .as_deref()
            .cloned()
            .unwrap_or_else(SecondInstance::current);
        return context.with(launch);
    }
    #[cfg(feature = "js-core")]
    let context = with_inline_root(context);
    context
}

impl App {
    /// The app's id (`nsh.json` `"id"`), when it carries one.
    pub fn app_id(&self) -> Option<&str> {
        match self {
            App::Rust(root) => root.app_id_ref(),
            App::Js(bundle) => bundle.app_id.as_deref(),
        }
    }

    /// The main window's launch options (`nsh.json` `"window"`): a JS app's
    /// bundle's ([`Bundle::main_window`]), a Rust app's root's
    /// ([`nsh_core::element::Root::main_window`]). Runners open the main
    /// window by them.
    pub fn main_window(&self) -> Option<&nsh_core::desktop::MainWindowOptions> {
        match self {
            App::Rust(root) => root.main_window_ref(),
            App::Js(bundle) => bundle.main_window.as_ref(),
        }
    }

    /// The app's lifecycle options (`nsh.json` `"application"`): a Rust
    /// app root's ([`nsh_core::element::Root::application`]), a bundle's
    /// ([`Bundle::application`]).
    pub fn application(&self) -> Option<&nsh_core::desktop::ApplicationOptions> {
        match self {
            App::Rust(root) => root.application_ref(),
            App::Js(bundle) => bundle.application.as_ref(),
        }
    }

    /// The app as it was built: a Rust app root's
    /// ([`nsh_core::element::Root::app_info`]); `None` for a JS app, whose
    /// VM reports its own (`appInfo()`).
    pub fn app_info(&self) -> Option<&nsh_core::platform::AppInfo> {
        match self {
            App::Rust(root) => root.app_info_ref(),
            App::Js(_) => None,
        }
    }

    /// The URL schemes the app claims (`nsh.json` `schemes`): those of
    /// [`App::links`].
    pub fn url_schemes(&self) -> &[String] {
        self.links().schemes()
    }

    /// The links the app claims (`nsh.json` `schemes` and `links`): the
    /// links the core lets through (`nsh_core::url_scheme`).
    pub fn links(&self) -> &nsh_core::url_scheme::AppLinks {
        match self {
            App::Rust(root) => root.links_ref(),
            App::Js(bundle) => &bundle.links,
        }
    }
}

impl From<Root> for App {
    fn from(root: Root) -> Self {
        App::Rust(root)
    }
}

/// An app bundle: its code plus, in development, a source map.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Bundle {
    /// The code.
    pub code: BundleCode,
    /// Source map (JSON) used to show app source locations in stack traces.
    pub source_map: Option<Arc<str>>,
    /// Path to a sibling `bundle.js.map` recorded by [`Bundle::read_trusted`]
    /// and read lazily only if stack trace symbolication needs it.
    pub(crate) source_map_path: Option<std::path::PathBuf>,
    /// What the code may do.
    pub policy: Policy,
    /// What relative request URLs resolve against (the page's URL on the
    /// web); `None`: they are invalid.
    pub base_url: Option<Arc<str>>,
    /// The chunks of a split bundle that come with it (`import()` loads
    /// them without asking the platform); those missing are asked of
    /// [`MountSink::load_chunk`]. Shared by the bundle's clones.
    pub chunks: Arc<Vec<Chunk>>,
    /// The app's id (`nsh.json` `"id"`; a signed package's verified one):
    /// it names where the app keeps its data (`nsh/storage`).
    pub app_id: Option<String>,
    /// The links the app claims (`nsh.json` `schemes` and `links`, a
    /// packaged app's `app.json`): the URLs of its schemes and the `https`
    /// URLs of its web links its engine lets through. Read from the app's
    /// own resources, never from its code; none for a signed package, whose
    /// embedding app owns them.
    pub links: nsh_core::url_scheme::AppLinks,
    /// Trusted filesystem anchors selected by the native host, never decoded
    /// from application code, its manifest or a development server message.
    /// Missing anchors deny relative and corresponding placeholder grants.
    pub system_paths: nsh_core::access::TrustedPaths,
    /// The signed package the bundle came from ([`Bundle::from_package`]),
    /// named in the app's errors ([`AppError::package`]).
    pub package: Option<Arc<PackageInfo>>,
    /// The update configuration `nsh/updater` reads (`nsh-updater.json`,
    /// as `nsh package` wrote it), from the installed app's own resources;
    /// `None`: the file among the app's assets, if any. A packaged app
    /// running a newer package of its code sets the shipped one
    /// (`updates::launch`).
    pub updater_config: Option<Arc<[u8]>>,
    /// Told how the app fares, while it has not proved it runs: a package
    /// of a packaged app's code running for the first time
    /// (`updates::launch`).
    pub trial: Option<Arc<dyn Trial>>,
    /// The main window's launch-time options (`nsh.json` `"window"`, an
    /// app's `app.json`, the dev server's app info): runners read them
    /// before they make the window; the engine sends their attributes to
    /// the first window.
    pub main_window: Option<nsh_core::desktop::MainWindowOptions>,
    /// The app's lifecycle options (`nsh.json` `"application"`, an app's
    /// `app.json`, the dev server's app info): the engine sets the quit
    /// policy before the app's code runs.
    pub application: Option<nsh_core::desktop::ApplicationOptions>,
    /// The extensions that run beside the app's code, in id order
    /// (`updates::launch`): each one's code is the module `ext/<id>.js`,
    /// which the app activates (`nsh/extensions`).
    #[cfg(feature = "js-core")]
    pub extensions: Vec<LaunchedExtension>,
    /// Extensions installed but not run (another host API, a newer
    /// runtime, more capabilities than the app's): `nsh/extensions` lists
    /// them.
    #[cfg(feature = "js-core")]
    pub unloaded_extensions: Vec<UnloadedExtension>,
    /// The requirements of the signed package the bundle came from
    /// ([`Bundle::from_package`]): an engine whose UI sets do not meet them
    /// ([`host_profile()`]) runs none of its code and reports why.
    #[cfg(feature = "js-core")]
    pub(crate) requirements: Option<Arc<nsh_package::Requirements>>,
    #[cfg(feature = "js-core")]
    coverage: Option<CoverageSink>,
    #[cfg(feature = "js-core")]
    space_bridge: Option<SpaceBridgeHandle>,
    #[cfg(feature = "js-core")]
    on_ready: Option<ReadyCallback>,
}

#[cfg(feature = "js-core")]
#[derive(Clone)]
struct SpaceBridgeHandle(Arc<dyn nsh_core::space_bridge::SpaceBridgeSink>);

#[cfg(feature = "js-core")]
impl std::fmt::Debug for SpaceBridgeHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SpaceBridgeHandle")
    }
}

#[cfg(feature = "js-core")]
#[derive(Clone)]
struct ReadyCallback(Arc<dyn Fn() + Send + Sync>);

#[cfg(feature = "js-core")]
impl std::fmt::Debug for ReadyCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReadyCallback")
    }
}

/// The code of an extension: as a bundle's.
#[cfg(feature = "js-core")]
pub type ExtensionCode = BundleCode;

/// An extension the app runs ([`Bundle::extensions`]): verified for this
/// app, its host API and this runtime.
#[cfg(feature = "js-core")]
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct LaunchedExtension {
    /// Its id (one path segment): its module is `ext/<id>.js`, its assets
    /// `asset:/ext/<id>/…`.
    pub id: String,
    /// Its version.
    pub version: String,
    /// Its build.
    pub build: u64,
    /// The host API it was built for.
    pub api: nsh_package::ApiVersion,
    /// Its code: bytecode from a verified package, or source.
    pub code: ExtensionCode,
    /// Its source map, for stack traces.
    pub source_map: Option<Arc<str>>,
    /// A directory holding its assets as `ext/<id>/…`, to look in after
    /// the app's own (`AssetBase::Directories`); `None`: it has none.
    pub assets: Option<std::path::PathBuf>,
    /// Set while it has not proved it runs: told `healthy` when the app
    /// is, `failed` when its activation throws or a fatal error is its.
    /// Either acts on this extension's files only.
    pub trial: Option<Arc<dyn Trial>>,
}

#[cfg(feature = "js-core")]
impl LaunchedExtension {
    /// An extension a development server sends with the app (`nsh run
    /// --extension`): its module as source, its files served with the app's,
    /// on no trial. `None` when `api` is not `MAJOR.MINOR`.
    pub fn development(
        id: impl Into<String>,
        version: impl Into<String>,
        build: u64,
        api: &str,
        source: String,
        source_map: Option<String>,
    ) -> Option<LaunchedExtension> {
        Some(LaunchedExtension {
            id: id.into(),
            version: version.into(),
            build,
            api: api.parse().ok()?,
            code: BundleCode::Source(source),
            source_map: source_map.map(Arc::from),
            assets: None,
            trial: None,
        })
    }
}

#[cfg(feature = "js-core")]
impl Default for BundleCode {
    fn default() -> Self {
        BundleCode::Source(String::new())
    }
}

/// Why an installed extension does not run ([`Bundle::unloaded_extensions`]).
#[cfg(feature = "js-core")]
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct UnloadedExtension {
    /// Its id.
    pub id: String,
    /// Its version.
    pub version: String,
    /// Its build.
    pub build: u64,
    /// The host API it was built for.
    pub api: nsh_package::ApiVersion,
    /// Why it does not run.
    pub reason: String,
}

/// How long an app on [`Bundle::trial`] runs past its first frame without
/// a fatal error, its engine and the platform's main thread still running,
/// to be healthy.
pub const TRIAL_PERIOD: Duration = Duration::from_secs(10);

/// A run on trial ([`Bundle::trial`]): the engine tells it once whether
/// the app is healthy or failed (later calls are its to ignore). A crash
/// of the process tells it nothing, nor does an engine or a main thread
/// that hangs.
pub trait Trial: Send + Sync + std::fmt::Debug + 'static {
    /// The app ran [`TRIAL_PERIOD`] past its first frame, or its engine
    /// stopped after the first frame, without a fatal error. Past the
    /// period, the engine queues a task for the platform's main thread and
    /// calls it once that task has run, so both still run work. It is
    /// called on the engine thread.
    fn healthy(&self);
    /// The app did not start, or its VM was stopped ([`AppError::is_fatal`]).
    fn failed(&self, error: &AppError);
}

/// A chunk of a split bundle (`nsh_bundler::Chunk`): app code that
/// `import()` loads on demand.
#[derive(Debug, Clone)]
pub struct Chunk {
    /// Its id (`Screen.js`), as the bundle imports it.
    pub id: String,
    /// The code.
    pub code: BundleCode,
    /// Source map (JSON), for stack traces.
    pub source_map: Option<Arc<str>>,
    /// The directory used by this module's imported images and fonts.
    pub asset_base: Option<Arc<str>>,
}

impl Chunk {
    /// A chunk as JS source.
    pub fn source(id: impl Into<String>, code: String) -> Self {
        Self {
            id: id.into(),
            code: BundleCode::Source(code),
            source_map: None,
            asset_base: None,
        }
    }

    /// A chunk as bytecode (`nsh_js::compile_chunk_bytecode`).
    ///
    /// # Safety
    ///
    /// As [`Bundle::bytecode`].
    pub unsafe fn bytecode(id: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            id: id.into(),
            code: BundleCode::Bytecode(bytes),
            source_map: None,
            asset_base: None,
        }
    }

    /// Attaches a source map.
    pub fn with_source_map(mut self, map: impl Into<Arc<str>>) -> Self {
        self.source_map = Some(map.into());
        self
    }

    /// Gives this module's imported assets a directory of their own.
    pub fn with_asset_base(mut self, base: impl Into<Arc<str>>) -> Self {
        self.asset_base = Some(base.into());
        self
    }
}

/// What a bundle's code may do.
#[derive(Debug, Clone)]
pub struct Policy {
    /// Run without `eval`, the function constructors and writable shared
    /// prototypes (see `nsh_js::HostOptions::harden`). On by default; off for
    /// development bundles.
    pub harden: bool,
    /// What the app declared (`nsh.json` `capabilities`); `None`: no
    /// declaration, everything.
    pub declared: Option<Capabilities>,
    /// What the embedding app grants at most; `None`: whatever the app
    /// declared.
    pub granted: Option<Capabilities>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            harden: true,
            declared: None,
            granted: None,
        }
    }
}

impl Policy {
    /// Development bundles: `eval` and friends stay (debugging); the
    /// capabilities are still enforced, so a missing one shows during
    /// development.
    pub fn development() -> Self {
        Self {
            harden: false,
            ..Self::default()
        }
    }

    /// What the app may reach under this policy.
    pub fn access(&self) -> Access {
        Access {
            declared: self.declared.clone().unwrap_or_else(Capabilities::all),
            granted: self.granted.clone(),
        }
    }
}

/// The code of a bundle.
#[derive(Debug, Clone)]
pub enum BundleCode {
    /// QuickJS bytecode from `nsh_js::compile_bytecode`.
    Bytecode(Vec<u8>),
    /// JS source; slower to start than bytecode.
    Source(String),
    /// Untrusted `<PluginSurface>` JS source verified, compiled under sandbox
    /// limits, and cached locally on the child engine thread.
    PluginSource {
        /// JavaScript module source text (never precompiled bytecode).
        source: String,
        /// Optional expected 64-hex SHA-256 digest (optional `sha256:` prefix).
        content_hash: Option<String>,
    },
}

impl Default for Bundle {
    fn default() -> Self {
        Self::source(String::new())
    }
}

impl Bundle {
    /// A bytecode bundle.
    ///
    /// # Safety
    ///
    /// `bytes` must be bytecode from `nsh_js::compile_bytecode` for this
    /// runtime's `BYTECODE_VERSION`, from a trusted source: QuickJS does not
    /// validate bytecode, and loading crafted bytecode corrupts memory. Trusted
    /// are the app's own signed resources, a development server the developer
    /// pointed the host at, and verified packages ([`Bundle::from_package`]).
    pub unsafe fn bytecode(bytes: Vec<u8>) -> Self {
        Self {
            code: BundleCode::Bytecode(bytes),
            source_map: None,
            source_map_path: None,
            #[cfg(feature = "js-core")]
            coverage: None,
            #[cfg(feature = "js-core")]
            space_bridge: None,
            #[cfg(feature = "js-core")]
            on_ready: None,
            policy: Policy::default(),
            base_url: None,
            chunks: Arc::default(),
            app_id: None,
            links: nsh_core::url_scheme::AppLinks::default(),
            system_paths: nsh_core::access::TrustedPaths::default(),
            package: None,
            updater_config: None,
            trial: None,
            main_window: None,
            application: None,
            #[cfg(feature = "js-core")]
            extensions: Vec::new(),
            #[cfg(feature = "js-core")]
            unloaded_extensions: Vec::new(),
            #[cfg(feature = "js-core")]
            requirements: None,
        }
    }

    /// An untrusted `<PluginSurface>` JS source bundle compiled locally on
    /// the child engine thread under sandbox limits and process-local caching.
    pub fn plugin_source(source: String, content_hash: Option<String>) -> Self {
        let mut bundle = Self::source(String::new());
        bundle.code = BundleCode::PluginSource {
            source,
            content_hash,
        };
        bundle
    }

    /// A JS source bundle.
    pub fn source(code: String) -> Self {
        Self {
            code: BundleCode::Source(code),
            source_map: None,
            source_map_path: None,
            #[cfg(feature = "js-core")]
            coverage: None,
            #[cfg(feature = "js-core")]
            space_bridge: None,
            #[cfg(feature = "js-core")]
            on_ready: None,
            policy: Policy::default(),
            base_url: None,
            chunks: Arc::default(),
            app_id: None,
            links: nsh_core::url_scheme::AppLinks::default(),
            system_paths: nsh_core::access::TrustedPaths::default(),
            package: None,
            updater_config: None,
            trial: None,
            main_window: None,
            application: None,
            #[cfg(feature = "js-core")]
            extensions: Vec::new(),
            #[cfg(feature = "js-core")]
            unloaded_extensions: Vec::new(),
            #[cfg(feature = "js-core")]
            requirements: None,
        }
    }

    /// Runs this bundle inside an isolated `<PluginSurface>` sandbox with the
    /// given controlled `SpaceBridge` sink.
    #[cfg(feature = "js-core")]
    pub fn with_space_bridge(
        mut self,
        bridge: Arc<dyn nsh_core::space_bridge::SpaceBridgeSink>,
    ) -> Self {
        self.space_bridge = Some(SpaceBridgeHandle(bridge));
        self
    }

    /// Invokes `callback` once after this bundle finishes loading and commits
    /// its first frame without fatal errors.
    #[cfg(feature = "js-core")]
    pub fn with_on_ready(mut self, callback: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.on_ready = Some(ReadyCallback(callback));
        self
    }

    /// Selects trusted source/package and home directory anchors. Supplying a
    /// path grants nothing by itself: the manifest and host grant must still
    /// allow the filesystem operation. Only existing absolute directories
    /// are accepted; unavailable anchors are left unset.
    pub fn with_system_paths(mut self, mut paths: nsh_core::access::TrustedPaths) -> Self {
        paths.plugin_dir = trusted_directory(paths.plugin_dir);
        paths.home_dir = trusted_directory(paths.home_dir);
        self.system_paths = paths;
        self
    }

    /// The extensions that run beside the app's code
    /// ([`Bundle::extensions`]).
    #[cfg(feature = "js-core")]
    pub fn with_extensions(mut self, extensions: Vec<LaunchedExtension>) -> Self {
        self.extensions = extensions;
        self
    }

    /// The app's id ([`Bundle::app_id`]), as `nsh.json` or the dev server
    /// gives it.
    pub fn with_app_id(mut self, id: Option<&str>) -> Self {
        self.app_id = id.map(str::to_owned);
        self
    }

    /// The main window's launch-time options from their JSON (`nsh.json`
    /// `"window"`, as the dev server's app info carries it); a wrong one is
    /// logged and left out.
    pub fn with_main_window(mut self, json: Option<&str>) -> Self {
        self.main_window = json.and_then(|json| {
            let parsed = serde_json::from_str(json)
                .map_err(|e| e.to_string())
                .and_then(|v| nsh_core::desktop::MainWindowOptions::from_json(&v));
            parsed.map_err(|e| log::warn!("nsh.json window: {e}")).ok()
        });
        self
    }

    /// The app's lifecycle options from their JSON (`nsh.json`
    /// `"application"`, as the dev server's app info carries it); a wrong
    /// one is logged and left out.
    pub fn with_application(mut self, json: Option<&str>) -> Self {
        self.application = json.and_then(|json| {
            let parsed = serde_json::from_str(json)
                .map_err(|e| e.to_string())
                .and_then(|v| nsh_core::desktop::ApplicationOptions::from_json(&v));
            parsed
                .map_err(|e| log::warn!("nsh.json application: {e}"))
                .ok()
        });
        self
    }

    /// The URL schemes the app claims, as `nsh.json` gives them: those of
    /// [`Bundle::links`], whose web links stay.
    pub fn with_url_schemes(
        mut self,
        schemes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.links.set_schemes(schemes);
        self
    }

    /// The links the app claims ([`Bundle::links`]).
    pub fn with_links(mut self, links: nsh_core::url_scheme::AppLinks) -> Self {
        self.links = links;
        self
    }

    /// Attaches a source map.
    pub fn with_source_map(mut self, map: impl Into<Arc<str>>) -> Self {
        self.source_map = Some(map.into());
        self.source_map_path = None;
        self
    }

    /// Sets the URL relative request URLs resolve against: the page's, for
    /// an app on a web page. A base marks a page: with one, a media source
    /// `/x` is the page's path, not a local file under `capabilities.fs`
    /// ([`nsh_core::access::Access::media_url`]), so a native host sets none.
    pub fn with_base_url(mut self, url: impl Into<Arc<str>>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// Replaces the policy.
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = policy;
        self
    }

    /// Adds chunks of a split bundle (see [`Bundle::chunks`]).
    pub fn with_chunks(mut self, chunks: impl IntoIterator<Item = Chunk>) -> Self {
        Arc::make_mut(&mut self.chunks).extend(chunks);
        self
    }

    /// Reads a JS source bundle written by `nsh build` (`bundle.js`), plus
    /// `capabilities.json`, its id and the schemes it claims (`app.json` `"id"`
    /// and `"schemes"`) next to it if present. A sibling `bundle.js.map` is
    /// recorded by path and read on demand only when stack-trace symbolication
    /// runs. Bytecode (`bundle.nshc`) is refused: files can be replaced, and
    /// only [`Bundle::read_trusted`] (the app's own resources) or a verified
    /// package may load bytecode.
    pub fn read(path: &std::path::Path) -> io::Result<Bundle> {
        if path.extension().is_some_and(|e| e == "nshc") {
            return Err(io::Error::other(
                "bytecode only loads from the app's own resources or a signed package (.nshpkg); load bundle.js",
            ));
        }
        // SAFETY: not bytecode.
        unsafe { Self::read_trusted(path) }
    }

    /// Like [`Bundle::read`], also reading `bundle.nshc` as bytecode.
    ///
    /// # Safety
    ///
    /// A `.nshc` file must be trusted as [`Bundle::bytecode`] requires (e.g.
    /// inside the app's own signed bundle).
    pub unsafe fn read_trusted(path: &std::path::Path) -> io::Result<Bundle> {
        let bytes = std::fs::read(path)?;
        let mut bundle = if path.extension().is_some_and(|e| e == "nshc") {
            // SAFETY: guaranteed by the caller.
            unsafe { Bundle::bytecode(bytes) }
        } else {
            Bundle::source(String::from_utf8(bytes).map_err(io::Error::other)?)
        };
        // Defer reading `bundle.js.map` (often several megabytes) until an
        // exception actually needs stack-trace symbolication.
        let map_path = path.with_file_name("bundle.js.map");
        if std::fs::metadata(&map_path).is_ok_and(|m| m.is_file() && m.len() > 0) {
            let map_path = if map_path.is_absolute() {
                map_path
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&map_path))
                    .unwrap_or(map_path)
            };
            bundle.source_map_path = Some(map_path);
        }
        if let Ok(json) = std::fs::read_to_string(path.with_file_name("capabilities.json")) {
            bundle.policy.declared = Some(parse_capabilities(&json).map_err(io::Error::other)?);
        }
        let info = read_app_json(&path.with_file_name("app.json"));
        bundle.app_id = info
            .as_ref()
            .and_then(|info| info.get("id")?.as_str().map(str::to_owned));
        if let Some(window) = info.as_ref().and_then(|info| info.get("window")) {
            bundle.main_window = Some(
                nsh_core::desktop::MainWindowOptions::from_json(window)
                    .map_err(|e| io::Error::other(format!("app.json: {e}")))?,
            );
        }
        if let Some(application) = info.as_ref().and_then(|info| info.get("application")) {
            bundle.application = Some(
                nsh_core::desktop::ApplicationOptions::from_json(application)
                    .map_err(|e| io::Error::other(format!("app.json: {e}")))?,
            );
        }
        if let Some(info) = &info {
            // A newer NSH's: what this runtime cannot claim is left out.
            let (links, ignored) = nsh_core::url_scheme::AppLinks::from_json_lenient(info);
            for what in ignored {
                log::warn!("app.json: {what}, ignored");
            }
            bundle.links = links;
        }
        // The files it opens come as `file:` URLs (`nsh_core::file_type`).
        if info
            .as_ref()
            .is_some_and(nsh_core::file_type::declares_file_types)
        {
            let schemes = bundle.links.schemes().to_vec();
            bundle.links.set_schemes(
                schemes
                    .into_iter()
                    .chain([nsh_core::file_type::FILE_SCHEME.to_owned()]),
            );
        }
        bundle.system_paths.plugin_dir = nsh_core::access::canonicalize(path)?
            .parent()
            .map(std::path::Path::to_path_buf);
        Ok(bundle)
    }
}

#[cfg(feature = "js-core")]
impl Bundle {
    /// Receives the counters when each VM that runs this instrumented bundle stops.
    #[doc(hidden)]
    pub fn with_coverage_sink(mut self, sink: Option<CoverageSink>) -> Self {
        self.coverage = sink;
        self
    }

    /// The bundle of a verified package: its bytecode when it was compiled
    /// for this runtime (else its source), its source map and its declared
    /// capabilities. What a newer signer wrote that this runtime does not
    /// know (header fields, files, capabilities) is logged and left out: an
    /// unknown capability is not granted.
    pub fn from_package(package: &nsh_package::VerifiedPackage) -> Result<Bundle, String> {
        if let Some(extension) = &package.extension {
            return Err(format!(
                "{} is an extension of {}, not an app",
                package.app.id, extension.host
            ));
        }
        for ignored in &package.ignored {
            log::warn!("package {}: ignored {ignored}", package.app.id);
        }
        let bundle = match package.bytecode() {
            // SAFETY: verified: signed by a certified release key, hashed,
            // and compiled for this runtime.
            Some(bytecode) => unsafe { Bundle::bytecode(bytecode.to_vec()) },
            None => Bundle::source(package.source.clone()),
        };
        let mut bundle = match &package.source_map {
            Some(map) => bundle.with_source_map(map.clone()),
            None => bundle,
        };
        if let Some(json) = &package.capabilities {
            let (declared, dropped) = Capabilities::from_json_lenient(json)?;
            for dropped in dropped {
                log::warn!("package {}: not granted: {dropped}", package.app.id);
            }
            bundle.policy.declared = Some(declared);
        }
        bundle.app_id = Some(package.app.id.clone());
        bundle.requirements = Some(Arc::new(package.requirements.clone()));
        bundle.package = Some(Arc::new(PackageInfo {
            id: package.app.id.clone(),
            name: package.app.name.clone(),
            version: package.app.version.clone(),
            build: package.app.build,
            sha256: package.sha256.clone(),
        }));
        Ok(bundle)
    }
}

/// An `app.json` (`nsh build`'s, a packaged app's): the app's id, the
/// schemes it claims.
fn read_app_json(path: &std::path::Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// A verified package, unpacked ([`load_package`], [`verify_package`]).
#[cfg(feature = "js-core")]
#[derive(Debug)]
pub struct LoadedPackage {
    /// Its bundle.
    pub bundle: Bundle,
    /// Where its assets are (`asset:/…`).
    pub assets: std::path::PathBuf,
    /// Its app.
    pub app: nsh_package::App,
    /// What accepting it records ([`accept_package`]).
    pub receipt: nsh_package::PackageReceipt,
}

/// Verifies the package `bytes` with `trust` for a host that offers `host`
/// (its [`host_profile()`]), writes its assets under `assets_root`
/// (`<root>/<app id>/<package identity>/`, once per package) and records its
/// build (older builds of the app are refused from now on):
/// [`verify_package`], then [`accept_package`]. A package whose
/// requirements `host` does not meet is refused before anything is written
/// or accepted, its message naming every unmet one.
#[cfg(feature = "js-core")]
pub fn load_package(
    trust: &mut nsh_package::TrustStore,
    bytes: &[u8],
    assets_root: &std::path::Path,
    host: &nsh_package::HostProfile,
) -> Result<LoadedPackage, String> {
    let package = verify_package(trust, bytes, assets_root, host)?;
    accept_package(trust, &package)?;
    Ok(package)
}

/// [`load_package`] without recording the build: the package is verified as
/// strictly (signature, certificate, revocations, hashes, its build not
/// older than the highest accepted, and its requirements against `host`)
/// and its assets written, but the builds accepted before keep verifying.
/// An embedding app runs it, and once it decided the package is healthy
/// (its first frame drawn, no fatal error for a while) calls
/// [`accept_package`]; if it fails before, the app can go back to the
/// package it ran before, which still verifies.
#[cfg(feature = "js-core")]
pub fn verify_package(
    trust: &nsh_package::TrustStore,
    bytes: &[u8],
    assets_root: &std::path::Path,
    host: &nsh_package::HostProfile,
) -> Result<LoadedPackage, String> {
    let package = trust
        .verify(bytes, BYTECODE_VERSION)
        .map_err(|e| e.to_string())?;
    runs_on(&package, host).map_err(|e| e.to_string())?;
    unpack_verified_package(package, assets_root).map_err(|e| match e {
        UnpackError::Bundle(e) | UnpackError::Write(e) => e,
    })
}

/// Why [`unpack_verified_package`] failed.
#[cfg(feature = "js-core")]
pub(crate) enum UnpackError {
    /// The package's bundle cannot be read.
    Bundle(String),
    /// Its assets could not be written: they may be another time.
    Write(String),
}

/// Whether `host` meets `package`'s requirements. Its minimum runtime was
/// checked when it was verified (with its own message), so only the nshm
/// and the parts can be unmet here.
#[cfg(feature = "js-core")]
pub(crate) fn runs_on(
    package: &nsh_package::VerifiedPackage,
    host: &nsh_package::HostProfile,
) -> Result<(), nsh_package::Unsatisfied> {
    host.check(&package.requirements)
}

/// Held while a package's assets are written or deleted: callers at once do
/// not write, or delete, the same ones.
#[cfg(feature = "js-core")]
pub(crate) static UNPACKED: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// In the directory of a package's assets once they are all written.
#[cfg(feature = "js-core")]
pub(crate) const COMPLETE: &str = ".complete";

/// Writes the assets of `package`, already verified, under `assets_root`
/// (`<root>/<app id>/<package identity>/`, once per package): the second half
/// of [`verify_package`], for callers that check the verified header first
/// (`updates::open`) and so verify once. What a failure leaves there is not
/// [`COMPLETE`]; it is not deleted, as another process may be writing it.
#[cfg(feature = "js-core")]
pub(crate) fn unpack_verified_package(
    package: nsh_package::VerifiedPackage,
    assets_root: &std::path::Path,
) -> Result<LoadedPackage, UnpackError> {
    let bundle = Bundle::from_package(&package).map_err(UnpackError::Bundle)?;
    let dir = assets_root.join(&package.app.id).join(&package.sha256);
    let done = dir.join(COMPLETE);
    let _unpacked = UNPACKED.lock().unwrap_or_else(|e| e.into_inner());
    if !done.exists() {
        let write = |path: &std::path::Path, data: &[u8]| {
            path.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(path, data))
                .map_err(|err| format!("{}: {err}", path.display()))
        };
        // Paths were checked (relative, no `..`) when the package was read.
        package
            .assets
            .iter()
            .try_for_each(|(path, data)| write(&dir.join("assets").join(path), data))
            .and_then(|()| write(&done, b""))
            .map_err(UnpackError::Write)?;
    }
    Ok(LoadedPackage {
        bundle,
        assets: dir.join("assets"),
        receipt: package.receipt(),
        app: package.app,
    })
}

/// Rewrites every `bundle.js:LINE:COL` in `text` (a reported error and its
/// stack) to the app source position `source_map` (the bundle's) gives,
/// as the engine does with a bundle's own map: for stacks reported by
/// packages published without their map (`nsh symbolicate`).
#[cfg(feature = "js-core")]
pub fn symbolicate(source_map: &str, text: &str) -> String {
    symbolicate::Symbolicator::new(Some(source_map.into())).rewrite(text)
}

/// Records the build of `package` ([`verify_package`]) in `trust`: older
/// builds of its app are refused from now on. Refused if the package or its
/// release key was revoked since it was verified.
#[cfg(feature = "js-core")]
pub fn accept_package(
    trust: &mut nsh_package::TrustStore,
    package: &LoadedPackage,
) -> Result<(), String> {
    trust
        .accept_receipt(&package.receipt)
        .map_err(|e| e.to_string())
}

/// Parses capabilities in their JSON form (`capabilities.json`, the dev
/// protocol, an embedder's grant). A newer NSH may have written them: what
/// this runtime does not know is not granted (a warning says what), so a
/// bundle built by a newer toolchain still runs here and never gets more
/// than it declared.
pub fn parse_capabilities(json: &str) -> Result<Capabilities, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("capabilities: {e}"))?;
    let (capabilities, dropped) = Capabilities::from_json_lenient(&value)?;
    for dropped in dropped {
        log::warn!("not granted: {dropped} (unknown to this NSH)");
    }
    Ok(capabilities)
}

impl Bundle {
    /// The declared capabilities from their JSON form, if any.
    pub fn with_capabilities_json(mut self, json: Option<&str>) -> Result<Self, String> {
        self.policy.declared = json.map(parse_capabilities).transpose()?;
        Ok(self)
    }
}

/// Receives mount batches on the engine thread. Implementations forward
/// them to the UI thread.
pub trait MountSink: Send + 'static {
    /// Called once per commit, in order.
    fn submit(&self, batch: MountBatch);

    /// Platforms drawing their own text need the app's overrides from
    /// this batch, including changes requested in the same turn. Only
    /// sinks that requested content height receive it (`Some(None)` when
    /// the root has left the flow).
    #[doc(hidden)]
    fn submit_with_app_environment(
        &self,
        batch: MountBatch,
        _app: &HostEnvironment,
        height: Option<Option<Points>>,
    ) {
        match height {
            Some(height) => self.submit_with_content_height(batch, height),
            None => self.submit(batch),
        }
    }

    /// Include the settled logical in-flow content height with mount batches.
    fn needs_content_height(&self) -> bool {
        false
    }

    /// Called instead of [`Self::submit`] when [`Self::needs_content_height`]
    /// is true. Apply the settled height ([`Core::content_height`]) together
    /// with the batch before notifying host observers. A height change can
    /// arrive with an empty batch when there are no mount items to apply.
    ///
    /// By default, forwards nonempty batches to [`Self::submit`].
    fn submit_with_content_height(&self, batch: MountBatch, _content_height: Option<Points>) {
        if !batch.items.is_empty() {
            self.submit(batch);
        }
    }

    /// Include logical tree order when the mounted structure changes. Native
    /// `Insert` items alone describe stacking order, which can differ by `zIndex`.
    fn needs_tree_order(&self) -> bool {
        false
    }

    /// [`Self::needs_tree_order`] only once a `zIndex` restacks a view: for
    /// a platform whose native order is the tree's otherwise.
    fn needs_tree_order_on_restack(&self) -> bool {
        false
    }

    /// Include the states views show as parts of a control
    /// ([`nsh_core::MountItem::ProjectStates`]): for a platform that marks
    /// a list's highlighted option itself, as a terminal does.
    fn needs_projected_states(&self) -> bool {
        false
    }

    /// An error of the app, as text (the message and the stack): the
    /// bundle failed to load, an exception escaped a JS callback, the VM
    /// was stopped. Errors are always logged; development hosts also show
    /// them on screen. What [`MountSink::report`] calls unless it is
    /// implemented.
    fn report_error(&self, _message: &str) {}

    /// An error of the app, with its parts: what went wrong (whether the
    /// app can go on), the message, the stack and the package it came
    /// from. By default, [`MountSink::report_error`] with its text.
    fn report(&self, error: &AppError) {
        self.report_error(&error.to_string());
    }

    /// JS or a component's task asked for a display frame
    /// (`requestAnimationFrame`, `nsh_core::element::next_frame`), or lists have
    /// overscan cells left to bind: call [`EngineControl::frame`] at the
    /// next vsync. Requests are not repeated until that call.
    fn request_frame(&self) {}

    /// A development update ([`EngineControl::hot_update`]) could not be
    /// applied in place: reload the latest full bundle.
    fn hot_update_failed(&self) {}

    /// Runs `task` on the UI thread, after the batches submitted before it
    /// (`nsh_core::element::run_on_main_thread`). By default it runs here,
    /// on the engine thread: what a host without a main thread of its own
    /// does (headless tests, the web, where the engine runs on the page's
    /// thread).
    fn run_on_main_thread(&self, task: MainThreadTask) {
        task.run();
    }

    /// Measures the platform's header bar when a layout first needs its
    /// height, in place of [`EngineConfig::header_heights`]: for a platform
    /// where measuring is slow enough to delay the first frame. Called on
    /// the engine's thread. `None` (the default): the configured heights.
    #[doc(hidden)]
    fn header_heights_source(&self) -> Option<nsh_core::HeaderHeightsSource> {
        None
    }

    /// The engine laid the app out at `size` ([`EngineControl::resize`]):
    /// called after the commit of the turn that applied the resize (if it
    /// changed anything, its batch came before), once per turn, with the
    /// latest size. A platform that waits for the layout at a new size, to
    /// show it in the frame the window takes the size, stops waiting here.
    fn resized(&self, _size: Size<Points>) {}

    /// The engine laid root `id` out at `size`
    /// ([`EngineControl::set_root_size`]: a window of the app's own, a
    /// modal): called as [`MountSink::resized`] is, after the commit of the
    /// turn that applied the size, once per turn and root, with its latest
    /// size. A platform that waits for the layout of a window at its new
    /// size stops waiting here.
    fn root_resized(&self, _id: NodeId, _size: Size<Points>) {}

    /// The engine has handled the first `events` events sent with
    /// [`EngineControl::dispatch_event`]. Called after the commit of the
    /// turn that handled them (what they changed came before), once per
    /// turn. A platform holding typed text for the field an event may focus
    /// gives it to the focused field from here.
    fn handled(&self, _events: u64) {}

    /// The app imports chunk `id` of a split bundle (`import()`), which its
    /// [`Bundle`] does not hold: load it and hand it over with
    /// [`EngineControl::chunk_loaded`] (or [`EngineControl::chunk_failed`]),
    /// from any thread, and return true. False (the default): this host
    /// has no chunks to load, and the import fails.
    fn load_chunk(&self, _id: &str) -> bool {
        false
    }

    /// The asset directories of the extensions the app installed while it
    /// runs (`Extensions.install`) are now `dirs`, all of them. A platform
    /// reading `asset:/` images or media itself looks `ext/<id>/…` up there
    /// before anywhere else, and forgets what it read of them. Called on the
    /// engine thread before the commit of the turn, so the views an
    /// extension adds find its files.
    #[doc(hidden)]
    fn installed_extension_assets(&self, _dirs: &[std::path::PathBuf]) {}
}

/// Receives what happens to a request started by [`Network::fetch`], in
/// order, on any thread. After [`FetchTask::cancel`] it may still be called
/// (the engine then ignores it).
pub type FetchEvents = Box<dyn FnMut(FetchEvent) + Send>;

/// A request in flight, driven from the engine thread.
pub trait FetchTask: Send {
    /// The next chunk of a streamed body ([`HttpBody::Stream`]), after
    /// [`FetchEvent::BodyWanted`].
    fn send(&mut self, chunk: Vec<u8>);
    /// A streamed body is complete.
    fn finish(&mut self);
    /// Stops (`true`) or resumes (`false`) reading the response body: JS
    /// does not read what arrived (back pressure). Bytes already on their
    /// way may still arrive.
    fn pause(&mut self, paused: bool);
    /// Aborts the request.
    fn cancel(self: Box<Self>);
}

/// `nsh/updater` on the engine's network and assets: the platform's HTTP stack
/// (so its TLS and proxies), and the file `nsh package` left among the assets.
struct UpdaterOverNetwork {
    network: Arc<dyn Network>,
    assets: Option<Arc<dyn Assets>>,
    /// [`Bundle::updater_config`].
    config: Option<Arc<[u8]>>,
    /// [`Bundle::package`].
    running: Option<Arc<PackageInfo>>,
    /// The run's extensions ([`ExtensionStates`]).
    extensions: ExtensionStates,
    /// [`Bundle::policy`]: what an extension may declare at most.
    #[cfg_attr(
        not(all(feature = "js-core", not(target_arch = "wasm32"))),
        allow(dead_code)
    )]
    policy: Option<Policy>,
    /// What the app offers packages ([`host_profile()`] of its engine's UI
    /// sets): a download needing more is refused.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    host: nsh_package::HostProfile,
}

/// The extensions of a run and how they stand (`nsh/extensions`'
/// `Extensions.list()`, `nsh/updater`'s `installedExtensions()`): the
/// launcher's choice ([`Bundle::extensions`], [`Bundle::unloaded_extensions`]),
/// marked failed as their activation throws. Shared by the VM and its
/// updater.
pub(crate) type ExtensionStates = Arc<Mutex<Vec<nsh_core::runtime::ExtensionInfo>>>;

/// The extensions of `bundle` as the launcher chose them, by id: those it
/// loaded (on trial or running) and those it did not (incompatible).
pub(crate) fn extension_states(bundle: &Bundle) -> ExtensionStates {
    #[cfg(feature = "js-core")]
    let mut infos: Vec<nsh_core::runtime::ExtensionInfo> = {
        use nsh_core::runtime::{ExtensionInfo, ExtensionState};
        let launched = bundle.extensions.iter().map(|e| {
            let state = match e.trial {
                Some(_) => ExtensionState::Trial,
                None => ExtensionState::Running,
            };
            ExtensionInfo::new(&e.id, &e.version, e.build, e.api.to_string(), state)
        });
        let unloaded = bundle.unloaded_extensions.iter().map(|e| {
            ExtensionInfo::new(
                &e.id,
                &e.version,
                e.build,
                e.api.to_string(),
                ExtensionState::Incompatible,
            )
        });
        launched.chain(unloaded).collect()
    };
    #[cfg(not(feature = "js-core"))]
    let mut infos: Vec<nsh_core::runtime::ExtensionInfo> = {
        let _ = bundle;
        Vec::new()
    };
    infos.sort_by(|a, b| a.id.cmp(&b.id));
    Arc::new(Mutex::new(infos))
}

impl UpdaterOverNetwork {
    /// `None` without a network, or without both assets and the bundle's
    /// configuration (nothing to update from).
    fn host(
        network: Option<Arc<dyn Network>>,
        assets: Option<Arc<dyn Assets>>,
        bundle: &Bundle,
        extensions: ExtensionStates,
        ui_sets: &[nsh_core::element::Registry],
    ) -> Option<Arc<dyn nsh_core::runtime::UpdaterHost>> {
        if assets.is_none() && bundle.updater_config.is_none() {
            return None;
        }
        #[cfg(not(all(feature = "js-core", not(target_arch = "wasm32"))))]
        let _ = ui_sets;
        Some(Arc::new(UpdaterOverNetwork {
            network: network?,
            assets,
            config: bundle.updater_config.clone(),
            running: bundle.package.clone(),
            extensions,
            policy: Some(bundle.policy.clone()),
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            host: host_profile(ui_sets),
        }))
    }
}

impl UpdaterOverNetwork {
    /// A Rust app's: the configuration among its assets, no packages.
    fn of(
        network: Option<Arc<dyn Network>>,
        assets: Option<Arc<dyn Assets>>,
    ) -> Option<Arc<dyn nsh_core::runtime::UpdaterHost>> {
        Some(Arc::new(UpdaterOverNetwork {
            network: network?,
            assets: Some(assets?),
            config: None,
            running: None,
            extensions: ExtensionStates::default(),
            policy: None,
            // A Rust app takes no packages of its code.
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            host: host_profile(&[]),
        }))
    }
}

// `nsh-core/updater` without `nsh-engine/updater` leaves the override of
// `UpdaterHost::host_profile` below out, so `checkForPackage` would check a
// package against the default profile (no runtime parts) while the launcher
// runs it against `host_profile(ui_sets)` (#6671). Platforms turn on both.
#[cfg(all(
    feature = "js-core",
    not(feature = "updater"),
    not(target_arch = "wasm32")
))]
const _: () = assert!(
    !nsh_core::runtime::UPDATER,
    "nsh-core's `updater` feature is on without nsh-engine's: enable `nsh-engine/updater` too"
);

impl nsh_core::runtime::UpdaterHost for UpdaterOverNetwork {
    fn config(&self) -> Option<Vec<u8>> {
        if let Some(config) = &self.config {
            return Some(config.to_vec());
        }
        // Only a package has it; a dev server answers nothing for it.
        self.assets.as_ref()?.read("asset:/nsh-updater.json").ok()
    }

    fn running_package(&self) -> Option<nsh_core::runtime::PackageVersion> {
        let running = self.running.as_ref()?;
        let mut version = nsh_core::runtime::PackageVersion::default();
        version.version = running.version.clone();
        version.build = running.build;
        Some(version)
    }

    fn runs_packages(&self) -> bool {
        cfg!(all(feature = "js-core", not(target_arch = "wasm32")))
    }

    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    fn verify_package(
        &self,
        file: &std::path::Path,
        updates: &std::path::Path,
        app_id: &str,
        roots: &[String],
        newer_than: u64,
    ) -> Result<nsh_core::runtime::PackageVersion, String> {
        let app = updates::verify_download(file, updates, app_id, roots, newer_than, &self.host)?;
        let mut version = nsh_core::runtime::PackageVersion::default();
        version.version = app.version;
        version.build = app.build;
        Ok(version)
    }

    fn installed_extensions(&self) -> Vec<nsh_core::runtime::ExtensionInfo> {
        self.extensions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    fn verify_extension(
        &self,
        file: &std::path::Path,
        updates: &std::path::Path,
        id: &str,
        roots: &[String],
        newer_than: u64,
    ) -> Result<nsh_core::runtime::PackageVersion, String> {
        let config = nsh_core::runtime::UpdaterHost::config(self)
            .ok_or("the app has no update configuration")?;
        let policy = self.policy.as_ref().ok_or("the app runs no extensions")?;
        let app = updates::verify_extension_download(
            file, updates, id, &config, policy, roots, newer_than, &self.host,
        )?;
        let mut version = nsh_core::runtime::PackageVersion::default();
        version.version = app.version;
        version.build = app.build;
        Ok(version)
    }

    #[cfg(all(feature = "js-core", feature = "updater", not(target_arch = "wasm32")))]
    fn host_profile(&self) -> nsh_package::HostProfile {
        self.host.clone()
    }

    fn get(
        &self,
        url: &str,
        from: u64,
        sink: nsh_core::runtime::UpdaterSink<'_>,
    ) -> Result<(), String> {
        if let Some(get) = nsh_core::runtime::updater_transport() {
            return get(url, from, sink);
        }
        const MAX_REDIRECTS: usize = 20;
        let mut current = url.to_owned();
        for hops in 0..=MAX_REDIRECTS {
            let (tx, rx) = std::sync::mpsc::channel();
            let events: FetchEvents = Box::new(move |event| {
                let _ = tx.send(event);
            });
            // Disable transparent compression so byte offsets match the raw
            // asset bytes hashed by the manifest on every platform HTTP stack.
            let mut request =
                HttpRequest::new("GET", &current).header("Accept-Encoding", "identity");
            if from > 0 {
                request = request.header("Range", format!("bytes={from}-"));
            }
            // Follow redirects here so `Range` and `Accept-Encoding` survive
            // cross-origin redirects (e.g. GitHub Releases -> asset CDN) on
            // every platform stack and every hop stays HTTPS (or loopback), or
            // on the origin of a plain-HTTP feed (`updater_redirect_allowed`).
            request.follow_redirects = false;
            let task = self.network.fetch(request, events);

            let mut expected_body: Option<u64> = None;
            let mut received_body: u64 = 0;
            let mut redirect_to: Option<String> = None;
            // Where the next piece starts in the resource, and its size.
            let mut at = 0u64;
            let mut total: Option<u64> = None;

            let outcome = loop {
                // Platform stacks only time out connecting and waiting for
                // headers; a body that stops arriving would hang forever.
                let event = match rx.recv_timeout(UPDATER_STALL_TIMEOUT) {
                    Ok(event) => Ok(event),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        break Err(format!(
                            "download stalled (no data for {}s)",
                            UPDATER_STALL_TIMEOUT.as_secs()
                        ));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(()),
                };
                match event {
                    Ok(FetchEvent::Head(head)) => {
                        if access::is_redirect(head.status)
                            && let Some(location) = access::header(&head.headers, "location")
                        {
                            if hops == MAX_REDIRECTS {
                                break Err("too many redirects".to_owned());
                            }
                            let base = if head.url.is_empty() {
                                current.as_str()
                            } else {
                                head.url.as_str()
                            };
                            let next = nsh_core::access::resolve_reference(base, location.trim());
                            if !updater_redirect_allowed(base, &next) {
                                break Err(format!(
                                    "redirect to non-HTTPS URL {next:?} (plain HTTP stays on \
                                     the feed's origin)"
                                ));
                            }
                            redirect_to = Some(next);
                            break Ok(());
                        }
                        let content_length = access::header(&head.headers, "content-length")
                            .and_then(|value| value.trim().parse::<u64>().ok());
                        if from > 0 && head.status == 206 {
                            let valid = access::header(&head.headers, "content-range")
                                .and_then(parse_content_range)
                                .filter(|range| {
                                    range.start == from
                                        && content_length.is_none_or(|cl| cl == range.len)
                                });
                            match valid {
                                Some(range) => {
                                    expected_body = Some(range.len);
                                    at = range.start;
                                    total = range.total;
                                }
                                // Not the range asked for: no pieces.
                                None => break Ok(()),
                            }
                        } else if from > 0 && head.status == 416 {
                            break Ok(());
                        } else if head.status == 200 {
                            expected_body = content_length;
                            total = content_length;
                        } else {
                            break Err(format!("HTTP {}", head.status));
                        }
                    }
                    Ok(FetchEvent::Data(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        received_body = received_body.saturating_add(chunk.len() as u64);
                        if let Err(e) = sink(at, &chunk, total) {
                            break Err(e);
                        }
                        at = at.saturating_add(chunk.len() as u64);
                    }
                    Ok(FetchEvent::End) => {
                        if let Some(expected) = expected_body
                            && received_body < expected
                        {
                            break Err(format!(
                                "truncated response ({received_body} of {expected} bytes)"
                            ));
                        }
                        break Ok(());
                    }
                    Ok(FetchEvent::Failed(e)) => break Err(e),
                    Ok(FetchEvent::BodyWanted) => {}
                    Err(_) => break Err("the network stack went away".to_owned()),
                }
            };
            task.cancel();
            outcome?;
            if let Some(next) = redirect_to {
                current = next;
                continue;
            }
            return Ok(());
        }
        Err("too many redirects".to_owned())
    }
}

/// How long an update download may go without any network event before
/// it fails as stalled (and is retried from the bytes already on disk).
const UPDATER_STALL_TIMEOUT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(200)
} else {
    std::time::Duration::from_secs(60)
};

#[cfg(test)]
use access::header as updater_header;

/// A parsed RFC 9110 `Content-Range: bytes <start>-<end>/<total|*>` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentRange {
    start: u64,
    len: u64,
    total: Option<u64>,
}

fn parse_content_range(value: &str) -> Option<ContentRange> {
    let parse_digits = |s: &str| -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let (unit, rest) = value.trim().split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = rest.trim_start().split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start = parse_digits(start)?;
    let end = parse_digits(end)?;
    if start > end {
        return None;
    }
    let len = end.checked_sub(start)?.checked_add(1)?;
    let total = if total == "*" {
        None
    } else {
        let total = parse_digits(total)?;
        if end >= total {
            return None;
        }
        Some(total)
    };
    Some(ContentRange { start, len, total })
}

/// HTTPS only, or plain HTTP to loopback (local tests), matching `nsh-updater`.
fn is_updater_url(url: &str) -> bool {
    let Some(parts) = nsh_core::access::parse_url(url) else {
        return false;
    };
    parts.scheme == "https"
        || (parts.scheme == "http"
            && matches!(
                parts.host.as_str(),
                "127.0.0.1" | "localhost" | "::1" | "[::1]"
            ))
}

/// Whether a response from `from` may redirect to `to`: HTTPS (or loopback)
/// always; plain HTTP only from plain HTTP on the same origin. `nsh-updater`
/// lets a request start on plain HTTP only for a feed the app opted in to
/// (`packages.allowHttp`), and keeps what the feed names on its origin; this
/// keeps its redirects there too, and never downgrades an HTTPS request.
fn updater_redirect_allowed(from: &str, to: &str) -> bool {
    if is_updater_url(to) {
        return true;
    }
    // Same origin as WHATWG reads it (an empty port is the default one), so
    // that `to` cannot name a host or port other than the one that loads.
    from.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
        && to
            .get(..7)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
        && nsh_core::access::is_same_origin(from, to)
}

/// The platform's HTTP stack, used by JS `fetch`.
pub trait Network: Send + Sync + 'static {
    /// Starts `request`: its response head, then its body in chunks as they
    /// arrive, are reported to `events`.
    fn fetch(&self, request: HttpRequest, events: FetchEvents) -> Box<dyn FetchTask>;
}

/// Reads the app's bundled files (`asset:/…` URIs): from the app's
/// resources, or from the dev server during development. The engine reads
/// the fonts it registers with it, and answers the app's requests of
/// `asset:/` URLs (`fetch`) from it.
pub trait Assets: Send + Sync + 'static {
    /// The bytes of `uri`. Blocking: the engine calls it on its thread for
    /// the fonts it registers, and on a thread of the runtime's blocking
    /// pool for the app's requests (in WebAssembly on its thread).
    fn read(&self, uri: &str) -> Result<Vec<u8>, String>;

    /// Where `uri` is served, for files [`Assets::read`] does not have at
    /// hand: the engine downloads them from there with its network stack
    /// (the web page, which holds only the files it preloaded). `None`, the
    /// default, when `read` is the only way.
    fn url(&self, uri: &str) -> Option<String> {
        let _ = uri;
        None
    }

    /// Where `asset:/` URIs resolve, when it is a directory or a URL the
    /// image loader can read itself: the core's image loads ([`svg`]s)
    /// then share the platform's cache entries. `None`: through
    /// [`Assets::read`].
    ///
    /// [`svg`]: nsh_core::element::svg
    #[cfg(not(target_arch = "wasm32"))]
    fn base(&self) -> Option<nsh_core::image::loader::AssetBase> {
        None
    }
}

/// Context marker set by embedded desktop `AppView` hosts whose caller owns
/// the visible window, so plain JS `mount()` renders into `ROOT_ID` instead of
/// opening an implicit top-level window.
#[derive(Debug, Clone, Copy)]
pub struct EmbeddedHost;

/// Maps extension ids to their extracted asset base directories
/// (`<updates>/extensions/<id>/assets/<sha256>`) for runtime-installed
/// extensions.
#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
pub(crate) type ExtensionAssetDirs =
    Arc<std::sync::RwLock<std::collections::BTreeMap<String, std::path::PathBuf>>>;

/// Updates the dynamic asset base directory for extension `id`, returning its
/// previous value (if any) so activation failures can restore it cleanly.
#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
pub(crate) fn set_extension_asset_dir(
    dirs: &ExtensionAssetDirs,
    id: &str,
    dir: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let mut map = dirs.write().unwrap_or_else(|e| e.into_inner());
    match dir {
        Some(path) => map.insert(id.to_owned(), path),
        None => map.remove(id),
    }
}

/// Overlays runtime-installed extension asset directories onto the host's
/// `Assets` so `asset:/ext/<id>/…` reads work immediately after
/// `Extensions.install` without restarting the app.
#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
struct DynamicAssets {
    inner: Option<Arc<dyn Assets>>,
    extension_dirs: ExtensionAssetDirs,
}

#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
impl DynamicAssets {
    fn new(inner: Option<Arc<dyn Assets>>, extension_dirs: ExtensionAssetDirs) -> Arc<Self> {
        Arc::new(Self {
            inner,
            extension_dirs,
        })
    }
}

#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
impl Assets for DynamicAssets {
    fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
        let stripped_query = uri.split(['?', '#']).next().unwrap_or(uri);
        let rel = stripped_query
            .strip_prefix("asset:/")
            .unwrap_or(stripped_query)
            .trim_start_matches('/');
        let asset_url = format!("asset:/{rel}");
        if let Some(rest) = rel.strip_prefix("ext/")
            && let Some((id, _)) = rest.split_once('/')
            && nsh_core::js::extension_of_chunk(&nsh_core::js::extension_chunk(id)) == Some(id)
            && nsh_core::access::is_inside_assets(&asset_url)
        {
            let base = self
                .extension_dirs
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .cloned();
            if let Some(base) = base {
                return updates::read_confined_asset(&base, rel).map_err(|e| format!("{uri}: {e}"));
            }
        }
        match &self.inner {
            Some(inner) => inner.read(uri),
            None => Err(format!("asset not found: {uri}")),
        }
    }

    fn url(&self, uri: &str) -> Option<String> {
        self.inner.as_ref()?.url(uri)
    }

    fn base(&self) -> Option<nsh_core::image::loader::AssetBase> {
        let inner = self.inner.as_ref().and_then(|a| a.base());
        let extras: Vec<std::path::PathBuf> = self
            .extension_dirs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        if extras.is_empty() {
            return inner;
        }
        // Put runtime-installed extension asset roots ahead of launch-time
        // directories so an upgraded extension's new assets win over an older
        // launch-time copy until trial acceptance cleans it up.
        let mut dirs = extras;
        match inner {
            Some(nsh_core::image::AssetBase::Http(url)) => {
                return Some(nsh_core::image::AssetBase::Http(url));
            }
            Some(nsh_core::image::AssetBase::Directory(dir)) => {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
            Some(nsh_core::image::AssetBase::Directories(inner_dirs)) => {
                for dir in inner_dirs {
                    if !dirs.contains(&dir) {
                        dirs.push(dir);
                    }
                }
            }
            None => {}
        }
        Some(nsh_core::image::AssetBase::Directories(dirs))
    }
}

/// Engine settings.
#[derive(Clone)]
pub struct EngineConfig {
    /// The app.
    pub app: App,
    /// Initial size of the root view.
    pub viewport: Size<Points>,
    /// Log per-commit timings (target `nsh::perf`, level info).
    pub trace: bool,
    /// Scroll views make the native views of their content only near
    /// their viewport (the platforms' apps); off, they make all of it
    /// (tests, which read whole pages). [`EngineConfig::new`]: off.
    pub content_culling: bool,
    /// The HTTP stack behind `fetch`; without one, requests fail.
    pub network: Option<Arc<dyn Network>>,
    /// The host transport for WebSockets, including the browser WebSocket API.
    pub websocket: Option<Arc<dyn nsh_core::websocket::WebSocketTransport>>,
    /// Refuses the app's connections (`net` sockets and both WebSocket
    /// APIs) with the error it gives for what they connect to, before they
    /// reach the network: a test's, which reaches it only when the test
    /// asks (`nsh test`'s `network: "live"`). `None`: they connect.
    pub refuse_connections: Option<nsh_core::element::RefuseConnections>,
    /// App-private host filesystem service (for browser storage).
    pub filesystem: Option<Arc<dyn nsh_core::filesystem::FileSystem>>,
    /// Source of bundled files such as fonts; without one, they fail to load.
    pub assets: Option<Arc<dyn Assets>>,
    /// Asynchronously supplies runtime module sources. Configured loaders take
    /// precedence over [`MountSink::load_chunk`]. Native engines share this path.
    #[cfg(not(target_arch = "wasm32"))]
    pub chunk_loader: Option<Arc<dyn ChunkLoader>>,
    /// The surface's initial environment (its `window` is `viewport`).
    pub environment: Environment,
    /// Height of the platform's screen header bar, normal and with a large
    /// title (status bar excluded).
    pub header_heights: (Points, Points),
    /// The JS VM's resource limits (a JS app's; Rust code has none).
    pub limits: Limits,
    /// The UI sets JS imports (`nsh_base::registry()` by default, the app's
    /// own): their Rust components and modules. A Rust app's
    /// components need no registration.
    pub ui_sets: Vec<nsh_core::element::Registry>,
    /// The tokio runtime the components' async tasks use (timers, IO,
    /// background work); `None`: one shared by the engines of the process.
    pub runtime: Option<tokio::runtime::Handle>,
    /// Where apps keep their data when [`EngineConfig::data_dir`] names
    /// none: each app in `<support_dir>/<app id>` ([`App::app_id`];
    /// `default` without one). The platforms give the system's directory
    /// for apps' data ([`support_dir`]) unless told otherwise; an app that
    /// embeds nsh gives its own (`…/nsh` in its data directory), as do
    /// development hosts that keep a run's data apart; it is known before
    /// the app's id is. `None` with no `data_dir` either: nothing is kept
    /// on disk (an engine made for a test). The platforms' to set, not
    /// apps': an app names its own directory with
    /// [`data_dir`](Self::data_dir).
    #[doc(hidden)]
    pub support_dir: Option<std::path::PathBuf>,
    /// The app's own data directory, used as it is (no app id appended):
    /// its storage (`nsh/storage`, `storage.json` there), `process.dataDir`,
    /// the `${dataDir}` of its file grants, and [`nsh_core::data_dir`]. The
    /// desktop runners set it from `nsh.json` `"dataDir"`.
    /// `None`: `<support_dir>/<app id>`.
    pub data_dir: Option<std::path::PathBuf>,
    /// Where the app's caches are kept and how much each keeps: the engine
    /// opens them in `<root>/<app id>/<kind>` ([`Engine::image_cache`]).
    /// [`EngineConfig::new`]: none.
    pub cache: CacheOptions,
    /// The app's storage, overriding the `storage.json` in its data
    /// directory (the browser's `localStorage`, an embedder's own, a
    /// test's stand-in); `None` where the system has no data directory
    /// either: in memory, for the engine's life.
    pub storage: Option<Arc<dyn nsh_core::storage::StorageBackend>>,
    /// The time the app runs on: the system's, or a manual clock a test
    /// moves (`nsh_core::time::Clock::manual`), which its timers, frames
    /// and `Date` follow.
    pub clock: Clock,
    /// What the host gives this engine's Rust code, which its UI sets'
    /// functions and components read while it runs them
    /// (`nsh_core::element::engine_context`): a host serving several engines
    /// tells them apart by it.
    pub context: EngineContext,
    /// Values of the environment kept whatever the platform reports (a
    /// test's locale, reduced motion and safe area: `nsh test --target`).
    pub pinned: EnvironmentPins,
    /// Serves the app's clipboard calls in place of the platform's
    /// clipboard (a test's own: `nsh test --target`); `None`: the
    /// platform's.
    pub clipboard: Option<Arc<dyn nsh_core::clipboard::ClipboardBackend>>,
    /// The embedding app's channel with the app (`nsh/host`): its launch
    /// parameters, its events and its handlers of the app's calls and
    /// posts. A view keeps one for every app it runs; the default is a
    /// channel of the engine's own, with none of them.
    pub host: HostChannel,
    /// Answers the app's picks (`Picker.pickImages`, `Picker.pickFiles`) in place of the
    /// platform's picker: the embedding app's own picker, or a test's
    /// files; `None`: the platform's.
    pub picker: Option<Arc<dyn nsh_core::picker::PickerBackend>>,
    /// Plays the app's sound (`Sound`, `AudioPlayer`) instead of the
    /// platform: the embedding app's own audio stack, or a test's fake
    /// (`nsh_testing`'s). `None` (the default): the platform's, where it
    /// has one (`Environment::audio`).
    pub audio: Option<Arc<dyn nsh_core::audio::AudioBackend>>,
    /// Opens and applies the app's windows of its own (`<Window>`,
    /// `Window.open`) instead of the platform: the embedding app's own
    /// windows, or a test's fake. `None` (the default): the platform's
    /// built-in backend, which every desktop backend has, embedded or
    /// standalone. The main window's commands always go to the platform.
    pub windows: Option<Arc<dyn nsh_core::desktop::WindowBackend>>,
    /// The app's login item (`Application.launchAtLogin`): the platform's,
    /// which a standalone app's runner gives (`run_app` with the backend's
    /// `login_item` option), or a test's fake. `None` (the default): the
    /// app does not launch at login.
    pub login_item: Option<Arc<dyn nsh_core::desktop::LoginItemBackend>>,
}

/// Values of the environment an engine keeps whatever its platform reports
/// ([`EngineConfig::pinned`]); `None` leaves the platform's.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct EnvironmentPins {
    /// The locale (`Environment::locale`).
    pub locale: Option<nsh_core::platform::Locale>,
    /// The preferred languages (`LocaleSettings::languages`).
    pub languages: Option<nsh_core::platform::Languages>,
    /// The hour cycle (`LocaleSettings::hour_cycle`).
    pub hour_cycle: Option<nsh_core::platform::HourCycle>,
    /// The first day of the week (`LocaleSettings::first_day_of_week`).
    pub first_day_of_week: Option<nsh_core::platform::Weekday>,
    /// The measurement system (`LocaleSettings::measurement_system`).
    pub measurement_system: Option<nsh_core::platform::MeasurementSystem>,
    /// The temperature unit (`LocaleSettings::temperature_unit`).
    pub temperature_unit: Option<nsh_core::platform::TemperatureUnit>,
    /// The time zone (`LocaleSettings::time_zone`).
    pub time_zone: Option<nsh_core::platform::TimeZone>,
    /// Whether the user asked for less motion
    /// (`Environment::reduce_motion`).
    pub reduce_motion: Option<bool>,
    /// The text size relative to the default (`Environment::font_scale`).
    pub font_scale: Option<f32>,
    /// The embedding app's interface zoom (`Environment::ui_scale`).
    pub ui_scale: Option<f32>,
    /// The safe area insets (`Environment::safe_area`).
    pub safe_area: Option<nsh_core::geometry::Edges<Points>>,
}

impl EnvironmentPins {
    /// `environment` with these values in place of the platform's.
    pub fn apply(&self, environment: &mut Environment) {
        if let Some(locale) = self.locale {
            environment.locale = locale;
        }
        let settings = &mut environment.locale_settings;
        if let Some(languages) = self.languages {
            settings.languages = languages;
        }
        if let Some(time_zone) = self.time_zone {
            settings.time_zone = time_zone;
        }
        if let Some(hour_cycle) = self.hour_cycle {
            settings.hour_cycle = hour_cycle;
        }
        if let Some(day) = self.first_day_of_week {
            settings.first_day_of_week = day;
        }
        if let Some(system) = self.measurement_system {
            settings.measurement_system = system;
        }
        if let Some(unit) = self.temperature_unit {
            settings.temperature_unit = unit;
        }
        if let Some(reduce_motion) = self.reduce_motion {
            environment.reduce_motion = reduce_motion;
        }
        if let Some(scale) = self.ui_scale {
            environment.ui_scale = nsh_core::platform::clamp_ui_scale(scale);
        }
        if let Some(scale) = self.font_scale.filter(|s| s.is_finite() && *s > 0.0) {
            environment.font_scale = scale;
        }
        if let Some(safe_area) = self.safe_area {
            environment.safe_area = safe_area;
        }
    }
}

fn trusted_directory(path: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    let path = path.filter(|path| path.is_absolute())?;
    nsh_core::access::canonicalize(&path)
        .ok()
        .filter(|path| path.is_dir())
}

/// Native hosts choose these anchors before any application JavaScript runs
/// (the VM's `fs/promises` and the core's media files read under them).
fn bundle_system_paths(config: &EngineConfig, bundle: &Bundle) -> nsh_core::access::TrustedPaths {
    let mut paths = system_paths(bundle.system_paths.clone(), !bundle.policy.harden);
    paths.cache_dir = app_cache_dir(config);
    paths
}

/// The app's cache directory, as [`nsh_core::cache_dir`] reports it, for
/// `${cacheDir}`; `None` on the web and with disk caching off.
fn app_cache_dir(config: &EngineConfig) -> Option<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    return config.cache.app_dir(config.app.app_id());
    #[cfg(target_arch = "wasm32")]
    {
        let _ = config;
        None
    }
}

/// `paths` with the anchors checked and the home directory filled in; in
/// `development`, the local `nsh run`'s source directory as the app's.
fn system_paths(
    mut paths: nsh_core::access::TrustedPaths,
    development: bool,
) -> nsh_core::access::TrustedPaths {
    paths.plugin_dir = trusted_directory(paths.plugin_dir);
    paths.home_dir = trusted_directory(paths.home_dir);
    if paths.home_dir.is_none() {
        paths.home_dir = ["HOME", "USERPROFILE"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(std::path::PathBuf::from)
            .find_map(|path| trusted_directory(Some(path)));
    }
    // Local `nsh run` passes its canonical entry directory directly to the
    // native child process. Remote dev messages never contain this field.
    // A packaged/hardened bundle cannot inherit a development source anchor.
    if paths.plugin_dir.is_none() && development {
        paths.plugin_dir = std::env::var_os("NSH_DEV_APP_DIR")
            .map(std::path::PathBuf::from)
            .and_then(|path| trusted_directory(Some(path)));
    }
    paths
}

/// Content size override for the first `WindowKind::Normal` app window,
/// carried on [`EngineConfig::context`] by
/// [`EngineConfig::__set_first_window_size`] so adding it does not change
/// [`EngineConfig`]'s struct fields.
#[derive(Clone, Copy)]
struct FirstWindowSize(Size<Points>);

impl EngineConfig {
    /// `app` on a phone-sized surface (390 × 844 points, iOS's header
    /// heights) with nothing else: no network, assets, data directory or
    /// UI sets, the default environment and limits, the shared runtime.
    /// Set the fields that matter over it (`EngineConfig { ui_sets,
    /// ..EngineConfig::new(app) }`). There is no `Default`: an engine has
    /// no app to run by default.
    pub fn new(app: impl Into<App>) -> Self {
        Self {
            app: app.into(),
            viewport: Size::new(Points(390.0), Points(844.0)),
            trace: false,
            content_culling: false,
            network: None,
            websocket: None,
            refuse_connections: None,
            filesystem: None,
            assets: None,
            #[cfg(not(target_arch = "wasm32"))]
            chunk_loader: None,
            environment: Environment::default(),
            header_heights: (Points(44.0), Points(96.0)),
            limits: Limits::default(),
            ui_sets: Vec::new(),
            runtime: None,
            support_dir: None,
            data_dir: None,
            cache: CacheOptions::off(),
            storage: None,
            clock: Clock::system(),
            context: EngineContext::default(),
            pinned: EnvironmentPins::default(),
            clipboard: None,
            host: HostChannel::default(),
            picker: None,
            audio: None,
            windows: None,
            login_item: None,
        }
    }

    /// Overrides the content size of the first `WindowKind::Normal` app
    /// window opened by this engine (unless it restores kept bounds), so
    /// `nsh test --target` honors `open(entry, { width, height })` over
    /// `<Window defaultSize>` and `nsh.json`'s `window.defaultSize`.
    /// Test-harness plumbing, not app API.
    #[doc(hidden)]
    pub fn __set_first_window_size(&mut self, size: Size<Points>) {
        self.context = self.context.clone().with(FirstWindowSize(size));
    }

    /// Runs `hook` on the engine thread after a panic is caught, before
    /// the thread returns. The hook hops to the host's thread and must not
    /// join this thread. Without one the thread still ends and the process
    /// stays up. Platform plumbing, not app API: an embedded view does not
    /// install one, so a host process is not quit out from under it.
    #[doc(hidden)]
    pub fn __on_engine_panic(&mut self, hook: impl Fn() + Send + Sync + 'static) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.context = self.context.clone().with(OnEnginePanic {
                hook: std::sync::Arc::new(hook),
            });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = hook;
    }

    /// Where a runner opens the main window of an app with nsh.json
    /// `window.restoreBounds`: the placement its last run kept in its
    /// storage ([`EngineConfig::storage`], or the file in its data
    /// directory), fitted on `displays`, the ones there
    /// are now. Read before making the window; `None` without
    /// `restoreBounds` or a kept placement. The engine keeps it as the
    /// window changes (the environment's window state).
    pub fn main_window_placement(
        &self,
        displays: &[nsh_core::desktop::Display],
    ) -> Option<nsh_core::desktop::WindowPlacement> {
        let options = self.app.main_window()?;
        let storage = app_storage(self)?;
        options.kept_placement(&*storage, displays)
    }
}

/// The data directory of the app `config` runs: [`EngineConfig::data_dir`],
/// or `<support_dir>/<app id>`; `None` with neither.
fn data_dir(config: &EngineConfig) -> Option<std::path::PathBuf> {
    config.data_dir.clone().or_else(|| {
        config
            .support_dir
            .as_ref()
            .map(|root| root.join(app_dir_name(config.app.app_id())))
    })
}

/// The context for Rust code, with the app's native directories resolved
/// before the first synchronous module call or component runs.
fn app_context(config: &EngineConfig) -> EngineContext {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut dirs = nsh_core::element::AppDirs::default();
        dirs.data_dir = data_dir(config);
        dirs.cache_dir = app_cache_dir(config);
        config.context.clone().with(dirs)
    }
    #[cfg(target_arch = "wasm32")]
    config.context.clone()
}

/// The storage of the app `config` runs: [`EngineConfig::storage`], or a
/// file in its data directory.
fn app_storage(config: &EngineConfig) -> Option<Arc<dyn nsh_core::storage::StorageBackend>> {
    if let Some(storage) = &config.storage {
        return Some(storage.clone());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(dir) = data_dir(config) {
        return Some(FileStorage::open(dir));
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
/// The runtime of components' tasks when the embedder gives none: a few
/// threads, made on first use, shared by every engine (like a thread pool,
/// it holds no engine's state).
fn shared_runtime() -> tokio::runtime::Handle {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("nsh-tasks")
                .enable_all()
                .build()
                .expect("the tasks' runtime starts")
        })
        .handle()
        .clone()
}

impl std::fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineConfig")
            .field("app", &self.app)
            .field("viewport", &self.viewport)
            .field("trace", &self.trace)
            .field("content_culling", &self.content_culling)
            .field("network", &self.network.is_some())
            .field("assets", &self.assets.is_some())
            .field("environment", &self.environment)
            .field("header_heights", &self.header_heights)
            .field("limits", &self.limits)
            .field("ui_sets", &self.ui_sets)
            .field("clock", &self.clock)
            .field("context", &self.context)
            .field("pinned", &self.pinned)
            .field("clipboard", &self.clipboard.is_some())
            .field("host", &self.host)
            .field("picker", &self.picker.is_some())
            .field("audio", &self.audio.is_some())
            .field("login_item", &self.login_item.is_some())
            .field("windows", &self.windows.is_some())
            .finish()
    }
}

/// How many times [`EngineControl::advance_clock`] stops for what comes
/// due at most (sinon's fake timers stop at 1000 for one `runAll`; this
/// leaves room for a long run of 60 Hz intervals).
const MAX_ADVANCE_ROUNDS: usize = 100_000;

/// How many times [`EngineControl::flush`] runs what is queued again when
/// running it queued more (a task woken by another, a request answered at
/// once): a task that keeps waking itself leaves the engine busy.
const MAX_FLUSH_ROUNDS: usize = 64;

enum Message {
    TrayMenu(u32, Box<dyn FnOnce() + Send>),
    Event(NodeId, EventKind, EventPayload, Option<Arc<MenuLifetime>>),
    Scroll(NodeId, Point<Points>, u32),
    KeyScrolled(NodeId, nsh_core::scroll::KeyMove),
    Kept(Vec<NodeId>),
    ContentCulling(bool),
    InputScroll(NodeId, Point<Points>, Size<Points>, Size<Points>),
    InputComposing(NodeId, Option<String>),
    Zoom(NodeId, f32),
    ComponentSize(NodeId, Size<Points>),
    AnimationsFinished(Vec<nsh_core::animation::Finished>),
    Resize(Size<Points>),
    /// A component's task was woken: it runs in the loop.
    Wake,
    /// Boxed: with the locale settings held inline, an
    /// environment is several times the size of every other message, and
    /// it changes rarely.
    Environment(Box<Environment>),
    /// The platform found no GPU to draw shader views with
    /// ([`EngineControl::shaders_unavailable`]).
    ShadersUnavailable,
    /// The platform's main thread ran the task the trial's end queued
    /// ([`Driver::trial_ends`]): the app is healthy, told on the engine
    /// thread so the trial's files stay off the main thread.
    #[cfg(not(target_arch = "wasm32"))]
    TrialHealthy(Arc<dyn Trial>),
    /// A runtime `Extensions.install` request from JS.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionInstall(u64, nsh_js::runtime_extensions::Source),
    /// Off-thread verification/staging result for a runtime `Extensions.install`.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionInstallDone(
        u64,
        Box<Result<updates::RuntimeExtensionInstall, (String, Option<&'static str>)>>,
    ),
    /// A hot-installed extension's `activate(api)` completed cleanly: start
    /// its `TRIAL_PERIOD` timer.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionActivated(String),
    /// A failed runtime upgrade preserved or restored the previous working
    /// generation: restore its state and refresh asset roots.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionRestored(String),
    /// Dynamic extension assets changed on rollback: refresh `image_context`
    /// and `system_asset_base`.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionAssetsChanged,
    /// A runtime `Extensions.uninstall` request from JS (after any disposer ran).
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionUninstall(u64, String),
    /// Off-thread removal result for a runtime `Extensions.uninstall`.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionUninstallDone(u64, String, Result<(), (String, Option<&'static str>)>),
    /// A hot-installed extension survived its `TRIAL_PERIOD` with the main
    /// thread answering: accept its build and mark it `Running`.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    ExtensionTrialHealthy(String, Arc<updates::ExtensionTrial>),
    ShaderPipelineRefused(NodeId, u64),
    ShaderFirstFrame(NodeId, u64),
    /// The displays (desktops).
    Displays(Arc<[nsh_core::desktop::Display]>),
    RootSize(NodeId, Size<Points>, EdgeInsets),
    /// Where the root view's anchored overlays may go
    /// ([`EngineControl::set_overlay_area`]).
    OverlayArea(Option<nsh_core::Bounds<Points>>),
    /// The same for root view `id` ([`EngineControl::set_root_overlay_area`]).
    RootOverlayArea(NodeId, Option<nsh_core::Bounds<Points>>),
    /// Root view `id`'s platform places its overlays itself
    /// ([`EngineControl::set_root_overlay_room`]).
    RootOverlayRoom(NodeId, Option<Size<Points>>),
    /// Where the platform placed an overlay ([`EngineControl::set_overlay_placed`]).
    OverlayPlaced(
        NodeId,
        nsh_core::Point<Points>,
        nsh_core::overlay::Placement,
        Size<Points>,
    ),
    /// A press beyond the root view ([`EngineControl::press_beyond_root`]).
    PressBeyondRoot(nsh_core::Point<Points>),
    /// A press beyond root view `id` ([`EngineControl::press_beyond_root_of`]).
    PressBeyondRootOf(NodeId, nsh_core::Point<Points>),
    /// A press on a view's native content ([`EngineControl::press_on_native`]).
    PressOnNative(NodeId, nsh_core::Point<Points>),
    ScreenHeader(NodeId, Option<Points>),
    /// The platform moved the heroes of page `id` back into their sources
    /// itself ([`EngineControl::heroes_returned`]).
    HeroesReturned(NodeId),
    /// A display frame, stamped with when it began ([`EngineControl::frame`]).
    Frame(Instant),
    States(NodeId, u16),
    ReleaseStates(NodeId, u16, std::time::Duration),
    Modality(nsh_core::platform::InputModality),
    FontsChanged,
    Remount,
    /// An event of a request (by the hop it is for: events of a hop the
    /// engine left are dropped). Boxed so `FetchEvent::Head(HttpHead)` does
    /// not inflate every message in the channel.
    Fetch(Requester, u64, Box<FetchEvent>),
    /// Hop `hop` of `request` for a bundled file read it on a blocking thread
    /// ([`Net::asset`]): its bytes, or why there are none. Boxed so
    /// `HttpRequest` does not inflate every message in the channel.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    AssetRead(Box<AssetRead>),
    /// Boxed: development-only and larger than common UI messages.
    Hot(Box<HotUpdate>),
    /// A chunk [`MountSink::load_chunk`] was asked for, or why it could
    /// not be loaded (its id and the message). Boxed because chunks load
    /// rarely and carry `BundleCode` + `source_map`.
    Chunk(Box<Result<Chunk, (String, String)>>),
    Perf(Option<Arc<perf::PerfMonitor>>),
    /// The embedding app's design tokens.
    Tokens(Option<Box<Tokens>>),
    /// A font file the embedding app registers (TrueType, OpenType, WOFF or
    /// WOFF2), before the first frame and whenever it registers another.
    HostFont(Vec<u8>),
    /// The embedding app's event (`nsh/host`'s `host.on`): its name and
    /// data.
    HostEvent(String, nsh_core::JsonValue),
    /// A parent `<PluginSurface>` JSON message delivered to `SpaceBridge.onMessage`.
    SpaceJson(nsh_core::JsonValue),
    /// A parent `<PluginSurface>` raw binary frame delivered to `SpaceBridge.onBinary`.
    SpaceBinary(Vec<u8>),
    /// An event of one of this app's calls ([`HostSender`]): delivered as
    /// [`Message::HostEvent`], but never kept for the next app.
    CallerEvent(String, nsh_core::JsonValue),
    /// The embedding app's answer to call `.0` (`host.call`).
    HostReply(u64, Result<nsh_core::JsonValue, String>),
    /// The embedding app's answer to call `.0` the core made
    /// ([`nsh_core::element::host_call`], and JS's calls without a
    /// channel of their own).
    CoreHostReply(u64, Result<nsh_core::JsonValue, String>),
    /// The embedding app's URL handler answered URL request `id`: it took
    /// the URL, or the platform opens it.
    UrlHandled {
        id: u32,
        url: String,
        handled: bool,
    },
    /// Moves a manual clock forward by this much, then calls back; unless
    /// the sender withdrew it first ([`ClockAdvance::withdraw`]).
    Advance(std::time::Duration, ClockAdvance, Box<dyn FnOnce() + Send>),
    /// A test holds the manual clock from now on, or lets it move again,
    /// then calls back ([`EngineControl::hold_clock`]).
    HoldClock(bool, Box<dyn FnOnce() + Send>),
    /// Runs what is queued and due now, then calls back with whether the
    /// engine is idle, when the next timer is due and whether it is
    /// reading a bundled file ([`EngineControl::flush_until_due`]).
    Flush(Box<dyn FnOnce(bool, Option<Instant>, bool) + Send>),
    /// Calls back with the core's work so far
    /// ([`EngineControl::work_counts`]).
    WorkCounts(Box<dyn FnOnce(nsh_core::WorkCounts) + Send>),
    /// Sent by a dropped [`Engine`] (there is none in WebAssembly).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Shutdown,
}

impl Message {
    /// Whether the platform sends this once a display frame while something
    /// moves, for the engine to answer within that frame: a frame it asked
    /// for, a scroll, a zoom, a window being resized, a gesture or a mouse
    /// moving over a view that listens. A collection between two of them
    /// drops frames ([`IDLE_GC_LONGEST_ANIMATING`]).
    fn paces_frames(&self) -> bool {
        matches!(
            self,
            Message::Frame(_)
                | Message::Scroll(..)
                | Message::InputScroll(..)
                | Message::Zoom(..)
                | Message::Resize(_)
                | Message::RootSize(..)
                | Message::Event(
                    _,
                    EventKind::Touch
                        | EventKind::MouseMove
                        | EventKind::Wheel
                        | EventKind::Pinch
                        | EventKind::BackProgress
                        | EventKind::FloatingCursor,
                    ..
                )
        )
    }
}

/// A development update that replaces the app's changed modules in place,
/// keeping the JS context, the views and the state of everything else
/// (made by `nsh_bundler::HotBundle::patch`).
#[derive(Debug, Clone)]
pub struct HotUpdate {
    /// Script name in stack traces, unique per update (e.g. `hot-3.js`).
    pub name: String,
    /// The script.
    pub code: String,
    /// Its source map (JSON).
    pub source_map: Option<Arc<str>>,
}

/// Rounds of "list asks for items -> JS renders them -> layout" folded into
/// one frame. Bounded so a list that never settles cannot stall the engine;
/// leftovers continue next frame.
const MAX_LIST_ROUNDS: usize = 8;

/// Turns in a row that may go on at once after a commit ran out of
/// [`MAX_LIST_ROUNDS`] with work left ([`State::leftover_turns`]). A chain of
/// answers that asks again settles within them; work that never settles (a
/// layout listener whose change moves its own view back and forth) goes on
/// once a display frame after that, instead of turn after turn at the same
/// time.
const MAX_LEFTOVER_TURNS: u32 = 16;

/// The overscan a turn binds: cells until their ops reach this many (about
/// as many mount items, which the main thread applies in one go) or their
/// JS takes [`PACED_BIND_TIME`], at least one. A fast scroll asks for a
/// screen of cells at once and each bind rebuilds a cell's subtree; what
/// shows (the viewport, the leading edge, cells whose item moved) binds
/// regardless, the rest on the next display frames.
const PACED_BIND_OPS: usize = 150;
/// See [`PACED_BIND_OPS`].
const PACED_BIND_TIME: std::time::Duration = std::time::Duration::from_millis(2);
/// Overscan bind budget on the initial mount before the platform begins
/// delivering display frames: settles a typical list's initial overscan on
/// Frame 1 instead of requesting 5-7 extra post-first-present frames, while
/// staying bounded for heavy rows.
const STARTUP_PACED_BIND_OPS: usize = 2000;
/// See [`STARTUP_PACED_BIND_OPS`].
const STARTUP_PACED_BIND_TIME: std::time::Duration = std::time::Duration::from_millis(12);

/// A move of a manual clock sent to the engine
/// ([`EngineControl::advance_clock_withdrawable`]), which its sender can
/// withdraw until the engine takes it up.
///
/// A driver that stops waiting for the move withdraws it, so an engine
/// that was stalled cannot move the clock later, under a step meant to
/// hold it still. Once the engine took the move up, it cannot be stopped:
/// the clock moves when the engine gets there.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct ClockAdvance(Arc<std::sync::atomic::AtomicU8>);

impl ClockAdvance {
    /// Sent, not taken up yet.
    const QUEUED: u8 = 0;
    /// The engine took it up: the clock moves, or moved.
    const TAKEN: u8 = 1;
    /// Withdrawn before the engine took it up: the clock never moves for it.
    const WITHDRAWN: u8 = 2;

    fn new() -> Self {
        Self(Arc::new(std::sync::atomic::AtomicU8::new(Self::QUEUED)))
    }

    /// Withdraws the move: true when the engine had not taken it up, so it
    /// never moves the clock and its callback never runs; false when the
    /// engine took it up (it moves, or moved, the clock).
    pub fn withdraw(&self) -> bool {
        use std::sync::atomic::Ordering;
        match self.0.compare_exchange(
            Self::QUEUED,
            Self::WITHDRAWN,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => true,
            Err(state) => state == Self::WITHDRAWN,
        }
    }

    /// The engine takes the move up: false when it was withdrawn.
    fn take(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.0
            .compare_exchange(
                Self::QUEUED,
                Self::TAKEN,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }
}

/// A cheap, cloneable handle for sending input to the engine from any thread.
#[derive(Clone)]
pub struct EngineControl {
    tx: Sender<Message>,
    events_sent: Arc<std::sync::atomic::AtomicU64>,
    /// The input modality last sent ([`Self::set_input_modality`]), shared
    /// by every clone: 0 none, else 1 + the modality.
    modality: Arc<std::sync::atomic::AtomicU8>,
    /// What cleans a download's staging directory when the engine is gone
    /// and an event cannot be delivered: the platform's last stop
    /// acknowledgement goes here.
    downloads: nsh_core::webview::downloads::DownloadCleanup,
}

impl EngineControl {
    /// Delivers an input event (and its data) to a node.
    pub fn dispatch_event(&self, id: NodeId, event: EventKind, payload: EventPayload) {
        self.enqueue_event(id, event, payload, None);
    }

    /// Deliver the tray hook as a menu event, then let the platform show
    /// the menu on the main thread after this turn's mount batch.
    #[doc(hidden)]
    pub fn prepare_tray_menu(&self, id: u32, ready: impl FnOnce() + Send + 'static) -> bool {
        self.tx.send(Message::TrayMenu(id, Box::new(ready))).is_ok()
    }

    /// Retain the originating menu until the script has handled its selection.
    #[doc(hidden)]
    pub fn dispatch_header_action(&self, id: u32, lifetime: Option<Arc<MenuLifetime>>) {
        self.enqueue_event(
            nsh_core::ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
            lifetime,
        );
    }

    fn enqueue_event(
        &self,
        id: NodeId,
        event: EventKind,
        payload: EventPayload,
        lifetime: Option<Arc<MenuLifetime>>,
    ) {
        // A download's stop acknowledgement is recorded with the cleanup
        // sink before it is queued: the engine may stop after the send but
        // before it consumes the event, and that fact must not be lost.
        // While the core lives the sink only records (the core publishes);
        // once the core is gone the sink cleans.
        self.downloads.dispatch(id, event, &payload);
        self.events_sent
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if self
            .tx
            .send(Message::Event(id, event, payload, lifetime))
            .is_err()
        {
            self.events_sent
                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    /// Events queued through [`Self::dispatch_event`], matching [`MountSink::handled`].
    pub fn events_sent(&self) -> u64 {
        self.events_sent.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Reports the content offset of a scroll view or list, and how many
    /// scrolls the core asked for (`MountItem::ScrollBy` items and
    /// `Command::ScrollTo` commands for the view) were applied before it.
    /// Cheap to call on every scroll frame: offsets are coalesced per
    /// engine frame.
    pub fn scroll(&self, id: NodeId, offset: Point<Points>, applied: u32) {
        let _ = self.tx.send(Message::Scroll(id, offset, applied));
    }

    /// A scroll key for `id`. Native desktops delegate vertical Home and
    /// End before moving, so the destination mounts with the offset. Other
    /// keys report the host's move (`Core::key_scrolled`).
    pub fn key_scrolled(&self, id: NodeId, key_move: nsh_core::scroll::KeyMove) {
        let _ = self.tx.send(Message::KeyScrolled(id, key_move));
    }

    /// Keeps the virtual list rows holding `nodes` rendered wherever they
    /// scroll (`Core::set_kept`): the ends of a text selection. Replaces
    /// the last call's; none releases them.
    pub fn keep_rendered(&self, nodes: Vec<NodeId>) {
        let _ = self.tx.send(Message::Kept(nodes));
    }

    /// Whether scroll views make the native views of their content as it
    /// comes near their viewport (the default), or all of it
    /// (`Core::set_content_culling`): a test driver's, whose steps reach
    /// every view of a page.
    pub fn set_content_culling(&self, enabled: bool) {
        let _ = self.tx.send(Message::ContentCulling(enabled));
    }

    /// Reports how far a multiline input's text scrolled: its offset, the
    /// size of the text it scrolls and of its viewport. Sent while a
    /// bar of the app's follows the text (`InputConfig::report_scroll`), on
    /// every change.
    pub fn input_scroll(
        &self,
        id: NodeId,
        offset: Point<Points>,
        content: Size<Points>,
        viewport: Size<Points>,
    ) {
        let _ = self
            .tx
            .send(Message::InputScroll(id, offset, content, viewport));
    }

    /// Reports what input `id` shows while an input method composes in it
    /// (its text with the composition at the caret), `None` once the
    /// composition ends: the core measures the input with it, so it grows
    /// as the composition wraps (`Core::input_composing`).
    pub fn input_composing(&self, id: NodeId, shown: Option<String>) {
        let _ = self.tx.send(Message::InputComposing(id, shown));
    }

    /// Reports the zoom scale of a zoomable scroll view (before the offset
    /// the zoom changed); `onScroll` carries it.
    pub fn zoom(&self, id: NodeId, scale: f32) {
        let _ = self.tx.send(Message::Zoom(id, scale));
    }

    /// A registered native component's own size (points): it is laid out at
    /// it where its style leaves a dimension open.
    pub fn set_component_size(&self, id: NodeId, size: Size<Points>) {
        let _ = self.tx.send(Message::ComponentSize(id, size));
    }

    /// Reports native animations that finished or were interrupted.
    pub fn animations_finished(&self, finished: Vec<nsh_core::animation::Finished>) {
        let _ = self.tx.send(Message::AnimationsFinished(finished));
    }

    /// Resizes the root view.
    pub fn resize(&self, size: Size<Points>) {
        let _ = self.tx.send(Message::Resize(size));
    }

    /// Reports a change of the surface's environment (safe area, keyboard,
    /// appearance...).
    pub fn set_environment(&self, environment: Environment) {
        let _ = self.tx.send(Message::Environment(Box::new(environment)));
    }

    /// The platform has no GPU to draw shader views with
    /// ([`shader::Renderer::new`] is `None`): the app's
    /// `Environment::shaders` turns `false` now and stays so, whatever the
    /// platform reports later. Telling it again does nothing.
    pub fn shaders_unavailable(&self) {
        let _ = self.tx.send(Message::ShadersUnavailable);
    }

    /// Reports the device's confirmed pipeline refusal for a fill's mounted
    /// [source revision](nsh_core::shader::ShaderLayer::source_revision).
    pub fn shader_pipeline_refused(&self, id: NodeId, source_revision: u64) {
        let _ = self
            .tx
            .send(Message::ShaderPipelineRefused(id, source_revision));
    }

    /// Reports that a fill's or an effect's first frame for its mounted
    /// [source revision](nsh_core::shader::ShaderLayer::source_revision)
    /// was drawn ([`shader::ShaderView::take_first_frame`]): `onReady`.
    pub fn shader_first_frame(&self, id: NodeId, source_revision: u64) {
        let _ = self.tx.send(Message::ShaderFirstFrame(id, source_revision));
    }

    /// Reports the displays (desktops: on start, in
    /// [`Engine::start_with`]'s setup, so the app reads them as it first
    /// renders, then whenever they change).
    pub fn set_displays(&self, displays: Vec<nsh_core::desktop::Display>) {
        let _ = self.tx.send(Message::Displays(displays.into()));
    }

    /// The platform presents root `id` (a modal, a window of the app's
    /// own) at `size`, with `insets` of it covered by system UI. Reported
    /// back after its layout ([`MountSink::root_resized`]).
    pub fn set_root_size(&self, id: NodeId, size: Size<Points>, insets: EdgeInsets) {
        let _ = self.tx.send(Message::RootSize(id, size, insets));
    }

    /// Where the root view's anchored overlays may be placed, in its
    /// coordinates, when the platform shows them beyond it (the web's
    /// `overlays: "viewport"`: the window); `None` keeps them to the root
    /// view ([`nsh_core::Core::set_overlay_area`]).
    pub fn set_overlay_area(&self, area: Option<nsh_core::Bounds<Points>>) {
        let _ = self.tx.send(Message::OverlayArea(area));
    }

    /// Where root view `id`'s anchored overlays may be placed, in its
    /// coordinates, when the platform shows them beyond it (a desktop's
    /// popup windows: the work area of the window's display); `None` keeps
    /// them to the root view ([`nsh_core::Core::set_root_overlay_area`]).
    #[doc(hidden)]
    pub fn set_root_overlay_area(&self, id: NodeId, area: Option<nsh_core::Bounds<Points>>) {
        let _ = self.tx.send(Message::RootOverlayArea(id, area));
    }

    /// Root view `id`'s platform shows its anchored overlays beyond it
    /// and places them itself, laid out in `room` (a Wayland compositor:
    /// the display's size); `None` keeps them to the root view
    /// ([`nsh_core::Core::set_root_overlay_room`]).
    #[doc(hidden)]
    pub fn set_root_overlay_room(&self, id: NodeId, room: Option<Size<Points>>) {
        let _ = self.tx.send(Message::RootOverlayRoom(id, room));
    }

    /// Where the platform placed overlay `id` of a root view it places
    /// overlays for: its origin in the root view's coordinates, the side
    /// of its anchor it went on and the size it shows it at, less than the
    /// overlay's where the screen had no room for all of it
    /// ([`nsh_core::Core::set_overlay_placed`]).
    #[doc(hidden)]
    pub fn set_overlay_placed(
        &self,
        id: NodeId,
        origin: nsh_core::Point<Points>,
        placement: nsh_core::overlay::Placement,
        size: Size<Points>,
    ) {
        let _ = self
            .tx
            .send(Message::OverlayPlaced(id, origin, placement, size));
    }

    /// A press at `page` (in the root view's coordinates) beyond the root
    /// view, where the platform shows its anchored overlays too (the web
    /// page around the player): the overlays watching presses hear
    /// `onPressOutside` ([`nsh_core::Core::presses_beyond_root`]).
    pub fn press_beyond_root(&self, page: nsh_core::Point<Points>) {
        let _ = self.tx.send(Message::PressBeyondRoot(page));
    }

    /// A press at `page` (in root view `id`'s coordinates) beyond that root
    /// view, where the platform shows its anchored overlays too (a desktop
    /// window's frame, another app): the overlays shown in it that watch
    /// presses hear `onPressOutside`, the app's other windows' do not
    /// ([`nsh_core::Core::presses_beyond_root_of`]).
    #[doc(hidden)]
    pub fn press_beyond_root_of(&self, id: NodeId, page: nsh_core::Point<Points>) {
        let _ = self.tx.send(Message::PressBeyondRootOf(id, page));
    }

    /// A press at `page` (root view coordinates) that view `id`'s native
    /// content took (a web view's page): the overlays watching presses
    /// that it is outside of hear `onPressOutside`
    /// ([`nsh_core::Core::presses_on_native`]).
    pub fn press_on_native(&self, id: NodeId, page: nsh_core::Point<Points>) {
        let _ = self.tx.send(Message::PressOnNative(id, page));
    }

    /// The platform measured where the content of screen `id` starts below
    /// its header (`None`: let the core estimate it).
    pub fn set_screen_header(&self, id: NodeId, height: Option<Points>) {
        let _ = self.tx.send(Message::ScreenHeader(id, height));
    }

    /// The platform popped page `id` itself (the user's back gesture or a
    /// back button): when the app takes the page out, the core moves none of
    /// its heroes back into their sources (`ScreenConfig::hero_links`); a
    /// hero the platform did not move leaves with the page, and its source
    /// stays. For the page the pop shows leaving (the one popped, or the top
    /// one of several), called when the platform ran its hero transition for
    /// it, however many heroes that moved; not when it ran none (no support,
    /// no links, refused), so the core moves the sources back from that page
    /// itself. A pop taking several pages also calls it, always, for each
    /// page with links under the top one: those pages never showed. Called
    /// only once the platform's pop has completed, before each page's
    /// `Dismiss` event and on the same queue, so it arrives first; never when
    /// a back gesture starts or is cancelled.
    #[doc(hidden)]
    pub fn heroes_returned(&self, id: NodeId) {
        let _ = self.tx.send(Message::HeroesReturned(id));
    }

    /// Applies a development update in place. When it cannot be applied,
    /// [`MountSink::hot_update_failed`] asks the platform to reload.
    pub fn hot_update(&self, update: HotUpdate) {
        let _ = self.tx.send(Message::Hot(Box::new(update)));
    }

    /// Hands over the chunk [`MountSink::load_chunk`] asked for: the
    /// dynamic imports waiting for it continue.
    pub fn chunk_loaded(&self, chunk: Chunk) {
        let _ = self.tx.send(Message::Chunk(Box::new(Ok(chunk))));
    }

    /// Chunk `id` could not be loaded: the dynamic imports waiting for it
    /// fail with `message` (a later import asks for it again).
    pub fn chunk_failed(&self, id: String, message: String) {
        let _ = self.tx.send(Message::Chunk(Box::new(Err((id, message)))));
    }

    /// A display frame began, after [`MountSink::request_frame`]: runs the
    /// `requestAnimationFrame` callbacks and the tasks waiting for it. The
    /// frame's time is read here, on the platform's frame callback, so the
    /// callbacks get it however long the engine takes to get to the frame.
    pub fn frame(&self) {
        let _ = self.tx.send(Message::Frame(nsh_core::time::now()));
    }

    /// Moves the engine's manual clock ([`EngineConfig::clock`]) forward
    /// by `by`: the timers and tasks due meanwhile run in the order they
    /// come due, each at its time, with what they make due in turn, and the
    /// clock's alarms (a response it holds back) go off on the way. Then
    /// `done` runs, after the batches of what ran were submitted. With the
    /// system's clock it only runs `done`.
    pub fn advance_clock(&self, by: std::time::Duration, done: impl FnOnce() + Send + 'static) {
        self.advance_clock_withdrawable(by, done);
    }

    /// [`EngineControl::advance_clock`], with a handle that withdraws the
    /// move while the engine has not taken it up yet (it is busy, or
    /// stalled): then neither the clock moves nor `done` runs. A driver
    /// that stops waiting for the move withdraws it, so it does not land
    /// under a later step.
    #[doc(hidden)]
    pub fn advance_clock_withdrawable(
        &self,
        by: std::time::Duration,
        done: impl FnOnce() + Send + 'static,
    ) -> ClockAdvance {
        let advance = ClockAdvance::new();
        let _ = self
            .tx
            .send(Message::Advance(by, advance.clone(), Box::new(done)));
        advance
    }

    /// A test holds the engine's manual clock from now on (`clock.pause()`
    /// on a real platform), or lets it move again. Held, the display's
    /// frames stop moving the clock ([`Clock::with_frames`]) and a frame the
    /// app asks for waits for the test's next move of it
    /// ([`EngineControl::advance_clock`]), which runs the frames on its way,
    /// as a headless run's paused clock does. Then `done` runs, on the
    /// engine's thread, once it took the hold. Nothing on the system's clock.
    #[doc(hidden)]
    pub fn hold_clock(&self, held: bool, done: impl FnOnce() + Send + 'static) {
        let _ = self.tx.send(Message::HoldClock(held, Box::new(done)));
    }

    /// Runs everything sent to the engine before it and everything due on
    /// its clock now (timers, woken tasks, answers that came at once), with
    /// what they queue in turn, without moving the clock. Then `done` runs,
    /// after the batches of what ran were submitted, with whether the
    /// engine is idle: nothing is left to run and no request waits for
    /// the network. False when work keeps coming (a task that keeps waking
    /// itself) or a request is in flight, whose answer comes later from
    /// elsewhere. A headless driver on a manual clock settles a step with
    /// it, instead of waiting for the batches to stop for a while.
    pub fn flush(&self, done: impl FnOnce(bool) + Send + 'static) {
        self.flush_until_due(move |idle, _, _| done(idle));
    }

    /// [`EngineControl::flush`], also telling when the next thing the
    /// engine runs by itself is due (a timer, a held-back event, a state
    /// timer): `None` when nothing is scheduled. A headless driver on the
    /// system's clock settles a step with it: idle with nothing due soon
    /// means no batch is coming, without waiting to see none come. Its
    /// arguments are `(idle, due, reading)`: `reading` tells whether the
    /// engine is reading a bundled file (`fetch("asset:/…")`), work that
    /// ends by itself, which a driver on a manual clock waits for rather
    /// than calling the app done.
    #[doc(hidden)]
    pub fn flush_until_due(&self, done: impl FnOnce(bool, Option<Instant>, bool) + Send + 'static) {
        let _ = self.tx.send(Message::Flush(Box::new(done)));
    }

    /// Calls back on the engine thread with the work its core did so far
    /// ([`nsh_core::WorkCounts`]), once the messages sent before this one
    /// are handled: what a test (`nsh/test`'s `App.workCounts()`) holds to
    /// a number.
    #[doc(hidden)]
    pub fn work_counts(&self, done: impl FnOnce(nsh_core::WorkCounts) + Send + 'static) {
        let _ = self.tx.send(Message::WorkCounts(Box::new(done)));
    }

    /// The user gave the surface input with `modality`: a pointer, finger
    /// or pen going down, or a key pressed (not a modifier alone). Called
    /// for every such event, before the platform acts on it, so it reaches
    /// the core ahead of the focus move it causes; only a change crosses
    /// to the engine. The core shows the keyboard focus by it
    /// (`focus-visible:`; [`nsh_core::Core::set_input_modality`]).
    pub fn set_input_modality(&self, modality: nsh_core::platform::InputModality) {
        use std::sync::atomic::Ordering;
        let code = match modality {
            nsh_core::platform::InputModality::Keyboard => 1,
            nsh_core::platform::InputModality::Pointer => 2,
        };
        if self.modality.swap(code, Ordering::Relaxed) != code {
            let _ = self.tx.send(Message::Modality(modality));
        }
    }

    /// Reports the interaction states of view `id` that the core asked to
    /// track ([`nsh_core::MountItem::TrackStates`]; bits of
    /// [`nsh_core::tailwind::state`]). Class styles that depend on them
    /// (`active:`, `hover:`, `focus:`) update without JS.
    pub fn set_states(&self, id: NodeId, states: u16) {
        let _ = self.tx.send(Message::States(id, states));
    }

    /// Reports the interaction states of view `id` after a short completed
    /// press, holding `PRESSED` for `hold` in the core so same-turn
    /// tap-to-click gestures still render `:active` feedback
    /// ([`nsh_core::Core::release_states_after`]).
    pub fn release_states_after(&self, id: NodeId, states: u16, hold: std::time::Duration) {
        let _ = self.tx.send(Message::ReleaseStates(id, states, hold));
    }

    /// Fonts the platform loads asynchronously became usable (on the web,
    /// a `FontFace` finished loading): text measured with a fallback font
    /// is measured again.
    pub fn fonts_changed(&self) {
        let _ = self.tx.send(Message::FontsChanged);
    }

    /// The platform's views get everything again and text is measured
    /// again: the unit the platform converts values with changed (Android's
    /// density). Send the new environment and size too.
    pub fn remount(&self) {
        let _ = self.tx.send(Message::Remount);
    }

    /// Records the engine's commits into `monitor` from now on (`None`:
    /// stops). Measuring costs nothing while no monitor is installed.
    pub fn set_perf_monitor(&self, monitor: Option<Arc<perf::PerfMonitor>>) {
        let _ = self.tx.send(Message::Perf(monitor));
    }

    /// Sets the embedding app's design tokens (`nsh-base`'s theme's),
    /// which the app renders with instead of its own (`None`: its own
    /// again; [`Core::set_host_tokens`]). Sent from
    /// [`Engine::start_with`]'s `setup`, they are in the first frame.
    pub fn set_tokens(&self, tokens: Option<Tokens>) {
        let _ = self.tx.send(Message::Tokens(tokens.map(Box::new)));
    }

    /// Delivers a JSON control message from a parent `<PluginSurface>` into
    /// this child engine's `SpaceBridge.onMessage` listeners.
    pub fn send_space_message(&self, data: nsh_core::JsonValue) {
        let _ = self.tx.send(Message::SpaceJson(data));
    }

    /// Delivers raw bytes from a parent `<PluginSurface>` into this child
    /// engine's `SpaceBridge.onBinary` listeners without JSON encoding.
    pub fn send_space_binary(&self, bytes: Vec<u8>) {
        let _ = self.tx.send(Message::SpaceBinary(bytes));
    }

    /// Registers a font file the embedding app ships (TrueType, OpenType,
    /// WOFF or WOFF2) so every app this engine runs can name its family.
    /// Sent from [`Engine::start_with`]'s `setup`, it is registered before
    /// the first frame; sent later, text measured already is measured again.
    pub fn register_font(&self, data: Vec<u8>) {
        let _ = self.tx.send(Message::HostFont(data));
    }
}

/// Runs on the engine thread after a panic is caught, before the thread
/// returns. Installed by a platform backend
/// ([`EngineConfig::__on_engine_panic`]). Not a public type.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct OnEnginePanic {
    hook: std::sync::Arc<dyn Fn() + Send + Sync>,
}

#[cfg(not(target_arch = "wasm32"))]
impl OnEnginePanic {
    fn call(&self) {
        (self.hook)();
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// A running engine. Dropping it stops the thread.
pub struct Engine {
    control: EngineControl,
    thread: Option<std::thread::JoinHandle<()>>,
    /// The engine thread panicked. Set before the panic hook runs, so a
    /// host can see the thread is gone before `is_finished`.
    panicked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Serializes shutdown with the embedding app's sends.
    host: HostChannel,
    /// Interrupts running JS when the engine stops.
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// The app has quit listeners (`on_app_quit`, `Application.on("quit")`):
    /// a drop gives them [`QUIT_TIMEOUT`] before interrupting JS.
    quit_listeners: Arc<std::sync::atomic::AtomicBool>,
    /// The app's disk cache of downloaded images.
    image_cache: Option<nsh_core::image::DiskCache>,
    /// [`Engine::media_files`].
    media_files: Arc<nsh_core::access::MediaFiles>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Engine {
    /// Starts the engine thread. `make_text_engine` runs on that thread.
    pub fn start<M, F, S>(config: EngineConfig, make_text_engine: F, sink: S) -> io::Result<Engine>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
        S: MountSink,
    {
        Self::start_with(config, make_text_engine, sink, |_| {})
    }

    /// [`Engine::start`], with `setup` sending input before the engine
    /// starts: what it sends (a theme, the environment) is applied before
    /// the first frame.
    pub fn start_with<M, F, S>(
        config: EngineConfig,
        make_text_engine: F,
        sink: S,
        setup: impl FnOnce(&EngineControl),
    ) -> io::Result<Engine>
    where
        M: TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
        S: MountSink,
    {
        let resources = LaunchResources::open(&config);
        let image_cache = resources.image_cache.clone();
        let media_files = resources.media_files.clone();
        let (tx, rx) = crossbeam_channel::unbounded();
        let downloads = nsh_core::webview::downloads::DownloadCleanup::new();
        let control = EngineControl {
            tx: tx.clone(),
            events_sent: Arc::default(),
            modality: Arc::default(),
            downloads: downloads.clone(),
        };
        setup(&control);
        let engine_tx = tx;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let engine_stop = stop.clone();
        let quit_listeners = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let engine_quit_listeners = quit_listeners.clone();
        let host = config.host.clone();
        let engine_downloads = downloads.clone();
        // Taken before `config` moves onto the thread. The hook runs after a
        // panic is caught, so it must not be read from the thread-local
        // context `run` drops while unwinding.
        let on_lost = config.context.get::<OnEnginePanic>();
        let panicked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_panicked = panicked.clone();
        let thread = std::thread::Builder::new()
            .name("nsh-engine".into())
            .stack_size(ENGINE_STACK_SIZE)
            .spawn(move || {
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run(
                        config,
                        make_text_engine,
                        sink,
                        (engine_tx, rx),
                        engine_stop,
                        engine_quit_listeners,
                        engine_downloads,
                        resources,
                    )
                }))
                .is_err();
                if !panicked {
                    return;
                }
                // The panic hook already logged it. The thread ends here, so
                // the host can join it; a Dock click must not be delivered to
                // a thread that no longer reads its queue.
                thread_panicked.store(true, std::sync::atomic::Ordering::Release);
                if let Some(hook) = on_lost {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hook.call()));
                }
            })?;
        Ok(Engine {
            control,
            thread: Some(thread),
            panicked,
            host,
            stop,
            quit_listeners,
            image_cache,
            media_files,
        })
    }

    /// The roots the app's local media files are read under
    /// ([`nsh_core::access::MediaFiles::open`]). The platform's image
    /// loader reads `<Image>` files through them, as the core's does, so a
    /// link swapped in after the check is not followed out of them.
    pub fn media_files(&self) -> Arc<nsh_core::access::MediaFiles> {
        self.media_files.clone()
    }

    /// The disk cache of the images the app downloads
    /// ([`EngineConfig::cache`]; `None`: none). The platform's image loader
    /// routes the app's `http(s)` images through it.
    pub fn image_cache(&self) -> Option<nsh_core::image::DiskCache> {
        self.image_cache.clone()
    }

    /// A handle for sending input from other threads.
    pub fn control(&self) -> EngineControl {
        self.control.clone()
    }

    /// The engine thread is still reading input. False after it panics, and
    /// after it has returned. Platform plumbing, not app API.
    #[doc(hidden)]
    pub fn __reading_input(&self) -> bool {
        !self.panicked.load(std::sync::atomic::Ordering::Acquire)
            && self
                .thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Engine {
    fn drop(&mut self) {
        // Dropped on the platform's main thread: a script still running is
        // aborted rather than waited for, after the app's quit listeners
        // had their time (GPUI's shutdown waits for its quit observers so).
        if self
            .quit_listeners
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            self.host.request_shutdown(&self.control.tx);
            let deadline = Instant::now() + QUIT_TIMEOUT + QUIT_GRACE;
            while self.thread.as_ref().is_some_and(|t| !t.is_finished())
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        self.host.shutdown(&self.control.tx, &self.stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// The engine thread turns input into frames: it is as latency-critical as
/// the UI thread. Without this, Apple platforms may run it on efficiency
/// cores at low clock speeds.
fn raise_thread_priority() {
    #[cfg(target_vendor = "apple")]
    // SAFETY: changes the QoS class of the calling thread only.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// Runs `f` inside an Objective-C autorelease pool on Apple platforms.
///
/// The engine thread has no run loop, so objects autoreleased by CoreText,
/// Foundation, AppKit or UIKit during startup or a turn would otherwise stay
/// allocated until the thread exits.
fn with_autorelease_pool<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_vendor = "apple")]
    {
        objc2::rc::autoreleasepool(|_| f())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        f()
    }
}

/// How long the engine runs the app's quit listeners at most.
#[cfg(not(target_arch = "wasm32"))]
use nsh_core::element::desktop::QUIT_TIMEOUT;

/// What the dropping [`Engine`] waits past [`QUIT_TIMEOUT`] for the engine
/// to finish its last turn before interrupting JS.
#[cfg(not(target_arch = "wasm32"))]
const QUIT_GRACE: Duration = Duration::from_millis(20);

/// A resize this soon after the last is one of a burst, a window being
/// dragged; this long after the last the burst is over ([`Core::set_resizing`]).
/// So is a burst of commits that lay text out at other widths, whatever
/// changed them ([`note_text_kept`]).
const RESIZE_BURST_GAP: Duration = Duration::from_millis(120);

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments, reason = "engine thread launch state")]
fn run<M: TextEngine + 'static, F: FnOnce() -> M, S: MountSink>(
    mut config: EngineConfig,
    make_text_engine: F,
    sink: S,
    messages: (Sender<Message>, Receiver<Message>),
    stop: Arc<std::sync::atomic::AtomicBool>,
    quit_listeners: Arc<std::sync::atomic::AtomicBool>,
    downloads: nsh_core::webview::downloads::DownloadCleanup,
    resources: LaunchResources,
) {
    let (tx, rx) = messages;
    raise_thread_priority();
    config.context = app_context(&config);
    // The thread's time is the engine's from its first line of JS on.
    let _clock = config.clock.enter();
    let _context = config.context.enter();
    let Some(mut driver) = with_autorelease_pool(|| {
        Driver::start(
            config,
            make_text_engine(),
            Rc::new(sink),
            tx,
            &rx,
            stop,
            resources,
        )
    }) else {
        return;
    };
    driver.state.core.set_download_cleanup(downloads);
    driver.quit_listeners = quit_listeners;
    driver.sync_quit_listeners();
    drive(&mut driver, &rx);
    driver.quit(&rx);
    // Stopped on purpose (a crash never gets here): a trial is over.
    if let Some(trial) = &driver.trial {
        trial.healthy();
    }
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    for trial in driver.active_extension_trials.values() {
        trial.healthy();
    }
    with_autorelease_pool(|| drop(driver));
}

/// Runs the engine's loop until it stops.
#[cfg(not(target_arch = "wasm32"))]
fn drive<M: TextEngine + 'static>(driver: &mut Driver<M>, rx: &Receiver<Message>) {
    loop {
        let message = match driver.deadline() {
            Some(deadline) => match rx.recv_deadline(deadline) {
                Ok(message) => Some(message),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => None,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(message) => Some(message),
                Err(_) => return,
            },
        };
        let running = with_autorelease_pool(|| {
            let started = driver.state.perf.is_some().then(Instant::now);
            if let Some(message) = message {
                let until = Instant::now() + COALESCE_LONGEST;
                let queued = std::iter::from_fn(|| {
                    if Instant::now() < until {
                        rx.try_recv().ok()
                    } else {
                        None
                    }
                });
                if !driver.handle_queued(std::iter::once(message).chain(queued), rx) {
                    return false;
                }
            }
            driver.turn();
            driver.state.record_perf(started);
            driver.read_perf_stats();
            // A quiet moment collects only with nothing queued; a queue that
            // never empties still collects once the longest wait is over.
            if rx.is_empty() || driver.collection_overdue() {
                driver.collect_if_idle();
            }
            true
        });
        if !running {
            return;
        }
    }
}

/// An engine driven by its host's event loop instead of a thread of its
/// own: the browser's main thread in WebAssembly, where there are no
/// threads to block. Input sent through its [`EngineControl`] is handled
/// at the next [`LocalEngine::pump`].
pub struct LocalEngine<M: TextEngine + 'static> {
    /// Dropped while this engine's context is the thread's. The guard
    /// would otherwise end when `drop` returns, before the fields drop.
    driver: ManuallyDrop<Driver<M>>,
    rx: Receiver<Message>,
    control: EngineControl,
    /// The host's wake ([`LocalEngine::set_wake`]).
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Set while [`LocalEngine::pump`] runs: what it wakes it runs itself,
    /// so the host's wake is not called for it.
    pumping: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(not(target_arch = "wasm32"))]
    image_cache: Option<nsh_core::image::DiskCache>,
    media_files: Arc<nsh_core::access::MediaFiles>,
    /// [`LocalEngine::start_quit`] ran: the app's quit listeners start once.
    quit_started: bool,
}

impl<M: TextEngine + 'static> LocalEngine<M> {
    /// Starts the app (its first frame goes to `sink` before this returns);
    /// `None` if it could not start (reported to `sink`).
    pub fn start<S: MountSink>(config: EngineConfig, text_engine: M, sink: S) -> Option<Self> {
        Self::start_with(config, text_engine, sink, |_| {})
    }

    /// [`LocalEngine::start`], with `setup` sending input before the engine
    /// starts, as [`Engine::start_with`]'s does: the link that launched the
    /// app is there before its code runs.
    pub fn start_with<S: MountSink>(
        mut config: EngineConfig,
        text_engine: M,
        sink: S,
        setup: impl FnOnce(&EngineControl),
    ) -> Option<Self> {
        let resources = LaunchResources::open(&config);
        #[cfg(not(target_arch = "wasm32"))]
        let image_cache = resources.image_cache.clone();
        let media_files = resources.media_files.clone();
        let (tx, rx) = crossbeam_channel::unbounded();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let downloads = nsh_core::webview::downloads::DownloadCleanup::new();
        let control = EngineControl {
            tx: tx.clone(),
            events_sent: Arc::default(),
            modality: Arc::default(),
            downloads: downloads.clone(),
        };
        setup(&control);
        config.context = app_context(&config);
        let _clock = config.clock.enter();
        let _context = config.context.enter();
        let mut driver = with_autorelease_pool(|| {
            Driver::start(config, text_engine, Rc::new(sink), tx, &rx, stop, resources)
        })?;
        driver.state.core.set_download_cleanup(downloads);
        Some(LocalEngine {
            driver: ManuallyDrop::new(driver),
            rx,
            control,
            wake: None,
            pumping: Arc::default(),
            #[cfg(not(target_arch = "wasm32"))]
            image_cache,
            media_files,
            quit_started: false,
        })
    }

    /// The disk cache of the images the app downloads
    /// ([`EngineConfig::cache`]; `None`: none).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn image_cache(&self) -> Option<nsh_core::image::DiskCache> {
        self.image_cache.clone()
    }

    /// The immutable local-media roots granted by this engine configuration.
    pub fn media_files(&self) -> Arc<nsh_core::access::MediaFiles> {
        self.media_files.clone()
    }

    /// A handle for sending input.
    pub fn control(&self) -> EngineControl {
        self.control.clone()
    }

    /// Whether queued messages or due timers call for a pump in an otherwise
    /// idle host. This scheduling hint does not consume input or run app code.
    /// Hosts pump after enqueueing native input to deliver its callbacks.
    pub fn needs_pump(&self) -> bool {
        !self.rx.is_empty()
            || self
                .driver
                .deadline()
                .is_some_and(|due| due <= Instant::now())
    }

    /// Calls `wake` when there is work outside a [`pump`](Self::pump): a
    /// component task is woken or Rust posts a JS call while no pump runs
    /// (a callback of the host's completing what a task waits for, such as
    /// a WebSocket message through wasm-bindgen), once per wake-up, or a
    /// pump ends with work its bound left. The host then calls `pump` soon,
    /// instead of only at the deadline it returned or at the next input.
    /// What a pump wakes itself (a task waking another, a reply it hands
    /// over) it runs without calling `wake`. If work is already queued,
    /// this calls `wake` synchronously before returning.
    pub fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        let tx = self.control.tx.clone();
        let pumping = self.pumping.clone();
        let host = wake.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = tx.send(Message::Wake);
            // After the send: a pump that is ending sees the message
            // (`pump` clears the flag, then looks at the queue).
            if !pumping.load(std::sync::atomic::Ordering::SeqCst) {
                host();
            }
        });
        self.driver.state.core.set_task_notify(notify.clone());
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(chunks) = &self.driver.state.chunks {
            chunks.set_notify(notify.clone());
        }
        self.driver.state.net.notify.set(notify.clone());
        self.driver.posts.set_notify(notify);
        self.wake = Some(wake.clone());
        if !self.rx.is_empty() {
            wake();
        }
    }

    /// Serves `ui_sets` (a superset of the config's, after a UI set or
    /// part was registered while the app runs: the web runtime's late
    /// gates) to what is mounted from now on.
    pub fn extend_ui_sets(&mut self, ui_sets: &[nsh_core::element::Registry]) {
        #[cfg(feature = "js-core")]
        let sets: Vec<_> = nsh_core::runtime::registries()
            .iter()
            .chain(ui_sets)
            .cloned()
            .collect();
        #[cfg(not(feature = "js-core"))]
        let sets = ui_sets;
        #[cfg(feature = "js-core")]
        let sets = sets.as_slice();
        self.driver
            .state
            .core
            .extend_components(nsh_core::element::Registry::merged(sets));
    }

    /// Hands one key transition of the focused view `id` to the engine now,
    /// without waiting for a pump: sets
    /// [`nsh_core::KeyEvent::default_prevented`] from the mounted
    /// `captureKeys` rule of `id` or an enabled ancestor within its window
    /// (computed anew for this transition) and routes it as the engine's
    /// own input does, bubbling KeyDown and KeyUp to the enabled ancestors.
    /// It returns that decision, so an in-process host (a browser page) can
    /// consume the key before its default runs.
    ///
    /// `stroke` is the adapter's own canonical shortcut stroke for this
    /// transition (what its existing shortcut matcher uses); capture
    /// matching uses it as is, never the event's `key` or `code`. `None`: a
    /// key no shortcut names, which only `KeyCapture::All` captures.
    /// `payload` should be [`EventPayload::Key`]; any other payload is
    /// routed unchanged and the answer is false.
    #[doc(hidden)]
    pub fn key_event(
        &mut self,
        id: NodeId,
        kind: EventKind,
        mut payload: EventPayload,
        stroke: Option<nsh_core::keymap::Keystroke>,
    ) -> bool {
        let _clock = self.driver.clock.enter();
        let _context = self.driver.context.enter();
        with_autorelease_pool(|| {
            let prevented = match &mut payload {
                EventPayload::Key(event) => {
                    event.default_prevented =
                        self.driver.state.core.key_captured(id, stroke.as_ref());
                    event.default_prevented
                }
                _ => false,
            };
            self.driver
                .handle(Message::Event(id, kind, payload, None), &self.rx);
            prevented
        })
    }

    /// Whether `id` has a key listener or a capture rule on itself or an
    /// enabled logical ancestor up to its window root: an in-process host
    /// calls it before building a key payload, so a portaled overlay's
    /// logical ancestors are not missed. Heap free (one walk).
    #[doc(hidden)]
    pub fn key_interest(&self, id: NodeId) -> bool {
        self.driver.state.core.key_interest(id)
    }

    /// Whether JS committed ops no pump has taken yet: what a host callback
    /// queued while the platform applied the last batch, after the pump
    /// that produced it returned. A host that applies batches outside the
    /// pump (the web's deferred `flush`) checks this after applying, so the
    /// queued ops go on in the next turn now instead of waiting for the
    /// next scheduled wake.
    pub fn has_pending_ops(&self) -> bool {
        self.driver
            .script
            .as_ref()
            .is_some_and(Script::has_pending_ops)
    }

    /// Handles the input sent since the last call, runs what is due
    /// (timers, tasks) and commits. Returns when to call again at the
    /// latest (sooner if input arrives); `None`: only for input.
    pub fn pump(&mut self) -> Option<Instant> {
        let _clock = self.driver.clock.enter();
        let _context = self.driver.context.enter();
        self.pumping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Bounded: messages sent while handling (a task waking another)
        // are handled in the same call, a loop that never settles is not.
        // A round handles what was queued when it began, then turns: what
        // comes meanwhile (input that keeps coming, a listener that sends
        // more) waits for the next round, so it cannot hold off the
        // timers and the commit.
        for _ in 0..4 {
            with_autorelease_pool(|| {
                let started = self.driver.state.perf.is_some().then(Instant::now);
                let queued = self.rx.len();
                self.driver
                    .handle_queued(self.rx.try_iter().take(queued), &self.rx);
                self.driver.turn();
                self.driver.state.record_perf(started);
            });
            if self.rx.is_empty() {
                break;
            }
        }
        with_autorelease_pool(|| {
            self.driver.read_perf_stats();
            self.driver.collect_if_idle();
        });
        self.pumping
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // What the bound left waits for the next pump: soon, not at the
        // deadline.
        if !self.rx.is_empty()
            && let Some(wake) = &self.wake
        {
            wake();
        }
        self.driver.deadline()
    }

    /// The app ends while its host goes on a moment longer (a web page
    /// being discarded): starts the app's quit listeners' work
    /// ([`Core::start_quit`]) and runs what is due at once, as one
    /// [`pump`](Self::pump). What they do synchronously is done when this
    /// returns; their async work runs in the pumps the host still makes.
    /// An app ends once: later calls do nothing, as the desktops run the
    /// listeners once, as the process ends.
    #[doc(hidden)]
    pub fn start_quit(&mut self) {
        if std::mem::replace(&mut self.quit_started, true) {
            return;
        }
        {
            let _clock = self.driver.clock.enter();
            let _context = self.driver.context.enter();
            if !self.driver.state.core.has_quit_listeners() {
                return;
            }
            with_autorelease_pool(|| self.driver.state.core.start_quit());
        }
        self.pump();
    }
}

impl<M: TextEngine + 'static> Drop for LocalEngine<M> {
    fn drop(&mut self) {
        // Cancelling tasks and dropping what they captured reads this
        // engine's context. `run` keeps its guard across the driver's
        // drop; this path enters for the drop itself.
        let _context = self.driver.context.enter();
        with_autorelease_pool(|| {
            // SAFETY: `driver` is dropped once, here. `ManuallyDrop` keeps
            // the field drop from dropping it again.
            unsafe { ManuallyDrop::drop(&mut self.driver) };
        });
    }
}

/// One engine's state and the work of one wake-up, whoever drives it.
struct Driver<M: TextEngine + 'static> {
    state: State<Rc<M>>,
    script: Option<Script>,
    sink: Rc<dyn MountSink>,
    assets: Option<Arc<dyn Assets>>,
    /// A VM stopped for good (out of memory, over a quota) is reported
    /// once; its views stay as they were and no JS runs any more.
    stopped: bool,
    last_gc: Instant,
    gc_interval: Duration,
    last_gc_unparented_seq: u64,
    last_gc_net_hops: u64,
    /// True when the sandbox enforces hard memory or node quotas: retain
    /// post-commit idle GC so cycles cannot exhaust tight limits.
    has_quota: bool,

    /// Bytes the JS heap held right after the last idle collection.
    heap_after_gc: u64,
    /// When the last idle collection ran (`last_gc` also moves when one is
    /// put off).
    collected_at: Instant,
    /// When a message or a due timer last gave the engine work
    /// ([`IDLE_GC_QUIET`]).
    last_active: Instant,
    /// When the engine last took a message of a display frame
    /// ([`Message::paces_frames`], [`IDLE_GC_LONGEST_ANIMATING`]).
    last_display_frame: Option<Instant>,
    /// The queue of the JS calls Rust posts: its notify wakes the engine,
    /// as the core's task notify does ([`LocalEngine::set_wake`]).
    posts: nsh_core::element::Posts,
    /// The engine's clock, its thread's ([`Clock::enter`]).
    clock: Clock,
    /// The host's context, its thread's ([`EngineContext::enter`]).
    context: EngineContext,
    /// When the last display frame ran, on a clock that moves with the
    /// display's frames: the next one comes a frame after it.
    last_frame: Option<Instant>,
    /// A test holds the clock ([`EngineControl::hold_clock`]), and whether
    /// the display's frames moved it before: held, they do not, and one the
    /// app asks for waits for the test's next move of it.
    clock_held: Option<bool>,
    /// The engine's attachment to the embedding app's channel: its events
    /// come here while the engine runs.
    host_attachment: host_channel::HostAttachment,
    /// [`Bundle::trial`], told the app is healthy by the main thread once
    /// [`TRIAL_PERIOD`] passed ([`Driver::trial_ends`]), or when the engine
    /// stops after its first frame. Only the native engine thread ([`run`])
    /// stops that way; WebAssembly runs no trial.
    #[cfg(not(target_arch = "wasm32"))]
    trial: Option<Arc<dyn Trial>>,
    /// When the trial's period ends, on the engine's clock: [`TRIAL_PERIOD`]
    /// after the first frame. `None` once the main thread was asked, or
    /// without a trial.
    #[cfg(not(target_arch = "wasm32"))]
    trial_ends: Option<Instant>,
    /// The engine's own queue, which the main thread answers the trial's
    /// end on ([`Message::TrialHealthy`]).
    #[cfg(not(target_arch = "wasm32"))]
    trial_tx: Sender<Message>,
    /// Context needed to verify and stage runtime `Extensions.install` and
    /// `Extensions.uninstall` requests off-thread.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    extension_runtime: Option<RuntimeExtensionContext>,
    /// Shared asset overlay for runtime-installed extensions.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    dynamic_assets: Option<Arc<DynamicAssets>>,
    /// Core image loader context kept so dynamic extension asset updates can
    /// refresh `asset_base` without rebuilding the engine.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    image_context: nsh_core::image::loader::Context,
    /// Deadlines for runtime-installed extensions currently on trial.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    extension_trial_ends: Vec<(Instant, String, Arc<updates::ExtensionTrial>)>,
    /// Active runtime-installed extension trials whose `activate` succeeded
    /// and that should be accepted on clean shutdown if not yet promoted.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    active_extension_trials: std::collections::HashMap<String, Arc<updates::ExtensionTrial>>,
    /// Tells the dropping [`Engine`] whether the app has quit listeners.
    quit_listeners: Arc<std::sync::atomic::AtomicBool>,
    /// The quit listeners run ([`Driver::quit`]): frames are not submitted
    /// any more.
    quitting: bool,
}

/// Immutable host configuration bound at startup for verifying, staging, and
/// removing extensions at run time. Never falls back to replaceable package
/// assets.
#[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
#[derive(Clone)]
struct RuntimeExtensionContext {
    host: Option<updates::ExtensionHost>,
    updates_dir: Option<std::path::PathBuf>,
    extensions: ExtensionStates,
}

/// Resources opened once at engine launch and shared between [`Engine`] (the
/// platform thread) and [`Driver`] (the engine thread) so startup does not
/// canonicalize paths or open caches twice.
struct LaunchResources {
    access: Arc<Access>,
    media_files: Arc<nsh_core::access::MediaFiles>,
    #[cfg(not(target_arch = "wasm32"))]
    image_cache: Option<nsh_core::image::DiskCache>,
    #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
    bundle_paths: Option<nsh_core::access::TrustedPaths>,
}

impl LaunchResources {
    fn open(config: &EngineConfig) -> Self {
        let access = Arc::new(app_access(&config.app));
        let bundle_paths = match &config.app {
            App::Js(bundle) => Some(bundle_system_paths(config, bundle)),
            App::Rust(_) => None,
        };
        let media_files = Arc::new(media_files_with(config, &access, bundle_paths.as_ref()));
        #[cfg(not(target_arch = "wasm32"))]
        let image_cache = config.cache.open_images(config.app.app_id());
        Self {
            access,
            media_files,
            #[cfg(not(target_arch = "wasm32"))]
            image_cache,
            #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
            bundle_paths,
        }
    }
}

impl<M: TextEngine + 'static> Driver<M> {
    /// Sets up the core, starts the app and submits its first frame.
    fn start(
        mut config: EngineConfig,
        text_engine: M,
        sink: Rc<dyn MountSink>,
        tx: Sender<Message>,
        rx: &Receiver<Message>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        resources: LaunchResources,
    ) -> Option<Self> {
        config.pinned.apply(&mut config.environment);
        drawn_shaders(&mut config.environment, false);
        // WebAssembly runs no packaged apps' updates.
        #[cfg(not(target_arch = "wasm32"))]
        let trial = match &config.app {
            App::Js(bundle) => bundle.trial.clone(),
            App::Rust(_) => None,
        };
        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
        updates::started();
        #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
        let system_tx = tx.clone();
        #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
        let host_bridge = config.host.bridge(tx.clone());
        let host_tx = tx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let trial_tx = tx.clone();
        let text_engine = Rc::new(text_engine);
        let access = resources.access;
        // The app is laid out in its own points: the platform's divided by
        // the UI scale (`Core::set_ui_scale`).
        #[cfg(feature = "shader")]
        nsh_gpu::register_builtin_gpu_canvas();
        let app_env = config.environment.at_ui_scale();
        let mut core = Core::new(text_engine.clone(), config.viewport / app_env.ui_scale);
        core.set_ui_scale(app_env.ui_scale);
        // Explicit `<Window>` scenes default to `"platform"` (Windows and
        // Linux quit when the last window closes; macOS stays in the Dock),
        // while a plain root's implicit main window quits on close unless the
        // app explicitly sets `application.quitMode` or calls
        // `Application.setQuitMode`.
        core.__set_default_quit_mode(nsh_core::desktop::QuitMode::Platform);
        if let Some(mode) = config
            .app
            .application()
            .and_then(|options| options.__explicit_quit_mode())
        {
            core.set_quit_mode(mode);
        }
        core.set_content_culling(config.content_culling);
        if sink.needs_tree_order() {
            core.set_tree_order_tracking(true);
        } else {
            core.set_tree_order_on_restack(sink.needs_tree_order_on_restack());
        }
        core.set_projected_state_mounting(sink.needs_projected_states());
        // The runtime's JS-facing modules (`nsh/mobile`'s `TabBar`, `fs`,
        // `process`, `net`, ...) and the UI sets the host serves. Pure Rust
        // builds without `js-core` instantiate components directly by Rust
        // type and never resolve JS module specs through `Core`.
        #[cfg(feature = "js-core")]
        let sets: Vec<_> = nsh_core::runtime::registries()
            .iter()
            .chain(&config.ui_sets)
            .cloned()
            .collect();
        #[cfg(not(feature = "js-core"))]
        let sets = config.ui_sets.as_slice();
        #[cfg(feature = "js-core")]
        let sets = sets.as_slice();
        core.set_components(nsh_core::element::Registry::merged(sets));
        // The JS calls Rust posts queue in one place, which the core
        // releases in order with the ops (a post during a synchronous call)
        // and the script runs.
        let posts = nsh_core::element::Posts::new();
        core.set_posts(posts.clone());
        if let App::Js(_) = &config.app {
            // Only JS is limited (Rust code is as trusted as the platform).
            core.set_max_nodes(config.limits.max_nodes);
        }
        core.set_access(access.clone());
        if let App::Js(bundle) = &config.app {
            // What `//` media sources resolve against, as `fetch`'s URLs do.
            core.set_base_url(bundle.base_url.clone());
        }
        // The roots local media files are read under, as `fs/promises`
        // reads files (where it has a file system: the desktops).
        let media_files = resources.media_files;
        core.set_media_files(media_files.clone());
        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
        let extension_assets: ExtensionAssetDirs = Default::default();
        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
        let (dynamic_assets, effective_assets): (
            Option<Arc<DynamicAssets>>,
            Option<Arc<dyn Assets>>,
        ) = match &config.app {
            App::Js(_) => {
                let dyn_assets =
                    DynamicAssets::new(config.assets.clone(), extension_assets.clone());
                let as_trait: Arc<dyn Assets> = dyn_assets.clone();
                (Some(dyn_assets), Some(as_trait))
            }
            App::Rust(_) => (None, config.assets.clone()),
        };
        #[cfg(not(all(feature = "js-core", not(target_arch = "wasm32"))))]
        let effective_assets = config.assets.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let image_context = nsh_core::image::loader::Context {
            asset_base: effective_assets.as_ref().and_then(|a| a.base()),
            read_asset: effective_assets.clone().map(|assets| {
                Arc::new(move |uri: &str| assets.read(uri)) as nsh_core::image::loader::ReadAsset
            }),
            access: access.clone(),
            media_files,
            // The same cache as the platform's ([`Engine::image_cache`]).
            disk: resources.image_cache,
            // The platform's, if it set one ([`nsh_core::image::loader::set_transport`]).
            transport: None,
        };
        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
        core.set_image_context(image_context.clone());
        #[cfg(all(not(feature = "js-core"), not(target_arch = "wasm32")))]
        core.set_image_context(image_context);
        core.set_storage(app_storage(&config));
        core.set_data_dir(data_dir(&config));
        // What a Rust app's `prompt_for_update` checks with; a JS app's VM
        // gets its own below.
        core.set_updater(match &config.app {
            App::Js(bundle) => UpdaterOverNetwork::host(
                config.network.clone(),
                config.assets.clone(),
                bundle,
                extension_states(bundle),
                &config.ui_sets,
            ),
            App::Rust(_) => UpdaterOverNetwork::of(config.network.clone(), config.assets.clone()),
        });
        core.set_clipboard(config.clipboard.clone());
        core.set_picker(config.picker.clone());
        core.set_app_links(config.app.links().clone());
        core.set_app_info(config.app.app_info().cloned());
        // Every VM reads the core's address where it is (`UrlScheme.url()`).
        #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
        let app_url = core.app_url_cell();
        #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
        let media_session = core.media_session_cell();
        core.set_audio(config.audio.clone());
        core.set_window_backend(config.windows.clone());
        core.set_login_item(config.login_item.clone());
        core.set_font_scale(app_env.font_scale);
        core.set_font_weight_offset(app_env.font_weight_offset);
        core.set_class_environment(class_environment(&app_env));
        core.set_header_heights(config.header_heights.0, config.header_heights.1);
        if let Some(source) = sink.header_heights_source() {
            core.__set_header_heights_source(source);
        }
        core.set_safe_area(insets(&app_env));
        core.set_environment(ui_environment(&app_env, config.viewport / app_env.ui_scale));
        // After the environment: a surface without a window takes no
        // attributes.
        if let Some(window) = config.app.main_window() {
            core.set_main_window(window);
        }
        if let Some(first) = config.context.get::<FirstWindowSize>() {
            core.__set_first_window_size(first.0);
        }
        // WebAssembly has no threads for a runtime: tasks' timers are
        // `nsh_core::time`'s there, fired by the driver. Defer creating the
        // shared tokio pool until the first async component task or blocking
        // call actually runs.
        #[cfg(not(target_arch = "wasm32"))]
        match config.runtime.clone() {
            Some(runtime) => core.set_task_runtime(runtime),
            None => core.set_task_runtime_lazy(shared_runtime),
        }
        // Where the fonts below report a failure that comes after the WOFF
        // decoder they waited for.
        let late_fonts = LateFontErrors::default();
        // A Rust app's theme and fonts come with its root (a JS app's from
        // its bundle).
        if let App::Rust(root) = &config.app {
            if let Some(tokens) = root.tokens_ref() {
                core.set_tokens(tokens.clone());
            }
            if let Some(appearance) = root.appearance_ref() {
                core.set_appearance(appearance);
            }
            if let Some(translations) = root.translations_ref() {
                core.set_translations(translations.clone());
            }
            for font in root.fonts() {
                let report = late_fonts.reporter(|err| LateFontError::App {
                    message: format!("font failed: {err}"),
                    package: None,
                });
                if let Err(err) = core.register_font_or_report(font, report) {
                    log::error!("font failed: {err}");
                    sink.report(&AppError::new(
                        AppErrorKind::Asset,
                        &format!("font failed: {err}"),
                    ));
                }
            }
        }
        // The fonts the UI sets' crates ship for this target, before
        // anything is measured.
        let os = config.environment.os;
        let fonts = config
            .ui_sets
            .iter()
            .flat_map(nsh_core::element::Registry::scoped_asset_files)
            .filter(|(targets, _)| targets.is_empty() || targets.contains(&os))
            .map(|(_, file)| file)
            .filter(|file| file.kind == nsh_core::element::AssetKind::Font);
        let package = match &config.app {
            App::Js(bundle) => bundle.package.clone(),
            App::Rust(_) => None,
        };
        for font in fonts {
            let uri = font.uri;
            let late = package.clone();
            let report = late_fonts.reporter(move |err| LateFontError::App {
                message: format!("font failed: {uri}: {err}"),
                package: late,
            });
            let result = register_asset_font(&mut core, config.assets.as_deref(), font.uri, report);
            if let Err(err) = result {
                log::error!("font failed: {}: {err}", font.uri);
                let message = format!("font failed: {}: {err}", font.uri);
                sink.report(
                    &AppError::new(AppErrorKind::Asset, &message).with_package(package.clone()),
                );
            }
        }
        // A task woken on any thread wakes the loop, and so does a JS call
        // Rust queues.
        let wake = tx.clone();
        core.set_task_notify(Arc::new(move || {
            let _ = wake.send(Message::Wake);
        }));
        let wake = tx.clone();
        posts.set_notify(Arc::new(move || {
            let _ = wake.send(Message::Wake);
        }));
        // The embedding app's tokens sent before the start
        // (`Engine::start_with`) are there as the bundle evaluates, so its
        // first render reads them; the rest comes after it, in order.
        // So are the displays, which the app reads as it first renders,
        // and the link that launched the app, which its first `url()` reads
        // (the core keeps it for the first `open` listener too).
        let mut early = Vec::new();
        let mut early_events_handled = 0u64;
        let mut displays: Arc<[nsh_core::desktop::Display]> = Arc::from(Vec::new());
        while let Ok(message) = rx.try_recv() {
            match message {
                Message::Tokens(tokens) => core.set_host_tokens(tokens.map(|t| *t)),
                Message::HostFont(data) => {
                    if let Err(err) = core.register_font(&data) {
                        log::error!("font failed: {err}");
                    }
                }
                Message::Displays(list) => {
                    core.set_displays(list.clone());
                    displays = list;
                }
                Message::Event(nsh_core::ROOT_ID, EventKind::UrlScheme, payload, _) => {
                    core.component_event(nsh_core::ROOT_ID, EventKind::UrlScheme, &payload);
                    early_events_handled += 1;
                }
                message => early.push(message),
            }
        }
        let js_tokens = core.tokens().clone();
        let js_appearance = core.appearance();
        let state = State {
            core,
            late_fonts,
            published_content_height: None,
            js_tokens,
            js_appearance,
            frame_requested: false,
            leftover_turns: 0,
            frame_turn: false,
            frames_seen: false,
            ops: Vec::new(),
            op_runs: Vec::new(),
            binds: Vec::new(),
            events: Vec::new(),
            trace: config.trace,
            perf: None,
            perf_stats_at: None,
            perf_memory_at: None,
            perf_commit: perf::CommitTiming::default(),
            perf_work: nsh_core::WorkCounts::default(),
            nodes_changed_since_gc: false,
            hot: Vec::new(),
            scroll_events: FxHashMap::default(),
            touch_move: None,
            mouse_moves: Vec::new(),
            mouse_moved: None,
            key_path: Vec::new(),
            sets_seen: FxHashMap::default(),
            resized: None,
            roots_resized: Vec::new(),
            screen: ScreenLengths {
                viewport: config.viewport,
                ..ScreenLengths::default()
            },
            resize_burst_ends: None,
            text_kept_until: None,
            window_state: WindowStateReport {
                shown: config.environment.window_state,
                ..WindowStateReport::default()
            },
            events_handled: early_events_handled,
            events_reported: 0,
            pinned: config.pinned,
            environment: config.environment,
            shaders_unavailable: false,
            app_environment: HostEnvironment::default(),
            host: config.host.clone(),
            url_opens: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            chunks: config.chunk_loader.clone().map(|loader| {
                chunks::Loads::new(
                    loader,
                    config.runtime.clone().unwrap_or_else(shared_runtime),
                    tx.clone(),
                )
            }),
            host_requests: Vec::new(),
            net: Net {
                network: config.network.clone(),
                tx,
                notify: NetNotify::default(),
                queue: NetworkQueue::default(),
                inflight: FxHashMap::default(),
                tasks: Vec::new(),
                abandoned: Vec::new(),
                access: access.clone(),
                hops: 0,
                assets: effective_assets.clone(),
                #[cfg(not(target_arch = "wasm32"))]
                runtime: config.runtime.clone(),
            },
        };

        let mut environment = config.environment;
        environment.window = config.viewport;
        let environment = environment.at_ui_scale();
        let start = Instant::now();
        let mut driver = Driver {
            state,
            script: None,
            sink: sink.clone(),
            assets: effective_assets.clone(),
            stopped: false,
            last_gc: Instant::now(),
            gc_interval: IDLE_GC_INTERVAL,
            last_gc_unparented_seq: 0,
            last_gc_net_hops: 0,
            has_quota: config.limits.memory_bytes > 0 || config.limits.max_nodes < usize::MAX,
            heap_after_gc: 0,
            collected_at: Instant::now(),
            last_active: Instant::now(),
            last_display_frame: None,
            posts: posts.clone(),
            clock: config.clock.clone(),
            context: config.context.clone(),
            last_frame: None,
            clock_held: None,
            host_attachment: config.host.attach(host_tx, rx.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            trial,
            #[cfg(not(target_arch = "wasm32"))]
            trial_ends: None,
            #[cfg(not(target_arch = "wasm32"))]
            trial_tx,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            extension_runtime: None,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            dynamic_assets,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            image_context,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            extension_trial_ends: Vec::new(),
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            active_extension_trials: std::collections::HashMap::new(),
            quit_listeners: Arc::default(),
            quitting: false,
        };
        let eval_us = match &config.app {
            App::Js(bundle) => {
                #[cfg(any(feature = "js-core", all(feature = "browser", target_arch = "wasm32")))]
                let system = {
                    let extensions = extension_states(bundle);
                    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
                    let (extension_runtime, extension_assets_changed) = {
                        let profile = host_profile(&config.ui_sets);
                        driver.extension_runtime = Some(RuntimeExtensionContext {
                            host: updates::read_extension_host(bundle, &profile),
                            updates_dir: data_dir(&config).map(|d| d.join(updates::DIR)),
                            extensions: extensions.clone(),
                        });
                        let runtime_tx = system_tx.clone();
                        let runtime_handler: Rc<dyn Fn(nsh_js::runtime_extensions::Event)> =
                            Rc::new(move |event| {
                                use nsh_js::runtime_extensions::Event;
                                let msg = match event {
                                    Event::Install { request_id, source } => {
                                        Message::ExtensionInstall(request_id, source)
                                    }
                                    Event::Uninstall { request_id, id } => {
                                        Message::ExtensionUninstall(request_id, id)
                                    }
                                    Event::Activated(id) => Message::ExtensionActivated(id),
                                    Event::Restored(id) => Message::ExtensionRestored(id),
                                };
                                let _ = runtime_tx.send(msg);
                            });
                        let assets_tx = system_tx.clone();
                        let assets_changed: Rc<dyn Fn()> = Rc::new(move || {
                            let _ = assets_tx.send(Message::ExtensionAssetsChanged);
                        });
                        (Some(runtime_handler), Some(assets_changed))
                    };
                    script::SystemConfig {
                        access: (*access).clone(),
                        websocket: config.websocket.clone(),
                        refuse_connections: config.refuse_connections.clone(),
                        filesystem: config.filesystem.clone(),
                        updater: UpdaterOverNetwork::host(
                            config.network.clone(),
                            config.assets.clone(),
                            bundle,
                            extensions.clone(),
                            &config.ui_sets,
                        ),
                        extensions,
                        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
                        extension_assets,
                        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
                        extension_runtime,
                        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
                        extension_assets_changed,
                        app_url: app_url.clone(),
                        media_session: media_session.clone(),
                        data_dir: data_dir(&config),
                        // Nowhere on the web, where no file runs.
                        #[cfg(not(target_arch = "wasm32"))]
                        asset_base: effective_assets.as_ref().and_then(|a| a.base()),
                        #[cfg(target_arch = "wasm32")]
                        asset_base: None,
                        paths: resources
                            .bundle_paths
                            .unwrap_or_else(|| bundle_system_paths(&config, bundle)),
                        wake: Arc::new(move || {
                            let _ = system_tx.send(Message::Wake);
                        }),
                        host: Rc::new(host_bridge),
                        lazy_rows: config.content_culling,
                        #[cfg(feature = "js-core")]
                        embedded: config.context.get::<EmbeddedHost>().is_some(),
                    }
                };
                #[cfg(not(any(
                    feature = "js-core",
                    all(feature = "browser", target_arch = "wasm32")
                )))]
                let system = script::SystemConfig;
                let (script, eval_us) = Script::start(
                    bundle,
                    config.limits,
                    &config.ui_sets,
                    posts,
                    &environment,
                    &displays,
                    driver.state.js_tokens.clone(),
                    driver.state.core.theme_tokens(),
                    text_engine,
                    stop,
                    sink,
                    system,
                )?;
                driver.script = Some(script);
                eval_us
            }
            App::Rust(root) => {
                driver.state.core.mount_root(root);
                0
            }
        };
        let Driver {
            state,
            script,
            sink,
            assets,
            ..
        } = &mut driver;
        let script = script.as_ref();
        // What was sent before the start (`Engine::start_with`) is in the
        // first frame; a move of the clock comes after it.
        let mut moves = Vec::new();
        let pending = early
            .into_iter()
            .chain(std::iter::from_fn(|| rx.try_recv().ok()));
        for message in pending {
            match message {
                Message::Advance(..) | Message::Flush(..) | Message::HoldClock(..) => {
                    moves.push(message);
                }
                #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
                Message::ExtensionInstall(..)
                | Message::ExtensionInstallDone(..)
                | Message::ExtensionActivated(..)
                | Message::ExtensionRestored(..)
                | Message::ExtensionAssetsChanged
                | Message::ExtensionUninstall(..)
                | Message::ExtensionUninstallDone(..)
                | Message::ExtensionTrialHealthy(..) => {
                    moves.push(message);
                }
                other => {
                    if !handle(script, state, other) {
                        return None;
                    }
                }
            }
        }
        // Workers may finish while the first bundle evaluates. Deliver their
        // completions even when the startup drain already consumed their wakeup.
        if let Some(script) = script {
            script.run_system();
        }
        state.load_fonts(script, assets.as_deref(), &**sink);
        // A TSX app's windows of its own (the update prompt) render beside
        // its root, after it, as a Rust app's do (`Core::mount_root`).
        if script.is_some() {
            state.core.mount_opened_windows();
        }
        let batch = state.commit(script);
        if state.submit_mount(&**sink, batch) && state.trace {
            log::info!(
                target: "nsh::perf",
                "first frame: eval {eval_us}µs, total {}µs",
                start.elapsed().as_micros()
            );
        }
        state.run_on_main_thread(&**sink);
        if let Some(script) = script {
            script.notify_ready();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if driver.trial.is_some() {
            driver.trial_ends = Some(nsh_core::time::now() + TRIAL_PERIOD);
        }
        // A resize that came while the app started is in the first frame:
        // reported as a turn reports it, or a platform waiting for the
        // layout at that size waits until something else wakes the engine.
        driver.after_submit();
        for message in moves {
            if !driver.handle(message, rx) {
                return None;
            }
        }
        driver
            .state
            .maybe_record_memory_sample(driver.script.as_ref(), true);
        Some(driver)
    }

    /// When the loop wakes next for timers or throttled work (excluding idle GC).
    #[cfg(not(target_arch = "wasm32"))]
    fn work_deadline(&self) -> Option<Instant> {
        if self.clock.is_manual() {
            None
        } else {
            self.due()
        }
    }

    /// When the loop wakes next: for the next timer or throttled event
    /// (on the system's clock; a manual one moves only when told), or the
    /// idle collection (the system's time, whatever the clock).
    fn deadline(&self) -> Option<Instant> {
        let gc_deadline = self.needs_gc().then(|| self.next_gc());
        // The text kept for the next width only lets go of memory when it
        // comes due, which changes nothing a test waits for: it wakes the
        // loop, but is not part of `due` (a flush's report).
        let due = if self.clock.is_manual() {
            None
        } else {
            // So does the trial's end: on a manual clock, the turn that
            // ends a move of it sees it.
            #[cfg(not(target_arch = "wasm32"))]
            let trial_ends = self.trial_ends;
            #[cfg(target_arch = "wasm32")]
            let trial_ends = None;
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            let ext_trial_ends = self
                .extension_trial_ends
                .iter()
                .map(|(ends, _, _)| *ends)
                .min();
            #[cfg(not(all(feature = "js-core", not(target_arch = "wasm32"))))]
            let ext_trial_ends = None;
            [
                self.due(),
                self.state.text_kept_until,
                trial_ends,
                ext_trial_ends,
            ]
            .into_iter()
            .flatten()
            .min()
        };
        [due, gc_deadline, self.state.perf_stats_at]
            .into_iter()
            .flatten()
            .min()
    }

    /// Reads the performance monitor for `perfStats()` when a reading is
    /// due, once a second while it measures, and what the app holds when
    /// no idle collection read it for [`PERF_MEMORY_INTERVAL`].
    fn read_perf_stats(&mut self) {
        if let (Some(script), Some(monitor)) = (&self.script, &self.state.perf) {
            let (count, longest) = script.take_auto_gcs();
            if count > 0 {
                monitor.record_auto_gcs(count, longest);
            }
        }
        let Some(at) = self.state.perf_stats_at else {
            return;
        };
        let now = Instant::now();
        if now < at {
            return;
        }
        self.state.perf_stats_at = Some(now + PERF_STATS_INTERVAL);
        self.state
            .maybe_record_memory_sample(self.script.as_ref(), false);
        let Some(stats) = self.state.perf.as_ref().map(|m| m.snapshot().stats()) else {
            return;
        };
        self.state.core.set_perf_stats(Some(stats));
        if let Some(script) = &self.script {
            script.set_perf_stats(Some(&stats));
        }
        let batch = self.state.commit(self.script.as_ref());
        self.state.submit_mount(&*self.sink, batch);
        self.state.run_on_main_thread(&*self.sink);
    }

    /// When the next timer, task timer or throttled scroll or mouse move
    /// is due, on the engine's clock.
    fn due(&self) -> Option<Instant> {
        [
            self.script.as_ref().and_then(Script::next_timer),
            self.state.next_scroll_event(),
            self.state.next_mouse_move(),
            self.state.core.next_task_timer(),
            self.state.core.next_state_timer(),
            self.state.core.download_deadline(),
            self.state.resize_burst_ends,
            self.state.window_state.settles,
            // A commit that ran out of rounds with work left (an answer
            // whose continuation asked again, #4762) goes on in a turn now:
            // nothing else may come to run it. Past a few such turns in a
            // row it waits for a frame (`request_frame`), or the clock
            // would never move on.
            (self.state.work_left_over(self.script.as_ref())
                && self.state.leftover_turns <= MAX_LEFTOVER_TURNS)
                .then(|| self.clock.now()),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Syncs the core image loader and JS system asset base with the current
    /// runtime-installed extension asset directories and invalidates cached
    /// decoded images so upgraded or removed assets take effect immediately.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    fn refresh_extension_asset_base(&mut self) {
        let Some(dynamic) = &self.dynamic_assets else {
            return;
        };
        nsh_core::image::loader::loader().clear();
        let installed: Vec<_> = dynamic
            .extension_dirs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        self.sink.installed_extension_assets(&installed);
        let base = dynamic.base();
        self.image_context.asset_base = base.clone();
        self.state
            .core
            .set_image_context(self.image_context.clone());
        if let Some(script) = &self.script {
            script.set_system_asset_base(base);
        }
    }

    /// Verifies and stages a runtime `Extensions.install` request off the
    /// engine thread.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    fn start_extension_install(
        &mut self,
        request_id: u64,
        source: nsh_js::runtime_extensions::Source,
    ) {
        let Some(ctx) = self.extension_runtime.clone() else {
            if let Some(script) = &self.script {
                script.install_extension_done(
                    request_id,
                    Err((
                        "this host runs no extensions".into(),
                        Some(nsh_core::element::codes::UNAVAILABLE),
                    )),
                );
            }
            return;
        };
        let Some(host) = ctx.host.clone() else {
            if let Some(script) = &self.script {
                script.install_extension_done(
                    request_id,
                    Err((
                        "the app has no valid host extension configuration".into(),
                        Some(nsh_core::element::codes::UNAVAILABLE),
                    )),
                );
            }
            return;
        };
        let Some(updates_dir) = ctx.updates_dir.clone() else {
            if let Some(script) = &self.script {
                script.install_extension_done(
                    request_id,
                    Err((
                        "the app has no data directory for extensions".into(),
                        Some(nsh_core::element::codes::UNAVAILABLE),
                    )),
                );
            }
            return;
        };
        let running_builds: std::collections::HashMap<String, u64> = ctx
            .extensions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|info| {
                matches!(
                    info.state,
                    nsh_core::runtime::ExtensionState::Running
                        | nsh_core::runtime::ExtensionState::Trial
                )
            })
            .map(|info| (info.id.clone(), info.build))
            .collect();
        let tx = self.trial_tx.clone();
        let notify = self.state.net.notify.clone();
        let runtime = self.state.net.runtime.get_or_insert_with(shared_runtime);
        drop(runtime.spawn_blocking(move || {
            let outcome =
                updates::install_extension_runtime(source, &updates_dir, &host, &running_builds)
                    .map_err(|msg| {
                        if msg == "the app runs no extensions"
                            || msg == "the app trusts no extension roots"
                        {
                            (msg, Some(nsh_core::element::codes::UNAVAILABLE))
                        } else {
                            (msg, None)
                        }
                    });
            let _ = tx.send(Message::ExtensionInstallDone(request_id, Box::new(outcome)));
            notify.wake();
        }));
    }

    /// Cancels active trials and removes an extension's on-disk files off the
    /// engine thread while preserving trust-store rollback floors. Runtime
    /// registry and asset state are cleared only after disk removal succeeds.
    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    fn start_extension_uninstall(&mut self, request_id: u64, id: String) {
        let Some(ctx) = self.extension_runtime.clone() else {
            if let Some(script) = &self.script {
                script.uninstall_extension_done(
                    request_id,
                    &id,
                    Err((
                        "this host runs no extensions".into(),
                        Some(nsh_core::element::codes::UNAVAILABLE),
                    )),
                );
            }
            return;
        };
        if ctx.host.is_none() {
            if let Some(script) = &self.script {
                script.uninstall_extension_done(
                    request_id,
                    &id,
                    Err((
                        "the app has no valid host extension configuration".into(),
                        Some(nsh_core::element::codes::UNAVAILABLE),
                    )),
                );
            }
            return;
        }
        let Some(updates_dir) = ctx.updates_dir.clone() else {
            if let Some(script) = &self.script {
                script.uninstall_extension_done(
                    request_id,
                    &id,
                    Err((
                        "the app has no data directory for extensions".into(),
                        Some(nsh_core::element::codes::UNAVAILABLE),
                    )),
                );
            }
            return;
        };
        if let Some(trial) = self.active_extension_trials.remove(&id) {
            trial.cancel();
        }
        self.extension_trial_ends
            .retain(|(_, existing, _)| existing != &id);
        if let Some(script) = &self.script {
            script.cancel_extension_trials(&id);
        }
        let tx = self.trial_tx.clone();
        let notify = self.state.net.notify.clone();
        let runtime = self.state.net.runtime.get_or_insert_with(shared_runtime);
        drop(runtime.spawn_blocking(move || {
            let result =
                updates::uninstall_extension_runtime(&id, &updates_dir).map_err(|msg| (msg, None));
            let _ = tx.send(Message::ExtensionUninstallDone(request_id, id, result));
            notify.wake();
        }));
    }

    fn handle_queued(
        &mut self,
        messages: impl Iterator<Item = Message>,
        rx: &Receiver<Message>,
    ) -> bool {
        let mut messages = messages.peekable();
        let mut pending: Option<(Message, Option<Box<Environment>>)> = None;
        while let Some(message) = messages.next() {
            let size = match &message {
                Message::Resize(size) | Message::RootSize(_, size, _) => Some(*size),
                _ => None,
            };
            let env = size.and_then(|size| {
                match messages.next_if(|next| {
                    matches!(next, Message::Environment(e) if e.window == size
                        && **e == Environment { window: size, ..self.state.environment })
                }) {
                    Some(Message::Environment(e)) => Some(e),
                    _ => None,
                }
            });
            if let Some((prev, old_env)) = pending.take() {
                let same_root = match (&prev, &message) {
                    (Message::Resize(_), Message::Resize(_)) => true,
                    (Message::RootSize(a, _, x), Message::RootSize(b, _, y)) => a == b && x == y,
                    _ => false,
                };
                if same_root && old_env.is_some() == env.is_some() {
                    note_resize_burst(&mut self.state, nsh_core::time::now());
                } else {
                    self.handle(prev, rx);
                    if let Some(e) = old_env {
                        self.handle(Message::Environment(e), rx);
                    }
                }
            }
            if size.is_some() {
                pending = Some((message, env));
            } else if !self.handle(message, rx) {
                return false;
            }
        }
        if let Some((size, env)) = pending {
            self.handle(size, rx);
            if let Some(e) = env {
                self.handle(Message::Environment(e), rx);
            }
        }
        true
    }

    /// Handles one message; false on shutdown.
    fn handle(&mut self, message: Message, rx: &Receiver<Message>) -> bool {
        self.last_active = Instant::now();
        if message.paces_frames() {
            self.last_display_frame = Some(self.last_active);
        }
        match message {
            // A flush or clock move inside `quit` drains the same queue;
            // what it takes belongs to the next app exactly as what `quit`
            // takes itself.
            message @ Message::HostEvent(..) if self.quitting => {
                self.host_attachment.keep(message);
                true
            }
            // The quit is already a shutdown's doing; one repeated while it
            // runs (the dropping engine's final interrupt) is not a new one.
            Message::Shutdown if self.quitting => true,
            Message::ShaderPipelineRefused(id, revision)
            | Message::ShaderFirstFrame(id, revision) => {
                let ready = matches!(message, Message::ShaderFirstFrame(..));
                // A preceding handler may have replaced the source in this same
                // turn. Apply its JS ops and Rust bindings before checking the result.
                let script = self.script.as_ref();
                self.state.deliver_queued_events(script);
                self.state.dispatch_mouse_moves(script);
                let batch = self.state.commit(script);
                if !self.quitting {
                    self.state.submit_mount(&*self.sink, batch);
                }
                let event = if ready {
                    self.state
                        .core
                        .shader_first_frame(id, revision)
                        .map(|payload| (EventKind::Ready, payload))
                } else {
                    self.state
                        .core
                        .shader_pipeline_refused(id, revision)
                        .map(|payload| (EventKind::Error, payload))
                };
                if let Some((kind, payload)) = event {
                    self.state.events.push(JsEvent::Event(id, kind, payload));
                    self.state.deliver_events(script);
                }
                true
            }
            Message::Event(id, EventKind::AuxClick, payload, lifetime) => {
                // Preceding `onMouseUp` (or inner `onAuxClick`) handlers in the
                // same turn may have removed or disabled the pressed target or
                // an outer listener. Commit their ops and Rust bindings before
                // deciding whether this `AuxClick` still dispatches.
                let script = self.script.as_ref();
                self.state.deliver_queued_events(script);
                self.state.dispatch_mouse_moves(script);
                let batch = self.state.commit(script);
                if !self.quitting {
                    self.state.submit_mount(&*self.sink, batch);
                }
                handle(
                    self.script.as_ref(),
                    &mut self.state,
                    Message::Event(id, EventKind::AuxClick, payload, lifetime),
                )
            }
            Message::Advance(by, advance, done) => {
                // Withdrawn, the move came too late for its sender: moving
                // the clock now would move it under a later step.
                if !advance.take() {
                    return true;
                }
                let running = self.advance(by, rx, self.frames_on_the_way());
                done();
                running
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionInstall(request_id, source) => {
                self.start_extension_install(request_id, source);
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionInstallDone(request_id, result) => {
                if let Some(script) = &self.script {
                    let assets_changed = script.install_extension_done(request_id, *result);
                    if assets_changed {
                        self.refresh_extension_asset_base();
                    }
                }
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionActivated(id) => {
                if let Some(script) = &self.script
                    && let Some(trial) = script.on_extension_activated(&id)
                {
                    let ends = nsh_core::time::now() + TRIAL_PERIOD;
                    self.extension_trial_ends
                        .retain(|(_, existing, _)| existing != &id);
                    self.extension_trial_ends
                        .push((ends, id.clone(), trial.clone()));
                    if let Some(old) = self.active_extension_trials.insert(id, trial) {
                        old.cancel();
                    }
                }
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionRestored(id) => {
                if let Some(script) = &self.script {
                    script.on_extension_restored(&id);
                    self.refresh_extension_asset_base();
                }
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionAssetsChanged => {
                self.refresh_extension_asset_base();
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionUninstall(request_id, id) => {
                self.start_extension_uninstall(request_id, id);
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionUninstallDone(request_id, id, result) => {
                let assets_changed = result.is_ok()
                    && self
                        .script
                        .as_ref()
                        .is_some_and(|script| script.finalize_extension_uninstall(&id));
                if assets_changed {
                    self.refresh_extension_asset_base();
                }
                if let Some(script) = &self.script {
                    script.uninstall_extension_done(request_id, &id, result);
                }
                true
            }
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            Message::ExtensionTrialHealthy(id, trial) => {
                let same = self
                    .active_extension_trials
                    .get(&id)
                    .is_some_and(|active| Arc::ptr_eq(active, &trial));
                if same {
                    let promoted = trial.try_accept();
                    self.active_extension_trials.remove(&id);
                    if let Some(script) = &self.script {
                        let state = if promoted {
                            nsh_core::runtime::ExtensionState::Running
                        } else {
                            nsh_core::runtime::ExtensionState::Failed
                        };
                        script.mark_extension_state(&id, state);
                    }
                }
                true
            }
            Message::HoldClock(held, done) => {
                // (Nothing holds the system's clock.)
                if held && self.clock.is_manual() {
                    // What it goes back to: the first of a run of holds notes it.
                    self.clock_held
                        .get_or_insert(self.clock.moves_with_frames());
                    self.clock.move_with_frames(false);
                } else if let Some(frames) = self.clock_held.take() {
                    self.clock.move_with_frames(frames);
                    // A frame the app asked for while the clock was held
                    // waited for the test's move ([`Driver::handle`]): the
                    // platform gave the frame it was asked for meanwhile, and
                    // asks no more until asked again, so it is, for the frame
                    // still waiting.
                    if self.state.frame_requested {
                        self.sink.request_frame();
                    }
                }
                done();
                true
            }
            Message::Flush(done) => {
                let running = self.flush(rx);
                let due = [self.due(), self.clock.next_alarm()]
                    .into_iter()
                    .flatten()
                    .min();
                let idle = running && self.idle(rx);
                done(idle, due, !idle && self.state.net.reading());
                running
            }
            // A test's clock on a real platform: the display's frame moves it
            // to the frame's time first (a frame after the last, else now),
            // as a headless run's frames do.
            Message::Frame(_) if self.clock.moves_with_frames() => {
                // The frame runs there, once, as the frames a move runs on
                // the way do (whatever the messages handled meanwhile do).
                self.state.frame_requested = true;
                let by = self.next_frame() - self.clock.now();
                self.advance(by, rx, true)
            }
            // A test holds the clock: a frame the app asks for waits for the
            // test's next move of it, which runs it there, as on a headless
            // run's paused clock.
            Message::Frame(_) if self.clock_held.is_some() => true,
            // A manual clock's frames run at its time: the platform stamped
            // the system's.
            Message::Frame(_) if self.clock.is_manual() => handle(
                self.script.as_ref(),
                &mut self.state,
                Message::Frame(self.clock.now()),
            ),
            message => handle(self.script.as_ref(), &mut self.state, message),
        }
    }

    /// Whether a move of the clock runs the display's frames on the way
    /// ([`Driver::advance`]): on a clock that moves with them, or one a test
    /// holds, whose frames wait for the test's moves.
    fn frames_on_the_way(&self) -> bool {
        self.clock.moves_with_frames() || self.clock_held.is_some()
    }

    /// Moves a manual clock forward by `by` ([`EngineControl::advance_clock`]):
    /// to each time something comes due on the way, running it (and the
    /// messages its alarms sent) before going on; with `frames`, also to
    /// each display frame's time ([`nsh_core::time::FRAME`]) while the app
    /// waits for frames, running the frame there, as a headless run's
    /// display does (a clock that moves with a real display's frames:
    /// [`Clock::with_frames`]). False on shutdown.
    fn advance(&mut self, by: std::time::Duration, rx: &Receiver<Message>, frames: bool) -> bool {
        if !self.clock.is_manual() {
            // What the messages before it did is submitted before `done`.
            with_autorelease_pool(|| self.turn());
            return true;
        }
        let to = self.clock.now() + by;
        for round in 0.. {
            // A timer that keeps scheduling itself at once (`setTimeout(f,
            // 0)` in `f`) would hold the clock at one time for good.
            let frame = (frames && self.state.frame_requested).then(|| self.next_frame());
            // What the last round queued (a task an answer of its commit
            // woke) runs at the time it came, before the clock moves on:
            // what it schedules counts from there.
            let queued = (round > 0 && !rx.is_empty()).then(|| self.clock.now());
            let next = [self.due(), self.clock.next_alarm(), frame, queued]
                .into_iter()
                .flatten()
                .min()
                .filter(|&at| at <= to && round < MAX_ADVANCE_ROUNDS);
            if round == MAX_ADVANCE_ROUNDS {
                log::warn!(
                    "the clock ran {MAX_ADVANCE_ROUNDS} rounds of timers without getting there: \
                     a timer keeps scheduling another at once"
                );
            }
            let at = next.unwrap_or(to);
            self.clock.advance_to(at);
            let running = with_autorelease_pool(|| {
                while let Ok(message) = rx.try_recv() {
                    if !self.handle(message, rx) {
                        return false;
                    }
                }
                // Once: what was handled meanwhile may have run it already.
                if frame.is_some_and(|f| f <= at && self.last_frame.is_none_or(|last| last < f))
                    && self.state.frame_requested
                {
                    self.frame();
                }
                self.turn();
                true
            });
            if !running {
                return false;
            }
            if next.is_none() {
                break;
            }
        }
        true
    }

    /// Runs what is queued and what is due now ([`EngineControl::flush`]),
    /// again while that queues more, [`MAX_FLUSH_ROUNDS`] times at most.
    /// False on shutdown.
    fn flush(&mut self, rx: &Receiver<Message>) -> bool {
        for _ in 0..MAX_FLUSH_ROUNDS {
            while let Ok(message) = rx.try_recv() {
                if !self.handle(message, rx) {
                    return false;
                }
            }
            // A manual clock stays where it is: what is due now runs. Whether
            // its frames move it is read here, once a round, after the
            // messages above: a hold one of them took holds from now on. A
            // held clock does not move with the frames — `hold_clock` turned
            // that off — so none runs meanwhile, and none waits in here: the
            // frames the app asks for wait for the test's moves.
            let frames = self.clock.moves_with_frames();
            if !self.advance(std::time::Duration::ZERO, rx, frames) {
                return false;
            }
            // What a turn queued (a task's wake, a response answered at
            // once) runs too, as long as it stops coming.
            if rx.is_empty() {
                break;
            }
        }
        true
    }

    /// Whether nothing is left to run: no message queued, nothing due at
    /// the clock's time (a timer that keeps scheduling another at once
    /// outlasts a flush's rounds), no request or module load in flight and no
    /// `async fn` call into Rust waiting for its answer.
    fn idle(&self, rx: &Receiver<Message>) -> bool {
        let now = self.clock.now();
        #[cfg(not(target_arch = "wasm32"))]
        let chunks = self.state.chunks.as_ref().is_none_or(chunks::Loads::idle);
        #[cfg(target_arch = "wasm32")]
        let chunks = true;
        rx.is_empty()
            && self.state.net.idle()
            && chunks
            && !self.state.core.async_calls_pending()
            && [self.due(), self.clock.next_alarm()]
                .into_iter()
                .flatten()
                .all(|at| at > now)
    }

    /// When the next display frame of a clock that moves with the
    /// display's frames is: a frame after the last, at the display's pace
    /// whatever else comes due meanwhile, else (the first, or after a
    /// pause) a frame from now or now.
    fn next_frame(&self) -> Instant {
        let now = self.clock.now();
        self.last_frame
            .map_or(now + nsh_core::time::FRAME, |last| {
                last + nsh_core::time::FRAME
            })
            .max(now)
    }

    /// Runs a display frame of a clock that moves with the display's
    /// frames, now.
    fn frame(&mut self) {
        self.last_frame = Some(self.clock.now());
        handle(
            self.script.as_ref(),
            &mut self.state,
            Message::Frame(self.clock.now()),
        );
    }

    /// Runs what the handled messages and the time made due, and submits
    /// the frame.
    fn turn(&mut self) {
        let Driver {
            state,
            script,
            sink,
            assets,
            ..
        } = self;
        let script = script.as_ref();
        if script
            .and_then(Script::next_timer)
            .is_some_and(|due| due <= nsh_core::time::now())
        {
            self.last_active = Instant::now();
        }
        state.core.expire_state_timers(nsh_core::time::now());
        if state
            .resize_burst_ends
            .is_some_and(|ends| ends <= nsh_core::time::now())
        {
            state.resize_burst_ends = None;
            state.core.set_resizing(false);
        }
        if let Some(until) = state.text_kept_until
            && until <= nsh_core::time::now()
        {
            match state.resize_burst_ends {
                // A window's burst of resizes under way re-breaks the kept
                // texts at its widths: they go when it ends.
                Some(ends) => state.text_kept_until = Some(ends),
                None => {
                    state.text_kept_until = None;
                    state.core.release_kept_text();
                }
            }
        }
        if let Some(mut env) = state
            .window_state
            .settle(state.environment, nsh_core::time::now())
        {
            // Held back since before the platform may have found no GPU.
            drawn_shaders(&mut env, state.shaders_unavailable);
            apply_environment(script, state, env);
        }
        let turn_start = state.trace.then(Instant::now);
        state.dispatch_touch_move(script);
        if state
            .next_mouse_move()
            .is_some_and(|due| due <= nsh_core::time::now())
        {
            state.dispatch_mouse_moves(script);
        }
        state.dispatch_scroll_events(script);
        let hot = std::mem::take(&mut state.hot);
        if let Some(script) = script {
            for update in hot {
                script.hot_update(update, &**sink);
            }
            script.run_timers(nsh_core::time::now());
            script.run_system();
        }
        state.core.run_component_tasks();
        // What JS timers and Rust component tasks took; a Rust component
        // renders in the commit.
        let tasks = turn_start.map(|s| s.elapsed());
        state.load_fonts(script, assets.as_deref(), &**sink);
        // Only here: the pages this leaves are released below, before
        // another message can reach what is in them (while quitting, by the
        // next commit or with the core).
        state.core.set_page_parting(true);
        let batch = state.commit(script);
        state.core.set_page_parting(false);
        if !self.quitting
            && state.submit_mount(&**sink, batch)
            && let (Some(start), Some(tasks)) = (turn_start, tasks)
        {
            log::info!(
                target: "nsh::perf",
                "turn: {}µs (timers and tasks {}µs)",
                start.elapsed().as_micros(),
                tasks.as_micros(),
            );
        }
        // The page this turn's batch replaced is freed now that the batch is
        // on its way (`Core::set_page_parting`).
        if !self.quitting && state.core.has_parted_pages() {
            let batch = state.commit(script);
            state.submit_mount(&**sink, batch);
        }
        // The trial's period is over: the main thread answers after this
        // turn's batch, and the answer tells the trial the app is healthy
        // here. An engine or a main thread that hangs never answers, so the
        // package stays on trial and the next launch goes back, as after a
        // crash.
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .trial_ends
            .is_some_and(|ends| ends <= nsh_core::time::now())
        {
            self.trial_ends = None;
            if let Some(trial) = self.trial.clone() {
                let tx = self.trial_tx.clone();
                state.core.queue_main_thread_task(move || {
                    let _ = tx.send(Message::TrialHealthy(trial));
                });
            }
        }
        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
        if !self.extension_trial_ends.is_empty() {
            let now = nsh_core::time::now();
            let mut remaining = Vec::with_capacity(self.extension_trial_ends.len());
            for (ends, id, trial) in self.extension_trial_ends.drain(..) {
                if ends <= now {
                    let tx = self.trial_tx.clone();
                    state.core.queue_main_thread_task(move || {
                        let _ = tx.send(Message::ExtensionTrialHealthy(id, trial));
                    });
                } else {
                    remaining.push((ends, id, trial));
                }
            }
            self.extension_trial_ends = remaining;
        }
        state.run_on_main_thread(&**sink);
        self.state
            .maybe_record_memory_sample(self.script.as_ref(), false);
        self.after_submit();
        self.sync_quit_listeners();
    }

    /// What follows a frame's submission, at the start as after each turn:
    /// reports the sizes and handled events the commit left to the
    /// platform, moves requests and chunk loads on, asks for the next
    /// display frame and notices a stop.
    fn after_submit(&mut self) {
        let Driver { state, sink, .. } = self;
        if let Some(size) = state.resized.take() {
            sink.resized(size);
        }
        for (id, size) in state.roots_resized.drain(..) {
            sink.root_resized(id, size);
        }
        state.report_handled(&**sink);
        self.pump_net_and_commit();
        self.state.load_chunks(self.script.as_ref(), &*self.sink);
        self.state.request_frame(self.script.as_ref(), &*self.sink);
        self.check_stopped();
    }

    /// Pumps network ops and commits any UI ops queued synchronously by
    /// refused requests so they never wait for an unrelated wake.
    fn pump_net_and_commit(&mut self) {
        for round in 0..4 {
            if !self
                .state
                .net
                .pump(self.script.as_ref(), &mut self.state.core)
            {
                return;
            }
            self.state
                .load_fonts(self.script.as_ref(), self.assets.as_deref(), &*self.sink);
            if let Some(batch) = self
                .state
                .commit(self.script.as_ref())
                .filter(|_| !self.quitting)
            {
                self.sink.submit(batch);
            }
            self.state.run_on_main_thread(&*self.sink);
            if round == 3 {
                // Keep draining any follow-up requests queued by the 4th refusal.
                let _ = self.state.net.tx.send(Message::Wake);
            }
        }
    }

    /// Tells the [`Engine`] whether the app has quit listeners now.
    fn sync_quit_listeners(&self) {
        self.quit_listeners.store(
            self.state.core.has_quit_listeners(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// The engine stops: runs the app's quit listeners and what they wait
    /// for, [`QUIT_TIMEOUT`] at most (the dropping [`Engine`] interrupts JS
    /// then). Their frames are not submitted; the embedding app's events
    /// stay queued behind the shutdown, for the next app.
    #[cfg(not(target_arch = "wasm32"))]
    fn quit(&mut self, rx: &Receiver<Message>) {
        if !self.state.core.has_quit_listeners() {
            return;
        }
        let deadline = Instant::now() + QUIT_TIMEOUT;
        self.quitting = true;
        with_autorelease_pool(|| self.state.core.start_quit());
        loop {
            let done = with_autorelease_pool(|| {
                self.turn();
                !self.state.core.quit_pending() || self.stopped
            });
            if done {
                break;
            }
            let wake = self.work_deadline().map_or(deadline, |at| at.min(deadline));
            match rx.recv_deadline(wake) {
                Ok(Message::Shutdown) => {}
                Ok(message @ Message::HostEvent(..)) => self.host_attachment.keep(message),
                Ok(Message::CallerEvent(..)) => {}
                Ok(message) => {
                    with_autorelease_pool(|| {
                        self.handle(message, rx);
                    });
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            if Instant::now() >= deadline {
                log::warn!(
                    "the app's quit listeners did not finish in {} ms",
                    QUIT_TIMEOUT.as_millis()
                );
                break;
            }
        }
    }

    fn can_collect_gc(&self) -> bool {
        !self.stopped && self.script.as_ref().is_some_and(Script::supports_gc)
    }

    fn needs_gc(&self) -> bool {
        self.can_collect_gc()
            && (self.state.core.unparented_nodes() > 0
                || !self.state.net.idle()
                || (self.has_quota && self.state.nodes_changed_since_gc))
    }

    fn effective_gc_interval(&self) -> Duration {
        let new_unparented = self.state.core.unparented_seq() != self.last_gc_unparented_seq;
        let new_net = !self.state.net.idle() && self.state.net.hops != self.last_gc_net_hops;
        if new_unparented || new_net || (self.has_quota && self.state.nodes_changed_since_gc) {
            IDLE_GC_INTERVAL
        } else {
            self.gc_interval
        }
    }

    /// When the next idle collection may run: after the current interval
    /// (backed off when cached unparented nodes stay live), once the engine
    /// has been quiet for [`IDLE_GC_QUIET`] (or at the latest [`IDLE_GC_LONGEST`]
    /// after the last, [`IDLE_GC_LONGEST_ANIMATING`] while display frames come
    /// one after another).
    fn next_gc(&self) -> Instant {
        let interval = self.effective_gc_interval();
        let longest = self.gc_longest();
        let quiet = (self.last_active + IDLE_GC_QUIET).min(self.last_gc + longest);
        (self.last_gc + interval).max(quiet)
    }

    /// The longest wait between idle collections now: [`IDLE_GC_LONGEST`],
    /// or [`IDLE_GC_LONGEST_ANIMATING`] while display frames come one after
    /// another.
    fn gc_longest(&self) -> Duration {
        if self.animating() {
            IDLE_GC_LONGEST_ANIMATING
        } else {
            IDLE_GC_LONGEST
        }
        .max(self.effective_gc_interval())
    }

    /// Whether the engine answers one display frame after another
    /// ([`Message::paces_frames`]).
    fn animating(&self) -> bool {
        self.last_display_frame
            .is_some_and(|at| at.elapsed() < ANIMATING_GAP)
    }

    /// Whether the longest wait since the last idle collection is over, so
    /// that one is due even with messages queued ([`drive`]): a quiet
    /// moment waits for an empty queue, and a queue that never empties
    /// would otherwise never collect.
    #[cfg(not(target_arch = "wasm32"))]
    fn collection_overdue(&self) -> bool {
        self.last_gc.elapsed() >= self.gc_longest()
    }

    /// Collects cycles when unparented host nodes exist (or after commits under
    /// hard sandbox quotas), so released nodes free their views without running
    /// on steady-state text updates in standalone desktop sessions.
    fn collect_if_idle(&mut self) {
        if !self.needs_gc() || Instant::now() < self.next_gc() {
            return;
        }
        let effective = self.effective_gc_interval();
        let before_unparented = self.state.core.unparented_nodes();
        let before_inflight = self.state.net.inflight.len();
        let seq_before_gc = self.state.core.unparented_seq();
        let hops_before_gc = self.state.net.hops;
        // Between display frames, only when there is garbage to free: the
        // pause costs frames whatever it frees. Otherwise the next quiet
        // moment (the frames stopping) collects.
        if let Some(script) = &self.script
            && self.animating()
            && self.collected_at.elapsed() < IDLE_GC_ANIMATING_CEILING
        {
            let floor = self.heap_after_gc;
            let growth = IDLE_GC_ANIMATING_GROWTH.max(floor / 8);
            if script.heap_bytes() <= floor + growth {
                self.last_gc = Instant::now();
                return;
            }
        }
        let start = (self.state.trace || self.state.perf.is_some()).then(Instant::now);
        if let Some(script) = &self.script {
            script.collect_garbage();
            self.heap_after_gc = script.heap_bytes();
            self.collected_at = Instant::now();
        }
        if let Some(start) = start {
            let pause = start.elapsed();
            if self.state.trace {
                log::info!(target: "nsh::perf", "gc: {}µs", pause.as_micros());
            }
            if let Some(monitor) = &self.state.perf {
                monitor.record_gc(pause);
            }
        }
        self.last_gc = Instant::now();
        self.state.nodes_changed_since_gc = false;
        self.state
            .load_fonts(self.script.as_ref(), self.assets.as_deref(), &*self.sink);
        let batch = self.state.commit(self.script.as_ref());
        self.state.submit_mount(&*self.sink, batch);
        self.state.run_on_main_thread(&*self.sink);
        self.pump_net_and_commit();
        self.state.load_chunks(self.script.as_ref(), &*self.sink);
        self.state.request_frame(self.script.as_ref(), &*self.sink);
        self.check_stopped();
        self.sync_quit_listeners();
        let after_unparented = self.state.core.unparented_nodes();
        let after_inflight = self.state.net.inflight.len();
        // Acknowledge only the sequence that existed before the sweep so any
        // unparented nodes created by finalizers still trigger promptly.
        self.last_gc_unparented_seq = seq_before_gc;
        self.last_gc_net_hops = hops_before_gc;
        let made_progress =
            after_unparented < before_unparented || after_inflight < before_inflight;
        let still_pending = after_unparented > 0 || after_inflight > 0;
        self.gc_interval = if made_progress || !still_pending {
            IDLE_GC_INTERVAL
        } else {
            (effective * 4).min(IDLE_GC_MAX_BACKOFF)
        };
        self.state.record_memory_sample(self.script.as_ref());
    }

    fn check_stopped(&mut self) {
        if let Some(script) = &self.script
            && !self.stopped
            && let Some(reason) = script.fatal()
        {
            self.stopped = true;
            script.report(&*self.sink, AppErrorKind::Stopped, "stopped", &reason);
        }
    }
}

struct ScrollEvent {
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    content: Size<Points>,
    viewport: Size<Points>,
    /// The zoom scale.
    zoom: f32,
    /// The throttle, when a `Duration` can hold it (`None`: never due).
    throttle: Option<Duration>,
    last: Option<Instant>,
    /// An offset not reported yet.
    pending: bool,
}

impl ScrollEvent {
    /// When this pending event is due; `None` when its throttle or deadline
    /// is unrepresentable, a time that never comes.
    fn due(&self) -> Option<Instant> {
        self.last?.checked_add(self.throttle?)
    }

    fn dispatch<M: TextEngine>(
        &mut self,
        script: Option<&Script>,
        core: &mut Core<M>,
        events: &mut Vec<JsEvent>,
        id: NodeId,
        now: Instant,
    ) {
        self.pending = false;
        self.last = Some(now);
        let (dx, dy) = (std::mem::take(&mut self.dx), std::mem::take(&mut self.dy));
        let n = |v: f32| PayloadValue::Number(v as f64);
        let payload = EventPayload::Map(vec![
            (
                "offset",
                PayloadValue::Point(geometry::point(Points(self.x), Points(self.y))),
            ),
            (
                "delta",
                PayloadValue::Point(geometry::point(Points(dx), Points(dy))),
            ),
            ("contentSize", PayloadValue::Size(self.content)),
            ("size", PayloadValue::Size(self.viewport)),
            ("zoomScale", n(self.zoom)),
        ]);
        // A Rust component's scroll view is the component's.
        if !deliver_component_event(script, core, events, id, EventKind::Scroll, &payload)
            && let Some(script) = script
        {
            script.dispatch_event(id, EventKind::Scroll, &payload);
        }
    }
}

/// A scroll event throttle in milliseconds as a duration. Non-positive and
/// non-finite values count as none, as the core's prop sanitizes them;
/// finite values keep their exact length unless no `Duration` can hold
/// them, in which case no later event comes due.
fn scroll_throttle(ms: f32) -> Option<Duration> {
    if !ms.is_finite() || ms <= 0.0 {
        return Some(Duration::ZERO);
    }
    Duration::try_from_secs_f32(ms / 1000.0).ok()
}

/// Fonts the engine registered for the app that waited for a web runtime's
/// WOFF decoder and then failed (`Core::register_font_or_report`): reported
/// as a font that fails at once is, in the next turn
/// ([`State::report_late_fonts`]).
#[derive(Clone, Default)]
struct LateFontErrors(Rc<std::cell::RefCell<Vec<LateFontError>>>);

/// How [`LateFontErrors`] reports a font that failed.
enum LateFontError {
    /// A Rust app's or a UI set's font: an error of the app, as it is.
    App {
        message: String,
        package: Option<Arc<PackageInfo>>,
    },
    /// A font JS imported (`uri: error`): reported by the script.
    Script(String),
}

impl LateFontErrors {
    /// What gives a failure to these, as `make` makes it.
    fn reporter(
        &self,
        make: impl FnOnce(String) -> LateFontError + 'static,
    ) -> impl FnOnce(String) + 'static {
        let errors = self.clone();
        move |err| errors.0.borrow_mut().push(make(err))
    }

    /// The failures given since the last call.
    fn take(&self) -> Vec<LateFontError> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

/// Whether `uri` targets an extension asset (`asset:/ext/…`) or contains a
/// parent traversal segment (`..`) that could reach `ext/`, so font loading
/// stays on [`Assets::read`] (and `DynamicAssets`'s extension confinement)
/// instead of searching launch-time asset directories on disk.
#[cfg(not(target_arch = "wasm32"))]
fn is_extension_asset_uri(uri: &str) -> bool {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let rel = path
        .split_at_checked(7)
        .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("asset:/"))
        .map_or(path, |(_, rest)| rest)
        .trim_start_matches(['/', '\\']);
    let mut segments = rel
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != ".");
    let Some(first) = segments.next() else {
        return false;
    };
    first.eq_ignore_ascii_case("ext") || first == ".." || segments.any(|segment| segment == "..")
}

/// Registers an `asset:/` font: tries file-backed registration lazily when
/// the [`TextEngine`] supports it and `uri` is not an extension asset,
/// falling back to reading the bytes into memory via [`Assets::read`].
fn register_asset_font<M: TextEngine>(
    core: &mut Core<M>,
    assets: Option<&dyn Assets>,
    uri: &str,
    report: impl FnOnce(String) + 'static,
) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(assets) = assets
        && !is_extension_asset_uri(uri)
    {
        match core.register_font_file(|| assets.base()?.asset_file(uri)) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(err) => {
                log::debug!(
                    "font file registration failed for {uri}, falling back to bytes: {err}"
                );
            }
        }
    }
    match assets {
        Some(assets) => assets.read(uri),
        None => Err("this host cannot load assets".to_owned()),
    }
    .and_then(|data| core.register_font_or_report(&data, report))
}

struct State<M: TextEngine> {
    core: Core<M>,
    /// Fonts registered for the app that waited for the WOFF decoder and
    /// then failed, to report ([`State::report_late_fonts`]).
    late_fonts: LateFontErrors,
    published_content_height: Option<Points>,
    /// The design tokens JS has (`token()`): the core's when they were
    /// last sent.
    js_tokens: Arc<nsh_core::element::Tokens>,
    /// The appearance override JS has (`colorScheme()`): the core's when it
    /// was last sent.
    js_appearance: nsh_core::platform::Appearance,
    /// What the environment keeps whatever the platform reports
    /// ([`EngineConfig::pinned`]).
    pinned: EnvironmentPins,
    /// The environment given last, before the app's language and text size
    /// are applied.
    environment: Environment,
    /// The platform found no GPU for shader views
    /// ([`EngineControl::shaders_unavailable`]).
    shaders_unavailable: bool,
    /// The language and the text size the app shows in whatever the
    /// user's (`setLocale`, `setFontScale`), written over the platform's
    /// as an embedding app's own are.
    app_environment: HostEnvironment,
    /// A display frame was requested and has not begun yet.
    frame_requested: bool,
    /// Commits in a row that ended with work left over
    /// ([`State::work_left_over`]); 0 once one ends with none.
    leftover_turns: u32,
    /// This turn handled a display frame: it makes a slice of the paced
    /// remainder (views and overscan binds waiting), other turns leave it.
    frame_turn: bool,
    /// The platform has sent a display frame: one that never does (a sink
    /// without [`MountSink::request_frame`]) makes the paced remainder in
    /// every turn, or it would wait for good.
    frames_seen: bool,
    ops: Vec<Op>,
    /// Where in `ops` each run of one component's props, which one element
    /// update wrote together, begins and ends (sorted, not overlapping).
    op_runs: Vec<std::ops::Range<usize>>,
    /// List render requests not yet sent to JS.
    binds: Vec<ListBind>,
    /// Events raised by the core (e.g. `onLoadMore`, `onLayout`).
    events: Vec<JsEvent>,
    trace: bool,
    /// Where commit timings go ([`EngineControl::set_perf_monitor`]).
    perf: Option<Arc<perf::PerfMonitor>>,
    /// When the monitor is read next for `perfStats()` (while there is a
    /// monitor), on the system's time.
    perf_stats_at: Option<Instant>,
    /// When the last PerfMonitor memory sample was taken (None = pending initial sample).
    perf_memory_at: Option<Instant>,
    /// The core's share of the wake-up being measured (`layout`, `ops`,
    /// `items`; `js` is the rest of the wake-up).
    perf_commit: perf::CommitTiming,
    /// The core's work counts as the wake-up being measured began
    /// (`CommitTiming::work` is the work since).
    perf_work: nsh_core::WorkCounts,
    /// Whether a commit since the last idle collection made or detached
    /// nodes ([`changes_nodes`]): only then can JS hold node cycles that
    /// wait for the collector to free their views.
    nodes_changed_since_gc: bool,
    /// The embedding app's channel: its URL handler sees the app's URLs
    /// first.
    host: HostChannel,
    /// URLs the app asked to open, taken from the core (a reused buffer).
    url_opens: Vec<(u32, String)>,
    /// The app's host calls and posts, taken from the core (a reused
    /// buffer).
    host_requests: Vec<nsh_core::host_channel::HostRequest>,
    net: Net,
    #[cfg(not(target_arch = "wasm32"))]
    chunks: Option<chunks::Loads>,
    /// Development updates to apply.
    hot: Vec<HotUpdate>,
    /// Latest offset and accumulated delta per view, coalesced within a scroll phase.
    scroll_events: FxHashMap<NodeId, ScrollEvent>,
    /// Touch moves not delivered yet: those queued in one frame become one.
    touch_move: Option<(NodeId, Box<nsh_core::TouchEvent>)>,
    /// Mouse moves not delivered yet: the latest per view, in the order they
    /// came; sent once per [`MOUSE_MOVE_INTERVAL`] at most, and before
    /// any other event.
    mouse_moves: Vec<(NodeId, EventPayload)>,
    /// When `mouse_moves` were last delivered.
    mouse_moved: Option<Instant>,
    /// The views a key transition reaches: the core fills it, and the
    /// engine notifies each (a buffer reused between events).
    key_path: Vec<NodeId>,
    /// [`keep_last_sets`]'s buffer, reused.
    sets_seen: FxHashMap<(u8, NodeId, u32), usize>,
    /// The viewport size a resize set this turn ([`MountSink::resized`]).
    resized: Option<Size<Points>>,
    /// The roots [`EngineControl::set_root_size`] sized this turn, each
    /// with its latest size ([`MountSink::root_resized`]).
    roots_resized: Vec<(NodeId, Size<Points>)>,
    /// The sizes and areas the platform last reported, in its points: the
    /// core gets them again in the app's when the UI scale changes.
    screen: ScreenLengths,
    /// A resize before this time continues a burst of them
    /// ([`RESIZE_BURST_GAP`]).
    resize_burst_ends: Option<Instant>,
    /// When the typesetting state texts kept for the next width goes
    /// ([`note_text_kept`]).
    text_kept_until: Option<Instant>,
    /// The window's bounds as the app reads them, held back while the
    /// window moves.
    window_state: WindowStateReport,
    /// Events received ([`EngineControl::dispatch_event`]), and the count
    /// last reported ([`MountSink::handled`]).
    events_handled: u64,
    events_reported: u64,
}

/// Who made a request: JS (`fetch`), or a Rust component's task
/// (`nsh_core::element::fetch`, [`Core::take_fetches`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Requester {
    Js(RequestId),
    Task(u32),
}

/// Payload of [`Message::AssetRead`], boxed so `HttpRequest` does not inflate
/// every message sent over the engine's channel.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct AssetRead {
    who: Requester,
    hop: u64,
    request: HttpRequest,
    read: Result<Vec<u8>, String>,
}

/// Requests between the app (JS and Rust components' tasks) and the
/// platform's network stack.
struct Net {
    network: Option<Arc<dyn Network>>,
    tx: Sender<Message>,
    /// Wakes an in-process host ([`LocalEngine::set_wake`]) when a
    /// response's event arrives outside a pump: a test's stubbed route
    /// answers from the host's own callbacks, and nothing else may pump
    /// before the app's next input.
    notify: NetNotify,
    queue: NetworkQueue,
    inflight: FxHashMap<Requester, Inflight>,
    /// The tasks' requests taken from the core, and those they gave up
    /// (reused buffers).
    tasks: Vec<(u32, HttpRequest)>,
    abandoned: Vec<u32>,
    /// What the app may reach.
    access: Arc<nsh_core::access::Access>,
    /// Hops started so far (the id of the next).
    hops: u64,
    /// Where requests of `asset:/` URLs are answered from
    /// ([`EngineConfig::assets`]).
    assets: Option<Arc<dyn Assets>>,
    /// The runtime whose blocking pool reads bundled assets, initialized
    /// lazily via [`shared_runtime`] when the embedder gave none.
    #[cfg(not(target_arch = "wasm32"))]
    runtime: Option<tokio::runtime::Handle>,
}

/// The host's wake-up for what the network reports from outside a pump
/// (`None`: a host that blocks on the engine's queue needs none).
#[derive(Clone, Default)]
struct NetNotify(Arc<std::sync::Mutex<Option<Wake>>>);

/// A host's wake-up ([`LocalEngine::set_wake`]).
type Wake = Arc<dyn Fn() + Send + Sync>;

impl NetNotify {
    fn set(&self, notify: Wake) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    fn wake(&self) {
        let notify = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(notify) = notify {
            notify();
        }
    }
}

/// The task of a request for a bundled file while it is read: the read
/// finishes on its own, and a cancelled request drops what it gives.
struct AssetTask;

impl FetchTask for AssetTask {
    fn send(&mut self, _: Vec<u8>) {}
    fn finish(&mut self) {}
    fn pause(&mut self, _: bool) {}
    fn cancel(self: Box<Self>) {}
}

/// Whether `url` names a bundled file (`asset:/…`, the scheme in any case,
/// as URL schemes are).
fn is_asset(url: &str) -> bool {
    url.get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("asset:"))
}

/// `url` (an `asset:/` URL) as its response answers at it, and as the
/// rest of the engine reads it: the scheme in lower case, as URL parsers
/// write it (schemes are case-insensitive, and JS's `fetch` parses the URL
/// before the engine sees it), without the fragment, which no request
/// sends and no response carries.
fn asset_response_url(url: &str) -> String {
    let rest = url.get(6..).unwrap_or_default();
    format!("asset:{}", rest.split('#').next().unwrap_or_default())
}

/// The bundled file a request reads, by the URL [`asset_response_url`]
/// wrote: its path alone, as hosts read it. A query is no part of a file's
/// name, so `asset:/a.json?v=2` reads `asset:/a.json` on every host, as a
/// web server serves it.
fn asset_file(url: &str) -> &str {
    url.split('?').next().unwrap_or_default()
}

/// A request in flight.
struct Inflight {
    task: Box<dyn FetchTask>,
    /// The hop the task is.
    hop: u64,
    /// Requests whose redirects the engine follows (to check each hop).
    followed: Option<access::Followed>,
    /// The `asset:/` URL a download of a bundled file answers at
    /// ([`asset_response_url`]): a status other than a success fails it, as
    /// a file the host does not have does. The download is a request to
    /// the network ([`Assets::url`]), unlike a read (`reading`).
    asset: Option<String>,
    /// Whether this is the engine's own read of a bundled file
    /// ([`Net::asset`], on the blocking pool): it ends by itself, without
    /// the network or the clock. A download that replaces it is not.
    reading: bool,
}

impl Drop for Net {
    fn drop(&mut self) {
        for (_, inflight) in self.inflight.drain() {
            inflight.task.cancel();
        }
    }
}

impl Net {
    /// Whether no request waits for the network.
    fn idle(&self) -> bool {
        self.inflight.is_empty()
    }

    /// Whether a bundled file is being read. A file the host serves at a
    /// URL instead ([`Assets::url`]) is downloaded by a request of its own,
    /// which waits for the network.
    fn reading(&self) -> bool {
        self.inflight.values().any(|i| i.reading)
    }

    /// Hands what JS and the components' tasks asked of their requests to
    /// the network.
    fn pump<M: TextEngine>(&mut self, script: Option<&Script>, core: &mut Core<M>) -> bool {
        let mut refused_any = false;
        let mut abandoned = std::mem::take(&mut self.abandoned);
        core.take_fetches(&mut self.tasks, &mut abandoned);
        for id in abandoned.drain(..) {
            self.cancel(Requester::Task(id));
        }
        self.abandoned = abandoned;
        let mut tasks = std::mem::take(&mut self.tasks);
        for (id, request) in tasks.drain(..) {
            if let Err(refused) = self.request(Requester::Task(id), request) {
                core.fetch_refused(id, refused.message, refused.url);
                refused_any = true;
            }
        }
        self.tasks = tasks;
        let Some(script) = script else {
            return refused_any;
        };
        script.take_network(&mut self.queue);
        let mut ops = std::mem::take(&mut self.queue.ops);
        for (id, op) in ops.drain(..) {
            let who = Requester::Js(id);
            match op {
                FetchOp::Start(request) => {
                    if let Err(refused) = self.request(who, request) {
                        script.fetch_refused(id, &refused.message, &refused.url);
                        refused_any = true;
                    }
                }
                FetchOp::Send(chunk) => {
                    if let Some(i) = self.inflight.get_mut(&who) {
                        i.task.send(chunk);
                    }
                }
                FetchOp::Finish => {
                    if let Some(i) = self.inflight.get_mut(&who) {
                        i.task.finish();
                    }
                }
                FetchOp::Pause(paused) => {
                    if let Some(i) = self.inflight.get_mut(&who) {
                        i.task.pause(paused);
                    }
                }
                FetchOp::Cancel => self.cancel(who),
            }
        }
        // Its capacity serves the next pump's ops.
        self.queue.ops = ops;
        refused_any
    }

    /// Aborts `who`'s request.
    fn cancel(&mut self, who: Requester) {
        if let Some(i) = self.inflight.remove(&who) {
            i.task.cancel();
        }
    }

    fn track(&mut self, who: Requester, inflight: Inflight) {
        if let Some(previous) = self.inflight.insert(who, inflight) {
            previous.task.cancel();
        }
    }

    /// Makes `who`'s request, if the app may (else why not). Bundled files
    /// are the app's own: their requests need no capability.
    fn request(&mut self, who: Requester, mut request: HttpRequest) -> Result<(), access::Refused> {
        if is_asset(&request.url) {
            self.asset(who, request);
            return Ok(());
        }
        let unrestricted = self.access.is_unrestricted();
        if !unrestricted {
            // The request goes out with the URL the check granted: Rust's and
            // `registerFont`'s URLs come as written, `fetch`'s already parsed.
            match self.access.http_url(&request.method, &request.url) {
                Some(url) => request.url = url.into_owned(),
                None => return Err(access::refused(&request.method, &request.url)),
            }
        }
        // Followed here, by the same rules on every platform: their stacks
        // disagree on methods, bodies and credentials. A browser follows as
        // Fetch says and hides the redirects it does not follow, so on the
        // web only hops to check are followed here.
        let browser_follows = unrestricted && cfg!(target_arch = "wasm32");
        if request.follow_redirects && !browser_follows {
            let hop = access::hop(&request);
            let followed = access::Followed { request, hops: 0 };
            self.start(who, hop, Some(followed));
        } else {
            self.start(who, request, None);
        }
        Ok(())
    }

    /// Hands one request (or redirect hop) to the network.
    fn start(&mut self, id: Requester, request: HttpRequest, followed: Option<access::Followed>) {
        self.hops += 1;
        let hop = self.hops;
        let Some(network) = &self.network else {
            let failed = FetchEvent::Failed("this host has no network stack".to_owned());
            let _ = self.tx.send(Message::Fetch(id, hop, Box::new(failed)));
            return;
        };
        let tx = self.tx.clone();
        let notify = self.notify.clone();
        let events: FetchEvents = Box::new(move |event| {
            let _ = tx.send(Message::Fetch(id, hop, Box::new(event)));
            notify.wake();
        });
        let task = network.fetch(request, events);
        self.track(
            id,
            Inflight {
                task,
                hop,
                followed,
                asset: None,
                reading: false,
            },
        );
    }

    /// Answers `who`'s request of a bundled file (an `asset:/` URL) from
    /// the host's assets: read on the runtime's blocking pool, which reports
    /// with [`Message::AssetRead`] (in WebAssembly, which has no threads,
    /// here).
    fn asset(&mut self, who: Requester, mut request: HttpRequest) {
        request.url = asset_response_url(&request.url);
        let file = asset_file(&request.url).to_owned();
        self.hops += 1;
        let hop = self.hops;
        self.track(
            who,
            Inflight {
                task: Box::new(AssetTask),
                hop,
                followed: None,
                asset: None,
                reading: true,
            },
        );
        // Failed here, before any host reads the file or serves it
        // ([`Assets::url`]): a request no host may answer reaches none.
        let refused = if !nsh_core::access::is_inside_assets(&file) {
            Some(format!(
                "{}: bundled files are named by a path inside the app's files",
                request.url
            ))
        } else if !matches!(request.method.as_str(), "GET" | "HEAD") {
            Some(format!(
                "{} {}: bundled files are read with GET",
                request.method, request.url
            ))
        } else {
            None
        };
        if let Some(refused) = refused {
            let _ = self.tx.send(Message::Fetch(
                who,
                hop,
                Box::new(FetchEvent::Failed(refused)),
            ));
            return;
        }
        let Some(assets) = &self.assets else {
            let failed = Err("this host cannot load assets".to_owned());
            self.asset_read(who, hop, request, failed);
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let assets = assets.clone();
            let tx = self.tx.clone();
            let notify = self.notify.clone();
            let runtime = self.runtime.get_or_insert_with(shared_runtime);
            // The read reports itself; nothing awaits its handle.
            drop(runtime.spawn_blocking(move || {
                let bytes = assets.read(&file);
                let _ = tx.send(Message::AssetRead(Box::new(AssetRead {
                    who,
                    hop,
                    request,
                    read: bytes,
                })));
                notify.wake();
            }));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let bytes = assets.read(&file);
            self.asset_read(who, hop, request, bytes);
        }
    }

    /// Hop `hop` of `who`'s request of a bundled file read it: its response,
    /// or, when the host has no copy but serves the file at a URL
    /// ([`Assets::url`]), the download of it. Only requests [`Net::asset`]
    /// let through come here. Dropped when the request was cancelled
    /// meanwhile.
    fn asset_read(
        &mut self,
        who: Requester,
        hop: u64,
        request: HttpRequest,
        read: Result<Vec<u8>, String>,
    ) {
        if self.inflight.get(&who).is_none_or(|i| i.hop != hop) {
            return;
        }
        let events = match read {
            Ok(bytes) => {
                let head = HttpHead {
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![
                        ("content-length".to_owned(), bytes.len().to_string()),
                        (
                            "content-type".to_owned(),
                            content_type(asset_file(&request.url)).to_owned(),
                        ),
                    ],
                    url: request.url.clone(),
                    ..HttpHead::default()
                };
                let mut events = vec![FetchEvent::Head(head)];
                if request.method == "GET" && !bytes.is_empty() {
                    events.push(FetchEvent::Data(bytes));
                }
                events.push(FetchEvent::End);
                events
            }
            Err(error) => {
                match (self.assets.as_ref()).and_then(|a| a.url(asset_file(&request.url))) {
                    Some(url) => {
                        self.inflight.remove(&who);
                        let uri = request.url.clone();
                        self.start(who, HttpRequest { url, ..request }, None);
                        if let Some(download) = self.inflight.get_mut(&who) {
                            download.asset = Some(uri);
                        }
                        return;
                    }
                    None => vec![FetchEvent::Failed(error)],
                }
            }
        };
        for event in events {
            let _ = self.tx.send(Message::Fetch(who, hop, Box::new(event)));
        }
    }

    /// An event of hop `hop` of request `id`: what JS is told, if anything
    /// (`None` for events of hops left behind, and redirects the engine
    /// follows; `Err` for a redirect the app may not follow).
    fn event(
        &mut self,
        id: Requester,
        hop: u64,
        event: FetchEvent,
    ) -> Option<Result<FetchEvent, access::Refused>> {
        // With no network stack, a request that never started (`start`
        // fails it at once) has no entry; a bundled file's read has one,
        // which its end removes below.
        if self.network.is_none() && !self.inflight.contains_key(&id) {
            return Some(Ok(event));
        }
        let inflight = self.inflight.get_mut(&id).filter(|i| i.hop == hop)?;
        match event {
            FetchEvent::Head(mut head) => {
                let missing = (inflight.asset.as_ref())
                    .filter(|_| !(200..300).contains(&head.status))
                    .map(|uri| format!("{uri}: HTTP {}", head.status));
                if let Some(missing) = missing {
                    if let Some(i) = self.inflight.remove(&id) {
                        i.task.cancel();
                    }
                    return Some(Ok(FetchEvent::Failed(missing)));
                }
                // A downloaded bundled file answers as one read from the
                // app's files: its `asset:/` URL, and a type even where the
                // server gave none.
                if let Some(uri) = &inflight.asset {
                    head.url = uri.clone();
                    head.redirected = false;
                    if !head
                        .headers
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                    {
                        let file_type = content_type(asset_file(uri)).to_owned();
                        head.headers.push(("content-type".to_owned(), file_type));
                    }
                }
                let Some(followed) = &mut inflight.followed else {
                    return Some(Ok(FetchEvent::Head(head)));
                };
                match access::next(&self.access, followed, head) {
                    access::Next::Done(head) => {
                        // Frees the request's body while the response's comes.
                        inflight.followed = None;
                        Some(Ok(FetchEvent::Head(head)))
                    }
                    access::Next::Fail(message) => {
                        if let Some(i) = self.inflight.remove(&id) {
                            i.task.cancel();
                        }
                        Some(Ok(FetchEvent::Failed(message)))
                    }
                    access::Next::Refused(refused) => {
                        if let Some(i) = self.inflight.remove(&id) {
                            i.task.cancel();
                        }
                        Some(Err(refused))
                    }
                    access::Next::Hop(request) => {
                        let i = self.inflight.remove(&id)?;
                        let followed = i.followed;
                        i.task.cancel();
                        self.start(id, request, followed);
                        None
                    }
                }
            }
            FetchEvent::End | FetchEvent::Failed(_) => {
                self.inflight.remove(&id);
                Some(Ok(event))
            }
            event => Some(Ok(event)),
        }
    }
}

impl<M: TextEngine> State<M> {
    /// Hands the events taken from the core (`self.events`) out, in order:
    /// those on a Rust component's nodes to the component, the rest to JS.
    fn deliver_events(&mut self, script: Option<&Script>) {
        let mut events = std::mem::take(&mut self.events);
        for event in events.drain(..) {
            match event {
                JsEvent::Event(id, event, payload) => {
                    if matches!(event, EventKind::KeyDown | EventKind::KeyUp) {
                        dispatch_key(
                            script,
                            &mut self.core,
                            &mut self.key_path,
                            id,
                            event,
                            &payload,
                        );
                    } else if !self.core.component_event(id, event, &payload)
                        && let Some(script) = script
                    {
                        script.dispatch_event(id, event, &payload);
                    }
                }
                JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } => {
                    self.core.component_layout(host, id, &listener, frame);
                }
                // Without JS nothing waits for them.
                other => {
                    if let Some(script) = script {
                        script.deliver(other);
                    }
                }
            }
        }
        // Keep the buffer's capacity; what delivering queued stays queued.
        events.append(&mut self.events);
        self.events = events;
    }

    /// What earlier input in this batch made the core queue for JS (a Rust
    /// component's `onPress` from a key, ...) reaches JS before the next
    /// input's handlers run, so JS hears events in the order they happened
    /// (#4256). Without this, a plain view's event, handed to JS at once,
    /// would overtake them: they wait for the commit.
    fn deliver_queued_events(&mut self, script: Option<&Script>) {
        if !self.core.has_events() {
            return;
        }
        // A task's posts come before its result, as in `commit`.
        if let Some(script) = script {
            script.run_posted();
        }
        self.core.take_events(&mut self.events);
        self.deliver_events(script);
    }
    /// Ends the measured wake-up that began at `started`
    /// ([`EngineControl::set_perf_monitor`]).
    fn record_perf(&mut self, started: Option<Instant>) {
        let (Some(started), Some(monitor)) = (started, &self.perf) else {
            return;
        };
        let busy = started.elapsed();
        monitor.record_busy(busy);
        let mut commit = std::mem::take(&mut self.perf_commit);
        let work = self.core.work_counts();
        commit.work = work.since(self.perf_work);
        self.perf_work = work;
        if commit.ops > 0 || commit.items > 0 {
            commit.js = busy.saturating_sub(commit.layout);
            // Each record as the monitor takes it. Its percentiles span the
            // last few seconds (`perf::COMMIT_WINDOW`): with this a trace
            // can give them for a stretch of its own.
            if self.trace {
                log::info!(
                    target: "nsh::perf",
                    "record: js {}µs, layout {}µs, {} ops, {} items",
                    commit.js.as_micros(),
                    commit.layout.as_micros(),
                    commit.ops,
                    commit.items,
                );
            }
            monitor.record_commit(commit);
        }
    }

    /// Sends the pending touch move.
    fn dispatch_touch_move(&mut self, script: Option<&Script>) {
        if let Some((id, touch)) = self.touch_move.take()
            && let Some(script) = script
        {
            script.dispatch_event(id, EventKind::Touch, &EventPayload::Touch(touch));
        }
    }

    /// When the pending `onMouseMove`s are due.
    fn next_mouse_move(&self) -> Option<Instant> {
        if self.mouse_moves.is_empty() {
            return None;
        }
        Some(
            self.mouse_moved
                .map_or_else(nsh_core::time::now, |t| t + MOUSE_MOVE_INTERVAL),
        )
    }

    /// Delivers the pending `onMouseMove`s: to the Rust components whose
    /// parts they are on, the others to JS.
    fn dispatch_mouse_moves(&mut self, script: Option<&Script>) {
        if self.mouse_moves.is_empty() {
            return;
        }
        self.mouse_moved = Some(nsh_core::time::now());
        // Drained in place, its capacity kept for the next frame's moves:
        // only input (`handle`) queues one, never their listeners.
        let mut moves = std::mem::take(&mut self.mouse_moves);
        for (id, payload) in moves.drain(..) {
            if deliver_component_event(
                script,
                &mut self.core,
                &mut self.events,
                id,
                EventKind::MouseMove,
                &payload,
            ) {
                continue;
            }
            if let Some(script) = script {
                script.dispatch_event(id, EventKind::MouseMove, &payload);
            }
        }
        self.mouse_moves = moves;
    }

    /// When a throttled `onScroll` is due.
    fn next_scroll_event(&self) -> Option<Instant> {
        self.scroll_events
            .values()
            .filter(|e| e.pending)
            .filter_map(|e| e.due())
            .min()
    }

    /// Sends the `onScroll` events that are due.
    fn dispatch_scroll_events(&mut self, script: Option<&Script>) {
        if self.scroll_events.is_empty() {
            return;
        }
        let now = nsh_core::time::now();
        // Views that stopped listening (or are gone).
        let core = &self.core;
        self.scroll_events
            .retain(|&id, _| core.scroll_listener(id).is_some());
        for (&id, e) in &mut self.scroll_events {
            if !e.pending {
                continue;
            }
            if e.last.is_some() && e.due().is_none_or(|due| now < due) {
                continue;
            }
            e.dispatch(script, &mut self.core, &mut self.events, id, now);
        }
    }

    /// Asks the platform for the chunks JS imports and does not have.
    fn load_chunks(&mut self, script: Option<&Script>, sink: &dyn MountSink) {
        let Some(script) = script else { return };
        let mut ids = Vec::new();
        script.take_chunk_requests(&mut ids);
        for id in ids {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(chunks) = &mut self.chunks {
                chunks.load(&id);
                continue;
            }
            if !sink.load_chunk(&id) {
                let message = "this host does not load chunks (the app was built split)".to_owned();
                let _ = self
                    .net
                    .tx
                    .send(Message::Chunk(Box::new(Err((id, message)))));
            }
        }
    }

    /// Tells the platform how many events were handled, once the commit
    /// of what they changed is submitted.
    fn report_handled(&mut self, sink: &dyn MountSink) {
        if self.events_handled != self.events_reported {
            self.events_reported = self.events_handled;
            sink.handled(self.events_handled);
        }
    }

    /// Whether the last commit stopped at [`MAX_LIST_ROUNDS`] with events
    /// (calls' answers among them) or posts still to run, which the next
    /// round would have run. Posts are the script's; lists' binds left
    /// over wait for a frame.
    fn work_left_over(&self, script: Option<&Script>) -> bool {
        !self.events.is_empty()
            || self.core.has_due_answers()
            || script.is_some_and(Script::has_posted)
    }

    /// Asks the platform for a frame when JS or a component's task waits
    /// for one, or work a commit left over waits for one
    /// ([`MAX_LEFTOVER_TURNS`]).
    fn request_frame(&mut self, script: Option<&Script>, sink: &dyn MountSink) {
        if !self.frame_requested
            && (script.is_some_and(Script::wants_frame)
                || self.core.wants_frame()
                || self.core.has_paced_mounts()
                || self.work_left_over(script)
                || (script.is_some()
                    && (self.core.has_paced_list_binds() || !self.binds.is_empty())))
        {
            self.frame_requested = true;
            sink.request_frame();
        }
    }

    /// Hands the sink the functions the app asked to run on the main thread
    /// this turn, after the turn's batch.
    fn run_on_main_thread(&mut self, sink: &dyn MountSink) {
        for task in self.core.take_main_thread_tasks() {
            sink.run_on_main_thread(task);
        }
    }

    /// Reports the fonts that waited for the WOFF decoder and then failed
    /// ([`LateFontErrors`]) as those that fail at once are.
    fn report_late_fonts(&mut self, script: Option<&Script>, sink: &dyn MountSink) {
        for error in self.late_fonts.take() {
            match (error, script) {
                (LateFontError::Script(message), Some(script)) => {
                    script.report(sink, AppErrorKind::Asset, "font failed", &message);
                }
                (LateFontError::Script(message), None) => {
                    let message = format!("font failed: {message}");
                    log::error!("{message}");
                    sink.report(&AppError::new(AppErrorKind::Asset, &message));
                }
                (LateFontError::App { message, package }, _) => {
                    log::error!("{message}");
                    let error = AppError::new(AppErrorKind::Asset, &message);
                    sink.report(&error.with_package(package));
                }
            }
        }
    }

    /// Registers fonts imported by JS. Blocking: text using them must not be
    /// measured with a fallback font first.
    fn load_fonts(
        &mut self,
        script: Option<&Script>,
        assets: Option<&dyn Assets>,
        sink: &dyn MountSink,
    ) {
        self.report_late_fonts(script, sink);
        let Some(script) = script else { return };
        let mut fonts = Vec::new();
        script.take_fonts(&mut fonts);
        for uri in fonts {
            let late = uri.clone();
            let report = self
                .late_fonts
                .reporter(move |err| LateFontError::Script(format!("{late}: {err}")));
            let result = register_asset_font(&mut self.core, assets, &uri, report);
            if let Err(err) = result {
                script.report(
                    sink,
                    AppErrorKind::Asset,
                    "font failed",
                    &format!("{uri}: {err}"),
                );
            }
        }
    }

    /// Produces one frame: applies JS ops, lays out, and lets lists pull
    /// the items they need, merging everything into a single batch.
    /// Hands the URLs the app asked to open to the embedding app's URL
    /// handler, or, without one, to the platform ([`nsh_core::open_url`]);
    /// true when the platform has one to open (the core's commit sends it).
    fn open_urls(&mut self) -> bool {
        self.core.take_url_opens(&mut self.url_opens);
        let mut platform = false;
        for (id, url) in self.url_opens.drain(..) {
            if self.host.open_url(id, url.clone(), &self.net.tx).is_none() {
                self.core.open_url_on_platform(id, url);
                platform = true;
            }
        }
        platform
    }

    /// Hands the app's host calls and posts to the embedding app's channel
    /// where it is configured, else to the platform's host
    /// ([`nsh_core::Core::host_request_on_platform`]), and the host's
    /// events kept for want of a listener to the components' listeners
    /// added since; true when the platform has a call or post (the core's
    /// commit sends it) or the listeners heard events.
    fn host_requests(&mut self) -> bool {
        let mut more = self.core.release_host_events();
        self.core.take_host_requests(&mut self.host_requests);
        for request in self.host_requests.drain(..) {
            match self.host.start_request(request, &self.net.tx) {
                Ok(()) => {}
                Err(HostRefusal::NoHandler(id, error)) => self.core.answer_host(id, Err(error)),
                Err(HostRefusal::Unconfigured(request)) => {
                    self.core.host_request_on_platform(request);
                    more = true;
                }
            }
        }
        more
    }

    fn commit(&mut self, script: Option<&Script>) -> Option<MountBatch> {
        // Timed for the performance monitor and the trace only. The paced
        // binds below keep their own clock: it bounds them.
        let start = (self.perf.is_some() || self.trace).then(Instant::now);
        // The core times its phases with it (`CommitPhases`); the engine
        // times the ops it applies.
        self.core.set_phase_timing(start.is_some());
        let work_before = (start.is_some() && self.trace).then(|| self.core.work_counts());
        let mut merged: Option<MountBatch> = None;
        let mut commits = 0;
        let mut op_count = 0;
        let mut js = std::time::Duration::ZERO;
        let mut apply = std::time::Duration::ZERO;
        let startup = !self.frames_seen;
        // The overscan bound this turn ([`PACED_BIND_OPS`], raised on the
        // initial mount before display frames begin).
        let mut paced = PacedBinds::for_turn(startup);
        // The views made this turn share one budget (`nsh_core`'s `pace.rs`),
        // and what waits from earlier turns comes once a display frame: the
        // turns between two frames (timers, the main thread's messages)
        // commit only what they change.
        let frame = std::mem::take(&mut self.frame_turn) || startup;
        if startup {
            self.core.begin_startup_mount_turn();
        } else {
            self.core.begin_mount_turn();
        }
        if !frame {
            self.core.hold_paced_mounts();
        }
        for _ in 0..MAX_LIST_ROUNDS {
            // Requests from the previous round (or frame) first.
            let js_start = start.is_some().then(Instant::now);
            // Without JS, lists bind nowhere (Rust components' lists bind in
            // the core).
            let binds = self.binds.drain(..);
            if let Some(script) = script {
                // What JS queued before this round (a timer, a handler) may
                // change a list's items, and the core works out the overscan
                // left to bind from the items it has: it applies those ops
                // first, and the overscan waits for the next round, or a
                // cell would be bound to an item that is gone.
                script.take_ops(&mut self.ops, &mut self.op_runs);
                let unapplied = !self.ops.is_empty();
                for bind in binds {
                    script.bind_list(bind.list, &bind.binds);
                }
                script.take_ops(&mut self.ops, &mut self.op_runs);
                // Taking ops publishes JS list sources. Their count/splice
                // must reach the core before its queued indices read them.
                let source_changed = |ops: &[Op]| {
                    ops.iter().any(|op| {
                        matches!(
                            op,
                            Op::SetProp {
                                prop: nsh_core::Prop::Count(_) | nsh_core::Prop::Splice(..),
                                ..
                            } | Op::Release { .. }
                        )
                    })
                };
                let mut source_pending = source_changed(&self.ops);
                let mut binds = Vec::new();
                while frame
                    && !source_pending
                    && !unapplied
                    && paced.left()
                    && self.core.has_paced_list_binds()
                {
                    let start = Instant::now();
                    let ops = self.ops.len();
                    self.core.take_paced_list_binds(1, &mut binds);
                    for bind in binds.drain(..) {
                        paced.cells += bind.binds.len();
                        script.bind_list(bind.list, &bind.binds);
                    }
                    script.take_ops(&mut self.ops, &mut self.op_runs);
                    source_pending = source_changed(&self.ops[ops..]);
                    paced.ops += self.ops.len() - ops;
                    paced.time += start.elapsed();
                }
            } else {
                drop(binds);
            }
            // The JS calls Rust queued (callbacks' posts), in order, before
            // the events: a task's posts come before its result.
            if let Some(script) = script {
                script.run_posted();
            }
            // The core's events (layouts, ends reached, ...) on a Rust
            // component's nodes are the component's; the rest are JS's, in
            // order with Rust components' events and calls' results.
            self.deliver_events(script);
            if let Some(script) = script {
                script.take_ops(&mut self.ops, &mut self.op_runs);
            }
            if let Some(js_start) = js_start {
                js += js_start.elapsed();
            }
            op_count += self.ops.len();
            let apply_start = start.is_some().then(Instant::now);
            // A stop drops the rest of the ops, releasing what they hold
            // for Rust classes.
            let total = self.ops.len();
            let mut ops = self.ops.drain(..).peekable();
            let mut runs = self.op_runs.drain(..).peekable();
            let mut run_end = 0;
            while let Some(op) = ops.next() {
                self.nodes_changed_since_gc |= changes_nodes(&op);
                // How many ops after this one belong to its run of props.
                let at = total - ops.len() - 1;
                while let Some(run) = runs.next_if(|run| run.start <= at) {
                    run_end = run.end;
                }
                let joinable = run_end.saturating_sub(at + 1);
                match self.core.apply_run(op, &mut ops, joinable) {
                    Ok(()) => {}
                    Err(err) if err.is_fatal() => {
                        self.core.discard_ops(ops.by_ref());
                        let Some(script) = script else { break };
                        script.stop(match err {
                            ApplyError::TooManyNodes(max) => {
                                format!("the app created more than {max} nodes and was stopped")
                            }
                            ApplyError::TooDeep(max) => {
                                format!("the app nested views more than {max} deep and was stopped")
                            }
                            other => {
                                format!("the app sent an invalid op ({other:?}) and was stopped")
                            }
                        });
                        break;
                    }
                    Err(err) => log::error!("invalid op: {err:?}"),
                }
            }
            drop(ops);
            drop(runs);
            release_spare_ops(&mut self.ops);
            if let Some(apply_start) = apply_start {
                apply += apply_start.elapsed();
            }
            if let Some(batch) = self.core.commit() {
                if !self.screen.insets.is_empty() {
                    for item in &batch.items {
                        if let nsh_core::MountItem::Delete { id } = item {
                            self.screen.insets.retain(|r| r.0 != *id);
                        }
                    }
                }
                commits += 1;
                match &mut merged {
                    Some(m) => extend_frame(&mut m.items, batch.items),
                    None => merged = Some(batch),
                }
            }
            self.core.take_list_binds(&mut self.binds);
            self.core.take_events(&mut self.events);
            // URLs the platform opens go out in another round.
            let urls = self.open_urls();
            // Host calls the platform answers go out, and what the kept
            // events' new listeners changed shows, in another round.
            let host = self.host_requests();
            // Posts the ops queued (in program order) run in another round.
            let posted = script.is_some_and(Script::has_posted);
            // New tokens (the app's theme, the embedding app's) reach what
            // read them in JS, whose ops come in another round.
            let retheme = match script {
                Some(script) if !Arc::ptr_eq(self.core.tokens(), &self.js_tokens) => {
                    self.js_tokens = self.core.tokens().clone();
                    script.set_tokens(self.js_tokens.clone());
                    true
                }
                _ => false,
            };
            // An appearance set from Rust (`set_color_scheme`) reaches what
            // reads `colorScheme()` or `accentColor()` in JS, whose ops come
            // in another round.
            let reappearance = match script {
                Some(script) if self.core.appearance() != self.js_appearance => {
                    self.js_appearance = self.core.appearance();
                    script.set_appearance(self.js_appearance);
                    true
                }
                _ => false,
            };
            // A language or a text size the app asked for reaches the core
            // and JS, whose views follow it in another round.
            let reapplied = self
                .core
                .apply_environment_requests(&mut self.app_environment);
            if reapplied {
                apply_environment(script, self, self.environment);
            }
            // Only a display frame binds overscan (the loop above), so a
            // turn between frames does not go round for it.
            let more_paced =
                frame && script.is_some() && paced.left() && self.core.has_paced_list_binds();
            // What waited for the app's answer to the events just taken runs
            // in the next round, once JS has handled them, and shows in this
            // batch.
            let answers = self.core.has_due_answers();
            if self.binds.is_empty()
                && self.events.is_empty()
                && !posted
                && !retheme
                && !reappearance
                && !reapplied
                && !more_paced
                && !urls
                && !host
                && !answers
            {
                break;
            }
        }
        self.core.end_hot_update();
        self.leftover_turns = if self.work_left_over(script) {
            self.leftover_turns.saturating_add(1)
        } else {
            0
        };
        if commits > 1
            && let Some(batch) = &mut merged
        {
            keep_last_sets(&mut batch.items, &mut self.sets_seen);
        }
        note_text_kept(self, nsh_core::time::now());
        let mut phases = self.core.take_commit_phases();
        phases.apply = apply;
        if let Some(start) = start
            && self.perf.is_some()
            && (op_count > 0 || merged.is_some())
        {
            let c = &mut self.perf_commit;
            c.layout += start.elapsed().saturating_sub(js);
            c.ops += op_count as u32;
            c.items += merged.as_ref().map_or(0, |b| b.items.len() as u32);
            c.phases += phases;
        }
        if let Some(start) = start
            && self.trace
            && (op_count > 0 || merged.is_some())
        {
            log::info!(
                target: "nsh::perf",
                "commit: {op_count} ops, {}µs (list js {}µs), {} mount items, {} nodes",
                start.elapsed().as_micros(),
                js.as_micros(),
                merged.as_ref().map_or(0, |b| b.items.len()),
                self.core.node_count(),
            );
            log::info!(target: "nsh::perf", "{}", trace_phases(&phases));
            if let Some(before) = work_before {
                log::info!(
                    target: "nsh::perf",
                    "{}",
                    trace_work(&self.core.work_counts().since(before))
                );
            }
        }
        self.core.reattach_shader_refusals(|id, revision| {
            let _ = self
                .net
                .tx
                .send(Message::ShaderPipelineRefused(id, revision));
        });
        merged
    }

    fn maybe_record_memory_sample(&mut self, script: Option<&Script>, force: bool) {
        if self.perf.is_none() {
            return;
        }
        let due = force
            || self
                .perf_memory_at
                .is_none_or(|at| at.elapsed() >= PERF_MEMORY_INTERVAL);
        if due {
            self.record_memory_sample(script);
        }
    }

    fn record_memory_sample(&mut self, script: Option<&Script>) {
        if let Some(monitor) = &self.perf {
            let (js_heap, js_objects) = script.map_or((0, 0), Script::heap_usage);
            monitor.set_memory(perf::MemorySample {
                js_heap,
                js_objects,
                nodes: self.core.node_count() as u64,
                node_ids: self.core.node_id_room() as u64,
            });
            self.perf_memory_at = Some(Instant::now());
        }
    }

    /// Publishes the settled turn, even when only its content height changed.
    fn submit_mount(&mut self, sink: &dyn MountSink, batch: Option<MountBatch>) -> bool {
        if sink.needs_content_height() {
            // In the platform's points, as the batch's frames.
            let scale = self.core.ui_scale();
            let height = self.core.content_height().map(|h| h * scale);
            if batch.is_some() || height != self.published_content_height {
                sink.submit_with_app_environment(
                    batch.unwrap_or_default(),
                    &self.app_environment,
                    Some(height),
                );
                self.published_content_height = height;
                return true;
            }
        } else if let Some(batch) = batch {
            sink.submit_with_app_environment(batch, &self.app_environment, None);
            return true;
        }
        false
    }
}

fn insets(env: &Environment) -> EdgeInsets {
    env.safe_area
}

/// What Rust components read from the environment.
fn ui_environment(env: &Environment, window: Size<Points>) -> nsh_core::element::Environment {
    nsh_core::element::Environment {
        window,
        horizontal_size_class: env.horizontal_size_class,
        vertical_size_class: env.vertical_size_class,
        safe_area: insets(env),
        reserved_regions: env.reserved_regions,
        title_bar: env.title_bar,
        window_state: env.window_state,
        keyboard_height: env.keyboard_height,
        keyboard_duration: env.keyboard_duration,
        dark: env.color_scheme == ColorScheme::Dark,
        accent_color: env.accent_color,
        font_scale: env.font_scale,
        reduce_motion: env.reduce_motion,
        screen_reader: env.screen_reader,
        reads_active_descendants: env.reads_active_descendants,
        keyboard_cues: env.keyboard_cues,
        rtl: env.rtl,
        pixel_ratio: env.pixel_ratio,
        os: env.os,
        platform: env.platform,
        os_version: env.os_version,
        idiom: env.idiom,
        locale: env.locale,
        locale_settings: env.locale_settings,
        apple_keyboard: env.apple_keyboard,
        ctrl_for_command: env.ctrl_for_command,
        host: env.host,
        lifecycle: env.lifecycle,
        wake_count: env.wake_count,
        network: env.network,
        screen_color: env.screen_color,
        clipboard_write_result: env.clipboard_write_result,
        canvas_render: env.canvas_render,
        app_settings: env.app_settings,
        scheme_links: env.scheme_links(),
        file_requests: env.file_requests,
        notifications: env.notifications,
        audio: env.audio,
        media_session: env.media_session,
        tab_bar: env.tab_bar,
        liquid_glass: env.liquid_glass,
        cell: env.cell,
        web_input: env.web_input,
        web_evaluate: env.web_evaluate,
        web_views: env.web_views,
        webview_requests: env.webview_requests,
        shaders: env.shaders,
    }
}

/// `Environment::shaders` as the app sees it: the platform's, `false` on a
/// grid surface (a terminal's Cells) and once the platform or this process
/// found no GPU (`unavailable`: [`EngineControl::shaders_unavailable`]).
fn drawn_shaders(env: &mut Environment, unavailable: bool) {
    env.shaders &= env.cell.is_none() && !unavailable && !shader::no_gpu();
}

/// What class variants read from the environment.
fn class_environment(env: &Environment) -> nsh_core::tailwind::ClassEnvironment {
    nsh_core::tailwind::ClassEnvironment {
        dark: env.color_scheme == ColorScheme::Dark,
        platform: match env.os {
            Os::Web => nsh_core::tailwind::Platform::Web,
            Os::Android => nsh_core::tailwind::Platform::Android,
            Os::Ios => nsh_core::tailwind::Platform::Ios,
            Os::MacOs | Os::Windows | Os::Linux => nsh_core::tailwind::Platform::Other,
        },
        reduce_motion: env.reduce_motion,
        pointer: if env.desktop() {
            nsh_core::tailwind::Pointer::Fine
        } else {
            nsh_core::tailwind::Pointer::Coarse
        },
        terminal: env.idiom == Idiom::Terminal,
    }
}

/// Runs a queued native event's full component routing and delivers what
/// that input emitted before a later input or timer can enter JS. Events
/// already waiting in the core retain their ordinary commit ordering.
fn deliver_component_event<M: TextEngine>(
    script: Option<&Script>,
    core: &mut Core<M>,
    pending: &mut Vec<JsEvent>,
    id: NodeId,
    kind: EventKind,
    payload: &EventPayload,
) -> bool {
    core.take_emitted_events(pending);
    let handled = core.component_event(id, kind, payload);
    let mut events = Vec::new();
    core.take_emitted_events(&mut events);
    for event in events {
        match event {
            JsEvent::Event(id, kind, payload) => {
                if !deliver_component_event(script, core, pending, id, kind, &payload)
                    && let Some(script) = script
                {
                    script.dispatch_event(id, kind, &payload);
                }
            }
            other => {
                if let Some(script) = script {
                    script.deliver(other);
                }
            }
        }
    }
    handled
}

/// How long the window stays where it is before a move or a resize
/// reaches the app ([`WindowStateReport`]).
const WINDOW_SETTLE: Duration = Duration::from_millis(150);

/// The window's bounds the app reads: a move or a resize reaches it once
/// the window has stayed for [`WINDOW_SETTLE`] (one report at the end of a
/// drag, not one per point), or before a press handler reads it. A change
/// of mode, display or being minimized
/// or hidden at once (with the bounds of then).
#[derive(Default)]
struct WindowStateReport {
    /// What the app reads.
    shown: Option<nsh_core::desktop::WindowState>,
    /// The platform's latest window state while a move or resize settles.
    /// Stores only `window_state` rather than a full [`Environment`] snapshot
    /// so settling cannot overwrite newer `Environment` fields (`window`,
    /// `lifecycle`, `title_bar`, etc.) that arrived during [`WINDOW_SETTLE`].
    reported: Option<Option<nsh_core::desktop::WindowState>>,
    /// When it has settled.
    settles: Option<Instant>,
}

impl WindowStateReport {
    fn take_pending(&mut self, mut current: Environment) -> Option<Environment> {
        self.settles = None;
        let window_state = self.reported.take()?;
        self.shown = window_state;
        current.window_state = window_state;
        Some(current)
    }
    /// The environment the app gets of `env`, the platform's at `now`: its
    /// window state held back while it moves.
    fn report(&mut self, mut env: Environment, now: Instant) -> Environment {
        let next = env.window_state;
        let moving = match (&self.shown, &next) {
            (Some(shown), Some(next)) => shown != next && moved_only(shown, next),
            _ => false,
        };
        if moving {
            // The window moved again (not some other part of the
            // environment): it settles from now.
            let moved = self.reported != Some(next);
            if moved || self.settles.is_none() {
                self.settles = Some(now + WINDOW_SETTLE);
            }
            self.reported = Some(next);
            env.window_state = self.shown;
        } else {
            self.reported = None;
            self.settles = None;
            self.shown = next;
        }
        env
    }

    /// Applies the held-back window state onto `current` once [`WINDOW_SETTLE`]
    /// has elapsed without another move, preserving any newer fields on `current`.
    fn settle(&mut self, mut current: Environment, now: Instant) -> Option<Environment> {
        if self.settles.is_some_and(|due| due <= now)
            && let Some(window_state) = self.reported.take()
        {
            self.settles = None;
            self.shown = window_state;
            current.window_state = window_state;
            Some(current)
        } else {
            None
        }
    }
}

/// Whether `next` differs from `shown` by where the window is or its size
/// alone (a move or a resize, which settles before it is reported), not by
/// its mode, display, focus, scale or being minimized or visible.
fn moved_only(
    shown: &nsh_core::desktop::WindowState,
    next: &nsh_core::desktop::WindowState,
) -> bool {
    shown.mode == next.mode
        && shown.placement.mode == next.placement.mode
        && shown.minimized == next.minimized
        && shown.visible == next.visible
        && shown.focused == next.focused
        && shown.display == next.display
        && shown.scale_factor == next.scale_factor
}

/// Gives the core and JS the environment `env`.
fn apply_environment<M: TextEngine>(
    script: Option<&Script>,
    state: &mut State<M>,
    env: Environment,
) {
    state.environment = env;
    let mut env = env;
    // The app's language and text size (`set_locale`, `set_font_scale`)
    // over the platform's, an embedding app's included.
    state.app_environment.apply(&mut env);
    // The language the app picked lays it out in its direction, as the
    // user's own would. An embedding app's language does not: the direction
    // stays the system's there.
    if let Some(locale) = state.app_environment.locale {
        env.rtl = locale.right_to_left();
    }
    // The app's points: the platform's divided by the UI scale.
    let env = env.at_ui_scale();
    let scaled = set_ui_scale(state, env.ui_scale);
    state.core.set_font_scale(env.font_scale);
    state.core.set_font_weight_offset(env.font_weight_offset);
    state.core.set_class_environment(class_environment(&env));
    state.core.set_safe_area(insets(&env));
    let window = env.window;
    state.core.set_environment(ui_environment(&env, window));
    if let Some(script) = script {
        script.set_environment(&env);
    }
    if scaled {
        reapply_insets(script, state, env.ui_scale);
    }
}

/// The sizes and areas the platform last reported, in its own points, which
/// the core gets again in the app's when the UI scale changes
/// ([`set_ui_scale`]).
#[derive(Default)]
struct ScreenLengths {
    /// The surface's size ([`EngineControl::resize`]).
    viewport: Size<Points>,
    /// The sizes of the other roots ([`EngineControl::set_root_size`]).
    roots: Vec<(NodeId, Size<Points>, EdgeInsets)>,
    /// The insets screens and modals last reported (`EventKind::Insets`).
    insets: Vec<(NodeId, EdgeInsets)>,
    /// The area overlays are placed in ([`EngineControl::set_overlay_area`]).
    overlay_area: Option<Option<nsh_core::Bounds<Points>>>,
    /// The other roots' overlay areas and rooms.
    root_overlays: Vec<RootOverlay>,
}

/// A root's overlay area and room, as the platform reported them.
type RootOverlay = (
    NodeId,
    Option<nsh_core::Bounds<Points>>,
    Option<Size<Points>>,
);

/// Extracts the edge lengths of an `EventKind::Insets` map payload.
fn parse_insets(payload: &EventPayload) -> Option<EdgeInsets> {
    let EventPayload::Map(fields) = payload else {
        return None;
    };
    let edge = |name| {
        fields
            .iter()
            .find(|(k, _)| *k == name)
            .and_then(|(_, v)| match v {
                nsh_core::PayloadValue::Number(n) => Some(Points(*n as f32)),
                _ => None,
            })
            .unwrap_or(Points::ZERO)
    };
    Some(EdgeInsets {
        top: edge("top"),
        right: edge("right"),
        bottom: edge("bottom"),
        left: edge("left"),
    })
}

/// Re-delivers each screen's and modal's last reported `EventKind::Insets`
/// converted to the new UI scale `scale`.
fn reapply_insets<M: TextEngine>(script: Option<&Script>, state: &mut State<M>, scale: f32) {
    for &(id, raw) in &state.screen.insets {
        let payload = nsh_core::navigation::insets_payload(raw.map(|e| *e / scale));
        let _ = state.core.component_event(id, EventKind::Insets, &payload);
        if let Some(script) = script
            && state.core.listens(id, EventKind::Insets)
        {
            script.dispatch_event(id, EventKind::Insets, &payload);
        }
    }
}

/// Draws the surface at UI scale `scale` ([`Core::set_ui_scale`]): the
/// core lays out again in a viewport of the app's points, and gets what
/// the platform reported in them. Returns `true` when the scale changed.
fn set_ui_scale<M: TextEngine>(state: &mut State<M>, scale: f32) -> bool {
    if scale == state.core.ui_scale() {
        return false;
    }
    state.core.set_ui_scale(scale);
    let screen = &state.screen;
    state.core.set_viewport(screen.viewport / scale);
    for &(id, size, insets) in &screen.roots {
        state
            .core
            .set_root_size(id, size / scale, insets.map(|i| *i / scale));
    }
    if let Some(area) = screen.overlay_area {
        state.core.set_overlay_area(area.map(|a| a / scale));
    }
    for &(id, area, room) in &screen.root_overlays {
        state
            .core
            .set_root_overlay_area(id, area.map(|a| a / scale));
        state
            .core
            .set_root_overlay_room(id, room.map(|r| r / scale));
    }
    true
}

/// Converts what the platform reported in its own points in `message` to
/// the app's at UI scale `s`, keeping in `screen` what the core needs again
/// when the scale changes. Messages without lengths of the surface pass as
/// they are.
fn to_app_points(message: &mut Message, s: f32, screen: &mut ScreenLengths) {
    let point = |p: &mut Point<Points>| *p = *p / s;
    match message {
        Message::Resize(size) => screen.viewport = *size,
        Message::RootSize(id, size, insets) => match screen.roots.iter_mut().find(|r| r.0 == *id) {
            Some(root) => *root = (*id, *size, *insets),
            None => screen.roots.push((*id, *size, *insets)),
        },
        Message::Event(id, EventKind::Insets, payload, _) => {
            if let Some(insets) = parse_insets(payload) {
                match screen.insets.iter_mut().find(|r| r.0 == *id) {
                    Some(entry) => entry.1 = insets,
                    None => screen.insets.push((*id, insets)),
                }
            }
        }
        Message::OverlayArea(area) => screen.overlay_area = Some(*area),
        Message::RootOverlayArea(id, area) => {
            match screen.root_overlays.iter_mut().find(|r| r.0 == *id) {
                Some(root) => root.1 = *area,
                None => screen.root_overlays.push((*id, *area, None)),
            }
        }
        Message::RootOverlayRoom(id, room) => {
            match screen.root_overlays.iter_mut().find(|r| r.0 == *id) {
                Some(root) => root.2 = *room,
                None => screen.root_overlays.push((*id, None, *room)),
            }
        }
        _ => {}
    }
    if s == 1.0 {
        return;
    }
    match message {
        Message::Event(_, EventKind::Insets, payload, _) => {
            if let Some(insets) = parse_insets(payload) {
                *payload = nsh_core::navigation::insets_payload(insets.map(|e| *e / s));
            }
        }
        Message::Event(_, _, payload, _) => payload.unscale(s),
        Message::Scroll(_, offset, _) => point(offset),
        Message::KeyScrolled(_, nsh_core::scroll::KeyMove::Points(by)) => *by /= s,
        Message::InputScroll(_, offset, content, viewport) => {
            point(offset);
            *content = *content / s;
            *viewport = *viewport / s;
        }
        Message::ComponentSize(_, size) => *size = *size / s,
        // The platform hears of its own size ([`MountSink::resized`]):
        // the arms convert the core's copy.
        Message::Resize(_) | Message::RootSize(..) => {}
        Message::OverlayArea(area) => *area = area.map(|a| a / s),
        Message::RootOverlayArea(_, area) => *area = area.map(|a| a / s),
        Message::RootOverlayRoom(_, room) => *room = room.map(|r| r / s),
        Message::OverlayPlaced(_, origin, _, size) => {
            point(origin);
            *size = *size / s;
        }
        Message::PressBeyondRoot(page)
        | Message::PressBeyondRootOf(_, page)
        | Message::PressOnNative(_, page) => point(page),
        Message::ScreenHeader(_, height) => *height = height.map(|h| h / s),
        // The environment is converted as a whole ([`apply_environment`]);
        // displays and windows are in the screen's points; animation
        // values are the app's.
        _ => {}
    }
}

/// Notifies every view a key transition reaches, from one platform event:
/// `id` and its enabled ancestors within its window (the core decides the
/// path). Rust component listeners and JS listeners each hear it once; a
/// listener's answer cannot change handling.
fn dispatch_key<M: TextEngine>(
    script: Option<&Script>,
    core: &mut nsh_core::Core<M>,
    path: &mut Vec<NodeId>,
    id: NodeId,
    event: EventKind,
    payload: &EventPayload,
) {
    core.key_path(id, path);
    for node in path.iter().copied() {
        core.component_event(node, event, payload);
        // A node with no listener (Rust or JS) hears nothing: no event
        // object is built for it.
        if core.listens(node, event)
            && let Some(script) = script
        {
            script.dispatch_event(node, event, payload);
        }
    }
    path.clear();
}

/// Hands out the `onPressOutside` events of a press the core worked out
/// (`context_menu_presses_outside`, `presses_beyond_root`): to the
/// overlay's Rust component, else to JS.
fn press_outside<M: TextEngine>(
    script: Option<&Script>,
    core: &mut nsh_core::Core<M>,
    pressed: Vec<(NodeId, EventPayload)>,
) {
    for (overlay, payload) in pressed {
        if !core.component_event(overlay, EventKind::PressOutside, &payload)
            && let Some(script) = script
        {
            script.dispatch_event(overlay, EventKind::PressOutside, &payload);
        }
    }
}

/// Marks a live resize burst when resize messages arrive within
/// [`RESIZE_BURST_GAP`], skipping offscreen wrapping-text measurement until
/// the burst ends. A manual clock wakes nothing to end one, and tests want
/// their layout whole.
fn note_resize_burst<M: TextEngine>(state: &mut State<M>, now: Instant) {
    if nsh_core::time::manual() {
        return;
    }
    if state.resize_burst_ends.is_some_and(|ends| now < ends) {
        state.core.set_resizing(true);
    }
    state.resize_burst_ends = Some(now + RESIZE_BURST_GAP);
}

/// A commit that laid text out at another width kept its typesetting state
/// for the next width ([`Core::take_text_kept`]), as a window's drag, a
/// sidebar's or an animated width give one after another: it lasts until
/// [`RESIZE_BURST_GAP`] passes with no width change, and is let go then
/// (`Driver::turn`), or when a window's burst of resizes under way ends.
///
/// It is timed apart from that burst ([`note_resize_burst`]): a width the
/// app changes starts none, so a lone resize after it is laid out whole.
/// Keeping the state changes no layout, so it holds on a manual clock too,
/// and ends in the turn after that clock passes the gap.
fn note_text_kept<M: TextEngine>(state: &mut State<M>, now: Instant) {
    if !state.core.take_text_kept() {
        return;
    }
    let until = now + RESIZE_BURST_GAP;
    state.text_kept_until = Some(state.text_kept_until.map_or(until, |u| u.max(until)));
}

/// Returns false on shutdown.
fn handle<M: TextEngine>(
    script: Option<&Script>,
    state: &mut State<M>,
    mut message: Message,
) -> bool {
    let ui_scale = state.core.ui_scale();
    to_app_points(&mut message, ui_scale, &mut state.screen);
    match message {
        Message::TrayMenu(id, ready) => {
            let payload = EventPayload::Map(vec![("id", PayloadValue::Number(f64::from(id)))]);
            let event = Message::Event(nsh_core::ROOT_ID, EventKind::Menu, payload, None);
            let running = handle(script, state, event);
            state.core.queue_main_thread_task(ready);
            return running;
        }
        Message::Event(id, event, mut payload, _lifetime) => {
            if event == EventKind::Press
                && let Some(env) = state.window_state.take_pending(state.environment)
            {
                apply_environment(script, state, env);
            }
            state.events_handled += 1;
            // The OS asked the app to show itself: the app root's listeners
            // hear it (the app decides which window to open or focus).
            if let EventPayload::Window(window) = &payload
                && matches!(**window, nsh_core::desktop::WindowEvent::Reopen)
            {
                state.core.reopened();
            }
            if state.trace {
                log::info!(target: "nsh::perf", "event {event:?} on view {id}");
            }
            // Mouse moves wait for the frame, the latest per view; any other
            // event comes after the moves before it (a view hears where the
            // mouse went before it hears it leave). A drag on the desktops
            // also sends a touch move with each mouse move: that is the same
            // motion, not an event after it.
            if event == EventKind::MouseMove {
                match state.mouse_moves.iter_mut().find(|(v, _)| *v == id) {
                    Some((_, pending)) => *pending = payload,
                    None => state.mouse_moves.push((id, payload)),
                }
                return true;
            }
            // Events earlier input queued for JS go before this one's.
            state.deliver_queued_events(script);
            if !matches!(&payload, EventPayload::Touch(t) if t.phase == nsh_core::TouchPhase::Move)
            {
                state.dispatch_mouse_moves(script);
            }
            // A listener must see the old phase's last delta before it changes phase,
            // even if the throttle would hold that delta until a later turn.
            if matches!(
                event,
                EventKind::ScrollDragStart
                    | EventKind::ScrollDragEnd
                    | EventKind::MomentumStart
                    | EventKind::MomentumEnd
                    | EventKind::ScrollEnd
            ) && let Some(scroll) = state.scroll_events.get_mut(&id)
                && scroll.pending
                && state.core.listens(id, event)
                && state.core.listens(id, EventKind::Scroll)
            {
                scroll.dispatch(
                    script,
                    &mut state.core,
                    &mut state.events,
                    id,
                    nsh_core::time::now(),
                );
            }
            // The core tracks input text for layout and to recognize stale
            // values (from JS and from Rust components alike).
            if let (EventKind::ChangeText, EventPayload::Text { text, count }) = (event, &payload) {
                state.core.input_changed(id, text, *count);
            }
            // The platform knows the caret in the input, the core where
            // the input is.
            if event == EventKind::CaretMove {
                state.core.locate_caret(id, &mut payload);
            }
            // The core knows the list rows the selection's ends are in,
            // the runtime the keys of its lists' items; rows of other
            // lists go by their index.
            if event == EventKind::SelectionChange {
                state.core.input_selected(id, &payload);
                state.core.locate_selection(id, &mut payload);
                state.core.name_selection_ends(&mut payload, |list, index| {
                    script.map_or(nsh_core::selection::ListItemKey::NotMine, |s| {
                        s.list_item_key(list, index)
                    })
                });
            }
            if event == EventKind::Paste {
                payload = payload.into_paste();
                state.core.limit_paste(id, &mut payload);
            }
            // A secondary click goes down as a press does: the overlays it
            // is outside of hear `onPressOutside`. When one of them closes
            // on it, it is done: a click that closes an open menu opens no
            // other one, as with the platforms' own menus.
            if let EventPayload::ContextMenu(menu) = &payload {
                let pressed = state.core.context_menu_presses_outside(id, menu);
                let dismiss = pressed
                    .iter()
                    .any(|&(overlay, _)| state.core.closes_on_press_outside(overlay));
                press_outside(script, &mut state.core, pressed);
                if dismiss {
                    return true;
                }
            }
            if state.core.blur_told(id, event) {
                return true;
            }
            // A built-in menu yields to the app's around it, to a JS
            // listener as to a Rust one.
            let (id, payload) = state.core.event_target(id, event, payload);
            // Key transitions bubble to the focused view's enabled
            // ancestors within its window, for Rust and JS listeners
            // alike, from this one platform event.
            if matches!(event, EventKind::KeyDown | EventKind::KeyUp) {
                dispatch_key(
                    script,
                    &mut state.core,
                    &mut state.key_path,
                    id,
                    event,
                    &payload,
                );
                return true;
            }
            // Events on a Rust component's parts are the component's.
            if deliver_component_event(
                script,
                &mut state.core,
                &mut state.events,
                id,
                event,
                &payload,
            ) {
                return true;
            }
            if let EventPayload::Touch(touch) = payload {
                if touch.phase == nsh_core::TouchPhase::Move {
                    match &mut state.touch_move {
                        Some((_, pending)) => pending.merge_move(*touch),
                        None => state.touch_move = Some((id, touch)),
                    }
                    return true;
                }
                // Moves before a start, end or cancel go first.
                state.dispatch_touch_move(script);
                if let Some(script) = script {
                    script.dispatch_event(id, event, &EventPayload::Touch(touch));
                }
                return true;
            }
            if matches!(
                event,
                EventKind::Message | EventKind::Binary | EventKind::Ready | EventKind::Error
            ) && state.core.is_detached_plugin_surface(id)
            {
                return true;
            }
            let Some(script) = script else { return true };
            let start = state.trace.then(Instant::now);
            script.dispatch_event(id, event, &payload);
            if let Some(start) = start {
                // The handler, its microtasks and the decode of what it
                // committed.
                log::info!(target: "nsh::perf", "event js: {}µs", start.elapsed().as_micros());
            }
        }
        Message::Scroll(id, offset, applied) => {
            let delta = state.core.set_scroll_offset(id, offset, applied);
            if let Some((throttle_ms, offset, content, viewport, zoom)) =
                state.core.scroll_listener(id)
            {
                let (x, y) = (offset.x.0, offset.y.0);
                let event = state.scroll_events.entry(id).or_insert(ScrollEvent {
                    x,
                    y,
                    dx: 0.0,
                    dy: 0.0,
                    content,
                    viewport,
                    zoom,
                    throttle: scroll_throttle(throttle_ms),
                    last: None,
                    pending: true,
                });
                (event.x, event.y, event.content, event.viewport, event.zoom) =
                    (x, y, content, viewport, zoom);
                event.dx += delta.x.0;
                event.dy += delta.y.0;
                event.throttle = scroll_throttle(throttle_ms);
                event.pending = true;
            }
        }
        Message::KeyScrolled(id, key_move) => state.core.key_scrolled(id, key_move),
        Message::Kept(nodes) => state.core.set_kept(&nodes),
        Message::ContentCulling(enabled) => {
            state.core.set_content_culling(enabled);
            if let Some(script) = script {
                script.set_lazy_rows(enabled);
            }
        }
        Message::InputScroll(id, offset, content, viewport) => {
            state.core.set_input_scroll(id, offset, content, viewport);
        }
        Message::InputComposing(id, shown) => state.core.input_composing(id, shown.as_deref()),
        Message::Zoom(id, scale) => state.core.set_zoom(id, scale),
        Message::ComponentSize(id, size) => state.core.set_component_size(id, size),
        Message::AnimationsFinished(mut finished) => {
            // The components' animations end in the core, JS's in JS.
            state.core.animations_finished(&mut finished);
            if let Some(script) = script {
                script.animations_finished(&finished);
            }
        }
        Message::Resize(size) => {
            note_resize_burst(state, nsh_core::time::now());
            state.core.set_viewport(size / ui_scale);
            state.resized = Some(size);
        }
        Message::Wake => {}
        Message::Environment(mut env) => {
            state.pinned.apply(&mut env);
            drawn_shaders(&mut env, state.shaders_unavailable);
            let env = state.window_state.report(*env, nsh_core::time::now());
            apply_environment(script, state, env);
        }
        // Only the startup drain bypasses the driver's refusal handling:
        // before the first mount there is no fill that could be refused.
        Message::ShaderPipelineRefused(..) | Message::ShaderFirstFrame(..) => {}
        Message::ShadersUnavailable => {
            state.shaders_unavailable = true;
            if state.environment.shaders {
                let env = Environment {
                    shaders: false,
                    ..state.environment
                };
                apply_environment(script, state, env);
            }
        }
        Message::Displays(displays) => {
            state.core.set_displays(displays.clone());
            if let Some(script) = script {
                script.set_displays(&displays);
            }
        }
        Message::RootSize(id, size, insets) => {
            note_resize_burst(state, nsh_core::time::now());
            state
                .core
                .set_root_size(id, size / ui_scale, insets.map(|i| *i / ui_scale));
            match state.roots_resized.iter_mut().find(|(i, _)| *i == id) {
                Some((_, latest)) => *latest = size,
                None => state.roots_resized.push((id, size)),
            }
        }
        Message::OverlayArea(area) => state.core.set_overlay_area(area),
        Message::RootOverlayArea(id, area) => state.core.set_root_overlay_area(id, area),
        Message::RootOverlayRoom(id, room) => state.core.set_root_overlay_room(id, room),
        Message::OverlayPlaced(id, origin, placement, size) => {
            state.core.set_overlay_placed(id, origin, placement, size)
        }
        Message::PressBeyondRoot(page) => {
            let pressed = state.core.presses_beyond_root(page);
            press_outside(script, &mut state.core, pressed);
        }
        Message::PressBeyondRootOf(root, page) => {
            let pressed = state.core.presses_beyond_root_of(root, page);
            press_outside(script, &mut state.core, pressed);
        }
        Message::PressOnNative(id, page) => {
            let pressed = state.core.presses_on_native(id, page);
            press_outside(script, &mut state.core, pressed);
        }
        Message::ScreenHeader(id, height) => state.core.set_screen_header(id, height),
        Message::HeroesReturned(id) => state.core.heroes_returned(id),
        Message::Frame(at) => {
            state.frame_requested = false;
            state.frame_turn = true;
            state.frames_seen = true;
            state.core.run_frame(at);
            if let Some(script) = script {
                script.run_frame(at);
            }
        }
        Message::States(id, states) => state.core.set_states(id, states),
        Message::ReleaseStates(id, states, hold) => {
            state.core.release_states_after(id, states, hold);
        }
        Message::Modality(modality) => {
            state.core.set_input_modality(modality);
            if let Some(script) = script {
                script.set_input_modality(modality);
            }
        }
        Message::FontsChanged => state.core.fonts_changed(),
        Message::Remount => state.core.remount(),
        Message::Fetch(who, hop, event) => match (who, state.net.event(who, hop, *event)) {
            (_, None) => {}
            (Requester::Js(id), Some(event)) => {
                if let Some(script) = script {
                    match event {
                        Ok(event) => script.fetch_event(id, event),
                        Err(refused) => script.fetch_refused(id, &refused.message, &refused.url),
                    }
                }
            }
            (Requester::Task(id), Some(Ok(event))) => {
                if !state.core.fetch_event(id, event) {
                    state.net.cancel(who);
                }
            }
            // A redirect the app may not follow: its hop is cancelled
            // already (`Net::event`).
            (Requester::Task(id), Some(Err(refused))) => {
                state.core.fetch_refused(id, refused.message, refused.url)
            }
        },
        Message::AssetRead(read) => {
            state
                .net
                .asset_read(read.who, read.hop, read.request, read.read)
        }
        Message::Hot(update) => state.hot.push(*update),
        Message::Chunk(chunk) => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(chunks) = &mut state.chunks {
                chunks.finished(match &*chunk {
                    Ok(chunk) => &chunk.id,
                    Err((id, _)) => id,
                });
            }
            if let Some(script) = script {
                script.chunk(*chunk);
            }
        }
        Message::Perf(monitor) => {
            state.core.set_perf_monitor(monitor.is_some());
            if let Some(script) = script {
                script.set_fps_enabled(monitor.is_some());
            }
            // A reading a second after the monitor starts; none without it.
            state.perf_stats_at = monitor
                .as_ref()
                .map(|_| Instant::now() + PERF_STATS_INTERVAL);
            state.perf_memory_at = None;
            if monitor.is_none() {
                state.core.set_perf_stats(None);
                if let Some(script) = script {
                    script.set_perf_stats(None);
                }
            }
            state.perf = monitor;
            state.perf_commit = perf::CommitTiming::default();
            state.perf_work = state.core.work_counts();
        }
        Message::Tokens(tokens) => {
            state.core.set_host_tokens(tokens.map(|t| *t));
            if let Some(script) = script {
                script.set_theme_tokens(state.core.theme_tokens());
            }
        }
        Message::HostFont(data) => {
            if let Err(err) = state.core.register_font(&data) {
                log::error!("font failed: {err}");
            }
        }
        // The components' listeners hear it, then JS's.
        Message::HostEvent(name, data) | Message::CallerEvent(name, data) => {
            state.core.host_event(&name, &data);
            if let Some(script) = script {
                script.host_event(&name, data);
            }
        }
        Message::SpaceJson(data) => {
            if let Some(script) = script {
                script.deliver_space_message(&data);
            }
        }
        Message::SpaceBinary(bytes) => {
            if let Some(script) = script {
                script.deliver_space_binary(&bytes);
            }
        }
        Message::HostReply(id, result) => {
            if let Some(script) = script {
                script.host_reply(id, result);
            }
        }
        Message::CoreHostReply(id, result) => state.core.answer_host(
            id,
            result.map_err(nsh_core::host_channel::HostError::Failed),
        ),
        Message::UrlHandled { id, url, handled } => {
            if handled {
                state.core.answer_open_url(id, true);
            } else {
                state.core.open_url_on_platform(id, url);
            }
        }
        Message::WorkCounts(done) => done(state.core.work_counts()),
        // The driver handles it ([`Driver::handle`]), and keeps the ones
        // sent before it started for after the first frame.
        Message::Advance(..) | Message::Flush(..) | Message::HoldClock(..) => {
            unreachable!("the driver moves the clock")
        }
        #[cfg(not(target_arch = "wasm32"))]
        Message::TrialHealthy(trial) => trial.healthy(),
        #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
        Message::ExtensionInstall(..)
        | Message::ExtensionInstallDone(..)
        | Message::ExtensionActivated(..)
        | Message::ExtensionRestored(..)
        | Message::ExtensionAssetsChanged
        | Message::ExtensionUninstall(..)
        | Message::ExtensionUninstallDone(..)
        | Message::ExtensionTrialHealthy(..) => {
            unreachable!("handled by Driver::handle")
        }
        Message::Shutdown => return false,
    }
    true
}

/// What a turn spent binding overscan cells.
struct PacedBinds {
    cells: usize,
    ops: usize,
    time: std::time::Duration,
    max_ops: usize,
    max_time: std::time::Duration,
}

impl PacedBinds {
    fn for_turn(startup: bool) -> Self {
        Self {
            cells: 0,
            ops: 0,
            time: std::time::Duration::ZERO,
            max_ops: if startup {
                STARTUP_PACED_BIND_OPS
            } else {
                PACED_BIND_OPS
            },
            max_time: if startup {
                STARTUP_PACED_BIND_TIME
            } else {
                PACED_BIND_TIME
            },
        }
    }

    /// Whether the turn may bind another: at least one, then within the
    /// budget.
    fn left(&self) -> bool {
        self.cells == 0 || (self.ops < self.max_ops && self.time < self.max_time)
    }
}

/// The trace line of a commit's phases (`nsh::perf`): one entry per
/// phase, in the order the commit runs them.
fn trace_phases(phases: &nsh_core::CommitPhases) -> String {
    let mut line = String::from("phases:");
    for (i, (name, time)) in phases.named().into_iter().enumerate() {
        let sep = if i == 0 { " " } else { ", " };
        line.push_str(&format!("{sep}{name} {}µs", time.as_micros()));
    }
    line
}

/// The trace line of a commit's work (`nsh::perf`): what missed and what
/// hit the core's caches.
fn trace_work(work: &nsh_core::WorkCounts) -> String {
    format!(
        "work: layouts {} computed / {} cached, texts {} measured / {} cached, \
         class styles {} resolved / {} cached, {} list cells bound",
        work.layouts,
        work.layout_cache_hits,
        work.text_measures,
        work.text_cache_hits,
        work.style_cache_misses,
        work.style_cache_hits,
        work.list_binds,
    )
}

/// Appends a commit's items to the frame's. Every content size the frame
/// sets for a scroll view takes the view's latest one, back to the view's
/// last scroll (a scroll keeps the size it scrolled against): a row relaid
/// over several commits must not send the platform a transient size, which
/// clamps the offset before the content grows back (a list jumping when a
/// row expands). Items keep their order; only sizes change.
fn extend_frame(frame: &mut Vec<nsh_core::MountItem>, items: Vec<nsh_core::MountItem>) {
    use nsh_core::MountItem;
    let start = frame.len();
    frame.extend(items);
    // Every earlier extension left each view's sizes between its scrolls
    // equal, so only a new size can change any.
    if !frame[start..]
        .iter()
        .any(|m| matches!(m, MountItem::ScrollContent { .. }))
    {
        return;
    }
    // One pass from the end: each view's latest size since the scroll
    // reached last, if any.
    let mut latest = FxHashMap::default();
    for item in frame.iter_mut().rev() {
        match item {
            MountItem::ScrollContent { id, size } => *size = *latest.entry(*id).or_insert(*size),
            MountItem::ScrollBy { id, .. } => {
                latest.remove(id);
            }
            _ => {}
        }
    }
}

/// Of the items of a frame merged from several commits that set one part
/// of a view whole (its frame, style, text, ...), keeps the last: the
/// platform would apply each in one pass, and a list's rounds (binds, then
/// the paced ones) relay and restyle the same cells. Frames apart from
/// each other by a layout animation are all kept: the platform animates
/// each with the one before it (a list's rows set where they showed, then
/// slide: `nsh_core`'s `list_motion.rs`). A view focused in between keeps
/// what was last set before its focus too: a platform may refuse a focus to
/// a view without an area, or one that takes no focus yet, and nothing asks
/// again once the later item places it. Once per turn, with `last` the
/// reused buffer.
fn keep_last_sets(
    frame: &mut Vec<nsh_core::MountItem>,
    last: &mut FxHashMap<(u8, NodeId, u32), usize>,
) {
    use nsh_core::{Command, MountItem};
    last.clear();
    let mut before_focus = Vec::new();
    let mut repeated = false;
    let mut run = 0;
    for (k, item) in frame.iter().enumerate() {
        run += matches!(item, MountItem::LayoutAnimation(_)) as u32;
        if let Some(key) = sets_whole(item, run) {
            repeated |= last.insert(key, k).is_some();
        } else if let MountItem::Command {
            id,
            command: Command::Focus | Command::FocusInPlace,
        } = *item
        {
            // Its frame, style and events: what a focus depends on.
            let sets = [(0, id, run), (2, id, 0), (4, id, 0)];
            before_focus.extend(sets.iter().filter_map(|key| last.remove(key)));
        }
    }
    if !repeated {
        return;
    }
    let (mut k, mut run) = (0, 0);
    frame.retain(|item| {
        k += 1;
        run += matches!(item, MountItem::LayoutAnimation(_)) as u32;
        sets_whole(item, run)
            .is_none_or(|key| last.get(&key) == Some(&(k - 1)) || before_focus.contains(&(k - 1)))
    });
}

/// The part of a view an item sets whole, and the view: of two such items
/// the later is all the view ends up with. Frames also by the `run` of
/// layout animation they are in.
fn sets_whole(item: &nsh_core::MountItem, run: u32) -> Option<(u8, nsh_core::NodeId, u32)> {
    use nsh_core::MountItem;
    Some(match *item {
        MountItem::Frame { id, .. } => (0, id, run),
        MountItem::Overflow { id, .. } => (1, id, 0),
        MountItem::ViewStyle { id, .. } => (2, id, 0),
        MountItem::Text { id, .. } => (3, id, 0),
        MountItem::Events { id, .. } => (4, id, 0),
        MountItem::Image { id, .. } => (5, id, 0),
        _ => return None,
    })
}

/// The most ops an emptied op buffer keeps room for.
const RETAINED_OPS: usize = 16 * 1024;

/// Whether `op` may leave JS node objects that only the cycle collector
/// frees: a node made (perhaps never inserted; a template's instance makes
/// several) or detached. `Insert` moves a node that stays reachable, a
/// `Placeholder` follows its own `Create`, and the rest change what live
/// nodes show.
fn changes_nodes(op: &Op) -> bool {
    matches!(
        op,
        Op::Create { .. } | Op::CreateText { .. } | Op::CreateTemplate { .. } | Op::Remove { .. }
    )
}

/// Gives back what a large commit (a screen made at once, a long list
/// bound) grew the emptied op buffer to: it and the runtime's take turns
/// ([`Script::take_ops`] swaps them), and each would otherwise hold the
/// largest commit's capacity for the life of the app.
fn release_spare_ops(ops: &mut Vec<Op>) {
    debug_assert!(ops.is_empty());
    if ops.capacity() > RETAINED_OPS {
        ops.shrink_to(RETAINED_OPS);
    }
}

/// What `app` may reach: a JS app its policy's grant, a Rust app what its
/// root declares (`nsh.json` `capabilities`); either without a declaration
/// what an app without one reaches.
fn app_access(app: &App) -> Access {
    match app {
        App::Js(bundle) => bundle.policy.access(),
        App::Rust(root) => Policy {
            declared: root.capabilities_ref().cloned(),
            ..Policy::default()
        }
        .access(),
    }
}

/// The roots local media files are read under, as `fs/promises` reads
/// files (where the platform has a file system for apps: the native OSes).
fn media_files_with(
    config: &EngineConfig,
    access: &Access,
    bundle_paths: Option<&nsh_core::access::TrustedPaths>,
) -> nsh_core::access::MediaFiles {
    match &config.app {
        App::Js(bundle) => {
            let owned;
            let paths = match bundle_paths {
                Some(paths) => paths,
                None => {
                    owned = bundle_system_paths(config, bundle);
                    &owned
                }
            };
            nsh_core::access::MediaFiles::new(
                access,
                data_dir(config).as_deref(),
                paths,
                nsh_core::access::native_files(config.environment.os),
            )
        }
        App::Rust(root) if root.capabilities_ref().is_some() => nsh_core::access::MediaFiles::new(
            access,
            data_dir(config).as_deref(),
            &{
                let mut paths = system_paths(nsh_core::access::TrustedPaths::default(), false);
                paths.cache_dir = app_cache_dir(config);
                paths
            },
            nsh_core::access::native_files(config.environment.os),
        ),
        App::Rust(_) => nsh_core::access::MediaFiles::default(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_launch_belongs_only_to_the_standalone_engine() {
        use nsh_core::element::desktop::launch;

        let args = vec!["--trace".to_owned(), "a b".to_owned(), String::new()];
        let _host = super::dev_launch(args.clone().into_iter());
        let standalone = super::desktop_context(true);
        let embedded = super::desktop_context(false);
        let _app = standalone.enter();
        assert_eq!(launch().args, args);
        assert_eq!(
            launch().cwd,
            std::env::current_dir().unwrap().to_string_lossy()
        );
        {
            let _view = embedded.enter();
            assert_eq!(launch(), Default::default());
        }
        assert_eq!(launch().args, args);
    }

    #[test]
    fn platform_class_variants_match_only_their_own_os() {
        use nsh_core::tailwind::Platform;

        use super::{Environment, Os};
        // iOS covers Mac Catalyst (it runs as `Os::Ios`).
        for (os, expected) in [
            (Os::Ios, Platform::Ios),
            (Os::Android, Platform::Android),
            (Os::Web, Platform::Web),
            (Os::MacOs, Platform::Other),
            (Os::Windows, Platform::Other),
            (Os::Linux, Platform::Other),
        ] {
            let env = Environment {
                os,
                ..Environment::default()
            };
            assert_eq!(super::class_environment(&env).platform, expected, "{os:?}");
        }
    }

    #[cfg(feature = "js-core")]
    #[test]
    fn an_apps_directory_is_its_own_or_the_one_named_by_its_id() {
        let app = || super::Bundle::source(String::new()).with_app_id(Some("com.a"));
        let mut config = super::EngineConfig::new(app());
        assert_eq!(super::data_dir(&config), None);
        config.support_dir = Some("/data".into());
        assert_eq!(
            super::data_dir(&config),
            Some(std::path::Path::new("/data").join("com.a"))
        );
        // `"dataDir"`: storage, `${dataDir}` and its files all live there,
        // whatever the app's id.
        config.data_dir = Some("/home/a/.myapp".into());
        assert_eq!(super::data_dir(&config), Some("/home/a/.myapp".into()));
        config.app = app().with_app_id(Some("com.b")).into();
        assert_eq!(super::data_dir(&config), Some("/home/a/.myapp".into()));
        config.data_dir = None;
        assert_eq!(
            super::data_dir(&config),
            Some(std::path::Path::new("/data").join("com.b"))
        );
        config.support_dir = None;
        assert_eq!(super::data_dir(&config), None);
    }

    #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
    #[test]
    fn android_apps_get_separate_directories_under_the_hosts_roots() {
        use std::path::Path;

        use nsh_core::element::AppDirs;

        let files = Path::new("host/files");
        let cache = Path::new("host/cache");
        // The old Android host supplied these shared paths in the context.
        let mut host_dirs = AppDirs::default();
        host_dirs.data_dir = Some(files.to_owned());
        host_dirs.cache_dir = Some(cache.to_owned());
        let host_context = super::EngineContext::default().with(host_dirs);

        for id in ["com.example.orders", "com.example.notes"] {
            let mut config = super::EngineConfig::new(
                super::Bundle::source(String::new()).with_app_id(Some(id)),
            );
            config.support_dir = Some(files.join("nsh"));
            config.cache = super::CacheOptions::at(super::CacheLocation::Dir(cache.join("nsh")));
            config.context = host_context.clone();
            let context = super::app_context(&config);
            let _entered = context.enter();

            assert_eq!(nsh_core::data_dir(), Some(files.join("nsh").join(id)));
            assert_eq!(nsh_core::cache_dir(), Some(cache.join("nsh").join(id)));
        }
    }

    #[test]
    fn an_emptied_op_buffer_gives_back_what_a_large_commit_grew() {
        let mut ops: Vec<super::Op> = Vec::with_capacity(super::RETAINED_OPS * 8);
        super::release_spare_ops(&mut ops);
        assert!(ops.capacity() <= super::RETAINED_OPS);
        // A buffer of ordinary commits keeps its room.
        let mut ops: Vec<super::Op> = Vec::with_capacity(1024);
        super::release_spare_ops(&mut ops);
        assert_eq!(ops.capacity(), 1024);
    }

    #[test]
    fn moves_settle_and_changes_of_mode_do_not() {
        use nsh_core::{
            desktop::{DisplayId, WindowMode, WindowPlacement, WindowState},
            geometry::{Bounds, point, px, size},
        };
        let rect = |x: f32| Bounds::new(point(px(x), px(0.0)), size(px(800.0), px(600.0)));
        let a = WindowState::new(
            rect(0.0),
            WindowPlacement::new(WindowMode::Normal, rect(0.0)),
        );
        let mut moved = a;
        moved.bounds = rect(10.0);
        moved.placement = WindowPlacement::new(WindowMode::Normal, rect(10.0));
        assert!(super::moved_only(&a, &moved));
        let mut maximized = a;
        maximized.mode = WindowMode::Maximized;
        maximized.placement = WindowPlacement::new(WindowMode::Maximized, rect(0.0));
        assert!(!super::moved_only(&a, &maximized));
        let mut minimized = a;
        minimized.minimized = true;
        assert!(!super::moved_only(&a, &minimized));
        let mut hidden = a;
        hidden.visible = false;
        assert!(!super::moved_only(&a, &hidden));
        let mut elsewhere = a;
        elsewhere.display = Some(DisplayId(2));
        assert!(!super::moved_only(&a, &elsewhere));
    }

    #[test]
    fn window_state_settle_does_not_revert_newer_environment_window() {
        use std::time::Duration;

        use nsh_core::{
            desktop::{DisplayId, WindowMode, WindowPlacement, WindowState},
            geometry::{Bounds, Edges, Point},
        };

        let mut report = super::WindowStateReport::default();
        let t0 = super::Instant::now();
        let make_state = |w: f32, h: f32| {
            let bounds = Bounds::new(
                Point::new(Points(0.0), Points(0.0)),
                Size::new(Points(w), Points(h)),
            );
            let mut st = WindowState::new(bounds, WindowPlacement::new(WindowMode::Normal, bounds));
            st.mode = WindowMode::Normal;
            st.minimized = false;
            st.visible = true;
            st.focused = true;
            st.content_bounds = bounds;
            st.display = Some(DisplayId(1));
            st.scale_factor = 1.0;
            st
        };

        let env0 = super::Environment {
            window: Size::new(Points(1200.0), Points(800.0)),
            window_state: Some(make_state(1200.0, 800.0)),
            ..Default::default()
        };
        let applied0 = report.report(env0, t0);
        assert_eq!(applied0.window_state, env0.window_state);
        assert!(report.settles.is_none());

        let env1 = super::Environment {
            window: Size::new(Points(1000.0), Points(700.0)),
            window_state: Some(make_state(1000.0, 700.0)),
            ..env0
        };
        let t1 = t0 + Duration::from_millis(10);
        let applied1 = report.report(env1, t1);
        assert!(report.settles.is_some());
        assert_eq!(applied1.window, Size::new(Points(1000.0), Points(700.0)));
        assert_eq!(applied1.window_state, env0.window_state);

        let mut current = applied1;
        current.window = Size::new(Points(820.0), Points(560.0));
        current.lifecycle = super::Lifecycle::Inactive;
        current.title_bar = Edges {
            top: Points(36.0),
            left: Points(0.0),
            right: Points(120.0),
            bottom: Points(0.0),
        };

        // Before WINDOW_SETTLE elapses, nothing settles yet.
        assert!(
            report
                .settle(current, t0 + Duration::from_millis(50))
                .is_none()
        );
        assert!(report.settles.is_some());

        // Once WINDOW_SETTLE elapses, window_state updates onto current without
        // reverting newer fields on current.
        let settled = report
            .settle(current, t1 + super::WINDOW_SETTLE)
            .expect("pending window state settles once deadline elapses");
        assert_eq!(settled.window, Size::new(Points(820.0), Points(560.0)));
        assert_eq!(settled.lifecycle, super::Lifecycle::Inactive);
        assert_eq!(settled.title_bar, current.title_bar);
        assert_eq!(settled.window_state, env1.window_state);
        assert_eq!(report.shown, env1.window_state);
        assert!(report.settles.is_none());
    }

    #[test]
    fn pinned_values_hold_whatever_the_platform_reports() {
        let pins = super::EnvironmentPins {
            locale: nsh_core::platform::Locale::parse("de-DE"),
            reduce_motion: Some(true),
            ..Default::default()
        };
        let mut reported = super::Environment {
            locale: nsh_core::platform::Locale::parse("en-US").unwrap(),
            font_scale: 1.5,
            ..Default::default()
        };
        pins.apply(&mut reported);
        assert_eq!(reported.locale.as_str(), "de-DE");
        assert!(reported.reduce_motion);
        // What is not pinned stays the platform's.
        assert_eq!(reported.font_scale, 1.5);
        assert_eq!(reported.safe_area, Default::default());
        // A pinned text size holds whatever the system's setting is.
        let scaled = super::EnvironmentPins {
            font_scale: Some(1.0),
            ..Default::default()
        };
        scaled.apply(&mut reported);
        assert_eq!(reported.font_scale, 1.0);
    }

    #[test]
    fn bundle_default_has_no_application_selected_path_anchors() {
        let bundle = super::Bundle::default();
        assert!(bundle.system_paths.plugin_dir.is_none());
        assert!(bundle.system_paths.home_dir.is_none());
        assert!(matches!(bundle.code, super::BundleCode::Source(ref code) if code.is_empty()));
    }

    #[test]
    fn bundle_trusted_paths_reject_relative_and_missing_directories() {
        let mut paths = nsh_core::access::TrustedPaths::default();
        paths.plugin_dir = Some(std::path::PathBuf::from("relative-app"));
        paths.home_dir = Some(std::path::PathBuf::from("relative-home"));
        let bundle = super::Bundle::default().with_system_paths(paths);
        assert!(bundle.system_paths.plugin_dir.is_none());
        assert!(bundle.system_paths.home_dir.is_none());
        assert!(
            super::trusted_directory(Some(std::path::PathBuf::from(
                "/nsh-nonexistent-anchor-never-created"
            )))
            .is_none()
        );
    }

    #[test]
    fn local_bundle_anchors_its_canonical_parent_without_metadata_authority() {
        let root = std::env::var_os("TMPDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                // Windows names the home `USERPROFILE`.
                std::path::PathBuf::from(
                    std::env::var_os("HOME")
                        .or_else(|| std::env::var_os("USERPROFILE"))
                        .expect("HOME or USERPROFILE"),
                )
                .join(".cache/nsh-benchs-test-tmp")
            });
        assert!(root.is_absolute() && !root.starts_with("/tmp"));
        let directory = root.join(format!("nsh-bundle-anchors-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("bundle.js");
        std::fs::write(&path, "export default null;").unwrap();
        let bundle = super::Bundle::read(&path).unwrap();
        assert_eq!(
            bundle.system_paths.plugin_dir,
            Some(nsh_core::access::canonicalize(&directory).unwrap())
        );
        assert!(bundle.system_paths.home_dir.is_none());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rust_environment_preserves_native_title_bar_insets() {
        use super::{Edges, Points};
        let title_bar = Edges {
            top: Points(42.0),
            left: Points(78.0),
            right: Points(138.0),
            bottom: Points(0.0),
        };
        let environment = super::Environment {
            title_bar,
            ..Default::default()
        };
        assert_eq!(
            super::ui_environment(
                &environment,
                nsh_core::Size::new(Points(840.0), Points(630.0))
            )
            .title_bar,
            title_bar
        );
    }

    use nsh_core::{MountItem, Points, Size};

    #[test]
    fn local_readiness_observes_pending_input_due_timers_and_idle_without_running_them() {
        use nsh_core::{ApproxTextEngine, EventKind, EventPayload, prelude::*};

        use super::{EngineConfig, LocalEngine, MountSink, Root};

        #[component]
        fn Readiness() -> impl IntoElement {
            let value = signal(0);
            view()
                .on_press(move |_: &()| {
                    value.set(1);
                    set_timeout(std::time::Duration::from_secs(1), move || value.set(2));
                })
                .child(text(move || format!("Readiness {}", value.get())))
        }
        struct Sink(crossbeam_channel::Sender<nsh_core::MountBatch>);
        impl MountSink for Sink {
            fn submit(&self, batch: nsh_core::MountBatch) {
                self.0.send(batch).unwrap();
            }
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut engine = LocalEngine::start(
            EngineConfig::new(Root::of::<Readiness>()),
            ApproxTextEngine,
            Sink(tx),
        )
        .unwrap();
        engine.pump();
        let first = rx.try_recv().unwrap();
        let text = |batch: &nsh_core::MountBatch| {
            batch
                .items
                .iter()
                .filter_map(|item| match item {
                    MountItem::Text { text, .. } => Some(text.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(text(&first), ["Readiness 0"]);
        assert!(!engine.needs_pump());
        let button = first
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .unwrap();
        engine
            .control()
            .dispatch_event(button, EventKind::Press, EventPayload::None);
        assert!(engine.needs_pump());
        assert!(engine.needs_pump());
        assert!(
            rx.try_recv().is_err(),
            "probing does not handle the queued press"
        );
        let due = engine.pump().expect("the pressed component has a timer");
        assert_eq!(text(&rx.try_recv().unwrap()), ["Readiness 1"]);
        assert!(
            !engine.needs_pump(),
            "a future timer does not need an idle pump"
        );
        std::thread::sleep(due.saturating_duration_since(nsh_core::time::Instant::now()));
        assert!(engine.needs_pump());
        assert!(engine.needs_pump());
        assert!(rx.try_recv().is_err(), "probing does not run the due timer");
        engine.pump();
        assert_eq!(text(&rx.try_recv().unwrap()), ["Readiness 2"]);
        assert!(!engine.needs_pump());
    }

    #[cfg(feature = "js")]
    #[test]
    fn queued_component_events_deliver_all_listeners_and_preserve_their_emits() {
        use std::cell::Cell;

        use nsh_core::{ApproxTextEngine, EventKind, EventPayload, prelude::*};

        use super::{Bundle, EngineConfig, LocalEngine, MountSink};

        thread_local! {
            static LATER: Cell<u32> = const { Cell::new(0) };
        }
        #[derive(Event)]
        enum Pressed {
            Press,
        }
        #[component]
        fn Forward(cx: Scope<Pressed>) -> impl IntoElement {
            view()
                .test_id("forward")
                .on_press(move |_: &()| cx.emit(Pressed::Press))
                .on_press(|_: &()| LATER.with(|later| later.set(later.get() + 1)))
        }
        #[component]
        fn Business(cx: Scope<Pressed>) -> impl IntoElement {
            view()
                .test_id("business")
                .on_press(move |_: &()| cx.emit(Pressed::Press))
                .on_press(|_: &()| LATER.with(|later| later.set(later.get() + 1)))
        }
        struct Sink(crossbeam_channel::Sender<nsh_core::MountBatch>);
        impl MountSink for Sink {
            fn submit(&self, batch: nsh_core::MountBatch) {
                self.0.send(batch).unwrap();
            }
        }
        let mut registry = Registry::ui_set("test/queued");
        registry.register::<Forward>().register::<Business>();
        let sets = vec![nsh_base::registry(), registry];
        let descriptions = sets.iter().map(Into::into).collect::<Vec<_>>();
        let source = nsh_bundler::compile_module(
            "queued.tsx",
            r#"import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { Forward, Business } from "test/queued";
const rendered = signal("");
let sequence = 0;
const report = value => rendered.set(`${++sequence}:${value}`);
mount(() => <View>
  <Button testID="button" onPress={() => report("button")} />
  <Forward onPress={() => report("forward")} />
  <Business onPress={() => report("business")} />
  <Text>{rendered()}</Text>
</View>);"#,
            &descriptions,
        )
        .unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut engine = LocalEngine::start(
            EngineConfig {
                ui_sets: sets,
                ..EngineConfig::new(Bundle::source(source))
            },
            ApproxTextEngine,
            Sink(tx),
        )
        .unwrap();
        let first = rx.try_recv().unwrap();
        let node = |name| {
            first
                .items
                .iter()
                .find_map(|item| match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some(name) =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}: {:?}", first.items))
        };
        let (button, forward, business) = (node("button"), node("forward"), node("business"));
        let rendered = || {
            rx.try_iter()
                .flat_map(|batch| batch.items)
                .filter_map(|item| match item {
                    MountItem::Text { text, .. } => Some(text.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let control = engine.control();
        for phase in [EventKind::PressDown, EventKind::PressUp] {
            control.dispatch_event(button, phase, EventPayload::None);
        }
        engine.pump();
        assert!(rendered().is_empty());

        control.dispatch_event(button, EventKind::Press, EventPayload::None);
        engine.pump();
        assert_eq!(rendered(), ["1:button"]);

        control.dispatch_event(button, EventKind::Press, EventPayload::None);
        control.dispatch_event(forward, EventKind::Press, EventPayload::None);
        assert_eq!(LATER.with(Cell::get), 0, "callbacks wait for the pump");
        engine.pump();
        assert_eq!(rendered(), ["3:forward"]);
        assert_eq!(LATER.with(Cell::get), 1);

        control.dispatch_event(business, EventKind::Press, EventPayload::None);
        engine.pump();
        assert_eq!(rendered(), ["4:business"], "Rust callback emits reach JS");
        assert_eq!(LATER.with(Cell::get), 2);

        control.dispatch_event(forward, EventKind::Press, EventPayload::None);
        engine.pump();
        assert_eq!(rendered(), ["5:forward"]);
        assert_eq!(LATER.with(Cell::get), 3, "every Rust listener runs once");
    }

    #[cfg(feature = "js")]
    #[test]
    fn queued_component_and_js_inputs_keep_fifo_before_timers_in_one_frame() {
        use nsh_core::{ApproxTextEngine, EventKind, EventPayload};

        use super::{Bundle, EngineConfig, LocalEngine, MountSink};

        struct Sink(crossbeam_channel::Sender<nsh_core::MountBatch>);
        impl MountSink for Sink {
            fn submit(&self, batch: nsh_core::MountBatch) {
                self.0.send(batch).unwrap();
            }
        }
        let registry = nsh_base::registry();
        let source = nsh_bundler::compile_module(
            "queued-input.tsx",
            r#"import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
const output = signal("");
const record = value => output.set(output() ? `${output()},${value}` : value);
mount(() => <View>
  <Button testID="button" onPress={() => record("button")} />
  <View testID="shortcut" onPress={() => record("shortcut")} />
  <View testID="arm" onPress={() => {
    output.set("");
    setTimeout(() => record("timer"), 0);
  }} />
  <Text>{output()}</Text>
</View>);"#,
            &[(&registry).into()],
        )
        .unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut engine = LocalEngine::start(
            EngineConfig {
                ui_sets: vec![registry],
                ..EngineConfig::new(Bundle::source(source))
            },
            ApproxTextEngine,
            Sink(tx),
        )
        .unwrap();
        let first = rx.try_recv().unwrap();
        let node = |name| {
            first
                .items
                .iter()
                .find_map(|item| match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some(name) =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        let (button, shortcut, arm) = (node("button"), node("shortcut"), node("arm"));
        let control = engine.control();
        let press = |node| control.dispatch_event(node, EventKind::Press, EventPayload::None);
        let frame = || {
            let frames = rx.try_iter().collect::<Vec<_>>();
            assert_eq!(frames.len(), 1, "one pump produces one completed frame");
            frames
                .into_iter()
                .flat_map(|batch| batch.items)
                .filter_map(|item| match item {
                    MountItem::Text { text, .. } => Some(text.text.clone()),
                    _ => None,
                })
                .next_back()
                .unwrap()
        };
        press(button);
        press(shortcut);
        engine.pump();
        assert_eq!(frame(), "button,shortcut");

        press(arm);
        press(shortcut);
        press(button);
        engine.pump();
        assert_eq!(frame(), "shortcut,button,timer");

        press(arm);
        press(button);
        engine.pump();
        assert_eq!(
            frame(),
            "button,timer",
            "the final input precedes due timers too"
        );
    }

    #[test]
    fn a_frame_sends_a_scroll_views_last_content_size() {
        let content = |height| MountItem::ScrollContent {
            id: 2,
            size: Size::new(Points(390.0), height),
        };
        let heights = |frame: &[MountItem]| -> Vec<f32> {
            frame
                .iter()
                .filter_map(|m| match m {
                    MountItem::ScrollContent { size, .. } => Some(size.height.0),
                    _ => None,
                })
                .collect()
        };
        let mut frame = vec![content(Points(313.0))];
        super::extend_frame(&mut frame, vec![content(Points(544.0))]);
        assert_eq!(heights(&frame), [544.0, 544.0]);
        // A scroll in between keeps the size it scrolled against.
        let mut frame = vec![
            content(Points(313.0)),
            MountItem::ScrollBy {
                id: 2,
                dx: Points(0.0),
                dy: Points(10.0),
            },
        ];
        super::extend_frame(&mut frame, vec![content(Points(544.0))]);
        assert_eq!(heights(&frame), [313.0, 544.0]);
    }

    #[test]
    fn a_frame_sends_each_scroll_views_latest_content_size_between_scrolls() {
        let content = |id, height| MountItem::ScrollContent {
            id,
            size: Size::new(Points(390.0), Points(height)),
        };
        let scroll = |id| MountItem::ScrollBy {
            id,
            dx: Points(0.0),
            dy: Points(10.0),
        };
        // Each item as (scroll?, view, height), in order.
        let items = |frame: &[MountItem]| -> Vec<(bool, nsh_core::NodeId, f32)> {
            frame
                .iter()
                .filter_map(|m| match m {
                    MountItem::ScrollContent { id, size } => Some((false, *id, size.height.0)),
                    MountItem::ScrollBy { id, .. } => Some((true, *id, 0.0)),
                    _ => None,
                })
                .collect()
        };
        // A row of view 2 shrinks and grows back over three commits, with
        // view 3 relaid in between: no transient size of either is sent.
        let mut frame = vec![content(2, 900.0), content(3, 100.0)];
        super::extend_frame(&mut frame, vec![content(2, 300.0), content(3, 200.0)]);
        super::extend_frame(&mut frame, vec![content(2, 900.0)]);
        assert_eq!(
            items(&frame),
            [
                (false, 2, 900.0),
                (false, 3, 200.0),
                (false, 2, 900.0),
                (false, 3, 200.0),
                (false, 2, 900.0),
            ]
        );
        // View 2 scrolls: its sizes before keep what it scrolled against,
        // while view 3's sizes still all take its latest.
        super::extend_frame(
            &mut frame,
            vec![scroll(2), content(2, 500.0), content(3, 250.0)],
        );
        super::extend_frame(&mut frame, vec![content(2, 700.0)]);
        assert_eq!(
            items(&frame),
            [
                (false, 2, 900.0),
                (false, 3, 250.0),
                (false, 2, 900.0),
                (false, 3, 250.0),
                (false, 2, 900.0),
                (true, 2, 0.0),
                (false, 2, 700.0),
                (false, 3, 250.0),
                (false, 2, 700.0),
            ]
        );
        // A commit without content sizes changes none.
        super::extend_frame(&mut frame, vec![scroll(3)]);
        assert_eq!(items(&frame).len(), 10);
        assert_eq!(items(&frame)[1], (false, 3, 250.0));
    }

    #[test]
    fn a_frame_sends_a_views_last_frame_once() {
        use nsh_core::{Bounds, Point};
        let at = |id, y| MountItem::Frame {
            id,
            frame: Bounds::new(
                Point::new(Points(0.0), Points(y)),
                Size::new(Points(10.0), Points(10.0)),
            ),
        };
        let mut frame = vec![
            MountItem::Create {
                id: 4,
                kind: nsh_core::ViewKind::View,
            },
            at(4, 0.0),
            at(6, 0.0),
        ];
        super::extend_frame(&mut frame, vec![at(4, 50.0)]);
        super::keep_last_sets(&mut frame, &mut Default::default());
        assert!(matches!(frame[0], MountItem::Create { id: 4, .. }));
        let frames: Vec<_> = frame
            .iter()
            .filter_map(|m| match m {
                MountItem::Frame { id, frame } => Some((*id, frame.origin.y.0)),
                _ => None,
            })
            .collect();
        assert_eq!(frames, [(6, 0.0), (4, 50.0)]);

        // A view set where it showed, then animated to its new frame,
        // keeps both: each applies with the layout animation before it.
        let animation = |update| {
            MountItem::LayoutAnimation(nsh_core::LayoutAnimation {
                update,
                ..Default::default()
            })
        };
        let eased = nsh_core::LayoutAnimation::EASE_IN_EASE_OUT.update;
        let mut frame = vec![animation(None), at(4, 50.0), animation(eased), at(4, 0.0)];
        super::extend_frame(&mut frame, vec![at(4, 20.0)]);
        super::keep_last_sets(&mut frame, &mut Default::default());
        let frames: Vec<_> = frame
            .iter()
            .filter_map(|m| match m {
                MountItem::Frame { frame, .. } => Some(frame.origin.y.0),
                _ => None,
            })
            .collect();
        assert_eq!(frames, [50.0, 20.0]);
    }

    #[test]
    fn a_focused_view_keeps_what_was_set_before_its_focus() {
        use nsh_core::{Bounds, Command, EventMask, Point};
        let set = |id, y: f32| {
            [
                MountItem::Frame {
                    id,
                    frame: Bounds::new(
                        Point::new(Points(0.0), Points(y)),
                        Size::new(Points(10.0), Points(10.0)),
                    ),
                },
                MountItem::Events {
                    id,
                    events: EventMask::default(),
                },
            ]
        };
        let focus = |id| MountItem::Command {
            id,
            command: Command::Focus,
        };
        // Each item as its view, and where its frame is (`None`: events,
        // or the focus).
        let kept = |mut frame: Vec<MountItem>| -> Vec<(char, u32, f32)> {
            super::keep_last_sets(&mut frame, &mut Default::default());
            frame
                .iter()
                .map(|m| match m {
                    MountItem::Frame { id, frame } => ('f', *id, frame.origin.y.0),
                    MountItem::Events { id, .. } => ('e', *id, 0.0),
                    MountItem::Command { id, .. } => ('c', *id, 0.0),
                    _ => unreachable!(),
                })
                .collect()
        };
        // Only the last set before the focus and the last of all, and only
        // for the view focused.
        let mut frame = Vec::new();
        for y in [1.0, 2.0] {
            frame.extend(set(4, y));
            frame.extend(set(6, y));
        }
        frame.push(focus(4));
        for y in [3.0, 4.0] {
            frame.extend(set(4, y));
            frame.extend(set(6, y));
        }
        assert_eq!(
            kept(frame),
            [
                ('f', 4, 2.0),
                ('e', 4, 0.0),
                ('c', 4, 0.0),
                ('f', 4, 4.0),
                ('e', 4, 0.0),
                ('f', 6, 4.0),
                ('e', 6, 0.0),
            ]
        );
        // Nothing set after the focus: nothing sent twice.
        let mut frame = Vec::new();
        frame.extend(set(4, 1.0));
        frame.extend(set(4, 2.0));
        frame.extend([focus(4), focus(4)]);
        assert_eq!(
            kept(frame),
            [('f', 4, 2.0), ('e', 4, 0.0), ('c', 4, 0.0), ('c', 4, 0.0)]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn register_asset_font_skips_base_probes_on_byte_only_engine_and_extension_uris() {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        use nsh_core::{ApproxTextEngine, AttributedText, Points, Size, TextEngine, TextLayout};

        use super::{Assets, Core, is_extension_asset_uri, register_asset_font};

        for uri in [
            "asset:/ext/demo/Old.ttf",
            "asset:///EXT/demo/Old.ttf?v=1#frag",
            "ASSET:/ext/demo/Old.ttf",
            "asset:/\\ext\\demo\\Old.ttf",
            "asset:/./ext/demo/Old.ttf",
            "asset:/fonts/../ext/demo/Old.ttf",
            "asset:/../ext/demo/Old.ttf",
        ] {
            assert!(is_extension_asset_uri(uri), "expected extension URI: {uri}");
        }
        for uri in [
            "asset:/@app/fonts/Script.ttf",
            "asset:/extra/Font.ttf",
            "asset:/fonts/ext/Font.ttf",
            "asset:/fonts/a..b.ttf",
            "asset:/fonts/Script.ttf?next=../ext",
            "asset:/",
        ] {
            assert!(
                !is_extension_asset_uri(uri),
                "expected non-extension URI: {uri}"
            );
        }

        struct ByteOnlyFonts(ApproxTextEngine, Arc<Mutex<Vec<Vec<u8>>>>);

        impl TextEngine for ByteOnlyFonts {
            type Prepared = <ApproxTextEngine as TextEngine>::Prepared;

            fn prepare(&self, text: &AttributedText) -> Self::Prepared {
                self.0.prepare(text)
            }

            fn measure(
                &self,
                prepared: &Self::Prepared,
                max_width: Option<Points>,
            ) -> Size<Points> {
                self.0.measure(prepared, max_width)
            }

            fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
                self.0.layout(prepared, size)
            }

            fn register_font(&self, data: &[u8]) -> Result<(), String> {
                self.1.lock().unwrap().push(data.to_vec());
                Ok(())
            }
        }

        struct ProbeAssets {
            base_calls: Arc<AtomicUsize>,
            reads: Arc<Mutex<Vec<String>>>,
        }

        impl Assets for ProbeAssets {
            fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
                self.reads.lock().unwrap().push(uri.to_owned());
                Ok(b"fake-font-bytes".to_vec())
            }

            fn base(&self) -> Option<nsh_core::image::loader::AssetBase> {
                self.base_calls.fetch_add(1, Ordering::SeqCst);
                Some(nsh_core::image::loader::AssetBase::Directory(
                    std::path::PathBuf::from("/nonexistent"),
                ))
            }
        }

        let registered = Arc::new(Mutex::new(Vec::new()));
        let base_calls = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(Mutex::new(Vec::new()));
        let assets = ProbeAssets {
            base_calls: base_calls.clone(),
            reads: reads.clone(),
        };
        let mut core = Core::new(
            ByteOnlyFonts(ApproxTextEngine, registered.clone()),
            Size::new(Points(100.0), Points(100.0)),
        );
        register_asset_font(
            &mut core,
            Some(&assets),
            "asset:/@app/fonts/Script.ttf",
            |_| {},
        )
        .unwrap();
        assert_eq!(base_calls.load(Ordering::SeqCst), 0);
        assert_eq!(*reads.lock().unwrap(), ["asset:/@app/fonts/Script.ttf"]);
        assert_eq!(*registered.lock().unwrap(), [b"fake-font-bytes".to_vec()]);
    }
}

#[cfg(test)]
mod download_cleanup_tests {
    //! A platform's last stop acknowledgement after the engine's channel
    //! closed must still clean the private staging directory.

    use super::*;

    #[test]
    fn an_end_queued_into_a_dead_engine_cleans_its_staging_only() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-engine-download-cleanup-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let leaf = dir.join("out.bin");
        std::fs::write(&leaf, b"partial").unwrap();

        let cleanup = nsh_core::webview::DownloadCleanup::new();
        cleanup.register_staging(7, "d1", dir.clone(), leaf.clone());

        let (tx, rx) = crossbeam_channel::unbounded();
        let control = EngineControl {
            tx,
            events_sent: Arc::default(),
            modality: Arc::default(),
            downloads: cleanup.clone(),
        };
        drop(rx);

        control.dispatch_event(
            7,
            EventKind::DownloadEnd,
            nsh_core::webview::download_end(&nsh_core::webview::DownloadEnd {
                id: "d1".into(),
                outcome: nsh_core::webview::DownloadOutcome::Finished { bytes: 3 },
            }),
        );
        // The core's Drop closes the sink (the engine handle outlives it).
        cleanup.close();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while dir.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the dead engine's staging directory was not cleaned"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod updater_range_tests {
    use std::sync::Mutex;

    use nsh_core::runtime::UpdaterHost as _;

    use super::*;

    /// `checkForPackage` checks a package against the profile the launcher
    /// runs it against: the runtime parts of the app's UI sets and
    /// standard modules, not the default (runtime only) profile (#6671).
    #[cfg(all(feature = "js-core", feature = "updater", not(target_arch = "wasm32")))]
    #[test]
    fn checks_packages_against_the_launchers_host_profile() {
        let (net, _) = host_with(|_| Vec::new());
        let bundle = Bundle {
            updater_config: Some(Arc::from(&b"{}"[..])),
            ..Default::default()
        };
        let sets = [nsh_base::registry()];
        let updater =
            UpdaterOverNetwork::host(Some(net), None, &bundle, ExtensionStates::default(), &sets)
                .expect("an updater with a network and a configuration");
        let checked = updater.host_profile();
        assert_eq!(checked, host_profile(&sets));
        for part in ["diff", "zlib"] {
            assert!(
                checked.parts.contains(part),
                "the check-time profile lacks `{part}`"
            );
        }
    }

    #[test]
    fn parses_content_range_headers() {
        assert_eq!(
            parse_content_range("bytes 0-9/10"),
            Some(ContentRange {
                start: 0,
                len: 10,
                total: Some(10),
            })
        );
        assert_eq!(
            parse_content_range("BYTES 100-199/500"),
            Some(ContentRange {
                start: 100,
                len: 100,
                total: Some(500),
            })
        );
        assert_eq!(
            parse_content_range("  bytes 5-9/*  "),
            Some(ContentRange {
                start: 5,
                len: 5,
                total: None,
            })
        );
        for bad in [
            "",
            "bytes */10",
            "items 0-9/10",
            "bytes 10-5/20",
            "bytes 0-10/10",
            "bytes +0-9/10",
            "bytes 0-9/10, 12-15/10",
            "bytes 0-18446744073709551615/*",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn updater_urls_allow_https_and_loopback_only() {
        assert!(is_updater_url(
            "https://objects.githubusercontent.com/a.tar.gz"
        ));
        assert!(is_updater_url("http://127.0.0.1:8080/a.tar.gz"));
        assert!(is_updater_url("http://localhost/a.tar.gz"));
        assert!(is_updater_url("http://[::1]:8080/a.tar.gz"));
        assert!(!is_updater_url("http://example.com/a.tar.gz"));
        assert!(!is_updater_url("http://localhost.evil.dev/a.tar.gz"));
        assert!(!is_updater_url("http://[::1]evil.com/a.tar.gz"));
        assert!(!is_updater_url("file:///etc/passwd"));
    }

    #[test]
    fn plain_http_redirects_stay_on_the_feed_origin() {
        let feed = "http://10.0.0.2:8080/updates/latest.json";
        assert!(updater_redirect_allowed(
            feed,
            "http://10.0.0.2:8080/other/latest.json"
        ));
        assert!(updater_redirect_allowed(
            feed,
            "https://cdn.example/latest.json"
        ));
        assert!(updater_redirect_allowed(
            "http://10.0.0.2/a",
            "http://10.0.0.2:80/b"
        ));
        assert!(!updater_redirect_allowed(
            feed,
            "http://10.0.0.2/latest.json"
        ));
        assert!(!updater_redirect_allowed(
            feed,
            "http://10.0.0.3:8080/latest.json"
        ));
        assert!(!updater_redirect_allowed(feed, "file:///etc/passwd"));
        let blob_redirects = [
            updater_redirect_allowed("http://10.0.0.2/a", "blob:http://10.0.0.2/uuid"),
            updater_redirect_allowed("http://10.0.0.2/a", "BLOB:http://10.0.0.2/uuid"),
        ];
        assert_eq!(blob_redirects, [false, false]);
        // An empty port is the scheme's default one.
        assert!(updater_redirect_allowed(
            "http://10.0.0.2/a",
            "http://10.0.0.2:/b"
        ));
        assert!(updater_redirect_allowed(
            "http://10.0.0.2:/a",
            "http://10.0.0.2/b"
        ));
        assert!(updater_redirect_allowed(
            "http://[::1]/a",
            "http://[::1]:/b"
        ));
        // Never from HTTPS down to plain HTTP, even on the same host.
        assert!(!updater_redirect_allowed(
            "https://10.0.0.2/latest.json",
            "http://10.0.0.2/latest.json"
        ));
    }

    struct NoopTask;
    impl FetchTask for NoopTask {
        fn send(&mut self, _: Vec<u8>) {}
        fn finish(&mut self) {}
        fn pause(&mut self, _: bool) {}
        fn cancel(self: Box<Self>) {}
    }

    type MockHandler = Box<dyn Fn(&HttpRequest) -> Vec<FetchEvent> + Send + Sync>;

    struct MockNetwork {
        seen: Mutex<Vec<HttpRequest>>,
        handler: MockHandler,
    }

    impl Network for MockNetwork {
        fn fetch(&self, request: HttpRequest, mut events: FetchEvents) -> Box<dyn FetchTask> {
            self.seen.lock().unwrap().push(request.clone());
            for event in (self.handler)(&request) {
                events(event);
            }
            Box::new(NoopTask)
        }
    }

    fn host_with(
        handler: impl Fn(&HttpRequest) -> Vec<FetchEvent> + Send + Sync + 'static,
    ) -> (Arc<MockNetwork>, UpdaterOverNetwork) {
        let net = Arc::new(MockNetwork {
            seen: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        });
        let host = UpdaterOverNetwork {
            network: net.clone(),
            assets: None,
            config: None,
            running: None,
            extensions: ExtensionStates::default(),
            policy: None,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            host: nsh_package::HostProfile::new(nsh_package::RUNTIME_VERSION),
        };
        (net, host)
    }

    fn collect(
        host: &UpdaterOverNetwork,
        url: &str,
        from: u64,
    ) -> Result<(Vec<String>, Vec<u8>), String> {
        let mut events = Vec::new();
        let mut body = Vec::new();
        let mut next_at: Option<u64> = None;
        host.get(url, from, &mut |at, bytes, total| {
            assert!(!bytes.is_empty());
            if let Some(expected) = next_at {
                assert_eq!(at, expected);
            } else {
                let kind = if at == 0 { "full" } else { "partial" };
                events.push(format!("{kind}:{total:?}"));
            }
            next_at = Some(at + bytes.len() as u64);
            body.extend_from_slice(bytes);
            Ok(())
        })?;
        if body.is_empty() && from > 0 {
            events.push("unsatisfiable".into());
        }
        Ok((events, body))
    }

    #[test]
    fn updater_over_network_fails_a_stalled_body() {
        /// Sends headers and a first piece, then keeps the stream open silently.
        struct Silent(Mutex<Vec<FetchEvents>>);
        impl Network for Silent {
            fn fetch(&self, _: HttpRequest, mut events: FetchEvents) -> Box<dyn FetchTask> {
                events(FetchEvent::Head(HttpHead {
                    status: 200,
                    headers: vec![("Content-Length".into(), "10".into())],
                    ..Default::default()
                }));
                events(FetchEvent::Data(b"0123".to_vec()));
                self.0.lock().unwrap().push(events);
                Box::new(NoopTask)
            }
        }
        let host = UpdaterOverNetwork {
            network: Arc::new(Silent(Mutex::new(Vec::new()))),
            assets: None,
            config: None,
            running: None,
            extensions: ExtensionStates::default(),
            policy: None,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            host: nsh_package::HostProfile::new(nsh_package::RUNTIME_VERSION),
        };
        let mut body = Vec::new();
        let err = host
            .get("https://x.dev/a.tar.gz", 0, &mut |_, bytes, _| {
                body.extend_from_slice(bytes);
                Ok(())
            })
            .unwrap_err();
        assert!(err.starts_with("download stalled"), "{err}");
        assert_eq!(body, b"0123");
    }

    #[test]
    fn updater_over_network_follows_redirects_and_validates_ranges() {
        let (net, host) = host_with(|req| match req.url.as_str() {
            "https://github.com/o/r/releases/latest/download/a.tar.gz" => vec![
                FetchEvent::Head(HttpHead {
                    status: 302,
                    url: req.url.clone(),
                    headers: vec![(
                        "Location".into(),
                        "https://cdn.example.com/assets/a.tar.gz".into(),
                    )],
                    ..Default::default()
                }),
                FetchEvent::End,
            ],
            "https://cdn.example.com/assets/a.tar.gz" => {
                let range = updater_header(&req.headers, "range");
                if range == Some("bytes=4-") {
                    vec![
                        FetchEvent::Head(HttpHead {
                            status: 206,
                            url: req.url.clone(),
                            headers: vec![
                                ("Content-Range".into(), "bytes 4-9/10".into()),
                                ("Content-Length".into(), "6".into()),
                            ],
                            ..Default::default()
                        }),
                        FetchEvent::Data(Vec::new()),
                        FetchEvent::Data(b"45".to_vec()),
                        FetchEvent::Data(b"6789".to_vec()),
                        FetchEvent::End,
                    ]
                } else {
                    vec![
                        FetchEvent::Head(HttpHead {
                            status: 200,
                            url: req.url.clone(),
                            headers: vec![("Content-Length".into(), "10".into())],
                            ..Default::default()
                        }),
                        FetchEvent::Data(b"0123456789".to_vec()),
                        FetchEvent::End,
                    ]
                }
            }
            "https://downgrade.example.com/a" => vec![
                FetchEvent::Head(HttpHead {
                    status: 302,
                    url: req.url.clone(),
                    headers: vec![("Location".into(), "http://insecure.example.com/a".into())],
                    ..Default::default()
                }),
                FetchEvent::End,
            ],
            "https://bad-range.example.com/wrong-start" => vec![
                FetchEvent::Head(HttpHead {
                    status: 206,
                    url: req.url.clone(),
                    headers: vec![
                        ("Content-Range".into(), "bytes 0-9/10".into()),
                        ("Content-Length".into(), "10".into()),
                    ],
                    ..Default::default()
                }),
                FetchEvent::Data(b"0123456789".to_vec()),
                FetchEvent::End,
            ],
            "https://bad-range.example.com/416" => vec![
                FetchEvent::Head(HttpHead {
                    status: 416,
                    url: req.url.clone(),
                    headers: vec![("Content-Range".into(), "bytes */10".into())],
                    ..Default::default()
                }),
                FetchEvent::End,
            ],
            "https://bad-range.example.com/truncated" => vec![
                FetchEvent::Head(HttpHead {
                    status: 206,
                    url: req.url.clone(),
                    headers: vec![
                        ("Content-Range".into(), "bytes 4-9/10".into()),
                        ("Content-Length".into(), "6".into()),
                    ],
                    ..Default::default()
                }),
                FetchEvent::Data(b"45".to_vec()),
                FetchEvent::End,
            ],
            "https://bad-range.example.com/204" => vec![
                FetchEvent::Head(HttpHead {
                    status: 204,
                    url: req.url.clone(),
                    ..Default::default()
                }),
                FetchEvent::End,
            ],
            _ => vec![FetchEvent::Failed("unexpected url".into())],
        });

        // Cross-origin redirect preserves `Range` and `Accept-Encoding: identity`.
        let (events, body) = collect(
            &host,
            "https://github.com/o/r/releases/latest/download/a.tar.gz",
            4,
        )
        .unwrap();
        assert_eq!(events, ["partial:Some(10)"]);
        assert_eq!(body, b"456789");
        let seen = net.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        for req in &seen {
            assert!(!req.follow_redirects);
            assert_eq!(
                updater_header(&req.headers, "accept-encoding"),
                Some("identity")
            );
            assert_eq!(updater_header(&req.headers, "range"), Some("bytes=4-"));
        }

        // `from == 0` omits `Range` and sends `Accept-Encoding: identity`.
        net.seen.lock().unwrap().clear();
        let (events, body) = collect(&host, "https://cdn.example.com/assets/a.tar.gz", 0).unwrap();
        assert_eq!(events, ["full:Some(10)"]);
        assert_eq!(body, b"0123456789");
        let seen = net.seen.lock().unwrap();
        assert_eq!(updater_header(&seen[0].headers, "range"), None);
        assert_eq!(
            updater_header(&seen[0].headers, "accept-encoding"),
            Some("identity")
        );
        drop(seen);

        // Redirect downgrade from HTTPS to plain HTTP is refused.
        let err = collect(&host, "https://downgrade.example.com/a", 4).unwrap_err();
        assert!(err.contains("non-HTTPS"), "{err}");

        // `206` with wrong starting offset reports `Unsatisfiable` and delivers no bytes.
        let (events, body) =
            collect(&host, "https://bad-range.example.com/wrong-start", 4).unwrap();
        assert_eq!(events, ["unsatisfiable"]);
        assert!(body.is_empty());

        // `416` reports `Unsatisfiable`.
        let (events, body) = collect(&host, "https://bad-range.example.com/416", 10).unwrap();
        assert_eq!(events, ["unsatisfiable"]);
        assert!(body.is_empty());

        // Premature EOF with fewer bytes than `Content-Range` returns an error (preserving `.part`).
        let err = collect(&host, "https://bad-range.example.com/truncated", 4).unwrap_err();
        assert!(err.contains("truncated"), "{err}");

        // `204` is rejected as an HTTP error rather than wiping a kept `.part`.
        let err = collect(&host, "https://bad-range.example.com/204", 4).unwrap_err();
        assert_eq!(err, "HTTP 204");
    }

    #[cfg(all(feature = "net", not(target_arch = "wasm32")))]
    #[test]
    fn updater_over_network_resumes_over_ureq_across_redirect() {
        use std::{
            io::{BufRead as _, BufReader, Write as _},
            net::TcpListener,
        };

        let payload = b"0123456789abcdefghijklmnopqrstuvwxyz".to_vec();
        let asset_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let asset_port = asset_listener.local_addr().unwrap().port();
        let redirect_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect_port = redirect_listener.local_addr().unwrap().port();

        let served = payload.clone();
        std::thread::spawn(move || {
            for stream in asset_listener.incoming() {
                let Ok(stream) = stream else { return };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut range_header = None;
                let mut accept_encoding = None;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("range") {
                            range_header = Some(v.trim().to_owned());
                        } else if k.trim().eq_ignore_ascii_case("accept-encoding") {
                            accept_encoding = Some(v.trim().to_owned());
                        }
                    }
                }
                assert_eq!(accept_encoding.as_deref(), Some("identity"));
                let s = reader.get_mut();
                if let Some(start) = range_header
                    .as_deref()
                    .and_then(|r| r.strip_prefix("bytes="))
                    .and_then(|r| r.strip_suffix('-'))
                    .and_then(|r| r.parse::<usize>().ok())
                {
                    if start >= served.len() {
                        let _ = write!(
                            s,
                            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            served.len()
                        );
                    } else {
                        let slice = &served[start..];
                        let _ = write!(
                            s,
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            served.len() - 1,
                            served.len(),
                            slice.len()
                        );
                        let _ = s.write_all(slice);
                    }
                } else {
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        served.len()
                    );
                    let _ = s.write_all(&served);
                }
            }
        });

        std::thread::spawn(move || {
            for stream in redirect_listener.incoming() {
                let Ok(stream) = stream else { return };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                }
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{asset_port}/app.tar.gz\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });

        let host = UpdaterOverNetwork {
            network: crate::net::network(),
            assets: None,
            config: None,
            running: None,
            extensions: ExtensionStates::default(),
            policy: None,
            #[cfg(all(feature = "js-core", not(target_arch = "wasm32")))]
            host: nsh_package::HostProfile::new(nsh_package::RUNTIME_VERSION),
        };
        let url = format!("http://127.0.0.1:{redirect_port}/latest/app.tar.gz");

        let (events, body) = collect(&host, &url, 10).unwrap();
        assert_eq!(events, [format!("partial:Some({})", payload.len())]);
        assert_eq!(body, &payload[10..]);

        let (events, body) = collect(&host, &url, payload.len() as u64).unwrap();
        assert_eq!(events, ["unsatisfiable"]);
        assert!(body.is_empty());
    }
}

#[cfg(all(test, target_vendor = "apple"))]
mod autorelease_pool_tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use crossbeam_channel::Sender;
    use nsh_core::{
        ApproxTextEngine, AttributedText, MountBatch, MountItem, Points, Size, TextEngine,
        TextLayout, prelude::*,
    };
    use objc2::{AnyThread, define_class, msg_send, rc::Retained, runtime::NSObject};

    use super::*;

    struct ProbeGuard(Arc<AtomicUsize>);

    impl Drop for ProbeGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "NshEngineAutoreleaseProbe"]
        #[ivars = ProbeGuard]
        struct AutoreleaseProbe;
    );

    impl AutoreleaseProbe {
        fn autorelease(
            created: &AtomicUsize,
            live: &Arc<AtomicUsize>,
            peak_live: Option<&AtomicUsize>,
        ) {
            created.fetch_add(1, Ordering::SeqCst);
            let now = live.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(peak) = peak_live {
                peak.fetch_max(now, Ordering::SeqCst);
            }
            let this = Self::alloc().set_ivars(ProbeGuard(live.clone()));
            // SAFETY: NSObject's designated initializer.
            let object: Retained<Self> = unsafe { msg_send![super(this), init] };
            let _ = Retained::autorelease_ptr(object);
        }
    }

    struct AutoreleasingTextEngine {
        inner: ApproxTextEngine,
        created: Arc<AtomicUsize>,
        live: Arc<AtomicUsize>,
        peak_live: Option<Arc<AtomicUsize>>,
    }

    impl TextEngine for AutoreleasingTextEngine {
        type Prepared = <ApproxTextEngine as TextEngine>::Prepared;

        fn prepare(&self, text: &AttributedText) -> Self::Prepared {
            AutoreleaseProbe::autorelease(&self.created, &self.live, self.peak_live.as_deref());
            self.inner.prepare(text)
        }

        fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
            AutoreleaseProbe::autorelease(&self.created, &self.live, self.peak_live.as_deref());
            self.inner.measure(prepared, max_width)
        }

        fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
            self.inner.layout(prepared, size)
        }
    }

    struct BatchSink(Sender<MountBatch>);

    impl MountSink for BatchSink {
        fn submit(&self, batch: MountBatch) {
            let _ = self.0.send(batch);
        }
    }

    #[component]
    fn Counter() -> impl IntoElement {
        let count = signal(0u32);
        view()
            .on_press(move |_: &()| count.update(|c| *c += 1))
            .child(text(move || format!("round {}", count.get())))
    }

    #[component]
    fn Ticker() -> impl IntoElement {
        let tick = signal(0u32);
        set_interval(Duration::from_millis(10), move || tick.update(|t| *t += 1));
        view().child(text(move || format!("tick {}", tick.get())))
    }

    fn flush_sync(control: &EngineControl) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        control.flush(move |_| {
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("engine flush");
    }

    #[test]
    fn engine_thread_drains_autorelease_pool_on_startup_and_each_turn() {
        let (batch_tx, batch_rx) = crossbeam_channel::unbounded();
        let created = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicUsize::new(0));
        let engine_created = created.clone();
        let engine_live = live.clone();
        let engine = Engine::start(
            EngineConfig::new(App::Rust(Root::of::<Counter>())),
            move || {
                AutoreleaseProbe::autorelease(&engine_created, &engine_live, None);
                AutoreleasingTextEngine {
                    inner: ApproxTextEngine,
                    created: engine_created,
                    live: engine_live,
                    peak_live: None,
                }
            },
            BatchSink(batch_tx),
        )
        .unwrap();

        let first = batch_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let button = first
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Events { id, .. } => Some(*id),
                _ => None,
            })
            .expect("counter button id");

        // Flush runs on the next drive() iteration, after startup's pool has popped.
        flush_sync(&engine.control());
        let after_start = created.load(Ordering::SeqCst);
        assert!(after_start > 0, "expected startup probes");
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "startup autoreleased objects leaked while engine thread stayed alive"
        );

        let mut prev_created = after_start;
        for round in 1..=5 {
            engine
                .control()
                .dispatch_event(button, EventKind::Press, EventPayload::None);
            let batch = batch_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                batch.items.iter().any(|item| matches!(
                    item,
                    MountItem::Text { text, .. } if text.text == format!("round {round}")
                )),
                "round {round} batch did not update text"
            );
            // The batch was submitted inside turn(); this flush runs on the next
            // iteration, after that turn's pool has popped.
            flush_sync(&engine.control());
            let now_created = created.load(Ordering::SeqCst);
            assert!(
                now_created > prev_created,
                "expected probes in round {round}"
            );
            assert_eq!(
                live.load(Ordering::SeqCst),
                0,
                "round {round} autoreleased objects leaked while engine thread stayed alive"
            );
            prev_created = now_created;
        }

        drop(engine);
    }

    #[test]
    fn advance_clock_drains_autorelease_pool_each_round() {
        let (batch_tx, batch_rx) = crossbeam_channel::unbounded();
        let created = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicUsize::new(0));
        let peak_live = Arc::new(AtomicUsize::new(0));
        let mut config = EngineConfig::new(App::Rust(Root::of::<Ticker>()));
        config.clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let engine_created = created.clone();
        let engine_live = live.clone();
        let engine_peak = peak_live.clone();
        let engine = Engine::start(
            config,
            move || AutoreleasingTextEngine {
                inner: ApproxTextEngine,
                created: engine_created,
                live: engine_live,
                peak_live: Some(engine_peak),
            },
            BatchSink(batch_tx),
        )
        .unwrap();

        let _ = batch_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        flush_sync(&engine.control());
        let before = created.load(Ordering::SeqCst);
        peak_live.store(0, Ordering::SeqCst);

        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        let done_live = live.clone();
        engine
            .control()
            .advance_clock(Duration::from_millis(50), move || {
                // Runs before drive()'s outer pool pops: advance must already
                // have drained each round's inner pool.
                let _ = done_tx.send(done_live.load(Ordering::SeqCst));
            });
        let live_on_done = done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(live_on_done, 0, "advance_clock left objects live on return");

        let added = created.load(Ordering::SeqCst) - before;
        let peak = peak_live.load(Ordering::SeqCst);
        assert!(
            added >= 10,
            "expected probes across 5 timer rounds, got {added}"
        );
        assert!(
            peak < added,
            "advance_clock accumulated all {added} probes across rounds (peak {peak})"
        );
        drop(engine);
    }

    #[test]
    fn local_engine_drains_autorelease_pool_on_startup_and_pump() {
        // Run on a plain thread with no outer autorelease pool.
        std::thread::spawn(|| {
            let (batch_tx, batch_rx) = crossbeam_channel::unbounded();
            let created = Arc::new(AtomicUsize::new(0));
            let live = Arc::new(AtomicUsize::new(0));
            let mut engine = LocalEngine::start(
                EngineConfig::new(App::Rust(Root::of::<Counter>())),
                AutoreleasingTextEngine {
                    inner: ApproxTextEngine,
                    created: created.clone(),
                    live: live.clone(),
                    peak_live: None,
                },
                BatchSink(batch_tx),
            )
            .expect("local engine");

            let first = batch_rx.try_recv().expect("first batch");
            let button = first
                .items
                .iter()
                .find_map(|item| match item {
                    MountItem::Events { id, .. } => Some(*id),
                    _ => None,
                })
                .expect("counter button id");
            let after_start = created.load(Ordering::SeqCst);
            assert!(after_start > 0);
            assert_eq!(
                live.load(Ordering::SeqCst),
                0,
                "LocalEngine::start leaked autoreleased objects"
            );

            engine
                .control()
                .dispatch_event(button, EventKind::Press, EventPayload::None);
            engine.pump();
            assert!(created.load(Ordering::SeqCst) > after_start);
            assert_eq!(
                live.load(Ordering::SeqCst),
                0,
                "LocalEngine::pump leaked autoreleased objects"
            );
        })
        .join()
        .unwrap();
    }
}

#[cfg(all(test, feature = "js", not(target_arch = "wasm32")))]
mod paced_bind_frame_tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use nsh_core::{ApproxTextEngine, MountItem};

    use super::*;

    #[derive(Default)]
    struct Seen {
        batches: Mutex<Vec<MountBatch>>,
        frame: AtomicBool,
    }

    /// Keeps the batches and whether a display frame was asked for; the
    /// test sends the frame, as a display would at its next refresh.
    struct FrameSink(Arc<Seen>);

    impl MountSink for FrameSink {
        fn submit(&self, batch: MountBatch) {
            self.0.batches.lock().unwrap().push(batch);
        }

        fn request_frame(&self) {
            self.0.frame.store(true, Ordering::SeqCst);
        }
    }

    /// Applies the batches sent so far: what each text view shows, and
    /// the pressable view.
    fn receive(seen: &Seen, texts: &mut FxHashMap<NodeId, String>, pressable: &mut Option<NodeId>) {
        for batch in seen.batches.lock().unwrap().drain(..) {
            for item in &batch.items {
                match item {
                    MountItem::Text { id, text, .. } => {
                        texts.insert(*id, text.text.clone());
                    }
                    MountItem::Delete { id } => {
                        texts.remove(id);
                    }
                    MountItem::Events { id, events } if events.contains(EventKind::Press) => {
                        *pressable = Some(*id);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The display frame the engine asked for, if it did.
    fn frame(engine: &mut LocalEngine<ApproxTextEngine>, seen: &Seen) -> bool {
        if !seen.frame.swap(false, Ordering::SeqCst) {
            return false;
        }
        engine.control().frame();
        engine.pump();
        true
    }

    #[test]
    fn resize_bursts_publish_the_latest_size_before_each_press() {
        let app = r#"
import { effect, mount, signal, Text, View, windowSize } from "nsh";
mount(() => {
  const history = [];
  const result = signal("ready");
  effect(() => history.push(windowSize().width));
  return <View onPress={() => {
    history.push("press:" + windowSize().width);
    result.set(history.join(","));
  }}><Text>{result()}</Text></View>;
});
"#;
        let code = nsh_bundler::compile_module("resize.tsx", app, &[]).unwrap();
        let mut config = EngineConfig::new(Bundle::source(code));
        let size = |width| Size::new(Points(width), Points(480.0));
        config.viewport = size(320.0);
        config.environment.window = config.viewport;
        let mut env = config.environment;
        let seen = Arc::new(Seen::default());
        let mut engine =
            LocalEngine::start(config, ApproxTextEngine, FrameSink(seen.clone())).unwrap();
        let mut texts = FxHashMap::default();
        let mut button = None;
        engine.pump();
        receive(&seen, &mut texts, &mut button);
        let control = engine.control();
        for widths in [[400.0, 500.0], [600.0, 700.0], [800.0, 900.0]] {
            for width in widths {
                env.window = size(width);
                env.reduce_motion = width >= 800.0;
                control.resize(env.window);
                control.set_environment(env);
            }
            control.dispatch_event(button.unwrap(), EventKind::Press, EventPayload::None);
        }
        engine.pump();
        receive(&seen, &mut texts, &mut button);
        assert_eq!(
            texts.values().next().unwrap(),
            "320,500,press:500,700,press:700,800,900,press:900"
        );
    }

    /// Rows pushed while the app is idle, in a turn between two display
    /// frames (an event's), leave the list's overscan waiting:
    /// `State::commit` binds it, and goes round for it, only on a display
    /// frame. That turn asks for the frame (`State::request_frame`), and the
    /// frames that follow bind it all, so overscan rows never wait for
    /// unrelated input.
    #[test]
    fn rows_pushed_between_frames_ask_for_the_frames_that_bind_their_overscan() {
        let app = r#"
import { List, mount, signal, Text, View } from "nsh";
const rows = signal<number[]>([]);
function App() {
  return (
    <View style={{ flex: 1 }}>
      <View onPress={() => rows.set(Array.from({ length: 100 }, (_, i) => i))} style={{ height: 0 }} />
      <List each={rows()} estimatedItemSize={50} style={{ flex: 1 }}>
        {(row) => <View style={{ height: 50 }}><Text>{`row ${row()}`}</Text></View>}
      </List>
    </View>
  );
}
mount(App);
"#;
        let dir =
            std::env::temp_dir().join(format!("nsh-engine-paced-frame-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(&entry, app).unwrap();
        let bundled = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry,
            minify: false,
            split: false,
            ui_sets: vec![nsh_base::registry().into()],
            ..Default::default()
        });
        let _ = std::fs::remove_dir_all(&dir);
        let bytecode = nsh_js::compile_bytecode(&bundled.unwrap().code, false).unwrap();
        // SAFETY: compiled just now by this runtime.
        let mut config = EngineConfig::new(App::Js(unsafe { Bundle::bytecode(bytecode) }));
        config.viewport = Size::new(Points(320.0), Points(500.0));

        let seen = Arc::new(Seen::default());
        let mut engine = LocalEngine::start(config, ApproxTextEngine, FrameSink(seen.clone()))
            .expect("the app starts");
        let mut texts = FxHashMap::default();
        let mut pressable = None;
        // The platform sends display frames from here on: later turns
        // without one are turns between frames.
        engine.control().frame();
        engine.pump();
        for _ in 0..500 {
            if !frame(&mut engine, &seen) {
                break;
            }
        }
        receive(&seen, &mut texts, &mut pressable);
        assert!(engine.driver.state.frames_seen);
        assert!(!seen.frame.load(Ordering::SeqCst), "the empty list settled");
        assert!(!engine.driver.state.core.has_paced_list_binds());

        // A turn between frames pushes the rows.
        engine.control().dispatch_event(
            pressable.expect("the pressable view"),
            EventKind::Press,
            EventPayload::None,
        );
        engine.pump();
        receive(&seen, &mut texts, &mut pressable);
        assert!(
            engine.driver.state.core.has_paced_list_binds(),
            "the overscan waits for a display frame: {texts:?}"
        );
        assert!(
            seen.frame.load(Ordering::SeqCst) && engine.driver.state.frame_requested,
            "a turn between frames that leaves overscan waiting asks for a display frame"
        );

        // The display frames it asked for bind what waits, each asking for
        // the next while some still waits.
        let mut frames = 0;
        while frame(&mut engine, &seen) {
            frames += 1;
            assert!(
                frames < 100,
                "the overscan still waits after {frames} frames"
            );
        }
        receive(&seen, &mut texts, &mut pressable);
        assert!(frames > 0);
        assert!(!engine.driver.state.core.has_paced_list_binds());
        let missing: Vec<u32> = (0..20)
            .filter(|i| !texts.values().any(|t| *t == format!("row {i}")))
            .collect();
        assert!(
            missing.is_empty(),
            "rows never bound: {missing:?} ({texts:?})"
        );
    }

    /// Starts `config`'s app and returns the first start that asks for no
    /// display frame, or the last of 20. The budgets of the initial mount
    /// ([`STARTUP_PACED_BIND_TIME`], and the core's for views) also end after
    /// some milliseconds of the machine's time, so on a busy runner a start
    /// that loses the processor leaves overscan for a display frame. One
    /// over the budgets' counts leaves it on every start, so these tests
    /// watch the counts, not the speed.
    fn start_within_time(
        config: impl Fn() -> EngineConfig,
    ) -> (LocalEngine<ApproxTextEngine>, Arc<Seen>) {
        let start = || {
            let seen = Arc::new(Seen::default());
            let engine = LocalEngine::start(config(), ApproxTextEngine, FrameSink(seen.clone()))
                .expect("the app starts");
            (engine, seen)
        };
        for _ in 1..20 {
            let (engine, seen) = start();
            if !seen.frame.load(Ordering::SeqCst) {
                return (engine, seen);
            }
        }
        start()
    }

    /// Initial mount of a JS `<List>` settles its viewport and overscan on
    /// Frame 1 (before any display frame has been delivered) without trailing
    /// 5-7 extra post-first-present frames.
    #[test]
    fn initial_mount_js_list_settles_overscan_without_extra_frames() {
        let app = r#"
import { List, mount, Text, View } from "nsh";
const rows = Array.from({ length: 1000 }, (_, i) => i);
function App() {
  return (
    <View style={{ flex: 1 }}>
      <List each={rows} estimatedItemSize={40} style={{ flex: 1 }}>
        {(row) => (
          <View style={{ height: 40, flexDirection: "row" }}>
            <Text>{`row ${row()}`}</Text>
            <Text>{`detail ${row()}`}</Text>
          </View>
        )}
      </List>
    </View>
  );
}
mount(App);
"#;
        let dir =
            std::env::temp_dir().join(format!("nsh-engine-startup-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(&entry, app).unwrap();
        let bundled = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry,
            minify: false,
            split: false,
            ui_sets: vec![nsh_base::registry().into()],
            ..Default::default()
        });
        let _ = std::fs::remove_dir_all(&dir);
        let bytecode = nsh_js::compile_bytecode(&bundled.unwrap().code, false).unwrap();
        // SAFETY: compiled just now by this runtime.
        let bundle = unsafe { Bundle::bytecode(bytecode) };
        let (engine, seen) = start_within_time(|| {
            let mut config = EngineConfig::new(App::Js(bundle.clone()));
            config.viewport = Size::new(Points(400.0), Points(600.0));
            config.content_culling = true;
            config
        });
        let mut texts = FxHashMap::default();
        let mut pressable = None;
        receive(&seen, &mut texts, &mut pressable);

        assert!(
            !seen.frame.load(Ordering::SeqCst),
            "initial list mount should settle without requesting extra display frames"
        );
        assert!(!engine.driver.state.core.has_paced_list_binds());
        assert!(!engine.driver.state.core.has_paced_mounts());
        for i in 0..30 {
            assert!(
                texts.values().any(|t| *t == format!("row {i}")),
                "row {i} should be bound on Frame 1"
            );
        }
    }

    /// Initial mount of a Rust virtual `list(...).key_at(...)` with nested
    /// row views settles its overscan on Frame 1 without requesting extra
    /// post-first-present frames.
    #[test]
    fn initial_mount_rust_list_settles_overscan_without_extra_frames() {
        use nsh_core::prelude::*;

        struct RustBenchList;

        impl Component for RustBenchList {
            type Props = ();
            type Event = NoEvent;

            fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
                let rows = signal((0..10_000u32).collect::<Vec<_>>());
                list(
                    move || rows.with(Vec::len),
                    move |at| {
                        view().h(px(40.0)).flex_row().child(
                            view()
                                .flex_1()
                                .child(text(move || {
                                    rows.with(|r| format!("row {}", r[at.index()]))
                                }))
                                .child(text(move || {
                                    rows.with(|r| format!("sub {}", r[at.index()]))
                                })),
                        )
                    },
                )
                .key_at(move |i| rows.with(|r| r[i]))
                .estimated_item_size(px(40.0))
                .flex_1()
            }
        }

        let (engine, seen) = start_within_time(|| {
            let mut config = EngineConfig::new(App::Rust(nsh_core::element::Root::new::<
                RustBenchList,
            >(|| ())));
            config.viewport = Size::new(Points(400.0), Points(600.0));
            config.content_culling = true;
            config
        });
        let mut texts = FxHashMap::default();
        let mut pressable = None;
        receive(&seen, &mut texts, &mut pressable);

        assert!(
            !seen.frame.load(Ordering::SeqCst),
            "initial Rust list mount should settle without requesting extra display frames"
        );
        assert!(!engine.driver.state.core.has_paced_mounts());
        for i in 0..30 {
            assert!(
                texts.values().any(|t| *t == format!("row {i}")),
                "row {i} should be bound on Frame 1"
            );
        }
    }

    /// Rows of many views (a text and 38 more in 20 pt, about two views a
    /// point) cap a JS `<List>`'s overscan near 250 pt: the 600 pt
    /// viewport's rows bind first, and the cells laid out within the first
    /// turn's budget set the cap the rest of the overscan binds within. So
    /// about 55 cells are made, not the 90 the 600 pt of overscan of rows of
    /// a few views needs (rows 0 to 89).
    #[test]
    fn initial_mount_js_list_of_costly_rows_caps_its_overscan() {
        let texts = settle_js_app(
            "costly-list",
            r#"
import { List, mount, Text, View } from "nsh";
const rows = Array.from({ length: 1000 }, (_, i) => i);
const marks = Array.from({ length: 38 }, (_, i) => i);
function App() {
  return (
    <View style={{ flex: 1 }}>
      <List each={rows} estimatedItemSize={20} style={{ flex: 1 }}>
        {(row) => (
          <View style={{ height: 20, flexDirection: "row" }}>
            <Text>{`row ${row()}`}</Text>
            {marks.map(() => <View style={{ width: 2 }} />)}
          </View>
        )}
      </List>
    </View>
  );
}
mount(App);
"#,
        );
        let rows = rows_shown(&texts);
        for i in 0..50 {
            assert!(rows.contains(&i), "row {i} is bound");
        }
        assert!(
            (50..=65).contains(&rows.len()),
            "{} cells, rows {:?}..{:?}",
            rows.len(),
            rows.iter().min(),
            rows.iter().max()
        );
    }

    /// The same costly rows in a Rust `list(..)`, bound in the core: its
    /// first window binds the viewport, and the overscan a round of the
    /// same commit later, within the cap the viewport's rows set. A dense
    /// list opened at full size makes no cells past the cap, and its
    /// overscan's views are paced over the display frames that follow, as
    /// any list's are.
    #[test]
    fn initial_mount_rust_list_of_costly_rows_caps_its_overscan() {
        use nsh_core::prelude::*;

        struct CostlyRows;

        impl Component for CostlyRows {
            type Props = ();
            type Event = NoEvent;

            fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
                list(
                    || 1000usize,
                    move |at| {
                        view()
                            .h(px(20.0))
                            .flex_row()
                            .child(text(move || format!("row {}", at.index())))
                            .children((0..38).map(|_| view().w(px(2.0))))
                    },
                )
                .estimated_item_size(px(20.0))
                .flex_1()
            }
        }

        let mut config =
            EngineConfig::new(App::Rust(nsh_core::element::Root::new::<CostlyRows>(|| ())));
        config.viewport = Size::new(Points(400.0), Points(600.0));
        config.content_culling = true;

        let seen = Arc::new(Seen::default());
        let mut engine = LocalEngine::start(config, ApproxTextEngine, FrameSink(seen.clone()))
            .expect("the app starts");
        let mut texts = FxHashMap::default();
        let mut pressable = None;
        receive(&seen, &mut texts, &mut pressable);
        // Their views take more than a turn's budget: they come over the
        // display frames the engine asks for.
        let mut frames = 0;
        while frame(&mut engine, &seen) {
            frames += 1;
            assert!(frames < 200, "still settling after {frames} frames");
        }
        receive(&seen, &mut texts, &mut pressable);
        // The overscan's views are paced: not all in the first frame.
        assert!(frames > 0, "the overscan's views came in the first frame");
        let rows = rows_shown(&texts);
        for i in 0..50 {
            assert!(rows.contains(&i), "row {i} is bound");
        }
        assert!((50..=65).contains(&rows.len()), "{} cells", rows.len());
    }

    /// Starts the JS app `source` in a 400 by 600 pt viewport and runs the
    /// display frames it asks for until it settles: the texts it shows.
    fn settle_js_app(name: &str, source: &str) -> FxHashMap<NodeId, String> {
        let dir = std::env::temp_dir().join(format!("nsh-engine-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(&entry, source).unwrap();
        let bundled = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry,
            minify: false,
            split: false,
            ui_sets: vec![nsh_base::registry().into()],
            ..Default::default()
        });
        let _ = std::fs::remove_dir_all(&dir);
        let bytecode = nsh_js::compile_bytecode(&bundled.unwrap().code, false).unwrap();
        // SAFETY: compiled just now by this runtime.
        let mut config = EngineConfig::new(App::Js(unsafe { Bundle::bytecode(bytecode) }));
        config.viewport = Size::new(Points(400.0), Points(600.0));
        config.content_culling = true;

        let seen = Arc::new(Seen::default());
        let mut engine = LocalEngine::start(config, ApproxTextEngine, FrameSink(seen.clone()))
            .expect("the app starts");
        let mut texts = FxHashMap::default();
        let mut pressable = None;
        let mut frames = 0;
        while frame(&mut engine, &seen) {
            frames += 1;
            assert!(frames < 200, "still settling after {frames} frames");
        }
        receive(&seen, &mut texts, &mut pressable);
        texts
    }

    /// The rows the cells show (texts `row N`), each cell's last.
    fn rows_shown(texts: &FxHashMap<NodeId, String>) -> Vec<u32> {
        texts
            .values()
            .filter_map(|t| t.strip_prefix("row ")?.parse().ok())
            .collect()
    }

    #[test]
    fn message_size_stays_compact() {
        let size = std::mem::size_of::<super::Message>();
        let floor = std::mem::size_of::<nsh_core::EventPayload>() + 16;
        assert!(
            size <= floor,
            "Message grew to {size} bytes (expected <= {floor}); keep oversized rare payloads boxed"
        );
    }

    #[cfg(feature = "js-core")]
    #[test]
    fn read_trusted_defers_source_map_until_js_error() {
        use std::sync::{Arc, Mutex};

        use nsh_core::ApproxTextEngine;

        use super::{AppError, Bundle, EngineConfig, LocalEngine, MountBatch, MountSink};

        struct ErrorSink(Arc<Mutex<Vec<String>>>);
        impl MountSink for ErrorSink {
            fn submit(&self, _: MountBatch) {}
            fn report(&self, error: &AppError) {
                self.0.lock().unwrap().push(format!(
                    "{}\n{}",
                    error.message,
                    error.stack.as_deref().unwrap_or("")
                ));
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "nsh-lazy-sourcemap-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.js");
        let map_path = dir.join("bundle.js.map");
        std::fs::write(&bundle_path, "throw new Error('boom');\n").unwrap();
        std::fs::write(
            &map_path,
            r#"{"version":3,"sources":["./src/App.tsx"],"names":[],"mappings":"AAAA"}"#,
        )
        .unwrap();

        let bundle = Bundle::read(&bundle_path).unwrap();
        assert!(
            bundle.source_map.is_none(),
            "Bundle::read should not eagerly load bundle.js.map into memory"
        );
        assert!(bundle.source_map_path.is_some());

        // Explicit `with_source_map` overrides any deferred path.
        let overridden = bundle.clone().with_source_map("{}");
        assert!(overridden.source_map.is_some());
        assert!(overridden.source_map_path.is_none());

        let errors = Arc::new(Mutex::new(Vec::new()));
        let _engine = LocalEngine::start(
            EngineConfig::new(bundle),
            ApproxTextEngine,
            ErrorSink(errors.clone()),
        );
        let reported = errors.lock().unwrap().join("\n");
        assert!(
            reported.contains("src/App.tsx:1:"),
            "expected lazily loaded source map to symbolicate stack trace, got: {reported}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn core_without_async_tasks_does_not_initialize_lazy_runtime() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        use nsh_core::{ApproxTextEngine, Core};

        let init_calls = Arc::new(AtomicUsize::new(0));
        let calls = init_calls.clone();
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(320.0), Points(240.0)));
        core.set_task_runtime_lazy(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            super::shared_runtime()
        });
        let _ = core.commit();
        core.run_component_tasks();
        assert_eq!(
            init_calls.load(Ordering::SeqCst),
            0,
            "tokio runtime must not be created when no async task runs"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn root_size_activates_and_clears_resize_burst_mode() {
        use std::{
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
            time::Duration,
        };

        use nsh_core::{
            ApproxTextEngine, AttributedText, MountBatch, ROOT_ID, TextEngine, TextLayout,
            prelude::*,
        };

        use super::{App, EngineConfig, LocalEngine, MountSink, RESIZE_BURST_GAP};

        struct CountingText {
            inner: ApproxTextEngine,
            offscreen_measures: Arc<AtomicUsize>,
        }

        impl TextEngine for CountingText {
            type Prepared = (String, <ApproxTextEngine as TextEngine>::Prepared);

            fn prepare(&self, text: &AttributedText) -> Self::Prepared {
                (text.text.clone(), self.inner.prepare(text))
            }

            fn measure(
                &self,
                prepared: &Self::Prepared,
                max_width: Option<Points>,
            ) -> Size<Points> {
                if prepared.0.starts_with("offscreen ") {
                    self.offscreen_measures.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.measure(&prepared.1, max_width)
            }

            fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
                self.inner.layout(&prepared.1, size)
            }
        }

        struct NoopSink;
        impl MountSink for NoopSink {
            fn submit(&self, _: MountBatch) {}
        }

        #[component]
        fn TallPage() -> impl IntoElement {
            view().w_full().child(view().h(px(2000.0))).child(text(
                "offscreen wrapping paragraph that should stay held during live resize bursts",
            ))
        }

        let offscreen_measures = Arc::new(AtomicUsize::new(0));
        let mut config = EngineConfig::new(App::Rust(Root::of::<TallPage>()));
        config.viewport = Size::new(Points(400.0), Points(200.0));
        let mut engine = LocalEngine::start(
            config,
            CountingText {
                inner: ApproxTextEngine,
                offscreen_measures: offscreen_measures.clone(),
            },
            NoopSink,
        )
        .expect("engine starts");
        engine.pump();
        assert!(engine.driver.state.resize_burst_ends.is_none());
        assert!(
            offscreen_measures.load(Ordering::SeqCst) > 0,
            "initial layout measures the offscreen paragraph"
        );
        offscreen_measures.store(0, Ordering::SeqCst);

        // First RootSize arms the burst window; a second within RESIZE_BURST_GAP
        // enables `Core::set_resizing(true)`.
        engine.control().set_root_size(
            ROOT_ID,
            Size::new(Points(360.0), Points(200.0)),
            EdgeInsets::default(),
        );
        engine.pump();
        assert!(engine.driver.state.resize_burst_ends.is_some());

        engine.control().set_root_size(
            ROOT_ID,
            Size::new(Points(320.0), Points(200.0)),
            EdgeInsets::default(),
        );
        engine.pump();
        assert!(engine.driver.state.resize_burst_ends.is_some());

        // Width changes while resizing stay held for offscreen wrapping text.
        engine
            .driver
            .state
            .core
            .set_viewport(Size::new(Points(120.0), Points(200.0)));
        let _ = engine.driver.state.core.commit();
        assert_eq!(
            offscreen_measures.load(Ordering::SeqCst),
            0,
            "offscreen wrapping text must not re-measure while RootSize burst is active"
        );

        // Once RESIZE_BURST_GAP passes, turn() clears resize mode and catches up.
        std::thread::sleep(RESIZE_BURST_GAP + Duration::from_millis(25));
        engine.pump();
        assert!(
            offscreen_measures.load(Ordering::SeqCst) > 0,
            "offscreen wrapping text catches up once the burst clears"
        );
        assert!(
            engine.driver.state.resize_burst_ends.is_none(),
            "resize burst ends after RESIZE_BURST_GAP"
        );
        // Catching up laid the held text out at its new width, which keeps
        // its typesetting state one more gap ([`note_text_kept`]), without
        // making the next resize one of a burst.
        assert!(engine.driver.state.text_kept_until.is_some());
        std::thread::sleep(RESIZE_BURST_GAP + Duration::from_millis(25));
        engine.pump();
        assert!(engine.driver.state.text_kept_until.is_none());
        assert!(engine.driver.state.resize_burst_ends.is_none());
    }

    /// A width the app changes itself (a sidebar's drag) keeps the
    /// typesetting state of the texts it reflows from one width to the next,
    /// as a window's resize does, and lets it go once the widths settle.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn texts_keep_their_typesetting_across_an_app_width_change() {
        use std::{
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
            time::Duration,
        };

        use nsh_core::{
            ApproxTextEngine, AttributedText, MountBatch, TextEngine, TextLayout, prelude::*,
        };

        use super::{App, EngineConfig, LocalEngine, MountSink, RESIZE_BURST_GAP};

        struct CountingText {
            inner: ApproxTextEngine,
            prepares: Arc<AtomicUsize>,
        }

        impl TextEngine for CountingText {
            type Prepared = <ApproxTextEngine as TextEngine>::Prepared;

            fn prepare(&self, text: &AttributedText) -> Self::Prepared {
                self.prepares.fetch_add(1, Ordering::SeqCst);
                self.inner.prepare(text)
            }

            fn measure(
                &self,
                prepared: &Self::Prepared,
                max_width: Option<Points>,
            ) -> Size<Points> {
                self.inner.measure(prepared, max_width)
            }

            fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
                self.inner.layout(prepared, size)
            }
        }

        struct NoopSink;
        impl MountSink for NoopSink {
            fn submit(&self, _: MountBatch) {}
        }

        #[component]
        fn Pane() -> impl IntoElement {
            view().w_full().child(text(
                "a paragraph long enough to wrap at every width the pane is dragged to",
            ))
        }

        let prepares = Arc::new(AtomicUsize::new(0));
        let mut config = EngineConfig::new(App::Rust(Root::of::<Pane>()));
        config.viewport = Size::new(Points(300.0), Points(400.0));
        let mut engine = LocalEngine::start(
            config,
            CountingText {
                inner: ApproxTextEngine,
                prepares: prepares.clone(),
            },
            NoopSink,
        )
        .expect("engine starts");
        engine.pump();
        assert!(engine.driver.state.text_kept_until.is_none());

        // Each move of the drag is a commit at another width that no
        // resize message announced, as the app's own change makes one.
        let drag = |engine: &mut LocalEngine<CountingText>, width: f32| {
            let core = &mut engine.driver.state.core;
            core.set_viewport(Size::new(Points(width), Points(400.0)));
            engine.driver.state.commit(None);
        };
        drag(&mut engine, 280.0);
        let after_first = prepares.load(Ordering::SeqCst);
        assert!(engine.driver.state.text_kept_until.is_some());
        for width in [260.0, 240.0, 220.0, 200.0] {
            drag(&mut engine, width);
        }
        // It is no window's burst of resizes.
        assert!(engine.driver.state.resize_burst_ends.is_none());
        assert_eq!(
            prepares.load(Ordering::SeqCst),
            after_first,
            "the next widths re-break the text from the state it kept"
        );

        // The widths settled: the state goes, and the next width prepares
        // the text again.
        std::thread::sleep(RESIZE_BURST_GAP + Duration::from_millis(25));
        engine.pump();
        assert!(engine.driver.state.text_kept_until.is_none());
        drag(&mut engine, 180.0);
        assert_eq!(prepares.load(Ordering::SeqCst), after_first + 1);
    }

    /// A lone resize just after the app changed a width itself is laid out
    /// whole: the typesetting state the app's change kept does not make the
    /// resize one of a window's burst, which would hold far text at its old
    /// height.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_resize_after_an_app_width_change_is_laid_out_whole() {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        use nsh_core::{
            ApproxTextEngine, AttributedText, MountBatch, MountItem, TextEngine, TextLayout,
            prelude::*,
        };

        use super::{App, EngineConfig, LocalEngine, MountSink};

        const FAR: &str =
            "offscreen wrapping paragraph a screen and more below the drag and resize";

        struct CountingText {
            inner: ApproxTextEngine,
            far_measures: Arc<AtomicUsize>,
        }

        impl TextEngine for CountingText {
            type Prepared = (bool, <ApproxTextEngine as TextEngine>::Prepared);

            fn prepare(&self, text: &AttributedText) -> Self::Prepared {
                (text.text == FAR, self.inner.prepare(text))
            }

            fn measure(
                &self,
                prepared: &Self::Prepared,
                max_width: Option<Points>,
            ) -> Size<Points> {
                if prepared.0 {
                    self.far_measures.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.measure(&prepared.1, max_width)
            }

            fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
                self.inner.layout(&prepared.1, size)
            }
        }

        /// The heights of the frames a batch sets below the spacer: the
        /// far text's.
        fn far_heights(batch: &MountBatch) -> Vec<f32> {
            batch
                .items
                .iter()
                .filter_map(|item| match item {
                    MountItem::Frame { frame, .. } if frame.origin.y.0 >= 2000.0 => {
                        Some(frame.size.height.0)
                    }
                    _ => None,
                })
                .collect()
        }

        struct Batches(Arc<Mutex<Vec<f32>>>);
        impl MountSink for Batches {
            fn submit(&self, batch: MountBatch) {
                self.0.lock().unwrap().extend(far_heights(&batch));
            }
        }

        #[component]
        fn TallPage() -> impl IntoElement {
            view().w_full().child(view().h(px(2000.0))).child(text(FAR))
        }

        let far_measures = Arc::new(AtomicUsize::new(0));
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let mut config = EngineConfig::new(App::Rust(Root::of::<TallPage>()));
        config.viewport = Size::new(Points(400.0), Points(200.0));
        let mut engine = LocalEngine::start(
            config,
            CountingText {
                inner: ApproxTextEngine,
                far_measures: far_measures.clone(),
            },
            Batches(submitted.clone()),
        )
        .expect("engine starts");
        engine.pump();

        // The app narrows the page itself: its texts keep their state.
        engine
            .driver
            .state
            .core
            .set_viewport(Size::new(Points(300.0), Points(200.0)));
        let batch = engine.driver.state.commit(None).expect("width commit");
        let at_app_width = far_heights(&batch);
        assert_eq!(at_app_width.len(), 1, "the far text was laid out again");
        assert!(engine.driver.state.text_kept_until.is_some());
        assert!(engine.driver.state.resize_burst_ends.is_none());

        // A window's resize right after it is the first of its burst: the
        // far text is measured and laid out at the new width at once.
        far_measures.store(0, Ordering::SeqCst);
        submitted.lock().unwrap().clear();
        engine
            .control()
            .resize(Size::new(Points(150.0), Points(200.0)));
        engine.pump();
        assert!(
            far_measures.load(Ordering::SeqCst) > 0,
            "the far text is not held"
        );
        let at_window_width = submitted.lock().unwrap().clone();
        assert_eq!(
            at_window_width.len(),
            1,
            "the far text takes its height at the new width"
        );
        assert!(
            at_window_width[0] > at_app_width[0],
            "narrower, it wraps to more lines: {at_window_width:?} after {at_app_width:?}"
        );
        assert!(
            engine.driver.state.resize_burst_ends.is_some(),
            "the resize armed a burst of its own"
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod engine_thread_lost_tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    use nsh_core::{
        ApproxTextEngine, AttributedText, MountBatch, Points, Size, TextEngine, TextLayout,
        prelude::*,
    };

    use super::{App, Engine, EngineConfig, MountSink, Root};

    /// Panics the first time text is prepared, which the first frame does.
    struct PanickingText {
        inner: ApproxTextEngine,
    }

    impl TextEngine for PanickingText {
        type Prepared = <ApproxTextEngine as TextEngine>::Prepared;

        fn prepare(&self, text: &AttributedText) -> Self::Prepared {
            let _ = text;
            panic!("the engine thread");
        }

        fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
            self.inner.measure(prepared, max_width)
        }

        fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
            self.inner.layout(prepared, size)
        }
    }

    struct NopSink;

    impl MountSink for NopSink {
        fn submit(&self, batch: MountBatch) {
            let _ = batch;
        }
    }

    #[component]
    fn Label() -> impl IntoElement {
        view().child(text("hi"))
    }

    /// A panic ends the engine thread instead of leaving it dead under a
    /// process that still answers the Dock. The hook runs, and dropping the
    /// engine joins the thread.
    #[test]
    fn a_panic_on_the_engine_thread_ends_it_and_runs_the_hook() {
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        let mut config = EngineConfig::new(App::Rust(Root::of::<Label>()));
        config.__on_engine_panic(move || flag.store(true, Ordering::SeqCst));
        let engine = Engine::start(
            config,
            || PanickingText {
                inner: ApproxTextEngine,
            },
            NopSink,
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !ran.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ran.load(Ordering::SeqCst), "the panic hook did not run");
        assert!(
            !engine.__reading_input(),
            "the engine thread is still reading"
        );
        drop(engine);
    }
}
