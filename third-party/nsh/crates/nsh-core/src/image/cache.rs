//! A persistent cache of downloaded image bytes: what the backends'
//! loaders fetch over HTTP(S) is kept on disk, encoded (never decoded
//! bitmaps), so an app shows images it showed before without downloading
//! them again, across launches and while offline.
//!
//! One shared implementation for every native backend: the loaders keep
//! their own networking (ureq on the desktops, `NSURLSession` on Apple's,
//! `HttpURLConnection` on Android) and route each download through
//! [`DiskCache::lookup`] and [`DiskCache::complete`] (or
//! [`DiskCache::load`], which does both around a blocking fetch). Every call
//! does file IO: call them off the main thread.
//!
//! **Policy** (HTTP caching as a private cache, RFC 9111, simplified):
//! - A `200` (or `203`) response is stored unless it says `no-store` or
//!   `Vary: *`, or is larger than an eighth of the cache. Other statuses are
//!   never stored.
//! - It is fresh for `Cache-Control: max-age`, else `Expires` − `Date`, else
//!   a tenth of the time since `Last-Modified` (at most 7 days), less its
//!   age (`Age`, or the time since `Date`); with none of them, or with
//!   `no-cache` (or `Pragma: no-cache`), it is stale at once.
//! - A fresh entry is served without a request. A stale one is revalidated
//!   with `If-None-Match` / `If-Modified-Since` (its `ETag` /
//!   `Last-Modified`): a `304` serves it again, fresh by the `304`'s
//!   headers over the stored ones; a `200` replaces it; a `4xx` drops it.
//! - When the request fails (no network) or the server answers `5xx`, a
//!   stale entry is served anyway, unless it said `must-revalidate` or
//!   `no-cache`.
//! - A download that ends at a redirect it did not follow drops the entry
//!   and serves nothing: one the app may not load ([`Fetched::refused`],
//!   or the `3xx` a backend leaves unfollowed for it) led to the entry too.
//! - An entry keeps the redirects its download followed
//!   ([`Fetched::redirects`]). Before a copy is served, fresh or stale,
//!   they are checked against what the app may load now
//!   ([`Access::media_redirect`]): an entry one of them is refused for is
//!   dropped and is a miss, so the request that follows fails as a first
//!   one would. What an app may load can narrow after a copy was stored
//!   (its capabilities, the embedding app's grant). A `304` serves the
//!   copy on disk after the same check, and its request's redirects
//!   replace the stored ones: where the copy was last confirmed. A copy
//!   whose redirects cannot be kept whole is not stored.
//!
//! Entries are keyed by URL alone: image sources carry no request headers,
//! and a loader sends the same ones for every image, so whatever a
//! response varies on (`Vary`) is the same for all of its requests.
//!
//! **Storage**: one file per entry in the cache's directory, named by a
//! digest of its URL, holding the URL, the redirects it came through, the
//! policy's dates and headers, the body and a checksum of all of them. A
//! file is written whole under a temporary name and renamed into place, so
//! readers (other threads, surfaces or processes on the same directory)
//! see a complete entry or none, without locks. An entry that does not read back whole (truncated,
//! a checksum or URL mismatch, an unknown format) is deleted and is a miss.
//! The cache is bounded in bytes: past its limit the least recently used
//! entries (by file modification time, which a hit refreshes) are deleted
//! until it is down to three quarters of it.
//!
//! **Sharing**: a [`DiskCache`] is a handle; surfaces of one app open their
//! own on the app's directory (there is no process-wide registry), and the
//! files are the only state they share. Each handle keeps an estimate of
//! the directory's size, made exact by a scan when it trims.

use std::{
    fs,
    io::{self, BufReader, IoSlice, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::ImageData;
use crate::{ByteSize, access::Access};

/// The size a disk cache is bounded to unless its embedder says otherwise.
pub const DEFAULT_DISK_CACHE_SIZE: ByteSize = ByteSize::mib(256);

/// What a file starts with: the format and its version. Version 1 kept no
/// redirects: its entries are an unknown format, deleted as they are read.
const MAGIC: &[u8; 8] = b"NSHIMG2\n";

/// The longest header read back (an entry with a longer one is corrupt).
const MAX_HEADER: usize = 64 << 10;

/// The longest heuristic freshness (`Last-Modified` without explicit
/// freshness): RFC 9111's suggested tenth of the age, capped as browsers do.
const MAX_HEURISTIC: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A hit refreshes an entry's modification time (its place in the LRU
/// order) when it is at least this old: not a write per hit.
const TOUCH_AFTER: Duration = Duration::from_secs(10 * 60);

/// Temporary files older than this were left by a writer that died.
const STALE_TEMPORARY: Duration = Duration::from_secs(60 * 60);

/// The response headers the cache reads: [`CacheHeaders::NAMES`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CacheHeaders {
    /// `Cache-Control`.
    pub cache_control: Option<String>,
    /// `Expires`.
    pub expires: Option<String>,
    /// `Date`.
    pub date: Option<String>,
    /// `Age`.
    pub age: Option<String>,
    /// `ETag`.
    pub etag: Option<String>,
    /// `Last-Modified`.
    pub last_modified: Option<String>,
    /// `Vary`.
    pub vary: Option<String>,
    /// `Pragma` (`no-cache` without a `Cache-Control`).
    pub pragma: Option<String>,
}

impl CacheHeaders {
    /// The names of the headers the cache reads, in lower case: a loader
    /// hands over these (and may hand over more, which are ignored).
    pub const NAMES: [&'static str; 8] = [
        "cache-control",
        "expires",
        "date",
        "age",
        "etag",
        "last-modified",
        "vary",
        "pragma",
    ];

    /// The headers among `pairs` (name, value), names in any case;
    /// repeated ones are joined with `, ` (as HTTP combines field lines).
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut headers = Self::default();
        for (name, value) in pairs {
            if let Some(slot) = headers.slot(name) {
                match slot {
                    Some(existing) => {
                        existing.push_str(", ");
                        existing.push_str(value.trim());
                    }
                    None => *slot = Some(value.trim().to_owned()),
                }
            }
        }
        headers
    }

    /// The headers `get` returns for [`CacheHeaders::NAMES`] (it is asked
    /// in lower case).
    pub fn from_lookup(mut get: impl FnMut(&str) -> Option<String>) -> Self {
        let mut headers = Self::default();
        for name in Self::NAMES {
            if let Some(value) = get(name)
                && let Some(slot) = headers.slot(name)
            {
                *slot = Some(value.trim().to_owned());
            }
        }
        headers
    }

    fn slot(&mut self, name: &str) -> Option<&mut Option<String>> {
        let name = name.trim();
        Some(match () {
            _ if name.eq_ignore_ascii_case("cache-control") => &mut self.cache_control,
            _ if name.eq_ignore_ascii_case("expires") => &mut self.expires,
            _ if name.eq_ignore_ascii_case("date") => &mut self.date,
            _ if name.eq_ignore_ascii_case("age") => &mut self.age,
            _ if name.eq_ignore_ascii_case("etag") => &mut self.etag,
            _ if name.eq_ignore_ascii_case("last-modified") => &mut self.last_modified,
            _ if name.eq_ignore_ascii_case("vary") => &mut self.vary,
            _ if name.eq_ignore_ascii_case("pragma") => &mut self.pragma,
            _ => return None,
        })
    }

    /// `self` updated with the headers `newer` has (a `304`'s over the
    /// stored response's).
    fn updated(mut self, newer: &CacheHeaders) -> Self {
        let pick = |old: &mut Option<String>, new: &Option<String>| {
            if new.is_some() {
                old.clone_from(new);
            }
        };
        pick(&mut self.cache_control, &newer.cache_control);
        pick(&mut self.expires, &newer.expires);
        pick(&mut self.date, &newer.date);
        pick(&mut self.age, &newer.age);
        pick(&mut self.etag, &newer.etag);
        pick(&mut self.last_modified, &newer.last_modified);
        pick(&mut self.vary, &newer.vary);
        pick(&mut self.pragma, &newer.pragma);
        self
    }
}

/// A response to an image request, as a loader read it (after following
/// redirects).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Fetched {
    /// The HTTP status.
    pub status: u16,
    /// Its caching headers.
    pub headers: CacheHeaders,
    /// The body (empty for a `304`).
    pub body: Vec<u8>,
    /// Why the download ended at a redirect it did not follow, the app not
    /// being allowed to load where it led ([`Fetched::refused`]); `None` for
    /// a response the loader read to its end.
    pub refusal: Option<String>,
    /// The URLs the download was redirected to, in order, each absolute
    /// (empty: the URL asked for answered itself). The disk cache keeps
    /// them with the copy and checks them again before it serves it
    /// ([`Fetched::redirected`]).
    pub redirects: Vec<String>,
}

impl Fetched {
    /// A response with `status`, `headers` and `body`.
    pub fn new(status: u16, headers: CacheHeaders, body: Vec<u8>) -> Self {
        Self {
            status,
            headers,
            body,
            refusal: None,
            redirects: Vec::new(),
        }
    }

    /// `self`, reached through `redirects`: the URL of every redirect the
    /// loader followed, in order, each absolute. A loader that follows
    /// redirects reports them, or the disk cache serves the copy to an app
    /// that may no longer load where it came from.
    pub fn redirected(mut self, redirects: Vec<String>) -> Self {
        self.redirects = redirects;
        self
    }

    /// A download that ended at a redirect (`status`) the app may not
    /// follow, for `refusal`: the disk cache drops the copy it held for the
    /// URL, which came through that redirect too, and serves nothing.
    pub fn refused(status: u16, refusal: impl Into<String>) -> Self {
        Self {
            status,
            refusal: Some(refusal.into()),
            ..Self::default()
        }
    }
}

/// What the cache holds for a URL ([`DiskCache::lookup`]).
#[derive(Debug, Clone)]
pub enum Lookup {
    /// A fresh copy: serve it, no request.
    Fresh(ImageData),
    /// A stale copy: request with these validators, then
    /// [`DiskCache::complete`].
    Stale(Validators),
    /// Nothing: request, then [`DiskCache::complete`].
    Miss,
}

impl Lookup {
    /// The conditional request headers to send ([`Validators::headers`]),
    /// none for a miss (or a fresh copy).
    pub fn request_headers(&self) -> Vec<(&'static str, String)> {
        match self {
            Lookup::Stale(validators) => validators.headers(),
            _ => Vec::new(),
        }
    }
}

/// A stale entry's validators.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Validators {
    /// Its `ETag`.
    pub etag: Option<String>,
    /// Its `Last-Modified`.
    pub last_modified: Option<String>,
}

impl Validators {
    /// The conditional request headers: `If-None-Match` and
    /// `If-Modified-Since`.
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = Vec::new();
        if let Some(etag) = &self.etag {
            headers.push(("If-None-Match", etag.clone()));
        }
        if let Some(date) = &self.last_modified {
            headers.push(("If-Modified-Since", date.clone()));
        }
        headers
    }
}

/// A persistent, size-bounded cache of downloaded image bytes in one
/// directory (the module docs have its policy). Cloning a handle shares it.
#[derive(Clone)]
pub struct DiskCache(Arc<Inner>);

struct Inner {
    dir: PathBuf,
    max_size: ByteSize,
    max_bytes: u64,
    /// The directory's size as this handle knows it: exact after a scan,
    /// plus what it wrote since. `None` until its first write scans.
    size: Mutex<Option<u64>>,
}

impl std::fmt::Debug for DiskCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiskCache")
            .field("dir", &self.0.dir)
            .field("max_bytes", &self.0.max_bytes)
            .finish()
    }
}

impl DiskCache {
    /// A cache in `dir` (created when it first stores), bounded to
    /// `max_size`; `None` when that is no bytes (no disk cache). Touches
    /// no file.
    ///
    /// Handles opened on one directory with one bound are one cache (the
    /// platform's image views and the core's `svg()`s share an app's), so
    /// its size is counted once.
    pub fn open(dir: impl Into<PathBuf>, max_size: ByteSize) -> Option<Self> {
        static OPEN: Mutex<Vec<std::sync::Weak<Inner>>> = Mutex::new(Vec::new());
        let max_bytes = max_size.bytes();
        if max_bytes == 0 {
            return None;
        }
        let dir = dir.into();
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|c| c.strong_count() > 0);
        let same = open
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .find(|c| c.dir == dir && c.max_bytes == max_bytes);
        if let Some(inner) = same {
            return Some(Self(inner));
        }
        let inner = Arc::new(Inner {
            dir,
            max_size,
            max_bytes,
            size: Mutex::new(None),
        });
        open.push(Arc::downgrade(&inner));
        Some(Self(inner))
    }

    /// Its directory.
    pub fn dir(&self) -> &Path {
        &self.0.dir
    }

    /// The size it is bounded to.
    pub fn max_size(&self) -> ByteSize {
        self.0.max_size
    }

    /// What it holds for `url` that `access` may still load: a copy that
    /// came through a redirect `access` refuses is dropped, and a miss.
    /// Blocking.
    pub fn lookup(&self, url: &str, access: &Access) -> Lookup {
        self.lookup_at(url, access, now())
    }

    /// Ends the request for `url` that a [`Lookup`] started: stores, updates
    /// or drops the entry as the policy says, and returns the bytes to show
    /// (the response's, or the cached ones for a `304`, or a stale copy when
    /// the request failed and it may be served), or the error. A stale
    /// copy that came through a redirect `access` refuses is dropped rather
    /// than served. Blocking.
    pub fn complete(
        &self,
        url: &str,
        access: &Access,
        response: Result<Fetched, String>,
    ) -> Result<ImageData, String> {
        self.complete_at(url, access, response, now())
    }

    /// Gets `url`'s bytes through the cache: a fresh entry `access` may
    /// still load, or `fetch` (blocking; given the conditional headers to
    /// send, none on a miss) then [`DiskCache::complete`].
    pub fn load(
        &self,
        url: &str,
        access: &Access,
        fetch: impl FnOnce(&[(&'static str, String)]) -> Result<Fetched, String>,
    ) -> Result<ImageData, String> {
        let lookup = self.lookup(url, access);
        if let Lookup::Fresh(bytes) = lookup {
            return Ok(bytes);
        }
        self.complete(url, access, fetch(&lookup.request_headers()))
    }

    /// Drops `url`'s entry.
    pub fn remove(&self, url: &str) {
        let _ = fs::remove_file(self.path(url));
    }

    /// Drops every entry. Entries another handle is writing at that moment
    /// may survive.
    pub fn clear(&self) {
        if let Ok(entries) = fs::read_dir(&self.0.dir) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
        *self.0.size.lock().unwrap_or_else(|e| e.into_inner()) = Some(0);
    }

    fn lookup_at(&self, url: &str, access: &Access, now: u64) -> Lookup {
        let path = self.path(url);
        let Some(entry) = EntryReader::open(&path, url) else {
            return Lookup::Miss;
        };
        // Not revalidated either: a `304` would serve the body that came
        // from where the app may not load.
        if let Some(refusal) = refused_redirect(url, access, &entry.meta.redirects) {
            drop(entry);
            self.drop_refused(url, &refusal);
            return Lookup::Miss;
        }
        if now < entry.meta.fresh_until {
            return entry
                .read_fresh(&path)
                .map_or(Lookup::Miss, |body| Lookup::Fresh(body.into()));
        }
        Lookup::Stale(Validators {
            etag: entry.meta.headers.etag,
            last_modified: entry.meta.headers.last_modified,
        })
    }

    fn complete_at(
        &self,
        url: &str,
        access: &Access,
        response: Result<Fetched, String>,
        now: u64,
    ) -> Result<ImageData, String> {
        let response = match response {
            Ok(response) => response,
            Err(error) => return self.stale(url, access).ok_or(error),
        };
        // A redirect the app may not load: the copy held for `url` came
        // through it too, so it is not served, now or offline later.
        if let Some(refusal) = response.refusal {
            self.remove(url);
            return Err(refusal);
        }
        match response.status {
            200 | 203 => {
                let Fetched {
                    headers,
                    body,
                    redirects,
                    ..
                } = response;
                self.store(url, &redirects, &headers, &body, now);
                Ok(body.into())
            }
            304 => {
                let path = self.path(url);
                let (meta, body) = EntryReader::open(&path, url)
                    .and_then(|entry| entry.read(&path))
                    .ok_or_else(|| "HTTP 304 without a cached copy".to_owned())?;
                // The copy the `304` answers for is the one on disk now,
                // which another handle may have stored since the lookup:
                // served only if it came a way the app may load.
                if let Some(refusal) = self.refused(url, access, &meta.redirects) {
                    return Err(refusal);
                }
                let headers = meta.headers.updated(&response.headers);
                let policy = Policy::of(&headers, now);
                if policy.store {
                    // The redirects of this request: each was checked as
                    // it was followed.
                    self.write(url, &response.redirects, &headers, &policy, &body);
                } else {
                    self.remove(url);
                }
                touch(&path);
                Ok(body.into())
            }
            // Shown, never stored (`206`, `204`, ...).
            200..=299 => Ok(response.body.into()),
            status @ 500..=599 => self
                .stale(url, access)
                .ok_or_else(|| format!("HTTP {status}")),
            // A redirect left unfollowed (how iOS and Android end at one
            // the app may not load): as above.
            status @ 300..=399 => {
                self.remove(url);
                Err(format!("redirect refused (HTTP {status})"))
            }
            status => {
                self.remove(url);
                Err(format!("HTTP {status}"))
            }
        }
    }

    /// The stored copy of `url` when it may be served stale (the request
    /// failed) and `access` may still load it.
    fn stale(&self, url: &str, access: &Access) -> Option<ImageData> {
        let path = self.path(url);
        let (meta, body) = EntryReader::open(&path, url)?.read(&path)?;
        if self.refused(url, access, &meta.redirects).is_some() || meta.strict {
            return None;
        }
        log::debug!("image cache: serving {url} stale");
        Some(body.into())
    }

    /// Why `access` refuses one of `redirects`, the hops `url`'s entry came
    /// through, if it does: the entry is dropped then. The check is the one
    /// a download makes of each hop as it follows it.
    fn refused(&self, url: &str, access: &Access, redirects: &[String]) -> Option<String> {
        let refusal = refused_redirect(url, access, redirects)?;
        self.drop_refused(url, &refusal);
        Some(refusal)
    }

    fn drop_refused(&self, url: &str, refusal: &str) {
        log::debug!("image cache: dropping {url}: {refusal}");
        self.remove(url);
    }

    fn store(
        &self,
        url: &str,
        redirects: &[String],
        headers: &CacheHeaders,
        body: &[u8],
        now: u64,
    ) {
        let policy = Policy::of(headers, now);
        if !policy.store || body.len() as u64 > self.0.max_bytes / 8 {
            self.remove(url);
            return;
        }
        self.write(url, redirects, headers, &policy, body);
    }

    fn write(
        &self,
        url: &str,
        redirects: &[String],
        headers: &CacheHeaders,
        policy: &Policy,
        body: &[u8],
    ) {
        // A hop that does not read back as it was written (a URL holds no
        // control character) cannot be kept, and a copy without all of its
        // hops cannot be checked: nothing is stored.
        if redirects.iter().any(|hop| hop.contains(char::is_control)) {
            self.remove(url);
            return;
        }
        let Some(frame) = encode_frame(url, redirects, headers, policy, body) else {
            self.remove(url);
            return;
        };
        let written = frame.len() as u64 + body.len() as u64;
        let mut parts = [IoSlice::new(&frame), IoSlice::new(body)];
        if let Err(e) = self.write_file(&self.path(url), &mut parts) {
            log::debug!("image cache: cannot store {url}: {e}");
            return;
        }
        let over = {
            let mut size = self.0.size.lock().unwrap_or_else(|e| e.into_inner());
            match size.as_mut() {
                Some(size) => {
                    *size += written;
                    *size > self.0.max_bytes
                }
                // A first write: learn the directory's size.
                None => true,
            }
        };
        if over {
            self.trim();
        }
    }

    /// Writes `bytes` to `path` whole: under a temporary name, renamed into
    /// place.
    fn write_file(&self, path: &Path, mut parts: &mut [IoSlice<'_>]) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(&self.0.dir)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let temporary = self.0.dir.join(format!(
            ".tmp-{}-{}-{nanos}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let result = fs::File::create(&temporary)
            .and_then(|mut file| {
                while parts.iter().any(|part| !part.is_empty()) {
                    match file.write_vectored(parts) {
                        Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                        Ok(n) => IoSlice::advance_slices(&mut parts, n),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            })
            .and_then(|()| fs::rename(&temporary, path));
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    /// Scans the directory: deletes temporary files writers left, and the
    /// least recently used entries while it is over its limit (down to
    /// three quarters of it).
    fn trim(&self) {
        let Ok(entries) = fs::read_dir(&self.0.dir) else {
            return;
        };
        let now = SystemTime::now();
        let mut files = Vec::new();
        let mut total = 0;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            if entry.file_name().to_string_lossy().starts_with('.') {
                if now.duration_since(modified).unwrap_or_default() > STALE_TEMPORARY {
                    let _ = fs::remove_file(entry.path());
                }
                continue;
            }
            total += meta.len();
            files.push((modified, meta.len(), entry.path()));
        }
        if total > self.0.max_bytes {
            files.sort_unstable_by_key(|(modified, ..)| *modified);
            let target = self.0.max_bytes / 4 * 3;
            for (_, len, path) in files {
                if total <= target {
                    break;
                }
                // Gone already (another handle trimmed it) counts as gone.
                let _ = fs::remove_file(&path);
                total -= len;
            }
        }
        *self.0.size.lock().unwrap_or_else(|e| e.into_inner()) = Some(total);
    }

    fn path(&self, url: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(url.as_bytes());
        let mut name = String::with_capacity(32);
        for byte in &digest[..16] {
            name.push_str(&format!("{byte:02x}"));
        }
        self.0.dir.join(name)
    }
}

/// Keeps the file that supplied the header open, so its freshness, redirects
/// and encoded bytes describe one entry even during an atomic replacement.
struct EntryReader {
    file: BufReader<fs::File>,
    header: Vec<u8>,
    meta: Meta,
}

impl EntryReader {
    fn open(path: &Path, url: &str) -> Option<Self> {
        let mut file = BufReader::with_capacity(1024, fs::File::open(path).ok()?);
        let entry = read_header(&mut file).and_then(|header| {
            let meta = decode_header(&header)?;
            Some((header, meta))
        });
        let Some((header, meta)) = entry else {
            drop(file);
            corrupt(path);
            return None;
        };
        (meta.url == url).then_some(Self { file, header, meta })
    }

    fn read(self, path: &Path) -> Option<(Meta, Vec<u8>)> {
        let (meta, body, _) = self.read_inner(path)?;
        Some((meta, body))
    }

    fn read_fresh(self, path: &Path) -> Option<Vec<u8>> {
        let (_, body, modified) = self.read_inner(path)?;
        touch_if_old(path, modified);
        Some(body)
    }

    fn read_inner(self, path: &Path) -> Option<(Meta, Vec<u8>, Option<SystemTime>)> {
        let Self {
            mut file,
            header,
            meta,
        } = self;
        let entry = (|| {
            let mut fixed = [0u8; 12];
            file.read_exact(&mut fixed).ok()?;
            let len = u64::from_le_bytes(fixed[..8].try_into().ok()?);
            let crc = u32::from_le_bytes(fixed[8..].try_into().ok()?);
            let fs_meta = file.get_ref().metadata().ok()?;
            let offset = (MAGIC.len() + 4 + header.len() + 12) as u64;
            if offset.checked_add(len)? != fs_meta.len() {
                return None;
            }
            let mut body = Vec::with_capacity(usize::try_from(len).ok()?);
            file.by_ref().take(len).read_to_end(&mut body).ok()?;
            let mut hasher = crc32fast::Hasher::new();
            hasher.update(&header);
            hasher.update(&body);
            if hasher.finalize() != crc || body.len() as u64 != len {
                return None;
            }
            Some((body, fs_meta.modified().ok()))
        })();
        drop(file);
        if let Some((body, modified)) = entry {
            Some((meta, body, modified))
        } else {
            corrupt(path);
            None
        }
    }
}

/// What a response's headers say about storing it.
#[derive(Debug, Clone, PartialEq)]
struct Policy {
    /// It may be stored.
    store: bool,
    /// Until when it is fresh (seconds since the epoch).
    fresh_until: u64,
    /// It may not be served stale (`must-revalidate`, `no-cache`).
    strict: bool,
}

impl Policy {
    fn of(headers: &CacheHeaders, now: u64) -> Self {
        let mut no_store = false;
        let mut no_cache = false;
        let mut must_revalidate = false;
        let mut max_age = None;
        if let Some(value) = &headers.cache_control {
            for directive in value.split(',') {
                let (name, argument) = match directive.split_once('=') {
                    Some((name, argument)) => {
                        (name.trim(), Some(argument.trim().trim_matches('"')))
                    }
                    None => (directive.trim(), None),
                };
                match name.to_ascii_lowercase().as_str() {
                    "no-store" => no_store = true,
                    // `no-cache="field"` only bars those fields.
                    "no-cache" if argument.is_none() => no_cache = true,
                    "must-revalidate" => must_revalidate = true,
                    "max-age" => max_age = argument.and_then(|a| a.parse::<u64>().ok()),
                    _ => {}
                }
            }
        } else if headers
            .pragma
            .as_deref()
            .is_some_and(|p| p.to_ascii_lowercase().contains("no-cache"))
        {
            no_cache = true;
        }
        let vary_all = headers
            .vary
            .as_deref()
            .is_some_and(|v| v.split(',').any(|f| f.trim() == "*"));
        let date = headers.date.as_deref().and_then(http_date);
        // The response's age: what caches before it said, or the time since
        // the server dated it.
        let apparent = date.map_or(0, |date| now.saturating_sub(date));
        let age = headers
            .age
            .as_deref()
            .and_then(|a| a.trim().parse::<u64>().ok())
            .unwrap_or(0)
            .max(apparent);
        let lifetime = if no_cache {
            0
        } else if let Some(max_age) = max_age {
            max_age
        } else if let Some(expires) = &headers.expires {
            // An invalid date (`0`, say) is in the past.
            http_date(expires).map_or(0, |expires| expires.saturating_sub(date.unwrap_or(now)))
        } else if let Some(modified) = headers.last_modified.as_deref().and_then(http_date) {
            (date.unwrap_or(now).saturating_sub(modified) / 10).min(MAX_HEURISTIC.as_secs())
        } else {
            0
        };
        Policy {
            store: !no_store && !vary_all,
            fresh_until: now.saturating_add(lifetime.saturating_sub(age)),
            strict: must_revalidate || no_cache,
        }
    }
}

/// An entry's header, decoded.
#[derive(Debug)]
struct Meta {
    url: String,
    /// The redirects its download followed, in order.
    redirects: Vec<String>,
    fresh_until: u64,
    strict: bool,
    headers: CacheHeaders,
}

fn refused_redirect(url: &str, access: &Access, redirects: &[String]) -> Option<String> {
    let mut from = url;
    for hop in redirects {
        if let Err(refusal) = access.media_redirect(from, hop) {
            return Some(refusal);
        }
        from = hop;
    }
    None
}

/// Encodes everything ahead of `body`: the magic, header length, header, body
/// length, and CRC32 over the header and `body`. `None` when the header would
/// exceed [`MAX_HEADER`].
fn encode_frame(
    url: &str,
    redirects: &[String],
    headers: &CacheHeaders,
    policy: &Policy,
    body: &[u8],
) -> Option<Vec<u8>> {
    let mut frame = Vec::with_capacity(256);
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&0u32.to_le_bytes());
    let mut line = |name: &str, value: &str| {
        // Values never hold line breaks (HTTP forbids them); a URL is one
        // line too.
        if !value.contains(['\n', '\t']) {
            frame.extend_from_slice(name.as_bytes());
            frame.push(b'\t');
            frame.extend_from_slice(value.as_bytes());
            frame.push(b'\n');
        }
    };
    line("url", url);
    for hop in redirects {
        line("via", hop);
    }
    let fresh = policy.fresh_until.to_string();
    line("fresh", &fresh);
    line("strict", if policy.strict { "1" } else { "0" });
    for (name, value) in [
        ("cache-control", &headers.cache_control),
        ("expires", &headers.expires),
        ("etag", &headers.etag),
        ("last-modified", &headers.last_modified),
        ("vary", &headers.vary),
        ("pragma", &headers.pragma),
    ] {
        if let Some(value) = value {
            line(name, value);
        }
    }
    let header_len = frame.len() - (MAGIC.len() + 4);
    // Nor an entry whose header would not read back (many long hops).
    if header_len > MAX_HEADER {
        return None;
    }
    frame[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(header_len as u32).to_le_bytes());
    let mut crc = crc32fast::Hasher::new();
    crc.update(&frame[MAGIC.len() + 4..]);
    crc.update(body);
    frame.extend_from_slice(&(body.len() as u64).to_le_bytes());
    frame.extend_from_slice(&crc.finalize().to_le_bytes());
    Some(frame)
}

fn decode_header(bytes: &[u8]) -> Option<Meta> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut url = None;
    let mut redirects = Vec::new();
    let mut fresh_until = None;
    let mut strict = None;
    let mut pairs = Vec::new();
    for line in text.lines() {
        let (name, value) = line.split_once('\t')?;
        match name {
            "url" => url = Some(value.to_owned()),
            "via" => redirects.push(value.to_owned()),
            "fresh" => fresh_until = Some(value.parse().ok()?),
            "strict" => strict = Some(value == "1"),
            _ => pairs.push((name, value)),
        }
    }
    Some(Meta {
        url: url?,
        redirects,
        fresh_until: fresh_until?,
        strict: strict?,
        headers: CacheHeaders::from_pairs(pairs),
    })
}

/// The header of an entry file, after checking its format.
fn read_header(file: &mut impl Read) -> Option<Vec<u8>> {
    let mut start = [0u8; 12];
    file.read_exact(&mut start).ok()?;
    if &start[..8] != MAGIC {
        return None;
    }
    let len = u32::from_le_bytes(start[8..].try_into().ok()?) as usize;
    if len > MAX_HEADER {
        return None;
    }
    let mut header = vec![0; len];
    file.read_exact(&mut header).ok()?;
    Some(header)
}

/// Drops an entry that did not read back.
fn corrupt(path: &Path) {
    log::debug!("image cache: dropping corrupt entry {}", path.display());
    let _ = fs::remove_file(path);
}

/// Refreshes `path`'s place in the LRU order (not more often than
/// [`TOUCH_AFTER`]).
fn touch(path: &Path) {
    touch_if_old(path, fs::metadata(path).and_then(|m| m.modified()).ok());
}

fn touch_if_old(path: &Path, modified: Option<SystemTime>) {
    let now = SystemTime::now();
    let old = modified.is_some_and(|m| now.duration_since(m).unwrap_or_default() >= TOUCH_AFTER);
    if old && let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(now);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// An HTTP date in seconds since the epoch.
fn http_date(value: &str) -> Option<u64> {
    httpdate::parse_http_date(value.trim())
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

#[cfg(test)]
mod tests;
