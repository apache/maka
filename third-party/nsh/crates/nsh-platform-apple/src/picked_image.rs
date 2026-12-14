//! ImageIO's side of preparing a picked image on macOS and iOS: reading its
//! type and size, and decoding, scaling and encoding it again. What to do
//! with it is `nsh_core::picker::prepare_image`'s.

use nsh_core::{
    ImageData,
    geometry::{DevicePixels, Percentage, Size},
    picker::{PickRequest, PickedFile, PickedSource},
};
use objc2_core_foundation::{
    CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CGFloat,
    kCFBooleanTrue,
};
use objc2_core_graphics::CGImage;
use objc2_image_io::CGImageSource;

/// `bytes`, an image file named `name`, prepared as `request` says
/// (`nsh_core::picker::prepare_image`). `None` when it is no image ImageIO
/// reads. Runs on any thread.
pub fn prepare(bytes: Vec<u8>, name: &str, request: &PickRequest) -> Option<PickedFile> {
    nsh_core::picker::prepare_image(Picked::new(bytes)?, name, request)
}

/// A picked image as ImageIO reads it.
struct Picked {
    bytes: Vec<u8>,
    source: CFRetained<CGImageSource>,
    /// The image of `source` it is: a collection's primary image.
    index: usize,
    mime: &'static str,
    size: Size<DevicePixels>,
}

impl Picked {
    fn new(bytes: Vec<u8>) -> Option<Self> {
        let data = CFData::from_bytes(&bytes);
        // SAFETY: ImageIO's documented API on data it copied.
        let source = unsafe { CGImageSource::with_data(&data, None) }?;
        // SAFETY: a plain query of a valid source.
        let uti = unsafe { source.r#type() }
            .map(|t| t.to_string())
            .unwrap_or_default();
        let mime = mime_for_uti(&uti)
            .or_else(|| nsh_core::picker::sniff(&bytes))
            .unwrap_or("application/octet-stream");
        let index = crate::image_source::shown(&source, 0, 1).start;
        let (w, h) = crate::image_source::image_size(&source, index);
        let size = Size::new(DevicePixels(w as i32), DevicePixels(h as i32));
        Some(Self {
            bytes,
            source,
            index,
            mime,
            size,
        })
    }
}

impl PickedSource for Picked {
    fn mime(&self) -> &str {
        self.mime
    }

    fn size(&self) -> Size<DevicePixels> {
        self.size
    }

    fn into_bytes(self) -> Option<ImageData> {
        Some(ImageData::new(self.bytes))
    }

    fn encode(
        self,
        png: bool,
        target: Size<DevicePixels>,
        quality: Percentage,
    ) -> Option<(Vec<u8>, Size<DevicePixels>)> {
        use objc2_image_io::{
            CGImageDestination, kCGImageDestinationLossyCompressionQuality,
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize,
        };
        let longer = target.width.0.max(target.height.0).max(1);
        // SAFETY: ImageIO's documented API, with option dictionaries of the
        // documented key and value types.
        unsafe {
            let yes: &CFType = kCFBooleanTrue?;
            let max = CFNumber::new_cgfloat(longer as CGFloat);
            let keys: [&CFString; 3] = [
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
            ];
            let values: [&CFType; 3] = [yes, yes, &max];
            let options = CFDictionary::from_slices(&keys, &values);
            let image = self
                .source
                .thumbnail_at_index(self.index, Some(options.as_opaque()))?;
            let uti = if png { "public.png" } else { "public.jpeg" };
            let out = CFMutableData::new(None, 0)?;
            let destination =
                CGImageDestination::with_data(&out, &CFString::from_str(uti), 1, None)?;
            let quality = CFNumber::new_cgfloat(quality.0 as CGFloat);
            let keys: [&CFString; 1] = [kCGImageDestinationLossyCompressionQuality];
            let values: [&CFType; 1] = [&quality];
            let properties = CFDictionary::from_slices(&keys, &values);
            destination.add_image(&image, Some(properties.as_opaque()));
            if !destination.finalize() {
                return None;
            }
            let size = Size::new(
                DevicePixels(CGImage::width(Some(&image)) as i32),
                DevicePixels(CGImage::height(Some(&image)) as i32),
            );
            Some((out.to_vec(), size))
        }
    }
}

/// The media type of an image's uniform type identifier.
fn mime_for_uti(uti: &str) -> Option<&'static str> {
    Some(match uti {
        "public.jpeg" => "image/jpeg",
        "public.png" => "image/png",
        "com.compuserve.gif" => "image/gif",
        "org.webmproject.webp" => "image/webp",
        "public.heic" => "image/heic",
        "public.heif" | "public.heics" => "image/heif",
        "public.avif" => "image/avif",
        "public.tiff" => "image/tiff",
        "com.microsoft.bmp" => "image/bmp",
        _ => return None,
    })
}

#[cfg(test)]
mod collection_tests {
    use nsh_core::{geometry::DevicePixels, picker::PickRequest};

    #[test]
    fn jpeg_uses_the_primary_photo_of_a_heic_collection() {
        // ImageIO collection with a 32 × 32 first image and an 80 × 32 primary image.
        let collection = include_bytes!("../tests/fixtures/primary-second.heic");
        let mut request = PickRequest::default();
        request.max_dimension = Some(DevicePixels(20));
        let photo = super::prepare(collection.to_vec(), "collection.heic", &request).unwrap();
        assert_eq!(photo.mime, "image/jpeg");
        let size = nsh_core::picker::image_size(&photo.data).unwrap();
        assert_eq!((size.width.0, size.height.0), (20, 8));
        assert_eq!(photo.size, size);
    }
}

// `sips` makes the samples: macOS only.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use nsh_core::{
        geometry::{DevicePixels, Percentage},
        picker::{PickFormat, PickRequest},
    };

    /// A 4000×3000 HEIC and PNG made by `sips` from a generated TIFF.
    fn sample(ext: &str, format: &str) -> Option<Vec<u8>> {
        let dir = std::env::temp_dir().join(format!("nsh-picker-{}-{ext}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let png = dir.join("base.png");
        if !png.exists() {
            // A 1×1 PNG `sips` scales up.
            let pixel = [
                0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44,
                0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xde, 0, 0, 0, 12,
                0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01,
                0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
                0x60, 0x82,
            ];
            std::fs::write(&png, pixel).ok()?;
            let ok = std::process::Command::new("sips")
                .args(["-z", "3000", "4000"])
                .arg(&png)
                .output()
                .ok()?
                .status
                .success();
            if !ok {
                return None;
            }
        }
        let out = dir.join(format!("sample.{ext}"));
        let ok = std::process::Command::new("sips")
            .args(["-s", "format", format])
            .arg(&png)
            .arg("--out")
            .arg(&out)
            .output()
            .ok()?
            .status
            .success();
        ok.then(|| std::fs::read(out).ok()).flatten()
    }

    #[test]
    fn heic_becomes_a_scaled_jpeg() {
        let Some(heic) = sample("heic", "heic") else {
            eprintln!("no sips HEIC encoder: skipped");
            return;
        };
        let mut request = PickRequest::new(false, 1);
        request.max_dimension = Some(DevicePixels(1000));
        let file = super::prepare(heic.clone(), "IMG_1.HEIC", &request).expect("prepared");
        assert_eq!(file.mime, "image/jpeg");
        assert_eq!(file.name, "IMG_1.jpg");
        assert_eq!((file.size.width.0, file.size.height.0), (1000, 750));
        assert_eq!(&file.data[..3], &[0xff, 0xd8, 0xff]);
        // Its own format, at its size: as it is.
        request.max_dimension = None;
        request.format = PickFormat::Current;
        let kept = super::prepare(heic.clone(), "IMG_1.HEIC", &request).expect("kept");
        assert_eq!(kept.mime, "image/heic");
        assert_eq!(kept.data.len(), heic.len());
        // Compatible without scaling: a JPEG of its size.
        request.format = PickFormat::Compatible;
        request.quality = Some(Percentage(0.5));
        let jpeg = super::prepare(heic, "IMG_1.HEIC", &request).expect("jpeg");
        assert_eq!((jpeg.size.width.0, jpeg.size.height.0), (4000, 3000));
        assert_eq!(jpeg.mime, "image/jpeg");
    }

    #[test]
    fn a_large_png_stays_a_png() {
        let Some(png) = sample("png", "png") else {
            return;
        };
        let mut request = PickRequest::new(true, 3);
        let kept = super::prepare(png.clone(), "shot.png", &request).expect("kept");
        assert_eq!(kept.data.len(), png.len());
        request.max_dimension = Some(DevicePixels(400));
        let file = super::prepare(png, "shot.png", &request).expect("prepared");
        assert_eq!(file.mime, "image/png");
        assert_eq!((file.size.width.0, file.size.height.0), (400, 300));
    }
}
