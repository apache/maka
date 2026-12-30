//! The pixels of the images canvases draw. The loader decodes them in
//! Cairo's own format ([`cairo_texture`], on its threads), so a canvas
//! draws the texture's pixels where they are ([`surface`]) instead of
//! copying them on the main thread.
//!
//! A large image has pages of its own, which go back to the system as soon
//! as it is dropped. In glibc's heap they could stay resident: its mapping
//! threshold rises to the size of the largest mapped block freed so far (up
//! to 32 MiB), so once some images were dropped the next ones come from
//! the heap, where one small block in use after them keeps all their pages.

use std::{io, ptr::NonNull, rc::Rc};

use gtk4::{cairo, gdk, gio, glib, prelude::*};

/// Cairo's `ARGB32`, premultiplied and native-endian: BGRA in memory on
/// little-endian machines.
pub(super) const FORMAT: gdk::MemoryFormat = if cfg!(target_endian = "little") {
    gdk::MemoryFormat::B8g8r8a8Premultiplied
} else {
    gdk::MemoryFormat::A8r8g8b8Premultiplied
};

/// Images of at least these many bytes (512 × 512 pixels) are mapped;
/// smaller ones share the heap's pages.
const MAPPED_FROM: usize = 1 << 20;

/// `texture` with its pixels as Cairo draws them (any thread).
pub(crate) fn cairo_texture(texture: &gdk::Texture) -> Result<gdk::Texture, String> {
    let (w, h) = (texture.width(), texture.height());
    let stride = w.max(0) as usize * 4;
    let len = stride * h.max(0) as usize;
    let bytes = if len >= MAPPED_FROM {
        let mut pages = Pages::new(len).map_err(|e| format!("image of {w}x{h} pixels: {e}"))?;
        texture.download(pages.as_mut(), stride);
        glib::Bytes::from_owned(pages)
    } else {
        let mut pixels = vec![0; len];
        texture.download(&mut pixels, stride);
        glib::Bytes::from_owned(pixels)
    };
    Ok(gdk::MemoryTexture::new(w, h, FORMAT, &bytes, stride).upcast())
}

/// `texture` as a surface to draw from, sharing the pixels of a
/// [`cairo_texture`] (GDK converts any other into a copy).
pub(super) fn surface(texture: &gdk::Texture) -> Result<cairo::ImageSurface, String> {
    static PIXELS: cairo::UserDataKey<glib::Bytes> = cairo::UserDataKey::new();
    let (w, h) = (texture.width(), texture.height());
    let failed = |e: cairo::Error| format!("image surface {w}x{h}: {e}");
    let mut downloader = gdk::TextureDownloader::new(texture);
    downloader.set_format(FORMAT);
    let (bytes, stride) = downloader.download_bytes();
    let stride = i32::try_from(stride).map_err(|_| failed(cairo::Error::InvalidStride))?;
    // SAFETY: `bytes` holds `h` rows of `stride` bytes and lives as long as
    // the surface, which keeps it below. Cairo only reads a surface it
    // draws from, and nothing draws into this one.
    let surface = unsafe {
        cairo::ImageSurface::create_for_data_unsafe(
            bytes.as_ref().as_ptr().cast_mut(),
            cairo::Format::ARgb32,
            w,
            h,
            stride,
        )
    }
    .map_err(failed)?;
    surface
        .set_user_data(&PIXELS, Rc::new(bytes))
        .map_err(failed)?;
    Ok(surface)
}

/// Zeroed pages mapped from the system. Dropping them unmaps them on
/// another thread: what a canvas drops at once can be hundreds of
/// megabytes, which take the kernel longer than a frame.
struct Pages {
    at: NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping belongs to this value alone, and is the same on
// every thread.
unsafe impl Send for Pages {}

impl Pages {
    fn new(len: usize) -> io::Result<Pages> {
        // SAFETY: a new private mapping, where the kernel has room.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let at = NonNull::new(at.cast()).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Pages { at, len })
    }
}

impl AsRef<[u8]> for Pages {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: `len` bytes mapped readable until this value is dropped.
        unsafe { std::slice::from_raw_parts(self.at.as_ptr(), self.len) }
    }
}

impl AsMut<[u8]> for Pages {
    fn as_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `as_ref`, writable, and borrowed as `self` is.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        let (at, len) = (self.at.as_ptr() as usize, self.len);
        gio::spawn_blocking(move || {
            // SAFETY: the mapping `Pages::new` made, which nothing uses any
            // more: its only owner is gone.
            unsafe { libc::munmap(at as *mut libc::c_void, len) };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(side: i32, pixel: [u8; 4]) -> gdk::Texture {
        let pixels = pixel.repeat((side * side) as usize);
        gdk::MemoryTexture::new(
            side,
            side,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(pixels),
            side as usize * 4,
        )
        .upcast()
    }

    #[test]
    fn a_surface_shares_the_pixels_of_its_texture() {
        // In the heap, and mapped.
        for side in [16, 512] {
            let texture = cairo_texture(&rgba(side, [255, 0, 0, 128])).unwrap();
            let mut downloader = gdk::TextureDownloader::new(&texture);
            downloader.set_format(FORMAT);
            // Held until compared: a copy could be given a freed address.
            let shared = downloader.download_bytes().0;
            let mut surface = surface(&texture).unwrap();
            assert_eq!((surface.width(), surface.height()), (side, side));
            drop(texture);
            let data = surface.data().unwrap();
            assert_eq!(data.as_ptr(), shared.as_ptr_range().start, "{side}: copied");
            // Half transparent red, premultiplied.
            for pixel in [&data[..4], &data[data.len() - 4..]] {
                let argb = u32::from_ne_bytes(pixel.try_into().unwrap());
                assert_eq!(argb, 0x8080_0000, "{side}");
            }
        }
    }

    /// The process's resident memory of its own, in bytes.
    fn resident() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("RssAnon:")).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<usize>()
            .unwrap()
            << 10
    }

    #[test]
    fn dropped_images_leave_no_resident_memory() {
        const SIDE: i32 = 1024;
        const COUNT: usize = 24;
        let source = rgba(SIDE, [10, 20, 30, 255]);
        // Freeing a mapped block has glibc take later ones from the heap.
        drop(std::hint::black_box(vec![1u8; 16 << 20]));
        let (mut images, mut small) = (Vec::new(), Vec::new());
        for i in 0..COUNT {
            images.push(surface(&cairo_texture(&source).unwrap()).unwrap());
            // What an app allocates in between, and keeps.
            small.push(std::hint::black_box(vec![i as u8; 100_000]));
        }
        let held = COUNT * (SIDE * SIDE * 4) as usize;
        let full = resident();
        drop(images);
        // Unmapped on another thread; other tests allocate meanwhile.
        let returned = (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            resident() + held / 2 < full
        });
        assert!(
            returned,
            "{full} bytes resident before, {} after",
            resident()
        );
        drop(small);
    }
}
