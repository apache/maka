//! Pixel buffers ([`ImageSrc::rgba`](nsh_core::element::ImageSrc::rgba)) as
//! Core Graphics images, for the macOS and iOS backends alike: taken as they
//! are, with no decode, at their own size, on any thread.

use std::{ffi::c_void, ptr::NonNull};

use nsh_core::ImageData;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};

/// Whether every pixel of straight RGBA `rgba` is opaque.
pub fn is_opaque(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255)
}

/// The sRGB image of pixel buffer `data`: over its own pixels when they are
/// opaque ([`opaque_image`]), else over a premultiplied copy
/// ([`premultiplied_image`]). `None` for a source that is no pixel buffer.
pub fn image(data: &ImageData) -> Option<CFRetained<CGImage>> {
    let (width, height, rgba) = data.rgba()?;
    if is_opaque(rgba) {
        opaque_image(data)
    } else {
        premultiplied_image(width, height, rgba)
    }
}

/// An opaque pixel buffer's image over its own pixels, with no copy: the
/// image's data provider keeps `data` until Core Graphics releases its last
/// reference to it.
pub fn opaque_image(data: &ImageData) -> Option<CFRetained<CGImage>> {
    unsafe extern "C-unwind" fn release(info: *mut c_void, _: NonNull<c_void>, _: usize) {
        // SAFETY: `info` is the Box transferred to this provider below,
        // and Core Graphics calls this exactly once when it releases it.
        drop(unsafe { Box::from_raw(info.cast::<ImageData>()) });
    }

    let (width, height, rgba) = data.rgba()?;
    let owner = Box::into_raw(Box::new(data.clone()));
    // SAFETY: the boxed ImageData shares the immutable pixels with `data`.
    // The provider owns that clone, so the bytes outlive all its readers.
    let provider = unsafe {
        CGDataProvider::with_data(
            owner.cast(),
            rgba.as_ptr().cast(),
            rgba.len(),
            Some(release),
        )
    };
    let Some(provider) = provider else {
        // SAFETY: no provider was created to take ownership of the Box.
        drop(unsafe { Box::from_raw(owner) });
        return None;
    };
    image_over(width, height, &provider, CGImageAlphaInfo::NoneSkipLast)
}

/// A premultiplied copy of the straight RGBA pixels `rgba` (`width` ×
/// `height`) as an image, made in one pass into the image's own storage.
pub fn premultiplied_image(width: u32, height: u32, rgba: &[u8]) -> Option<CFRetained<CGImage>> {
    unsafe extern "C-unwind" fn release(info: *mut c_void, _: NonNull<c_void>, _: usize) {
        // SAFETY: `info` is the Box transferred to this provider below,
        // and Core Graphics calls this exactly once when it releases it.
        drop(unsafe { Box::from_raw(info.cast::<Vec<u8>>()) });
    }

    let row = width as usize * 4;
    let mut pixels = vec![0u8; row * height as usize];
    nsh_core::image::premultiply(rgba, width, height, 1, &mut pixels, row);
    let owner = Box::into_raw(Box::new(pixels));
    // SAFETY: the provider owns the boxed Vec, which nothing else reads or
    // changes, so its bytes outlive all the provider's readers.
    let provider = unsafe {
        let pixels = &*owner;
        CGDataProvider::with_data(
            owner.cast(),
            pixels.as_ptr().cast(),
            pixels.len(),
            Some(release),
        )
    };
    let Some(provider) = provider else {
        // SAFETY: no provider was created to take ownership of the Box.
        drop(unsafe { Box::from_raw(owner) });
        return None;
    };
    image_over(
        width,
        height,
        &provider,
        CGImageAlphaInfo::PremultipliedLast,
    )
}

/// A `width` × `height` sRGB RGBA image over `provider`'s tightly packed
/// rows, its alpha `alpha`.
fn image_over(
    width: u32,
    height: u32,
    provider: &CGDataProvider,
    alpha: CGImageAlphaInfo,
) -> Option<CFRetained<CGImage>> {
    // SAFETY: a constant of Core Graphics.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: the provider holds `width * height * 4` bytes (ImageData
    // checks a pixel buffer's length); the image retains the provider; a
    // null decode array uses the default mapping.
    unsafe {
        CGImage::new(
            width as usize,
            height as usize,
            8,
            32,
            width as usize * 4,
            Some(&space),
            CGBitmapInfo(alpha.0 | CGImageByteOrderInfo::Order32Big.0),
            Some(provider),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}
