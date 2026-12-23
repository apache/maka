//! A Direct2D layer over a large panel copies its whole background. Limit
//! that work to the curved ends and fractional edge pixels. Keep the
//! original clip for transforms, complex subtrees and small visible areas.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_OVER;

use super::*;

// Limit replay to large, sparse panels. Use continuous_corner_extended
// to check the tradeoff between layer size and commands per band.
const MIN_PANEL_PIXELS: f32 = 512.0 * 512.0;
const MIN_PIXELS_PER_CHILD: f32 = 12_288.0;

/// Draw the children once into a command list, then replay it in disjoint
/// device-pixel bands. A failed recording falls back to the regular pass.
pub(super) fn draw_panel(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    state: &ViewState,
    world: Mat4,
) -> bool {
    #[cfg(test)]
    if crate::decor::probe::WHOLE.get() {
        return false;
    }

    if !world.is_pure_translation()
        || !matches!(state.kind, ViewKind::View)
        || !state.natives.is_empty()
        || state.shader.is_some()
        || state.scroll.is_some()
        || state.text.is_some()
        || state.image.is_some()
        || state.canvas.is_some()
    {
        return false;
    }
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    let (x, y) = (world.m[3][0], world.m[3][1]);
    let scale = cx.scale;
    let full = rect_f(x, y, w, h);
    let Some(visible) = cx.visible().and_then(|r| intersection(&r, &full)) else {
        return false;
    };
    let pixels = (visible.right - visible.left) * (visible.bottom - visible.top) * scale * scale;
    if pixels < MIN_PANEL_PIXELS {
        return false;
    }
    let radii = state.radii();
    let reach = radii
        .to_array()
        .into_iter()
        .map(|r| r.0)
        .fold(0.0, f32::max)
        * (1.0 + nsh_core::shape::SMOOTHING as f32);
    if reach <= 0.0 || reach * 2.0 >= h.min(w) {
        return false;
    }

    // The damage clip already excludes every edge. Retain the panel's
    // bounds for culling and recording where children were painted.
    if let Some(damage) = &cx.damage {
        if damage.iter().any(|a| {
            intersection(a, &full).is_some_and(|d| {
                d.left < x + reach
                    || d.right > x + w - reach
                    || d.top < y + reach
                    || d.bottom > y + h - reach
            })
        }) {
            return false;
        }
        cx.push_clip_rect(0.0, 0.0, w, h);
        draw_children(cx, view, world);
        cx.set_transform(world);
        cx.pop();
        return true;
    }

    // Each replay has a cost per command. Sparse, single-shape children
    // pay it back in saved layer pixels. Text, effects and native content
    // keep their normal drawing context and paint order.
    if !view.with_children(|children| {
        !children.is_empty()
            && pixels >= children.len() as f32 * MIN_PIXELS_PER_CHILD
            && children.iter().all(|child| {
                let s = child.state();
                paints_one_shape(child, &s)
                    && !s.props.beyond_root
                    && s.style.windows_backdrop.is_none()
                    && s.transform().is_none()
            })
    }) {
        return false;
    }

    // The middle band needs no mask. Keep the outer edges in the mask
    // wherever they land between device pixels.
    let left = x * scale;
    let right = (x + w) * scale;
    let top = y * scale;
    let bottom = (y + h) * scale;
    let x0 = left.ceil() / scale - x;
    let x1 = right.floor() / scale - x;
    let y0 = (top + reach * scale).ceil() / scale - y;
    let y1 = (bottom - reach * scale).floor() / scale - y;
    if x0 >= x1 || y0 >= y1 {
        return false;
    }
    let Some(mask) = cx.rounded_geometry(crate::geom::rect(0.0, 0.0, w, h), radii) else {
        return false;
    };
    let Some(list) = crate::decor::layer::record(cx, |inner| {
        inner.window = Some(visible);
        draw_children(inner, view, world);
    }) else {
        return false;
    };

    #[cfg(test)]
    crate::decor::probe::SPLITS.with(|n| n.set(n.get() + 1));
    let bounds = rect_f(0.0, 0.0, w, h);
    let mut piece = |l: f32, t: f32, r: f32, b: f32, masked: bool| {
        if l >= r || t >= b {
            return;
        }
        cx.push_clip_rect(l, t, r - l, b - t);
        if masked {
            cx.push_clip_geometry(&mask, bounds);
        }
        // SAFETY: the closed list was recorded in window coordinates.
        unsafe {
            cx.dc.SetTransform(&Matrix3x2::identity());
            cx.dc.DrawImage(
                &list,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
        }
        cx.set_transform(world);
        if masked {
            cx.pop();
        }
        cx.pop();
    };
    let l = left.floor() / scale - x;
    let r = right.ceil() / scale - x;
    piece(x0, y0, x1, y1, false);
    piece(l, top.floor() / scale - y, r, y0, true);
    piece(l, y1, r, bottom.ceil() / scale - y, true);
    piece(l, y0, x0, y1, true);
    piece(x1, y0, r, y1, true);
    true
}
