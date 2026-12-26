//! Decoded images at display size (L4 of `docs/dev/image-loading-design.md`)
//! over the shared [`Loader`]: a backend gives [`Images`] its decoder (bytes
//! to its texture type at a size) and asks for images at the size a view
//! shows them.
//!
//! An image is decoded at the [`bucket`] covering what its view needs
//! ([`Want`]) — except a small one (an icon), which decodes at exactly
//! the device pixels its view shows, so no second resample at draw
//! time softens a thin stroke — never above its natural size (an SVG: within
//! [`crate::svg::MAX_SIDE`]), and kept by (source key, bucket, frames)
//! ([`Key`]): views of similar sizes share an entry, one that grows asks
//! for the next bucket. One decode per key runs at a time; the natural sizes
//! read from the bytes' headers are kept while a decoded entry remains, so
//! cached images are answered without reading anything. Evicting the last
//! entry of a source releases its natural-size metadata too.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

use super::{
    Budget, ImageData, Lease, MemoryCache, Natural,
    loader::{Context, Loader, Location, Priority, Progress, ReadHandler, Stale, Ticket, loader},
    memory::{bucket, wanted},
};
use crate::{
    ResizeMode,
    geometry::{Points, Size},
};

/// The longest side an SVG is drawn at (`svg::MAX_SIDE`).
const VECTOR_SIDE: u32 = 8192;

/// At or below this many device pixels on its longest side, and from a
/// source at most [`EXACT_NATURAL`] pixels on its longest side (or a
/// vector, rasterized at the ask), an image decodes at exactly the
/// device pixels its view shows instead of at the bucket above them.
/// The bucket exists so similar sizes share one decode and a view
/// growing by a pixel does not reload; but a bucket above the box
/// forces a second, bilinear resample when the texture is drawn, and
/// that reconstruction — not the decode's own downscale — is what
/// softens a stroke a pixel or two wide (an icon's whole body at
/// 15px) into grey. At these sizes a decode is cheap, so the sharing
/// buys nothing. A large source shown tiny keeps the bucket:
/// re-decoding it at every pixel of a resize is not cheap.
///
/// The cap is icon-sized (64 device px), not larger, so the reloads
/// exact decode adds while a view grows stay bounded: a view growing
/// through the exact range reloads at each device pixel (at most 64
/// such steps, each a decode of at most 64px from a source of at most
/// [`EXACT_NATURAL`]px), and past it the bucket absorbs growth again
/// (a handful of reloads to 500px, as before). Exact decode only
/// fixes the growth-side double resample at a stable size: a view
/// that shrinks keeps its larger texture and the draw still
/// resamples it.
const EXACT_SIDE: u32 = 64;

/// The largest natural longest side that still decodes exactly
/// ([`EXACT_SIDE`]).
const EXACT_NATURAL: u32 = 1024;

/// Which frames of an animated image a decode keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Frames {
    /// Every frame (an image view plays it).
    #[default]
    All,
    /// The first (a canvas draws a bitmap).
    First,
}

/// The size a view shows an image at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Want {
    /// The view's box; empty: the image's natural size.
    pub size: Size<Points>,
    /// Device pixels per point.
    pub scale: f32,
    /// How the box fits it.
    pub mode: ResizeMode,
}

impl Want {
    /// The natural size at `scale` device pixels per point.
    pub fn natural(scale: f32) -> Self {
        Want {
            size: Size::default(),
            scale,
            mode: ResizeMode::Center,
        }
    }

    /// The longest side, in pixels, to decode an image of `natural` size
    /// at (`declared`: the size its source gives, in points). A small
    /// boxed image ([`EXACT_SIDE`]/[`EXACT_NATURAL`]) decodes at exactly
    /// the device pixels its box shows; any other boxed image decodes
    /// at the [`bucket`] covering its box.
    pub fn longest(&self, natural: Natural, density: f32, declared: Option<Size<Points>>) -> u32 {
        let points = declared
            .filter(|s| {
                s.width.0.is_finite()
                    && s.height.0.is_finite()
                    && s.width.0 > 0.0
                    && s.height.0 > 0.0
            })
            .unwrap_or_else(|| natural.points(density));
        let mut px = (wanted(points, self.size, self.mode) as f32 * self.scale).ceil() as u32;
        let exact = px > 0
            && px <= EXACT_SIDE
            && match natural {
                Natural::Pixels(w, h) => w.max(h) <= EXACT_NATURAL,
                Natural::Vector(_) => true,
            };
        if exact {
            // The texture comes out at the size it is drawn at: the
            // draw samples it 1:1 and nothing is resampled twice.
            return match natural {
                Natural::Pixels(w, h) => px.min(w.max(h)),
                // `exact` already requires px > 0, so no floor is needed.
                Natural::Vector(_) => px.min(VECTOR_SIDE),
            };
        }
        match natural {
            Natural::Pixels(w, h) => bucket(w.max(h), px),
            Natural::Vector(points) => {
                if px == 0 {
                    px = (points.width.0.max(points.height.0) * self.scale).ceil() as u32;
                }
                bucket(VECTOR_SIDE, px.max(1))
            }
        }
    }
}

/// What a decode makes: the image at a size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    /// The image's own size (`None`: its header did not say; decode it at
    /// its natural size).
    pub natural: Option<Natural>,
    /// The longest side to decode at, in pixels (at most the natural one).
    pub longest: u32,
    /// The frames to keep.
    pub frames: Frames,
}

/// A decoded image's entry key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    /// The source key ([`Location::key`]).
    pub source: String,
    /// Its bucket ([`Target::longest`]; 0: natural, its size unknown).
    pub longest: u32,
    /// The frames kept.
    pub frames: Frames,
}

/// A decoded image.
#[derive(Clone)]
pub struct Decoded<V> {
    /// The backend's picture of it.
    pub value: V,
    /// Its own size, whatever size it was decoded at.
    pub natural: Natural,
}

/// A request for an image.
#[derive(Clone)]
pub struct Request {
    /// Where its bytes are.
    pub location: Location,
    /// What the load goes through.
    pub context: Context,
    /// The size its source declares, in points (a bundled asset's).
    pub declared: Option<Size<Points>>,
    /// The size its view shows it at.
    pub want: Want,
    /// The frames its view needs.
    pub frames: Frames,
    /// Where it goes in the queues.
    pub priority: Priority,
    /// Hears the download's progress.
    pub progress: Option<Progress>,
}

/// Decodes `bytes` at `target` into a backend's picture, its natural size
/// and its cost in bytes (pixels, GPU copies).
pub type Decoder<V> =
    dyn Fn(&ImageData, &Target) -> Result<(V, Natural, usize), String> + Send + Sync;

/// Called with an image and the lease that keeps it, or why there is none.
pub type Done<V> = Box<dyn FnOnce(Result<(Decoded<V>, Lease), String>) + Send>;

/// Called with an image, the exact cache [`Key`] it was decoded under, and the
/// lease that keeps it, or why there is none.
#[doc(hidden)]
pub type KeyedDone<V> = Box<dyn FnOnce(Result<(Decoded<V>, Key, Lease), String>) + Send>;

/// A backend's decoded images: decodes by [`Key`], in one budget.
pub struct Images<V> {
    memory: MemoryCache<Key, Decoded<V>>,
    shared: Arc<Shared<V>>,
    loader: &'static Loader,
}

impl<V> Clone for Images<V> {
    fn clone(&self) -> Self {
        Images {
            memory: self.memory.clone(),
            shared: self.shared.clone(),
            loader: self.loader,
        }
    }
}

struct Shared<V> {
    memory: MemoryCache<Key, Decoded<V>>,
    decoder: Box<Decoder<V>>,
    /// Decodes running, by key: who waits for them.
    pending: Mutex<HashMap<Key, Pending<V>>>,
    /// Natural sizes and the number of decoded entries that keep them.
    naturals: Arc<Mutex<HashMap<String, (Natural, usize)>>>,
    /// Loader owning stale notifications and `files` tracking for this cache.
    #[cfg_attr(not(test), allow(dead_code))]
    loader_ref: Arc<Mutex<&'static Loader>>,
    waiters: AtomicU64,
}

impl<V: Clone + Send + Sync + 'static> Stale for Shared<V> {
    fn stale(&self, source: &str) {
        if lock(&self.naturals).contains_key(source) {
            self.memory.retire_where(|key| key.source == source);
        }
    }

    fn holds(&self, source: &str) -> bool {
        lock(&self.naturals).contains_key(source)
    }
}

struct Pending<V> {
    waiters: Vec<(u64, KeyedDone<V>)>,
    ticket: Ticket,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A request's stages: the read, then its place among a decode's waiters.
#[derive(Default)]
struct Stage {
    cancelled: bool,
    finished: bool,
    read: Option<Ticket>,
    decode: Option<Key>,
}

struct ImageRead<V> {
    images: Images<V>,
    request: Request,
    id: u64,
    stage: Arc<Mutex<Stage>>,
    done: Option<KeyedDone<V>>,
}

impl<V: Clone + Send + Sync + 'static> ReadHandler for ImageRead<V> {
    fn has_cached_check(&self) -> bool {
        true
    }

    fn cached(&mut self, source_key: &str) -> Option<Box<dyn FnOnce() + Send>> {
        if lock(&self.stage).cancelled {
            self.done.take();
            return Some(Box::new(|| {}));
        }
        let natural = self.images.natural(source_key)?;
        let (key, _) = self.images.key(&self.request, source_key, Some(natural));
        let (decoded, lease) = self.images.memory.get(&key)?;
        let done = self.done.take()?;
        let stage = self.stage.clone();
        Some(Box::new(move || {
            let read = {
                let mut s = lock(&stage);
                if s.cancelled {
                    return;
                }
                s.finished = true;
                s.read.take()
            };
            drop(read);
            done(Ok((decoded, key, lease)));
        }))
    }

    fn finish(mut self: Box<Self>, source_key: String, bytes: Result<ImageData, String>) {
        let Some(done) = self.done.take() else {
            return;
        };
        match bytes {
            Ok(bytes) => {
                self.images
                    .decode(&self.request, source_key, bytes, self.id, &self.stage, done);
            }
            Err(error) => {
                let read = {
                    let mut s = lock(&self.stage);
                    if s.cancelled {
                        return;
                    }
                    s.finished = true;
                    s.read.take()
                };
                drop(read);
                done(Err(error));
            }
        }
    }
}

impl<V: Clone + Send + Sync + 'static> Images<V> {
    /// Images decoded by `decoder`, kept in `budget`.
    pub fn new(
        budget: &Arc<Budget>,
        decoder: impl Fn(&ImageData, &Target) -> Result<(V, Natural, usize), String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self::with_on_evict(budget, decoder, |_| {})
    }

    /// [`Images::new`], calling `on_evict` with each picture dropped (to
    /// release its GPU copy where it lives).
    pub fn with_on_evict(
        budget: &Arc<Budget>,
        decoder: impl Fn(&ImageData, &Target) -> Result<(V, Natural, usize), String>
        + Send
        + Sync
        + 'static,
        on_evict: impl Fn(&V) + Send + Sync + 'static,
    ) -> Self {
        let naturals = Arc::new(Mutex::new(HashMap::<String, (Natural, usize)>::new()));
        let retained = naturals.clone();
        let loader_ref = Arc::new(Mutex::new(loader()));
        let evict_loader = loader_ref.clone();
        let memory = MemoryCache::with_on_evict(budget, move |key: &Key, d: &Decoded<V>| {
            let dropped_last = {
                let mut naturals = lock(&retained);
                if let Some((_, entries)) = naturals.get_mut(&key.source) {
                    *entries -= 1;
                    if *entries == 0 {
                        naturals.remove(&key.source);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if dropped_last {
                let l = *lock(&evict_loader);
                l.forget_if_unused(&key.source);
            }
            on_evict(&d.value);
        });
        let shared = Arc::new(Shared {
            memory: memory.clone(),
            decoder: Box::new(decoder),
            pending: Mutex::default(),
            naturals,
            loader_ref,
            waiters: AtomicU64::new(0),
        });
        let loader = loader();
        loader.watch_stale(Arc::downgrade(&shared) as Weak<dyn Stale>);
        Images {
            loader,
            memory,
            shared,
        }
    }

    /// These images, loaded by `loader` (tests: a loader of their own).
    #[cfg(test)]
    pub(crate) fn on(mut self, loader: &'static Loader) -> Self {
        *lock(&self.shared.loader_ref) = loader;
        loader.watch_stale(Arc::downgrade(&self.shared) as Weak<dyn Stale>);
        self.loader = loader;
        self
    }

    /// The decoded entries.
    pub fn memory(&self) -> &MemoryCache<Key, Decoded<V>> {
        &self.memory
    }

    /// The natural size of `source` (a source key), while a decoded entry remains.
    pub fn natural(&self, source: &str) -> Option<Natural> {
        lock(&self.shared.naturals)
            .get(source)
            .map(|(natural, _)| *natural)
    }

    /// The key `request` is decoded by, once its natural size is known.
    fn key(&self, request: &Request, source: &str, natural: Option<Natural>) -> (Key, Target) {
        let longest = natural.map_or(0, |n| {
            request
                .want
                .longest(n, request.location.density(), request.declared)
        });
        let target = Target {
            natural,
            longest,
            frames: request.frames,
        };
        let key = Key {
            source: source.to_owned(),
            longest,
            frames: request.frames,
        };
        (key, target)
    }

    /// The key `request`'s image, of natural size `natural`, is kept under
    /// (to count what it costs elsewhere: [`MemoryCache::add_cost`]).
    pub fn key_of(&self, request: &Request, natural: Natural) -> Key {
        let source = match &request.location {
            Location::File(path) if !request.context.bundled(path) => self
                .loader
                .file_key(path)
                .unwrap_or_else(|| request.location.key()),
            location => location.key(),
        };
        self.key(request, &source, Some(natural)).0
    }

    /// The decoded image `request` asks for and its exact cache [`Key`], when
    /// it is in memory (for unbundled files, the last known version).
    #[doc(hidden)]
    pub fn cached_keyed(&self, request: &Request) -> Option<(Decoded<V>, Key, Lease)> {
        let source = match &request.location {
            Location::File(path) if !request.context.bundled(path) => self.loader.file_key(path)?,
            location => location.key(),
        };
        let natural = self.natural(&source)?;
        let (key, _) = self.key(request, &source, Some(natural));
        let (decoded, lease) = self.memory.get(&key)?;
        Some((decoded, key, lease))
    }

    /// The decoded image `request` asks for, when it is in memory.
    pub fn cached(&self, request: &Request) -> Option<(Decoded<V>, Lease)> {
        self.cached_keyed(request).map(|(d, _, l)| (d, l))
    }

    /// Loads `request`'s image and calls `done` with it and the exact cache
    /// [`Key`] it was decoded under: here and now when it is in memory (also
    /// scheduling a background stat check for unbundled files without using a
    /// download slot), else on a loader thread. Dropping the ticket gives up
    /// waiting (and cancels the load when nobody else waits).
    #[doc(hidden)]
    pub fn load_keyed(&self, request: Request, done: KeyedDone<V>) -> Ticket {
        if let Some((decoded, key, lease)) = self.cached_keyed(&request) {
            if let Some(check) = self.revalidate(&request, &key.source, None) {
                check.detach();
            }
            done(Ok((decoded, key, lease)));
            return Ticket::done();
        }
        let id = self.shared.waiters.fetch_add(1, Ordering::Relaxed) + 1;
        let stage = Arc::new(Mutex::new(Stage::default()));
        let location = request.location.clone();
        let context = request.context.clone();
        let priority = request.priority;
        let progress = request.progress.clone();
        let read = self.loader.read_keyed(
            location,
            &context,
            priority,
            progress,
            Box::new(ImageRead {
                images: self.clone(),
                request,
                id,
                stage: stage.clone(),
                done: Some(done),
            }),
        );
        let reprioritize = read.reprioritize.clone();
        {
            let mut s = lock(&stage);
            if !s.cancelled && !s.finished && s.decode.is_none() {
                s.read = Some(read);
            }
        }
        let images = self.clone();
        Ticket::new(move || images.give_up(&stage, id), reprioritize)
    }

    /// Loads `request`'s image and calls `done` with it: here and now when
    /// it is in memory, else on a loader thread. Dropping the ticket gives
    /// up waiting (and cancels the load when nobody else waits).
    pub fn load(&self, request: Request, done: Done<V>) -> Ticket {
        self.load_keyed(
            request,
            Box::new(move |result| done(result.map(|(d, _, l)| (d, l)))),
        )
    }

    /// Checks an unbundled file against `current_source` on a dedicated stat
    /// thread (never taking a download slot). With `on_change`, decodes the
    /// new version when the file changed and calls `on_change` with it and its
    /// new [`Key`] (dropping `on_change` without calling it if unchanged or
    /// gone). With `None`, performs a metadata-only check that retires stale
    /// L3/L4 entries without decoding bytes.
    #[doc(hidden)]
    pub fn revalidate(
        &self,
        request: &Request,
        current_source: &str,
        on_change: Option<KeyedDone<V>>,
    ) -> Option<Ticket> {
        if !request.context.unbundled_file(&request.location) {
            return None;
        }
        let Location::File(path) = &request.location else {
            return None;
        };
        let Some(on_change) = on_change else {
            return Some(self.loader.check_file(
                path.clone(),
                request.context.clone(),
                current_source.to_owned(),
                None,
            ));
        };
        let id = self.shared.waiters.fetch_add(1, Ordering::Relaxed) + 1;
        let stage = Arc::new(Mutex::new(Stage::default()));
        let images = self.clone();
        let req = request.clone();
        let decode_stage = stage.clone();
        let check = self.loader.check_file(
            path.clone(),
            request.context.clone(),
            current_source.to_owned(),
            Some(Box::new(move |stamped, result| match result {
                Ok(bytes) => {
                    images.decode(&req, stamped, bytes, id, &decode_stage, on_change);
                }
                Err(error) => {
                    let read = {
                        let mut s = lock(&decode_stage);
                        if s.cancelled {
                            return;
                        }
                        s.finished = true;
                        s.read.take()
                    };
                    drop(read);
                    on_change(Err(error));
                }
            })),
        );
        let reprioritize = check.reprioritize.clone();
        {
            let mut s = lock(&stage);
            if !s.cancelled && !s.finished && s.decode.is_none() {
                s.read = Some(check);
            }
        }
        let images = self.clone();
        Some(Ticket::new(
            move || images.give_up(&stage, id),
            reprioritize,
        ))
    }

    /// The bytes of `request` arrived: decodes them, or waits for the decode
    /// of the same key running.
    fn decode(
        &self,
        request: &Request,
        source: String,
        bytes: ImageData,
        id: u64,
        stage: &Mutex<Stage>,
        done: KeyedDone<V>,
    ) {
        let natural = self
            .natural(&source)
            .or_else(|| bytes.rgba().map(|(w, h, _)| Natural::Pixels(w, h)))
            .or_else(|| Natural::of(&bytes));
        let (key, target) = self.key(request, &source, natural);
        // Lock order is strictly stage -> pending -> loader.decodes so a
        // concurrent give_up cannot slip between recording s.decode and
        // inserting the waiter + decode ticket into pending.
        let (read, hit) = {
            let mut s = lock(stage);
            if s.cancelled {
                return;
            }
            let read = s.read.take();
            let mut pending = lock(&self.shared.pending);
            if let Some((decoded, lease)) = self.memory.get(&key) {
                s.finished = true;
                (read, Some((done, decoded, key, lease)))
            } else {
                s.decode = Some(key.clone());
                if let Some(p) = pending.get_mut(&key) {
                    p.waiters.push((id, done));
                } else {
                    let images = self.clone();
                    let job_key = key.clone();
                    let transient = bytes.rgba().is_some();
                    let ticket = self.loader.decode(request.priority, move || {
                        let result = (images.shared.decoder)(&bytes, &target);
                        images.decoded(job_key, result, transient);
                    });
                    pending.insert(
                        key,
                        Pending {
                            waiters: vec![(id, done)],
                            ticket,
                        },
                    );
                }
                (read, None)
            }
        };
        drop(read);
        if let Some((done, decoded, key, lease)) = hit {
            done(Ok((decoded, key, lease)));
        }
    }

    /// A decode ended: keeps the image and hands it to who waits.
    fn decoded(&self, key: Key, result: Result<(V, Natural, usize), String>, transient: bool) {
        let take = |key: &Key| {
            let entry = lock(&self.shared.pending).remove(key);
            entry.map(|p| p.waiters).unwrap_or_default()
        };
        match result {
            Ok((value, natural, cost)) => {
                let decoded = Decoded { value, natural };
                // Register before inserting: insertion can evict another bucket
                // of this source (or replace this key). Its callback releases
                // only that entry's hold, including concurrent replacements.
                {
                    let mut naturals = lock(&self.shared.naturals);
                    let entry = naturals.entry(key.source.clone()).or_insert((natural, 0));
                    entry.0 = natural;
                    entry.1 += 1;
                }
                // A file replaced mid-decode keeps its own key for waiters
                // while retiring immediately once those leases end. Re-claim
                // the stamp if L3 eviction cleared `files` during the decode:
                // once registered above, or an eviction now clears it again.
                let transient = transient || !self.loader.claim_current_file_source(&key.source);
                let lease = if transient {
                    self.memory
                        .insert_transient(key.clone(), decoded.clone(), cost)
                } else {
                    self.memory.insert(key.clone(), decoded.clone(), cost)
                };
                let mut waiters = take(&key);
                let last = waiters.pop();
                for (_, done) in waiters {
                    done(Ok((decoded.clone(), key.clone(), lease.clone())));
                }
                // The last waiter takes this lease itself: one kept here would
                // hold the entry for a moment after every waiter let go of it.
                if let Some((_, done)) = last {
                    done(Ok((decoded, key, lease)));
                }
            }
            Err(error) => {
                for (_, done) in take(&key) {
                    done(Err(error.clone()));
                }
            }
        }
    }

    /// Request `id` gave up: its read, or its place among a decode's
    /// waiters, goes (and the decode, when nobody else waits for it).
    fn give_up(&self, stage: &Mutex<Stage>, id: u64) {
        let (read, key) = {
            let mut s = lock(stage);
            s.cancelled = true;
            (s.read.take(), s.decode.take())
        };
        drop(read);
        let Some(key) = key else { return };
        let ticket = {
            let mut pending = lock(&self.shared.pending);
            let Some(p) = pending.get_mut(&key) else {
                return;
            };
            p.waiters.retain(|(w, _)| *w != id);
            if !p.waiters.is_empty() {
                return;
            }
            pending.remove(&key).map(|p| p.ticket)
        };
        drop(ticket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(source: &str, longest: u32) -> Key {
        Key {
            source: source.into(),
            longest,
            frames: Frames::All,
        }
    }

    #[test]
    fn invalid_declared_sizes_do_not_drive_decode_buckets() {
        let natural = Natural::Pixels(100, 50);
        let want = Want::natural(1.0);
        let without_declared = want.longest(natural, 1.0, None);
        for (width, height) in [
            (0.0, 10.0),
            (10.0, 0.0),
            (-1.0, 10.0),
            (10.0, -1.0),
            (f32::NAN, 10.0),
            (10.0, f32::NAN),
            (f32::INFINITY, 10.0),
            (10.0, f32::NEG_INFINITY),
        ] {
            let declared = crate::geometry::size(Points(width), Points(height));
            assert_eq!(
                want.longest(natural, 1.0, Some(declared)),
                without_declared,
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn small_boxed_images_decode_at_their_device_size_large_ones_bucket() {
        let boxed = |w: f32, h: f32, scale: f32| Want {
            size: crate::geometry::size(Points(w), Points(h)),
            scale,
            mode: ResizeMode::Contain,
        };
        // A 15pt box at 1x needs 15 device pixels. From a source a
        // decode is cheap from, it decodes at exactly 15 — not at the
        // 16 bucket, which the draw then resamples bilinearly into 15
        // and greys a 15px icon's strokes out.
        assert_eq!(
            boxed(15.0, 15.0, 1.0).longest(Natural::Pixels(192, 192), 1.0, None),
            15
        );
        assert_eq!(
            boxed(15.0, 15.0, 1.0).longest(Natural::Pixels(512, 512), 1.0, None),
            15
        );
        assert_eq!(
            boxed(15.0, 15.0, 2.0).longest(Natural::Pixels(512, 512), 1.0, None),
            30
        );
        // An SVG in the same box rasterizes at the same exact size.
        let icon = Natural::Vector(crate::geometry::size(Points(24.0), Points(24.0)));
        assert_eq!(boxed(15.0, 15.0, 1.0).longest(icon, 1.0, None), 15);
        // Never above the natural size.
        assert_eq!(
            boxed(15.0, 15.0, 1.0).longest(Natural::Pixels(20, 20), 1.0, None),
            15
        );
        assert_eq!(
            boxed(15.0, 15.0, 1.0).longest(Natural::Pixels(10, 10), 1.0, None),
            10
        );
        // A large source shown tiny keeps the bucket: its decode is not
        // cheap, and a thumbnail has no stroke to grey.
        assert_eq!(
            boxed(15.0, 15.0, 1.0).longest(Natural::Pixels(4000, 3000), 1.0, None),
            16
        );
        // At EXACT_SIDE (64) device pixels the decode is still exact...
        assert_eq!(
            boxed(64.0, 64.0, 1.0).longest(Natural::Pixels(512, 512), 1.0, None),
            64
        );
        assert_eq!(
            boxed(32.0, 32.0, 2.0).longest(Natural::Pixels(512, 512), 1.0, None),
            64
        );
        // ...past it, the bucket as before. The cap bounds the
        // per-pixel reloads exact decode adds while a view grows
        // (see growth_reloads_stay_bounded_under_the_exact_cap).
        assert_eq!(
            boxed(65.0, 65.0, 1.0).longest(Natural::Pixels(512, 512), 1.0, None),
            91
        );
        assert_eq!(
            boxed(100.0, 100.0, 1.0).longest(Natural::Pixels(512, 512), 1.0, None),
            128
        );
        assert_eq!(
            boxed(200.0, 200.0, 2.0).longest(Natural::Pixels(512, 512), 1.0, None),
            512
        );
        assert_eq!(
            boxed(300.0, 300.0, 2.0).longest(Natural::Pixels(512, 512), 1.0, None),
            512
        );
        // A vector past the cap buckets too, as before (200 -> 256).
        assert_eq!(boxed(200.0, 200.0, 1.0).longest(icon, 1.0, None), 256);
        assert_eq!(
            boxed(800.0, 800.0, 1.0).longest(Natural::Pixels(4000, 3000), 1.0, None),
            1024
        );
        // No box: the natural size, uncapped, as before.
        assert_eq!(
            Want::natural(1.0).longest(Natural::Pixels(4000, 3000), 1.0, None),
            4000
        );
    }

    #[test]
    fn growth_reloads_stay_bounded_under_the_exact_cap() {
        // Synthetic growth simulation (no window needed): a square
        // view growing 1 device px at a time. A reload fires only
        // when the ask exceeds the texture already held — the
        // platforms' growth check (`longest <= current texture` keeps
        // it) — so this counts distinct decode keys triggered and the
        // total decoded pixels (longest^2 for a square) for three
        // policies: the old bucket (`exact_side` 0), the submitted
        // 512-exact, and the capped [`EXACT_SIDE`] policy. 1px steps
        // are the worst case; coarser frame sampling reloads less.
        fn ask(px: u32, natural: u32, exact_side: u32) -> u32 {
            if exact_side > 0 && px <= exact_side && natural <= EXACT_NATURAL {
                px.min(natural)
            } else {
                bucket(natural, px)
            }
        }
        fn growth(start: u32, end: u32, natural: u32, exact_side: u32) -> (u32, u64) {
            let (mut reloads, mut pixels, mut current) = (0u32, 0u64, 0u32);
            for px in start..=end {
                let asked = ask(px, natural, exact_side);
                if asked > current {
                    reloads += 1;
                    pixels += u64::from(asked) * u64::from(asked);
                    current = asked;
                }
            }
            (reloads, pixels)
        }
        let natural = 512;
        // The simulation's capped policy is the real `Want::longest`.
        for px in 15..=500u32 {
            let want = Want {
                size: crate::geometry::size(Points(px as f32), Points(px as f32)),
                scale: 1.0,
                mode: ResizeMode::Contain,
            };
            assert_eq!(
                want.longest(Natural::Pixels(natural, natural), 1.0, None),
                ask(px, natural, EXACT_SIDE),
                "{px}px"
            );
        }
        // 15 -> 500px: bucket 11 reloads, 512-exact reloads on every
        // pixel (486), the 64 cap adds only the exact steps up to 64
        // plus the usual buckets above it (56), at ~1.15x the pixels.
        assert_eq!(growth(15, 500, natural, 0), (11, 524_080));
        assert_eq!(growth(15, 500, natural, 512), (486, 41_790_735));
        assert_eq!(growth(15, 500, natural, EXACT_SIDE), (56, 604_575));
        // Window resize 40 -> 500px: same shape, smaller absolute count.
        assert_eq!(growth(40, 500, natural, 0), (8, 522_271));
        assert_eq!(growth(40, 500, natural, EXACT_SIDE), (31, 585_050));
        // Growth confined to the exact range reloads per pixel, but
        // every decode is at most 64px from a <=1024px source.
        assert_eq!(growth(15, 64, natural, EXACT_SIDE), (50, 88_425));
    }

    #[test]
    fn unique_sources_release_metadata_but_keep_active_images() {
        let budget = Budget::new(8);
        let images = Images::new(&budget, |_, _| unreachable!());
        let active = key("active", 1);
        images.decoded(active.clone(), Ok((7_u32, Natural::Pixels(1, 1), 4)), false);
        let (_, lease) = images.memory.get(&active).unwrap();
        for i in 0..10_000 {
            let source = format!("inline:{i}");
            images.decoded(key(&source, 1), Ok((i, Natural::Pixels(1, 1), 4)), false);
            assert_eq!(budget.used(), 8);
            assert_eq!(lock(&images.shared.naturals).len(), 2);
        }
        assert_eq!(images.natural("active"), Some(Natural::Pixels(1, 1)));
        assert_eq!(images.memory.get(&active).unwrap().0.value, 7);
        assert_eq!(images.natural("inline:0"), None);
        budget.clear();
        assert_eq!(lock(&images.shared.naturals).len(), 1);
        drop(lease);
        budget.clear();
        assert!(lock(&images.shared.naturals).is_empty());
    }

    #[test]
    fn metadata_lives_until_the_last_bucket_and_replacement_go() {
        let budget = Budget::new(100);
        let evictions = Arc::new(AtomicU64::new(0));
        let heard = evictions.clone();
        let images = Images::with_on_evict(
            &budget,
            |_, _| unreachable!(),
            move |_: &u32| {
                heard.fetch_add(1, Ordering::Relaxed);
            },
        );
        let small = key("photo", 1);
        let large = key("photo", 2);
        let natural = Natural::Pixels(2, 2);
        images.decoded(small.clone(), Ok((1, natural, 4)), false);
        images.decoded(large.clone(), Ok((2, natural, 16)), false);
        images.decoded(small.clone(), Ok((3, natural, 4)), false);
        assert_eq!(lock(&images.shared.naturals)["photo"].1, 2);
        images.memory.remove(&small);
        assert_eq!(images.natural("photo"), Some(natural));
        images.memory.remove(&large);
        assert_eq!(images.natural("photo"), None);
        assert_eq!(evictions.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn failed_decodes_keep_no_metadata_and_successful_ones_report_the_decoder_size() {
        let images = Images::new(&Budget::new(16), |_, _| unreachable!());
        images.decoded(key("bad", 0), Err("invalid pixels".into()), false);
        assert!(lock(&images.shared.naturals).is_empty());
        // Some formats have no header Natural::of can read. The decoder's
        // dimensions must still be remembered while the picture is retained.
        images.decoded(
            key("opaque-header", 0),
            Ok((1_u32, Natural::Pixels(2, 2), 16)),
            false,
        );
        assert_eq!(images.natural("opaque-header"), Some(Natural::Pixels(2, 2)));
    }

    #[test]
    fn rgba_frames_evict_when_unleased_without_displacing_static_images() {
        use std::sync::mpsc;

        let budget = Budget::new(256);
        let (evict_tx, evict_rx) = mpsc::channel();
        let images = Images::with_on_evict(
            &budget,
            |bytes, _| {
                let (w, h, pixels) = bytes.rgba().ok_or_else(|| "expected rgba".to_owned())?;
                Ok((pixels[0], Natural::Pixels(w, h), pixels.len()))
            },
            move |value: &u8| {
                let _ = evict_tx.send(*value);
            },
        );
        for i in 0..4 {
            images.decoded(
                key(&format!("asset:/icon-{i}.png"), 4),
                Ok((i as u8, Natural::Pixels(4, 4), 16)),
                false,
            );
        }
        assert_eq!(budget.used(), 64);

        let context = crate::image::loader::Context::default();
        let mut current: Option<Lease> = None;
        for i in 0u8..64 {
            let src = crate::element::ImageSrc::rgba(4, 4, vec![i; 4 * 4 * 4]);
            let uri: std::sync::Arc<str> = src.uri.to_arc();
            let request = Request {
                location: crate::image::loader::Location::Memory(uri.clone(), src.data.unwrap()),
                context: context.clone(),
                declared: None,
                want: Want::natural(1.0),
                frames: Frames::All,
                priority: crate::image::loader::Priority::Visible,
                progress: None,
            };
            let (tx, rx) = mpsc::channel();
            let _ticket = images.load(
                request,
                Box::new(move |res| {
                    let _ = tx.send(res);
                }),
            );
            let (decoded, lease) = rx.recv().unwrap().unwrap();
            assert_eq!(decoded.value, i);
            assert_eq!(images.natural(&uri), Some(Natural::Pixels(4, 4)));
            current = Some(lease);
            if i > 0 {
                // Wait for the previous frame's worker + view leases to release.
                assert_eq!(
                    evict_rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .expect("previous transient RGBA frame should evict"),
                    i - 1
                );
            }
        }
        assert_eq!(budget.used(), 64 + 64);
        drop(current);
        assert_eq!(
            evict_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("final transient RGBA frame should evict"),
            63
        );
        assert_eq!(budget.used(), 64);
        assert_eq!(lock(&images.shared.naturals).len(), 4);
        for i in 0..4 {
            assert!(
                images
                    .memory
                    .contains(&key(&format!("asset:/icon-{i}.png"), 4))
            );
        }
    }
}
