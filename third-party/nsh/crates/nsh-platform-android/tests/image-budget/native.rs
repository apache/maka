//! Test-only controls for the Android image budget instrumentation.
#![cfg(target_os = "android")]

use std::sync::LazyLock;

use nsh::jni::{
    JNIEnv,
    objects::JClass,
    sys::{jint, jlong},
};
use nsh_core::image::{MemoryCache, budget};

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_ImageBudgetRegression_setLimit(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    bytes: jint,
) {
    budget().set_limit(bytes as usize);
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_ImageBudgetRegression_used(
    _: JNIEnv<'_>,
    _: JClass<'_>,
) -> jlong {
    budget().used() as jlong
}

/// Model a drawing held in another core cache on the same budget.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_ImageBudgetRegression_cacheDrawing(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    bytes: jint,
) {
    static DRAWINGS: LazyLock<MemoryCache<(), ()>> = LazyLock::new(|| MemoryCache::new(budget()));
    drop(DRAWINGS.insert((), (), bytes as usize));
}
