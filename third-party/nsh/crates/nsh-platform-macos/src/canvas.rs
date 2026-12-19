//! `<Canvas>`: the recorded [`Drawing`] replayed with Core Graphics into the
//! view's content layer (`drawLayer:inContext:`).
//!
//! Canvas semantics differ from Core Graphics in a few places, so the
//! replay keeps its own state: the current path is built in the view's
//! space with the transform current when each piece is added (as in
//! canvas), and survives `fill` / `stroke`; strokes apply the current
//! transform again so line widths and dashes scale with it; gradients fill
//! by clipping to the shape. Animated value slots ([`CanvasState::args`])
//! are read while replaying: an animation only redraws, without JS.
//!
//! What comes before the first operation reading a slot paints the same
//! every time ([`first_animated`]). When it is long and the drawing stays
//! unchanged a while, it is rasterized once per drawing, size and scale into
//! a `CGLayer` ([`Prefix`]), and a redraw draws that layer and replays only
//! the painting from there on (the operations before it still set the
//! state), as Linux does. A frame of a pulsing dot over a chart then
//! replays the dot, not the chart under it. Short or changing drawings
//! replay whole: drawing a layer costs about what replaying a sparkline
//! does, and rasterizing one runs on the main thread, where a full replay
//! is only recorded for Core Animation's drawing threads.
//!
//! Where a canvas draws ([`CanvasState::draws_asynchronously`]): at once on
//! the main thread, unless it paints often ([`FREQUENT`] times a second or
//! more: an animation, live data) and keeps no layer, when Core Animation
//! replays it on its threads, which keeps the main thread free. Drawing
//! there costs graphics memory (~50 MB for the process on macOS 27, held
//! while any canvas draws so) and Metal work per layer, which a canvas
//! redrawn now and then (a chart updated every few seconds) gains nothing
//! from.
//!
//! Images are loaded through [`crate::image::load`] when a drawing names
//! them, kept per canvas and drawn once loaded, at their natural size in
//! pixels as points (as a canvas bitmap's CSS pixels).

use std::{
    cell::{Cell, RefCell},
    f64::consts::TAU,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::{
    Color, FontVariant,
    animation::AnimationValue,
    canvas::{
        CanvasFont, CanvasGradient, CanvasOp, CanvasTextAlign, CanvasTextBaseline, Composite,
        Damage, DamageScan, Drawing, FillRule, GradientShape, LineCap, LineJoin, Num, Paint,
        PathOp, arc_sweep, first_animated, fit_radii, prefix_path_needed, tiles::pan_zoom,
    },
    geometry::{Corners, Points, Radians, size},
};
use nsh_platform_apple::canvas_colors::{DrawingColors, srgb};
use objc2_core_foundation::{CFRetained, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBlendMode, CGColor, CGContext, CGGradient, CGGradientDrawingOptions, CGImage, CGLayer,
    CGLineCap, CGLineJoin, CGMutablePath, CGPath, CGTextDrawingMode,
};
use rustc_hash::{FxHashMap, FxHashSet};

mod lines;
mod offscreen;
pub(crate) mod tiles;

pub(crate) use offscreen::render as render_offscreen;

use crate::{
    image::CanvasBitmap,
    surface::Surface,
    view::{NshView, ViewState},
};

/// What a canvas's content layer last painted unclipped: partial redraws
/// (`setNeedsDisplayInRect`) may run only while it matches the layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Painted {
    pub(crate) frame: CGRect,
    pub(crate) scale: f64,
    pub(crate) prefix_only: bool,
}

/// What a canvas draws.
#[derive(Default)]
pub(crate) struct CanvasState {
    /// The drawing.
    drawing: Option<Arc<Drawing>>,
    /// Animated value slots (`AnimationProp::CanvasArg`).
    args: Vec<Option<AnimationValue>>,
    /// The images the drawing names, by URI: `None` while loading (or
    /// when they failed to load).
    images: FxHashMap<Arc<str>, Option<CanvasBitmap>>,
    /// Those of `images` that failed to load.
    failed: FxHashSet<Arc<str>>,
    /// The parts of `images` that `drawImage`s with a source rectangle
    /// draw ([`ImageParts`]).
    parts: RefCell<ImageParts>,
    /// The lines of its texts ([`lines`]).
    text: RefCell<lines::TextCache>,
    /// The colors the drawing names, made when it is set.
    colors: Arc<DrawingColors>,
    /// Finds what a change of slots redraws ([`set_args`]).
    scan: DamageScan,
    /// The slots that changed (scratch space of [`set_args`]).
    changed: Vec<u16>,
    /// The first operation reading an animated slot ([`first_animated`]),
    /// and whether the path the operations before it build is needed from
    /// it on ([`prefix_path_needed`]).
    split: usize,
    split_path: bool,
    /// What the operations before `split` paint, when some do and some
    /// do not.
    prefix: RefCell<Option<Prefix>>,
    /// How often the drawing was painted since it was set.
    redrawn: Cell<u32>,
    /// What its content layer currently holds unclipped.
    painted: Cell<Option<Painted>>,
    /// How often it paints ([`CanvasState::draws_asynchronously`]).
    cadence: Cadence,
    /// A bounded, source-over animated suffix that can draw in its own layer.
    layer_split: Option<usize>,
    layer_scan: RefCell<DamageScan>,
    /// Cached painted bounds when no operation reads an animated slot.
    static_bounds: Cell<Option<Damage>>,
    /// The slots of a `translate` that pans the whole drawing ([`pan_zoom`]).
    pan: Option<(Num, Num)>,
    /// The pan its content layer was placed for ([`CanvasState::pan_shift`]).
    pan_origin: Cell<(f64, f64)>,
    /// Only the view's part of a panned canvas's layer was drawn again (a
    /// zoom): its margin is drawn on the next pan.
    pan_margin_stale: Cell<bool>,
    /// The margin its content layer was last sized with ([`pan_margin`]);
    /// 0: drawn as other canvases.
    margin: Cell<f64>,
    /// A long panned drawing, shown as tiles instead ([`tiles`]).
    tiled: Option<Box<tiles::TiledCanvas>>,
}

/// How far a panned canvas ([`pan_zoom`]) draws past each side of its view,
/// at most, in points. A pan moves that picture (Core Animation composites
/// it) until it nears its edge, when it is drawn again around the new pan.
pub(crate) const PAN_MARGIN: f64 = 256.0;

/// The margin a panned canvas of `size` draws with: less on a large one,
/// so that its layer stays within the 4096 pixels a side that keep it at a
/// Retina screen's density ([`crate::view`]'s `content_density`); 0 (drawn
/// as other canvases) when less than a quarter of [`PAN_MARGIN`] fits.
fn pan_margin(size: CGSize) -> f64 {
    let m = ((2048.0 - size.width.max(size.height)) / 2.0)
        .min(PAN_MARGIN)
        .floor();
    if m < PAN_MARGIN / 4.0 { 0.0 } else { m }
}

/// How many paints a second make a canvas draw on Core Animation's threads.
const FREQUENT: u32 = 10;

/// How often a canvas paints, counted a second at a time.
#[derive(Default)]
struct Cadence {
    /// When the current second began, and its paints so far.
    since: Cell<Option<Instant>>,
    paints: Cell<u32>,
    /// [`FREQUENT`] paints in the current second, or in the last one.
    frequent: Cell<bool>,
}

impl Cadence {
    /// A paint at `now`.
    fn paint(&self, now: Instant) {
        match self.since.get() {
            Some(since) if now.duration_since(since) < Duration::from_secs(1) => {
                let paints = self.paints.get() + 1;
                self.paints.set(paints);
                if paints >= FREQUENT {
                    self.frequent.set(true);
                }
            }
            since => {
                // A new second: the last one was slow, or a second without
                // paints came between.
                if since.is_some_and(|since| {
                    self.paints.get() < FREQUENT
                        || now.duration_since(since) >= Duration::from_secs(2)
                }) {
                    self.frequent.set(false);
                }
                self.since.set(Some(now));
                self.paints.set(1);
            }
        }
    }
}

/// How often a drawing is painted unchanged before its static part is kept
/// ([`Prefix`]): one that keeps changing (a sparkline of live quotes) would
/// rasterize it on the main thread more often than it draws from it.
const STABLE: u32 = 30;

/// The fewest operations before the first animated one that are kept as a
/// layer: drawing one costs about as much as replaying a sparkline's 74
/// (measured on the Stocks demo).
const MIN_PREFIX: usize = 128;

/// The pixels of a drawing's operations before its first animated one, at
/// a size and scale.
struct Prefix {
    drawing: Arc<Drawing>,
    /// The size in pixels, and how many of the drawing's images had loaded.
    size: (usize, usize),
    images: usize,
    layer: CFRetained<CGLayer>,
}

/// Sets up a canvas view.
pub(crate) fn create(view: &NshView) {
    view.state_mut().canvas = Some(Box::default());
}

/// Whether `view` has a drawing to paint.
pub(crate) fn has_drawing(view: &NshView) -> bool {
    view.state()
        .canvas
        .as_ref()
        .is_some_and(|c| c.drawing.is_some())
}

/// A new drawing: loads the images it names that are new.
pub(crate) fn set(surface: &Rc<Surface>, view: &NshView, drawing: Arc<Drawing>) {
    let load = {
        let mut state = view.state_mut();
        let Some(c) = state.canvas.as_mut() else {
            return;
        };
        c.set_drawing(drawing)
    };
    // An SVG is rasterized for the screen it shows on.
    let scale = view.ns().window().map_or(2.0, |w| w.backingScaleFactor()) as f32;
    for uri in load {
        let view = view.clone();
        let key = uri.clone();
        crate::image::load(surface, &uri, scale, move |result| {
            let image = match result {
                Ok(image) => image,
                Err(e) => {
                    log::warn!("canvas: image `{key}` failed: {e}");
                    if let Some(c) = view.state_mut().canvas.as_mut()
                        && c.images.contains_key(&key)
                    {
                        c.failed.insert(key);
                    }
                    return;
                }
            };
            {
                let mut state = view.state_mut();
                let Some(c) = state.canvas.as_mut() else {
                    return;
                };
                let Some(slot) = c.images.get_mut(&key) else {
                    return;
                };
                *slot = Some(image);
                c.painted.set(None);
                c.tiled_images_changed();
            }
            view.changed();
            #[cfg(feature = "terminal")]
            view.invalidate_capture();
        });
    }
    // The mounter draws it, when it shows.
    view.restyle();
}

/// The bitmaps `canvas`'s drawing names that are still loading, by URI.
#[cfg(any(feature = "dev", test))]
pub(crate) fn loading(canvas: &CanvasState) -> impl Iterator<Item = String> + '_ {
    canvas
        .images
        .iter()
        .filter(|(uri, image)| image.is_none() && !canvas.failed.contains(*uri))
        .map(|(uri, _)| uri.to_string())
}

/// Animated value slots changed (`(slot, value)`, every bound slot on each
/// frame): what has to be drawn again ([`crate::mount::Mounter::draw_when_shown`]).
/// Only the operations reading a slot whose value changed are redrawn,
/// where they were and where they are now ([`DamageScan`]), once the
/// current drawing has been painted whole at the layer's size and scale.
pub(crate) fn set_args(view: &NshView, values: &[(u16, AnimationValue)]) -> Damage {
    let target = (!view.is_stale()).then(|| view.canvas_painted()).flatten();
    let dropped = view.take_dropped_draw();
    let mut state = view.state_mut();
    let Some(c) = state.canvas.as_deref_mut() else {
        return Damage::None;
    };
    if c.tiled.is_some() {
        // The tiles move, or are rasterized again later: nothing is
        // replayed here.
        if c.set_tiled_args(values) {
            drop(state);
            tiles::update(view, false);
        }
        return Damage::None;
    }
    if dropped {
        c.clear_painted();
    }
    c.set_args(values, target)
}

/// Stores animated `values` in their slots.
fn store(args: &mut Vec<Option<AnimationValue>>, values: &[(u16, AnimationValue)]) {
    for &(k, value) in values {
        let i = k as usize;
        if args.len() <= i {
            args.resize(i + 1, None);
        }
        args[i] = Some(value);
    }
}

/// The number in slot `s` (0 while unset).
fn slot_number(args: &[Option<AnimationValue>], s: u16) -> f32 {
    args.get(s as usize)
        .copied()
        .flatten()
        .map_or(0.0, AnimationValue::number)
}

/// Which retained layer is being painted.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum LayerPart {
    Whole { asynchronous: bool },
    Prefix,
    Suffix,
}

/// A small, simple suffix over a substantial static drawing. Keep complex
/// compositing and geometry on the existing whole-canvas path.
fn layer_split(ops: &[CanvasOp], split: usize) -> Option<usize> {
    // Long static prefixes already have their own cache. Keep their path
    // rather than scanning their geometry once more on every animation frame.
    if !(32..MIN_PREFIX).contains(&split)
        || split == ops.len()
        || ops.len() - split > 64
        || !ops[..split].iter().any(CanvasOp::paints)
    {
        return None;
    }
    let mut depth = 0usize;
    for (i, op) in ops.iter().enumerate() {
        if i == split && depth != 0 {
            return None;
        }
        match op {
            CanvasOp::Save => depth += 1,
            CanvasOp::Restore => depth = depth.saturating_sub(1),
            CanvasOp::ShadowBlur(blur) if blur.0 != 0.0 => return None,
            _ => {}
        }
    }
    if depth != 0
        || ops[split..].iter().any(|op| match op {
            CanvasOp::ClearRect(_)
            | CanvasOp::FillText { .. }
            | CanvasOp::StrokeText { .. }
            | CanvasOp::DrawImage { .. } => true,
            CanvasOp::Composite(c) => *c != Composite::SourceOver,
            CanvasOp::Fill(Some(path), _)
            | CanvasOp::Stroke(Some(path))
            | CanvasOp::Clip(Some(path), _) => path.len() > 64,
            _ => false,
        })
    {
        return None;
    }
    Some(split)
}

/// Whether `dirty` (in the view's space) covers the layer's `frame` at
/// `scale` (within the pixel rounding of the backing store's integer bounds).
fn covers(dirty: CGRect, frame: CGRect, scale: f64) -> bool {
    let pixel = 1.0 / scale.max(1.0);
    frame.size.width > 0.0
        && frame.size.height > 0.0
        && dirty.size.width > 0.0
        && dirty.size.height > 0.0
        && dirty.origin.x <= frame.origin.x + pixel
        && dirty.origin.y <= frame.origin.y + pixel
        && dirty.origin.x + dirty.size.width >= frame.origin.x + frame.size.width - pixel
        && dirty.origin.y + dirty.size.height >= frame.origin.y + frame.size.height - pixel
}

/// Draws a canvas view's drawing (in its content layer's
/// `drawLayer:inContext:`; the context is y down, translated into the view's
/// space, `frame` in points at `scale` pixels each) where it is `dirty`: Core
/// Graphics skips the rest. `base` takes the view's space to the context's
/// base space, in which Core Graphics takes shadow offsets and blurs (no
/// transform reaches them).
pub(crate) fn draw(
    cx: &CGContext,
    state: &ViewState,
    dirty: CGRect,
    frame: CGRect,
    scale: f64,
    base: CGAffineTransform,
    part: LayerPart,
) {
    if let Some(canvas) = state.canvas.as_ref() {
        if let LayerPart::Whole { asynchronous } = part {
            canvas.paint_in(cx, dirty, frame, scale, asynchronous, base);
        } else {
            canvas.paint_layer(cx, dirty, frame, scale, part, base);
        }
    }
}

impl CanvasState {
    /// Takes a new drawing: the images it names that are new, to load.
    fn set_drawing(&mut self, drawing: Arc<Drawing>) -> Vec<Arc<str>> {
        let mut load = Vec::new();
        // Images no longer drawn are let go, with their parts.
        self.images
            .retain(|uri, _| drawing.images().any(|i| &i.uri == uri));
        let images = &self.images;
        self.failed.retain(|uri| images.contains_key(uri));
        self.parts.get_mut().retain(|whole| {
            images
                .values()
                .flatten()
                .any(|b| std::ptr::eq::<CGImage>(&*b.image, whole))
        });
        for image in drawing.images() {
            if !self.images.contains_key(&image.uri) {
                self.images.insert(image.uri.clone(), None);
                load.push(image.uri.clone());
            }
        }
        self.split = first_animated(&drawing.ops);
        let pz = pan_zoom(&drawing.ops, self.split);
        self.pan = pz.map(|p| (p.x, p.y));
        self.pan_margin_stale.set(false);
        let animated = self.split < drawing.ops.len();
        self.layer_split = layer_split(&drawing.ops, self.split);
        // Short static parts replay faster than a layer draws.
        if self.split < MIN_PREFIX || !drawing.ops[..self.split].iter().any(CanvasOp::paints) {
            self.split = 0;
        }
        self.split_path = prefix_path_needed(&drawing.ops, self.split);
        self.static_bounds.set(if animated {
            None
        } else {
            Some(
                self.layer_scan
                    .borrow_mut()
                    .painted_after(&drawing.ops, 0, |_| 0.0),
            )
        });
        self.text.get_mut().trim();
        self.colors = Arc::new(DrawingColors::new(&drawing.ops));
        self.redrawn.set(0);
        self.painted.set(None);
        self.set_tiled(&drawing, pz);
        self.drawing = Some(drawing);
        self.pan_origin.set(self.pan_now().unwrap_or_default());
        load
    }

    /// Forgets what the content layer painted (called when the whole layer
    /// is invalidated or its draw was skipped).
    pub(crate) fn clear_painted(&self) {
        self.painted.set(None);
    }

    pub(crate) fn has_layer_split(&self) -> bool {
        self.layer_split.is_some()
    }

    /// Whether the drawing is panned as a whole ([`pan_zoom`]).
    pub(crate) fn is_panned(&self) -> bool {
        self.pan.is_some()
            && self.tiled.is_none()
            && self.drawing.is_some()
            && 0.0 < self.margin.get()
    }

    /// The pan now, for a panned canvas.
    fn pan_now(&self) -> Option<(f64, f64)> {
        let (x, y) = self.pan?;
        let n = |v: Num| f64::from(v.get(|s| slot_number(&self.args, s)));
        Some((n(x), n(y)))
    }

    /// How far a panned canvas was panned since its content layer was
    /// placed: the layer moves that far, without drawing again.
    pub(crate) fn pan_shift(&self) -> Option<(f64, f64)> {
        let (x, y) = self.pan_now()?;
        let (x0, y0) = self.pan_origin.get();
        Some((x - x0, y - y0))
    }

    fn set_args(&mut self, values: &[(u16, AnimationValue)], target: Option<Painted>) -> Damage {
        if self.tiled.is_some() {
            self.set_tiled_args(values);
            return Damage::None;
        }
        let whole_ready = match (target, self.painted.get()) {
            // A panned canvas's layer moves with the pan: only its size and
            // density say it holds the whole picture.
            (Some(t), Some(p)) if self.is_panned() => {
                t.frame.size.width == p.frame.size.width
                    && t.frame.size.height == p.frame.size.height
                    && t.scale == p.scale
                    && t.prefix_only == p.prefix_only
            }
            (target, painted) => target.is_some() && painted == target,
        };
        self.changed.clear();
        for &(k, value) in values {
            let i = k as usize;
            if self.args.get(i).copied().flatten() != Some(value) {
                self.changed.push(k);
            }
        }
        if !whole_ready {
            store(&mut self.args, values);
            if let Some(pan) = self.pan_now() {
                self.pan_origin.set(pan);
            }
            return if self.drawing.is_some() {
                Damage::All
            } else {
                Damage::None
            };
        }
        if self.changed.is_empty() {
            return Damage::None;
        }
        if let (Some((x, y)), Some(target), true) = (self.pan, target, self.is_panned()) {
            let margin = self.margin.get();
            let own = |k: u16| [x, y].iter().any(|v| matches!(v, Num::Slot(s) if *s == k));
            let only_pan = self.changed.iter().all(|&k| own(k));
            store(&mut self.args, values);
            if only_pan {
                // A pan frame counts as a paint: during a drag the canvas
                // keeps drawing on Core Animation's threads, so the drawing
                // around the pan every few frames does not block the main
                // thread (a few paints a second alone would draw it there).
                self.cadence.paint(Instant::now());
                let (dx, dy) = self.pan_shift().unwrap_or_default();
                let half = margin / 2.0;
                if !self.pan_margin_stale.get() && dx.abs() <= half && dy.abs() <= half {
                    // Only the layer moves (`NshView::shift_canvas`).
                    return Damage::None;
                }
                // Drawn again around the pan, the layer placed back.
                self.pan_origin.set(self.pan_now().unwrap_or_default());
                self.pan_margin_stale.set(false);
                return Damage::All;
            }
            // Anything else (a zoom) changes all of it: only what the view
            // shows is drawn again, as for other canvases (the layer moved
            // with any pan first), and the margin waits for the next pan.
            let (dx, dy) = self.pan_shift().unwrap_or_default();
            let half = margin / 2.0;
            let w = target.frame.size.width - 2.0 * margin;
            let h = target.frame.size.height - 2.0 * margin;
            if w <= 0.0 || h <= 0.0 || dx.abs() > half || dy.abs() > half {
                self.pan_origin.set(self.pan_now().unwrap_or_default());
                self.pan_margin_stale.set(false);
                return Damage::All;
            }
            self.pan_margin_stale.set(true);
            return Damage::Rect(nsh_core::geometry::Bounds {
                origin: nsh_core::geometry::Point::new(Points(0.0), Points(0.0)),
                size: nsh_core::geometry::Size::new(Points(w as f32), Points(h as f32)),
            });
        }
        let ops = self.drawing.as_ref().map_or(&[][..], |d| &d.ops[..]);
        let changed = &self.changed;
        let args = &mut self.args;
        let is_changed = |s: u16| changed.contains(&s);
        let before = self.scan.damage(ops, |s| slot_number(args, s), is_changed);
        for &(k, value) in values {
            let i = k as usize;
            if args.len() <= i {
                args.resize(i + 1, None);
            }
            args[i] = Some(value);
        }
        if before == Damage::All {
            return before;
        }
        let after = self.scan.damage(ops, |s| slot_number(args, s), is_changed);
        before.union(after)
    }

    /// Bounds of everything this canvas paints inside `size`, rounded out to
    /// stable 32-point tiles, or `None` when nothing visible is painted so no
    /// content layer or backing store is allocated.
    pub(crate) fn content_bounds(&self, size: CGSize) -> Option<CGRect> {
        if size.width <= 0.0 || size.height <= 0.0 {
            return None;
        }
        let drawing = self.drawing.as_ref()?;
        // Tiles show it, in layers of their own.
        if drawing.ops.is_empty() || self.tiled.is_some() {
            return None;
        }
        let m = if self.pan.is_some() {
            pan_margin(size)
        } else {
            0.0
        };
        self.margin.set(m);
        if 0.0 < m
            && let Some((dx, dy)) = self.pan_shift()
        {
            return Some(CGRect::new(
                CGPoint::new(dx - m, dy - m),
                CGSize::new(size.width + 2.0 * m, size.height + 2.0 * m),
            ));
        }
        if 0 < self.split || self.layer_split.is_some() {
            return Some(CGRect::new(CGPoint::ZERO, size));
        }
        let painted = match self.static_bounds.get() {
            Some(painted) => painted,
            None => {
                let painted = self
                    .layer_scan
                    .borrow_mut()
                    .painted_after(&drawing.ops, 0, |s| slot_number(&self.args, s));
                if first_animated(&drawing.ops) == drawing.ops.len() {
                    self.static_bounds.set(Some(painted));
                }
                painted
            }
        };
        match painted {
            Damage::None => None,
            Damage::All => Some(CGRect::new(CGPoint::ZERO, size)),
            Damage::Rect(rect) => {
                let x = ((f64::from(rect.origin.x.0) / 32.0).floor() * 32.0).max(0.0);
                let y = ((f64::from(rect.origin.y.0) / 32.0).floor() * 32.0).max(0.0);
                let right = ((f64::from(rect.origin.x.0 + rect.size.width.0) / 32.0).ceil() * 32.0)
                    .min(size.width);
                let bottom = ((f64::from(rect.origin.y.0 + rect.size.height.0) / 32.0).ceil()
                    * 32.0)
                    .min(size.height);
                let (w, h) = (right - x, bottom - y);
                if w <= 0.0 || h <= 0.0 {
                    return None;
                }
                if w * h >= size.width * size.height * 0.75 {
                    return Some(CGRect::new(CGPoint::ZERO, size));
                }
                Some(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)))
            }
        }
    }

    /// Bounds in canvas coordinates, rounded out to stable 32-point tiles.
    /// A growing ring then keeps its backing store through most frames.
    pub(crate) fn layer_bounds(&self, size: CGSize) -> Option<CGRect> {
        let split = self.layer_split?;
        let drawing = self.drawing.as_ref()?;
        let Damage::Rect(rect) =
            self.layer_scan
                .borrow_mut()
                .painted_after(&drawing.ops, split, |s| slot_number(&self.args, s))
        else {
            return None;
        };
        let x = ((f64::from(rect.origin.x.0) / 32.0).floor() * 32.0).max(0.0);
        let y = ((f64::from(rect.origin.y.0) / 32.0).floor() * 32.0).max(0.0);
        let right =
            ((f64::from(rect.origin.x.0 + rect.size.width.0) / 32.0).ceil() * 32.0).min(size.width);
        let bottom = ((f64::from(rect.origin.y.0 + rect.size.height.0) / 32.0).ceil() * 32.0)
            .min(size.height);
        let (w, h) = (right - x, bottom - y);
        if w <= 0.0
            || h <= 0.0
            || w > 128.0
            || h > 128.0
            || w * h >= size.width * size.height * 0.75
        {
            return None;
        }
        Some(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)))
    }

    fn paint_layer(
        &self,
        cx: &CGContext,
        dirty: CGRect,
        frame: CGRect,
        scale: f64,
        part: LayerPart,
        base: CGAffineTransform,
    ) {
        let (Some(split), Some(drawing)) = (self.layer_split, &self.drawing) else {
            return;
        };
        let suffix = part == LayerPart::Suffix;
        self.cadence.paint(Instant::now());
        if !suffix && covers(dirty, frame, scale) {
            self.painted.set(Some(Painted {
                frame,
                scale,
                prefix_only: true,
            }));
        }
        let ops = if suffix {
            &drawing.ops[..]
        } else {
            &drawing.ops[..split]
        };
        let path = prefix_path_needed(ops, split);
        let isolated = !suffix
            && ops.iter().any(|op| {
                matches!(op, CanvasOp::ClearRect(_))
                    || matches!(op, CanvasOp::Composite(c) if *c != Composite::SourceOver)
            });
        CGContext::save_g_state(Some(cx));
        CGContext::clip_to_rect(Some(cx), dirty);
        if isolated {
            // SAFETY: no auxiliary info; ended before restoring the state.
            unsafe { CGContext::begin_transparency_layer(Some(cx), None) };
        }
        let mut replay = Replay::new(cx, self, base);
        for (i, op) in ops.iter().enumerate() {
            if suffix
                && i < split
                && (op.paints() || (!path && matches!(op, CanvasOp::BeginPath | CanvasOp::Path(_))))
            {
                continue;
            }
            replay.op(op);
        }
        if isolated {
            CGContext::end_transparency_layer(Some(cx));
        }
        CGContext::restore_g_state(Some(cx));
    }

    /// Whether the static part is (or is about to be) kept as a layer:
    /// long, painted unchanged [`STABLE`] times. Such a canvas draws at once
    /// (`drawsAsynchronously` off), where its layer is made.
    pub(crate) fn keeps_prefix(&self) -> bool {
        0 < self.split && self.redrawn.get() >= STABLE
    }

    /// Whether Core Animation draws it on its threads
    /// (`drawsAsynchronously`): when it paints often and keeps no layer.
    pub(crate) fn draws_asynchronously(&self) -> bool {
        self.cadence.frequent.get() && !self.keeps_prefix()
    }

    /// Replays `self` into an unshifted bitmap of `size` points (`offscreen`).
    fn paint(
        &self,
        cx: &CGContext,
        dirty: CGRect,
        size: CGSize,
        scale: f64,
        asynchronous: bool,
        base: CGAffineTransform,
    ) {
        self.paint_in(
            cx,
            dirty,
            CGRect::new(CGPoint::ZERO, size),
            scale,
            asynchronous,
            base,
        );
    }

    /// [`draw`]'s replay; `asynchronous`: `cx` records for Core Animation's
    /// drawing threads.
    fn paint_in(
        &self,
        cx: &CGContext,
        dirty: CGRect,
        frame: CGRect,
        scale: f64,
        asynchronous: bool,
        base: CGAffineTransform,
    ) {
        let size = frame.size;
        self.cadence.paint(Instant::now());
        let canvas = self;
        let Some(drawing) = canvas.drawing.as_ref() else {
            return;
        };
        if covers(dirty, frame, scale) {
            canvas.painted.set(Some(Painted {
                frame,
                scale,
                prefix_only: false,
            }));
        }
        let ops = &drawing.ops[..];
        if ops.is_empty() {
            return;
        }
        let split = canvas.split.min(ops.len());
        let prefix = (0 < split && split < ops.len())
            .then(|| canvas.prefix(cx, drawing, split, size, scale, asynchronous))
            .flatten();
        let mut replay = Replay::new(cx, canvas, base);
        // Clearing and composite operations combine with what the canvas drew,
        // as on a canvas bitmap: never with what is behind it (AppKit may draw
        // views into one context, as when caching a display for a snapshot).
        let isolated = ops.iter().any(|op| {
            matches!(op, CanvasOp::ClearRect(_))
                || matches!(op, CanvasOp::Composite(c) if *c != Composite::SourceOver)
        });
        CGContext::save_g_state(Some(cx));
        // Core Animation clips to what it redraws already; said again for the
        // transparency layer, which takes the clip's size.
        CGContext::clip_to_rect(Some(cx), dirty);
        if isolated {
            // SAFETY: no auxiliary info.
            unsafe { CGContext::begin_transparency_layer(Some(cx), None) };
        }
        if let Some(layer) = &prefix {
            // The layer holds the canvas y down at the layer's scale, as the
            // replay draws; layers draw y up.
            CGContext::save_g_state(Some(cx));
            CGContext::translate_ctm(Some(cx), 0.0, size.height);
            CGContext::scale_ctm(Some(cx), 1.0, -1.0);
            CGContext::draw_layer_in_rect(Some(cx), CGRect::new(CGPoint::ZERO, size), Some(layer));
            CGContext::restore_g_state(Some(cx));
        }
        for (i, op) in ops.iter().enumerate() {
            // What the layer holds: the operations before `split` only set
            // the state, and build the path when it is used from `split` on.
            if prefix.is_some()
                && i < split
                && (op.paints()
                    || (!canvas.split_path
                        && matches!(op, CanvasOp::BeginPath | CanvasOp::Path(_))))
            {
                continue;
            }
            replay.op(op);
        }
        if isolated {
            CGContext::end_transparency_layer(Some(cx));
        }
        CGContext::restore_g_state(Some(cx));
    }

    /// What `drawing`'s operations before `split` paint at `size` and
    /// `scale`, in a layer made for `cx`, once it was painted [`STABLE`]
    /// times: kept until one of them changes, or an image loads.
    fn prefix(
        &self,
        cx: &CGContext,
        drawing: &Arc<Drawing>,
        split: usize,
        size: CGSize,
        scale: f64,
        asynchronous: bool,
    ) -> Option<CFRetained<CGLayer>> {
        let px = (
            (size.width * scale).ceil() as usize,
            (size.height * scale).ceil() as usize,
        );
        if px.0 == 0 || px.1 == 0 {
            return None;
        }
        let images = self.images.values().filter(|i| i.is_some()).count();
        let mut prefix = self.prefix.borrow_mut();
        if let Some(p) = &*prefix
            && Arc::ptr_eq(&p.drawing, drawing)
            && p.size == px
            && p.images == images
        {
            return Some(p.layer.clone());
        }
        let redrawn = self.redrawn.get();
        self.redrawn.set(redrawn.saturating_add(1));
        // Made for the context it is drawn into: once the layer draws at
        // once.
        if redrawn < STABLE || asynchronous {
            return None;
        }
        // In pixels: a layer takes its size in the user space of the
        // context it is made for, not its device's.
        // SAFETY: no auxiliary info.
        let layer = unsafe {
            CGLayer::with_context(
                Some(cx),
                CGSize::new(px.0 as CGFloat, px.1 as CGFloat),
                None,
            )
        }?;
        let context = CGLayer::context(Some(&layer))?;
        // y down, in points, as the layer's context.
        CGContext::translate_ctm(Some(&context), 0.0, px.1 as CGFloat);
        CGContext::scale_ctm(Some(&context), scale, -scale);
        // The layer's base space: its pixels, y up.
        let base = CGAffineTransform {
            a: scale,
            b: 0.0,
            c: 0.0,
            d: -scale,
            tx: 0.0,
            ty: 0.0,
        };
        let mut replay = Replay::new(&context, self, base);
        for op in &drawing.ops[..split] {
            replay.op(op);
        }
        drop(replay);
        *prefix = Some(Prefix {
            drawing: drawing.clone(),
            size: px,
            images,
            layer: layer.clone(),
        });
        Some(layer)
    }
}

/// An affine transform `[a, b, c, d, e, f]` (canvas order: `x' = a x + c y
/// + e`).
#[derive(Clone, Copy)]
struct Affine([f64; 6]);

impl Affine {
    const IDENTITY: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// `self` then `m` applied first (canvas `transform`: post-multiply).
    fn then(self, m: [f64; 6]) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        let [ma, mb, mc, md, me, mf] = m;
        Affine([
            a * ma + c * mb,
            b * ma + d * mb,
            a * mc + c * md,
            b * mc + d * md,
            a * me + c * mf + e,
            b * me + d * mf + f,
        ])
    }

    fn inverse(self) -> Option<Affine> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        Some(Affine([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]))
    }

    fn cg(self) -> CGAffineTransform {
        let [a, b, c, d, tx, ty] = self.0;
        CGAffineTransform { a, b, c, d, tx, ty }
    }
}

#[derive(Clone)]
struct State {
    fill: Paint,
    stroke: Paint,
    line_width: f64,
    cap: LineCap,
    join: LineJoin,
    miter: f64,
    dash: Arc<[Points]>,
    dash_offset: f64,
    alpha: f64,
    composite: Composite,
    shadow: (Color, f64, f64, f64),
    font: CanvasFont,
    /// `fontVariantNumeric`.
    numeric: FontVariant,
    align: CanvasTextAlign,
    baseline: CanvasTextBaseline,
    ctm: Affine,
}

impl Default for State {
    fn default() -> Self {
        Self {
            fill: Paint::Color(Color::BLACK),
            stroke: Paint::Color(Color::BLACK),
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: Arc::new([]),
            dash_offset: 0.0,
            alpha: 1.0,
            composite: Composite::SourceOver,
            shadow: (Color::TRANSPARENT, 0.0, 0.0, 0.0),
            font: CanvasFont::default(),
            numeric: FontVariant::default(),
            align: CanvasTextAlign::Start,
            baseline: CanvasTextBaseline::Alphabetic,
            ctm: Affine::IDENTITY,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many replays started on this thread (tests count them, jobs'
    /// included: tests run those on their own thread).
    pub(super) static REPLAYS: Cell<u32> = const { Cell::new(0) };
    /// How many Core Graphics colors replays made on this thread (the
    /// drawing's own are made when it is set).
    pub(super) static COLORS_MADE: Cell<u32> = const { Cell::new(0) };
    /// How many paths replays made for `fillRect`, `strokeRect` and
    /// `clearRect` on this thread.
    pub(super) static RECT_PATHS: Cell<u32> = const { Cell::new(0) };
}

struct Replay<'a> {
    c: &'a CGContext,
    args: &'a [Option<AnimationValue>],
    images: &'a FxHashMap<Arc<str>, Option<CanvasBitmap>>,
    parts: &'a RefCell<ImageParts>,
    text: &'a RefCell<lines::TextCache>,
    colors: &'a DrawingColors,
    state: State,
    /// The states `save` saved, each with whether the context's graphics
    /// state was saved with it: only a clip changes that state for later
    /// operations (paints save and restore around what they set), so a
    /// `save` saves it only once a clip follows in it. Saving it for every
    /// `save` costs much (a sprite's `save` / `restore` around its
    /// transform, thousands of them) and contends between the threads
    /// rasterizing tiles.
    stack: Vec<(State, bool)>,
    /// The current path, in the view's space.
    path: CFRetained<CGMutablePath>,
    /// The view's space in the context's base space ([`draw`]).
    base: CGAffineTransform,
}

/// What fills or strokes.
#[derive(Clone, Copy)]
enum Mode {
    Fill(FillRule),
    Stroke,
}

/// What a paint fills or strokes.
#[derive(Clone, Copy)]
enum Shape<'p> {
    /// A path in the view's space.
    Path(&'p CGPath),
    /// A rectangle in user space (`fillRect`, `strokeRect`): painted under
    /// the state's transform, without making a path for it.
    Rect(CGRect),
}

impl<'a> Replay<'a> {
    fn new(c: &'a CGContext, canvas: &'a CanvasState, base: CGAffineTransform) -> Self {
        Self::with(
            c,
            &canvas.args,
            &canvas.images,
            &canvas.parts,
            &canvas.text,
            &canvas.colors,
            base,
        )
    }

    /// A replay with slot values `args`, the images `images` and the
    /// drawing's `colors`, keeping image parts and text lines in `parts` and
    /// `text` (a tile's job keeps them across tiles, [`tiles`]).
    fn with(
        c: &'a CGContext,
        args: &'a [Option<AnimationValue>],
        images: &'a FxHashMap<Arc<str>, Option<CanvasBitmap>>,
        parts: &'a RefCell<ImageParts>,
        text: &'a RefCell<lines::TextCache>,
        colors: &'a DrawingColors,
        base: CGAffineTransform,
    ) -> Self {
        #[cfg(test)]
        REPLAYS.with(|n| n.set(n.get() + 1));
        // Shadow images a drawing stopped using go, shadows drawn here or not.
        nsh_platform_apple::canvas_shadow::sweep();
        Replay {
            c,
            args,
            images,
            parts,
            text,
            colors,
            state: State::default(),
            stack: Vec::new(),
            path: CGMutablePath::new(),
            base,
        }
    }

    fn cx(&self) -> Option<&'a CGContext> {
        Some(self.c)
    }

    fn n(&self, n: Num) -> f64 {
        n.get(|s| slot_number(self.args, s)) as f64
    }

    fn color(&self, paint: &Paint) -> Option<Color> {
        match paint {
            Paint::Color(c) => Some(*c),
            Paint::Slot(s) => match self.args.get(*s as usize).copied().flatten() {
                Some(AnimationValue::Color(c)) => Some(Color(c)),
                _ => Some(Color::TRANSPARENT),
            },
            Paint::Gradient(_) => None,
        }
    }

    fn op(&mut self, op: &CanvasOp) {
        let c = self.cx();
        match op {
            CanvasOp::Save => self.stack.push((self.state.clone(), false)),
            CanvasOp::Restore => {
                if let Some((s, saved)) = self.stack.pop() {
                    self.state = s;
                    if saved {
                        CGContext::restore_g_state(c);
                    }
                }
            }
            CanvasOp::Translate(x, y) => {
                let m = [1.0, 0.0, 0.0, 1.0, self.n(*x), self.n(*y)];
                self.state.ctm = self.state.ctm.then(m);
            }
            CanvasOp::Scale(x, y) => {
                let m = [self.n(*x), 0.0, 0.0, self.n(*y), 0.0, 0.0];
                self.state.ctm = self.state.ctm.then(m);
            }
            CanvasOp::Rotate(a) => {
                let (s, co) = self.n(*a).sin_cos();
                self.state.ctm = self.state.ctm.then([co, s, -s, co, 0.0, 0.0]);
            }
            CanvasOp::Transform(m) => {
                let m = m.map(|v| self.n(v));
                self.state.ctm = self.state.ctm.then(m);
            }
            CanvasOp::SetTransform(m) => {
                self.state.ctm = Affine(m.map(|v| self.n(v)));
            }
            CanvasOp::BeginPath => self.path = CGMutablePath::new(),
            CanvasOp::Path(p) => {
                let path = self.path.clone();
                self.add_path_op(&path, p, self.state.ctm);
            }
            CanvasOp::Fill(path, rule) => {
                let path = self.resolve(path.as_deref());
                self.paint(Shape::Path(&path), Mode::Fill(*rule));
            }
            CanvasOp::Stroke(path) => {
                let path = self.resolve(path.as_deref());
                self.paint(Shape::Path(&path), Mode::Stroke);
            }
            CanvasOp::Clip(path, rule) => {
                // The clip ends at the innermost `save`'s `restore`: the
                // context's state is the same as when that `save` ran (no
                // clip since, or it saved already).
                if let Some((_, saved)) = self.stack.last_mut()
                    && !*saved
                {
                    *saved = true;
                    CGContext::save_g_state(c);
                }
                let path = self.resolve(path.as_deref());
                CGContext::add_path(c, Some(&path));
                match rule {
                    FillRule::NonZero => CGContext::clip(c),
                    FillRule::EvenOdd => CGContext::eo_clip(c),
                }
            }
            CanvasOp::FillRect(r) => {
                self.paint(Shape::Rect(self.rect(r)), Mode::Fill(FillRule::NonZero));
            }
            CanvasOp::StrokeRect(r) => self.paint(Shape::Rect(self.rect(r)), Mode::Stroke),
            CanvasOp::ClearRect(r) => {
                let path = self.rect_path(self.rect(r));
                CGContext::save_g_state(c);
                CGContext::add_path(c, Some(&path));
                CGContext::clip(c);
                let bounds = CGPath::bounding_box(Some(&path));
                CGContext::clear_rect(c, bounds);
                CGContext::restore_g_state(c);
            }
            CanvasOp::FillStyle(p) => self.state.fill = p.clone(),
            CanvasOp::StrokeStyle(p) => self.state.stroke = p.clone(),
            CanvasOp::LineWidth(w) => {
                let w = self.n(*w);
                // Canvas ignores zero, negative and non-finite widths.
                if w > 0.0 && w.is_finite() {
                    self.state.line_width = w;
                }
            }
            CanvasOp::LineCap(cap) => self.state.cap = *cap,
            CanvasOp::LineJoin(join) => self.state.join = *join,
            CanvasOp::MiterLimit(m) => self.state.miter = *m as f64,
            CanvasOp::LineDash(d) => self.state.dash = d.clone(),
            CanvasOp::LineDashOffset(o) => self.state.dash_offset = self.n(*o),
            CanvasOp::GlobalAlpha(a) => {
                let a = self.n(*a);
                if (0.0..=1.0).contains(&a) {
                    self.state.alpha = a;
                }
            }
            CanvasOp::Composite(m) => self.state.composite = *m,
            CanvasOp::ShadowColor(color) => self.state.shadow.0 = *color,
            CanvasOp::ShadowBlur(b) => self.state.shadow.1 = b.0 as f64,
            CanvasOp::ShadowOffset(offset) => {
                self.state.shadow.2 = offset.x.0 as f64;
                self.state.shadow.3 = offset.y.0 as f64;
            }
            CanvasOp::Font(f) => self.state.font = f.clone(),
            CanvasOp::FontVariantNumeric(v) => self.state.numeric = *v,
            CanvasOp::TextAlign(a) => self.state.align = *a,
            CanvasOp::TextBaseline(b) => self.state.baseline = *b,
            CanvasOp::FillText {
                text,
                x,
                y,
                max_width,
            } => self.text(text, self.n(*x), self.n(*y), max_width.map(|m| m.0), false),
            CanvasOp::StrokeText {
                text,
                x,
                y,
                max_width,
            } => self.text(text, self.n(*x), self.n(*y), max_width.map(|m| m.0), true),
            CanvasOp::DrawImage {
                image,
                source,
                dest,
            } => self.image(
                &image.uri,
                || f64::from(image.density()),
                source.map(|b| [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| v.0)),
                dest,
            ),
        }
    }

    /// `path`, or the current path.
    fn resolve(&self, path: Option<&[PathOp]>) -> CFRetained<CGMutablePath> {
        match path {
            None => self.path.clone(),
            Some(ops) => {
                let p = CGMutablePath::new();
                for op in ops {
                    self.add_path_op(&p, op, self.state.ctm);
                }
                p
            }
        }
    }

    /// The rectangle of a `fillRect`, `strokeRect` or `clearRect`, in user
    /// space.
    fn rect(&self, r: &[Num; 4]) -> CGRect {
        let [x, y, w, h] = r.map(|v| self.n(v));
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
    }

    /// `r` (in user space) as a path in the view's space.
    fn rect_path(&self, r: CGRect) -> CFRetained<CGMutablePath> {
        #[cfg(test)]
        RECT_PATHS.with(|n| n.set(n.get() + 1));
        let p = CGMutablePath::new();
        let m = self.state.ctm.cg();
        // SAFETY: a valid path and transform.
        unsafe { CGMutablePath::add_rect(Some(&p), &m, r) };
        p
    }

    /// `color` as a Core Graphics color: the drawing's own when it names
    /// it ([`DrawingColors`]), else (a slot's) made now.
    fn cg_color(&self, color: Color) -> CFRetained<CGColor> {
        self.colors.get(color).unwrap_or_else(|| {
            #[cfg(test)]
            COLORS_MADE.with(|n| n.set(n.get() + 1));
            srgb(color)
        })
    }

    /// Adds `op` to `path`, transformed by `ctm`.
    fn add_path_op(&self, path: &CGMutablePath, op: &PathOp, ctm: Affine) {
        let p = Some(path);
        let m = ctm.cg();
        let n = |v: Num| self.n(v);
        // SAFETY: a valid path; every transform pointer points at a live
        // local.
        unsafe {
            match op {
                PathOp::MoveTo(x, y) => CGMutablePath::move_to_point(p, &m, n(*x), n(*y)),
                PathOp::LineTo(x, y) => {
                    if CGPath::is_empty(Some(path)) {
                        CGMutablePath::move_to_point(p, &m, n(*x), n(*y));
                    } else {
                        CGMutablePath::add_line_to_point(p, &m, n(*x), n(*y));
                    }
                }
                PathOp::QuadTo(v) => {
                    let [cx, cy, x, y] = v.map(n);
                    self.ensure_point(path, &m, cx, cy);
                    CGMutablePath::add_quad_curve_to_point(p, &m, cx, cy, x, y);
                }
                PathOp::CubicTo(v) => {
                    let [c1x, c1y, c2x, c2y, x, y] = v.map(n);
                    self.ensure_point(path, &m, c1x, c1y);
                    CGMutablePath::add_curve_to_point(p, &m, c1x, c1y, c2x, c2y, x, y);
                }
                PathOp::Arc {
                    x,
                    y,
                    radius,
                    start,
                    end,
                    ccw,
                } => {
                    let r = n(*radius).max(0.0);
                    let start = n(*start);
                    let sweep =
                        arc_sweep(Radians(start as f32), Radians(n(*end) as f32), *ccw).0 as f64;
                    // Increasing angles turn clockwise on a y-down screen,
                    // which is CoreGraphics' counterclockwise.
                    CGMutablePath::add_arc(
                        p,
                        &m,
                        n(*x),
                        n(*y),
                        r,
                        start,
                        start + sweep,
                        sweep < 0.0,
                    );
                }
                PathOp::ArcTo(v) => {
                    let [x1, y1, x2, y2, r] = v.map(n);
                    if CGPath::is_empty(Some(path)) {
                        CGMutablePath::move_to_point(p, &m, x1, y1);
                    }
                    CGMutablePath::add_arc_to_point(p, &m, x1, y1, x2, y2, r.max(0.0));
                }
                PathOp::Ellipse {
                    geometry,
                    start,
                    end,
                    ccw,
                } => {
                    let [x, y, rx, ry, rotation] = geometry.map(n);
                    if rx < 0.0 || ry < 0.0 {
                        return;
                    }
                    let (s, c) = rotation.sin_cos();
                    // The unit circle, scaled, rotated and moved.
                    let unit = ctm
                        .then([1.0, 0.0, 0.0, 1.0, x, y])
                        .then([c, s, -s, c, 0.0, 0.0])
                        .then([rx.max(1e-9), 0.0, 0.0, ry.max(1e-9), 0.0, 0.0])
                        .cg();
                    let start = n(*start);
                    let sweep =
                        arc_sweep(Radians(start as f32), Radians(n(*end) as f32), *ccw).0 as f64;
                    CGMutablePath::add_arc(
                        p,
                        &unit,
                        0.0,
                        0.0,
                        1.0,
                        start,
                        start + sweep,
                        sweep < 0.0,
                    );
                }
                PathOp::Rect(v) => {
                    let [x, y, w, h] = v.map(n);
                    CGMutablePath::add_rect(
                        p,
                        &m,
                        CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)),
                    );
                }
                PathOp::RoundRect(rect, radii) => {
                    let [x, y, w, h] = rect.map(n);
                    let [tl, tr, br, bl] = fit_corners(w, h, radii.map(n));
                    CGMutablePath::move_to_point(p, &m, x + tl, y);
                    CGMutablePath::add_arc_to_point(p, &m, x + w, y, x + w, y + h, tr);
                    CGMutablePath::add_arc_to_point(p, &m, x + w, y + h, x, y + h, br);
                    CGMutablePath::add_arc_to_point(p, &m, x, y + h, x, y, bl);
                    CGMutablePath::add_arc_to_point(p, &m, x, y, x + w, y, tl);
                    CGMutablePath::close_subpath(p);
                    CGMutablePath::move_to_point(p, &m, x, y);
                }
                PathOp::Close => CGMutablePath::close_subpath(p),
            }
        }
    }

    /// Curves on an empty path start at their first control point (canvas
    /// "ensure there is a subpath").
    fn ensure_point(&self, path: &CGMutablePath, m: &CGAffineTransform, x: f64, y: f64) {
        if CGPath::is_empty(Some(path)) {
            // SAFETY: a valid path and transform.
            unsafe { CGMutablePath::move_to_point(Some(path), m, x, y) };
        }
    }

    /// Whether the current state casts a shadow.
    fn shadowed(&self) -> bool {
        let (color, blur, x, y) = self.state.shadow;
        color.0 & 0xff != 0 && (blur > 0.0 || x != 0.0 || y != 0.0)
    }

    /// Alpha, blend mode and shadow of the current state, for one draw.
    fn compositing(&self) {
        self.compositing_with(None);
    }

    /// [`Self::compositing`], the shadow drawn at once from the cached
    /// image of `fill`'s (a path in the view's space and its rule) when it
    /// can be ([`nsh_platform_apple::canvas_shadow`]): a solid fill, drawn
    /// over (or added to) what is there.
    fn compositing_with(&self, fill: Option<(&CGPath, FillRule)>) {
        let c = self.cx();
        let s = &self.state;
        CGContext::set_alpha(c, s.alpha);
        CGContext::set_blend_mode(c, blend(s.composite));
        let (color, blur, x, y) = s.shadow;
        if self.shadowed() {
            let cg = self.cg_color(color);
            // Shadow offsets and blurs are in the context's base space, which
            // no transform reaches: taken there from the view's space.
            let m = self.base;
            let offset = CGSize::new(m.a * x + m.c * y, m.b * x + m.d * y);
            let scale = (m.a * m.d - m.b * m.c).abs().sqrt();
            if let (Some((path, rule)), Some(cx), Some(shape)) = (fill, c, self.color(&s.fill))
                && blur > 0.0
                && matches!(s.composite, Composite::SourceOver | Composite::Lighter)
                && nsh_platform_apple::canvas_shadow::fill_shadow(
                    cx,
                    path,
                    m,
                    rule == FillRule::EvenOdd,
                    &cg,
                    (shape.0 & 0xff) as u8,
                    blur * scale,
                    offset,
                )
            {
                return;
            }
            CGContext::set_shadow_with_color(c, offset, blur * scale, Some(&cg));
        }
    }

    /// Fills or strokes `shape` with the state's paint.
    fn paint(&self, shape: Shape<'_>, mode: Mode) {
        // A shadowed fill draws its shadow from the shape's path in the
        // view's space ([`Self::compositing_with`]); a rectangle needs one
        // only then.
        let rect_path;
        let shape = match (shape, mode) {
            (Shape::Rect(r), Mode::Fill(_)) if self.shadowed() => {
                rect_path = self.rect_path(r);
                Shape::Path(&rect_path)
            }
            _ => shape,
        };
        let c = self.cx();
        let s = &self.state;
        CGContext::save_g_state(c);
        match (mode, shape) {
            (Mode::Fill(rule), Shape::Path(path)) => self.compositing_with(Some((path, rule))),
            _ => self.compositing(),
        }
        let paint = match mode {
            Mode::Fill(_) => &s.fill,
            Mode::Stroke => &s.stroke,
        };
        // A gradient is drawn through a clip, which would clip its shadow
        // too: drawn in a transparency layer, the shadow falls from what
        // the layer holds.
        let layered = self.color(paint).is_none() && self.shadowed();
        if layered {
            // SAFETY: a valid context; ended below, before the state is
            // restored.
            unsafe { CGContext::begin_transparency_layer(c, None) };
        }
        match mode {
            Mode::Fill(rule) => {
                match shape {
                    Shape::Path(path) => CGContext::add_path(c, Some(path)),
                    Shape::Rect(r) => {
                        CGContext::concat_ctm(c, s.ctm.cg());
                        CGContext::add_rect(c, r);
                    }
                }
                match self.color(paint) {
                    Some(color) => {
                        CGContext::set_fill_color_with_color(c, Some(&self.cg_color(color)));
                        match rule {
                            FillRule::NonZero => CGContext::fill_path(c),
                            FillRule::EvenOdd => CGContext::eo_fill_path(c),
                        }
                    }
                    None => {
                        match rule {
                            FillRule::NonZero => CGContext::clip(c),
                            FillRule::EvenOdd => CGContext::eo_clip(c),
                        }
                        if let Shape::Path(_) = shape {
                            CGContext::concat_ctm(c, s.ctm.cg());
                        }
                        self.gradient(paint);
                    }
                }
            }
            Mode::Stroke => {
                // Stroke in user space: widths and dashes follow the
                // transform.
                let Some(inverse) = s.ctm.inverse() else {
                    CGContext::restore_g_state(c);
                    return;
                };
                CGContext::concat_ctm(c, s.ctm.cg());
                match shape {
                    Shape::Path(path) => {
                        let m = inverse.cg();
                        // SAFETY: a valid path and transform.
                        let local =
                            unsafe { CGPath::new_copy_by_transforming_path(Some(path), &m) };
                        CGContext::add_path(c, local.as_deref());
                    }
                    Shape::Rect(r) => CGContext::add_rect(c, r),
                }
                CGContext::set_line_width(c, s.line_width);
                CGContext::set_line_cap(
                    c,
                    match s.cap {
                        LineCap::Butt => CGLineCap::Butt,
                        LineCap::Round => CGLineCap::Round,
                        LineCap::Square => CGLineCap::Square,
                    },
                );
                CGContext::set_line_join(
                    c,
                    match s.join {
                        LineJoin::Miter => CGLineJoin::Miter,
                        LineJoin::Round => CGLineJoin::Round,
                        LineJoin::Bevel => CGLineJoin::Bevel,
                    },
                );
                CGContext::set_miter_limit(c, s.miter);
                if !s.dash.is_empty() {
                    let lengths: Vec<CGFloat> = s.dash.iter().map(|&d| d.0 as CGFloat).collect();
                    // SAFETY: `lengths` outlives the call.
                    unsafe {
                        CGContext::set_line_dash(c, s.dash_offset, lengths.as_ptr(), lengths.len())
                    };
                }
                match self.color(paint) {
                    Some(color) => {
                        CGContext::set_stroke_color_with_color(c, Some(&self.cg_color(color)));
                        CGContext::stroke_path(c);
                    }
                    None => {
                        CGContext::replace_path_with_stroked_path(c);
                        CGContext::clip(c);
                        self.gradient(paint);
                    }
                }
            }
        }
        if layered {
            CGContext::end_transparency_layer(c);
        }
        CGContext::restore_g_state(c);
    }

    /// Draws a gradient paint over the clip (in user space).
    fn gradient(&self, paint: &Paint) {
        let Paint::Gradient(g) = paint else { return };
        let c = self.cx();
        if g.stops.is_empty() {
            return;
        }
        let options = CGGradientDrawingOptions::DrawsBeforeStartLocation
            | CGGradientDrawingOptions::DrawsAfterEndLocation;
        match g.shape {
            GradientShape::Linear { start, end } => {
                let [x0, y0, x1, y1] = [start.x, start.y, end.x, end.y].map(|v| v.0);
                let Some(gradient) = cg_gradient(g) else {
                    return;
                };
                CGContext::draw_linear_gradient(
                    c,
                    Some(&gradient),
                    CGPoint::new(x0 as f64, y0 as f64),
                    CGPoint::new(x1 as f64, y1 as f64),
                    options,
                );
            }
            GradientShape::Radial {
                start,
                start_radius,
                end,
                end_radius,
            } => {
                let [x0, y0, r0, x1, y1, r1] =
                    [start.x, start.y, start_radius, end.x, end.y, end_radius].map(|v| v.0);
                let Some(gradient) = cg_gradient(g) else {
                    return;
                };
                CGContext::draw_radial_gradient(
                    c,
                    Some(&gradient),
                    CGPoint::new(x0 as f64, y0 as f64),
                    r0 as f64,
                    CGPoint::new(x1 as f64, y1 as f64),
                    r1 as f64,
                    options,
                );
            }
            GradientShape::Conic {
                start_angle,
                center,
            } => conic(
                c,
                g,
                start_angle.0 as f64,
                center.x.0 as f64,
                center.y.0 as f64,
            ),
        }
    }

    fn text(&self, text: &Arc<str>, x: f64, y: f64, max_width: Option<f32>, stroke: bool) {
        if text.is_empty() {
            return;
        }
        let c = self.cx();
        let s = &self.state;
        let lines::TextLine {
            line,
            width,
            ascent,
            descent,
        } = self
            .text
            .borrow_mut()
            .line(text, &s.font.with_numeric(s.numeric));
        let dx = match s.align {
            CanvasTextAlign::Start | CanvasTextAlign::Left => 0.0,
            CanvasTextAlign::Center => -width / 2.0,
            CanvasTextAlign::End | CanvasTextAlign::Right => -width,
        };
        // How far below the given y the baseline goes.
        let down = match s.baseline {
            CanvasTextBaseline::Alphabetic => 0.0,
            CanvasTextBaseline::Top => ascent,
            CanvasTextBaseline::Hanging => ascent * 0.8,
            CanvasTextBaseline::Middle => (ascent - descent) / 2.0,
            CanvasTextBaseline::Ideographic | CanvasTextBaseline::Bottom => -descent,
        };
        let squeeze = match max_width {
            Some(m) if (m as f64) < width && width > 0.0 => (m as f64 / width).max(0.0),
            _ => 1.0,
        };
        CGContext::save_g_state(c);
        self.compositing();
        CGContext::concat_ctm(c, s.ctm.cg());
        CGContext::translate_ctm(c, x, y + down);
        // CoreText draws y up.
        CGContext::scale_ctm(c, squeeze, -1.0);
        CGContext::set_text_matrix(c, Affine::IDENTITY.cg());
        CGContext::set_text_position(c, dx, 0.0);
        let paint = if stroke { &s.stroke } else { &s.fill };
        let color = self.color(paint);
        if stroke {
            CGContext::set_line_width(c, s.line_width);
            CGContext::set_text_drawing_mode(c, CGTextDrawingMode::Stroke);
            if let Some(color) = color {
                CGContext::set_stroke_color_with_color(c, Some(&self.cg_color(color)));
            }
        } else if let Some(color) = color {
            CGContext::set_fill_color_with_color(c, Some(&self.cg_color(color)));
        }
        match color {
            // SAFETY: a valid line and context.
            Some(_) => unsafe { line.draw(self.c) },
            None => {
                // Gradient text: the glyphs clip, then the gradient fills.
                CGContext::set_text_drawing_mode(
                    c,
                    if stroke {
                        CGTextDrawingMode::StrokeClip
                    } else {
                        CGTextDrawingMode::Clip
                    },
                );
                // SAFETY: a valid line and context.
                unsafe { line.draw(self.c) };
                // Back to canvas space for the gradient's coordinates.
                CGContext::scale_ctm(c, 1.0 / squeeze, -1.0);
                CGContext::translate_ctm(c, -x, -(y + down));
                self.gradient(paint);
            }
        }
        CGContext::restore_g_state(c);
    }

    fn image(
        &self,
        uri: &str,
        density: impl Fn() -> f64,
        source: Option<[f32; 4]>,
        dest: &[Num; 4],
    ) {
        let Some(Some(CanvasBitmap { image, scale })) = self.images.get(uri) else {
            return;
        };
        let mut part: Option<CFRetained<CGImage>> = None;
        // Its pixels over its file name's density (`@3x`), as an `Image`'s,
        // never the screen's: the same size on every display. The source
        // rectangle and the default size are in the image's own units: an
        // SVG drawn sharp has `scale` pixels to each.
        // Parsed only when a size is missing: a sprite sheet drawn with
        // both sizes, thousands of times a frame, never needs it.
        let [dx, dy, mut dw, mut dh] = dest.map(|v| self.n(v));
        if let Some([sx, sy, sw, sh]) = source {
            let rect = CGRect::new(
                CGPoint::new(sx as f64 * scale, sy as f64 * scale),
                CGSize::new(sw as f64 * scale, sh as f64 * scale),
            );
            part = self.parts.borrow_mut().get(image, rect);
            if part.is_none() {
                return;
            }
            if dw.is_nan() {
                dw = sw as f64 / density();
            }
            if dh.is_nan() {
                dh = sh as f64 / density();
            }
        }
        if dw.is_nan() {
            dw = CGImage::width(Some(image)) as f64 / scale / density();
        }
        if dh.is_nan() {
            dh = CGImage::height(Some(image)) as f64 / scale / density();
        }
        let c = self.cx();
        CGContext::save_g_state(c);
        self.compositing();
        CGContext::concat_ctm(c, self.state.ctm.cg());
        // Core Graphics images draw y up.
        CGContext::translate_ctm(c, dx, dy + dh);
        CGContext::scale_ctm(c, 1.0, -1.0);
        let drawn: &CGImage = part.as_deref().unwrap_or(image);
        CGContext::draw_image(
            c,
            CGRect::new(CGPoint::ZERO, CGSize::new(dw, dh)),
            Some(drawn),
        );
        CGContext::restore_g_state(c);
    }
}

/// The parts of a canvas's images that `drawImage`s with a source
/// rectangle draw (sprites of a sheet), each made once and drawn again on
/// every frame. Core Graphics converts an image's pixels to the color
/// space it draws into on its first draw and keeps the result with the
/// image: a part made again for each draw converts again each time (a
/// sprite sheet zoomed in on: hundreds of milliseconds a frame).
#[derive(Default)]
struct ImageParts {
    /// By the whole image (kept alive here, so its address stays its own)
    /// and the rectangle, in its pixels.
    parts: FxHashMap<(usize, [u64; 4]), ImagePart>,
}

/// A part of an image: the whole image, kept alive, and the part cut from
/// it.
type ImagePart = (CFRetained<CGImage>, CFRetained<CGImage>);

impl ImageParts {
    /// At most this many parts are kept: a drawing whose source
    /// rectangles keep changing (an animation) starts over past it.
    const MAX: usize = 4096;

    /// The part `rect` of `whole`; `None` when it has none
    /// (`CGImageCreateWithImageInRect`).
    fn get(&mut self, whole: &CFRetained<CGImage>, rect: CGRect) -> Option<CFRetained<CGImage>> {
        let key = (
            std::ptr::from_ref::<CGImage>(whole) as usize,
            [
                rect.origin.x.to_bits(),
                rect.origin.y.to_bits(),
                rect.size.width.to_bits(),
                rect.size.height.to_bits(),
            ],
        );
        if let Some((_, part)) = self.parts.get(&key) {
            return Some(part.clone());
        }
        let part = CGImage::with_image_in_rect(Some(whole), rect)?;
        if self.parts.len() >= Self::MAX {
            self.parts.clear();
        }
        self.parts.insert(key, (whole.clone(), part.clone()));
        Some(part)
    }

    /// Keeps only the parts of the images `keep` says.
    fn retain(&mut self, mut keep: impl FnMut(&CGImage) -> bool) {
        self.parts.retain(|_, (whole, _)| keep(whole));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.parts.len()
    }
}

fn blend(c: Composite) -> CGBlendMode {
    use Composite::*;
    match c {
        SourceOver => CGBlendMode::Normal,
        SourceIn => CGBlendMode::SourceIn,
        SourceOut => CGBlendMode::SourceOut,
        SourceAtop => CGBlendMode::SourceAtop,
        DestinationOver => CGBlendMode::DestinationOver,
        DestinationIn => CGBlendMode::DestinationIn,
        DestinationOut => CGBlendMode::DestinationOut,
        DestinationAtop => CGBlendMode::DestinationAtop,
        Lighter => CGBlendMode::PlusLighter,
        Copy => CGBlendMode::Copy,
        Xor => CGBlendMode::XOR,
        Multiply => CGBlendMode::Multiply,
        Screen => CGBlendMode::Screen,
        Overlay => CGBlendMode::Overlay,
        Darken => CGBlendMode::Darken,
        Lighten => CGBlendMode::Lighten,
        ColorDodge => CGBlendMode::ColorDodge,
        ColorBurn => CGBlendMode::ColorBurn,
        HardLight => CGBlendMode::HardLight,
        SoftLight => CGBlendMode::SoftLight,
        Difference => CGBlendMode::Difference,
        Exclusion => CGBlendMode::Exclusion,
        Hue => CGBlendMode::Hue,
        Saturation => CGBlendMode::Saturation,
        Color => CGBlendMode::Color,
        Luminosity => CGBlendMode::Luminosity,
    }
}

/// The gradient's stops as a CoreGraphics gradient (sRGB).
fn cg_gradient(g: &CanvasGradient) -> Option<CFRetained<CGGradient>> {
    let space = objc2_core_graphics::CGColorSpace::new_device_rgb()?;
    let mut components = Vec::with_capacity(g.stops.len() * 4);
    let mut locations = Vec::with_capacity(g.stops.len());
    for (offset, color) in &g.stops {
        let (r, gr, b, a) = color.to_f64();
        components.extend_from_slice(&[r, gr, b, a]);
        locations.push(offset.0 as CGFloat);
    }
    // SAFETY: four components per location, both arrays live for the call.
    unsafe {
        CGGradient::with_color_components(
            Some(&space),
            components.as_ptr(),
            locations.as_ptr(),
            locations.len(),
        )
    }
}

/// The gradient's color at `t` (0..1).
fn stop_color(g: &CanvasGradient, t: f32) -> Color {
    let stops = &g.stops;
    if t <= stops[0].0.0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let ((o0, c0), (o1, c1)) = (w[0], w[1]);
        let (o0, o1) = (o0.0, o1.0);
        if t <= o1 {
            let f = if o1 > o0 { (t - o0) / (o1 - o0) } else { 1.0 };
            return lerp(c0, c1, f);
        }
    }
    stops[stops.len() - 1].1
}

fn lerp(a: Color, b: Color, t: f32) -> Color {
    let mut out = 0u32;
    for shift in [24, 16, 8, 0] {
        let (x, y) = (
            ((a.0 >> shift) & 0xff) as f32,
            ((b.0 >> shift) & 0xff) as f32,
        );
        out |= ((x + (y - x) * t).round() as u32 & 0xff) << shift;
    }
    Color(out)
}

/// A conic gradient as thin wedges around `(x, y)`, over the clip
/// (Core Graphics' own needs macOS 15).
fn conic(c: Option<&CGContext>, g: &CanvasGradient, angle: f64, x: f64, y: f64) {
    const WEDGES: usize = 360;
    // Far enough to cover any clip.
    let r = 1e5;
    for i in 0..WEDGES {
        let t0 = i as f64 / WEDGES as f64;
        let t1 = (i + 1) as f64 / WEDGES as f64;
        let color = stop_color(g, ((t0 + t1) / 2.0) as f32);
        let p = CGMutablePath::new();
        // SAFETY: a valid path; a null transform is the identity.
        unsafe {
            CGMutablePath::move_to_point(Some(&p), std::ptr::null(), x, y);
            // Slightly overlapping wedges hide antialiasing seams.
            CGMutablePath::add_arc(
                Some(&p),
                std::ptr::null(),
                x,
                y,
                r,
                angle + t0 * TAU,
                angle + t1 * TAU + 0.002,
                false,
            );
            CGMutablePath::close_subpath(Some(&p));
            CGContext::add_path(c, Some(&p));
        }
        CGContext::set_fill_color_with_color(c, Some(&crate::text::cg_color(color)));
        CGContext::fill_path(c);
    }
}

/// [`fit_radii`] on CoreGraphics' numbers: top left, top right, bottom
/// right, bottom left.
fn fit_corners(w: f64, h: f64, radii: [f64; 4]) -> [f64; 4] {
    let [top_left, top_right, bottom_right, bottom_left] = radii.map(|r| Points(r as f32));
    let fit = fit_radii(
        size(Points(w as f32), Points(h as f32)),
        Corners {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        },
    );
    [
        fit.top_left,
        fit.top_right,
        fit.bottom_right,
        fit.bottom_left,
    ]
    .map(|r| f64::from(r.0))
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        canvas::{CanvasImage, PathOp},
        geometry::{Bounds, Percentage, Point, ScaledPixels, Size},
    };
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetData, CGColorSpace,
        CGImageAlphaInfo, CGImageByteOrderInfo,
    };

    use super::*;

    #[test]
    fn loading_leaves_out_loaded_and_failed_bitmaps() {
        let mut canvas = CanvasState::default();
        for uri in ["asset:/loading.png", "asset:/failed.png"] {
            canvas.images.insert(uri.into(), None);
        }
        canvas.failed.insert("asset:/failed.png".into());
        assert_eq!(loading(&canvas).collect::<Vec<_>>(), ["asset:/loading.png"]);
    }

    /// A sparkline as the Stocks demo draws it: a gradient fill, faded in
    /// by `destination-out`, a stroke, then a pulsing ring (slots 0 and 1).
    fn sparkline() -> Arc<Drawing> {
        let c = Num::Const;
        let line = |ops: &mut Vec<CanvasOp>| {
            ops.push(CanvasOp::Path(PathOp::MoveTo(c(4.0), c(30.0))));
            for (x, y) in [(20.0, 12.0), (40.0, 26.0), (60.0, 8.0), (90.0, 18.0)] {
                ops.push(CanvasOp::Path(PathOp::LineTo(c(x), c(y))));
            }
        };
        let gradient = |(x0, y0): (f32, f32), (x1, y1): (f32, f32), from: u32, to: u32| {
            CanvasGradient::linear(
                Point::new(Points(x0), Points(y0)),
                Point::new(Points(x1), Points(y1)),
            )
            .add_color_stop(Percentage(0.0), Color(from))
            .add_color_stop(Percentage(1.0), Color(to))
        };
        let fade = gradient((0.0, 0.0), (20.0, 0.0), 0x000000ff, 0x00000000);
        let gradient = gradient((0.0, 8.0), (0.0, 36.0), 0x30a46c55, 0x30a46c00);
        let mut ops = vec![CanvasOp::BeginPath];
        line(&mut ops);
        ops.extend([
            CanvasOp::Path(PathOp::LineTo(c(90.0), c(36.0))),
            CanvasOp::Path(PathOp::LineTo(c(4.0), c(36.0))),
            CanvasOp::Path(PathOp::Close),
            CanvasOp::FillStyle(Paint::Gradient(Arc::new(gradient))),
            CanvasOp::Fill(None, FillRule::NonZero),
            CanvasOp::Composite(Composite::DestinationOut),
            CanvasOp::FillStyle(Paint::Gradient(Arc::new(fade))),
            CanvasOp::FillRect([c(0.0), c(0.0), c(20.0), c(40.0)]),
            CanvasOp::Composite(Composite::SourceOver),
            CanvasOp::BeginPath,
        ]);
        line(&mut ops);
        ops.extend([
            CanvasOp::StrokeStyle(Paint::Color(Color(0x30a46cff))),
            CanvasOp::LineWidth(c(1.5)),
            CanvasOp::Stroke(None),
            CanvasOp::GlobalAlpha(Num::Slot(1)),
            CanvasOp::FillStyle(Paint::Color(Color(0x30a46cff))),
            CanvasOp::BeginPath,
            CanvasOp::Path(PathOp::Arc {
                x: c(90.0),
                y: c(18.0),
                radius: Num::Slot(0),
                start: c(0.0),
                end: c(TAU as f32),
                ccw: false,
            }),
            CanvasOp::Fill(None, FillRule::NonZero),
        ]);
        Arc::new(Drawing {
            ops,
            ..Drawing::default()
        })
    }

    /// `canvas` painted into a fresh 100 × 40 point bitmap at scale 2.
    fn pixels(canvas: &CanvasState) -> Vec<u8> {
        pixels_in(canvas, true)
    }

    /// `canvas` painted into a fresh 100 × 40 point bitmap at scale 2, the
    /// view's space y down over the bitmap's y up base space (as AppKit's
    /// flipped views over a window's), or (`flipped` false) as a
    /// layer-backed view's, whose base space is y down already: drawn
    /// upside down in the bitmap's rows.
    fn pixels_in(canvas: &CanvasState, flipped: bool) -> Vec<u8> {
        pixels_partitioned(canvas, flipped, false)
    }

    fn pixels_partitioned(canvas: &CanvasState, flipped: bool, partitioned: bool) -> Vec<u8> {
        let (w, h, scale) = (100.0, 40.0, 2.0);
        let (pw, ph) = (200, 80);
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: a context with pixels of its own, read after drawing.
        unsafe {
            let cx = CGBitmapContextCreate(
                std::ptr::null_mut(),
                pw,
                ph,
                8,
                pw * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
            .unwrap();
            if flipped {
                CGContext::translate_ctm(Some(&cx), 0.0, ph as CGFloat);
                CGContext::scale_ctm(Some(&cx), scale, -scale);
            } else {
                CGContext::scale_ctm(Some(&cx), scale, scale);
            }
            // The bitmap's base space: its pixels, y up.
            let base = CGContext::ctm(Some(&cx));
            let size = CGSize::new(w, h);
            if partitioned {
                canvas.paint_layer(
                    &cx,
                    CGRect::new(CGPoint::ZERO, size),
                    CGRect::new(CGPoint::ZERO, size),
                    scale,
                    LayerPart::Prefix,
                    base,
                );
                CGContext::begin_transparency_layer(Some(&cx), None);
                let sub = canvas.layer_bounds(size).unwrap();
                canvas.paint_layer(&cx, sub, sub, scale, LayerPart::Suffix, base);
                CGContext::end_transparency_layer(Some(&cx));
            } else {
                canvas.paint(
                    &cx,
                    CGRect::new(CGPoint::ZERO, size),
                    size,
                    scale,
                    false,
                    base,
                );
            }
            let data = CGBitmapContextGetData(Some(&cx)).cast::<u8>();
            std::slice::from_raw_parts(data, pw * ph * 4).to_vec()
        }
    }

    fn sparkline_canvas(radius: f32) -> CanvasState {
        let drawing = sparkline();
        let mut canvas = CanvasState {
            split: first_animated(&drawing.ops),
            split_path: prefix_path_needed(&drawing.ops, first_animated(&drawing.ops)),
            drawing: Some(drawing),
            redrawn: Cell::new(STABLE),
            ..CanvasState::default()
        };
        canvas.args = vec![
            Some(AnimationValue::Number(radius)),
            Some(AnimationValue::Number(0.4)),
        ];
        canvas
    }

    #[test]
    fn layer_split_rejects_unsafe_suffixes() {
        let mut ops = vec![CanvasOp::BeginPath; 32];
        ops.extend([
            CanvasOp::FillRect([Num::Const(0.0); 4]),
            CanvasOp::GlobalAlpha(Num::Slot(0)),
            CanvasOp::FillRect([Num::Const(4.0); 4]),
        ]);
        assert_eq!(layer_split(&ops, first_animated(&ops)), Some(33));
        let mut long = vec![CanvasOp::BeginPath; MIN_PREFIX];
        long.extend(ops.clone());
        assert!(layer_split(&long, first_animated(&long)).is_none());
        for unsafe_op in [
            CanvasOp::ClearRect([Num::Const(0.0); 4]),
            CanvasOp::Composite(Composite::Copy),
            CanvasOp::ShadowBlur(Points(2.0)),
            CanvasOp::Save,
        ] {
            let mut drawing = ops.clone();
            drawing.push(unsafe_op);
            assert!(layer_split(&drawing, first_animated(&drawing)).is_none());
        }
        ops.insert(0, CanvasOp::Save);
        ops.push(CanvasOp::Restore);
        assert!(layer_split(&ops, first_animated(&ops)).is_none());
    }

    #[test]
    fn split_surfaces_preserve_sparkline_pixels() {
        for flipped in [false, true] {
            for radius in [0.0, 2.5, 7.0, 12.0] {
                let mut canvas = sparkline_canvas(radius);
                let drawing = Arc::make_mut(canvas.drawing.as_mut().unwrap());
                drawing.ops.extend([
                    CanvasOp::GlobalAlpha(Num::Const(1.0)),
                    CanvasOp::BeginPath,
                    CanvasOp::Path(PathOp::Arc {
                        x: Num::Const(90.0),
                        y: Num::Const(18.0),
                        radius: Num::Const(3.0),
                        start: Num::Const(0.0),
                        end: Num::Const(TAU as f32),
                        ccw: false,
                    }),
                    CanvasOp::Fill(None, FillRule::NonZero),
                ]);
                canvas.layer_split = Some(first_animated(&drawing.ops));
                canvas.redrawn.set(0);
                let expected = pixels_in(&canvas, flipped);
                let actual = pixels_partitioned(&canvas, flipped, true);
                let max_delta = expected
                    .iter()
                    .zip(&actual)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                assert!(
                    max_delta <= 1,
                    "radius {radius}, flipped {flipped}: {max_delta}"
                );
            }
        }
    }

    #[test]
    fn a_canvas_painting_often_draws_asynchronously() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Redrawn every 2 s: at once.
        let rare = Cadence::default();
        for n in 0..5 {
            rare.paint(at(n * 2000));
        }
        assert!(!rare.frequent.get());
        // An animation at 120 Hz: on Core Animation's threads from its
        // tenth frame.
        let animated = Cadence::default();
        for n in 0..9 {
            animated.paint(at(n * 8));
        }
        assert!(!animated.frequent.get());
        animated.paint(at(72));
        assert!(animated.frequent.get());
        for n in 10..240 {
            animated.paint(at(n * 8));
        }
        assert!(animated.frequent.get());
        // It stops: the next paint, a second on, draws at once again.
        animated.paint(at(240 * 8 + 3000));
        assert!(!animated.frequent.get());
        // A canvas keeping its static part draws at once however often.
        let mut canvas = sparkline_canvas(5.0);
        canvas.cadence.frequent.set(true);
        canvas.split = MIN_PREFIX;
        assert!(!canvas.draws_asynchronously());
        canvas.redrawn.set(0);
        assert!(canvas.draws_asynchronously());
    }

    #[test]
    fn the_static_part_is_drawn_from_its_layer() {
        // Not before the drawing has been painted unchanged a while.
        let fresh = sparkline_canvas(5.0);
        fresh.redrawn.set(0);
        pixels(&fresh);
        assert!(fresh.prefix.borrow().is_none());
        let canvas = sparkline_canvas(5.0);
        assert!(0 < canvas.split && canvas.split < canvas.drawing.as_ref().unwrap().ops.len());
        assert!(!canvas.split_path, "the ring begins a path of its own");
        let kept = pixels(&canvas);
        assert!(canvas.prefix.borrow().is_some());
        // The whole drawing replayed, nothing kept.
        let mut whole = sparkline_canvas(5.0);
        whole.split = 0;
        let replayed = pixels(&whole);
        assert!(replayed.iter().any(|&b| b != 0));
        assert_eq!(kept, replayed);
        // The ring grows: the layer is kept, the ring drawn anew.
        let mut canvas = canvas;
        canvas.args[0] = Some(AnimationValue::Number(8.0));
        let layer = canvas.prefix.borrow().as_ref().map(|p| p.layer.clone());
        let grown = pixels(&canvas);
        let again = canvas.prefix.borrow().as_ref().map(|p| p.layer.clone());
        assert!(
            matches!((layer, again), (Some(a), Some(b)) if CFRetained::as_ptr(&a) == CFRetained::as_ptr(&b))
        );
        whole.args[0] = Some(AnimationValue::Number(8.0));
        assert_eq!(grown, pixels(&whole));
    }

    /// The bytes (BGRA) of the pixel at `(x, y)` in the view's points of
    /// what [`pixels_in`] painted.
    fn pixel(bytes: &[u8], flipped: bool, x: f64, y: f64) -> [u8; 4] {
        let (px, py) = ((x * 2.0) as usize, (y * 2.0) as usize);
        // Rows run down from the bitmap's top, its base space's y up.
        let row = if flipped { py } else { 79 - py };
        let at = (row * 200 + px) * 4;
        [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
    }

    /// Falling notes with a glow, as a piano player draws them: `notes`
    /// rounded rectangles, each casting a blurred shadow of its own color,
    /// moved down by `t` points.
    fn glowing_notes(notes: usize, t: f32) -> CanvasState {
        let c = Num::Const;
        let colors = [0x4f8cffff_u32, 0xff5c8aff, 0x3ddc97ff, 0xffb84dff];
        let mut ops = vec![
            CanvasOp::FillStyle(Paint::Color(Color(0x101018ff))),
            CanvasOp::FillRect([c(0.0), c(0.0), c(800.0), c(500.0)]),
            CanvasOp::ShadowBlur(Points(16.0)),
        ];
        for i in 0..notes {
            let color = Color(colors[i % colors.len()]);
            let x = 12.0 + (i % 30) as f32 * 26.0;
            let y = ((i * 97) % 420) as f32 + t * (1.0 + (i % 3) as f32 * 0.37);
            let h = 30.0 + ((i * 53) % 4) as f32 * 20.0;
            ops.extend([
                CanvasOp::ShadowColor(color),
                CanvasOp::FillStyle(Paint::Color(color)),
                CanvasOp::BeginPath,
                CanvasOp::Path(PathOp::RoundRect(
                    [c(x), c(y % 480.0), c(20.0), c(h)],
                    [c(5.0); 4],
                )),
                CanvasOp::Fill(None, FillRule::NonZero),
            ]);
        }
        CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops,
                ..Drawing::default()
            })),
            ..CanvasState::default()
        }
    }

    /// `canvas` painted into a fresh 800 × 500 point bitmap at scale 2.
    fn paint_large(canvas: &CanvasState) -> Vec<u8> {
        let (w, h, scale) = (800.0, 500.0, 2.0);
        let (pw, ph) = (1600usize, 1000usize);
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: a context with pixels of its own, read after drawing.
        unsafe {
            let cx = CGBitmapContextCreate(
                std::ptr::null_mut(),
                pw,
                ph,
                8,
                pw * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
            .unwrap();
            CGContext::translate_ctm(Some(&cx), 0.0, ph as CGFloat);
            CGContext::scale_ctm(Some(&cx), scale, -scale);
            let base = CGContext::ctm(Some(&cx));
            let r = CGRect::new(CGPoint::ZERO, CGSize::new(w, h));
            canvas.paint_in(&cx, r, r, scale, false, base);
            let data = CGBitmapContextGetData(Some(&cx)) as *const u8;
            std::slice::from_raw_parts(data, pw * ph * 4).to_vec()
        }
    }

    #[test]
    fn cached_glows_match_blurred_ones() {
        for t in [0.0, 0.3, 7.6] {
            let canvas = glowing_notes(60, t);
            nsh_platform_apple::canvas_shadow::set_enabled(false);
            let blurred = paint_large(&canvas);
            nsh_platform_apple::canvas_shadow::set_enabled(true);
            // Twice: from an empty cache, then from cached images.
            for _ in 0..2 {
                let cached = paint_large(&canvas);
                let worst = blurred
                    .iter()
                    .zip(&cached)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                let off = blurred
                    .iter()
                    .zip(&cached)
                    .filter(|(a, b)| a.abs_diff(**b) > 2)
                    .count();
                assert!(
                    worst <= 8 && off * 1000 < blurred.len(),
                    "t {t}: worst {worst}, {off} off"
                );
            }
        }
    }

    /// `cargo test -p nsh-platform-macos --lib glow_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn glow_bench() {
        for (label, cache, blur) in [
            ("no glow", false, 0.0),
            ("glow, CG blur", false, 16.0),
            ("glow, cached", true, 16.0),
        ] {
            // NSH_GLOW_BENCH=<label> runs one (for a profiler).
            if std::env::var("NSH_GLOW_BENCH").is_ok_and(|only| only != label) {
                continue;
            }
            nsh_platform_apple::canvas_shadow::set_enabled(cache);
            let frames = 120;
            let mut times = Vec::new();
            for f in 0..frames {
                let mut canvas = glowing_notes(60, f as f32 * 0.7);
                let drawing = Arc::make_mut(canvas.drawing.as_mut().unwrap());
                drawing.ops[2] = CanvasOp::ShadowBlur(Points(blur));
                let start = Instant::now();
                std::hint::black_box(paint_large(&canvas));
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{label}: p50 {:.2} ms, p90 {:.2} ms, mean {:.2} ms",
                times[frames / 2],
                times[frames * 9 / 10],
                times.iter().sum::<f64>() / frames as f64
            );
        }
    }

    #[test]
    fn a_clip_ends_with_the_save_it_is_in() {
        let c = Num::Const;
        let clip = |w: f32| {
            let path: nsh_core::canvas::Path =
                Arc::from([PathOp::Rect([c(0.0), c(0.0), c(w), c(40.0)])]);
            CanvasOp::Clip(Some(path), FillRule::NonZero)
        };
        let fill = |color: u32, y: f32| {
            [
                CanvasOp::FillStyle(Paint::Color(Color(color))),
                CanvasOp::FillRect([c(0.0), c(y), c(100.0), c(20.0)]),
            ]
        };
        let mut ops = vec![
            CanvasOp::Save,
            clip(60.0),
            // A clip two saves in, the outer one clipping nothing.
            CanvasOp::Save,
            CanvasOp::Save,
            clip(30.0),
            CanvasOp::Restore,
            CanvasOp::Restore,
        ];
        ops.extend(fill(0x0000ffff, 0.0));
        ops.push(CanvasOp::Restore);
        ops.extend(fill(0xff0000ff, 20.0));
        let canvas = CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops,
                ..Drawing::default()
            })),
            ..CanvasState::default()
        };
        let bytes = pixels(&canvas);
        // BGRA: blue to the first clip's edge, not only the second's.
        assert_eq!(pixel(&bytes, true, 45.0, 10.0), [255, 0, 0, 255]);
        assert_eq!(pixel(&bytes, true, 75.0, 10.0)[3], 0);
        // Red past both clips, after their `restore`s.
        assert_eq!(pixel(&bytes, true, 90.0, 30.0), [0, 0, 255, 255]);
    }

    #[test]
    fn a_shadow_falls_by_its_offset_in_the_views_points_in_any_context() {
        // A black square at (10, 10), 10 points wide, casting a hard red
        // shadow 20 points right and 15 down: the shadow's middle is at
        // (35, 30).
        let c = Num::Const;
        let canvas = CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops: vec![
                    CanvasOp::ShadowColor(Color(0xff0000ff)),
                    CanvasOp::ShadowBlur(Points(0.0)),
                    CanvasOp::ShadowOffset(Point::new(Points(20.0), Points(15.0))),
                    CanvasOp::FillStyle(Paint::Color(Color(0x000000ff))),
                    CanvasOp::FillRect([c(10.0), c(10.0), c(10.0), c(10.0)]),
                ],
                ..Drawing::default()
            })),
            ..CanvasState::default()
        };
        for flipped in [true, false] {
            let bytes = pixels_in(&canvas, flipped);
            assert_eq!(
                pixel(&bytes, flipped, 15.0, 15.0),
                [0, 0, 0, 255],
                "the square"
            );
            assert_eq!(
                pixel(&bytes, flipped, 35.0, 30.0),
                [0, 0, 255, 255],
                "its shadow"
            );
            // Not cast the other way, nor half as far (base space pixels).
            assert_eq!(pixel(&bytes, flipped, 35.0, 0.5)[3], 0);
            assert_eq!(pixel(&bytes, flipped, 25.0, 22.5)[3], 0);
        }
    }

    /// An opaque `w` × `h` pixel image.
    fn opaque_image(w: usize, h: usize) -> CFRetained<CGImage> {
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: a context with pixels of its own.
        let cx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
        .unwrap();
        CGContext::set_rgb_fill_color(Some(&cx), 1.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(
            Some(&cx),
            CGRect::new(CGPoint::ZERO, CGSize::new(w as CGFloat, h as CGFloat)),
        );
        CGBitmapContextCreateImage(Some(&cx)).unwrap()
    }

    #[test]
    fn an_image_draws_its_pixels_over_its_file_density() {
        // 60 × 30 pixels at (0, 0) without a destination size: 60 × 30
        // points as `dot.png`, 20 × 10 as `dot@3x.png`; a 30 × 15 pixel
        // part of it 30 × 15 and 10 × 5. Painted at scale 2.
        let nan = Num::Const(f32::NAN);
        let c = Num::Const;
        for (uri, (w, h), source, (pw, ph)) in [
            ("asset:/dot.png", (60.0, 30.0), None, (0.0, 0.0)),
            ("asset:/dot@3x.png", (20.0, 10.0), None, (0.0, 0.0)),
            ("asset:/dot.png", (30.0, 15.0), Some(()), (30.0, 15.0)),
            ("asset:/dot@3x.png", (10.0, 5.0), Some(()), (30.0, 15.0)),
        ] {
            let source = source.map(|()| Bounds {
                origin: Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: Size {
                    width: ScaledPixels(pw),
                    height: ScaledPixels(ph),
                },
            });
            let canvas = CanvasState {
                drawing: Some(Arc::new(Drawing {
                    ops: vec![CanvasOp::DrawImage {
                        image: CanvasImage { uri: uri.into() },
                        source,
                        dest: [c(0.0), c(0.0), nan, nan],
                    }],
                    ..Drawing::default()
                })),
                images: [(
                    Arc::from(uri),
                    Some(CanvasBitmap {
                        image: opaque_image(60, 30),
                        scale: 1.0,
                    }),
                )]
                .into_iter()
                .collect(),
                ..CanvasState::default()
            };
            let bytes = pixels(&canvas);
            let what = format!("{uri}, part {source:?}");
            assert_eq!(pixel(&bytes, true, w - 0.5, h - 0.5)[3], 255, "{what}");
            assert_eq!(pixel(&bytes, true, w + 0.5, 0.5)[3], 0, "{what}");
            assert_eq!(pixel(&bytes, true, 0.5, h + 0.5)[3], 0, "{what}");
        }
    }

    #[test]
    fn a_part_of_an_image_is_made_once_for_every_frame() {
        // Two sprites of one sheet, the first drawn twice: two parts,
        // the same ones on the next paint.
        let c = Num::Const;
        let part = |x: f32| {
            Some(Bounds {
                origin: Point::new(ScaledPixels(x), ScaledPixels(0.0)),
                size: Size {
                    width: ScaledPixels(10.0),
                    height: ScaledPixels(10.0),
                },
            })
        };
        let draw = |x: f32, at: f32| CanvasOp::DrawImage {
            image: CanvasImage {
                uri: "asset:/sheet.png".into(),
            },
            source: part(x),
            dest: [c(at), c(0.0), c(10.0), c(10.0)],
        };
        let canvas = CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops: vec![draw(0.0, 0.0), draw(10.0, 10.0), draw(0.0, 20.0)],
                ..Drawing::default()
            })),
            images: [(
                Arc::from("asset:/sheet.png"),
                Some(CanvasBitmap {
                    image: opaque_image(20, 10),
                    scale: 1.0,
                }),
            )]
            .into_iter()
            .collect(),
            ..CanvasState::default()
        };
        let first = pixels(&canvas);
        assert_eq!(canvas.parts.borrow().len(), 2);
        let made: Vec<usize> = canvas
            .parts
            .borrow()
            .parts
            .values()
            .map(|(_, p)| std::ptr::from_ref::<CGImage>(p) as usize)
            .collect();
        assert_eq!(pixels(&canvas), first);
        let again: Vec<usize> = canvas
            .parts
            .borrow()
            .parts
            .values()
            .map(|(_, p)| std::ptr::from_ref::<CGImage>(p) as usize)
            .collect();
        assert_eq!(made, again);
        assert_eq!(pixel(&first, true, 25.5, 5.5)[3], 255);
    }

    #[test]
    fn partial_redraw_waits_for_a_whole_paint() {
        let c = Num::Const;
        // Static top and bottom bands (y = 0..10 and y = 30..40) with an
        // animated middle band reading slot 0 (y = 16..24).
        let drawing = Arc::new(Drawing {
            ops: vec![
                CanvasOp::FillStyle(Paint::Color(Color(0xff0000ff))),
                CanvasOp::FillRect([c(0.0), c(0.0), c(100.0), c(10.0)]),
                CanvasOp::FillRect([c(0.0), c(30.0), c(100.0), c(10.0)]),
                CanvasOp::FillStyle(Paint::Color(Color(0x00ff00ff))),
                CanvasOp::FillRect([Num::Slot(0), c(16.0), c(12.0), c(8.0)]),
            ],
            ..Drawing::default()
        });
        let mut canvas = CanvasState {
            drawing: Some(drawing),
            ..CanvasState::default()
        };
        let size = CGSize::new(100.0, 40.0);
        let target = Some(Painted {
            frame: CGRect::new(CGPoint::ZERO, size),
            scale: 2.0,
            prefix_only: false,
        });

        // Before the content layer has painted the drawing unclipped, slot
        // updates must request `Damage::All` rather than clipping to the
        // animated strip.
        assert_eq!(
            canvas.set_args(&[(0, AnimationValue::Number(10.0))], target),
            Damage::All
        );
        // Even if the slot holds steady on the next tick while still
        // unpainted, `Damage::All` is returned until the whole paint lands.
        assert_eq!(
            canvas.set_args(&[(0, AnimationValue::Number(10.0))], target),
            Damage::All
        );

        // A clipped `paint` (only the animated middle strip) must not satisfy
        // the whole-paint requirement.
        let space = CGColorSpace::new_device_rgb().unwrap();
        let cx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                200,
                80,
                8,
                800,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
        .unwrap();
        let base = CGContext::ctm(Some(&cx));
        canvas.paint(
            &cx,
            CGRect::new(CGPoint::new(0.0, 14.0), CGSize::new(100.0, 12.0)),
            size,
            2.0,
            false,
            base,
        );
        assert_eq!(
            canvas.set_args(&[(0, AnimationValue::Number(14.0))], target),
            Damage::All
        );

        // Once painted across the full bounds (including half-pixel rounding
        // of fractional heights), partial redraws take over.
        pixels(&canvas);
        let damage = canvas.set_args(&[(0, AnimationValue::Number(18.0))], target);
        let Damage::Rect(rect) = damage else {
            panic!("expected partial damage after whole paint, got {damage:?}");
        };
        assert!(
            rect.origin.y.0 > 10.0 && rect.origin.y.0 + rect.size.height.0 < 30.0,
            "partial damage stays within the animated band: {rect:?}"
        );
        assert_eq!(
            canvas.set_args(&[(0, AnimationValue::Number(18.0))], target),
            Damage::None
        );

        // A new size, scale or invalidated backing store demands a whole
        // paint again before partial redraws resume.
        let resized = Some(Painted {
            frame: CGRect::new(CGPoint::ZERO, CGSize::new(120.0, 48.0)),
            scale: 2.0,
            prefix_only: false,
        });
        assert_eq!(
            canvas.set_args(&[(0, AnimationValue::Number(22.0))], resized),
            Damage::All
        );
        canvas.clear_painted();
        assert_eq!(
            canvas.set_args(&[(0, AnimationValue::Number(24.0))], target),
            Damage::All
        );
    }

    #[test]
    fn content_bounds_crops_sparse_drawings_and_omits_empty_ones() {
        let c = Num::Const;
        let full = CGSize::new(1000.0, 500.0);

        let empty = CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops: vec![
                    CanvasOp::FillStyle(Paint::Color(Color::TRANSPARENT)),
                    CanvasOp::FillRect([c(0.0), c(0.0), c(1000.0), c(500.0)]),
                ],
                ..Drawing::default()
            })),
            ..CanvasState::default()
        };
        assert_eq!(empty.content_bounds(full), None);

        let mut sparse = CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops: vec![
                    CanvasOp::FillStyle(Paint::Color(Color(0xff0000ff))),
                    CanvasOp::FillRect([Num::Slot(0), c(40.0), c(10.0), c(20.0)]),
                ],
                ..Drawing::default()
            })),
            args: vec![Some(AnimationValue::Number(70.0))],
            ..CanvasState::default()
        };
        let sub = CGRect::new(CGPoint::new(64.0, 32.0), CGSize::new(32.0, 32.0));
        assert_eq!(sparse.content_bounds(full), Some(sub));

        // Unclipped paint of an offset tile satisfies `Painted` for that tile,
        // and moving into another tile requires a whole paint again.
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: Core Graphics allocates and owns the 64 × 64 pixel buffer.
        let cx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                64,
                64,
                8,
                256,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
        .unwrap();
        CGContext::translate_ctm(Some(&cx), 0.0, 64.0);
        CGContext::scale_ctm(Some(&cx), 2.0, -2.0);
        let base = CGContext::ctm(Some(&cx));
        CGContext::translate_ctm(Some(&cx), -sub.origin.x, -sub.origin.y);
        let dirty = CGContext::clip_bounding_box(Some(&cx));
        sparse.paint_in(&cx, dirty, sub, 2.0, false, base);

        let painted_sub = Some(Painted {
            frame: sub,
            scale: 2.0,
            prefix_only: false,
        });
        assert!(matches!(
            sparse.set_args(&[(0, AnimationValue::Number(72.0))], painted_sub),
            Damage::Rect(_)
        ));
        let shifted_sub = Some(Painted {
            frame: CGRect::new(CGPoint::new(96.0, 32.0), CGSize::new(32.0, 32.0)),
            scale: 2.0,
            prefix_only: false,
        });
        assert_eq!(
            sparse.set_args(&[(0, AnimationValue::Number(100.0))], shifted_sub),
            Damage::All
        );

        // Shadows cast from a cropped offset tile land at the exact same view
        // pixels as a full-view paint in both flipped and unflipped contexts.
        let shadowed = CanvasState {
            drawing: Some(Arc::new(Drawing {
                ops: vec![
                    CanvasOp::ShadowColor(Color(0xff0000ff)),
                    CanvasOp::ShadowBlur(Points(0.0)),
                    CanvasOp::ShadowOffset(Point::new(Points(12.0), Points(10.0))),
                    CanvasOp::FillStyle(Paint::Color(Color(0x000000ff))),
                    CanvasOp::FillRect([c(40.0), c(10.0), c(10.0), c(10.0)]),
                ],
                ..Drawing::default()
            })),
            ..CanvasState::default()
        };
        let sub_shadow = shadowed.content_bounds(CGSize::new(100.0, 40.0)).unwrap();
        assert_eq!(
            sub_shadow,
            CGRect::new(CGPoint::new(32.0, 0.0), CGSize::new(32.0, 32.0))
        );
        for flipped in [true, false] {
            let full_bytes = pixels_in(&shadowed, flipped);
            // SAFETY: Core Graphics allocates and owns the 200 × 80 pixel buffer.
            let cx = unsafe {
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    200,
                    80,
                    8,
                    800,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
                )
            }
            .unwrap();
            // Place the 32 × 32 sublayer at (32, 0) inside the 100 × 40 view.
            if flipped {
                CGContext::translate_ctm(Some(&cx), 32.0 * 2.0, 80.0 - 0.0);
                CGContext::scale_ctm(Some(&cx), 2.0, -2.0);
            } else {
                CGContext::translate_ctm(Some(&cx), 32.0 * 2.0, 0.0);
                CGContext::scale_ctm(Some(&cx), 2.0, 2.0);
            }
            let base = CGContext::ctm(Some(&cx));
            CGContext::translate_ctm(Some(&cx), -sub_shadow.origin.x, -sub_shadow.origin.y);
            let dirty = CGRect::new(sub_shadow.origin, sub_shadow.size);
            shadowed.paint_in(&cx, dirty, sub_shadow, 2.0, false, base);
            // SAFETY: Core Graphics allocates and owns the 200 × 80 pixel buffer while read.
            let sub_bytes: &[u8] = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    200 * 80 * 4,
                )
            };
            assert_eq!(
                sub_bytes,
                full_bytes.as_slice(),
                "cropped tile matches full paint (flipped={flipped})"
            );
        }
    }

    /// A quote table: `rows` × 8 prices in tabular figures.
    fn table(rows: usize, tick: usize, color: u32) -> Arc<Drawing> {
        let c = Num::Const;
        let mut ops = vec![
            CanvasOp::Font(CanvasFont::parse("12px system-ui").unwrap()),
            CanvasOp::FontVariantNumeric(FontVariant(FontVariant::TABULAR_NUMS)),
            CanvasOp::TextAlign(CanvasTextAlign::Right),
            CanvasOp::FillStyle(Paint::Color(Color(color))),
        ];
        for row in 0..rows {
            for col in 0..8 {
                ops.push(CanvasOp::FillText {
                    text: format!("{}.{:02}", 100 + row * 8 + col + tick, (row + col) % 100).into(),
                    x: c(90.0 + col as f32 * 90.0),
                    y: c(16.0 + row as f32 * 20.0),
                    max_width: None,
                });
            }
        }
        Arc::new(Drawing {
            ops,
            ..Drawing::default()
        })
    }

    #[test]
    fn a_text_drawn_in_another_color_reuses_its_line() {
        let drawing = |color: u32| {
            Arc::new(Drawing {
                ops: vec![
                    CanvasOp::Font(CanvasFont::parse("bold 36px system-ui").unwrap()),
                    CanvasOp::FillStyle(Paint::Color(Color(color))),
                    CanvasOp::FillText {
                        text: "88".into(),
                        x: Num::Const(4.0),
                        y: Num::Const(36.0),
                        max_width: None,
                    },
                ],
                ..Drawing::default()
            })
        };
        // BGRA rows, premultiplied.
        let has = |bytes: &[u8], bgra: [u8; 4]| bytes.chunks(4).any(|p| p == bgra);
        let mut canvas = CanvasState {
            drawing: Some(drawing(0xff0000ff)),
            ..CanvasState::default()
        };
        let red = pixels(&canvas);
        assert!(has(&red, [0, 0, 255, 255]));
        canvas.text.get_mut().trim();
        canvas.drawing = Some(drawing(0x0000ffff));
        let blue = pixels(&canvas);
        assert!(has(&blue, [255, 0, 0, 255]));
        assert!(!has(&blue, [0, 0, 255, 255]), "no red left");
        assert_eq!(canvas.text.borrow().len(), 1);
        // The same glyphs: only the color differs.
        let coverage = |bytes: &[u8]| bytes.chunks(4).map(|p| p[3]).collect::<Vec<_>>();
        assert_eq!(coverage(&red), coverage(&blue));
    }

    /// Paints of a 40 × 8 quote table into a 760 × 820 point bitmap at
    /// scale 2: the same texts (a window being resized), and a new drawing
    /// with every text changed before each paint (no line reused).
    /// A tree view panned as a whole, as pobt's passive tree: `translate`
    /// by slots 0 and 1, `scale` by slot 2, then `nodes` circles and as
    /// many edges spread over a 6000 point square.
    fn panned_tree(nodes: usize) -> Arc<Drawing> {
        let c = Num::Const;
        let at = |i: usize| {
            let x = (i * 7919 % 6000) as f32;
            let y = (i * 104_729 % 6000) as f32;
            (x, y)
        };
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
            CanvasOp::StrokeStyle(Paint::Color(Color(0x80808080))),
            CanvasOp::LineWidth(c(2.0)),
        ];
        for i in 0..nodes {
            let (x0, y0) = at(i);
            let (x1, y1) = at(i + 1);
            ops.extend([
                CanvasOp::BeginPath,
                CanvasOp::Path(PathOp::MoveTo(c(x0), c(y0))),
                CanvasOp::Path(PathOp::LineTo(c(x1), c(y1))),
                CanvasOp::Stroke(None),
            ]);
        }
        ops.push(CanvasOp::FillStyle(Paint::Color(Color(0xc8a050ff))));
        for i in 0..nodes {
            let (x, y) = at(i);
            ops.extend([
                CanvasOp::BeginPath,
                CanvasOp::Path(PathOp::Arc {
                    x: c(x),
                    y: c(y),
                    radius: c(12.0),
                    start: c(0.0),
                    end: c(TAU as f32),
                    ccw: false,
                }),
                CanvasOp::Fill(None, FillRule::NonZero),
            ]);
        }
        ops.push(CanvasOp::Restore);
        Arc::new(Drawing {
            ops,
            ..Drawing::default()
        })
    }

    #[test]
    fn a_leading_slot_translate_pans_the_whole_drawing() {
        let ops = &panned_tree(4).ops;
        assert_eq!(pan_zoom(ops, first_animated(ops)).map(|p| p.index), Some(1));
        let c = Num::Const;
        let dot = CanvasOp::FillRect([c(0.0), c(0.0), c(4.0), c(4.0)]);
        let pan = CanvasOp::Translate(Num::Slot(0), Num::Slot(1));
        // Something painted before the pan stays put.
        let ops = [dot.clone(), pan.clone(), dot.clone()];
        assert_eq!(pan_zoom(&ops, first_animated(&ops)).map(|p| p.index), None);
        // So does what is painted after the pan's `restore`.
        let ops = [
            CanvasOp::Save,
            pan.clone(),
            dot.clone(),
            CanvasOp::Restore,
            dot.clone(),
        ];
        assert_eq!(pan_zoom(&ops, first_animated(&ops)).map(|p| p.index), None);
        // A constant translate is no pan; a slot read again is not one pan.
        let ops = [CanvasOp::Translate(c(1.0), c(2.0)), dot.clone()];
        assert_eq!(pan_zoom(&ops, 0).map(|p| p.index), None);
        let ops = [
            pan.clone(),
            CanvasOp::FillRect([Num::Slot(0), c(0.0), c(4.0), c(4.0)]),
        ];
        assert_eq!(pan_zoom(&ops, first_animated(&ops)).map(|p| p.index), None);
        // Large canvases draw a smaller margin, the largest none.
        assert_eq!(pan_margin(CGSize::new(1200.0, 800.0)), PAN_MARGIN);
        assert_eq!(pan_margin(CGSize::new(1728.0, 1000.0)), 160.0);
        assert_eq!(pan_margin(CGSize::new(2000.0, 1000.0)), 0.0);
    }

    #[test]
    fn a_pan_moves_the_layer_until_it_nears_its_margin() {
        let mut canvas = CanvasState {
            drawing: Some(panned_tree(64)),
            ..CanvasState::default()
        };
        canvas.pan = Some((Num::Slot(0), Num::Slot(1)));
        let (w, h) = (300.0, 200.0);
        canvas.content_bounds(CGSize::new(w, h));
        let m = PAN_MARGIN;
        let frame = CGRect::new(CGPoint::new(-m, -m), CGSize::new(w + 2.0 * m, h + 2.0 * m));
        let painted = Painted {
            frame,
            scale: 2.0,
            prefix_only: false,
        };
        let target = Some(painted);
        let args = |x: f32, y: f32, zoom: f32| {
            [
                (0, AnimationValue::Number(x)),
                (1, AnimationValue::Number(y)),
                (2, AnimationValue::Number(zoom)),
            ]
        };
        assert_eq!(canvas.set_args(&args(0.0, 0.0, 1.0), target), Damage::All);
        assert_eq!(
            canvas.content_bounds(CGSize::new(w, h)),
            Some(frame),
            "drawn around the view"
        );
        canvas.painted.set(target);
        // Within half the margin only the layer moves.
        assert_eq!(
            canvas.set_args(&args(40.0, -60.0, 1.0), target),
            Damage::None
        );
        assert_eq!(canvas.pan_shift(), Some((40.0, -60.0)));
        assert_eq!(
            canvas.content_bounds(CGSize::new(w, h)).map(|r| r.origin),
            Some(CGPoint::new(40.0 - m, -60.0 - m))
        );
        // A moved layer still holds the whole picture.
        let moved = Some(Painted {
            frame: CGRect::new(CGPoint::new(40.0 - m, -60.0 - m), frame.size),
            ..painted
        });
        assert_eq!(
            canvas.set_args(&args(41.0, -60.0, 1.0), moved),
            Damage::None
        );
        // A zoom draws what the view shows; the margin waits for a pan.
        let Damage::Rect(rect) = canvas.set_args(&args(41.0, -60.0, 1.5), moved) else {
            panic!("a zoom redraws the view");
        };
        assert_eq!(
            (rect.size.width.0, rect.size.height.0),
            (w as f32, h as f32)
        );
        assert_eq!(canvas.set_args(&args(42.0, -60.0, 1.5), moved), Damage::All);
        assert_eq!(canvas.pan_shift(), Some((0.0, 0.0)), "placed back");
        canvas.painted.set(target);
        // Past half the margin it is drawn again around the pan.
        assert_eq!(
            canvas.set_args(&args(42.0 + m as f32, -60.0, 1.5), target),
            Damage::All
        );
        assert_eq!(canvas.pan_shift(), Some((0.0, 0.0)));
    }

    #[test]
    fn a_drag_keeps_a_panned_canvas_drawing_asynchronously() {
        let mut canvas = CanvasState {
            drawing: Some(panned_tree(64)),
            ..CanvasState::default()
        };
        canvas.pan = Some((Num::Slot(0), Num::Slot(1)));
        let (w, h) = (300.0, 200.0);
        canvas.content_bounds(CGSize::new(w, h));
        let m = PAN_MARGIN;
        let target = Some(Painted {
            frame: CGRect::new(CGPoint::new(-m, -m), CGSize::new(w + 2.0 * m, h + 2.0 * m)),
            scale: 2.0,
            prefix_only: false,
        });
        let pan = |x: f32| {
            [
                (0, AnimationValue::Number(x)),
                (1, AnimationValue::Number(0.0)),
            ]
        };
        canvas.set_args(&pan(0.0), target);
        canvas.painted.set(target);
        assert!(!canvas.draws_asynchronously());
        // Frames that only move the layer, as a drag's: it is drawn again
        // around the pan on Core Animation's threads.
        for f in 1..=FREQUENT {
            assert_eq!(canvas.set_args(&pan(f as f32), target), Damage::None);
        }
        assert!(canvas.draws_asynchronously());
    }

    /// What a pan of a whole drawing costs a frame, replayed in full each
    /// frame (`before`), and as panned canvases draw (`after`): moved, and
    /// drawn again around the pan only past half the margin.
    /// `cargo test --release -p nsh-platform-macos --lib bench_panned_canvas -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_panned_canvas() {
        let (w, h, scale) = (1200.0, 800.0, 2.0);
        let m = PAN_MARGIN;
        let (pw, ph) = (
            ((w + 2.0 * m) * scale) as usize,
            ((h + 2.0 * m) * scale) as usize,
        );
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: a context with pixels of its own.
        let cx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                pw,
                ph,
                8,
                pw * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
        .unwrap();
        // The view's origin `m` points in from the top left, y down.
        CGContext::translate_ctm(Some(&cx), 0.0, ph as CGFloat);
        CGContext::scale_ctm(Some(&cx), scale, -scale);
        CGContext::translate_ctm(Some(&cx), m, m);
        let base = CGContext::ctm(Some(&cx));
        let size = CGSize::new(w, h);
        let view = CGRect::new(CGPoint::ZERO, size);
        let wide = CGRect::new(CGPoint::new(-m, -m), CGSize::new(w + 2.0 * m, h + 2.0 * m));
        let frames = 120u32;
        for zoom in [0.25f32, 0.5, 1.0] {
            for after in [false, true] {
                let mut canvas = CanvasState {
                    drawing: Some(panned_tree(6000)),
                    ..CanvasState::default()
                };
                let frame = if after {
                    canvas.pan = Some((Num::Slot(0), Num::Slot(1)));
                    canvas.content_bounds(size);
                    wide
                } else {
                    view
                };
                let target = Some(Painted {
                    frame,
                    scale,
                    prefix_only: false,
                });
                // About 4 points a frame: 480 points over 120 frames.
                let pan = |f: u32| {
                    let x = f as f32 * 4.0;
                    [
                        (0, AnimationValue::Number(-x)),
                        (1, AnimationValue::Number(-x * 0.5)),
                        (2, AnimationValue::Number(zoom)),
                    ]
                };
                canvas.set_args(&pan(0), target);
                canvas.paint_in(&cx, frame, frame, scale, false, base);
                let (mut drawn, mut total, mut worst) = (0, Duration::ZERO, Duration::ZERO);
                for f in 1..=frames {
                    let dirty = match canvas.set_args(&pan(f), target) {
                        Damage::None => continue,
                        Damage::All => frame,
                        Damage::Rect(r) => CGRect::new(
                            CGPoint::new(r.origin.x.0.into(), r.origin.y.0.into()),
                            CGSize::new(r.size.width.0.into(), r.size.height.0.into()),
                        ),
                    };
                    drawn += 1;
                    let t = Instant::now();
                    canvas.paint_in(&cx, dirty, frame, scale, false, base);
                    let spent = t.elapsed();
                    total += spent;
                    worst = worst.max(spent);
                }
                println!(
                    "6000 nodes + 6000 edges, zoom {zoom}, {}: {drawn}/{frames} frames replay, {:?}/frame on average, worst {worst:?}",
                    if after { "after" } else { "before" },
                    total / frames,
                );
            }
        }
    }

    /// `cargo test --release -p nsh-platform-macos --lib bench_canvas_text -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_canvas_text() {
        let (w, h, scale) = (760.0, 820.0, 2.0);
        let (pw, ph) = (1520, 1640);
        let space = CGColorSpace::new_device_rgb().unwrap();
        // SAFETY: a context with pixels of its own.
        let cx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                pw,
                ph,
                8,
                pw * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
        .unwrap();
        CGContext::translate_ctm(Some(&cx), 0.0, ph as CGFloat);
        CGContext::scale_ctm(Some(&cx), scale, -scale);
        let base = CGContext::ctm(Some(&cx));
        let size = CGSize::new(w, h);
        let rect = CGRect::new(CGPoint::ZERO, size);
        let rounds = 200;
        let mut canvas = CanvasState {
            drawing: Some(table(40, 0, 0x202020ff)),
            ..CanvasState::default()
        };
        canvas.paint(&cx, rect, size, scale, false, base);
        let t = Instant::now();
        for _ in 0..rounds {
            canvas.paint(&cx, rect, size, scale, false, base);
        }
        let same = t.elapsed() / rounds;
        let drawings: Vec<_> = (1..=rounds as usize)
            .map(|tick| table(40, tick * 1000, 0x202020ff))
            .collect();
        let t = Instant::now();
        for d in drawings {
            canvas.text.get_mut().trim();
            canvas.drawing = Some(d);
            canvas.paint(&cx, rect, size, scale, false, base);
        }
        let changed = t.elapsed() / rounds;
        println!(
            "canvas text, 320 texts: same texts {same:?}/paint, all changed {changed:?}/paint"
        );
    }

    /// `fillRect` and `strokeRect` ops in the states that change how they
    /// paint (transforms with rotation and skew, a negative size, dashes,
    /// gradients, shadows with and without blur, alpha and blend modes), or
    /// (`as_paths`) the same rectangles filled and stroked as paths.
    fn rects_in_states(as_paths: bool) -> Arc<Drawing> {
        let c = Num::Const;
        let rect = |x: f32, y: f32, w: f32, h: f32, stroke: bool| {
            let r = [c(x), c(y), c(w), c(h)];
            match (as_paths, stroke) {
                (false, false) => CanvasOp::FillRect(r),
                (false, true) => CanvasOp::StrokeRect(r),
                (true, false) => {
                    CanvasOp::Fill(Some(Arc::new([PathOp::Rect(r)])), FillRule::NonZero)
                }
                (true, true) => CanvasOp::Stroke(Some(Arc::new([PathOp::Rect(r)]))),
            }
        };
        let gradient = CanvasGradient::linear(
            Point::new(Points(0.0), Points(0.0)),
            Point::new(Points(20.0), Points(10.0)),
        )
        .add_color_stop(Percentage(0.0), Color(0xe5484dff))
        .add_color_stop(Percentage(1.0), Color(0x0090ff80));
        let mut ops = Vec::new();
        for stroke in [false, true] {
            ops.extend([
                CanvasOp::Save,
                CanvasOp::FillStyle(Paint::Color(Color(0x30a46cff))),
                CanvasOp::StrokeStyle(Paint::Color(Color(0x6e56cfff))),
                CanvasOp::LineWidth(c(3.0)),
                rect(4.0, 4.0, 12.0, 8.0, stroke),
                // Rotated and skewed.
                CanvasOp::Translate(c(30.0), c(6.0)),
                CanvasOp::Rotate(c(0.4)),
                CanvasOp::Transform([c(1.0), c(0.2), c(0.5), c(1.0), c(0.0), c(0.0)]),
                rect(0.0, 0.0, 14.0, 9.0, stroke),
                // A negative size spans the other way.
                rect(10.0, 12.0, -8.0, -6.0, stroke),
                CanvasOp::LineDash(Arc::new([Points(3.0), Points(2.0)])),
                CanvasOp::LineDashOffset(c(1.0)),
                rect(2.0, 14.0, 12.0, 6.0, stroke),
                CanvasOp::Restore,
                CanvasOp::Save,
                CanvasOp::Translate(c(54.0), c(4.0)),
                CanvasOp::Scale(c(1.5), c(0.75)),
                CanvasOp::FillStyle(Paint::Gradient(Arc::new(gradient.clone()))),
                CanvasOp::StrokeStyle(Paint::Gradient(Arc::new(gradient.clone()))),
                CanvasOp::LineWidth(c(2.0)),
                rect(0.0, 0.0, 20.0, 10.0, stroke),
                // Shadows: an offset one, then a blurred one (drawn from
                // the cached image of a fill's path).
                CanvasOp::ShadowColor(Color(0x000000aa)),
                CanvasOp::ShadowOffset(Point::new(Points(2.0), Points(3.0))),
                rect(0.0, 14.0, 10.0, 8.0, stroke),
                CanvasOp::FillStyle(Paint::Color(Color(0xffb224ff))),
                CanvasOp::StrokeStyle(Paint::Color(Color(0xffb224ff))),
                CanvasOp::ShadowBlur(Points(4.0)),
                rect(14.0, 14.0, 10.0, 8.0, stroke),
                CanvasOp::Restore,
                CanvasOp::Save,
                CanvasOp::GlobalAlpha(c(0.5)),
                CanvasOp::Composite(Composite::Xor),
                CanvasOp::FillStyle(Paint::Color(Color(0x0090ffff))),
                CanvasOp::StrokeStyle(Paint::Color(Color(0x0090ffff))),
                rect(84.0, 4.0, 12.0, 30.0, stroke),
                CanvasOp::Restore,
            ]);
            // Strokes go on the bitmap's lower half.
            if !stroke {
                ops.push(CanvasOp::Translate(c(0.0), c(20.0)));
            }
        }
        Arc::new(Drawing {
            ops,
            ..Drawing::default()
        })
    }

    #[test]
    fn rects_paint_as_their_paths_without_making_paths() {
        let mut rects = CanvasState::default();
        rects.set_drawing(rects_in_states(false));
        let mut paths = CanvasState::default();
        paths.set_drawing(rects_in_states(true));
        RECT_PATHS.with(|n| n.set(0));
        let a = pixels(&rects);
        // Only the two shadowed fills need their rectangle's path.
        assert_eq!(RECT_PATHS.with(Cell::get), 2);
        let b = pixels(&paths);
        assert!(a.iter().any(|&v| v != 0), "the rectangles show");
        let worst = a
            .iter()
            .zip(&b)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        assert!(worst <= 1, "rectangles differ from their paths by {worst}");
    }

    #[test]
    fn replays_reuse_the_drawings_colors() {
        let c = Num::Const;
        let mut ops = vec![CanvasOp::Font(CanvasFont::parse("10px system-ui").unwrap())];
        for i in 0..500 {
            let color = if i % 2 == 0 { 0xe5484dff } else { 0x30a46cff };
            let (x, y) = ((i % 25) as f32 * 4.0, (i / 25) as f32 * 2.0);
            ops.extend([
                CanvasOp::FillStyle(Paint::Color(Color(color))),
                CanvasOp::StrokeStyle(Paint::Color(Color(color))),
                CanvasOp::FillRect([c(x), c(y), c(3.0), c(1.5)]),
                CanvasOp::StrokeRect([c(x), c(y), c(3.0), c(1.5)]),
            ]);
        }
        ops.extend([
            CanvasOp::ShadowColor(Color(0x00000080)),
            CanvasOp::ShadowOffset(Point::new(Points(1.0), Points(1.0))),
            CanvasOp::FillText {
                text: "42".into(),
                x: c(4.0),
                y: c(30.0),
                max_width: None,
            },
            // An animated color is made when drawn.
            CanvasOp::FillStyle(Paint::Slot(0)),
            CanvasOp::FillRect([c(60.0), c(30.0), c(10.0), c(8.0)]),
        ]);
        let mut canvas = CanvasState::default();
        canvas.set_drawing(Arc::new(Drawing {
            ops,
            ..Drawing::default()
        }));
        canvas.args = vec![Some(AnimationValue::Color(0x0090ffff))];
        assert_eq!(canvas.colors.len(), 4, "two colors, the shadow's and black");
        COLORS_MADE.with(|n| n.set(0));
        RECT_PATHS.with(|n| n.set(0));
        pixels(&canvas);
        let second = pixels(&canvas);
        // BGRA, premultiplied: the slot's color.
        assert_eq!(pixel(&second, true, 65.0, 34.0), [0xff, 0x90, 0x00, 0xff]);
        // Two paints: only the slot's color, once each; before, every
        // fill, stroke, shadow and text made its own (1003 per replay), and
        // each rectangle a path. The shadowed slot fill makes its path, for
        // its shadow, once per paint.
        assert_eq!(COLORS_MADE.with(Cell::get), 2);
        assert_eq!(RECT_PATHS.with(Cell::get), 2);
    }

    /// Replays 5000 colored `fillRect`s and `strokeRect`s under a rotation:
    /// `cargo test -p nsh-platform-macos --release bench_canvas_rects --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_canvas_rects() {
        let c = Num::Const;
        let mut ops = vec![CanvasOp::Rotate(c(0.05))];
        for i in 0..5000 {
            let color = [0xe5484dff, 0x30a46cff, 0x0090ffff][i % 3];
            let (x, y) = ((i % 100) as f32, (i / 100) as f32 * 0.8);
            ops.extend([
                CanvasOp::FillStyle(Paint::Color(Color(color))),
                CanvasOp::StrokeStyle(Paint::Color(Color(color))),
                if i % 2 == 0 {
                    CanvasOp::FillRect([c(x), c(y), c(0.8), c(0.6)])
                } else {
                    CanvasOp::StrokeRect([c(x), c(y), c(0.8), c(0.6)])
                },
            ]);
        }
        let mut canvas = CanvasState::default();
        canvas.set_drawing(Arc::new(Drawing {
            ops,
            ..Drawing::default()
        }));
        pixels(&canvas);
        let rounds = 50;
        let t = Instant::now();
        for _ in 0..rounds {
            pixels(&canvas);
        }
        println!("canvas rects, 5000 rects: {:?}/paint", t.elapsed() / rounds);
    }
}
