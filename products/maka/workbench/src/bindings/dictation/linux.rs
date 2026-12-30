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
//! Loads `libpulse.so.0` (PulseAudio / PipeWire-pulse) dynamically via `dlopen` as the
//! primary backend and falls back to `libasound.so.2` (ALSA) when no PulseAudio-compatible
//! sound server is available. Using runtime `dlopen` avoids build-time native audio dev
//! header requirements and introduces zero additional Rust crate dependencies.

use super::pcm::{Pcm, Sample};
use std::{
    collections::HashSet,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use tokio::sync::oneshot;

const FAILED: &str = "dictation.error.microphone_start_failed";
const MISSING: &str = "dictation.error.selected_microphone_unavailable";
const NO_MIC: &str = "dictation.error.no_microphone";
const PERMISSION_DENIED: &str = "dictation.error.microphone_permission_denied";
const IN_USE: &str = "dictation.error.microphone_in_use";
const BUSY: &str = "dictation.error.already_active";

const PA_PREFIX: &str = "pa:";
const ALSA_PREFIX: &str = "alsa:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CaptureDevice {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureFormat {
    pub(crate) sample: Sample,
    pub(crate) channels: usize,
    pub(crate) rate: u32,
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

#[derive(Clone, Debug, PartialEq, Eq)]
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
        11 if connecting => CaptureError::BackendUnavailable, // PA_ERR_CONNECTIONTERMINATED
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

/// Decide whether a PulseAudio source entry represents a selectable microphone.
pub(crate) fn parse_pa_source(
    name: &str,
    description: Option<&str>,
    monitor_of_sink: u32,
    has_monitor_sink_name: bool,
) -> Option<CaptureDevice> {
    const PA_INVALID_INDEX: u32 = u32::MAX;
    let name = name.trim();
    if name.is_empty()
        || monitor_of_sink != PA_INVALID_INDEX
        || has_monitor_sink_name
        || name.ends_with(".monitor")
    {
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

/// Decide whether an ALSA `snd_device_name_hint` entry represents a selectable capture device.
pub(crate) fn parse_alsa_hint(
    name: &str,
    desc: Option<&str>,
    ioid: Option<&str>,
) -> Option<CaptureDevice> {
    let name = name.trim();
    if name.is_empty() || name == "null" || name == "default" || name == "discard" {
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
                .join(" — ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name.to_owned());
    Some(CaptureDevice {
        id: encode_alsa_device_id(name),
        name: display,
    })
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

pub(crate) trait AudioStream: Send {
    fn format(&self) -> CaptureFormat;
    /// Poll or read the next available audio packet and feed it into `pcm`.
    /// Returns `Ok(Some(level))` when frames were processed, or `Ok(None)` when no data is ready yet.
    fn read_packet(&mut self, pcm: &mut Pcm) -> Result<Option<f64>, CaptureError>;
    /// Stop the underlying capture stream cleanly.
    fn stop(&mut self) -> Result<(), CaptureError> {
        Ok(())
    }
}

pub(crate) trait AudioBackend: Send + Sync {
    fn list_microphones(&self) -> Result<Vec<CaptureDevice>, CaptureError>;
    fn open(
        &self,
        target: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<Box<dyn AudioStream>, CaptureError>;
}

pub(crate) struct FallbackBackend<P, S> {
    primary: P,
    secondary: S,
}

impl<P, S> FallbackBackend<P, S> {
    pub(crate) const fn new(primary: P, secondary: S) -> Self {
        Self { primary, secondary }
    }
}

impl<P: AudioBackend, S: AudioBackend> FallbackBackend<P, S> {
    pub(crate) fn list_devices(&self) -> Vec<CaptureDevice> {
        let raw = match self.primary.list_microphones() {
            Ok(devices) => devices,
            Err(CaptureError::BackendUnavailable) => {
                self.secondary.list_microphones().unwrap_or_default()
            }
            Err(_) => Vec::new(),
        };
        let mut seen = HashSet::new();
        raw.into_iter()
            .filter(|d| !d.id.is_empty() && !d.name.is_empty() && seen.insert(d.id.clone()))
            .collect()
    }

    pub(crate) fn open_target(
        &self,
        id: &str,
        cancelled: &AtomicBool,
    ) -> Result<Box<dyn AudioStream>, String> {
        let selected = !id.is_empty();
        let target = parse_device_target(id).map_err(|e| e.into_message(selected))?;
        let res = match target {
            DeviceTarget::Default => match self.primary.open(None, cancelled) {
                Ok(stream) => Ok(stream),
                Err(CaptureError::BackendUnavailable) => self.secondary.open(None, cancelled),
                Err(err) => Err(err),
            },
            DeviceTarget::Pulse(name) => self.primary.open(Some(name), cancelled),
            DeviceTarget::Alsa(name) => self.secondary.open(Some(name), cancelled),
            DeviceTarget::Any(name) => match self.primary.open(Some(name), cancelled) {
                Ok(stream) => Ok(stream),
                Err(CaptureError::BackendUnavailable) => self.secondary.open(Some(name), cancelled),
                Err(err) => Err(err),
            },
        };
        res.map_err(|e| e.into_message(selected))
    }
}

pub(super) struct PcmSink {
    pub(super) tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    pub(super) dropped: Arc<AtomicBool>,
}

#[derive(Default)]
struct ResultLevel {
    value: f64,
    error: Option<String>,
}

struct Lease(Arc<AtomicBool>);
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

pub(crate) struct RecorderCore {
    active_flag: Arc<AtomicBool>,
    worker: Mutex<Option<Worker>>,
    level: Arc<Mutex<ResultLevel>>,
}

impl RecorderCore {
    pub(crate) fn with_active_flag(active_flag: Arc<AtomicBool>) -> Self {
        Self {
            active_flag,
            worker: Mutex::new(None),
            level: Arc::new(Mutex::new(ResultLevel::default())),
        }
    }

    pub(crate) fn start_with<F>(
        &self,
        selected: bool,
        open_stream: F,
        pcm_sink: Option<PcmSink>,
    ) -> Result<oneshot::Receiver<Result<(), String>>, String>
    where
        F: FnOnce(&AtomicBool) -> Result<Box<dyn AudioStream>, String> + Send + 'static,
    {
        let mut slot = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_some() || self.active_flag.swap(true, Ordering::AcqRel) {
            return Err(BUSY.into());
        }
        let lease = Arc::new(Lease(self.active_flag.clone()));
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
        let join = thread::Builder::new()
            .name("dictation-capture".into())
            .spawn(move || {
                let _lease = capture_lease;
                let result = (|| {
                    let mut stream = match open_stream(&capture_cancelled) {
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
                                            Err(tokio::sync::mpsc::error::TrySendError::Full(_))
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

    pub(crate) fn level(&self) -> Result<f64, String> {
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

    pub(crate) fn cancel(&self) {
        drop(self.take_worker());
    }

    pub(crate) fn finish(&self, path: &Path) -> Result<bool, String> {
        let Some(worker) = self.take_worker() else {
            return Ok(false);
        };
        let audio = worker.join.join().map_err(|_| FAILED)?;
        *self
            .level
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = ResultLevel::default();
        if let Some(wav) = audio? {
            std::fs::write(path, wav).map_err(|e| e.to_string())?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

impl Drop for RecorderCore {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(target_os = "linux")]
fn global_active_flag() -> Arc<AtomicBool> {
    static ACTIVE: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    ACTIVE
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone()
}

#[cfg(target_os = "linux")]
pub(super) struct Recorder {
    core: RecorderCore,
}

#[cfg(target_os = "linux")]
impl Default for Recorder {
    fn default() -> Self {
        Self {
            core: RecorderCore::with_active_flag(global_active_flag()),
        }
    }
}

#[cfg(target_os = "linux")]
impl Recorder {
    pub(super) fn start(
        &self,
        id: String,
        pcm_sink: Option<PcmSink>,
    ) -> Result<oneshot::Receiver<Result<(), String>>, String> {
        let selected = !id.is_empty();
        self.core.start_with(
            selected,
            move |cancelled| ffi::system_backend().open_target(&id, cancelled),
            pcm_sink,
        )
    }

    pub(super) fn level(&self) -> Result<f64, String> {
        self.core.level()
    }

    pub(super) fn cancel(&self) {
        self.core.cancel();
    }

    pub(super) fn finish(&self, path: &Path) -> Result<bool, String> {
        self.core.finish(path)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn microphones() -> Vec<serde_json::Value> {
    thread::spawn(|| {
        ffi::system_backend()
            .list_devices()
            .into_iter()
            .map(|dev| serde_json::json!({ "id": dev.id, "name": dev.name }))
            .collect()
    })
    .join()
    .unwrap_or_default()
}

#[cfg(any(target_os = "linux", all(unix, test)))]
#[allow(dead_code)]
mod ffi {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
    use std::ptr;
    use std::time::Instant;

    const CAPTURE_RATE: u32 = 16_000;
    const CAPTURE_CHANNELS: u8 = 1;
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    const LIST_TIMEOUT: Duration = Duration::from_secs(2);

    // -------------------------------------------------------------------------
    // Dynamic library loader helper (cached for process lifetime; never dlclose
    // libpulse/libasound to avoid glibc TLS destructor issues).
    // -------------------------------------------------------------------------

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
    struct PaStream {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct PaOperation {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct PaSampleSpec {
        pub(super) format: c_int,
        pub(super) rate: u32,
        pub(super) channels: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct PaChannelMap {
        pub(super) channels: u8,
        pub(super) map: [c_int; PA_CHANNELS_MAX],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct PaCvolume {
        pub(super) channels: u8,
        pub(super) values: [u32; PA_CHANNELS_MAX],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct PaBufferAttr {
        pub(super) maxlength: u32,
        pub(super) tlength: u32,
        pub(super) prebuf: u32,
        pub(super) minreq: u32,
        pub(super) fragsize: u32,
    }

    /// Prefix of PulseAudio's `pa_source_info` (`pulse/introspect.h`), ABI-frozen in `libpulse.so.0`.
    #[repr(C)]
    pub(super) struct PaSourceInfo {
        pub(super) name: *const c_char,
        pub(super) index: u32,
        pub(super) description: *const c_char,
        pub(super) sample_spec: PaSampleSpec,
        pub(super) channel_map: PaChannelMap,
        pub(super) owner_module: u32,
        pub(super) volume: PaCvolume,
        pub(super) mute: c_int,
        pub(super) monitor_of_sink: u32,
        pub(super) monitor_of_sink_name: *const c_char,
    }

    type PaSourceInfoCb =
        unsafe extern "C" fn(*mut PaContext, *const PaSourceInfo, c_int, *mut c_void);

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
                    operation_get_state: load_sym(handle, b"pa_operation_get_state\0")?,
                    operation_cancel: load_sym(handle, b"pa_operation_cancel\0")?,
                    operation_unref: load_sym(handle, b"pa_operation_unref\0")?,
                    stream_new: load_sym(handle, b"pa_stream_new\0")?,
                    stream_connect_record: load_sym(handle, b"pa_stream_connect_record\0")?,
                    stream_get_state: load_sym(handle, b"pa_stream_get_state\0")?,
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

    // SAFETY: PaSession is created and driven exclusively on one owning capture/enumeration thread.
    unsafe impl Send for PaSession {}

    impl PaSession {
        fn connect(api: &'static PulseApi, cancelled: &AtomicBool) -> Result<Self, CaptureError> {
            let mainloop = unsafe { (api.mainloop_new)() };
            if mainloop.is_null() {
                return Err(CaptureError::StartFailed);
            }
            let ml_api = unsafe { (api.mainloop_get_api)(mainloop) };
            if ml_api.is_null() {
                unsafe { (api.mainloop_free)(mainloop) };
                return Err(CaptureError::StartFailed);
            }
            let context = unsafe { (api.context_new)(ml_api, c"Maka".as_ptr()) };
            if context.is_null() {
                unsafe { (api.mainloop_free)(mainloop) };
                return Err(CaptureError::StartFailed);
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

    struct PulseStream {
        session: PaSession,
        stream: *mut PaStream,
        selected: bool,
        disconnected: bool,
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
            let mut this = Self {
                session,
                stream,
                selected,
                disconnected: true,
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
                    PA_STREAM_READY => return Ok(this),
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
    }

    impl AudioStream for PulseStream {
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
                if !self.disconnected {
                    self.disconnected = true;
                    (self.session.api.stream_disconnect)(self.stream);
                }
                (self.session.api.stream_unref)(self.stream);
            }
        }
    }

    pub(super) struct PulseBackend;

    impl AudioBackend for PulseBackend {
        fn list_microphones(&self) -> Result<Vec<CaptureDevice>, CaptureError> {
            let api = PulseApi::load().ok_or(CaptureError::BackendUnavailable)?;
            struct ListState {
                devices: Vec<CaptureDevice>,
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
                if eol != 0 {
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

            // Keep UnsafeCell state in outer scope so it strictly outlives PaSession teardown
            // and never creates overlapping references while on_source mutates through raw pointer.
            let state = std::cell::UnsafeCell::new(ListState {
                devices: Vec::new(),
                done: false,
            });
            let never_cancelled = AtomicBool::new(false);
            {
                let session = PaSession::connect(api, &never_cancelled)?;
                let op = unsafe {
                    (api.context_get_source_info_list)(
                        session.context,
                        on_source,
                        state.get().cast(),
                    )
                };
                if op.is_null() {
                    let err = unsafe { (api.context_errno)(session.context) };
                    return Err(map_pa_error(err, false, false));
                }
                let deadline = Instant::now() + LIST_TIMEOUT;
                while !unsafe { (*state.get()).done }
                    && unsafe { (api.operation_get_state)(op) } == PA_OPERATION_RUNNING
                {
                    unsafe { (api.mainloop_iterate)(session.mainloop, 0, ptr::null_mut()) };
                    let ctx_state = unsafe { (api.context_get_state)(session.context) };
                    if matches!(ctx_state, PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED) {
                        break;
                    }
                    if Instant::now() >= deadline {
                        unsafe { (api.operation_cancel)(op) };
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                unsafe { (api.operation_unref)(op) };
                // Drop session here while state is still alive on stack.
            }
            Ok(state.into_inner().devices)
        }

        fn open(
            &self,
            target: Option<&str>,
            cancelled: &AtomicBool,
        ) -> Result<Box<dyn AudioStream>, CaptureError> {
            let api = PulseApi::load().ok_or(CaptureError::BackendUnavailable)?;
            Ok(Box::new(PulseStream::open(api, target, cancelled)?))
        }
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

    #[cfg(target_os = "linux")]
    const ALSA_ESTRPIPE: c_long = libc::ESTRPIPE as c_long;
    #[cfg(not(target_os = "linux"))]
    const ALSA_ESTRPIPE: c_long = 86;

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
                    pcm_hw_params_set_channels_near: load_sym(
                        handle,
                        b"snd_pcm_hw_params_set_channels_near\0",
                    )?,
                    pcm_hw_params_set_rate_near: load_sym(
                        handle,
                        b"snd_pcm_hw_params_set_rate_near\0",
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
                let rc = unsafe { (api.pcm_start)(handle) };
                if rc < 0 && rc != -libc::EAGAIN && rc != -libc::EINTR {
                    return Err(map_alsa_errno(rc, selected));
                }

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
    }

    impl AudioStream for AlsaStream {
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
                // Capture buffer overrun: re-prepare and continue.
                let rc = unsafe { (self.api.pcm_prepare)(self.handle) };
                if rc < 0 {
                    return Err(map_alsa_errno(rc, self.selected));
                }
                let _ = unsafe { (self.api.pcm_start)(self.handle) };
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
                    let _ = unsafe { (self.api.pcm_start)(self.handle) };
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

    pub(super) struct AlsaBackend;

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

    impl AudioBackend for AlsaBackend {
        fn list_microphones(&self) -> Result<Vec<CaptureDevice>, CaptureError> {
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
                        if let Some(dev) = parse_alsa_hint(&name, desc.as_deref(), ioid.as_deref())
                        {
                            devices.push(dev);
                        }
                    }
                    cursor = cursor.add(1);
                }
                (api.device_name_free_hint)(hints);
            }
            Ok(devices)
        }

        fn open(
            &self,
            target: Option<&str>,
            cancelled: &AtomicBool,
        ) -> Result<Box<dyn AudioStream>, CaptureError> {
            if cancelled.load(Ordering::Acquire) {
                return Err(CaptureError::Cancelled);
            }
            let api = AlsaApi::load().ok_or(CaptureError::BackendUnavailable)?;
            Ok(Box::new(AlsaStream::open(api, target)?))
        }
    }

    pub(super) fn system_backend() -> FallbackBackend<PulseBackend, AlsaBackend> {
        FallbackBackend::new(PulseBackend, AlsaBackend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct ScriptedStream {
        format: CaptureFormat,
        packets: VecDeque<Result<Option<Vec<u8>>, CaptureError>>,
        stop_result: Result<(), CaptureError>,
    }

    impl AudioStream for ScriptedStream {
        fn format(&self) -> CaptureFormat {
            self.format
        }

        fn read_packet(&mut self, pcm: &mut Pcm) -> Result<Option<f64>, CaptureError> {
            match self.packets.pop_front() {
                Some(Ok(Some(bytes))) => {
                    let stride = self.format.sample.width() * self.format.channels;
                    let frames = bytes.len() / stride;
                    Ok(Some(pcm.packet(frames, Some(&bytes))))
                }
                Some(Ok(None)) => Ok(None),
                Some(Err(err)) => Err(err),
                None => Ok(None),
            }
        }

        fn stop(&mut self) -> Result<(), CaptureError> {
            self.stop_result
        }
    }

    struct MockBackend {
        devices: Result<Vec<CaptureDevice>, CaptureError>,
        open_result: Mutex<Option<Result<Box<dyn AudioStream>, CaptureError>>>,
        opened_targets: Mutex<Vec<Option<String>>>,
    }

    impl MockBackend {
        fn unavailable() -> Self {
            Self {
                devices: Err(CaptureError::BackendUnavailable),
                open_result: Mutex::new(Some(Err(CaptureError::BackendUnavailable))),
                opened_targets: Mutex::new(Vec::new()),
            }
        }

        fn with_devices(devices: Vec<CaptureDevice>) -> Self {
            Self {
                devices: Ok(devices),
                open_result: Mutex::new(None),
                opened_targets: Mutex::new(Vec::new()),
            }
        }

        fn with_open(result: Result<Box<dyn AudioStream>, CaptureError>) -> Self {
            Self {
                devices: Ok(Vec::new()),
                open_result: Mutex::new(Some(result)),
                opened_targets: Mutex::new(Vec::new()),
            }
        }
    }

    impl AudioBackend for MockBackend {
        fn list_microphones(&self) -> Result<Vec<CaptureDevice>, CaptureError> {
            self.devices.clone()
        }

        fn open(
            &self,
            target: Option<&str>,
            _cancelled: &AtomicBool,
        ) -> Result<Box<dyn AudioStream>, CaptureError> {
            self.opened_targets
                .lock()
                .unwrap()
                .push(target.map(str::to_owned));
            self.open_result
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Err(CaptureError::StartFailed))
        }
    }

    #[test]
    fn maps_pulseaudio_and_alsa_errors_to_canonical_i18n_keys() {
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
    }

    #[test]
    fn filters_pulseaudio_monitor_sources_and_alsa_output_hints() {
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
                name: "USB PnP Sound Device, USB Audio — Hardware device with conversions".into(),
            })
        );
    }

    #[test]
    fn device_target_routing_and_fallback_respects_backend_prefix() {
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

        // PulseAudio unavailable -> falls back to ALSA for enumeration & default open.
        let fallback = FallbackBackend::new(
            MockBackend::unavailable(),
            MockBackend::with_devices(vec![
                CaptureDevice {
                    id: "alsa:plughw:0,0".into(),
                    name: "USB Mic".into(),
                },
                CaptureDevice {
                    id: "alsa:plughw:0,0".into(),
                    name: "Duplicate USB Mic".into(),
                },
            ]),
        );
        let devices = fallback.list_devices();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, "alsa:plughw:0,0");

        // Explicit pa: device must NOT fall back to ALSA when PulseAudio is absent.
        let pa_selected = FallbackBackend::new(
            MockBackend::unavailable(),
            MockBackend::with_open(Ok(Box::new(ScriptedStream {
                format: CaptureFormat {
                    sample: Sample::Pcm16,
                    channels: 1,
                    rate: 16_000,
                },
                packets: VecDeque::new(),
                stop_result: Ok(()),
            }))),
        );
        let not_cancelled = AtomicBool::new(false);
        let err = pa_selected
            .open_target("pa:my-mic", &not_cancelled)
            .err()
            .unwrap();
        assert_eq!(err, MISSING);
        assert!(
            pa_selected
                .secondary
                .opened_targets
                .lock()
                .unwrap()
                .is_empty()
        );

        // Permission error from PulseAudio must NOT silently fall back to ALSA.
        let denied = FallbackBackend::new(
            MockBackend::with_open(Err(CaptureError::PermissionDenied)),
            MockBackend::with_open(Ok(Box::new(ScriptedStream {
                format: CaptureFormat {
                    sample: Sample::Pcm16,
                    channels: 1,
                    rate: 16_000,
                },
                packets: VecDeque::new(),
                stop_result: Ok(()),
            }))),
        );
        let err = denied.open_target("", &not_cancelled).err().unwrap();
        assert_eq!(err, PERMISSION_DENIED);
    }

    #[tokio::test]
    async fn recorder_core_streams_pcm_resamples_writes_wav_and_enforces_single_lease() {
        let active = Arc::new(AtomicBool::new(false));
        let recorder = RecorderCore::with_active_flag(active.clone());

        // 48 kHz stereo PCM16 (960 frames = 20 ms -> 320 mono 16 kHz samples).
        let mut stereo_48k = Vec::with_capacity(960 * 4);
        for _ in 0..960 {
            let sample: i16 = 4000;
            stereo_48k.extend_from_slice(&sample.to_le_bytes());
            stereo_48k.extend_from_slice(&sample.to_le_bytes());
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<i16>>(8);
        let dropped = Arc::new(AtomicBool::new(false));
        let sink = PcmSink {
            tx,
            dropped: dropped.clone(),
        };

        let started = recorder
            .start_with(
                false,
                move |_| {
                    Ok(Box::new(ScriptedStream {
                        format: CaptureFormat {
                            sample: Sample::Pcm16,
                            channels: 2,
                            rate: 48_000,
                        },
                        packets: VecDeque::from(vec![Ok(Some(stereo_48k)), Ok(None)]),
                        stop_result: Ok(()),
                    }))
                },
                Some(sink),
            )
            .unwrap();
        started.await.unwrap().unwrap();

        // Second concurrent start must be rejected with already_active.
        let busy_err = recorder
            .start_with(false, |_| Err(FAILED.into()), None)
            .err()
            .unwrap();
        assert_eq!(busy_err, BUSY);

        let chunk = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(chunk.len(), 320);
        assert!(chunk.iter().all(|&s| (3990..=4010).contains(&s)));
        assert!(!dropped.load(Ordering::Acquire));

        let level = recorder.level().unwrap();
        assert!(level > 0.0 && level <= 1.0, "unexpected level {level}");

        let dir = tempfile::tempdir().unwrap();
        let wav_path = dir.path().join("speech.wav");
        assert!(recorder.finish(&wav_path).unwrap());
        let wav = std::fs::read(&wav_path).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 320 * 2);
        // Active lease must be released after finish.
        assert!(!active.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn recorder_core_surfaces_mid_stream_error_and_marks_overflow() {
        let active = Arc::new(AtomicBool::new(false));
        let recorder = RecorderCore::with_active_flag(active);

        let (tx, _rx) = tokio::sync::mpsc::channel::<Vec<i16>>(1);
        tx.try_send(vec![1; 16]).unwrap(); // Fill channel so next send overflows.
        let dropped = Arc::new(AtomicBool::new(false));

        let frame_bytes: Vec<u8> = vec![1000i16; 320]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();

        let started = recorder
            .start_with(
                true,
                move |_| {
                    Ok(Box::new(ScriptedStream {
                        format: CaptureFormat {
                            sample: Sample::Pcm16,
                            channels: 1,
                            rate: 16_000,
                        },
                        packets: VecDeque::from(vec![
                            Ok(Some(frame_bytes)),
                            Err(CaptureError::SelectedUnavailable),
                        ]),
                        stop_result: Ok(()),
                    }))
                },
                Some(PcmSink {
                    tx,
                    dropped: dropped.clone(),
                }),
            )
            .unwrap();
        started.await.unwrap().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let err = recorder.finish(&dir.path().join("speech.wav")).unwrap_err();
        assert_eq!(err, MISSING);
        assert!(dropped.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn recorder_core_releases_lease_on_open_failure_and_cancel() {
        let active = Arc::new(AtomicBool::new(false));
        let recorder = RecorderCore::with_active_flag(active.clone());

        let started = recorder
            .start_with(false, |_| Err(PERMISSION_DENIED.into()), None)
            .unwrap();
        assert_eq!(started.await.unwrap().unwrap_err(), PERMISSION_DENIED);
        assert_eq!(recorder.level().unwrap_err(), PERMISSION_DENIED);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            recorder.finish(&dir.path().join("speech.wav")).unwrap_err(),
            PERMISSION_DENIED
        );
        assert!(!active.load(Ordering::Acquire));

        // Start a live stream and cancel cleanly without writing a WAV file.
        let started = recorder
            .start_with(
                false,
                |_| {
                    Ok(Box::new(ScriptedStream {
                        format: CaptureFormat {
                            sample: Sample::Pcm16,
                            channels: 1,
                            rate: 16_000,
                        },
                        packets: VecDeque::new(),
                        stop_result: Ok(()),
                    }))
                },
                None,
            )
            .unwrap();
        started.await.unwrap().unwrap();
        recorder.cancel();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while active.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !active.load(Ordering::Acquire),
            "active lease must be released promptly after cancel"
        );
    }

    #[test]
    fn pulseaudio_buffer_holes_preserve_s16le_byte_phase() {
        // Case A: odd data (1 byte) + even hole (2 bytes) + remaining odd byte + aligned samples.
        // Without preserving the odd hole remainder, subsequent samples would be byte-swapped.
        let mut pcm = Pcm::new(Sample::Pcm16, 1, 16_000);
        let mut pending: Option<u8> = None;
        let mut scratch = Vec::new();
        let target: i16 = 0x1234;
        let [lo, hi] = target.to_le_bytes();

        // 1 stray byte -> carried in pending
        assert!(
            consume_pa_s16le_fragment(&mut pcm, &mut pending, &mut scratch, Some(&[lo]), 1)
                .is_none()
        );
        assert_eq!(pending, Some(lo));

        // 2-byte hole: carry(1) + hole(2) = 3 bytes -> 1 silence frame + 1 pending silence byte (0)
        assert!(consume_pa_s16le_fragment(&mut pcm, &mut pending, &mut scratch, None, 2).is_some());
        assert_eq!(pending, Some(0));
        assert_eq!(pcm.samples_since(0), &[0]);

        // 1 stray byte completing the odd hole frame + 2 aligned samples [0x1234, 0x1234]
        let payload = [0x00, lo, hi, lo, hi];
        assert!(
            consume_pa_s16le_fragment(
                &mut pcm,
                &mut pending,
                &mut scratch,
                Some(&payload),
                payload.len()
            )
            .is_some()
        );
        assert_eq!(pending, None);
        assert_eq!(pcm.samples_since(0), &[0, 0, target, target]);

        // Case B: aligned stream + 1-byte odd hole + 1-byte odd tail + aligned sample.
        let mut pcm2 = Pcm::new(Sample::Pcm16, 1, 16_000);
        let mut pending2: Option<u8> = None;
        assert!(
            consume_pa_s16le_fragment(&mut pcm2, &mut pending2, &mut scratch, Some(&[lo, hi]), 2)
                .is_some()
        );
        assert!(
            consume_pa_s16le_fragment(&mut pcm2, &mut pending2, &mut scratch, None, 1).is_none()
        );
        assert_eq!(pending2, Some(0));
        let recovery = [0x00, lo, hi];
        assert!(
            consume_pa_s16le_fragment(&mut pcm2, &mut pending2, &mut scratch, Some(&recovery), 3)
                .is_some()
        );
        assert_eq!(pending2, None);
        assert_eq!(pcm2.samples_since(0), &[target, 0, target]);

        // Case C: 1-byte odd data + 1-byte odd hole -> cancels out cleanly to 1 silence frame.
        let mut pcm3 = Pcm::new(Sample::Pcm16, 1, 16_000);
        let mut pending3: Option<u8> = None;
        assert!(
            consume_pa_s16le_fragment(&mut pcm3, &mut pending3, &mut scratch, Some(&[lo]), 1)
                .is_none()
        );
        assert!(
            consume_pa_s16le_fragment(&mut pcm3, &mut pending3, &mut scratch, None, 1).is_some()
        );
        assert_eq!(pending3, None);
        assert!(
            consume_pa_s16le_fragment(&mut pcm3, &mut pending3, &mut scratch, Some(&[lo, hi]), 2)
                .is_some()
        );
        assert_eq!(pcm3.samples_since(0), &[0, target]);
    }

    #[tokio::test]
    async fn recorder_core_cancels_promptly_while_opening_stream() {
        let active = Arc::new(AtomicBool::new(false));
        let recorder = RecorderCore::with_active_flag(active.clone());
        let (entered_tx, entered_rx) = oneshot::channel::<()>();

        let started = recorder
            .start_with(
                false,
                move |cancelled| {
                    let _ = entered_tx.send(());
                    while !cancelled.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(CaptureError::Cancelled.into_message(false))
                },
                None,
            )
            .unwrap();

        tokio::time::timeout(Duration::from_secs(2), entered_rx)
            .await
            .unwrap()
            .unwrap();
        recorder.cancel();

        // Worker must exit promptly and release active lease without waiting for a multi-second timeout.
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while active.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !active.load(Ordering::Acquire),
            "cancel during open_stream must release lease promptly"
        );
        assert!(started.await.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn pulseaudio_ffi_struct_layouts_match_libpulse_abi() {
        assert_eq!(std::mem::size_of::<ffi::PaSampleSpec>(), 12);
        assert_eq!(std::mem::size_of::<ffi::PaBufferAttr>(), 20);
        assert_eq!(std::mem::size_of::<ffi::PaChannelMap>(), 132);
        assert_eq!(std::mem::size_of::<ffi::PaCvolume>(), 132);
        // Verify monitor_of_sink offset on 64-bit platforms matches libpulse.so.0 ABI:
        // name(0..8) + index(8..12) + pad(12..16) + desc(16..24) + sample_spec(24..36)
        // + channel_map(36..168) + owner_module(168..172) + volume(172..304) + mute(304..308)
        // -> monitor_of_sink at 308, monitor_of_sink_name at 312.
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(
                std::mem::offset_of!(ffi::PaSourceInfo, monitor_of_sink),
                308
            );
            assert_eq!(
                std::mem::offset_of!(ffi::PaSourceInfo, monitor_of_sink_name),
                312
            );
        }
    }
}
