//! Android's decoded bitmap variants share the process image budget. The
//! cache holds Java images by global reference; eviction may run on any
//! thread and only releases that reference. UI consumers share a display
//! lease until the last one (including a fading image) lets go.

use std::sync::LazyLock;

use jni::{
    JNIEnv,
    objects::{GlobalRef, JClass, JObject, JString},
    sys::{jint, jlong},
};
use nsh_core::image::{Lease, MemoryCache, budget};

static IMAGES: LazyLock<MemoryCache<String, GlobalRef>> =
    LazyLock::new(|| MemoryCache::new(budget()));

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

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Native_holdImage(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    key: JString<'_>,
    image: JObject<'_>,
    bytes: jint,
) -> jlong {
    let Ok(key) = env.get_string(&key) else {
        return 0;
    };
    let key = String::from(key);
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
