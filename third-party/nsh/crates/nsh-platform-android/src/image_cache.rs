//! Android's decoded bitmap variants share the process image budget. The
//! cache holds Java images by global reference; eviction may run on any
//! thread and only releases that reference. UI consumers share a display
//! lease until the last one (including a fading image) lets go.
//!
//! A pixel buffer's (`ImageSrc::rgba`) bitmaps are kept as any image's, so
//! a view shown again (a tab switched back to) finds them, and leave when
//! the buffer's last source goes ([`forget_pixels`]): its URI is its own,
//! so nothing asks for them again, and a stream of frames does not push the
//! other images out.

use std::sync::{LazyLock, Mutex};

use jni::{
    JNIEnv,
    objects::{GlobalRef, JClass, JObject, JString},
    sys::{jint, jlong},
};
use nsh_core::image::{Lease, MemoryCache, budget};

static IMAGES: LazyLock<MemoryCache<String, GlobalRef>> =
    LazyLock::new(|| MemoryCache::new(budget()));

/// The keys of [`IMAGES`] that pixel buffers' bitmaps were kept under, by
/// the buffer's URI. Changed on the UI thread only, as views take and
/// release images there.
static PIXEL_KEYS: LazyLock<Mutex<rustc_hash::FxHashMap<String, Vec<String>>>> =
    LazyLock::new(Mutex::default);

/// The keys of [`IMAGES`] that images of extensions (`asset:/ext/…`) were
/// kept under. An upgraded extension's have the URIs of the old one's.
static EXTENSION_KEYS: LazyLock<Mutex<rustc_hash::FxHashSet<String>>> =
    LazyLock::new(Mutex::default);

/// Drops the bitmaps of extensions' images, also those a view shows (it
/// keeps its own reference), so the next view reads the file again.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_forgetExtensionImages(
    _: JNIEnv<'_>,
    _: JClass<'_>,
) {
    let keys = std::mem::take(&mut *EXTENSION_KEYS.lock().unwrap_or_else(|e| e.into_inner()));
    for key in keys {
        IMAGES.remove(&key);
    }
}

/// Drops the bitmaps of pixel buffer `uri`, whose last source went. On the
/// UI thread, once the batch that let go of its views was applied.
pub(crate) fn forget_pixels(uri: &str) {
    let keys = PIXEL_KEYS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(uri);
    for key in keys.into_iter().flatten() {
        IMAGES.remove(&key);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_cachedImage<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    key: JString<'local>,
) -> JObject<'local> {
    let Ok(key) = env.get_string(&key) else {
        return JObject::null();
    };
    let Some((image, _lease)) = IMAGES.get(&String::from(key)) else {
        return JObject::null();
    };
    env.new_local_ref(image.as_obj()).unwrap_or_default()
}

/// `Native.holdImage(key, pixels, image, bytes)`: keeps `image` as `key`'s
/// entry (or leases the one there); `pixels` is the URI of the pixel buffer
/// it shows, or null.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_holdImage(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    key: JString<'_>,
    pixels: JString<'_>,
    image: JObject<'_>,
    bytes: jint,
) -> jlong {
    let Ok(key) = env.get_string(&key) else {
        return 0;
    };
    let key = String::from(key);
    if !pixels.is_null() {
        let Ok(uri) = env.get_string(&pixels) else {
            return 0;
        };
        let mut keys = PIXEL_KEYS.lock().unwrap_or_else(|e| e.into_inner());
        let keys = keys.entry(String::from(uri)).or_default();
        if !keys.contains(&key) {
            keys.push(key.clone());
        }
    }
    // `Images.key`: the size asked for, then the URI.
    if key.contains("@asset:/ext/") {
        EXTENSION_KEYS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
    }
    // Loads finish and views take their references on Android's UI thread.
    // A second surface finishing the same decode uses the first one's image.
    let lease = if let Some((_, lease)) = IMAGES.get(&key) {
        lease
    } else {
        let Ok(image) = env.new_global_ref(image) else {
            return 0;
        };
        IMAGES.insert(key, image, bytes as usize)
    };
    Box::into_raw(Box::new(lease)) as jlong
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_releaseImage(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    // SAFETY: Images.Image passes its non-zero holdImage handle once, when
    // the last UI owner releases it, and clears it before the call.
    drop(unsafe { Box::from_raw(handle as *mut Lease) });
}
