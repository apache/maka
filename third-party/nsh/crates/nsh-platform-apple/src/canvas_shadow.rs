//! Blurred canvas shadows drawn from a cache instead of blurred per draw,
//! shared by the macOS and iOS canvases.
//!
//! Core Graphics blurs a shadow on the CPU each time a shape casts one: a
//! glow (`shadowBlur`) on every note of a falling-notes view is a Gaussian
//! blur per shape per frame, on the main thread or on Core Animation's
//! drawing threads. The shapes of such a drawing repeat (the same rounded
//! rectangle at another place, frame after frame), and a shadow's coverage
//! only depends on the shape and the blur: [`fill_shadow`] blurs a shape's
//! shadow once into a small 8-bit mask and paints the shadow's color
//! through it where the shadow falls ([`fill_mask`], which converts no
//! pixels to the destination's color space and depth, where drawing a
//! colored image converts all of its pixels at each draw into Core
//! Animation's 16-bit backing stores). Shadows of every color and alpha
//! share a mask.
//!
//! A shape is the same when its path, in the context's base space (pixels)
//! and relative to the pixel its bounds start in, matches to 1/64 of a
//! pixel, and its shadow starts at the same quarter of a pixel: the image
//! is then drawn at whole pixels, at most an eighth of a pixel from where
//! Core Graphics would blur it. Core Graphics moves a shadow by its offset
//! rounded to whole device pixels, and so does the image. A blur of [`WHOLE_PIXEL_BLUR`] or more
//! keeps one image per shape, at the nearest whole pixel: half a pixel is
//! lost in a Gaussian that wide, and a shape moving by fractions of a pixel
//! (an animation at 3x) would otherwise need four images per axis.
//!
//! Shapes that differ only in the length of straight sides share an image
//! (notes of different lengths, bars of a chart). A row of a shadow only
//! depends on the shape within three deviations of the blur of it (Core
//! Graphics' deviation is half its `blur`): where a horizontal band of the
//! path is crossed by vertical lines alone, every row farther than
//! `pad = ceil(1.5 blur) + 1` pixels from both of its ends is the same.
//! Points partway along those lines (where Core Graphics starts a rounded
//! rectangle: the middle of its right side) do not split a band. Such a
//! band ([`band`]) longer than `2 pad + 1` by a whole pixel or more is
//! shortened to `2 pad + 1` and a whole number of quarters of a pixel
//! (whole pixels for wide blurs) that puts its far end within an eighth of
//! a pixel of its place, counting the start's own rounding ([`shorten`]),
//! before the path is compared and blurred, and the image is drawn in
//! slices: the rows before the band's middle row and after it at their
//! size, the middle row stretched over the rows removed. Columns crossed by
//! horizontal lines alone shorten the same way, so a rectangle or a rounded
//! one is drawn as nine slices of an image of its corners. Android's canvas
//! (`CanvasShadows.java`) keys and slices its shadows the same way.
//!
//! A banded shape's mask is put together once at each length drawn
//! ([`Exact`], its bytes copied): one mask a frame costs half what its
//! slices do. Masks
//! not drawn for [`IDLE`] go, swept as canvases draw ([`sweep`]) with
//! shadows or without, and [`trim`] empties every thread's cache under
//! memory pressure and in the background.
//!
//! When a drawing repeats more shapes than the cache holds, a miss does
//! not push out an image drawn within [`IN_USE`]: that shape blurs as
//! before, so the images kept keep hitting instead of every shape paying
//! for the blur and for an image that is gone before it is drawn again.

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use objc2_core_foundation::{
    CFData, CFRetained, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetBitsPerComponent, CGBitmapContextGetBytesPerRow,
    CGBitmapContextGetData, CGColor, CGContext, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGInterpolationQuality, CGPath, CGPathElement, CGPathElementType,
};

/// Shapes with more path elements blur as before: comparing them would cost
/// about what the blur does.
const MAX_ELEMENTS: usize = 256;
/// Images kept per thread, and their pixels: past either, the least
/// recently drawn go.
const MAX_ENTRIES: usize = 128;
const MAX_PIXELS: usize = 8 << 20;
/// Images of shortened shapes at their own lengths ([`Exact`]) kept per
/// thread, and their pixels.
const MAX_EXACT: usize = 512;
const MAX_EXACT_PIXELS: usize = 8 << 20;
/// A shadow image (of the shape with its bands shortened) larger than this
/// blurs as before (a backdrop-sized shadow is drawn once, not repeated).
const MAX_SIDE: f64 = 1024.0;
/// Blurs (in device pixels) from which the image is placed at whole pixels.
const WHOLE_PIXEL_BLUR: f64 = 24.0;
/// An image drawn this recently is in use and is not evicted for another.
const IN_USE: Duration = Duration::from_millis(250);
/// An image not drawn for this long goes: a canvas that stopped drawing
/// shadows (its glow turned off, its view gone) gives their memory back.
const IDLE: Duration = Duration::from_secs(1);
/// How often [`sweep`] looks for idle images.
const SWEEP_EVERY: Duration = Duration::from_millis(250);
/// Path coordinates are compared in these fractions of a pixel.
const UNIT: f64 = 64.0;

#[derive(PartialEq, Eq)]
struct Key {
    /// Element types and coordinates in 1/64 pixels, bands shortened.
    path: Vec<i32>,
    meta: Meta,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Meta {
    even_odd: bool,
    /// The blur in 1/16 pixels, the quarter pixel the shadow starts in and
    /// whether the path was shortened across x and across y. The colors are
    /// not in it: an image is the shadow's coverage alone, painted with
    /// the shadow's color.
    blur: i32,
    quarter: (u8, u8),
    banded: (bool, bool),
}

struct Entry {
    key: Key,
    hash: u64,
    /// Names it for its [`Exact`] images (never reused).
    id: u64,
    /// The shadow's coverage, a byte a pixel, as an image mask ([`mask`]).
    image: CFRetained<CGImage>,
    /// The column and the row (from the image's bottom) stretched over what
    /// a band lost, on the axes the path was shortened on.
    cut: [Option<u32>; 2],
    /// The image's slices, rows (bottom first) of columns, when it has a cut.
    parts: Vec<CFRetained<CGImage>>,
    pixels: usize,
    used: u64,
    used_at: Instant,
}

/// A shortened shape's mask at a length of its own, its bytes copied once
/// from its entry's ([`stretched`]): painting one mask a frame costs about
/// half what painting the slices does, the stretched ones through Core
/// Graphics' scaling path (`canvas_shadow::tests::slice_cost`). Notes keep
/// their length while they fall, so these hit frame after frame.
struct Exact {
    id: u64,
    removed: [u32; 2],
    image: CFRetained<CGImage>,
    pixels: usize,
    used: u64,
    used_at: Instant,
}

#[derive(Default)]
struct Cache {
    entries: Vec<Entry>,
    pixels: usize,
    exact: Vec<Exact>,
    exact_pixels: usize,
    clock: u64,
    next_id: u64,
    scratch: Scratch,
}

/// Buffers reused by every draw, so a hit allocates nothing.
#[derive(Default)]
struct Scratch {
    elements: Vec<Element>,
    band: BandScratch,
    key: Vec<i32>,
}

/// Every thread's cache, for [`sweep`] and [`trim`] to reach the caches
/// of threads that stopped drawing shadows (Core Animation's drawing
/// threads among them).
static CACHES: Mutex<Vec<Weak<Mutex<Cache>>>> = Mutex::new(Vec::new());

/// The thread's cache, registered in [`CACHES`]. It is the thread's own:
/// other threads only lock it to sweep or trim it.
fn registered() -> Arc<Mutex<Cache>> {
    let cache = Arc::<Mutex<Cache>>::default();
    let mut caches = lock(&CACHES);
    caches.retain(|c| c.strong_count() > 0);
    caches.push(Arc::downgrade(&cache));
    cache
}

/// `mutex` locked. A panic while it was held (in Core Graphics) leaves the
/// data usable: a cache is cleared by [`with_cache`].
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        mutex.clear_poison();
        poisoned.into_inner()
    })
}

/// Runs `f` with this thread's cache, emptied if a draw panicked into it.
fn with_cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    CACHE.with(|cache| {
        let mut guard = match cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                cache.clear_poison();
                let mut guard = poisoned.into_inner();
                *guard = Cache::default();
                guard
            }
        };
        f(&mut guard)
    })
}

/// Drops the images of every thread's cache not drawn for [`IDLE`], at most
/// every [`SWEEP_EVERY`]: canvases call it as they draw, shadows or not, so
/// images a drawing stopped using go about a second later. Cheap when it
/// is not yet time (a clock read and an atomic load).
pub fn sweep() {
    static START: OnceLock<Instant> = OnceLock::new();
    static SWEPT: AtomicU64 = AtomicU64::new(0);
    let now = Instant::now();
    let ms = now.duration_since(*START.get_or_init(|| now)).as_millis() as u64;
    let last = SWEPT.load(Ordering::Relaxed);
    if ms < last + SWEEP_EVERY.as_millis() as u64
        || SWEPT
            .compare_exchange(last, ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    for cache in live_caches() {
        // A cache in use is its thread's to sweep next time.
        if let Ok(mut cache) = cache.try_lock() {
            cache.expire(now);
        }
    }
}

/// Empties every thread's cache: under memory pressure, or with the app's
/// views out of sight.
pub fn trim() {
    for cache in live_caches() {
        *lock(&cache) = Cache::default();
    }
}

fn live_caches() -> Vec<Arc<Mutex<Cache>>> {
    lock(&CACHES).iter().filter_map(Weak::upgrade).collect()
}

thread_local! {
    static CACHE: Arc<Mutex<Cache>> = registered();
    static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Whether bands are shortened and shortened images put together at
    /// their lengths: both but in benchmarks.
    static STRATEGY: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((true, true)) };
}

/// Shortens bands and makes [`Exact`] images or not, for benchmarks;
/// clears the cache.
#[cfg(test)]
fn set_strategy(bands: bool, exact: bool) {
    STRATEGY.set((bands, exact));
    with_cache(|c| *c = Cache::default());
}

/// Turns the cache on or off on this thread (off: every shadow blurs as
/// Core Graphics does), for comparisons; clears it either way.
pub fn set_enabled(enabled: bool) {
    ENABLED.set(enabled);
    with_cache(|c| *c = Cache::default());
}

/// The shadow a fill of `path` (in the context's current user space)
/// casts, drawn into `cx` with the context's alpha, blend mode and clip:
/// `to_shadow` takes the user space to the space Core Graphics takes the
/// shadow's `blur` and `offset` in (the context's base space, or the
/// view's points in UIKit's drawing contexts), `shadow_color` is its color
/// and `shape_alpha` the alpha of the color the shape fills with, which
/// multiplies it. The mask is made in the context's device pixels (its
/// CTM). False when it
/// drew nothing and the caller blurs the shadow itself (a long path, a
/// huge shadow).
#[allow(clippy::too_many_arguments)]
pub fn fill_shadow(
    cx: &CGContext,
    path: &CGPath,
    to_shadow: CGAffineTransform,
    even_odd: bool,
    shadow_color: &CGColor,
    shape_alpha: u8,
    blur: f64,
    offset: CGSize,
) -> bool {
    if !ENABLED.get() {
        return false;
    }
    // The user space to device pixels, and the shadow's space to them.
    let to_pixels = CGContext::ctm(Some(cx));
    let Some(from_shadow) = invert(to_shadow) else {
        return false;
    };
    let k = linear(to_pixels, from_shadow);
    let blur = blur * (k.a * k.d - k.b * k.c).abs().sqrt();
    // Core Graphics moves a shadow by whole device pixels: it rounds the
    // offset (half away from zero; measured on 1x bitmap contexts, 2.5 px
    // and 0.51 px draw as 3 and 1, 0.49 px as 0, -2.5 px as -3).
    let offset = CGSize::new(
        (k.a * offset.width + k.c * offset.height).round(),
        (k.b * offset.width + k.d * offset.height).round(),
    );
    if !blur.is_finite() || !offset.width.is_finite() || !offset.height.is_finite() {
        return false;
    }
    sweep();
    with_cache(|cache| {
        let Some(shape) = Shape::new(&mut cache.scratch, path, to_pixels, offset, blur) else {
            return false;
        };
        let meta = Meta {
            even_odd,
            blur: shape.blur,
            quarter: shape.quarter,
            banded: (shape.bands[0].is_some(), shape.bands[1].is_some()),
        };
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = rustc_hash::FxHasher::default();
            cache.scratch.key.hash(&mut h);
            meta.hash(&mut h);
            h.finish()
        };
        cache.clock += 1;
        let clock = cache.clock;
        let now = Instant::now();
        let found = cache
            .entries
            .iter()
            .position(|e| e.hash == hash && e.key.meta == meta && e.key.path == cache.scratch.key);
        let index = match found {
            Some(i) => i,
            None => {
                let m = shape.margin;
                let size = (
                    (shape.size.0 + 2.0 * m + 1.0).ceil(),
                    (shape.size.1 + 2.0 * m + 1.0).ceil(),
                );
                if !admits(
                    &cache.entries,
                    cache.pixels,
                    (MAX_ENTRIES, MAX_PIXELS),
                    size.0 as usize * size.1 as usize,
                    now,
                ) {
                    return false;
                }
                let at = (
                    shape.quarter.0 as f64 / 4.0 + m - shape.origin.0,
                    shape.quarter.1 as f64 / 4.0 + m - shape.origin.1,
                );
                let Some(image) =
                    blurred(&cache.scratch.elements, &shape, at, size, even_odd, blur)
                else {
                    return false;
                };
                let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
                // The middle row (pixel) of each band, in the image.
                let cut = [0, 1].map(|axis| {
                    shape.bands[axis].map(|b| {
                        let start = b.start as f64 / UNIT + shape.quarter_at(axis) + m;
                        let middle = start + b.len as f64 / UNIT / 2.0;
                        middle.floor() as u32
                    })
                });
                let Some(parts) = slices(&image, (w as u32, h as u32), cut) else {
                    return false;
                };
                cache.next_id += 1;
                let entry = Entry {
                    key: Key {
                        path: cache.scratch.key.clone(),
                        meta,
                    },
                    hash,
                    id: cache.next_id,
                    image,
                    cut,
                    parts,
                    pixels: w * h,
                    used: clock,
                    used_at: now,
                };
                insert(
                    &mut cache.entries,
                    &mut cache.pixels,
                    (MAX_ENTRIES, MAX_PIXELS),
                    entry,
                )
            }
        };
        let e = &mut cache.entries[index];
        e.used = clock;
        e.used_at = now;
        // The shadow's color, times the alpha of the shape that casts it.
        let scaled;
        let color = if shape_alpha == 255 {
            shadow_color
        } else {
            let alpha = CGColor::alpha(Some(shadow_color)) * shape_alpha as CGFloat / 255.0;
            let Some(c) = CGColor::new_copy_with_alpha(Some(shadow_color), alpha) else {
                return false;
            };
            scaled = c;
            &*scaled
        };
        let removed = shape.bands.map(|b| b.map_or(0, |b| b.removed));
        if removed == [0, 0] {
            paint(cx, to_pixels, color, |fill| {
                fill(shape.at, (0, 0), &e.image)
            });
            return true;
        }
        let (id, image) = (e.id, &e.image);
        let size = (
            CGImage::width(Some(image)) + removed[0] as usize,
            CGImage::height(Some(image)) + removed[1] as usize,
        );
        if let Some(x) = cache
            .exact
            .iter_mut()
            .find(|x| x.id == id && x.removed == removed)
        {
            x.used = clock;
            x.used_at = now;
            paint(cx, to_pixels, color, |fill| {
                fill(shape.at, (0, 0), &x.image)
            });
            return true;
        }
        let e = &cache.entries[index];
        if STRATEGY.get().1
            && admits(
                &cache.exact,
                cache.exact_pixels,
                (MAX_EXACT, MAX_EXACT_PIXELS),
                size.0 * size.1,
                now,
            )
            && let Some(image) = stretched(e, size, removed)
        {
            paint(cx, to_pixels, color, |fill| fill(shape.at, (0, 0), &image));
            let x = Exact {
                id,
                removed,
                image,
                pixels: size.0 * size.1,
                used: clock,
                used_at: now,
            };
            insert(
                &mut cache.exact,
                &mut cache.exact_pixels,
                (MAX_EXACT, MAX_EXACT_PIXELS),
                x,
            );
            return true;
        }
        // No room: the slices, drawn at once.
        draw(cx, to_pixels, color, e, shape.at, removed);
        true
    })
}

/// `e`'s coverage at a `size` of its own, its cut rows and columns repeated
/// over the `removed` pixels, as an image mask: a copy of its bytes.
fn stretched(e: &Entry, size: (usize, usize), removed: [u32; 2]) -> Option<CFRetained<CGImage>> {
    let (w, h) = (
        CGImage::width(Some(&e.image)),
        CGImage::height(Some(&e.image)),
    );
    // The mask's own bytes (the data it was made of, not copied).
    let data = CGDataProvider::data(CGImage::data_provider(Some(&e.image)).as_deref())?;
    // SAFETY: the mask's data is immutable.
    let src = unsafe { data.as_bytes_unchecked() };
    if src.len() != w * h {
        return None;
    }
    // Where a row or column of the stretched image comes from (both from
    // the image's start, rows from its bottom): before the cut itself,
    // the cut over what was removed, the rest moved back.
    let from = |at: usize, cut: Option<u32>, removed: u32| match cut {
        Some(c) if at > c as usize + removed as usize => at - removed as usize,
        Some(c) if at > c as usize => c as usize,
        _ => at,
    };
    let mut out = Vec::with_capacity(size.0 * size.1);
    for top in 0..size.1 {
        let row = h - 1 - from(size.1 - 1 - top, e.cut[1], removed[1]);
        let row = &src[row * w..][..w];
        match e.cut[0] {
            Some(c) => {
                let c = c as usize;
                out.extend_from_slice(&row[..=c]);
                out.extend(std::iter::repeat_n(row[c], removed[0] as usize));
                out.extend_from_slice(&row[c + 1..]);
            }
            None => out.extend_from_slice(row),
        }
    }
    mask(CFData::from_bytes(&out), size.0, size.1)
}

/// Paints `color` through image masks in device pixels: `paint` calls the
/// function it is given with each mask's place (`at` plus an offset in
/// whole pixels) and mask ([`fill_mask`]).
fn paint(
    cx: &CGContext,
    to_pixels: CGAffineTransform,
    color: &CGColor,
    paint: impl FnOnce(&dyn Fn((f64, f64), (u32, u32), &CGImage)),
) {
    let c = Some(cx);
    CGContext::save_g_state(c);
    // Base space: the mask's pixels land on the context's.
    if let Some(inverse) = invert(to_pixels) {
        CGContext::concat_ctm(c, inverse);
    }
    CGContext::set_fill_color_with_color(c, Some(color));
    paint(&|at, offset, mask| {
        let rect = CGRect::new(
            CGPoint::new(at.0 + offset.0 as f64, at.1 + offset.1 as f64),
            CGSize::new(
                CGImage::width(Some(mask)) as f64,
                CGImage::height(Some(mask)) as f64,
            ),
        );
        fill_mask(cx, rect, mask);
    });
    CGContext::restore_g_state(c);
}

/// Paints the fill color through `mask` over `rect`. A mask's coverage is
/// never color converted, where a colored image is converted, all its
/// pixels at each draw, into a context of another color space and depth
/// (Core Animation's backing stores are 16-bit in the display's space: four
/// times the cost of an 8-bit sRGB bitmap, `canvas_shadow::tests::dest_cost`).
///
/// Into a bitmap (an offscreen canvas, a tile) a clip to the mask and a fill
/// of its rectangle cost least, about what a colored image does in 8-bit
/// sRGB. Into the display list a layer that draws asynchronously records,
/// which Core Animation's accelerated renderer plays, each clip and fill
/// becomes a render pass of its own: drawing the mask as an image costs
/// about what a colored image does there, where 160 clips took a frame
/// six times as long (measured through a window's `CALayer`; the context
/// of a layer that draws synchronously is no bitmap either, and there the
/// mask drawn as an image costs 1.4 times a clip and fill and 0.6 times a
/// colored image).
fn fill_mask(cx: &CGContext, rect: CGRect, mask: &CGImage) {
    let c = Some(cx);
    #[cfg(test)]
    let bitmap = !tests::MASKS_AS_IMAGES.get();
    #[cfg(not(test))]
    let bitmap = true;
    if bitmap && CGBitmapContextGetBitsPerComponent(c) > 0 {
        CGContext::save_g_state(c);
        CGContext::clip_to_mask(c, rect, Some(mask));
        CGContext::fill_rect(c, rect);
        CGContext::restore_g_state(c);
    } else {
        CGContext::draw_image(c, rect, Some(mask));
    }
}

/// `data` (`w` × `h` bytes of coverage, rows top first) as an image mask:
/// it paints in proportion to the bytes.
fn mask(data: CFRetained<CFData>, w: usize, h: usize) -> Option<CFRetained<CGImage>> {
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // A mask paints where its samples are 0; the decode array turns that
    // around, so it paints in proportion to the coverage.
    let decode: [CGFloat; 2] = [1.0, 0.0];
    // SAFETY: 8-bit samples, one a pixel, `w` a row, from a provider of
    // `w * h` bytes; the decode array has the two values one component
    // takes.
    unsafe { CGImage::mask_create(w, h, 8, 8, w, Some(&provider), decode.as_ptr(), false) }
}

/// How far past a shape its shadow image reaches for a blur: three
/// deviations (half the blur each) and two pixels of room.
///
/// Core Graphics' shadow reaches less (measured: a rectangle's shadow ends
/// within a pixel of `blur` past it, and the rows beside a straight side
/// repeat from about `blur` + 1 pixels past its corners, for blurs from 4
/// to 48 pixels).
fn margin(blur: f64) -> f64 {
    (blur * 1.5).ceil() + 2.0
}

/// The whole pixel at or below `at` and the quarter of a pixel past it,
/// in `steps` per pixel (4, or 1 for whole pixels), rounded to the nearest
/// step: a start rounded up to the next pixel is that pixel's step 0.
fn phase(at: f64, steps: f64) -> (f64, u8) {
    let floor = at.floor();
    let step = ((at - floor) * steps).round();
    if step >= steps {
        (floor + 1.0, 0)
    } else {
        (floor, (step * 4.0 / steps) as u8)
    }
}

/// A path element in device pixels.
#[derive(Clone, Copy)]
struct Element {
    kind: CGPathElementType,
    points: [CGPoint; 3],
}

impl Element {
    fn points(&self) -> &[CGPoint] {
        let n = match self.kind {
            CGPathElementType::MoveToPoint | CGPathElementType::AddLineToPoint => 1,
            CGPathElementType::AddQuadCurveToPoint => 2,
            CGPathElementType::AddCurveToPoint => 3,
            _ => 0,
        };
        &self.points[..n]
    }
}

/// A band of a path to shorten, along one axis, in 1/64 pixels from the
/// path's bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Band {
    /// Where it starts and ends (coordinates of points). Points between
    /// them (along straight sides) move to its start.
    start: i32,
    end: i32,
    /// Its length once shortened.
    len: i32,
    /// How far the points past it move back.
    shift: i32,
    /// The whole pixels the middle row is stretched over (about `shift`).
    removed: u32,
}

/// A path's shape, as the cache compares and draws it.
struct Shape {
    /// The start of its bounds, in device pixels, and their size with the
    /// bands shortened.
    origin: (f64, f64),
    size: (f64, f64),
    /// The blur in 1/16 pixels and the image's margin for it.
    blur: i32,
    margin: f64,
    /// The quarter pixel the shadow starts in, and the pixel the image of
    /// it is drawn from (the shadow's start less the margin).
    quarter: (u8, u8),
    at: (f64, f64),
    /// The bands shortened across x (columns) and across y (rows).
    bands: [Option<Band>; 2],
}

impl Shape {
    /// The shape of `path` (in user space) for a shadow cast `offset`
    /// device pixels away with a `blur` of device pixels: its elements in
    /// device pixels go to `scratch.elements` and the key's path to
    /// `scratch.key`. None for a path too long or too large.
    fn new(
        scratch: &mut Scratch,
        path: &CGPath,
        to_pixels: CGAffineTransform,
        offset: CGSize,
        blur: f64,
    ) -> Option<Self> {
        if !walk(path, to_pixels, &mut scratch.elements) {
            return None;
        }
        let elements = &scratch.elements;
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in elements.iter().flat_map(|e| e.points()) {
            lo = [lo[0].min(p.x), lo[1].min(p.y)];
            hi = [hi[0].max(p.x), hi[1].max(p.y)];
        }
        if !(lo[0].is_finite() && lo[1].is_finite() && hi[0].is_finite() && hi[1].is_finite()) {
            return None;
        }
        let blur_q = (blur * 16.0).round() as i32;
        let margin = margin(blur_q as f64 / 16.0);
        let steps = if blur >= WHOLE_PIXEL_BLUR { 1.0 } else { 4.0 };
        // A band is shortened to this, so its middle row is farther than
        // the blur reaches (three deviations, `margin` less its room of
        // two pixels, and a pixel) from both of its ends.
        let pad = margin - 1.0;
        let min_len = ((2.0 * pad + 1.0) * UNIT) as i32;
        let mut quarter = [0u8; 2];
        let mut at = [0.0; 2];
        let mut bands = [None; 2];
        let mut size = [0.0; 2];
        let shadow_at = [lo[0] + offset.width, lo[1] + offset.height];
        for axis in 0..2 {
            let (pixel, q) = phase(shadow_at[axis], steps);
            quarter[axis] = q;
            at[axis] = pixel - margin;
            // What the image's start misses the shadow's by, counted in the
            // band's far end for quarter steps: a sharp shadow shows the two
            // roundings added up (10 levels off for a 3 px blur, 8 counted).
            // Whole pixels (wide blurs) do not count it: the far end of a
            // falling note would then alternate between two lengths, two
            // images, and a wide blur does not show the half pixel (the
            // same 4 levels at most for a 30 px blur either way).
            let error = if steps == 4.0 {
                ((shadow_at[axis] - pixel - q as f64 / 4.0) * UNIT).round() as i32
            } else {
                0
            };
            // A shape shorter than a band holds none.
            let found = if STRATEGY.get().0 && (hi[axis] - lo[axis]) * UNIT >= min_len as f64 {
                band(elements, lo, axis, min_len, &mut scratch.band)
            } else {
                None
            };
            bands[axis] =
                found.and_then(|(start, end)| shorten(start, end, min_len, error, steps as i32));
            size[axis] = hi[axis] - lo[axis] - bands[axis].map_or(0.0, |b| b.shift as f64 / UNIT);
            if size[axis] + 2.0 * margin + 1.0 > MAX_SIDE {
                return None;
            }
        }
        let key = &mut scratch.key;
        key.clear();
        for e in elements {
            key.push(e.kind.0);
            for p in e.points() {
                for axis in 0..2 {
                    key.push(shifted(units(coord(p, axis), lo[axis]), bands[axis]));
                }
            }
        }
        Some(Self {
            origin: (lo[0], lo[1]),
            size: (size[0], size[1]),
            blur: blur_q,
            margin,
            quarter: (quarter[0], quarter[1]),
            at: (at[0], at[1]),
            bands,
        })
    }

    fn quarter_at(&self, axis: usize) -> f64 {
        [self.quarter.0, self.quarter.1][axis] as f64 / 4.0
    }

    /// A device point of the path, its bands shortened.
    fn canonical(&self, p: CGPoint) -> CGPoint {
        let origin = [self.origin.0, self.origin.1];
        let [x, y] = [0, 1].map(|axis| {
            let v = coord(&p, axis);
            match self.bands[axis] {
                Some(b) if units(v, origin[axis]) >= b.end => v - b.shift as f64 / UNIT,
                Some(b) if units(v, origin[axis]) > b.start => origin[axis] + b.start as f64 / UNIT,
                _ => v,
            }
        });
        CGPoint::new(x, y)
    }
}

fn coord(p: &CGPoint, axis: usize) -> f64 {
    if axis == 0 { p.x } else { p.y }
}

/// `v` from `origin`, in 1/64 pixels.
fn units(v: f64, origin: f64) -> i32 {
    ((v - origin) * UNIT).round() as i32
}

/// `v` (in 1/64 pixels) moved back past a shortened band.
fn shifted(v: i32, band: Option<Band>) -> i32 {
    match band {
        Some(b) if v >= b.end => v - b.shift,
        Some(b) if v > b.start => b.start,
        _ => v,
    }
}

/// The longest stretch, at least `min_len` long, along `axis` (0 for x;
/// coordinates in 1/64 pixels from `origin`) through which the path's
/// cross-section stays the same, so its shadow's does but near the ends:
/// its start and end.
///
/// The gaps between the distinct coordinates of `elements`' points
/// (control points included) are its pieces. A gap counts when only
/// straight lines across it span it, each keeping its other coordinate;
/// closing lines count, the implicit ones of open subpaths too (a fill
/// closes them), and a curve or a slanted line over a gap rules it out.
/// Neighboring gaps join when the same lines (place and direction) cross
/// both and no other segment touches the coordinate between them: a point
/// partway along a straight side (where Core Graphics starts a rounded
/// rectangle, or two lines meet in one) does not split it.
fn band(
    elements: &[Element],
    origin: [f64; 2],
    axis: usize,
    min_len: i32,
    scratch: &mut BandScratch,
) -> Option<(i32, i32)> {
    let BandScratch {
        values,
        segments: segs,
        crossing,
        previous,
    } = scratch;
    let other = 1 - axis;
    // The places gaps start and end: the ends of every segment's extent
    // along the axis and the starts of subpaths (a point alone), sorted
    // and distinct. A curve's control points within its extent would only
    // split gaps it spans, which no band holds. A handful of values, each
    // inserted in place: no sort.
    values.clear();
    let mut add = |v: i32| {
        if let Err(at) = values.binary_search(&v) {
            values.insert(at, v);
        }
    };
    for e in elements {
        if e.kind == CGPathElementType::MoveToPoint {
            add(units(coord(&e.points[0], axis), origin[axis]));
        }
    }
    segs.clear();
    segments(elements, |line, points| {
        let along = |p: &CGPoint| units(coord(p, axis), origin[axis]);
        let across = |p: &CGPoint| units(coord(p, other), origin[other]);
        let (lo, hi) = points
            .iter()
            .map(along)
            .fold((i32::MAX, i32::MIN), |(l, h), v| (l.min(v), h.max(v)));
        let straight = line && across(&points[0]) == across(&points[1]);
        add(lo);
        add(hi);
        segs.push(Segment {
            lo,
            hi,
            straight,
            across: across(&points[0]),
            direction: (along(&points[1]) - along(&points[0])).signum(),
        });
        true
    });
    if values.last()? - values.first()? < min_len {
        return None;
    }
    let mut best: Option<(i32, i32)> = None;
    let mut run: Option<i32> = None;
    for pair in values.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        // The straight lines across that span the gap (their place and
        // direction, sorted); a curve or a slanted line over it rules it
        // out.
        crossing.clear();
        let mut straight = true;
        for g in segs.iter().filter(|g| g.lo <= start && g.hi >= end) {
            if !g.straight {
                straight = false;
                break;
            }
            crossing.push((g.across, g.direction));
        }
        if !straight {
            run = None;
            continue;
        }
        crossing.sort_unstable();
        // Whether a segment other than a straight line across reaches the
        // coordinate between this gap and the last.
        let touched = || {
            segs.iter()
                .any(|g| !g.straight && g.lo <= start && g.hi >= start)
        };
        run = match run {
            Some(from) if crossing == previous && !touched() => Some(from),
            _ => Some(start),
        };
        std::mem::swap(crossing, previous);
        let from = run.unwrap_or(start);
        if end - from >= min_len && best.is_none_or(|(s, e)| end - from > e - s) {
            best = Some((from, end));
        }
    }
    best
}

/// A segment of a path as [`band`] reads it along an axis: the range of its
/// points along it (1/64 pixels), whether it is a straight line across it
/// (keeping its other coordinate), that coordinate and its direction.
struct Segment {
    lo: i32,
    hi: i32,
    straight: bool,
    across: i32,
    direction: i32,
}

/// Buffers [`band`] reuses.
#[derive(Default)]
struct BandScratch {
    values: Vec<i32>,
    segments: Vec<Segment>,
    crossing: Vec<(i32, i32)>,
    previous: Vec<(i32, i32)>,
}

/// Calls `visit` with each segment of `elements` (whether it is a straight
/// line, and its start, control points and end) until it returns false,
/// closing every subpath.
fn segments(elements: &[Element], mut visit: impl FnMut(bool, &[CGPoint]) -> bool) {
    let mut start = CGPoint::ZERO;
    let mut current = CGPoint::ZERO;
    let mut open = false;
    for e in elements {
        let mut points = [current; 4];
        match e.kind {
            CGPathElementType::MoveToPoint => {
                if open && !visit(true, &[current, start]) {
                    return;
                }
                open = false;
                start = e.points[0];
                current = start;
            }
            CGPathElementType::CloseSubpath => {
                if !visit(true, &[current, start]) {
                    return;
                }
                open = false;
                current = start;
            }
            _ => {
                let p = e.points();
                points[1..=p.len()].copy_from_slice(p);
                let line = e.kind == CGPathElementType::AddLineToPoint;
                if !visit(line, &points[..=p.len()]) {
                    return;
                }
                open = true;
                current = p[p.len() - 1];
            }
        }
    }
    if open {
        visit(true, &[current, start]);
    }
}

/// A band from `start` to `end` (1/64 pixels) shortened to `min_len` and
/// less than a pixel, losing whole pixels, for an image drawn with its
/// start `error` (1/64 pixels) short of the shadow's: what the band keeps
/// past `min_len` is a whole number of steps (of `steps` per pixel, rounded
/// half to even) that lands the band's far end, `error` included, within
/// half a step of where it is. None when it loses no whole pixel.
///
/// Rounding the far end on its own (ignoring `error`) would add the start's
/// rounding to it: up to a quarter of a pixel off with quarter steps, which
/// a sharp shadow (a blur of 3 px) shows along the whole far edge.
fn shorten(start: i32, end: i32, min_len: i32, error: i32, steps: i32) -> Option<Band> {
    let unit = UNIT as i32;
    let excess = end - start - min_len;
    let target = excess + error;
    let mut removed = target.div_euclid(unit);
    // The rest in steps, rounded half to even.
    let scaled = (target - removed * unit) * steps;
    let (mut kept, rest) = (scaled / unit, scaled % unit);
    if rest * 2 > unit || (rest * 2 == unit && kept % 2 == 1) {
        kept += 1;
    }
    if kept >= steps {
        removed += 1;
        kept = 0;
    }
    let kept = kept * unit / steps;
    (removed >= 1).then_some(Band {
        start,
        end,
        len: min_len + kept,
        shift: excess - kept,
        removed: removed as u32,
    })
}

impl Cache {
    /// Drops the images not drawn since [`IDLE`] before `now`.
    fn expire(&mut self, now: Instant) {
        let idle = |at: Instant| now.saturating_duration_since(at) >= IDLE;
        let pixels = &mut self.pixels;
        self.entries.retain(|e| {
            let keep = !idle(e.used_at);
            if !keep {
                *pixels -= e.pixels;
            }
            keep
        });
        let pixels = &mut self.exact_pixels;
        self.exact.retain(|x| {
            let keep = !idle(x.used_at);
            if !keep {
                *pixels -= x.pixels;
            }
            keep
        });
    }
}

/// What the eviction policy reads of a cached image.
trait Aged {
    fn pixels(&self) -> usize;
    fn used(&self) -> u64;
    fn used_at(&self) -> Instant;
}

impl Aged for Entry {
    fn pixels(&self) -> usize {
        self.pixels
    }
    fn used(&self) -> u64 {
        self.used
    }
    fn used_at(&self) -> Instant {
        self.used_at
    }
}

impl Aged for Exact {
    fn pixels(&self) -> usize {
        self.pixels
    }
    fn used(&self) -> u64 {
        self.used
    }
    fn used_at(&self) -> Instant {
        self.used_at
    }
}

/// Whether an image of `pixels` may join `entries` (holding `total` pixels)
/// within `max` images and pixels: it fits, or the images it would push out
/// (least recently drawn first) are all out of use.
fn admits<T: Aged>(
    entries: &[T],
    total: usize,
    max: (usize, usize),
    pixels: usize,
    now: Instant,
) -> bool {
    let (mut count, mut total) = (entries.len() + 1, total + pixels);
    if count <= max.0 && total <= max.1 {
        return true;
    }
    let mut order: Vec<&T> = entries.iter().collect();
    order.sort_unstable_by_key(|e| e.used());
    for e in order {
        if now.duration_since(e.used_at()) < IN_USE {
            return false;
        }
        count -= 1;
        total -= e.pixels();
        if count <= max.0 && total <= max.1 {
            return true;
        }
    }
    false
}

/// Adds `entry` to `entries` (holding `total` pixels), evicting the least
/// recently drawn past `max` images and pixels; where it went.
fn insert<T: Aged>(
    entries: &mut Vec<T>,
    total: &mut usize,
    max: (usize, usize),
    entry: T,
) -> usize {
    *total += entry.pixels();
    entries.push(entry);
    let mut at = entries.len() - 1;
    while entries.len() > max.0 || *total > max.1 {
        let Some((i, _)) = entries
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != at)
            .min_by_key(|(_, e)| e.used())
        else {
            break;
        };
        let e = entries.swap_remove(i);
        *total -= e.pixels();
        if at == entries.len() {
            at = i;
        }
    }
    at
}

/// `path`'s elements in device pixels (through `to_pixels`) into `out`;
/// false past [`MAX_ELEMENTS`].
fn walk(path: &CGPath, to_pixels: CGAffineTransform, out: &mut Vec<Element>) -> bool {
    struct Walk<'a> {
        out: &'a mut Vec<Element>,
        count: usize,
        m: CGAffineTransform,
    }
    unsafe extern "C-unwind" fn visit(info: *mut c_void, element: NonNull<CGPathElement>) {
        // SAFETY: `info` is the `Walk` passed below, alive through the call.
        let walk = unsafe { &mut *info.cast::<Walk<'_>>() };
        walk.count += 1;
        if walk.count > MAX_ELEMENTS {
            return;
        }
        // SAFETY: Core Graphics passes a valid element, its points as many
        // as its type has.
        let element = unsafe { element.as_ref() };
        let mut e = Element {
            kind: element.r#type,
            points: [CGPoint::ZERO; 3],
        };
        let n = e.points().len();
        let m = walk.m;
        for (i, slot) in e.points[..n].iter_mut().enumerate() {
            // SAFETY: within the element's points.
            let p = unsafe { *element.points.as_ptr().add(i) };
            *slot = CGPoint::new(m.a * p.x + m.c * p.y + m.tx, m.b * p.x + m.d * p.y + m.ty);
        }
        walk.out.push(e);
    }
    out.clear();
    let mut walk = Walk {
        out,
        count: 0,
        m: to_pixels,
    };
    // SAFETY: `visit` reads `walk` only during the call.
    unsafe { CGPath::apply(Some(path), (&raw mut walk).cast(), Some(visit)) };
    walk.count <= MAX_ELEMENTS
}

/// The shadow of filling `elements` (device pixels) with `shape`'s bands
/// shortened, moved by `at`, alone in a `size` pixel image.
#[allow(clippy::too_many_arguments)]
fn blurred(
    elements: &[Element],
    shape: &Shape,
    at: (f64, f64),
    size: (f64, f64),
    even_odd: bool,
    blur: f64,
) -> Option<CFRetained<CGImage>> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    // SAFETY: a null data pointer makes Core Graphics allocate the bitmap:
    // 8-bit alpha alone, no color space.
    let cx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w,
            h,
            8,
            w,
            None,
            CGImageAlphaInfo::Only.0,
        )
    }?;
    let c = Some(&*cx);
    // The shape is filled left of the image, its shadow cast back onto it:
    // the image holds the shadow's coverage alone, which the shadow's color
    // and the shape's alpha multiply as they draw.
    let opaque = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
    let away = size.0 + 4.0 * blur + 16.0;
    CGContext::set_shadow_with_color(c, CGSize::new(away, 0.0), blur, Some(&opaque));
    CGContext::translate_ctm(c, at.0 - away, at.1);
    CGContext::set_fill_color_with_color(c, Some(&opaque));
    CGContext::begin_path(c);
    for e in elements {
        let mut p = [CGPoint::ZERO; 3];
        for (slot, point) in p.iter_mut().zip(e.points()) {
            *slot = shape.canonical(*point);
        }
        match e.kind {
            CGPathElementType::MoveToPoint => CGContext::move_to_point(c, p[0].x, p[0].y),
            CGPathElementType::AddLineToPoint => CGContext::add_line_to_point(c, p[0].x, p[0].y),
            CGPathElementType::AddQuadCurveToPoint => {
                CGContext::add_quad_curve_to_point(c, p[0].x, p[0].y, p[1].x, p[1].y)
            }
            CGPathElementType::AddCurveToPoint => {
                CGContext::add_curve_to_point(c, p[0].x, p[0].y, p[1].x, p[1].y, p[2].x, p[2].y)
            }
            _ => CGContext::close_path(c),
        }
    }
    if even_odd {
        CGContext::eo_fill_path(c);
    } else {
        CGContext::fill_path(c);
    }
    let row = CGBitmapContextGetBytesPerRow(c);
    let pixels = CGBitmapContextGetData(c) as *const u8;
    if pixels.is_null() || row < w {
        return None;
    }
    // SAFETY: the context's `h` rows of `row` bytes, drawn.
    let pixels = unsafe { std::slice::from_raw_parts(pixels, row * h) };
    let data = if row == w {
        CFData::from_bytes(pixels)
    } else {
        let tight: Vec<u8> = pixels.chunks(row).flat_map(|r| &r[..w]).copied().collect();
        CFData::from_bytes(&tight)
    };
    mask(data, w, h)
}

/// The spans an axis of an image `len` pixels long is drawn in, cut at
/// `cut` with `removed` pixels added there: (start, length) in the image
/// and (start, length) drawn, for one span or three.
fn spans(len: u32, cut: Option<u32>, removed: u32) -> ([[u32; 4]; 3], usize) {
    match cut {
        Some(c) => (
            [
                [0, c, 0, c],
                [c, 1, c, 1 + removed],
                [c + 1, len - c - 1, c + 1 + removed, len - c - 1],
            ],
            3,
        ),
        None => ([[0, len, 0, len], [0; 4], [0; 4]], 1),
    }
}

/// `image`'s slices for `cut`s (column, row from the bottom), rows from
/// the bottom of columns from the left; none when it is not cut.
fn slices(
    image: &CGImage,
    size: (u32, u32),
    cut: [Option<u32>; 2],
) -> Option<Vec<CFRetained<CGImage>>> {
    if cut == [None, None] {
        return Some(Vec::new());
    }
    if cut[0].is_some_and(|c| c + 1 >= size.0) || cut[1].is_some_and(|c| c + 1 >= size.1) {
        return None;
    }
    let (xs, nx) = spans(size.0, cut[0], 0);
    let (ys, ny) = spans(size.1, cut[1], 0);
    let mut parts = Vec::with_capacity(nx * ny);
    for y in &ys[..ny] {
        for x in &xs[..nx] {
            // Image rects run down from its top row.
            let top = size.1 - y[0] - y[1];
            let rect = CGRect::new(
                CGPoint::new(x[0] as f64, top as f64),
                CGSize::new(x[1] as f64, y[1] as f64),
            );
            parts.push(CGImage::with_image_in_rect(Some(image), rect)?);
        }
    }
    Some(parts)
}

/// Draws `e`'s slices with its cut rows and columns stretched over the
/// `removed` pixels, in `color`: what an image of that length shows, at
/// once, when no [`Exact`] image fits.
fn draw(
    cx: &CGContext,
    to_pixels: CGAffineTransform,
    color: &CGColor,
    e: &Entry,
    at: (f64, f64),
    removed: [u32; 2],
) {
    let (w, h) = (
        CGImage::width(Some(&e.image)) as u32,
        CGImage::height(Some(&e.image)) as u32,
    );
    if e.parts.is_empty() {
        paint(cx, to_pixels, color, |fill| fill(at, (0, 0), &e.image));
        return;
    }
    let c = Some(cx);
    CGContext::save_g_state(c);
    // Base space: the slices' pixels land on the context's.
    if let Some(inverse) = invert(to_pixels) {
        CGContext::concat_ctm(c, inverse);
    }
    CGContext::set_fill_color_with_color(c, Some(color));
    // Every slice lands on whole pixels, the stretched ones repeating their
    // one row or column: no slice blends into another.
    CGContext::set_interpolation_quality(c, CGInterpolationQuality::None);
    let (xs, nx) = spans(w, e.cut[0], removed[0]);
    let (ys, ny) = spans(h, e.cut[1], removed[1]);
    let mut parts = e.parts.iter();
    for y in &ys[..ny] {
        for x in &xs[..nx] {
            if let Some(part) = parts.next() {
                let rect = CGRect::new(
                    CGPoint::new(at.0 + x[2] as f64, at.1 + y[2] as f64),
                    CGSize::new(x[3] as f64, y[3] as f64),
                );
                fill_mask(cx, rect, part);
            }
        }
    }
    CGContext::restore_g_state(c);
}

/// The linear part of `outer` after `inner`.
fn linear(outer: CGAffineTransform, inner: CGAffineTransform) -> CGAffineTransform {
    CGAffineTransform {
        a: outer.a * inner.a + outer.c * inner.b,
        b: outer.b * inner.a + outer.d * inner.b,
        c: outer.a * inner.c + outer.c * inner.d,
        d: outer.b * inner.c + outer.d * inner.d,
        tx: 0.0,
        ty: 0.0,
    }
}

fn invert(m: CGAffineTransform) -> Option<CGAffineTransform> {
    let det = m.a * m.d - m.b * m.c;
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    Some(CGAffineTransform {
        a: m.d / det,
        b: -m.b / det,
        c: -m.c / det,
        d: m.a / det,
        tx: (m.c * m.ty - m.d * m.tx) / det,
        ty: (m.b * m.tx - m.a * m.ty) / det,
    })
}

#[cfg(test)]
mod tests {
    use objc2_core_graphics::{CGBitmapContextCreateImage, CGMutablePath};

    use super::*;
    use crate::canvas_image::bitmap_context;

    const IDENTITY: CGAffineTransform = CGAffineTransform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    fn round_rect(x: f64, y: f64, w: f64, h: f64, r: f64) -> CFRetained<CGPath> {
        let rect = CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
        // SAFETY: a null transform.
        unsafe { CGPath::with_rounded_rect(rect, r, r, std::ptr::null()) }
    }

    /// A rectangle whose right side bulges out by `bulge` (a curve).
    fn bulging(h: f64, bulge: f64) -> CFRetained<CGMutablePath> {
        let p = CGMutablePath::new();
        let m = std::ptr::null();
        // SAFETY: a null transform.
        unsafe {
            CGMutablePath::move_to_point(Some(&p), m, 0.0, 0.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 40.0, 0.0);
            CGMutablePath::add_curve_to_point(
                Some(&p),
                m,
                40.0 + bulge,
                h / 3.0,
                40.0 + bulge,
                2.0 * h / 3.0,
                40.0,
                h,
            );
            CGMutablePath::add_line_to_point(Some(&p), m, 0.0, h);
        }
        CGMutablePath::close_subpath(Some(&p));
        p
    }

    fn shape(scratch: &mut Scratch, path: &CGPath, blur: f64) -> Option<Shape> {
        Shape::new(scratch, path, IDENTITY, CGSize::new(0.0, 0.0), blur)
    }

    #[test]
    fn shortening_keeps_whole_pixels_and_the_far_ends_quarter() {
        let min = 21 * 64;
        // 3.3 px over: 3 px go, 0.3 rounds to a quarter.
        let b = shorten(10, 10 + min + 3 * 64 + 19, min, 0, 4).unwrap();
        assert_eq!((b.removed, b.len, b.shift), (3, min + 16, 3 * 64 + 3));
        // An image drawn 10/64 px short of the shadow: the far end lands
        // within a step of its place (3 px less 179/64 px, 3/64 px off).
        let b = shorten(10, 10 + min + 3 * 64 + 19, min, 10, 4).unwrap();
        assert_eq!((b.removed, b.len, b.shift), (3, min + 32, 179));
        // 2.9 px over: rounds up to 3 whole pixels.
        let b = shorten(0, min + 2 * 64 + 58, min, 0, 4).unwrap();
        assert_eq!((b.removed, b.len, b.shift), (3, min, 3 * 64 - 6));
        // An eighth rounds half to even: down from 0, up from 1 quarter.
        assert_eq!(shorten(0, min + 64 + 8, min, 0, 4).unwrap().len, min);
        assert_eq!(shorten(0, min + 64 + 24, min, 0, 4).unwrap().len, min + 32);
        // Whole pixels for wide blurs.
        let b = shorten(0, min + 5 * 64 + 40, min, 0, 1).unwrap();
        assert_eq!((b.removed, b.len, b.shift), (6, min, 5 * 64 + 40));
        // Less than a pixel over: kept as it is.
        assert_eq!(shorten(0, min + 30, min, 0, 4), None);
        assert_eq!(shorten(0, min - 1, min, 0, 4), None);
    }

    #[test]
    fn rounded_rectangles_of_other_lengths_share_a_key() {
        let mut scratch = Scratch::default();
        let a = shape(&mut scratch, &round_rect(10.0, 20.0, 20.0, 100.0, 6.0), 4.0).unwrap();
        let key = scratch.key.clone();
        let b = shape(&mut scratch, &round_rect(10.0, 20.0, 20.0, 357.0, 6.0), 4.0).unwrap();
        assert_eq!(key, scratch.key);
        // Columns: 20 - 12 px of straight top and bottom, shorter than
        // 2 pad + 1 = 2 * 7 + 1; rows: the sides between the corners.
        assert_eq!(a.bands[0], None);
        let (ra, rb) = (a.bands[1].unwrap(), b.bands[1].unwrap());
        assert_eq!(
            (ra.start, ra.len, ra.shift),
            (rb.start, rb.len, rb.shift - 257 * 64)
        );
        assert_eq!(rb.removed - ra.removed, 257);
        assert!((a.size.0 - b.size.0).abs() < 1e-9 && (a.size.1 - b.size.1).abs() < 1e-9);
        // A wider one shortens across too, to the same key.
        let c = shape(
            &mut scratch,
            &round_rect(10.0, 20.0, 300.0, 200.0, 6.0),
            4.0,
        )
        .unwrap();
        let wide = scratch.key.clone();
        shape(&mut scratch, &round_rect(10.0, 20.0, 120.5, 90.0, 6.0), 4.0).unwrap();
        assert!(c.bands[0].is_some() && c.bands[1].is_some());
        assert_eq!(wide.len(), scratch.key.len());
        assert_ne!(wide, scratch.key, "120.5 keeps its half pixel");
        shape(&mut scratch, &round_rect(10.0, 20.0, 120.0, 90.0, 6.0), 4.0).unwrap();
        assert_eq!(wide, scratch.key);
    }

    #[test]
    fn curves_and_slanted_lines_over_a_gap_are_no_band() {
        let mut scratch = Scratch::default();
        // The curved side spans every row between the rectangle's ends.
        let s = shape(&mut scratch, &bulging(300.0, 10.0), 4.0).unwrap();
        assert_eq!(s.bands[1], None);
        // Its top and bottom still are straight across.
        let s = shape(&mut scratch, &bulging(300.0, 0.0), 4.0).unwrap();
        assert!(s.bands[1].is_none(), "control points on the side split it");
        // A trapezoid: its slanted side crosses every row.
        let p = CGMutablePath::new();
        // SAFETY: a null transform.
        unsafe {
            let m = std::ptr::null();
            CGMutablePath::move_to_point(Some(&p), m, 0.0, 0.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 40.0, 0.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 45.0, 300.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 0.0, 300.0);
        }
        let s = shape(&mut scratch, &p, 4.0).unwrap();
        assert_eq!(s.bands[1], None);
        // Its open subpath closes with a vertical line: a rectangle.
        let p = CGMutablePath::new();
        // SAFETY: a null transform.
        unsafe {
            let m = std::ptr::null();
            CGMutablePath::move_to_point(Some(&p), m, 0.0, 0.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 40.0, 0.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 40.0, 300.0);
            CGMutablePath::add_line_to_point(Some(&p), m, 0.0, 300.0);
        }
        let s = shape(&mut scratch, &p, 4.0).unwrap();
        assert!(s.bands[1].is_some());
        // An ellipse is all curves.
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 400.0));
        // SAFETY: a null transform.
        let ellipse = unsafe { CGPath::with_ellipse_in_rect(rect, std::ptr::null()) };
        let s = shape(&mut scratch, &ellipse, 4.0).unwrap();
        assert_eq!(s.bands, [None, None]);
    }

    /// Falling notes with a glow at 2x in a 2560 × 1500 point view, through
    /// each strategy of the cache: µs a frame (median of 120 after 20 to
    /// warm up).
    ///
    /// `cargo test -p nsh-platform-apple --release --lib -- --ignored notes_bench --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn notes_bench() {
        for (dest, cx) in [
            ("8-bit sRGB", bitmap_context(5120, 3000).unwrap()),
            ("16-bit float extended sRGB", deep_context(5120, 3000, true)),
            ("16-bit int Display P3", deep_context(5120, 3000, false)),
        ] {
            eprintln!("{dest}:");
            let (vw, vh, scale) = (2560.0, 1500.0, 2.0);
            let c = Some(&*cx);
            CGContext::translate_ctm(c, 0.0, 3000.0);
            CGContext::scale_ctm(c, scale, -scale);
            let base = CGContext::ctm(c);
            let colors: Vec<_> = [0x4f9dff, 0xff6b6b, 0xffd166, 0x06d6a0, 0xc77dff, 0xff9f1c]
                .iter()
                .map(|&rgb: &u32| {
                    let ch = |s: u32| ((rgb >> s) & 0xff) as f64 / 255.0;
                    (
                        (rgb << 8) | 0xff,
                        CGColor::new_srgb(ch(16), ch(8), ch(0), 1.0),
                    )
                })
                .collect();
            for n in [40usize, 160] {
                // Key, start, height (points) and color of each note.
                let notes: Vec<(f64, f64, f64, usize)> = (0..n)
                    .map(|i| {
                        let key = ((i * 37) % 52) as f64;
                        let start = ((i * 7919) % 1700) as f64 - 200.0;
                        let h = 30.0 + ((i * 104729) % 171) as f64;
                        (key * vw / 52.0 + 1.0, start, h, i % 6)
                    })
                    .collect();
                let frame = |f: usize, shadows: &dyn Fn(&CGPath, usize, f64, f64, f64)| {
                    CGContext::clear_rect(c, CGRect::new(CGPoint::ZERO, CGSize::new(vw, vh)));
                    for &(x, start, h, color) in &notes {
                        // Falling 1.37 points a frame, wrapping.
                        let y = (start + f as f64 * 1.37) % 1900.0 - 200.0;
                        let path = round_rect(x, y, 22.5, h, 4.0);
                        shadows(&path, color, x, y, h);
                        CGContext::set_fill_color_with_color(c, Some(&colors[color].1));
                        CGContext::add_path(c, Some(&path));
                        CGContext::fill_path(c);
                    }
                };
                let run =
                    |label: &str,
                     frames: usize,
                     shadows: &dyn Fn(&CGPath, usize, f64, f64, f64)| {
                        for f in 0..20 {
                            frame(f, shadows);
                        }
                        // The thread's CPU time: other processes' load counts less.
                        let cpu = || {
                            let mut t = libc::timespec {
                                tv_sec: 0,
                                tv_nsec: 0,
                            };
                            // SAFETY: a valid clock and a timespec to write.
                            unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
                            t.tv_sec as f64 * 1e6 + t.tv_nsec as f64 / 1e3
                        };
                        let mut times: Vec<f64> = (20..20 + frames)
                            .map(|f| {
                                let start = cpu();
                                frame(f, shadows);
                                cpu() - start
                            })
                            .collect();
                        times.sort_by(f64::total_cmp);
                        let (count, pixels) = with_cache(|c| (c.exact.len(), c.exact_pixels));
                        eprintln!(
                            "n {n:3} {label:34} {:8.0} us (p10 {:.0}, p90 {:.0}; {count} exact, {pixels} px)",
                            times[frames / 2],
                            times[frames / 10],
                            times[frames * 9 / 10]
                        );
                    };
                let cached = |path: &CGPath, color: usize, _: f64, _: f64, _: f64| {
                    let (_, cg) = &colors[color];
                    CGContext::save_g_state(c);
                    let drawn = fill_shadow(
                        &cx,
                        path,
                        base,
                        false,
                        cg,
                        255,
                        16.0 * scale,
                        CGSize::new(0.0, 0.0),
                    );
                    if !drawn {
                        CGContext::set_shadow_with_color(
                            c,
                            CGSize::new(0.0, 0.0),
                            16.0 * scale,
                            Some(cg),
                        );
                        CGContext::set_fill_color_with_color(c, Some(cg));
                        CGContext::add_path(c, Some(path));
                        CGContext::fill_path(c);
                    }
                    CGContext::restore_g_state(c);
                };
                run("no shadow", 120, &|_, _, _, _, _| {});
                // The floor: each note's exact shadow image made beforehand,
                // drawn once at whole pixels.
                let images: Vec<_> = notes
                    .iter()
                    .map(|&(_, _, h, _)| shadow_image(45.0, h * scale, 16.0 * scale))
                    .collect();
                let m = margin(16.0 * scale);
                run("floor: one premade image a note", 120, &|_, _, x, y, h| {
                    let i = notes.iter().position(|n| n.0 == x && n.2 == h).unwrap();
                    let img = &images[i];
                    CGContext::save_g_state(c);
                    CGContext::concat_ctm(c, invert(base).unwrap());
                    let at = CGPoint::new(
                        (x * scale).floor() - m,
                        (3000.0 - (y + h) * scale).floor() - m,
                    );
                    let size = CGSize::new(
                        CGImage::width(Some(img)) as f64,
                        CGImage::height(Some(img)) as f64,
                    );
                    CGContext::draw_image(c, CGRect::new(at, size), Some(img));
                    CGContext::restore_g_state(c);
                });
                set_enabled(true);
                set_strategy(false, false);
                run("(a) exact shapes (main)", 300, &cached);
                set_strategy(true, false);
                run("(b) bands, 3 slices", 120, &cached);
                set_strategy(true, true);
                run("(d) bands, exact-length images", 300, &cached);
                // The glow turned off: frames without shadows sweep the images.
                let off = Instant::now();
                let mut f = 0;
                while with_cache(|c| c.pixels + c.exact_pixels) > 0 && off.elapsed() < 3 * IDLE {
                    frame(f, &|_, _, _, _, _| {});
                    sweep();
                    f += 1;
                }
                eprintln!(
                    "n {n:3} images gone {:.2} s after the glow",
                    off.elapsed().as_secs_f64()
                );
                set_enabled(false);
                run("Core Graphics blur", 20, &cached);
                set_enabled(true);
            }
        }
    }

    #[test]
    fn translucent_shapes_cast_lighter_shadows() {
        let _counting = lock(&COUNTING);
        set_enabled(true);
        let path = round_rect(60.3, 50.6, 63.0, 151.2, 8.0);
        for alpha in [128, 40] {
            let blurred = render_with(&path, 10.0, CGSize::new(0.0, 0.0), false, alpha);
            let cached = render_with(&path, 10.0, CGSize::new(0.0, 0.0), true, alpha);
            let worst = blurred
                .iter()
                .zip(&cached)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(worst <= 8, "alpha {alpha}: worst {worst}");
        }
        // One image for every alpha and color.
        with_cache(|c| assert_eq!(c.entries.len(), 1));
    }

    #[test]
    fn idle_images_go() {
        let _counting = lock(&COUNTING);
        set_enabled(true);
        let note = round_rect(60.0, 50.0, 60.0, 300.0, 8.0);
        render(&note, 10.0, CGSize::new(0.0, 0.0), true);
        let count = || with_cache(|c| (c.entries.len(), c.exact.len(), c.pixels, c.exact_pixels));
        assert_eq!(count().0, 1);
        assert_eq!(count().1, 1);
        // Drawn within IDLE: kept.
        with_cache(|c| c.expire(Instant::now()));
        assert_eq!(count().1, 1);
        with_cache(|c| c.expire(Instant::now() + IDLE));
        assert_eq!(count(), (0, 0, 0, 0));
        // Another thread's cache, as this one's, is reached by trim.
        render(&note, 10.0, CGSize::new(0.0, 0.0), true);
        let (drawn, drawn_rx) = std::sync::mpsc::channel();
        let (trimmed, trimmed_rx) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            render(
                &round_rect(60.0, 50.0, 60.0, 200.0, 8.0),
                10.0,
                CGSize::new(0.0, 0.0),
                true,
            );
            drawn.send(with_cache(|c| c.entries.len())).unwrap();
            trimmed_rx.recv().unwrap();
            with_cache(|c| c.entries.len())
        });
        assert_eq!(drawn_rx.recv().unwrap(), 1);
        trim();
        trimmed.send(()).unwrap();
        assert_eq!(other.join().unwrap(), 0);
        assert_eq!(count(), (0, 0, 0, 0));
    }

    /// What a cached shadow costs apart from copying its pixels: notes drawn
    /// into a context clipped to one pixel, µs a note.
    #[test]
    #[ignore = "a benchmark"]
    fn hit_cost() {
        let cx = bitmap_context(5120, 3000).unwrap();
        let c = Some(&*cx);
        CGContext::translate_ctm(c, 0.0, 3000.0);
        CGContext::scale_ctm(c, 2.0, -2.0);
        let base = CGContext::ctm(c);
        CGContext::clip_to_rect(c, CGRect::new(CGPoint::ZERO, CGSize::new(0.5, 0.5)));
        let color = CGColor::new_srgb(0.3, 0.6, 1.0, 1.0);
        let paths: Vec<_> = (0..40)
            .map(|i| {
                round_rect(
                    1.0 + 49.0 * (i % 52) as f64,
                    100.3,
                    22.5,
                    30.0 + (i * 37 % 171) as f64,
                    4.0,
                )
            })
            .collect();
        for (label, bands, exact) in [
            ("exact shapes", false, false),
            ("bands, exact lengths", true, true),
            ("bands, slices", true, false),
        ] {
            set_strategy(bands, exact);
            let run = |rounds: usize| {
                let start = Instant::now();
                for _ in 0..rounds {
                    for p in &paths {
                        fill_shadow(
                            &cx,
                            p,
                            base,
                            false,
                            &color,
                            255,
                            32.0,
                            CGSize::new(0.0, 0.0),
                        );
                    }
                }
                start.elapsed().as_secs_f64() * 1e6 / (rounds * paths.len()) as f64
            };
            run(3);
            eprintln!("{label:24} {:.2} us a note", run(2000));
        }
        // A note entering: a length not drawn before (the blur, or the
        // image put together from the slices).
        let entering = |f: &dyn Fn(&CGPath)| {
            let start = Instant::now();
            for i in 0..100 {
                f(&round_rect(
                    1.0,
                    100.0,
                    22.5,
                    30.0 + i as f64 * 0.5 + 0.25,
                    4.0,
                ));
            }
            start.elapsed().as_secs_f64() * 1e6 / 100.0
        };
        set_strategy(true, true);
        let ours = entering(&|p| {
            fill_shadow(
                &cx,
                p,
                base,
                false,
                &color,
                255,
                32.0,
                CGSize::new(0.0, 0.0),
            );
        });
        eprintln!("a note entering {ours:.0} us");
        set_strategy(true, true);
    }

    /// What keying a shape costs (`Shape::new`: its walk, bands and key).
    #[test]
    #[ignore = "a benchmark"]
    fn key_cost() {
        let mut scratch = Scratch::default();
        let paths: Vec<_> = (0..160)
            .map(|i| {
                round_rect(
                    i as f64 * 3.1,
                    0.3 * i as f64,
                    45.0,
                    60.0 + (i * 13 % 340) as f64,
                    8.0,
                )
            })
            .collect();
        for (label, bands) in [("without bands", false), ("with bands", true)] {
            STRATEGY.set((bands, true));
            for _ in 0..10 {
                for p in &paths {
                    std::hint::black_box(shape(&mut scratch, p, 32.0));
                }
            }
            let start = Instant::now();
            for _ in 0..1000 {
                for p in &paths {
                    std::hint::black_box(shape(&mut scratch, p, 32.0));
                }
            }
            eprintln!(
                "{label:14} {:.3} us a shape",
                start.elapsed().as_secs_f64() * 1e6 / 160000.0
            );
        }
        STRATEGY.set((true, true));
    }

    /// A context like Core Animation's backing stores: 16-bit components,
    /// half floats in extended sRGB or integers in Display P3.
    fn deep_context(w: usize, h: usize, float: bool) -> CFRetained<CGContext> {
        // SAFETY: extern statics Core Graphics defines.
        let name = unsafe {
            if float {
                objc2_core_graphics::kCGColorSpaceExtendedSRGB
            } else {
                objc2_core_graphics::kCGColorSpaceDisplayP3
            }
        };
        let space = objc2_core_graphics::CGColorSpace::with_name(Some(name)).unwrap();
        let info = objc2_core_graphics::CGImageAlphaInfo::PremultipliedLast.0
            | objc2_core_graphics::CGImageByteOrderInfo::Order16Little.0
            | if float {
                objc2_core_graphics::CGImageComponentInfo::Float.0
            } else {
                0
            };
        // SAFETY: Core Graphics allocates the bitmap; 16 bits a component,
        // 8 bytes a pixel.
        unsafe {
            objc2_core_graphics::CGBitmapContextCreate(
                std::ptr::null_mut(),
                w,
                h,
                16,
                w * 8,
                Some(&space),
                info,
            )
        }
        .unwrap()
    }

    /// `image`'s alpha as an image mask.
    fn alpha_mask(image: &CGImage) -> CFRetained<CGImage> {
        let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
        let cx = bitmap_context(w, h).unwrap();
        CGContext::draw_image(
            Some(&cx),
            CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
            Some(image),
        );
        // SAFETY: the context's w × h 32-bit pixels.
        let px = unsafe {
            std::slice::from_raw_parts(CGBitmapContextGetData(Some(&cx)) as *const u8, w * h * 4)
        };
        let alpha: Vec<u8> = px.chunks(4).map(|p| p[3]).collect();
        mask(CFData::from_bytes(&alpha), w, h).unwrap()
    }

    /// Drawing 160 notes' shadow images into destinations of each depth,
    /// as colored images and as masks: µs a frame.
    ///
    /// `cargo test -p nsh-platform-apple --release --lib -- --ignored dest_cost --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn dest_cost() {
        let blur = 32.0;
        let heights: Vec<f64> = (0..160)
            .map(|i| 60.0 + ((i * 104729) % 342) as f64)
            .collect();
        let images: Vec<_> = heights
            .iter()
            .map(|&h| shadow_image(45.0, h, blur))
            .collect();
        let masks: Vec<_> = images.iter().map(|i| alpha_mask(i)).collect();
        let color = CGColor::new_srgb(0.3, 0.6, 1.0, 1.0);
        // Alpha-only bitmap images.
        let alphas: Vec<_> = images
            .iter()
            .map(|img| {
                let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
                // SAFETY: Core Graphics allocates; 8-bit alpha only.
                let b = unsafe {
                    objc2_core_graphics::CGBitmapContextCreate(
                        std::ptr::null_mut(),
                        w,
                        h,
                        8,
                        w,
                        None,
                        objc2_core_graphics::CGImageAlphaInfo::Only.0,
                    )
                }
                .unwrap();
                CGContext::draw_image(
                    Some(&b),
                    CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
                    Some(img),
                );
                CGBitmapContextCreateImage(Some(&b)).unwrap()
            })
            .collect();
        for (label, cx, kind) in [
            ("8-bit sRGB", bitmap_context(5120, 3000).unwrap(), 0),
            (
                "16-bit float extended sRGB",
                deep_context(5120, 3000, true),
                1,
            ),
            ("16-bit int Display P3", deep_context(5120, 3000, false), 2),
        ] {
            let c = Some(&*cx);
            // The colored images made in the destination's own format.
            let native: Vec<_> = images
                .iter()
                .map(|img| {
                    let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
                    let b = match kind {
                        0 => bitmap_context(w, h).unwrap(),
                        1 => deep_context(w, h, true),
                        _ => deep_context(w, h, false),
                    };
                    CGContext::draw_image(
                        Some(&b),
                        CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
                        Some(img),
                    );
                    CGBitmapContextCreateImage(Some(&b)).unwrap()
                })
                .collect();
            for n in [40usize, 160] {
                let time = |what: &str, list: &[CFRetained<CGImage>]| {
                    let frame = |f: usize| {
                        CGContext::set_fill_color_with_color(c, Some(&color));
                        for (i, img) in list[..n].iter().enumerate() {
                            let x = ((i * 131) % 50) as f64 * 100.0;
                            let y = ((i * 997 + f * 3) % 2400) as f64;
                            let size = CGSize::new(
                                CGImage::width(Some(img)) as f64,
                                CGImage::height(Some(img)) as f64,
                            );
                            CGContext::draw_image(
                                c,
                                CGRect::new(CGPoint::new(x, y), size),
                                Some(img),
                            );
                        }
                    };
                    for f in 0..5 {
                        frame(f);
                    }
                    let mut times: Vec<f64> = (5..35)
                        .map(|f| {
                            let start = Instant::now();
                            frame(f);
                            start.elapsed().as_secs_f64() * 1e6
                        })
                        .collect();
                    times.sort_by(f64::total_cmp);
                    eprintln!("{label:28} n {n:3} {what:6} {:7.0} us", times[15]);
                };
                time("color", &images);
                time("mask", &masks);
                time("native", &native);
                time("alpha", &alphas);
                let frame = |f: usize| {
                    CGContext::set_fill_color_with_color(c, Some(&color));
                    for (i, m) in masks[..n].iter().enumerate() {
                        let x = ((i * 131) % 50) as f64 * 100.0;
                        let y = ((i * 997 + f * 3) % 2400) as f64;
                        let r = CGRect::new(
                            CGPoint::new(x, y),
                            CGSize::new(
                                CGImage::width(Some(m)) as f64,
                                CGImage::height(Some(m)) as f64,
                            ),
                        );
                        CGContext::save_g_state(c);
                        CGContext::clip_to_mask(c, r, Some(m));
                        CGContext::fill_rect(c, r);
                        CGContext::restore_g_state(c);
                    }
                };
                frame(0);
                let start = Instant::now();
                for f in 1..31 {
                    frame(f);
                }
                eprintln!(
                    "{label:28} n {n:3} clip   {:7.0} us (mean)",
                    start.elapsed().as_secs_f64() * 1e6 / 30.0
                );
                let layers: Vec<_> = images[..n]
                    .iter()
                    .map(|img| {
                        let size = CGSize::new(
                            CGImage::width(Some(img)) as f64,
                            CGImage::height(Some(img)) as f64,
                        );
                        // SAFETY: no auxiliary info.
                        let layer =
                            unsafe { objc2_core_graphics::CGLayer::with_context(c, size, None) }
                                .unwrap();
                        let lc = objc2_core_graphics::CGLayer::context(Some(&layer));
                        CGContext::draw_image(
                            lc.as_deref(),
                            CGRect::new(CGPoint::ZERO, size),
                            Some(img),
                        );
                        layer
                    })
                    .collect();
                let frame = |f: usize| {
                    for (i, l) in layers.iter().enumerate() {
                        let x = ((i * 131) % 50) as f64 * 100.0;
                        let y = ((i * 997 + f * 3) % 2400) as f64;
                        CGContext::draw_layer_at_point(c, CGPoint::new(x, y), Some(l));
                    }
                };
                frame(0);
                let start = Instant::now();
                for f in 1..31 {
                    frame(f);
                }
                eprintln!(
                    "{label:28} n {n:3} layer  {:7.0} us (mean)",
                    start.elapsed().as_secs_f64() * 1e6 / 30.0
                );
            }
        }
    }

    /// A note's shadow alone, `w` × `h` px, blurred by Core Graphics.
    fn shadow_image(w: f64, h: f64, blur: f64) -> CFRetained<CGImage> {
        let m = margin(blur);
        let (iw, ih) = ((w + 2.0 * m + 1.0).ceil(), (h + 2.0 * m + 1.0).ceil());
        let cx = bitmap_context(iw as usize, ih as usize).unwrap();
        let c = Some(&*cx);
        let away = iw + 4.0 * blur + 16.0;
        let color = CGColor::new_srgb(0.3, 0.6, 1.0, 1.0);
        CGContext::set_shadow_with_color(c, CGSize::new(away, 0.0), blur, Some(&color));
        CGContext::translate_ctm(c, m - away, m);
        CGContext::add_path(c, Some(&round_rect(0.0, 0.0, w, h, 16.0)));
        CGContext::fill_path(c);
        CGBitmapContextCreateImage(c).unwrap()
    }

    /// `cargo test -p nsh-platform-apple --release -- --ignored slice_cost --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn slice_cost() {
        let (vw, vh) = (5120usize, 3000usize);
        let cx = bitmap_context(vw, vh).unwrap();
        let c = Some(&*cx);
        let blur = 32.0;
        let m = margin(blur);
        let canonical = shadow_image(90.0, 2.0 * (m - 1.0) + 1.0 + 32.0, blur);
        let (cw, ch) = (
            CGImage::width(Some(&canonical)) as u32,
            CGImage::height(Some(&canonical)) as u32,
        );
        let cut = ch / 2;
        let parts = slices(&canonical, (cw, ch), [None, Some(cut)]).unwrap();
        // A taller middle (32 identical rows) for 1:1 repeats.
        let tall_mid = CGImage::with_image_in_rect(
            Some(&canonical),
            CGRect::new(
                CGPoint::new(0.0, (ch - cut - 16) as f64),
                CGSize::new(cw as f64, 32.0),
            ),
        )
        .unwrap();
        // The slices copied into images of their own.
        let own = |img: &CGImage| {
            let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
            let b = bitmap_context(w, h).unwrap();
            CGContext::draw_image(
                Some(&b),
                CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
                Some(img),
            );
            CGBitmapContextCreateImage(Some(&b)).unwrap()
        };
        let copies: Vec<_> = parts.iter().map(|p| own(p)).collect();
        let parts = &parts;
        for n in [40usize, 160, 40, 160] {
            let heights: Vec<f64> = (0..n).map(|i| 120.0 + ((i * 7919) % 680) as f64).collect();
            let exact: Vec<_> = heights
                .iter()
                .map(|&h| shadow_image(90.0, h, blur))
                .collect();
            let xs: Vec<f64> = (0..n).map(|i| 20.0 + ((i * 131) % 4900) as f64).collect();
            let frames = 30;
            let time = |label: &str, f: &dyn Fn(usize, f64, f64, f64)| {
                let start = Instant::now();
                for frame in 0..frames {
                    for i in 0..n {
                        let y = ((i * 997 + frame * 13) % 2400) as f64;
                        f(i, xs[i], y, heights[i]);
                    }
                }
                let us = start.elapsed().as_secs_f64() * 1e6 / frames as f64;
                eprintln!("n {n:3} {label:28} {us:8.0} us/frame");
            };
            let draw = |img: &CGImage, x: f64, y: f64, w: f64, h: f64| {
                CGContext::draw_image(
                    c,
                    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)),
                    Some(img),
                );
            };
            time("exact single image", &|i, x, y, _| {
                let e = &exact[i];
                draw(
                    e,
                    x,
                    y,
                    CGImage::width(Some(e)) as f64,
                    CGImage::height(Some(e)) as f64,
                );
            });
            let three = |x: f64, y: f64, h: f64, quality: CGInterpolationQuality| {
                CGContext::save_g_state(c);
                CGContext::set_interpolation_quality(c, quality);
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid, hi) = (cut as f64, 1.0 + removed, (ch - cut - 1) as f64);
                draw(&parts[0], x, y, cw as f64, lo);
                draw(&parts[1], x, y + lo, cw as f64, mid);
                draw(&parts[2], x, y + lo + mid, cw as f64, hi);
                CGContext::restore_g_state(c);
            };
            time("3 slices, stretch, none", &|_, x, y, h| {
                three(x, y, h, CGInterpolationQuality::None)
            });
            let three_own = |x: f64, y: f64, h: f64| {
                CGContext::save_g_state(c);
                CGContext::set_interpolation_quality(c, CGInterpolationQuality::None);
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid, hi) = (cut as f64, 1.0 + removed, (ch - cut - 1) as f64);
                draw(&copies[0], x, y, cw as f64, lo);
                draw(&copies[1], x, y + lo, cw as f64, mid);
                draw(&copies[2], x, y + lo + mid, cw as f64, hi);
                CGContext::restore_g_state(c);
            };
            time("3 copied slices, stretch", &|_, x, y, h| three_own(x, y, h));
            time("2 copied end slices", &|_, x, y, h| {
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid) = (cut as f64, 1.0 + removed);
                draw(&copies[0], x, y, cw as f64, lo);
                draw(
                    &copies[2],
                    x,
                    y + lo + mid,
                    cw as f64,
                    (ch - cut - 1) as f64,
                );
            });
            time("canonical image, unscaled", &|_, x, y, _| {
                draw(&canonical, x, y, cw as f64, ch as f64);
            });
            time("3 slices, stretch, default", &|_, x, y, h| {
                three(x, y, h, CGInterpolationQuality::Default)
            });
            time("3 slices, no state change", &|_, x, y, h| {
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid, hi) = (cut as f64, 1.0 + removed, (ch - cut - 1) as f64);
                draw(&parts[0], x, y, cw as f64, lo);
                draw(&parts[1], x, y + lo, cw as f64, mid);
                draw(&parts[2], x, y + lo + mid, cw as f64, hi);
            });
            time("2 end slices only", &|_, x, y, h| {
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid) = (cut as f64, 1.0 + removed);
                draw(&parts[0], x, y, cw as f64, lo);
                draw(&parts[2], x, y + lo + mid, cw as f64, (ch - cut - 1) as f64);
            });
            time("ends + middle 32-row repeats", &|_, x, y, h| {
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid) = (cut as f64, 1.0 + removed);
                draw(&parts[0], x, y, cw as f64, lo);
                let mut at = 0.0;
                while at < mid {
                    let step = (mid - at).min(32.0);
                    if step == 32.0 {
                        draw(&tall_mid, x, y + lo + at, cw as f64, 32.0);
                    } else {
                        CGContext::save_g_state(c);
                        CGContext::clip_to_rect(
                            c,
                            CGRect::new(CGPoint::new(x, y + lo + at), CGSize::new(cw as f64, step)),
                        );
                        draw(&tall_mid, x, y + lo + at, cw as f64, 32.0);
                        CGContext::restore_g_state(c);
                    }
                    at += step;
                }
                draw(&parts[2], x, y + lo + mid, cw as f64, (ch - cut - 1) as f64);
            });
            time("ends + tiled middle", &|_, x, y, h| {
                let removed = (h + 2.0 * m + 1.0).ceil() - ch as f64;
                let (lo, mid) = (cut as f64, 1.0 + removed);
                draw(&parts[0], x, y, cw as f64, lo);
                CGContext::save_g_state(c);
                CGContext::clip_to_rect(
                    c,
                    CGRect::new(CGPoint::new(x, y + lo), CGSize::new(cw as f64, mid)),
                );
                CGContext::draw_tiled_image(
                    c,
                    CGRect::new(CGPoint::new(x, y + lo), CGSize::new(cw as f64, 32.0)),
                    Some(&tall_mid),
                );
                CGContext::restore_g_state(c);
                draw(&parts[2], x, y + lo + mid, cw as f64, (ch - cut - 1) as f64);
            });
        }
    }

    const W: usize = 220;
    const H: usize = 720;

    /// `path`'s fill with a shadow, by Core Graphics or from the cache.
    fn render(path: &CGPath, blur: f64, offset: CGSize, cached: bool) -> Vec<u8> {
        render_with(path, blur, offset, cached, 255)
    }

    /// [`render`] with a shape of alpha `shape_alpha`.
    fn render_with(
        path: &CGPath,
        blur: f64,
        offset: CGSize,
        cached: bool,
        shape_alpha: u8,
    ) -> Vec<u8> {
        let cx = bitmap_context(W, H).unwrap();
        let c = Some(&*cx);
        let color = CGColor::new_srgb(0.2, 0.6, 0.9, shape_alpha as f64 / 255.0);
        let shadow = CGColor::new_srgb(1.0, 0.4, 0.1, 0.9);
        CGContext::save_g_state(c);
        let drawn = cached
            && fill_shadow(
                &cx,
                path,
                IDENTITY,
                false,
                &shadow,
                shape_alpha,
                blur,
                offset,
            );
        assert_eq!(drawn, cached);
        if !cached {
            CGContext::set_shadow_with_color(c, offset, blur, Some(&shadow));
        }
        CGContext::set_fill_color_with_color(c, Some(&color));
        CGContext::add_path(c, Some(path));
        CGContext::fill_path(c);
        CGContext::restore_g_state(c);
        let data = CGBitmapContextGetData(c) as *const u8;
        // SAFETY: the context's own pixels, `W` × `H` × 4 bytes, read after
        // drawing while it is alive.
        unsafe { std::slice::from_raw_parts(data, W * H * 4) }.to_vec()
    }

    thread_local! {
        /// Draws masks as images into bitmaps too, as into display lists.
        pub(super) static MASKS_AS_IMAGES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn sliced_shadows_match_blurred_ones() {
        set_enabled(true);
        // Images put together at each length, then the slices drawn at
        // once (as when those are out of room); masks clipped and filled,
        // then drawn as images.
        for images in [false, true] {
            MASKS_AS_IMAGES.set(images);
            for exact in [true, false] {
                set_strategy(true, exact);
                sliced_shadows_match(exact);
            }
        }
        MASKS_AS_IMAGES.set(false);
        set_strategy(true, true);
    }

    fn sliced_shadows_match(exact: bool) {
        for blur in [3.0, 10.0, 30.0] {
            for (x, y, h) in [
                (60.0, 50.0, 40.0),
                (60.3, 50.6, 151.2),
                (61.7, 52.1, 333.7),
                (60.5, 60.25, 590.0),
            ] {
                for offset in [CGSize::new(0.0, 0.0), CGSize::new(2.5, -3.3)] {
                    let path = round_rect(x, y, 60.0 + h / 50.0, h, 8.0);
                    let blurred = render(&path, blur, offset, false);
                    // Twice: from an empty cache, then from its image.
                    for _ in 0..2 {
                        let cached = render(&path, blur, offset, true);
                        let worst = blurred
                            .iter()
                            .zip(&cached)
                            .map(|(a, b)| a.abs_diff(*b))
                            .max()
                            .unwrap();
                        let mean = blurred
                            .iter()
                            .zip(&cached)
                            .map(|(a, b)| a.abs_diff(*b) as f64)
                            .sum::<f64>()
                            / blurred.len() as f64;
                        // The image lands within an eighth of a pixel of
                        // Core Graphics' shadow (half a pixel from 24 px of
                        // blur), the far ends of shortened bands too: edges
                        // differ by a few levels, nowhere by more than 8.
                        // Unshortened cached shadows differ as much: the
                        // tallest at blur 30 by 0.28 a byte on average, in
                        // 18 thousand bytes by more than 2.
                        assert!(
                            worst <= 8 && mean < 0.5,
                            "exact {exact}, blur {blur}, h {h}, {offset:?}: worst {worst}, mean {mean}"
                        );
                    }
                }
            }
        }
    }

    /// Held by tests that count cached images, which [`trim`] in another
    /// test would empty.
    static COUNTING: Mutex<()> = Mutex::new(());

    #[test]
    fn notes_of_other_lengths_draw_one_image() {
        let _counting = lock(&COUNTING);
        set_enabled(true);
        for h in [150.0, 233.0, 401.0, 612.0] {
            render(
                &round_rect(60.0, 40.0, 60.0, h, 8.0),
                10.0,
                CGSize::new(0.0, 0.0),
                true,
            );
        }
        with_cache(|c| assert_eq!(c.entries.len(), 1));
    }
}
