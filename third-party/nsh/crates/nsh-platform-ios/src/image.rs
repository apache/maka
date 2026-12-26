//! Image loading: fetch (NSURLSession, reporting progress, or file) once
//! per URI (a source that carries its bytes, a `data:` URI or a blob, is not
//! fetched: they are wrapped in an `NSData` without a copy; a pixel buffer's
//! pixels become an image as they are, with no decode), downsample-decode with ImageIO on a background queue at each
//! requested pixel size, cache decoded images in an `NSCache` (purged under
//! memory pressure and when the surface goes to the background), coalesce concurrent requests and cancel downloads
//! nobody waits for. `Image.prefetch` / `getSize` keep the bytes they
//! fetched for the views that show them next. Remote images go through the
//! surface's disk cache ([`nsh_core::image::DiskCache`]): it is read on a
//! background queue, and a download starts (revalidating a stale copy)
//! only when it holds no fresh one.
//!
//! SVG images (sniffed from their bytes) are drawn by [`nsh_core::svg`] at
//! the requested pixel size instead, then blurred, filtered, tinted and
//! cached as bitmaps; their size is their intrinsic size in points.
//! Canvases draw the rasterized bitmap, as for any other image.

use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use nsh_core::{
    ImageData, ImageSource, NodeId, ResizeMode,
    geometry::{Points, Size},
    image::{CacheHeaders, DiskCache, Fetched, Lookup},
};
use nsh_platform_apple::{
    image_source::{self, source_size},
    notifications::{ICON_PIXELS, IconLoaded},
};
use objc2::{
    AnyThread, DefinedClass, Message, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGFloat,
    kCFBooleanTrue,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSCache, NSData, NSDataReadingOptions, NSError, NSHTTPURLResponse, NSMutableURLRequest,
    NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest, NSURLResponse, NSURLSession,
    NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyColorModel, kCGImagePropertyColorModelGray,
    kCGImagePropertyDepth, kCGImagePropertyHasAlpha, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCacheImmediately,
    kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_ui_kit::{UIImage, UIImageOrientation};
use rustc_hash::FxHashMap;

/// Decoded images kept in memory (bytes), before `NSCache` evicts.
const CACHE_BYTES: usize = 96 << 20;
const DECODED_BYTES: usize = 64 << 20;
const MAX_THUMBNAIL_SIDE: u32 = 8192;

/// A decoded image handed from a background queue to the main thread,
/// with the pixel size of its source (before downsampling: `onLoad`
/// reports it, whatever size the view decodes at; an SVG's is in whole
/// points).
#[derive(Clone)]
pub(crate) struct DecodedImage {
    pub(crate) image: Retained<UIImage>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Its own size (an SVG's in points: what it lays out at), whatever size
    /// it was decoded at; `object-fit: none` and `scale-down` fit this.
    natural: nsh_core::image::Natural,
    cost: usize,
    /// Whether re-decoding at a larger pixel limit can produce sharper pixels.
    pub(crate) can_sharpen: bool,
}

impl DecodedImage {
    /// Its natural size in points for `objectFit`: `source`'s declared size,
    /// else an SVG's points or a bitmap's source pixels over its file name's
    /// density (never over the screen scale). Matches macOS.
    pub(crate) fn natural_points(&self, source: Option<&ImageSource>) -> (f32, f32) {
        if let Some(size) = source.and_then(|s| s.size).filter(|s| {
            s.width.0.is_finite() && s.height.0.is_finite() && s.width.0 > 0.0 && s.height.0 > 0.0
        }) {
            return (size.width.0, size.height.0);
        }
        let density = source.map_or(1.0, |s| nsh_core::image::loader::density(&s.uri));
        let points = self.natural.points(density);
        (points.width.0, points.height.0)
    }
}

define_class!(
    /// A cache entry: [`DecodedImage`] as an object.
    #[unsafe(super(NSObject))]
    #[ivars = DecodedImage]
    struct CachedImage;
);

impl CachedImage {
    fn new(image: DecodedImage) -> Retained<Self> {
        let this = Self::alloc().set_ivars(image);
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

// SAFETY: UIImage is immutable and documented as safe to use from any
// thread; it is only created off the main thread and then moved.
unsafe impl Send for DecodedImage {}

/// Where an `asset:/path` URI points.
#[derive(Debug, Clone)]
pub enum AssetBase {
    /// Served over HTTP (the dev server): `http://host:port/assets/`.
    Http(String),
    /// A directory on disk (built app resources).
    Directory(std::path::PathBuf),
}

/// Reads `asset:/…` files for the engine (fonts): synchronously, on the
/// engine thread.
pub(crate) struct AssetReader(pub(crate) Option<AssetBase>);

impl nsh_engine::Assets for AssetReader {
    fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
        let path = uri
            .strip_prefix("asset:/")
            .ok_or_else(|| format!("not an asset URI: {uri}"))?;
        match &self.0 {
            Some(AssetBase::Directory(dir)) => {
                std::fs::read(dir.join(path)).map_err(|e| e.to_string())
            }
            Some(AssetBase::Http(base)) => {
                let url = url(&format!("{base}{path}")).ok_or("bad asset URL")?;
                NSData::dataWithContentsOfURL_options_error(&url, NSDataReadingOptions::empty())
                    .map(|d| d.to_vec())
                    .map_err(|e| e.localizedDescription().to_string())
            }
            None => Err("no asset location configured".to_owned()),
        }
    }
}

enum Source {
    Url(Retained<NSURL>),
    File(std::path::PathBuf),
    /// A `data:` URI (base64), decoded off the main thread.
    Data,
}

/// What the loader tells the mounter, on the main thread.
pub(crate) enum LoadEvent {
    /// The image for cache key `key` (request `id`) decoded (or failed).
    Decoded {
        id: u64,
        key: String,
        result: Result<DecodedImage, String>,
    },
    /// Bytes of `uri` (download `id`) arrived so far, of `total` (0: unknown).
    Progress {
        id: u64,
        uri: String,
        loaded: u64,
        total: u64,
    },
    /// The bytes of `uri` arrived (or failed): the loader's own step,
    /// passed back to [`ImageLoader::bytes_ready`].
    Bytes {
        id: u64,
        uri: String,
        result: Result<Retained<NSData>, String>,
    },
    /// `Image.getSize` / `Image.prefetch` request `id`: the image's pixel
    /// size.
    Info {
        id: u32,
        result: Result<(u32, u32), String>,
    },
    /// The disk cache holds no fresh copy of `uri`: download it with
    /// `headers` (a stale copy's validators), passed back to
    /// [`ImageLoader::download`].
    Download {
        id: u64,
        uri: String,
        headers: Vec<(&'static str, String)>,
    },
}

// SAFETY: NSData is immutable and thread-safe; the rest is plain data.
unsafe impl Send for LoadEvent {}

/// Delivers [`LoadEvent`]s; always called on the main thread.
pub(crate) type Notify = std::sync::Arc<dyn Fn(LoadEvent) + Send + Sync>;

fn on_main(notify: &Notify, event: LoadEvent) {
    let notify = notify.clone();
    DispatchQueue::main().exec_async(move || notify(event));
}

/// A decode waiting for its bytes, or decoding.
struct Inflight {
    id: u64,
    uri: String,
    decoding: Decoding,
    transient: bool,
    waiters: Vec<NodeId>,
}

/// What a download is for.
enum Want {
    /// Decode for this cache key and request instance.
    Decode { id: u64, key: String },
    /// Answer an `Image.getSize` / `Image.prefetch` request.
    Info(u32),
}

/// One download (or file read) per URI, whatever it is for.
struct Download {
    id: u64,
    task: Option<Retained<NSURLSessionDataTask>>,
    wants: Vec<Want>,
}

/// What [`ImageLoader::trim`] lets go of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trim {
    /// The surface went to the background: the decoded images.
    Background,
    /// The system runs short of memory: the fetched bytes too.
    Pressure,
}

/// A surface's image caches, kept only to show images faster: the decoded
/// images, and the bytes `Image.prefetch` / `getSize` fetched. Clones share
/// the caches, so the process's memory observer trims them without the
/// mounter ([`crate::system::observe_memory`]).
#[derive(Clone)]
pub(crate) struct ImageCaches {
    cache: Retained<NSCache<NSString, CachedImage>>,
    data: Retained<NSCache<NSString, NSData>>,
}

impl ImageCaches {
    /// Lets go of the decoded images, and under memory pressure of the
    /// fetched bytes too. `NSCache` evicts on its own only as and when the
    /// system decides; going to the background and memory warnings release
    /// it here at once. A view showing an image holds it itself: nothing on
    /// screen changes, and a view that asks again decodes again.
    pub(crate) fn trim(&self, trim: Trim) {
        // SAFETY: plain NSCache calls.
        unsafe {
            self.cache.removeAllObjects();
            if trim == Trim::Pressure {
                self.data.removeAllObjects();
            }
        }
    }
}

#[cfg(test)]
impl ImageCaches {
    /// Keeps a decoded image and fetched bytes under `key`.
    pub(crate) fn fill(&self, key: &str) {
        let decoded = DecodedImage {
            image: UIImage::new(),
            width: 1,
            height: 1,
            natural: nsh_core::image::Natural::Pixels(1, 1),
            cost: 4,
            can_sharpen: false,
        };
        let key = NSString::from_str(key);
        // SAFETY: NSString keys and the declared values.
        unsafe {
            self.cache
                .setObject_forKey_cost(&CachedImage::new(decoded), &key, 4);
            self.data
                .setObject_forKey_cost(&NSData::with_bytes(b"bytes"), &key, 5);
        }
    }

    /// Whether the decoded image and the fetched bytes under `key` are kept.
    pub(crate) fn holds(&self, key: &str) -> (bool, bool) {
        let key = NSString::from_str(key);
        // SAFETY: plain NSCache lookups with an NSString key.
        unsafe {
            (
                self.cache.objectForKey(&key).is_some(),
                self.data.objectForKey(&key).is_some(),
            )
        }
    }
}

/// Result of a request.
pub(crate) enum Request {
    /// Already decoded.
    Ready(DecodedImage),
    /// Loading; [`ImageLoader::finish`] is called on the main thread.
    Pending,
}

pub(crate) struct ImageLoader {
    cache: Retained<NSCache<NSString, CachedImage>>,
    /// Encoded images fetched by `Image.prefetch` / `Image.getSize`, until
    /// a view decodes them (purged under memory pressure).
    data: Retained<NSCache<NSString, NSData>>,
    inflight: FxHashMap<String, Inflight>,
    downloads: FxHashMap<String, Download>,
    next_id: u64,
    asset_base: Option<AssetBase>,
    notify: Notify,
    /// What the app may load, checked at every redirect.
    access: std::sync::Arc<nsh_engine::Access>,
    files: std::sync::Arc<nsh_core::access::MediaFiles>,
    /// The disk cache remote images go through.
    disk: Option<DiskCache>,
}

impl ImageLoader {
    /// Where `asset:/` URIs resolve.
    pub(crate) fn asset_base(&self) -> Option<&AssetBase> {
        self.asset_base.as_ref()
    }

    pub(crate) fn new(
        asset_base: Option<AssetBase>,
        notify: Notify,
        access: std::sync::Arc<nsh_engine::Access>,
        files: std::sync::Arc<nsh_core::access::MediaFiles>,
        disk: Option<DiskCache>,
    ) -> Self {
        // SAFETY: fresh caches with NSString keys and the declared values;
        // plain setters.
        let (cache, data) = unsafe {
            let cache = NSCache::new();
            cache.setTotalCostLimit(CACHE_BYTES);
            let data = NSCache::new();
            data.setTotalCostLimit(DATA_BYTES);
            (cache, data)
        };
        Self {
            cache,
            data,
            inflight: FxHashMap::default(),
            downloads: FxHashMap::default(),
            next_id: 0,
            asset_base,
            notify,
            access,
            files,
            disk,
        }
    }

    /// What it keeps only to show images faster ([`ImageCaches::trim`]).
    pub(crate) fn caches(&self) -> ImageCaches {
        ImageCaches {
            cache: self.cache.clone(),
            data: self.data.clone(),
        }
    }

    /// Cache key: the same URI decoded at different sizes (or blurred or
    /// filtered differently) is a different image.
    pub(crate) fn key(uri: &str, max_pixels: u32, cover: Option<(u32, u32)>, look: Look) -> String {
        let mut key = format!("{max_pixels}@");
        if let Some((width, height)) = cover {
            key.push_str(&format!("c{width}x{height}@"));
        }
        if look.blur > 0.0 {
            key.push_str(&format!("b{}@", look.blur));
        }
        if let Some(m) = look.matrix {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            m.map(f32::to_bits).hash(&mut h);
            key.push_str(&format!("m{:x}@", h.finish()));
        }
        key.push_str(uri);
        key
    }

    /// Requests `uri` for `view`, decoded to at most `max_pixels` on its
    /// longer side (0 = natural size), or for `cover` large enough to fill a
    /// view of that pixel size ([`decode_side`]); completions come as
    /// [`LoadEvent::Decoded`]. `data` is its bytes, when the source carries
    /// them (a `data:` URI, a blob): `uri` is then only the cache key.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request(
        &mut self,
        view: NodeId,
        uri: &str,
        data: Option<&ImageData>,
        max_pixels: u32,
        cover: Option<(u32, u32)>,
        scale: f64,
        look: Look,
    ) -> Request {
        let key = Self::key(uri, max_pixels, cover, look);
        let transient = data.is_some_and(|d| d.rgba().is_some());
        // SAFETY: NSString key and CachedImage value, as declared.
        if !transient
            && let Some(cached) = unsafe { self.cache.objectForKey(&NSString::from_str(&key)) }
        {
            return Request::Ready(cached.ivars().clone());
        }
        if let Some(inflight) = self.inflight.get_mut(&key) {
            inflight.transient &= transient;
            if !inflight.waiters.contains(&view) {
                inflight.waiters.push(view);
            }
            return Request::Pending;
        }
        let decoding = Decoding {
            max_pixels,
            cover,
            scale,
            blur: look.blur as f64 * scale,
            matrix: look.matrix,
        };
        self.next_id += 1;
        let id = self.next_id;
        self.inflight.insert(
            key.clone(),
            Inflight {
                id,
                uri: uri.to_owned(),
                decoding,
                transient,
                waiters: vec![view],
            },
        );
        match data {
            Some(data) if data.rgba().is_some() => self.serve_pixels(uri, data, id, key),
            Some(data) => self.serve(uri, &ns_data(data), Want::Decode { id, key }),
            None => self.fetch(uri, Want::Decode { id, key }),
        }
        Request::Pending
    }

    /// Makes the image of pixel buffer `data` for request `id` of `key` on
    /// a background queue: over its pixels, with no `NSData` or decode
    /// ([`decode_pixels`]).
    fn serve_pixels(&self, uri: &str, data: &ImageData, id: u64, key: String) {
        let Some(inflight) = self.inflight.get(&key).filter(|i| i.id == id) else {
            return;
        };
        let decoding = inflight.decoding;
        let data = data.clone();
        let notify = self.notify.clone();
        let what = uri.to_owned();
        DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
            DispatchQueueGlobalPriority::Default,
        ))
        .exec_async(move || {
            let result =
                decode_pixels(&data, decoding).ok_or_else(|| format!("cannot show {what}"));
            on_main(&notify, LoadEvent::Decoded { id, key, result });
        });
    }

    /// `Image.getSize` (and `Image.prefetch`): the pixel size of `uri`,
    /// keeping its bytes for the views that show it next.
    pub(crate) fn info(&mut self, id: u32, uri: &str) {
        self.fetch(uri, Want::Info(id));
    }

    /// The views waiting for `uri`'s download `id` (empty if `id` is stale).
    pub(crate) fn waiting(&self, id: u64, uri: &str) -> Vec<NodeId> {
        if !self.downloads.get(uri).is_some_and(|d| d.id == id) {
            return Vec::new();
        }
        self.inflight
            .values()
            .filter(|i| i.uri == uri)
            .flat_map(|i| i.waiters.iter().copied())
            .collect()
    }

    /// Gets the bytes of `uri` for `want`: from the data cache, a running
    /// download, or a new one.
    fn fetch(&mut self, uri: &str, want: Want) {
        // SAFETY: NSString key and NSData value, as declared.
        if let Some(data) = unsafe { self.data.objectForKey(&NSString::from_str(uri)) } {
            self.serve(uri, &data, want);
            return;
        }
        if let Some(download) = self.downloads.get_mut(uri) {
            download.wants.push(want);
            return;
        }
        self.next_id += 1;
        let id = self.next_id;
        let notify = self.notify.clone();
        let remote = uri.starts_with("http://") || uri.starts_with("https://");
        let task = match self.resolve(uri) {
            // The disk cache is read off the main thread; the download
            // starts from there (`LoadEvent::Download`) unless it holds a
            // fresh copy.
            Some(Source::Url(_)) if remote && self.disk.is_some() => {
                let cache = self.disk.clone().expect("a disk cache");
                let access = self.access.clone();
                let uri = uri.to_owned();
                DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ))
                .exec_async(move || {
                    // A copy that came through a redirect the app may no
                    // longer follow is dropped there: it downloads again.
                    let event = match cache.lookup(&uri, &access) {
                        Lookup::Fresh(bytes) => LoadEvent::Bytes {
                            id,
                            uri,
                            result: Ok(ns_data(&bytes)),
                        },
                        lookup => LoadEvent::Download {
                            id,
                            headers: lookup.request_headers(),
                            uri,
                        },
                    };
                    on_main(&notify, event);
                });
                None
            }
            Some(Source::Url(url)) => Some(crate::image::download(
                id,
                &url,
                uri.to_owned(),
                &[],
                None,
                notify,
                self.access.clone(),
            )),
            Some(Source::File(path)) => {
                // The engine checks asset: paths stay inside the app's bundle.
                // Other local images must still be opened under their read root.
                let files = if uri.starts_with("asset:/") && nsh_core::access::is_inside_assets(uri)
                {
                    Default::default()
                } else {
                    self.files.clone()
                };
                let uri = uri.to_owned();
                DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ))
                .exec_async(move || {
                    let result = nsh_core::image::loader::read_file(&path, &files)
                        .map(|bytes| ns_data(&bytes))
                        .map_err(|e| format!("{}: {e}", path.display()));
                    on_main(&notify, LoadEvent::Bytes { id, uri, result });
                });
                None
            }
            Some(Source::Data) => {
                let uri = uri.to_owned();
                DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ))
                .exec_async(move || {
                    let result = nsh_core::image::decode_data_uri(&uri)
                        .map(|(_, bytes)| NSData::from_vec(bytes));
                    on_main(&notify, LoadEvent::Bytes { id, uri, result });
                });
                None
            }
            None => {
                let result = Err(format!("unsupported image source `{uri}`"));
                on_main(
                    &notify,
                    LoadEvent::Bytes {
                        id,
                        uri: uri.to_owned(),
                        result,
                    },
                );
                None
            }
        };
        self.downloads.insert(
            uri.to_owned(),
            Download {
                id,
                task,
                wants: vec![want],
            },
        );
    }

    /// Downloads `uri` through the disk cache, with `headers` (main thread),
    /// unless nobody waits for it any more.
    pub(crate) fn download(&mut self, id: u64, uri: &str, headers: &[(&'static str, String)]) {
        // Gone (nobody waits), superseded by a newer request, or already started.
        if self
            .downloads
            .get(uri)
            .is_none_or(|d| d.id != id || d.task.is_some())
        {
            return;
        }
        let Some(url) = url(uri) else {
            self.bytes_ready(id, uri, Err(format!("bad URL {uri}")));
            return;
        };
        let task = crate::image::download(
            id,
            &url,
            uri.to_owned(),
            headers,
            self.disk.clone(),
            self.notify.clone(),
            self.access.clone(),
        );
        if let Some(download) = self.downloads.get_mut(uri)
            && download.id == id
        {
            download.task = Some(task);
        }
    }

    /// The bytes of a download arrived (main thread).
    pub(crate) fn bytes_ready(
        &mut self,
        id: u64,
        uri: &str,
        result: Result<Retained<NSData>, String>,
    ) {
        if self.downloads.get(uri).is_none_or(|d| d.id != id) {
            return;
        }
        let Some(download) = self.downloads.remove(uri) else {
            return;
        };
        match result {
            Ok(data) => {
                if download.wants.iter().any(|w| matches!(w, Want::Info(_))) {
                    // Kept for the views that show it next.
                    // SAFETY: NSString key and NSData value, as declared.
                    unsafe {
                        self.data
                            .setObject_forKey_cost(&data, &NSString::from_str(uri), data.len())
                    };
                }
                for want in download.wants {
                    self.serve(uri, &data, want);
                }
            }
            Err(message) => {
                for want in download.wants {
                    let event = match want {
                        Want::Decode { id, key } => LoadEvent::Decoded {
                            id,
                            key,
                            result: Err(message.clone()),
                        },
                        Want::Info(id) => LoadEvent::Info {
                            id,
                            result: Err(message.clone()),
                        },
                    };
                    // The mounter is busy calling us: answer on the next turn.
                    on_main(&self.notify, event);
                }
            }
        }
    }

    /// Decodes or measures `data` for `want`.
    fn serve(&self, uri: &str, data: &NSData, want: Want) {
        match want {
            Want::Decode { id, key } => {
                let Some(inflight) = self.inflight.get(&key).filter(|i| i.id == id) else {
                    return;
                };
                let decoding = inflight.decoding;
                let data = data.retain();
                let notify = self.notify.clone();
                let what = uri.to_owned();
                // SAFETY: NSData is immutable and thread-safe.
                let data = unsafe { Shared::new(data) };
                DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ))
                .exec_async(move || {
                    let data = data.get();
                    // SAFETY: NSData is toll-free bridged with CFData.
                    let cf = unsafe { &*(Retained::as_ptr(data) as *const CFData) };
                    let result =
                        decode(cf, decoding).ok_or_else(|| format!("cannot decode {what}"));
                    on_main(&notify, LoadEvent::Decoded { id, key, result });
                });
            }
            Want::Info(id) => {
                // An SVG's size takes parsing it: measured off the main
                // thread, as decodes are.
                let notify = self.notify.clone();
                let what = uri.to_owned();
                // SAFETY: NSData is immutable and thread-safe.
                let data = unsafe { Shared::new(data.retain()) };
                DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
                    DispatchQueueGlobalPriority::Default,
                ))
                .exec_async(move || {
                    // SAFETY: NSData is toll-free bridged with CFData.
                    let cf = unsafe { &*(Retained::as_ptr(data.get()) as *const CFData) };
                    let result =
                        info_size(cf).ok_or_else(|| format!("cannot read the size of {what}"));
                    on_main(&notify, LoadEvent::Info { id, result });
                });
            }
        }
    }

    /// `view` no longer wants `key`; cancels the download if nobody does.
    pub(crate) fn cancel(&mut self, view: NodeId, key: &str) {
        let Some(inflight) = self.inflight.get_mut(key) else {
            return;
        };
        inflight.waiters.retain(|&v| v != view);
        if !inflight.waiters.is_empty() {
            return;
        }
        let uri = inflight.uri.clone();
        self.inflight.remove(key);
        let Some(download) = self.downloads.get_mut(&uri) else {
            return;
        };
        download
            .wants
            .retain(|w| !matches!(w, Want::Decode { key: k, .. } if k == key));
        if download.wants.is_empty() {
            if let Some(task) = &download.task {
                task.cancel();
            }
            self.downloads.remove(&uri);
        }
    }

    #[cfg(test)]
    pub(crate) fn inflight_id(&self, key: &str) -> Option<u64> {
        self.inflight.get(key).map(|i| i.id)
    }

    /// Completes a load (main thread). Returns the views waiting for this
    /// request instance, or `None` if the decode was already cancelled or
    /// superseded by a newer request for the same cache key.
    pub(crate) fn finish(
        &mut self,
        id: u64,
        key: &str,
        result: &Result<DecodedImage, String>,
    ) -> Option<Vec<NodeId>> {
        if !self.inflight.get(key).is_some_and(|i| i.id == id) {
            return None;
        }
        let inflight = self.inflight.remove(key)?;
        if let Ok(decoded) = result {
            if !inflight.transient {
                // SAFETY: NSString key and CachedImage value, as declared.
                unsafe {
                    self.cache.setObject_forKey_cost(
                        &CachedImage::new(decoded.clone()),
                        &NSString::from_str(key),
                        decoded.cost,
                    )
                };
            }
            // Shown now: the encoded bytes are not needed any more.
            // SAFETY: an NSString key, as declared.
            unsafe {
                self.data
                    .removeObjectForKey(&NSString::from_str(&inflight.uri))
            };
        }
        Some(inflight.waiters)
    }

    fn resolve(&self, uri: &str) -> Option<Source> {
        if let Some(path) = uri.strip_prefix("asset:/") {
            return match self.asset_base.as_ref()? {
                AssetBase::Http(base) => url(&format!("{base}{path}")).map(Source::Url),
                AssetBase::Directory(dir) => {
                    Some(Source::File(dir.join(path.trim_start_matches('/'))))
                }
            };
        }
        if uri.starts_with("http://") || uri.starts_with("https://") {
            return url(uri).map(Source::Url);
        }
        if uri.starts_with("data:") {
            return Some(Source::Data);
        }
        // `file:` sources resolve as the core checked them: the URL's
        // decoded path, never the raw string minus its scheme.
        if uri.starts_with("file:") {
            return nsh_core::access::file_url_path(uri).map(Source::File);
        }
        uri.starts_with('/').then(|| Source::File(uri.into()))
    }
}

/// The icons of the notifications waiting for them
/// ([`nsh_core::notifications::Notification::icon`]): the root waits for
/// them in the loader, as for an offscreen canvas's images.
#[derive(Default)]
pub(crate) struct NotificationIcons {
    /// Each waits for the image of a cache key.
    waiting: Vec<(String, IconLoaded)>,
}

impl NotificationIcons {
    /// Loads `source` for a notification; `done` runs on the main thread,
    /// before this returns when it is in memory.
    pub(crate) fn load(
        &mut self,
        loader: &mut ImageLoader,
        source: &ImageSource,
        scale: f64,
        done: IconLoaded,
    ) {
        let look = Look::default();
        let request = loader.request(
            nsh_core::ROOT_ID,
            &source.uri,
            source.data.as_ref(),
            ICON_PIXELS,
            None,
            scale,
            look,
        );
        match request {
            Request::Ready(decoded) => done(first_frame(&decoded)),
            Request::Pending => {
                let key = ImageLoader::key(&source.uri, ICON_PIXELS, None, look);
                self.waiting.push((key, done));
            }
        }
    }

    /// The image of cache key `key` finished loading, or failed.
    pub(crate) fn image_loaded(&mut self, key: &str, result: &Result<DecodedImage, String>) {
        for (_, done) in self.waiting.extract_if(.., |(waits, _)| waits == key) {
            done(result.as_ref().map_err(Clone::clone).and_then(first_frame));
        }
    }
}

/// The bitmap of `decoded`; an animation's first frame.
fn first_frame(decoded: &DecodedImage) -> Result<CFRetained<CGImage>, String> {
    // SAFETY: plain getters of an immutable image.
    let image = unsafe {
        let first = decoded.image.images().and_then(|i| i.firstObject());
        first.as_ref().unwrap_or(&decoded.image).CGImage()
    };
    image
        .map(Into::into)
        .ok_or_else(|| "the image has no bitmap".to_owned())
}

/// `data`'s bytes as an `NSData`, not copied: the `NSData` keeps `data`
/// alive until it is deallocated.
fn ns_data(data: &ImageData) -> Retained<NSData> {
    use std::ffi::c_void;

    use block2::{DynBlock, RcBlock};
    let keep = data.clone();
    let bytes = keep.bytes();
    let (ptr, len) = (bytes.as_ptr() as *mut c_void, bytes.len());
    // Dropping the block (when the NSData goes) drops `keep`.
    let dealloc = RcBlock::new(move |_: *mut c_void, _: usize| {
        let _ = &keep;
    });
    let dealloc: &DynBlock<dyn Fn(*mut c_void, usize) + 'static> = &dealloc;
    // SAFETY: an immutable NSData only reads the bytes, which the
    // deallocator block keeps alive (`ImageData` is shared and immutable)
    // for as long as the NSData lives.
    unsafe {
        msg_send![
            NSData::alloc(),
            initWithBytesNoCopy: ptr,
            length: len,
            deallocator: dealloc,
        ]
    }
}

/// An object moved to another thread.
struct Shared<T>(T);

// SAFETY: only constructed (unsafely) for thread-safe objects.
unsafe impl<T> Send for Shared<T> {}

impl<T> Shared<T> {
    /// # Safety
    ///
    /// `T` must be safe to use from any thread.
    unsafe fn new(value: T) -> Self {
        Self(value)
    }

    fn get(&self) -> &T {
        &self.0
    }
}

fn url(s: &str) -> Option<Retained<NSURL>> {
    NSURL::URLWithString(&NSString::from_str(s))
}

/// How a decoded image is changed: `blurRadius` plus `blur()` filters (in
/// points), and the composed color matrix of the other filters.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Look {
    pub(crate) blur: f32,
    pub(crate) matrix: Option<[f32; 20]>,
}

/// How to decode: the longer side in pixels (0: natural), the pixel size
/// of a view the image fills ([`fills`]), the screen scale, the blur radius in pixels, a color
/// matrix.
#[derive(Clone, Copy)]
struct Decoding {
    max_pixels: u32,
    cover: Option<(u32, u32)>,
    scale: f64,
    blur: f64,
    matrix: Option<[f32; 20]>,
}

/// Bytes of a download kept at most for `Image.prefetch` / `getSize`.
const DATA_BYTES: usize = 32 << 20;

/// Progress reports at most this often (a download reports its end too).
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

struct DownloadIvars {
    id: u64,
    uri: String,
    notify: Notify,
    access: std::sync::Arc<nsh_engine::Access>,
    /// The disk cache it goes through.
    cache: Option<DiskCache>,
    data: std::sync::Mutex<DownloadState>,
}

#[derive(Default)]
struct DownloadState {
    bytes: Vec<u8>,
    total: u64,
    status: isize,
    headers: CacheHeaders,
    /// The redirects followed so far: the disk cache keeps them with the
    /// copy and checks them again before it serves it.
    redirects: Vec<String>,
    reported: Option<std::time::Instant>,
}

define_class!(
    /// A download's delegate: collects the bytes and reports progress.
    #[unsafe(super(NSObject))]
    #[name = "NshImageDownload"]
    #[ivars = DownloadIvars]
    struct ImageDownload;

    unsafe impl NSObjectProtocol for ImageDownload {}

    unsafe impl NSURLSessionDelegate for ImageDownload {}

    unsafe impl NSURLSessionTaskDelegate for ImageDownload {
        // Redirects are followed only to what the app may load: a refused
        // hop is never requested (the 3xx response then ends the load).
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn will_redirect(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionTask,
            _response: &NSHTTPURLResponse,
            request: &NSURLRequest,
            completion: &block2::DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            let ivars = self.ivars();
            let next = request
                .URL()
                .and_then(|u| u.absoluteString())
                .map(|u| u.to_string());
            // The app's own assets (the dev server's) are not network access.
            let granted = if ivars.uri.starts_with("asset:/") {
                true
            } else {
                let followed =
                    next.and_then(|next| ivars.access.media_redirect(&ivars.uri, &next).ok());
                match followed {
                    Some(next) => {
                        ivars.data.lock().expect("download").redirects.push(next);
                        true
                    }
                    None => false,
                }
            };
            let next = if granted {
                request as *const NSURLRequest as *mut NSURLRequest
            } else {
                std::ptr::null_mut()
            };
            completion.call((next,));
        }

        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn did_complete(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            let ivars = self.ivars();
            let state = std::mem::take(&mut *ivars.data.lock().expect("download"));
            let result = match (&ivars.cache, error) {
                // Delegates run on the session's queue, off the main
                // thread: the cache's file IO is done here.
                (Some(cache), error) => {
                    let response = match error {
                        Some(e) => Err(e.localizedDescription().to_string()),
                        None => Ok(
                            Fetched::new(state.status as u16, state.headers, state.bytes)
                                .redirected(state.redirects),
                        ),
                    };
                    cache
                        .complete(&ivars.uri, &ivars.access, response)
                        .map(|b| ns_data(&b))
                }
                (None, Some(e)) => Err(e.localizedDescription().to_string()),
                (None, None) if state.status >= 400 => Err(format!("HTTP {}", state.status)),
                (None, None) if (300..400).contains(&state.status) => {
                    Err(format!("redirect refused (HTTP {})", state.status))
                }
                (None, None) => Ok(NSData::from_vec(state.bytes)),
            };
            on_main(
                &ivars.notify,
                LoadEvent::Bytes {
                    id: ivars.id,
                    uri: ivars.uri.clone(),
                    result,
                },
            );
        }
    }

    unsafe impl NSURLSessionDataDelegate for ImageDownload {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn did_receive_response(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            completion: &block2::DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let mut state = self.ivars().data.lock().expect("download");
            state.total = response.expectedContentLength().max(0) as u64;
            if let Some(http) = response.downcast_ref::<NSHTTPURLResponse>() {
                state.status = http.statusCode();
                if self.ivars().cache.is_some() {
                    state.headers = cache_headers(http);
                }
            }
            drop(state);
            completion.call((NSURLSessionResponseDisposition::Allow,));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn did_receive_data(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionDataTask,
            data: &NSData,
        ) {
            let ivars = self.ivars();
            let mut state = ivars.data.lock().expect("download");
            state.bytes.extend_from_slice(&data.to_vec());
            let now = std::time::Instant::now();
            let due = state.reported.is_none_or(|t| now - t >= PROGRESS_INTERVAL);
            let done = state.total > 0 && state.bytes.len() as u64 >= state.total;
            if due || done {
                state.reported = Some(now);
                let (loaded, total) = (state.bytes.len() as u64, state.total);
                drop(state);
                on_main(
                    &ivars.notify,
                    LoadEvent::Progress {
                        id: ivars.id,
                        uri: ivars.uri.clone(),
                        loaded,
                        total,
                    },
                );
            }
        }
    }
);

/// The caching headers of `response`.
fn cache_headers(response: &NSHTTPURLResponse) -> CacheHeaders {
    let (keys, values) = response.allHeaderFields().to_vecs();
    let pairs: Vec<(String, String)> = keys
        .iter()
        .zip(values.iter())
        .filter_map(|(k, v)| {
            let k = k.downcast_ref::<NSString>()?;
            let v = v.downcast_ref::<NSString>()?;
            Some((k.to_string(), v.to_string()))
        })
        .collect();
    CacheHeaders::from_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// Downloads `url` with `headers` (a revalidation's conditions), through
/// `cache` when there is one, reporting progress and then
/// [`LoadEvent::Bytes`].
fn download(
    id: u64,
    url: &NSURL,
    uri: String,
    headers: &[(&'static str, String)],
    cache: Option<DiskCache>,
    notify: Notify,
    access: std::sync::Arc<nsh_engine::Access>,
) -> Retained<NSURLSessionDataTask> {
    let cached = cache.is_some();
    let delegate = ImageDownload::alloc().set_ivars(DownloadIvars {
        id,
        uri,
        notify,
        access,
        cache,
        data: std::sync::Mutex::new(DownloadState::default()),
    });
    // SAFETY: NSObject's designated initializer.
    let delegate: Retained<ImageDownload> = unsafe { msg_send![super(delegate), init] };
    let request = NSMutableURLRequest::requestWithURL(url);
    if cached {
        // The disk cache answers for these: the shared URL cache must not
        // serve a copy it never saw (nor hide a revalidation's 304).
        request.setCachePolicy(
            objc2_foundation::NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        );
    }
    for (name, value) in headers {
        request.setValue_forHTTPHeaderField(
            Some(&NSString::from_str(value)),
            &NSString::from_str(name),
        );
    }
    let task = NSURLSession::sharedSession().dataTaskWithRequest(&request);
    // The task keeps its delegate until it completes.
    task.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    task.resume();
    task
}

/// Frames of an animated image decoded at most (longer ones play the
/// first ones).
const MAX_FRAMES: usize = 600;

/// The size `Image.getSize` reports: pixels, or an SVG's whole points.
fn info_size(data: &CFData) -> Option<(u32, u32)> {
    // SAFETY: the data is immutable while it is read.
    let bytes = unsafe { data.as_bytes_unchecked() };
    let size = if nsh_core::svg::sniff(bytes) {
        nsh_core::svg::size(bytes)
            .inspect_err(|e| log::warn!("{e}"))
            .ok()
            .map(svg_size)
    } else {
        // SAFETY: valid data; only the header is read.
        unsafe { CGImageSource::with_data(data, None) }.map(|source| source_size(&source))
    };
    size.filter(|(w, h)| *w > 0 && *h > 0)
}

/// An SVG's intrinsic size in whole points, as `onLoad` and
/// `Image.getSize` report it.
fn svg_size(size: Size<Points>) -> (u32, u32) {
    let reported = nsh_core::svg::reported_size(size);
    (reported.width.0 as u32, reported.height.0 as u32)
}

/// Draws an SVG for a view `max_pixels` pixels on its longer side, with
/// its shorter side that long, so it stays sharp in every resize mode
/// (natural: at its intrinsic size in points at the screen scale), then
/// blurs and filters it as [`decode`] does bitmaps. Thread-safe.
fn decode_svg(bytes: &[u8], d: Decoding) -> Option<DecodedImage> {
    let raster = match d.max_pixels {
        0 => nsh_core::svg::rasterize_scaled(bytes, d.scale as f32),
        n => nsh_core::svg::rasterize_covering(bytes, n),
    }
    .inspect_err(|e| log::warn!("{e}"))
    .ok()?;
    let image = rgba_image(&raster)?;
    let image = match d.blur > 0.0 || d.matrix.is_some() {
        true => crate::blur::filtered(&image, d.blur, d.matrix).unwrap_or(image),
        false => image,
    };
    // `center` shows an image at its size in points, the raster's pixels
    // over its scale: the SVG's intrinsic size, or as large as a bitmap
    // decoded for the view when that is smaller.
    let scale = (raster.width as f64 / raster.size.width.0 as f64).max(d.scale);
    let (width, height) = svg_size(raster.size);
    let (max_w, max_h) = svg_max_raster(raster.size);
    let natural = nsh_core::image::Natural::Vector(raster.size);
    Some(DecodedImage {
        cost: frame_cost(&image),
        can_sharpen: d.max_pixels > 0 && (raster.width < max_w || raster.height < max_h),
        image: UIImage::imageWithCGImage_scale_orientation(
            &image,
            scale as CGFloat,
            UIImageOrientation::Up,
        ),
        width,
        height,
        natural,
    })
}

/// A pixel buffer ([`ImageSrc::rgba`](nsh_core::element::ImageSrc::rgba))
/// as it is: at its own size, an opaque one over its own pixels and one with
/// transparency premultiplied into a copy
/// ([`nsh_platform_apple::rgba::image`]), then blurred and filtered as `d`
/// asks. Thread-safe.
fn decode_pixels(data: &ImageData, d: Decoding) -> Option<DecodedImage> {
    let (width, height, _) = data.rgba()?;
    let image = nsh_platform_apple::rgba::image(data)?;
    let image = match d.blur > 0.0 || d.matrix.is_some() {
        true => crate::blur::filtered(&image, d.blur, d.matrix).unwrap_or(image),
        false => image,
    };
    Some(DecodedImage {
        cost: frame_cost(&image),
        // Already every pixel there is.
        can_sharpen: false,
        image: UIImage::imageWithCGImage_scale_orientation(
            &image,
            d.scale as CGFloat,
            UIImageOrientation::Up,
        ),
        width,
        height,
        natural: nsh_core::image::Natural::Pixels(width, height),
    })
}

/// A CGImage of premultiplied sRGB RGBA pixels.
pub(crate) fn rgba_image(raster: &nsh_core::svg::Raster) -> Option<CFRetained<CGImage>> {
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetBytesPerRow,
        CGBitmapContextGetData, CGColorSpace, CGImageAlphaInfo, CGImageByteOrderInfo,
        kCGColorSpaceSRGB,
    };
    let (width, height) = (raster.width as usize, raster.height as usize);
    // SAFETY: a constant of CoreGraphics.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: CoreGraphics allocates the pixels (null data) of an RGBA
    // context of these dimensions; the rows are copied within
    // `bytes_per_row * height` bytes while `context` lives.
    unsafe {
        let context = CGBitmapContextCreate(
            std::ptr::null_mut(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )?;
        let data = CGBitmapContextGetData(Some(&context)).cast::<u8>();
        if data.is_null() {
            return None;
        }
        let stride = CGBitmapContextGetBytesPerRow(Some(&context));
        let pixels = std::slice::from_raw_parts_mut(data, stride * height);
        for (row, src) in raster.pixels.chunks_exact(width * 4).enumerate() {
            pixels[row * stride..row * stride + width * 4].copy_from_slice(src);
        }
        CGBitmapContextCreateImage(Some(&context))
    }
}

/// Maximum raster dimensions `nsh_core::svg::rasterize_covering` can produce
/// for an SVG of `size` points within `MAX_THUMBNAIL_SIDE` and `DECODED_BYTES / 4`.
fn svg_max_raster(size: nsh_core::Size<nsh_core::Points>) -> (u32, u32) {
    let (w, h) = (f64::from(size.width.0), f64::from(size.height.0));
    if w <= 0.0 || h <= 0.0 {
        return (1, 1);
    }
    let max_side = f64::from(MAX_THUMBNAIL_SIDE);
    let max_pixels = (DECODED_BYTES / 4) as u64;
    let scale = max_side / w.max(h);
    let side = |v: f64| v.clamp(1.0, max_side) as u32;
    let (mw, mh) = (side((w * scale).round()), side((h * scale).round()));
    if u64::from(mw) * u64::from(mh) <= max_pixels {
        return (mw, mh);
    }
    let s = scale
        * ((max_pixels as f64) / (w * h * scale * scale))
            .sqrt()
            .min(1.0);
    (side((w * s).floor()), side((h * s).floor()))
}

/// Whether an image shown by `mode` fills both sides of its view, whatever
/// its shape: it is then decoded large enough for both ([`decode_side`]).
pub(crate) fn fills(mode: ResizeMode) -> bool {
    matches!(mode, ResizeMode::Cover | ResizeMode::Stretch)
}

/// Whether zooming in on `source` decodes it again for its zoomed size: its
/// bytes are in memory, in the app or on the device. One from the network
/// keeps its pixels, a pinch being no reason to download it again.
pub(crate) fn zooms_in(source: &ImageSource) -> bool {
    let scheme = source.uri.get(..4);
    source.data.is_some() || !scheme.is_some_and(|s| s.eq_ignore_ascii_case("http"))
}

/// Requests the unzoomed view's pixel size at the effective screen scale.
pub(crate) fn display_pixels(side: f64, display_scale: f64, zoom: f64) -> u32 {
    ((side * display_scale * zoom.max(1.0)).ceil() as u32).min(MAX_THUMBNAIL_SIDE)
}

/// The longer side to decode an image of `width` × `height` pixels at, for
/// a view `long` pixels on its longer side. A `cover` or `fill` view of that
/// pixel size (`cover`) shows the image scaled until it fills both sides, so
/// an image of another shape than the view (a tall screenshot in a wide
/// card) needs a longer side past the view's to stay sharp. [`thumbnail_limit`] still
/// bounds it by the image's own size and the decoded byte budget.
fn decode_side(long: u32, cover: Option<(u32, u32)>, (width, height): (u32, u32)) -> u32 {
    let Some((view_width, view_height)) = cover.filter(|_| long > 0 && width > 0 && height > 0)
    else {
        return long;
    };
    let fill =
        (f64::from(view_width) / f64::from(width)).max(f64::from(view_height) / f64::from(height));
    let side = (f64::from(width.max(height)) * fill).ceil();
    (side.min(f64::from(MAX_THUMBNAIL_SIDE)) as u32).max(long)
}

/// Bounds the long edge by decoded byte budget, accounting for CoreGraphics
/// row-stride alignment (up to 64 bytes). Only view-sized requests have an
/// additional side limit: Canvas uses natural pixels as crop coordinates.
fn thumbnail_limit(requested: u32, (width, height): (u32, u32), bytes_per_pixel: usize) -> u32 {
    let (w0, h0) = (u64::from(width), u64::from(height));
    let (long, short) = (w0.max(h0), w0.min(h0));
    let limit = if requested == 0 {
        u32::MAX
    } else {
        requested.min(MAX_THUMBNAIL_SIDE)
    };
    if short == 0 {
        return limit.min(2048);
    }
    let bpp = bytes_per_pixel.max(1) as u64;
    let budget = DECODED_BYTES as u64;
    let fits = |side: u64| {
        let (w, h) = if w0 >= h0 {
            (side, (side * short).div_ceil(long))
        } else {
            ((side * short).div_ceil(long), side)
        };
        let stride = w.saturating_mul(bpp).next_multiple_of(64);
        stride.saturating_mul(h) <= budget
    };
    let mut high = long.min(u64::from(limit)).min(budget / bpp);
    if fits(high) {
        return high as u32;
    }

    // The shorter edge rounds to whole pixels, even for an extremely thin image.
    let mut low = 1;
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if fits(mid) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low as u32
}

fn frame_cost(image: &CGImage) -> usize {
    CGImage::bytes_per_row(Some(image)).saturating_mul(CGImage::height(Some(image)))
}

/// Estimated decoded bytes per pixel before ImageIO allocates the raster.
/// Known 8-bit natural rasters use their actual channel count (so 8-bit
/// grayscale preserves natural Canvas crop coordinates); filtered, wide-color,
/// or unknown-depth inputs keep conservative headroom.
unsafe fn estimated_bpp(
    source: &CGImageSource,
    index: usize,
    max_pixels: u32,
    filtered: bool,
) -> usize {
    if max_pixels != 0 {
        return 8;
    }
    // SAFETY: valid ImageIO source and index; dictionary keys are CoreFoundation constants.
    let Some(properties) = (unsafe { source.properties_at_index(index, None) }) else {
        return 8;
    };
    let dict = unsafe { properties.cast_unchecked::<CFString, CFType>() };
    let depth = dict
        .get(unsafe { kCGImagePropertyDepth })
        .and_then(|v| v.downcast_ref::<CFNumber>()?.as_i64());
    if !depth.is_some_and(|d| (1..=8).contains(&d)) {
        return 8;
    }
    if !filtered {
        let is_gray = dict
            .get(unsafe { kCGImagePropertyColorModel })
            .is_some_and(|v| {
                v.downcast_ref::<CFString>()
                    .is_some_and(|m| m == unsafe { kCGImagePropertyColorModelGray })
            });
        if is_gray {
            let has_alpha = dict
                .get(unsafe { kCGImagePropertyHasAlpha })
                .is_some_and(|v| v.downcast_ref::<CFBoolean>().is_some_and(|b| b.as_bool()));
            return if has_alpha { 2 } else { 1 };
        }
    }
    4
}

/// Decodes (and downsamples, blurs) with ImageIO. Animated GIF / PNG /
/// WebP / HEIF images become an animated `UIImage` whose frames repeat for
/// their delays; a multi-size icon or multi-page file shows one image, the
/// one that fits `max_pixels`. Thread-safe.
fn decode(data: &CFData, d: Decoding) -> Option<DecodedImage> {
    // SAFETY: the data is immutable while it is read.
    let bytes = unsafe { data.as_bytes_unchecked() };
    if nsh_core::svg::sniff(bytes) {
        return decode_svg(bytes, d);
    }
    let Decoding {
        max_pixels,
        cover,
        scale,
        blur,
        matrix,
    } = d;
    let filtered = blur > 0.0 || matrix.is_some();
    // SAFETY: valid data and option dictionaries of the documented types.
    unsafe {
        let source = CGImageSource::with_data(data, None)?;
        let (width, height) = source_size(&source);
        let shown = image_source::shown(&source, max_pixels, MAX_FRAMES);
        let yes: &CFType = kCFBooleanTrue?;
        let keys = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCacheImmediately,
            kCGImageSourceThumbnailMaxPixelSize,
        ];
        let frame = |i: usize| -> Option<(Retained<UIImage>, usize, u32)> {
            let bpp = estimated_bpp(&source, i, max_pixels, filtered);
            let size = image_source::image_size(&source, i);
            let max = CFNumber::new_cgfloat(thumbnail_limit(
                decode_side(max_pixels, cover, size),
                size,
                bpp,
            ) as CGFloat);
            let values: [&CFType; 4] = [yes, yes, yes, &max];
            let options = CFDictionary::from_slices(&keys, &values);
            let image = source.thumbnail_at_index(i, Some(options.as_opaque()))?;
            let image = match filtered {
                true => crate::blur::filtered(&image, blur, matrix).unwrap_or(image),
                false => image,
            };
            let cost = frame_cost(&image);
            if cost > DECODED_BYTES {
                return None;
            }
            let decoded_long =
                CGImage::width(Some(&image)).max(CGImage::height(Some(&image))) as u32;
            Some((
                UIImage::imageWithCGImage_scale_orientation(
                    &image,
                    scale as CGFloat,
                    UIImageOrientation::Up,
                ),
                cost,
                decoded_long,
            ))
        };
        let (first, first_cost, first_long) = frame(shown.start)?;
        let first_bpp = estimated_bpp(&source, shown.start, max_pixels, filtered);
        let max_useful = thumbnail_limit(MAX_THUMBNAIL_SIDE, (width, height), first_bpp);
        let can_sharpen = max_pixels > 0 && first_long < max_useful;
        let decoded = |image, cost| DecodedImage {
            image,
            width,
            height,
            natural: nsh_core::image::Natural::Pixels(width, height),
            cost,
            can_sharpen,
        };
        if shown.len() == 1 {
            return Some(decoded(first, first_cost));
        }
        // Preflight the frames we would play before asking ImageIO to
        // composite later frames. Even a thumbnail may need the original canvas.
        let mut budget = DECODED_BYTES;
        let fits = shown.clone().all(|i| {
            let (w, h) = image_source::image_size(&source, i);
            let bytes = (w.max(width) as usize)
                .saturating_mul(h.max(height) as usize)
                .saturating_mul(4);
            if bytes == 0 || bytes > budget {
                return false;
            }
            budget -= bytes;
            true
        });
        if !fits {
            return Some(decoded(first, first_cost));
        }
        let mut cost = first_cost;
        let mut frames = Vec::with_capacity(shown.len());
        frames.push((first, image_source::frame_delay(&source, shown.start)));
        for i in shown.skip(1) {
            let Some((image, bytes, _)) =
                frame(i).filter(|(_, bytes, _)| *bytes <= DECODED_BYTES - cost)
            else {
                let (first, _) = frames.swap_remove(0);
                return Some(decoded(first, first_cost));
            };
            cost += bytes;
            frames.push((image, image_source::frame_delay(&source, i)));
        }
        animated(frames).map(|image| decoded(image, cost))
    }
}

/// An animated image from frames and their delays (centiseconds): each
/// frame repeats for its delay in units of their common divisor, as
/// `UIImage` animations have one frame duration.
fn animated(frames: Vec<(Retained<UIImage>, u32)>) -> Option<Retained<UIImage>> {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let unit = frames.iter().fold(0, |g, &(_, d)| gcd(g, d)).max(1);
    let total: u64 = frames.iter().map(|&(_, d)| u64::from(d)).sum();
    // Very uneven delays: a coarser unit keeps the frame list short.
    let unit = u64::from(unit).max(total / 2000);
    let mut sequence = Vec::new();
    for (image, delay) in &frames {
        for _ in 0..(u64::from(*delay) / unit).max(1) {
            sequence.push(image.clone());
        }
    }
    let list = objc2_foundation::NSArray::from_retained_slice(&sequence);
    UIImage::animatedImageWithImages_duration(&list, total as f64 / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8" fill="#000"/></svg>"##;
    #[cfg(feature = "svg")]
    const LOGO: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="24"><rect width="24" height="24" fill="#f00"/><rect x="24" width="24" height="24" fill="#00f"/></svg>"##;

    fn decoding(max_pixels: u32, scale: f64) -> Decoding {
        Decoding {
            max_pixels,
            cover: None,
            scale,
            blur: 0.0,
            matrix: None,
        }
    }

    fn cg(decoded: &DecodedImage) -> CFRetained<CGImage> {
        // SAFETY: a plain property of an immutable image.
        unsafe { decoded.image.CGImage() }.unwrap().into()
    }

    /// The pixel at (`x`, `y`) of `image` as premultiplied sRGB RGBA.
    fn pixel(image: &CGImage, x: usize, y: usize) -> [u8; 4] {
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
            kCGColorSpaceSRGB,
        };
        let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
        let mut pixels = vec![0u8; w * h * 4];
        // SAFETY: `pixels` holds `w * 4 * h` bytes and outlives the context.
        unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).unwrap();
            let context = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
            .unwrap();
            CGContext::draw_image(
                Some(&context),
                CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
                Some(image),
            );
        }
        let i = (y * w + x) * 4;
        pixels[i..i + 4].try_into().unwrap()
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_decodes_at_the_requested_size() {
        let icon = decode(&CFData::from_bytes(ICON), decoding(54, 3.0)).unwrap();
        assert_eq!(
            (icon.width, icon.height),
            (24, 24),
            "intrinsic size in points"
        );
        let image = cg(&icon);
        assert_eq!(
            (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            (54, 54)
        );
        // SAFETY: a plain property of an immutable image.
        assert_eq!(unsafe { icon.image.scale() }, 3.0);
        let logo = decode(&CFData::from_bytes(LOGO), decoding(144, 2.0)).unwrap();
        let image = cg(&logo);
        assert_eq!(
            (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            (288, 144),
            "the shorter side at the view's longer one: sharp when `cover` crops it"
        );
        // `center` shows it at its intrinsic size.
        // SAFETY: a plain property of an immutable image.
        let size = unsafe { logo.image.size() };
        assert_eq!((size.width, size.height), (48.0, 24.0));
        assert_eq!(pixel(&image, 10, 36), [255, 0, 0, 255]);
        assert_eq!(pixel(&image, 270, 72), [0, 0, 255, 255]);
        // Natural size: the intrinsic size at the screen scale.
        let natural = decode(&CFData::from_bytes(LOGO), decoding(0, 2.0)).unwrap();
        assert_eq!(CGImage::width(Some(&cg(&natural))), 96);
        // SAFETY: a plain property of an immutable image.
        let size = unsafe { natural.image.size() };
        assert_eq!((size.width, size.height), (48.0, 24.0));
        assert!(decode(&CFData::from_bytes(b"<svg><rect"), decoding(24, 1.0)).is_none());
    }

    fn solid_frame(width: usize, height: usize, red: f64) -> CFRetained<CGImage> {
        use nsh_platform_apple::canvas_image::bitmap_context;
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{CGBitmapContextCreateImage, CGContext};

        let context = bitmap_context(width, height).unwrap();
        CGContext::set_rgb_fill_color(Some(&context), red, 0.0, 1.0 - red, 1.0);
        CGContext::fill_rect(
            Some(&context),
            CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64)),
        );
        CGBitmapContextCreateImage(Some(&context)).unwrap()
    }

    fn gif(side: usize, frames: usize) -> Vec<u8> {
        use objc2_core_foundation::{CFMutableData, CFString};
        use objc2_image_io::CGImageDestination;

        let out = CFMutableData::new(None, 0).unwrap();
        let red = solid_frame(side, side, 1.0);
        let blue = solid_frame(side, side, 0.0);
        // SAFETY: valid mutable GIF data, exactly the declared number of frames.
        unsafe {
            let writer = CGImageDestination::with_data(
                &out,
                &CFString::from_str("com.compuserve.gif"),
                frames,
                None,
            )
            .unwrap();
            for i in 0..frames {
                writer.add_image(if i % 2 == 0 { &red } else { &blue }, None);
            }
            assert!(writer.finalize());
        }
        out.to_vec()
    }

    #[test]
    fn decoded_animation_budget_keeps_small_animations_and_shows_only_the_first_large_frame() {
        let small = decode(&CFData::from_bytes(&gif(16, 2)), decoding(0, 1.0)).unwrap();
        // SAFETY: plain getters on immutable images.
        assert_eq!(unsafe { small.image.images() }.unwrap().count(), 2);
        let large = decode(&CFData::from_bytes(&gif(1024, 17)), decoding(0, 1.0)).unwrap();
        // 17 × 4 MiB of decoded frames exceeds 64 MiB despite the small GIF file.
        // SAFETY: a plain getter on an immutable image.
        assert!(unsafe { large.image.images() }.is_none());
        assert_eq!(pixel(&cg(&large), 0, 0), [255, 0, 0, 255]);
        assert_eq!(large.cost, 4 << 20);
    }

    #[test]
    fn zoom_decodes_tall_rasters_at_the_larger_scale_with_a_pixel_ceiling() {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;

        let png = encode(&solid_frame(512, 4200, 1.0), ImageFormat::Png).unwrap();
        let data = CFData::from_bytes(&png);
        let decode_at_zoom = |zoom| {
            let limit = display_pixels(660.0, 3.0, zoom);
            decode(&data, decoding(limit, 3.0)).unwrap()
        };
        let fit = decode_at_zoom(1.0);
        assert_eq!(CGImage::height(Some(&cg(&fit))), 1980);
        let zoomed = decode_at_zoom(4.0);
        assert_eq!(CGImage::height(Some(&cg(&zoomed))), 4200);
        assert_eq!(CGImage::width(Some(&cg(&zoomed))), 512);
        assert_eq!((zoomed.width, zoomed.height), (512, 4200));
        assert_eq!(display_pixels(4000.0, 3.0, 4.0), MAX_THUMBNAIL_SIDE);
        let square = thumbnail_limit(MAX_THUMBNAIL_SIDE, (6000, 6000), 8) as usize;
        assert!(square * square * 8 <= DECODED_BYTES);
    }

    #[test]
    fn natural_rasters_keep_canvas_crop_coordinates_until_they_exceed_the_budget() {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};

        let wide_png = encode(&solid_frame(9000, 16, 1.0), ImageFormat::Png).unwrap();
        let wide = decode(&CFData::from_bytes(&wide_png), decoding(0, 2.0)).unwrap();
        let image = cg(&wide);
        assert_eq!(
            (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            (9000, 16)
        );
        let crop = CGImage::with_image_in_rect(
            Some(&image),
            CGRect::new(CGPoint::new(8700.0, 0.0), CGSize::new(32.0, 16.0)),
        )
        .unwrap();
        assert_eq!(CGImage::width(Some(&crop)), 32);
        assert_eq!(pixel(&crop, 0, 0), [255, 0, 0, 255]);

        assert_eq!(thumbnail_limit(0, (3500, 3500), 4), 3500);
        let large_png = encode(&solid_frame(4200, 4200, 1.0), ImageFormat::Png).unwrap();
        let large = decode(&CFData::from_bytes(&large_png), decoding(0, 2.0)).unwrap();
        assert_eq!(CGImage::width(Some(&cg(&large))), 4096);
        assert!(large.cost <= DECODED_BYTES);
    }

    #[test]
    fn natural_4_3_png_scales_within_stride_aligned_budget() {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;

        let png = encode(&solid_frame(6000, 4500, 1.0), ImageFormat::Png).unwrap();
        let decoded = decode(&CFData::from_bytes(&png), decoding(0, 2.0))
            .expect("4:3 PNG must scale inside stride-aligned 64 MiB budget rather than failing");
        assert_eq!((decoded.width, decoded.height), (6000, 4500));
        assert!(decoded.cost <= DECODED_BYTES);
        assert!(!decoded.can_sharpen);
    }

    #[test]
    fn grayscale_natural_png_preserves_dimensions_and_reports_actual_cost() {
        use objc2_core_foundation::{CFMutableData, CFString, CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
            kCGColorSpaceGenericGrayGamma2_2,
        };
        use objc2_image_io::CGImageDestination;

        let (w, h) = (3500usize, 5000usize);
        let mut pixels = vec![180u8; w * h];
        // SAFETY: `pixels` holds `w * h` bytes and outlives the bitmap context.
        let gray_cg = unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceGenericGrayGamma2_2)).unwrap();
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                w,
                h,
                8,
                w,
                Some(&space),
                CGImageAlphaInfo::None.0,
            )
            .unwrap();
            CGBitmapContextCreateImage(Some(&ctx)).unwrap()
        };
        let out = CFMutableData::new(None, 0).unwrap();
        // SAFETY: valid mutable PNG destination with 1 image.
        unsafe {
            let writer =
                CGImageDestination::with_data(&out, &CFString::from_str("public.png"), 1, None)
                    .unwrap();
            writer.add_image(&gray_cg, None);
            assert!(writer.finalize());
        }
        let decoded = decode(&CFData::from_bytes(&out.to_vec()), decoding(0, 2.0)).unwrap();
        let image = cg(&decoded);
        assert_eq!(
            (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            (3500, 5000)
        );
        let crop = CGImage::with_image_in_rect(
            Some(&image),
            CGRect::new(CGPoint::new(0.0, 4950.0), CGSize::new(32.0, 32.0)),
        )
        .unwrap();
        assert_eq!(
            (CGImage::width(Some(&crop)), CGImage::height(Some(&crop))),
            (32, 32)
        );
        assert_eq!(decoded.cost, CGImage::bytes_per_row(Some(&image)) * 5000);
        assert!(decoded.cost < 20 << 20, "actual 8bpp cost, not 4x RGBA");
    }

    #[test]
    fn long_small_animation_plays_first_max_frames_within_budget() {
        let data = gif(64, MAX_FRAMES + 1);
        let decoded = decode(&CFData::from_bytes(&data), decoding(0, 1.0)).unwrap();
        // SAFETY: plain getter on an immutable image.
        let frames = unsafe { decoded.image.images() }.expect(
            "small 601-frame GIF must play its first MAX_FRAMES rather than turning static",
        );
        assert!(frames.count() >= MAX_FRAMES);
        assert!(decoded.cost <= DECODED_BYTES);
    }

    /// A zoom decodes again what needs no download.
    #[test]
    fn a_zoom_decodes_local_images_again() {
        let source = |uri: &str| {
            let mut source = ImageSource::default();
            source.uri = uri.into();
            source
        };
        for uri in ["asset:/a.png", "file:///a.png", "/var/a.png"] {
            assert!(zooms_in(&source(uri)), "{uri}");
        }
        for uri in [
            "https://a.com/a.png",
            "http://a.com/a.png",
            "HTTPS://a.com/a.png",
        ] {
            assert!(!zooms_in(&source(uri)), "{uri}");
        }
        assert!(zooms_in(
            &source("data:image/gif;base64,R0lGODlhAQABAAAAACw=").inline()
        ));
    }

    /// A tall screenshot covering a wide card is decoded wide enough to fill
    /// the card's width, not to the card's longer side (which left it a few
    /// pixels wide and enlarged several times); other modes keep the
    /// longer-side size.
    #[test]
    fn cover_decodes_a_tall_image_to_fill_a_wide_view() {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;

        // A 156 × 100 pt card at 3x: 468 × 300 px.
        assert_eq!(decode_side(468, Some((468, 300)), (780, 5064)), 3039);
        assert_eq!(decode_side(468, None, (780, 5064)), 468);
        // The image's shape matches the view's: the longer side is enough.
        assert_eq!(decode_side(468, Some((468, 300)), (1560, 1000)), 468);
        // Bounded like any decode; unknown sizes keep the view's side.
        assert_eq!(
            decode_side(468, Some((468, 300)), (100, 90_000)),
            MAX_THUMBNAIL_SIDE
        );
        assert_eq!(decode_side(468, Some((468, 300)), (0, 0)), 468);
        assert_eq!(decode_side(0, Some((468, 300)), (780, 5064)), 0);
        // `fill` stretches an image to both sides as `cover` crops it to.
        let filling = [ResizeMode::Cover, ResizeMode::Stretch];
        assert!(filling.into_iter().all(fills));
        let fitting = [
            ResizeMode::Contain,
            ResizeMode::Center,
            ResizeMode::ScaleDown,
        ];
        assert!(!fitting.into_iter().any(fills));

        let tall = encode(&solid_frame(780, 5064, 1.0), ImageFormat::Png).unwrap();
        let tall = CFData::from_bytes(&tall);
        let covering = Decoding {
            cover: Some((468, 300)),
            ..decoding(468, 3.0)
        };
        let filled = cg(&decode(&tall, covering).unwrap());
        assert!(CGImage::width(Some(&filled)) >= 468);
        let contained = cg(&decode(&tall, decoding(468, 3.0)).unwrap());
        assert_eq!(CGImage::height(Some(&contained)), 468);
    }

    #[test]
    fn can_sharpen_stops_refining_at_natural_or_budget_ceiling() {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;

        // 128 px animated GIF already at natural size when requested at 300 px:
        // zooming must not re-decode and restart playback.
        let anim = decode(&CFData::from_bytes(&gif(128, 2)), decoding(300, 2.0)).unwrap();
        assert!(!anim.can_sharpen);

        // Tall PNG refines from 1x up to natural height, then stops.
        let tall = encode(&solid_frame(512, 4200, 1.0), ImageFormat::Png).unwrap();
        let tall_data = CFData::from_bytes(&tall);
        let fit = decode(&tall_data, decoding(1980, 3.0)).unwrap();
        assert!(fit.can_sharpen);
        let zoomed = decode(&tall_data, decoding(7920, 3.0)).unwrap();
        assert!(!zoomed.can_sharpen);

        // Large square PNG hitting the 64 MiB budget ceiling also stops refining.
        let huge = encode(&solid_frame(6000, 6000, 1.0), ImageFormat::Png).unwrap();
        let capped = decode(&CFData::from_bytes(&huge), decoding(7920, 3.0)).unwrap();
        assert!(!capped.can_sharpen);

        // Multi-size ICO at 32 px still refines up to its 48 px entry, then stops.
        let icon = CFData::from_bytes(&ico(&[16, 32, 48]));
        let mid = decode(&icon, decoding(32, 2.0)).unwrap();
        assert!(mid.can_sharpen);
        let top = decode(&icon, decoding(48, 2.0)).unwrap();
        assert!(!top.can_sharpen);

        // Square SVG stops refining once it reaches the 4096×4096 pixel budget.
        #[cfg(feature = "svg")]
        {
            let svg_small = decode(&CFData::from_bytes(ICON), decoding(54, 3.0)).unwrap();
            assert!(svg_small.can_sharpen);
            let svg_max = decode(&CFData::from_bytes(ICON), decoding(4096, 3.0)).unwrap();
            assert_eq!(CGImage::width(Some(&cg(&svg_max))), 4096);
            assert!(!svg_max.can_sharpen);
        }
    }

    #[cfg(not(feature = "svg"))]
    #[test]
    fn svg_fails_cleanly_without_the_renderer() {
        let data = CFData::from_bytes(ICON);
        assert!(info_size(&data).is_none());
        assert!(decode(&data, decoding(48, 2.0)).is_none());
    }

    /// An ICO of PNGs `sides` pixels square, in that order, as favicons
    /// are.
    fn ico(sides: &[usize]) -> Vec<u8> {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::{bitmap_context, encode};
        use objc2_core_graphics::CGBitmapContextCreateImage;
        let pngs: Vec<Vec<u8>> = sides
            .iter()
            .map(|side| {
                let context = bitmap_context(*side, *side).unwrap();
                let image = CGBitmapContextCreateImage(Some(&context)).unwrap();
                encode(&image, ImageFormat::Png).unwrap()
            })
            .collect();
        let mut out = vec![0, 0, 1, 0, sides.len() as u8, 0];
        let mut offset = 6 + 16 * sides.len();
        for (side, png) in sides.iter().zip(&pngs) {
            let side = (*side % 256) as u8;
            out.extend([side, side, 0, 0, 1, 0, 32, 0]);
            out.extend((png.len() as u32).to_le_bytes());
            out.extend((offset as u32).to_le_bytes());
            offset += png.len();
        }
        for png in &pngs {
            out.extend(png);
        }
        out
    }

    #[test]
    fn a_multi_size_icon_is_one_still_image() {
        let icon = CFData::from_bytes(&ico(&[16, 32, 48]));
        let decoded = decode(&icon, decoding(24, 2.0)).unwrap();
        // SAFETY: a plain property of an immutable image.
        assert!(unsafe { decoded.image.images() }.is_none(), "no animation");
        let image = cg(&decoded);
        assert_eq!(CGImage::width(Some(&image)), 24, "from the 32-pixel image");
        assert_eq!((decoded.width, decoded.height), (48, 48), "its largest");
        let decoded = decode(&icon, decoding(0, 1.0)).unwrap();
        assert_eq!(CGImage::width(Some(&cg(&decoded))), 48);
        assert_eq!(info_size(&icon), Some((48, 48)));
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_info_reports_points() {
        assert_eq!(info_size(&CFData::from_bytes(ICON)), Some((24, 24)));
        assert_eq!(info_size(&CFData::from_bytes(LOGO)), Some((48, 24)));
        assert_eq!(info_size(&CFData::from_bytes(b"<svg><rect")), None);
        let odd = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10.5" height="1e30"/>"#;
        assert_eq!(
            info_size(&CFData::from_bytes(odd)),
            Some((11, i32::MAX as u32))
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_tints_through_alpha() {
        // `tintColor` shows a color through the image's alpha.
        let icon = decode(&CFData::from_bytes(ICON), decoding(48, 2.0)).unwrap();
        let image = cg(&icon);
        assert_eq!(pixel(&image, 24, 24)[3], 255);
        assert_eq!(pixel(&image, 1, 1)[3], 0);
        let mut invert = [0.0f32; 20];
        for (i, v) in [
            (0, -1.0),
            (4, 1.0),
            (6, -1.0),
            (9, 1.0),
            (12, -1.0),
            (14, 1.0),
            (18, 1.0),
        ] {
            invert[i] = v;
        }
        let inverted = decode(
            &CFData::from_bytes(ICON),
            Decoding {
                matrix: Some(invert),
                ..decoding(48, 2.0)
            },
        )
        .unwrap();
        let image = cg(&inverted);
        assert_eq!(pixel(&image, 24, 24), [255, 255, 255, 255]);
        assert_eq!(pixel(&image, 1, 1)[3], 0);
    }

    fn mount_image_source(src: nsh_core::element::ImageSrc) -> nsh_core::ImageSource {
        use std::cell::RefCell;

        use nsh_core::{
            ApproxTextEngine, Core, MountItem, Points, Size, element::Root, prelude::*,
        };

        thread_local! {
            static SOURCE: RefCell<Option<nsh_core::element::ImageSrc>> = const { RefCell::new(None) };
        }
        #[component]
        fn TestImage() -> impl IntoElement {
            image(SOURCE.with_borrow_mut(|s| s.take().unwrap()))
        }
        SOURCE.with_borrow_mut(|s| *s = Some(src));
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(100.0), Points(100.0)));
        core.mount_root(&Root::of::<TestImage>());
        core.commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::Image { source, .. } => source,
                _ => None,
            })
            .expect("image mount item")
    }

    #[test]
    fn pixel_buffers_become_images_without_a_decode() {
        // Opaque: an image over the buffer's own pixels.
        let pixels: std::sync::Arc<[u8]> = std::sync::Arc::from([255u8, 0, 0, 255, 0, 0, 255, 255]);
        let src = mount_image_source(nsh_core::element::ImageSrc::rgba(2, 1, pixels));
        let decoded = decode_pixels(src.data.as_ref().unwrap(), decoding(24, 2.0)).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert!(!decoded.can_sharpen);
        let image = cg(&decoded);
        assert_eq!(
            (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            (2, 1),
            "at its own size, whatever the view asks for"
        );
        assert_eq!(pixel(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&image, 1, 0), [0, 0, 255, 255]);
        assert_eq!(
            CGImage::alpha_info(Some(&image)),
            objc2_core_graphics::CGImageAlphaInfo::NoneSkipLast
        );
        // With transparency: premultiplied into a copy.
        let src = mount_image_source(nsh_core::element::ImageSrc::rgba(
            1,
            1,
            vec![200u8, 100, 50, 128],
        ));
        let decoded = decode_pixels(src.data.as_ref().unwrap(), decoding(0, 1.0)).unwrap();
        assert_eq!(pixel(&cg(&decoded), 0, 0), [100, 50, 25, 128]);
    }

    #[test]
    fn rgba_sources_skip_nscache_while_static_sources_cache() {
        let mut loader = ImageLoader::new(
            None,
            std::sync::Arc::new(|_| {}),
            std::sync::Arc::new(nsh_engine::Access::default()),
            Default::default(),
            None,
        );
        let decoded = decode(&CFData::from_bytes(ICON), decoding(24, 1.0)).unwrap();

        let rgba = mount_image_source(nsh_core::element::ImageSrc::rgba(2, 2, vec![255u8; 16]));
        let rgba_key = ImageLoader::key(&rgba.uri, 0, None, Look::default());
        assert!(matches!(
            loader.request(
                1,
                &rgba.uri,
                rgba.data.as_ref(),
                0,
                None,
                1.0,
                Look::default()
            ),
            Request::Pending
        ));
        assert!(loader.inflight[&rgba_key].transient);
        let rgba_id = loader.inflight[&rgba_key].id;
        assert_eq!(
            loader.finish(rgba_id, &rgba_key, &Ok(decoded.clone())),
            Some(vec![1])
        );
        // SAFETY: plain NSCache lookup with an NSString key.
        assert!(unsafe { loader.cache.objectForKey(&NSString::from_str(&rgba_key)) }.is_none());

        let static_src = mount_image_source(nsh_core::element::ImageSrc::svg_markup(
            std::str::from_utf8(ICON).unwrap(),
        ));
        let static_key = ImageLoader::key(&static_src.uri, 0, None, Look::default());
        assert!(matches!(
            loader.request(
                2,
                &static_src.uri,
                static_src.data.as_ref(),
                0,
                None,
                1.0,
                Look::default()
            ),
            Request::Pending
        ));
        assert!(!loader.inflight[&static_key].transient);
        let static_id = loader.inflight[&static_key].id;
        assert_eq!(
            loader.finish(static_id, &static_key, &Ok(decoded)),
            Some(vec![2])
        );
        // SAFETY: plain NSCache lookup with an NSString key.
        assert!(unsafe { loader.cache.objectForKey(&NSString::from_str(&static_key)) }.is_some());
    }

    /// Going to the background lets go of the decoded images and keeps the
    /// fetched bytes; memory pressure lets go of both. Asking again decodes
    /// again.
    #[test]
    fn trim_lets_go_of_decoded_images_and_under_pressure_of_fetched_bytes() {
        let mut loader = ImageLoader::new(
            None,
            std::sync::Arc::new(|_| {}),
            std::sync::Arc::new(nsh_engine::Access::default()),
            Default::default(),
            None,
        );
        let src = mount_image_source(nsh_core::element::ImageSrc::svg_markup(
            std::str::from_utf8(ICON).unwrap(),
        ));
        let key = ImageLoader::key(&src.uri, 0, None, Look::default());
        let decoded = decode(&CFData::from_bytes(ICON), decoding(24, 1.0)).unwrap();
        let decode_into_cache = |loader: &mut ImageLoader, view: NodeId| {
            assert!(matches!(
                loader.request(
                    view,
                    &src.uri,
                    src.data.as_ref(),
                    0,
                    None,
                    1.0,
                    Look::default()
                ),
                Request::Pending
            ));
            let id = loader.inflight_id(&key).unwrap();
            assert_eq!(
                loader.finish(id, &key, &Ok(decoded.clone())),
                Some(vec![view])
            );
        };
        let fetched = "https://127.0.0.1:1/prefetched.png";
        let keep_bytes = |loader: &ImageLoader| {
            // SAFETY: NSString key and NSData value, as declared.
            unsafe {
                loader.data.setObject_forKey_cost(
                    &NSData::with_bytes(ICON),
                    &NSString::from_str(fetched),
                    ICON.len(),
                )
            };
        };
        // SAFETY: plain NSCache lookups with NSString keys.
        let cached = |loader: &ImageLoader| unsafe {
            loader
                .cache
                .objectForKey(&NSString::from_str(&key))
                .is_some()
        };
        // SAFETY: as above.
        let kept = |loader: &ImageLoader| unsafe {
            loader
                .data
                .objectForKey(&NSString::from_str(fetched))
                .is_some()
        };

        decode_into_cache(&mut loader, 1);
        keep_bytes(&loader);
        assert!(matches!(
            loader.request(
                2,
                &src.uri,
                src.data.as_ref(),
                0,
                None,
                1.0,
                Look::default()
            ),
            Request::Ready(_)
        ));

        loader.caches().trim(Trim::Background);
        assert!(!cached(&loader));
        assert!(kept(&loader), "the background keeps fetched bytes");
        // The next view to ask decodes again.
        assert!(matches!(
            loader.request(
                3,
                &src.uri,
                src.data.as_ref(),
                0,
                None,
                1.0,
                Look::default()
            ),
            Request::Pending
        ));
        let id = loader.inflight_id(&key).unwrap();
        assert_eq!(loader.finish(id, &key, &Ok(decoded.clone())), Some(vec![3]));
        assert!(cached(&loader));

        loader.caches().trim(Trim::Pressure);
        assert!(!cached(&loader));
        assert!(!kept(&loader), "memory pressure lets go of fetched bytes");

        // Trimming empty caches changes nothing.
        loader.caches().trim(Trim::Pressure);
        decode_into_cache(&mut loader, 4);
        assert!(cached(&loader));
    }

    #[test]
    fn stale_download_completion_does_not_clobber_restarted_download() {
        let mut loader = ImageLoader::new(
            None,
            std::sync::Arc::new(|_| {}),
            std::sync::Arc::new(nsh_engine::Access::default()),
            Default::default(),
            None,
        );
        let uri = "https://127.0.0.1:1/slow.png";
        let key1 = ImageLoader::key(uri, 64, None, Look::default());
        assert!(matches!(
            loader.request(1, uri, None, 64, None, 1.0, Look::default()),
            Request::Pending
        ));
        let id1 = loader.downloads[uri].id;

        // Cancel first download and immediately start a second download for the same URI.
        loader.cancel(1, &key1);
        assert!(!loader.downloads.contains_key(uri));
        let key2 = ImageLoader::key(uri, 128, None, Look::default());
        assert!(matches!(
            loader.request(1, uri, None, 128, None, 1.0, Look::default()),
            Request::Pending
        ));
        let id2 = loader.downloads[uri].id;
        assert_ne!(id1, id2);

        // Stale progress from download 1 must not reach download 2's waiters.
        assert!(loader.waiting(id1, uri).is_empty());
        assert_eq!(loader.waiting(id2, uri), vec![1]);

        // Late cancellation error from download 1 must not remove download 2.
        loader.bytes_ready(id1, uri, Err("cancelled".into()));
        assert_eq!(loader.downloads.get(uri).map(|d| d.id), Some(id2));
        assert!(loader.inflight.contains_key(&key2));

        // Clean up active task.
        loader.cancel(1, &key2);
    }

    #[test]
    fn stale_decode_completion_does_not_clobber_restarted_decode() {
        let mut loader = ImageLoader::new(
            None,
            std::sync::Arc::new(|_| {}),
            std::sync::Arc::new(nsh_engine::Access::default()),
            Default::default(),
            None,
        );
        let decoded = decode(&CFData::from_bytes(ICON), decoding(24, 1.0)).unwrap();
        let uri = "https://127.0.0.1:1/same-key.png";
        let key = ImageLoader::key(uri, 64, None, Look::default());

        // B1 registers for key, gets cancelled, and B2 re-registers with the exact same decode key.
        assert!(matches!(
            loader.request(1, uri, None, 64, None, 1.0, Look::default()),
            Request::Pending
        ));
        let id1 = loader.inflight[&key].id;
        loader.cancel(1, &key);
        assert!(!loader.inflight.contains_key(&key));

        assert!(matches!(
            loader.request(1, uri, None, 64, None, 1.0, Look::default()),
            Request::Pending
        ));
        let id2 = loader.inflight[&key].id;
        assert_ne!(id1, id2);

        // Stale B1 failure delivered after B2 registered must be ignored completely.
        assert_eq!(loader.finish(id1, &key, &Err("stale decode".into())), None);
        assert_eq!(loader.inflight.get(&key).map(|i| i.id), Some(id2));

        // Active B2 completion still settles normally.
        assert_eq!(loader.finish(id2, &key, &Ok(decoded)), Some(vec![1]));
        assert!(!loader.inflight.contains_key(&key));
    }

    fn source_at(uri: &str, size: Option<(f32, f32)>) -> ImageSource {
        ImageSource {
            uri: uri.into(),
            size: size.map(|(w, h)| Size::new(Points(w), Points(h))),
            scales: Default::default(),
            data: None,
        }
    }

    fn assert_rect(frame: objc2_core_foundation::CGRect, x: f32, y: f32, w: f32, h: f32) {
        let (fx, fy, fw, fh) = (
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        );
        assert!(
            (fx - x as CGFloat).abs() < 0.05
                && (fy - y as CGFloat).abs() < 0.05
                && (fw - w as CGFloat).abs() < 0.05
                && (fh - h as CGFloat).abs() < 0.05,
            "expected rect ({x}, {y}, {w}, {h}), got ({fx}, {fy}, {fw}, {fh})"
        );
    }

    #[test]
    fn object_fit_none_and_scale_down_use_source_points_on_a_3x_screen() {
        use nsh_core::{
            Color, ImageRendering, ObjectPosition, ViewStyle, canvas::render::ImageFormat,
        };
        use nsh_platform_apple::canvas_image::encode;
        use objc2::{MainThreadMarker, MainThreadOnly};
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_ui_kit::UIView;

        use crate::decor::{Decor, Kind};

        // SAFETY: views and layers in this test belong to this thread alone.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let icon_src = source_at("asset:/icon.png", None);

        // 60x40 source pixels on a 3x screen: natural size is 60x40 points,
        // not 20x13.33.
        let small_png = encode(&solid_frame(60, 40, 1.0), ImageFormat::Png).unwrap();
        let small = decode(&CFData::from_bytes(&small_png), decoding(0, 3.0)).unwrap();
        let natural = small.natural_points(Some(&icon_src));
        assert_eq!(natural, (60.0, 40.0));

        let view = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 150.0)),
        );
        let mut decor = Decor::for_image();
        decor.apply(
            &view,
            Kind::Image,
            &ViewStyle::default(),
            Color::TRANSPARENT,
            mtm,
        );
        for mode in [ResizeMode::Center, ResizeMode::ScaleDown] {
            decor.set_fit(mode, ObjectPosition::CENTER, ImageRendering::Auto);
            decor.set_image(Some((&small.image, natural)), 0.0);
            assert_rect(decor.picture_frame(), 70.0, 55.0, 60.0, 40.0);
        }
        let top_left = ObjectPosition::parse("left top").unwrap();
        decor.set_fit(ResizeMode::Center, top_left, ImageRendering::Auto);
        assert_rect(decor.picture_frame(), 0.0, 0.0, 60.0, 40.0);

        // A 600x400 source downsampled to 300 px for a 200x150 point box still
        // fits its 600x400 point natural size: scale-down contains it to
        // 200 x 133.33, not the decoded raster's 100 x 66.67 points.
        let big_png = encode(&solid_frame(600, 400, 0.5), ImageFormat::Png).unwrap();
        let big = decode(&CFData::from_bytes(&big_png), decoding(300, 3.0)).unwrap();
        assert_eq!((big.width, big.height), (600, 400));
        assert_eq!(CGImage::width(Some(&cg(&big))), 300);
        let big_src = source_at("https://example.com/big.png", None);
        decor.set_fit(
            ResizeMode::ScaleDown,
            ObjectPosition::CENTER,
            ImageRendering::Auto,
        );
        decor.set_image(Some((&big.image, big.natural_points(Some(&big_src)))), 0.0);
        assert_rect(
            decor.picture_frame(),
            0.0,
            (150.0 - 400.0 / 3.0) as f32 / 2.0,
            200.0,
            400.0 / 3.0,
        );
    }

    #[test]
    fn natural_points_honor_declared_size_density_suffix_and_rgba() {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;

        // @3x / @2x siblings without declared dimensions divide by file density.
        let at3x_png = encode(&solid_frame(180, 120, 1.0), ImageFormat::Png).unwrap();
        let at3x = decode(&CFData::from_bytes(&at3x_png), decoding(0, 3.0)).unwrap();
        assert_eq!(
            at3x.natural_points(Some(&source_at("asset:/icon@3x.png", None))),
            (60.0, 40.0)
        );
        assert_eq!(
            at3x.natural_points(Some(&source_at("asset:/icon@3x.png", Some((60.0, 40.0))))),
            (60.0, 40.0)
        );
        // A declared point size wins over file-name density too.
        assert_eq!(
            at3x.natural_points(Some(&source_at("asset:/icon@3x.png", Some((30.0, 20.0))))),
            (30.0, 20.0)
        );
        // Invalid declared size falls back to the variant's own points.
        assert_eq!(
            at3x.natural_points(Some(&source_at("asset:/icon@3x.png", Some((0.0, 40.0))))),
            (60.0, 40.0)
        );

        let at2x_png = encode(&solid_frame(120, 80, 1.0), ImageFormat::Png).unwrap();
        let at2x = decode(&CFData::from_bytes(&at2x_png), decoding(0, 3.0)).unwrap();
        assert_eq!(
            at2x.natural_points(Some(&source_at("asset:/icon@2x.png", None))),
            (60.0, 40.0)
        );

        // In-memory RGBA PNG bytes lay out one point per pixel unless `size` is set.
        let rgba = nsh_core::image::rgba_png(30, 20, &vec![255u8; 30 * 20 * 4]);
        let pixels = decode(&CFData::from_bytes(&rgba), decoding(0, 3.0)).unwrap();
        assert_eq!(
            pixels.natural_points(Some(&source_at("data:image/png;nsh-key=abc", None))),
            (30.0, 20.0)
        );
        assert_eq!(
            pixels.natural_points(Some(&source_at(
                "data:image/png;nsh-key=abc",
                Some((15.0, 10.0))
            ))),
            (15.0, 10.0)
        );
    }

    #[test]
    #[cfg(feature = "svg")]
    fn natural_points_of_svg_uses_its_intrinsic_points() {
        let logo = decode(&CFData::from_bytes(LOGO), decoding(144, 3.0)).unwrap();
        assert_eq!(
            logo.natural_points(Some(&source_at("asset:/logo.svg", None))),
            (48.0, 24.0)
        );
    }
}
