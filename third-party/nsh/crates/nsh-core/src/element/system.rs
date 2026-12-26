//! What the runtime's system modules (`net`, files, processes) need of the
//! machinery beyond values: the VM's capabilities ([`System`], a parameter
//! the call fills in rather than JS), work that starts in the JS call and
//! finishes as a task ([`Later`]), and errors of a chosen JS class with
//! Node's properties (`code`, `syscall`, `path`), thrown or rejected
//! ([`JsError`]).

use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell},
    fmt,
    future::Future,
    path::PathBuf,
    pin::Pin,
    rc::Rc,
    sync::Arc,
};

use rustc_hash::FxHashMap;

use super::{JsHost, Ret, Thrown, call::JsResult, module::ModuleFuture};
use crate::{
    JsonValue,
    access::{Access, TrustedPaths},
};

/// The start of a task `CallCx::start` runs.
pub(crate) fn started_task(work: impl Future<Output = ()> + 'static) -> super::TaskStart {
    Box::new(move || {
        Box::pin(async move {
            work.await;
            Ok(Box::new(()) as Box<dyn super::ToJs>)
        })
    })
}

crate::pooled_thread_local! {
    /// The task start that just ran is a listener's ([`listener_task`]):
    /// set as it returns, read and cleared right after by the core that
    /// ran it ([`take_listens`]), on the same thread in the same call. The
    /// core clears it before each start too, so a mark a start run
    /// elsewhere left is never another task's.
    static LISTENS: Cell<bool> = const { Cell::new(false) };
}

/// The start of a listener's task (`CallCx::listen`): as
/// [`started_task`]'s, and it says so once it started.
pub(crate) fn listener_task(work: impl Future<Output = ()> + 'static) -> super::TaskStart {
    let start = started_task(work);
    Box::new(move || {
        let future = start();
        LISTENS.with(|listens| listens.set(true));
        future
    })
}

/// Whether the task start that just ran was a listener's, clearing it.
pub(crate) fn take_listens() -> bool {
    LISTENS.with(|listens| listens.replace(false))
}

/// The VM a call comes from, as the host configured it: what the app may
/// do and where its files are. A parameter `sys: System` of a module
/// function or a class's member is not one JS passes: the call fills it
/// in (an `async` one when it is made, as its arguments are converted). A
/// host that configured nothing gives one that grants nothing.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct System {
    /// The capabilities: the app's declaration and the host's grant.
    pub access: Arc<Access>,
    /// The app's own data directory (`${dataDir}`), when the host has one.
    pub data_dir: Option<PathBuf>,
    /// Where the app's bundled (`asset:/…`) files are on disk, when the
    /// host has them in directories it can name: a packaged desktop app's
    /// own, beside the running runner. `process.run` of an `asset:/…`
    /// program resolves it through this; `None` on the web (the dev server
    /// serves the files over HTTP) and on iOS and Android, where a bundled
    /// file cannot run.
    pub asset_base: Option<crate::image::AssetBase>,
    /// The host's anchors of `${pluginDir}`, `${homeDir}` and `${cacheDir}`.
    pub paths: TrustedPaths,
    /// The VM's counts of limited resources.
    pub quotas: Quotas,
    /// The VM's own state of the runtime's modules (`process`'s children).
    pub locals: Locals,
    /// What the host does when the app asks to exit (`process.exit`);
    /// `None`: it installed nothing.
    pub exit: Option<Rc<dyn Fn(i32)>>,
    /// The host WebSocket transport, when the platform supplies one.
    pub websocket: Option<Arc<dyn crate::websocket::WebSocketTransport>>,
    /// The host virtual filesystem, confined to this app’s data directory.
    pub filesystem: Option<Arc<dyn crate::filesystem::FileSystem>>,
    /// The operating system the app runs on, as the host says.
    pub os: crate::platform::Os,
    /// Whether the platform puts images on the clipboard and reads them
    /// back; `None`: as NSH's own backend on [`Self::os`]
    /// ([`crate::platform::Environment::clipboard_images`]).
    pub clipboard_images: Option<bool>,
    /// Refuses the app's connections (`net` sockets and WebSockets, both
    /// APIs) before they reach the network: a test's, which reaches it
    /// only when the test asks (`nsh test`'s `network: "live"`). `None`:
    /// they connect. `fetch` goes through the host's network instead.
    pub refuse_connections: Option<RefuseConnections>,
    /// What `nsh/updater` runs on; `None`: the app does not update.
    pub updater: Option<Arc<dyn crate::runtime::UpdaterHost>>,
    /// The app's address, the core's own (`UrlScheme.url()`,
    /// [`Core::app_url_cell`](crate::Core::app_url_cell)).
    #[doc(hidden)]
    pub app_url: crate::url_scheme::AppUrlCell,
    /// The engine's shared media session snapshot (`MediaSession`,
    /// [`Core::media_session_cell`](crate::Core::media_session_cell)).
    #[doc(hidden)]
    pub media_session: crate::media_session::MediaSessionCell,
    /// What `//` media sources resolve against, the page's URL on the web
    /// ([`Access::media_url`]); `None`: such a source names no URL.
    pub base_url: Option<Arc<str>>,
}

/// What a host refuses the app's connections with
/// ([`System::refuse_connections`]): given what the app connects to (a
/// WebSocket's URL, a socket's `host:port`), the error its call fails
/// with.
pub type RefuseConnections = Arc<dyn Fn(&str) -> JsError + Send + Sync>;

impl System {
    /// The VM's capabilities and directories.
    pub fn new(
        access: Arc<Access>,
        data_dir: Option<PathBuf>,
        paths: TrustedPaths,
        quotas: Quotas,
    ) -> Self {
        Self {
            access,
            data_dir,
            asset_base: None,
            paths,
            quotas,
            locals: Locals::default(),
            exit: None,
            websocket: None,
            filesystem: None,
            os: crate::platform::Os::default(),
            clipboard_images: None,
            refuse_connections: None,
            updater: None,
            app_url: Default::default(),
            media_session: Default::default(),
            base_url: None,
        }
    }

    /// Whether the app may connect to `target` (a WebSocket's URL, a
    /// socket's `host:port`) as far as the host is concerned: the error
    /// [`System::refuse_connections`] gives, when the host set one. The
    /// app's capabilities are checked apart.
    pub fn check_connection(&self, target: &str) -> Result<(), JsError> {
        match &self.refuse_connections {
            Some(refuse) => Err(refuse(target)),
            None => Ok(()),
        }
    }

    /// The real path of the local file `path` names (absolute, or a
    /// placeholder path such as `${dataDir}/report.pdf`), checked as
    /// `fs/promises` reads it: within the roots `capabilities.fs.read`
    /// grants (the app's declaration and the host's grant), or a file the
    /// user pasted or dropped, its links resolved and still inside
    /// the root that grants it. For a module that hands a file the app
    /// names to the system or to another app (a share sheet, a print job,
    /// an upload), so the file is checked as the app's own reads are.
    ///
    /// Rejects as `fs/promises` would: `ERR_ACCESS_DENIED` for a path no
    /// grant covers or a link leading out of its root, `ENOENT` for one that
    /// does not exist, `EISDIR` for a folder (`EINVAL` for a FIFO or device),
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` where the app's
    /// files are not native files (the web) or the platform has no native
    /// filesystem.
    pub fn readable_file(&self, path: &str) -> Result<PathBuf, JsError> {
        crate::runtime::fs::readable_file(self, path)
    }

    /// Refuses the app's connections with what `refuse` gives
    /// ([`System::refuse_connections`]).
    pub fn with_refuse_connections(mut self, refuse: Option<RefuseConnections>) -> Self {
        self.refuse_connections = refuse;
        self
    }

    /// Uses the host WebSocket transport instead of the native stack.
    pub fn with_websocket(
        mut self,
        websocket: Option<Arc<dyn crate::websocket::WebSocketTransport>>,
    ) -> Self {
        self.websocket = websocket;
        self
    }

    /// Sets where the app's bundled (`asset:/…`) files are on disk, when
    /// the host has them in directories it can name (`process.run` of an
    /// `asset:/…` program resolves through this).
    pub fn with_asset_base(mut self, base: Option<crate::image::AssetBase>) -> Self {
        self.asset_base = base;
        self
    }

    /// Sets what `nsh/updater` runs on.
    pub fn with_updater(mut self, updater: Option<Arc<dyn crate::runtime::UpdaterHost>>) -> Self {
        self.updater = updater;
        self
    }

    /// Shares the core's address (`UrlScheme.url()`).
    #[doc(hidden)]
    pub fn with_app_url(mut self, app_url: crate::url_scheme::AppUrlCell) -> Self {
        self.app_url = app_url;
        self
    }

    #[doc(hidden)]
    pub fn with_media_session(
        mut self,
        media_session: crate::media_session::MediaSessionCell,
    ) -> Self {
        self.media_session = media_session;
        self
    }

    /// What `//` media sources resolve against ([`System::base_url`]).
    pub fn with_base_url(mut self, base_url: Option<Arc<str>>) -> Self {
        self.base_url = base_url;
        self
    }

    /// The host virtual filesystem the VM's storage runs on.
    pub fn with_filesystem(
        mut self,
        filesystem: Option<Arc<dyn crate::filesystem::FileSystem>>,
    ) -> Self {
        self.filesystem = filesystem;
        self
    }

    /// The operating system the app runs on.
    pub fn with_os(mut self, os: crate::platform::Os) -> Self {
        self.os = os;
        self
    }

    /// Whether the platform puts images on the clipboard; `None`: as NSH's
    /// own backend on the OS
    /// ([`crate::platform::Environment::clipboard_images`]).
    pub fn with_clipboard_images(mut self, clipboard_images: Option<bool>) -> Self {
        self.clipboard_images = clipboard_images;
        self
    }

    /// The VM's state of the runtime modules, kept with it.
    pub fn with_locals(mut self, locals: Locals) -> Self {
        self.locals = locals;
        self
    }

    /// What the host does with an exit request.
    pub fn with_exit(mut self, exit: Option<Rc<dyn Fn(i32)>>) -> Self {
        self.exit = exit;
        self
    }
}

/// One VM's state of a runtime module (a [`Locals`] entry): made on first
/// use, closed when the VM goes.
pub trait Local: Default + 'static {
    /// Ends what the state owns, before the VM's callbacks go (children
    /// killed, connections closed). Runs once.
    fn close(&self) {}
}

type Entry = (TypeId, Rc<dyn Any>, fn(&dyn Any));

/// One VM's states of the runtime modules ([`Local`]), one per type: the
/// host keeps one per VM, hands it to every [`System`] and closes it when
/// the VM goes.
#[derive(Clone, Default)]
pub struct Locals(Rc<RefCell<Vec<Entry>>>);

impl Locals {
    /// The VM's `T`, made the first time.
    pub fn get<T: Local>(&self) -> Rc<T> {
        let id = TypeId::of::<T>();
        if let Some((_, local, _)) = self.0.borrow().iter().find(|(t, ..)| *t == id) {
            return local
                .clone()
                .downcast()
                .expect("the type it is filed under");
        }
        let local = Rc::new(T::default());
        let close: fn(&dyn Any) = |local| {
            if let Some(local) = local.downcast_ref::<T>() {
                local.close();
            }
        };
        self.0.borrow_mut().push((id, local.clone(), close));
        local
    }

    /// Closes every state, in the order they were made, and forgets them
    /// (the host, when its VM goes).
    pub fn close_all(&self) {
        let locals = std::mem::take(&mut *self.0.borrow_mut());
        for (_, local, close) in &locals {
            close(&**local);
        }
    }
}

/// What a call that is not `async` can do beyond computing (a parameter
/// `cx: CallCx`, filled in by the call): start a task of the core, and tie
/// work to what owns the call in JS. Only in the call: it borrows it.
#[derive(Clone, Copy)]
pub struct CallCx<'a> {
    host: &'a dyn JsHost,
}

impl<'a> CallCx<'a> {
    #[doc(hidden)]
    pub fn new(host: &'a dyn JsHost) -> Self {
        Self { host }
    }

    /// Runs `work` as a task of the core, started in order with what JS
    /// sent before this call (nothing waits for it). Until it ends the app
    /// is busy with it, as with an `async` call it has not answered.
    pub fn start(&self, work: impl Future<Output = ()> + 'static) {
        self.host.start_task(started_task(work));
    }

    /// Runs `work` as [`CallCx::start`] does, for a listener's loop: work
    /// that waits for events for the VM's life (`Storage.on`'s,
    /// `UrlScheme.on`'s). The app is not busy with it: it can be idle
    /// while it waits (`Core::async_calls_pending`).
    pub(crate) fn listen(&self, work: impl Future<Output = ()> + 'static) {
        self.host.start_task(listener_task(work));
    }

    /// Runs `f` when what owns the call in JS goes: the reactive owner it
    /// runs under, or the module's run under hot reload (otherwise when the
    /// VM goes, as everything else does). [`Cleanup::release`] unregisters
    /// it once what it undoes ended by itself, so an owner that lives long
    /// does not collect them.
    pub fn on_cleanup(&self, f: impl FnOnce() + 'static) -> Cleanup {
        Cleanup(Some(self.host.on_cleanup(Box::new(f))))
    }
}

/// A cleanup [`CallCx::on_cleanup`] registered. Dropping it keeps the
/// cleanup registered.
pub struct Cleanup(Option<Box<dyn FnOnce()>>);

impl Cleanup {
    /// Unregisters the cleanup without running it (a no-op once it ran).
    pub fn release(mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

impl fmt::Debug for Cleanup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cleanup")
    }
}

/// What stops something JS started, returned to JS as a function that
/// stops it (`() => void`): what every `on(…)` of Rust returns. It runs
/// once, when JS calls the function or when what owns the call in JS goes
/// (the reactive owner it runs under, or the module's run under hot
/// reload; [`CallCx::on_cleanup`]), whichever comes first, so a listener a
/// component adds goes with the component. Returned from a synchronous
/// call: a task's or an op's result reaches JS when nothing owns the call.
/// What `f` holds stays alive as long as the JS function does, so it holds
/// instances weakly. Dropped on the Rust side without ever reaching JS, it
/// stops when it goes ([`Drop`]), so a Rust owner needs no wrapper.
#[derive(Default)]
#[non_exhaustive]
pub struct Stop {
    run: Rc<StopOnce>,
}

/// What a [`Stop`] runs, until it ran.
type StopOnce = RefCell<Option<Box<dyn FnOnce()>>>;

impl Stop {
    /// Stops with `f`.
    pub fn new(f: impl FnOnce() + 'static) -> Self {
        Self {
            run: Rc::new(RefCell::new(Some(Box::new(f)))),
        }
    }

    fn run(run: &StopOnce) {
        // Taken before it runs: what it does may call the function again.
        let f = run.borrow_mut().take();
        if let Some(f) = f {
            f();
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        // Only as the last handle: once converted to JS, the stop function
        // and the cleanup closure hold clones and own running it, so dropping
        // this handle (including at the end of `into_js`) must not.
        if Rc::strong_count(&self.run) == 1 {
            Self::run(&self.run);
        }
    }
}

impl fmt::Debug for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Stop")
    }
}

impl Ret for Stop {
    fn ts_type(_types: &mut super::TsTypes) -> String {
        "() => void".into()
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<super::JsOwned<'a>, super::PropError> {
        // Cloned, not moved: `Stop` implements `Drop`, and the clone the stop
        // function and the cleanup closure take keeps this handle's drop (at
        // the end of this call) from running the cleanup itself.
        let run = self.run.clone();
        let release = host.on_cleanup(Box::new({
            let run = run.clone();
            move || Self::run(&run)
        }));
        let release = RefCell::new(Some(release));
        let stop = host.new_function(Box::new(move || {
            // Unregistered first: an owner that lives long does not
            // collect stopped listeners.
            let release = release.borrow_mut().take();
            if let Some(release) = release {
                release();
            }
            Self::run(&run);
        }))?;
        Ok(super::JsOwned::new(host, stop))
    }
}

impl fmt::Debug for System {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("System")
            .field("data_dir", &self.data_dir)
            .field("os", &self.os)
            .field("clipboard_images", &self.clipboard_images)
            .finish_non_exhaustive()
    }
}

/// One VM's counts of limited resources (open sockets, bytes of file data
/// in flight, ...), by kind: a host keeps one per VM and hands it to every
/// [`System`].
#[derive(Clone, Default)]
pub struct Quotas(Rc<RefCell<FxHashMap<&'static str, usize>>>);

impl Quotas {
    /// Takes one `kind` when fewer than `max` are held; dropping the
    /// [`Held`] gives it back.
    pub fn take(&self, kind: &'static str, max: usize) -> Option<Held> {
        self.reserve(kind, 1, max)
    }

    /// Takes `amount` of `kind` (bytes, ...) when the held total stays at
    /// most `max`; dropping the [`Held`] gives them back.
    pub fn reserve(&self, kind: &'static str, amount: usize, max: usize) -> Option<Held> {
        let mut counts = self.0.borrow_mut();
        let count = counts.entry(kind).or_default();
        let total = count.checked_add(amount).filter(|&total| total <= max)?;
        *count = total;
        Some(Held {
            quotas: self.clone(),
            kind,
            amount,
        })
    }

    /// How many `kind` are held.
    pub fn held(&self, kind: &'static str) -> usize {
        self.0.borrow().get(kind).copied().unwrap_or(0)
    }
}

/// Resources of a [`Quotas`] kind (one, or an amount), given back when
/// dropped.
pub struct Held {
    quotas: Quotas,
    kind: &'static str,
    amount: usize,
}

impl Held {
    /// How much it holds.
    pub fn amount(&self) -> usize {
        self.amount
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(count) = self.quotas.0.borrow_mut().get_mut(self.kind) {
            *count -= self.amount;
        }
    }
}

impl fmt::Debug for Held {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Held({} {})", self.amount, self.kind)
    }
}

/// Work a function or member that is not `async` starts in the JS call
/// and finishes as a task of the core: JS gets a promise of `T`. What the
/// call refuses before returning it (an argument, a grant, a quota)
/// rejects the promise, as the task's `Err` does
/// (a [`JsError`] with its class and properties, any other error as an
/// `Error` with its message). TS: `Promise<T>`.
#[must_use = "the work runs only when the call returns it"]
pub struct Later<T>(Pin<Box<dyn Future<Output = Result<T, Thrown>>>>);

impl<T: Ret + 'static> Later<T> {
    /// The task's work: its value, or what the promise rejects with.
    pub fn new<E: IntoThrown>(work: impl Future<Output = Result<T, E>> + 'static) -> Self {
        Self(Box::pin(async move {
            work.await.map_err(IntoThrown::into_thrown)
        }))
    }

    pub(crate) fn into_future(self) -> ModuleFuture {
        Box::pin(async move {
            let result: JsResult = match self.0.await {
                Ok(v) => Ok(v.boxed()),
                Err(e) => Err(e),
            };
            result
        })
    }
}

impl<T> fmt::Debug for Later<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Later")
    }
}

/// An error of a chosen JS class: what `Result<T, JsError>` throws, and
/// what a [`Later`] task's `Err(JsError)` rejects with (any other error
/// type is an `Error` with its message). [`JsError::with_code`] and
/// [`JsError::with`] give it properties, as Node's errors have
/// (`error.code === "ENOENT"`; TS: `Error & { code?: string }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsError {
    /// A `TypeError`: the call was not allowed or its value is wrong.
    Type(String),
    /// A `RangeError`: a value past a limit.
    Range(String),
    /// An `Error`.
    Error(String),
    /// One of those with properties.
    Fields(Box<ErrorFields>),
}

/// The JS class of an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// `TypeError`.
    Type,
    /// `RangeError`.
    Range,
    /// `Error`.
    Error,
}

/// An error with properties beside its message ([`JsError::Fields`],
/// [`Thrown::Fields`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorFields {
    /// Its class.
    pub class: ErrorClass,
    /// Its message.
    pub message: String,
    /// Its properties, in order (`code`, `syscall`, `path`, `errno`, ...).
    pub fields: Vec<(&'static str, JsonValue)>,
}

impl ErrorFields {
    fn of(class: ErrorClass, message: String) -> Self {
        Self {
            class,
            message,
            fields: Vec::new(),
        }
    }

    /// Property `key`, if it has one.
    pub fn field(&self, key: &str) -> Option<&JsonValue> {
        self.fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }
}

impl JsError {
    /// The error with property `key` set to `value` (replacing one of the
    /// same name).
    pub fn with(self, key: &'static str, value: impl Into<JsonValue>) -> Self {
        let mut fields = match self {
            JsError::Type(m) => ErrorFields::of(ErrorClass::Type, m),
            JsError::Range(m) => ErrorFields::of(ErrorClass::Range, m),
            JsError::Error(m) => ErrorFields::of(ErrorClass::Error, m),
            JsError::Fields(f) => *f,
        };
        fields.fields.retain(|(k, _)| *k != key);
        fields.fields.push((key, value.into()));
        JsError::Fields(Box::new(fields))
    }

    /// The error with Node's `code` (`"ENOENT"`).
    pub fn with_code(self, code: &str) -> Self {
        self.with("code", code)
    }

    /// What a call the app's capabilities do not grant fails with, as
    /// Node's permission model: an `Error` with `code`
    /// [`codes::ACCESS_DENIED`], `permission` (the capability: `"fs"`,
    /// `"network"`, `"clipboard"`, ...) and `resource` (the path, URL or
    /// name asked for; `""` when the capability has none).
    pub fn access_denied(
        message: impl Into<String>,
        permission: &str,
        resource: impl Into<String>,
    ) -> Self {
        JsError::Error(message.into())
            .with_code(codes::ACCESS_DENIED)
            .with("permission", permission)
            .with("resource", resource.into())
    }

    /// Its message.
    pub fn message(&self) -> &str {
        match self {
            JsError::Type(m) | JsError::Range(m) | JsError::Error(m) => m,
            JsError::Fields(f) => &f.message,
        }
    }

    /// Its `code`, if it has one.
    pub fn code(&self) -> Option<&str> {
        match self {
            JsError::Fields(f) => f.field("code").and_then(JsonValue::as_str),
            _ => None,
        }
    }
}

/// The `code`s of the errors NSH's calls fail with besides an I/O
/// error's (`ENOENT`, `EACCES`, ...: [`io_code`]). Apps branch on them; the
/// messages are for people and may change.
pub mod codes {
    /// The app's capabilities do not grant the call
    /// ([`super::JsError::access_denied`]; Node's permission model's).
    pub const ACCESS_DENIED: &str = "ERR_ACCESS_DENIED";
    /// The platform the app runs on has no such feature (Node's).
    pub const UNAVAILABLE: &str = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
    /// A quota of the runtime is used up: calls waiting at once, open
    /// sockets, storage.
    pub const QUOTA_EXCEEDED: &str = "ERR_NSH_QUOTA_EXCEEDED";
    /// The call ran out of time.
    pub const TIMED_OUT: &str = "ETIMEDOUT";
    /// The embedding app answered a `host.call` with an error (its handler
    /// failed, or it handles no such name); the message is the host's.
    pub const HOST_ERROR: &str = "ERR_NSH_HOST_ERROR";
    /// The updater has no downloaded archive for the selected app update
    /// or no downloaded package to restart into.
    pub const UPDATE_NOT_DOWNLOADED: &str = "ERR_NSH_UPDATE_NOT_DOWNLOADED";
    /// Android's "Install unknown apps" permission (`REQUEST_INSTALL_PACKAGES`)
    /// was not granted, so the downloaded APK could not be handed to the
    /// system package installer.
    pub const UPDATE_PERMISSION_REQUIRED: &str = "ERR_NSH_UPDATE_PERMISSION_REQUIRED";
    /// A web view's script failed: it threw, its Promise rejected, its
    /// result is not JSON, or the page runs no scripts (`evaluate`).
    pub const WEBVIEW_SCRIPT: &str = "ERR_NSH_WEBVIEW_SCRIPT";
    /// A web view's `evaluate` was given up before its script answered:
    /// the page navigated, the web view went away or its web content
    /// process ended.
    pub const WEBVIEW_ABORTED: &str = "ERR_NSH_WEBVIEW_ABORTED";
    /// A web view's web content process ended (it crashed, or the system
    /// reclaimed its memory): the web view shows no page until the app
    /// reloads it or gives it a page (a web view's `onError`).
    pub const WEBVIEW_TERMINATED: &str = "ERR_NSH_WEBVIEW_TERMINATED";
    /// A download could not be owned: its response is gone and the
    /// platform cannot reproduce it (`WebDownloadSource::None`), so
    /// neither the app nor the platform can write it.
    pub const DOWNLOAD_DISCARDED: &str = "ERR_NSH_DOWNLOAD_DISCARDED";
    /// A download's destination was refused: not an absolute path, a
    /// missing parent, a directory, a file that appeared, or an unwritable
    /// private staging directory.
    pub const DOWNLOAD_DESTINATION: &str = "ERR_NSH_DOWNLOAD_DESTINATION";
    /// A download's transfer failed in the network or the engine.
    pub const DOWNLOAD_NETWORK: &str = "ERR_NSH_DOWNLOAD_NETWORK";
    /// A download wrote a different number of bytes than its declared
    /// size.
    pub const DOWNLOAD_SIZE: &str = "ERR_NSH_DOWNLOAD_SIZE";
    /// A download decision is not valid now: it was already decided,
    /// finished or cancelled, or names no download.
    pub const DOWNLOAD_STATE: &str = "ERR_NSH_DOWNLOAD_STATE";
}

/// An I/O error as Node reports it: `Error` with the message and the
/// `code` of its kind or OS error (`ENOENT`, `EACCES`, ...; none when it
/// has no name).
impl From<std::io::Error> for JsError {
    fn from(error: std::io::Error) -> Self {
        let message = error.to_string();
        match io_code(&error) {
            Some(code) => JsError::Error(message).with_code(code),
            None => JsError::Error(message),
        }
    }
}

/// Node's code of I/O error `error`: its OS error's name when it has one,
/// else its kind's.
pub fn io_code(error: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind as K;
    #[cfg(unix)]
    if let Some(code) = error.raw_os_error().and_then(errno_name) {
        return Some(code);
    }
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error().and_then(win32_error_name) {
        return Some(code);
    }
    Some(match error.kind() {
        K::NotFound => "ENOENT",
        K::PermissionDenied => "EACCES",
        K::AlreadyExists => "EEXIST",
        K::NotADirectory => "ENOTDIR",
        K::IsADirectory => "EISDIR",
        K::DirectoryNotEmpty => "ENOTEMPTY",
        K::InvalidFilename => "ENAMETOOLONG",
        K::ReadOnlyFilesystem => "EROFS",
        K::CrossesDevices => "EXDEV",
        K::StorageFull => "ENOSPC",
        K::QuotaExceeded => "EDQUOT",
        K::FileTooLarge => "EFBIG",
        K::ResourceBusy => "EBUSY",
        K::ExecutableFileBusy => "ETXTBSY",
        K::Deadlock => "EDEADLK",
        K::TooManyLinks => "EMLINK",
        K::ArgumentListTooLong => "E2BIG",
        K::Interrupted => "EINTR",
        K::WouldBlock => "EAGAIN",
        K::TimedOut => "ETIMEDOUT",
        K::BrokenPipe => "EPIPE",
        K::ConnectionRefused => "ECONNREFUSED",
        K::ConnectionReset => "ECONNRESET",
        K::ConnectionAborted => "ECONNABORTED",
        K::NotConnected => "ENOTCONN",
        K::AddrInUse => "EADDRINUSE",
        K::AddrNotAvailable => "EADDRNOTAVAIL",
        K::HostUnreachable => "EHOSTUNREACH",
        K::NetworkUnreachable => "ENETUNREACH",
        K::NetworkDown => "ENETDOWN",
        K::InvalidInput => "EINVAL",
        K::Unsupported => "ENOTSUP",
        K::OutOfMemory => "ENOMEM",
        _ => return None,
    })
}

/// The name of Unix error number `errno`, for the ones a file, process or
/// socket call gives that no [`std::io::ErrorKind`] names (`ELOOP`).
#[cfg(unix)]
fn errno_name(errno: i32) -> Option<&'static str> {
    let names: &[(i32, &str)] = &[
        (libc::ENOENT, "ENOENT"),
        (libc::EACCES, "EACCES"),
        (libc::EPERM, "EPERM"),
        (libc::EEXIST, "EEXIST"),
        (libc::ENOTDIR, "ENOTDIR"),
        (libc::EISDIR, "EISDIR"),
        (libc::ENOTEMPTY, "ENOTEMPTY"),
        (libc::ELOOP, "ELOOP"),
        (libc::ENAMETOOLONG, "ENAMETOOLONG"),
        (libc::EBADF, "EBADF"),
        (libc::EBUSY, "EBUSY"),
        (libc::EINVAL, "EINVAL"),
        (libc::EIO, "EIO"),
        (libc::EMFILE, "EMFILE"),
        (libc::ENFILE, "ENFILE"),
        (libc::ENOSPC, "ENOSPC"),
        (libc::EROFS, "EROFS"),
        (libc::EXDEV, "EXDEV"),
        (libc::EAGAIN, "EAGAIN"),
        (libc::ENXIO, "ENXIO"),
        (libc::ETXTBSY, "ETXTBSY"),
        (libc::EFBIG, "EFBIG"),
        (libc::EMLINK, "EMLINK"),
        (libc::EPIPE, "EPIPE"),
        (libc::ENOEXEC, "ENOEXEC"),
    ];
    names
        .iter()
        .find(|(n, _)| *n == errno)
        .map(|(_, name)| *name)
}

/// The Node name of Windows error code `error`, for the ones a file, process
/// or socket call gives that no matched [`std::io::ErrorKind`] names (`ELOOP`,
/// `EMFILE`, `EBADF`, `ENOEXEC`, sharing violations, `EPERM`).
#[cfg(windows)]
fn win32_error_name(error: i32) -> Option<&'static str> {
    use windows_sys::Win32::{Foundation as F, Networking::WinSock as W};

    let code = u32::try_from(error).ok()?;
    Some(match code {
        F::ERROR_CANT_RESOLVE_FILENAME => "ELOOP",
        F::ERROR_TOO_MANY_OPEN_FILES | F::ERROR_NO_MORE_SEARCH_HANDLES => "EMFILE",
        F::ERROR_INVALID_HANDLE => "EBADF",
        F::ERROR_BAD_EXE_FORMAT
        | F::ERROR_INVALID_EXE_SIGNATURE
        | F::ERROR_EXE_MARKED_INVALID
        | F::ERROR_EXE_MACHINE_TYPE_MISMATCH => "ENOEXEC",
        F::ERROR_SHARING_VIOLATION
        | F::ERROR_LOCK_VIOLATION
        | F::ERROR_CURRENT_DIRECTORY
        | F::ERROR_DRIVE_LOCKED
        | F::ERROR_BUSY_DRIVE
        | F::ERROR_PIPE_BUSY
        | F::ERROR_OPEN_FILES
        | F::ERROR_ACTIVE_CONNECTIONS
        | F::ERROR_DEVICE_IN_USE => "EBUSY",
        F::ERROR_PRIVILEGE_NOT_HELD | F::ERROR_CANNOT_MAKE | F::ERROR_NOT_OWNER => "EPERM",
        F::ERROR_INVALID_ACCESS | F::ERROR_NETWORK_ACCESS_DENIED | F::ERROR_CANT_ACCESS_FILE => {
            "EACCES"
        }
        F::ERROR_NO_MORE_FILES
        | F::ERROR_MOD_NOT_FOUND
        | F::ERROR_PROC_NOT_FOUND
        | F::ERROR_ENVVAR_NOT_FOUND => "ENOENT",
        F::ERROR_PIPE_NOT_CONNECTED => "EPIPE",
        F::ERROR_NOT_SUPPORTED | F::ERROR_SYMLINK_NOT_SUPPORTED => "ENOTSUP",
        F::ERROR_FILE_INVALID => "ENXIO",
        _ => match error {
            W::WSAELOOP => "ELOOP",
            W::WSAEMFILE => "EMFILE",
            W::WSAEBADF => "EBADF",
            W::WSAENAMETOOLONG => "ENAMETOOLONG",
            W::WSAEOPNOTSUPP => "ENOTSUP",
            W::WSAEINTR => "EINTR",
            _ => return None,
        },
    })
}

/// What an `Err` of a synchronous call throws: an `Error` with its message
/// for any [`fmt::Display`] error, the chosen class for a [`JsError`].
pub trait IntoThrown {
    /// The exception.
    fn into_thrown(self) -> Thrown;
}

impl<E: fmt::Display> IntoThrown for E {
    fn into_thrown(self) -> Thrown {
        Thrown::Error(self.to_string())
    }
}

impl IntoThrown for JsError {
    fn into_thrown(self) -> Thrown {
        match self {
            JsError::Type(m) => Thrown::Type(m),
            JsError::Range(m) => Thrown::Range(m),
            JsError::Error(m) => Thrown::Error(m),
            JsError::Fields(f) => Thrown::Fields(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        JsonValue,
        element::{JsValue, Registry, declarations, json_host},
        prelude::*,
    };

    #[module]
    struct Files;

    #[module(flat)]
    impl Files {
        /// Reads `path` later.
        pub(crate) fn read(path: String, sys: System) -> Result<Later<Vec<u8>>, JsError> {
            let _ = (path, sys);
            Ok(Later::new(async { Ok::<_, String>(vec![1]) }))
        }

        /// Writes `bytes`, at once.
        pub(crate) fn write(sys: System, bytes: Vec<u8>) -> u32 {
            let _ = sys;
            bytes.len() as u32
        }

        /// Starts a task, tied to the call's owner.
        pub(crate) fn watch(path: String, cx: CallCx<'_>) {
            cx.on_cleanup(move || drop(path));
            cx.start(async {});
        }

        /// Listens until the returned function is called.
        pub(crate) fn listen() -> Stop {
            Stop::new(|| {})
        }

        /// Where the files are.
        #[getter]
        pub(crate) fn root(sys: System) -> Option<String> {
            sys.data_dir.map(|d| d.display().to_string())
        }
    }

    #[class]
    struct Handle;

    #[class]
    impl Handle {
        /// Its next bytes, later.
        pub(crate) fn next(&self, sys: System, size: Option<u32>) -> Later<Option<Vec<u8>>> {
            let _ = (sys, size);
            Later::new(async { Ok::<_, String>(None) })
        }

        /// Itself, for chaining.
        #[overload(fn(event: String, #[args(index, label)] f: Callback<(u32, String)>) -> Instance<Handle>)]
        pub(crate) fn on(this: Instance<Self>, event: String, cx: CallCx<'_>) -> Instance<Self> {
            let _ = (event, cx);
            this
        }
    }

    #[test]
    fn bytes_are_uint8_arrays_tasks_promises_and_the_system_no_parameter() {
        let mut registry = Registry::ui_set("test/system");
        registry.module::<Files>().class::<Handle>();
        let d = declarations(&registry, &[]);
        assert!(
            d.contains("function read(path: string): Promise<Uint8Array>;"),
            "{d}"
        );
        assert!(
            d.contains("function write(bytes: Uint8Array): number;"),
            "{d}"
        );
        assert!(
            d.contains("next(size?: number | null): Promise<Uint8Array | null>;"),
            "{d}"
        );
        assert!(d.contains("function watch(path: string): void;"), "{d}");
        assert!(d.contains("function listen(): () => void;"), "{d}");
        assert!(
            d.contains("  on(event: string, f: (index: number, label: string) => void): Handle;"),
            "{d}"
        );
        // A getter is no flat export.
        assert!(!d.contains("function root"), "{d}");
    }

    #[test]
    fn bytes_convert_from_and_to_js() {
        let host = json_host::JsonHost::default();
        let raw = host.value(serde_json::json!([0, 7, 255]));
        let bytes = <Vec<u8>>::from_js(crate::element::JsIn::new(&host, raw)).unwrap();
        assert_eq!(bytes, [0, 7, 255]);
        let out = bytes.to_js(&host).unwrap();
        assert_eq!(host.read(out), Some(serde_json::json!([0, 7, 255])));
        let bad = host.value(JsonValue::from("x"));
        assert!(<Vec<u8>>::from_js(crate::element::JsIn::new(&host, bad)).is_err());
    }

    #[test]
    fn a_stop_is_a_function_that_runs_once() {
        use crate::element::Ret;
        let host = json_host::JsonHost::default();
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        let stop = Stop::new({
            let runs = runs.clone();
            move || runs.set(runs.get() + 1)
        });
        let f = stop.into_js(&host).unwrap().into_raw();
        assert_eq!(
            crate::element::JsHost::kind(&host, f),
            crate::element::JsKind::Function
        );
        assert_eq!(runs.get(), 0);
        host.call(f);
        host.call(f);
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn dropping_a_stop_runs_it_once_on_the_rust_side() {
        let runs = std::rc::Rc::new(std::cell::Cell::new(0));
        let stop = Stop::new({
            let runs = runs.clone();
            move || runs.set(runs.get() + 1)
        });
        assert_eq!(runs.get(), 0);
        drop(stop);
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn a_default_stop_drops_without_running() {
        let stop = Stop::default();
        drop(stop);
    }

    #[derive(Debug, JsObject)]
    #[prop(exact)]
    struct Options {
        recursive: Option<bool>,
        #[prop(skip_none)]
        note: Option<String>,
    }

    #[test]
    fn times_are_dates_and_exact_objects_refuse_other_keys() {
        let host = json_host::JsonHost::default();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1500);
        let out = time.to_js(&host).unwrap();
        assert_eq!(host.read(out), Some(serde_json::json!({ "$date": 1500.0 })));
        let date = host.value(serde_json::json!({ "$date": -250.0 }));
        let back = std::time::SystemTime::from_js(crate::element::JsIn::new(&host, date)).unwrap();
        assert_eq!(
            std::time::UNIX_EPOCH
                .duration_since(back)
                .unwrap()
                .as_millis(),
            250
        );
        let options = host.value(serde_json::json!({ "recursive": true }));
        let options = Options::from_js(crate::element::JsIn::new(&host, options)).unwrap();
        assert_eq!(options.recursive, Some(true));
        let shown = Options {
            recursive: None,
            note: None,
        }
        .to_js(&host)
        .unwrap();
        assert_eq!(
            host.read(shown),
            Some(serde_json::json!({ "recursive": null }))
        );
        let typo = host.value(serde_json::json!({ "recursive": true, "typo": 1 }));
        let error = Options::from_js(crate::element::JsIn::new(&host, typo)).unwrap_err();
        assert_eq!(error.0, "unknown field `typo`");
    }

    #[test]
    fn errors_carry_node_s_codes_thrown_and_rejected() {
        use super::{ErrorClass, JsError, io_code};
        use crate::element::{IntoThrown, Thrown};
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(io_code(&missing), Some("ENOENT"));
        #[cfg(unix)]
        assert_eq!(
            io_code(&std::io::Error::from_raw_os_error(libc::ELOOP)),
            Some("ELOOP")
        );
        #[cfg(windows)]
        assert_eq!(
            io_code(&std::io::Error::from_raw_os_error(
                windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME as i32
            )),
            Some("ELOOP")
        );
        assert_eq!(io_code(&std::io::Error::other("x")), None);
        let error = JsError::Type("denied".into())
            .with_code("EPERM")
            .with_code("EACCES")
            .with("path", "a.txt");
        assert_eq!((error.message(), error.code()), ("denied", Some("EACCES")));
        let Thrown::Fields(fields) = error.clone().into_thrown() else {
            panic!("fields go with the error");
        };
        assert_eq!(fields.class, ErrorClass::Type);
        assert_eq!(fields.fields.len(), 2);
        assert_eq!(JsError::from(missing).code(), Some("ENOENT"));
        // A task's `Err(JsError)` rejects with the same.
        let later = super::Later::<u32>::new(async { Err::<u32, _>(error) });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let Err(Thrown::Fields(rejected)) = runtime.block_on(later.into_future()) else {
            panic!("a rejection with fields");
        };
        assert_eq!(rejected.field("path"), Some(&serde_json::json!("a.txt")));
        // Any other error rejects with its message.
        let later = super::Later::<u32>::new(async { Err::<u32, _>("plain") });
        assert!(matches!(
            runtime.block_on(later.into_future()),
            Err(Thrown::Error(m)) if m == "plain"
        ));
    }

    #[test]
    fn quotas_count_what_is_held() {
        let quotas = super::Quotas::default();
        let a = quotas.take("k", 2).unwrap();
        let _b = quotas.take("k", 2).unwrap();
        assert!(quotas.take("k", 2).is_none());
        drop(a);
        assert_eq!(quotas.held("k"), 1);
        assert!(quotas.take("other", 1).is_some());
    }

    #[test]
    fn quotas_reserve_amounts_up_to_their_limit() {
        let quotas = super::Quotas::default();
        let a = quotas.reserve("bytes", 40, 64).unwrap();
        assert!(quotas.reserve("bytes", 25, 64).is_none());
        let b = quotas.reserve("bytes", 24, 64).unwrap();
        assert_eq!((quotas.held("bytes"), a.amount()), (64, 40));
        assert!(quotas.reserve("bytes", usize::MAX, usize::MAX).is_none());
        drop(a);
        assert_eq!(quotas.held("bytes"), 24);
        drop(b);
        assert!(quotas.reserve("bytes", 64, 64).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn windows_raw_os_errors_map_to_node_codes() {
        use std::os::windows::fs::OpenOptionsExt;

        use windows_sys::Win32::{Foundation as F, Networking::WinSock as W};

        use super::io_code;

        let win32_cases = [
            (F::ERROR_CANT_RESOLVE_FILENAME, "ELOOP"),
            (F::ERROR_TOO_MANY_OPEN_FILES, "EMFILE"),
            (F::ERROR_NO_MORE_SEARCH_HANDLES, "EMFILE"),
            (F::ERROR_INVALID_HANDLE, "EBADF"),
            (F::ERROR_BAD_EXE_FORMAT, "ENOEXEC"),
            (F::ERROR_INVALID_EXE_SIGNATURE, "ENOEXEC"),
            (F::ERROR_EXE_MARKED_INVALID, "ENOEXEC"),
            (F::ERROR_EXE_MACHINE_TYPE_MISMATCH, "ENOEXEC"),
            (F::ERROR_SHARING_VIOLATION, "EBUSY"),
            (F::ERROR_LOCK_VIOLATION, "EBUSY"),
            (F::ERROR_CURRENT_DIRECTORY, "EBUSY"),
            (F::ERROR_DRIVE_LOCKED, "EBUSY"),
            (F::ERROR_BUSY_DRIVE, "EBUSY"),
            (F::ERROR_PIPE_BUSY, "EBUSY"),
            (F::ERROR_OPEN_FILES, "EBUSY"),
            (F::ERROR_ACTIVE_CONNECTIONS, "EBUSY"),
            (F::ERROR_DEVICE_IN_USE, "EBUSY"),
            (F::ERROR_PRIVILEGE_NOT_HELD, "EPERM"),
            (F::ERROR_CANNOT_MAKE, "EPERM"),
            (F::ERROR_NOT_OWNER, "EPERM"),
            (F::ERROR_INVALID_ACCESS, "EACCES"),
            (F::ERROR_NETWORK_ACCESS_DENIED, "EACCES"),
            (F::ERROR_CANT_ACCESS_FILE, "EACCES"),
            // Standard `ErrorKind::PermissionDenied` mapping stays `EACCES`.
            (F::ERROR_ACCESS_DENIED, "EACCES"),
            (F::ERROR_NO_MORE_FILES, "ENOENT"),
            (F::ERROR_MOD_NOT_FOUND, "ENOENT"),
            (F::ERROR_PROC_NOT_FOUND, "ENOENT"),
            (F::ERROR_ENVVAR_NOT_FOUND, "ENOENT"),
            (F::ERROR_PIPE_NOT_CONNECTED, "EPIPE"),
            (F::ERROR_NOT_SUPPORTED, "ENOTSUP"),
            (F::ERROR_SYMLINK_NOT_SUPPORTED, "ENOTSUP"),
            (F::ERROR_FILE_INVALID, "ENXIO"),
        ];
        for (raw, expected) in win32_cases {
            let error = std::io::Error::from_raw_os_error(raw as i32);
            assert_eq!(io_code(&error), Some(expected), "win32 code {raw}");
        }

        let wsa_cases = [
            (W::WSAELOOP, "ELOOP"),
            (W::WSAEMFILE, "EMFILE"),
            (W::WSAEBADF, "EBADF"),
            (W::WSAENAMETOOLONG, "ENAMETOOLONG"),
            (W::WSAEOPNOTSUPP, "ENOTSUP"),
            (W::WSAEINTR, "EINTR"),
        ];
        for (raw, expected) in wsa_cases {
            let error = std::io::Error::from_raw_os_error(raw);
            assert_eq!(io_code(&error), Some(expected), "wsa code {raw}");
        }

        assert_eq!(io_code(&std::io::Error::from_raw_os_error(-1)), None);
        assert_eq!(io_code(&std::io::Error::from_raw_os_error(999_999)), None);

        // Real OS sharing violation (`ERROR_SHARING_VIOLATION` -> `EBUSY`).
        let pid = std::process::id();
        let locked_path = std::env::temp_dir().join(format!("nsh-io-code-busy-{pid}.tmp"));
        let locked = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked_path)
            .unwrap();
        let busy_err = std::fs::File::open(&locked_path).unwrap_err();
        drop(locked);
        let _ = std::fs::remove_file(&locked_path);
        assert_eq!(
            busy_err.raw_os_error(),
            Some(F::ERROR_SHARING_VIOLATION as i32)
        );
        assert_eq!(io_code(&busy_err), Some("EBUSY"));

        // Real OS bad executable (`ERROR_BAD_EXE_FORMAT` or
        // `ERROR_EXE_MACHINE_TYPE_MISMATCH` -> `ENOEXEC`).
        let bad_exe = std::env::temp_dir().join(format!("nsh-io-code-bad-{pid}.exe"));
        std::fs::write(&bad_exe, b"not a valid pe\n").unwrap();
        let exec_err = std::process::Command::new(&bad_exe).spawn().unwrap_err();
        let _ = std::fs::remove_file(&bad_exe);
        assert!(
            matches!(
                exec_err.raw_os_error(),
                Some(code)
                    if code == F::ERROR_BAD_EXE_FORMAT as i32
                        || code == F::ERROR_EXE_MACHINE_TYPE_MISMATCH as i32
            ),
            "unexpected raw os error: {:?}",
            exec_err.raw_os_error()
        );
        assert_eq!(io_code(&exec_err), Some("ENOEXEC"));
    }
}
