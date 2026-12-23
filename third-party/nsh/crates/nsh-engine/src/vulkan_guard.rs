//! Android Vulkan driver crash guard.
//!
//! Some Android GPUs open a Vulkan device cleanly and then crash inside the
//! driver (for example a null dereference in `vkQueueSubmit`), killing the
//! process before wgpu can fall back to OpenGL ES. Rather than maintaining an
//! exhaustive list of every broken device by hand, this guard records a
//! short-lived trial marker when a process is about to use Vulkan, clears it
//! once the first [`SETTLE_FRAMES`] frames render cleanly, and—only if a
//! previous process died before completing those frames—inspects its exit
//! record on the next launch and adds a crashing GPU + driver + OS build
//! combination to a per-device blocklist in `files/nsh`.
//!
//! Normal launches that complete [`SETTLE_FRAMES`] frames remove the trial
//! marker, so subsequent launches do no `ActivityManager` IPC, start no helper
//! thread, and never delay opening a renderer.
//!
//! How an unsettled previous launch is judged:
//!
//! - **Android 12+ (API 31+):** `ApplicationExitInfo` supplies a protobuf
//!   tombstone for `REASON_CRASH_NATIVE`. The driver is blocked when the
//!   crashing thread's backtrace contains a Vulkan library (`libvulkan.so`,
//!   `vulkan.*.so`, or `libvulkan_*.so`), or when the system omitted or
//!   truncated the tombstone before the crashing thread. Confirmed non-Vulkan
//!   native crashes, Java crashes, ANRs, LMK kills and user swipes never block
//!   Vulkan.
//! - **Android 11 (API 30):** `ApplicationExitInfo` reports the exit reason
//!   without a native tombstone. The driver is blocked only when the previous
//!   process died with `REASON_CRASH_NATIVE`.
//! - **Android 10 and below (API 29 and below):** `ApplicationExitInfo` is
//!   unavailable. The driver is blocked whenever the previous process died
//!   before completing its first [`SETTLE_FRAMES`] frames.
//!
//! Entries include the Android build fingerprint (`Build.FINGERPRINT`), because
//! low-end drivers often omit `VK_KHR_driver_properties` (reporting `"?"`).
//! When the OS updates (and typically ships a new driver), entries for older
//! fingerprints are pruned and Vulkan is tried again.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Map, Value};

/// File name inside the platform's support directory (`files/nsh`).
///
/// Multi-process Android apps share this file (last write wins for `pending`);
/// secondary processes share the same device GPU/driver and rarely mount
/// shaders concurrently with the main process.
const STATE_FILE: &str = "vulkan-guard.json";
/// Current on-disk schema version.
const SCHEMA_VERSION: u64 = 1;
/// Number of completed Vulkan frames before a launch's trial marker is cleared.
const SETTLE_FRAMES: u32 = 3;
/// Clock jitter allowance (ms) when comparing `ApplicationExitInfo.getTimestamp`
/// against the time the trial marker was written.
const TIMESTAMP_SLACK_MS: i64 = 5_000;
/// Maximum number of frames scanned on the crashing thread of a tombstone.
const MAX_BACKTRACE_FRAMES: usize = 64;
/// Maximum number of blocked entries retained on disk.
const MAX_BLOCKED_ENTRIES: usize = 16;

/// Android `ApplicationExitInfo` exit classification relevant to the guard.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// `ApplicationExitInfo.REASON_CRASH_NATIVE` (5).
    NativeCrash,
    /// Any other exit reason (normal exit, Java crash, ANR, LMK, user swipe).
    Other,
}

/// Information the Android platform layer reads from `ApplicationExitInfo` for
/// the previous launch's unsettled Vulkan trial.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousExit {
    /// Process id from `ApplicationExitInfo.getPid()`.
    pub pid: u32,
    /// Exit time in Unix milliseconds from `ApplicationExitInfo.getTimestamp()`.
    pub timestamp_ms: i64,
    /// Whether `ApplicationExitInfo.getReason()` was `REASON_CRASH_NATIVE`.
    pub reason: ExitReason,
    /// Raw protobuf tombstone bytes from `getTraceInputStream()` (API 31+).
    pub trace: Option<Vec<u8>>,
}

/// Request returned by [`VulkanGuard::open`] when the platform should query
/// `ApplicationExitInfo` for a previous process that died before settling.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingLookup {
    /// PID of the previous process that opened Vulkan and died before settling.
    pub pid: u32,
    /// Whether `getTraceInputStream()` should be read when `REASON_CRASH_NATIVE`
    /// is found (Android 12+ / API 31+).
    pub needs_trace: bool,
}

/// Identifies a Vulkan GPU + driver + OS build combination.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DriverKey {
    vendor: u32,
    device: u32,
    name: String,
    driver: String,
    driver_info: String,
    build_fingerprint: String,
}

impl DriverKey {
    fn from_adapter(adapter: &wgpu::AdapterInfo, build_fingerprint: &str) -> Self {
        Self {
            vendor: adapter.vendor,
            device: adapter.device,
            name: adapter.name.clone(),
            driver: adapter.driver.clone(),
            driver_info: adapter.driver_info.clone(),
            build_fingerprint: build_fingerprint.to_owned(),
        }
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("vendor".into(), Value::from(self.vendor));
        obj.insert("device".into(), Value::from(self.device));
        obj.insert("name".into(), Value::from(self.name.as_str()));
        obj.insert("driver".into(), Value::from(self.driver.as_str()));
        obj.insert("driver_info".into(), Value::from(self.driver_info.as_str()));
        obj.insert(
            "build_fingerprint".into(),
            Value::from(self.build_fingerprint.as_str()),
        );
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            vendor: u32::try_from(obj.get("vendor")?.as_u64()?).ok()?,
            device: u32::try_from(obj.get("device")?.as_u64()?).ok()?,
            name: obj.get("name")?.as_str()?.to_owned(),
            driver: obj.get("driver")?.as_str()?.to_owned(),
            driver_info: obj.get("driver_info")?.as_str()?.to_owned(),
            build_fingerprint: obj.get("build_fingerprint")?.as_str()?.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingTrial {
    pid: u32,
    sdk_int: i32,
    recorded_ms: i64,
    key: DriverKey,
}

impl PendingTrial {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("pid".into(), Value::from(self.pid));
        obj.insert("sdk_int".into(), Value::from(self.sdk_int));
        obj.insert("recorded_ms".into(), Value::from(self.recorded_ms));
        obj.insert("key".into(), self.key.to_json());
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            pid: u32::try_from(obj.get("pid")?.as_u64()?).ok()?,
            sdk_int: i32::try_from(obj.get("sdk_int")?.as_i64()?).ok()?,
            recorded_ms: obj.get("recorded_ms")?.as_i64()?,
            key: DriverKey::from_json(obj.get("key")?)?,
        })
    }
}

#[derive(Debug, Default)]
struct DiskState {
    pending: Option<PendingTrial>,
    blocked: Vec<DriverKey>,
}

impl DiskState {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("version".into(), Value::from(SCHEMA_VERSION));
        if let Some(pending) = &self.pending {
            obj.insert("pending".into(), pending.to_json());
        }
        obj.insert(
            "blocked".into(),
            Value::Array(self.blocked.iter().map(DriverKey::to_json).collect()),
        );
        Value::Object(obj)
    }

    fn from_json(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let obj = value.as_object()?;
        if obj.get("version")?.as_u64()? != SCHEMA_VERSION {
            return None;
        }
        let pending = obj.get("pending").and_then(PendingTrial::from_json);
        let blocked = obj
            .get("blocked")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(DriverKey::from_json).collect())
            .unwrap_or_default();
        Some(Self { pending, blocked })
    }
}

struct Inner {
    /// Whether the startup check of any previous launch's unsettled trial has
    /// completed. Readers block on `ready` until this is `true`.
    evaluated: bool,
    /// Previous launch's unsettled trial while waiting for `finish_evaluation`.
    previous_pending: Option<PendingTrial>,
    /// Current launch's active unsettled trial (written before `request_device`,
    /// cleared once [`SETTLE_FRAMES`] frames succeed).
    current_pending: Option<PendingTrial>,
    /// Driver that already completed [`SETTLE_FRAMES`] frames in this process,
    /// so a second device (for example `GpuViews` after `Renderer`) does not
    /// re-create an on-disk trial marker.
    settled_key: Option<DriverKey>,
    /// Number of Vulkan devices currently being opened or open in this process.
    active_opens: u32,
    /// Drivers blocked for the current OS build fingerprint.
    blocked: Vec<DriverKey>,
}

/// Process-scoped guard shared between shader views and GPU views.
///
/// Created by the Android platform layer with the app's internal support
/// directory (`files/nsh`) and passed into `Renderer` and `GpuViews`. No global
/// singleton lives in `nsh-engine`.
#[doc(hidden)]
pub struct VulkanGuard {
    path: PathBuf,
    build_fingerprint: String,
    current_pid: u32,
    sdk_int: i32,
    /// Fast-path gate so `note_frame_succeeded` avoids taking the mutex once
    /// the first [`SETTLE_FRAMES`] frames have completed and cleared `pending`.
    settled_fast: AtomicBool,
    frames_succeeded: AtomicU32,
    inner: Mutex<Inner>,
    ready: Condvar,
}

impl VulkanGuard {
    /// Loads existing guard state from `dir` (`files/nsh`).
    ///
    /// Returns the guard and an optional [`PendingLookup`]. When `Some`, the
    /// previous process died before completing [`SETTLE_FRAMES`] Vulkan frames,
    /// and the caller should query Android's `ApplicationExitInfo` (typically
    /// on a background thread) and pass the result to
    /// [`Self::finish_evaluation`]. When `None` (the common case after any
    /// normal launch), the guard is ready at once with no IPC.
    pub fn open(
        dir: PathBuf,
        build_fingerprint: String,
        current_pid: u32,
        sdk_int: i32,
    ) -> (Arc<Self>, Option<PendingLookup>) {
        let path = dir.join(STATE_FILE);
        let mut disk = read_state(&path).unwrap_or_default();

        // Drop entries from older OS builds so an OTA driver update gets a
        // fresh chance on Vulkan.
        let before = disk.blocked.len();
        if !build_fingerprint.is_empty() {
            disk.blocked
                .retain(|entry| entry.build_fingerprint == build_fingerprint);
        }
        let mut dirty = disk.blocked.len() != before;

        // Ignore a stale marker carrying our own PID (possible only after PID
        // wraparound or repeated init in tests) or from an older OS build (an
        // OTA update typically ships a new Vulkan driver).
        let had_pending = disk.pending.is_some();
        let previous = disk.pending.take().filter(|p| {
            p.pid != current_pid
                && (build_fingerprint.is_empty() || p.key.build_fingerprint == build_fingerprint)
        });
        if had_pending && previous.is_none() {
            dirty = true;
        }

        let (evaluated, previous_pending, lookup) = match previous {
            None => (true, None, None),
            Some(prev) if sdk_int < 30 || prev.sdk_int < 30 => {
                // Android 10 and below: no ApplicationExitInfo; an unsettled
                // marker means the previous launch died before completing its
                // first frames.
                log::warn!(
                    "shaders: previous process (pid {}) exited before completing {} Vulkan frames on {} ({}); using OpenGL ES",
                    prev.pid,
                    SETTLE_FRAMES,
                    prev.key.name,
                    prev.key.driver_info,
                );
                push_blocked(&mut disk.blocked, prev.key);
                dirty = true;
                (true, None, None)
            }
            Some(prev) => {
                let lookup = PendingLookup {
                    pid: prev.pid,
                    needs_trace: sdk_int >= 31 && prev.sdk_int >= 31,
                };
                (false, Some(prev), Some(lookup))
            }
        };

        if dirty {
            let state = DiskState {
                pending: None,
                blocked: disk.blocked.clone(),
            };
            write_state(&path, &state, current_pid);
        }

        let guard = Arc::new(Self {
            path,
            build_fingerprint,
            current_pid,
            sdk_int,
            settled_fast: AtomicBool::new(false),
            frames_succeeded: AtomicU32::new(0),
            inner: Mutex::new(Inner {
                evaluated,
                previous_pending,
                current_pending: None,
                settled_key: None,
                active_opens: 0,
                blocked: disk.blocked,
            }),
            ready: Condvar::new(),
        });
        (guard, lookup)
    }

    /// Completes the startup evaluation requested by [`Self::open`].
    ///
    /// Must be called once whenever [`Self::open`] returned `Some(lookup)`,
    /// even if querying `ApplicationExitInfo` failed (pass `None`), so waiters
    /// on [`Self::is_blocked`] are always woken.
    pub fn finish_evaluation(&self, exit: Option<PreviousExit>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.evaluated {
            return;
        }
        if let Some(prev) = inner.previous_pending.take() {
            if let Some(reason) = should_block(&prev, exit.as_ref(), self.sdk_int) {
                log::warn!(
                    "shaders: previous process (pid {}) crashed in Vulkan on {} ({}: {}); using OpenGL ES",
                    prev.pid,
                    prev.key.name,
                    prev.key.driver_info,
                    reason,
                );
                push_blocked(&mut inner.blocked, prev.key);
            }
            let disk = DiskState {
                pending: inner.current_pending.clone(),
                blocked: inner.blocked.clone(),
            };
            write_state(&self.path, &disk, self.current_pid);
        }
        inner.evaluated = true;
        self.ready.notify_all();
    }

    /// Whether `adapter` (if Vulkan) is blocked because a previous launch
    /// crashed inside its Vulkan driver on this OS build.
    pub(crate) fn is_blocked(&self, adapter: &wgpu::AdapterInfo) -> bool {
        if adapter.backend != wgpu::Backend::Vulkan {
            return false;
        }
        let inner = self.wait_ready();
        let key = DriverKey::from_adapter(adapter, &self.build_fingerprint);
        inner.blocked.iter().any(|entry| entry == &key)
    }

    /// Records that this process is about to open a Vulkan device for
    /// `adapter`. Called immediately before `adapter.request_device(...)`.
    pub(crate) fn begin_vulkan(&self, adapter: &wgpu::AdapterInfo) {
        if adapter.backend != wgpu::Backend::Vulkan {
            return;
        }
        let mut inner = self.wait_ready();
        let key = DriverKey::from_adapter(adapter, &self.build_fingerprint);
        inner.active_opens = inner.active_opens.saturating_add(1);
        if inner.settled_key.as_ref() == Some(&key)
            || inner
                .current_pending
                .as_ref()
                .is_some_and(|pending| pending.key == key)
        {
            return;
        }
        let pending = PendingTrial {
            pid: self.current_pid,
            sdk_int: self.sdk_int,
            recorded_ms: now_unix_ms(),
            key,
        };
        inner.current_pending = Some(pending.clone());
        self.settled_fast.store(false, Ordering::Release);
        self.frames_succeeded.store(0, Ordering::Release);
        let disk = DiskState {
            pending: Some(pending),
            blocked: inner.blocked.clone(),
        };
        write_state(&self.path, &disk, self.current_pid);
    }

    /// Reverts [`Self::begin_vulkan`] when `request_device` returned an error
    /// cleanly (without crashing) and no other Vulkan device is open.
    pub(crate) fn cancel_vulkan(&self) {
        let mut inner = self.wait_ready();
        inner.active_opens = inner.active_opens.saturating_sub(1);
        if inner.active_opens > 0 {
            return;
        }
        if inner.current_pending.take().is_some() {
            let disk = DiskState {
                pending: None,
                blocked: inner.blocked.clone(),
            };
            write_state(&self.path, &disk, self.current_pid);
        }
    }

    /// Notes that a Vulkan frame completed cleanly.
    ///
    /// After [`SETTLE_FRAMES`] frames, removes the on-disk trial marker (and
    /// the file itself when no drivers are blocked) so subsequent normal
    /// launches do no `ActivityManager` IPC and wait on nothing.
    pub(crate) fn note_frame_succeeded(&self) {
        if self.settled_fast.load(Ordering::Acquire) {
            return;
        }
        let prev = self.frames_succeeded.fetch_add(1, Ordering::AcqRel);
        if prev + 1 < SETTLE_FRAMES {
            return;
        }
        let mut inner = self.wait_ready();
        if let Some(pending) = inner.current_pending.take() {
            inner.settled_key = Some(pending.key);
            let disk = DiskState {
                pending: None,
                blocked: inner.blocked.clone(),
            };
            write_state(&self.path, &disk, self.current_pid);
        }
        self.settled_fast.store(true, Ordering::Release);
    }

    fn wait_ready(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while !inner.evaluated {
            inner = self.ready.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
        inner
    }
}

/// Decides whether an unsettled `prev` trial plus `exit` confirms a Vulkan
/// driver crash, returning a short diagnostic reason for the log when it should
/// be blocked.
fn should_block(
    prev: &PendingTrial,
    exit: Option<&PreviousExit>,
    current_sdk_int: i32,
) -> Option<&'static str> {
    let exit = exit?;
    if exit.pid != prev.pid || exit.reason != ExitReason::NativeCrash {
        return None;
    }
    if prev.recorded_ms > 0
        && exit.timestamp_ms < prev.recorded_ms.saturating_sub(TIMESTAMP_SLACK_MS)
    {
        return None;
    }
    if current_sdk_int >= 31
        && prev.sdk_int >= 31
        && let Some(trace) = exit.trace.as_deref().filter(|bytes| !bytes.is_empty())
    {
        return match tombstone_has_vulkan_frame(trace) {
            Some(true) => Some("native crash in Vulkan library"),
            Some(false) => None,
            None => Some("native crash before first frames (unreadable trace)"),
        };
    }
    Some("native crash before first frames")
}

fn push_blocked(blocked: &mut Vec<DriverKey>, key: DriverKey) {
    if blocked.iter().any(|existing| existing == &key) {
        return;
    }
    if blocked.len() >= MAX_BLOCKED_ENTRIES {
        blocked.remove(0);
    }
    blocked.push(key);
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn read_state(path: &Path) -> Option<DiskState> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
        Err(err) => {
            log::warn!("shaders: cannot read {}: {err}", path.display());
            return None;
        }
    };
    let parsed = DiskState::from_json(&bytes);
    if parsed.is_none() {
        log::warn!("shaders: ignoring malformed {}", path.display());
    }
    parsed
}

fn write_state(path: &Path, state: &DiskState, pid: u32) {
    if state.pending.is_none() && state.blocked.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => log::warn!("shaders: cannot remove {}: {err}", path.display()),
        }
        return;
    }
    let Ok(bytes) = serde_json::to_vec(&state.to_json()) else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        log::warn!("shaders: cannot create {}: {err}", parent.display());
        return;
    }
    let tmp = path.with_extension(format!("json.{pid}.tmp"));
    if let Err(err) = fs::write(&tmp, &bytes) {
        log::warn!("shaders: cannot write {}: {err}", tmp.display());
        let _ = fs::remove_file(&tmp);
        return;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        log::warn!(
            "shaders: cannot replace {} with {}: {err}",
            path.display(),
            tmp.display()
        );
        let _ = fs::remove_file(&tmp);
    }
}

// ---- Android tombstone protobuf inspection ----
//
// Field numbers follow AOSP `system/core/debuggerd/proto/tombstone.proto`:
// - `Tombstone.tid = 6` (uint32)
// - `Tombstone.threads = 16` (`map<uint32, Thread>`: entry key = 1, value = 2)
// - `Thread.id = 1` (int32/uint32), `Thread.current_backtrace = 4` (repeated `BacktraceFrame`)
// - `BacktraceFrame.file_name = 6` (string)

/// Inspects a protobuf tombstone from Android's `ApplicationExitInfo` trace
/// stream and returns whether the crashing thread's backtrace contains a Vulkan
/// library frame.
///
/// Returns `None` if `bytes` does not identify the crashing thread or has no
/// decodable frames (for example a truncated or corrupt trace).
fn tombstone_has_vulkan_frame(bytes: &[u8]) -> Option<bool> {
    let mut tid = None;
    for (field, value) in ProtoFields::new(bytes) {
        if let (6, Wire::Varint(id)) = (field, value) {
            tid = Some(id);
            break;
        }
    }
    let tid = tid.filter(|&id| id != 0)?;

    for (field, value) in ProtoFields::new(bytes) {
        let (16, Wire::Bytes(entry)) = (field, value) else {
            continue;
        };
        let mut key = None;
        let mut thread = None;
        for (entry_field, entry_val) in ProtoFields::new(entry) {
            match (entry_field, entry_val) {
                (1, Wire::Varint(k)) => key = Some(k),
                (2, Wire::Bytes(t)) => thread = Some(t),
                _ => {}
            }
        }
        let Some(thread) = thread else {
            continue;
        };
        let id_matches = key == Some(tid)
            || ProtoFields::new(thread)
                .any(|(tf, tv)| matches!((tf, tv), (1, Wire::Varint(id)) if id == tid));
        if !id_matches {
            continue;
        }

        let mut decoded_frames = 0usize;
        let mut saw_vulkan = false;
        let fields = ProtoFields {
            rest: thread,
            allow_partial: false,
        };
        for (tf, tv) in fields {
            let (4, Wire::Bytes(frame)) = (tf, tv) else {
                continue;
            };
            decoded_frames += 1;
            if frame_is_vulkan(frame) {
                saw_vulkan = true;
                break;
            }
            if decoded_frames >= MAX_BACKTRACE_FRAMES {
                break;
            }
        }
        return (decoded_frames > 0).then_some(saw_vulkan);
    }
    None
}

fn frame_is_vulkan(bytes: &[u8]) -> bool {
    let fields = ProtoFields {
        rest: bytes,
        allow_partial: false,
    };
    for (field, value) in fields {
        if let (6, Wire::Bytes(raw)) = (field, value)
            && let Ok(path) = std::str::from_utf8(raw)
            && is_vulkan_library(path)
        {
            return true;
        }
    }
    false
}

/// Whether `path` (from `BacktraceFrame.file_name`, e.g.
/// `/vendor/lib64/hw/vulkan.mtk.so` or `/system/lib64/libvulkan.so`) names the
/// Android Vulkan loader or a Vulkan ICD shared library.
fn is_vulkan_library(path: &str) -> bool {
    // AOSP may format APK-embedded libraries as `<path>.apk!<soname>`.
    let member = path.rsplit_once(".apk!").map_or(path, |(_, soname)| soname);
    let base = member.rsplit('/').next().unwrap_or(member);
    let lower = base.to_ascii_lowercase();
    lower == "libvulkan.so"
        || (lower.starts_with("vulkan.") && lower.ends_with(".so"))
        || (lower.starts_with("libvulkan_") && lower.ends_with(".so"))
}

enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

struct ProtoFields<'a> {
    rest: &'a [u8],
    allow_partial: bool,
}

impl<'a> ProtoFields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            rest: bytes,
            allow_partial: true,
        }
    }

    fn varint(&mut self) -> Option<u64> {
        let mut value: u64 = 0;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.rest.split_first()?;
            self.rest = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
}

impl<'a> Iterator for ProtoFields<'a> {
    type Item = (u64, Wire<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let key = self.varint()?;
        let field = key >> 3;
        let value = match key & 7 {
            0 => Wire::Varint(self.varint()?),
            1 | 5 => {
                let len = if key & 7 == 1 { 8 } else { 4 };
                if self.rest.len() < len {
                    self.rest = &[];
                    return None;
                }
                self.rest = &self.rest[len..];
                Wire::Fixed
            }
            2 => {
                let len = usize::try_from(self.varint()?).ok()?;
                if len > self.rest.len() && !self.allow_partial {
                    self.rest = &[];
                    return None;
                }
                let (value, rest) = self.rest.split_at(len.min(self.rest.len()));
                self.rest = rest;
                Wire::Bytes(value)
            }
            _ => {
                self.rest = &[];
                return None;
            }
        };
        Some((field, value))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nsh-vulkan-guard-test-{}-{}-{}",
            std::process::id(),
            id,
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn adapter(backend: wgpu::Backend, name: &str, driver_info: &str) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.into(),
            vendor: 0x1010,
            device: 0x1234,
            device_type: wgpu::DeviceType::IntegratedGpu,
            device_pci_bus_id: String::new(),
            driver: "PowerVR".into(),
            driver_info: driver_info.into(),
            backend,
            subgroup_min_size: wgpu::MINIMUM_SUBGROUP_MIN_SIZE,
            subgroup_max_size: wgpu::MAXIMUM_SUBGROUP_MAX_SIZE,
            transient_saves_memory: Some(false),
            limit_bucket: None,
        }
    }

    // Minimal protobuf encoder matching `tombstone.proto`.
    fn push_varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn push_uint(field: u64, value: u64, out: &mut Vec<u8>) {
        push_varint(field << 3, out);
        push_varint(value, out);
    }

    fn push_bytes(field: u64, bytes: &[u8], out: &mut Vec<u8>) {
        push_varint((field << 3) | 2, out);
        push_varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn encode_frame(file_name: &str, function_name: &str) -> Vec<u8> {
        let mut frame = Vec::new();
        push_uint(1, 0x221d0, &mut frame);
        if !function_name.is_empty() {
            push_bytes(4, function_name.as_bytes(), &mut frame);
        }
        push_bytes(6, file_name.as_bytes(), &mut frame);
        frame
    }

    struct TestThread<'a> {
        id: u64,
        name: &'a str,
        frames: &'a [(&'a str, &'a str)],
    }

    fn encode_tombstone(tid: u64, threads: &[TestThread<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        push_uint(6, tid, &mut out);
        for item in threads {
            let mut thread = Vec::new();
            push_uint(1, item.id, &mut thread);
            push_bytes(2, item.name.as_bytes(), &mut thread);
            for &(file, func) in item.frames {
                let frame = encode_frame(file, func);
                push_bytes(4, &frame, &mut thread);
            }
            let mut entry = Vec::new();
            push_uint(1, item.id, &mut entry);
            push_bytes(2, &thread, &mut entry);
            push_bytes(16, &entry, &mut out);
        }
        out
    }

    /// Mirrors real production crash reports from a MediaTek MT6855 phone
    /// (Android 15, API 35): SIGSEGV in `vulkan.mtk.so` called from
    /// `libvulkan.so` `QueueSubmit` on the main thread.
    fn honor_mt6855_vulkan_tombstone() -> Vec<u8> {
        encode_tombstone(
            28334,
            &[TestThread {
                id: 28334,
                name: "main",
                frames: &[
                    ("/vendor/lib64/hw/vulkan.mtk.so", ""),
                    (
                        "/system/lib64/libvulkan.so",
                        "vulkan::driver::QueueSubmit(VkQueue_T*, unsigned int, VkSubmitInfo const*, VkFence_T*)",
                    ),
                    (
                        "/data/app/pkg/split_config.arm64_v8a.apk!libnsh.so",
                        "Java_com_longbridge_nsh_Native_tick",
                    ),
                ],
            }],
        )
    }

    #[test]
    fn settled_launch_removes_marker_and_skips_exit_lookup_on_next_launch() {
        let dir = temp_dir("api35-settled");
        let fp = "google/sdk_gphone64/emu64a:15/AP3A/1:userdebug/dev-keys";
        let vk = adapter(wgpu::Backend::Vulkan, "Adreno 730", "512.744");

        // Launch 1: Vulkan opens, renders SETTLE_FRAMES cleanly; marker is removed.
        let (g1, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 1100, 35);
        assert!(lookup.is_none());
        g1.begin_vulkan(&vk);
        assert!(dir.join(STATE_FILE).exists());
        for _ in 0..SETTLE_FRAMES {
            g1.note_frame_succeeded();
        }
        assert!(
            !dir.join(STATE_FILE).exists(),
            "settled launch with empty blocklist removes state file"
        );
        // Opening a second device (e.g. GpuViews) for the same settled driver
        // must not recreate the marker.
        g1.begin_vulkan(&vk);
        assert!(!dir.join(STATE_FILE).exists());
        drop(g1);

        // Launch 2: no marker on disk -> no ActivityManager lookup at all.
        let (g2, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 1101, 35);
        assert!(lookup.is_none());
        assert!(!g2.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_12_plus_blocks_after_vulkan_tombstone_before_settling() {
        let dir = temp_dir("api35-vulkan");
        let fp = "HONOR/BRC-NX1/HNBRC-M:15/AP3A.240905.015/1:user/release-keys";
        let vk = adapter(wgpu::Backend::Vulkan, "PowerVR B-Series BXM-8-256", "?");
        let gl = adapter(
            wgpu::Backend::Gl,
            "PowerVR B-Series BXM-8-256",
            "OpenGL ES 3.2",
        );

        // Launch 1: Vulkan opens and crashes inside `vkQueueSubmit` on frame 1.
        let (g1, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 28334, 35);
        assert!(lookup.is_none());
        assert!(!g1.is_blocked(&vk));
        g1.begin_vulkan(&vk);
        drop(g1);

        // Launch 2: reads ApplicationExitInfo with the real MT6855 tombstone.
        let (g2, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 31227, 35);
        let lookup = lookup.expect("unsettled trial from pid 28334");
        assert_eq!(lookup.pid, 28334);
        assert!(lookup.needs_trace);
        g2.finish_evaluation(Some(PreviousExit {
            pid: 28334,
            timestamp_ms: now_unix_ms() + 1_000,
            reason: ExitReason::NativeCrash,
            trace: Some(honor_mt6855_vulkan_tombstone()),
        }));
        assert!(g2.is_blocked(&vk));
        assert!(!g2.is_blocked(&gl));
        drop(g2);

        // Launch 3: blocklist persists without needing ApplicationExitInfo again.
        let (g3, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 32000, 35);
        assert!(lookup.is_none());
        assert!(g3.is_blocked(&vk));
        assert!(!g3.is_blocked(&gl));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_12_plus_ignores_non_vulkan_native_crash_and_other_thread_vulkan() {
        let dir = temp_dir("api35-non-vulkan");
        let fp = "google/sdk_gphone64/emu64a:15/AP3A/1:userdebug/dev-keys";
        let vk = adapter(wgpu::Backend::Vulkan, "SwiftShader Device", "1.3.0");

        let (g1, _) = VulkanGuard::open(dir.clone(), fp.into(), 1001, 35);
        g1.begin_vulkan(&vk);
        drop(g1);

        // Crashing thread 1001 is in libc/libnsh; another thread 1002 happens
        // to be inside libvulkan.so. Must NOT blame Vulkan.
        let tombstone = encode_tombstone(
            1001,
            &[
                TestThread {
                    id: 1001,
                    name: "main",
                    frames: &[
                        ("/apex/com.android.runtime/lib64/bionic/libc.so", "abort"),
                        ("/data/app/pkg/lib/arm64/libnsh.so", "nsh_abort"),
                    ],
                },
                TestThread {
                    id: 1002,
                    name: "nsh-gpu-views",
                    frames: &[("/system/lib64/libvulkan.so", "")],
                },
            ],
        );

        let (g2, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 1002, 35);
        assert!(lookup.is_some());
        g2.finish_evaluation(Some(PreviousExit {
            pid: 1001,
            timestamp_ms: now_unix_ms() + 1_000,
            reason: ExitReason::NativeCrash,
            trace: Some(tombstone),
        }));
        assert!(!g2.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_12_plus_ignores_lmk_user_swipe_and_missing_exit() {
        let dir = temp_dir("api35-other-exits");
        let fp = "test/fp:15/1";
        let vk = adapter(wgpu::Backend::Vulkan, "Adreno 730", "512.744");

        // User swipe / LMK / Java crash / ANR -> Other.
        let (g1, _) = VulkanGuard::open(dir.clone(), fp.into(), 2001, 35);
        g1.begin_vulkan(&vk);
        drop(g1);

        let (g2, _) = VulkanGuard::open(dir.clone(), fp.into(), 2002, 35);
        g2.finish_evaluation(Some(PreviousExit {
            pid: 2001,
            timestamp_ms: now_unix_ms() + 1_000,
            reason: ExitReason::Other,
            trace: None,
        }));
        assert!(!g2.is_blocked(&vk));

        // Missing exit record (e.g. reboot cleared history).
        g2.begin_vulkan(&vk);
        drop(g2);

        let (g3, _) = VulkanGuard::open(dir.clone(), fp.into(), 2003, 35);
        g3.finish_evaluation(None);
        assert!(!g3.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_11_blocks_only_unsettled_native_crash() {
        let dir = temp_dir("api30");
        let fp = "test/fp:11/1";
        let vk = adapter(wgpu::Backend::Vulkan, "PowerVR Unknown", "?");

        // Unsettled + NativeCrash on API 30 -> blocked.
        let (g1, _) = VulkanGuard::open(dir.clone(), fp.into(), 3001, 30);
        g1.begin_vulkan(&vk);
        drop(g1);

        let (g2, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 3002, 30);
        let lookup = lookup.expect("api 30 checks exit reason for unsettled trial");
        assert!(!lookup.needs_trace);
        g2.finish_evaluation(Some(PreviousExit {
            pid: 3001,
            timestamp_ms: now_unix_ms() + 1_000,
            reason: ExitReason::NativeCrash,
            trace: None,
        }));
        assert!(g2.is_blocked(&vk));

        // Settled launch on API 30 -> marker removed, next launch skips lookup.
        let dir2 = temp_dir("api30-settled");
        let (g3, _) = VulkanGuard::open(dir2.clone(), fp.into(), 3010, 30);
        g3.begin_vulkan(&vk);
        for _ in 0..SETTLE_FRAMES {
            g3.note_frame_succeeded();
        }
        drop(g3);

        let (g4, lookup) = VulkanGuard::open(dir2.clone(), fp.into(), 3011, 30);
        assert!(lookup.is_none());
        assert!(!g4.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn android_10_falls_back_to_first_frames_rule() {
        let dir = temp_dir("api29");
        let fp = "test/fp:10/1";
        let vk = adapter(wgpu::Backend::Vulkan, "PowerVR Unknown", "?");

        // Settled launch on API 29 -> NOT blocked next launch.
        let (g1, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 4001, 29);
        assert!(lookup.is_none());
        g1.begin_vulkan(&vk);
        for _ in 0..SETTLE_FRAMES {
            g1.note_frame_succeeded();
        }
        drop(g1);

        let (g2, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 4002, 29);
        assert!(lookup.is_none());
        assert!(!g2.is_blocked(&vk));

        // Unsettled launch on API 29 -> blocked immediately on next launch.
        g2.begin_vulkan(&vk);
        g2.note_frame_succeeded(); // fewer than SETTLE_FRAMES
        drop(g2);

        let (g3, lookup) = VulkanGuard::open(dir.clone(), fp.into(), 4003, 29);
        assert!(lookup.is_none());
        assert!(g3.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn os_upgrade_unblocks_previously_crashing_driver() {
        let dir = temp_dir("ota-reset");
        let fp1 = "HONOR/BRC-NX1:15/BUILD_1";
        let fp2 = "HONOR/BRC-NX1:15/BUILD_2";
        let vk = adapter(wgpu::Backend::Vulkan, "PowerVR B-Series BXM-8-256", "?");

        let (g1, _) = VulkanGuard::open(dir.clone(), fp1.into(), 5001, 35);
        g1.begin_vulkan(&vk);
        drop(g1);

        let (g2, _) = VulkanGuard::open(dir.clone(), fp1.into(), 5002, 35);
        g2.finish_evaluation(Some(PreviousExit {
            pid: 5001,
            timestamp_ms: now_unix_ms() + 1_000,
            reason: ExitReason::NativeCrash,
            trace: Some(honor_mt6855_vulkan_tombstone()),
        }));
        assert!(g2.is_blocked(&vk));
        drop(g2);

        // After an OTA update changes Build.FINGERPRINT, Vulkan is tried again.
        let (g3, lookup) = VulkanGuard::open(dir.clone(), fp2.into(), 5003, 35);
        assert!(lookup.is_none());
        assert!(!g3.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_vulkan_clears_unsettled_marker() {
        let dir = temp_dir("cancel");
        let fp = "test/fp:10/1";
        let vk = adapter(wgpu::Backend::Vulkan, "Test GPU", "1.0");

        let (g1, _) = VulkanGuard::open(dir.clone(), fp.into(), 6001, 29);
        g1.begin_vulkan(&vk);
        g1.cancel_vulkan();
        assert!(!dir.join(STATE_FILE).exists());
        drop(g1);

        let (g2, _) = VulkanGuard::open(dir.clone(), fp.into(), 6002, 29);
        assert!(!g2.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vulkan_library_matching_and_corrupt_state_recovery() {
        assert!(is_vulkan_library("/system/lib64/libvulkan.so"));
        assert!(is_vulkan_library("/vendor/lib64/hw/vulkan.mtk.so"));
        assert!(is_vulkan_library("/vendor/lib64/hw/vulkan.adreno.so"));
        assert!(is_vulkan_library("/vendor/lib64/libvulkan_powervr.so"));
        assert!(!is_vulkan_library(
            "/data/app/pkg/split_config.apk!libnsh.so"
        ));
        assert!(!is_vulkan_library("/system/lib64/libc.so"));
        assert!(!is_vulkan_library("/vendor/lib64/libGLESv2.so"));

        let dir = temp_dir("corrupt");
        fs::write(dir.join(STATE_FILE), b"{not valid json").unwrap();
        let vk = adapter(wgpu::Backend::Vulkan, "Test GPU", "1.0");
        let (g, lookup) = VulkanGuard::open(dir.clone(), "fp".into(), 7001, 35);
        assert!(lookup.is_none());
        assert!(!g.is_blocked(&vk));

        let _ = fs::remove_dir_all(&dir);
    }
}
