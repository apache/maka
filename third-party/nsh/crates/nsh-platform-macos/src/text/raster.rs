//! Texts painted off the main thread.
//!
//! A content layer drawn by its delegate (`drawLayer:inContext:`) is drawn
//! by Core Animation during the main thread's transaction commit: a page
//! that shows a hundred new texts spends that commit allocating a backing
//! store per text and running CoreText into each. Instead, the engine
//! thread paints the texts of a batch it hands over ([`prerender`]) into
//! IOSurfaces, in parallel, before the batch leaves it; the main thread
//! sets a surface as the content layer's `contents` ([`show`]), which the
//! window server shows as it is. The page's first frame shows its text,
//! and the commit only carries the surfaces.
//!
//! Most of a batch's texts share a few atlas surfaces ([`Atlas`]), each
//! text's layer showing its own place through `contentsRect`: Core
//! Animation's commit pays for each distinct picture its layers show
//! (about 15µs each on an M-series Mac mini), so a page of 240 short texts
//! commits a handful instead of 240 (#2066). An atlas goes back to the
//! pool once none of its texts shows it any more; a text that draws again
//! on the main thread shows all of its own backing store again.
//!
//! A raster is a picture of one `MountItem::Text` at its view's known
//! `MountItem::Frame` size (remembered across batches in [`State`], so an
//! updated text whose frame did not change—such as a recycled list
//! cell—still paints off the main thread), at the window's backing scale.
//! Whatever it cannot know draws on the main thread as before: a layer of
//! another size or density (a view still waiting to be placed, a scaled
//! ancestor), a selection, an animated or transitioning color, or a
//! colors-only re-paint keeping the same layout (`super::damage` partial
//! redraw). A raster is shown once when its text draws; every later redraw
//! (selection, colors, density) is Core Animation's again, and a text out
//! of sight when its batch is applied drops its raster
//! ([`super::drop_raster`]), so no picture waits for a view that may never
//! show.

use std::{
    any::Any,
    sync::{
        Arc, LazyLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};
use nsh_core::{AttributedText, MountBatch, MountItem, NodeId, Points, Size, TextLayout};
use objc2::rc::Retained;
use objc2_core_foundation::{
    CFDictionary, CFNumber, CFRetained, CFString, CFType, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    kCGColorSpaceSRGB,
};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfacePurgeabilityState, IOSurfaceRef, kIOSurfaceBytesPerElement,
    kIOSurfaceBytesPerRow, kIOSurfaceColorSpace, kIOSurfaceHeight, kIOSurfacePixelFormat,
    kIOSurfaceWidth,
};
use objc2_quartz_core::CALayer;
use rustc_hash::{FxHashMap, FxHashSet};

use super::CoreTextLayout;

/// `'BGRA'`: 8 bits a channel, premultiplied, blue first in memory.
const BGRA: i32 = 0x4247_5241;

/// The most pixels a side a raster has: a content layer's own bound
/// (`view::content_density`), past which the main thread draws it.
const MAX_SIDE: usize = 4096;

/// Below this many texts a batch's are painted on the engine thread alone:
/// a thread costs more than the few it would take over.
const PER_THREAD: usize = 8;

/// At most this many threads paint a batch's texts.
const MAX_THREADS: usize = 8;

/// One text painted off the main thread.
pub(crate) struct Raster {
    surface: CFRetained<IOSurfaceRef>,
    /// Where in `surface` it is, in pixels from the top left, when the
    /// surface is an atlas shared with the batch's other texts
    /// ([`Atlas`]); `None` when the surface is its own.
    place: Option<Place>,
    /// The layer size (points) and density it was painted for.
    size: CGSize,
    scale: CGFloat,
    /// What it shows: the item's text and layout, to tell it from another
    /// item of the same view in the batch.
    text: Arc<AttributedText>,
    layout: TextLayout,
}

// SAFETY: the surface is written only while it is made, on one thread;
// after that it is only read (shown), and IOSurfaces are shared between
// threads and processes. The text and layout are `Send` themselves.
unsafe impl Send for Raster {}

impl Raster {
    /// Whether it shows `text` laid out as `layout`.
    pub(super) fn shows(&self, text: &Arc<AttributedText>, layout: &TextLayout) -> bool {
        Arc::ptr_eq(&self.text, text) && Arc::ptr_eq(&self.layout.0, &layout.0)
    }
}

/// The rasters of a batch's texts, by view.
#[derive(Default)]
pub(crate) struct Rasters(FxHashMap<NodeId, Raster>);

impl Rasters {
    /// The raster of `id`'s text, if it was painted for `text` and
    /// `layout`.
    pub(crate) fn take(
        &mut self,
        id: NodeId,
        text: &Arc<AttributedText>,
        layout: &TextLayout,
    ) -> Option<Raster> {
        if self.0.get(&id)?.shows(text, layout) {
            self.0.remove(&id)
        } else {
            None
        }
    }
}

/// What [`prerender`] remembers across a surface's batches so a text
/// updated without a new `MountItem::Frame` (such as a recycled `<List>`
/// cell whose relative frame did not change) still paints off the main
/// thread at its known view size.
#[derive(Default)]
pub(crate) struct State {
    /// Last known `MountItem::Frame` size of each live node.
    sizes: FxHashMap<NodeId, Size<Points>>,
    /// Weak handle to the last pre-rendered `TextLayout` of each live text
    /// node, so colors-only updates that keep the same layout
    /// (`super::damage` partial redraws) do not re-rasterize the whole text
    /// into a new surface.
    layouts: FxHashMap<NodeId, Weak<dyn Any + Send + Sync>>,
}

/// Paints the texts of `batch` that are new, re-laid out, or resized at
/// the backing `scale` using each view's latest `MountItem::Frame` size in
/// `state`, on the engine thread and as many others as there are texts to
/// share (up to [`MAX_THREADS`]). Each view's last text item counts: the
/// earlier are replaced before anything draws. Same-layout updates at the
/// same view size are skipped so partial color redraws keep their backing
/// store.
pub(crate) fn prerender(batch: &MountBatch, scale: CGFloat, state: &mut State) -> Rasters {
    let rasters = paint_batch(batch, scale, state);
    // The texts the batch replaces or deletes let go of their surfaces once
    // the main thread has applied it: [`POOL`] looks at them when the
    // batches keep quiet.
    POOL.batch(now(), collect_after);
    rasters
}

/// [`prerender`]'s painting.
fn paint_batch(batch: &MountBatch, scale: CGFloat, state: &mut State) -> Rasters {
    let mut resized: FxHashSet<NodeId> = FxHashSet::default();
    let mut texts: FxHashMap<NodeId, usize> = FxHashMap::default();
    for (i, item) in batch.items.iter().enumerate() {
        match item {
            MountItem::Create { id, .. } => {
                state.sizes.remove(id);
                state.layouts.remove(id);
            }
            MountItem::Frame { id, frame } => {
                if state.sizes.insert(*id, frame.size) != Some(frame.size) {
                    resized.insert(*id);
                }
            }
            MountItem::Text { id, .. } => {
                texts.insert(*id, i);
            }
            MountItem::Delete { id } => {
                state.sizes.remove(id);
                state.layouts.remove(id);
                texts.remove(id);
            }
            _ => {}
        }
    }
    if !(scale.is_finite() && scale > 0.0) {
        return Rasters::default();
    }
    let jobs: Vec<Job<'_>> = texts
        .into_iter()
        .filter_map(|(id, i)| {
            let MountItem::Text {
                text,
                layout,
                content,
                ..
            } = &batch.items[i]
            else {
                return None;
            };
            let size = state.sizes.get(&id)?;
            let same_layout = state
                .layouts
                .get(&id)
                .and_then(Weak::upgrade)
                .is_some_and(|prev| Arc::ptr_eq(&prev, &layout.0));
            state.layouts.insert(id, Arc::downgrade(&layout.0));
            if same_layout && !resized.contains(&id) {
                return None;
            }
            Some(Job {
                id,
                text,
                layout,
                content: *content,
                // Its content layer's size: a nowrap line past the box
                // widens it, unless the view clips (not known here: such a
                // text draws on the main thread, `show` refusing the size).
                size: CGSize::new(
                    super::overflow_width(text, *content, size.width.0 as CGFloat, false),
                    size.height.0 as CGFloat,
                ),
            })
        })
        .collect();
    if jobs.is_empty() {
        return Rasters::default();
    }
    // Most of a batch's texts share a few atlas surfaces: Core Animation's
    // commit pays per distinct picture a layer shows (about 15µs each), not
    // per pixel, so a page of 240 short texts commits a handful.
    let (atlases, jobs) = Atlas::pack(jobs, scale);
    let mut targets: Vec<Target<'_>> = Vec::with_capacity(jobs.len());
    let mut locked: Vec<&Atlas> = Vec::new();
    for atlas in &atlases {
        // SAFETY: the atlas is this thread's alone until the batch's
        // rasters leave it (new, or a pooled one nothing holds or shows).
        if unsafe {
            atlas
                .surface
                .lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut())
        } != 0
        {
            continue;
        }
        locked.push(atlas);
        for (job, place) in &atlas.jobs {
            targets.push(Target {
                job,
                atlas: Some((atlas, *place)),
            });
        }
    }
    for job in &jobs {
        targets.push(Target { job, atlas: None });
    }
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(MAX_THREADS)
        .min(targets.len().div_ceil(PER_THREAD))
        .max(1);
    let mut rasters = FxHashMap::default();
    if threads == 1 {
        rasters.extend(
            targets
                .iter()
                .filter_map(|t| Some((t.job.id, t.paint(scale)?))),
        );
    } else {
        // Long texts first, spread over the threads in turn, so no thread
        // gets all of the long ones.
        targets.sort_unstable_by(|a, b| {
            (b.job.size.width * b.job.size.height)
                .total_cmp(&(a.job.size.width * a.job.size.height))
        });
        let targets = &targets;
        std::thread::scope(|scope| {
            let workers: Vec<_> = (1..threads)
                .map(|t| {
                    scope.spawn(move || {
                        targets
                            .iter()
                            .skip(t)
                            .step_by(threads)
                            .filter_map(|t| Some((t.job.id, t.paint(scale)?)))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            // This thread takes its share too.
            rasters.extend(
                targets
                    .iter()
                    .step_by(threads)
                    .filter_map(|t| Some((t.job.id, t.paint(scale)?))),
            );
            for worker in workers {
                // A thread that panicked painted nothing: the main thread
                // draws its texts.
                if let Ok(painted) = worker.join() {
                    rasters.extend(painted);
                }
            }
        });
    }
    for atlas in locked {
        // SAFETY: locked above, and every thread painting into it is done.
        unsafe {
            atlas
                .surface
                .unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut())
        };
    }
    Rasters(rasters)
}

/// The most pixels wide an atlas is.
const ATLAS_WIDTH: usize = 2048;

/// The most pixels tall an atlas is; a batch's texts past it go to another.
const ATLAS_HEIGHT: usize = 2048;

/// A text larger than this (pixels a side) gets a surface of its own: a
/// long paragraph would leave most of an atlas's shelf empty.
const ATLAS_ITEM_WIDTH: usize = 1024;
const ATLAS_ITEM_HEIGHT: usize = 256;

/// Transparent pixels between two texts in an atlas, so that sampling one
/// at its edge never picks up its neighbour.
const ATLAS_GAP: usize = 2;

/// An atlas's height is rounded up to this many pixels, so that the pool
/// has surfaces of a few sizes to reuse rather than one per batch.
const ATLAS_STEP: usize = 64;

/// A text's place in an atlas: x, y, width and height in pixels from its
/// top left.
type Place = (usize, usize, usize, usize);

/// A surface a batch's texts share, each in its own place.
struct Atlas<'a> {
    surface: CFRetained<IOSurfaceRef>,
    jobs: Vec<(Job<'a>, Place)>,
}

impl<'a> Atlas<'a> {
    /// Packs the small texts of `jobs` into atlases, in shelves of the
    /// tallest first; the rest, to paint into surfaces of their own.
    fn pack(jobs: Vec<Job<'a>>, scale: CGFloat) -> (Vec<Atlas<'a>>, Vec<Job<'a>>) {
        let (mut small, alone): (Vec<_>, Vec<_>) = jobs.into_iter().partition(|job| {
            job.pixels(scale)
                .is_some_and(|(w, h)| w <= ATLAS_ITEM_WIDTH && h <= ATLAS_ITEM_HEIGHT)
        });
        if small.len() < 2 {
            let mut alone = alone;
            alone.extend(small);
            return (Vec::new(), alone);
        }
        small.sort_unstable_by_key(|job| std::cmp::Reverse(job.pixels(scale).map_or(0, |p| p.1)));
        // Each page's texts and the height they take.
        let mut pages: Vec<(Vec<(Job<'a>, Place)>, usize)> = Vec::new();
        let mut page: Vec<(Job<'a>, Place)> = Vec::new();
        // The shelf being filled: its top, height and next free x.
        let (mut top, mut shelf, mut x) = (0, 0, 0);
        for job in small {
            let Some((w, h)) = job.pixels(scale) else {
                continue;
            };
            if x + w > ATLAS_WIDTH {
                (top, shelf, x) = (top + shelf + ATLAS_GAP, 0, 0);
            }
            if top + h > ATLAS_HEIGHT {
                pages.push((std::mem::take(&mut page), top + shelf));
                (top, shelf, x) = (0, 0, 0);
            }
            page.push((job, (x, top, w, h)));
            x += w + ATLAS_GAP;
            shelf = shelf.max(h);
        }
        pages.push((page, top + shelf));
        let mut atlases = Vec::new();
        let mut rest = alone;
        for (jobs, height) in pages {
            // The full width and stepped heights, for the pool to reuse.
            let height = (height.div_ceil(ATLAS_STEP) * ATLAS_STEP).min(ATLAS_HEIGHT);
            let surface = (jobs.len() > 1)
                .then(|| POOL.take(ATLAS_WIDTH, height))
                .flatten();
            match surface {
                Some(surface) => atlases.push(Atlas { surface, jobs }),
                None => rest.extend(jobs.into_iter().map(|(job, _)| job)),
            }
        }
        (atlases, rest)
    }
}

/// A text to paint, and the atlas it goes into, if any (locked).
struct Target<'a> {
    job: &'a Job<'a>,
    atlas: Option<(&'a Atlas<'a>, Place)>,
}

// SAFETY: threads paint disjoint places of a locked atlas; IOSurfaces are
// shared between threads.
unsafe impl Sync for Target<'_> {}
unsafe impl Send for Target<'_> {}
unsafe impl Sync for Atlas<'_> {}

impl Target<'_> {
    fn paint(&self, scale: CGFloat) -> Option<Raster> {
        let Some((atlas, place)) = self.atlas else {
            return self.job.paint(scale);
        };
        let laid = self.job.layout.downcast::<CoreTextLayout>()?;
        let (x, y, w, h) = place;
        let surface = &atlas.surface;
        // SAFETY: the atlas is locked for writing by `paint_batch` until
        // every thread is done; this place (`w` × `h` pixels at `x`, `y`,
        // and the gaps to its right and below) is this text's alone, and
        // only it is written.
        unsafe {
            let row = surface.bytes_per_row();
            let origin = surface.base_address().as_ptr().cast::<u8>();
            // A pooled atlas holds what it showed before: the gaps to the
            // right and below are cleared too, so that nothing stale is
            // next to the text where Core Animation samples its edges.
            let right = (x + w + ATLAS_GAP).min(surface.width());
            for r in y..(y + h + ATLAS_GAP).min(surface.height()) {
                std::ptr::write_bytes(origin.add(r * row + x * 4), 0, (right - x) * 4);
            }
            let base = origin.add(y * row + x * 4);
            paint_at(base.cast(), row, (w, h), scale, |cx| {
                super::paint(cx, self.job.text, laid, self.job.content, None, None);
            })?;
        }
        Some(Raster {
            surface: surface.clone(),
            place: Some(place),
            size: self.job.size,
            scale,
            text: self.job.text.clone(),
            layout: self.job.layout.clone(),
        })
    }
}

/// A text of a batch to paint.
struct Job<'a> {
    id: NodeId,
    text: &'a Arc<AttributedText>,
    layout: &'a TextLayout,
    content: nsh_core::Bounds<Points>,
    /// Its view's size (points).
    size: CGSize,
}

impl Job<'_> {
    /// Its picture's size in pixels at `scale`, if it is painted off the
    /// main thread at all.
    fn pixels(&self, scale: CGFloat) -> Option<(usize, usize)> {
        self.layout.downcast::<CoreTextLayout>()?;
        if self.text.text.is_empty() && !self.text.has_backgrounds() {
            return None;
        }
        let (w, h) = (
            (self.size.width * scale).ceil(),
            (self.size.height * scale).ceil(),
        );
        if !(w >= 1.0 && h >= 1.0) || w > MAX_SIDE as CGFloat || h > MAX_SIDE as CGFloat {
            return None;
        }
        Some((w as usize, h as usize))
    }

    /// Its picture at `scale`, or `None` when the main thread is to draw
    /// it (nothing to show, too large, not CoreText's, or no surface).
    fn paint(&self, scale: CGFloat) -> Option<Raster> {
        let laid = self.layout.downcast::<CoreTextLayout>()?;
        let (w, h) = self.pixels(scale)?;
        let surface = POOL.take(w, h)?;
        // SAFETY: the surface is this thread's alone (new, or a pooled one
        // nothing else holds or shows, see [`Pool::take`]): locked for
        // writing while the context draws into its memory, `h` rows of
        // `bytes_per_row` bytes, and unlocked before anyone else sees it.
        unsafe {
            if surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) != 0 {
                return None;
            }
            let painted = paint_into(&surface, (w, h), scale, |cx| {
                super::paint(cx, self.text, laid, self.content, None, None);
            });
            surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
            painted?;
        }
        Some(Raster {
            surface,
            place: None,
            size: self.size,
            scale,
            text: self.text.clone(),
            layout: self.layout.clone(),
        })
    }
}

/// Runs `paint` into the locked `surface` of `w` × `h` pixels, cleared,
/// y down in points at `scale`: as Core Animation hands a content layer's
/// delegate its context, font smoothing on (Core Animation smooths, which
/// darkens stems, in the backing stores of layers that are not opaque too;
/// a raster drawn without it looked lighter on every glyph).
///
/// # Safety
///
/// `surface` is locked for writing and is `w` × `h` `'BGRA'` pixels.
unsafe fn paint_into(
    surface: &IOSurfaceRef,
    (w, h): (usize, usize),
    scale: CGFloat,
    paint: impl FnOnce(&CGContext),
) -> Option<()> {
    // SAFETY: as the caller's.
    unsafe {
        paint_at(
            surface.base_address().as_ptr(),
            surface.bytes_per_row(),
            (w, h),
            scale,
            paint,
        )
    }
}

/// [`paint_into`] the `w` × `h` pixels at `base`, rows `bytes_per_row`
/// apart (a place in an atlas, or a whole surface).
///
/// # Safety
///
/// `base` is writable memory of `h` rows of `bytes_per_row` bytes, the
/// first `w * 4` of each this call's alone.
unsafe fn paint_at(
    base: *mut std::ffi::c_void,
    bytes_per_row: usize,
    (w, h): (usize, usize),
    scale: CGFloat,
    paint: impl FnOnce(&CGContext),
) -> Option<()> {
    // SAFETY: a constant of CoreGraphics.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: the surface's memory, locked by the caller, holds `h` rows of
    // `bytes_per_row` bytes and outlives the context, dropped here.
    let context = unsafe {
        CGBitmapContextCreate(
            base,
            w,
            h,
            8,
            bytes_per_row,
            Some(&space),
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        )
    }?;
    let c = Some(&*context);
    let full = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(w as CGFloat, h as CGFloat),
    );
    CGContext::clear_rect(c, full);
    CGContext::set_allows_font_smoothing(c, true);
    CGContext::set_should_smooth_fonts(c, true);
    // Memory's first row is the picture's top, which a layer shows at its
    // top: y down from there, in points.
    CGContext::translate_ctm(c, 0.0, h as CGFloat);
    CGContext::scale_ctm(c, scale, -scale);
    paint(&context);
    CGContext::flush(c);
    Some(())
}

/// An IOSurface of `w` × `h` premultiplied `'BGRA'` pixels in sRGB, the
/// space the texts' colors are in.
fn surface(w: usize, h: usize) -> Option<CFRetained<IOSurfaceRef>> {
    // SAFETY: constants of IOSurface.
    let (keys, row): ([&CFString; 5], usize) = unsafe {
        (
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfaceBytesPerRow,
                kIOSurfacePixelFormat,
            ],
            IOSurfaceRef::align_property(kIOSurfaceBytesPerRow, w * 4),
        )
    };
    let numbers = [
        CFNumber::new_i64(w as i64),
        CFNumber::new_i64(h as i64),
        CFNumber::new_i32(4),
        CFNumber::new_i64(row as i64),
        CFNumber::new_i32(BGRA),
    ];
    let values: Vec<&CFType> = numbers.iter().map(|n| n.as_ref()).collect();
    let properties = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    // SAFETY: the dictionary holds IOSurface's properties, numbers each.
    let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }?;
    // The window server matches the colors from sRGB to the display's
    // (`kCGColorSpaceSRGB`'s value is its name).
    let srgb = CFString::from_static_str("kCGColorSpaceSRGB");
    // SAFETY: a color space name is a valid `IOSurfaceColorSpace`.
    unsafe { surface.set_value(kIOSurfaceColorSpace, srgb.as_ref()) };
    Some(surface)
}

/// The surfaces of the rasters painted, by pixel size, to paint again
/// once nothing shows them: a recycled list cell paints a text of the same
/// size as the one it showed, and making an IOSurface is a call into the
/// kernel that costs more than painting a short text into it.
///
/// Once no batch came for [`QUIET`], the kept surfaces nothing shows are
/// made volatile ([`Pool::collect`]): their memory no longer counts as the
/// app's, which would otherwise keep the texts of a closed window (up to
/// [`POOL_BYTES`]), and the system may take it back under memory pressure.
/// Painting into one again makes it non-volatile first; what the system
/// took back reads as cleared memory, and [`paint_into`] clears it anyway.
static POOL: Pool = Pool::new();

/// At most this many surfaces of one size are kept to be reused.
const POOL_PER_SIZE: usize = 64;

/// At most this many bytes of surfaces are kept to be reused; past it, the
/// least recently used free ones are let go.
const POOL_BYTES: usize = 64 << 20;

/// How long no batch comes before the pool marks the surfaces nothing shows
/// volatile: time for the main thread to apply the last batch and for the
/// window server to let go of what it replaced. Batches that keep coming
/// (a list scrolling) paint into the surfaces they free again soon, and
/// marking those in between would cost two calls into the kernel each.
const QUIET: Duration = Duration::from_secs(1);

struct Pool {
    state: std::sync::Mutex<PoolState>,
    /// Whether a kept surface may not be volatile: a collection has
    /// something to look at.
    dirty: AtomicBool,
    /// When the last batch came ([`now`]).
    last_batch: AtomicU64,
    /// Whether a collection is due, so that one is at a time.
    armed: AtomicBool,
}

#[derive(Default)]
struct PoolState {
    sizes: FxHashMap<(usize, usize), Vec<Pooled>>,
    bytes: usize,
    /// Counts the surfaces taken, to tell the least recently used.
    clock: u64,
}

struct Pooled {
    surface: CFRetained<IOSurfaceRef>,
    used: u64,
    /// Whether it is volatile ([`Pool::collect`]).
    volatile: bool,
}

// SAFETY: IOSurfaces are shared between threads (and processes); the pool
// hands one out only while nothing else holds it.
unsafe impl Send for Pooled {}

impl Pooled {
    /// Whether nothing but the pool holds it, in this process (a layer's
    /// `contents`, a raster) or out of it (the window server showing it).
    fn free(&self) -> bool {
        self.surface.retain_count() == 1 && !self.surface.is_in_use()
    }

    /// Makes it non-volatile to paint into; whether it is.
    fn keep(&mut self) -> bool {
        if self.volatile {
            self.volatile = !purgeable(
                &self.surface,
                IOSurfacePurgeabilityState::PurgeableNonVolatile,
            );
        }
        !self.volatile
    }

    fn bytes(&self) -> usize {
        self.surface.bytes_per_row() * self.surface.height()
    }
}

impl Pool {
    const fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(PoolState {
                sizes: FxHashMap::with_hasher(rustc_hash::FxBuildHasher),
                bytes: 0,
                clock: 0,
            }),
            dirty: AtomicBool::new(false),
            last_batch: AtomicU64::new(0),
            armed: AtomicBool::new(false),
        }
    }

    /// Notes a batch handed over at `now` ([`now`]): once no other comes for
    /// [`QUIET`], the surfaces nothing shows are marked volatile. `after`
    /// looks again after a delay ([`collect_after`]).
    fn batch(&self, now: u64, after: impl FnOnce(Duration)) {
        self.last_batch.store(now, Ordering::SeqCst);
        if self.dirty.load(Ordering::SeqCst) && !self.armed.swap(true, Ordering::SeqCst) {
            after(QUIET);
        }
    }

    /// The collection due at `now`: marks the surfaces nothing shows
    /// volatile if no batch came for [`QUIET`], else waits for the rest of
    /// it.
    fn due(&self, now: u64, after: impl FnOnce(Duration)) {
        // Disarmed first: a batch noted from here on arms a collection of
        // its own, and one noted before is seen below.
        self.armed.store(false, Ordering::SeqCst);
        let quiet =
            Duration::from_nanos(now.saturating_sub(self.last_batch.load(Ordering::SeqCst)));
        if quiet >= QUIET {
            self.collect();
        } else if !self.armed.swap(true, Ordering::SeqCst) {
            after(QUIET - quiet);
        }
    }

    /// Marks the kept surfaces nothing shows volatile.
    fn collect(&self) {
        let Ok(mut pool) = self.state.lock() else {
            return;
        };
        let mut dirty = false;
        for pooled in pool.sizes.values_mut().flatten() {
            if !pooled.volatile && pooled.free() {
                pooled.volatile = purgeable(
                    &pooled.surface,
                    IOSurfacePurgeabilityState::PurgeableVolatile,
                );
            }
            dirty |= !pooled.volatile;
        }
        self.dirty.store(dirty, Ordering::SeqCst);
    }

    /// A surface of `w` × `h` pixels to paint into: a free pooled one, or a
    /// new one, kept to be reused once nothing shows it.
    ///
    /// The pool is locked only to look a surface up and to keep a new one:
    /// making an IOSurface is a call into the kernel, and a batch's paint
    /// threads all take surfaces at once. While a window is resized every
    /// text's size is new, so each take makes one: made under the lock,
    /// the threads would wait on each other's and paint in turn.
    fn take(&self, w: usize, h: usize) -> Option<CFRetained<IOSurfaceRef>> {
        let Ok(mut pool) = self.state.lock() else {
            return surface(w, h);
        };
        pool.clock += 1;
        let clock = pool.clock;
        if let Some(pooled) = pool
            .sizes
            .get_mut(&(w, h))
            .and_then(|list| list.iter_mut().find(|p| p.free()))
            && pooled.keep()
        {
            pooled.used = clock;
            self.dirty.store(true, Ordering::SeqCst);
            return Some(pooled.surface.clone());
        }
        drop(pool);
        let surface = surface(w, h)?;
        let Ok(mut pool) = self.state.lock() else {
            return Some(surface);
        };
        let list = pool.sizes.entry((w, h)).or_default();
        if list.len() >= POOL_PER_SIZE {
            return Some(surface);
        }
        list.push(Pooled {
            surface: surface.clone(),
            used: clock,
            volatile: false,
        });
        self.dirty.store(true, Ordering::SeqCst);
        pool.bytes += surface.bytes_per_row() * surface.height();
        let freed = if pool.bytes > POOL_BYTES {
            pool.trim()
        } else {
            Vec::new()
        };
        drop(pool);
        // Let go with the pool unlocked: freeing a surface is a call into
        // the kernel too.
        drop(freed);
        Some(surface)
    }
}

impl PoolState {
    /// Takes out the least recently used free surfaces until the pool is
    /// within [`POOL_BYTES`] (or none is free), for the caller to let go
    /// once the pool is unlocked.
    #[must_use]
    fn trim(&mut self) -> Vec<Pooled> {
        let mut out = Vec::new();
        let mut free: Vec<(u64, (usize, usize))> = self
            .sizes
            .iter()
            .flat_map(|(size, list)| {
                list.iter()
                    .filter(|p| p.free())
                    .map(move |p| (p.used, *size))
            })
            .collect();
        free.sort_unstable();
        for (used, size) in free {
            if self.bytes <= POOL_BYTES * 3 / 4 {
                break;
            }
            let Some(list) = self.sizes.get_mut(&size) else {
                continue;
            };
            if let Some(i) = list.iter().position(|p| p.used == used && p.free()) {
                let pooled = list.swap_remove(i);
                self.bytes -= pooled.bytes();
                out.push(pooled);
            }
            if list.is_empty() {
                self.sizes.remove(&size);
            }
        }
        out
    }
}

/// Sets `surface`'s purgeability; whether it took.
fn purgeable(surface: &IOSurfaceRef, state: IOSurfacePurgeabilityState) -> bool {
    let mut old = 0;
    // SAFETY: `old` is a place for the state it had.
    unsafe { surface.set_purgeable(state.0, &mut old) == libc::KERN_SUCCESS }
}

/// Nanoseconds since the pool first looked at the time.
fn now() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_nanos() as u64
}

/// Runs [`POOL`]'s due collection after `delay`, on a queue of the
/// system's: neither the main thread nor the engine's waits for it.
fn collect_after(delay: Duration) {
    let when = DispatchTime::NOW.time(delay.as_nanos().try_into().unwrap_or(i64::MAX));
    let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
        DispatchQoS::Utility,
    ));
    if let Err(err) = queue.after(when, || POOL.due(now(), collect_after)) {
        log::warn!("text: cannot schedule the surface pool's collection: {err:?}");
        // The next batch tries again.
        POOL.armed.store(false, Ordering::SeqCst);
    }
}

/// Shows `raster` in `layer`, the content layer of a text drawn with
/// nothing the raster leaves out; whether it could (the layer's size and
/// density are those it was painted for).
pub(super) fn show(layer: &CALayer, raster: &Raster) -> bool {
    if layer.bounds().size != raster.size || layer.contentsScale() != raster.scale {
        return false;
    }
    let ptr = &*raster.surface as *const IOSurfaceRef as *mut objc2::runtime::AnyObject;
    // SAFETY: an IOSurfaceRef is an Objective-C object (`IOSurface`,
    // toll-free bridged); retained for the layer.
    let Some(object) = (unsafe { Retained::retain(ptr) }) else {
        return false;
    };
    // Its place in an atlas, as a fraction of the atlas (y down: the
    // atlas's first row is the picture's top), or all of its own surface.
    let rect = match raster.place {
        Some((x, y, w, h)) => {
            let (sw, sh) = (
                raster.surface.width() as CGFloat,
                raster.surface.height() as CGFloat,
            );
            CGRect::new(
                CGPoint::new(x as CGFloat / sw, y as CGFloat / sh),
                CGSize::new(w as CGFloat / sw, h as CGFloat / sh),
            )
        }
        None => UNIT,
    };
    if layer.contentsRect() != rect {
        layer.setContentsRect(rect);
    }
    // SAFETY: an IOSurface is a valid `contents` object.
    unsafe { layer.setContents(Some(&object)) };
    true
}

/// All of a layer's contents.
pub(crate) const UNIT: CGRect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 1.0));

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, sync::Arc, time::Duration};

    use nsh_core::{
        AttributedText, Bounds, Color, MountBatch, MountItem, Point, Points, ResolvedTextStyle,
        Size, TextEngine,
    };
    use objc2::{ClassType, define_class, msg_send, rc::Retained};
    use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextGetBitmapInfo, CGBitmapContextGetBitsPerPixel,
        CGBitmapContextGetBytesPerRow, CGBitmapContextGetData, CGBitmapContextGetHeight,
        CGBitmapContextGetWidth, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    };
    use objc2_io_surface::{IOSurfaceLockOptions, IOSurfacePurgeabilityState, IOSurfaceRef};
    use objc2_quartz_core::CALayer;

    use super::{super::CoreTextEngine, POOL, Place, Pool, QUIET, Rasters, State, prerender};

    /// What the probe layer paints.
    type Paint = Box<dyn Fn(&CGContext)>;

    thread_local! {
        /// What the probe layer paints, and the pixels Core Animation's
        /// backing store held after it did (RGBA, top row first).
        static PROBE: RefCell<(Option<Paint>, Option<Pixels>)> =
            RefCell::new((None, None));
    }

    /// Premultiplied RGBA bytes, `w` × `h`, top row first.
    struct Pixels {
        w: usize,
        h: usize,
        rgba: Vec<u8>,
    }

    /// The bitmap of `cx` as RGBA bytes, top row first.
    fn read_bitmap(cx: &CGContext) -> Pixels {
        let c = Some(cx);
        let data = CGBitmapContextGetData(c).cast::<u8>();
        assert!(
            !data.is_null(),
            "Core Animation's context is a bitmap context"
        );
        assert_eq!(CGBitmapContextGetBitsPerPixel(c), 32, "8 bits a channel");
        let (w, h, stride) = (
            CGBitmapContextGetWidth(c),
            CGBitmapContextGetHeight(c),
            CGBitmapContextGetBytesPerRow(c),
        );
        let info = CGBitmapContextGetBitmapInfo(c).0;
        let alpha = info & 0x1f;
        let little = info & 0x7000 == CGImageByteOrderInfo::Order32Little.0;
        let alpha_first = alpha == CGImageAlphaInfo::PremultipliedFirst.0
            || alpha == CGImageAlphaInfo::First.0
            || alpha == CGImageAlphaInfo::NoneSkipFirst.0;
        // Where R, G, B and A are in a pixel's four bytes.
        let order: [usize; 4] = match (little, alpha_first) {
            (true, true) => [2, 1, 0, 3],
            (true, false) => [3, 2, 1, 0],
            (false, true) => [1, 2, 3, 0],
            (false, false) => [0, 1, 2, 3],
        };
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // SAFETY: the context's own `h` rows of `stride` bytes.
            let row = unsafe { std::slice::from_raw_parts(data.add(y * stride), w * 4) };
            for px in row.as_chunks::<4>().0 {
                rgba.extend(order.iter().map(|&i| px[i]));
            }
        }
        Pixels { w, h, rgba }
    }

    define_class!(
        /// A layer that paints what [`PROBE`] holds in the context Core
        /// Animation gives it, and keeps what its backing store then holds.
        #[unsafe(super(CALayer))]
        #[name = "NshTextRasterProbe"]
        struct Probe;

        impl Probe {
            #[unsafe(method(drawInContext:))]
            fn draw_in_context(&self, cx: &CGContext) {
                let c = Some(cx);
                CGContext::save_g_state(c);
                // As the content layer's delegate: top down.
                if !self.contentsAreFlipped() {
                    CGContext::translate_ctm(c, 0.0, self.bounds().size.height);
                    CGContext::scale_ctm(c, 1.0, -1.0);
                }
                PROBE.with(|p| {
                    if let Some(paint) = &p.borrow().0 {
                        paint(cx);
                    }
                });
                CGContext::restore_g_state(c);
                CGContext::flush(c);
                let pixels = read_bitmap(cx);
                PROBE.with(|p| p.borrow_mut().1 = Some(pixels));
            }
        }
    );

    /// What Core Animation draws in a content layer of `size` points at
    /// `scale` for `paint`: the reference a raster must match.
    fn drawn_by_core_animation(
        size: CGSize,
        scale: CGFloat,
        paint: Box<dyn Fn(&CGContext)>,
    ) -> Pixels {
        PROBE.with(|p| *p.borrow_mut() = (Some(paint), None));
        // SAFETY: `+new` of a CALayer subclass.
        let layer: Retained<Probe> = unsafe { msg_send![Probe::class(), new] };
        layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), size));
        layer.setContentsScale(scale);
        layer.setDrawsAsynchronously(false);
        layer.setNeedsDisplay();
        layer.displayIfNeeded();
        PROBE
            .with(|p| p.borrow_mut().1.take())
            .expect("Core Animation drew the layer")
    }

    fn text_item(engine: &CoreTextEngine, id: u32) -> (MountItem, Size<Points>) {
        let mut text = AttributedText::default();
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            line_height: Points(20.0),
            ..ResolvedTextStyle::default()
        };
        text.push("Painted off the main thread\n", style);
        // Gray and a color, as a dark theme's text and links.
        text.push(
            "Two lines, ",
            ResolvedTextStyle {
                color: Color(0xd4d4_d4ff),
                ..style
            },
        );
        text.push(
            "a link",
            ResolvedTextStyle {
                color: Color(0x3b82_f6ff),
                font_weight: 600,
                ..style
            },
        );
        let text = Arc::new(text);
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, Some(Points(240.0)));
        let layout = engine.layout(&prepared, size);
        let item = MountItem::Text {
            id,
            text,
            layout,
            content: Bounds::new(Point::new(Points(4.0), Points(3.0)), size),
        };
        (item, size)
    }

    /// The engine thread paints a batch's texts whose views get a frame in
    /// it, only for the item that put them there, and pixel for pixel as
    /// Core Animation draws them in the content layer's own backing store
    /// (font smoothing included; colors within a step of rounding, as the
    /// backing store's color space may not be sRGB).
    #[test]
    fn a_batch_paints_its_framed_texts_as_core_animation_draws_them() {
        let engine = CoreTextEngine::default();
        let (framed, size) = text_item(&engine, 2);
        let (unframed, _) = text_item(&engine, 4);
        let view = Size::new(size.width + Points(8.0), size.height + Points(6.0));
        let batch = MountBatch {
            items: vec![
                MountItem::Frame {
                    id: 2,
                    frame: Bounds::new(Point::default(), view),
                },
                framed.clone(),
                unframed,
            ],
        };
        let scale: CGFloat = 2.0;
        let mut rasters = prerender(&batch, scale, &mut State::default());
        let MountItem::Text {
            text,
            layout,
            content,
            ..
        } = &framed
        else {
            unreachable!()
        };
        // Another item of the same view does not take it.
        let other = Arc::new(AttributedText::default());
        assert!(rasters.take(2, &other, layout).is_none());
        assert!(rasters.take(4, text, layout).is_none());
        let raster = rasters.take(2, text, layout).expect("a raster");
        let points = CGSize::new(view.width.0 as CGFloat, view.height.0 as CGFloat);
        let (w, h) = (
            (points.width * scale).ceil() as usize,
            (points.height * scale).ceil() as usize,
        );
        assert_eq!((raster.surface.width(), raster.surface.height()), (w, h));

        let (text, layout, content) = (text.clone(), layout.clone(), *content);
        let expected = drawn_by_core_animation(
            points,
            scale,
            Box::new(move |cx| {
                let laid = layout.downcast::<super::super::CoreTextLayout>().unwrap();
                super::super::paint(cx, &text, laid, content, None, None);
            }),
        );
        assert_eq!((expected.w, expected.h), (w, h), "the backing store's size");

        let surface = &raster.surface;
        // SAFETY: locked for reading while its rows are compared; `'BGRA'`
        // pixels, `h` rows of `bytes_per_row` bytes.
        let (mut worst, mut differing, mut inked) = (0u8, 0usize, false);
        unsafe {
            assert_eq!(
                surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()),
                0
            );
            let base = surface.base_address().as_ptr().cast::<u8>();
            let stride = surface.bytes_per_row();
            for y in 0..h {
                let row = std::slice::from_raw_parts(base.add(y * stride), w * 4);
                for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                    let ours = [px[2], px[1], px[0], px[3]];
                    let at = (y * w + x) * 4;
                    let theirs = &expected.rgba[at..at + 4];
                    inked |= ours[3] != 0;
                    // Coverage must match exactly; colors to a step.
                    assert_eq!(ours[3], theirs[3], "alpha at ({x}, {y})");
                    let diff = (0..3)
                        .map(|i| ours[i].abs_diff(theirs[i]))
                        .max()
                        .unwrap_or(0);
                    worst = worst.max(diff);
                    differing += usize::from(diff > 0);
                }
            }
            surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        }
        assert!(inked, "the text is painted");
        assert!(
            worst <= 2,
            "colors differ by up to {worst} in {differing} pixels"
        );
    }

    /// A batch's small texts share one atlas, each in a place of its own
    /// that no other overlaps, painted as Core Animation draws it there.
    #[test]
    fn a_batch_packs_its_texts_into_one_atlas() {
        let engine = CoreTextEngine::default();
        let scale: CGFloat = 2.0;
        let mut items = Vec::new();
        let mut views = Vec::new();
        for id in 20..26 {
            let (item, size) = text_item(&engine, id);
            let view = Size::new(
                size.width + Points(8.0 + id as f32),
                size.height + Points(6.0),
            );
            items.push(MountItem::Frame {
                id,
                frame: Bounds::new(Point::default(), view),
            });
            items.push(item.clone());
            views.push((item, view));
        }
        let mut rasters = prerender(&MountBatch { items }, scale, &mut State::default());
        let mut taken = Vec::new();
        for (item, view) in &views {
            let MountItem::Text {
                id,
                text,
                layout,
                content,
            } = item
            else {
                unreachable!()
            };
            let raster = rasters.take(*id, text, layout).expect("a raster");
            let (x, y, w, h) = raster.place.expect("in an atlas");
            let points = CGSize::new(view.width.0 as CGFloat, view.height.0 as CGFloat);
            assert_eq!(
                (w, h),
                (
                    (points.width * scale).ceil() as usize,
                    (points.height * scale).ceil() as usize
                )
            );
            assert!(x + w <= raster.surface.width() && y + h <= raster.surface.height());
            let (text, layout, content) = (text.clone(), layout.clone(), *content);
            let expected = drawn_by_core_animation(
                points,
                scale,
                Box::new(move |cx| {
                    let laid = layout.downcast::<super::super::CoreTextLayout>().unwrap();
                    super::super::paint(cx, &text, laid, content, None, None);
                }),
            );
            assert_matches(&raster.surface, (x, y, w, h), &expected);
            taken.push(raster);
        }
        for a in &taken {
            assert!(std::ptr::eq(&*a.surface, &*taken[0].surface), "one atlas");
        }
        for (i, a) in taken.iter().enumerate() {
            let (ax, ay, aw, ah) = a.place.unwrap();
            for b in &taken[i + 1..] {
                let (bx, by, bw, bh) = b.place.unwrap();
                let apart = ax + aw <= bx || bx + bw <= ax || ay + ah <= by || by + bh <= ay;
                assert!(apart, "places overlap");
            }
        }
    }

    /// The `place` of `surface` holds `expected`: coverage exactly, colors
    /// within a step of rounding.
    fn assert_matches(surface: &IOSurfaceRef, (x0, y0, w, h): Place, expected: &Pixels) {
        assert_eq!((expected.w, expected.h), (w, h), "the backing store's size");
        let (mut worst, mut inked) = (0u8, false);
        // SAFETY: locked for reading while its rows are compared.
        unsafe {
            assert_eq!(
                surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()),
                0
            );
            let base = surface.base_address().as_ptr().cast::<u8>();
            let stride = surface.bytes_per_row();
            for y in 0..h {
                let row = std::slice::from_raw_parts(base.add((y0 + y) * stride + x0 * 4), w * 4);
                for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                    let ours = [px[2], px[1], px[0], px[3]];
                    let at = (y * w + x) * 4;
                    let theirs = &expected.rgba[at..at + 4];
                    inked |= ours[3] != 0;
                    assert_eq!(ours[3], theirs[3], "alpha at ({x}, {y})");
                    let diff = (0..3)
                        .map(|i| ours[i].abs_diff(theirs[i]))
                        .max()
                        .unwrap_or(0);
                    worst = worst.max(diff);
                }
            }
            surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
        }
        assert!(inked, "the text is painted");
        assert!(worst <= 2, "colors differ by up to {worst}");
    }

    #[test]
    fn updated_text_reuses_remembered_frame_size_until_deleted() {
        let engine = CoreTextEngine::default();
        let mut state = State::default();
        let scale: CGFloat = 2.0;

        // Batch 1: initial frame + text yields a raster and remembers the size.
        let (first, size) = text_item(&engine, 2);
        let view = Size::new(size.width + Points(8.0), size.height + Points(6.0));
        let mut rasters = prerender(
            &MountBatch {
                items: vec![
                    MountItem::Frame {
                        id: 2,
                        frame: Bounds::new(Point::default(), view),
                    },
                    first.clone(),
                ],
            },
            scale,
            &mut state,
        );
        let MountItem::Text {
            text: first_text,
            layout: first_layout,
            content,
            ..
        } = &first
        else {
            unreachable!()
        };
        assert!(rasters.take(2, first_text, first_layout).is_some());

        // Batch 2: updated text with a new layout (e.g. a recycled List cell)
        // and no MountItem::Frame reuses the remembered view size.
        let (second, _) = text_item(&engine, 2);
        let MountItem::Text {
            text: second_text,
            layout: second_layout,
            ..
        } = &second
        else {
            unreachable!()
        };
        let mut rasters = prerender(
            &MountBatch {
                items: vec![second.clone()],
            },
            scale,
            &mut state,
        );
        assert!(rasters.take(2, second_text, second_layout).is_some());

        // Batch 3: same layout at the same size (e.g. partial color redraw)
        // skips pre-rendering so partial invalidation keeps its backing store.
        let recolored_text = second_text.clone();
        let mut rasters = prerender(
            &MountBatch {
                items: vec![MountItem::Text {
                    id: 2,
                    text: recolored_text.clone(),
                    layout: second_layout.clone(),
                    content: *content,
                }],
            },
            scale,
            &mut state,
        );
        assert!(rasters.take(2, &recolored_text, second_layout).is_none());

        // Batch 4 & 5: deleting the node forgets its frame size.
        let _ = prerender(
            &MountBatch {
                items: vec![MountItem::Delete { id: 2 }],
            },
            scale,
            &mut state,
        );
        let (after_delete, _) = text_item(&engine, 2);
        let MountItem::Text {
            text: after_text,
            layout: after_layout,
            ..
        } = &after_delete
        else {
            unreachable!()
        };
        let mut rasters = prerender(
            &MountBatch {
                items: vec![after_delete.clone()],
            },
            scale,
            &mut state,
        );
        assert!(rasters.take(2, after_text, after_layout).is_none());
    }

    /// Live resize: every text's view changes size each frame, so no pooled
    /// surface fits and each is new; the frame before stays shown (held)
    /// until the next is painted. `cargo test -p nsh-platform-macos --lib
    /// --release resize_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "live-resize timing benchmark"]
    fn resize_bench() {
        let engine = CoreTextEngine::default();
        let n: u32 = std::env::var("BENCH_TEXTS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);
        let frames: usize = std::env::var("BENCH_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        let items: Vec<(MountItem, Size<Points>)> =
            (0..n).map(|i| text_item(&engine, 10_000 + i)).collect();
        let mut state = State::default();
        let mut shown: Option<Rasters> = None;
        let mut times = Vec::new();
        for f in 0..frames {
            let mut batch = MountBatch { items: Vec::new() };
            for (item, size) in &items {
                let MountItem::Text { id, .. } = item else {
                    unreachable!()
                };
                let view = Size::new(
                    size.width + Points(8.0 + f as f32),
                    size.height + Points(6.0),
                );
                batch.items.push(MountItem::Frame {
                    id: *id,
                    frame: Bounds::new(Point::default(), view),
                });
                batch.items.push(item.clone());
            }
            let t = std::time::Instant::now();
            let rasters = prerender(&batch, 2.0, &mut state);
            times.push(t.elapsed().as_secs_f64() * 1e3);
            assert_eq!(rasters.0.len(), n as usize);
            shown = Some(rasters);
        }
        drop(shown);
        let warm = &mut times[5..];
        warm.sort_by(f64::total_cmp);
        let at = |q: f64| warm[((warm.len() - 1) as f64 * q).round() as usize];
        println!(
            "prerender {n} texts x {} frames: p50 {:.2}ms p95 {:.2}ms max {:.2}ms",
            warm.len(),
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }

    #[test]
    fn a_surface_nothing_holds_is_painted_again() {
        // Sizes no other test uses, so the shared pool is this test's.
        let (w, h) = (37, 23);
        let first = POOL.take(w, h).unwrap();
        let held = POOL.take(w, h).unwrap();
        // One still held (as by a raster or a layer's contents) is not
        // handed out again.
        assert!(!std::ptr::eq(&*first, &*held));
        let ptr: *const IOSurfaceRef = &*first;
        drop(first);
        let again = POOL.take(w, h).unwrap();
        assert!(std::ptr::eq(&*again, ptr));
        assert_eq!((again.width(), again.height()), (w, h));
        drop(held);
        // Another size never gets it.
        let other = POOL.take(w + 1, h).unwrap();
        assert!(!std::ptr::eq(&*other, ptr));
    }

    /// The purgeability `surface` has.
    fn purgeability(surface: &IOSurfaceRef) -> IOSurfacePurgeabilityState {
        let mut state = 0;
        // SAFETY: `state` is a place for the state it has.
        let read = unsafe {
            surface.set_purgeable(
                IOSurfacePurgeabilityState::PurgeableKeepCurrent.0,
                &mut state,
            )
        };
        assert_eq!(read, libc::KERN_SUCCESS);
        IOSurfacePurgeabilityState(state)
    }

    /// Runs `f` with the surface at `ptr` that `pool` keeps.
    fn with_kept<R>(
        pool: &Pool,
        ptr: *const IOSurfaceRef,
        f: impl FnOnce(&IOSurfaceRef) -> R,
    ) -> R {
        let state = pool.state.lock().unwrap();
        let pooled = state
            .sizes
            .values()
            .flatten()
            .find(|p| std::ptr::eq(&*p.surface, ptr))
            .expect("the pool keeps it");
        f(&pooled.surface)
    }

    /// Whether the surface at `ptr` that `pool` keeps is volatile (the
    /// system may also have taken its memory back already: empty).
    fn volatile(pool: &Pool, ptr: *const IOSurfaceRef) -> bool {
        with_kept(pool, ptr, purgeability) != IOSurfacePurgeabilityState::PurgeableNonVolatile
    }

    #[test]
    fn a_surface_nothing_shows_is_volatile_until_painted_again() {
        let pool = Pool::new();
        let (w, h) = (40, 20);
        let shown = pool.take(w, h).unwrap();
        let freed = pool.take(w, h).unwrap();
        let ptr: *const IOSurfaceRef = &*freed;
        drop(freed);
        pool.collect();
        // What nothing shows no longer counts as the app's memory; what a
        // layer still shows (as `shown`) stays as it is.
        assert!(volatile(&pool, ptr));
        assert_eq!(
            purgeability(&shown),
            IOSurfacePurgeabilityState::PurgeableNonVolatile
        );
        // Taken again, it is the app's to paint into.
        let again = pool.take(w, h).unwrap();
        assert!(std::ptr::eq(&*again, ptr));
        assert_eq!(
            purgeability(&again),
            IOSurfacePurgeabilityState::PurgeableNonVolatile
        );
    }

    #[test]
    fn a_surface_the_window_server_still_shows_is_not_volatile() {
        let pool = Pool::new();
        let surface = pool.take(40, 21).unwrap();
        let ptr: *const IOSurfaceRef = &*surface;
        // As the window server does while it shows a layer's contents
        // after the layer let go of them.
        surface.increment_use_count();
        drop(surface);
        pool.collect();
        assert!(!volatile(&pool, ptr));
        with_kept(&pool, ptr, IOSurfaceRef::decrement_use_count);
        pool.collect();
        assert!(volatile(&pool, ptr));
    }

    #[test]
    fn a_collection_waits_for_the_batches_to_keep_quiet() {
        let ms = |ms: u64| ms * 1_000_000;
        let pool = Pool::new();
        let mut due = Vec::new();
        // Nothing kept, nothing to collect.
        pool.batch(ms(0), |delay| due.push(delay));
        assert!(due.is_empty());
        let shown = pool.take(40, 22).unwrap();
        let ptr: *const IOSurfaceRef = &*shown;
        pool.batch(ms(0), |delay| due.push(delay));
        assert_eq!(due, [QUIET]);
        // One collection at a time.
        pool.batch(ms(400), |delay| due.push(delay));
        assert_eq!(due, [QUIET]);
        drop(shown);
        // Due 600ms after the last batch: it waits for the rest.
        pool.due(ms(1000), |delay| due.push(delay));
        assert_eq!(due, [QUIET, Duration::from_millis(400)]);
        assert!(!volatile(&pool, ptr));
        // Quiet long enough: what nothing shows is marked, and the next
        // batch has nothing to collect.
        pool.due(ms(1400), |delay| due.push(delay));
        assert!(volatile(&pool, ptr));
        pool.batch(ms(2000), |delay| due.push(delay));
        assert_eq!(due, [QUIET, Duration::from_millis(400)]);
        // Painted into again, it is to be collected again.
        let again = pool.take(40, 22).unwrap();
        assert!(std::ptr::eq(&*again, ptr));
        pool.batch(ms(2100), |delay| due.push(delay));
        assert_eq!(due, [QUIET, Duration::from_millis(400), QUIET]);
    }
}
