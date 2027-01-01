//! What the modules that call Android from Rust share (`speech`,
//! `location`): the application `Context`, work posted to the UI thread,
//! where Android wants its services made and called, and a future waited
//! for on a thread of its own (a permission prompt's answer).

use std::{
    future::Future,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
};

use nsh::{
    jni::{
        JNIEnv,
        objects::{JObject, JValue},
    },
    proxy::{self, Proxy},
};

/// The application `Context`.
pub(crate) fn context() -> JObject<'static> {
    // SAFETY: NSH sets the process's application context, a global
    // reference it never deletes, when the first `NshView` is made, before
    // an app's or a module's code runs.
    unsafe { JObject::from_raw(ndk_context::android_context().context().cast()) }
}

/// `Build.VERSION.SDK_INT`.
#[cfg_attr(not(any(feature = "location", feature = "speech")), allow(dead_code))]
pub(crate) fn sdk(env: &mut JNIEnv<'_>) -> nsh::jni::errors::Result<i32> {
    env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
        .i()
}

/// Runs `f` on the UI thread, after what was posted there before.
pub(crate) fn on_ui(f: impl FnOnce(&mut JNIEnv<'_>) + Send + 'static) {
    on_ui_after(0, f);
}

/// Runs `f` on the UI thread `ms` milliseconds from now: a `Runnable`
/// proxy posted to the main looper, which keeps itself until it runs.
pub(crate) fn on_ui_after(ms: i64, f: impl FnOnce(&mut JNIEnv<'_>) + Send + 'static) {
    let posted = nsh::with_env(|env| {
        let task = Arc::new(Mutex::new(Some(f)));
        let keep: Arc<Mutex<Option<Proxy>>> = Arc::default();
        let kept = keep.clone();
        let runnable = proxy::implement(env, &["java.lang.Runnable"], move |env, _, _| {
            let f = task.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(f) = f {
                f(env);
            }
            // Ran: the proxy goes.
            kept.lock().unwrap_or_else(|e| e.into_inner()).take();
            Ok(None)
        })?;
        let looper = env
            .call_static_method(
                "android/os/Looper",
                "getMainLooper",
                "()Landroid/os/Looper;",
                &[],
            )?
            .l()?;
        let handler = env.new_object(
            "android/os/Handler",
            "(Landroid/os/Looper;)V",
            &[JValue::Object(&looper)],
        )?;
        // Kept before it is posted: it may run at once on the UI thread.
        let object = env.new_local_ref(runnable.as_obj())?;
        *keep.lock().unwrap_or_else(|e| e.into_inner()) = Some(runnable);
        let posted = env
            .call_method(
                &handler,
                "postDelayed",
                "(Ljava/lang/Runnable;J)Z",
                &[JValue::Object(&object), JValue::Long(ms)],
            )
            .and_then(|posted| posted.z());
        if !matches!(posted, Ok(true)) {
            // Never runs: nothing keeps it.
            keep.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        posted
    });
    if !matches!(posted, Ok(true)) {
        log::error!("nsh-extra: nothing could be posted to the UI thread");
    }
}

/// Runs `future` to its end on this thread: the permission prompt's
/// answer, on a thread of its own.
pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        std::thread::park();
    }
}
