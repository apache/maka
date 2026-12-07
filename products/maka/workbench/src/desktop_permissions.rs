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
use std::sync::atomic::{AtomicBool, Ordering};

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

#[cfg(any(target_os = "macos", test))]
fn classify(fresh_present: bool, main_present: impl FnOnce() -> bool) -> DesktopGrantState {
    if !fresh_present {
        DesktopGrantState::Missing
    } else if main_present() {
        DesktopGrantState::Effective
    } else {
        DesktopGrantState::PendingRestart
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeCommand {
    Status(Option<DesktopGrant>),
    Request(DesktopGrant),
}

#[cfg(any(target_os = "macos", test))]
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

/// Enables short-lived child probing for this binary (called by `maka-desktop-shell`
/// right after `cli::dispatch()` so probes never run on the resident process).
pub fn enable_finite_probe() {
    #[cfg(target_os = "macos")]
    FINITE_PROBE_ENABLED.store(true, Ordering::Release);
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProbeSnapshot {
    responsible_pid: libc::pid_t,
    accessibility: bool,
    screen_recording: bool,
    input_monitoring: bool,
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
    let expected_pid = responsible_pid(std::process::id() as libc::pid_t)?;
    let mut child = Command::new(executable)
        .arg(PROBE_ARG)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start desktop permission probe: {error}"))?;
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
    if snapshot.responsible_pid != expected_pid {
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
        if FINITE_PROBE_ENABLED.load(Ordering::Acquire) {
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
        if FINITE_PROBE_ENABLED.load(Ordering::Acquire) {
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
        if FINITE_PROBE_ENABLED.load(Ordering::Acquire) {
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
    let expected = responsible_pid(parent_pid)?;
    let actual = responsible_pid(std::process::id() as libc::pid_t)?;
    if actual != expected {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn desktop_grant_parses_input_monitoring_and_probe_commands() {
        assert_eq!(
            DesktopGrant::parse("input_monitoring"),
            Some(DesktopGrant::InputMonitoring)
        );
        assert_eq!(DesktopGrant::InputMonitoring.as_str(), "input_monitoring");
        assert_eq!(
            parse_probe_command(&[OsString::from("status"), OsString::from("input_monitoring")]),
            Ok(ProbeCommand::Status(Some(DesktopGrant::InputMonitoring)))
        );
        assert_eq!(
            parse_probe_command(&[
                OsString::from("request"),
                OsString::from("input_monitoring")
            ]),
            Ok(ProbeCommand::Request(DesktopGrant::InputMonitoring))
        );
    }

    #[test]
    fn classify_never_invokes_resident_preflight_when_child_probe_is_false() {
        assert_eq!(
            classify(false, || panic!(
                "must not call resident preflight on negative probe"
            )),
            DesktopGrantState::Missing
        );
        assert_eq!(classify(true, || false), DesktopGrantState::PendingRestart);
        assert_eq!(classify(true, || true), DesktopGrantState::Effective);
    }
}
