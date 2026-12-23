//! Pixel reuse for dense, static vector backgrounds. Direct2D can still
//! spend most of EndDraw walking a large command list behind a small
//! animation. Keep the list for other transforms and for full frames.
//! A new recording (including a device change) drops the bitmap with it.

use std::cell::Cell;

use windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR;

use super::{
    CanvasOp, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_INTERPOLATION_MODE_LINEAR, DrawCx, Drawing,
    GradientShape, ID2D1Bitmap1, ID2D1CommandList, Matrix3x2, Num, Paint,
};

/// Avoid a second render target for small lists and one-off redraws.
const MIN_OPS: usize = 1024;
const MIN_REPLAYS: u8 = 3;
/// BGRA8, at most 16 MiB per canvas and 32 MiB across this UI thread.
const MAX_PIXELS: u32 = 4 << 20;
const BUDGET: u32 = 8 << 20;

thread_local! {
    static USED: Cell<u32> = const { Cell::new(0) };
}

pub(super) struct Raster {
    pixels: (u32, u32),
    scale: f32,
    replays: u8,
    bitmap: Option<ID2D1Bitmap1>,
}

impl Drop for Raster {
    fn drop(&mut self) {
        if self.bitmap.is_some() {
            let _ = USED.try_with(|used| used.set(used.get() - self.pixels.0 * self.pixels.1));
        }
    }
}

/// Only integer pixel translations preserve the samples of the vector pass.
fn dimensions(t: Matrix3x2, scale: f32, (w, h): (f32, f32)) -> Option<(u32, u32)> {
    let (w, h) = (w * scale, h * scale);
    (t.M11 == 1.0
        && t.M22 == 1.0
        && t.M12 == 0.0
        && t.M21 == 0.0
        && (t.M31 * scale).fract() == 0.0
        && (t.M32 * scale).fract() == 0.0
        && w > 0.0
        && h > 0.0
        && w.fract() == 0.0
        && h.fract() == 0.0
        && w * h <= MAX_PIXELS as f32)
        .then_some((w as u32, h as u32))
}

/// Require an opaque first fill over the entire canvas. Rounding a
/// translucent group to BGRA8 before blending can change its colors.
fn background(ops: &[CanvasOp], (w, h): (f32, f32)) -> bool {
    let mut opaque = false;
    for op in ops {
        match op {
            CanvasOp::LineCap(_)
            | CanvasOp::LineJoin(_)
            | CanvasOp::LineWidth(_)
            | CanvasOp::StrokeStyle(_) => {}
            CanvasOp::FillStyle(Paint::Color(c)) => opaque = c.0 & 0xff == 0xff,
            CanvasOp::FillStyle(Paint::Gradient(g)) => {
                opaque = matches!(g.shape, GradientShape::Linear {start, end} if start != end)
                    && !g.stops.is_empty()
                    && g.stops.iter().all(|(_, c)| c.0 & 0xff == 0xff);
            }
            CanvasOp::FillRect(
                [
                    Num::Const(x),
                    Num::Const(y),
                    Num::Const(width),
                    Num::Const(height),
                ],
            ) => {
                return opaque && *x == 0.0 && *y == 0.0 && *width == w && *height == h;
            }
            _ => return false,
        }
    }
    false
}

fn eligible(ops: &[CanvasOp], size: (f32, f32)) -> bool {
    background(ops, size)
        && nsh_core::canvas::first_animated(ops) == ops.len()
        && !ops.iter().any(|op| {
            matches!(
                op,
                CanvasOp::FillText { .. }
                    | CanvasOp::StrokeText { .. }
                    | CanvasOp::DrawImage { .. }
                    | CanvasOp::Composite(_)
                    | CanvasOp::ClearRect(_)
            )
        })
}

pub(super) fn draw(
    cx: &DrawCx<'_>,
    drawing: &Drawing,
    list: &ID2D1CommandList,
    size: (f32, f32),
    cached: &mut Option<Box<Raster>>,
) -> bool {
    if drawing.ops.len() < MIN_OPS
        || !drawing.slots.is_empty()
        || cx.offscreen
        || !cx.records
        || cx.damage.is_none()
    {
        return false;
    }
    let Some(pixels) = dimensions(cx.transform.to_3x2(), cx.scale, size) else {
        return false;
    };
    if cached
        .as_ref()
        .is_none_or(|r| r.pixels != pixels || r.scale != cx.scale)
    {
        *cached = Some(Box::new(Raster {
            pixels,
            scale: cx.scale,
            replays: 0,
            bitmap: None,
        }));
    }
    let raster = cached.as_mut().unwrap();
    raster.replays = raster.replays.saturating_add(1);
    // Try once per stable recording and size. Allocation failure or a
    // full budget leaves the vector path available without a retry loop.
    if raster.replays == MIN_REPLAYS && eligible(&drawing.ops, size) {
        raster.bitmap = capture(cx, list, pixels);
    }
    let Some(bitmap) = &raster.bitmap else {
        return false;
    };
    // SAFETY: the bitmap is detached and belongs to this list's device.
    unsafe {
        cx.dc.DrawBitmap(
            bitmap,
            None,
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        )
    };
    true
}

fn capture(cx: &DrawCx<'_>, list: &ID2D1CommandList, size: (u32, u32)) -> Option<ID2D1Bitmap1> {
    let count = size.0 * size.1;
    if USED.get() + count > BUDGET {
        return None;
    }
    let bitmap = crate::render::target_bitmap(cx.dc, size, cx.scale).ok()?;
    crate::decor::layer::with_context(cx.gfx, |dc| {
        // SAFETY: a bitmap and closed command list on this device. EndDraw
        // pairs BeginDraw and with_context detaches the target.
        unsafe {
            dc.SetTarget(&bitmap);
            dc.SetDpi(96.0 * cx.scale, 96.0 * cx.scale);
            dc.SetTransform(&Matrix3x2::identity());
            dc.BeginDraw();
            dc.Clear(None);
            dc.DrawImage(
                list,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            dc.EndDraw(None, None)
        }
    })?
    .ok()?;
    USED.set(USED.get() + count);
    Some(bitmap)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nsh_core::{
        Color, Points, ViewKind,
        canvas::CanvasGradient,
        geometry::{Percentage, point},
    };
    use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_U;

    use super::*;
    use crate::{canvas, geom::rect, gfx, render, surface::Surface, view::NshView};

    fn scene() -> Vec<CanvasOp> {
        let gradient = CanvasGradient::linear(
            point(Points(0.), Points(0.)),
            point(Points(100.), Points(60.)),
        )
        .add_color_stop(Percentage(0.0), Color(0x001122ff))
        .add_color_stop(Percentage(1.0), Color(0x334455ff));
        let mut ops = vec![
            CanvasOp::FillStyle(Paint::Gradient(Arc::new(gradient))),
            CanvasOp::FillRect([0., 0., 100., 60.].map(Num::Const)),
            CanvasOp::FillStyle(Paint::Color(Color(0x77990066))),
        ];
        for i in 0..MIN_OPS {
            let x = (i % 100) as f32 + 0.25;
            let y = (i / 100) as f32 * 4.0 + 0.5;
            ops.push(CanvasOp::FillRect([x, y, 0.75, 2.0].map(Num::Const)));
        }
        ops
    }

    #[test]
    fn only_static_opaque_vector_backgrounds_qualify() {
        let mut ops = scene();
        let size = (100., 60.);
        assert!(eligible(&ops, size));
        assert!(!eligible(&ops, (101., 60.)));
        for op in [
            CanvasOp::GlobalAlpha(Num::Slot(0)),
            CanvasOp::ClearRect([Num::Const(1.); 4]),
            CanvasOp::Composite(nsh_core::canvas::Composite::Copy),
            CanvasOp::FillText {
                text: "x".into(),
                x: Num::Const(0.),
                y: Num::Const(0.),
                max_width: None,
            },
        ] {
            ops.push(op);
            assert!(!eligible(&ops, size));
            ops.pop();
        }
        ops[0] = CanvasOp::FillStyle(Paint::Color(Color(0x001122fe)));
        assert!(!eligible(&ops, size));
    }

    #[test]
    fn reuse_requires_original_pixel_alignment_and_bounded_size() {
        let mut m = Matrix3x2::identity();
        let size = (100., 60.);
        assert_eq!(dimensions(m, 1.25, size), Some((125, 75)));
        assert_eq!(dimensions(m, 1., (4096., 4096.)), None);
        assert_eq!(dimensions(m, 1., (100.5, 60.)), None);
        m.M31 = 0.5;
        assert_eq!(dimensions(m, 1., size), None);
        assert_eq!(dimensions(m, 2., size), Some((200, 120)));
        m.M12 = 0.25;
        assert_eq!(dimensions(m, 2., size), None);
        m.M12 = 0.;
        m.M22 = 0.75;
        assert_eq!(dimensions(m, 2., size), None);
    }

    #[test]
    fn partial_replay_matches_vector_pixels_and_follows_the_recording() {
        let Ok(gfx) = gfx::get() else { return };
        let surface = Surface::new(Default::default());
        let view = NshView::new(2, ViewKind::Canvas);
        view.state_mut().frame = rect(0., 0., 100., 60.);
        view.insert_before(&surface.root, None);
        canvas::create(&view);
        let set = |ops| {
            canvas::set(
                &surface,
                &view,
                Arc::new(Drawing {
                    ops,
                    ..Drawing::default()
                }),
            )
        };
        let initial = USED.get();
        set(scene());
        for scale in [1., 1.25] {
            let size = ((100. * scale) as u32, (60. * scale) as u32);
            surface.resized(size, scale);
            let target = render::target_bitmap(&gfx.dc, size, scale).unwrap();
            let areas = [render::rect_f(0., 0., 100., 60.)];
            let paint = |partial: bool| {
                render::draw_into(
                    &surface,
                    &gfx,
                    &target,
                    scale,
                    false,
                    None,
                    partial.then_some(&areas[..]),
                    None,
                )
                .unwrap();
                render::read_back(
                    &gfx.dc,
                    &target,
                    D2D_RECT_U {
                        left: 0,
                        top: 0,
                        right: size.0,
                        bottom: size.1,
                    },
                )
                .unwrap()
                .data
            };
            let expected = paint(false);
            assert_ne!(&expected[..4], &expected[expected.len() - 4..]);
            if scale == 1.0 {
                // A full thread budget keeps the same pixels, using vectors.
                USED.set(BUDGET);
                for _ in 0..=MIN_REPLAYS {
                    assert!(expected == paint(true));
                }
                assert_eq!(USED.get(), BUDGET);
                USED.set(initial);
                set(scene());
            }
            for i in 1..=MIN_REPLAYS + 1 {
                let pixels = paint(true);
                assert!(
                    expected == pixels,
                    "different pixels at scale {scale} on pass {i}"
                );
                let cost = if i < MIN_REPLAYS { 0 } else { size.0 * size.1 };
                assert_eq!(USED.get(), initial + cost);
            }
        }
        let mut changed = scene();
        changed[0] = CanvasOp::FillStyle(Paint::Color(Color(0xff4400ff)));
        set(changed);
        assert_eq!(USED.get(), initial);
    }
}
