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

use maka_agent_facts::tools::ToolError;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{ExitCode, Stdio},
    sync::OnceLock,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

mod helper;
use super::{Color, theme};

const ENTRY: &str = "__maka-cua-cursor";
const MAX_MESSAGE: u64 = 16 * 1024;
static HOST_EXECUTABLE: OnceLock<PathBuf> = OnceLock::new();
static NEXT_COLOR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn register_external_overlay_pid(pid: u32) {
    #[cfg(target_os = "macos")]
    if let Ok(pid) = i32::try_from(pid) {
        platform_macos::cursor::overlay::register_external_overlay_pid(pid);
    }
    #[cfg(target_os = "windows")]
    platform_windows::overlay::register_external_overlay_pid(pid);
    #[cfg(target_os = "linux")]
    platform_linux::overlay::register_external_overlay_pid(pid);
}

fn unregister_external_overlay_pid(pid: u32) {
    #[cfg(target_os = "macos")]
    if let Ok(pid) = i32::try_from(pid) {
        platform_macos::cursor::overlay::unregister_external_overlay_pid(pid);
    }
    #[cfg(target_os = "windows")]
    platform_windows::overlay::unregister_external_overlay_pid(pid);
    #[cfg(target_os = "linux")]
    platform_linux::overlay::unregister_external_overlay_pid(pid);
}

/// Call at the executable entry point, before starting runtime threads.
/// The private child hosts display surfaces.
/// It has no computer input operations.
pub fn bootstrap() -> Option<ExitCode> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(ENTRY)) {
        return Some(match helper::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                use std::io::Write as _;
                let _ = writeln!(
                    std::io::stdout(),
                    "{}",
                    serde_json::to_string(&Response::Render {
                        state: RenderState::unavailable(&error),
                    })
                    .unwrap()
                );
                let _ = writeln!(std::io::stderr(), "Maka cursor: {error}");
                ExitCode::FAILURE
            }
        });
    }
    if let Ok(path) = std::env::current_exe() {
        let _ = HOST_EXECUTABLE.set(path);
    }
    None
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RenderStatus {
    #[default]
    Idle,
    Ready,
    Unavailable,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RenderState {
    pub status: RenderStatus,
    pub visible: bool,
    #[serde(
        default,
        deserialize_with = "crate::protocol::deserialize_numbers",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested_position: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderer_pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
impl RenderState {
    pub(crate) fn unavailable(error: impl std::fmt::Display) -> Self {
        Self {
            status: RenderStatus::Unavailable,
            error: Some(error.to_string()),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Spec {
    pub id: String,
    pub label: String,
    pub color: Color,
    pub enabled: bool,
    pub reduced_motion: bool,
}
impl Default for Spec {
    fn default() -> Self {
        let id = uuid::Uuid::new_v4();
        Self {
            color: Color::ALL
                [NEXT_COLOR.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % Color::ALL.len()],
            id: id.to_string(),
            label: "Maka".into(),
            enabled: true,
            reduced_motion: false,
        }
    }
}
impl Spec {
    pub(crate) fn theme_id(&self) -> String {
        format!("org.apache.maka.cursor.{}", self.color.name())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Update {
        cursor: Spec,
        #[serde(default, deserialize_with = "crate::protocol::deserialize_numbers")]
        point: Option<[f64; 2]>,
        action: cursor_overlay::CursorAction,
        window: Option<u64>,
    },
    #[cfg(target_os = "macos")]
    PrepareConfirm,
    #[cfg(target_os = "macos")]
    ShowConfirm {
        prompt: crate::ConfirmPrompt,
    },
    #[cfg(target_os = "macos")]
    DismissConfirm,
    Remove {
        id: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Response {
    #[cfg(target_os = "macos")]
    Prepared {
        window_id: Result<u32, String>,
    },
    #[cfg(target_os = "macos")]
    Confirm {
        outcome: crate::ConfirmOutcome,
    },
    Render {
        state: RenderState,
    },
    /// Per-update failure that leaves the helper process healthy and does not
    /// latch a fatal transport error for subsequent operations.
    UpdateFailed {
        error: String,
    },
}

pub(crate) struct Host {
    executable: Option<PathBuf>,
    sender: OnceLock<tokio::sync::mpsc::Sender<Job>>,
}
struct Job {
    command: Request,
    reply: Reply,
}
type Reply = tokio::sync::oneshot::Sender<Result<Response, ToolError>>;
impl Default for Host {
    fn default() -> Self {
        Self {
            executable: HOST_EXECUTABLE.get().cloned(),
            sender: OnceLock::new(),
        }
    }
}
impl Host {
    fn sender(&self) -> tokio::sync::mpsc::Sender<Job> {
        self.sender
            .get_or_init(|| {
                let (sender, mut receiver) = tokio::sync::mpsc::channel::<Job>(32);
                let mut transport = Transport {
                    executable: self.executable.clone(),
                    process: None,
                    last_error: None,
                };
                tokio::spawn(async move {
                    while let Some(mut job) = receiver.recv().await {
                        let result = transport.request(&mut job).await;
                        if let Err(Err(error)) = job.reply.send(result) {
                            tracing::warn!(%error, "cancelled cursor request failed");
                        }
                    }
                    if let Err(error) = transport.stop().await {
                        tracing::error!(%error, "cursor helper final cleanup was not confirmed");
                    }
                });
                sender
            })
            .clone()
    }
    fn schedule(
        &self,
        command: Request,
    ) -> impl std::future::Future<Output = Result<Response, ToolError>> + Send + 'static {
        let sender = if self
            .sender
            .get()
            .is_some_and(tokio::sync::mpsc::Sender::is_closed)
        {
            Err(cleanup_unconfirmed(
                "cursor renderer owner closed without a confirmed stop",
            ))
        } else {
            Ok(self.sender())
        };
        let (reply, receive) = tokio::sync::oneshot::channel();
        async move {
            sender?.send(Job { command, reply }).await.map_err(|_| {
                cleanup_unconfirmed("cursor renderer owner closed before accepting the request")
            })?;
            receive.await.map_err(|_| {
                cleanup_unconfirmed("cursor renderer request acknowledgement was lost")
            })?
        }
    }
    #[cfg(target_os = "macos")]
    pub(super) async fn confirm(&self, prompt: crate::ConfirmPrompt) -> crate::ConfirmOutcome {
        use crate::ConfirmOutcome;
        match self.schedule(Request::ShowConfirm { prompt }).await {
            Ok(Response::Confirm { outcome }) => outcome,
            Ok(_) => {
                tracing::warn!("unexpected cursor confirmation response");
                ConfirmOutcome::Dismissed
            }
            Err(error) => {
                tracing::warn!(%error, "cursor confirmation unavailable");
                ConfirmOutcome::Dismissed
            }
        }
    }

    pub(crate) fn update(
        &self,
        cursor: &Spec,
        point: Option<[f64; 2]>,
        action: cursor_overlay::CursorAction,
        window: Option<u64>,
    ) -> impl std::future::Future<Output = Result<RenderState, ToolError>> + Send + 'static {
        let response = self.schedule(Request::Update {
            cursor: cursor.clone(),
            point,
            action,
            window,
        });
        async move {
            match response.await? {
                Response::Render { state } => Ok(state),
                #[cfg(target_os = "macos")]
                Response::Confirm { .. } | Response::Prepared { .. } => {
                    Err(failed("unexpected confirmation response"))
                }
                Response::UpdateFailed { error } => Err(failed(error)),
            }
        }
    }
    /// Remove a logical cursor while preserving any helper cleanup uncertainty.
    pub(crate) fn remove(
        &self,
        id: &str,
    ) -> impl std::future::Future<Output = Result<(), ToolError>> + Send + 'static {
        let pending = self
            .sender
            .get()
            .is_some()
            .then(|| self.schedule(Request::Remove { id: id.into() }));
        async move {
            if let Some(pending) = pending {
                pending.await?;
            }
            Ok(())
        }
    }
}

struct Transport {
    executable: Option<PathBuf>,
    process: Option<Process>,
    last_error: Option<ToolError>,
}
struct Process {
    child: Child,
    registered_pid: Option<u32>,
    custody: ChildCustody,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    _themes: tempfile::TempDir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildCustody {
    Owned,
    WaitUnconfirmed,
}

impl Process {
    fn clear_registered_pid(&mut self) {
        if let Some(pid) = self.registered_pid.take() {
            unregister_external_overlay_pid(pid);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.custody == ChildCustody::Owned
            && matches!(self.child.try_wait(), Ok(None))
            && let Err(error) = self.child.start_kill()
        {
            tracing::error!(%error, "cursor helper best-effort termination failed");
        }
        self.clear_registered_pid();
    }
}

impl Process {
    async fn exchange(
        &mut self,
        command: &Request,
        timeout: Duration,
        _reply: &mut Reply,
    ) -> Result<Response, ToolError> {
        let input = self.input.as_mut().ok_or_else(|| {
            cleanup_unconfirmed("cursor renderer input is closed before cleanup was confirmed")
        })?;
        let deadline = tokio::time::Instant::now() + timeout;
        let mut bytes = serde_json::to_vec(command).map_err(failed)?;
        bytes.push(b'\n');
        tokio::time::timeout_at(deadline, input.write_all(&bytes))
            .await
            .map_err(|_| failed("cursor renderer timed out sending request"))?
            .map_err(failed)?;

        let mut line = String::new();
        let mut output = (&mut self.output).take(MAX_MESSAGE + 1);
        let read = output.read_line(&mut line);
        match command {
            #[cfg(target_os = "macos")]
            Request::ShowConfirm { .. } => {
                // read_line is not cancellation-safe. Finish the same frame even if
                // dismissal crosses a click already in the pipe.
                tokio::pin!(read);
                tokio::select! {
                    result = &mut read => result.map_err(failed)?,
                    _ = _reply.closed() => {
                        let mut dismiss = serde_json::to_vec(&Request::DismissConfirm).map_err(failed)?;
                        dismiss.push(b'\n');
                        tokio::time::timeout(timeout, async {
                            input.write_all(&dismiss).await?;
                            read.await
                        })
                        .await
                        .map_err(|_| failed("cursor renderer timed out dismissing confirmation"))?
                        .map_err(failed)?
                    }
                }
            }
            _ => {
                let name = match command {
                    Request::Update { .. } => "cursor update",
                    Request::Remove { .. } => "cursor removal",
                    #[cfg(target_os = "macos")]
                    _ => "confirmation preparation",
                };
                tokio::time::timeout_at(deadline, read)
                    .await
                    .map_err(|_| {
                        let pid = self.child.id().map_or_else(|| "unknown".into(), |id| id.to_string());
                        failed(format!("cursor renderer did not respond to {name} while waiting for response (renderer pid {pid})"))
                    })?
                    .map_err(failed)?
            }
        };
        if line.is_empty() || line.len() as u64 > MAX_MESSAGE {
            return Err(failed("cursor renderer returned an invalid response"));
        }
        let response: Response = serde_json::from_str(&line).map_err(failed)?;
        if let Response::Render { state } = &response
            && let Some(error) = &state.error
        {
            return Err(failed(error));
        }
        match (command, &response) {
            (Request::Update { .. }, Response::Render { .. } | Response::UpdateFailed { .. })
            | (Request::Remove { .. }, Response::Render { .. }) => Ok(response),
            #[cfg(target_os = "macos")]
            (Request::PrepareConfirm, Response::Prepared { .. })
            | (Request::ShowConfirm { .. }, Response::Confirm { .. }) => Ok(response),
            _ => Err(failed("display host returned an unexpected reply")),
        }
    }
}

#[cfg(target_os = "macos")]
async fn exclude_panel(id: Option<u32>) -> Result<(), ToolError> {
    tokio::task::spawn_blocking(move || {
        platform_macos::confirm_pill::set_external_excluded_window(id)
    })
    .await
    .map_err(failed)?
    .map_err(|e| {
        failed(format!(
            "updating display exclusion for confirmation panel {id:?}: {e:#}"
        ))
    })
}

impl Transport {
    async fn start(&mut self) -> Result<(), ToolError> {
        if let Some(process) = self.process.as_ref() {
            if process.input.is_none() {
                return Err(cleanup_unconfirmed(
                    "cursor renderer cleanup has not been confirmed",
                ));
            }
            return Ok(());
        }
        let executable=self.executable.as_ref().ok_or_else(|| failed("cursor_unavailable: this executable did not register the native cursor entry point"))?;
        let themes = tempfile::Builder::new()
            .prefix("maka-cursors-")
            .tempdir()
            .map_err(failed)?;
        theme::write_artifacts(themes.path()).map_err(failed)?;
        let mut command = tokio::process::Command::new(executable);
        command
            .arg(ENTRY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(false)
            .env_clear();
        for name in [
            "HOME",
            "PATH",
            "LANG",
            "LC_ALL",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
            "LOCALAPPDATA",
            "SYSTEMROOT",
            "WINDIR",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command.env("CUA_DRIVER_CURSOR_THEME_DIR", themes.path());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        #[cfg(windows)]
        command.creation_flags(
            windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP
                | windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
        );
        let mut child = command.spawn().map_err(failed)?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| failed("cursor stdin unavailable"))?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| failed("cursor stdout unavailable"))?,
        );
        let registered_pid = child.id();
        if let Some(pid) = registered_pid {
            register_external_overlay_pid(pid);
        }
        self.process = Some(Process {
            child,
            registered_pid,
            custody: ChildCustody::Owned,
            input: Some(input),
            output,
            _themes: themes,
        });
        Ok(())
    }
    async fn request(&mut self, job: &mut Job) -> Result<Response, ToolError> {
        #[cfg(target_os = "macos")]
        if matches!(job.command, Request::ShowConfirm { .. }) {
            static VISIBLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let dismissed = Response::Confirm {
                outcome: crate::ConfirmOutcome::Dismissed,
            };
            let Ok(_visible) = VISIBLE.try_lock() else {
                return Ok(dismissed);
            };
            if job.reply.is_closed() {
                return Ok(dismissed);
            }
            let Response::Prepared { window_id } =
                self.send(&Request::PrepareConfirm, &mut job.reply).await?
            else {
                unreachable!()
            };
            exclude_panel(Some(window_id.map_err(failed)?)).await?;
            let result = if job.reply.is_closed() {
                Ok(dismissed)
            } else {
                self.send(&job.command, &mut job.reply).await
            };
            if let Err(cleanup) = exclude_panel(None).await {
                return Err(cleanup_unconfirmed(match result {
                    Err(error) => format!("{error}; {cleanup}"),
                    Ok(_) => cleanup.to_string(),
                }));
            }
            return result;
        }
        self.send(&job.command, &mut job.reply).await
    }
    async fn send(&mut self, request: &Request, reply: &mut Reply) -> Result<Response, ToolError> {
        if matches!(request, Request::Remove { .. }) && self.process.is_none() {
            return Ok(Response::Render {
                state: RenderState::default(),
            });
        }
        if let Some(error) = &self.last_error
            && (matches!(request, Request::Update { .. })
                || matches!(error, ToolError::CleanupUnconfirmed(_)))
        {
            return Err(error.clone());
        }
        let starting = self.process.is_none();
        if let Err(error) = self.start().await {
            self.last_error = Some(error.clone());
            return Err(error);
        }
        let process = self
            .process
            .as_mut()
            .expect("successful renderer start retains its child");
        let timeout = Duration::from_secs(if starting { 10 } else { 3 });
        let result = process.exchange(request, timeout, reply).await;
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                self.last_error = Some(error.clone());
                match self.stop().await {
                    Ok(()) => Err(error),
                    Err(cleanup) => {
                        let error = cleanup_unconfirmed(format!("{error}; {cleanup}"));
                        self.last_error = Some(error.clone());
                        Err(error)
                    }
                }
            }
        }
    }
    async fn stop(&mut self) -> Result<(), ToolError> {
        let Some(process) = self.process.as_mut() else {
            return Ok(());
        };
        let mut failures = Vec::new();
        if let Some(mut input) = process.input.take() {
            if let Err(error) = input.shutdown().await {
                failures.push(format!("closing cursor renderer input: {error}"));
            }
            drop(input);
        }
        let exited = match tokio::time::timeout(Duration::from_secs(2), process.child.wait()).await
        {
            Ok(Ok(_)) => true,
            Ok(Err(error)) => {
                // A wait error can mean ownership of this PID was lost. Do
                // not send a signal to a potentially reused PID after it.
                failures.push(format!("waiting for cursor renderer exit: {error}"));
                process.custody = ChildCustody::WaitUnconfirmed;
                false
            }
            Err(_) if process.custody == ChildCustody::WaitUnconfirmed => {
                failures.push("cursor renderer child ownership was already unconfirmed".into());
                false
            }
            Err(_) => match process.child.start_kill() {
                Ok(()) => match process.child.wait().await {
                    Ok(_) => true,
                    Err(error) => {
                        failures.push(format!(
                            "reaping cursor renderer after termination: {error}"
                        ));
                        process.custody = ChildCustody::WaitUnconfirmed;
                        false
                    }
                },
                Err(error) => {
                    failures.push(format!("terminating cursor renderer: {error}"));
                    false
                }
            },
        };
        if exited || process.custody == ChildCustody::WaitUnconfirmed {
            process.clear_registered_pid();
        }
        if exited && failures.is_empty() {
            self.process = None;
            Ok(())
        } else {
            let error = cleanup_unconfirmed(failures.join("; "));
            self.last_error = Some(error.clone());
            Err(error)
        }
    }
}
fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

fn cleanup_unconfirmed(error: impl std::fmt::Display) -> ToolError {
    ToolError::CleanupUnconfirmed(error.to_string())
}
