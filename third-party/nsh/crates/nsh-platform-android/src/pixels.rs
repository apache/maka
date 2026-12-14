//! Pixel buffers ([`ImageSrc::rgba`](nsh_core::element::ImageSrc::rgba))
//! written straight into the bitmap `Images.java` shows them in, with no PNG
//! and no decode: `Native.pixelSize` gives the size to make the bitmap at,
//! `Native.pixels` fills it, premultiplied, through the NDK's bitmap API
//! (`libjnigraphics`), so the pixels are copied once, into the bitmap.

use std::ffi::{c_int, c_void};

use jni::{JNIEnv, objects::JObject};
use nsh_core::ImageData;

/// `AndroidBitmapInfo` (`<android/bitmap.h>`).
#[repr(C)]
#[derive(Default)]
struct BitmapInfo {
    width: u32,
    height: u32,
    stride: u32,
    format: i32,
    _flags: u32,
}

/// `ANDROID_BITMAP_FORMAT_RGBA_8888`: `Bitmap.Config.ARGB_8888`, bytes in
/// RGBA order, premultiplied.
const FORMAT_RGBA_8888: i32 = 1;
/// `ANDROID_BITMAP_RESULT_SUCCESS`.
const SUCCESS: c_int = 0;

#[link(name = "jnigraphics")]
unsafe extern "C" {
    fn AndroidBitmap_getInfo(
        env: *mut jni::sys::JNIEnv,
        bitmap: jni::sys::jobject,
        info: *mut BitmapInfo,
    ) -> c_int;
    fn AndroidBitmap_lockPixels(
        env: *mut jni::sys::JNIEnv,
        bitmap: jni::sys::jobject,
        pixels: *mut *mut c_void,
    ) -> c_int;
    fn AndroidBitmap_unlockPixels(env: *mut jni::sys::JNIEnv, bitmap: jni::sys::jobject) -> c_int;
}

/// Writes pixel buffer `data` into `bitmap`, premultiplied, each `sample` ×
/// `sample` block of the buffer one pixel of it: false (and `bitmap` left
/// as it was) when `data` is no pixel buffer or `bitmap` is not an
/// `ARGB_8888` bitmap of the buffer's size over `sample`.
pub(crate) fn fill(env: &JNIEnv<'_>, bitmap: &JObject<'_>, data: &ImageData, sample: u32) -> bool {
    let Some((width, height, rgba)) = data.rgba() else {
        return false;
    };
    let sample = sample.max(1);
    let (out_w, out_h) = ((width / sample).max(1), (height / sample).max(1));
    let raw = env.get_raw();
    let mut info = BitmapInfo::default();
    // SAFETY: `raw` is this thread's live JNIEnv and `bitmap` a live local
    // reference; `info` is writable storage of the declared layout.
    if unsafe { AndroidBitmap_getInfo(raw, bitmap.as_raw(), &mut info) } != SUCCESS
        || info.format != FORMAT_RGBA_8888
        || (info.width, info.height) != (out_w, out_h)
        || (info.stride as usize) < out_w as usize * 4
    {
        return false;
    }
    let mut pixels = std::ptr::null_mut();
    // SAFETY: as above; on success `pixels` points at the bitmap's
    // `stride * height` bytes until the unlock below.
    if unsafe { AndroidBitmap_lockPixels(raw, bitmap.as_raw(), &mut pixels) } != SUCCESS
        || pixels.is_null()
    {
        return false;
    }
    let stride = info.stride as usize;
    // SAFETY: the locked pixels are `stride * height` writable bytes that
    // nothing else touches until they are unlocked; the slice ends (with
    // `premultiply`) before that.
    let out =
        unsafe { std::slice::from_raw_parts_mut(pixels.cast::<u8>(), stride * out_h as usize) };
    nsh_core::image::premultiply(rgba, width, height, sample, out, stride);
    // SAFETY: the bitmap locked above, on the same thread.
    unsafe { AndroidBitmap_unlockPixels(raw, bitmap.as_raw()) };
    true
}
