//! A long drawing panned as a whole (and maybe zoomed,
//! [`nsh_core::canvas::tiles`]) shown as tiles: each rasterized once on a
//! global queue at a zoom level, and a pan or zoom only moves and scales
//! them (a transform on the layer holding them), without replaying the
//! drawing on the main thread.
//!
//! The view's layer gets a clipping layer where the content layer would be
//! ([`TileLayers`]), holding a container transformed by the pan and the
//! zoom; each tile is a sublayer of it, at its area in content points,
//! showing a [`TILE_PX`]-pixel `CGImage`. A frame plans with
//! [`TileCache::plan`]: tiles not ready are stood in for by others (another
//! level's, the previous drawing's) and rasterized meanwhile, at most
//! [`max_jobs`] at a time, the nearest to the view's center first. The
//! level follows the zoom once it has rested [`SETTLE_MS`].
//!
//! A tile replays every operation that sets the state, but only the paints
//! that reach it ([`PaintIndex`], built once per drawing and slot values by
//! the first job that needs it), with image parts and text lines kept from
//! tile to tile ([`TileCaches`]).
//!
//! Other slots are shown once they rest [`SETTLE_MS`]
//! ([`CanvasState::set_tiled_args`]): then, as for a new drawing or an
//! image that loaded, the tiles are rasterized again while the old ones
//! stand in. Tiles replay with the images loaded when they started.

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use dispatch2::{
    DispatchQueue, DispatchQueueGlobalPriority, DispatchTime, GlobalQueueIdentifier,
    MainThreadBound,
};
use nsh_core::{
    animation::AnimationValue,
    canvas::{
        CanvasOp, Drawing, Num,
        tiles::{
            MIN_TILED_OPS, PaintIndex, PanZoom, SETTLE_MS, TILE_BUDGET_BYTES, TILE_PX, TileCache,
            TileKey, budget_for, content_bounds, fitting_level, level_for, tile_cull_rect,
            tile_transform, tiles_enabled, visible_tiles,
        },
    },
    geometry::{Bounds, Point, Points, Size, size},
};
use nsh_platform_apple::{canvas_colors::DrawingColors, canvas_image::bitmap_context};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBitmapContextCreateImage, CGContext, CGImage};
use objc2_quartz_core::{CALayer, CATransform3D};
use rustc_hash::FxHashMap;

use super::{CanvasState, ImageParts, Replay, lines::TextCache, slot_number};
use crate::{image::CanvasBitmap, view::NshView};

/// How many tiles of a canvas are rasterized at once: one per core, 4 to
/// 8; few enough that the ones nearest the view's center, asked for first,
/// are not queued behind the rest.
fn max_jobs() -> usize {
    static JOBS: OnceLock<usize> = OnceLock::new();
    *JOBS.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(4, 8)
    })
}

/// The bytes of a tile's pixels.
const TILE_BYTES: usize = (TILE_PX * TILE_PX * 4) as usize;

/// The content of a drawing whose bounds are unknown: tiles are then
/// limited by the view only.
const EVERYWHERE: f32 = 1e7;

/// Whether `ops`, panned by `pz` (`nsh_core::canvas::tiles::pan_zoom`),
/// are drawn as tiles: with at least [`MIN_TILED_OPS`] operations after
/// the pan, unless `NSH_CANVAS_TILES=0`.
fn tiled(ops: &[CanvasOp], pz: &PanZoom) -> bool {
    tiles_enabled() && ops.len() - (pz.index + 1) >= MIN_TILED_OPS
}

/// A canvas drawn as tiles ([`CanvasState::tiled`]).
pub(super) struct TiledCanvas {
    /// Tells this canvas's rasterized tiles from those of one made since
    /// (the cache's epochs start again).
    id: u64,
    pz: PanZoom,
    generation: u64,
    cache: TileCache<CFRetained<CGImage>>,
    /// The cache's budget: it follows the view's size and pixel ratio
    /// ([`budget_for`]).
    budget: usize,
    /// What the content paints, in content points.
    content: Bounds<Points>,
    /// The slot values the tiles show: those other than the pan's and the
    /// zoom's change the tiles only once they rest ([`SETTLE_MS`]).
    shown_args: Vec<Option<AnimationValue>>,
    /// Another slot changed since the last frame.
    args_changed: bool,
    /// When other slots last changed, while the tiles do not show them.
    quiet_since: Option<Instant>,
    /// The cache's epoch, for jobs to skip a tile no longer wanted.
    current: Arc<AtomicU64>,
    /// What the jobs of the current epoch replay: made by the first frame
    /// that rasterizes, dropped when what tiles show changes.
    snapshot: Option<Arc<Snapshot>>,
    /// Counts snapshots, for the caches to tell a new one.
    snapshots: u64,
    /// The jobs' image parts and text lines, one set per job running.
    caches: Arc<Mutex<Vec<TileCaches>>>,
    /// How often the tiles were made to show new values (tests count it).
    #[cfg(test)]
    invalidations: u32,
    /// The level tiles are rasterized at: `None` before the first frame.
    level: Option<i32>,
    /// The zoom of the last frame, and when it last changed.
    zoom: f32,
    zoomed_at: Option<Instant>,
    /// Device pixels per point, 0 until the view says.
    pixel_ratio: f32,
    /// The tiles being rasterized, by the epoch they started for.
    pending: Vec<(u64, TileKey)>,
    /// A timer waits for the zoom to rest.
    settling: bool,
    layers: Option<TileLayers>,
}

impl TiledCanvas {
    fn new(pz: PanZoom) -> Self {
        static IDS: AtomicU64 = AtomicU64::new(0);
        TiledCanvas {
            id: IDS.fetch_add(1, Ordering::Relaxed),
            pz,
            generation: 0,
            cache: TileCache::new(TILE_BUDGET_BYTES),
            budget: TILE_BUDGET_BYTES,
            content: everywhere(),
            shown_args: Vec::new(),
            args_changed: false,
            quiet_since: None,
            current: Arc::default(),
            snapshot: None,
            snapshots: 0,
            caches: Arc::default(),
            #[cfg(test)]
            invalidations: 0,
            level: None,
            zoom: f32::NAN,
            zoomed_at: None,
            pixel_ratio: 0.0,
            pending: Vec::new(),
            settling: false,
            layers: None,
        }
    }

    /// The first operation after the pan, and the zoom.
    fn content_start(pz: PanZoom) -> usize {
        pz.index + 1 + usize::from(pz.zoom.is_some())
    }

    /// Whether slot `k` is the pan's or the zoom's.
    fn owns(&self, k: u16) -> bool {
        [Some(self.pz.x), Some(self.pz.y), self.pz.zoom].contains(&Some(Num::Slot(k)))
    }

    /// What the tiles show changed (a new drawing, other slots at `args`):
    /// the tiles so far stand in until the new ones are ready.
    fn invalidate(&mut self, ops: &[CanvasOp], args: &[Option<AnimationValue>]) {
        self.generation += 1;
        self.cache.set_drawing(self.generation);
        self.shown_args.clear();
        self.shown_args.extend_from_slice(args);
        self.args_changed = false;
        self.quiet_since = None;
        self.snapshot = None;
        self.content = content_bounds(ops, &self.pz, |s| slot_number(&self.shown_args, s))
            .unwrap_or_else(everywhere);
        #[cfg(test)]
        {
            self.invalidations += 1;
        }
    }

    /// The pan, in the view's points, and the zoom now.
    fn pan_zoom_now(&self, args: &[Option<AnimationValue>]) -> ((f32, f32), f32) {
        let n = |v: Num| v.get(|s| slot_number(args, s));
        ((n(self.pz.x), n(self.pz.y)), self.pz.zoom.map_or(1.0, n))
    }
}

fn everywhere() -> Bounds<Points> {
    Bounds {
        origin: Point::new(Points(-EVERYWHERE), Points(-EVERYWHERE)),
        size: Size::new(Points(2.0 * EVERYWHERE), Points(2.0 * EVERYWHERE)),
    }
}

/// What a frame of a tiled canvas shows.
pub(super) struct Composite {
    size: CGSize,
    /// The pan, rounded to device pixels, and the zoom.
    pan: (f64, f64),
    zoom: f64,
    /// The level the tiles are planned at.
    pub(super) level: i32,
    /// The tiles, stand-ins first, with their areas in content points.
    pub(super) tiles: Vec<(TileKey, CFRetained<CGImage>, CGRect)>,
}

/// A frame of a tiled canvas ([`CanvasState::tile_frame`]).
pub(super) struct Frame {
    pub(super) composite: Composite,
    /// The tiles to rasterize now.
    pub(super) jobs: Vec<Job>,
    /// When to plan again for the zoom's level, once it rests.
    pub(super) settle_in: Option<Duration>,
}

/// What tiles replay: the drawing, its loaded images and the slot values
/// the tiles show, and where its paints are.
struct Snapshot {
    /// Tells the caches a new snapshot ([`TileCaches`]).
    id: u64,
    drawing: Arc<Drawing>,
    images: FxHashMap<Arc<str>, Option<CanvasBitmap>>,
    colors: Arc<DrawingColors>,
    args: Vec<Option<AnimationValue>>,
    pz: PanZoom,
    /// Built by the first job that needs it, off the main thread.
    index: OnceLock<PaintIndex>,
}

impl Snapshot {
    fn index(&self) -> &PaintIndex {
        self.index.get_or_init(|| {
            PaintIndex::build(&self.drawing.ops, &self.pz, |k| slot_number(&self.args, k))
        })
    }
}

/// The image parts and text lines of one job, kept for the next: a tile
/// laid out its texts and cut its sprites again otherwise. A job takes a
/// set from the canvas's pool (or makes one) and puts it back when done,
/// so there are as many as jobs ran at once.
#[derive(Default)]
struct TileCaches {
    /// The [`Snapshot::id`] they last drew.
    snapshot: u64,
    parts: RefCell<ImageParts>,
    text: RefCell<TextCache>,
}

impl TileCaches {
    /// Takes a set from `pool` for `s`: from a previous snapshot, it keeps
    /// the lines that one drew and the parts of `s`'s images.
    fn take(pool: &Mutex<Vec<TileCaches>>, s: &Snapshot) -> TileCaches {
        let taken = pool.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let mut caches = taken.unwrap_or_default();
        if caches.snapshot != s.id {
            caches.snapshot = s.id;
            caches.text.get_mut().trim();
            caches.parts.get_mut().retain(|whole| {
                s.images
                    .values()
                    .flatten()
                    .any(|b| std::ptr::eq::<CGImage>(&*b.image, whole))
            });
        }
        caches
    }
}

/// A tile to rasterize.
pub(super) struct Job {
    canvas: u64,
    epoch: u64,
    /// The canvas's epoch now: a tile of an earlier one is not drawn.
    current: Arc<AtomicU64>,
    key: TileKey,
    pixel_ratio: f32,
    snapshot: Arc<Snapshot>,
    caches: Arc<Mutex<Vec<TileCaches>>>,
}

/// A rasterized tile.
pub(super) struct Done {
    canvas: u64,
    epoch: u64,
    key: TileKey,
    image: Option<CFRetained<CGImage>>,
}

// SAFETY: a job is moved to one thread and used there, its result moved
// back to the main thread. Its `Snapshot` is shared by the jobs of an
// epoch, read concurrently on several threads: that holds only immutable
// data (drawings and slot values are plain data; Core Graphics images and
// colors are immutable and thread-safe; the paint index is built once behind a
// `OnceLock`) and Core Foundation's reference counts are atomic, so sharing
// it is as sound as if it were `Sync`. The caches' pool hands each set to
// one job at a time, behind a mutex; a set moves between threads with
// what it holds: Core Graphics images and Core Text fonts and lines,
// immutable and thread-safe.
unsafe impl Send for Job {}
// SAFETY: as for `Job`.
unsafe impl Send for Done {}

impl Job {
    /// Rasterizes the tile (on any thread).
    pub(super) fn run(self) -> Done {
        // Not wanted any more (other slots or a new drawing since): its
        // result would be dropped.
        if self.current.load(Ordering::Relaxed) != self.epoch {
            return Done {
                canvas: self.canvas,
                epoch: self.epoch,
                key: self.key,
                image: None,
            };
        }
        let image = self.paint();
        if image.is_none() {
            log::warn!("canvas: a tile could not be rasterized");
        }
        Done {
            canvas: self.canvas,
            epoch: self.epoch,
            key: self.key,
            image,
        }
    }

    fn paint(&self) -> Option<CFRetained<CGImage>> {
        let px = TILE_PX as usize;
        let cx = bitmap_context(px, px).ok()?;
        self.draw(&cx, true);
        CGBitmapContextCreateImage(Some(&cx))
    }

    /// Replays the tile into `cx`, a fresh bitmap of [`TILE_PX`] pixels
    /// square: every operation that sets the state, and the paints that
    /// reach the tile (all of them unless `cull`). How many paints it
    /// replayed.
    fn draw(&self, cx: &CGContext, cull: bool) -> usize {
        let px = TILE_PX as usize;
        let c = Some(cx);
        // Its pixels, y down.
        CGContext::translate_ctm(c, 0.0, px as CGFloat);
        CGContext::scale_ctm(c, 1.0, -1.0);
        // Shadows fall in the view's points, as on the canvas.
        let pr = f64::from(self.pixel_ratio);
        let base = CGAffineTransform {
            a: pr,
            b: 0.0,
            c: 0.0,
            d: -pr,
            tx: 0.0,
            ty: px as CGFloat,
        };
        // Content points to the tile's pixels, in place of the pan and zoom.
        let [a, b, c_, d, tx, ty] = tile_transform(self.key, self.pixel_ratio);
        CGContext::concat_ctm(
            c,
            CGAffineTransform {
                a,
                b,
                c: c_,
                d,
                tx,
                ty,
            },
        );
        let s = &*self.snapshot;
        let ops = &s.drawing.ops;
        let mut wanted = cull.then(|| {
            s.index()
                .paints_in(tile_cull_rect(self.key, self.pixel_ratio))
                .peekable()
        });
        let caches = TileCaches::take(&self.caches, s);
        let mut replay = Replay::with(
            cx,
            &s.args,
            &s.images,
            &caches.parts,
            &caches.text,
            &s.colors,
            base,
        );
        // What comes before the pan only sets the state (`pan_zoom`).
        for op in &ops[..s.pz.index] {
            replay.op(op);
        }
        let mut painted = 0;
        let start = TiledCanvas::content_start(s.pz);
        for (i, op) in ops.iter().enumerate().skip(start) {
            if op.paints() {
                // In order: the paints before this one are behind.
                if let Some(wanted) = &mut wanted {
                    while wanted.next_if(|&j| j < i).is_some() {}
                    if wanted.next_if_eq(&i).is_none() {
                        continue;
                    }
                }
                painted += 1;
            }
            replay.op(op);
        }
        drop(replay);
        self.caches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(caches);
        painted
    }
}

impl CanvasState {
    /// Draws `drawing`, panned by `pz` (`pan_zoom`), as tiles, or not
    /// ([`tiled`]).
    pub(super) fn set_tiled(&mut self, drawing: &Drawing, pz: Option<PanZoom>) {
        let Some(pz) = pz.filter(|pz| tiled(&drawing.ops, pz)) else {
            self.tiled = None;
            return;
        };
        let t = match &mut self.tiled {
            // The tiles so far stand in for the new drawing's: both are
            // in the space after the pan and the zoom.
            Some(t) => {
                t.pz = pz;
                t
            }
            tiled => tiled.insert(Box::new(TiledCanvas::new(pz))),
        };
        t.invalidate(&drawing.ops, &self.args);
    }

    /// An image the drawing names loaded: tiles are rasterized again.
    pub(super) fn tiled_images_changed(&mut self) {
        if let Some(t) = self.tiled.as_deref_mut() {
            t.cache.mark_stale();
            t.snapshot = None;
        }
    }

    /// Stores animated `values` for a tiled canvas; whether its frame
    /// changes ([`update`]). A pan or zoom only moves the tiles. Other
    /// slots (a line width following the zoom, a pulsing highlight) are
    /// shown once they rest [`SETTLE_MS`] ([`Self::tile_frame`]): tiles
    /// rasterized again on every frame of an animation would be dropped
    /// before they are done. Only a slot's first value shows at once.
    pub(super) fn set_tiled_args(&mut self, values: &[(u16, AnimationValue)]) -> bool {
        let Some(t) = self.tiled.as_deref_mut() else {
            return false;
        };
        let (mut changed, mut first) = (false, false);
        for &(k, value) in values {
            if self.args.get(k as usize).copied().flatten() != Some(value) {
                changed = true;
                if !t.owns(k) {
                    t.args_changed = true;
                    first |= t.shown_args.get(k as usize).copied().flatten().is_none();
                }
            }
        }
        super::store(&mut self.args, values);
        if first && let Some(drawing) = &self.drawing {
            t.invalidate(&drawing.ops, &self.args);
        }
        changed
    }

    /// Plans a frame of a tiled canvas of `view` points at `pixel_ratio`
    /// device pixels each: the tiles to show and those to rasterize.
    pub(super) fn tile_frame(
        &mut self,
        view: CGSize,
        pixel_ratio: f32,
        now: Instant,
    ) -> Option<Frame> {
        let CanvasState {
            drawing,
            args,
            images,
            colors,
            tiled,
            ..
        } = self;
        let drawing = drawing.as_ref()?;
        let t = tiled.as_deref_mut()?;
        let (pan, zoom) = t.pan_zoom_now(args);
        if pixel_ratio != t.pixel_ratio {
            t.pixel_ratio = pixel_ratio;
            t.cache.set_pixel_ratio(pixel_ratio);
        }
        if zoom != t.zoom {
            if t.level.is_some() {
                t.zoomed_at = Some(now);
            }
            t.zoom = zoom;
        }
        // Rasterized at the zoom's level once it rests; until then the
        // tiles of the level so far scale.
        let wanted = level_for(zoom);
        let mut settle_in = None;
        let level = match t.level {
            Some(level) if level != wanted => {
                let rest = t.zoomed_at.map_or(Duration::ZERO, |at| {
                    (at + Duration::from_millis(SETTLE_MS)).saturating_duration_since(now)
                });
                if rest.is_zero() {
                    wanted
                } else {
                    settle_in = Some(rest);
                    level
                }
            }
            _ => wanted,
        };
        t.level = Some(level);
        // Other slots, once they rest.
        if t.args_changed {
            t.args_changed = false;
            t.quiet_since = Some(now);
        }
        if let Some(at) = t.quiet_since {
            let rest = (at + Duration::from_millis(SETTLE_MS)).saturating_duration_since(now);
            if rest.is_zero() {
                t.invalidate(&drawing.ops, args);
            } else {
                settle_in = Some(settle_in.map_or(rest, |s: Duration| s.min(rest)));
            }
        }
        let points = size(Points(view.width as f32), Points(view.height as f32));
        // A view not laid out yet (or hidden) keeps the tiles it had.
        if view.width > 0.0 && view.height > 0.0 && pixel_ratio > 0.0 {
            let budget = budget_for(points, pixel_ratio);
            if budget != t.budget {
                t.budget = budget;
                t.cache.set_budget(budget);
            }
        }
        let level = fitting_level(points, zoom, level, pixel_ratio, t.content, t.budget);
        let visible = if view.width > 0.0 && view.height > 0.0 && pixel_ratio > 0.0 {
            visible_tiles(points, pan, zoom, level, pixel_ratio, t.content)
        } else {
            Vec::new()
        };
        let epoch = t.cache.epoch();
        t.current.store(epoch, Ordering::Relaxed);
        let plan = t.cache.plan(&visible);
        let tiles = plan
            .draw
            .iter()
            .map(|(key, image, area)| {
                let area = CGRect::new(
                    CGPoint::new(area.origin.x.0.into(), area.origin.y.0.into()),
                    CGSize::new(area.size.width.0.into(), area.size.height.0.into()),
                );
                (*key, (*image).clone(), area)
            })
            .collect();
        let missing = plan.missing;
        let mut jobs = Vec::new();
        let max_jobs = max_jobs();
        // Jobs of earlier epochs end soon (they skip their tile) and do
        // not hold back the current one's.
        let mut running = t.pending.iter().filter(|p| p.0 == epoch).count();
        for &key in &missing {
            if running >= max_jobs {
                break;
            }
            if t.pending.contains(&(epoch, key)) {
                continue;
            }
            t.pending.push((epoch, key));
            running += 1;
            let snapshot = t
                .snapshot
                .get_or_insert_with(|| {
                    t.snapshots += 1;
                    Arc::new(Snapshot {
                        id: t.snapshots,
                        drawing: drawing.clone(),
                        images: images.clone(),
                        colors: colors.clone(),
                        args: t.shown_args.clone(),
                        pz: t.pz,
                        index: OnceLock::new(),
                    })
                })
                .clone();
            jobs.push(Job {
                canvas: t.id,
                epoch,
                current: t.current.clone(),
                key,
                pixel_ratio,
                snapshot,
                caches: t.caches.clone(),
            });
        }
        // Whole device pixels: a tile rasterized at the zoom shows sharp.
        let pr = f64::from(pixel_ratio).max(1.0);
        let snap = |v: f32| (f64::from(v) * pr).round() / pr;
        Some(Frame {
            composite: Composite {
                size: view,
                pan: (snap(pan.0), snap(pan.1)),
                zoom: zoom.into(),
                level,
                tiles,
            },
            jobs,
            settle_in,
        })
    }

    /// A tile was rasterized ([`Job::run`]).
    pub(super) fn tile_done(&mut self, done: Done) {
        let Some(t) = self.tiled.as_deref_mut() else {
            return;
        };
        if t.id != done.canvas {
            return;
        }
        t.pending.retain(|&p| p != (done.epoch, done.key));
        if let Some(image) = done.image {
            t.cache.insert(done.epoch, done.key, image, TILE_BYTES);
        }
    }
}

/// Shows a tiled canvas's frame in `view`, rasterizing the tiles it lacks;
/// `full`: the view's pixel ratio is read again (it was drawn, resized or
/// rescaled; a pan keeps the last). Whether the canvas is tiled (as far as
/// can be told: AppKit may rescale a view while its state is borrowed).
pub(crate) fn update(view: &NshView, full: bool) -> bool {
    let pixel_ratio = {
        let Some(state) = view.try_state() else {
            return false;
        };
        match state.canvas.as_ref().and_then(|c| c.tiled.as_ref()) {
            None => return false,
            Some(t) if !full && 0.0 < t.pixel_ratio => Some(t.pixel_ratio),
            Some(_) => None,
        }
    };
    let pixel_ratio = pixel_ratio.unwrap_or_else(|| view.tile_pixel_ratio() as f32);
    let size = view.ns().frame().size;
    let host = view.ns().layer();
    let (jobs, settle) = {
        let Some(mut state) = view.try_state_mut() else {
            return true;
        };
        let Some(c) = state.canvas.as_deref_mut() else {
            return true;
        };
        let Some(frame) = c.tile_frame(size, pixel_ratio, Instant::now()) else {
            return true;
        };
        let Some(t) = c.tiled.as_deref_mut() else {
            return true;
        };
        let layers = t.layers.get_or_insert_with(TileLayers::new);
        layers.apply(&frame.composite);
        if let Some(host) = &host {
            layers.attach(host);
        }
        let settle = frame.settle_in.filter(|_| !t.settling);
        if settle.is_some() {
            t.settling = true;
        }
        (frame.jobs, settle)
    };
    let mtm = MainThreadMarker::from(view.ns());
    for job in jobs {
        let weak = MainThreadBound::new(objc2::rc::Weak::new(view.ns()), mtm);
        DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
            DispatchQueueGlobalPriority::Default,
        ))
        .exec_async(move || {
            let done = job.run();
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue");
                let Some(view) = loaded(weak.into_inner(mtm)) else {
                    return;
                };
                if let Some(c) = view.state_mut().canvas.as_deref_mut() {
                    c.tile_done(done);
                }
                update(&view, false);
            });
        });
    }
    if let Some(rest) = settle {
        let weak = MainThreadBound::new(objc2::rc::Weak::new(view.ns()), mtm);
        let when = DispatchTime::NOW.time(rest.as_nanos().try_into().unwrap_or(i64::MAX));
        let _ = DispatchQueue::main().after(when, move || {
            let mtm = MainThreadMarker::new().expect("the main queue");
            let Some(view) = loaded(weak.into_inner(mtm)) else {
                return;
            };
            if let Some(t) = view
                .state_mut()
                .canvas
                .as_deref_mut()
                .and_then(|c| c.tiled.as_deref_mut())
            {
                t.settling = false;
            }
            update(&view, false);
        });
    }
    true
}

fn loaded(weak: objc2::rc::Weak<NSView>) -> Option<NshView> {
    weak.load().and_then(|v| NshView::from_ns(&v))
}

/// The layers showing a tiled canvas: a layer clipping to the view, a
/// container moved and scaled by the pan and zoom, and a sublayer of it per
/// tile, reused from frame to frame.
pub(super) struct TileLayers {
    clip: Retained<CALayer>,
    container: Retained<CALayer>,
    shown: FxHashMap<TileKey, Shown>,
    /// Hidden tile layers, to show other tiles.
    spare: Vec<Retained<CALayer>>,
}

struct Shown {
    layer: Retained<CALayer>,
    /// The image it shows.
    image: *const CGImage,
    /// In the frame being applied.
    live: bool,
}

/// How many hidden tile layers are kept for reuse.
const MAX_SPARE: usize = 64;

impl TileLayers {
    pub(super) fn new() -> Self {
        let clip = CALayer::new();
        clip.setAnchorPoint(CGPoint::ZERO);
        clip.setMasksToBounds(true);
        // Where the content layer would be: above the decoration behind
        // the view, below its children.
        clip.setZPosition(crate::decor::BEHIND / 2.0);
        let container = CALayer::new();
        container.setAnchorPoint(CGPoint::ZERO);
        container.setBounds(CGRect::ZERO);
        container.setPosition(CGPoint::ZERO);
        clip.addSublayer(&container);
        TileLayers {
            clip,
            container,
            shown: FxHashMap::default(),
            spare: Vec::new(),
        }
    }

    /// Puts the layers in `host` (the view's layer).
    pub(super) fn attach(&self, host: &CALayer) {
        if !self
            .clip
            .superlayer()
            .is_some_and(|s| std::ptr::eq(&*s, host))
        {
            crate::surface::quiet(|| host.addSublayer(&self.clip));
        }
    }

    /// Shows `frame`: only the container's transform changes for a pan or
    /// zoom, and the layers of tiles that came or went.
    pub(super) fn apply(&mut self, frame: &Composite) {
        crate::surface::quiet(|| {
            let bounds = CGRect::new(CGPoint::ZERO, frame.size);
            if self.clip.frame() != bounds {
                self.clip.setFrame(bounds);
            }
            let (x, y) = frame.pan;
            let z = frame.zoom;
            let mut m = crate::view::IDENTITY;
            m.m11 = z;
            m.m22 = z;
            m.m41 = x;
            m.m42 = y;
            if !same(self.container.transform(), m) {
                self.container.setTransform(m);
            }
            for s in self.shown.values_mut() {
                s.live = false;
            }
            for (key, image, area) in &frame.tiles {
                let s = self.shown.entry(*key).or_insert_with(|| {
                    let layer = self.spare.pop().unwrap_or_else(|| {
                        let layer = CALayer::new();
                        layer.setAnchorPoint(CGPoint::ZERO);
                        self.container.addSublayer(&layer);
                        layer
                    });
                    layer.setHidden(false);
                    Shown {
                        layer,
                        image: std::ptr::null(),
                        live: true,
                    }
                });
                s.live = true;
                // A key's area changes with the pixel ratio.
                if s.layer.frame() != *area {
                    s.layer.setFrame(*area);
                }
                let ptr: *const CGImage = &**image;
                if s.image != ptr {
                    s.image = ptr;
                    let object = crate::decor::image_object(image);
                    // SAFETY: a CGImage is a valid `contents` object.
                    unsafe { s.layer.setContents(Some(&object)) };
                }
                // Stand-ins of other levels under the tiles of the frame's.
                let z = if key.level == frame.level { 1.0 } else { 0.0 };
                if s.layer.zPosition() != z {
                    s.layer.setZPosition(z);
                }
            }
            let spare = &mut self.spare;
            self.shown.retain(|_, s| {
                if s.live {
                    return true;
                }
                // SAFETY: clearing the contents.
                unsafe { s.layer.setContents(None) };
                if spare.len() < MAX_SPARE {
                    s.layer.setHidden(true);
                    spare.push(s.layer.clone());
                } else {
                    s.layer.removeFromSuperlayer();
                }
                false
            });
        });
    }
}

fn same(a: CATransform3D, b: CATransform3D) -> bool {
    (a.m11, a.m22, a.m41, a.m42, a.m12, a.m21) == (b.m11, b.m22, b.m41, b.m42, b.m12, b.m21)
}

impl Drop for TileLayers {
    fn drop(&mut self) {
        crate::surface::quiet(|| self.clip.removeFromSuperlayer());
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::Arc,
        time::{Duration, Instant},
    };

    use nsh_core::{
        Color,
        animation::AnimationValue,
        canvas::{CanvasOp, Damage, Drawing, Num, Paint},
    };
    use nsh_platform_apple::canvas_image::bitmap_context;
    use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{CGBitmapContextGetData, CGContext};
    use objc2_quartz_core::CALayer;

    use super::*;
    use crate::{
        canvas::{CanvasState, REPLAYS},
        image::CanvasBitmap,
    };

    /// `n` rectangles in four colors over 1500 × 1000 points, some on
    /// fractional edges, panned by slots 0 and 1 and zoomed by slot 2.
    fn rects(n: usize) -> Arc<Drawing> {
        let c = Num::Const;
        let colors = [0xd04040ff, 0x40a060c0, 0x3060d0ff, 0x202020a0];
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
        ];
        for i in 0..n {
            let x = (i * 7919 % 1500) as f32 + 0.3;
            let y = (i * 104_729 % 1000) as f32 + 0.6;
            ops.push(CanvasOp::FillStyle(Paint::Color(Color(colors[i % 4]))));
            ops.push(CanvasOp::FillRect([c(x), c(y), c(23.5), c(17.25)]));
        }
        ops.push(CanvasOp::Restore);
        Arc::new(Drawing {
            ops,
            ..Drawing::default()
        })
    }

    fn args(x: f32, y: f32, zoom: f32) -> [(u16, AnimationValue); 3] {
        [
            (0, AnimationValue::Number(x)),
            (1, AnimationValue::Number(y)),
            (2, AnimationValue::Number(zoom)),
        ]
    }

    const VIEW: CGSize = CGSize {
        width: 400.0,
        height: 300.0,
    };
    const SCALE: f32 = 2.0;

    /// Rasterizes the tiles `canvas` shows until all are there, as the
    /// global queue would, and returns the frame showing them.
    fn settle(canvas: &mut CanvasState, now: Instant) -> Frame {
        loop {
            let frame = canvas.tile_frame(VIEW, SCALE, now).expect("a tiled canvas");
            // None being rasterized: every missing tile has a job.
            if frame.jobs.is_empty() {
                return frame;
            }
            for job in frame.jobs {
                canvas.tile_done(job.run());
            }
        }
    }

    /// The pixels of `draw` into a fresh bitmap of the view at [`SCALE`],
    /// y down as a flipped view's.
    fn bitmap(draw: impl FnOnce(&CGContext)) -> Vec<u8> {
        let (pw, ph) = (
            (VIEW.width * f64::from(SCALE)) as usize,
            (VIEW.height * f64::from(SCALE)) as usize,
        );
        let cx = bitmap_context(pw, ph).unwrap();
        CGContext::translate_ctm(Some(&cx), 0.0, ph as CGFloat);
        CGContext::scale_ctm(Some(&cx), f64::from(SCALE), -f64::from(SCALE));
        draw(&cx);
        // SAFETY: the bitmap Core Graphics allocated holds `pw * ph * 4`
        // bytes while the context lives; read after drawing.
        unsafe {
            let data = CGBitmapContextGetData(Some(&cx)).cast::<u8>();
            std::slice::from_raw_parts(data, pw * ph * 4).to_vec()
        }
    }

    /// The whole drawing replayed, as `render_offscreen` replays it.
    fn full_replay(canvas: &CanvasState) -> Vec<u8> {
        bitmap(|cx| {
            let base = CGContext::ctm(Some(cx));
            canvas.paint(
                cx,
                CGRect::new(CGPoint::ZERO, VIEW),
                VIEW,
                f64::from(SCALE),
                false,
                base,
            );
        })
    }

    #[test]
    fn tiled_pan_does_not_replay() {
        let mut canvas = CanvasState::default();
        canvas.set_drawing(rects(2000));
        assert!(canvas.tiled.is_some(), "a long panned drawing is tiled");
        let now = Instant::now();
        canvas.set_args(&args(0.0, 0.0, 1.0), None);
        settle(&mut canvas, now);
        // Replays wherever they happen: the view's, and the jobs' (run on
        // this thread here).
        REPLAYS.with(|n| n.set(0));
        let mut rasterized = 0;
        for f in 1..=100 {
            let damage = canvas.set_args(&args(-3.0 * f as f32, -2.0 * f as f32, 1.0), None);
            if damage != Damage::None {
                // What the view's content layer would replay.
                full_replay(&canvas);
            }
            let frame = canvas.tile_frame(VIEW, SCALE, now).unwrap();
            // Tiles coming into view are rasterized off the canvas.
            for job in frame.jobs {
                rasterized += 1;
                canvas.tile_done(job.run());
            }
        }
        assert!(rasterized > 0, "the pan brings new tiles into view");
        assert_eq!(
            REPLAYS.with(Cell::get),
            rasterized,
            "only tiles coming into view replay, once each"
        );
    }

    /// `frame` composited by its layers, as the view shows it.
    fn composited(frame: &Frame) -> Vec<u8> {
        let mut layers = TileLayers::new();
        layers.apply(&frame.composite);
        // A flipped view's layer, as AppKit makes it.
        let host = CALayer::new();
        host.setGeometryFlipped(true);
        host.setBounds(CGRect::new(CGPoint::ZERO, VIEW));
        layers.attach(&host);
        bitmap(|cx| host.renderInContext(cx))
    }

    /// The largest difference of a channel between `tiled` and `whole`.
    fn worst(tiled: &[u8], whole: &[u8]) -> u8 {
        tiled
            .iter()
            .zip(whole)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap()
    }

    #[test]
    fn tiled_pixels_match_full_replay() {
        let mut canvas = CanvasState::default();
        canvas.set_drawing(rects(2000));
        canvas.set_args(&args(37.0, -12.0, 1.0), None);
        let frame = settle(&mut canvas, Instant::now());
        let whole = full_replay(&canvas);
        let worst = worst(&composited(&frame), &whole);
        assert!(worst <= 1, "tiles differ from a full replay by {worst}/255");
        assert!(whole.iter().any(|&b| b != 0), "the drawing shows");
    }

    /// `n` stroked rectangles as [`rects`] places them, their line width
    /// slot 3 (a tree's lines keep their width at any zoom: `1 / zoom`).
    fn strokes(n: usize) -> Arc<Drawing> {
        let c = Num::Const;
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
            CanvasOp::StrokeStyle(Paint::Color(Color(0x3060d0ff))),
            CanvasOp::LineWidth(Num::Slot(3)),
        ];
        for i in 0..n {
            let x = (i * 7919 % 1500) as f32;
            let y = (i * 104_729 % 1000) as f32;
            ops.push(CanvasOp::StrokeRect([c(x), c(y), c(23.0), c(17.0)]));
        }
        ops.push(CanvasOp::Restore);
        Arc::new(Drawing {
            ops,
            ..Drawing::default()
        })
    }

    fn args4(x: f32, y: f32, zoom: f32, width: f32) -> [(u16, AnimationValue); 4] {
        let [a, b, c] = args(x, y, zoom);
        [a, b, c, (3, AnimationValue::Number(width))]
    }

    fn invalidations(canvas: &CanvasState) -> (u32, u64) {
        let t = canvas.tiled.as_deref().unwrap();
        (t.invalidations, t.cache.epoch())
    }

    #[test]
    fn tiled_zoom_with_derived_slot_stays_cheap() {
        let mut canvas = CanvasState::default();
        canvas.set_drawing(strokes(1000));
        let start = Instant::now();
        canvas.set_args(&args4(0.0, 0.0, 1.0, 1.0), None);
        settle(&mut canvas, start);
        let before = invalidations(&canvas);
        let ms = |n: u64| start + Duration::from_millis(n);
        for f in 1..=50u64 {
            let zoom = 1.0 + f as f32 / 100.0;
            let damage = canvas.set_args(&args4(0.0, 0.0, zoom, 1.0 / zoom), None);
            assert_eq!(damage, Damage::None, "a zoom frame draws nothing");
            let frame = canvas.tile_frame(VIEW, SCALE, ms(f * 8)).unwrap();
            for job in frame.jobs {
                canvas.tile_done(job.run());
            }
        }
        assert_eq!(
            invalidations(&canvas),
            before,
            "the line width waits while the zoom moves"
        );
        let rested = ms(50 * 8 + SETTLE_MS);
        canvas.tile_frame(VIEW, SCALE, rested).unwrap();
        let (count, epoch) = invalidations(&canvas);
        assert_eq!(count, before.0 + 1, "shown once the zoom rests");
        assert!(epoch > before.1);
        settle(&mut canvas, rested);
        assert_eq!(invalidations(&canvas).0, count, "and only once");
    }

    #[test]
    fn animating_slot_converges() {
        // Chosen behavior: the tiles show another slot's values once it
        // rests SETTLE_MS (no invalidation while it animates), then once.
        let mut canvas = CanvasState::default();
        canvas.set_drawing(strokes(1000));
        let start = Instant::now();
        canvas.set_args(&args4(37.0, -12.0, 1.0, 1.0), None);
        settle(&mut canvas, start);
        let before = invalidations(&canvas);
        let ms = |n: u64| start + Duration::from_millis(n);
        // 40 frames 10 ms apart: longer than SETTLE_MS.
        for f in 1..=40u64 {
            let width = 1.0 + f as f32 / 10.0;
            canvas.set_args(&args4(37.0, -12.0, 1.0, width), None);
            let frame = canvas.tile_frame(VIEW, SCALE, ms(f * 10)).unwrap();
            assert!(frame.settle_in.is_some(), "a timer waits for it to rest");
            for job in frame.jobs {
                canvas.tile_done(job.run());
            }
            assert_eq!(invalidations(&canvas), before, "frame {f}");
        }
        let rested = ms(400 + SETTLE_MS);
        let frame = settle(&mut canvas, rested);
        assert_eq!(invalidations(&canvas).0, before.0 + 1);
        // The tiles of the new values are all there, as a full replay.
        let worst = worst(&composited(&frame), &full_replay(&canvas));
        assert!(worst <= 1, "tiles differ from a full replay by {worst}/255");
    }

    /// A sprite sheet of 256 × 256 pixels: four 64-pixel sprites of
    /// different colors in its top row, each with a lighter square inside
    /// (so how they are sampled shows).
    fn sheet() -> CanvasBitmap {
        let cx = bitmap_context(256, 256).unwrap();
        let c = Some(&*cx);
        for (k, (r, g, b)) in [
            (0.8, 0.2, 0.2),
            (0.2, 0.6, 0.3),
            (0.2, 0.3, 0.8),
            (0.6, 0.5, 0.1),
        ]
        .into_iter()
        .enumerate()
        {
            let x = k as CGFloat * 64.0;
            CGContext::set_rgb_fill_color(c, r, g, b, 1.0);
            CGContext::fill_rect(
                c,
                CGRect::new(CGPoint::new(x, 192.0), CGSize::new(64.0, 64.0)),
            );
            CGContext::set_rgb_fill_color(c, 1.0, 1.0, 0.9, 0.7);
            CGContext::fill_rect(
                c,
                CGRect::new(CGPoint::new(x + 16.0, 208.0), CGSize::new(24.0, 32.0)),
            );
        }
        CanvasBitmap {
            image: objc2_core_graphics::CGBitmapContextCreateImage(c).unwrap(),
            scale: 1.0,
        }
    }

    const SHEET: &str = "asset:/sheet.png";

    /// A canvas showing a drawing like a passive skill tree: `n` paints
    /// (`n` operations each, about) spread over `w` × `h` points, panned by
    /// slots 0 and 1 and zoomed by slot 2. Mostly sprites, each in its own
    /// `save` / `translate` (some rotated, some sheared and clipped to a
    /// kite), then rectangles, labels and lines; groups of 50 nest in a
    /// `save` / `translate` of their own.
    fn tree(n: usize, w: usize, h: usize) -> CanvasState {
        use nsh_core::{
            canvas::{CanvasFont, CanvasImage, FillRule, PathOp},
            geometry::{ScaledPixels, px},
        };
        let c = Num::Const;
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
            CanvasOp::Font(CanvasFont {
                size: px(13.0),
                ..CanvasFont::default()
            }),
        ];
        let sprite = |i: usize| {
            Some(Bounds {
                origin: Point::new(ScaledPixels((i % 4) as f32 * 64.0), ScaledPixels(0.0)),
                size: Size::new(ScaledPixels(64.0), ScaledPixels(64.0)),
            })
        };
        let image = || CanvasImage { uri: SHEET.into() };
        for i in 0..n {
            if i % 50 == 0 {
                if i > 0 {
                    ops.push(CanvasOp::Restore);
                }
                ops.push(CanvasOp::Save);
                ops.push(CanvasOp::Translate(c(3.5), c(-2.25)));
            }
            let x = (i * 7919 % w) as f32 + 0.3;
            let y = (i * 104_729 % h) as f32 + 0.6;
            match i % 10 {
                0..=5 => {
                    ops.push(CanvasOp::Save);
                    ops.push(CanvasOp::Translate(c(x), c(y)));
                    if i % 3 == 0 {
                        ops.push(CanvasOp::Rotate(c(i as f32 * 0.37)));
                    }
                    ops.push(CanvasOp::DrawImage {
                        image: image(),
                        source: sprite(i),
                        dest: [c(-20.0), c(-20.0), c(40.0), c(40.0)],
                    });
                    ops.push(CanvasOp::Restore);
                }
                6 => {
                    ops.push(CanvasOp::Save);
                    ops.push(CanvasOp::Translate(c(x), c(y)));
                    ops.push(CanvasOp::Transform([1.0, 0.3, 0.2, 1.0, 0.0, 0.0].map(c)));
                    ops.push(CanvasOp::BeginPath);
                    ops.push(CanvasOp::Path(PathOp::MoveTo(c(0.0), c(-18.0))));
                    ops.push(CanvasOp::Path(PathOp::LineTo(c(14.0), c(0.0))));
                    ops.push(CanvasOp::Path(PathOp::LineTo(c(0.0), c(18.0))));
                    ops.push(CanvasOp::Path(PathOp::LineTo(c(-14.0), c(0.0))));
                    ops.push(CanvasOp::Path(PathOp::Close));
                    ops.push(CanvasOp::Clip(None, FillRule::NonZero));
                    ops.push(CanvasOp::DrawImage {
                        image: image(),
                        source: sprite(i + 1),
                        dest: [c(-25.0), c(-25.0), c(50.0), c(50.0)],
                    });
                    ops.push(CanvasOp::Restore);
                }
                7 => {
                    ops.push(CanvasOp::FillStyle(Paint::Color(Color(0x3060d0c0))));
                    ops.push(CanvasOp::FillRect([c(x), c(y), c(30.5), c(12.25)]));
                }
                8 => {
                    ops.push(CanvasOp::FillStyle(Paint::Color(Color(0xe0e0e0ff))));
                    ops.push(CanvasOp::FillText {
                        text: format!("Node {}", i % 97).into(),
                        x: c(x),
                        y: c(y),
                        max_width: None,
                    });
                }
                _ => {
                    ops.push(CanvasOp::StrokeStyle(Paint::Color(Color(0x806040ff))));
                    ops.push(CanvasOp::LineWidth(c(2.0)));
                    ops.push(CanvasOp::BeginPath);
                    ops.push(CanvasOp::Path(PathOp::MoveTo(c(x), c(y))));
                    ops.push(CanvasOp::Path(PathOp::LineTo(c(x + 60.0), c(y + 30.0))));
                    ops.push(CanvasOp::Stroke(None));
                }
            }
        }
        ops.push(CanvasOp::Restore);
        ops.push(CanvasOp::Restore);
        let mut canvas = CanvasState {
            images: [(Arc::from(SHEET), Some(sheet()))].into_iter().collect(),
            ..CanvasState::default()
        };
        canvas.set_drawing(Arc::new(Drawing {
            ops,
            ..Drawing::default()
        }));
        assert!(canvas.tiled.is_some());
        canvas
    }

    /// The pixels of tile `job` replayed with (`cull`) or without culling,
    /// and how many paints it replayed.
    fn tile_pixels(job: &Job, cull: bool) -> (Vec<u8>, usize) {
        let px = TILE_PX as usize;
        let cx = bitmap_context(px, px).unwrap();
        let painted = job.draw(&cx, cull);
        // SAFETY: the bitmap Core Graphics allocated holds `px * px * 4`
        // bytes while the context lives; read after drawing.
        let bytes = unsafe {
            let data = CGBitmapContextGetData(Some(&cx)).cast::<u8>();
            std::slice::from_raw_parts(data, px * px * 4).to_vec()
        };
        (bytes, painted)
    }

    #[test]
    fn culled_tiles_match_full_replay() {
        // Zoomed in and out, at an odd level (0.6: √2 steps) too.
        for (x, y, zoom) in [
            (37.0, -12.0, 1.0),
            (-300.0, -200.0, 0.6),
            (-900.0, -500.0, 2.5),
        ] {
            let mut canvas = tree(5000, 2400, 1600);
            canvas.set_args(&args(x, y, zoom), None);
            let now = Instant::now();
            let (mut tiles, mut drawn) = (0, 0);
            loop {
                let frame = canvas.tile_frame(VIEW, SCALE, now).unwrap();
                if frame.jobs.is_empty() {
                    break;
                }
                for job in frame.jobs {
                    let (culled, some) = tile_pixels(&job, true);
                    let (whole, all) = tile_pixels(&job, false);
                    assert!(some <= all);
                    let worst = worst(&culled, &whole);
                    assert!(
                        worst <= 1,
                        "tile {:?} at zoom {zoom} differs by {worst}/255",
                        job.key
                    );
                    tiles += 1;
                    drawn += usize::from(whole.iter().any(|&b| b != 0));
                    canvas.tile_done(job.run());
                }
            }
            assert!(tiles >= 12, "zoom {zoom}: {tiles} tiles");
            assert!(drawn * 2 >= tiles, "zoom {zoom}: most tiles show paints");
        }
    }

    #[test]
    fn culled_text_matches_full_replay_at_any_baseline() {
        use nsh_core::{
            canvas::{CanvasFont, CanvasTextAlign, CanvasTextBaseline},
            geometry::px,
        };
        let c = Num::Const;
        // Labels with ascenders, descenders and accents around the seams of
        // 128-point tiles (zoom 1 at pixel ratio 2), in each baseline.
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
            CanvasOp::FillStyle(Paint::Color(Color(0x202020ff))),
        ];
        let baselines = [
            CanvasTextBaseline::Top,
            CanvasTextBaseline::Bottom,
            CanvasTextBaseline::Middle,
            CanvasTextBaseline::Hanging,
            CanvasTextBaseline::Ideographic,
        ];
        let aligns = [
            CanvasTextAlign::Left,
            CanvasTextAlign::Right,
            CanvasTextAlign::Center,
        ];
        for i in 0..600usize {
            if i % 40 == 0 {
                ops.push(CanvasOp::Font(CanvasFont {
                    size: px([18.0, 31.0, 44.0][i / 40 % 3]),
                    italic: i / 40 % 2 == 1,
                    ..CanvasFont::default()
                }));
                ops.push(CanvasOp::TextBaseline(baselines[i / 40 % 5]));
                ops.push(CanvasOp::TextAlign(aligns[i / 120 % 3]));
            }
            let seam = |k: usize| (k % 6) as f32 * 128.0 + (k % 7) as f32 * 3.0 - 9.0;
            ops.push(CanvasOp::FillText {
                text: "ÅgyjQ|Éf".into(),
                x: c(seam(i)),
                y: c(seam(i / 6)),
                max_width: None,
            });
        }
        ops.push(CanvasOp::Restore);
        let mut canvas = CanvasState::default();
        canvas.set_drawing(Arc::new(Drawing {
            ops,
            ..Drawing::default()
        }));
        canvas.set_args(&args(20.0, 10.0, 1.0), None);
        let now = Instant::now();
        let mut tiles = 0;
        loop {
            let frame = canvas.tile_frame(VIEW, SCALE, now).unwrap();
            if frame.jobs.is_empty() {
                break;
            }
            for job in frame.jobs {
                let (culled, some) = tile_pixels(&job, true);
                let (whole, all) = tile_pixels(&job, false);
                assert!(some < all, "tile {:?} culls", job.key);
                let worst = worst(&culled, &whole);
                assert!(worst <= 1, "tile {:?} differs by {worst}/255", job.key);
                tiles += 1;
                canvas.tile_done(job.run());
            }
        }
        assert!(tiles >= 12, "{tiles} tiles");
    }

    #[test]
    fn tile_replays_only_nearby_paints() {
        let mut canvas = tree(10_000, 8000, 6000);
        canvas.set_args(&args(-2000.0, -1500.0, 1.0), None);
        let frame = canvas.tile_frame(VIEW, SCALE, Instant::now()).unwrap();
        let job = &frame.jobs[0];
        let (_, all) = tile_pixels(job, false);
        assert_eq!(all, 10_000, "every paint, unculled");
        let (_, painted) = tile_pixels(job, true);
        assert!(
            painted * 20 <= all,
            "{painted} of {all} paints replayed for one tile"
        );
    }

    /// Time to rasterize every visible tile of a 9,000-sprite tree in a
    /// 1200 × 800 view at pixel ratio 2, jobs run on threads as the global
    /// queue runs them (a new one as each finishes):
    /// `cargo test --release -p nsh-platform-macos --lib bench_tiles_sharpen -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_tiles_sharpen() {
        let view = CGSize::new(1200.0, 800.0);
        for zoom in [0.5f32, 1.0, 2.0] {
            let mut canvas = tree(9000, 6000, 4000);
            canvas.set_args(&args(-1500.0, -1000.0, zoom), None);
            let start = Instant::now();
            let (tx, rx) = std::sync::mpsc::channel();
            let (mut running, mut tiles, mut busy) = (0, 0, Duration::ZERO);
            loop {
                let frame = canvas.tile_frame(view, 2.0, start).unwrap();
                for job in frame.jobs {
                    running += 1;
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let t = Instant::now();
                        let done = job.run();
                        tx.send((done, t.elapsed())).unwrap()
                    });
                }
                if running == 0 {
                    break;
                }
                let (done, spent) = rx.recv().unwrap();
                busy += spent;
                canvas.tile_done(done);
                running -= 1;
                tiles += 1;
            }
            println!(
                "9000 sprites, zoom {zoom}: {tiles} tiles sharp in {:?} ({:?} a tile, {} at once)",
                start.elapsed(),
                busy / tiles,
                max_jobs(),
            );
        }
    }

    #[test]
    fn a_retina_window_is_tiled_at_its_zooms_level() {
        for view in [CGSize::new(1200.0, 800.0), CGSize::new(3456.0, 2234.0)] {
            let mut canvas = tree(9000, 6000, 4000);
            canvas.set_args(&args(-1500.0, -1000.0, 1.0), None);
            let frame = canvas.tile_frame(view, 2.0, Instant::now()).unwrap();
            assert_eq!(frame.composite.level, 0, "{view:?}");
            let t = canvas.tiled.as_deref().unwrap();
            assert_eq!(
                t.budget,
                budget_for(
                    size(Points(view.width as f32), Points(view.height as f32)),
                    2.0
                )
            );
        }
    }

    #[test]
    fn tiled_zoom_waits_to_settle() {
        let mut canvas = CanvasState::default();
        canvas.set_drawing(rects(2000));
        let start = Instant::now();
        canvas.set_args(&args(0.0, 0.0, 1.0), None);
        settle(&mut canvas, start);
        canvas.set_args(&args(0.0, 0.0, 2.0), None);
        let frame = canvas.tile_frame(VIEW, SCALE, start).unwrap();
        assert_eq!(frame.composite.level, 0, "the old level, scaled");
        assert_eq!(frame.settle_in, Some(Duration::from_millis(SETTLE_MS)));
        assert!(frame.jobs.is_empty(), "nothing rasterized while zooming");
        let later = start + Duration::from_millis(SETTLE_MS);
        let frame = canvas.tile_frame(VIEW, SCALE, later).unwrap();
        assert_eq!(frame.composite.level, 2, "the zoom's own level");
        assert!(!frame.jobs.is_empty());
        assert!(
            frame.composite.tiles.iter().all(|(k, ..)| k.level == 0),
            "the old level stands in"
        );
    }
}
