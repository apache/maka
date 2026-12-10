//! Blurred canvas shadows drawn from a cache instead of blurred per draw,
//! shared by the macOS and iOS canvases.
//!
//! Core Graphics blurs a shadow on the CPU each time a shape casts one: a
//! glow (`shadowBlur`) on every note of a falling-notes view is a Gaussian
//! blur per shape per frame, on the main thread or on Core Animation's
//! drawing threads. The shapes of such a drawing repeat (the same rounded
//! rectangle at another place, frame after frame), and a shadow only
//! depends on the shape, the blur and the colors: [`fill_shadow`] blurs a
//! shape's shadow once into a small image and draws that image where the
//! shadow falls, which costs a copy of its pixels.
//!
//! A shape is the same when its path, in the context's base space (pixels)
//! and relative to the pixel its bounds start in, matches to 1/64 of a
//! pixel, and the bounds start at the same quarter of a pixel: the image
//! is then drawn at whole pixels, at most an eighth of a pixel from where
//! Core Graphics would blur it. A blur of [`WHOLE_PIXEL_BLUR`] or more
//! keeps one image per shape, at the nearest whole pixel: half a pixel is
//! lost in a Gaussian that wide, and a shape moving by fractions of a pixel
//! (an animation at 3x) would otherwise need four images per axis.
//!
//! When a drawing repeats more shapes than the cache holds, a miss does
//! not push out an image drawn within [`IN_USE`]: that shape blurs as
//! before, so the images kept keep hitting instead of every shape paying
//! for the blur and for an image that is gone before it is drawn again.

use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::NonNull,
    time::{Duration, Instant},
};

use objc2_core_foundation::{CFRetained, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreateImage, CGColor, CGContext, CGImage, CGPath, CGPathElement,
    CGPathElementType,
};

use crate::canvas_image::bitmap_context;

/// Shapes with more path elements blur as before: comparing them would cost
/// about what the blur does.
const MAX_ELEMENTS: usize = 256;
/// Images kept per thread, and their pixels: past either, the least
/// recently drawn go.
const MAX_ENTRIES: usize = 128;
const MAX_PIXELS: usize = 8 << 20;
/// A shadow image larger than this blurs as before (a backdrop-sized
/// shadow is drawn once, not repeated).
const MAX_SIDE: f64 = 1024.0;
/// Blurs (in device pixels) from which the image is placed at whole pixels.
const WHOLE_PIXEL_BLUR: f64 = 24.0;
/// An image drawn this recently is in use and is not evicted for another.
const IN_USE: Duration = Duration::from_millis(250);

#[derive(PartialEq, Eq)]
struct Key {
    /// Element types and coordinates in 1/64 pixels.
    path: Vec<i32>,
    even_odd: bool,
    /// The blur in 1/16 pixels, the quarter pixel the bounds start in and
    /// the colors (RGBA) of the shadow and of the shape.
    blur: i32,
    quarter: (u8, u8),
    shadow: u32,
    shape_alpha: u8,
}

struct Entry {
    key: Key,
    hash: u64,
    image: CFRetained<CGImage>,
    /// Where the image starts from the pixel the bounds start in.
    margin: f64,
    pixels: usize,
    used: u64,
    used_at: Instant,
}

#[derive(Default)]
struct Cache {
    entries: Vec<Entry>,
    pixels: usize,
    clock: u64,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
    static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Turns the cache on or off on this thread (off: every shadow blurs as
/// Core Graphics does), for comparisons; clears it either way.
pub fn set_enabled(enabled: bool) {
    ENABLED.set(enabled);
    CACHE.with_borrow_mut(|c| *c = Cache::default());
}

/// The shadow a fill of `path` (in the context's current user space)
/// casts, drawn into `cx` with the context's alpha, blend mode and clip:
/// `to_shadow` takes the user space to the space Core Graphics takes the
/// shadow's `blur` and `offset` in (the context's base space, or the
/// view's points in UIKit's drawing contexts), `shadow` is its color (RGBA)
/// and `shape_alpha` the alpha of the color the shape fills with. The
/// image is made in the context's device pixels (its CTM). False when it
/// drew nothing and the caller blurs the shadow itself (a long path, a
/// huge shadow).
#[allow(clippy::too_many_arguments)]
pub fn fill_shadow(
    cx: &CGContext,
    path: &CGPath,
    to_shadow: CGAffineTransform,
    even_odd: bool,
    shadow: u32,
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
    let offset = CGSize::new(
        k.a * offset.width + k.c * offset.height,
        k.b * offset.width + k.d * offset.height,
    );
    if !blur.is_finite() || !offset.width.is_finite() || !offset.height.is_finite() {
        return false;
    }
    // SAFETY: a valid path and transform.
    let Some(device) = (unsafe { CGPath::new_copy_by_transforming_path(Some(path), &to_pixels) })
    else {
        return false;
    };
    let bounds = CGPath::path_bounding_box(Some(&device));
    if !bounds.origin.x.is_finite()
        || !bounds.origin.y.is_finite()
        || bounds.size.width.is_nan()
        || bounds.size.width + 2.0 * margin(blur) > MAX_SIDE
        || bounds.size.height + 2.0 * margin(blur) > MAX_SIDE
    {
        return false;
    }
    let steps = if blur >= WHOLE_PIXEL_BLUR { 1.0 } else { 4.0 };
    let (fx, qx) = phase(bounds.origin.x, steps);
    let (fy, qy) = phase(bounds.origin.y, steps);
    let quarter = (qx, qy);
    // The path from the pixel its bounds start in, moved to the start of
    // its quarter (as the image holds it).
    let (sx, sy) = (
        fx + quarter.0 as f64 / 4.0 - bounds.origin.x,
        fy + quarter.1 as f64 / 4.0 - bounds.origin.y,
    );
    let Some(elements) = quantized(&device, -bounds.origin.x, -bounds.origin.y) else {
        return false;
    };
    let key = Key {
        path: elements,
        even_odd,
        blur: (blur * 16.0).round() as i32,
        quarter,
        shadow,
        shape_alpha,
    };
    let hash = {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        key.path.hash(&mut h);
        (
            key.blur,
            key.quarter,
            key.shadow,
            key.shape_alpha,
            key.even_odd,
        )
            .hash(&mut h);
        h.finish()
    };
    CACHE.with_borrow_mut(|cache| {
        cache.clock += 1;
        let clock = cache.clock;
        let now = Instant::now();
        let found = cache
            .entries
            .iter_mut()
            .find(|e| e.hash == hash && e.key == key);
        let (image, m) = match found {
            Some(e) => {
                e.used = clock;
                e.used_at = now;
                (e.image.clone(), e.margin)
            }
            None => {
                let m = margin(blur);
                let size = (
                    (bounds.size.width + 2.0 * m + 1.0).ceil(),
                    (bounds.size.height + 2.0 * m + 1.0).ceil(),
                );
                if !cache.admits(size.0 as usize * size.1 as usize, now) {
                    return false;
                }
                let Some(image) = blurred(
                    &device,
                    (sx - fx + m, sy - fy + m),
                    size,
                    even_odd,
                    shadow_color,
                    shape_alpha,
                    blur,
                ) else {
                    return false;
                };
                let pixels = CGImage::width(Some(&image)) * CGImage::height(Some(&image));
                cache.pixels += pixels;
                cache.insert(Entry {
                    key,
                    hash,
                    image: image.clone(),
                    margin: m,
                    pixels,
                    used: clock,
                    used_at: now,
                });
                (image, m)
            }
        };
        let (w, h) = (
            CGImage::width(Some(&image)) as f64,
            CGImage::height(Some(&image)) as f64,
        );
        CGContext::save_g_state(Some(cx));
        // Base space: the image's pixels land on the context's.
        if let Some(inverse) = invert(to_pixels) {
            CGContext::concat_ctm(Some(cx), inverse);
        }
        CGContext::draw_image(
            Some(cx),
            CGRect::new(
                CGPoint::new(fx - m + offset.width, fy - m + offset.height),
                CGSize::new(w, h),
            ),
            Some(&image),
        );
        CGContext::restore_g_state(Some(cx));
        true
    })
}

/// How far past a shape its shadow image reaches for a blur.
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

impl Cache {
    /// Whether an image of `pixels` may go in: it fits, or the images it
    /// would push out (least recently drawn first) are all out of use.
    fn admits(&self, pixels: usize, now: Instant) -> bool {
        let (mut count, mut total) = (self.entries.len() + 1, self.pixels + pixels);
        if count <= MAX_ENTRIES && total <= MAX_PIXELS {
            return true;
        }
        let mut order: Vec<&Entry> = self.entries.iter().collect();
        order.sort_unstable_by_key(|e| e.used);
        for e in order {
            if now.duration_since(e.used_at) < IN_USE {
                return false;
            }
            count -= 1;
            total -= e.pixels;
            if count <= MAX_ENTRIES && total <= MAX_PIXELS {
                return true;
            }
        }
        false
    }

    fn insert(&mut self, entry: Entry) {
        self.entries.push(entry);
        while self.entries.len() > MAX_ENTRIES || self.pixels > MAX_PIXELS {
            let Some((i, _)) = self.entries.iter().enumerate().min_by_key(|(_, e)| e.used) else {
                break;
            };
            let e = self.entries.swap_remove(i);
            self.pixels -= e.pixels;
        }
    }
}

/// `path`'s elements and coordinates, moved by (`dx`, `dy`), in 1/64 pixels.
fn quantized(path: &CGPath, dx: f64, dy: f64) -> Option<Vec<i32>> {
    struct Walk {
        out: Vec<i32>,
        count: usize,
        dx: f64,
        dy: f64,
    }
    unsafe extern "C-unwind" fn visit(info: *mut c_void, element: NonNull<CGPathElement>) {
        // SAFETY: `info` is the `Walk` passed below, alive through the call.
        let walk = unsafe { &mut *info.cast::<Walk>() };
        walk.count += 1;
        if walk.count > MAX_ELEMENTS {
            return;
        }
        // SAFETY: Core Graphics passes a valid element, its points as many
        // as its type has.
        let element = unsafe { element.as_ref() };
        let n = match element.r#type {
            CGPathElementType::MoveToPoint | CGPathElementType::AddLineToPoint => 1,
            CGPathElementType::AddQuadCurveToPoint => 2,
            CGPathElementType::AddCurveToPoint => 3,
            _ => 0,
        };
        walk.out.push(element.r#type.0);
        for i in 0..n {
            // SAFETY: within the element's points.
            let p = unsafe { *element.points.as_ptr().add(i) };
            walk.out.push(((p.x + walk.dx) * 64.0).round() as i32);
            walk.out.push(((p.y + walk.dy) * 64.0).round() as i32);
        }
    }
    let mut walk = Walk {
        out: Vec::with_capacity(32),
        count: 0,
        dx,
        dy,
    };
    // SAFETY: `visit` reads `walk` only during the call.
    unsafe { CGPath::apply(Some(path), (&raw mut walk).cast(), Some(visit)) };
    (walk.count <= MAX_ELEMENTS).then_some(walk.out)
}

/// The shadow of filling `path` (base space pixels), its bounds' start
/// moved to `at`, alone in a `size` pixel image.
fn blurred(
    path: &CGPath,
    at: (f64, f64),
    size: (f64, f64),
    even_odd: bool,
    color: &CGColor,
    shape_alpha: u8,
    blur: f64,
) -> Option<CFRetained<CGImage>> {
    let cx = bitmap_context(size.0 as usize, size.1 as usize).ok()?;
    let c = Some(&*cx);
    // The shape is filled left of the image, its shadow cast back onto it:
    // the image holds the shadow alone.
    let away = size.0 + 4.0 * blur + 16.0;
    CGContext::set_shadow_with_color(c, CGSize::new(away, 0.0), blur, Some(color));
    CGContext::translate_ctm(c, at.0 - away, at.1);
    let shape = CGColor::new_srgb(0.0, 0.0, 0.0, shape_alpha as CGFloat / 255.0);
    CGContext::set_fill_color_with_color(c, Some(&shape));
    CGContext::add_path(c, Some(path));
    if even_odd {
        CGContext::eo_fill_path(c);
    } else {
        CGContext::fill_path(c);
    }
    CGBitmapContextCreateImage(c)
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
