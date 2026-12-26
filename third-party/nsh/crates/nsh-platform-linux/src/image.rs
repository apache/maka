//! Image views: loading (`asset:/`, files, HTTP; `data:` URIs and `blob:`
//! URLs, whose bytes the source carries), decoding into
//! textures, drawing with the resize mode, tint, blur and placeholder.
//!
//! Loads go through the core's shared loader and decoded images
//! ([`nsh_core::image::Images`], `docs/dev/images.md`): one read per source
//! in flight, reads and decodes on their own pools, the encoded bytes and
//! failures remembered, and textures kept in the process's image budget,
//! leased by the views that show them. An image decodes at the size its
//! view shows it ([`Want`]: the size bucket covering its box in device
//! pixels, never above its natural size), with the `image` crate when it
//! shrinks and GDK's own PNG / JPEG / TIFF loaders otherwise (GIF and WebP
//! with the `image` crate; WebP with the feature `webp`: without it only
//! GDK reads one); a view that grows past its bucket loads the
//! next one. A texture's GPU copy lives as long as the texture: GSK drops
//! it when the last reference (the cache's, the views') goes. SVG images
//! (sniffed from their bytes) are drawn by [`nsh_core::svg`] at the
//! bucket's size; their picture keeps their intrinsic size in points, which
//! they are laid out with and report. Canvases draw them as their
//! rasterized bitmap ([`load_bitmap`]).
//!
//! Animated GIF and WebP images decode every frame with
//! [`nsh_core::image::animation`] (composited, with its delay, as browsers
//! and iOS time them: under 20ms, 100ms; ones too large to keep decoded
//! stream at the size shown) and play their loop count. A view advances its frames with a timer at
//! each frame's delay, not on the frame clock (a 10 fps GIF need not keep
//! the clock running at the display's rate), measured on the monotonic
//! clock so delays do not drift; only while it is mapped (a hidden screen
//! pauses it, and it resumes on the frame it was); and redraws only when
//! a frame changes and its `display` is not `none`.
//! `onLoad` comes once per load; canvases draw the first frame.
//!
//! `blurRadius` is a GSK blur at draw time, in points; the image is drawn
//! enlarged under a clip to its own rectangle so the blur's edges stay
//! opaque. `tintColor` draws the color through the image's alpha.
//! The `placeholder` shows until the image arrives (and stays on error); an
//! image that had to load then fades in over `fadeDuration` (default 0, as
//! iOS).

use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, LazyLock},
    time::Duration,
};

use gtk4::{self as gtk, gdk, gio, glib, graphene, gsk, prelude::*};
pub use nsh_core::image::loader::AssetBase;
use nsh_core::{
    Command, EventKind, EventPayload, ImageData, ImageOptions, ImageSource, NodeId, ObjectPosition,
    PayloadValue, ResizeMode,
    geometry::{DevicePixels, Points, Size, size},
    image::{
        DiskCache, Frames, Images, Lease, Natural, Request, Target, Want,
        animation::{self, Animation},
        loader::{Context, Location, Priority, Ticket, loader},
    },
};
use rustc_hash::FxHashMap;

use crate::{
    surface::Surface,
    view::{NshView, ViewState},
};

/// Reads `asset:/…` files for the engine (fonts), on the engine thread.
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
    surface.image_assets.borrow_mut().take();
}

/// What a load of `uri` for `surface` goes through: its asset base, its
/// access policy and, for remote images, its disk cache (`asset:/` URIs,
/// served by the dev server during development, change as the app does:
/// never kept).
fn context(surface: &Surface, uri: &str) -> Context {
    let remote = uri.starts_with("http://") || uri.starts_with("https://");
    Context {
        asset_base: surface.asset_base.borrow().clone(),
        read_asset: surface.image_assets.borrow().clone(),
        access: surface.access.borrow().clone(),
        media_files: surface.media_files.borrow().clone(),
        disk: remote
            .then(|| surface.image_cache.borrow().clone())
            .flatten(),
        transport: None,
    }
}

/// The `GIcon` of a menu item's icon: a reference to the image, which loads
/// nothing until something draws it. GTK's menus do not (`chrome.rs`).
pub(crate) fn menu_icon(surface: &Surface, source: &ImageSource) -> Option<gio::Icon> {
    let source = source.at_pixel_ratio(surface.root.scale_factor() as f32);
    match context(surface, &source.uri).locate(&source)? {
        Location::Memory(_, data) => Some(gio::BytesIcon::new(&glib::Bytes::from(&*data)).upcast()),
        Location::File(path) => Some(gio::FileIcon::new(&gio::File::for_path(path)).upcast()),
        Location::Url(url) => Some(gio::FileIcon::new(&gio::File::for_uri(&url)).upcast()),
        Location::Data(_) | Location::Asset(..) => None,
    }
}

/// Loads `source` fitted in a `side` × `side` pixel square, off the main
/// thread; `done` runs on the main thread with it (an animation's first
/// frame), and whether it is an SVG (a template, painted in the panel's
/// text color). For pixels that leave GTK: the tray's icon.
pub(crate) fn load_icon(
    surface: &Surface,
    source: &ImageSource,
    side: u32,
    done: impl FnOnce(Result<(gdk::Texture, bool), String>) + 'static,
) {
    let want = Want {
        size: nsh_core::geometry::size(Points(side as f32), Points(side as f32)),
        scale: 1.0,
        mode: nsh_core::ResizeMode::Contain,
    };
    if let Some(load) = fetch(
        surface,
        source,
        want,
        Frames::First,
        Priority::Normal,
        None,
        Box::new(move |result| {
            done(result.map(|(p, _)| (p.texture, matches!(p.natural, Natural::Vector(_)))))
        }),
    ) {
        load.detach();
    }
}

/// A decoded image.
#[derive(Clone)]
struct Picture {
    /// The image, or an animation's first frame.
    texture: gdk::Texture,
    animation: Option<Arc<Animation<gdk::Texture>>>,
    /// Its own size (an SVG's in points: what it lays out at and reports,
    /// whatever its file name says), whatever size it was decoded at.
    natural: Natural,
}

impl Picture {
    fn still(texture: gdk::Texture) -> Self {
        let natural = Natural::Pixels(texture.width() as u32, texture.height() as u32);
        Picture {
            texture,
            animation: None,
            natural,
        }
    }

    /// Bytes its pixels take (4 per pixel, every frame), twice: the
    /// texture's memory and its GPU copy once drawn.
    fn cost(&self) -> usize {
        let frame =
            self.texture.width().max(0) as usize * self.texture.height().max(0) as usize * 4;
        let animation = self.animation.as_ref();
        2 * frame * animation.map_or(1, |a| a.held_frames())
            + animation.map_or(0, |a| a.other_bytes())
    }
}

/// An RGBA buffer as a texture.
fn texture(rgba: image::RgbaImage) -> gdk::Texture {
    let (width, height) = rgba.dimensions();
    let pixels = glib::Bytes::from_owned(rgba.into_raw());
    gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &pixels,
        width as usize * 4,
    )
    .upcast()
}

/// Decodes the frames of a GIF or WebP at `longest` ([`animation::decode`]:
/// kept decoded, or streamed when too large to keep); `None` when it is a
/// still image.
fn animation(
    bytes: &[u8],
    format: image::ImageFormat,
    longest: u32,
) -> Result<Option<Picture>, String> {
    let Some(decoded) = animation::decode(bytes, format, longest, true, texture)? else {
        return Ok(None);
    };
    let (w, h) = decoded.natural;
    Ok(Some(Picture {
        texture: decoded.first,
        animation: decoded.animation.map(Arc::new),
        natural: Natural::Pixels(w, h),
    }))
}

/// Draws an SVG into a texture, its longest side `longest` pixels; any
/// thread.
fn decode_svg(bytes: &[u8], longest: u32) -> Result<Picture, String> {
    let raster = nsh_core::svg::rasterize(bytes, longest.max(1)).map_err(|e| e.to_string())?;
    let (width, height) = (raster.width, raster.height);
    let pixels = glib::Bytes::from_owned(raster.pixels);
    let texture: gdk::Texture = gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8Premultiplied,
        &pixels,
        width as usize * 4,
    )
    .upcast();
    Ok(Picture {
        natural: Natural::Vector(raster.size),
        ..Picture::still(texture)
    })
}

/// The size `onLoad` and `Image.getSize` report: pixels, or an SVG's whole
/// points.
fn reported_size(natural: Natural) -> Size<DevicePixels> {
    match natural {
        Natural::Vector(points) => nsh_core::svg::reported_size(points),
        Natural::Pixels(w, h) => size(DevicePixels(w as i32), DevicePixels(h as i32)),
    }
}

/// Decodes an encoded image at `target` (any thread): SVG with the shared
/// rasterizer, GIF and WebP with the `image` crate (every frame of
/// animations; WebP with the feature `webp`), an image that shrinks with
/// the `image` crate, others with GDK's loaders first.
fn decode(bytes: &[u8], target: &Target) -> Result<Picture, String> {
    if nsh_core::svg::sniff(bytes) {
        return decode_svg(bytes, target.longest);
    }
    let longest = target.longest;
    if target.frames == Frames::All
        && let Some(format) = animation::format(bytes)
    {
        match animation(bytes, format, longest) {
            Ok(Some(picture)) => return Ok(picture),
            Ok(None) => {}
            Err(e) => log::debug!("image: not decoded as an animation: {e}"),
        }
    }
    let shrinks = matches!(target.natural, Some(Natural::Pixels(w, h)) if longest < w.max(h));
    if shrinks && let Ok(image) = image::load_from_memory(bytes) {
        let (w, h) = (image.width(), image.height());
        // Shrunk as decoded (a JPEG's RGB), before it takes 4 bytes a pixel.
        let scale = longest as f64 / w.max(h) as f64;
        let side = |n: u32| ((n as f64 * scale).round() as u32).max(1);
        let picture = Picture::still(texture(image.thumbnail(side(w), side(h)).into_rgba8()));
        return Ok(Picture {
            natural: Natural::Pixels(w, h),
            ..picture
        });
    }
    let gdk_error = match gdk::Texture::from_bytes(&glib::Bytes::from(bytes)) {
        Ok(texture) => return Ok(Picture::still(texture)),
        Err(e) => e,
    };
    // Without `webp` a WebP is GDK's alone, and this system has no loader
    // for it.
    #[cfg(not(feature = "webp"))]
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Err(format!(
            "{gdk_error}; WebP images need the Linux runtime's feature `webp`, which it was \
             built without, or a gdk-pixbuf loader of WebP in the system"
        ));
    }
    let image = image::load_from_memory(bytes).map_err(|e| format!("{gdk_error}; {e}"))?;
    Ok(Picture::still(texture(image.into_rgba8())))
}

/// A pixel buffer ([`ImageSrc::rgba`](nsh_core::element::ImageSrc::rgba)):
/// no decode, at its own size, or shrunk to `target` like a decoded image
/// when shown smaller.
fn from_rgba((w, h, rgba): (u32, u32, &[u8]), target: &Target) -> Result<Picture, String> {
    let longest = target.longest;
    if 0 < longest && longest < w.max(h) {
        let image = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(w, h, rgba)
            .ok_or("RGBA of the wrong size")?;
        let scale = longest as f64 / w.max(h) as f64;
        let side = |n: u32| ((n as f64 * scale).round() as u32).max(1);
        let picture = Picture::still(texture(image::imageops::thumbnail(
            &image,
            side(w),
            side(h),
        )));
        return Ok(Picture {
            natural: Natural::Pixels(w, h),
            ..picture
        });
    }
    let rgba = image::RgbaImage::from_raw(w, h, rgba.to_vec()).ok_or("RGBA of the wrong size")?;
    Ok(Picture::still(texture(rgba)))
}

/// The process's decoded images, in the core's budget.
fn images() -> &'static Images<Picture> {
    static IMAGES: LazyLock<Images<Picture>> = LazyLock::new(|| {
        Images::new(
            nsh_core::image::budget(),
            |bytes: &ImageData, target: &Target| {
                let mut picture = match bytes.rgba() {
                    Some(rgba) => from_rgba(rgba, target)?,
                    None => decode(bytes, target)?,
                };
                if target.frames == Frames::First {
                    // For a canvas, an icon or a poster: the pixels as Cairo draws
                    // them, converted here instead of on the main thread.
                    picture.texture = crate::canvas::pixels::cairo_texture(&picture.texture)?;
                }
                let cost = picture.cost();
                Ok((picture.clone(), picture.natural, cost))
            },
        )
    });
    &IMAGES
}

/// Called with a load's picture (and the lease that keeps it) or error.
type Done = Box<dyn FnOnce(Result<(Picture, Lease), String>)>;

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
/// runs it there from any thread (here and now on the main thread), unless
/// it was forgotten ([`Load`]'s drop).
fn on_main<T: Send + 'static>(f: impl FnOnce(T) + 'static) -> (u64, impl FnOnce(T) + Send) {
    let id = next_id();
    let f: Box<dyn FnOnce(T)> = Box::new(f);
    WAITING.with_borrow_mut(|w| w.insert(id, Box::new(f) as Box<dyn Any>));
    let run = move |value: T| {
        glib::MainContext::default().invoke(move || {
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

fn unbundled_check(request: Request, key: &nsh_core::image::Key) -> Option<(Request, String)> {
    (matches!(&request.location, Location::File(_)) && key.source != request.location.key())
        .then(|| (request, key.source.clone()))
}

/// A pending background refresh for a cached unbundled file. Removing `id`
/// from `WAITING` on drop ensures unchanged checks never leak main-thread
/// callbacks even though `revalidate` drops `on_change` without calling it.
struct Refresh {
    _ticket: Ticket,
    id: u64,
    active: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Refresh {
    fn drop(&mut self) {
        self.active
            .store(false, std::sync::atomic::Ordering::Relaxed);
        WAITING.with_borrow_mut(|w| w.remove(&self.id));
    }
}

struct RefreshGuard {
    id: u64,
    active: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        if self
            .active
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            let id = self.id;
            glib::MainContext::default().invoke(move || {
                WAITING.with_borrow_mut(|w| w.remove(&id));
            });
        }
    }
}

/// Loads `source` at `want` for `surface`; `done` runs on the main thread.
/// Returns the load while it runs, `None` when `done` already ran (in
/// memory, or a source that cannot load).
///
/// A cached picture is handed over before this returns: callers must not
/// hold a borrow of view state that `done` takes.
fn fetch(
    surface: &Surface,
    source: &ImageSource,
    want: Want,
    frames: Frames,
    priority: Priority,
    progress: Option<Progress>,
    done: Done,
) -> Option<Load> {
    let (load, check) = fetch_inner(surface, source, want, frames, priority, progress, done);
    if let Some((request, current_source)) = check
        && let Some(ticket) = images().revalidate(&request, &current_source, None)
    {
        ticket.detach();
    }
    load
}

fn fetch_inner(
    surface: &Surface,
    source: &ImageSource,
    want: Want,
    frames: Frames,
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
            glib::MainContext::default().invoke(move || {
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
    if let Some((decoded, key, lease)) = images().cached_keyed(&request) {
        PROGRESS.with_borrow_mut(|p| p.remove(&listener));
        let check = unbundled_check(request, &key);
        done(Ok((decoded.value, lease)));
        return (None, check);
    }
    let (id, done) = on_main(move |result| {
        PROGRESS.with_borrow_mut(|p| p.remove(&listener));
        done(result);
    });
    let ticket = images().load_keyed(
        request,
        Box::new(move |result| done(result.map(|(decoded, _, lease)| (decoded.value, lease)))),
    );
    if !WAITING.with_borrow(|w| w.contains_key(&id)) {
        ticket.detach();
        return (None, None);
    }
    (
        Some(Load {
            ticket: Some(ticket),
            ids: (id, listener),
        }),
        None,
    )
}

/// Loads the bitmap `uri` (`https://…`, `asset:/…`, a file path, `data:`)
/// for a canvas off the main thread, at its natural size; `done` runs on
/// the main thread with the image (an animation's first frame) and how
/// many of its pixels make one unit of the image's own size (1 for a
/// bitmap decoded whole, whose units are its pixels). An SVG is rasterized
/// by the shared SVG renderer at `scale` pixels per point (the canvas's),
/// so that it stays sharp on the screen, and handed over as its bitmap.
///
/// A cached texture is handed over before this returns: callers must not
/// hold a borrow of view state that `done` takes.
pub(crate) fn load_bitmap(
    surface: &Rc<Surface>,
    uri: &str,
    scale: f64,
    done: impl FnOnce(Result<(gdk::Texture, f64), String>) + 'static,
) {
    let done = move |result: Result<(Picture, Lease), String>| {
        done(result.map(|(p, _)| {
            // What it was decoded at over its own size.
            let own = match p.natural {
                Natural::Vector(points) => f64::from(points.width.0),
                Natural::Pixels(width, _) => f64::from(width),
            };
            let scale = if own > 0.0 {
                f64::from(p.texture.width()) / own
            } else {
                1.0
            };
            (p.texture, scale)
        }))
    };
    let source = ImageSource {
        uri: uri.into(),
        size: None,
        scales: nsh_core::ImageScales::NONE,
        data: None,
    };
    let want = Want::natural(scale.max(1.0) as f32);
    // A canvas keeps the texture itself: the load runs to its end.
    if let Some(load) = fetch(
        surface,
        &source,
        want,
        Frames::First,
        Priority::Normal,
        None,
        Box::new(done),
    ) {
        load.detach();
    }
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
            Box::new(move |bytes| match bytes.map(|b| Natural::of(&b)) {
                Ok(Some(natural)) => report(Ok(natural)),
                Ok(None) => images()
                    .load(decode, Box::new(move |r| report(r.map(|(d, _)| d.natural))))
                    .detach(),
                Err(e) => report(Err(e)),
            }),
        )
        .detach();
}

/// A fade-in in progress.
#[derive(Debug, Clone, Copy)]
struct Fade {
    /// Frame time it started (µs); set on the first tick.
    start: Option<i64>,
    /// Duration in µs.
    duration: i64,
}

/// What an image view shows.
#[derive(Default)]
pub(crate) struct ImageState {
    source: Option<ImageSource>,
    mode: ResizeMode,
    options: ImageOptions,
    /// The source's picture, once loaded, and the lease that keeps it.
    image: Option<Picture>,
    lease: Lease,
    /// The source's load running (a first one, or a larger size).
    load: Option<Load>,
    /// Background stat check refreshing a cached unbundled file.
    refresh: Option<Refresh>,
    /// The placeholder's picture, until the image shows.
    placeholder: Option<Picture>,
    placeholder_lease: Lease,
    placeholder_load: Option<Load>,
    /// Its loads wait for the view's first frame.
    deferred: bool,
    /// Bumped on every source change: older source loads are stale.
    generation: u64,
    /// Bumped on every placeholder change: older placeholder loads are stale.
    placeholder_epoch: u64,
    /// The image's opacity while it fades in.
    alpha: f32,
    fade: Option<Fade>,
    /// The source's animation, playing.
    playback: Option<Playback>,
    /// The view's map / unmap handlers (start and pause playback) are
    /// connected.
    hooked: bool,
}

/// Where an animation is in its timeline: pure bookkeeping, in monotonic
/// time (µs).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Timeline {
    /// The frame showing.
    frame: usize,
    /// When it ends; `None` until the first step after (re)starting, so a
    /// paused animation resumes on the frame it was.
    due: Option<i64>,
    /// Plays completed.
    played: u32,
}

impl Timeline {
    /// Whether it played its count (`plays`, 0: forever) and stopped.
    fn finished(&self, plays: u32) -> bool {
        plays > 0 && self.played >= plays
    }

    /// Advances to time `now` through frames of `delays` (ms);
    /// returns whether the frame changed and whether it plays on.
    fn advance(&mut self, delays: &[u32], plays: u32, now: i64) -> (bool, bool) {
        let len = delays.len();
        if len < 2 || self.finished(plays) {
            return (false, false);
        }
        let ms = |frame: usize| i64::from(delays[frame].max(1)) * 1000;
        let mut due = *self.due.get_or_insert(now + ms(self.frame));
        if now < due {
            return (false, true);
        }
        // Far behind (a stalled main loop): carry on from now rather than
        // racing through the frames missed.
        if now - due > 1_000_000 {
            due = now;
        }
        let mut changed = false;
        while now >= due {
            let mut next = self.frame + 1;
            if next == len {
                self.played += 1;
                if self.finished(plays) {
                    // Stays on its last frame, as browsers.
                    self.due = None;
                    return (changed, false);
                }
                next = 0;
            }
            self.frame = next;
            changed = true;
            due += ms(next);
        }
        self.due = Some(due);
        (changed, true)
    }
}

/// An animation playing in a view.
struct Playback {
    animation: Arc<Animation<gdk::Texture>>,
    timeline: Timeline,
    /// The timer of the next frame, while it plays.
    timer: Option<glib::SourceId>,
    /// Bumped per timer: a timer that is not the latest is stale.
    serial: u64,
}

impl Playback {
    /// The frame to draw.
    fn texture(&self) -> gdk::Texture {
        self.animation.frame(self.timeline.frame)
    }

    /// Stops the timer; it resumes on the frame it was.
    fn pause(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        self.timeline.due = None;
    }

    /// Advances to now; schedules the next frame (for `view`) while it
    /// plays. Returns whether the frame changed.
    fn advance(&mut self, view: &NshView) -> bool {
        let now = glib::monotonic_time();
        let a = &self.animation;
        let (changed, running) = self.timeline.advance(&a.delays, a.plays, now);
        if let Some(due) = self.timeline.due.filter(|_| running) {
            let weak = view.downgrade();
            // GLib's timeouts count whole milliseconds, rounded down: one
            // that fires early would spin until the frame is due.
            let wait = Duration::from_millis(((due - now).max(0) as u64).div_ceil(1000));
            self.serial += 1;
            let serial = self.serial;
            self.timer = Some(glib::timeout_add_local_once(wait, move || {
                if let Some(view) = weak.upgrade() {
                    step(&view, serial);
                }
            }));
        }
        changed
    }
}

/// Plays `view`'s animation from where it is, while the view is mapped.
fn play(view: &NshView) {
    if !view.is_mapped() {
        return;
    }
    let mut s = view.state_mut();
    if let Some(p) = s.image.as_mut().and_then(|i| i.playback.as_mut())
        && p.timer.is_none()
    {
        p.advance(view);
    }
}

/// Pauses `view`'s animation (the view was unmapped).
fn pause(view: &NshView) {
    if let Some(p) = view
        .state_mut()
        .image
        .as_mut()
        .and_then(|i| i.playback.as_mut())
    {
        p.pause();
    }
}

/// Timer `serial` of `view`'s next frame fired.
fn step(view: &NshView, serial: u64) {
    let changed = {
        let mut s = view.state_mut();
        let hidden = s.style.hidden;
        let Some(p) = s
            .image
            .as_mut()
            .and_then(|i| i.playback.as_mut())
            .filter(|p| p.serial == serial)
        else {
            return;
        };
        // It ran: removing it again would be an error.
        p.timer = None;
        p.advance(view) && !hidden
    };
    if changed {
        view.changed();
    }
}

/// Sets up an image view.
pub(crate) fn create(view: &NshView) {
    view.state_mut().image = Some(Box::default());
}

/// The size `view` shows its image at: its box in device pixels, fitted by
/// `mode`.
fn want(view: &NshView, frame: Size<Points>, mode: ResizeMode) -> Want {
    // The surface's own scale, fractional ones included.
    let scale = view
        .native()
        .and_then(|n| n.surface())
        .map_or(view.scale_factor() as f64, |s| s.scale());
    Want {
        size: frame,
        scale: scale as f32,
        mode,
    }
}

/// An image view's source changed.
pub(crate) fn set(
    surface: &Rc<Surface>,
    view: &NshView,
    source: Option<&ImageSource>,
    mode: ResizeMode,
    options: &ImageOptions,
) {
    {
        let mut s = view.state_mut();
        let image = s.image.get_or_insert_with(Box::default);
        let same_source = image.source.as_ref() == source;
        let same_placeholder = image.options.placeholder == options.placeholder;
        image.mode = mode;
        image.options = options.clone();
        if same_source && same_placeholder {
            drop(s);
            view.changed();
            // A new resize mode may show it larger.
            resized(surface, view);
            return;
        }
        if !same_source {
            image.generation += 1;
            image.source = source.cloned();
            image.image = None;
            image.lease = Lease::none();
            image.load = None;
            image.refresh = None;
            image.alpha = 1.0;
            image.fade = None;
            if let Some(mut p) = image.playback.take() {
                p.pause();
            }
        }
        if !same_placeholder {
            image.placeholder_epoch += 1;
            image.placeholder = None;
            image.placeholder_lease = Lease::none();
            image.placeholder_load = None;
        }
    }
    view.changed();
    let laid_out = {
        let frame = view.state().frame.size;
        frame.width.0 > 0.0 || frame.height.0 > 0.0
    };
    if laid_out {
        if let Some(image) = view.state_mut().image.as_mut() {
            image.deferred = false;
        }
        start(surface, view);
        return;
    }
    // A new view's frame comes after its source in the same batch: its
    // loads start once it has one (before the next frame is drawn), so they
    // decode at the size it shows them.
    {
        let mut s = view.state_mut();
        let Some(image) = s.image.as_mut().filter(|i| !i.deferred) else {
            return;
        };
        image.deferred = true;
    }
    let (surface, weak) = (Rc::downgrade(surface), view.downgrade());
    glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
        if let (Some(surface), Some(view)) = (surface.upgrade(), weak.upgrade()) {
            let should_start = view
                .state_mut()
                .image
                .as_mut()
                .is_some_and(|i| std::mem::take(&mut i.deferred));
            if should_start {
                start(&surface, &view);
            }
        }
        glib::ControlFlow::Break
    });
}

/// Starts the loads `view` waits for: its source's, then its placeholder's
/// (not needed when the source is in memory).
fn start(surface: &Rc<Surface>, view: &NshView) {
    let (generation, events, id, source, frame, mode) = {
        let s = view.state();
        let (events, id, frame) = (s.events, s.id, s.frame.size);
        let Some(image) = s.image.as_ref() else {
            return;
        };
        let source = image
            .source
            .clone()
            .filter(|_| image.image.is_none() && image.load.is_none());
        (image.generation, events, id, source, frame, image.mode)
    };
    let want = want(view, frame, mode);
    let weak = view.downgrade();
    if let Some(source) = source {
        let progress = events.contains(EventKind::Progress).then(|| {
            let surface = Rc::downgrade(surface);
            let weak = weak.clone();
            Box::new(move |loaded: u64, total: u64| {
                let current = weak.upgrade().is_some_and(|v| {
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
            move |result: Result<(Picture, Lease), String>| {
                if let (Some(view), Some(surface)) = (weak.upgrade(), surface.upgrade()) {
                    loaded(&surface, &view, generation, result, waited.get());
                }
            }
        };
        let (load, check) = fetch_inner(
            surface,
            &source,
            want,
            Frames::All,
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
            start_refresh(view, generation, request, current_source);
        }
    }
    let placeholder = view.state().image.as_ref().and_then(|i| {
        let wanted = i.image.is_none() && i.placeholder.is_none() && i.placeholder_load.is_none();
        i.options
            .placeholder
            .clone()
            .filter(|_| wanted)
            .map(|p| (i.placeholder_epoch, p))
    });
    if let Some((placeholder_epoch, placeholder)) = placeholder {
        let weak = weak.clone();
        let done = move |result: Result<(Picture, Lease), String>| {
            let Some(view) = weak.upgrade() else { return };
            match result {
                Ok((picture, lease)) => {
                    let changed = if let Some(i) = view.state_mut().image.as_mut()
                        && i.placeholder_epoch == placeholder_epoch
                    {
                        i.placeholder_load = None;
                        if i.image.is_none() || i.fade.is_some() {
                            i.placeholder = Some(picture);
                            i.placeholder_lease = lease;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if changed {
                        view.changed();
                    }
                }
                Err(message) => {
                    if let Some(i) = view.state_mut().image.as_mut()
                        && i.placeholder_epoch == placeholder_epoch
                    {
                        i.placeholder_load = None;
                    }
                    log::warn!("image placeholder failed: {message}");
                }
            }
        };
        let load = fetch(
            surface,
            &placeholder,
            want,
            Frames::All,
            Priority::Visible,
            None,
            Box::new(done),
        );
        if let Some(load) = load
            && let Some(i) = view.state_mut().image.as_mut()
            && i.placeholder_epoch == placeholder_epoch
        {
            i.placeholder_load = Some(load);
        }
    }
}

/// The size `view` is to show its image at: the frame a running layout
/// animation heads to, not the in-between one it shows (a load that ends
/// mid-move would be sized for it and swapped again a bucket later), else
/// its frame. None while it animates out: it is gone when it ends.
fn target_size(view: &NshView) -> Option<Size<Points>> {
    if crate::transition::animating_out(view) {
        return None;
    }
    Some(crate::transition::frame_target(view).map_or(view.state().frame.size, |b| b.size))
}

/// `view`'s frame changed, or the move it animated ended: an image now
/// shown larger than it was decoded loads the larger size, showing the
/// smaller one meanwhile.
pub(crate) fn resized(surface: &Surface, view: &NshView) {
    let Some(frame) = target_size(view) else {
        return;
    };
    let (generation, source, want) = {
        let s = view.state();
        let Some(image) = s.image.as_ref() else {
            return;
        };
        let (Some(picture), Some(source)) = (&image.image, &image.source) else {
            return;
        };
        if image.load.is_some() {
            return;
        }
        let want = want(view, frame, image.mode);
        let density = context(surface, &source.uri)
            .locate(source)
            .map_or(1.0, |l| l.density());
        let longest = want.longest(picture.natural, density, source.size);
        let shown = picture.texture.width().max(picture.texture.height()) as u32;
        if !needs_reload(longest, shown) {
            return;
        }
        (image.generation, source.clone(), want)
    };
    let weak = view.downgrade();
    let done = move |result: Result<(Picture, Lease), String>| {
        let Some(view) = weak.upgrade() else { return };
        let mut s = view.state_mut();
        let Some(image) = s.image.as_mut().filter(|i| i.generation == generation) else {
            return;
        };
        image.load = None;
        let Ok((picture, lease)) = result else { return };
        // The same image, larger: no new load events; an animation plays
        // on from the frame it was.
        if let (Some(p), Some(animation)) = (image.playback.as_mut(), picture.animation.clone())
            && animation.len() == p.animation.len()
        {
            p.animation = animation;
        }
        image.image = Some(picture);
        image.lease = lease;
        drop(s);
        view.changed();
    };
    if let Some(i) = view.state_mut().image.as_mut()
        && i.generation == generation
    {
        i.refresh = None;
    }
    let (load, check) = fetch_inner(
        surface,
        &source,
        want,
        Frames::All,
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
        start_refresh(view, generation, request, current_source);
    }
}

/// Whether a texture `shown` pixels on its longest side must load again
/// for a view that wants `longest`: it is shown larger than decoded, or
/// much smaller (a texture far past its pixels is drawn with mipmaps and
/// blurs: a frame that shrank after its first decode, or a surface whose
/// scale dropped).
fn needs_reload(longest: u32, shown: u32) -> bool {
    shown < longest || shown > longest + longest / 2
}

/// The surface's scale changed: every image view checks the size it was
/// decoded at against the one it now shows.
pub(crate) fn rescaled(surface: &Surface) {
    fn walk(surface: &Surface, widget: &gtk::Widget) {
        if let Some(view) = widget.downcast_ref::<NshView>()
            && view.state().image.is_some()
        {
            resized(surface, view);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            walk(surface, &c);
            child = c.next_sibling();
        }
    }
    walk(surface, surface.root.upcast_ref());
}

fn start_refresh(view: &NshView, generation: u64, request: Request, current_source: String) {
    if !view
        .state()
        .image
        .as_ref()
        .is_some_and(|i| i.generation == generation)
    {
        return;
    }
    let refresh_weak = view.downgrade();
    let (refresh_id, run) = on_main(move |result: (Picture, Lease)| {
        if let Some(view) = refresh_weak.upgrade() {
            refreshed(&view, generation, result);
        }
    });
    let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let guard = RefreshGuard {
        id: refresh_id,
        active: active.clone(),
    };
    let ticket = images().revalidate(
        &request,
        &current_source,
        Some(Box::new(move |result| {
            let guard = guard;
            let Ok((decoded, _, lease)) = result else {
                return;
            };
            if guard
                .active
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                run((decoded.value, lease));
            }
        })),
    );
    if let Some(ticket) = ticket
        && let Some(i) = view.state_mut().image.as_mut()
        && i.generation == generation
    {
        i.refresh = Some(Refresh {
            _ticket: ticket,
            id: refresh_id,
            active,
        });
    } else {
        active.store(false, std::sync::atomic::Ordering::Relaxed);
        WAITING.with_borrow_mut(|w| w.remove(&refresh_id));
    }
}

/// Swaps a background-revalidated unbundled file into `view` without
/// replaying fade-in or emitting duplicate load events.
fn refreshed(view: &NshView, generation: u64, (picture, lease): (Picture, Lease)) {
    let hook = {
        let mut s = view.state_mut();
        let Some(image) = s.image.as_mut().filter(|i| i.generation == generation) else {
            return;
        };
        image.refresh = None;
        image.image = Some(picture.clone());
        image.lease = lease;
        if let Some(mut old) = image.playback.take() {
            old.pause();
        }
        image.playback = picture.animation.clone().map(|animation| Playback {
            animation,
            timeline: Timeline::default(),
            timer: None,
            serial: 0,
        });
        image.playback.is_some() && !std::mem::replace(&mut image.hooked, true)
    };
    if hook {
        view.connect_map(play);
        view.connect_unmap(pause);
    }
    play(view);
    view.changed();
}

/// The source of `view` loaded (or failed); `waited`: it was not cached,
/// so it fades in (when the app asked for a fade).
fn loaded(
    surface: &Rc<Surface>,
    view: &NshView,
    generation: u64,
    result: Result<(Picture, Lease), String>,
    waited: bool,
) {
    let (events, id, fades, hook) = {
        let mut s = view.state_mut();
        let (events, id) = (s.events, s.id);
        let Some(image) = s.image.as_mut().filter(|i| i.generation == generation) else {
            return;
        };
        image.load = None;
        let mut hook = false;
        match &result {
            Ok((picture, lease)) => {
                image.image = Some(picture.clone());
                image.lease = lease.clone();
                if let Some(mut old) = image.playback.take() {
                    old.pause();
                }
                image.playback = picture.animation.clone().map(|animation| Playback {
                    animation,
                    timeline: Timeline::default(),
                    timer: None,
                    serial: 0,
                });
                hook = image.playback.is_some() && !std::mem::replace(&mut image.hooked, true);
                let ms = image.options.fade_ms.unwrap_or(0.0);
                image.alpha = 1.0;
                image.fade = None;
                if waited && ms > 0.0 {
                    image.alpha = 0.0;
                    image.fade = Some(Fade {
                        start: None,
                        duration: (ms * 1000.0) as i64,
                    });
                }
                // The image shows: the placeholder is no longer needed.
                if image.fade.is_none() {
                    image.placeholder_load = None;
                }
            }
            Err(message) => {
                let uri = image.source.as_ref().map_or("", |s| &*s.uri);
                log::warn!("image `{uri}` failed: {message}");
            }
        }
        (events, id, image.fade.is_some(), hook)
    };
    if fades {
        view.add_tick_callback(|view, clock| fade_tick(view, clock.frame_time()));
    }
    if hook {
        view.connect_map(play);
        view.connect_unmap(pause);
    }
    play(view);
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

/// The images a picture of `root` would miss, by URI: those of its shown
/// image views still loading (a first load or a larger size), waiting for
/// the view's first frame, or fading in while it is mapped, and the
/// bitmaps its shown canvases still load. Views out of sight (hidden, or
/// a screen under the top one) are left out, as failed images are: the
/// view shows what it shows on error. A test's screenshot waits for none
/// to be left ([`crate::agent`]).
#[cfg(any(feature = "dev", test))]
pub(crate) fn loading(root: &gtk::Widget) -> Vec<String> {
    fn walk(widget: &gtk::Widget, uris: &mut Vec<String>) {
        if !widget.is_visible() || !widget.is_child_visible() {
            return;
        }
        if let Some(view) = widget.downcast_ref::<NshView>() {
            let s = view.state();
            if let Some(image) = s.image.as_ref()
                && let Some(source) = &image.source
                && (image.deferred
                    || image.load.is_some()
                    || (image.fade.is_some() && view.is_mapped()))
            {
                uris.push(source.uri.to_string());
            }
            if let Some(canvas) = s.canvas.as_ref() {
                uris.extend(crate::canvas::loading(canvas));
            }
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            walk(&c, uris);
            child = c.next_sibling();
        }
    }
    let mut uris = Vec::new();
    walk(root, &mut uris);
    uris
}

/// Advances a fade-in to frame time `now` (µs).
fn fade_tick(view: &NshView, now: i64) -> glib::ControlFlow {
    let running = {
        let mut s = view.state_mut();
        let Some(image) = s.image.as_mut() else {
            return glib::ControlFlow::Break;
        };
        let Some(fade) = image.fade.as_mut() else {
            return glib::ControlFlow::Break;
        };
        let start = *fade.start.get_or_insert(now);
        let t = ((now - start) as f32 / fade.duration.max(1) as f32).min(1.0);
        image.alpha = t;
        if t >= 1.0 {
            image.fade = None;
        }
        t < 1.0
    };
    view.changed();
    if running {
        glib::ControlFlow::Continue
    } else {
        glib::ControlFlow::Break
    }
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

/// Where an image of natural size `natural` goes in a box of `bounds`
/// (x, y, width, height), as React Native fits it and `objectPosition` places it; it may extend past the
/// box (`cover`), which the view clips.
fn fit(
    mode: ResizeMode,
    position: ObjectPosition,
    natural: (f32, f32),
    bounds: (f32, f32),
) -> (f32, f32, f32, f32) {
    use nsh_core::geometry::{px, size};
    let r = mode.fit(
        size(px(natural.0), px(natural.1)),
        size(px(bounds.0), px(bounds.1)),
        position,
    );
    (r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0)
}

/// The filter for a texture of `texture_px` pixels drawn in `rect_points`
/// on a surface of `scale`: trilinear (mipmaps) only when it shrinks more
/// than 2× on screen on both axes. A texture decoded for its box is at
/// most a bucket (√2) larger than its device pixels; mipmapping that
/// blends in the half-size level and blurs it. A stretched image
/// (`fill`) shrinks on one axis only: mipmaps would blur the other.
fn scaling_filter(
    texture_px: (f32, f32),
    rect_points: (f32, f32),
    scale: f32,
) -> gsk::ScalingFilter {
    let device = scale.max(1.0) * 2.0;
    if texture_px.0 > rect_points.0 * device && texture_px.1 > rect_points.1 * device {
        gsk::ScalingFilter::Trilinear
    } else {
        gsk::ScalingFilter::Linear
    }
}

/// Draws `texture` at `rect` (points) on a surface of `scale`. Only a
/// mipmapped texture goes through a scaled-texture node: at a fractional
/// scale GSK renders that node offscreen at the surface's logical size and
/// enlarges it, so an image drawn with it at 1.6x shows its 1x pixels. A
/// plain texture node samples the texture straight at device pixels.
fn draw_texture(
    snapshot: &gtk::Snapshot,
    texture: &gdk::Texture,
    rect: &graphene::Rect,
    scale: f32,
) {
    let filter = scaling_filter(
        (texture.width() as f32, texture.height() as f32),
        (rect.width(), rect.height()),
        scale,
    );
    match filter {
        gsk::ScalingFilter::Trilinear => snapshot.append_scaled_texture(texture, filter, rect),
        _ => snapshot.append_texture(texture, rect),
    }
}

/// Draws `texture` at `rect`: its pixels as sharp squares when enlarged
/// (`imageRendering: "pixelated"`), else as [`draw_texture`] draws them.
fn draw_picture(
    snapshot: &gtk::Snapshot,
    texture: &gdk::Texture,
    rect: &graphene::Rect,
    scale: f32,
    pixelated: bool,
) {
    if pixelated && texture.width() as f32 <= rect.width() * scale {
        snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Nearest, rect);
    } else {
        draw_texture(snapshot, texture, rect, scale);
    }
}

/// Draws one picture (`texture`, the frame showing) with the view's mode,
/// tint and blur.
fn draw_one(
    snapshot: &gtk::Snapshot,
    state: &ViewState,
    image: &ImageState,
    (texture, own): (&gdk::Texture, Natural),
    source: Option<&ImageSource>,
    scale: f32,
) {
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    let (x, y, fw, fh) = fit(
        image.mode,
        image.options.position,
        natural(own, source),
        (w, h),
    );
    let pixelated = image.options.rendering.is_pixelated();
    // On the device pixel grid (the view's origin is on it): an edge
    // between two pixels is resampled across both.
    let snap = |v: f32| crate::view::snap(v, scale);
    let (x0, y0) = (snap(x), snap(y));
    let (x, y, fw, fh) = (x0, y0, snap(x + fw) - x0, snap(y + fh) - y0);
    let mut rect = graphene::Rect::new(x, y, fw, fh);
    let blur = image.options.blur_radius.0.max(0.0);
    if blur > 0.0 {
        // Enlarged under a clip to its own rectangle: the blur's
        // transparent fringe falls outside.
        let clip = rect
            .intersection(&graphene::Rect::new(0.0, 0.0, w, h))
            .unwrap_or(rect);
        snapshot.push_clip(&clip);
        snapshot.push_blur(blur as f64);
        let grow = 2.0 * blur;
        rect = graphene::Rect::new(x - grow, y - grow, fw + 2.0 * grow, fh + 2.0 * grow);
    }
    match state.style.tint_color {
        Some(tint) => {
            // The mask is recorded first, then the source.
            snapshot.push_mask(gsk::MaskMode::Alpha);
            draw_picture(snapshot, texture, &rect, scale, pixelated);
            snapshot.pop();
            snapshot.append_color(&crate::decor::rgba(tint), &rect);
            snapshot.pop();
        }
        None => draw_picture(snapshot, texture, &rect, scale, pixelated),
    }
    if blur > 0.0 {
        snapshot.pop();
        snapshot.pop();
    }
}

/// Draws an image view's picture.
/// `scale`: the surface's, fractional ones included.
pub(crate) fn draw(snapshot: &gtk::Snapshot, state: &ViewState, scale: f32) {
    let Some(image) = &state.image else { return };
    let fading = image.fade.is_some();
    if let Some(placeholder) = &image.placeholder
        && (image.image.is_none() || fading)
    {
        let source = image.options.placeholder.as_ref();
        let shown = (&placeholder.texture, placeholder.natural);
        draw_one(snapshot, state, image, shown, source, scale);
    }
    let Some(picture) = &image.image else {
        return;
    };
    let texture = image
        .playback
        .as_ref()
        .map(Playback::texture)
        .unwrap_or_else(|| picture.texture.clone());
    let alpha = if fading { image.alpha } else { 1.0 };
    if alpha <= 0.0 {
        return;
    }
    if alpha < 1.0 {
        snapshot.push_opacity(alpha as f64);
    }
    let shown = (&texture, picture.natural);
    draw_one(snapshot, state, image, shown, image.source.as_ref(), scale);
    if alpha < 1.0 {
        snapshot.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_lists_the_shown_images_still_loading() {
        let _ = crate::gtk_test::run(loading_lists_the_shown_images_still_loading_inner);
    }

    fn loading_lists_the_shown_images_still_loading_inner() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        // A server that takes the request and never answers: the load
        // stays in flight.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = format!("http://{}/slow.png", listener.local_addr().unwrap());
        let _held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
        let surface = crate::gtk_test::surface();
        for id in [2, 3] {
            crate::gtk_test::apply(
                &surface,
                &[
                    MountItem::Create {
                        id,
                        kind: ViewKind::Image,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                ],
            );
        }
        let (shown, broken) = (
            crate::gtk_test::view(&surface, 2),
            crate::gtk_test::view(&surface, 3),
        );
        let source = |uri: &str| ImageSource {
            uri: uri.into(),
            ..Default::default()
        };
        let root: &gtk::Widget = surface.root.upcast_ref();
        let ctx = glib::MainContext::default();
        let iterate = || {
            let end = std::time::Instant::now() + Duration::from_millis(200);
            while std::time::Instant::now() < end {
                while ctx.iteration(false) {}
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // Waiting for its first frame, then reading.
        set(
            &surface,
            &shown,
            Some(&source(&slow)),
            ResizeMode::Contain,
            &ImageOptions::default(),
        );
        assert!(shown.state().image.as_ref().unwrap().deferred);
        assert_eq!(loading(root), std::slice::from_ref(&slow));
        iterate();
        assert!(shown.state().image.as_ref().unwrap().load.is_some());
        assert_eq!(loading(root), std::slice::from_ref(&slow));

        // A failed image is not waited for: the view shows its error.
        set(
            &surface,
            &broken,
            Some(&source("asset:/missing.png")),
            ResizeMode::Contain,
            &ImageOptions::default(),
        );
        iterate();
        let state = broken.state();
        let image = state.image.as_ref().unwrap();
        assert!(image.image.is_none() && image.load.is_none() && !image.deferred);
        drop(state);
        assert_eq!(loading(root), std::slice::from_ref(&slow));

        // Nor one out of sight.
        shown.set_visible(false);
        assert!(loading(root).is_empty());
        shown.set_visible(true);
        shown.set_child_visible(false);
        assert!(loading(root).is_empty());
    }

    #[test]
    fn deferred_source_change_and_placeholder_epoch_races() {
        let _ = crate::gtk_test::run(deferred_source_change_and_placeholder_epoch_races_inner);
    }

    fn deferred_source_change_and_placeholder_epoch_races_inner() {
        use nsh_core::{
            MountItem, ViewKind,
            image::{Budget, MemoryCache},
        };

        let surface = crate::gtk_test::surface();
        crate::gtk_test::apply(
            &surface,
            &[MountItem::Create {
                id: 2,
                kind: ViewKind::Image,
            }],
        );
        let view = crate::gtk_test::view(&surface, 2);
        let source = |uri: &str| ImageSource {
            uri: uri.into(),
            ..Default::default()
        };
        let red = decoded(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f00"/></svg>"##,
            64,
        )
        .unwrap();
        let budget = Budget::new(0);
        let cache = MemoryCache::<u8, ()>::new(&budget);
        let ctx = glib::MainContext::default();

        // 1. Replacing `src` while the view is still 0x0 (deferred) must still
        //    start loading the replacement source once the deferred idle runs.
        let replacement = ImageSource {
            uri: "data:image/svg+xml;nsh-key=race-deferred-second".into(),
            data: Some(nsh_core::ImageData::new(
                br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#0f0"/></svg>"##
                    .to_vec(),
            )),
            ..Default::default()
        };
        set(
            &surface,
            &view,
            Some(&source("asset:/deferred-first.svg")),
            ResizeMode::Contain,
            &ImageOptions::default(),
        );
        assert!(view.state().image.as_ref().unwrap().deferred);
        set(
            &surface,
            &view,
            Some(&replacement),
            ResizeMode::Contain,
            &ImageOptions::default(),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while view.state().image.as_ref().unwrap().image.is_none()
            && std::time::Instant::now() < deadline
        {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            view.state().image.as_ref().unwrap().image.is_some(),
            "deferred load must start the latest source even after src changed while 0x0"
        );

        // 2. Placeholder epoch is independent of source generation, and a late
        //    placeholder arriving during an active fade settles placeholder_load.
        view.state_mut().frame.size = nsh_core::geometry::size(Points(64.0), Points(64.0));
        let late_ph = ImageSource {
            uri: "data:image/svg+xml;nsh-key=race-late-ph".into(),
            data: Some(nsh_core::ImageData::new(
                br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#888"/></svg>"##
                    .to_vec(),
            )),
            ..Default::default()
        };
        let fade_options = ImageOptions {
            placeholder: Some(late_ph),
            fade_ms: Some(200.0),
            ..Default::default()
        };
        set(
            &surface,
            &view,
            Some(&source("asset:/slow-fade.svg")),
            ResizeMode::Contain,
            &fade_options,
        );
        let src_gen = view.state().image.as_ref().unwrap().generation;
        assert!(
            view.state()
                .image
                .as_ref()
                .unwrap()
                .placeholder_load
                .is_some()
        );
        // Changing only the placeholder bumps placeholder_epoch without invalidating source generation.
        let other_ph_options = ImageOptions {
            placeholder: Some(source("asset:/other-ph.svg")),
            fade_ms: Some(200.0),
            ..Default::default()
        };
        let ph_epoch_before = view.state().image.as_ref().unwrap().placeholder_epoch;
        set(
            &surface,
            &view,
            Some(&source("asset:/slow-fade.svg")),
            ResizeMode::Contain,
            &other_ph_options,
        );
        assert_eq!(view.state().image.as_ref().unwrap().generation, src_gen);
        assert!(view.state().image.as_ref().unwrap().placeholder_epoch > ph_epoch_before);

        // Restore the in-memory placeholder and verify late settlement during fade.
        set(
            &surface,
            &view,
            Some(&source("asset:/slow-fade-2.svg")),
            ResizeMode::Contain,
            &fade_options,
        );
        let gen2 = view.state().image.as_ref().unwrap().generation;
        loaded(
            &surface,
            &view,
            gen2,
            Ok((red, cache.insert(1, (), 16))),
            true,
        );
        assert!(view.state().image.as_ref().unwrap().fade.is_some());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while view
            .state()
            .image
            .as_ref()
            .unwrap()
            .placeholder_load
            .is_some()
            && std::time::Instant::now() < deadline
        {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
        let s = view.state();
        let img = s.image.as_ref().unwrap();
        assert!(
            img.placeholder_load.is_none(),
            "late placeholder during fade must clear placeholder_load"
        );
        assert!(
            img.placeholder.is_some(),
            "late placeholder during fade still populates the fade underlay"
        );
        drop(s);

        // 3. A failing async placeholder load also clears placeholder_load on matching epoch.
        let bad_ph = ImageSource {
            uri: "data:image/svg+xml;nsh-key=race-bad-ph".into(),
            data: Some(nsh_core::ImageData::new(b"not an image".to_vec())),
            ..Default::default()
        };
        set(
            &surface,
            &view,
            Some(&source("asset:/bad-ph-src.svg")),
            ResizeMode::Contain,
            &ImageOptions {
                placeholder: Some(bad_ph),
                ..Default::default()
            },
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while view
            .state()
            .image
            .as_ref()
            .unwrap()
            .placeholder_load
            .is_some()
            && std::time::Instant::now() < deadline
        {
            while ctx.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
        let s = view.state();
        let img = s.image.as_ref().unwrap();
        assert!(
            img.placeholder_load.is_none(),
            "failed placeholder load must clear placeholder_load"
        );
        assert!(img.placeholder.is_none());
    }

    /// An image on its way to a larger frame is sized for the frame it is
    /// heading to, checks again once when the move lands, and is not sized
    /// at all while it animates out.
    #[test]
    fn an_image_is_sized_for_where_its_move_ends() {
        use nsh_core::{
            LayoutAnimation, LayoutCurve, LayoutTransition, MountItem, ROOT_ID, ViewKind,
        };

        crate::gtk_test::run(|| {
            let surface = crate::gtk_test::surface();
            let small = crate::gtk_test::frame(0.0, 0.0, 32.0, 32.0);
            let large = crate::gtk_test::frame(0.0, 0.0, 128.0, 128.0);
            crate::gtk_test::apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Image,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: small,
                    },
                ],
            );
            let view = crate::gtk_test::view(&surface, 2);
            assert_eq!(target_size(&view), Some(small.size));

            let linear = LayoutTransition::new(LayoutCurve::Linear, 200.0);
            let animation = LayoutAnimation {
                update: Some(linear),
                delete: Some(linear),
                ..Default::default()
            };
            view.state_mut().frame = large;
            crate::transition::frame_changed(&surface, &view, small, Some(&animation));
            assert_eq!(view.state().frame, small, "the old frame shows at first");
            assert_eq!(
                target_size(&view),
                Some(large.size),
                "it is sized for the target"
            );

            assert!(!crate::transition::step_for_test(&view, 0.0));
            assert!(
                !crate::transition::step_for_test(&view, 100.0),
                "still on its way"
            );
            assert!(view.state().frame.size.width.0 < large.size.width.0);
            assert_eq!(target_size(&view), Some(large.size));
            assert!(
                crate::transition::step_for_test(&view, 1000.0),
                "the move landed"
            );
            assert_eq!(view.state().frame, large);
            assert_eq!(target_size(&view), Some(large.size));
            assert!(
                !crate::transition::step_for_test(&view, 1100.0),
                "it lands once"
            );

            assert!(crate::transition::removing(
                &surface,
                &view,
                Some(&animation)
            ));
            assert_eq!(
                target_size(&view),
                None,
                "a view animating out is not sized"
            );
        });
    }

    #[test]
    fn plays_animations() {
        let delays = [100, 50, 200];
        let mut t = Timeline::default();
        // The first step starts the clock.
        assert_eq!(t.advance(&delays, 0, 1_000_000), (false, true));
        assert_eq!(t.advance(&delays, 0, 1_099_000), (false, true));
        assert_eq!(t.advance(&delays, 0, 1_100_000), (true, true));
        assert_eq!(t.frame, 1);
        // A late step skips the frames it missed.
        assert_eq!(t.advance(&delays, 0, 1_400_000), (true, true));
        assert_eq!((t.frame, t.played), (0, 1));
        // Far behind: from now on.
        assert_eq!(t.advance(&delays, 0, 9_000_000), (true, true));
        assert_eq!((t.frame, t.due), (1, Some(9_050_000)));
    }

    #[test]
    fn stops_after_its_plays() {
        let delays = [100, 100];
        let mut t = Timeline::default();
        t.advance(&delays, 1, 0);
        assert_eq!(t.advance(&delays, 1, 100_000), (true, true));
        // The end of the only play: stays on the last frame.
        assert_eq!(t.advance(&delays, 1, 200_000), (false, false));
        assert_eq!(t.frame, 1);
        assert!(t.finished(1));
        assert_eq!(t.advance(&delays, 1, 900_000), (false, false));
        // One frame never plays.
        assert_eq!(Timeline::default().advance(&[100], 0, 0), (false, false));
    }

    const SVG_LOGO: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="24"><rect width="24" height="24" fill="#f00"/><rect x="24" width="24" height="24" fill="#00f" fill-opacity="0.5"/></svg>"##;

    /// The texture's pixels as premultiplied BGRA (Cairo's ARGB32 on a
    /// little-endian machine), row by row.
    fn pixels(texture: &gdk::Texture) -> Vec<u8> {
        let (w, h) = (texture.width() as usize, texture.height() as usize);
        let mut data = vec![0u8; w * h * 4];
        texture.download(&mut data, w * 4);
        data
    }

    /// Decodes `bytes` at their natural size (`longest` 0), or with their
    /// longest side `longest` pixels.
    fn decoded(bytes: &[u8], longest: u32) -> Result<Picture, String> {
        let natural = Natural::of(bytes);
        let longest = match (longest, natural) {
            (0, Some(n)) => Want::natural(4.0).longest(n, 1.0, None),
            _ => longest,
        };
        let target = Target {
            natural,
            longest,
            frames: Frames::All,
        };
        decode(bytes, &target)
    }

    #[test]
    fn takes_rgba_buffers_as_they_are() {
        let target = Target {
            natural: Some(Natural::Pixels(2, 1)),
            longest: 2,
            frames: Frames::First,
        };
        let picture = from_rgba((2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]), &target).unwrap();
        assert_eq!(picture.natural, Natural::Pixels(2, 1));
        // Downloaded as premultiplied BGRA.
        assert_eq!(pixels(&picture.texture), [0, 0, 255, 255, 128, 0, 0, 128]);
    }

    #[test]
    fn shrinks_rgba_buffers_shown_smaller() {
        let rgba = vec![255u8; 400 * 200 * 4];
        let target = Target {
            natural: Some(Natural::Pixels(400, 200)),
            longest: 100,
            frames: Frames::First,
        };
        let picture = from_rgba((400, 200, &rgba), &target).unwrap();
        assert_eq!(picture.natural, Natural::Pixels(400, 200));
        assert_eq!(
            (picture.texture.width(), picture.texture.height()),
            (100, 50)
        );
    }

    #[test]
    fn svg_decodes_at_its_bucket() {
        // At 4 pixels a point, the 192 px it needs round up to the 256
        // bucket.
        let picture = decoded(SVG_LOGO, 0).unwrap();
        let texture = &picture.texture;
        assert_eq!((texture.width(), texture.height()), (256, 128));
        assert_eq!(
            picture.natural,
            Natural::Vector(Size::new(Points(48.0), Points(24.0)))
        );
        let data = pixels(texture);
        let at = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 256 + x) * 4;
            data[i..i + 4].try_into().unwrap()
        };
        assert_eq!(at(10, 10), [0, 0, 255, 255]);
        let [b, g, r, a] = at(200, 64);
        assert!((127..=128).contains(&a), "alpha {a}");
        assert_eq!((b, g, r), (a, 0, 0));
        // Drawn at the size it shows at, small or large.
        let small = decoded(SVG_LOGO, 64).unwrap();
        assert_eq!((small.texture.width(), small.texture.height()), (64, 32));
        assert!(decoded(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect", 64).is_err());
    }

    #[test]
    fn bitmaps_decode_shrunk_to_their_bucket() {
        let mut png = Vec::new();
        image::RgbaImage::new(400, 300)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let full = decoded(&png, 0).unwrap();
        assert_eq!((full.texture.width(), full.texture.height()), (400, 300));
        let thumb = decoded(&png, 181).unwrap();
        assert_eq!((thumb.texture.width(), thumb.texture.height()), (181, 136));
        // It keeps its own size: what it lays out at and reports.
        assert_eq!(thumb.natural, Natural::Pixels(400, 300));
        assert_eq!(thumb.cost(), 2 * 181 * 136 * 4);
    }

    #[test]
    fn svg_size_is_in_points() {
        let picture = decoded(SVG_LOGO, 0).unwrap();
        assert_eq!(
            reported_size(picture.natural),
            size(DevicePixels(48), DevicePixels(24))
        );
        let source = ImageSource {
            uri: "asset:/logo@2x.svg".into(),
            size: None,
            scales: nsh_core::ImageScales::NONE,
            data: None,
        };
        assert_eq!(natural(picture.natural, Some(&source)), (48.0, 24.0));
        // Fractions lay out as they are; reports round them.
        let odd = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10.5" height="10"/>"#;
        let odd = decoded(odd, 0).unwrap();
        assert_eq!(natural(odd.natural, None), (10.5, 10.0));
        assert_eq!(
            reported_size(odd.natural),
            size(DevicePixels(11), DevicePixels(10))
        );
        // Bitmaps keep their pixels, over their file name's density.
        let bitmap = Picture::still(texture(image::RgbaImage::new(20, 10)));
        assert_eq!(
            reported_size(bitmap.natural),
            size(DevicePixels(20), DevicePixels(10))
        );
        assert_eq!(natural(bitmap.natural, Some(&source)), (10.0, 5.0));
    }

    #[test]
    fn svg_tints_through_alpha() {
        // `tintColor` masks the color with the texture's alpha: the shape
        // is opaque, the rest transparent.
        let icon = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8" fill="#000"/></svg>"##;
        let picture = decoded(icon, 96).unwrap();
        let data = pixels(&picture.texture);
        let alpha = |x: usize, y: usize| data[(y * 96 + x) * 4 + 3];
        assert_eq!(alpha(48, 48), 255);
        assert_eq!(alpha(2, 2), 0);
    }

    #[test]
    fn mipmaps_only_textures_much_larger_than_their_device_pixels() {
        use gsk::ScalingFilter::{Linear, Trilinear};
        // A 240pt thumbnail on a 2x screen decoded at the next bucket
        // (√2 over its 480 device pixels) stays sharp.
        assert_eq!(scaling_filter((679.0, 679.0), (240.0, 240.0), 2.0), Linear);
        assert_eq!(scaling_filter((960.0, 960.0), (240.0, 240.0), 2.0), Linear);
        assert_eq!(
            scaling_filter((961.0, 961.0), (240.0, 240.0), 2.0),
            Trilinear
        );
        // Fractional scales count their device pixels too.
        assert_eq!(scaling_filter((700.0, 700.0), (240.0, 240.0), 1.5), Linear);
        assert_eq!(
            scaling_filter((4000.0, 4000.0), (240.0, 240.0), 1.5),
            Trilinear
        );
        assert_eq!(
            scaling_filter((481.0, 481.0), (240.0, 240.0), 1.0),
            Trilinear
        );
        // A 2:1 image stretched (`fill`) into a 153×140pt square at 2x:
        // squeezed only horizontally, it stays sharp vertically.
        assert_eq!(scaling_filter((724.0, 362.0), (153.0, 140.0), 2.0), Linear);
    }

    #[test]
    fn reloads_textures_shown_larger_or_much_smaller_than_decoded() {
        // Decoded at the bucket it wants, or a little larger: kept.
        assert!(!needs_reload(724, 724));
        assert!(!needs_reload(724, 1024));
        // Decoded for a 1x surface now at 2x (or shown larger): reloads.
        assert!(needs_reload(724, 362));
        // Decoded for 2x, now at 1x: far past its pixels, reloads.
        assert!(needs_reload(362, 724));
    }

    #[test]
    fn decodes_animations() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        for (name, format) in [
            ("bounce.gif", image::ImageFormat::Gif),
            ("spinner.webp", image::ImageFormat::WebP),
        ] {
            // A WebP animates only with its decoder (the feature `webp`).
            if format == image::ImageFormat::WebP && cfg!(not(feature = "webp")) {
                continue;
            }
            let bytes = std::fs::read(dir.join(name)).unwrap();
            assert_eq!(animation::format(&bytes), Some(format));
            let picture = animation(&bytes, format, 0).unwrap().unwrap();
            let animation = picture.animation.expect(name);
            assert!(animation.len() > 1, "{name}");
            assert!(animation.delays.iter().all(|&d| d >= 20));
        }
    }

    // Without `webp` a WebP is GDK's: one frame where the system has a
    // gdk-pixbuf loader for it, else a failure naming the feature.
    #[cfg(not(feature = "webp"))]
    #[test]
    fn a_webp_is_left_to_gdk_without_the_feature() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/gallery/spinner.webp");
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(animation::format(&bytes), None);
        match decoded(&bytes, 0) {
            Ok(picture) => assert!(picture.animation.is_none()),
            Err(e) => assert!(e.contains("feature `webp`"), "{e}"),
        }
    }

    #[test]
    fn fits_images() {
        let n = (200.0, 100.0);
        let b = (100.0, 100.0);
        assert_eq!(
            fit(ResizeMode::Cover, ObjectPosition::CENTER, n, b),
            (-50.0, 0.0, 200.0, 100.0)
        );
        assert_eq!(
            fit(ResizeMode::Contain, ObjectPosition::CENTER, n, b),
            (0.0, 25.0, 100.0, 50.0)
        );
        assert_eq!(
            fit(ResizeMode::Stretch, ObjectPosition::CENTER, n, b),
            (0.0, 0.0, 100.0, 100.0)
        );
        // CSS's `object-fit: none` and `scale-down`.
        assert_eq!(
            fit(ResizeMode::Center, ObjectPosition::CENTER, n, b),
            (-50.0, 0.0, 200.0, 100.0)
        );
        assert_eq!(
            fit(ResizeMode::ScaleDown, ObjectPosition::CENTER, n, b),
            (0.0, 25.0, 100.0, 50.0)
        );
        for mode in [ResizeMode::Center, ResizeMode::ScaleDown] {
            assert_eq!(
                fit(mode, ObjectPosition::CENTER, n, (400.0, 400.0)),
                (100.0, 150.0, 200.0, 100.0)
            );
        }
        // `objectPosition`: a tall image covering its box shows its top.
        let top = ObjectPosition::parse("top").unwrap();
        assert_eq!(
            fit(ResizeMode::Cover, top, (100.0, 300.0), b),
            (0.0, 0.0, 100.0, 300.0)
        );
        let right = ObjectPosition::parse("right").unwrap();
        assert_eq!(
            fit(ResizeMode::Contain, right, (50.0, 100.0), b),
            (50.0, 0.0, 50.0, 100.0)
        );
    }

    /// The process's resident and peak memory in MiB (`VmRSS`, `VmHWM`).
    fn memory() -> (u64, u64) {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let field = |name: &str| {
            let line = status.lines().find(|l| l.starts_with(name)).unwrap();
            line.split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u64>()
                .unwrap()
                / 1024
        };
        (field("VmRSS:"), field("VmHWM:"))
    }

    /// A measurement, run by hand (`docs/dev/images.md`): a list of 1,000
    /// remote 4000×3000 JPEGs (a local server) scrolled through, 8 rows of
    /// 200×150-point thumbnails at 2× on screen (`NSH_IMAGE_ROWS`), a row
    /// every 100 ms; prints the process's memory, and the budget's once the
    /// rows on screen are all that is left of it. `NSH_IMAGE_PIPELINE=old` decodes at full size
    /// in 128 MiB of cache with the views' textures held beside it, as the
    /// Linux loader did before the shared pipeline; `NSH_IMAGE_BUDGET_MIB`
    /// sets the budget's limit.
    #[test]
    #[ignore = "a measurement: run by hand with --nocapture"]
    fn heap_while_scrolling_remote_photos() {
        use std::io::{Read as _, Write as _};
        let old = std::env::var("NSH_IMAGE_PIPELINE").is_ok_and(|v| v == "old");
        let rows: usize = std::env::var("NSH_IMAGE_ROWS").map_or(8, |v| v.parse().unwrap());
        let mut photo = image::RgbImage::new(4000, 3000);
        for (x, y, p) in photo.enumerate_pixels_mut() {
            let n = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)) >> 24;
            *p = image::Rgb([(x / 16) as u8, (y / 12) as u8, n as u8]);
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(&photo)
            .unwrap();
        drop(photo);
        let jpeg = Arc::new(jpeg);
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let body = jpeg.clone();
        std::thread::spawn(move || {
            for stream in server.incoming() {
                let (Ok(mut stream), body) = (stream, body.clone()) else {
                    continue;
                };
                std::thread::spawn(move || {
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                });
            }
        });
        let budget = if old {
            nsh_core::image::Budget::new(256 << 20)
        } else {
            nsh_core::image::budget().clone()
        };
        // `NSH_IMAGE_BUDGET_MIB`: another limit than the default.
        if let Ok(mib) = std::env::var("NSH_IMAGE_BUDGET_MIB") {
            budget.set_limit(mib.parse::<usize>().unwrap() << 20);
        }
        let images = if old {
            // Full-size textures, 128 MiB of them cached (counted twice
            // here, as a texture's GPU copy is).
            Images::new(&budget, |bytes: &ImageData, target: &Target| {
                let picture = decode(bytes, target)?;
                let cost = picture.cost();
                Ok((picture.clone(), picture.natural, cost))
            })
        } else {
            images().clone()
        };
        let thumbnail = Want {
            size: size(Points(200.0), Points(150.0)),
            scale: 2.0,
            mode: ResizeMode::Cover,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let (start, _) = memory();
        println!("JPEG {} KiB; {start} MiB resident before", jpeg.len() >> 10);
        let mut shown = std::collections::VecDeque::new();
        let (mut loaded, mut peak_used) = (0, 0);
        let began = std::time::Instant::now();
        for i in 0..1000usize {
            let want = if old { Want::natural(1.0) } else { thumbnail };
            let tx = tx.clone();
            let request = Request {
                location: nsh_core::image::loader::Location::Url(format!(
                    "http://127.0.0.1:{port}/photos/{i}.jpg"
                )),
                context: Context::default(),
                declared: None,
                want,
                frames: Frames::All,
                priority: Priority::Visible,
                progress: None,
            };
            let ticket = images.load(
                request,
                Box::new(move |r| {
                    let _ = tx.send((i, r.map(|(d, lease)| (d.value, lease))));
                }),
            );
            shown.push_back((i, ticket, None));
            // A row scrolls in every 100 ms; the one at the top scrolls out,
            // giving up its load or its lease.
            let until = std::time::Instant::now() + Duration::from_millis(100);
            while let Ok((i, result)) =
                rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
            {
                if let Some(row) = shown.iter_mut().find(|r| r.0 == i) {
                    row.2 = result.ok();
                    loaded += 1;
                }
            }
            if shown.len() > rows {
                shown.pop_front();
            }
            peak_used = peak_used.max(budget.used());
            if i % 100 == 99 {
                let (rss, _) = memory();
                println!(
                    "{:>4} rows: {rss} MiB resident, {} MiB in the budget, {loaded} shown",
                    i + 1,
                    budget.used() >> 20
                );
            }
        }
        let (rss, hwm) = memory();
        println!(
            "{} pipeline, {rows} rows: {rss} MiB resident at the end, {hwm} MiB at the peak; {} MiB at most in the budget; {loaded} of 1000 shown in {:.1?}",
            if old { "old" } else { "new" },
            peak_used >> 20,
            began.elapsed()
        );
        budget.clear();
        println!(
            "on screen alone: {} MiB in the budget, {} MiB resident",
            budget.used() >> 20,
            memory().0
        );
    }
}
