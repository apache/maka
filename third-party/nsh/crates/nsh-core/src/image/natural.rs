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
    /// `density`.
    pub fn points(self, density: f32) -> Size<Points> {
        match self {
            Natural::Pixels(w, h) => size(Points(w as f32 / density), Points(h as f32 / density)),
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
