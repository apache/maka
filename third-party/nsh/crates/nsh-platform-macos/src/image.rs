//! `<Image>`: loading (`asset:/`, files, HTTP, `data:` URIs and `blob:`
//! URLs, whose bytes the source carries), decoding with
//! ImageIO off the main thread, and showing the result in an image sublayer
//! of the view ([`crate::decor`]).
//!
//! Loads go through the core's shared loader and decoded images
//! ([`nsh_core::image::Images`], `docs/dev/images.md`): one read per source
//! in flight, reads and decodes on their own pools, the encoded bytes and
//! failures remembered, and pictures kept in the process's image budget,
//! leased by the views that show them. An image decodes at the size its
//! view shows it ([`Want`]: the size bucket covering its box in device
//! pixels, never above its natural size) with ImageIO thumbnails
//! (`CGImageSourceCreateThumbnailAtIndex`); a view that grows past its
//! bucket loads the next one. The budget reserves page-rounded backing
//! storage: one store for static 8-bit sRGB / Display P3 images backed by a
//! single `IOSurface`, and two (decoded pixels plus Core Animation's display
//! copy) for `CGImage`-backed frames.
//!
//! A blur (`blurRadius`, `blur()`) and the color matrix of the view's other
//! filters are baked into the pixels ([`crate::blur`]): such a picture is a
//! variant of the decoded one, an entry of its own in the same budget.
//!
//! A view decodes once its frame is known: the core sends the image before
//! the frame, so [`set`] waits for [`crate::decor::apply`] to see a size
//! (or the next display frame, for views that stay empty).
//!
//! SVG images (sniffed from their bytes) are drawn by
//! [`nsh_core::svg`] at the bucket's size, then go through the same blur,
//! color matrix, tint and budget as decoded bitmaps; their size is their
//! intrinsic size in points (CSS pixels of the SVG). Canvases draw them as
//! their rasterized bitmap.
//!
//! Animated GIF / PNG / WebP images play through a keyframe animation of the
//! layer's `contents`. GIF and WebP stop on the last frame after a finite
//! number of plays. The `placeholder` shows until the image arrives (and
//! stays on error); an image that had to load fades in over `fadeDuration`
//! (default 0, as iOS).

use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
pub use nsh_core::image::loader::AssetBase;
use nsh_core::image::loader::ReadAsset;
use nsh_core::{
    Command, EventKind, EventPayload, ImageData, ImageOptions, ImageSource, NodeId, PayloadValue,
    ResizeMode,
    access::Access,
    geometry::{DevicePixels, Size, size},
    image::{
        CacheHeaders, DiskCache, Fetched, Frames, Images, Key, Lease, MemoryCache, Natural,
        Request, Target, Want,
        loader::{Context, Get, Priority, Ticket, Transport, loader},
    },
};
use nsh_platform_apple::image_source::{self, source_size};
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, ProtocolObject},
};
use objc2_core_foundation::{
    CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGFloat, CGPoint, CGRect, CGSize,
    kCFBooleanTrue,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGBlendMode, CGColorRenderingIntent, CGColorSpace,
    CGColorSpaceModel, CGContext, CGDataProvider, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGImageComponentInfo, kCGColorSpaceDisplayP3, kCGColorSpaceSRGB,
};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSObject, NSObjectProtocol, NSString,
    NSURL, NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCacheImmediately,
    kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow,
    kIOSurfaceColorSpace, kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use rustc_hash::FxHashMap;

use crate::{
    surface::{Surface, quiet},
    view::{NshView, ViewObj},
};

/// Frames of an animated image decoded at most (longer ones play the first
/// ones).
const MAX_FRAMES: usize = 600;

/// Reads `asset:/…` files for the engine (fonts): synchronously, on the
/// engine thread.
pub(crate) struct AssetReader(pub(crate) Option<AssetBase>);

impl nsh_engine::Assets for AssetReader {
    fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
        if !uri.starts_with("asset:/") {
            return Err(format!("not an asset URI: {uri}"));
        }
        let context = Context {
            asset_base: self.0.clone(),
            ..Context::default()
        };
        match context.resolve(uri) {
            Some(location) => {
                nsh_core::image::loader::read_now(&location, &context).map(|b| b.to_vec())
            }
            None => Err(format!("{uri}: no asset location configured")),
        }
    }

    fn base(&self) -> Option<AssetBase> {
        self.0.clone()
    }
}

/// The disk cache of what this surface's images download (`None`: none).
pub(crate) fn set_disk_cache(surface: &Surface, cache: Option<DiskCache>) {
    *surface.image_cache.borrow_mut() = cache;
}

/// Where this surface's images resolve `asset:/` URIs.
pub(crate) fn set_asset_base(surface: &Rc<Surface>, base: Option<AssetBase>) {
    *surface.asset_base.borrow_mut() = base;
}

/// What a load of `uri` for `surface` goes through: its asset base and,
/// for remote images, its disk cache (`asset:/` URIs, served by the dev
/// server during development, change as the app does: never kept).
/// Surfaces here keep no access policy: redirects are allowed anywhere
/// but from `https` down to `http`.
#[derive(Default)]
pub(crate) enum AssetSource {
    #[default]
    Base,
    Engine(Option<ReadAsset>),
}

impl AssetSource {
    pub(crate) fn engine(assets: Option<Arc<dyn nsh_engine::Assets>>) -> Self {
        Self::Engine(assets.map(|assets| Arc::new(move |uri: &str| assets.read(uri)) as ReadAsset))
    }
}

fn context(surface: &Surface, uri: &str) -> Context {
    let remote = uri.starts_with("http://") || uri.starts_with("https://");
    let (asset_base, read_asset) = match &*surface.image_assets.borrow() {
        AssetSource::Base => (surface.asset_base.borrow().clone(), None),
        AssetSource::Engine(read) => (None, read.clone()),
    };
    Context {
        asset_base,
        read_asset,
        access: surface.native.access(),
        media_files: surface.media_files.borrow().clone(),
        disk: remote
            .then(|| surface.image_cache.borrow().clone())
            .flatten(),
        transport: None,
    }
}

/// Has the core loader download with `NSURLSession` ([`UrlSession`]), for
/// every load of the process (the engine's `svg()` too).
pub(crate) fn install_transport() {
    nsh_core::image::loader::set_transport(Arc::new(UrlSession));
}

/// What a download's delegate hears (on the session's queue).
enum Heard {
    /// The response's status, size (0: unknown) and caching headers.
    Response(u16, u64, CacheHeaders),
    Data(Vec<u8>),
    /// The task ended (with an error).
    Done(Option<String>),
}

struct DownloadIvars {
    heard: Mutex<mpsc::Sender<Heard>>,
    /// The URL of the hop it is at, the redirects followed so far, and why
    /// one was refused.
    hop: Mutex<(String, Vec<String>, Option<String>)>,
    access: Access,
}

define_class!(
    /// A download's delegate: hands what it hears to the loader thread that
    /// waits for it, and checks every redirect.
    #[unsafe(super(NSObject))]
    #[name = "NshImageDownload"]
    #[ivars = DownloadIvars]
    struct ImageDownload;

    unsafe impl NSObjectProtocol for ImageDownload {}

    unsafe impl NSURLSessionDelegate for ImageDownload {}

    unsafe impl NSURLSessionTaskDelegate for ImageDownload {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn did_complete(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            let error = error.map(|e| e.localizedDescription().to_string());
            self.hear(Heard::Done(error));
        }

        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn will_redirect(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionTask,
            _response: &NSHTTPURLResponse,
            request: &NSURLRequest,
            completion: &block2::DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            let next = request
                .URL()
                .and_then(|u| u.absoluteString())
                .map(|u| u.to_string())
                .unwrap_or_default();
            let mut hop = self.ivars().hop.lock().unwrap_or_else(|e| e.into_inner());
            let granted = if hop.1.len() >= nsh_core::image::loader::MAX_REDIRECTS {
                Err("too many redirects".to_owned())
            } else {
                nsh_core::image::loader::redirect(&self.ivars().access, &hop.0, &next)
            };
            match granted {
                Ok(url) => {
                    hop.0.clone_from(&url);
                    hop.1.push(url);
                    drop(hop);
                    completion.call((request as *const NSURLRequest as *mut NSURLRequest,));
                }
                Err(refused) => {
                    hop.2 = Some(refused);
                    drop(hop);
                    // Not followed: the redirect is the response, and the
                    // refusal its error.
                    completion.call((std::ptr::null_mut(),));
                }
            }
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
            let total = response.expectedContentLength().max(0) as u64;
            let (status, headers) = match response.downcast_ref::<NSHTTPURLResponse>() {
                Some(http) => (http.statusCode().clamp(0, 999) as u16, cache_headers(http)),
                None => (200, CacheHeaders::default()),
            };
            self.hear(Heard::Response(status, total, headers));
            completion.call((NSURLSessionResponseDisposition::Allow,));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn did_receive_data(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionDataTask,
            data: &NSData,
        ) {
            self.hear(Heard::Data(data.to_vec()));
        }
    }
);

impl ImageDownload {
    fn hear(&self, heard: Heard) {
        let tx = self.ivars().heard.lock().unwrap_or_else(|e| e.into_inner());
        let _ = tx.send(heard);
    }
}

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

/// Downloads with the shared `NSURLSession`: the system's proxies,
/// authentication and App Transport Security apply. The core loader keeps
/// the policy; this keeps its limits: every redirect checked
/// ([`nsh_core::image::loader::redirect`]), at most
/// [`nsh_core::image::loader::MAX_BYTES`], a [`nsh_core::image::loader::TIMEOUT`]
/// a request, and the task cancelled as soon as nobody waits for it.
struct UrlSession;

impl Transport for UrlSession {
    fn get(&self, get: Get<'_>) -> Result<Fetched, String> {
        use nsh_core::image::loader::{MAX_BYTES, TIMEOUT};
        let ns = NSURL::URLWithString(&NSString::from_str(get.url))
            .ok_or_else(|| format!("bad URL {}", get.url))?;
        let (tx, rx) = mpsc::channel();
        let delegate = ImageDownload::alloc().set_ivars(DownloadIvars {
            heard: Mutex::new(tx),
            hop: Mutex::new((get.url.to_owned(), Vec::new(), None)),
            access: get.access.clone(),
        });
        // SAFETY: NSObject's designated initializer.
        let delegate: Retained<ImageDownload> = unsafe { msg_send![super(delegate), init] };
        let request = NSMutableURLRequest::requestWithURL(&ns);
        request.setTimeoutInterval(TIMEOUT.as_secs_f64());
        if get.cached {
            // The disk cache answers for these: the shared URL cache must not
            // serve a copy it never saw (nor hide a revalidation's 304).
            request.setCachePolicy(NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData);
        }
        for (name, value) in get.headers {
            request.setValue_forHTTPHeaderField(
                Some(&NSString::from_str(value)),
                &NSString::from_str(name),
            );
        }
        let task = NSURLSession::sharedSession().dataTaskWithRequest(&request);
        // The task keeps its delegate until it completes.
        task.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        task.resume();
        let give_up = |why: String| {
            task.cancel();
            Err(why)
        };
        let deadline = Instant::now() + TIMEOUT;
        let (mut status, mut total, mut headers) = (0, 0, CacheHeaders::default());
        let mut bytes = Vec::new();
        loop {
            if get.cancelled.load(Ordering::Relaxed) {
                return give_up("cancelled".into());
            }
            if Instant::now() >= deadline {
                return give_up("timed out".into());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Heard::Response(s, t, h)) => {
                    if t > MAX_BYTES {
                        return give_up(format!("larger than {MAX_BYTES} bytes"));
                    }
                    (status, total, headers) = (s, t, h);
                    bytes.clear();
                }
                Ok(Heard::Data(data)) => {
                    bytes.extend_from_slice(&data);
                    if bytes.len() as u64 > MAX_BYTES {
                        return give_up(format!("larger than {MAX_BYTES} bytes"));
                    }
                    (get.progress)(bytes.len() as u64, total);
                }
                Ok(Heard::Done(error)) => {
                    let (redirects, refused) = {
                        let mut hop = delegate
                            .ivars()
                            .hop
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        (std::mem::take(&mut hop.1), hop.2.take())
                    };
                    // The redirect not followed is the response (`status`):
                    // the disk cache drops its copy of the URL.
                    if let Some(refused) = refused {
                        return Ok(Fetched::refused(status, refused));
                    }
                    if let Some(error) = error {
                        return Err(error);
                    }
                    // The disk cache keeps the redirects with the copy and
                    // checks them again before it serves it.
                    return Ok(Fetched::new(status, headers, bytes).redirected(redirects));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("download lost".into()),
            }
        }
    }
}

/// `'BGRA'`: 8 bits per channel, premultiplied, blue first in memory.
const BGRA: i32 = 0x4247_5241;

/// Color spaces supported for 8-bit `IOSurface`-backed frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceColorSpace {
    Srgb,
    DisplayP3,
}

impl SurfaceColorSpace {
    fn cg_space(self) -> Option<CFRetained<CGColorSpace>> {
        // SAFETY: immutable CoreGraphics color-space name constants.
        let name = unsafe {
            match self {
                Self::Srgb => kCGColorSpaceSRGB,
                Self::DisplayP3 => kCGColorSpaceDisplayP3,
            }
        };
        CGColorSpace::with_name(Some(name))
    }

    fn iosurface_name(self) -> &'static CFString {
        // SAFETY: immutable CoreGraphics color-space name constants whose
        // string values are accepted by `kIOSurfaceColorSpace`.
        unsafe {
            match self {
                Self::Srgb => kCGColorSpaceSRGB,
                Self::DisplayP3 => kCGColorSpaceDisplayP3,
            }
        }
    }

    /// Returns the matching surface color space when `space` is strictly sRGB
    /// or Display P3. Extended/HDR spaces, CMYK, monochrome, and custom ICC
    /// profiles return `None` so callers keep their `CGImage` backing.
    fn from_cg(space: &CGColorSpace) -> Option<Self> {
        if CGColorSpace::model(Some(space)) != CGColorSpaceModel::RGB {
            return None;
        }
        let name = CGColorSpace::name(Some(space))?;
        // SAFETY: immutable CoreGraphics color-space name constants.
        let (srgb, p3) = unsafe { (kCGColorSpaceSRGB, kCGColorSpaceDisplayP3) };
        if &*name == srgb {
            Some(Self::Srgb)
        } else if &*name == p3 {
            Some(Self::DisplayP3)
        } else {
            None
        }
    }
}

/// At most this many `IOSurface`s hold images at once; frames past it keep a
/// `CGImage`. macOS gives a process 16,384, and one-page frames would take
/// nearly all of them as they fill the image budget: the rest are for texts,
/// shaders and windows.
const MAX_SURFACES: usize = 12_000;

/// How many `IOSurface`s hold images.
static SURFACES: AtomicUsize = AtomicUsize::new(0);

/// One of the `IOSurface`s images may hold ([`MAX_SURFACES`]), given back on
/// drop.
struct SurfaceSlot(&'static AtomicUsize);

impl SurfaceSlot {
    /// A slot of the `max` that `used` counts, or `None` when all are taken.
    fn take(used: &'static AtomicUsize, max: usize) -> Option<Self> {
        used.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < max).then_some(n + 1)
        })
        .ok()?;
        Some(Self(used))
    }
}

impl Drop for SurfaceSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// An 8-bit premultiplied `'BGRA'` frame backed by a single non-volatile
/// `IOSurface`. Core Animation hands the surface directly to WindowServer
/// without allocating a second display copy.
#[derive(Clone)]
struct SurfacePicture {
    surface: CFRetained<IOSurfaceRef>,
    color_space: SurfaceColorSpace,
    _slot: Arc<SurfaceSlot>,
}

impl SurfacePicture {
    fn width(&self) -> usize {
        self.surface.width()
    }

    fn height(&self) -> usize {
        self.surface.height()
    }

    fn cost(&self) -> usize {
        surface_cost(
            self.surface.bytes_per_row(),
            self.surface.height(),
            page_size(),
        )
    }

    /// Materializes an independent `CGImage` copy of this surface for
    /// secondary consumers (filters, canvas, menu icons).
    fn to_cg_image(&self) -> Option<CFRetained<CGImage>> {
        let width = self.surface.width();
        let height = self.surface.height();
        if width == 0 || height == 0 {
            return None;
        }
        let space = self.color_space.cg_space()?;
        let row_bytes = width.checked_mul(4)?;
        let total = row_bytes.checked_mul(height)?;
        // SAFETY: `self.surface` is immutable after construction. Locking
        // read-only guarantees CPU visibility while we copy `height` rows of
        // `row_bytes` bytes into an owned buffer, and we unlock unconditionally
        // before returning.
        let pixels = unsafe {
            if self
                .surface
                .lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut())
                != 0
            {
                return None;
            }
            let stride = self.surface.bytes_per_row();
            let copied = if stride >= row_bytes {
                let base = self.surface.base_address().as_ptr().cast::<u8>();
                let mut pixels = vec![0u8; total];
                for row in 0..height {
                    let src = std::slice::from_raw_parts(base.add(row * stride), row_bytes);
                    pixels[row * row_bytes..(row + 1) * row_bytes].copy_from_slice(src);
                }
                Some(pixels)
            } else {
                None
            };
            self.surface
                .unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            copied?
        };
        let data = CFData::from_bytes(&pixels);
        let provider = CGDataProvider::with_cf_data(Some(&data))?;
        // SAFETY: `provider` retains `data`, which holds `height` tightly
        // packed rows of `width * 4` premultiplied little-endian BGRA bytes;
        // null decode uses the default mapping.
        unsafe {
            CGImage::new(
                width,
                height,
                8,
                32,
                row_bytes,
                Some(&space),
                CGBitmapInfo(
                    CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
                ),
                Some(&provider),
                std::ptr::null(),
                true,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
    }
}

/// The pixels of one frame of a [`Picture`].
#[derive(Clone)]
enum Frame {
    /// 8-bit sRGB / Display P3 pixels in an `IOSurface`.
    Surface(SurfacePicture),
    /// A `CGImage` (HDR / >8 bpc, non-sRGB/P3 color spaces, zero-copy opaque
    /// RGBA, filtered variants, or allocation fallback).
    Image(CFRetained<CGImage>),
}

// SAFETY: `CGImage` is immutable and documented as thread-safe; `IOSurface` is
// written only while exclusively owned during construction and is immutable
// thereafter, safe to share across threads and processes (WindowServer).
unsafe impl Send for Frame {}
// SAFETY: as above: nothing in a frame changes once made.
unsafe impl Sync for Frame {}

impl Frame {
    /// A decoded `image` in a surface when its format allows one.
    fn new(image: CFRetained<CGImage>) -> Self {
        match surface_from_cg_image(&image) {
            Some(surface) => Self::Surface(surface),
            None => Self::Image(image),
        }
    }

    fn width(&self) -> usize {
        match self {
            Self::Surface(s) => s.width(),
            Self::Image(image) => CGImage::width(Some(image)),
        }
    }

    fn height(&self) -> usize {
        match self {
            Self::Surface(s) => s.height(),
            Self::Image(image) => CGImage::height(Some(image)),
        }
    }

    /// The `CALayer.contents` object that shows it.
    fn contents_object(&self) -> Retained<AnyObject> {
        match self {
            Self::Surface(s) => crate::decor::surface_object(&s.surface),
            Self::Image(image) => crate::decor::image_object(image),
        }
    }

    /// Its `CGImage`: a cheap clone when it is one, or materialized on
    /// demand from the `IOSurface`.
    fn cg_image(&self) -> Option<CFRetained<CGImage>> {
        match self {
            Self::Surface(s) => s.to_cg_image(),
            Self::Image(image) => Some(image.clone()),
        }
    }

    /// Conservative backing storage: 1× page-rounded store for an `IOSurface`
    /// (composited directly by WindowServer) vs 2× for a `CGImage` (decoded
    /// pixels plus Core Animation's display copy).
    fn cost(&self, page: usize) -> usize {
        match self {
            Self::Surface(s) => s.cost(),
            Self::Image(image) => backing_cost(
                CGImage::bytes_per_row(Some(image)),
                CGImage::height(Some(image)),
                page,
            ),
        }
    }
}

/// A decoded image: its frames (one unless animated) and its own size.
#[derive(Clone)]
pub(crate) struct Picture {
    frames: Arc<[Frame]>,
    /// When each frame starts, as a fraction of `duration`, and 1 at the
    /// end (a discrete keyframe animation's times).
    pub(crate) key_times: Arc<[f64]>,
    /// One loop of the animation, in seconds.
    pub(crate) duration: f64,
    /// Total plays, or zero to repeat forever.
    pub(crate) plays: u32,
    /// Its own size (an SVG's in points: what it lays out at and reports,
    /// whatever its file name says), whatever size it was decoded at.
    natural: Natural,
}

impl Picture {
    fn still(frame: Frame, natural: Natural) -> Self {
        Self {
            frames: Arc::new([frame]),
            key_times: Arc::new([0.0, 1.0]),
            duration: 0.0,
            plays: 1,
            natural,
        }
    }

    /// The decoded width in pixels (of the first frame).
    pub(crate) fn pixel_width(&self) -> usize {
        self.frames[0].width()
    }

    /// The decoded longest side in pixels (of the first frame).
    fn pixel_longest(&self) -> u32 {
        let first = &self.frames[0];
        first.width().max(first.height()) as u32
    }

    /// The `CALayer.contents` object for the first frame (`IOSurface` for a
    /// surface-backed one, `CGImage` otherwise).
    pub(crate) fn contents_object(&self) -> Retained<AnyObject> {
        self.frames[0].contents_object()
    }

    /// The `CALayer.contents` objects for every frame of an animation, or
    /// `None` for single-frame pictures.
    pub(crate) fn animation_objects(&self) -> Option<Vec<Retained<AnyObject>>> {
        (self.frames.len() > 1).then(|| self.frames.iter().map(Frame::contents_object).collect())
    }

    /// A `CGImage` for the first frame ([`Frame::cg_image`]).
    pub(crate) fn cg_image(&self) -> Option<CFRetained<CGImage>> {
        self.frames[0].cg_image()
    }

    #[cfg(test)]
    fn is_surface(&self) -> bool {
        self.frames.iter().all(|f| matches!(f, Frame::Surface(_)))
    }

    fn frame_count(&self) -> usize {
        self.frames.len()
    }

    #[cfg(test)]
    fn same_backing(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.frames, &other.frames)
    }

    /// The backing storage of every frame ([`Frame::cost`]).
    fn cost(&self) -> usize {
        let page = page_size();
        self.frames
            .iter()
            .map(|f| f.cost(page))
            .fold(0, usize::saturating_add)
    }
}

/// Allocates a non-volatile `'BGRA'` `IOSurface` of `width` × `height` pixels
/// tagged with `color_space` (`kCGColorSpaceSRGB` or `kCGColorSpaceDisplayP3`),
/// or `None` past [`MAX_SURFACES`].
fn new_iosurface(
    width: usize,
    height: usize,
    color_space: SurfaceColorSpace,
) -> Option<SurfacePicture> {
    if width == 0 || height == 0 {
        return None;
    }
    let unaligned_row = width.checked_mul(4)?;
    // SAFETY: immutable IOSurface property key constants.
    let (keys, row): ([&CFString; 5], usize) = unsafe {
        (
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfaceBytesPerRow,
                kIOSurfacePixelFormat,
            ],
            IOSurfaceRef::align_property(kIOSurfaceBytesPerRow, unaligned_row),
        )
    };
    if row < unaligned_row || row.checked_mul(height).is_none() {
        return None;
    }
    let slot = SurfaceSlot::take(&SURFACES, MAX_SURFACES)?;
    let numbers = [
        CFNumber::new_i64(i64::try_from(width).ok()?),
        CFNumber::new_i64(i64::try_from(height).ok()?),
        CFNumber::new_i32(4),
        CFNumber::new_i64(i64::try_from(row).ok()?),
        CFNumber::new_i32(BGRA),
    ];
    let values: Vec<&CFType> = numbers.iter().map(|n| n.as_ref()).collect();
    let properties = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    // SAFETY: `properties` holds only documented IOSurface numeric properties.
    let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }?;
    // SAFETY: `kIOSurfaceColorSpace` accepts CoreGraphics color-space name
    // `CFString` constants (`kCGColorSpaceSRGB` or `kCGColorSpaceDisplayP3`).
    unsafe { surface.set_value(kIOSurfaceColorSpace, color_space.iosurface_name().as_ref()) };
    Some(SurfacePicture {
        surface,
        color_space,
        _slot: Arc::new(slot),
    })
}

/// Converts an eligible 8-bit sRGB / Display P3 `CGImage` into a single
/// `'BGRA'` `IOSurface`. Returns `None` for ineligible formats (>8 bpc,
/// float/HDR, custom decode arrays, non-sRGB/P3 color spaces) or on allocation
/// failure so callers fall back to `CGImage`.
fn surface_from_cg_image(image: &CGImage) -> Option<SurfacePicture> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    if width == 0 || height == 0 {
        return None;
    }
    if CGImage::bits_per_component(Some(image)) != 8
        || (CGImage::bitmap_info(Some(image)).0 & CGBitmapInfo::ComponentInfoMask.0)
            != CGImageComponentInfo::Integer.0
        || !CGImage::decode(Some(image)).is_null()
    {
        return None;
    }
    let cg_space = CGImage::color_space(Some(image))?;
    let color_space = SurfaceColorSpace::from_cg(&cg_space)?;
    let target_space = color_space.cg_space()?;
    let picture = new_iosurface(width, height, color_space)?;
    let surface = &picture.surface;
    // SAFETY: `surface` is freshly allocated and exclusively owned by this
    // thread. We lock it for writing, draw into a `CGBitmapContext` over its
    // `height` rows of `bytes_per_row` bytes, flush and drop the context
    // strictly before unlocking `surface`.
    let drawn = unsafe {
        if surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) != 0 {
            return None;
        }
        let result = (|| {
            let stride = surface.bytes_per_row();
            let row_bytes = width.checked_mul(4)?;
            if stride < row_bytes {
                return None;
            }
            let context = CGBitmapContextCreate(
                surface.base_address().as_ptr(),
                width,
                height,
                8,
                stride,
                Some(&target_space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )?;
            let c = Some(&*context);
            CGContext::set_blend_mode(c, CGBlendMode::Copy);
            CGContext::draw_image(
                c,
                CGRect::new(
                    CGPoint::ZERO,
                    CGSize::new(width as CGFloat, height as CGFloat),
                ),
                Some(image),
            );
            CGContext::flush(c);
            drop(context);
            Some(())
        })();
        surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        result
    };
    drawn?;
    Some(picture)
}

/// Writes sRGB RGBA pixels directly into a fresh `'BGRA'` `IOSurface`,
/// swizzling `[R, G, B, A]` → `[B, G, R, A]` row-by-row (and premultiplying
/// when `premultiply` is true) with no intermediate `CGBitmapContext`.
fn rgba_surface(
    width: usize,
    height: usize,
    rgba: &[u8],
    premultiply: bool,
) -> Option<SurfacePicture> {
    let row_bytes = width.checked_mul(4)?;
    let expected = row_bytes.checked_mul(height)?;
    if rgba.len() < expected {
        return None;
    }
    let picture = new_iosurface(width, height, SurfaceColorSpace::Srgb)?;
    let surface = &picture.surface;
    // SAFETY: `surface` is freshly allocated and exclusively owned by this
    // thread. Locking for writing grants exclusive access to `height` rows of
    // `stride >= row_bytes` bytes, and we unlock before returning.
    let wrote = unsafe {
        if surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) != 0 {
            return None;
        }
        let stride = surface.bytes_per_row();
        let ok = if stride >= row_bytes {
            let base = surface.base_address().as_ptr().cast::<u8>();
            for (row, src_row) in rgba[..expected].chunks_exact(row_bytes).enumerate() {
                let dst_row = std::slice::from_raw_parts_mut(base.add(row * stride), row_bytes);
                if premultiply {
                    for (dst, src) in dst_row
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(src_row.as_chunks::<4>().0)
                    {
                        let a = u16::from(src[3]);
                        dst[0] = ((u16::from(src[2]) * a + 127) / 255) as u8;
                        dst[1] = ((u16::from(src[1]) * a + 127) / 255) as u8;
                        dst[2] = ((u16::from(src[0]) * a + 127) / 255) as u8;
                        dst[3] = src[3];
                    }
                } else {
                    for (dst, src) in dst_row
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(src_row.as_chunks::<4>().0)
                    {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = src[3];
                    }
                }
            }
            true
        } else {
            false
        };
        surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        ok
    };
    wrote.then_some(picture)
}

/// Page-rounded backing storage for a single `IOSurface` (composited directly
/// by WindowServer without a duplicate Core Animation copy).
fn surface_cost(bytes_per_row: usize, height: usize, page: usize) -> usize {
    let bytes = bytes_per_row.saturating_mul(height);
    let rounded = bytes.saturating_add(page - 1) / page;
    rounded.saturating_mul(page)
}

/// ImageIO and Core Animation allocate separate page-rounded stores for
/// `CGImage`-backed frames. Use the CGImage stride, which includes padding
/// (and higher bit depths), rather than assuming tightly packed four-byte
/// pixels.
fn backing_cost(bytes_per_row: usize, height: usize, page: usize) -> usize {
    surface_cost(bytes_per_row, height, page).saturating_mul(2)
}

fn page_size() -> usize {
    static PAGE: LazyLock<usize> = LazyLock::new(|| {
        // SAFETY: sysconf reads the process's page size and takes no pointers.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(page)
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(16384)
    });
    *PAGE
}

/// What a view's filters bake into a picture's pixels: a blur radius in
/// pixels and a color matrix.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Look {
    blur: f64,
    matrix: Option<[f32; 20]>,
}

/// A picture with a [`Look`]: the decoded entry's key and the look's bits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Variant {
    image: Key,
    blur: u64,
    matrix: Option<[u32; 20]>,
}

/// Budget-cache key for [`variants()`]: static filtered pictures share their
/// LRU slot by [`Variant`], while each live transient (RGBA) generation owns a
/// distinct budget key so a retiring lease can never release a successor's
/// charge.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum VariantKey {
    Static(Variant),
    Transient(u64),
}

struct LiveTransientVariant {
    key: Variant,
    id: u64,
    picture: Picture,
    _lease: Lease,
}

impl Drop for LiveTransientVariant {
    fn drop(&mut self) {
        let mut map = transient_variants()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if map.get(&self.key).is_some_and(|(id, _)| *id == self.id) {
            map.remove(&self.key);
        }
        drop(map);
        variants().remove(&VariantKey::Transient(self.id));
    }
}

/// Live transient (RGBA) filtered variants keyed by their normal [`Variant`]
/// identity, so multiple views displaying the same filtered RGBA source share
/// one published picture and one budget charge and evict it when the last view
/// lets go.
type TransientVariants = FxHashMap<Variant, (u64, std::sync::Weak<LiveTransientVariant>)>;

fn transient_variants() -> &'static Mutex<TransientVariants> {
    static LIVE: LazyLock<Mutex<TransientVariants>> = LazyLock::new(Mutex::default);
    &LIVE
}

fn get_live_transient_variant(key: &Variant) -> Option<(Picture, DisplayLease)> {
    let map = transient_variants()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let live = map.get(key).and_then(|(_, weak)| weak.upgrade())?;
    Some((
        live.picture.clone(),
        DisplayLease::Transient { _live: live },
    ))
}

fn publish_transient_variant(key: Variant, picture: Picture) -> (Picture, DisplayLease) {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let mut map = transient_variants()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(live) = map.get(&key).and_then(|(_, weak)| weak.upgrade()) {
        return (
            live.picture.clone(),
            DisplayLease::Transient { _live: live },
        );
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let cost = picture.cost();
    let lease = variants().insert(VariantKey::Transient(id), picture.clone(), cost);
    let live = Arc::new(LiveTransientVariant {
        key: key.clone(),
        id,
        picture: picture.clone(),
        _lease: lease,
    });
    map.insert(key, (id, Arc::downgrade(&live)));
    (picture, DisplayLease::Transient { _live: live })
}

/// Holds a picture's budget reservation while displayed; transient filtered
/// variants drop from [`variants()`] as soon as their last display lease ends.
#[derive(Clone, Default)]
enum DisplayLease {
    #[default]
    None,
    Static {
        _lease: Lease,
    },
    Transient {
        _live: Arc<LiveTransientVariant>,
    },
}

impl DisplayLease {
    fn none() -> Self {
        Self::None
    }

    fn from_lease(lease: Lease) -> Self {
        Self::Static { _lease: lease }
    }
}

impl Look {
    /// It changes nothing.
    fn plain(&self) -> bool {
        self.blur <= 0.0 && self.matrix.is_none()
    }

    /// The key of the decoded entry `image` with this look.
    fn variant(&self, image: Key) -> Variant {
        Variant {
            image,
            blur: self.blur.to_bits(),
            matrix: self.matrix.map(|m| m.map(f32::to_bits)),
        }
    }

    /// `picture` with this look (any thread).
    fn apply(&self, picture: &Picture) -> Picture {
        let frames = picture
            .frames
            .iter()
            .map(|frame| {
                let Some(image) = frame.cg_image() else {
                    return frame.clone();
                };
                Frame::Image(crate::blur::filtered(&image, self.blur, self.matrix).unwrap_or(image))
            })
            .collect();
        Picture {
            frames,
            ..picture.clone()
        }
    }
}

/// The process's decoded images, in the core's budget.
fn images() -> &'static Images<Picture> {
    static IMAGES: LazyLock<Images<Picture>> = LazyLock::new(|| {
        Images::new(
            nsh_core::image::budget(),
            |bytes: &ImageData, target: &Target| {
                let picture = match bytes.rgba() {
                    Some(_) => from_rgba(bytes)?,
                    None => decode(bytes, target)?,
                };
                let cost = picture.cost();
                Ok((picture.clone(), picture.natural, cost))
            },
        )
    });
    &IMAGES
}

/// Pictures with a look, in the same budget.
fn variants() -> &'static MemoryCache<VariantKey, Picture> {
    static VARIANTS: LazyLock<MemoryCache<VariantKey, Picture>> =
        LazyLock::new(|| MemoryCache::new(nsh_core::image::budget()));
    &VARIANTS
}

/// Runs `f` on a global queue.
fn in_background(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
        DispatchQueueGlobalPriority::Default,
    ))
    .exec_async(f);
}

/// Runs `f` on the main queue.
fn on_main_queue(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

/// Called with a load's picture (and the lease that keeps it) or error.
type Done = Box<dyn FnOnce(Result<(Picture, DisplayLease), String>)>;

/// Called with a download's bytes so far and its size (0: unknown).
type Progress = Box<dyn Fn(u64, u64)>;

/// Main-thread callbacks by id.
type Waiting<T> = RefCell<FxHashMap<u64, T>>;

thread_local! {
    /// The main thread's side of the loads running: their callbacks
    /// (`Box<dyn FnOnce(T)>`) and progress listeners, by id.
    static WAITING: Waiting<Box<dyn Any>> = RefCell::default();
    static PROGRESS: Waiting<Rc<dyn Fn(u64, u64)>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

fn next_id() -> u64 {
    NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    })
}

/// Keeps `f` on the main thread as callback `id`; the function returned
/// runs it there from any thread (queued, also from the main thread),
/// unless it was forgotten ([`Load`]'s drop).
fn on_main<T: Send + 'static>(f: impl FnOnce(T) + 'static) -> (u64, impl FnOnce(T) + Send) {
    let id = next_id();
    let f: Box<dyn FnOnce(T)> = Box::new(f);
    WAITING.with_borrow_mut(|w| w.insert(id, Box::new(f) as Box<dyn Any>));
    let run = move |value: T| {
        on_main_queue(move || {
            let f = WAITING.with_borrow_mut(|w| w.remove(&id));
            if let Some(f) = f.and_then(|f| f.downcast::<Box<dyn FnOnce(T)>>().ok()) {
                f(value);
            }
        });
    };
    (id, run)
}

/// A load running for a view: dropping it gives up (and cancels the load
/// when nobody else waits for it).
pub(crate) struct Load {
    ticket: Option<Ticket>,
    /// Its callback and progress listener.
    ids: (u64, u64),
}

impl Load {
    /// Lets it run to its end, callback included.
    fn detach(mut self) {
        if let Some(ticket) = self.ticket.take() {
            ticket.detach();
        }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        if self.ticket.is_some() {
            WAITING.with_borrow_mut(|w| w.remove(&self.ids.0));
            PROGRESS.with_borrow_mut(|p| p.remove(&self.ids.1));
        }
    }
}

fn unbundled_check(request: Request, key: &Key) -> Option<(Request, String)> {
    (matches!(
        &request.location,
        nsh_core::image::loader::Location::File(_)
    ) && key.source != request.location.key())
    .then(|| (request, key.source.clone()))
}

/// Loads `source` at `want` with `look` for `surface`; `done` runs on the
/// main thread. Returns the load while it runs, `None` when `done` already
/// ran (in memory, or a source that cannot load).
///
/// A cached picture is handed over before this returns: callers must not
/// hold a borrow of view state that `done` takes.
#[allow(clippy::too_many_arguments)]
fn fetch(
    surface: &Surface,
    source: &ImageSource,
    want: Want,
    frames: Frames,
    look: Look,
    priority: Priority,
    progress: Option<Progress>,
    done: Done,
) -> Option<Load> {
    let (load, check) = fetch_inner(
        surface, source, want, frames, look, priority, progress, done,
    );
    if let Some((request, current_source)) = check
        && let Some(ticket) = images().revalidate(&request, &current_source, None)
    {
        ticket.detach();
    }
    load
}

#[allow(clippy::too_many_arguments)]
fn fetch_inner(
    surface: &Surface,
    source: &ImageSource,
    want: Want,
    frames: Frames,
    look: Look,
    priority: Priority,
    progress: Option<Progress>,
    done: Done,
) -> (Option<Load>, Option<(Request, String)>) {
    let context = context(surface, &source.uri);
    let Some(location) = context.locate(source) else {
        done(Err(format!("unsupported image source `{}`", source.uri)));
        return (None, None);
    };
    let listener = next_id();
    let progress = progress.map(|p| {
        PROGRESS.with_borrow_mut(|m| m.insert(listener, Rc::from(p)));
        Arc::new(move |loaded: u64, total: u64| {
            on_main_queue(move || {
                if let Some(p) = PROGRESS.with_borrow(|m| m.get(&listener).cloned()) {
                    p(loaded, total);
                }
            });
        }) as nsh_core::image::loader::Progress
    });
    let request = Request {
        location,
        context,
        declared: source.size,
        want,
        frames,
        priority,
        progress,
    };
    let rgba_natural = source
        .data
        .as_ref()
        .and_then(|d| d.rgba())
        .map(|(w, h, _)| Natural::Pixels(w, h));
    let transient = rgba_natural.is_some();
    // In memory: here and now, as the callers expect.
    if let Some(natural) = rgba_natural
        && !look.plain()
        && let Some(hit) =
            get_live_transient_variant(&look.variant(images().key_of(&request, natural)))
    {
        PROGRESS.with_borrow_mut(|p| p.remove(&listener));
        done(Ok(hit));
        return (None, None);
    }
    if let Some((decoded, key, lease)) = images().cached_keyed(&request) {
        let hit = match look.plain() {
            true => Some((decoded.value, DisplayLease::from_lease(lease))),
            false if !transient => variants()
                .get(&VariantKey::Static(look.variant(key.clone())))
                .map(|(picture, lease)| (picture, DisplayLease::from_lease(lease))),
            false => None,
        };
        if let Some(hit) = hit {
            PROGRESS.with_borrow_mut(|p| p.remove(&listener));
            let check = unbundled_check(request, &key);
            done(Ok(hit));
            return (None, check);
        }
    }
    let (id, done) = on_main(move |result| {
        PROGRESS.with_borrow_mut(|p| p.remove(&listener));
        done(result);
    });
    let ticket = images().load_keyed(
        request,
        Box::new(move |result| {
            let (decoded, key, lease) = match result {
                Ok(loaded) => loaded,
                Err(e) => return done(Err(e)),
            };
            if look.plain() {
                return done(Ok((decoded.value, DisplayLease::from_lease(lease))));
            }
            let key = look.variant(key);
            if transient {
                if let Some(hit) = get_live_transient_variant(&key) {
                    return done(Ok(hit));
                }
            } else if let Some((picture, lease)) = variants().get(&VariantKey::Static(key.clone()))
            {
                return done(Ok((picture, DisplayLease::from_lease(lease))));
            }
            // Baked off the decoding threads, the decoded picture kept
            // meanwhile.
            in_background(move || {
                let picture = look.apply(&decoded.value);
                drop(lease);
                let result = if transient {
                    publish_transient_variant(key, picture)
                } else {
                    let cost = picture.cost();
                    let lease = DisplayLease::from_lease(variants().insert(
                        VariantKey::Static(key),
                        picture.clone(),
                        cost,
                    ));
                    (picture, lease)
                };
                done(Ok(result));
            });
        }),
    );
    (
        Some(Load {
            ticket: Some(ticket),
            ids: (id, listener),
        }),
        None,
    )
}

/// ImageIO reports total plays for both formats, including the first
/// pass for a GIF. A GIF without a looping extension plays once.
fn animation_plays(source: &CGImageSource) -> u32 {
    use objc2_image_io::{
        kCGImagePropertyGIFDictionary, kCGImagePropertyGIFLoopCount,
        kCGImagePropertyWebPDictionary, kCGImagePropertyWebPLoopCount,
    };

    // SAFETY: ImageIO documents these dictionaries with CFString keys
    // and the loop counts as CFNumbers.
    unsafe {
        let Some(props) = source.properties(None) else {
            return 0;
        };
        let props: &CFDictionary<CFString, CFType> = props.cast_unchecked();
        for (format, key) in [
            (kCGImagePropertyGIFDictionary, kCGImagePropertyGIFLoopCount),
            (
                kCGImagePropertyWebPDictionary,
                kCGImagePropertyWebPLoopCount,
            ),
        ] {
            if let Some(dict) = props.get(format)
                && let Some(dict) = dict.downcast_ref::<CFDictionary>()
            {
                let dict: &CFDictionary<CFString, CFType> = dict.cast_unchecked();
                return dict
                    .get(key)
                    .and_then(|v| v.downcast_ref::<CFNumber>().and_then(|n| n.as_i64()))
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(1);
            }
        }
    }
    0
}

/// Decodes `bytes` at `target` with ImageIO (a thumbnail when it shrinks:
/// `CGImageSourceCreateThumbnailAtIndex`), every frame of an animation
/// when it asks, the one image of a still file of several (an icon's that
/// fits, any other's primary image); any thread.
fn decode(bytes: &[u8], target: &Target) -> Result<Picture, String> {
    if nsh_core::svg::sniff(bytes) {
        return decode_svg(bytes, target.longest);
    }
    let data = CFData::from_bytes(bytes);
    // SAFETY: valid data and option dictionaries of the documented types.
    unsafe {
        let source =
            CGImageSource::with_data(&data, None).ok_or("not an image ImageIO can read")?;
        let yes: &CFType = kCFBooleanTrue.ok_or("no kCFBooleanTrue")?;
        let (width, height) = source_size(&source);
        // An animation's frames, or the one image of a still file (an
        // icon's that fits the size shown, any other's primary image).
        let max_frames = match target.frames {
            Frames::First => 1,
            Frames::All => MAX_FRAMES,
        };
        let shown = image_source::shown(&source, target.longest, max_frames);
        let (w, h) = image_source::image_size(&source, shown.start);
        // Never above its own size (a thumbnail can grow it).
        let shrinks = target.longest > 0 && target.longest < w.max(h);
        let max = CFNumber::new_cgfloat(target.longest as CGFloat);
        let mut keys: Vec<&CFString> = vec![
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCacheImmediately,
        ];
        let mut values: Vec<&CFType> = vec![yes, yes, yes];
        if shrinks {
            keys.push(kCGImageSourceThumbnailMaxPixelSize);
            values.push(&max);
        }
        let options = CFDictionary::from_slices(&keys, &values);
        let options: &CFDictionary = options.as_opaque();
        // At its own size a frame decodes as it draws into its surface; a
        // thumbnail would be a bitmap of its own in between.
        let direct = !shrinks && image_source::is_upright(&source, shown.start);
        let count = shown.len();
        let mut frames = Vec::with_capacity(count);
        let mut delays = Vec::with_capacity(count);
        for i in shown {
            let surface = direct
                .then(|| source.image_at_index(i, None))
                .flatten()
                .and_then(|image| surface_from_cg_image(&image));
            // One at a time, so an animation never holds its frames twice.
            frames.push(match surface {
                Some(surface) => Frame::Surface(surface),
                None => match source.thumbnail_at_index(i, Some(options)) {
                    Some(image) => Frame::new(image),
                    None => break,
                },
            });
            delays.push(if count > 1 {
                image_source::frame_delay(&source, i)
            } else {
                1
            });
        }
        let Some(first) = frames.first() else {
            return Err("cannot decode the image".into());
        };
        let natural = match (width, height) {
            (0, _) | (_, 0) => Natural::Pixels(first.width() as u32, first.height() as u32),
            (w, h) => Natural::Pixels(w, h),
        };
        let total: u32 = delays.iter().sum();
        let mut key_times = Vec::with_capacity(frames.len() + 1);
        let mut at = 0;
        for delay in &delays {
            key_times.push(at as f64 / total as f64);
            at += delay;
        }
        key_times.push(1.0);
        let plays = if frames.len() > 1 {
            animation_plays(&source)
        } else {
            1
        };
        Ok(Picture {
            frames: frames.into(),
            key_times: key_times.into(),
            duration: total as f64 / 100.0,
            plays,
            natural,
        })
    }
}

/// A pixel buffer ([`ImageSrc::rgba`](nsh_core::element::ImageSrc::rgba)),
/// taken as it is: no decode, at its own size; any thread.
fn from_rgba(data: &ImageData) -> Result<Picture, String> {
    use nsh_platform_apple::rgba;

    let (width, height, pixels) = data.rgba().ok_or("not an RGBA image")?;
    let natural = Natural::Pixels(width, height);
    if rgba::is_opaque(pixels) {
        let image = rgba::opaque_image(data).ok_or("cannot make a CGImage")?;
        return Ok(Picture::still(Frame::Image(image), natural));
    }
    if let Some(surface) = rgba_surface(width as usize, height as usize, pixels, true) {
        return Ok(Picture::still(Frame::Surface(surface), natural));
    }
    let image = rgba::premultiplied_image(width, height, pixels).ok_or("cannot make a CGImage")?;
    Ok(Picture::still(Frame::Image(image), natural))
}

/// Draws an SVG, its longest side `longest` pixels; any thread.
fn decode_svg(bytes: &[u8], longest: u32) -> Result<Picture, String> {
    let raster = nsh_core::svg::rasterize(bytes, longest.max(1)).map_err(|e| e.to_string())?;
    let natural = Natural::Vector(raster.size);
    if let Some(surface) = rgba_surface(
        raster.width as usize,
        raster.height as usize,
        &raster.pixels,
        false,
    ) {
        return Ok(Picture::still(Frame::Surface(surface), natural));
    }
    let image = rgba_image(&raster).ok_or("cannot make a CGImage")?;
    Ok(Picture::still(Frame::Image(image), natural))
}

/// The size `onLoad` and `Image.getSize` report: pixels, or an SVG's whole
/// points.
fn reported_size(natural: Natural) -> Size<DevicePixels> {
    match natural {
        Natural::Vector(points) => nsh_core::svg::reported_size(points),
        Natural::Pixels(w, h) => size(DevicePixels(w as i32), DevicePixels(h as i32)),
    }
}

/// The natural size of encoded `bytes` from their header, as displayed
/// (EXIF orientations 5–8 turn it a quarter); an SVG's, parsed.
fn info_size(bytes: &[u8]) -> Option<Natural> {
    if nsh_core::svg::sniff(bytes) {
        return Natural::of(bytes);
    }
    let data = CFData::from_bytes(bytes);
    // SAFETY: valid data; only the header is read.
    let source = unsafe { CGImageSource::with_data(&data, None) }?;
    match source_size(&source) {
        (0, _) | (_, 0) => None,
        (w, h) => Some(Natural::Pixels(w, h)),
    }
}

/// A CGImage of premultiplied sRGB RGBA pixels.
fn rgba_image(raster: &nsh_core::svg::Raster) -> Option<CFRetained<CGImage>> {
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

/// An image a canvas draws: its pixels, and how many of them make one unit
/// of the image's own size (what `drawImage`'s source rectangle and its
/// default size are in).
#[derive(Clone)]
pub(crate) struct CanvasBitmap {
    pub(crate) image: CFRetained<CGImage>,
    /// 1 for a bitmap decoded whole, whose units are its pixels; an SVG's
    /// pixels per point, as it was rasterized.
    pub(crate) scale: f64,
}

/// Loads the bitmap `uri` (`https://…`, `asset:/…`, a file path, `data:`)
/// for a canvas, at its natural size, and hands over its (first) frame;
/// `done` runs on the main thread (before this returns when it is in
/// memory: callers must not hold a borrow `done` takes). An SVG is
/// rasterized by the shared SVG renderer at `scale` pixels per point (the
/// canvas's), so that it stays sharp on the screen, and its frame handed
/// over as a bitmap.
pub(crate) fn load(
    surface: &Rc<Surface>,
    uri: &str,
    scale: f32,
    done: impl FnOnce(Result<CanvasBitmap, String>) + 'static,
) {
    let name = uri.to_owned();
    let done = move |r: Result<(Picture, DisplayLease), String>| {
        done(r.and_then(|(p, _)| bitmap(&name, p)))
    };
    let source = ImageSource {
        uri: uri.into(),
        size: None,
        scales: nsh_core::ImageScales::NONE,
        data: None,
    };
    // A canvas keeps the image itself: the load runs to its end.
    if let Some(load) = fetch(
        surface,
        &source,
        Want::natural(scale.max(1.0)),
        Frames::First,
        Look::default(),
        Priority::Normal,
        None,
        Box::new(done),
    ) {
        load.detach();
    }
}

/// A menu item's icon, as drawn for the screen.
pub(crate) struct MenuIcon {
    pub(crate) image: CFRetained<CGImage>,
    /// An SVG: a template, which AppKit paints in the menu's text color.
    pub(crate) template: bool,
}

/// Loads a menu item's icon off the main thread, at `scale` pixels per
/// point; `done` runs on the main thread, before this returns when the
/// icon is in memory. Dropping the load gives up.
pub(crate) fn load_menu_icon(
    surface: &Surface,
    source: &ImageSource,
    scale: f32,
    done: impl FnOnce(Result<MenuIcon, String>) + 'static,
) -> Option<Load> {
    let want = nsh_core::desktop::menu_icon::want(scale);
    load_icon(surface, source, want, done)
}

/// Loads a menu item's or the tray's icon as `want` says.
pub(crate) fn load_icon(
    surface: &Surface,
    source: &ImageSource,
    want: Want,
    done: impl FnOnce(Result<MenuIcon, String>) + 'static,
) -> Option<Load> {
    let done = move |result: Result<(Picture, DisplayLease), String>| {
        done(result.and_then(|(picture, _)| {
            let image = picture
                .cg_image()
                .ok_or_else(|| "cannot materialize icon CGImage".to_owned())?;
            Ok(MenuIcon {
                image,
                template: matches!(picture.natural, Natural::Vector(_)),
            })
        }));
    };
    fetch(
        surface,
        &source.at_pixel_ratio(want.scale),
        want,
        Frames::First,
        Look::default(),
        Priority::Visible,
        None,
        Box::new(done),
    )
}

/// Loads a notification's icon, at most `longest` pixels on its longer side,
/// off the main thread; `done` runs on the main thread with its (first)
/// frame, before this returns when it is in memory.
pub(crate) fn load_notification_icon(
    surface: &Surface,
    source: &ImageSource,
    longest: u32,
    done: impl FnOnce(Result<CFRetained<CGImage>, String>) + 'static,
) {
    let side = nsh_core::geometry::Points(longest as f32);
    let want = Want {
        size: size(side, side),
        scale: 1.0,
        mode: ResizeMode::Contain,
    };
    let done = move |icon: Result<MenuIcon, String>| done(icon.map(|i| i.image));
    // The notification waits for it, not a view: the load runs to its end.
    if let Some(load) = load_icon(surface, source, want, done) {
        load.detach();
    }
}

/// The first frame of `picture`, loaded from `uri`; an SVG is rasterized
/// by the shared SVG renderer, so its frame is a bitmap here too.
fn bitmap(_uri: &str, picture: Picture) -> Result<CanvasBitmap, String> {
    let image = picture
        .cg_image()
        .ok_or_else(|| "cannot materialize canvas CGImage".to_owned())?;
    // What it was decoded at over its own size.
    let own = match picture.natural {
        Natural::Vector(points) => f64::from(points.width.0),
        Natural::Pixels(width, _) => f64::from(width),
    };
    let scale = if own > 0.0 {
        CGImage::width(Some(&image)) as f64 / own
    } else {
        1.0
    };
    Ok(CanvasBitmap { image, scale })
}

/// `Command::ImageInfo` (`Image.getSize`, `Image.prefetch`): reads the
/// image's bytes (into the loader's memory and disk caches) and reports its
/// size in pixels (an SVG's: its intrinsic size in points), from its
/// header when it says, else by decoding it.
pub(crate) fn command(surface: &Rc<Surface>, _id: NodeId, command: &Command) {
    let Command::ImageInfo { id, uri } = command else {
        return;
    };
    let request = *id;
    let weak = Rc::downgrade(surface);
    let report = move |result: Result<Natural, String>| {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let mut fields = vec![("id", PayloadValue::Number(request as f64))];
        match result {
            Ok(natural) => {
                let size = reported_size(natural);
                fields.push(("width", PayloadValue::Number(size.width.0 as f64)));
                fields.push(("height", PayloadValue::Number(size.height.0 as f64)));
            }
            Err(message) => fields.push(("error", PayloadValue::Str(message))),
        }
        surface.event(
            nsh_core::ROOT_ID,
            EventKind::ImageInfo,
            EventPayload::Map(fields),
        );
    };
    let context = context(surface, uri);
    let Some(location) = context.resolve(uri) else {
        report(Err(format!("unsupported image source `{uri}`")));
        return;
    };
    let (_, report) = on_main(report);
    let decode = Request {
        location: location.clone(),
        context: context.clone(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::First,
        priority: Priority::Prefetch,
        progress: None,
    };
    // The header first; a decode only for what it cannot tell.
    loader()
        .read(
            location,
            &context,
            Priority::Prefetch,
            None,
            Box::new(move |bytes| match bytes.map(|b| info_size(&b)) {
                Ok(Some(natural)) => report(Ok(natural)),
                Ok(None) => images()
                    .load(decode, Box::new(move |r| report(r.map(|(d, _)| d.natural))))
                    .detach(),
                Err(e) => report(Err(e)),
            }),
        )
        .detach();
}

/// What an image view shows.
#[derive(Default)]
pub(crate) struct ImageState {
    source: Option<ImageSource>,
    options: ImageOptions,
    /// Bumped on every source change: older loads are stale.
    generation: u64,
    /// Bumped when the placeholder itself goes stale (a new source or
    /// placeholder), unlike `generation`, which a filter change bumps too:
    /// the placeholder is decoded without the filters (`Look::default()`)
    /// and at the size it started at (a resize never reloads it), so only
    /// a new source or placeholder may reject its result.
    placeholder_epoch: u64,
    /// The source's picture (not the placeholder) shown, and the lease that
    /// keeps it.
    image: Option<Picture>,
    lease: DisplayLease,
    /// The source's load running (a first one, or a larger size).
    load: Option<Load>,
    /// Background stat check refreshing a cached unbundled file.
    refresh: Option<Ticket>,
    /// The longest side the last larger size was asked for with (0 after it
    /// failed): the decoder may give less, and is not asked for it again.
    asked: u32,
    /// The placeholder's lease and load, until the image shows.
    placeholder_lease: DisplayLease,
    placeholder_load: Option<Load>,
    /// Waiting for a size to decode at.
    pending: bool,
    /// The surface holds a [`SizeWait`] for this view: at most one.
    waits: bool,
    /// The surface's key ([`Surface::with_key`]).
    surface: u64,
}

/// Sets up an image view.
pub(crate) fn create(view: &NshView) {
    view.state_mut().image = Some(Box::default());
}

/// An image view's source changed.
pub(crate) fn set(
    surface: &Rc<Surface>,
    view: &NshView,
    source: Option<&ImageSource>,
    mode: ResizeMode,
    options: &ImageOptions,
) {
    let restart = {
        let mut guard = view.state_mut();
        let s = &mut *guard;
        s.decor_mut()
            .set_fit(mode, options.position, options.rendering);
        let image = s.image.get_or_insert_with(Box::default);
        image.surface = surface.key();
        let same_source = image.source.as_ref().map(|i| &i.uri) == source.map(|i| &i.uri);
        let same_look = image.options.placeholder == options.placeholder
            && image.options.blur_radius == options.blur_radius;
        image.options = options.clone();
        if same_source && same_look {
            false
        } else {
            image.generation += 1;
            image.placeholder_epoch += 1;
            image.image = None;
            image.lease = DisplayLease::none();
            image.load = None;
            image.refresh = None;
            image.asked = 0;
            image.placeholder_lease = DisplayLease::none();
            image.placeholder_load = None;
            image.source = source.cloned();
            image.pending = image.source.is_some() || image.options.placeholder.is_some();
            s.decor_mut().set_image(None, 0.0);
            true
        }
    };
    view.changed();
    // A new resize mode may show it larger.
    resume(view);
    if restart {
        wait_for_frame(surface, view);
    }
}

/// The view's filters changed: it decodes again (showing what it shows
/// meanwhile).
pub(crate) fn filters_changed(view: &NshView) {
    {
        let mut guard = view.state_mut();
        let s = &mut *guard;
        let Some(image) = s.image.as_mut() else {
            return;
        };
        if image.source.is_none() {
            return;
        }
        image.generation += 1;
        image.load = None;
        image.refresh = None;
        image.asked = 0;
        image.pending = true;
    }
    resume(view);
}

/// Starts the view's pending loads once it has a size, or loads a larger
/// size when it grew past the one shown (called whenever its decoration
/// is applied, and when its window's density changes).
pub(crate) fn resume(view: &NshView) {
    let (key, pending, sized) = {
        let s = view.state();
        let Some(i) = &s.image else { return };
        let sized = s.frame.size.width.0 > 0.0 && s.frame.size.height.0 > 0.0;
        (i.surface, i.pending, sized)
    };
    let Some(surface) = Surface::with_key(key) else {
        return;
    };
    match pending {
        true if sized => start(&surface, view),
        true => {}
        false => resized(&surface, view),
    }
}

/// Loads at the natural size if the view still has no size by the next
/// display frame.
fn wait_for_frame(surface: &Rc<Surface>, view: &NshView) {
    {
        let mut state = view.state_mut();
        let Some(image) = state.image.as_mut() else {
            return;
        };
        // One wait a view: a source or filters that change while it waits
        // are what the frame then loads ([`start`] reads them then).
        if !image.pending || image.waits {
            return;
        }
        image.waits = true;
    }
    let view = Weak::from_retained(&Retained::from(&**view as &ViewObj));
    surface.add_size_wait(SizeWait(view));
}

/// The view was deleted: it no longer waits for a size.
pub(crate) fn deleted(view: &NshView) {
    if let Some(image) = view.state_mut().image.as_mut() {
        image.pending = false;
    }
}

/// An image view waiting for the next display frame to load at its
/// natural size ([`wait_for_frame`]). It counts as a frame callback only
/// while the view still waits ([`SizeWait::waiting`]): the wait of a view
/// whose load started when the batch that made it gave it its size, or
/// that was deleted or is gone, ends at once, not at the next display
/// frame, which does not come while none of the surface's windows shows.
/// A view that still waits loads what it shows by then: a source or
/// filters changed meanwhile.
pub(crate) struct SizeWait(Weak<ViewObj>);

impl SizeWait {
    fn view(&self) -> Option<NshView> {
        self.0.load().and_then(|v| NshView::from_ns(&v))
    }

    /// Whether the view still waits for a size. A view whose state is
    /// being changed right now (what asks may run under that change)
    /// still counts: the next ask or the frame settles it. A wait that
    /// ended lets go of its view, which may wait again later.
    pub(crate) fn waiting(&self) -> bool {
        let Some(view) = self.view() else {
            return false;
        };
        match view
            .try_state()
            .map(|s| s.image.as_ref().map(|i| i.pending))
        {
            None | Some(Some(true)) => return true,
            Some(None) => return false,
            Some(Some(false)) => {}
        }
        let Some(mut state) = view.try_state_mut() else {
            return true;
        };
        if let Some(image) = state.image.as_mut() {
            image.waits = false;
        }
        false
    }

    /// The display frame came: the view loads at its natural size if it
    /// still waits.
    pub(crate) fn due(self, surface: &Rc<Surface>) {
        let Some(view) = self.view() else {
            return;
        };
        // The state is let go before the load starts, which changes it.
        let pending = view.state_mut().image.as_mut().is_some_and(|image| {
            image.waits = false;
            image.pending
        });
        if pending {
            start(surface, &view);
        }
    }
}

/// Whether the view still waits to start its load, and whether a load of
/// what it shows now started (it runs, or its picture shows).
#[cfg(test)]
pub(crate) fn load_state(view: &NshView) -> (bool, bool) {
    let state = view.state();
    let image = state.image.as_ref().expect("an image view");
    (image.pending, image.load.is_some() || image.image.is_some())
}

/// The size `view` shows its image at, and the look its filters give it.
fn want(view: &NshView) -> (Want, Look) {
    let scale = crate::view::backing_scale_of(view.ns());
    let s = view.state();
    let filters = s
        .style()
        .effects
        .as_ref()
        .map(|e| &e.filters[..])
        .unwrap_or(&[]);
    let blur = nsh_core::blur_radius(filters).0;
    let own = s.image.as_ref().map_or(0.0, |i| i.options.blur_radius.0);
    let want = Want {
        size: s.frame.size,
        scale: scale as f32,
        mode: s
            .decor()
            .map_or(ResizeMode::default(), crate::decor::Decor::resize_mode),
    };
    let look = Look {
        blur: ((own + blur) as CGFloat * scale).max(0.0),
        matrix: nsh_core::compose_color_matrices(filters),
    };
    (want, look)
}

/// Requests the view's image (and placeholder) at its current size.
fn start(surface: &Rc<Surface>, view: &NshView) {
    let (want, look) = want(view);
    let (generation, epoch, source, placeholder, events, id) = {
        let mut guard = view.state_mut();
        let s = &mut *guard;
        let (events, id) = (s.events, s.id);
        let Some(image) = s.image.as_mut() else {
            return;
        };
        image.pending = false;
        let placeholder = image
            .options
            .placeholder
            .clone()
            .filter(|_| image.image.is_none() && image.placeholder_load.is_none());
        (
            image.generation,
            image.placeholder_epoch,
            image.source.clone(),
            placeholder,
            events,
            id,
        )
    };
    let weak = Weak::from_retained(&Retained::from(&**view as &ViewObj));
    if let Some(source) = source {
        let progress = events.contains(EventKind::Progress).then(|| {
            let surface = Rc::downgrade(surface);
            let weak = weak.clone();
            Box::new(move |loaded: u64, total: u64| {
                let current = weak
                    .load()
                    .and_then(|v| NshView::from_ns(&v))
                    .is_some_and(|v| {
                        v.state()
                            .image
                            .as_ref()
                            .is_some_and(|i| i.generation == generation)
                    });
                if let (true, Some(surface)) = (current, surface.upgrade()) {
                    surface.event(
                        id,
                        EventKind::Progress,
                        EventPayload::Map(vec![
                            ("loaded", PayloadValue::Number(loaded as f64)),
                            ("total", PayloadValue::Number(total as f64)),
                        ]),
                    );
                }
            }) as Progress
        });
        // Fades only what had to wait.
        let waited = Rc::new(Cell::new(false));
        let done = {
            let surface = Rc::downgrade(surface);
            let weak = weak.clone();
            let waited = waited.clone();
            move |result: Result<(Picture, DisplayLease), String>| {
                let view = weak.load().and_then(|v| NshView::from_ns(&v));
                if let (Some(view), Some(surface)) = (view, surface.upgrade()) {
                    loaded(&surface, &view, generation, result, waited.get());
                }
            }
        };
        let (load, check) = fetch_inner(
            surface,
            &source,
            want,
            Frames::All,
            look,
            Priority::Visible,
            progress,
            Box::new(done),
        );
        waited.set(true);
        if let Some(load) = load {
            if let Some(i) = view.state_mut().image.as_mut()
                && i.generation == generation
            {
                i.load = Some(load);
            }
            if events.contains(EventKind::LoadStart) {
                surface.event(id, EventKind::LoadStart, EventPayload::None);
            }
        } else if let Some((request, current_source)) = check {
            start_refresh(surface, view, id, generation, look, request, current_source);
        }
    }
    // The placeholder, until the image shows.
    let shown = view
        .state()
        .image
        .as_ref()
        .is_some_and(|i| i.image.is_some());
    let Some(placeholder) = placeholder.filter(|_| !shown) else {
        return;
    };
    let done = move |result: Result<(Picture, DisplayLease), String>| {
        let Some(view) = weak.load().and_then(|v| NshView::from_ns(&v)) else {
            return;
        };
        match result {
            Ok((picture, lease)) => {
                {
                    let mut guard = view.state_mut();
                    let s = &mut *guard;
                    let Some(image) = s
                        .image
                        .as_mut()
                        .filter(|i| i.placeholder_epoch == epoch && i.image.is_none())
                    else {
                        return;
                    };
                    image.placeholder_lease = lease;
                    image.placeholder_load = None;
                    let natural = natural(picture.natural, image.options.placeholder.as_ref());
                    s.decor_mut().set_image(Some((&picture, natural)), 0.0);
                }
                view.changed();
            }
            Err(message) => log::warn!("image placeholder failed: {message}"),
        }
    };
    let load = fetch(
        surface,
        &placeholder,
        want,
        Frames::All,
        Look::default(),
        Priority::Visible,
        None,
        Box::new(done),
    );
    if let Some(load) = load
        && let Some(i) = view.state_mut().image.as_mut()
        && i.placeholder_epoch == epoch
    {
        i.placeholder_load = Some(load);
    }
}

/// Whether a zoom decodes `source` again: its bytes are in memory, in the
/// app or on the device. One from the network keeps its pixels, a zoom being
/// no reason to download it again.
fn zooms_in(source: &ImageSource) -> bool {
    let scheme = source.uri.get(..4);
    source.data.is_some() || !scheme.is_some_and(|s| s.eq_ignore_ascii_case("http"))
}

/// A zoom of a scroll view, or a pan of a zoomable one, came to rest: the
/// images in sight in `view`'s subtree now shown larger than they were
/// decoded load the larger size.
pub(crate) fn sharpen_in(view: &NshView) {
    for child in view.child_views() {
        if child.state().image.is_some() && child.shown() {
            resume(&child);
        }
        sharpen_in(&child);
    }
}

/// How many bytes a zoom may decode an image to, as on iOS.
const ZOOMED_BYTES: f64 = (64 << 20) as f64;

/// `want`, whose scale includes the zooms of the scroll views around `image`,
/// at the scale the image decodes again for: one that keeps its pixels within
/// [`ZOOMED_BYTES`], and no less than its scale `unzoomed`. One from the
/// network, and an animated one, which would start over, stay at that.
fn zoomed_want(image: &ImageState, want: Want, unzoomed: f32, density: f32) -> Want {
    let at = |scale: f32| Want { scale, ..want };
    let (Some(picture), Some(source)) = (&image.image, &image.source) else {
        return at(unzoomed);
    };
    if !zooms_in(source) || picture.frame_count() > 1 {
        return at(unzoomed);
    }
    let (w, h) = match picture.natural {
        Natural::Pixels(w, h) => (w as f32, h as f32),
        Natural::Vector(size) => (size.width.0, size.height.0),
    };
    let ratio = f64::from(w.min(h) / w.max(h).max(f32::MIN_POSITIVE));
    let pixel = match &picture.frames[0] {
        Frame::Surface(_) => 4.0,
        // Up to 16 bits a channel, and Core Animation's copy.
        Frame::Image(_) => 16.0,
    };
    let bytes = |want: Want| {
        let longest = want.longest(picture.natural, density, source.size);
        f64::from(longest).powi(2) * ratio * pixel
    };
    let mut scale = want.scale.min(f32::MAX);
    while scale > unzoomed && bytes(at(scale)) > ZOOMED_BYTES {
        // The next smaller size images are decoded at.
        scale /= std::f32::consts::SQRT_2;
    }
    at(scale.max(unzoomed))
}

/// The larger decode `image` needs at `want`, if it needs one, and its
/// longest side.
fn resize_upgrade(
    image: &ImageState,
    want: Want,
    density: impl FnOnce(&ImageSource) -> f32,
) -> Option<(u64, ImageSource, u32)> {
    let (Some(picture), Some(source)) = (&image.image, &image.source) else {
        return None;
    };
    if image.load.is_some() || image.pending {
        return None;
    }
    // An empty box asks for natural size in `Want` so a first load cannot
    // starve, but for an image already decoded it means the view is hidden.
    if want.size.width.0 <= 0.0 && want.size.height.0 <= 0.0 {
        return None;
    }
    let longest = want.longest(picture.natural, density(source), source.size);
    (longest > picture.pixel_longest().max(image.asked))
        .then(|| (image.generation, source.clone(), longest))
}

/// `view`'s frame changed, or the scroll views around it zoomed: an image
/// now shown larger than it was decoded loads the larger size, showing the
/// smaller one meanwhile.
fn resized(surface: &Surface, view: &NshView) {
    let (mut want, mut look) = want(view);
    // AppKit's scale includes it.
    let zoom = crate::scroll::zoom_around(view);
    let unzoomed = (crate::view::backing_scale_of(view.ns()) / zoom) as f32;
    let (id, generation, source) = {
        let mut guard = view.state_mut();
        let id = guard.id;
        let Some(image) = guard.image.as_mut() else {
            return;
        };
        let density = |source: &ImageSource| {
            context(surface, &source.uri)
                .locate(source)
                .map_or(1.0, |l| l.density())
        };
        if zoom > 1.0 {
            let density = image.source.as_ref().map_or(1.0, density);
            let zoomed = zoomed_want(image, want, unzoomed, density);
            look.blur *= CGFloat::from(zoomed.scale / want.scale);
            want = zoomed;
        }
        let Some((generation, source, longest)) = resize_upgrade(image, want, density) else {
            return;
        };
        image.asked = longest;
        image.refresh = None;
        (id, generation, source)
    };
    let weak = Weak::from_retained(&Retained::from(&**view as &ViewObj));
    let done = move |result: Result<(Picture, DisplayLease), String>| {
        let Some(view) = weak.load().and_then(|v| NshView::from_ns(&v)) else {
            return;
        };
        {
            let mut guard = view.state_mut();
            let s = &mut *guard;
            let Some(image) = s.image.as_mut().filter(|i| i.generation == generation) else {
                return;
            };
            image.load = None;
            let Ok((picture, lease)) = result else {
                // A smaller size, or a later try, may work.
                image.asked = 0;
                return;
            };
            // The same image, larger: no new load events.
            let natural = natural(picture.natural, image.source.as_ref());
            image.image = Some(picture.clone());
            image.lease = lease;
            quiet(|| s.decor_mut().set_image(Some((&picture, natural)), 0.0));
        }
        view.changed();
        // It may show larger still by now.
        if view.shown() {
            resume(&view);
        }
    };
    let (load, check) = fetch_inner(
        surface,
        &source,
        want,
        Frames::All,
        look,
        Priority::Visible,
        None,
        Box::new(done),
    );
    if let Some(load) = load {
        if let Some(i) = view.state_mut().image.as_mut()
            && i.generation == generation
        {
            i.load = Some(load);
        }
    } else if let Some((request, current_source)) = check {
        start_refresh(surface, view, id, generation, look, request, current_source);
    }
}

fn start_refresh(
    surface: &Surface,
    view: &NshView,
    id: NodeId,
    generation: u64,
    look: Look,
    request: Request,
    current_source: String,
) {
    if !view
        .state()
        .image
        .as_ref()
        .is_some_and(|i| i.generation == generation)
    {
        return;
    }
    let refresh_surface = surface.key();
    let refresh = images().revalidate(
        &request,
        &current_source,
        Some(Box::new(move |result| {
            let Ok((decoded, key, lease)) = result else {
                return;
            };
            let apply = move |result: (Picture, DisplayLease)| {
                on_main_queue(move || {
                    let Some(surface) = Surface::with_key(refresh_surface) else {
                        return;
                    };
                    let view = surface.mounter.borrow().views.get(&id).cloned();
                    if let Some(view) = view {
                        refreshed(&view, generation, result);
                    }
                });
            };
            if look.plain() {
                return apply((decoded.value, DisplayLease::from_lease(lease)));
            }
            let vkey = look.variant(key);
            if let Some((picture, vlease)) = variants().get(&VariantKey::Static(vkey.clone())) {
                return apply((picture, DisplayLease::from_lease(vlease)));
            }
            in_background(move || {
                let picture = look.apply(&decoded.value);
                drop(lease);
                let cost = picture.cost();
                let vlease = DisplayLease::from_lease(variants().insert(
                    VariantKey::Static(vkey),
                    picture.clone(),
                    cost,
                ));
                apply((picture, vlease));
            });
        })),
    );
    if let Some(i) = view.state_mut().image.as_mut()
        && i.generation == generation
    {
        i.refresh = refresh;
    }
}

/// Swaps a background-revalidated unbundled file into `view` without
/// replaying fade-in or emitting duplicate load events.
fn refreshed(view: &NshView, generation: u64, (picture, lease): (Picture, DisplayLease)) {
    {
        let mut guard = view.state_mut();
        let s = &mut *guard;
        let Some(image) = s.image.as_mut().filter(|i| i.generation == generation) else {
            return;
        };
        image.refresh = None;
        image.image = Some(picture.clone());
        image.lease = lease;
        let natural = natural(picture.natural, image.source.as_ref());
        quiet(|| s.decor_mut().set_image(Some((&picture, natural)), 0.0));
    }
    view.changed();
}

/// The source of `view` loaded (or failed); `waited`: it was not cached,
/// so it fades in (when the app asked for a fade).
fn loaded(
    surface: &Surface,
    view: &NshView,
    generation: u64,
    result: Result<(Picture, DisplayLease), String>,
    waited: bool,
) {
    let (events, id) = {
        let mut guard = view.state_mut();
        let s = &mut *guard;
        let (events, id) = (s.events, s.id);
        let Some(image) = s.image.as_mut().filter(|i| i.generation == generation) else {
            return;
        };
        image.load = None;
        match &result {
            Ok((picture, lease)) => {
                image.image = Some(picture.clone());
                image.lease = lease.clone();
                // The image shows: the placeholder is no longer needed.
                image.placeholder_lease = DisplayLease::none();
                image.placeholder_load = None;
                let natural = natural(picture.natural, image.source.as_ref());
                let fade = match image.options.fade_ms {
                    Some(ms) if waited && ms > 0.0 => ms as f64 / 1000.0,
                    _ => 0.0,
                };
                quiet(|| s.decor_mut().set_image(Some((picture, natural)), fade));
            }
            // The placeholder (if any) stays.
            Err(message) => {
                let uri = image.source.as_ref().map_or("", |s| &*s.uri);
                log::warn!("image `{uri}` failed: {message}");
            }
        }
        (events, id)
    };
    view.changed();
    match &result {
        Ok((picture, _)) if events.contains(EventKind::Load) => surface.event(
            id,
            EventKind::Load,
            EventPayload::Image(reported_size(picture.natural)),
        ),
        Err(message) if events.contains(EventKind::Error) => surface.event(
            id,
            EventKind::Error,
            EventPayload::Error {
                message: message.clone(),
            },
        ),
        _ => {}
    }
    if events.contains(EventKind::LoadEnd) {
        surface.event(id, EventKind::LoadEnd, EventPayload::None);
    }
    // It may have been laid out larger while it loaded.
    if result.is_ok() {
        resized(surface, view);
    }
}

/// The images a picture of `windows` would miss, by URI: those [`missing`]
/// from the image views and canvases shown in them. Views out of sight
/// (hidden, a screen under the top one, clipped away) are left out. A
/// test's screenshot waits for none to be left ([`crate::agent`]).
#[cfg(feature = "dev")]
pub(crate) fn loading(
    surface: &Surface,
    windows: &[Retained<objc2_app_kit::NSWindow>],
) -> Vec<String> {
    let views: Vec<NshView> = surface.mounter.borrow().views.values().cloned().collect();
    let mut uris = Vec::new();
    for view in views {
        let missing = missing(&view);
        if missing.is_empty() {
            continue;
        }
        // A leaf is in no view hierarchy: its window is its host's.
        let mut host = view.clone();
        while host.is_leaf_layer() {
            let Some(parent) = host.parent_view() else {
                break;
            };
            host = parent;
        }
        let Some(window) = host.ns().window() else {
            continue;
        };
        if windows
            .iter()
            .any(|w| std::ptr::eq::<objc2_app_kit::NSWindow>(&**w, &*window))
            && view.shown()
        {
            uris.extend(missing);
        }
    }
    uris
}

/// What `view` does not show yet of what it will, by URI: its source while
/// it waits for a size to decode at, loads (a first load or a larger size)
/// or fades in, and the bitmaps its canvas still loads. A failed image is
/// not missing: the view shows what it shows on error.
#[cfg(any(feature = "dev", test))]
fn missing(view: &NshView) -> Vec<String> {
    let s = view.state();
    let image = s.image.as_ref().and_then(|image| {
        let source = image.source.as_ref()?;
        let fading = || s.decor().is_some_and(crate::decor::Decor::fading);
        (image.pending || image.load.is_some() || fading()).then(|| source.uri.to_string())
    });
    let canvas = s
        .canvas
        .as_deref()
        .into_iter()
        .flat_map(crate::canvas::loading);
    image.into_iter().chain(canvas).collect()
}

/// The natural size in points of a picture of `own` size loaded from
/// `source`: the size the source declares, an SVG's intrinsic size, or its
/// pixels over the file name's density.
fn natural(own: Natural, source: Option<&ImageSource>) -> (f32, f32) {
    if let Some(size) = source
        .and_then(|s| s.size)
        .map(|s| (s.width.0, s.height.0))
        .filter(|(w, h)| *w > 0.0 && *h > 0.0)
    {
        return size;
    }
    let d = source.map_or(1.0, |s| nsh_core::image::loader::density(&s.uri));
    let points = own.points(d);
    (points.width.0, points.height.0)
}

#[cfg(test)]
mod tests {
    use nsh_core::geometry::Points;

    use super::*;

    const SVG_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8" fill="#000"/></svg>"##;
    const SVG_LOGO: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="24"><rect width="24" height="24" fill="#f00"/><rect x="24" width="24" height="24" fill="#00f"/></svg>"##;

    #[test]
    fn missing_lists_what_an_image_view_still_loads() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};
        use nsh_engine::Environment;

        // SAFETY: a detached hierarchy with no windows, on this thread.
        let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
        let surface = Surface::detached_for_tests(mtm, Environment::default());
        {
            let mut mounter = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::Image,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ] {
                mounter.apply(&surface, &item);
            }
        }
        let view = surface.mounter.borrow().views.get(&2).cloned().unwrap();
        let uri = "https://example.com/a.png";
        let source = ImageSource {
            uri: uri.into(),
            ..Default::default()
        };
        set(
            &surface,
            &view,
            Some(&source),
            ResizeMode::Contain,
            &ImageOptions::default(),
        );
        // Waiting for a size to decode at.
        assert!(view.state().image.as_ref().unwrap().pending);
        assert_eq!(missing(&view), [uri]);

        // Loading, as `start` leaves it.
        {
            let mut s = view.state_mut();
            let image = s.image.as_mut().unwrap();
            image.pending = false;
            image.load = Some(Load {
                ticket: None,
                ids: (0, 0),
            });
        }
        assert_eq!(missing(&view), [uri]);

        // Fading in, until Core Animation is done with the fade.
        let generation = view.state().image.as_ref().unwrap().generation;
        let picture = decoded(SVG_LOGO, 0).unwrap();
        let lease = DisplayLease::none();
        view.state_mut().image.as_mut().unwrap().options.fade_ms = Some(300.0);
        loaded(&surface, &view, generation, Ok((picture, lease)), true);
        assert!(view.state().image.as_ref().unwrap().load.is_none());
        assert_eq!(missing(&view), [uri]);

        // A failed image is not waited for: the view shows its error.
        let view = {
            let mut mounter = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::Image,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
            ] {
                mounter.apply(&surface, &item);
            }
            mounter.views.get(&3).cloned().unwrap()
        };
        set(
            &surface,
            &view,
            Some(&ImageSource {
                uri: "asset:/missing.png".into(),
                ..Default::default()
            }),
            ResizeMode::Contain,
            &ImageOptions::default(),
        );
        assert_eq!(missing(&view), ["asset:/missing.png"]);
        let generation = {
            let mut s = view.state_mut();
            let image = s.image.as_mut().unwrap();
            image.pending = false;
            image.generation
        };
        loaded(&surface, &view, generation, Err("not found".into()), false);
        assert!(missing(&view).is_empty());
    }

    /// `bytes` decoded with its longest side `longest` pixels (0: its own).
    fn decoded(bytes: &[u8], longest: u32) -> Result<Picture, String> {
        let target = Target {
            natural: Natural::of(bytes),
            longest,
            frames: Frames::All,
        };
        decode(bytes, &target)
    }

    /// The pixels of `image` as premultiplied sRGB RGBA, row by row.
    fn rgba(image: &CGImage) -> (usize, usize, Vec<u8>) {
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
        (w, h, pixels)
    }

    fn at((w, _, pixels): &(usize, usize, Vec<u8>), x: usize, y: usize) -> [u8; 4] {
        let i = (y * w + x) * 4;
        pixels[i..i + 4].try_into().unwrap()
    }

    // Obtain ImageData through the same Rust component/mount path as apps.
    fn pixel_source(width: u32, height: u32, pixels: Arc<[u8]>) -> ImageData {
        use nsh_core::{
            Core, MountItem,
            element::{ImageSrc, Root},
            prelude::*,
        };

        thread_local! {
            static SOURCE: RefCell<Option<ImageSrc>> = const { RefCell::new(None) };
        }
        #[component]
        fn TestImage() -> impl IntoElement {
            image(SOURCE.with_borrow_mut(|source| source.take().unwrap()))
        }
        SOURCE.with_borrow_mut(|source| *source = Some(ImageSrc::rgba(width, height, pixels)));
        let mut core = Core::new(
            crate::text::CoreTextEngine::default(),
            Size::new(Points(100.0), Points(100.0)),
        );
        core.mount_root(&Root::of::<TestImage>());
        core.commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::Image {
                    source: Some(source),
                    ..
                } => source.data,
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn opaque_rgba_keeps_source_alive_and_renders_without_premultiplication() {
        use objc2_core_graphics::CGImageAlphaInfo;

        let pixels: Arc<[u8]> = Arc::from([255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]);
        let weak = Arc::downgrade(&pixels);
        let data = pixel_source(3, 1, pixels);
        let picture = from_rgba(&data).unwrap();
        assert!(!picture.is_surface());
        drop(data);
        assert!(weak.upgrade().is_some());
        let image = picture.cg_image().unwrap();
        assert_eq!(
            CGImage::alpha_info(Some(&image)),
            CGImageAlphaInfo::NoneSkipLast
        );
        assert_eq!(
            rgba(&image).2,
            [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]
        );
        drop(picture);
        assert!(weak.upgrade().is_some());
        drop(image);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn rgba_with_transparency_still_premultiplies_every_channel() {
        use objc2_core_graphics::CGImageAlphaInfo;

        // The last pixel alone rules out the opaque path.
        let data = pixel_source(2, 1, Arc::from([255, 0, 0, 255, 200, 100, 50, 128]));
        let picture = from_rgba(&data).unwrap();
        assert!(picture.is_surface());
        let image = picture.cg_image().unwrap();
        assert_eq!(
            CGImage::alpha_info(Some(&image)),
            CGImageAlphaInfo::PremultipliedFirst
        );
        assert_eq!(rgba(&image).2, [255, 0, 0, 255, 100, 50, 25, 128]);
        assert_eq!(data.rgba().unwrap().2, [255, 0, 0, 255, 200, 100, 50, 128]);
        let data = pixel_source(1, 1, Arc::from([255, 128, 64, 0]));
        let picture = from_rgba(&data).unwrap();
        assert!(picture.is_surface());
        assert_eq!(rgba(&picture.cg_image().unwrap()).2, [0, 0, 0, 0]);
    }

    /// Run in separate processes for independent peak RSS measurements:
    /// NSH_RGBA_BASELINE=1 cargo test --release -p nsh-platform-macos bench_rgba_page -- --ignored --nocapture
    /// cargo test --release -p nsh-platform-macos bench_rgba_page -- --ignored --nocapture
    #[test]
    #[ignore = "2560x3313 pixel-buffer timing and memory benchmark"]
    fn bench_rgba_page() {
        let (width, height) = (2560, 3313);
        let data = pixel_source(
            width,
            height,
            vec![255u8; width as usize * height as usize * 4].into(),
        );
        let baseline = std::env::var_os("NSH_RGBA_BASELINE").is_some();
        let usage = || {
            // SAFETY: getrusage initializes the writable structure.
            let mut value: libc::rusage = unsafe { std::mem::zeroed() };
            // SAFETY: value is valid writable storage for this process's usage.
            assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut value) }, 0);
            value
        };
        let cpu = |value: &libc::rusage| {
            value.ru_utime.tv_sec as f64
                + value.ru_utime.tv_usec as f64 / 1e6
                + value.ru_stime.tv_sec as f64
                + value.ru_stime.tv_usec as f64 / 1e6
        };
        let before = usage();
        let mut times = Vec::new();
        for _ in 0..30 {
            let start = Instant::now();
            let image = if baseline {
                nsh_platform_apple::rgba::premultiplied_image(
                    width,
                    height,
                    std::hint::black_box(data.rgba().unwrap().2),
                )
                .unwrap()
            } else {
                from_rgba(std::hint::black_box(&data))
                    .unwrap()
                    .cg_image()
                    .unwrap()
            };
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(&image);
        }
        times.sort_by(f64::total_cmp);
        let after = usage();
        println!(
            "baseline={baseline} median_ms={:.3} peak_rss_mib={:.2} cpu_ms_per_page={:.3}",
            times[15],
            after.ru_maxrss as f64 / 1048576.0,
            (cpu(&after) - cpu(&before)) * 1000.0 / 30.0
        );
    }

    #[test]
    fn backing_storage_counts_stride_pages_and_display_copies() {
        assert_eq!(surface_cost(4, 1, 16384), 16384);
        assert_eq!(surface_cost(448, 100, 16384), 49152);
        assert_eq!(backing_cost(4, 1, 16384), 32768);
        assert_eq!(backing_cost(448, 100, 16384), 98304);
        assert_eq!(backing_cost(256, 64, 16384), 32768);
        assert_eq!(backing_cost(256, 65, 16384), 65536);
        assert_eq!(backing_cost(448, 100, 4096), 90112);
        assert_eq!(backing_cost(usize::MAX, 2, 16384), usize::MAX);
        let picture = decoded(&png_pixel(), 0).unwrap();
        assert!(picture.is_surface());
        assert_eq!(picture.cost(), page_size());
        let cg = picture.cg_image().unwrap();
        let cg_picture = Picture::still(Frame::Image(cg.clone()), picture.natural);
        assert!(!cg_picture.is_surface());
        assert!(cg_picture.cost() >= page_size() * 2);
        let animated = Picture {
            frames: vec![Frame::Image(cg); 3].into(),
            key_times: Arc::new([0.0, 0.33, 0.66, 1.0]),
            duration: 0.3,
            ..picture.clone()
        };
        assert_eq!(animated.cost(), cg_picture.cost() * 3);
    }

    #[test]
    fn svg_decodes_at_the_size_shown() {
        let icon = decoded(SVG_ICON, 54).unwrap();
        assert_eq!(
            icon.natural,
            Natural::Vector(Size::new(Points(24.0), Points(24.0)))
        );
        assert!(icon.is_surface());
        assert_eq!(icon.frame_count(), 1);
        assert_eq!(icon.pixel_width(), 54);
        // `cover` in a square box: its shorter side as long as the box.
        let cover = Want {
            size: Size::new(Points(144.0), Points(144.0)),
            scale: 1.0,
            mode: ResizeMode::Cover,
        };
        let longest = cover.longest(Natural::of(SVG_LOGO).unwrap(), 1.0, None);
        let logo = decoded(SVG_LOGO, longest).unwrap();
        assert!(logo.is_surface());
        let logo_img = logo.cg_image().unwrap();
        assert!(
            CGImage::height(Some(&logo_img)) >= 144,
            "sharp when `cover` crops it"
        );
        let logo = decoded(SVG_LOGO, 288).unwrap();
        assert!(logo.is_surface());
        let first = logo.cg_image().unwrap();
        assert_eq!(
            (CGImage::width(Some(&first)), CGImage::height(Some(&first))),
            (288, 144)
        );
        // Colours survive the trip through IOSurface and CGImage materialization.
        let pixels = rgba(&first);
        assert_eq!(at(&pixels, 10, 36), [255, 0, 0, 255]);
        assert_eq!(at(&pixels, 270, 72), [0, 0, 255, 255]);
        assert!(decoded(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect", 24).is_err());
    }

    #[test]
    fn svg_info_reports_points() {
        let reported = |bytes: &[u8]| {
            info_size(bytes)
                .map(reported_size)
                .map(|s| (s.width.0, s.height.0))
        };
        assert_eq!(reported(SVG_ICON), Some((24, 24)));
        assert_eq!(reported(SVG_LOGO), Some((48, 24)));
        assert_eq!(reported(b"<svg><rect"), None);
        // A file name's density does not apply to an SVG.
        let source = ImageSource {
            uri: "asset:/logo@2x.svg".into(),
            size: None,
            scales: nsh_core::ImageScales::NONE,
            data: None,
        };
        let logo = decoded(SVG_LOGO, 96).unwrap();
        assert_eq!(natural(logo.natural, Some(&source)), (48.0, 24.0));
        // Fractions lay out as they are; reports round them.
        let odd = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10.5" height="10"/>"#;
        let odd = decoded(odd, 32).unwrap();
        assert_eq!(natural(odd.natural, None), (10.5, 10.0));
        let size = reported_size(odd.natural);
        assert_eq!((size.width.0, size.height.0), (11, 10));
        let huge = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1e30" height="1"/>"#;
        assert_eq!(reported(huge), Some((i32::MAX, 1)));
    }

    /// A blank PNG of `width` × `height` pixels.
    fn png_of_size(width: usize, height: usize) -> Vec<u8> {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::{bitmap_context, encode};
        use objc2_core_graphics::CGBitmapContextCreateImage;

        let context = bitmap_context(width, height).unwrap();
        let image = CGBitmapContextCreateImage(Some(&context)).unwrap();
        encode(&image, ImageFormat::Png).unwrap()
    }

    /// A 2048 × 1536 bitmap, large enough that a small box downsamples it.
    fn large_photo() -> &'static [u8] {
        static PNG: std::sync::LazyLock<Vec<u8>> =
            std::sync::LazyLock::new(|| png_of_size(2048, 1536));
        PNG.as_slice()
    }

    fn want_at(width: f32, height: f32, scale: f32) -> Want {
        Want {
            size: Size::new(Points(width), Points(height)),
            scale,
            mode: ResizeMode::Contain,
        }
    }

    fn photo_source() -> ImageSource {
        ImageSource {
            uri: "data:image/png;nsh-key=zero-box-upgrade-test".into(),
            ..Default::default()
        }
    }

    /// The small bucket a 120 × 120 point box at 2× decodes the photo at.
    fn small_photo() -> (Picture, Natural) {
        let bytes = large_photo();
        let natural = Natural::of(bytes).unwrap();
        assert_eq!(natural, Natural::Pixels(2048, 1536));
        let small = want_at(120.0, 120.0, 2.0);
        let longest = small.longest(natural, 1.0, None);
        assert_eq!(longest, 256);
        let picture = decoded(bytes, longest).unwrap();
        assert_eq!(picture.pixel_longest(), 256);
        (picture, natural)
    }

    #[test]
    fn a_shown_downsampled_image_does_not_upgrade_when_its_box_collapses() {
        let (picture, natural) = small_photo();
        let small = want_at(120.0, 120.0, 2.0);
        let zero = want_at(0.0, 0.0, 2.0);
        let mut image = ImageState {
            generation: 17,
            source: Some(photo_source()),
            image: Some(picture),
            ..Default::default()
        };
        let initial = image.image.clone().unwrap();

        assert!(
            resize_upgrade(&image, zero, |_| 1.0).is_none(),
            "a 0×0 box must not start a natural-size decode"
        );
        let shown = image.image.as_ref().unwrap();
        assert!(initial.same_backing(shown));
        assert_eq!(shown.pixel_longest(), 256);
        assert!(image.load.is_none() && !image.pending);
        assert_eq!(image.generation, 17, "a resize is not another load");

        assert!(
            resize_upgrade(&image, small, |_| 1.0).is_none(),
            "the original box reuses its original bucket"
        );
        let large = want_at(800.0, 800.0, 2.0);
        let Some((generation, source, _)) = resize_upgrade(&image, large, |_| 1.0) else {
            panic!("a genuinely larger box upgrades");
        };
        assert_eq!(generation, 17);
        assert_eq!(source.uri.as_ref(), photo_source().uri.as_ref());
        let longest = large.longest(natural, 1.0, None);
        assert_eq!(longest, 2048);

        // The resize completion shows the larger decode, still under the
        // first load's generation (no second `load` event).
        image.image = Some(decoded(large_photo(), longest).unwrap());
        let shown = image.image.as_ref().unwrap();
        assert_eq!(shown.pixel_longest(), 2048);
        assert_eq!(image.generation, 17);
        assert!(resize_upgrade(&image, large, |_| 1.0).is_none());
    }

    #[test]
    fn a_load_landing_after_its_box_collapsed_does_not_upgrade_to_natural() {
        let (picture, _) = small_photo();
        let zero = want_at(0.0, 0.0, 2.0);
        let mut image = ImageState {
            generation: 23,
            source: Some(photo_source()),
            load: Some(Load {
                ticket: None,
                ids: (0, 0),
            }),
            ..Default::default()
        };
        assert!(resize_upgrade(&image, zero, |_| 1.0).is_none());

        // The small decode lands after the collapse, as `loaded` puts it on
        // screen and rechecks the current size.
        image.load = None;
        image.image = Some(picture);
        assert!(
            resize_upgrade(&image, zero, |_| 1.0).is_none(),
            "the post-load recheck must keep the small bucket at 0×0"
        );
        assert_eq!(image.image.as_ref().unwrap().pixel_longest(), 256);
        assert!(image.load.is_none() && !image.pending);
        assert_eq!(image.generation, 23, "the first load ended only once");
    }

    #[test]
    fn a_zoom_decodes_a_larger_size_within_its_bytes() {
        let (picture, natural) = small_photo();
        let mut image = ImageState {
            source: Some(photo_source()),
            image: Some(picture),
            ..Default::default()
        };
        let boxed = |image: &ImageState, side: f32, zoom: f32| {
            let want = zoomed_want(image, want_at(side, side, 2.0 * zoom), 2.0, 1.0);
            want.longest(image.image.as_ref().unwrap().natural, 1.0, None)
        };
        let longest = |image: &ImageState, zoom: f32| boxed(image, 120.0, zoom);
        assert_eq!(longest(&image, 4.0), 1024);
        assert_eq!(longest(&image, 12.0), 2048, "all its pixels");

        // 432 MB whole: the largest size within 64 MiB.
        image.image.as_mut().unwrap().natural = Natural::Pixels(12_000, 9_000);
        assert_eq!(longest(&image, 100.0), 4096);
        let icon = Natural::Vector(Size::new(Points(24.0), Points(24.0)));
        image.image.as_mut().unwrap().natural = icon;
        assert_eq!(longest(&image, 100.0), 4096);
        // Never below what it needs unzoomed.
        image.image.as_mut().unwrap().natural = Natural::Pixels(12_000, 9_000);
        assert_eq!(boxed(&image, 6000.0, 2.0), 12_000);
        // A size whose pixels round up to the next one stays within them too.
        image.image.as_mut().unwrap().natural = Natural::Pixels(8192, 8192);
        assert_eq!(boxed(&image, 625.0, 6.5536), 4096);
        assert_eq!(boxed(&image, 2048.0, 1.0005), 4096);
        assert_eq!(boxed(&image, 2048.0, f32::INFINITY), 4096);

        // One from the network is not downloaded again.
        image.image.as_mut().unwrap().natural = natural;
        for uri in ["https://example.com/a.png", "HTTP://example.com/a.png"] {
            image.source.as_mut().unwrap().uri = uri.into();
            assert_eq!(longest(&image, 12.0), 256);
        }
        image.source.as_mut().unwrap().uri = "asset:/a.png".into();
        assert_eq!(longest(&image, 12.0), 2048);
    }

    #[test]
    fn a_larger_size_is_asked_for_once() {
        let (picture, _) = small_photo();
        let mut image = ImageState {
            source: Some(photo_source()),
            image: Some(picture),
            ..Default::default()
        };
        let large = want_at(300.0, 300.0, 2.0);
        let (_, _, longest) = resize_upgrade(&image, large, |_| 1.0).unwrap();
        // The decoder gave less than that.
        image.asked = longest;
        assert!(resize_upgrade(&image, large, |_| 1.0).is_none());
        let larger = want_at(900.0, 900.0, 2.0);
        assert!(resize_upgrade(&image, larger, |_| 1.0).is_some());
    }

    #[test]
    fn zero_initial_loads_and_single_axis_boxes_keep_their_own_meaning() {
        let bytes = large_photo();
        let natural = Natural::of(bytes).unwrap();
        let zero = want_at(0.0, 0.0, 2.0);
        assert_eq!(
            zero.longest(natural, 1.0, None),
            2048,
            "a first load still uses natural size after a frame at 0×0"
        );

        let (picture, _) = small_photo();
        let image = ImageState {
            generation: 29,
            source: Some(photo_source()),
            image: Some(picture),
            ..Default::default()
        };
        assert!(
            resize_upgrade(&image, zero, |_| 1.0).is_none(),
            "only a pending first load may treat 0×0 as natural size"
        );

        let wide = want_at(200.0, 0.0, 2.0);
        assert_eq!(wide.longest(natural, 1.0, None), 512);
        assert!(
            resize_upgrade(&image, wide, |_| 1.0).is_some(),
            "a known width alone is not a collapsed box"
        );
        let tall = want_at(0.0, 200.0, 2.0);
        assert_eq!(tall.longest(natural, 1.0, None), 724);
        assert!(
            resize_upgrade(&image, tall, |_| 1.0).is_some(),
            "a known height alone is not a collapsed box"
        );
    }

    /// A 1 × 1 PNG.
    fn png_pixel() -> Vec<u8> {
        nsh_core::image::decode_data_uri("data:;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==").unwrap().1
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
        let icon = ico(&[16, 32, 48]);
        let picture = decoded(&icon, 24).unwrap();
        assert_eq!(picture.frame_count(), 1, "no animation of its sizes");
        assert_eq!(picture.pixel_longest(), 24, "from the 32-pixel image");
        assert_eq!(picture.natural, Natural::Pixels(48, 48), "its largest");
        let picture = decoded(&icon, 32).unwrap();
        assert_eq!((picture.frame_count(), picture.pixel_longest()), (1, 32));
        let picture = decoded(&icon, 64).unwrap();
        assert_eq!(
            (picture.frame_count(), picture.pixel_longest()),
            (1, 48),
            "the largest, never grown"
        );
        assert_eq!(info_size(&icon), Some(Natural::Pixels(48, 48)));
    }

    #[test]
    fn svg_is_a_canvas_image() {
        let logo = decoded(SVG_LOGO, 48).unwrap();
        let image = bitmap("asset:/logo.svg", logo).unwrap();
        assert_eq!(CGImage::width(Some(&*image.image)), 48);
        assert_eq!(CGImage::height(Some(&*image.image)), 24);
        let png = decoded(&png_pixel(), 0).unwrap();
        assert_eq!(png.natural, Natural::Pixels(1, 1));
        assert!(bitmap("asset:/a.png", png).is_ok());
    }

    #[test]
    fn svg_tints_through_alpha() {
        // `tintColor` shows a color through the image's alpha (a mask): the
        // SVG's shape is opaque, the rest transparent, whatever its colour.
        let icon = decoded(SVG_ICON, 48).unwrap();
        assert!(icon.is_surface());
        let pixels = rgba(&icon.cg_image().unwrap());
        assert_eq!(at(&pixels, 24, 24)[3], 255);
        assert_eq!(at(&pixels, 1, 1)[3], 0);
        // Filters apply to SVGs as to bitmaps: an inverting matrix, baked
        // into a variant of the decoded picture.
        let mut invert = [0.0f32; 20];
        invert[0] = -1.0;
        invert[4] = 1.0;
        invert[6] = -1.0;
        invert[9] = 1.0;
        invert[12] = -1.0;
        invert[14] = 1.0;
        invert[18] = 1.0;
        let look = Look {
            blur: 0.0,
            matrix: Some(invert),
        };
        assert!(!look.plain() && Look::default().plain());
        let inverted = look.apply(&icon);
        let pixels = rgba(&inverted.cg_image().unwrap());
        assert_eq!(at(&pixels, 24, 24), [255, 255, 255, 255]);
        assert_eq!(at(&pixels, 1, 1)[3], 0);
        assert_eq!(inverted.natural, icon.natural);
    }

    #[test]
    fn reads_densities() {
        let source = ImageSource {
            uri: "asset:/logo@2x.png".into(),
            size: None,
            scales: Default::default(),
            data: None,
        };
        assert_eq!(
            natural(Natural::Pixels(200, 100), Some(&source)),
            (100.0, 50.0)
        );
    }

    #[test]
    fn transient_filtered_variant_shares_live_entry_and_evicts_after_last_view() {
        let data = pixel_source(4, 4, Arc::from(vec![255u8; 4 * 4 * 4]));
        let picture = from_rgba(&data).unwrap();
        let look = Look {
            blur: 4.0,
            matrix: None,
        };
        let filtered_a = look.apply(&picture);
        let filtered_c = look.apply(&picture);
        let cost = filtered_a.cost();
        let request = Request {
            location: nsh_core::image::loader::Location::Memory(
                Arc::from("data:image/png;nsh-key=transient-variant-test"),
                data,
            ),
            context: Context::default(),
            declared: None,
            want: Want::natural(1.0),
            frames: Frames::All,
            priority: Priority::Visible,
            progress: None,
        };
        let key = look.variant(images().key_of(&request, filtered_a.natural));

        // View A publishes the live filtered RGBA variant.
        let before_cost = variants().cost();
        let (pic_a, lease_a) = publish_transient_variant(key.clone(), filtered_a);
        let id_a = match &lease_a {
            DisplayLease::Transient { _live } => _live.id,
            _ => panic!("expected transient lease"),
        };
        assert!(variants().contains(&VariantKey::Transient(id_a)));
        assert_eq!(variants().cost(), before_cost + cost);

        // View B requesting the same live source+look hits the live variant
        // directly: same Picture, single budget charge.
        let (pic_b, lease_b) =
            get_live_transient_variant(&key).expect("second view should hit live variant");
        assert!(pic_a.same_backing(&pic_b));
        assert_eq!(variants().cost(), before_cost + cost);

        // A racing publish for the same key also shares the live variant.
        let (pic_c, lease_c) = publish_transient_variant(key.clone(), filtered_c);
        assert!(pic_a.same_backing(&pic_c));
        assert_eq!(variants().cost(), before_cost + cost);

        // Dropping View A and View C keeps the variant alive for View B.
        drop(lease_a);
        drop(lease_c);
        assert!(variants().contains(&VariantKey::Transient(id_a)));
        assert_eq!(variants().cost(), before_cost + cost);

        // Dropping the last view evicts the variant and releases its charge.
        drop(lease_b);
        assert!(!variants().contains(&VariantKey::Transient(id_a)));
        assert!(get_live_transient_variant(&key).is_none());
        assert_eq!(variants().cost(), before_cost);

        // Handoff regression: if generation 1 retires from the registry and a
        // successor publishes for the same Variant before generation 1 drops
        // its underlying cache lease, generation 1 must not release generation
        // 2's lease count (so clearing unused entries still keeps generation 2).
        let (pic_1, lease_1) = publish_transient_variant(key.clone(), look.apply(&picture));
        let id_1 = match &lease_1 {
            DisplayLease::Transient { _live } => _live.id,
            _ => panic!("expected transient lease"),
        };
        transient_variants().lock().unwrap().remove(&key);
        let (pic_2, lease_2) = publish_transient_variant(key.clone(), look.apply(&picture));
        let id_2 = match &lease_2 {
            DisplayLease::Transient { _live } => _live.id,
            _ => panic!("expected transient lease"),
        };
        assert_ne!(id_1, id_2);
        assert!(!pic_1.same_backing(&pic_2));
        drop(lease_1);
        variants().clear();
        assert!(!variants().contains(&VariantKey::Transient(id_1)));
        assert!(variants().contains(&VariantKey::Transient(id_2)));
        assert_eq!(variants().cost(), before_cost + cost);
        let (pic_2_hit, lease_2_hit) =
            get_live_transient_variant(&key).expect("generation 2 must stay findable");
        assert!(pic_2.same_backing(&pic_2_hit));
        drop(lease_2_hit);
        drop(lease_2);
        assert!(!variants().contains(&VariantKey::Transient(id_2)));
        assert_eq!(variants().cost(), before_cost);
    }

    /// Encodes a premultiplied RGBA buffer into a PNG tagged with `space_name`.
    fn png_with_pixels(
        width: usize,
        height: usize,
        mut pixels: Vec<u8>,
        space_name: &CFString,
    ) -> Vec<u8> {
        use nsh_core::canvas::render::ImageFormat;
        use nsh_platform_apple::canvas_image::encode;
        use objc2_core_graphics::CGBitmapContextCreateImage;

        let space = CGColorSpace::with_name(Some(space_name)).unwrap();
        // SAFETY: `pixels` holds `height` rows of `width * 4` bytes and
        // outlives `context`.
        let image = unsafe {
            let context = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
            .unwrap();
            CGBitmapContextCreateImage(Some(&context)).unwrap()
        };
        encode(&image, ImageFormat::Png).unwrap()
    }

    /// Renders `layer` into an sRGB premultiplied RGBA buffer (top row first).
    fn render_layer(layer: &objc2_quartz_core::CALayer, width: usize, height: usize) -> Vec<u8> {
        // SAFETY: immutable CoreGraphics constant.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
        let mut pixels = vec![0u8; width * height * 4];
        // SAFETY: `pixels` holds `width * 4 * height` bytes and outlives `context`.
        unsafe {
            let context = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
            .unwrap();
            // Flip so row 0 of `pixels` matches visual top of the layer.
            CGContext::translate_ctm(Some(&context), 0.0, height as CGFloat);
            CGContext::scale_ctm(Some(&context), 1.0, -1.0);
            layer.renderInContext(&context);
            CGContext::flush(Some(&context));
        }
        pixels
    }

    /// Minimal valid 2-frame 1 × 1 animated GIF89a (red frame, then blue frame).
    fn animated_gif_two_frames() -> Vec<u8> {
        vec![
            // Header: GIF89a
            b'G', b'I', b'F', b'8', b'9',
            b'a', // Logical Screen Descriptor: 1x1, GCT (2 colors)
            0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, // GCT: color 0 = red, color 1 = blue
            0xff, 0x00, 0x00, 0x00, 0x00, 0xff, // Netscape looping extension
            0x21, 0xff, 0x0b, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0',
            0x03, 0x01, 0x00, 0x00, 0x00, // Frame 1 GCE (delay = 10 = 100ms)
            0x21, 0xf9, 0x04, 0x00, 0x0a, 0x00, 0x00, 0x00,
            // Frame 1 Image Descriptor (1x1 at 0,0) + LZW data (index 0)
            0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01,
            0x00, // Frame 2 GCE (delay = 10 = 100ms)
            0x21, 0xf9, 0x04, 0x00, 0x0a, 0x00, 0x00, 0x00,
            // Frame 2 Image Descriptor (1x1 at 0,0) + LZW data (index 1)
            0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x4c, 0x01,
            0x00, // Trailer
            0x3b,
        ]
    }

    #[test]
    fn static_srgb_png_uses_iosurface_and_preserves_pixels_and_orientation() {
        use objc2_quartz_core::CALayer;

        // Top 2 rows solid red, bottom 2 rows semi-transparent blue (premultiplied).
        let mut src = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4 {
            for _ in 0..4 {
                if y < 2 {
                    src.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    src.extend_from_slice(&[0, 0, 128, 128]);
                }
            }
        }
        // SAFETY: immutable CoreGraphics constant.
        let bytes = png_with_pixels(4, 4, src, unsafe { kCGColorSpaceSRGB });
        let picture = decoded(&bytes, 0).unwrap();
        assert!(picture.is_surface());
        assert_eq!(picture.frame_count(), 1);
        assert!(picture.animation_objects().is_none());
        assert_eq!(picture.cost(), page_size(), "1x surface cost, not 2x");

        // Verify kIOSurfaceColorSpace tag on the underlying IOSurface.
        let Frame::Surface(ref s) = picture.frames[0] else {
            panic!("expected surface backing");
        };
        assert_eq!(s.color_space, SurfaceColorSpace::Srgb);
        // SAFETY: immutable IOSurface constant.
        let tagged = s
            .surface
            .value(unsafe { kIOSurfaceColorSpace })
            .expect("kIOSurfaceColorSpace set");
        let tagged_str = tagged.downcast::<CFString>().expect("CFString");
        // SAFETY: immutable CoreGraphics constant.
        assert_eq!(&*tagged_str, unsafe { kCGColorSpaceSRGB });

        // Round-trip via CGImage preserves exact orientation and alpha.
        let cg = picture.cg_image().unwrap();
        let pixels = rgba(&cg);
        assert_eq!(at(&pixels, 0, 0), [255, 0, 0, 255]);
        assert_eq!(at(&pixels, 0, 3), [0, 0, 128, 128]);

        // Rendering CALayer with IOSurface matches CALayer with CGImage.
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(4.0, 4.0));
        let surface_layer = CALayer::new();
        surface_layer.setFrame(rect);
        let obj = picture.contents_object();
        // SAFETY: IOSurface is a valid CALayer.contents object.
        unsafe { surface_layer.setContents(Some(&obj)) };
        let cg_layer = CALayer::new();
        cg_layer.setFrame(rect);
        let cg_obj = crate::decor::image_object(&cg);
        // SAFETY: CGImage is a valid CALayer.contents object.
        unsafe { cg_layer.setContents(Some(&cg_obj)) };
        assert_eq!(
            render_layer(&surface_layer, 4, 4),
            render_layer(&cg_layer, 4, 4)
        );
    }

    #[test]
    fn static_display_p3_png_uses_iosurface_with_p3_color_space() {
        // SAFETY: immutable CoreGraphics constant.
        let p3 = unsafe { kCGColorSpaceDisplayP3 };
        let bytes = png_with_pixels(4, 4, [255, 0, 0, 255].repeat(16), p3);
        let picture = decoded(&bytes, 0).unwrap();
        assert!(picture.is_surface());
        assert_eq!(picture.cost(), page_size());

        let Frame::Surface(ref s) = picture.frames[0] else {
            panic!("expected surface backing");
        };
        assert_eq!(s.color_space, SurfaceColorSpace::DisplayP3);
        // SAFETY: immutable IOSurface constant.
        let tagged = s
            .surface
            .value(unsafe { kIOSurfaceColorSpace })
            .expect("kIOSurfaceColorSpace set");
        let tagged_str = tagged.downcast::<CFString>().expect("CFString");
        assert_eq!(&*tagged_str, p3);

        // Materialized CGImage preserves Display P3 color space (no sRGB washout).
        let cg = picture.cg_image().unwrap();
        let space = CGImage::color_space(Some(&cg)).expect("color space");
        let name = CGColorSpace::name(Some(&space)).expect("named space");
        assert_eq!(&*name, p3);
    }

    #[test]
    fn animated_webp_keeps_its_play_count_through_filters() {
        // Two 1x1 lossless frames (red, blue), 100 ms each, two plays.
        let webp = b"RIFF\x84\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0\
                     ANIM\x06\0\0\0\xff\xff\xff\xff\x02\0\
                     ANMF(\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0d\0\0\x02\
                     VP8L\x0f\0\0\0/\0\0\0\0\x07\x10\xfd\x8f\xfe\x07\x22\xa2\xff\x01\0\
                     ANMF(\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0d\0\0\0\
                     VP8L\x0f\0\0\0/\0\0\0\0\x07\x10\xd1\xff\xfe\x07\x22\xa2\xff\x01\0";
        let picture = decoded(webp, 0).unwrap();
        assert_eq!(picture.frame_count(), 2);
        assert_eq!(picture.plays, 2);
        let filtered = Look {
            blur: 1.0,
            ..Look::default()
        }
        .apply(&picture);
        assert_eq!(filtered.plays, 2);
    }

    #[test]
    fn animated_gif_respects_play_count_and_holds_last_frame() {
        use objc2_foundation::ns_string;
        use objc2_quartz_core::CAMediaTiming;

        let mut decor = crate::decor::Decor::default();
        let key = ns_string!("frames");
        for (repeats, plays) in [(None, 1.0), (Some(2), 3.0), (Some(0), f32::INFINITY)] {
            let mut gif = animated_gif_two_frames();
            // The Netscape extension starts after the 19-byte header and color table.
            if let Some(count) = repeats {
                gif[35] = count;
            } else {
                gif.drain(19..38);
            }
            let picture = decoded(&gif, 0).unwrap();
            let frames = picture.animation_objects().unwrap();
            decor.set_image(Some((&picture, (1.0, 1.0))), 0.0);
            let layer = decor.picture_layer();
            // SAFETY: set_image installed the animation and a CGImage on this layer.
            let animation = unsafe { layer.animationForKey(key) }.unwrap();
            assert_eq!(animation.repeatCount(), plays);
            if plays.is_finite() {
                assert!(animation.isRemovedOnCompletion());
                // SAFETY: the contents are a CGImage retained by the picture.
                let contents = unsafe { layer.contents() }.unwrap();
                assert!(std::ptr::eq(&*contents, &*frames[1]));
            }
        }
        decor.set_image(None, 0.0);
        // SAFETY: querying the same layer after clearing the image.
        assert!(unsafe { decor.picture_layer().animationForKey(key) }.is_none());
    }

    #[test]
    fn animated_gif_frames_use_iosurfaces() {
        use objc2_quartz_core::CALayer;

        let gif = animated_gif_two_frames();
        let picture = decoded(&gif, 0).unwrap();
        assert_eq!(picture.frame_count(), 2);
        assert!(picture.is_surface(), "every frame in its own surface");
        assert_eq!(picture.cost(), page_size() * 2, "one store per frame");

        // Each frame's surface shows the pixels ImageIO decodes for it.
        let data = CFData::from_bytes(&gif);
        // SAFETY: valid data and frame indexes.
        let source = unsafe { CGImageSource::with_data(&data, None) }.unwrap();
        let objects = picture.animation_objects().unwrap();
        assert_eq!(objects.len(), 2);
        let mut shown = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            // SAFETY: as above.
            let image = unsafe { source.image_at_index(i, None) }.unwrap();
            let layer = CALayer::new();
            layer.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(1.0, 1.0)));
            // SAFETY: an IOSurface is a valid CALayer.contents object.
            unsafe { layer.setContents(Some(object)) };
            let pixels = render_layer(&layer, 1, 1);
            assert_eq!(pixels, rgba(&image).2, "frame {i}");
            shown.push(pixels);
        }
        assert_ne!(shown[0], shown[1]);
    }

    #[test]
    fn surface_slots_run_out_and_come_back() {
        static USED: AtomicUsize = AtomicUsize::new(0);
        let first = SurfaceSlot::take(&USED, 2).unwrap();
        let _second = SurfaceSlot::take(&USED, 2).unwrap();
        assert!(SurfaceSlot::take(&USED, 2).is_none());
        assert_eq!(USED.load(Ordering::Relaxed), 2, "a refusal takes none");
        drop(first);
        assert!(SurfaceSlot::take(&USED, 2).is_some());
    }

    #[test]
    fn frames_at_their_own_size_match_their_thumbnails() {
        // Not shrunk, each frame draws into its surface without a thumbnail.
        for bytes in [
            include_bytes!("../../../examples/gallery/bounce.gif").as_slice(),
            include_bytes!("../../../examples/gallery/spinner.webp").as_slice(),
        ] {
            let picture = decoded(bytes, 0).unwrap();
            assert!(picture.is_surface() && picture.frame_count() > 1);
            let data = CFData::from_bytes(bytes);
            // SAFETY: valid data, options of the documented types and frame
            // indexes within the count.
            unsafe {
                let source = CGImageSource::with_data(&data, None).unwrap();
                let yes: &CFType = kCFBooleanTrue.unwrap();
                let options = CFDictionary::from_slices(
                    &[kCGImageSourceCreateThumbnailFromImageAlways],
                    &[yes],
                );
                for (i, frame) in picture.frames.iter().enumerate() {
                    let thumbnail = source
                        .thumbnail_at_index(i, Some(options.as_opaque()))
                        .unwrap();
                    assert!(
                        rgba(&frame.cg_image().unwrap()) == rgba(&thumbnail),
                        "frame {i}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_turned_photo_at_its_own_size_displays_upright() {
        // 4 × 2 pixels stored, turned a quarter by EXIF orientation 6.
        let png = png_with_pixels(4, 2, [255, 0, 0, 255].repeat(8), unsafe {
            kCGColorSpaceSRGB
        });
        let exif = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut chunk = b"eXIf".to_vec();
        chunk.extend_from_slice(exif);
        let crc = !chunk.iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |c, _| {
                (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())
            })
        });
        // After the signature and IHDR.
        let mut turned = png[..33].to_vec();
        turned.extend_from_slice(&(exif.len() as u32).to_be_bytes());
        turned.extend_from_slice(&chunk);
        turned.extend_from_slice(&crc.to_be_bytes());
        turned.extend_from_slice(&png[33..]);

        let size = |bytes: &[u8]| {
            let frame = &decoded(bytes, 0).unwrap().frames[0];
            (frame.width(), frame.height())
        };
        assert_eq!(size(&png), (4, 2));
        assert_eq!(size(&turned), (2, 4));
    }

    #[test]
    fn an_animation_mixes_surfaces_and_cg_images() {
        use objc2_foundation::ns_string;
        use objc2_quartz_core::{CAKeyframeAnimation, CALayer};

        // Plays once, so the last frame stays on the layer.
        let mut gif = animated_gif_two_frames();
        gif.drain(19..38);
        let all = decoded(&gif, 0).unwrap();
        // The second frame without its surface, as when one fails to allocate.
        let fallback = all.frames[1].cg_image().unwrap();
        let mixed = Picture {
            frames: Arc::new([all.frames[0].clone(), Frame::Image(fallback)]),
            ..all.clone()
        };
        assert!(matches!(mixed.frames[0], Frame::Surface(_)));
        assert_eq!(
            mixed.cost(),
            page_size() * 3,
            "one store for the surface, two for the CGImage"
        );

        let mut decor = crate::decor::Decor::default();
        decor.set_image(Some((&mixed, (1.0, 1.0))), 0.0);
        let layer = decor.picture_layer();
        // SAFETY: set_image installed the animation on this layer.
        let animation = unsafe { layer.animationForKey(ns_string!("frames")) }.unwrap();
        let animation = animation.downcast::<CAKeyframeAnimation>().unwrap();
        let values = animation.values().unwrap();
        assert_eq!(values.len(), 2);
        let render = |contents: &AnyObject| {
            let layer = CALayer::new();
            layer.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(1.0, 1.0)));
            // SAFETY: an IOSurface or a CGImage, valid layer contents.
            unsafe { layer.setContents(Some(contents)) };
            render_layer(&layer, 1, 1)
        };
        let expected = all.animation_objects().unwrap();
        for (i, value) in values.iter().enumerate() {
            assert_eq!(render(&value), render(&expected[i]), "frame {i}");
        }
        // SAFETY: the contents are the last frame's CGImage, kept by the picture.
        let rest = unsafe { layer.contents() }.unwrap();
        assert!(std::ptr::eq(
            &*rest,
            &*mixed.animation_objects().unwrap()[1]
        ));
    }

    #[test]
    fn ineligible_formats_fall_back_to_cg_image() {
        use objc2_core_graphics::{
            CGBitmapContextCreateImage, kCGColorSpaceExtendedSRGB, kCGColorSpaceGenericCMYK,
        };

        // 16-bit per component (>8 bpc) -> ineligible.
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
        let mut buf16 = vec![0u8; 4 * 4 * 8];
        let img16 = unsafe {
            let ctx = CGBitmapContextCreate(
                buf16.as_mut_ptr().cast(),
                4,
                4,
                16,
                4 * 8,
                Some(&srgb),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order16Little.0,
            )
            .unwrap();
            CGBitmapContextCreateImage(Some(&ctx)).unwrap()
        };
        assert!(surface_from_cg_image(&img16).is_none());

        // 32-bit float / extended sRGB (HDR) -> ineligible.
        let ext = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceExtendedSRGB })).unwrap();
        let mut buf_f32 = vec![0u8; 4 * 4 * 16];
        let img_f32 = unsafe {
            let ctx = CGBitmapContextCreate(
                buf_f32.as_mut_ptr().cast(),
                4,
                4,
                32,
                4 * 16,
                Some(&ext),
                CGImageAlphaInfo::PremultipliedLast.0
                    | CGImageComponentInfo::Float.0
                    | CGImageByteOrderInfo::Order32Little.0,
            )
            .unwrap();
            CGBitmapContextCreateImage(Some(&ctx)).unwrap()
        };
        assert!(surface_from_cg_image(&img_f32).is_none());

        // 8-bit extended sRGB -> ineligible (HDR/extended space).
        let ext_data = CFData::from_bytes(&[255u8; 4 * 4 * 4]);
        let ext_provider = CGDataProvider::with_cf_data(Some(&ext_data)).unwrap();
        let img_ext8 = unsafe {
            CGImage::new(
                4,
                4,
                8,
                32,
                4 * 4,
                Some(&ext),
                CGBitmapInfo(
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                ),
                Some(&ext_provider),
                std::ptr::null(),
                true,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
            .unwrap()
        };
        assert!(surface_from_cg_image(&img_ext8).is_none());

        // End-to-end 16-bit PNG decode falls back cleanly to CGImage.
        let png16 = nsh_platform_apple::canvas_image::encode(
            &img16,
            nsh_core::canvas::render::ImageFormat::Png,
        )
        .unwrap();
        let pic16 = decoded(&png16, 0).unwrap();
        assert!(!pic16.is_surface(), "16-bit PNG must keep CGImage backing");
        assert!(pic16.cost() >= page_size() * 2);

        // Grayscale / monochrome -> ineligible.
        let gray = CGColorSpace::new_device_gray().unwrap();
        let mut buf_gray = vec![128u8; 4 * 4];
        let img_gray = unsafe {
            let ctx = CGBitmapContextCreate(
                buf_gray.as_mut_ptr().cast(),
                4,
                4,
                8,
                4,
                Some(&gray),
                CGImageAlphaInfo::None.0,
            )
            .unwrap();
            CGBitmapContextCreateImage(Some(&ctx)).unwrap()
        };
        assert!(surface_from_cg_image(&img_gray).is_none());

        // CMYK -> ineligible.
        let cmyk = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceGenericCMYK })).unwrap();
        let data = CFData::from_bytes(&[0u8; 4 * 4 * 4]);
        let provider = CGDataProvider::with_cf_data(Some(&data)).unwrap();
        let img_cmyk = unsafe {
            CGImage::new(
                4,
                4,
                8,
                32,
                4 * 4,
                Some(&cmyk),
                CGBitmapInfo(CGImageAlphaInfo::None.0),
                Some(&provider),
                std::ptr::null(),
                true,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
            .unwrap()
        };
        assert!(surface_from_cg_image(&img_cmyk).is_none());
    }

    #[test]
    fn secondary_consumers_and_tint_mask_work_with_iosurface_pictures() {
        use objc2_quartz_core::CALayer;

        // 16x16 sRGB PNG: left half red, right half transparent.
        let mut src = vec![0u8; 16 * 16 * 4];
        for y in 0..16 {
            for x in 0..8 {
                let i = (y * 16 + x) * 4;
                src[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let png = png_with_pixels(16, 16, src, unsafe { kCGColorSpaceSRGB });
        let picture = decoded(&png, 0).unwrap();
        assert!(picture.is_surface());

        // Blur filter (Look::apply) on IOSurface picture spreads red across midpoint.
        let blurred = Look {
            blur: 3.0,
            matrix: None,
        }
        .apply(&picture);
        let blurred_px = rgba(&blurred.cg_image().unwrap());
        assert!(at(&blurred_px, 9, 8)[3] > 0, "blur spreads into right half");

        // CanvasBitmap from IOSurface picture.
        let canvas_bm = bitmap("asset:/test.png", picture.clone()).unwrap();
        assert_eq!(CGImage::width(Some(&canvas_bm.image)), 16);
        assert_eq!(CGImage::height(Some(&canvas_bm.image)), 16);

        // MenuIcon materialization from IOSurface picture.
        let icon_img = picture.cg_image().unwrap();
        assert_eq!(CGImage::width(Some(&icon_img)), 16);

        // Tint mask test (CALayer.mask.contents = the picture's own IOSurface, as
        // `Decor::show_contents` sets it): paints solid green where image
        // alpha=255 and clear where alpha=0.
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(16.0, 16.0));
        let tint_layer = CALayer::new();
        tint_layer.setFrame(rect);
        tint_layer
            .setBackgroundColor(crate::decor::cg_color(nsh_core::Color(0x00ff_00ff)).as_deref());
        let mask = CALayer::new();
        mask.setFrame(rect);
        assert!(picture.is_surface());
        let mask_obj = picture.contents_object();
        // SAFETY: an IOSurface is a valid mask contents object.
        unsafe { mask.setContents(Some(&mask_obj)) };
        // SAFETY: fresh mask layer owned by tint_layer.
        unsafe { tint_layer.setMask(Some(&mask)) };
        let rendered = render_layer(&tint_layer, 16, 16);
        let left = (8 * 16 + 4) * 4;
        let right = (8 * 16 + 12) * 4;
        assert_eq!(&rendered[left..left + 4], &[0, 255, 0, 255]);
        assert_eq!(&rendered[right..right + 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn static_jpeg_uses_iosurface() {
        use objc2_core_foundation::CFMutableData;
        use objc2_core_graphics::CGBitmapContextCreateImage;
        use objc2_image_io::CGImageDestination;

        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
        let mut pixels = [0, 180, 90, 255].repeat(16 * 16);
        let img = unsafe {
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                16,
                16,
                8,
                16 * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
            .unwrap();
            CGBitmapContextCreateImage(Some(&ctx)).unwrap()
        };
        let out = CFMutableData::new(None, 0).unwrap();
        let uti = CFString::from_static_str("public.jpeg");
        // SAFETY: valid mutable CFData and JPEG UTI for one image.
        let dest = unsafe { CGImageDestination::with_data(&out, &uti, 1, None) }.unwrap();
        // SAFETY: valid image and empty options.
        unsafe {
            dest.add_image(&img, None);
            assert!(dest.finalize());
        }
        let jpeg = out.to_vec();
        let picture = decoded(&jpeg, 0).unwrap();
        assert!(picture.is_surface(), "8-bit sRGB JPEG should use IOSurface");
        assert_eq!(picture.cost(), page_size());
    }
}
