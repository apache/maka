/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

pub use maka_mobile_core::{
    MOBILE_SHELL_JS, engine_config, engine_config_with_bridge, mobile_bundle,
    register_space_web_scheme,
};

#[cfg(target_os = "android")]
pub extern crate nsh;

#[cfg(target_os = "android")]
mod android_app {
    use maka_mobile_core::{
        attachments::MAX_BYTES,
        bridge::HostBridge,
        media::{
            MediaBlob, MediaLoaded, MediaSelection, MediaSource, PickedFiles, StagedFile,
            check_size, error, pick_from_reader,
        },
        mobile_bundle,
        platform::{
            AttachmentPlatform, BoxFuture, MobilePlatform, install_attachment_platform,
            install_platform,
        },
        register_space_web_scheme, ui_sets,
    };
    use nsh::{
        AppView, HostChannel, Limits, SurfaceOptions, activity,
        jni::{
            JNIEnv,
            objects::{GlobalRef, JClass, JObject, JString, JValue},
            sys::{jlong, jobject},
        },
    };
    use nsh_core::{
        ImageData,
        element::{JsError, blocking},
    };
    use nsh_extra::share::{self, ShareAction, ShareRequest};
    use serde_json::json;
    use std::{
        fs,
        io::Read,
        os::{
            fd::{FromRawFd, OwnedFd},
            unix::fs::PermissionsExt,
        },
        path::{Path, PathBuf},
        sync::{
            Arc, Once, OnceLock,
            atomic::{AtomicU64, Ordering},
        },
        time::{Duration, SystemTime},
    };
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    // Ensure nsh_platform_android::JNI_OnLoad is retained in the final cdylib.
    #[used]
    static KEEP_JNI_ON_LOAD: extern "system" fn(
        nsh::jni::JavaVM,
        *mut std::ffi::c_void,
    ) -> nsh::jni::sys::jint = nsh::JNI_OnLoad;

    static APP_CONTEXT: OnceLock<GlobalRef> = OnceLock::new();
    static HOST_BRIDGE_CLASS: OnceLock<GlobalRef> = OnceLock::new();
    static SHARE_CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();
    static TMPDIR_INIT: Once = Once::new();
    static SHARE_SEQ: AtomicU64 = AtomicU64::new(1);

    const SHARE_STALE_AGE: Duration = Duration::from_secs(600);
    const MEDIA_PICK_MEMORY_BUDGET: usize = 64 * 1024 * 1024;

    struct AndroidPlatform;

    impl MobilePlatform for AndroidPlatform {}

    struct AndroidAttachmentPlatform;

    impl AttachmentPlatform for AndroidAttachmentPlatform {
        fn supports_document_preview(&self) -> bool {
            false
        }

        fn pick_files(
            &self,
            limit: u32,
            inline_bytes: usize,
        ) -> BoxFuture<Result<PickedFiles, JsError>> {
            Box::pin(pick_android_documents(limit, inline_bytes, "*/*"))
        }

        fn pick_media(
            &self,
            camera: bool,
            limit: u32,
        ) -> BoxFuture<Result<Vec<MediaSelection>, JsError>> {
            Box::pin(async move {
                if camera {
                    let photo = nsh_extra::camera::take_photo(Default::default())
                        .await
                        .map_err(|err| error(err.to_string()))?;
                    let Some(photo) = photo else {
                        return Ok(Vec::new());
                    };
                    check_size(photo.data.bytes().len() as u64)?;
                    let name = photo.name.clone();
                    let mime = photo.mime.clone();
                    let data = photo.data;
                    let (tx, rx) = oneshot::channel();
                    let _ = tx.send(Ok(MediaLoaded {
                        metadata: json!({ "name": name }),
                        source: MediaSource::Photo(MediaBlob { data, mime }),
                    }));
                    return Ok(vec![MediaSelection {
                        original: None,
                        on_drop: None,
                        video: false,
                        name: photo.name,
                        loaded: Some(rx),
                    }]);
                }
                pick_android_media(limit).await
            })
        }

        fn present_staged(
            &self,
            file: Arc<StagedFile>,
            _mime: &'static str,
            name: String,
            _cancel: CancellationToken,
        ) -> BoxFuture<Result<(), JsError>> {
            Box::pin(async move {
                let path = persist_staged_for_share(file, name).await?;
                share::show(ShareRequest::new().file(path))
                    .await
                    .map(drop)
                    .map_err(|err| error(err.to_string()))
            })
        }

        fn share_blob(&self, blob: ImageData, name: String) -> BoxFuture<Result<(), JsError>> {
            Box::pin(async move {
                let path = persist_bytes_for_share(name, blob.bytes().to_vec()).await?;
                share::show(ShareRequest::new().file(path))
                    .await
                    .map(drop)
                    .map_err(|err| error(err.to_string()))
            })
        }

        fn share_staged(&self, file: Arc<StagedFile>) -> BoxFuture<Result<(), JsError>> {
            Box::pin(async move {
                let name = file
                    .path()
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("attachment.bin")
                    .to_owned();
                let path = persist_staged_for_share(file, name).await?;
                share::show(ShareRequest::new().file(path))
                    .await
                    .map(drop)
                    .map_err(|err| error(err.to_string()))
            })
        }

        fn export_text_file(
            &self,
            name: &'static str,
            text: String,
        ) -> BoxFuture<Result<bool, JsError>> {
            Box::pin(async move {
                let path = persist_bytes_for_share(name.to_owned(), text.into_bytes()).await?;
                let outcome = share::show(ShareRequest::new().file(path))
                    .await
                    .map_err(|err| error(err.to_string()))?;
                Ok(outcome.action == ShareAction::Shared)
            })
        }
    }

    fn sanitize_share_name(name: &str) -> String {
        let base = Path::new(name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("attachment.bin");
        if base.is_empty()
            || base == "."
            || base == ".."
            || base.contains(['\\', ':', '/'])
            || base.chars().any(char::is_control)
        {
            "attachment.bin".to_owned()
        } else {
            base.to_owned()
        }
    }

    fn prune_stale_share_files(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let path = entry.path();
            let stale = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= SHARE_STALE_AGE);
            if stale {
                let _ = if path.is_dir() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
            }
        }
    }

    fn alloc_share_path(name: &str) -> Result<PathBuf, JsError> {
        let root = SHARE_CACHE_DIR
            .get()
            .ok_or_else(|| error("Android share cache directory is unavailable"))?;
        fs::create_dir_all(root).map_err(error)?;
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
        prune_stale_share_files(root);
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = SHARE_SEQ.fetch_add(1, Ordering::Relaxed);
        let subdir = root.join(format!("share-{stamp}-{seq}"));
        fs::create_dir_all(&subdir).map_err(error)?;
        let _ = fs::set_permissions(&subdir, fs::Permissions::from_mode(0o700));
        Ok(subdir.join(sanitize_share_name(name)))
    }

    async fn persist_bytes_for_share(name: String, bytes: Vec<u8>) -> Result<PathBuf, JsError> {
        blocking(move || {
            let path = alloc_share_path(&name)?;
            fs::write(&path, bytes).map_err(error)?;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            Ok::<_, JsError>(path)
        })
        .await
        .map_err(error)?
    }

    async fn persist_staged_for_share(
        file: Arc<StagedFile>,
        name: String,
    ) -> Result<PathBuf, JsError> {
        blocking(move || {
            let path = alloc_share_path(&name)?;
            fs::copy(file.path(), &path).map_err(error)?;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            Ok::<_, JsError>(path)
        })
        .await
        .map_err(error)?
    }

    async fn start_open_document(
        limit: u32,
        mime_filter: &'static str,
    ) -> Result<Option<GlobalRef>, JsError> {
        let pending = nsh::with_env(|env| {
            let action = env.new_string("android.intent.action.OPEN_DOCUMENT")?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&action)],
            )?;
            let cat = env.new_string("android.intent.category.OPENABLE")?;
            env.call_method(
                &intent,
                "addCategory",
                "(Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&cat)],
            )?;
            let mime = env.new_string(mime_filter)?;
            env.call_method(
                &intent,
                "setType",
                "(Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&mime)],
            )?;
            if limit > 1 {
                let extra = env.new_string("android.intent.extra.ALLOW_MULTIPLE")?;
                env.call_method(
                    &intent,
                    "putExtra",
                    "(Ljava/lang/String;Z)Landroid/content/Intent;",
                    &[JValue::Object(&extra), JValue::Bool(1)],
                )?;
            }
            let fut: std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<activity::ActivityResult, activity::ActivityError>,
                        > + Send
                        + 'static,
                >,
            > = Box::pin(activity::start_for_result(env, &intent));
            Ok(fut)
        })
        .map_err(|err| error(format!("Document picker unavailable: {err}")))?;

        let result = pending
            .await
            .map_err(|err| error(format!("Document picker unavailable: {err}")))?;
        if result.code != activity::RESULT_OK {
            return Ok(None);
        }
        Ok(result.data)
    }

    fn extract_result_uris(intent: &GlobalRef, limit: usize) -> Result<Vec<GlobalRef>, JsError> {
        nsh::with_env(|env| {
            let mut uris = Vec::new();
            let clip = env
                .call_method(
                    intent.as_obj(),
                    "getClipData",
                    "()Landroid/content/ClipData;",
                    &[],
                )?
                .l()?;
            if !clip.is_null() {
                let count = env.call_method(&clip, "getItemCount", "()I", &[])?.i()?;
                if count as usize > limit {
                    return Ok(Err(
                        error("Too many files selected").with_code("batch_limit")
                    ));
                }
                for i in 0..count {
                    let item = env
                        .call_method(
                            &clip,
                            "getItemAt",
                            "(I)Landroid/content/ClipData$Item;",
                            &[JValue::Int(i)],
                        )?
                        .l()?;
                    let uri = env
                        .call_method(&item, "getUri", "()Landroid/net/Uri;", &[])?
                        .l()?;
                    if !uri.is_null() {
                        uris.push(env.new_global_ref(uri)?);
                    }
                }
            } else {
                let uri = env
                    .call_method(intent.as_obj(), "getData", "()Landroid/net/Uri;", &[])?
                    .l()?;
                if !uri.is_null() {
                    uris.push(env.new_global_ref(uri)?);
                }
            }
            Ok(Ok(uris))
        })
        .map_err(|err| error(format!("Inspect picked URIs failed: {err}")))?
    }

    fn open_uri_file(uri: &GlobalRef) -> Result<(String, fs::File), JsError> {
        let app_ctx = APP_CONTEXT
            .get()
            .ok_or_else(|| error("Android application context is unavailable"))?;
        nsh::with_env(|env| {
            let resolver = env
                .call_method(
                    app_ctx.as_obj(),
                    "getContentResolver",
                    "()Landroid/content/ContentResolver;",
                    &[],
                )?
                .l()?;
            if resolver.is_null() {
                return Ok(Err(error("Android ContentResolver is unavailable")));
            }
            let name = query_display_name(env, &resolver, uri.as_obj())?
                .unwrap_or_else(|| "attachment.bin".to_owned());
            let mode = env.new_string("r")?;
            let pfd = env
                .call_method(
                    &resolver,
                    "openFileDescriptor",
                    "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
                    &[
                        JValue::Object(uri.as_obj()),
                        JValue::Object(&JObject::from(mode)),
                    ],
                )?
                .l()?;
            if pfd.is_null() {
                return Ok(Err(error("Could not open selected file")));
            }
            let raw_fd = env.call_method(&pfd, "detachFd", "()I", &[])?.i()?;
            if raw_fd < 0 {
                return Ok(Err(error("Invalid file descriptor from ContentResolver")));
            }
            // SAFETY: detachFd transfers ownership of the descriptor to Rust.
            let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            Ok(Ok((name, fs::File::from(owned))))
        })
        .map_err(|err| error(format!("Open picked file failed: {err}")))?
    }

    async fn pick_android_documents(
        limit: u32,
        mut inline_left: usize,
        mime_filter: &'static str,
    ) -> Result<PickedFiles, JsError> {
        if !(1..=nsh_core::picker::MAX_PICKED).contains(&limit) {
            return Err(error("Invalid file selection limit"));
        }
        let Some(data) = start_open_document(limit, mime_filter).await? else {
            return Ok(PickedFiles(Vec::new()));
        };
        blocking(move || {
            let uris = extract_result_uris(&data, limit as usize)?;
            let mut out = Vec::with_capacity(uris.len());
            for uri in uris {
                let (name, mut file) = open_uri_file(&uri)?;
                out.push(pick_from_reader(name, &mut file, &mut inline_left)?);
            }
            Ok::<_, JsError>(PickedFiles(out))
        })
        .await
        .map_err(error)?
    }

    async fn pick_android_media(limit: u32) -> Result<Vec<MediaSelection>, JsError> {
        if !(1..=nsh_core::picker::MAX_PICKED).contains(&limit) {
            return Err(error("Invalid media selection limit"));
        }
        let Some(data) = start_open_document(limit, "image/*").await? else {
            return Ok(Vec::new());
        };
        blocking(move || {
            let uris = extract_result_uris(&data, limit as usize)?;
            let mut selections = Vec::with_capacity(uris.len());
            let mut budget_left = MEDIA_PICK_MEMORY_BUDGET;
            for uri in uris {
                if budget_left == 0 {
                    return Err(error("Not enough attachment memory").with_code("memory"));
                }
                let (name, mut file) = open_uri_file(&uri)?;
                let read_cap = MAX_BYTES.min(budget_left);
                let mut bytes = Vec::new();
                file.by_ref()
                    .take((read_cap as u64).saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(error)?;
                if bytes.len() > MAX_BYTES {
                    return Err(error("Media exceeds upload limit").with_code("too_large"));
                }
                if bytes.len() > budget_left {
                    return Err(error("Not enough attachment memory").with_code("memory"));
                }
                check_size(bytes.len() as u64)?;
                budget_left -= bytes.len();
                let mime = nsh_core::picker::mime_for_file(&name, &bytes).to_owned();
                let (tx, rx) = oneshot::channel();
                let _ = tx.send(Ok(MediaLoaded {
                    metadata: json!({ "name": name }),
                    source: MediaSource::Photo(MediaBlob {
                        data: ImageData::new(bytes),
                        mime,
                    }),
                }));
                selections.push(MediaSelection {
                    original: None,
                    on_drop: None,
                    video: false,
                    name,
                    loaded: Some(rx),
                });
            }
            Ok::<_, JsError>(selections)
        })
        .await
        .map_err(error)?
    }

    fn query_display_name(
        env: &mut JNIEnv<'_>,
        resolver: &JObject<'_>,
        uri: &JObject<'_>,
    ) -> nsh::jni::errors::Result<Option<String>> {
        let Some(bridge_class) = HOST_BRIDGE_CLASS.get() else {
            return Ok(None);
        };
        let class: &JClass<'_> = bridge_class.as_obj().into();
        let name: JString<'_> = env
            .call_static_method(
                class,
                "queryDisplayName",
                "(Landroid/content/ContentResolver;Landroid/net/Uri;)Ljava/lang/String;",
                &[JValue::Object(resolver), JValue::Object(uri)],
            )?
            .l()?
            .into();
        if name.is_null() {
            return Ok(None);
        }
        let text = String::from(env.get_string(&name)?);
        Ok((!text.is_empty()).then_some(text))
    }

    struct AndroidShell {
        app_view: AppView,
        _bridge: Option<HostBridge>,
        _runtime: tokio::runtime::Runtime,
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_longbridge_nsh_MakaHostBridge_nativeCreate(
        mut env: JNIEnv<'_>,
        bridge_class: JClass<'_>,
        context: JObject<'_>,
        files_dir: JString<'_>,
        cache_dir: JString<'_>,
        pair_uri: JString<'_>,
    ) -> jlong {
        let files_dir = match env.get_string(&files_dir) {
            Ok(s) => PathBuf::from(String::from(s)),
            Err(err) => {
                log::error!("maka-android: invalid filesDir: {err}");
                return 0;
            }
        };
        if let Ok(global_class) = env.new_global_ref(&bridge_class) {
            let _ = HOST_BRIDGE_CLASS.set(global_class);
        }
        if let Ok(app_ctx) = env
            .call_method(
                &context,
                "getApplicationContext",
                "()Landroid/content/Context;",
                &[],
            )
            .and_then(|v| v.l())
        {
            if !app_ctx.is_null() {
                if let Ok(global) = env.new_global_ref(app_ctx) {
                    let _ = APP_CONTEXT.set(global);
                }
            }
        }
        if let Ok(cache) = env.get_string(&cache_dir) {
            let cache_root = PathBuf::from(String::from(cache));
            let tmp = cache_root.join("tmp");
            let share_dir = cache_root.join("maka-share");
            let _ = fs::create_dir_all(&tmp);
            let _ = fs::create_dir_all(&share_dir);
            let _ = fs::set_permissions(&share_dir, fs::Permissions::from_mode(0o700));
            prune_stale_share_files(&share_dir);
            let _ = SHARE_CACHE_DIR.set(share_dir);
            TMPDIR_INIT.call_once(|| {
                // SAFETY: called once on the UI thread before spawning the Tokio runtime.
                unsafe {
                    std::env::set_var("TMPDIR", &tmp);
                }
            });
        }
        let pair_uri = if !pair_uri.is_null() {
            env.get_string(&pair_uri).ok().map(String::from)
        } else {
            None
        };

        install_platform(Arc::new(AndroidPlatform));
        install_attachment_platform(Arc::new(AndroidAttachmentPlatform));
        register_space_web_scheme();

        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                log::error!("maka-android: failed to start tokio runtime: {err}");
                return 0;
            }
        };

        let support_dir = files_dir.join("Maka");
        let host = HostChannel::new();

        // Install base UI sets before creating NshView.
        nsh::set_ui_sets(ui_sets(None, None));

        // Create AppView FIRST so Native_create initializes ndk-context and
        // rustls-platform-verifier before HostBridge/iroh touches TLS.
        let mut options = SurfaceOptions::default();
        options.limits = Limits::standalone();
        options.runtime = Some(runtime.handle().clone());
        options.support_dir = Some(support_dir.clone());
        options.host = host.clone();

        let app_view = match AppView::new(&mut env, &context, options) {
            Ok(view) => view,
            Err(err) => {
                log::error!("maka-android: AppView::new failed: {err}");
                return 0;
            }
        };

        let bridge = match runtime.block_on(HostBridge::attach(
            host.clone(),
            support_dir.clone(),
            runtime.handle().clone(),
        )) {
            Ok(bridge) => {
                if let Some(uri) = pair_uri {
                    bridge.queue_launch_uri(uri);
                }
                nsh::set_ui_sets(ui_sets(Some(&bridge), None));
                Some(bridge)
            }
            Err(cause) => {
                log::error!("maka-android: HostBridge::attach failed: {cause}");
                host.handle("ios.bootstrap", move |call| call.reject(cause.clone()));
                None
            }
        };

        app_view.load(mobile_bundle());

        let boxed = Box::new(AndroidShell {
            app_view,
            _bridge: bridge,
            _runtime: runtime,
        });
        Box::into_raw(boxed) as jlong
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_longbridge_nsh_MakaHostBridge_nativeView(
        env: JNIEnv<'_>,
        _: JClass<'_>,
        handle: jlong,
    ) -> jobject {
        if handle == 0 {
            return std::ptr::null_mut();
        }
        // SAFETY: handle comes from nativeCreate and stays alive until nativeDestroy.
        let shell = unsafe { &*(handle as *const AndroidShell) };
        env.new_local_ref(shell.app_view.view().as_obj())
            .map(|local| local.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_longbridge_nsh_MakaHostBridge_nativeDestroy(
        _: JNIEnv<'_>,
        _: JClass<'_>,
        handle: jlong,
    ) {
        if handle == 0 {
            return;
        }
        // Unbind any host-attached UI sets before dropping the Bridge and runtime.
        nsh::set_ui_sets(ui_sets(None, None));
        // SAFETY: handle comes from nativeCreate and is destroyed once.
        let shell = unsafe { Box::from_raw(handle as *mut AndroidShell) };
        drop(shell);
    }
}
