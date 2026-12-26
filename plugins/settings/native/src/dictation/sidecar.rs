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

use super::{BatchAudio, TranscriptionError, TranscriptionHints};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::multipart::{Form, Part};
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
pub const SIDECAR_PROTOCOL_HEADER: &str = "X-Maka-Sidecar-Protocol";
pub const SIDECAR_PROTOCOL_VERSION: &str = "1";
const MAX_HANDSHAKE_LINE_BYTES: usize = 8 * 1024;
const SIDECAR_BIN_ENV: &str = "MAKA_DICTATION_SIDECAR_BIN";

#[derive(Clone, Debug)]
pub struct SidecarRuntimeSpec {
    pub executable: PathBuf,
    pub prefix_args: Vec<String>,
    pub idle_timeout: Duration,
    pub startup_timeout: Duration,
    pub request_timeout: Duration,
}

impl SidecarRuntimeSpec {
    pub fn discover_default() -> Option<Self> {
        if let Ok(raw) = std::env::var(SIDECAR_BIN_ENV) {
            let candidate = PathBuf::from(raw.trim());
            if candidate.is_file() {
                return Some(Self {
                    executable: candidate,
                    prefix_args: Vec::new(),
                    idle_timeout: DEFAULT_IDLE_TIMEOUT,
                    startup_timeout: DEFAULT_STARTUP_TIMEOUT,
                    request_timeout: DEFAULT_REQUEST_TIMEOUT,
                });
            }
        }
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let bin_name = if cfg!(windows) {
            "maka-dictation-sidecar.exe"
        } else {
            "maka-dictation-sidecar"
        };
        let candidate = dir.join(bin_name);
        candidate.is_file().then_some(Self {
            executable: candidate,
            prefix_args: Vec::new(),
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        })
    }

    pub fn for_command(
        executable: PathBuf,
        prefix_args: Vec<String>,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            executable,
            prefix_args,
            idle_timeout,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeInit<'a> {
    token: &'a str,
    model_id: &'a str,
    model_dir: &'a str,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeReady {
    status: String,
    port: u16,
    model_id: String,
}

#[derive(Debug, Deserialize)]
struct SidecarTranscriptResponse {
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidecarAuthError {
    ForbiddenOrigin,
    UnauthorizedToken,
}

/// Shared request header guard enforced by the supervised sidecar boundary:
/// rejects any browser `Origin` header (403) and verifies the Bearer token in constant time (401).
pub fn validate_sidecar_request_headers(
    authorization: Option<&str>,
    origin: Option<&str>,
    expected_token: &str,
) -> Result<(), SidecarAuthError> {
    if origin.is_some() {
        return Err(SidecarAuthError::ForbiddenOrigin);
    }
    let Some(raw) = authorization else {
        return Err(SidecarAuthError::UnauthorizedToken);
    };
    let Some(token) = raw.strip_prefix("Bearer ") else {
        return Err(SidecarAuthError::UnauthorizedToken);
    };
    if constant_time_eq(token.as_bytes(), expected_token.as_bytes()) {
        Ok(())
    } else {
        Err(SidecarAuthError::UnauthorizedToken)
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(windows)]
struct JobObjectGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY: A Win32 Job Object handle is process-wide kernel state safe to move across threads.
unsafe impl Send for JobObjectGuard {}

#[cfg(windows)]
impl Drop for JobObjectGuard {
    fn drop(&mut self) {
        // SAFETY: self.0 is an owned handle returned by CreateJobObjectW.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn attach_kill_on_close_job(child: &Child) -> Option<JobObjectGuard> {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    let process_handle = child.raw_handle()?;
    // SAFETY: Creating an unnamed Job Object, configuring KILL_ON_JOB_CLOSE, and assigning
    // the spawned child process handle ensures orphan termination if the parent dies.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 || AssignProcessToJobObject(job, process_handle as _) == 0 {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return None;
        }
        Some(JobObjectGuard(job))
    }
}

struct ResidentSlot {
    generation: u64,
    model_id: String,
    model_dir: PathBuf,
    port: u16,
    token: String,
    child: Child,
    // Kept open for the child's lifetime so parent death delivers immediate stdin EOF.
    _stdin_keepalive: ChildStdin,
    #[cfg(target_os = "linux")]
    // Dedicated Linux thread that spawned the child with PR_SET_PDEATHSIG; kept parked until
    // slot termination so Tokio worker thread exits never prematurely signal the sidecar.
    _linux_supervisor_stop: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(windows)]
    _job: Option<JobObjectGuard>,
    active_leases: usize,
    last_used: Instant,
}

impl ResidentSlot {
    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    async fn terminate(mut self) {
        drop(self._stdin_keepalive);
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        #[cfg(target_os = "linux")]
        drop(self._linux_supervisor_stop);
    }
}

struct SlotState {
    resident: Option<ResidentSlot>,
    idle_reaper: Option<tokio::task::JoinHandle<()>>,
    next_generation: u64,
    shutdown_epoch: u64,
}

impl SlotState {
    fn cancel_idle_reaper(&mut self) {
        if let Some(handle) = self.idle_reaper.take() {
            handle.abort();
        }
    }
}

#[derive(Clone)]
pub struct SidecarManager {
    runtime: Option<SidecarRuntimeSpec>,
    slot: Arc<Mutex<SlotState>>,
    // Serializes slow spawn/switch transitions without holding `slot` across async I/O.
    lifecycle: Arc<AsyncMutex<()>>,
    client: reqwest::Client,
}

impl SidecarManager {
    pub fn new(runtime: Option<SidecarRuntimeSpec>) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(RedirectPolicy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            runtime,
            slot: Arc::new(Mutex::new(SlotState {
                resident: None,
                idle_reaper: None,
                next_generation: 0,
                shutdown_epoch: 0,
            })),
            lifecycle: Arc::new(AsyncMutex::new(())),
            client,
        }
    }

    pub fn is_runtime_available(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|spec| spec.executable.is_file())
    }

    pub async fn loaded_model_id(&self) -> Option<String> {
        let (result, dead) = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = guard.resident.as_mut() {
                if slot.is_alive() {
                    (Some(slot.model_id.clone()), None)
                } else {
                    guard.cancel_idle_reaper();
                    (None, guard.resident.take())
                }
            } else {
                (None, None)
            }
        };
        if let Some(dead) = dead {
            dead.terminate().await;
        }
        result
    }

    pub async fn loaded_port(&self) -> Option<u16> {
        let (result, dead) = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = guard.resident.as_mut() {
                if slot.is_alive() {
                    (Some(slot.port), None)
                } else {
                    guard.cancel_idle_reaper();
                    (None, guard.resident.take())
                }
            } else {
                (None, None)
            }
        };
        if let Some(dead) = dead {
            dead.terminate().await;
        }
        result
    }

    pub async fn unload_if_loaded(&self, model_id: &str) -> bool {
        let doomed = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .resident
                .as_ref()
                .is_some_and(|slot| slot.model_id == model_id)
            {
                guard.cancel_idle_reaper();
                guard.resident.take()
            } else {
                None
            }
        };
        if let Some(slot) = doomed {
            slot.terminate().await;
            return true;
        }
        false
    }

    pub async fn reap_if_idle(&self) -> bool {
        let idle_timeout = self
            .runtime
            .as_ref()
            .map(|r| r.idle_timeout)
            .unwrap_or(DEFAULT_IDLE_TIMEOUT);
        let doomed = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            let should_reap = guard.resident.as_mut().is_some_and(|slot| {
                !slot.is_alive()
                    || (slot.active_leases == 0 && slot.last_used.elapsed() >= idle_timeout)
            });
            if should_reap {
                guard.cancel_idle_reaper();
                guard.resident.take()
            } else {
                None
            }
        };
        if let Some(slot) = doomed {
            slot.terminate().await;
            return true;
        }
        false
    }

    pub async fn shutdown(&self) {
        let doomed = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown_epoch = guard.shutdown_epoch.saturating_add(1);
            guard.cancel_idle_reaper();
            guard.resident.take()
        };
        if let Some(slot) = doomed {
            slot.terminate().await;
        }
    }

    async fn acquire_lease(
        &self,
        model_id: &str,
        model_dir: &Path,
    ) -> Result<(u16, String, LeaseGuard), TranscriptionError> {
        let runtime = self.runtime.clone().ok_or_else(|| {
            TranscriptionError::ConnectionNotEligible(
                "Local speech runtime is not installed on this device".into(),
            )
        })?;

        // Fast path: reuse an already-resident live slot for the same model without touching
        // the lifecycle mutex.
        {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = guard.resident.as_mut()
                && slot.model_id == model_id
                && slot.model_dir == model_dir
                && slot.is_alive()
            {
                slot.active_leases += 1;
                slot.last_used = Instant::now();
                let port = slot.port;
                let token = slot.token.clone();
                let generation = slot.generation;
                guard.cancel_idle_reaper();
                return Ok((
                    port,
                    token,
                    LeaseGuard {
                        slot: self.slot.clone(),
                        generation,
                        idle_timeout: runtime.idle_timeout,
                        released: false,
                    },
                ));
            }
        }

        // Slow path: serialize slot replacement/spawn while keeping `slot` unlocked across I/O.
        let _lifecycle_guard = self.lifecycle.lock().await;
        let (previous_to_terminate, start_epoch) = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = guard.resident.as_mut() {
                let same_model = slot.model_id == model_id && slot.model_dir == model_dir;
                if same_model && slot.is_alive() {
                    slot.active_leases += 1;
                    slot.last_used = Instant::now();
                    let port = slot.port;
                    let token = slot.token.clone();
                    let generation = slot.generation;
                    guard.cancel_idle_reaper();
                    return Ok((
                        port,
                        token,
                        LeaseGuard {
                            slot: self.slot.clone(),
                            generation,
                            idle_timeout: runtime.idle_timeout,
                            released: false,
                        },
                    ));
                }
                if !same_model && slot.active_leases > 0 && slot.is_alive() {
                    return Err(TranscriptionError::Transport {
                        code: "dictation_sidecar_busy",
                        message: "Another local dictation request is in progress".into(),
                    });
                }
            }
            guard.cancel_idle_reaper();
            (guard.resident.take(), guard.shutdown_epoch)
        };

        if let Some(previous) = previous_to_terminate {
            previous.terminate().await;
        }

        let mut spawned = spawn_supervised_sidecar(&runtime, model_id, model_dir).await?;
        let installed = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shutdown_epoch != start_epoch {
                Err(spawned)
            } else {
                guard.next_generation = guard.next_generation.saturating_add(1);
                let generation = guard.next_generation;
                spawned.generation = generation;
                spawned.active_leases = 1;
                spawned.last_used = Instant::now();
                let port = spawned.port;
                let token = spawned.token.clone();
                guard.cancel_idle_reaper();
                guard.resident = Some(spawned);
                Ok((port, token, generation))
            }
        };

        match installed {
            Ok((port, token, generation)) => Ok((
                port,
                token,
                LeaseGuard {
                    slot: self.slot.clone(),
                    generation,
                    idle_timeout: runtime.idle_timeout,
                    released: false,
                },
            )),
            Err(aborted) => {
                aborted.terminate().await;
                Err(TranscriptionError::Transport {
                    code: "dictation_sidecar_unavailable",
                    message: "Local speech sidecar was shut down during startup".into(),
                })
            }
        }
    }

    pub async fn transcribe(
        &self,
        model_id: &str,
        model_dir: &Path,
        audio: BatchAudio,
        hints: TranscriptionHints,
    ) -> Result<String, TranscriptionError> {
        let request_timeout = self
            .runtime
            .as_ref()
            .map(|r| r.request_timeout)
            .unwrap_or(DEFAULT_REQUEST_TIMEOUT);

        let (port, token, lease) = self.acquire_lease(model_id, model_dir).await?;
        let url = format!("http://127.0.0.1:{port}/v1/audio/transcriptions");
        let file = Part::bytes(audio.bytes)
            .file_name(audio.file_name)
            .mime_str(audio.mime_type)
            .map_err(|_| TranscriptionError::InvalidAudio("Invalid WAV recording".into()))?;
        let mut form = Form::new()
            .part("file", file)
            .text("model", model_id.to_owned());
        if let Some(language) = hints.language {
            form = form.text("language", language);
        }
        if let Some(prompt) = hints.prompt {
            form = form.text("prompt", prompt);
        }

        let auth_header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            TranscriptionError::Transport {
                code: "dictation_sidecar_auth_invalid",
                message: "Could not prepare local dictation authorization".into(),
            }
        })?;

        let outcome = async {
            let response = self
                .client
                .post(&url)
                .timeout(request_timeout)
                .header(AUTHORIZATION, auth_header)
                .header(SIDECAR_PROTOCOL_HEADER, SIDECAR_PROTOCOL_VERSION)
                .multipart(form)
                .send()
                .await
                .map_err(|e| {
                    if e.is_timeout() {
                        TranscriptionError::Transport {
                            code: "dictation_sidecar_timeout",
                            message: "Local speech recognition timed out".into(),
                        }
                    } else {
                        TranscriptionError::Transport {
                            code: "dictation_sidecar_unavailable",
                            message: format!("Local speech sidecar failed: {e}"),
                        }
                    }
                })?;

            let status = response.status();
            let body = super::read_bounded_response_body(
                response,
                super::MAX_TRANSCRIPTION_RESPONSE_BYTES,
            )
            .await?;
            if !status.is_success() {
                return Err(TranscriptionError::HttpStatus {
                    status: status.as_u16(),
                    code: "dictation_sidecar_http_error",
                    detail: None,
                });
            }
            let parsed: SidecarTranscriptResponse =
                serde_json::from_slice(&body).map_err(|_| {
                    TranscriptionError::InvalidResponse("Invalid sidecar transcript".into())
                })?;
            Ok(parsed.text)
        }
        .await;

        lease.release();
        outcome
    }
}

struct LeaseGuard {
    slot: Arc<Mutex<SlotState>>,
    generation: u64,
    idle_timeout: Duration,
    released: bool,
}

impl LeaseGuard {
    fn release(mut self) {
        self.released = true;
        release_lease_and_schedule_reap(&self.slot, self.generation, self.idle_timeout);
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            release_lease_and_schedule_reap(&self.slot, self.generation, self.idle_timeout);
        }
    }
}

fn release_lease_and_schedule_reap(
    slot: &Arc<Mutex<SlotState>>,
    generation: u64,
    idle_timeout: Duration,
) {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    let should_schedule = if let Some(current) = guard.resident.as_mut()
        && current.generation == generation
    {
        current.active_leases = current.active_leases.saturating_sub(1);
        current.last_used = Instant::now();
        current.active_leases == 0
    } else {
        false
    };
    if should_schedule {
        guard.cancel_idle_reaper();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let slot_clone = slot.clone();
            guard.idle_reaper = Some(handle.spawn(async move {
                tokio::time::sleep(idle_timeout).await;
                let doomed = {
                    let mut guard = slot_clone.lock().unwrap_or_else(|e| e.into_inner());
                    let should_reap = guard.resident.as_mut().is_some_and(|current| {
                        current.generation == generation
                            && (!current.is_alive()
                                || (current.active_leases == 0
                                    && current.last_used.elapsed() >= idle_timeout))
                    });
                    if should_reap {
                        guard.idle_reaper = None;
                        guard.resident.take()
                    } else {
                        None
                    }
                };
                if let Some(s) = doomed {
                    s.terminate().await;
                }
            }));
        }
    }
}

fn generate_ephemeral_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[cfg(target_os = "linux")]
async fn spawn_sidecar_process(
    runtime: &SidecarRuntimeSpec,
    model_id: &str,
    model_dir: &Path,
) -> Result<(Child, Option<std::sync::mpsc::Sender<()>>), std::io::Error> {
    use std::os::unix::process::CommandExt;

    let handle = tokio::runtime::Handle::current();
    let executable = runtime.executable.clone();
    let prefix_args = runtime.prefix_args.clone();
    let model_id = model_id.to_owned();
    let model_dir = model_dir.to_path_buf();
    let (child_tx, child_rx) = tokio::sync::oneshot::channel();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();

    std::thread::Builder::new()
        .name("maka-dictation-sidecar-sup".into())
        .spawn(move || {
            let _enter = handle.enter();
            // SAFETY: getpid() is always safe to call and returns the current process ID.
            let parent_pid = unsafe { libc::getpid() };
            let mut std_cmd = std::process::Command::new(&executable);
            std_cmd
                .args(&prefix_args)
                .arg("--supervised")
                .arg("--bind")
                .arg("127.0.0.1:0")
                .arg("--model-id")
                .arg(&model_id)
                .arg("--model-dir")
                .arg(&model_dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            // SAFETY: prctl(PR_SET_PDEATHSIG, SIGKILL), getppid(), and _exit() are all
            // async-signal-safe. Checking getppid() immediately after prctl closes the
            // fork-before-prctl orphan window; keeping this dedicated thread parked until slot
            // termination prevents Tokio worker exits from firing PDEATHSIG prematurely.
            unsafe {
                std_cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
            let mut cmd = Command::from(std_cmd);
            cmd.kill_on_drop(true);
            let spawned = cmd.spawn();
            let ok = spawned.is_ok();
            let _ = child_tx.send(spawned);
            if ok {
                let _ = stop_rx.recv();
            }
        })?;

    let child = child_rx
        .await
        .map_err(|_| std::io::Error::other("Sidecar supervisor thread exited unexpectedly"))??;
    Ok((child, Some(stop_tx)))
}

#[cfg(not(target_os = "linux"))]
async fn spawn_sidecar_process(
    runtime: &SidecarRuntimeSpec,
    model_id: &str,
    model_dir: &Path,
) -> Result<Child, std::io::Error> {
    let mut cmd = Command::new(&runtime.executable);
    cmd.args(&runtime.prefix_args)
        .arg("--supervised")
        .arg("--bind")
        .arg("127.0.0.1:0")
        .arg("--model-id")
        .arg(model_id)
        .arg("--model-dir")
        .arg(model_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd.spawn()
}

async fn kill_and_reap(child: &mut Child) {
    let _ = child.kill().await;
    let _ = child.wait().await;
}

async fn spawn_supervised_sidecar(
    runtime: &SidecarRuntimeSpec,
    model_id: &str,
    model_dir: &Path,
) -> Result<ResidentSlot, TranscriptionError> {
    #[cfg(target_os = "linux")]
    let (mut child, linux_supervisor_stop) = spawn_sidecar_process(runtime, model_id, model_dir)
        .await
        .map_err(|e| TranscriptionError::Transport {
            code: "dictation_sidecar_spawn_failed",
            message: format!("Could not start local speech sidecar: {e}"),
        })?;

    #[cfg(not(target_os = "linux"))]
    let mut child = spawn_sidecar_process(runtime, model_id, model_dir)
        .await
        .map_err(|e| TranscriptionError::Transport {
            code: "dictation_sidecar_spawn_failed",
            message: format!("Could not start local speech sidecar: {e}"),
        })?;

    #[cfg(windows)]
    let job = attach_kill_on_close_job(&child);

    let Some(mut stdin) = child.stdin.take() else {
        kill_and_reap(&mut child).await;
        return Err(TranscriptionError::Transport {
            code: "dictation_sidecar_pipe_failed",
            message: "Sidecar stdin pipe unavailable".into(),
        });
    };
    let Some(stdout) = child.stdout.take() else {
        drop(stdin);
        kill_and_reap(&mut child).await;
        return Err(TranscriptionError::Transport {
            code: "dictation_sidecar_pipe_failed",
            message: "Sidecar stdout pipe unavailable".into(),
        });
    };

    let token = generate_ephemeral_token();
    let init = HandshakeInit {
        token: &token,
        model_id,
        model_dir: &model_dir.to_string_lossy(),
    };
    let mut init_line = match serde_json::to_string(&init) {
        Ok(line) => line,
        Err(_) => {
            drop(stdin);
            kill_and_reap(&mut child).await;
            return Err(TranscriptionError::Transport {
                code: "dictation_sidecar_handshake_failed",
                message: "Could not serialize sidecar handshake".into(),
            });
        }
    };
    init_line.push('\n');

    if let Err(e) = stdin.write_all(init_line.as_bytes()).await {
        drop(stdin);
        kill_and_reap(&mut child).await;
        return Err(TranscriptionError::Transport {
            code: "dictation_sidecar_handshake_failed",
            message: format!("Could not write sidecar handshake: {e}"),
        });
    }
    if let Err(e) = stdin.flush().await {
        drop(stdin);
        kill_and_reap(&mut child).await;
        return Err(TranscriptionError::Transport {
            code: "dictation_sidecar_handshake_failed",
            message: format!("Could not flush sidecar handshake: {e}"),
        });
    }

    let mut reader = BufReader::new(stdout);
    let mut ready_buf = Vec::new();
    let read_result = tokio::time::timeout(runtime.startup_timeout, async {
        let mut total = 0usize;
        loop {
            let chunk = reader.fill_buf().await?;
            if chunk.is_empty() {
                break;
            }
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                let take = pos + 1;
                if total + take > MAX_HANDSHAKE_LINE_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "handshake line too large",
                    ));
                }
                ready_buf.extend_from_slice(&chunk[..pos]);
                reader.consume(take);
                break;
            }
            let len = chunk.len();
            if total + len > MAX_HANDSHAKE_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "handshake line too large",
                ));
            }
            ready_buf.extend_from_slice(chunk);
            total += len;
            reader.consume(len);
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    let ready: HandshakeReady = match read_result {
        Ok(Ok(())) => match serde_json::from_slice(&ready_buf) {
            Ok(parsed) => parsed,
            Err(_) => {
                drop(stdin);
                kill_and_reap(&mut child).await;
                return Err(TranscriptionError::InvalidResponse(
                    "Invalid sidecar ready handshake".into(),
                ));
            }
        },
        Ok(Err(e)) => {
            drop(stdin);
            kill_and_reap(&mut child).await;
            return Err(TranscriptionError::Transport {
                code: "dictation_sidecar_handshake_failed",
                message: format!("Sidecar ready handshake failed: {e}"),
            });
        }
        Err(_) => {
            drop(stdin);
            kill_and_reap(&mut child).await;
            return Err(TranscriptionError::Transport {
                code: "dictation_sidecar_startup_timeout",
                message: "Local speech sidecar timed out during startup".into(),
            });
        }
    };

    if ready.status != "ready" || ready.port == 0 || ready.model_id != model_id {
        drop(stdin);
        kill_and_reap(&mut child).await;
        return Err(TranscriptionError::InvalidResponse(
            "Sidecar ready handshake reported unexpected status or model".into(),
        ));
    }

    Ok(ResidentSlot {
        generation: 0,
        model_id: model_id.to_owned(),
        model_dir: model_dir.to_path_buf(),
        port: ready.port,
        token,
        child,
        _stdin_keepalive: stdin,
        #[cfg(target_os = "linux")]
        _linux_supervisor_stop: linux_supervisor_stop,
        #[cfg(windows)]
        _job: job,
        active_leases: 0,
        last_used: Instant::now(),
    })
}
