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

//! macOS TCC privacy probes for the desktop process.
//!
//! macOS caches negative `CGPreflightScreenCaptureAccess()`,
//! `CGPreflightListenEventAccess()`, and `AXIsProcessTrusted()` results per
//! process: once a resident process observes
//! `false`, later grants in System Settings stay invisible until relaunch.
//! Status checks and permission requests therefore run in short-lived child
//! processes that inherit the desktop's responsible-process identity; the
//! resident process calls the native preflight only after a fresh child
//! observes the grant.

use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

/// Hidden mode dispatched by `maka-desktop-shell` before AppKit starts.
pub const PROBE_ARG: &str = "__maka-desktop-permission-probe";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopGrant {
    Accessibility,
    ScreenRecording,
    InputMonitoring,
}

impl DesktopGrant {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "accessibility" => Some(Self::Accessibility),
            "screen_recording" => Some(Self::ScreenRecording),
            "input_monitoring" => Some(Self::InputMonitoring),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accessibility => "accessibility",
            Self::ScreenRecording => "screen_recording",
            Self::InputMonitoring => "input_monitoring",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopGrantState {
    Missing,
    Effective,
    PendingRestart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopGrantStates {
    pub accessibility: DesktopGrantState,
    pub screen_recording: DesktopGrantState,
    pub input_monitoring: DesktopGrantState,
}

#[cfg(target_os = "macos")]
fn classify(fresh_present: bool, main_present: impl FnOnce() -> bool) -> DesktopGrantState {
    if !fresh_present {
        DesktopGrantState::Missing
    } else if main_present() {
        DesktopGrantState::Effective
    } else {
        DesktopGrantState::PendingRestart
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeCommand {
    Status(Option<DesktopGrant>),
    Request(DesktopGrant),
}

#[cfg(target_os = "macos")]
fn parse_probe_command(args: &[std::ffi::OsString]) -> Result<ProbeCommand, String> {
    let mut parts = args.iter().map(|arg| arg.to_str());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Some("status")), None, None) => Ok(ProbeCommand::Status(None)),
        (Some(Some("status")), Some(Some(grant)), None) => {
            let grant = DesktopGrant::parse(grant)
                .ok_or_else(|| format!("unsupported desktop permission grant: {grant}"))?;
            Ok(ProbeCommand::Status(Some(grant)))
        }
        (Some(Some("request")), Some(Some(grant)), None) => {
            let grant = DesktopGrant::parse(grant)
                .ok_or_else(|| format!("unsupported desktop permission grant: {grant}"))?;
            Ok(ProbeCommand::Request(grant))
        }
        _ => Err("invalid desktop permission probe arguments".into()),
    }
}

#[cfg(target_os = "macos")]
static FINITE_PROBE_ENABLED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
static STARTED_EXECUTABLE: OnceLock<(u64, u64)> = OnceLock::new();

#[cfg(target_os = "macos")]
fn executable_identity() -> Option<(u64, u64)> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let file = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    (file.is_file() && file.permissions().mode() & 0o111 != 0).then(|| (file.dev(), file.ino()))
}

#[cfg(target_os = "macos")]
fn use_finite_probe() -> bool {
    FINITE_PROBE_ENABLED.load(Ordering::Acquire)
        && STARTED_EXECUTABLE
            .get()
            .is_some_and(|started| executable_identity().as_ref() == Some(started))
}

/// Enables short-lived child probing for this binary (called by `maka-desktop-shell`
/// right after `cli::dispatch()` so probes never run on the resident process).
pub fn enable_finite_probe() {
    #[cfg(target_os = "macos")]
    {
        if let Some(id) = executable_identity() {
            let _ = STARTED_EXECUTABLE.set(id);
        }
        FINITE_PROBE_ENABLED.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn maka_request_accessibility();
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

#[cfg(target_os = "macos")]
fn raw_present(grant: DesktopGrant) -> bool {
    // SAFETY: preflight-only C functions with no arguments.
    unsafe {
        match grant {
            DesktopGrant::Accessibility => AXIsProcessTrusted(),
            DesktopGrant::ScreenRecording => CGPreflightScreenCaptureAccess(),
            DesktopGrant::InputMonitoring => CGPreflightListenEventAccess(),
        }
    }
}

#[cfg(target_os = "macos")]
fn raw_request(grant: DesktopGrant, register_screen_recording: fn()) {
    match grant {
        DesktopGrant::Accessibility => {
            if !raw_present(DesktopGrant::Accessibility) {
                // SAFETY: argument-free Objective-C helper that triggers AX prompt.
                unsafe { maka_request_accessibility() };
            }
        }
        DesktopGrant::ScreenRecording => {
            if !raw_present(DesktopGrant::ScreenRecording) {
                // SAFETY: argument-free CoreGraphics request.
                let granted = unsafe { CGRequestScreenCaptureAccess() };
                if !granted {
                    register_screen_recording();
                }
            }
        }
        DesktopGrant::InputMonitoring => {
            if !raw_present(DesktopGrant::InputMonitoring) {
                // SAFETY: argument-free CoreGraphics request.
                let _ = unsafe { CGRequestListenEventAccess() };
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeSnapshot {
    responsible_pid: libc::pid_t,
    #[serde(default)]
    accessibility: bool,
    #[serde(default)]
    screen_recording: bool,
    #[serde(default)]
    input_monitoring: bool,
}

#[cfg(target_os = "macos")]
fn responsible_matches(
    parent_pid: libc::pid_t,
    parent_responsible: libc::pid_t,
    child_pid: libc::pid_t,
    child_responsible: libc::pid_t,
) -> bool {
    // When an ancestor that owned responsibility has already exited (e.g. a
    // short-lived launcher), macOS falls back to reporting each live process as
    // responsible for itself. Because parent and child run the same executable,
    // both carry the same TCC identity unless the parent belongs to another
    // live responsible app.
    child_responsible == parent_responsible
        || (parent_responsible == parent_pid && child_responsible == child_pid)
}

#[cfg(target_os = "macos")]
impl ProbeSnapshot {
    fn present(&self, grant: DesktopGrant) -> bool {
        match grant {
            DesktopGrant::Accessibility => self.accessibility,
            DesktopGrant::ScreenRecording => self.screen_recording,
            DesktopGrant::InputMonitoring => self.input_monitoring,
        }
    }
}

#[cfg(target_os = "macos")]
fn responsible_pid(pid: libc::pid_t) -> Result<libc::pid_t, String> {
    type Responsible = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
    // SAFETY: private libSystem symbol with this exact signature; read-only lookup.
    let responsible = unsafe {
        let symbol = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"responsibility_get_pid_responsible_for_pid".as_ptr(),
        );
        if symbol.is_null() {
            return Err("macOS responsible-process lookup is unavailable".into());
        }
        std::mem::transmute::<*mut libc::c_void, Responsible>(symbol)(pid)
    };
    if responsible <= 0 {
        return Err(format!("macOS has no responsible process for PID {pid}"));
    }
    Ok(responsible)
}

#[cfg(target_os = "macos")]
fn read_bounded(mut reader: impl std::io::Read, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            return Ok(output);
        }
        let remaining = limit.saturating_sub(output.len());
        if remaining > 0 {
            output.extend_from_slice(&chunk[..read.min(remaining)]);
        }
    }
}

#[cfg(target_os = "macos")]
fn run_finite(args: &[&str]) -> Result<ProbeSnapshot, String> {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    const OUTPUT_LIMIT: usize = 64 * 1024;
    // Preflight APIs and AX/CG request triggers return without waiting on user input;
    // ScreenCaptureKit registration inside the request child is bounded to 5s.
    const TIMEOUT: Duration = Duration::from_secs(15);
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let self_pid = std::process::id() as libc::pid_t;
    let expected_pid = responsible_pid(self_pid)?;
    let mut child = Command::new(executable)
        .arg(PROBE_ARG)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start desktop permission probe: {error}"))?;
    let child_pid = child.id() as libc::pid_t;
    let stdout = child.stdout.take().expect("piped probe stdout");
    let stderr = child.stderr.take().expect("piped probe stderr");
    let deadline = Instant::now() + TIMEOUT;
    let (status, stdout, stderr) = std::thread::scope(|scope| {
        let stdout = scope.spawn(move || read_bounded(stdout, OUTPUT_LIMIT));
        let stderr = scope.spawn(move || read_bounded(stderr, OUTPUT_LIMIT));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err("desktop permission probe timed out".to_owned());
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(format!("wait for desktop permission probe: {error}"));
                }
            }
        };
        let stdout = stdout
            .join()
            .map_err(|_| "desktop permission probe stdout reader panicked".to_owned())?
            .map_err(|error| format!("read desktop permission probe stdout: {error}"))?;
        let stderr = stderr
            .join()
            .map_err(|_| "desktop permission probe stderr reader panicked".to_owned())?
            .map_err(|error| format!("read desktop permission probe stderr: {error}"))?;
        Ok::<_, String>((status?, stdout, stderr))
    })?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr).trim().to_owned();
        return Err(if detail.is_empty() {
            format!("desktop permission probe exited with {status}")
        } else {
            detail
        });
    }
    let snapshot: ProbeSnapshot = serde_json::from_slice(&stdout)
        .map_err(|error| format!("invalid desktop permission probe output: {error}"))?;
    if !responsible_matches(self_pid, expected_pid, child_pid, snapshot.responsible_pid) {
        return Err(format!(
            "desktop permission probe responsible PID mismatch: expected {expected_pid}, got {}",
            snapshot.responsible_pid
        ));
    }
    Ok(snapshot)
}

/// Blocking observation of one desktop privacy grant.
pub fn observe(grant: DesktopGrant) -> Result<DesktopGrantState, String> {
    #[cfg(target_os = "macos")]
    {
        if use_finite_probe() {
            let snapshot = run_finite(&["status", grant.as_str()])?;
            Ok(classify(snapshot.present(grant), || raw_present(grant)))
        } else {
            Ok(if raw_present(grant) {
                DesktopGrantState::Effective
            } else {
                DesktopGrantState::Missing
            })
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = grant;
        Err("Requires macOS".into())
    }
}

/// Blocking observation of desktop privacy grants in a single child probe.
pub fn observe_all() -> Result<DesktopGrantStates, String> {
    #[cfg(target_os = "macos")]
    {
        if use_finite_probe() {
            let snapshot = run_finite(&["status"])?;
            Ok(DesktopGrantStates {
                accessibility: classify(snapshot.accessibility, || {
                    raw_present(DesktopGrant::Accessibility)
                }),
                screen_recording: classify(snapshot.screen_recording, || {
                    raw_present(DesktopGrant::ScreenRecording)
                }),
                input_monitoring: classify(snapshot.input_monitoring, || {
                    raw_present(DesktopGrant::InputMonitoring)
                }),
            })
        } else {
            Ok(DesktopGrantStates {
                accessibility: if raw_present(DesktopGrant::Accessibility) {
                    DesktopGrantState::Effective
                } else {
                    DesktopGrantState::Missing
                },
                screen_recording: if raw_present(DesktopGrant::ScreenRecording) {
                    DesktopGrantState::Effective
                } else {
                    DesktopGrantState::Missing
                },
                input_monitoring: if raw_present(DesktopGrant::InputMonitoring) {
                    DesktopGrantState::Effective
                } else {
                    DesktopGrantState::Missing
                },
            })
        }
    }
    #[cfg(not(target_os = "macos"))]
    Err("Requires macOS".into())
}

/// Blocking explicit authorization request for one desktop privacy grant.
pub fn request(grant: DesktopGrant) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if use_finite_probe() {
            run_finite(&["request", grant.as_str()])?;
        } else {
            raw_request(grant, || {});
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = grant;
        Err("Requires macOS".into())
    }
}

/// Executes the short-lived child probe invoked via `PROBE_ARG`.
#[cfg(target_os = "macos")]
pub fn run_probe(
    args: &[std::ffi::OsString],
    register_screen_recording: fn(),
) -> Result<(), String> {
    let command = parse_probe_command(args)?;
    // SAFETY: getppid only observes the immediate parent process ID.
    let parent_pid = unsafe { libc::getppid() };
    if parent_pid <= 1 {
        return Err("desktop permission probe lost its parent process".into());
    }
    let self_pid = std::process::id() as libc::pid_t;
    let expected = responsible_pid(parent_pid)?;
    let actual = responsible_pid(self_pid)?;
    if !responsible_matches(parent_pid, expected, self_pid, actual) {
        return Err(format!(
            "desktop permission probe responsible PID mismatch: expected {expected}, got {actual}"
        ));
    }
    let (accessibility, screen_recording, input_monitoring) = match command {
        ProbeCommand::Status(only) => (
            only.is_none_or(|grant| grant == DesktopGrant::Accessibility)
                && raw_present(DesktopGrant::Accessibility),
            only.is_none_or(|grant| grant == DesktopGrant::ScreenRecording)
                && raw_present(DesktopGrant::ScreenRecording),
            only.is_none_or(|grant| grant == DesktopGrant::InputMonitoring)
                && raw_present(DesktopGrant::InputMonitoring),
        ),
        ProbeCommand::Request(grant) => {
            raw_request(grant, register_screen_recording);
            (
                raw_present(DesktopGrant::Accessibility),
                raw_present(DesktopGrant::ScreenRecording),
                raw_present(DesktopGrant::InputMonitoring),
            )
        }
    };
    let payload = serde_json::to_string(&ProbeSnapshot {
        responsible_pid: actual,
        accessibility,
        screen_recording,
        input_monitoring,
    })
    .map_err(|error| error.to_string())?;
    println!("{payload}");
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{ProbeSnapshot, responsible_matches};

    #[test]
    fn responsible_matches_handles_shared_self_and_dead_ancestor() {
        assert!(responsible_matches(100, 100, 101, 100));
        assert!(responsible_matches(100, 50, 101, 50));
        assert!(responsible_matches(100, 100, 101, 101));
        assert!(!responsible_matches(100, 50, 101, 101));
        assert!(!responsible_matches(100, 100, 101, 999));
    }

    #[test]
    fn probe_snapshot_tolerates_unknown_and_missing_grant_fields() {
        let newer: ProbeSnapshot = serde_json::from_str(
            r#"{"responsiblePid":42,"accessibility":true,"screenRecording":false,"futureGrant":true}"#,
        )
        .expect("newer probe output should deserialize");
        assert_eq!(newer.responsible_pid, 42);
        assert!(newer.accessibility);
        assert!(!newer.screen_recording);
        assert!(!newer.input_monitoring);
    }
}
