//! Resizes app icons without dark fringes on anti-aliased edges.
//!
//! `image`'s resize filters assume premultiplied alpha. App icons are
//! straight alpha, so the colour under transparent pixels (usually black)
//! bleeds into every partially transparent edge pixel. Premultiply before
//! filtering and divide afterwards.

use image::{DynamicImage, RgbaImage, imageops::FilterType};

/// Resizes `source` to exactly `width` × `height` with straight alpha preserved.
pub(crate) fn resize_exact(source: &DynamicImage, width: u32, height: u32) -> RgbaImage {
    let mut premultiplied = image::Rgba32FImage::from(source.to_rgba32f());
    for pixel in premultiplied.pixels_mut() {
        let a = pixel[3];
        pixel[0] *= a;
        pixel[1] *= a;
        pixel[2] *= a;
    }
    let mut resized = image::imageops::resize(&premultiplied, width, height, FilterType::Lanczos3);
    let mut out = RgbaImage::new(width, height);
    for (src, dst) in resized.pixels_mut().zip(out.pixels_mut()) {
        let a = src[3].clamp(0.0, 1.0);
        let channel = |c: f32| {
            let v = if a > 0.0 { c / a } else { 0.0 };
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        *dst = image::Rgba([
            channel(src[0]),
            channel(src[1]),
            channel(src[2]),
            (a * 255.0).round() as u8,
        ]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_of_a_white_tile_stay_white() {
        // White disc on fully transparent black, like a rounded app tile.
        let mut img = RgbaImage::new(256, 256);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let (dx, dy) = (x as f32 - 127.5, y as f32 - 127.5);
            let d = (dx * dx + dy * dy).sqrt();
            let a = (100.0 - d).clamp(0.0, 1.0);
            *p = image::Rgba([
                if a > 0.0 { 255 } else { 0 },
                if a > 0.0 { 255 } else { 0 },
                if a > 0.0 { 255 } else { 0 },
                (a * 255.0) as u8,
            ]);
        }
        let out = resize_exact(&DynamicImage::ImageRgba8(img), 32, 32);
        let mut edges = 0;
        for p in out.pixels() {
            if p[3] > 8 && p[3] < 247 {
                edges += 1;
                assert!(
                    p[0] >= 250 && p[1] >= 250 && p[2] >= 250,
                    "dark edge pixel {p:?}"
                );
            }
        }
        assert!(edges > 0);
    }
}
