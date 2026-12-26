//! The image loader the native backends share (L1–L3 of
//! `docs/dev/image-loading-design.md`): where an image's bytes are, one load
//! per source in flight, the pools that read and decode them, and the small
//! cache of encoded bytes.
//!
//! - **Locations**: an `http(s)` URL, a file, an `asset:/` URI (a file or the
//!   dev server's URL by the surface's [`AssetBase`], or the engine's
//!   reader), or bytes in memory (a `data:` URI, a blob). One source key
//!   names a location everywhere ([`Location::key`]).
//! - **Dedup**: one read per source key in flight; later requests wait on it.
//! - **Pools**: reads and downloads ([`DOWNLOADS`] at once, [`PER_HOST`] to
//!   one host) apart from decodes ([`decoders`]), so a slow network never
//!   holds a decode. The read threads start on the first read that is not
//!   in memory, decode threads one at a time as decodes wait, so an app whose
//!   images are all in memory runs no read thread. Both take the highest
//!   [`Priority`] first; the read queue
//!   is bounded ([`MAX_QUEUED`]), and a full one turns away its lowest
//!   priority.
//! - **Cancellation**: dropping a [`Ticket`] stops waiting; a load nobody
//!   waits for any more is dropped from its queue, or stops between two
//!   chunks of its download.
//! - **Limits**: [`MAX_BYTES`] a response, a minute a request,
//!   [`MAX_REDIRECTS`] redirects, each checked against the app's access
//!   policy and never from `https` to `http` ([`redirect`]).
//! - **Transport**: downloads go through ureq (feature `loader`), or a
//!   backend's own [`Transport`] (macOS: `NSURLSession`, for the system's
//!   proxies, authentication and App Transport Security), which follows the
//!   same limits; the loader keeps the policy around it.
//! - **Failures** are remembered for [`FAILURE_TTL`]: a broken URL in a list
//!   is not fetched again for every row.
//! - **L3**: the last bytes read ([`ENCODED_BYTES`] by default, an app's
//!   own with [`Loader::set_encoded_limit`]) stay, so a decode at another
//!   size, an SVG parsed again or `Image.getSize` reads nothing again. An
//!   entry over a quarter of it is not kept.
//!
//! [`Images`] adds the decoded images (L4, [`super::memory`]) on top.
//!
//! Callbacks run on the pools' threads: a backend hands their results to
//! its main thread.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

use super::{DiskCache, ImageData};
use crate::{ImageSource, access::Access};

/// Downloads and reads at once.
pub const DOWNLOADS: usize = 6;

/// Downloads to one host at once.
pub const PER_HOST: usize = 4;

/// Reads waiting at most: past it, the lowest priority is turned away.
pub const MAX_QUEUED: usize = 512;

/// The largest response or file read.
pub const MAX_BYTES: u64 = 64 << 20;

/// How long a request may take, start to end.
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// Redirects followed at most (as `fetch`).
pub const MAX_REDIRECTS: usize = 20;

/// How long a failed read is remembered.
pub const FAILURE_TTL: Duration = Duration::from_secs(30);

/// The encoded bytes kept in memory (L3) by default; an app sets its own
/// with [`Loader::set_encoded_limit`].
pub const ENCODED_BYTES: usize = if cfg!(any(target_os = "ios", target_os = "android")) {
    16 << 20
} else {
    32 << 20
};

/// Progress reports at most this often (a download reports its end too).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Decoder threads: one core is left to the main thread, at most 4.
pub fn decoders() -> usize {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    cores.saturating_sub(1).clamp(1, 4)
}

/// Of every target ([in `image`](super::AssetBase)); its files are read
/// here.
pub use super::AssetBase;

impl AssetBase {
    /// The file of `path` (relative, `/`-separated) on disk: in the first
    /// of [`AssetBase::Directories`] that has it, else in the first (where
    /// reading it fails, naming that path). `None` over HTTP.
    pub fn file(&self, path: &str) -> Option<PathBuf> {
        match self {
            AssetBase::Http(_) => None,
            AssetBase::Directory(dir) => Some(dir.join(path)),
            AssetBase::Directories(dirs) => {
                let mut files = dirs.iter().map(|dir| dir.join(path));
                let first = files.next()?;
                if first.exists() {
                    return Some(first);
                }
                Some(files.find(|file| file.exists()).unwrap_or(first))
            }
        }
    }

    /// Whether `path` is one of its bundled files (by its text, `..`
    /// resolved): those are the app's own, read whatever `fs.read` roots
    /// it declares.
    fn holds(&self, path: &std::path::Path) -> bool {
        let path = crate::access::lexical(path);
        let dirs = match self {
            AssetBase::Http(_) => return false,
            AssetBase::Directory(dir) => std::slice::from_ref(dir),
            AssetBase::Directories(dirs) => dirs.as_slice(),
        };
        dirs.iter()
            .any(|dir| path.starts_with(crate::access::lexical(dir)))
    }

    /// Whether `file`, a path [`file`](Self::file) gave, is one of the
    /// files of its directories with the links of both resolved: a link
    /// inside the directories that leads out of them is not (a directory
    /// reached through a link still holds its own). `false` over HTTP, and
    /// for what cannot be resolved.
    pub(crate) fn confines(&self, file: &std::path::Path) -> bool {
        let dirs = match self {
            AssetBase::Http(_) => return false,
            AssetBase::Directory(dir) => std::slice::from_ref(dir),
            AssetBase::Directories(dirs) => dirs.as_slice(),
        };
        let Ok(file) = crate::access::canonicalize(file) else {
            return false;
        };
        dirs.iter()
            .any(|dir| crate::access::canonicalize(dir).is_ok_and(|dir| file.starts_with(dir)))
    }

    /// Resolves an `asset:/…` URI to an existing file on disk inside one of
    /// this base's directories (links resolved, query/fragment stripped).
    /// Returns `None` for non-`asset:/` URIs, HTTP bases, paths escaping the
    /// base directories, or missing / non-file entries.
    #[doc(hidden)]
    pub fn asset_file(&self, uri: &str) -> Option<PathBuf> {
        let path = uri.strip_prefix("asset:/")?.trim_start_matches('/');
        let file = self.file(file_path(path))?;
        (self.confines(&file) && file.is_file()).then_some(file)
    }
}

/// Reads an `asset:/…` URI (the engine's [`Context::read_asset`]): blocking.
pub type ReadAsset = Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;

/// What a surface's loads go through.
#[derive(Clone, Default)]
pub struct Context {
    /// Where `asset:/` URIs resolve.
    pub asset_base: Option<AssetBase>,
    /// Reads `asset:/` URIs when there is no base.
    pub read_asset: Option<ReadAsset>,
    /// What the app may load, for the redirects.
    pub access: Arc<Access>,
    /// The roots the app's local media files are read under (a sound's
    /// load checks its source against them).
    pub media_files: Arc<crate::access::MediaFiles>,
    /// The disk cache remote images go through.
    pub disk: Option<DiskCache>,
    /// How remote images download: `None`, the process's
    /// ([`set_transport`]), else ureq.
    pub transport: Option<Arc<dyn Transport>>,
}

/// One download a [`Transport`] makes.
pub struct Get<'a> {
    /// What it fetches.
    pub url: &'a str,
    /// A revalidation's conditions (`If-None-Match`, `If-Modified-Since`).
    pub headers: &'a [(&'static str, String)],
    /// The disk cache answers for this URL: a cache of the transport's own
    /// must not.
    pub cached: bool,
    /// What the app may load: every redirect is checked ([`redirect`]).
    pub access: &'a Access,
    /// Set when nobody waits for it any more: it stops.
    pub cancelled: &'a AtomicBool,
    /// Called with the bytes so far and the size (0: unknown).
    pub progress: &'a mut dyn FnMut(u64, u64),
}

/// How a backend downloads remote images, when it has a stack of its own.
/// The loader keeps the policy around it (one download per source,
/// priorities, cancellation, the disk cache, failures remembered, the size
/// checked again).
pub trait Transport: Send + Sync {
    /// GETs `get.url` (blocking, on a loader thread). Every status is a
    /// response (the disk cache decides what a `304` or a `5xx` means). It
    /// follows at most [`MAX_REDIRECTS`] redirects, each one [`redirect`]
    /// grants, and ends at one it refuses with [`super::Fetched::refused`]
    /// (the disk cache then drops its copy of the URL); reports the ones
    /// it followed ([`super::Fetched::redirected`]: the disk cache checks
    /// them again before it serves the copy); reads at most
    /// [`MAX_BYTES`]; gives up after [`TIMEOUT`]; stops soon after
    /// `get.cancelled` is set.
    fn get(&self, get: Get<'_>) -> Result<super::Fetched, String>;
}

static TRANSPORT: OnceLock<Arc<dyn Transport>> = OnceLock::new();

/// Makes `transport` the process's, for the contexts that name none (the
/// engine's `svg()` loads too). Only the first call counts.
pub fn set_transport(transport: Arc<dyn Transport>) {
    let _ = TRANSPORT.set(transport);
}

/// The next hop of a redirect from `url` to `location` (relative or
/// absolute): granted by `access`, and never from `https` down to `http`.
pub fn redirect(access: &Access, url: &str, location: &str) -> Result<String, String> {
    let next = access.media_redirect(url, location)?;
    if url.starts_with("https://") && !next.starts_with("https://") {
        return Err(format!("redirect from https to `{next}` refused"));
    }
    Ok(next)
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("asset_base", &self.asset_base)
            .field("read_asset", &self.read_asset.is_some())
            .field("disk", &self.disk)
            .field("transport", &self.transport.is_some())
            .finish_non_exhaustive()
    }
}

impl Context {
    /// Where `source`'s bytes are: in the source (a `data:` URI, a blob),
    /// or where its URI points.
    pub fn locate(&self, source: &ImageSource) -> Option<Location> {
        match &source.data {
            Some(data) => Some(Location::Memory(source.uri.clone(), data.clone())),
            None => self.resolve(&source.uri),
        }
    }

    /// Where `uri` points ([`resolve`]); an `asset:/` URI with no base,
    /// through [`Self::read_asset`].
    pub fn resolve(&self, uri: &str) -> Option<Location> {
        if uri.starts_with("asset:/")
            && self.asset_base.is_none()
            && let Some(read) = &self.read_asset
        {
            return Some(Location::Asset(uri.to_owned(), read.clone()));
        }
        resolve(uri, self.asset_base.as_ref())
    }

    /// Whether `path` is one of this surface's bundled [`Self::asset_base`]
    /// files, which do not change while the app runs.
    pub(crate) fn bundled(&self, path: &Path) -> bool {
        self.asset_base
            .as_ref()
            .is_some_and(|base| base.holds(path))
    }

    /// Whether `location` is a file outside [`Self::asset_base`], whose size
    /// and modification time must be checked off the UI thread.
    pub(crate) fn unbundled_file(&self, location: &Location) -> bool {
        matches!(location, Location::File(path) if !self.bundled(path))
    }
}

crate::pooled_thread_local! {
    /// What the core's own loads on this thread (its engine's) go through.
    static CONTEXT: std::cell::RefCell<Context> = std::cell::RefCell::default();
}

/// Sets what the core's own loads on this thread go through
/// ([`crate::core::Core::set_image_context`]).
pub(crate) fn set_context(context: Context) {
    CONTEXT.set(context);
}

/// What the core's own loads on this thread go through.
pub(crate) fn context() -> Context {
    CONTEXT.with_borrow(Context::clone)
}

/// Where an image's bytes are.
#[derive(Clone)]
pub enum Location {
    /// `http(s)://`.
    Url(String),
    /// A file.
    File(PathBuf),
    /// A `data:` URI's bytes, decoded when it is read.
    Data(String),
    /// Bytes in memory (a decoded `data:` URI, a blob), by the source's
    /// URI.
    Memory(Arc<str>, ImageData),
    /// An `asset:/` URI the engine reads.
    Asset(String, ReadAsset),
}

impl std::fmt::Debug for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Location::Url(url) => f.debug_tuple("Url").field(url).finish(),
            Location::File(path) => f.debug_tuple("File").field(path).finish(),
            Location::Data(uri) => f.debug_tuple("Data").field(&uri.len()).finish(),
            Location::Memory(uri, _) => f.debug_tuple("Memory").field(uri).finish(),
            Location::Asset(uri, _) => f.debug_tuple("Asset").field(uri).finish(),
        }
    }
}

impl PartialEq for Location {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Location {
    /// The source key: the same location is the same image, whatever URI
    /// named it.
    pub fn key(&self) -> String {
        match self {
            Location::Url(url) => url.clone(),
            Location::File(path) => format!("file://{}", path.display()),
            Location::Data(uri) => uri.clone(),
            Location::Memory(uri, _) => uri.to_string(),
            // An engine's reader resolves for that engine's app alone.
            Location::Asset(uri, read) => format!("{uri}#{}", reader_id(read)),
        }
    }

    /// The URI's file name density (`logo@2x.png` → 2; 1 without).
    pub fn density(&self) -> f32 {
        match self {
            Location::Url(uri) | Location::Asset(uri, _) => density(uri),
            Location::File(path) => density(&path.to_string_lossy()),
            Location::Data(_) | Location::Memory(..) => 1.0,
        }
    }

    /// The host a download goes to, for the per-host limit.
    fn host(&self) -> String {
        match self {
            Location::Url(url) => {
                crate::access::parse_url(url).map_or_else(String::new, |u| u.host)
            }
            _ => String::new(),
        }
    }

    /// Whether its bytes are already in memory (never kept in L3).
    fn in_memory(&self) -> bool {
        matches!(self, Location::Memory(..) | Location::Data(_))
    }
}

/// A number that names `read` for as long as the process runs. Its address
/// would name it only while it lives: the caches keyed by a source key (L3,
/// the decoded images, the remembered failures) outlive an engine and its
/// reader, and the next engine's reader may be allocated at the same address,
/// whose `asset:/` URIs would then find the earlier app's bytes.
fn reader_id(read: &ReadAsset) -> u64 {
    type Weak = std::sync::Weak<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;
    /// The last id given, and the readers alive with theirs. A reader that
    /// ended is forgotten, which frees what its weak reference kept: until
    /// then no other reader can take its address.
    static READERS: Mutex<(u64, Vec<(Weak, u64)>)> = Mutex::new((0, Vec::new()));
    let mut readers = lock(&READERS);
    let (last, alive) = &mut *readers;
    alive.retain(|(weak, _)| weak.strong_count() > 0);
    if let Some((_, id)) = alive
        .iter()
        .find(|(weak, _)| std::ptr::addr_eq(weak.as_ptr(), Arc::as_ptr(read)))
    {
        return *id;
    }
    *last += 1;
    alive.push((Arc::downgrade(read), *last));
    *last
}

/// Resolves `uri`: `asset:/…` against `base`, `http(s)://`, `file://`, an
/// absolute path, `data:`.
pub fn resolve(uri: &str, base: Option<&AssetBase>) -> Option<Location> {
    if let Some(path) = uri.strip_prefix("asset:/") {
        let path = path.trim_start_matches('/');
        return match base? {
            AssetBase::Http(base) => {
                let sep = if base.ends_with('/') { "" } else { "/" };
                Some(Location::Url(format!("{base}{sep}{path}")))
            }
            // A file has no query or fragment: those a URL may carry (`?v=…`
            // telling versions apart) name the same file, as they do over
            // HTTP.
            dirs => dirs.file(file_path(path)).map(Location::File),
        };
    }
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return Some(Location::Url(uri.to_owned()));
    }
    if uri.starts_with("data:") {
        return Some(Location::Data(uri.to_owned()));
    }
    if uri.starts_with("file:") {
        return crate::access::file_url_path(uri).map(Location::File);
    }
    let path = std::path::Path::new(uri);
    path.is_absolute().then(|| Location::File(path.into()))
}

/// The path of an `asset:/` URI's file: the URI's path up to its query or
/// fragment.
fn file_path(path: &str) -> &str {
    path.split(['?', '#']).next().unwrap_or(path)
}

pub use super::density;

/// Which loads go first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Priority {
    /// Loading ahead (`Image.prefetch`): last.
    Prefetch,
    /// Everything else.
    #[default]
    Normal,
    /// For a view on screen: first.
    Visible,
}

/// Called with a download's bytes so far and its size (0: unknown).
pub type Progress = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Called with a read's bytes, or why there are none.
pub type BytesDone = Box<dyn FnOnce(Result<ImageData, String>) + Send>;

/// Delivers a loader read together with its resolved source key (stamped
/// with size and modification time for files outside [`AssetBase`]).
pub(crate) trait ReadHandler: Send {
    /// Whether [`Self::cached`] can answer from L4 once an unbundled file's
    /// stamped key is known, before reading its bytes.
    fn has_cached_check(&self) -> bool {
        false
    }

    /// Checks whether the caller's L4 cache already holds `source_key`.
    /// Returning `Some(deliver)` skips reading the file's bytes for this
    /// waiter and runs `deliver` once the waiter leaves the read queue.
    fn cached(&mut self, _source_key: &str) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }

    /// Delivers `result` under `source_key`.
    fn finish(self: Box<Self>, source_key: String, result: Result<ImageData, String>);
}

struct BytesWaiter(Option<BytesDone>);

impl ReadHandler for BytesWaiter {
    fn finish(mut self: Box<Self>, _source_key: String, result: Result<ImageData, String>) {
        if let Some(done) = self.0.take() {
            done(result);
        }
    }
}

/// A decoded cache that retires entries when an unbundled file's previous
/// stamped source key is superseded or removed.
pub(crate) trait Stale: Send + Sync {
    fn stale(&self, source: &str);
    /// Whether this cache still retains any entry under `source`.
    fn holds(&self, source: &str) -> bool;
}

type FileChanged = Box<dyn FnOnce(String, Result<ImageData, String>) + Send>;

struct FileCheck {
    id: u64,
    path: PathBuf,
    context: Context,
    expected: String,
    cancelled: Arc<AtomicBool>,
    on_changed: Option<FileChanged>,
}

/// A request's hold on its load: dropping it stops waiting (and cancels
/// the load when nobody else waits for it). [`Ticket::detach`] keeps the
/// load and its callback.
#[must_use = "dropping a ticket cancels its load"]
#[derive(Default)]
pub struct Ticket {
    cancel: Option<Box<dyn FnOnce() + Send>>,
    pub(super) reprioritize: Option<Arc<dyn Fn(Priority) + Send + Sync>>,
}

impl std::fmt::Debug for Ticket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.cancel.is_some() {
            "Ticket"
        } else {
            "Ticket(done)"
        })
    }
}

impl Ticket {
    /// A ticket of a request that already ended.
    pub fn done() -> Self {
        Ticket::default()
    }

    pub(super) fn new(
        cancel: impl FnOnce() + Send + 'static,
        reprioritize: Option<Arc<dyn Fn(Priority) + Send + Sync>>,
    ) -> Self {
        Ticket {
            cancel: Some(Box::new(cancel)),
            reprioritize,
        }
    }

    /// Lets the load run to its end, callback included.
    pub fn detach(mut self) {
        self.cancel = None;
    }

    /// Moves the load to `priority` while it waits (a view scrolled into
    /// or out of sight).
    pub fn set_priority(&self, priority: Priority) {
        if let Some(f) = &self.reprioritize {
            f(priority);
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

/// The loader of the process ([`loader`]).
pub struct Loader {
    reads: Mutex<Reads>,
    ready: Condvar,
    decodes: Mutex<Decodes>,
    decode_ready: Condvar,
    encoded: Mutex<Encoded>,
    failures: Mutex<HashMap<String, (Instant, String)>>,
    files: Mutex<HashMap<PathBuf, String>>,
    stale: Mutex<Vec<Weak<dyn Stale>>>,
    checks: Mutex<VecDeque<FileCheck>>,
    check_ready: Condvar,
    checks_started: OnceLock<()>,
    reads_started: OnceLock<()>,
    seq: AtomicU64,
}

/// The loader the process shares (its threads start on first use).
pub fn loader() -> &'static Loader {
    static LOADER: LazyLock<Loader> = LazyLock::new(Loader::default);
    &LOADER
}

impl Default for Loader {
    fn default() -> Self {
        Loader {
            reads: Mutex::default(),
            ready: Condvar::new(),
            decodes: Mutex::default(),
            decode_ready: Condvar::new(),
            encoded: Mutex::new(Encoded::new(ENCODED_BYTES)),
            failures: Mutex::default(),
            files: Mutex::default(),
            stale: Mutex::default(),
            checks: Mutex::default(),
            check_ready: Condvar::new(),
            checks_started: OnceLock::new(),
            reads_started: OnceLock::new(),
            seq: AtomicU64::new(0),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The reads in flight and waiting.
#[derive(Default)]
struct Reads {
    jobs: HashMap<String, ReadJob>,
    /// Running reads per host.
    hosts: HashMap<String, usize>,
    running: usize,
    /// Read waiters added so far (their ids).
    waiters: u64,
}

struct ReadJob {
    location: Location,
    context: Context,
    host: String,
    priority: Priority,
    /// Its place among equal priorities.
    seq: u64,
    running: bool,
    cancelled: Arc<AtomicBool>,
    waiters: Vec<ReadWaiter>,
}

struct ReadWaiter {
    id: u64,
    priority: Priority,
    handler: Option<Box<dyn ReadHandler>>,
    progress: Option<Progress>,
}

impl ReadJob {
    fn reprioritize(&mut self) {
        self.priority = self
            .waiters
            .iter()
            .map(|w| w.priority)
            .max()
            .unwrap_or_default();
    }
}

/// A decode waiting for a thread.
type Decode = Box<dyn FnOnce() + Send>;

/// The decodes waiting and the threads that run them: a thread starts only
/// when the waiting outnumber the idle threads, up to [`decoders`].
#[derive(Default)]
struct Decodes {
    queue: BTreeMap<(Priority, Reverse<u64>), Decode>,
    /// Decode threads started (they stay).
    threads: usize,
    /// Of them, those not running a decode.
    idle: usize,
}

impl Loader {
    /// Starts the read threads, on the first read that is not in memory:
    /// an app whose images are all in memory never has them.
    fn start_reads(&'static self) {
        self.reads_started.get_or_init(|| {
            for i in 0..DOWNLOADS {
                let _ = spawn_thread(format!("nsh-image-io-{i}"), move || self.read_loop());
            }
        });
    }

    /// Reads `location`'s bytes through `context` and calls `done` with
    /// them (on a loader thread, or here when they are in memory, in L3 or
    /// failed recently); `progress` hears a download's progress.
    pub fn read(
        &'static self,
        location: Location,
        context: &Context,
        priority: Priority,
        progress: Option<Progress>,
        done: BytesDone,
    ) -> Ticket {
        self.read_keyed(
            location,
            context,
            priority,
            progress,
            Box::new(BytesWaiter(Some(done))),
        )
    }

    pub(crate) fn read_keyed(
        &'static self,
        location: Location,
        context: &Context,
        priority: Priority,
        progress: Option<Progress>,
        handler: Box<dyn ReadHandler>,
    ) -> Ticket {
        let key = location.key();
        if let Location::Memory(_, data) = &location {
            handler.finish(key, Ok(data.clone()));
            return Ticket::done();
        }
        let unbundled = context.unbundled_file(&location);
        if !unbundled {
            if let Some(bytes) = self.encoded_exact(&key) {
                handler.finish(key, Ok(bytes));
                return Ticket::done();
            }
            if let Some(error) = self.failed(&key) {
                handler.finish(key, Err(error));
                return Ticket::done();
            }
        } else if let Location::File(path) = &location
            && let Some(stamped) = self.file_key(path)
            && self.encoded_exact(&stamped).is_some()
        {
            // Its bytes are in memory: only its stamp is missing, which must
            // not wait for a download slot. No stamp is expected, so the
            // check always answers.
            return self.check_file(
                path.clone(),
                context.clone(),
                String::new(),
                Some(Box::new(move |source, bytes| handler.finish(source, bytes))),
            );
        }
        self.start_reads();
        let mut reads = lock(&self.reads);
        // A read of the key may have ended since: it kept its bytes (or its
        // failure) before it left the jobs.
        if !unbundled && !reads.jobs.contains_key(&key) {
            let ended = match self.encoded_exact(&key) {
                Some(bytes) => Some(Ok(bytes)),
                None => self.failed(&key).map(Err),
            };
            if let Some(result) = ended {
                drop(reads);
                handler.finish(key, result);
                return Ticket::done();
            }
        }
        reads.waiters += 1;
        let id = reads.waiters;
        let waiter = ReadWaiter {
            id,
            priority,
            handler: Some(handler),
            progress,
        };
        // A read given up on may still be running: a new one replaces it.
        let live = reads
            .jobs
            .get(&key)
            .is_some_and(|j| !j.cancelled.load(Ordering::Relaxed));
        if live && let Some(job) = reads.jobs.get_mut(&key) {
            job.waiters.push(waiter);
            job.reprioritize();
        } else {
            let Some(turned_away) = self.make_room(&mut reads, priority) else {
                drop(reads);
                if let Some(handler) = waiter.handler {
                    handler.finish(key, Err("too many images are loading".into()));
                }
                return Ticket::done();
            };
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            reads.jobs.insert(
                key.clone(),
                ReadJob {
                    host: location.host(),
                    location,
                    context: context.clone(),
                    priority,
                    seq,
                    running: false,
                    cancelled: Arc::default(),
                    waiters: vec![waiter],
                },
            );
            drop(reads);
            if let Some((evicted_key, evicted_waiters)) = turned_away {
                for w in evicted_waiters {
                    if let Some(handler) = w.handler {
                        handler.finish(
                            evicted_key.clone(),
                            Err("too many images are loading".into()),
                        );
                    }
                }
            }
            self.ready.notify_all();
            return self.read_ticket(key, id);
        }
        drop(reads);
        self.read_ticket(key, id)
    }

    /// Makes room in the queue for a read of `priority`: turns away the
    /// newest waiting read of a lower priority when it is full. `None`: the
    /// new read is the one turned away.
    fn make_room(
        &self,
        reads: &mut Reads,
        priority: Priority,
    ) -> Option<Option<(String, Vec<ReadWaiter>)>> {
        let queued = reads.jobs.values().filter(|j| !j.running).count();
        if queued < MAX_QUEUED {
            return Some(None);
        }
        let lowest = reads
            .jobs
            .iter()
            .filter(|(_, j)| !j.running && j.priority < priority)
            .min_by_key(|(_, j)| (j.priority, Reverse(j.seq)))
            .map(|(k, _)| k.clone())?;
        let job = reads.jobs.remove(&lowest)?;
        job.cancelled.store(true, Ordering::Relaxed);
        Some(Some((lowest, job.waiters)))
    }

    fn read_ticket(&'static self, key: String, id: u64) -> Ticket {
        let reprioritize = {
            let key = key.clone();
            Arc::new(move |priority: Priority| {
                let mut reads = lock(&self.reads);
                if let Some(job) = reads.jobs.get_mut(&key) {
                    if let Some(w) = job.waiters.iter_mut().find(|w| w.id == id) {
                        w.priority = priority;
                    }
                    job.reprioritize();
                }
            }) as Arc<dyn Fn(Priority) + Send + Sync>
        };
        Ticket {
            cancel: Some(Box::new(move || self.stop_waiting(&key, id))),
            reprioritize: Some(reprioritize),
        }
    }

    /// Waiter `id` of `key`'s read gave up: a read nobody waits for goes.
    fn stop_waiting(&self, key: &str, id: u64) {
        let mut dropped = Vec::new();
        {
            let mut reads = lock(&self.reads);
            let Some(job) = reads.jobs.get_mut(key) else {
                return;
            };
            let mut i = 0;
            while i < job.waiters.len() {
                if job.waiters[i].id == id {
                    dropped.push(job.waiters.remove(i));
                } else {
                    i += 1;
                }
            }
            job.reprioritize();
            if !job.waiters.is_empty() {
                return;
            }
            job.cancelled.store(true, Ordering::Relaxed);
            if !job.running
                && let Some(removed) = reads.jobs.remove(key)
            {
                dropped.extend(removed.waiters);
            }
        }
        drop(dropped);
    }

    fn finish_job(&self, key: &str, seq: u64, host: &str) -> Vec<ReadWaiter> {
        let mut reads = lock(&self.reads);
        reads.running -= 1;
        if let Some(n) = reads.hosts.get_mut(host) {
            *n -= 1;
            if *n == 0 {
                reads.hosts.remove(host);
            }
        }
        // Unless a new read of the key replaced this one.
        let ours = reads.jobs.get(key).is_some_and(|j| j.seq == seq);
        let job = ours.then(|| reads.jobs.remove(key)).flatten();
        job.map(|j| j.waiters).unwrap_or_default()
    }

    fn read_unbundled_job(
        &'static self,
        key: &str,
        seq: u64,
        host: &str,
        path: &Path,
        context: &Context,
        cancelled: &AtomicBool,
    ) {
        if cancelled.load(Ordering::Relaxed) {
            let waiters = self.finish_job(key, seq, host);
            self.ready.notify_all();
            drop(waiters);
            return;
        }
        let opened = open_file(path, &context.media_files).and_then(|file| {
            let info = file.metadata().map_err(|e| e.to_string())?;
            Ok((file, info))
        });
        let (file, info) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                self.forget_file_stamp(path);
                let result = Err(format!("{}: {e}", path.display()));
                let waiters = self.finish_job(key, seq, host);
                self.ready.notify_all();
                if !cancelled.load(Ordering::Relaxed) {
                    for w in waiters {
                        if let Some(handler) = w.handler {
                            handler.finish(key.to_owned(), result.clone());
                        }
                    }
                }
                return;
            }
        };
        let stamped = stamped_file_key(path, &info);
        self.update_file_stamp(path, &stamped);

        enum Checked {
            Hit(Box<dyn FnOnce() + Send>),
            Miss(Box<dyn ReadHandler>),
        }

        let checks: Vec<(u64, Box<dyn ReadHandler>)> = {
            let mut reads = lock(&self.reads);
            match reads.jobs.get_mut(key) {
                Some(job) if job.seq == seq => job
                    .waiters
                    .iter_mut()
                    .filter(|w| w.handler.as_ref().is_some_and(|h| h.has_cached_check()))
                    .filter_map(|w| Some((w.id, w.handler.take()?)))
                    .collect(),
                _ => Vec::new(),
            }
        };
        if !checks.is_empty() {
            let mut checked = Vec::with_capacity(checks.len());
            for (id, mut handler) in checks {
                let outcome = match handler.cached(&stamped) {
                    Some(deliver) => Checked::Hit(deliver),
                    None => Checked::Miss(handler),
                };
                checked.push((id, outcome));
            }
            let mut hits = Vec::new();
            let mut discarded = Vec::new();
            let mut done_without_read = false;
            {
                let mut reads = lock(&self.reads);
                if let Some(job) = reads.jobs.get_mut(key)
                    && job.seq == seq
                {
                    for (id, outcome) in checked {
                        let Some(pos) = job.waiters.iter().position(|w| w.id == id) else {
                            discarded.push(outcome);
                            continue;
                        };
                        match outcome {
                            Checked::Hit(deliver) => {
                                job.waiters.remove(pos);
                                hits.push(deliver);
                            }
                            Checked::Miss(handler) => {
                                job.waiters[pos].handler = Some(handler);
                            }
                        }
                    }
                    job.reprioritize();
                    if job.waiters.is_empty() {
                        job.cancelled.store(true, Ordering::Relaxed);
                        reads.jobs.remove(key);
                        reads.running -= 1;
                        if let Some(n) = reads.hosts.get_mut(host) {
                            *n -= 1;
                            if *n == 0 {
                                reads.hosts.remove(host);
                            }
                        }
                        done_without_read = true;
                    }
                } else {
                    discarded = checked.into_iter().map(|(_, o)| o).collect();
                }
            }
            drop(discarded);
            for deliver in hits {
                deliver();
            }
            if done_without_read {
                drop(file);
                self.ready.notify_all();
                return;
            }
        }

        if cancelled.load(Ordering::Relaxed) {
            drop(file);
            let waiters = self.finish_job(key, seq, host);
            self.ready.notify_all();
            drop(waiters);
            return;
        }
        let result = match self.encoded_exact(&stamped) {
            Some(bytes) => {
                drop(file);
                Ok(bytes)
            }
            None => {
                let read = read_opened_file(file, Some(&info))
                    .map_err(|e| format!("{}: {e}", path.display()));
                if let Ok(bytes) = &read {
                    self.keep_encoded(&stamped, bytes);
                }
                read
            }
        };
        let waiters = self.finish_job(key, seq, host);
        self.ready.notify_all();
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        for w in waiters {
            if let Some(handler) = w.handler {
                handler.finish(stamped.clone(), result.clone());
            }
        }
    }

    /// A read thread: takes the next read the limits allow, highest
    /// priority first.
    fn read_loop(&'static self) {
        loop {
            let (key, seq, host, location, context, cancelled) = {
                let mut reads = lock(&self.reads);
                loop {
                    if let Some(key) = next_read(&reads) {
                        let job = reads.jobs.get_mut(&key).expect("picked");
                        job.running = true;
                        let host = job.host.clone();
                        let picked = (
                            key,
                            job.seq,
                            host.clone(),
                            job.location.clone(),
                            job.context.clone(),
                            job.cancelled.clone(),
                        );
                        reads.running += 1;
                        *reads.hosts.entry(host).or_default() += 1;
                        break picked;
                    }
                    reads = self.ready.wait(reads).unwrap_or_else(|e| e.into_inner());
                }
            };
            if let Location::File(path) = &location
                && !context.bundled(path)
            {
                self.read_unbundled_job(&key, seq, &host, path, &context, &cancelled);
                continue;
            }
            let mut last: Option<Instant> = None;
            let mut report = |loaded: u64, total: u64| {
                let now = Instant::now();
                let done = total > 0 && loaded >= total;
                if !(done || last.is_none_or(|t| now - t >= PROGRESS_INTERVAL)) {
                    return;
                }
                last = Some(now);
                let listeners: Vec<Progress> = lock(&self.reads)
                    .jobs
                    .get(&key)
                    .map(|j| {
                        j.waiters
                            .iter()
                            .filter_map(|w| w.progress.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for p in listeners {
                    p(loaded, total);
                }
            };
            let result = read(&location, &context, &cancelled, &mut report);
            // Kept before the job ends: a request arriving meanwhile finds
            // the bytes (or the failure) rather than reading again.
            match &result {
                Ok(bytes) if !location.in_memory() => self.keep_encoded(&key, bytes),
                Err(error) if !cancelled.load(Ordering::Relaxed) => {
                    lock(&self.failures).insert(key.clone(), (Instant::now(), error.clone()));
                }
                _ => {}
            }
            let waiters = self.finish_job(&key, seq, &host);
            self.ready.notify_all();
            if cancelled.load(Ordering::Relaxed) {
                continue;
            }
            for w in waiters {
                if let Some(handler) = w.handler {
                    handler.finish(key.clone(), result.clone());
                }
            }
        }
    }

    /// Runs `job` on a decode thread, highest priority first, unless the
    /// ticket is dropped before it starts.
    pub fn decode(
        &'static self,
        priority: Priority,
        job: impl FnOnce() + Send + 'static,
    ) -> Ticket {
        let key = (priority, Reverse(self.seq.fetch_add(1, Ordering::Relaxed)));
        let spawn = {
            let mut decodes = lock(&self.decodes);
            decodes.queue.insert(key, Box::new(job));
            let spawn = decodes.queue.len() > decodes.idle && decodes.threads < decoders();
            if spawn {
                decodes.threads += 1;
                decodes.idle += 1;
            }
            spawn.then_some(decodes.threads - 1)
        };
        match spawn {
            Some(i) => {
                if !spawn_thread(format!("nsh-image-decode-{i}"), move || self.decode_loop()) {
                    // Not counted: a later decode tries again.
                    let mut decodes = lock(&self.decodes);
                    decodes.threads -= 1;
                    decodes.idle -= 1;
                    drop(decodes);
                    self.decode_ready.notify_one();
                }
            }
            None => self.decode_ready.notify_one(),
        }
        Ticket::new(
            move || {
                let job = lock(&self.decodes).queue.remove(&key);
                // Captured values may drop other tickets; never drop them under
                // the queue lock. A job already taken by a worker runs to its end.
                drop(job);
            },
            None,
        )
    }

    fn decode_loop(&'static self) {
        loop {
            let job = {
                let mut decodes = lock(&self.decodes);
                loop {
                    match decodes.queue.pop_last() {
                        Some((_, job)) => {
                            decodes.idle -= 1;
                            break job;
                        }
                        None => {
                            decodes = self
                                .decode_ready
                                .wait(decodes)
                                .unwrap_or_else(|e| e.into_inner());
                        }
                    }
                }
            };
            job();
            lock(&self.decodes).idle += 1;
        }
    }

    /// `key`'s bytes, when L3 has them.
    pub fn encoded(&self, key: &str) -> Option<ImageData> {
        if let Some(bytes) = self.encoded_exact(key) {
            return Some(bytes);
        }
        let stamped = key
            .strip_prefix("file://")
            .and_then(|path| self.file_key(Path::new(path)))?;
        self.encoded_exact(&stamped)
    }

    fn encoded_exact(&self, key: &str) -> Option<ImageData> {
        lock(&self.encoded).get(key)
    }

    fn keep_encoded(&self, key: &str, bytes: &ImageData) {
        let evicted = lock(&self.encoded).insert(key, bytes.clone());
        for old in evicted {
            self.forget_if_unused(&old);
        }
    }

    /// The latest stamped source key recorded for an unbundled `path`.
    pub(crate) fn file_key(&self, path: &Path) -> Option<String> {
        lock(&self.files).get(path).cloned()
    }

    /// Returns whether `source` is still the current recorded stamp (or not a
    /// stamped unbundled file key at all), re-recording it if L3 eviction
    /// cleared `self.files` while a decode or parse was still in flight.
    pub(crate) fn claim_current_file_source(&self, source: &str) -> bool {
        let Some(path) = stamped_file_path(source) else {
            return true;
        };
        lock(&self.files)
            .entry(path.to_path_buf())
            .or_insert_with(|| source.to_owned())
            == source
    }

    /// Drops `source` from `self.files` once neither L3 nor any registered L4
    /// cache retains an entry for it.
    pub(crate) fn forget_if_unused(&self, source: &str) {
        let Some(path) = stamped_file_path(source) else {
            return;
        };
        if lock(&self.encoded).entries.contains_key(source) {
            return;
        }
        let caches: Vec<Arc<dyn Stale>> = {
            let mut stale = lock(&self.stale);
            stale.retain(|c| c.strong_count() > 0);
            stale.iter().filter_map(Weak::upgrade).collect()
        };
        // Under the lock: a decode ending meanwhile registers its hold, then
        // claims the stamp, so it is either held here or recorded again after.
        let mut files = lock(&self.files);
        if caches.iter().any(|c| c.holds(source)) {
            return;
        }
        if files.get(path).is_some_and(|current| current == source) {
            files.remove(path);
        }
    }

    #[cfg(test)]
    pub(crate) fn tracked_files(&self) -> usize {
        lock(&self.files).len()
    }

    /// Checks whether an unbundled file at `path` still matches `expected` on
    /// a dedicated stat thread that never uses a download slot. When the file
    /// changed, retires `expected` and runs `on_changed` (if supplied) with
    /// the new stamped key and file bytes.
    /// An empty `expected` always runs it, also with why the file did not open.
    pub(crate) fn check_file(
        &'static self,
        path: PathBuf,
        context: Context,
        expected: String,
        on_changed: Option<FileChanged>,
    ) -> Ticket {
        self.checks_started.get_or_init(|| {
            let spawned = std::thread::Builder::new()
                .name("nsh-image-stat".into())
                .spawn(move || self.check_loop());
            if let Err(e) = spawned {
                log::warn!("image stat thread failed to start: {e}");
            }
        });
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let cancelled = Arc::new(AtomicBool::new(false));
        {
            let mut checks = lock(&self.checks);
            if on_changed.is_none()
                && checks.iter().any(|c| {
                    !c.cancelled.load(Ordering::Relaxed)
                        && c.on_changed.is_none()
                        && c.path == path
                        && c.expected == expected
                })
            {
                return Ticket::done();
            }
            checks.push_back(FileCheck {
                id,
                path,
                context,
                expected,
                cancelled: cancelled.clone(),
                on_changed,
            });
        }
        self.check_ready.notify_one();
        Ticket::new(
            move || {
                cancelled.store(true, Ordering::Relaxed);
                let mut checks = lock(&self.checks);
                if let Some(pos) = checks.iter().position(|c| c.id == id) {
                    let removed = checks.remove(pos);
                    drop(checks);
                    drop(removed);
                }
            },
            None,
        )
    }

    fn check_loop(&'static self) {
        loop {
            let check = {
                let mut checks = lock(&self.checks);
                loop {
                    if let Some(check) = checks.pop_front() {
                        break check;
                    }
                    checks = self
                        .check_ready
                        .wait(checks)
                        .unwrap_or_else(|e| e.into_inner());
                }
            };
            if check.cancelled.load(Ordering::Relaxed) {
                continue;
            }
            let opened = open_file(&check.path, &check.context.media_files).and_then(|file| {
                let info = file.metadata().map_err(|e| e.to_string())?;
                Ok((file, info))
            });
            let (file, info) = match opened {
                Ok(opened) => opened,
                Err(e) => {
                    self.forget_file_stamp(&check.path);
                    // A read waits for its answer; a shown picture stays.
                    if check.expected.is_empty()
                        && !check.cancelled.load(Ordering::Relaxed)
                        && let Some(done) = check.on_changed
                    {
                        let error = format!("{}: {e}", check.path.display());
                        done(Location::File(check.path).key(), Err(error));
                    }
                    continue;
                }
            };
            let stamped = stamped_file_key(&check.path, &info);
            if stamped == check.expected {
                drop(file);
                continue;
            }
            self.update_file_stamp(&check.path, &stamped);
            let Some(on_changed) = check.on_changed else {
                drop(file);
                continue;
            };
            if check.cancelled.load(Ordering::Relaxed) {
                drop(file);
                continue;
            }
            let result = match self.encoded_exact(&stamped) {
                Some(bytes) => {
                    drop(file);
                    Ok(bytes)
                }
                None => {
                    let read = read_opened_file(file, Some(&info))
                        .map_err(|e| format!("{}: {e}", check.path.display()));
                    if let Ok(bytes) = &read {
                        self.keep_encoded(&stamped, bytes);
                    }
                    read
                }
            };
            if !check.cancelled.load(Ordering::Relaxed) {
                on_changed(stamped, result);
            }
        }
    }

    pub(crate) fn watch_stale(&self, cache: Weak<dyn Stale>) {
        let mut stale = lock(&self.stale);
        stale.retain(|c| c.strong_count() > 0);
        stale.push(cache);
    }

    fn update_file_stamp(&self, path: &Path, stamped: &str) {
        let previous = {
            let mut files = lock(&self.files);
            match files.get(path) {
                Some(current) if current.as_str() == stamped => None,
                _ => files.insert(path.to_path_buf(), stamped.to_owned()),
            }
        };
        if let Some(old) = previous {
            self.evict_stale_key(&old);
        }
    }

    fn forget_file_stamp(&self, path: &Path) {
        let previous = lock(&self.files).remove(path);
        if let Some(old) = previous {
            self.evict_stale_key(&old);
        }
    }

    fn evict_stale_key(&self, old: &str) {
        lock(&self.encoded).remove(old);
        lock(&self.failures).remove(old);
        let caches: Vec<Arc<dyn Stale>> = {
            let mut stale = lock(&self.stale);
            stale.retain(|c| c.strong_count() > 0);
            stale.iter().filter_map(Weak::upgrade).collect()
        };
        for cache in caches {
            cache.stale(old);
        }
    }

    fn read_unbundled_file_now(
        &self,
        path: &Path,
        files: &crate::access::MediaFiles,
    ) -> Result<ImageData, String> {
        let opened = open_file(path, files).and_then(|file| {
            let info = file.metadata().map_err(|e| e.to_string())?;
            Ok((file, info))
        });
        let (file, info) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                self.forget_file_stamp(path);
                return Err(format!("{}: {e}", path.display()));
            }
        };
        let stamped = stamped_file_key(path, &info);
        self.update_file_stamp(path, &stamped);
        if let Some(bytes) = self.encoded_exact(&stamped) {
            return Ok(bytes);
        }
        read_opened_file(file, Some(&info)).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The most L3's encoded bytes take, in bytes.
    pub fn encoded_limit(&self) -> usize {
        lock(&self.encoded).limit
    }

    /// Sets the most L3's encoded bytes take ([`ENCODED_BYTES`] by
    /// default), dropping the least recently used that no longer fit. An app
    /// whose images are on disk anyway (the disk cache keeps downloads) can
    /// keep less; 0 keeps none, so a decode at another size reads the disk
    /// again.
    pub fn set_encoded_limit(&self, limit: usize) {
        let evicted = lock(&self.encoded).set_limit(limit);
        for old in evicted {
            self.forget_if_unused(&old);
        }
    }

    /// Why `key` failed, if it did in the last [`FAILURE_TTL`].
    fn failed(&self, key: &str) -> Option<String> {
        let mut failures = lock(&self.failures);
        let (when, error) = failures.get(key)?;
        if when.elapsed() < FAILURE_TTL {
            return Some(error.clone());
        }
        failures.remove(key);
        None
    }

    /// Forgets the encoded bytes and failures it keeps (memory pressure, a
    /// "clear cache").
    pub fn clear(&self) {
        lock(&self.encoded).clear();
        lock(&self.failures).clear();
        lock(&self.files).clear();
    }
}

/// The read to start next: the highest priority (the oldest of equals)
/// whose host has room, when a thread is free.
fn next_read(reads: &Reads) -> Option<String> {
    if reads.running >= DOWNLOADS {
        return None;
    }
    reads
        .jobs
        .iter()
        .filter(|(_, j)| !j.running && !j.cancelled.load(Ordering::Relaxed))
        .filter(|(_, j)| {
            j.host.is_empty() || reads.hosts.get(&j.host).copied().unwrap_or(0) < PER_HOST
        })
        .max_by_key(|(_, j)| (j.priority, Reverse(j.seq)))
        .map(|(k, _)| k.clone())
}

/// Whether the thread started.
fn spawn_thread(name: String, f: impl FnOnce() + Send + 'static) -> bool {
    match std::thread::Builder::new().name(name).spawn(f) {
        Ok(_) => true,
        Err(e) => {
            log::error!("cannot start an image loader thread: {e}");
            false
        }
    }
}

/// Reads `location`'s bytes (blocking): `progress(loaded, total)` hears a
/// download; it stops when `cancelled` is set.
fn read(
    location: &Location,
    context: &Context,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<ImageData, String> {
    match location {
        Location::File(path) => {
            // A bundled file is the app's own: not one of its `fs.read`
            // reads.
            let none = crate::access::MediaFiles::default();
            let files = if context.bundled(path) {
                &none
            } else {
                &*context.media_files
            };
            read_file(path, files).map_err(|e| format!("{}: {e}", path.display()))
        }
        Location::Data(uri) => super::decode_data_uri(uri).map(|(_, bytes)| bytes.into()),
        Location::Memory(_, data) => Ok(data.clone()),
        Location::Asset(uri, read) => read(uri).map(ImageData::from),
        Location::Url(url) => {
            fetch(url, context, cancelled, progress).map_err(|e| format!("{url}: {e}"))
        }
    }
}

/// Reads `location`'s bytes here and now (blocking; the engine's bundled
/// fonts), through L3 but no queue.
pub fn read_now(location: &Location, context: &Context) -> Result<ImageData, String> {
    if let Location::File(path) = location
        && !context.bundled(path)
    {
        return loader().read_unbundled_file_now(path, &context.media_files);
    }
    if let Some(bytes) = loader().encoded_exact(&location.key()) {
        return Ok(bytes);
    }
    read(location, context, &AtomicBool::new(false), &mut |_, _| {})
}

/// A deterministic source key for an unbundled file from its path, byte
/// length and modification time.
fn stamped_file_key(path: &Path, info: &std::fs::Metadata) -> String {
    use std::fmt::Write;
    let mut key = format!("file://{}#{}:", path.display(), info.len());
    match info.modified() {
        Ok(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(d) => {
                let _ = write!(key, "+{}", d.as_nanos());
            }
            Err(e) => {
                let _ = write!(key, "-{}", e.duration().as_nanos());
            }
        },
        Err(_) => key.push_str("none"),
    }
    key
}

/// Extracts the path from a key built by [`stamped_file_key`].
fn stamped_file_path(source: &str) -> Option<&Path> {
    let (prefix, stamp) = source.rsplit_once('#')?;
    let path = prefix.strip_prefix("file://")?;
    let (len, time) = stamp.split_once(':')?;
    if len.is_empty() || !len.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let valid_time = time == "none"
        || time
            .strip_prefix(['+', '-'])
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    valid_time.then(|| Path::new(path))
}

fn open_file(path: &Path, files: &crate::access::MediaFiles) -> Result<std::fs::File, String> {
    match files.open(path) {
        Some(file) => file,
        None => std::fs::File::open(path),
    }
    .map_err(|e| e.to_string())
}

fn read_opened_file(
    file: std::fs::File,
    info: Option<&std::fs::Metadata>,
) -> Result<ImageData, String> {
    use std::io::Read;
    // Avoid allocating up to the limit for a known oversized file. The
    // bounded read still covers growing files and streams of unknown size.
    if info.is_some_and(|info| info.len() > MAX_BYTES) {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    Ok(bytes.into())
}

/// Reads up to [`MAX_BYTES`] from the file at `path`: for an app with `fs.read` roots, through the
/// root that holds it, so a link made after the check is not followed out
/// of it ([`crate::access::MediaFiles::open`]).
pub fn read_file(path: &Path, files: &crate::access::MediaFiles) -> Result<ImageData, String> {
    let file = open_file(path, files)?;
    let info = file.metadata().ok();
    read_opened_file(file, info.as_ref())
}

fn fetch(
    url: &str,
    context: &Context,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<ImageData, String> {
    let cached = context.disk.is_some();
    let mut get = |headers: &[(&'static str, String)]| {
        download(url, context, headers, cached, cancelled, progress)
    };
    match &context.disk {
        Some(cache) => cache.load(url, &context.access, get),
        None => get(&[]).and_then(|response| match (response.refusal, response.status) {
            (Some(refusal), _) => Err(refusal),
            (None, 200..=299) => Ok(response.body.into()),
            (None, status) => Err(format!("HTTP {status}")),
        }),
    }
}

/// GETs `url` with the context's transport (the process's, else ureq), its
/// limits checked again.
fn download(
    url: &str,
    context: &Context,
    headers: &[(&'static str, String)],
    cached: bool,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<super::Fetched, String> {
    let transport = context.transport.as_ref().or(TRANSPORT.get());
    let fetched = match transport {
        Some(transport) => transport.get(Get {
            url,
            headers,
            cached,
            access: &context.access,
            cancelled,
            progress,
        }),
        None => ureq_download(url, &context.access, headers, cancelled, progress),
    }?;
    if cancelled.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    if fetched.body.len() as u64 > MAX_BYTES {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    Ok(fetched)
}

#[cfg(feature = "loader")]
fn ureq_download(
    url: &str,
    access: &Access,
    headers: &[(&'static str, String)],
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<super::Fetched, String> {
    http::download(url, access, headers, cancelled, progress)
}

#[cfg(not(feature = "loader"))]
fn ureq_download(
    _url: &str,
    _access: &Access,
    _headers: &[(&'static str, String)],
    _cancelled: &AtomicBool,
    _progress: &mut dyn FnMut(u64, u64),
) -> Result<super::Fetched, String> {
    Err("this build has no transport for remote images".into())
}

#[cfg(feature = "loader")]
mod http {
    use std::{
        io::Read,
        sync::{OnceLock, atomic::AtomicBool},
    };

    use super::{MAX_BYTES, MAX_REDIRECTS, TIMEOUT, redirect};
    use crate::{
        access::Access,
        image::{CacheHeaders, Fetched},
    };

    /// The HTTP agents all downloads share. They never follow redirects:
    /// each hop is checked before it is requested. Loopback hosts (the dev
    /// server's `127.0.0.1` assets) skip the environment's proxy: a proxy
    /// such as `HTTP_PROXY=http://127.0.0.1:7890` would otherwise carry the
    /// request, or refuse it when it is not running.
    fn agent(url: &str) -> &'static ureq::Agent {
        static PROXIED: OnceLock<ureq::Agent> = OnceLock::new();
        static DIRECT: OnceLock<ureq::Agent> = OnceLock::new();
        let direct = is_loopback(url);
        (if direct { &DIRECT } else { &PROXIED }).get_or_init(|| {
            let config = ureq::Agent::config_builder()
                .timeout_global(Some(TIMEOUT))
                .tls_config(
                    ureq::tls::TlsConfig::builder()
                        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                        .build(),
                )
                .http_status_as_error(false)
                .max_redirects(0)
                .max_redirects_will_error(false);
            let config = if direct { config.proxy(None) } else { config };
            config.build().into()
        })
    }

    /// Whether `url` names this machine: `localhost` or a loopback address.
    pub(super) fn is_loopback(url: &str) -> bool {
        let Ok(url) = url::Url::parse(url) else {
            return false;
        };
        match url.host() {
            Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
    }

    /// The response that ends a download, the redirects followed to it,
    /// and why when it is a redirect the app may not follow.
    type Ended = (
        ureq::http::Response<ureq::Body>,
        Vec<String>,
        Option<String>,
    );

    /// GETs `url` with `headers`, following redirects one hop at a time:
    /// the response that ends it, the URLs it was redirected to, and why
    /// when it ends at a redirect the app may not follow ([`redirect`]).
    fn get(
        url: &str,
        access: &Access,
        headers: &[(&'static str, String)],
    ) -> Result<Ended, String> {
        let mut url = url.to_owned();
        let mut redirects = Vec::new();
        for _ in 0..=MAX_REDIRECTS {
            let mut request = agent(&url).get(&url);
            for (name, value) in headers {
                request = request.header(*name, value);
            }
            let response = request.call().map_err(|e| e.to_string())?;
            let status = response.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok((response, redirects, None));
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("{url}: redirect without a Location"))?;
            match redirect(access, &url, location) {
                Ok(next) => {
                    redirects.push(next.clone());
                    url = next;
                }
                Err(refusal) => return Ok((response, redirects, Some(refusal))),
            }
        }
        Err("too many redirects".to_owned())
    }

    /// GETs `url` and reads its body as it arrives (at most [`MAX_BYTES`],
    /// stopping when `cancelled` is set). Every status is a response: the
    /// disk cache decides what a `304` or a `5xx` means.
    pub(super) fn download(
        url: &str,
        access: &Access,
        headers: &[(&'static str, String)],
        cancelled: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Fetched, String> {
        let (mut response, redirects, refusal) = get(url, access, headers)?;
        let status = response.status().as_u16();
        if let Some(refusal) = refusal {
            return Ok(Fetched::refused(status, refusal));
        }
        let cache = CacheHeaders::from_lookup(|name| {
            let values: Vec<&str> = response
                .headers()
                .get_all(name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect();
            (!values.is_empty()).then(|| values.join(", "))
        });
        if status >= 300 {
            return Ok(Fetched::new(status, cache, Vec::new()).redirected(redirects));
        }
        let total = response.body().content_length().unwrap_or(0);
        if total > MAX_BYTES {
            return Err(format!("larger than {MAX_BYTES} bytes"));
        }
        let mut reader = response.body_mut().with_config().limit(MAX_BYTES).reader();
        let mut bytes = Vec::with_capacity(total as usize);
        let mut chunk = [0u8; 16 << 10];
        loop {
            if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..n]);
            progress(bytes.len() as u64, total);
        }
        Ok(Fetched::new(status, cache, bytes).redirected(redirects))
    }
}

/// The encoded bytes kept in memory (L3): least recently used out first.
struct Encoded {
    limit: usize,
    used: usize,
    clock: u64,
    entries: HashMap<String, (ImageData, u64)>,
}

impl Encoded {
    fn new(limit: usize) -> Self {
        Encoded {
            limit,
            used: 0,
            clock: 0,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<ImageData> {
        self.clock += 1;
        let (bytes, used) = self.entries.get_mut(key)?;
        *used = self.clock;
        Some(bytes.clone())
    }

    fn insert(&mut self, key: &str, bytes: ImageData) -> Vec<String> {
        let size = bytes.len();
        if size > self.limit / 4 {
            return Vec::new();
        }
        self.clock += 1;
        if let Some((old, _)) = self.entries.insert(key.to_owned(), (bytes, self.clock)) {
            self.used -= old.len();
        }
        self.used += size;
        self.evict()
    }

    fn set_limit(&mut self, limit: usize) -> Vec<String> {
        self.limit = limit;
        let mut evicted = Vec::new();
        // What a new limit no longer takes in: over a quarter of it.
        let big: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, (b, _))| b.len() > limit / 4)
            .map(|(k, _)| k.clone())
            .collect();
        for key in big {
            if let Some((bytes, _)) = self.entries.remove(&key) {
                self.used -= bytes.len();
                evicted.push(key);
            }
        }
        evicted.extend(self.evict());
        evicted
    }

    /// Drops the least recently used until what is kept fits.
    fn evict(&mut self) -> Vec<String> {
        let mut evicted = Vec::new();
        // A few hundred entries at most: a scan for the oldest beats an
        // ordered index kept up to date on every hit.
        while self.used > self.limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((bytes, _)) = self.entries.remove(&oldest) {
                self.used -= bytes.len();
                evicted.push(oldest);
            }
        }
        evicted
    }

    fn remove(&mut self, key: &str) {
        if let Some((bytes, _)) = self.entries.remove(key) {
            self.used -= bytes.len();
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.used = 0;
    }
}

#[cfg(test)]
mod tests;
