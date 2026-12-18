//! An image's own size, read from its encoded bytes' header: of every
//! target, as layout sizes an unsized `data:` or blob image by it.

use crate::geometry::{Points, Size, size};

/// An image's own size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Natural {
    /// A bitmap's pixels.
    Pixels(u32, u32),
    /// An SVG's intrinsic size in points.
    Vector(Size<Points>),
}

impl Natural {
    /// Its size in points: a bitmap's pixels over its file name's
    /// `density` (one that is no valid file-name density means 1x, as it
    /// does in the name).
    pub fn points(self, density: f32) -> Size<Points> {
        match self {
            Natural::Pixels(w, h) => {
                let density = if crate::image::valid_density(density) {
                    density
                } else {
                    1.0
                };
                size(Points(w as f32 / density), Points(h as f32 / density))
            }
            Natural::Vector(points) => points,
        }
    }

    /// The natural size of the encoded `bytes`, from their header (an SVG:
    /// parsed), when it can be read without decoding them.
    pub fn of(bytes: &[u8]) -> Option<Natural> {
        #[cfg(feature = "svg")]
        if crate::svg::sniff(bytes) {
            return crate::svg::size(bytes).ok().map(Natural::Vector);
        }
        let (width, height) = crate::image::header::blob_size(bytes)?;
        let side = |n: u32| (n > 0).then_some(n);
        Some(Natural::Pixels(side(width)?, side(height)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_density_argument_means_one_x() {
        for density in [0.0, -2.0, f32::NAN, f32::INFINITY, 1e-30] {
            assert_eq!(
                Natural::Pixels(100, 50).points(density),
                size(Points(100.0), Points(50.0)),
                "density {density}"
            );
        }
    }

    #[test]
    fn bitmap_points_are_finite_at_file_name_densities() {
        for suffix in [
            "0.5",
            "1.5",
            "2",
            "2.5",
            "3",
            "0",
            "inf",
            "1e40",
            "1e-45",
            "0.000000000000000000000000000001",
        ] {
            let density = crate::image::density(&format!("asset:/logo@{suffix}x.png"));
            let points = Natural::Pixels(u32::MAX, u32::MAX).points(density);
            assert!(
                points.width.0.is_finite() && points.height.0.is_finite(),
                "@{suffix}x at density {density}: {points:?}"
            );
        }
    }
}
