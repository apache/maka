//! Image header inspection (`imagesize`), which [`super::Natural::of`],
//! [`crate::picker::image_size`], and [`crate::picker::sniff`] read without
//! decoding pixels. Native targets link `imagesize` directly; with the
//! `imagesize-gate` feature (used by `nsh-platform-web`), the runtime gets
//! the reader from a gate ([`set_reader`]) so apps that neither show images
//! nor read picked or dropped files leave `imagesize` out of their main
//! Wasm module.

use std::cell::Cell;

/// Reads an image's `(width, height)` in pixels from its encoded header
/// ([`read_size`]).
pub type ReadSize = fn(&[u8]) -> Option<(u32, u32)>;

/// Reads the MIME type of an image from its encoded header ([`sniff`]).
pub type Sniff = fn(&[u8]) -> Option<&'static str>;

/// The reader a runtime starts with: linked on every target unless
/// `imagesize-gate` leaves it to a gate. Under `cfg(test)`, unit tests keep
/// the linked default so `cargo test -p nsh-core --features imagesize-gate`
/// exercises existing image/picker tests while `header::tests` verifies the
/// uninstalled (`None`) state explicitly.
#[cfg(not(all(feature = "imagesize-gate", not(test))))]
const LINKED_SIZE: Option<ReadSize> = Some(read_size);
#[cfg(all(feature = "imagesize-gate", not(test)))]
const LINKED_SIZE: Option<ReadSize> = None;

#[cfg(not(all(feature = "imagesize-gate", not(test))))]
const LINKED_SNIFF: Option<Sniff> = Some(sniff);
#[cfg(all(feature = "imagesize-gate", not(test)))]
const LINKED_SNIFF: Option<Sniff> = None;

crate::pooled_thread_local! {
    /// The image size reader this runtime has ([`LINKED_SIZE`], or what
    /// [`set_reader`] set).
    static SIZE_READER: Cell<Option<ReadSize>> = const { Cell::new(LINKED_SIZE) };
    /// The image MIME sniffer this runtime has ([`LINKED_SNIFF`], or what
    /// [`set_reader`] set).
    static SNIFF_READER: Cell<Option<Sniff>> = const { Cell::new(LINKED_SNIFF) };
}

/// Sets the image header readers for this runtime: `nsh-platform-web`'s
/// `nsh_feature_imagesize` gate calls this so `imagesize` is linked only
/// when an app uses images, pickers, or file drop.
pub fn set_reader(size: ReadSize, sniff: Sniff) {
    SIZE_READER.with(|r| r.set(Some(size)));
    SNIFF_READER.with(|r| r.set(Some(sniff)));
}

/// Reads an image's `(width, height)` in pixels from its header using
/// `imagesize`. Passed to [`set_reader`] by the web gate.
pub fn read_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let size = imagesize::blob_size(bytes).ok()?;
    Some((
        u32::try_from(size.width).ok()?,
        u32::try_from(size.height).ok()?,
    ))
}

/// Sniffs the MIME type of an image from its header using `imagesize`.
/// Passed to [`set_reader`] by the web gate.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    use imagesize::ImageType;
    Some(match imagesize::image_type(bytes).ok()? {
        ImageType::Jpeg => "image/jpeg",
        ImageType::Png => "image/png",
        ImageType::Gif => "image/gif",
        ImageType::Webp => "image/webp",
        ImageType::Heif(imagesize::Compression::Av1) => "image/avif",
        ImageType::Heif(_) => "image/heic",
        ImageType::Tiff => "image/tiff",
        ImageType::Bmp => "image/bmp",
        _ => return None,
    })
}

/// Calls the installed size reader, if any.
pub(crate) fn blob_size(bytes: &[u8]) -> Option<(u32, u32)> {
    SIZE_READER.with(Cell::get)?(bytes)
}

/// Calls the installed MIME sniffer, if any.
pub(crate) fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    SNIFF_READER.with(Cell::get)?(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            SIZE_READER.with(|r| r.set(LINKED_SIZE));
            SNIFF_READER.with(|r| r.set(LINKED_SNIFF));
        }
    }

    // Minimal valid 2x3 PNG header (magic + IHDR).
    const PNG_2X3: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0,
        0, 2, 0, 0, 0, 3, 8, 6, 0, 0, 0,
    ];

    #[test]
    fn gate_slot_returns_none_until_installed_then_reads_headers() {
        let _reset = Reset;
        SIZE_READER.with(|r| r.set(None));
        SNIFF_READER.with(|r| r.set(None));
        assert_eq!(blob_size(PNG_2X3), None);
        assert_eq!(image_mime(PNG_2X3), None);

        set_reader(read_size, sniff);
        assert_eq!(blob_size(PNG_2X3), Some((2, 3)));
        assert_eq!(image_mime(PNG_2X3), Some("image/png"));
        assert_eq!(blob_size(b"not an image"), None);
        assert_eq!(image_mime(b"not an image"), None);
    }
}
