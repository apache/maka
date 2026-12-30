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

//! Linux desktop microphone enumeration and 16 kHz mono PCM capture.
//!
//! Dynamically loads `libpulse.so.0` (PulseAudio / PipeWire-pulse) via `dlopen` as the
//! primary backend and falls back to `libasound.so.2` (ALSA) when no PulseAudio-compatible
//! sound server is available.

use super::pcm::Pcm;
use std::collections::HashSet;

const FAILED: &str = "dictation.error.microphone_start_failed";
const MISSING: &str = "dictation.error.selected_microphone_unavailable";
const NO_MIC: &str = "dictation.error.no_microphone";
const PERMISSION_DENIED: &str = "dictation.error.microphone_permission_denied";
const IN_USE: &str = "dictation.error.microphone_in_use";

const PA_PREFIX: &str = "pa:";
const ALSA_PREFIX: &str = "alsa:";
const PA_INVALID_INDEX: u32 = u32::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CaptureDevice {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureError {
    PermissionDenied,
    NoMicrophone,
    SelectedUnavailable,
    InUse,
    StartFailed,
    BackendUnavailable,
    Cancelled,
}

impl CaptureError {
    pub(crate) fn into_message(self, selected: bool) -> String {
        match self {
            Self::PermissionDenied => PERMISSION_DENIED,
            Self::NoMicrophone => NO_MIC,
            Self::SelectedUnavailable => MISSING,
            Self::InUse => IN_USE,
            Self::StartFailed | Self::Cancelled => FAILED,
            Self::BackendUnavailable => {
                if selected {
                    MISSING
                } else {
                    FAILED
                }
            }
        }
        .to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceTarget<'a> {
    Default,
    Pulse(&'a str),
    Alsa(&'a str),
    Any(&'a str),
}

pub(crate) fn parse_device_target(id: &str) -> Result<DeviceTarget<'_>, CaptureError> {
    if id.contains('\0') {
        return Err(CaptureError::SelectedUnavailable);
    }
    if id.is_empty() {
        return Ok(DeviceTarget::Default);
    }
    if let Some(rest) = id.strip_prefix(PA_PREFIX) {
        if rest.is_empty() {
            return Err(CaptureError::SelectedUnavailable);
        }
        return Ok(DeviceTarget::Pulse(rest));
    }
    if let Some(rest) = id.strip_prefix(ALSA_PREFIX) {
        if rest.is_empty() {
            return Err(CaptureError::SelectedUnavailable);
        }
        return Ok(DeviceTarget::Alsa(rest));
    }
    Ok(DeviceTarget::Any(id))
}

pub(crate) fn should_fallback_to_alsa(target: DeviceTarget<'_>, err: CaptureError) -> bool {
    matches!(target, DeviceTarget::Default | DeviceTarget::Any(_))
        && err == CaptureError::BackendUnavailable
}

pub(crate) fn encode_pa_device_id(name: &str) -> String {
    format!("{PA_PREFIX}{name}")
}

pub(crate) fn encode_alsa_device_id(name: &str) -> String {
    format!("{ALSA_PREFIX}{name}")
}

/// PulseAudio error code mapping (`pulse/def.h`).
pub(crate) fn map_pa_error(err: i32, selected: bool, connecting: bool) -> CaptureError {
    match err {
        1 | 9 => CaptureError::PermissionDenied, // PA_ERR_ACCESS | PA_ERR_AUTHKEY
        5 => {
            // PA_ERR_NOENTITY
            if selected {
                CaptureError::SelectedUnavailable
            } else {
                CaptureError::NoMicrophone
            }
        }
        26 => CaptureError::InUse,                  // PA_ERR_BUSY
        6 | 13 => CaptureError::BackendUnavailable, // PA_ERR_CONNECTIONREFUSED | PA_ERR_INVALIDSERVER
        11 if connecting => CaptureError::BackendUnavailable, // PA_ERR_CONNECTIONTERMINATED during connect/list
        _ => CaptureError::StartFailed,
    }
}

/// ALSA negative/positive POSIX errno mapping.
pub(crate) fn map_alsa_errno(err: i32, selected: bool) -> CaptureError {
    // POSIX errno values are identical across Linux x86_64 and aarch64 for these codes.
    const EPERM: u32 = 1;
    const ENOENT: u32 = 2;
    const ENXIO: u32 = 6;
    const EACCES: u32 = 13;
    const EBUSY: u32 = 16;
    const ENODEV: u32 = 19;

    match err.unsigned_abs() {
        EACCES | EPERM => CaptureError::PermissionDenied,
        EBUSY => CaptureError::InUse,
        ENOENT | ENODEV | ENXIO => {
            if selected {
                CaptureError::SelectedUnavailable
            } else {
                CaptureError::NoMicrophone
            }
        }
        _ => CaptureError::StartFailed,
    }
}

pub(crate) fn is_pa_monitor_source(
    name: &str,
    monitor_of_sink: u32,
    has_monitor_sink_name: bool,
) -> bool {
    let name = name.trim();
    name.is_empty()
        || monitor_of_sink != PA_INVALID_INDEX
        || has_monitor_sink_name
        || name.ends_with(".monitor")
}

pub(crate) fn parse_pa_source(
    name: &str,
    description: Option<&str>,
    monitor_of_sink: u32,
    has_monitor_sink_name: bool,
) -> Option<CaptureDevice> {
    let name = name.trim();
    if is_pa_monitor_source(name, monitor_of_sink, has_monitor_sink_name) {
        return None;
    }
    let display = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    Some(CaptureDevice {
        id: encode_pa_device_id(name),
        name: display.to_owned(),
    })
}

pub(crate) fn parse_alsa_hint(
    name: &str,
    desc: Option<&str>,
    ioid: Option<&str>,
) -> Option<CaptureDevice> {
    let name = name.trim();
    if name.is_empty()
        || matches!(name, "null" | "default" | "discard" | "pulse" | "pipewire")
        || name.starts_with("pulse:")
        || name.starts_with("pipewire:")
    {
        return None;
    }
    if ioid.is_some_and(|dir| dir.eq_ignore_ascii_case("Output")) {
        return None;
    }
    if name.starts_with("surround")
        || name.starts_with("hdmi:")
        || name.starts_with("iec958:")
        || name.starts_with("spdif:")
        || name.starts_with("dmix:")
    {
        return None;
    }
    let display = desc
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take(2)
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name.to_owned());
    Some(CaptureDevice {
        id: encode_alsa_device_id(name),
        name: display,
    })
}

pub(crate) fn dedup_devices(raw: Vec<CaptureDevice>) -> Vec<CaptureDevice> {
    let mut seen = HashSet::new();
    raw.into_iter()
        .filter(|d| !d.id.is_empty() && !d.name.is_empty() && seen.insert(d.id.clone()))
        .collect()
}

/// Feed one PulseAudio `pa_stream_peek` fragment (data or `None` buffer hole) into `pcm`,
/// preserving 2-byte S16LE sample phase across odd-length fragments and odd-length holes.
pub(crate) fn consume_pa_s16le_fragment(
    pcm: &mut Pcm,
    pending_byte: &mut Option<u8>,
    scratch: &mut Vec<u8>,
    data: Option<&[u8]>,
    nbytes: usize,
) -> Option<f64> {
    if nbytes == 0 {
        return None;
    }
    match data {
        None => {
            // PulseAudio represents buffer holes as data == NULL with nbytes > 0.
            // Carry any odd trailing byte as silence (0) so subsequent S16LE frames never byte-swap.
            let carry = usize::from(pending_byte.take().is_some());
            let total = nbytes + carry;
            let frames = total / 2;
            if total % 2 == 1 {
                *pending_byte = Some(0);
            }
            (frames > 0).then(|| pcm.packet(frames, None))
        }
        Some(bytes) => {
            if pending_byte.is_none() && bytes.len().is_multiple_of(2) {
                Some(pcm.packet(bytes.len() / 2, Some(bytes)))
            } else {
                scratch.clear();
                if let Some(prev) = pending_byte.take() {
                    scratch.push(prev);
                }
                scratch.extend_from_slice(bytes);
                if scratch.len() % 2 == 1 {
                    *pending_byte = scratch.pop();
                }
                (!scratch.is_empty()).then(|| pcm.packet(scratch.len() / 2, Some(scratch)))
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod runtime {
    use super::*;
    use crate::bindings::dictation::pcm::Sample;
    use std::{
        cell::UnsafeCell,
        ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void},
        fs::OpenOptions,
        io::Write,
        os::unix::fs::OpenOptionsExt,
        path::Path,
        ptr,
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };
    use tokio::sync::oneshot;

    const BUSY: &str = "dictation.error.already_active";
    const CAPTURE_RATE: u32 = 16_000;
    const CAPTURE_CHANNELS: u8 = 1;
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    const LIST_TIMEOUT: Duration = Duration::from_secs(2);

    #[derive(Clone, Copy)]
    struct CaptureFormat {
        sample: Sample,
        channels: usize,
        rate: u32,
    }

    pub(in crate::bindings::dictation) struct PcmSink {
        pub(in crate::bindings::dictation) tx: tokio::sync::mpsc::Sender<Vec<i16>>,
        pub(in crate::bindings::dictation) dropped: Arc<AtomicBool>,
    }

    #[derive(Default)]
    struct ResultLevel {
        value: f64,
        error: Option<String>,
    }

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    struct Lease(&'static AtomicBool);
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    struct Worker {
        _lease: Arc<Lease>,
        cancelled: Arc<AtomicBool>,
        stop: mpsc::Sender<()>,
        join: thread::JoinHandle<Result<Option<Vec<u8>>, String>>,
    }

    #[derive(Default)]
    pub(in crate::bindings::dictation) struct Recorder {
        worker: Mutex<Option<Worker>>,
        level: Arc<Mutex<ResultLevel>>,
    }

    fn write_private_wav(path: &Path, wav: &[u8]) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        file.write_all(wav).map_err(|e| e.to_string())
    }

    impl Recorder {
        pub(in crate::bindings::dictation) fn start(
            &self,
            id: String,
            pcm_sink: Option<PcmSink>,
        ) -> Result<oneshot::Receiver<Result<(), String>>, String> {
            let mut slot = self
                .worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_some() || ACTIVE.swap(true, Ordering::AcqRel) {
                return Err(BUSY.into());
            }
            let lease = Arc::new(Lease(&ACTIVE));
            let capture_lease = lease.clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            let capture_cancelled = cancelled.clone();
            *self
                .level
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = ResultLevel::default();
            let level = self.level.clone();
            let (stop, rx) = mpsc::channel();
            let (ready, started) = oneshot::channel();
            let selected = !id.is_empty();
            let join = thread::Builder::new()
                .name("dictation-capture".into())
                .spawn(move || {
                    let _lease = capture_lease;
                    let result = (|| {
                        let mut stream = match open_target(&id, &capture_cancelled) {
                            Ok(stream) => stream,
                            Err(e) => {
                                if capture_cancelled.load(Ordering::Acquire) {
                                    return Ok(None);
                                }
                                let _ = ready.send(Err(e.clone()));
                                return Err(e);
                            }
                        };
                        let fmt = stream.format();
                        if fmt.channels == 0 || fmt.rate == 0 {
                            let err = FAILED.to_owned();
                            let _ = ready.send(Err(err.clone()));
                            return Err(err);
                        }
                        let mut pcm = Pcm::new(fmt.sample, fmt.channels, fmt.rate);
                        if ready.send(Ok(())).is_err() {
                            let _ = stream.stop();
                            return Ok(None);
                        }
                        loop {
                            if rx.try_recv().is_ok() || pcm.full() {
                                break;
                            }
                            let before = pcm.sample_count();
                            match stream.read_packet(&mut pcm) {
                                Ok(Some(value)) => {
                                    if let Some(sink) = pcm_sink.as_ref() {
                                        let delta = pcm.samples_since(before);
                                        if !delta.is_empty()
                                            && matches!(
                                                sink.tx.try_send(delta.to_vec()),
                                                Err(tokio::sync::mpsc::error::TrySendError::Full(
                                                    _
                                                ))
                                            )
                                        {
                                            sink.dropped.store(true, Ordering::Release);
                                        }
                                    }
                                    level
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                                        .value = value;
                                }
                                Ok(None) => {
                                    if !matches!(
                                        rx.recv_timeout(Duration::from_millis(5)),
                                        Err(mpsc::RecvTimeoutError::Timeout)
                                    ) {
                                        break;
                                    }
                                }
                                Err(err) => {
                                    let _ = stream.stop();
                                    return Err(err.into_message(selected));
                                }
                            }
                        }
                        let stopped = stream.stop();
                        let wav = pcm.wav();
                        if let Err(err) = stopped
                            && (wav.is_none()
                                || !matches!(
                                    err,
                                    CaptureError::SelectedUnavailable | CaptureError::NoMicrophone
                                ))
                        {
                            return Err(err.into_message(selected));
                        }
                        Ok(wav)
                    })();
                    let mut meter = level
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    meter.value = -1.0; // UI's paused sentinel at the duration limit.
                    meter.error = result.as_ref().err().cloned();
                    result
                })
                .map_err(|e| e.to_string())?;
            *slot = Some(Worker {
                _lease: lease,
                cancelled,
                stop,
                join,
            });
            Ok(started)
        }

        pub(in crate::bindings::dictation) fn level(&self) -> Result<f64, String> {
            let meter = self
                .level
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            meter.error.clone().map_or(Ok(meter.value), Err)
        }

        fn take_worker(&self) -> Option<Worker> {
            let worker = self
                .worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()?;
            worker.cancelled.store(true, Ordering::Release);
            let _ = worker.stop.send(());
            Some(worker)
        }

        pub(in crate::bindings::dictation) fn cancel(&self) {
            drop(self.take_worker());
        }

        pub(in crate::bindings::dictation) fn finish(&self, path: &Path) -> Result<bool, String> {
            let Some(worker) = self.take_worker() else {
                return Ok(false);
            };
            let audio = worker.join.join().map_err(|_| FAILED)?;
            *self
                .level
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = ResultLevel::default();
            if let Some(wav) = audio? {
                write_private_wav(path, &wav)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            self.cancel();
        }
    }

    pub(in crate::bindings::dictation) fn microphones() -> Vec<serde_json::Value> {
        list_devices()
            .into_iter()
            .map(|dev| serde_json::json!({ "id": dev.id, "name": dev.name }))
            .collect()
    }

    // Dynamic libraries are kept loaded for process lifetime to avoid glibc TLS destructor issues.
    unsafe fn dlopen_any(names: &[&[u8]]) -> Option<*mut c_void> {
        for &name in names {
            let handle =
                unsafe { libc::dlopen(name.as_ptr().cast(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            if !handle.is_null() {
                return Some(handle);
            }
        }
        None
    }

    unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Option<T> {
        const {
            assert!(std::mem::size_of::<T>() == std::mem::size_of::<*mut c_void>());
        }
        let ptr = unsafe { libc::dlsym(handle, name.as_ptr().cast()) };
        if ptr.is_null() {
            return None;
        }
        // SAFETY: Compile-time size assertion plus POSIX guarantee that dlsym pointers match T.
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
    }

    unsafe fn load_sym_versioned<T: Copy>(
        handle: *mut c_void,
        name: &[u8],
        version: &[u8],
    ) -> Option<T> {
        const {
            assert!(std::mem::size_of::<T>() == std::mem::size_of::<*mut c_void>());
        }
        #[cfg(target_env = "gnu")]
        {
            let ptr =
                unsafe { libc::dlvsym(handle, name.as_ptr().cast(), version.as_ptr().cast()) };
            if !ptr.is_null() {
                // SAFETY: Compile-time size assertion plus GNU dlvsym guarantee.
                return Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) });
            }
        }
        #[cfg(not(target_env = "gnu"))]
        let _ = version;
        unsafe { load_sym(handle, name) }
    }

    // -------------------------------------------------------------------------
    // PulseAudio / PipeWire-pulse (libpulse.so.0)
    // -------------------------------------------------------------------------

    const PA_SAMPLE_S16LE: c_int = 3;
    const PA_CONTEXT_NOAUTOSPAWN: c_int = 0x0001;
    const PA_CONTEXT_READY: c_int = 4;
    const PA_CONTEXT_FAILED: c_int = 5;
    const PA_CONTEXT_TERMINATED: c_int = 6;
    const PA_STREAM_READY: c_int = 2;
    const PA_STREAM_FAILED: c_int = 3;
    const PA_STREAM_TERMINATED: c_int = 4;
    const PA_STREAM_ADJUST_LATENCY: c_int = 0x2000;
    const PA_OPERATION_RUNNING: c_int = 0;
    const PA_CHANNELS_MAX: usize = 32;

    #[repr(C)]
    struct PaMainloop {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct PaMainloopApi {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct PaContext {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct PaOperation {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct PaStream {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct PaSampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }

    #[repr(C)]
    struct PaChannelMap {
        channels: u8,
        map: [c_int; PA_CHANNELS_MAX],
    }

    #[repr(C)]
    struct PaCvolume {
        channels: u8,
        values: [u32; PA_CHANNELS_MAX],
    }

    #[repr(C)]
    struct PaBufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }

    /// Prefix of PulseAudio's `pa_source_info` (`pulse/introspect.h`), ABI-frozen in `libpulse.so.0`.
    #[repr(C)]
    struct PaSourceInfo {
        name: *const c_char,
        index: u32,
        description: *const c_char,
        sample_spec: PaSampleSpec,
        channel_map: PaChannelMap,
        owner_module: u32,
        volume: PaCvolume,
        mute: c_int,
        monitor_of_sink: u32,
        monitor_of_sink_name: *const c_char,
    }

    type PaSourceInfoCb =
        unsafe extern "C" fn(*mut PaContext, *const PaSourceInfo, c_int, *mut c_void);
    type PaStreamNotifyCb = unsafe extern "C" fn(*mut PaStream, *mut c_void);

    struct PulseApi {
        mainloop_new: unsafe extern "C" fn() -> *mut PaMainloop,
        mainloop_free: unsafe extern "C" fn(*mut PaMainloop),
        mainloop_get_api: unsafe extern "C" fn(*mut PaMainloop) -> *mut PaMainloopApi,
        mainloop_iterate: unsafe extern "C" fn(*mut PaMainloop, c_int, *mut c_int) -> c_int,
        context_new: unsafe extern "C" fn(*mut PaMainloopApi, *const c_char) -> *mut PaContext,
        context_connect:
            unsafe extern "C" fn(*mut PaContext, *const c_char, c_int, *const c_void) -> c_int,
        context_disconnect: unsafe extern "C" fn(*mut PaContext),
        context_unref: unsafe extern "C" fn(*mut PaContext),
        context_get_state: unsafe extern "C" fn(*mut PaContext) -> c_int,
        context_errno: unsafe extern "C" fn(*mut PaContext) -> c_int,
        context_get_source_info_list:
            unsafe extern "C" fn(*mut PaContext, PaSourceInfoCb, *mut c_void) -> *mut PaOperation,
        context_get_source_info_by_index: unsafe extern "C" fn(
            *mut PaContext,
            u32,
            PaSourceInfoCb,
            *mut c_void,
        ) -> *mut PaOperation,
        operation_get_state: unsafe extern "C" fn(*mut PaOperation) -> c_int,
        operation_cancel: unsafe extern "C" fn(*mut PaOperation),
        operation_unref: unsafe extern "C" fn(*mut PaOperation),
        stream_new: unsafe extern "C" fn(
            *mut PaContext,
            *const c_char,
            *const PaSampleSpec,
            *const PaChannelMap,
        ) -> *mut PaStream,
        stream_connect_record:
            unsafe extern "C" fn(*mut PaStream, *const c_char, *const PaBufferAttr, c_int) -> c_int,
        stream_get_state: unsafe extern "C" fn(*mut PaStream) -> c_int,
        stream_get_device_index: unsafe extern "C" fn(*const PaStream) -> u32,
        stream_get_device_name: unsafe extern "C" fn(*const PaStream) -> *const c_char,
        stream_set_moved_callback:
            unsafe extern "C" fn(*mut PaStream, Option<PaStreamNotifyCb>, *mut c_void),
        stream_peek:
            unsafe extern "C" fn(*mut PaStream, *mut *const c_void, *mut libc::size_t) -> c_int,
        stream_drop: unsafe extern "C" fn(*mut PaStream) -> c_int,
        stream_disconnect: unsafe extern "C" fn(*mut PaStream) -> c_int,
        stream_unref: unsafe extern "C" fn(*mut PaStream),
    }

    // SAFETY: Function pointers loaded from a process-lifetime shared library are thread-safe.
    unsafe impl Send for PulseApi {}
    unsafe impl Sync for PulseApi {}

    impl PulseApi {
        fn load() -> Option<&'static Self> {
            static API: OnceLock<Option<PulseApi>> = OnceLock::new();
            API.get_or_init(|| unsafe {
                let handle = dlopen_any(&[b"libpulse.so.0\0", b"libpulse.so\0"])?;
                Some(Self {
                    mainloop_new: load_sym(handle, b"pa_mainloop_new\0")?,
                    mainloop_free: load_sym(handle, b"pa_mainloop_free\0")?,
                    mainloop_get_api: load_sym(handle, b"pa_mainloop_get_api\0")?,
                    mainloop_iterate: load_sym(handle, b"pa_mainloop_iterate\0")?,
                    context_new: load_sym(handle, b"pa_context_new\0")?,
                    context_connect: load_sym(handle, b"pa_context_connect\0")?,
                    context_disconnect: load_sym(handle, b"pa_context_disconnect\0")?,
                    context_unref: load_sym(handle, b"pa_context_unref\0")?,
                    context_get_state: load_sym(handle, b"pa_context_get_state\0")?,
                    context_errno: load_sym(handle, b"pa_context_errno\0")?,
                    context_get_source_info_list: load_sym(
                        handle,
                        b"pa_context_get_source_info_list\0",
                    )?,
                    context_get_source_info_by_index: load_sym(
                        handle,
                        b"pa_context_get_source_info_by_index\0",
                    )?,
                    operation_get_state: load_sym(handle, b"pa_operation_get_state\0")?,
                    operation_cancel: load_sym(handle, b"pa_operation_cancel\0")?,
                    operation_unref: load_sym(handle, b"pa_operation_unref\0")?,
                    stream_new: load_sym(handle, b"pa_stream_new\0")?,
                    stream_connect_record: load_sym(handle, b"pa_stream_connect_record\0")?,
                    stream_get_state: load_sym(handle, b"pa_stream_get_state\0")?,
                    stream_get_device_index: load_sym(handle, b"pa_stream_get_device_index\0")?,
                    stream_get_device_name: load_sym(handle, b"pa_stream_get_device_name\0")?,
                    stream_set_moved_callback: load_sym(handle, b"pa_stream_set_moved_callback\0")?,
                    stream_peek: load_sym(handle, b"pa_stream_peek\0")?,
                    stream_drop: load_sym(handle, b"pa_stream_drop\0")?,
                    stream_disconnect: load_sym(handle, b"pa_stream_disconnect\0")?,
                    stream_unref: load_sym(handle, b"pa_stream_unref\0")?,
                })
            })
            .as_ref()
        }
    }

    struct PaSession {
        api: &'static PulseApi,
        mainloop: *mut PaMainloop,
        context: *mut PaContext,
        connected: bool,
    }

    impl PaSession {
        fn connect(api: &'static PulseApi, cancelled: &AtomicBool) -> Result<Self, CaptureError> {
            let mainloop = unsafe { (api.mainloop_new)() };
            if mainloop.is_null() {
                return Err(CaptureError::BackendUnavailable);
            }
            let ml_api = unsafe { (api.mainloop_get_api)(mainloop) };
            let context = unsafe { (api.context_new)(ml_api, c"Maka".as_ptr()) };
            if context.is_null() {
                unsafe { (api.mainloop_free)(mainloop) };
                return Err(CaptureError::BackendUnavailable);
            }
            let mut session = Self {
                api,
                mainloop,
                context,
                connected: false,
            };
            let rc = unsafe {
                (api.context_connect)(context, ptr::null(), PA_CONTEXT_NOAUTOSPAWN, ptr::null())
            };
            if rc < 0 {
                let err = unsafe { (api.context_errno)(context) };
                return Err(map_pa_error(err, false, true));
            }
            session.connected = true;

            let deadline = Instant::now() + CONNECT_TIMEOUT;
            loop {
                if cancelled.load(Ordering::Acquire) {
                    return Err(CaptureError::Cancelled);
                }
                unsafe { (api.mainloop_iterate)(mainloop, 0, ptr::null_mut()) };
                let state = unsafe { (api.context_get_state)(context) };
                match state {
                    PA_CONTEXT_READY => return Ok(session),
                    PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED => {
                        let err = unsafe { (api.context_errno)(context) };
                        return Err(map_pa_error(err, false, true));
                    }
                    _ => {
                        if Instant::now() >= deadline {
                            return Err(CaptureError::BackendUnavailable);
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        }
    }

    impl Drop for PaSession {
        fn drop(&mut self) {
            unsafe {
                if self.connected {
                    (self.api.context_disconnect)(self.context);
                }
                (self.api.context_unref)(self.context);
                (self.api.mainloop_free)(self.mainloop);
            }
        }
    }

    unsafe extern "C" fn on_stream_moved(_stream: *mut PaStream, userdata: *mut c_void) {
        if !userdata.is_null() {
            let moved = unsafe { &*userdata.cast::<AtomicBool>() };
            moved.store(true, Ordering::Release);
        }
    }

    struct PulseStream {
        session: PaSession,
        stream: *mut PaStream,
        selected: bool,
        disconnected: bool,
        source_index: u32,
        moved: Box<AtomicBool>,
        pending_byte: Option<u8>,
        scratch: Vec<u8>,
    }

    // SAFETY: PulseStream is owned exclusively by the single capture worker thread.
    unsafe impl Send for PulseStream {}

    impl PulseStream {
        fn open(
            api: &'static PulseApi,
            device: Option<&str>,
            cancelled: &AtomicBool,
        ) -> Result<Self, CaptureError> {
            let selected = device.is_some();
            let dev_cstr = match device {
                Some(name) => {
                    Some(CString::new(name).map_err(|_| CaptureError::SelectedUnavailable)?)
                }
                None => None,
            };
            let session = PaSession::connect(api, cancelled)?;
            let spec = PaSampleSpec {
                format: PA_SAMPLE_S16LE,
                rate: CAPTURE_RATE,
                channels: CAPTURE_CHANNELS,
            };
            let stream = unsafe {
                (api.stream_new)(
                    session.context,
                    c"Maka Dictation".as_ptr(),
                    &spec,
                    ptr::null(),
                )
            };
            if stream.is_null() {
                let err = unsafe { (api.context_errno)(session.context) };
                return Err(map_pa_error(err, selected, false));
            }
            let moved = Box::new(AtomicBool::new(false));
            // SAFETY: Box<AtomicBool> has a stable heap address; Drop unregisters this callback
            // before stream_unref and before moved is dropped.
            unsafe {
                (api.stream_set_moved_callback)(
                    stream,
                    Some(on_stream_moved),
                    (&*moved as *const AtomicBool).cast::<c_void>() as *mut c_void,
                );
            }
            let mut this = Self {
                session,
                stream,
                selected,
                disconnected: true,
                source_index: PA_INVALID_INDEX,
                moved,
                pending_byte: None,
                scratch: Vec::with_capacity(2048),
            };
            // 20 ms fragments at 16 kHz mono s16le = 640 bytes.
            let attr = PaBufferAttr {
                maxlength: u32::MAX,
                tlength: u32::MAX,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: 640,
            };
            let dev_ptr = dev_cstr.as_ref().map_or(ptr::null(), |s| s.as_ptr());
            let rc = unsafe {
                (api.stream_connect_record)(this.stream, dev_ptr, &attr, PA_STREAM_ADJUST_LATENCY)
            };
            if rc < 0 {
                let err = unsafe { (api.context_errno)(this.session.context) };
                return Err(map_pa_error(err, selected, false));
            }
            this.disconnected = false;

            let deadline = Instant::now() + CONNECT_TIMEOUT;
            loop {
                if cancelled.load(Ordering::Acquire) {
                    return Err(CaptureError::Cancelled);
                }
                unsafe { (api.mainloop_iterate)(this.session.mainloop, 0, ptr::null_mut()) };
                let ctx_state = unsafe { (api.context_get_state)(this.session.context) };
                if matches!(ctx_state, PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED) {
                    let err = unsafe { (api.context_errno)(this.session.context) };
                    return Err(map_pa_error(err, selected, false));
                }
                let st_state = unsafe { (api.stream_get_state)(this.stream) };
                match st_state {
                    PA_STREAM_READY => {
                        this.validate_connected_source(cancelled)?;
                        return Ok(this);
                    }
                    PA_STREAM_FAILED | PA_STREAM_TERMINATED => {
                        let err = unsafe { (api.context_errno)(this.session.context) };
                        return Err(map_pa_error(err, selected, false));
                    }
                    _ => {
                        if Instant::now() >= deadline {
                            return Err(CaptureError::StartFailed);
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        }

        fn validate_connected_source(
            &mut self,
            cancelled: &AtomicBool,
        ) -> Result<(), CaptureError> {
            struct CheckState {
                found: bool,
                is_monitor: bool,
                failed: bool,
                done: bool,
            }
            unsafe extern "C" fn on_source(
                _ctx: *mut PaContext,
                info: *const PaSourceInfo,
                eol: c_int,
                userdata: *mut c_void,
            ) {
                if userdata.is_null() {
                    return;
                }
                let state = unsafe { &mut *userdata.cast::<CheckState>() };
                if eol < 0 {
                    state.failed = true;
                    state.done = true;
                    return;
                }
                if eol > 0 {
                    state.done = true;
                    return;
                }
                if info.is_null() {
                    return;
                }
                let src = unsafe { &*info };
                let name = if src.name.is_null() {
                    std::borrow::Cow::Borrowed("")
                } else {
                    unsafe { CStr::from_ptr(src.name) }.to_string_lossy()
                };
                state.found = true;
                state.is_monitor = is_pa_monitor_source(
                    &name,
                    src.monitor_of_sink,
                    !src.monitor_of_sink_name.is_null(),
                );
            }

            let api = self.session.api;
            for _ in 0..4 {
                self.moved.store(false, Ordering::Release);
                let idx = unsafe { (api.stream_get_device_index)(self.stream) };
                if idx == PA_INVALID_INDEX {
                    return Err(if self.selected {
                        CaptureError::SelectedUnavailable
                    } else {
                        CaptureError::NoMicrophone
                    });
                }
                let dev_name_ptr = unsafe { (api.stream_get_device_name)(self.stream) };
                if !dev_name_ptr.is_null() {
                    let dev_name = unsafe { CStr::from_ptr(dev_name_ptr) }.to_string_lossy();
                    if dev_name.trim().ends_with(".monitor") {
                        return Err(CaptureError::NoMicrophone);
                    }
                }

                let state = UnsafeCell::new(CheckState {
                    found: false,
                    is_monitor: false,
                    failed: false,
                    done: false,
                });
                let op = unsafe {
                    (api.context_get_source_info_by_index)(
                        self.session.context,
                        idx,
                        on_source,
                        state.get().cast(),
                    )
                };
                if op.is_null() {
                    let err = unsafe { (api.context_errno)(self.session.context) };
                    return Err(map_pa_error(err, self.selected, false));
                }

                let deadline = Instant::now() + LIST_TIMEOUT;
                let mut ctx_failed = false;
                let mut was_cancelled = false;
                while !unsafe { (*state.get()).done }
                    && unsafe { (api.operation_get_state)(op) } == PA_OPERATION_RUNNING
                {
                    if cancelled.load(Ordering::Acquire) {
                        was_cancelled = true;
                        break;
                    }
                    unsafe { (api.mainloop_iterate)(self.session.mainloop, 0, ptr::null_mut()) };
                    let ctx_state = unsafe { (api.context_get_state)(self.session.context) };
                    if matches!(ctx_state, PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED) {
                        ctx_failed = true;
                        break;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                // Cancel before unref so libpulse clears the callback pointer before state drops.
                if unsafe { (api.operation_get_state)(op) } == PA_OPERATION_RUNNING {
                    unsafe { (api.operation_cancel)(op) };
                }
                unsafe { (api.operation_unref)(op) };

                if was_cancelled {
                    return Err(CaptureError::Cancelled);
                }
                let result = state.into_inner();
                if ctx_failed || result.failed {
                    let err = unsafe { (api.context_errno)(self.session.context) };
                    return Err(map_pa_error(err, self.selected, false));
                }
                if !result.done {
                    return Err(CaptureError::StartFailed);
                }
                if !result.found || result.is_monitor {
                    return Err(CaptureError::NoMicrophone);
                }
                self.source_index = idx;
                if !self.moved.load(Ordering::Acquire) {
                    return Ok(());
                }
            }
            Err(CaptureError::StartFailed)
        }

        fn format(&self) -> CaptureFormat {
            CaptureFormat {
                sample: Sample::Pcm16,
                channels: usize::from(CAPTURE_CHANNELS),
                rate: CAPTURE_RATE,
            }
        }

        fn read_packet(&mut self, pcm: &mut Pcm) -> Result<Option<f64>, CaptureError> {
            let api = self.session.api;
            unsafe { (api.mainloop_iterate)(self.session.mainloop, 0, ptr::null_mut()) };

            let ctx_state = unsafe { (api.context_get_state)(self.session.context) };
            let st_state = unsafe { (api.stream_get_state)(self.stream) };
            if matches!(ctx_state, PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED)
                || matches!(st_state, PA_STREAM_FAILED | PA_STREAM_TERMINATED)
            {
                let err = unsafe { (api.context_errno)(self.session.context) };
                return Err(map_pa_error(err, self.selected, false));
            }

            let current_idx = unsafe { (api.stream_get_device_index)(self.stream) };
            if self.moved.load(Ordering::Acquire) || current_idx != self.source_index {
                let never_cancelled = AtomicBool::new(false);
                self.validate_connected_source(&never_cancelled)?;
            }

            let mut latest_level: Option<f64> = None;
            // Drain up to 16 queued fragments per iteration while staying responsive to stop/limit.
            for _ in 0..16 {
                if pcm.full() {
                    break;
                }
                let mut data: *const c_void = ptr::null();
                let mut nbytes: libc::size_t = 0;
                let rc = unsafe { (api.stream_peek)(self.stream, &mut data, &mut nbytes) };
                if rc < 0 {
                    let err = unsafe { (api.context_errno)(self.session.context) };
                    return Err(map_pa_error(err, self.selected, false));
                }
                if nbytes == 0 {
                    break;
                }
                let fragment = if data.is_null() {
                    None
                } else {
                    Some(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), nbytes) })
                };
                if let Some(level) = consume_pa_s16le_fragment(
                    pcm,
                    &mut self.pending_byte,
                    &mut self.scratch,
                    fragment,
                    nbytes,
                ) {
                    latest_level = Some(level);
                }
                let drop_rc = unsafe { (api.stream_drop)(self.stream) };
                if drop_rc < 0 {
                    let err = unsafe { (api.context_errno)(self.session.context) };
                    return Err(map_pa_error(err, self.selected, false));
                }
            }
            Ok(latest_level)
        }

        fn stop(&mut self) -> Result<(), CaptureError> {
            if !self.disconnected {
                self.disconnected = true;
                let rc = unsafe { (self.session.api.stream_disconnect)(self.stream) };
                if rc < 0 {
                    let err = unsafe { (self.session.api.context_errno)(self.session.context) };
                    return Err(map_pa_error(err, self.selected, false));
                }
            }
            Ok(())
        }
    }

    impl Drop for PulseStream {
        fn drop(&mut self) {
            unsafe {
                (self.session.api.stream_set_moved_callback)(self.stream, None, ptr::null_mut());
                if !self.disconnected {
                    self.disconnected = true;
                    (self.session.api.stream_disconnect)(self.stream);
                }
                (self.session.api.stream_unref)(self.stream);
            }
        }
    }

    fn pulse_list_microphones() -> Result<Vec<CaptureDevice>, CaptureError> {
        let api = PulseApi::load().ok_or(CaptureError::BackendUnavailable)?;
        struct ListState {
            devices: Vec<CaptureDevice>,
            failed: bool,
            done: bool,
        }
        unsafe extern "C" fn on_source(
            _ctx: *mut PaContext,
            info: *const PaSourceInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            let state = unsafe { &mut *userdata.cast::<ListState>() };
            if eol < 0 {
                state.failed = true;
                state.done = true;
                return;
            }
            if eol > 0 {
                state.done = true;
                return;
            }
            if info.is_null() {
                return;
            }
            let src = unsafe { &*info };
            if src.name.is_null() {
                return;
            }
            let name = unsafe { CStr::from_ptr(src.name) }.to_string_lossy();
            let desc = if src.description.is_null() {
                None
            } else {
                Some(unsafe { CStr::from_ptr(src.description) }.to_string_lossy())
            };
            if let Some(dev) = parse_pa_source(
                &name,
                desc.as_deref(),
                src.monitor_of_sink,
                !src.monitor_of_sink_name.is_null(),
            ) {
                state.devices.push(dev);
            }
        }

        // Keep UnsafeCell state in outer scope so it strictly outlives PaSession teardown.
        let state = UnsafeCell::new(ListState {
            devices: Vec::new(),
            failed: false,
            done: false,
        });
        let never_cancelled = AtomicBool::new(false);
        let outcome = {
            let session = PaSession::connect(api, &never_cancelled)?;
            let op = unsafe {
                (api.context_get_source_info_list)(session.context, on_source, state.get().cast())
            };
            if op.is_null() {
                let err = unsafe { (api.context_errno)(session.context) };
                return Err(map_pa_error(err, false, true));
            }
            let deadline = Instant::now() + LIST_TIMEOUT;
            let mut ctx_failed = false;
            let mut timed_out = false;
            while !unsafe { (*state.get()).done }
                && unsafe { (api.operation_get_state)(op) } == PA_OPERATION_RUNNING
            {
                unsafe { (api.mainloop_iterate)(session.mainloop, 0, ptr::null_mut()) };
                let ctx_state = unsafe { (api.context_get_state)(session.context) };
                if matches!(ctx_state, PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED) {
                    ctx_failed = true;
                    break;
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
            if unsafe { (api.operation_get_state)(op) } == PA_OPERATION_RUNNING {
                unsafe { (api.operation_cancel)(op) };
            }
            unsafe { (api.operation_unref)(op) };

            let failed = unsafe { (*state.get()).failed };
            let done = unsafe { (*state.get()).done };
            if timed_out {
                Err(CaptureError::BackendUnavailable)
            } else if ctx_failed || failed || !done {
                let err = unsafe { (api.context_errno)(session.context) };
                Err(if err != 0 {
                    map_pa_error(err, false, true)
                } else {
                    CaptureError::BackendUnavailable
                })
            } else {
                Ok(())
            }
            // Drop session here while state is still alive on stack.
        };
        outcome?;
        Ok(state.into_inner().devices)
    }

    // -------------------------------------------------------------------------
    // ALSA (libasound.so.2) fallback
    // -------------------------------------------------------------------------

    const SND_PCM_STREAM_CAPTURE: c_int = 1;
    const SND_PCM_NONBLOCK: c_int = 0x0001;
    const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;
    const SND_PCM_FORMAT_S16_LE: c_int = 2;
    const SND_PCM_FORMAT_S32_LE: c_int = 10;
    const SND_PCM_FORMAT_FLOAT_LE: c_int = 14;
    const SND_PCM_FORMAT_S24_3LE: c_int = 32;
    const ALSA_ESTRPIPE: c_long = libc::ESTRPIPE as c_long;
    const ALSA_SYMBOL_VERSION: &[u8] = b"ALSA_0.9.0rc4\0";

    #[repr(C)]
    struct SndPcm {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct SndPcmHwParams {
        _private: [u8; 0],
    }

    struct AlsaApi {
        device_name_hint:
            unsafe extern "C" fn(c_int, *const c_char, *mut *mut *mut c_void) -> c_int,
        device_name_get_hint: unsafe extern "C" fn(*const c_void, *const c_char) -> *mut c_char,
        device_name_free_hint: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
        pcm_open: unsafe extern "C" fn(*mut *mut SndPcm, *const c_char, c_int, c_int) -> c_int,
        pcm_close: unsafe extern "C" fn(*mut SndPcm) -> c_int,
        pcm_hw_params_malloc: unsafe extern "C" fn(*mut *mut SndPcmHwParams) -> c_int,
        pcm_hw_params_free: unsafe extern "C" fn(*mut SndPcmHwParams),
        pcm_hw_params_any: unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams) -> c_int,
        pcm_hw_params_set_access:
            unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, c_int) -> c_int,
        pcm_hw_params_set_format:
            unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, c_int) -> c_int,
        pcm_hw_params_set_channels_near:
            unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, *mut c_uint) -> c_int,
        pcm_hw_params_set_rate_near: unsafe extern "C" fn(
            *mut SndPcm,
            *mut SndPcmHwParams,
            *mut c_uint,
            *mut c_int,
        ) -> c_int,
        pcm_hw_params: unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams) -> c_int,
        pcm_prepare: unsafe extern "C" fn(*mut SndPcm) -> c_int,
        pcm_start: unsafe extern "C" fn(*mut SndPcm) -> c_int,
        pcm_drop: unsafe extern "C" fn(*mut SndPcm) -> c_int,
        pcm_readi: unsafe extern "C" fn(*mut SndPcm, *mut c_void, c_ulong) -> c_long,
        pcm_resume: unsafe extern "C" fn(*mut SndPcm) -> c_int,
    }

    // SAFETY: Function pointers loaded from a process-lifetime shared library are thread-safe.
    unsafe impl Send for AlsaApi {}
    unsafe impl Sync for AlsaApi {}

    impl AlsaApi {
        fn load() -> Option<&'static Self> {
            static API: OnceLock<Option<AlsaApi>> = OnceLock::new();
            API.get_or_init(|| unsafe {
                let handle = dlopen_any(&[b"libasound.so.2\0", b"libasound.so\0"])?;
                Some(Self {
                    device_name_hint: load_sym(handle, b"snd_device_name_hint\0")?,
                    device_name_get_hint: load_sym(handle, b"snd_device_name_get_hint\0")?,
                    device_name_free_hint: load_sym(handle, b"snd_device_name_free_hint\0")?,
                    pcm_open: load_sym(handle, b"snd_pcm_open\0")?,
                    pcm_close: load_sym(handle, b"snd_pcm_close\0")?,
                    pcm_hw_params_malloc: load_sym(handle, b"snd_pcm_hw_params_malloc\0")?,
                    pcm_hw_params_free: load_sym(handle, b"snd_pcm_hw_params_free\0")?,
                    pcm_hw_params_any: load_sym(handle, b"snd_pcm_hw_params_any\0")?,
                    pcm_hw_params_set_access: load_sym(handle, b"snd_pcm_hw_params_set_access\0")?,
                    pcm_hw_params_set_format: load_sym(handle, b"snd_pcm_hw_params_set_format\0")?,
                    // libasound.so.2 exports dual ALSA_0.9 / ALSA_0.9.0rc4 ABI versions for *_near.
                    pcm_hw_params_set_channels_near: load_sym_versioned(
                        handle,
                        b"snd_pcm_hw_params_set_channels_near\0",
                        ALSA_SYMBOL_VERSION,
                    )?,
                    pcm_hw_params_set_rate_near: load_sym_versioned(
                        handle,
                        b"snd_pcm_hw_params_set_rate_near\0",
                        ALSA_SYMBOL_VERSION,
                    )?,
                    pcm_hw_params: load_sym(handle, b"snd_pcm_hw_params\0")?,
                    pcm_prepare: load_sym(handle, b"snd_pcm_prepare\0")?,
                    pcm_start: load_sym(handle, b"snd_pcm_start\0")?,
                    pcm_drop: load_sym(handle, b"snd_pcm_drop\0")?,
                    pcm_readi: load_sym(handle, b"snd_pcm_readi\0")?,
                    pcm_resume: load_sym(handle, b"snd_pcm_resume\0")?,
                })
            })
            .as_ref()
        }
    }

    struct HwParamsGuard {
        api: &'static AlsaApi,
        ptr: *mut SndPcmHwParams,
    }
    impl Drop for HwParamsGuard {
        fn drop(&mut self) {
            unsafe { (self.api.pcm_hw_params_free)(self.ptr) };
        }
    }

    fn start_alsa_pcm(
        api: &AlsaApi,
        handle: *mut SndPcm,
        selected: bool,
    ) -> Result<(), CaptureError> {
        for _ in 0..8 {
            let rc = unsafe { (api.pcm_start)(handle) };
            if rc == 0 {
                return Ok(());
            }
            if rc == -libc::EINTR {
                continue;
            }
            if rc == -libc::EAGAIN {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            return Err(map_alsa_errno(rc, selected));
        }
        Err(CaptureError::StartFailed)
    }

    struct AlsaStream {
        api: &'static AlsaApi,
        handle: *mut SndPcm,
        format: CaptureFormat,
        stride: usize,
        chunk_frames: usize,
        buf: Vec<u8>,
        selected: bool,
        stopped: bool,
    }

    // SAFETY: AlsaStream is owned exclusively by the single capture worker thread.
    unsafe impl Send for AlsaStream {}

    impl AlsaStream {
        fn open(api: &'static AlsaApi, device: Option<&str>) -> Result<Self, CaptureError> {
            let selected = device.is_some();
            let name = match device {
                Some(n) => CString::new(n).map_err(|_| CaptureError::SelectedUnavailable)?,
                None => CString::new("default").expect("static cstr"),
            };
            let mut handle: *mut SndPcm = ptr::null_mut();
            let rc = unsafe {
                (api.pcm_open)(
                    &mut handle,
                    name.as_ptr(),
                    SND_PCM_STREAM_CAPTURE,
                    SND_PCM_NONBLOCK,
                )
            };
            if rc < 0 || handle.is_null() {
                return Err(map_alsa_errno(rc, selected));
            }
            let result = (|| -> Result<Self, CaptureError> {
                let mut params_ptr: *mut SndPcmHwParams = ptr::null_mut();
                let rc = unsafe { (api.pcm_hw_params_malloc)(&mut params_ptr) };
                if rc < 0 || params_ptr.is_null() {
                    return Err(map_alsa_errno(rc, selected));
                }
                let params = HwParamsGuard {
                    api,
                    ptr: params_ptr,
                };
                let rc = unsafe { (api.pcm_hw_params_any)(handle, params.ptr) };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, selected));
                }
                let rc = unsafe {
                    (api.pcm_hw_params_set_access)(
                        handle,
                        params.ptr,
                        SND_PCM_ACCESS_RW_INTERLEAVED,
                    )
                };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, selected));
                }

                let mut chosen_sample = None;
                for (alsa_fmt, sample) in [
                    (SND_PCM_FORMAT_S16_LE, Sample::Pcm16),
                    (SND_PCM_FORMAT_FLOAT_LE, Sample::Float32),
                    (SND_PCM_FORMAT_S32_LE, Sample::Pcm32),
                    (SND_PCM_FORMAT_S24_3LE, Sample::Pcm24),
                ] {
                    if unsafe { (api.pcm_hw_params_set_format)(handle, params.ptr, alsa_fmt) } == 0
                    {
                        chosen_sample = Some(sample);
                        break;
                    }
                }
                let sample = chosen_sample.ok_or(CaptureError::StartFailed)?;

                let mut channels: c_uint = 1;
                let rc = unsafe {
                    (api.pcm_hw_params_set_channels_near)(handle, params.ptr, &mut channels)
                };
                if rc < 0 || channels == 0 || channels > 32 {
                    return Err(map_alsa_errno(rc, selected));
                }

                let mut rate: c_uint = CAPTURE_RATE;
                let mut dir: c_int = 0;
                let rc = unsafe {
                    (api.pcm_hw_params_set_rate_near)(handle, params.ptr, &mut rate, &mut dir)
                };
                if rc < 0 || rate == 0 {
                    return Err(map_alsa_errno(rc, selected));
                }

                let rc = unsafe { (api.pcm_hw_params)(handle, params.ptr) };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, selected));
                }
                drop(params);

                let rc = unsafe { (api.pcm_prepare)(handle) };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, selected));
                }
                start_alsa_pcm(api, handle, selected)?;

                let channels = channels as usize;
                let stride = channels * sample.width();
                let chunk_frames = (rate as usize / 50).clamp(160, 2048);
                Ok(Self {
                    api,
                    handle,
                    format: CaptureFormat {
                        sample,
                        channels,
                        rate,
                    },
                    stride,
                    chunk_frames,
                    buf: vec![0u8; chunk_frames * stride],
                    selected,
                    stopped: false,
                })
            })();
            if result.is_err() {
                unsafe {
                    (api.pcm_close)(handle);
                }
            }
            result
        }

        fn format(&self) -> CaptureFormat {
            self.format
        }

        fn read_packet(&mut self, pcm: &mut Pcm) -> Result<Option<f64>, CaptureError> {
            let n = unsafe {
                (self.api.pcm_readi)(
                    self.handle,
                    self.buf.as_mut_ptr().cast(),
                    self.chunk_frames as c_ulong,
                )
            };
            if n > 0 {
                let frames = (n as usize).min(self.chunk_frames);
                let byte_len = frames * self.stride;
                let level = pcm.packet(frames, Some(&self.buf[..byte_len]));
                return Ok(Some(level));
            }
            if n == 0 || n == -(libc::EAGAIN as c_long) || n == -(libc::EINTR as c_long) {
                return Ok(None);
            }
            if n == -(libc::EPIPE as c_long) {
                let rc = unsafe { (self.api.pcm_prepare)(self.handle) };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, self.selected));
                }
                start_alsa_pcm(self.api, self.handle, self.selected)?;
                return Ok(None);
            }
            if n == -ALSA_ESTRPIPE {
                let rc = unsafe { (self.api.pcm_resume)(self.handle) };
                if rc == -libc::EAGAIN {
                    return Ok(None);
                }
                if rc < 0 {
                    let prep = unsafe { (self.api.pcm_prepare)(self.handle) };
                    if prep < 0 {
                        return Err(map_alsa_errno(prep, self.selected));
                    }
                    start_alsa_pcm(self.api, self.handle, self.selected)?;
                }
                return Ok(None);
            }
            Err(map_alsa_errno(n as i32, self.selected))
        }

        fn stop(&mut self) -> Result<(), CaptureError> {
            if !self.stopped {
                self.stopped = true;
                let rc = unsafe { (self.api.pcm_drop)(self.handle) };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, self.selected));
                }
            }
            Ok(())
        }
    }

    impl Drop for AlsaStream {
        fn drop(&mut self) {
            unsafe {
                if !self.stopped {
                    self.stopped = true;
                    (self.api.pcm_drop)(self.handle);
                }
                (self.api.pcm_close)(self.handle);
            }
        }
    }

    unsafe fn take_alsa_hint_string(
        api: &AlsaApi,
        hint: *const c_void,
        key: &CStr,
    ) -> Option<String> {
        let ptr = unsafe { (api.device_name_get_hint)(hint, key.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { libc::free(ptr.cast()) };
        Some(s)
    }

    fn alsa_list_microphones() -> Result<Vec<CaptureDevice>, CaptureError> {
        let api = AlsaApi::load().ok_or(CaptureError::BackendUnavailable)?;
        let mut hints: *mut *mut c_void = ptr::null_mut();
        let rc = unsafe { (api.device_name_hint)(-1, c"pcm".as_ptr(), &mut hints) };
        if rc < 0 || hints.is_null() {
            return Err(map_alsa_errno(rc, false));
        }
        let mut devices = Vec::new();
        unsafe {
            let mut cursor = hints;
            while !(*cursor).is_null() {
                let hint = *cursor;
                if let Some(name) = take_alsa_hint_string(api, hint, c"NAME") {
                    let desc = take_alsa_hint_string(api, hint, c"DESC");
                    let ioid = take_alsa_hint_string(api, hint, c"IOID");
                    if let Some(dev) = parse_alsa_hint(&name, desc.as_deref(), ioid.as_deref()) {
                        devices.push(dev);
                    }
                }
                cursor = cursor.add(1);
            }
            (api.device_name_free_hint)(hints);
        }
        Ok(devices)
    }

    enum CaptureStream {
        Pulse(PulseStream),
        Alsa(AlsaStream),
    }

    impl CaptureStream {
        fn format(&self) -> CaptureFormat {
            match self {
                Self::Pulse(s) => s.format(),
                Self::Alsa(s) => s.format(),
            }
        }

        fn read_packet(&mut self, pcm: &mut Pcm) -> Result<Option<f64>, CaptureError> {
            match self {
                Self::Pulse(s) => s.read_packet(pcm),
                Self::Alsa(s) => s.read_packet(pcm),
            }
        }

        fn stop(&mut self) -> Result<(), CaptureError> {
            match self {
                Self::Pulse(s) => s.stop(),
                Self::Alsa(s) => s.stop(),
            }
        }
    }

    fn open_pulse(
        target: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<CaptureStream, CaptureError> {
        let api = PulseApi::load().ok_or(CaptureError::BackendUnavailable)?;
        PulseStream::open(api, target, cancelled).map(CaptureStream::Pulse)
    }

    fn open_alsa(
        target: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<CaptureStream, CaptureError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(CaptureError::Cancelled);
        }
        let api = AlsaApi::load().ok_or(CaptureError::BackendUnavailable)?;
        AlsaStream::open(api, target).map(CaptureStream::Alsa)
    }

    fn list_devices() -> Vec<CaptureDevice> {
        let raw = match pulse_list_microphones() {
            Ok(devices) => devices,
            Err(CaptureError::BackendUnavailable) => alsa_list_microphones().unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        dedup_devices(raw)
    }

    fn open_target(id: &str, cancelled: &AtomicBool) -> Result<CaptureStream, String> {
        let selected = !id.is_empty();
        let target = parse_device_target(id).map_err(|e| e.into_message(selected))?;
        let res = match target {
            DeviceTarget::Default => match open_pulse(None, cancelled) {
                Ok(stream) => Ok(stream),
                Err(err) if should_fallback_to_alsa(target, err) => open_alsa(None, cancelled),
                Err(err) => Err(err),
            },
            DeviceTarget::Pulse(name) => open_pulse(Some(name), cancelled),
            DeviceTarget::Alsa(name) => open_alsa(Some(name), cancelled),
            DeviceTarget::Any(name) => match open_pulse(Some(name), cancelled) {
                Ok(stream) => Ok(stream),
                Err(err) if should_fallback_to_alsa(target, err) => {
                    open_alsa(Some(name), cancelled)
                }
                Err(err) => Err(err),
            },
        };
        res.map_err(|e| e.into_message(selected))
    }
}

#[cfg(target_os = "linux")]
pub(super) use runtime::{PcmSink, Recorder, microphones};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::dictation::pcm::Sample;

    #[test]
    fn error_mapping_covers_permission_device_and_backend_cases() {
        assert_eq!(
            map_pa_error(1, false, false).into_message(false),
            PERMISSION_DENIED
        );
        assert_eq!(
            map_pa_error(9, true, true).into_message(true),
            PERMISSION_DENIED
        );
        assert_eq!(map_pa_error(5, false, false).into_message(false), NO_MIC);
        assert_eq!(map_pa_error(5, true, false).into_message(true), MISSING);
        assert_eq!(map_pa_error(26, false, false).into_message(false), IN_USE);
        assert_eq!(
            map_pa_error(6, false, true),
            CaptureError::BackendUnavailable
        );
        assert_eq!(
            map_pa_error(11, false, true),
            CaptureError::BackendUnavailable
        );
        assert_eq!(map_pa_error(11, false, false), CaptureError::StartFailed);

        assert_eq!(
            map_alsa_errno(-13, false).into_message(false),
            PERMISSION_DENIED
        );
        assert_eq!(
            map_alsa_errno(-1, true).into_message(true),
            PERMISSION_DENIED
        );
        assert_eq!(map_alsa_errno(-16, false).into_message(false), IN_USE);
        assert_eq!(map_alsa_errno(-2, false).into_message(false), NO_MIC);
        assert_eq!(map_alsa_errno(-19, true).into_message(true), MISSING);
        assert_eq!(map_alsa_errno(-5, false).into_message(false), FAILED);
        assert_eq!(CaptureError::Cancelled.into_message(false), FAILED);
        assert!(!should_fallback_to_alsa(
            DeviceTarget::Default,
            CaptureError::Cancelled
        ));
    }

    #[test]
    fn filters_pulseaudio_monitor_sources_and_alsa_virtual_or_output_hints() {
        assert!(is_pa_monitor_source(
            "alsa_output.pci-0000.analog-stereo.monitor",
            0,
            true,
        ));
        assert!(is_pa_monitor_source("custom_monitor_name", 2, false));
        assert!(is_pa_monitor_source("custom_monitor_name", u32::MAX, true));
        assert!(is_pa_monitor_source("sink.monitor", u32::MAX, false));
        assert!(!is_pa_monitor_source(
            "alsa_input.usb-Blue_Yeti-00.mono-fallback",
            u32::MAX,
            false,
        ));

        assert_eq!(
            parse_pa_source(
                "alsa_output.pci-0000.analog-stereo.monitor",
                Some("Monitor of Built-in Audio"),
                0,
                true,
            ),
            None
        );
        assert_eq!(
            parse_pa_source(
                "alsa_input.usb-Blue_Yeti-00.mono-fallback",
                Some("Yeti Stereo Microphone Mono"),
                u32::MAX,
                false,
            ),
            Some(CaptureDevice {
                id: "pa:alsa_input.usb-Blue_Yeti-00.mono-fallback".into(),
                name: "Yeti Stereo Microphone Mono".into(),
            })
        );

        assert_eq!(parse_alsa_hint("null", Some("Discard all"), None), None);
        assert_eq!(parse_alsa_hint("default", Some("Default"), None), None);
        assert_eq!(
            parse_alsa_hint("pulse", Some("PulseAudio Sound Server"), None),
            None
        );
        assert_eq!(
            parse_alsa_hint("pipewire", Some("PipeWire Sound Server"), None),
            None
        );
        assert_eq!(
            parse_alsa_hint("pipewire:NODE=42", Some("PipeWire Node"), Some("Input")),
            None
        );
        assert_eq!(
            parse_alsa_hint("pulse:device=mic", Some("Pulse Virtual"), Some("Input")),
            None
        );
        assert_eq!(
            parse_alsa_hint("hdmi:CARD=PCH,DEV=0", Some("HDMI"), Some("Output")),
            None
        );
        assert_eq!(
            parse_alsa_hint(
                "plughw:CARD=Mic,DEV=0",
                Some("USB PnP Sound Device, USB Audio\nHardware device with conversions"),
                Some("Input"),
            ),
            Some(CaptureDevice {
                id: "alsa:plughw:CARD=Mic,DEV=0".into(),
                name: "USB PnP Sound Device, USB Audio · Hardware device with conversions".into(),
            })
        );
    }

    #[test]
    fn device_target_routing_fallback_and_dedup_invariants() {
        assert_eq!(parse_device_target(""), Ok(DeviceTarget::Default));
        assert_eq!(
            parse_device_target("pa:mic0"),
            Ok(DeviceTarget::Pulse("mic0"))
        );
        assert_eq!(
            parse_device_target("alsa:plughw:0,0"),
            Ok(DeviceTarget::Alsa("plughw:0,0"))
        );
        assert_eq!(
            parse_device_target("raw-mic"),
            Ok(DeviceTarget::Any("raw-mic"))
        );
        assert_eq!(
            parse_device_target("bad\0id"),
            Err(CaptureError::SelectedUnavailable)
        );
        assert_eq!(
            parse_device_target("pa:"),
            Err(CaptureError::SelectedUnavailable)
        );
        assert_eq!(
            parse_device_target("alsa:"),
            Err(CaptureError::SelectedUnavailable)
        );

        assert!(should_fallback_to_alsa(
            DeviceTarget::Default,
            CaptureError::BackendUnavailable
        ));
        assert!(should_fallback_to_alsa(
            DeviceTarget::Any("mic"),
            CaptureError::BackendUnavailable
        ));
        assert!(!should_fallback_to_alsa(
            DeviceTarget::Pulse("mic"),
            CaptureError::BackendUnavailable
        ));
        assert!(!should_fallback_to_alsa(
            DeviceTarget::Default,
            CaptureError::PermissionDenied
        ));
        assert!(!should_fallback_to_alsa(
            DeviceTarget::Default,
            CaptureError::NoMicrophone
        ));

        let deduped = dedup_devices(vec![
            CaptureDevice {
                id: "alsa:plughw:0,0".into(),
                name: "USB Mic".into(),
            },
            CaptureDevice {
                id: "alsa:plughw:0,0".into(),
                name: "Duplicate USB Mic".into(),
            },
            CaptureDevice {
                id: "".into(),
                name: "Invalid Empty Id".into(),
            },
        ]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].id, "alsa:plughw:0,0");
    }

    #[test]
    fn pulseaudio_buffer_holes_preserve_s16le_byte_phase() {
        // Case A: odd data (1 byte) + even hole (2 bytes) + remaining odd byte + aligned samples.
        let mut pcm = Pcm::new(Sample::Pcm16, 1, 16_000);
        let mut pending: Option<u8> = None;
        let mut scratch = Vec::new();
        let target: i16 = 0x1234;
        let target_bytes = target.to_le_bytes();

        assert!(
            consume_pa_s16le_fragment(&mut pcm, &mut pending, &mut scratch, Some(&[0x7f]), 1)
                .is_none()
        );
        assert!(pending.is_some());
        assert!(consume_pa_s16le_fragment(&mut pcm, &mut pending, &mut scratch, None, 2).is_some());
        assert_eq!(pending, Some(0));
        assert!(
            consume_pa_s16le_fragment(&mut pcm, &mut pending, &mut scratch, Some(&[0x00]), 1)
                .is_some()
        );
        assert!(pending.is_none());
        assert!(
            consume_pa_s16le_fragment(&mut pcm, &mut pending, &mut scratch, Some(&target_bytes), 2)
                .is_some()
        );
        assert_eq!(pcm.samples_since(0).last().copied(), Some(target));

        // Case B: odd hole (3 bytes) followed by odd data (1 byte) + aligned sample.
        let mut pcm2 = Pcm::new(Sample::Pcm16, 1, 16_000);
        let mut pending2: Option<u8> = None;
        let mut scratch2 = Vec::new();
        assert!(
            consume_pa_s16le_fragment(&mut pcm2, &mut pending2, &mut scratch2, None, 3).is_some()
        );
        assert_eq!(pending2, Some(0));
        assert!(
            consume_pa_s16le_fragment(&mut pcm2, &mut pending2, &mut scratch2, Some(&[0x00]), 1)
                .is_some()
        );
        assert!(pending2.is_none());
        assert!(
            consume_pa_s16le_fragment(
                &mut pcm2,
                &mut pending2,
                &mut scratch2,
                Some(&target_bytes),
                2
            )
            .is_some()
        );
        assert_eq!(pcm2.samples_since(0).last().copied(), Some(target));
    }
}
