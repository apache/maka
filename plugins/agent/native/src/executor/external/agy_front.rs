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

use super::*;
use futures_util::{Stream, StreamExt};
use maka_process::isolated::{Descriptor, SessionSpool, TaskOwner};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::watch;
use tokio_util::codec::{FramedRead, LinesCodec, LinesCodecError};

/// Private helper mode for a single isolated Antigravity ACP Run.
pub const FRONT_HELPER: &str = "--maka-agy-acp-front";

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_QUEUED_HOST_FRAMES: usize = 64;

#[derive(Serialize, Deserialize)]
struct Launch {
    executable: PathBuf,
    cwd: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    resource: Descriptor,
}

pub(super) struct Session {
    pub stdin: ChildStdin,
    pub stdout: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    pub child: Child,
}

pub(super) enum OpenError {
    BeforeLaunch(Box<TaskOwner>, Error),
    Closed(Error),
    Unconfirmed(Error),
}

pub(super) async fn open(
    config: &NativeCommand,
    cwd: &str,
    owner: TaskOwner,
    cancellation: &CancellationToken,
    retired: &CancellationToken,
) -> Result<Session, OpenError> {
    let resolved = match runtime::resolve(config, cwd).await.require() {
        Ok(resolved) => resolved,
        Err(error) => return Err(OpenError::BeforeLaunch(Box::new(owner), error)),
    };
    let args = resolved.args();
    let executable = resolved.executable;
    let resource = match owner.prepare_session(executable.clone()).await {
        Ok(resource) => resource,
        Err(error) => return Err(OpenError::BeforeLaunch(Box::new(owner), provider(error))),
    };
    let start = match serde_json::to_vec(&Launch {
        executable,
        cwd: PathBuf::from(cwd),
        args,
        env: config.env.clone(),
        resource: resource.clone(),
    }) {
        Ok(start) => start,
        Err(error) => return Err(OpenError::BeforeLaunch(Box::new(owner), provider(error))),
    };

    let mut command = tokio::process::Command::new(owner.helper_executable());
    #[cfg(unix)]
    command.process_group(0);
    command
        .arg(FRONT_HELPER)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    let spawned = {
        use windows_sys::Win32::{
            Foundation::ERROR_ACCESS_DENIED,
            System::{
                JobObjects::{
                    JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                    JobObjectExtendedLimitInformation, QueryInformationJobObject,
                },
                Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW},
            },
        };
        command.creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW);
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                // NULL queries the innermost Job of the calling process.
                // SAFETY: writable, correctly sized output buffer for this info class.
                let queried = unsafe {
                    QueryInformationJobObject(
                        std::ptr::null_mut(),
                        JobObjectExtendedLimitInformation,
                        (&raw mut limits).cast(),
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                        std::ptr::null_mut(),
                    )
                };
                // Never couple the supervisor to a kill-on-close Job, and if breakaway
                // is already permitted, dropping the flag is not a remedy for an access
                // denial (mirrors products/maka/updater/src/lib.rs).
                let no_retry = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_BREAKAWAY_OK
                    | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
                if queried == 0 || limits.BasicLimitInformation.LimitFlags & no_retry != 0 {
                    Err(error)
                } else {
                    command.creation_flags(CREATE_NO_WINDOW);
                    command.spawn()
                }
            }
            result => result,
        }
    };
    #[cfg(not(windows))]
    let spawned = command.spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return Err(OpenError::BeforeLaunch(Box::new(owner), provider(error))),
    };
    let mut stdin = child.stdin.take().expect("piped helper stdin");
    let mut stdout: BufReader<Box<dyn AsyncRead + Unpin + Send>> =
        BufReader::new(Box::new(child.stdout.take().expect("piped helper stdout")));

    let ready = async {
        stdin.write_all(&start).await.map_err(provider)?;
        stdin.write_all(b"\n").await.map_err(provider)?;
        stdin.flush().await.map_err(provider)?;
        let mut line = String::new();
        let read = tokio::select! {
            biased;
            () = retired.cancelled() => return Err(Error::ObservationRetired),
            () = cancellation.cancelled() => return Err(Error::Cancelled),
            result = tokio::time::timeout(runtime::SETUP_TIMEOUT, stdout.read_line(&mut line)) => {
                result
                    .map_err(|_| provider("agy ACP supervisor timed out during startup"))?
                    .map_err(provider)?
            }
        };
        if read == 0 {
            return Err(provider("agy ACP supervisor exited during startup"));
        }
        let status = line.trim_end_matches(['\r', '\n']);
        if status != "ready" {
            return Err(provider(status));
        }
        Ok(())
    }
    .await;

    match ready {
        Ok(()) => {
            drop(owner);
            Ok(Session {
                stdin,
                stdout,
                child,
            })
        }
        Err(error) => {
            drop(stdin);
            drop(stdout);
            Err(close_during_open(&resource, child, owner, error).await)
        }
    }
}

async fn close_during_open(
    resource: &Descriptor,
    mut child: Child,
    owner: TaskOwner,
    error: Error,
) -> OpenError {
    use maka_process::isolated::{EvidenceInterest, EvidenceWatch, cleanup_evidence};
    let Ok(mut watch) = EvidenceWatch::open(resource, EvidenceInterest::Cleanup).await else {
        return OpenError::Unconfirmed(error);
    };
    enum OpenClose {
        Closed,
        BeforeLaunch,
        Unconfirmed,
    }
    let outcome = tokio::select! {
        result = watch.wait() => {
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            if result.is_ok() {
                OpenClose::Closed
            } else {
                OpenClose::Unconfirmed
            }
        }
        status = child.wait() => match status {
            Ok(_) => match cleanup_evidence(resource).await {
                Ok(Some(_)) => OpenClose::Closed,
                // Helper exited before SessionSpool::open published session.lock,
                // so agy was never spawned and launch custody can seal NeverLaunched.
                Ok(None) => OpenClose::BeforeLaunch,
                Err(_) => OpenClose::Unconfirmed,
            },
            Err(_) => OpenClose::Unconfirmed,
        },
    };
    if watch.close().await.is_err() {
        return OpenError::Unconfirmed(error);
    }
    match outcome {
        OpenClose::Closed => OpenError::Closed(error),
        OpenClose::BeforeLaunch => OpenError::BeforeLaunch(Box::new(owner), error),
        OpenClose::Unconfirmed => OpenError::Unconfirmed(error),
    }
}

pub(super) async fn wait_for_close(resource: &Descriptor, mut child: Child) -> io::Result<()> {
    use maka_process::isolated::{EvidenceInterest, EvidenceWatch, cleanup_evidence};
    let mut watch = EvidenceWatch::open(resource, EvidenceInterest::Cleanup)
        .await
        .map_err(io::Error::other)?;
    let observed = tokio::select! {
        result = watch.wait() => {
            let result = result.map_err(io::Error::other);
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            result
        }
        status = child.wait() => {
            let status = status?;
            match cleanup_evidence(resource).await.map_err(io::Error::other)? {
                Some(_) => Ok(()),
                None => Err(io::Error::other(format!(
                    "agy ACP supervisor exited ({status}) without a session closure receipt"
                ))),
            }
        }
    };
    watch.close().await.map_err(io::Error::other)?;
    observed
}

fn provider(error: impl std::fmt::Display) -> Error {
    Error::Provider(error.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum SessionState {
    Opening {
        open_request_id: Option<u64>,
        resume_session_id: Option<String>,
    },
    Open {
        session_id: String,
        pending_close_id: Option<u64>,
    },
    Closing {
        close_id: u64,
    },
}

impl SessionState {
    fn on_host_frame(&mut self, msg: &Value, max_client_id: &mut u64) {
        let Some(id) = msg["id"].as_u64() else {
            return;
        };
        *max_client_id = (*max_client_id).max(id);
        match self {
            Self::Opening {
                open_request_id,
                resume_session_id,
            } if matches!(
                msg["method"].as_str(),
                Some("session/new" | "session/resume")
            ) =>
            {
                *open_request_id = Some(id);
                *resume_session_id = msg
                    .pointer("/params/sessionId")
                    .and_then(Value::as_str)
                    .filter(|_| msg["method"] == "session/resume")
                    .map(str::to_owned);
            }
            Self::Open {
                session_id,
                pending_close_id,
            } if msg["method"].as_str() == Some("session/close")
                && msg.pointer("/params/sessionId").and_then(Value::as_str)
                    == Some(session_id.as_str()) =>
            {
                *pending_close_id = Some(id);
            }
            _ => {}
        }
    }

    fn on_agy_frame(&mut self, msg: &Value) -> bool {
        if msg.get("method").is_some() {
            return false;
        }
        let Some(id) = msg["id"].as_u64() else {
            return false;
        };
        match self {
            Self::Closing { close_id } if *close_id == id => true,
            Self::Open {
                pending_close_id: pending @ Some(_),
                ..
            } if *pending == Some(id) => {
                if msg.get("result").is_some() {
                    *self = Self::Opening {
                        open_request_id: None,
                        resume_session_id: None,
                    };
                } else {
                    *pending = None;
                }
                false
            }
            Self::Opening {
                open_request_id: Some(req_id),
                resume_session_id,
            } if *req_id == id && msg.get("result").is_some() => {
                if let Some(sid) = msg
                    .pointer("/result/sessionId")
                    .and_then(Value::as_str)
                    .or(resume_session_id.as_deref())
                {
                    *self = Self::Open {
                        session_id: sid.to_owned(),
                        pending_close_id: None,
                    };
                }
                false
            }
            _ => false,
        }
    }
}

fn frames(read: impl AsyncRead) -> FramedRead<impl AsyncRead, LinesCodec> {
    FramedRead::new(
        read,
        LinesCodec::new_with_max_length(runtime::MAX_MESSAGE_BYTES),
    )
}

async fn write_line(dest: &mut (impl AsyncWrite + Unpin), row: &str) -> io::Result<()> {
    dest.write_all(row.as_bytes()).await?;
    dest.write_all(b"\n").await
}

async fn write_json_line(dest: &mut (impl AsyncWrite + Unpin), value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    dest.write_all(&bytes).await
}

async fn next_host_frame(
    queued: &mut VecDeque<String>,
    host_in: &mut (impl Stream<Item = Result<String, LinesCodecError>> + Unpin),
) -> Option<Result<String, LinesCodecError>> {
    if let Some(row) = queued.pop_front() {
        return Some(Ok(row));
    }
    host_in.next().await
}

async fn copy_committed(
    mut file: tokio::fs::File,
    mut destination: impl AsyncWrite + Unpin,
    mut committed: watch::Receiver<u64>,
) -> io::Result<()> {
    let mut offset = 0;
    loop {
        let end = *committed.borrow_and_update();
        if end > offset {
            let copied =
                tokio::io::copy(&mut (&mut file).take(end - offset), &mut destination).await?;
            if copied != end - offset {
                return Err(io::Error::other("short ACP session transcript"));
            }
            destination.flush().await?;
            offset = end;
        }
        if committed.changed().await.is_err() {
            return Ok(());
        }
    }
}

async fn emit_output(
    spool: &mut SessionSpool,
    written: &watch::Sender<u64>,
    row: &str,
) -> io::Result<()> {
    spool.output.write_all(row.as_bytes()).await?;
    spool.output.write_all(b"\n").await?;
    spool.output.flush().await?;
    written.send_modify(|n| *n += row.len() as u64 + 1);
    Ok(())
}

pub async fn serve_front() -> io::Result<()> {
    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(unix)]
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut host_in = frames(tokio::io::stdin());
    let first = host_in
        .next()
        .await
        .ok_or(io::ErrorKind::UnexpectedEof)?
        .map_err(io::Error::other)?;
    let launch: Launch = serde_json::from_str(&first)?;
    let stdout_path = launch.resource.resource_ref.join("owner/stdout.bin");
    let mut spool = SessionSpool::open(launch.resource).await?;
    let mut host_out = tokio::io::stdout();

    let spawn = async {
        // Keep agy's process CWD on the stable session workspace so Antigravity does not append
        // a per-run random tempdir to Active Workspaces and bust prompt caching across turns.
        let temp = tempfile::Builder::new().prefix("maka-agy-").tempdir()?;
        let mut cmd = maka_process::Command::new(launch.executable, launch.cwd);
        for arg in launch.args {
            cmd.arg(arg);
        }
        for (key, value) in launch.env {
            cmd.env(key, value);
        }
        cmd.env(agy::DISABLE_AUTO_UPDATE_ENV, "true");
        for key in ["TMPDIR", "TMP", "TEMP"] {
            cmd.env(key, temp.path());
        }
        cmd.args([
            "acp",
            "--process-per-session",
            "--dangerously-skip-permissions",
        ]);
        let spawned = maka_process::pipe::spawn(cmd)
            .await
            .map_err(io::Error::other)?;
        Ok::<_, io::Error>((temp, spawned))
    }
    .await;

    let (_temp, spawned) = match spawn {
        Ok(started) => started,
        Err(error) => {
            let _ = host_out.write_all(format!("{error}\n").as_bytes()).await;
            let _ = host_out.flush().await;
            let _ = spool.seal().await;
            return Err(error);
        }
    };

    let maka_process::pipe::Spawned {
        mut child,
        mut stdin,
        stdout,
        mut stderr,
    } = spawned;

    let diagnostics =
        tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::stderr()).await });
    let stdout_reader = match tokio::fs::File::open(&stdout_path).await {
        Ok(file) => file,
        Err(error) => {
            let _ = host_out.write_all(format!("{error}\n").as_bytes()).await;
            let _ = host_out.flush().await;
            let _ = child.terminate().await;
            let _ = child.wait().await;
            let _ = diagnostics.await;
            let _ = spool.seal().await;
            return Err(error);
        }
    };

    if let Err(error) = async {
        host_out.write_all(b"ready\n").await?;
        host_out.flush().await
    }
    .await
    {
        let _ = child.terminate().await;
        let _ = child.wait().await;
        let _ = diagnostics.await;
        let _ = spool.seal().await;
        return Err(error);
    }

    let (written, committed) = watch::channel(0u64);
    let forward = tokio::spawn(async move {
        if let Err(error) = copy_committed(stdout_reader, host_out, committed).await
            && !matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            )
        {
            eprintln!("agy ACP session output: {error}");
        }
    });

    let mut agy_out = frames(stdout);
    let mut state = SessionState::Opening {
        open_request_id: None,
        resume_session_id: None,
    };
    let mut max_client_id = 0u64;
    let mut host_detached = false;
    let mut queued_host: VecDeque<String> = VecDeque::new();
    let mut close_deadline: Option<tokio::time::Instant> = None;
    let wait_termination = async {
        #[cfg(unix)]
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = sigint.recv() => {}
        }
        #[cfg(not(unix))]
        std::future::pending::<()>().await;
    };
    tokio::pin!(wait_termination);
    let mut signal_received = false;

    let pump: io::Result<()> = async {
        loop {
            tokio::select! {
                () = &mut wait_termination, if !signal_received => {
                    signal_received = true;
                    host_detached = true;
                    match &state {
                        SessionState::Open {
                            pending_close_id: Some(close_id),
                            ..
                        } => {
                            close_deadline = Some(tokio::time::Instant::now() + CLOSE_TIMEOUT);
                            state = SessionState::Closing {
                                close_id: *close_id,
                            };
                        }
                        SessionState::Open {
                            session_id,
                            pending_close_id: None,
                        } => {
                            let close_id = max_client_id.saturating_add(1);
                            let close = json!({
                                "jsonrpc": "2.0",
                                "id": close_id,
                                "method": "session/close",
                                "params": { "sessionId": session_id }
                            });
                            let deadline = tokio::time::Instant::now() + CLOSE_TIMEOUT;
                            close_deadline = Some(deadline);
                            match tokio::time::timeout_at(
                                deadline,
                                write_json_line(&mut stdin, &close),
                            )
                            .await
                            {
                                Ok(Ok(())) => state = SessionState::Closing { close_id },
                                Ok(Err(_)) | Err(_) => break,
                            }
                        }
                        SessionState::Opening { .. } | SessionState::Closing { .. } => break,
                    }
                }
                row = next_host_frame(&mut queued_host, &mut host_in), if !host_detached => match row {
                    Some(Ok(row)) => {
                        write_line(&mut spool.input, &row).await?;
                        spool.input.flush().await?;
                        let msg: Value = serde_json::from_str(&row)?;
                        state.on_host_frame(&msg, &mut max_client_id);
                        let mut write_fut = std::pin::pin!(write_line(&mut stdin, &row));
                        let written = loop {
                            tokio::select! {
                                biased;
                                () = &mut wait_termination, if !signal_received => {
                                    signal_received = true;
                                    break None;
                                }
                                result = &mut write_fut => break Some(result),
                                next = host_in.next() => {
                                    match next {
                                        Some(Ok(next_row)) if queued_host.len() < MAX_QUEUED_HOST_FRAMES => {
                                            queued_host.push_back(next_row);
                                        }
                                        Some(Ok(_)) => {
                                            return Err(io::Error::other(
                                                "agy ACP host input queue overflow while child stdin is stalled",
                                            ));
                                        }
                                        Some(Err(_)) | None => {
                                            host_detached = true;
                                            break None;
                                        }
                                    }
                                }
                            }
                        };
                        let Some(written) = written else {
                            break;
                        };
                        if let Err(error) = written {
                            if error.kind() == io::ErrorKind::BrokenPipe {
                                break;
                            }
                            return Err(error);
                        }
                    }
                    Some(Err(_)) | None => {
                        host_detached = true;
                        match &state {
                            SessionState::Open {
                                pending_close_id: Some(close_id),
                                ..
                            } => {
                                close_deadline = Some(tokio::time::Instant::now() + CLOSE_TIMEOUT);
                                state = SessionState::Closing {
                                    close_id: *close_id,
                                };
                            }
                            SessionState::Open {
                                session_id,
                                pending_close_id: None,
                            } => {
                                let close_id = max_client_id.saturating_add(1);
                                let close = json!({
                                    "jsonrpc": "2.0",
                                    "id": close_id,
                                    "method": "session/close",
                                    "params": { "sessionId": session_id }
                                });
                                let deadline = tokio::time::Instant::now() + CLOSE_TIMEOUT;
                                close_deadline = Some(deadline);
                                let written = tokio::select! {
                                    biased;
                                    () = &mut wait_termination, if !signal_received => {
                                        signal_received = true;
                                        break;
                                    }
                                    result = tokio::time::timeout_at(
                                        deadline,
                                        write_json_line(&mut stdin, &close),
                                    ) => result,
                                };
                                match written {
                                    Ok(Ok(())) => state = SessionState::Closing { close_id },
                                    Ok(Err(_)) | Err(_) => break,
                                }
                            }
                            SessionState::Opening { .. } | SessionState::Closing { .. } => break,
                        }
                    }
                },
                row = agy_out.next() => match row {
                    Some(Ok(row)) => {
                        let msg: Value = serde_json::from_str(&row)?;
                        if state.on_agy_frame(&msg) {
                            break;
                        }
                        if host_detached && msg.get("method").is_some() && let Some(id) = msg.get("id") {
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32601, "message": "Unsupported ACP callback" }
                            });
                            let Some(deadline) = close_deadline else {
                                break;
                            };
                            let written = tokio::select! {
                                biased;
                                () = &mut wait_termination, if !signal_received => {
                                    signal_received = true;
                                    break;
                                }
                                result = tokio::time::timeout_at(
                                    deadline,
                                    write_json_line(&mut stdin, &reply),
                                ) => result,
                            };
                            match written {
                                Ok(Ok(())) => continue,
                                Ok(Err(_)) | Err(_) => break,
                            }
                        }
                        emit_output(&mut spool, &written, &row).await?;
                    }
                    Some(Err(error)) => return Err(io::Error::other(error)),
                    None => break,
                },
                () = async {
                    match close_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => break,
            }
        }
        Ok(())
    }
    .await;

    let mut result = pump;
    if let Err(error) = child.terminate().await {
        result = result.and(Err(error));
    }
    if let Err(error) = child.wait().await {
        result = result.and(Err(error));
    }
    // A final prompt reply can still be buffered in the pipe after the process group exits.
    while let Some(row) = agy_out.next().await {
        match row {
            Ok(row) => {
                if let SessionState::Closing { close_id } = state
                    && serde_json::from_str::<Value>(&row).is_ok_and(|msg| {
                        msg["id"].as_u64() == Some(close_id) && msg.get("method").is_none()
                    })
                {
                    continue;
                }
                if let Err(error) = emit_output(&mut spool, &written, &row).await {
                    result = result.and(Err(error));
                    break;
                }
            }
            Err(error) => {
                result = result.and(Err(io::Error::other(error)));
                break;
            }
        }
    }
    drop(written);
    if let Err(error) = forward.await {
        result = result.and(Err(io::Error::other(error)));
    }
    match diagnostics.await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => result = result.and(Err(error)),
        Err(error) => result = result.and(Err(io::Error::other(error))),
    }
    if let Err(error) = spool.seal().await {
        result = result.and(Err(error));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_state_resets_to_opening_after_host_close_and_tracks_retry_resume() {
        let mut state = SessionState::Opening {
            open_request_id: None,
            resume_session_id: None,
        };
        let mut max_id = 0u64;

        state.on_host_frame(
            &json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/tmp"}}),
            &mut max_id,
        );
        assert_eq!(max_id, 2);
        assert!(!state.on_agy_frame(&json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}})));
        assert_eq!(
            state,
            SessionState::Open {
                session_id: "s1".into(),
                pending_close_id: None,
            }
        );

        state.on_host_frame(
            &json!({"jsonrpc":"2.0","id":3,"method":"session/close","params":{"sessionId":"s1"}}),
            &mut max_id,
        );
        assert_eq!(max_id, 3);
        assert_eq!(
            state,
            SessionState::Open {
                session_id: "s1".into(),
                pending_close_id: Some(3),
            }
        );

        assert!(!state.on_agy_frame(&json!({"jsonrpc":"2.0","id":3,"result":{}})));
        assert_eq!(
            state,
            SessionState::Opening {
                open_request_id: None,
                resume_session_id: None,
            }
        );

        state.on_host_frame(
            &json!({"jsonrpc":"2.0","id":4,"method":"session/resume","params":{"sessionId":"s1","cwd":"/tmp"}}),
            &mut max_id,
        );
        assert!(!state.on_agy_frame(&json!({"jsonrpc":"2.0","id":4,"result":{}})));
        assert_eq!(
            state,
            SessionState::Open {
                session_id: "s1".into(),
                pending_close_id: None,
            }
        );

        state.on_host_frame(
            &json!({"jsonrpc":"2.0","id":5,"method":"session/close","params":{"sessionId":"s1"}}),
            &mut max_id,
        );
        assert!(!state.on_agy_frame(
            &json!({"jsonrpc":"2.0","id":5,"error":{"code":-32000,"message":"busy"}})
        ));
        assert_eq!(
            state,
            SessionState::Open {
                session_id: "s1".into(),
                pending_close_id: None,
            }
        );

        state = SessionState::Closing { close_id: 6 };
        assert!(state.on_agy_frame(&json!({"jsonrpc":"2.0","id":6,"result":{}})));
    }
}
