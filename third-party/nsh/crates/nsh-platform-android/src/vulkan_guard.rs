//! Android bridge for [`nsh_engine::shader::VulkanGuard`].
//!
//! Reads `Build.VERSION.SDK_INT` and `Build.FINGERPRINT` once per process in
//! `Native.create`, opens the per-device state file under `files/nsh`, and—only
//! when a previous launch died before completing its first Vulkan frames on
//! Android 11+—reads `ActivityManager.getHistoricalProcessExitReasons` on a
//! short-lived background thread so normal launches do no `ActivityManager` IPC
//! and never wait on startup.

use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

use jni::{
    JNIEnv,
    errors::Result as JniResult,
    objects::{GlobalRef, JObject, JString, JValue},
};
use nsh_engine::shader::{ExitReason, PendingLookup, PreviousExit, VulkanGuard};

/// `ApplicationExitInfo.REASON_CRASH_NATIVE`.
const REASON_CRASH_NATIVE: i32 = 5;
/// Maximum number of `ApplicationExitInfo` records inspected for one PID.
const MAX_EXIT_RECORDS: i32 = 8;
/// Upper bound on protobuf tombstone bytes read from `getTraceInputStream()`.
///
/// The tombstone's `threads` map is unordered, so the crashing thread may sit
/// deep in the stream when a process has many threads.
const TRACE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Chunk size used when draining `InputStream` into Rust memory.
const READ_CHUNK_BYTES: usize = 16 * 1024;

static GUARD: OnceLock<Option<Arc<VulkanGuard>>> = OnceLock::new();

/// Initializes (once per process) and returns the shared [`VulkanGuard`].
pub(crate) fn init(
    env: &mut JNIEnv<'_>,
    view: &JObject<'_>,
    support_dir: Option<&Path>,
) -> Option<Arc<VulkanGuard>> {
    GUARD
        .get_or_init(|| init_once(env, view, support_dir))
        .clone()
}

fn init_once(
    env: &mut JNIEnv<'_>,
    view: &JObject<'_>,
    support_dir: Option<&Path>,
) -> Option<Arc<VulkanGuard>> {
    let dir = support_dir?.to_path_buf();
    let (sdk_int, fingerprint) = read_build_info(env);
    let (guard, lookup) = VulkanGuard::open(dir, fingerprint, std::process::id(), sdk_int);
    if let Some(lookup) = lookup {
        start_exit_lookup(env, view, Arc::clone(&guard), lookup);
    }
    Some(guard)
}

fn read_build_info(env: &mut JNIEnv<'_>) -> (i32, String) {
    let info = env.with_local_frame(8, |env| -> JniResult<(i32, String)> {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
            .i()?;
        let fp_obj = env
            .get_static_field("android/os/Build", "FINGERPRINT", "Ljava/lang/String;")?
            .l()?;
        let fp = if fp_obj.is_null() {
            String::new()
        } else {
            String::from(env.get_string(&JString::from(fp_obj))?)
        };
        Ok((sdk, fp))
    });
    match info {
        Ok(pair) => pair,
        Err(err) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            log::warn!("shaders: cannot read Android build fingerprint: {err}");
            (0, String::new())
        }
    }
}

fn start_exit_lookup(
    env: &mut JNIEnv<'_>,
    view: &JObject<'_>,
    guard: Arc<VulkanGuard>,
    lookup: PendingLookup,
) {
    let app_context =
        crate::context::application_context(env, view).and_then(|ctx| env.new_global_ref(ctx));
    let Ok(app_context) = app_context else {
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        guard.finish_evaluation(None);
        return;
    };
    let guard_for_thread = Arc::clone(&guard);
    let spawned = std::thread::Builder::new()
        .name("nsh-vulkan-guard".into())
        .spawn(move || {
            let exit = query_previous_exit(&app_context, lookup);
            guard_for_thread.finish_evaluation(exit);
        });
    if let Err(err) = spawned {
        log::warn!("shaders: cannot start Vulkan exit lookup thread: {err}");
        guard.finish_evaluation(None);
    }
}

fn query_previous_exit(app_context: &GlobalRef, lookup: PendingLookup) -> Option<PreviousExit> {
    let Ok(mut env) = crate::java::java().vm.attach_current_thread() else {
        return None;
    };
    let result = env.with_local_frame(16, |env| {
        read_exit_record(env, app_context.as_obj(), lookup)
    });
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    match result {
        Ok(exit) => exit,
        Err(err) => {
            log::warn!("shaders: cannot read Android ApplicationExitInfo: {err}");
            None
        }
    }
}

fn read_exit_record(
    env: &mut JNIEnv<'_>,
    context: &JObject<'_>,
    lookup: PendingLookup,
) -> JniResult<Option<PreviousExit>> {
    let package = env
        .call_method(context, "getPackageName", "()Ljava/lang/String;", &[])?
        .l()?;
    let process = env
        .call_static_method(
            "android/app/Application",
            "getProcessName",
            "()Ljava/lang/String;",
            &[],
        )?
        .l()?;
    if package.is_null() || process.is_null() {
        return Ok(None);
    }
    let uid = env
        .call_static_method("android/os/Process", "myUid", "()I", &[])?
        .i()?;
    let service = env.new_string("activity")?;
    let manager = env
        .call_method(
            context,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&service)],
        )?
        .l()?;
    if manager.is_null() {
        return Ok(None);
    }
    let Ok(target_pid) = i32::try_from(lookup.pid) else {
        return Ok(None);
    };
    let list = env
        .call_method(
            &manager,
            "getHistoricalProcessExitReasons",
            "(Ljava/lang/String;II)Ljava/util/List;",
            &[
                JValue::Object(&package),
                JValue::Int(target_pid),
                JValue::Int(MAX_EXIT_RECORDS),
            ],
        )?
        .l()?;
    if list.is_null() {
        return Ok(None);
    }
    let size = env.call_method(&list, "size", "()I", &[])?.i()?;
    for index in 0..size.min(MAX_EXIT_RECORDS) {
        let matched = env.with_local_frame(12, |env| -> JniResult<Option<PreviousExit>> {
            let info = env
                .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(index)])?
                .l()?;
            if info.is_null() {
                return Ok(None);
            }
            let pid = env.call_method(&info, "getPid", "()I", &[])?.i()?;
            if pid != target_pid {
                return Ok(None);
            }
            let real_uid = env.call_method(&info, "getRealUid", "()I", &[])?.i()?;
            if real_uid != uid {
                return Ok(None);
            }
            let info_process = env
                .call_method(&info, "getProcessName", "()Ljava/lang/String;", &[])?
                .l()?;
            let same_process = !info_process.is_null()
                && env
                    .call_method(
                        &process,
                        "equals",
                        "(Ljava/lang/Object;)Z",
                        &[JValue::Object(&info_process)],
                    )?
                    .z()?;
            if !same_process {
                return Ok(None);
            }
            let timestamp_ms = env.call_method(&info, "getTimestamp", "()J", &[])?.j()?;
            let reason_code = env.call_method(&info, "getReason", "()I", &[])?.i()?;
            let reason = if reason_code == REASON_CRASH_NATIVE {
                ExitReason::NativeCrash
            } else {
                ExitReason::Other
            };
            let trace = if reason == ExitReason::NativeCrash && lookup.needs_trace {
                read_trace(env, &info)
            } else {
                None
            };
            Ok(Some(PreviousExit {
                pid: lookup.pid,
                timestamp_ms,
                reason,
                trace,
            }))
        })?;
        if matched.is_some() {
            return Ok(matched);
        }
    }
    Ok(None)
}

fn read_trace(env: &mut JNIEnv<'_>, info: &JObject<'_>) -> Option<Vec<u8>> {
    let stream = match env.call_method(info, "getTraceInputStream", "()Ljava/io/InputStream;", &[])
    {
        Ok(val) => match val.l() {
            Ok(obj) if !obj.is_null() => obj,
            _ => return None,
        },
        Err(_) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            return None;
        }
    };
    let data = drain_stream(env, &stream);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    let _ = env.call_method(&stream, "close", "()V", &[]);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    data.ok()
}

fn drain_stream(env: &mut JNIEnv<'_>, stream: &JObject<'_>) -> JniResult<Vec<u8>> {
    let jbuf = env.new_byte_array(READ_CHUNK_BYTES as i32)?;
    let mut chunk = vec![0i8; READ_CHUNK_BYTES];
    let mut out = Vec::new();
    while out.len() < TRACE_MAX_BYTES {
        let read = env
            .call_method(stream, "read", "([B)I", &[JValue::Object(&jbuf)])?
            .i()?;
        if read <= 0 {
            break;
        }
        let take = (read as usize).min(TRACE_MAX_BYTES - out.len());
        env.get_byte_array_region(&jbuf, 0, &mut chunk[..take])?;
        out.extend(chunk[..take].iter().map(|&b| b as u8));
    }
    Ok(out)
}
