//! Cached Java classes and method ids.
//!
//! Classes are looked up once in `JNI_OnLoad`: threads created by Rust (the
//! engine thread) only see the system class loader, which cannot find the
//! app's classes.

use std::sync::OnceLock;

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JMethodID, JStaticMethodID},
};

/// Everything Rust calls in Java.
pub(crate) struct Java {
    pub(crate) vm: JavaVM,
    /// `com.longbridge.nsh.TextLayouts`: text typesetting (engine thread).
    pub(crate) text: GlobalRef,
    pub(crate) text_prepare: JStaticMethodID,
    pub(crate) text_measure: JStaticMethodID,
    pub(crate) text_layout: JStaticMethodID,
    pub(crate) text_lines: JStaticMethodID,
    pub(crate) text_attachments: JStaticMethodID,
    pub(crate) text_hit_test: JStaticMethodID,
    pub(crate) text_caret_rect: JStaticMethodID,
    pub(crate) text_range_rects: JStaticMethodID,
    pub(crate) text_register_font: JStaticMethodID,
    pub(crate) text_word_at: JStaticMethodID,
    /// `com.longbridge.nsh.Net`: HTTP (any thread).
    pub(crate) net: GlobalRef,
    pub(crate) net_fetch: JStaticMethodID,
    pub(crate) net_send: JStaticMethodID,
    pub(crate) net_finish: JStaticMethodID,
    pub(crate) net_pause: JStaticMethodID,
    pub(crate) net_cancel: JStaticMethodID,
    /// `com.longbridge.nsh.Permissions`: runtime permissions (any thread;
    /// a request asks on the UI thread).
    pub(crate) permissions: GlobalRef,
    pub(crate) permissions_states: JStaticMethodID,
    pub(crate) permissions_request: JStaticMethodID,
    /// `com.longbridge.nsh.Activities`: activities started for a result
    /// (any thread; they start on the UI thread).
    pub(crate) activities: GlobalRef,
    pub(crate) activities_start: JStaticMethodID,
    pub(crate) activities_can_start: JStaticMethodID,
    pub(crate) activities_output_file: JStaticMethodID,
    pub(crate) activities_content_uri: JStaticMethodID,
    /// `com.longbridge.nsh.Picker`: the decoding and encoding of the
    /// picker's image preparation (any thread).
    pub(crate) picker: GlobalRef,
    pub(crate) picker_probe: JStaticMethodID,
    pub(crate) picker_encode: JStaticMethodID,
    /// `com.longbridge.nsh.NativeProxy`: Java interfaces implemented in
    /// Rust ([`crate::proxy`]; any thread).
    pub(crate) proxy: GlobalRef,
    pub(crate) proxy_create: JStaticMethodID,
    /// `com.longbridge.nsh.NativeReceiver`: broadcasts received in Rust
    /// ([`crate::receiver`]; any thread).
    pub(crate) receiver: GlobalRef,
    pub(crate) receiver_register: JStaticMethodID,
    pub(crate) receiver_unregister: JStaticMethodID,
    /// `com.longbridge.nsh.Updater`: Android APK self-update bridge
    /// ([`crate::updater`]; any thread).
    #[cfg(feature = "updater")]
    pub(crate) updater: GlobalRef,
    #[cfg(feature = "updater")]
    pub(crate) updater_can_install: JStaticMethodID,
    #[cfg(feature = "updater")]
    pub(crate) updater_staging_dir: JStaticMethodID,
    #[cfg(feature = "updater")]
    pub(crate) updater_install_apk: JStaticMethodID,
    /// `com.longbridge.nsh.NshView`: its class and the constructor of a Rust
    /// `AppView`'s, then its instance methods.
    pub(crate) view: GlobalRef,
    pub(crate) view_new: JMethodID,
    pub(crate) view_submit: JMethodID,
    pub(crate) view_report_error: JMethodID,
    pub(crate) view_read_asset: JMethodID,
    pub(crate) view_request_frame: JMethodID,
    /// `runMainThreadTasks()`: posts `Native.runMainThreadTasks` to the UI
    /// thread, after the batches before it.
    pub(crate) view_run_main_thread_tasks: JMethodID,
    /// `keyboardSettled()`: posts the keyboard's settling to the UI thread,
    /// after the batches before it.
    pub(crate) view_keyboard_settled: JMethodID,
    /// `nativeView(int)`: the view of a node, or null (UI thread;
    /// [`crate::native_view`]).
    pub(crate) view_native_view: JMethodID,
    /// `presentingActivity()`: the activity the view shows in, or null
    /// (UI thread; [`crate::presenting_activity`]).
    pub(crate) view_presenting_activity: JMethodID,
    /// `shaderFrame(int, ByteBuffer, int, int, boolean, float)`: a shader
    /// view's new frame, whether it replaces the view's children and the
    /// pixels it overflows by (UI thread).
    pub(crate) view_shader_frame: JMethodID,
    /// `shadersInSight(int[])`: which of these shader views can be seen
    /// (UI thread).
    pub(crate) view_shaders_in_sight: JMethodID,
    /// `gpuReady()`: asks for a frame on the UI thread, for a GPU view's
    /// renderer that has frames or events while none is asked for (any
    /// thread; [`crate::gpu`]).
    pub(crate) view_gpu_ready: JMethodID,
    pub(crate) view_app_stopped: JMethodID,
    pub(crate) view_host_message: JMethodID,
    pub(crate) view_open_url_message: JMethodID,
    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    pub(crate) view_dev_status: JMethodID,
    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    pub(crate) view_dev_error: JMethodID,
    /// `com.longbridge.nsh.TestAgent`: the test agent's platform part
    /// (any thread; it does its work on the UI thread).
    #[cfg(feature = "dev")]
    pub(crate) test_agent: GlobalRef,
}

static JAVA: OnceLock<Java> = OnceLock::new();

/// The cached classes; panics before `JNI_OnLoad`.
pub(crate) fn java() -> &'static Java {
    JAVA.get()
        .expect("libnsh loaded through System.loadLibrary")
}

pub(crate) fn init(vm: JavaVM) -> jni::errors::Result<()> {
    let mut env = vm.get_env()?;
    let class = |env: &mut JNIEnv<'_>, name: &str| -> jni::errors::Result<GlobalRef> {
        let class = env.find_class(name)?;
        env.new_global_ref(class)
    };
    let text = class(&mut env, "com/longbridge/nsh/TextLayouts")?;
    let net = class(&mut env, "com/longbridge/nsh/Net")?;
    let view = class(&mut env, "com/longbridge/nsh/NshView")?;
    let permissions = class(&mut env, "com/longbridge/nsh/Permissions")?;
    let text_class: &JClass<'_> = text.as_obj().into();
    let net_class: &JClass<'_> = net.as_obj().into();
    let permissions_class: &JClass<'_> = permissions.as_obj().into();
    let activities = class(&mut env, "com/longbridge/nsh/Activities")?;
    let activities_class: &JClass<'_> = activities.as_obj().into();
    let picker = class(&mut env, "com/longbridge/nsh/Picker")?;
    let picker_class: &JClass<'_> = picker.as_obj().into();
    let proxy = class(&mut env, "com/longbridge/nsh/NativeProxy")?;
    let proxy_class: &JClass<'_> = proxy.as_obj().into();
    let receiver = class(&mut env, "com/longbridge/nsh/NativeReceiver")?;
    let receiver_class: &JClass<'_> = receiver.as_obj().into();
    #[cfg(feature = "updater")]
    let updater = class(&mut env, "com/longbridge/nsh/Updater")?;
    #[cfg(feature = "updater")]
    let updater_class: &JClass<'_> = updater.as_obj().into();
    let view_class: &JClass<'_> = view.as_obj().into();
    let java = Java {
        text_prepare: env.get_static_method_id(
            text_class,
            "prepare",
            "(Ljava/lang/String;[I[F[Ljava/lang/String;IIIFFIFFF[FLjava/lang/String;IZFF)Ljava/lang/Object;",
        )?,
        text_measure: env.get_static_method_id(text_class, "measure", "(Ljava/lang/Object;F)J")?,
        text_layout: env.get_static_method_id(
            text_class,
            "layout",
            "(Ljava/lang/Object;FF)Ljava/lang/Object;",
        )?,
        text_lines: env.get_static_method_id(text_class, "lines", "(Ljava/lang/Object;F)[F")?,
        text_attachments: env.get_static_method_id(
            text_class,
            "attachments",
            "(Ljava/lang/Object;F)[F",
        )?,
        text_hit_test: env.get_static_method_id(
            text_class,
            "hitTest",
            "(Ljava/lang/Object;FFF)J",
        )?,
        text_caret_rect: env.get_static_method_id(
            text_class,
            "caretRect",
            "(Ljava/lang/Object;IZF)[F",
        )?,
        text_range_rects: env.get_static_method_id(
            text_class,
            "rangeRects",
            "(Ljava/lang/Object;IIF)[F",
        )?,
        text_register_font: env.get_static_method_id(
            text_class,
            "registerFont",
            "(Ljava/lang/String;[BIIZ)Ljava/lang/String;",
        )?,
        text_word_at: env.get_static_method_id(text_class, "wordAt", "(Ljava/lang/String;I)J")?,
        net_fetch: env.get_static_method_id(
            net_class,
            "fetch",
            "(JLjava/lang/String;Ljava/lang/String;[Ljava/lang/String;[BZZ)V",
        )?,
        net_send: env.get_static_method_id(net_class, "send", "(J[B)V")?,
        net_finish: env.get_static_method_id(net_class, "finish", "(J)V")?,
        net_pause: env.get_static_method_id(net_class, "pause", "(JZ)V")?,
        net_cancel: env.get_static_method_id(net_class, "cancel", "(J)V")?,
        permissions_states: env.get_static_method_id(
            permissions_class,
            "states",
            "([Ljava/lang/String;)[Ljava/lang/String;",
        )?,
        permissions_request: env.get_static_method_id(
            permissions_class,
            "request",
            "([Ljava/lang/String;J)V",
        )?,
        activities_start: env.get_static_method_id(
            activities_class,
            "start",
            "(Landroid/content/Intent;J)V",
        )?,
        activities_can_start: env.get_static_method_id(
            activities_class,
            "canStart",
            "(Landroid/content/Intent;)Z",
        )?,
        activities_output_file: env.get_static_method_id(
            activities_class,
            "outputFile",
            "(Ljava/lang/String;)[Ljava/lang/Object;",
        )?,
        activities_content_uri: env.get_static_method_id(
            activities_class,
            "contentUri",
            "(Ljava/lang/String;)[Ljava/lang/Object;",
        )?,
        picker_probe: env.get_static_method_id(picker_class, "probe", "([B)[Ljava/lang/Object;")?,
        picker_encode: env.get_static_method_id(
            picker_class,
            "encode",
            "([BIIIZF)[Ljava/lang/Object;",
        )?,
        proxy_create: env.get_static_method_id(
            proxy_class,
            "create",
            "([Ljava/lang/String;J)Ljava/lang/Object;",
        )?,
        receiver_register: env.get_static_method_id(
            receiver_class,
            "register",
            "(Ljava/lang/String;J)Ljava/lang/Object;",
        )?,
        receiver_unregister: env.get_static_method_id(
            receiver_class,
            "unregister",
            "(Ljava/lang/Object;)V",
        )?,
        #[cfg(feature = "updater")]
        updater_can_install: env.get_static_method_id(updater_class, "canInstall", "([B)Z")?,
        #[cfg(feature = "updater")]
        updater_staging_dir: env.get_static_method_id(
            updater_class,
            "stagingDir",
            "()Ljava/lang/String;",
        )?,
        #[cfg(feature = "updater")]
        updater_install_apk: env.get_static_method_id(
            updater_class,
            "installApk",
            "(Ljava/lang/String;J)V",
        )?,
        view: view.clone(),
        view_new: env.get_method_id(view_class, "<init>", "(Landroid/content/Context;J)V")?,
        view_submit: env.get_method_id(view_class, "submit", "([B[Ljava/lang/Object;J)V")?,
        view_report_error: env.get_method_id(
            view_class,
            "reportError",
            "(ILjava/lang/String;Ljava/lang/String;)V",
        )?,
        view_read_asset: env.get_method_id(view_class, "readAsset", "(Ljava/lang/String;)[B")?,
        view_request_frame: env.get_method_id(view_class, "requestJsFrame", "()V")?,
        view_run_main_thread_tasks: env.get_method_id(view_class, "runMainThreadTasks", "()V")?,
        view_keyboard_settled: env.get_method_id(view_class, "keyboardSettled", "()V")?,
        view_native_view: env.get_method_id(view_class, "nativeView", "(I)Landroid/view/View;")?,
        view_presenting_activity: env.get_method_id(
            view_class,
            "presentingActivity",
            "()Landroid/app/Activity;",
        )?,
        view_shader_frame: env.get_method_id(
            view_class,
            "shaderFrame",
            "(ILjava/nio/ByteBuffer;IIZF)V",
        )?,
        view_shaders_in_sight: env.get_method_id(view_class, "shadersInSight", "([I)[Z")?,
        view_gpu_ready: env.get_method_id(view_class, "gpuReady", "()V")?,
        view_app_stopped: env.get_method_id(view_class, "appStopped", "()V")?,
        view_host_message: env.get_method_id(
            view_class,
            "hostMessage",
            "(Ljava/lang/String;Ljava/lang/String;J)V",
        )?,
        view_open_url_message: env.get_method_id(
            view_class,
            "openUrlMessage",
            "(Ljava/lang/String;J)V",
        )?,
        view_dev_status: env.get_method_id(view_class, "devStatus", "(Ljava/lang/String;)V")?,
        view_dev_error: env.get_method_id(
            view_class,
            "devError",
            "(Ljava/lang/String;Ljava/lang/String;Z)V",
        )?,
        #[cfg(feature = "dev")]
        test_agent: class(&mut env, "com/longbridge/nsh/TestAgent")?,
        text,
        net,
        permissions,
        activities,
        picker,
        proxy,
        receiver,
        #[cfg(feature = "updater")]
        updater,
        vm,
    };
    let _ = JAVA.set(java);
    Ok(())
}

/// Runs `f` with the JNI env of the current thread (attaching it for good:
/// the engine thread calls into Java all the time), inside a local frame so
/// local references never pile up on long-lived native threads.
pub(crate) fn with_env<R: Default>(f: impl FnOnce(&mut JNIEnv<'_>) -> jni::errors::Result<R>) -> R {
    try_with_env(f).unwrap_or_else(|err| {
        log::error!("JNI call failed: {err}");
        R::default()
    })
}

/// Runs `f` with the current thread's JNI env (attaching the thread to the
/// VM for good), inside a local frame: its result, or why it failed
/// (`Err(jni::errors::Error::NullPtr(_))` before `JNI_OnLoad` succeeds or if
/// JNI setup failed). A Java exception is described to the log and cleared,
/// so later calls work.
pub(crate) fn try_with_env<R>(
    f: impl FnOnce(&mut JNIEnv<'_>) -> jni::errors::Result<R>,
) -> jni::errors::Result<R> {
    let Some(java) = JAVA.get() else {
        return Err(jni::errors::Error::NullPtr("nsh JNI state not initialized"));
    };
    let mut env = java.vm.attach_current_thread_permanently()?;
    let result = env.with_local_frame(32, |env| f(env));
    // Whatever `f` returned: a call that failed and was mapped to `Ok` by
    // the caller still leaves its exception pending on this thread.
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_with_env_returns_error_before_init() {
        let err = try_with_env(|_| Ok(())).unwrap_err();
        assert!(matches!(err, jni::errors::Error::NullPtr(_)));
        let err = crate::with_env(|_| Ok(())).unwrap_err();
        assert!(matches!(err, jni::errors::Error::NullPtr(_)));
    }
}
