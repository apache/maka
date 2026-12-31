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

//! Interactive Claude PTY input and native transcript observation.
use super::content_text;
use super::*;
use maka_plugin_core::{operation::OperationCleanup, terminal::TerminalSize};
use std::{path::Path, time::Duration};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// The Host ends the Claude process when a turn settles, so work Claude
/// leaves in the background loses its completion notice.
const TURN_END_NOTE: &str = "Maka ends this Claude Code process as soon as your turn ends. \
After that, nothing watches background work you leave running (background shell commands, \
background agents, monitors, scheduled wake-ups): background agents stop, and you are not \
notified when a background command finishes. If you need the result of background work, wait \
for it before you end the turn. If you start something that must keep running after the turn, \
such as a server, say so in your reply.";

/// Whether the user's launch arguments already append to Claude's system
/// prompt; the turn-end note then stays out so it cannot replace that text.
fn appends_system_prompt(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.split('=').next(),
            Some("--append-system-prompt" | "--append-system-prompt-file")
        )
    })
}

fn launch_args(
    session: &str,
    resume: bool,
    mcp_config: &Path,
    user_args: &[String],
    remote: bool,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "--dangerously-skip-permissions".into(),
        "--ax-screen-reader".into(),
        if resume { "--resume" } else { "--session-id" }.into(),
        session.into(),
        "--mcp-config".into(),
        mcp_config.into(),
    ];
    if remote {
        args.extend(["--strict-mcp-config".into(), "--tools".into(), "".into()]);
    } else {
        // These tools wait for an answer in Claude's own terminal UI, which the
        // Host never shows. Questions go through the Host's AskUserQuestion tool.
        args.extend([
            "--disallowedTools".into(),
            "AskUserQuestion,EnterPlanMode,ExitPlanMode".into(),
        ]);
    }
    if !appends_system_prompt(user_args) {
        args.extend(["--append-system-prompt".into(), TURN_END_NOTE.into()]);
    }
    args
}

#[expect(
    clippy::too_many_arguments,
    reason = "one terminal owns the native session, tool bridge and active user input"
)]
pub(in crate::executor::external) async fn execute(
    config: &NativeCommand,
    cwd: &str,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    stop: CancellationToken,
    steering: &mut steering::Steering,
    owner: maka_process::isolated::TaskOwner,
) -> Result<Outcome, Error> {
    let observation = journal.observation();
    let resume = journal.native_session().is_some();
    let session = journal
        .native_session()
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let prepared = async {
        let cwd_path = tokio::fs::canonicalize(cwd)
            .await
            .map_err(|error| Error::Provider(error.to_string()))?;
        let policy_path = maka_sandbox::policy_path_from_resolved(&cwd_path)
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let cwd = policy_path
            .to_str()
            .ok_or_else(|| Error::Invalid("Claude cwd must be UTF-8".into()))?
            .to_owned();
        let status = bridge.directory().join("context.json");
        let mut cursor = Cursor::fence(transcript(config, &cwd, &session)?, resume).await?;
        cursor.status_path = Some(status.clone());
        let mcp_path = bridge.directory().join("mcp.json");
        tokio::fs::write(
            &mcp_path,
            serde_json::to_vec(&bridge.claude()).expect("MCP configuration is JSON"),
        )
        .await
        .map_err(|error| Error::Provider(format!("Claude MCP configuration failed: {error}")))?;
        let mut command = status_command(config, &cwd, &status).await?;
        let remote = request
            .get("remote")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        command.args(launch_args(
            &session,
            resume,
            &mcp_path,
            &config.args,
            remote,
        ));
        if let Some(model) = request["model"]
            .as_str()
            .filter(|model| *model != "default")
        {
            command.arg("--model").arg(model);
        }
        if let Some(effort) = request["effort"].as_str() {
            command.arg("--effort").arg(effort);
        }
        journal.opened(session.clone())?;
        Ok::<_, Error>((cwd, cursor, command))
    }
    .await;
    let (cwd, mut cursor, command) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let error = if stop.is_cancelled() {
                Error::Cancelled
            } else {
                error
            };
            return runtime::fail_without_launch(&observation, owner, error).await;
        }
    };
    let cwd = cwd.as_str();
    let mut ticket = observation
        .resources
        .reserve()
        .map_err(|_| Error::ObservationRetired)?;
    ticket.start();
    let process = match owner
        .spawn_pty(
            command,
            TerminalSize::new(120, 40).expect("fixed terminal dimensions"),
        )
        .await
    {
        Ok(process) => process,
        Err(maka_process::isolated::SpawnError::Closed(error)) => {
            ticket.complete(Ok(()));
            observation
                .binding
                .cleanup(OperationCleanup::Confirmed)
                .await?;
            return if stop.is_cancelled() {
                Err(Error::Cancelled)
            } else if observation.retired.is_cancelled() {
                Err(Error::ObservationRetired)
            } else {
                runtime::preparation_failure(runtime::isolation_error(error))
            };
        }
        Err(maka_process::isolated::SpawnError::Unconfirmed(failure)) => {
            ticket.unconfirmed(failure.to_string(), failure);
            return Err(Error::CleanupUnconfirmed);
        }
    };
    let maka_process::pipe::Spawned {
        mut child,
        mut stdin,
        mut stdout,
        mut stderr,
    } = process;
    let (screen_sender, mut screen) = tokio::sync::watch::channel(input::Screen::default());
    let terminal_done = CancellationToken::new();
    let settled = CancellationToken::new();
    let terminal = {
        let terminal_done = terminal_done.clone();
        tokio::spawn(async move {
            let result = async {
                let mut decoder = input::Decoder::default();
                let mut buffer = [0; 8192];
                loop {
                    let count = stdout.read(&mut buffer).await?;
                    if count == 0 {
                        return Ok::<_, std::io::Error>(());
                    }
                    screen_sender.send_modify(|screen| decoder.push(screen, &buffer[..count]));
                }
            }
            .await;
            terminal_done.cancel();
            (result, stdout)
        })
    };
    let physical = {
        let observation = observation.clone();
        let stop = stop.clone();
        let settled = settled.clone();
        tokio::spawn(async move {
            let process =
                runtime::settle_original_child(&mut child, &observation, &stop, &settled).await;
            if process.is_ok()
                && let Err(error) = observation
                    .binding
                    .cleanup(OperationCleanup::Confirmed)
                    .await
            {
                tracing::error!(%error, "Claude PTY cleanup ACK remains pending");
            }
            (process, child)
        })
    };
    let diagnostic =
        tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
    let mut start = Start::Interactive;
    let result = {
        let work = async {
            let prompt = input::text(runtime::string(request, "/message")?);
            let images = request["images"].as_array().expect("canonical images");
            let update = journal.instruction_update(request["instructions"].as_str());
            let input = if let Some(update) = update {
                let bootstrap = input::text(&runtime::bootstrap_message(&update.text));
                let sent = unless_stopped(
                    &stop,
                    input::submit(
                        &mut stdin,
                        &mut screen,
                        cwd,
                        &bootstrap,
                        &[],
                        &bridge,
                        &mut start,
                    ),
                )
                .await?;
                let outcome = observe(
                    &mut cursor,
                    &session,
                    &sent,
                    &BootstrapOutput(output.as_ref()),
                    &mut stdin,
                    &mut screen,
                    &mut start,
                    &stop,
                    None,
                )
                .await?;
                if !matches!(outcome, Outcome::Completed { .. }) {
                    return Ok(outcome);
                }
                journal.confirm_instructions(update).await?;
                unless_stopped(
                    &stop,
                    input::send(&mut stdin, &mut screen, &prompt, images, &mut start),
                )
                .await?
            } else {
                unless_stopped(
                    &stop,
                    input::submit(
                        &mut stdin,
                        &mut screen,
                        cwd,
                        &prompt,
                        images,
                        &bridge,
                        &mut start,
                    ),
                )
                .await?
            };
            observe(
                &mut cursor,
                &session,
                &input,
                output.as_ref(),
                &mut stdin,
                &mut screen,
                &mut start,
                &stop,
                Some((journal, steering)),
            )
            .await
        };
        // `work` answers the stop itself, between two outputs. Dropping it here
        // could leave an output recorded by the Host but not acknowledged to it.
        tokio::select! {
            biased;
            () = observation.retired.cancelled() => Err(Error::ObservationRetired),
            () = bridge.failed.cancelled() => Err(Error::Unknown),
            result = work => result,
            () = terminal_done.cancelled() => Err(Error::Unknown),
        }
    };
    let result = match result {
        Ok(outcome) => journal.closed(outcome.clone()).await.map(|()| outcome),
        Err(Error::Cancelled) if stop.is_cancelled() => {
            if start == Start::Submitted {
                let _ =
                    tokio::time::timeout(Duration::from_secs(1), input::write(&mut stdin, b"\x1b"))
                        .await;
            }
            let outcome = Outcome::Cancelled { reason: None };
            journal.closed(outcome.clone()).await.map(|()| outcome)
        }
        Err(error) if start == Start::Interactive && !stop.is_cancelled() => {
            runtime::preparation_failure(error)
        }
        Err(error) => Err(error),
    };
    bridge.close_admission();
    settled.cancel();
    let (finished, finish) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        use maka_agent_ports::executor::RootSettlementOwner;
        let host = async {
            if let Err(error) = bridge.close().await {
                tracing::error!(%error, "Claude bridge settlement remains pending");
            }
            bridge.clone().original_root_cleanup_signal().await;
        };
        let (physical, terminal, diagnostic, ()) =
            tokio::join!(physical, terminal, diagnostic, host);
        let cleanup = match (&physical, &terminal, &diagnostic) {
            (Ok((Ok(()), _)), Ok((Ok(()), _)), Ok(Ok(_))) => Ok(()),
            _ => Err("Claude PTY cleanup could not be confirmed"),
        };
        match cleanup {
            Ok(()) => ticket.complete(Ok(())),
            Err(reason) => ticket.unconfirmed(
                reason.into(),
                (physical, terminal, diagnostic, stdin, bridge),
            ),
        }
        let _ = finished.send(cleanup);
    });
    if !matches!(
        tokio::time::timeout(Duration::from_secs(6), finish).await,
        Ok(Ok(Ok(())))
    ) {
        tracing::warn!("Claude PTY cleanup retained beyond the observer drain budget");
    }
    result
}

async fn status_command(
    config: &NativeCommand,
    cwd: &str,
    status: &Path,
) -> Result<maka_process::Command, Error> {
    // Claude accepts one --settings override. Preserve the other invocation settings.
    let mut config = config.clone();
    let mut settings = serde_json::Map::new();
    let mut args = std::mem::take(&mut config.args).into_iter();
    while let Some(arg) = args.next() {
        let value = if arg == "--settings" {
            args.next()
                .ok_or_else(|| Error::Invalid("Missing Claude --settings value".into()))?
        } else if let Some(value) = arg.strip_prefix("--settings=") {
            value.to_owned()
        } else {
            config.args.push(arg);
            continue;
        };
        let bytes = if value.trim_start().starts_with('{') {
            value.into_bytes()
        } else {
            tokio::fs::read(Path::new(cwd).join(value))
                .await
                .map_err(|e| Error::Provider(format!("Claude settings: {e}")))?
        };
        settings = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Invalid(format!("Claude settings: {e}")))?;
    }
    #[cfg(windows)]
    let capture = windows_status_line_command();
    #[cfg(not(windows))]
    let capture =
        r#"tmp="$MAKA_CLAUDE_STATUS.$$"; cat > "$tmp" && mv -f "$tmp" "$MAKA_CLAUDE_STATUS""#;
    settings.insert(
        "statusLine".into(),
        serde_json::json!({"type":"command","command":capture}),
    );
    let mut command = runtime::command(&config, cwd).await?;
    command
        .env("MAKA_CLAUDE_STATUS", status.as_os_str())
        .arg("--settings")
        .arg(Value::Object(settings).to_string());
    Ok(command)
}

/// Encodes the Windows `statusLine` PowerShell script as UTF-16LE Base64 for
/// `-EncodedCommand` so it executes identically under `cmd.exe` and Git Bash
/// without shell-quoting hazards. Copies raw stdin bytes directly instead of
/// setting `[Console]::InputEncoding` (`SetConsoleCP`), which would fail without
/// an attached console or mutate shared ConPTY state.
#[cfg(windows)]
fn windows_status_line_command() -> String {
    use base64::Engine;
    const SCRIPT: &str = concat!(
        "$ProgressPreference='SilentlyContinue';",
        "$p=$env:MAKA_CLAUDE_STATUS;",
        "if([string]::IsNullOrEmpty($p)){exit 0};",
        "$t=\"$p.$PID.tmp\";",
        "$i=[Console]::OpenStandardInput();",
        "$o=[System.IO.File]::Create($t);",
        "try{$i.CopyTo($o)}finally{$o.Dispose();$i.Dispose()};",
        "Move-Item -LiteralPath $t -Destination $p -Force"
    );
    let utf16le: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16le);
    format!("powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

async fn context_usage(path: &Path, session: &str, row: &Value) -> Option<Output> {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::debug!(%error, "Claude status line unavailable");
            }
            return None;
        }
    };
    let status: Value = serde_json::from_slice(&bytes).ok()?;
    if status["session_id"] != session {
        return None;
    }
    let context = &status["context_window"];
    let window = std::num::NonZeroU64::new(context["context_window_size"].as_u64()?)?;
    let usage = if let Some(usage) = row.pointer("/message/usage") {
        if status.pointer("/model/id")?.as_str()? != row.pointer("/message/model")?.as_str()? {
            return None;
        }
        usage
    } else {
        &context["current_usage"]
    };
    let used = usage["input_tokens"]
        .as_u64()?
        .checked_add(usage["cache_read_input_tokens"].as_u64().unwrap_or(0))?
        .checked_add(usage["cache_creation_input_tokens"].as_u64().unwrap_or(0))?;
    Some(Output::ContextUsage(
        maka_agent_facts::executor::ContextUsage {
            used,
            window,
            model: status
                .pointer("/model/id")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
    ))
}

fn command_env(config: &NativeCommand, key: &str) -> Option<String> {
    #[cfg(windows)]
    let from_config = config
        .env
        .iter()
        .rfind(|(existing, _)| existing.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.clone());
    #[cfg(not(windows))]
    let from_config = config.env.get(key).cloned();
    from_config
        .or_else(|| std::env::var(key).ok())
        .filter(|value| !value.is_empty())
}

fn transcript(config: &NativeCommand, cwd: &str, session: &str) -> Result<PathBuf, Error> {
    let root = configuration_directory(|key| command_env(config, key))?;
    // Native Claude encodes each non-ASCII-alphanumeric UTF-16 code unit as '-'.
    let project: String = cwd
        .encode_utf16()
        .map(|ch| {
            if ch <= 127 && (ch as u8).is_ascii_alphanumeric() {
                char::from(ch as u8)
            } else {
                '-'
            }
        })
        .collect();
    Ok(root
        .join("projects")
        .join(project)
        .join(format!("{session}.jsonl")))
}

fn configuration_directory(env: impl Fn(&str) -> Option<String>) -> Result<PathBuf, Error> {
    configuration_directory_with_fallback(env, cfg!(windows), || {
        #[cfg(windows)]
        {
            maka_sandbox::account_home().ok()
        }
        #[cfg(not(windows))]
        {
            None
        }
    })
}

fn configuration_directory_with_fallback(
    env: impl Fn(&str) -> Option<String>,
    windows: bool,
    account_home: impl FnOnce() -> Option<PathBuf>,
) -> Result<PathBuf, Error> {
    let non_empty = |key: &str| env(key).filter(|value| !value.is_empty());
    if let Some(dir) = non_empty("CLAUDE_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home = if windows {
        // Claude Code uses Node.js `os.homedir()` on Windows, which resolves
        // `USERPROFILE` (then the OS user profile directory) rather than `HOME`.
        non_empty("USERPROFILE")
            .map(PathBuf::from)
            .or_else(account_home)
            .or_else(|| non_empty("HOME").map(PathBuf::from))
    } else {
        non_empty("HOME")
            .or_else(|| non_empty("USERPROFILE"))
            .map(PathBuf::from)
    };
    home.map(|home| home.join(".claude"))
        .ok_or_else(|| Error::Invalid("Claude configuration directory is unavailable".into()))
}

struct Cursor {
    status_path: Option<PathBuf>,
    path: PathBuf,
    opened: Option<OpenedTranscript>,
}
struct OpenedTranscript {
    file: tokio::fs::File,
    identity: TranscriptIdentity,
    offset: u64,
    pending: Vec<u8>,
    scanned: usize,
}
#[cfg(unix)]
type TranscriptIdentity = (u64, u64);
#[cfg(windows)]
type TranscriptIdentity = (u64, [u8; 16]);

#[cfg(unix)]
fn transcript_identity(metadata: &std::fs::Metadata) -> TranscriptIdentity {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

async fn opened_identity(file: &tokio::fs::File) -> std::io::Result<TranscriptIdentity> {
    #[cfg(unix)]
    {
        Ok(transcript_identity(&file.metadata().await?))
    }
    #[cfg(windows)]
    {
        let file = file.try_clone().await?.into_std().await;
        tokio::task::spawn_blocking(move || {
            let info = maka_sandbox::windows::file_identity(&file)?;
            Ok((info.VolumeSerialNumber, info.FileId.Identifier))
        })
        .await
        .map_err(std::io::Error::other)?
    }
}

async fn named_transcript(path: &Path) -> std::io::Result<(TranscriptIdentity, u64)> {
    #[cfg(unix)]
    {
        let metadata = tokio::fs::metadata(path).await?;
        Ok((transcript_identity(&metadata), metadata.len()))
    }
    #[cfg(windows)]
    {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(path)?;
            let info = maka_sandbox::windows::file_identity(&file)?;
            Ok((
                (info.VolumeSerialNumber, info.FileId.Identifier),
                file.metadata()?.len(),
            ))
        })
        .await
        .map_err(std::io::Error::other)?
    }
}
impl Cursor {
    async fn fence(path: PathBuf, resume: bool) -> Result<Self, Error> {
        let opened = match tokio::fs::File::open(&path).await {
            Ok(mut file) => {
                let offset = file
                    .seek(std::io::SeekFrom::End(0))
                    .await
                    .map_err(|e| Error::Provider(e.to_string()))?;
                let identity = opened_identity(&file)
                    .await
                    .map_err(|e| Error::Provider(e.to_string()))?;
                Some(OpenedTranscript {
                    file,
                    identity,
                    offset,
                    pending: Vec::new(),
                    scanned: 0,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !resume => None,
            Err(error) => {
                return Err(Error::Invalid(format!(
                    "Claude original transcript unavailable: {error}"
                )));
            }
        };
        Ok(Self {
            path,
            opened,
            status_path: None,
        })
    }
    async fn next(&mut self) -> Result<Option<Value>, Error> {
        let (identity, length) = match named_transcript(&self.path).await {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.opened.is_none() => {
                return Ok(None);
            }
            Err(_) => return Err(Error::Invalid("Claude live transcript disappeared".into())),
        };
        let opened = match &mut self.opened {
            Some(opened) => {
                if identity != opened.identity {
                    return Err(Error::Invalid("Claude live transcript rotated".into()));
                }
                if length < opened.offset {
                    return Err(Error::Invalid("Claude live transcript truncated".into()));
                }
                opened
            }
            slot @ None => {
                let file = tokio::fs::File::open(&self.path)
                    .await
                    .map_err(|e| Error::Provider(e.to_string()))?;
                let identity = opened_identity(&file)
                    .await
                    .map_err(|e| Error::Provider(e.to_string()))?;
                slot.insert(OpenedTranscript {
                    file,
                    identity,
                    offset: 0,
                    pending: Vec::new(),
                    scanned: 0,
                })
            }
        };
        loop {
            if let Some(relative) = opened.pending[opened.scanned..]
                .iter()
                .position(|b| *b == b'\n')
            {
                let end = opened.scanned + relative;
                opened.scanned = 0;
                let line = opened.pending.drain(..=end).collect::<Vec<_>>();
                return runtime::parse_json(line, "complete Claude JSONL line")
                    .await
                    .map(Some);
            }
            opened.scanned = opened.pending.len();
            let mut bytes = [0u8; 8192];
            let count = opened
                .file
                .read(&mut bytes)
                .await
                .map_err(|e| Error::Provider(e.to_string()))?;
            if count == 0 {
                return Ok(None);
            }
            opened.offset += count as u64;
            opened.pending.extend_from_slice(&bytes[..count]);
            if opened.pending.len() > runtime::MAX_MESSAGE_BYTES {
                return Err(Error::Invalid(
                    "Claude live JSONL line exceeds 256 MiB".into(),
                ));
            }
        }
    }
}
struct BootstrapOutput<'a>(&'a dyn OutputSink);
impl OutputSink for BootstrapOutput<'_> {
    fn emit(&self, output: Output) -> BoxFuture<'_, Result<(), Error>> {
        match output {
            Output::MessageStart { .. }
            | Output::MessageEnd { .. }
            | Output::OutputDelta { .. }
            | Output::ThinkingDelta { .. }
            | Output::ContextUsage(_)
            | Output::TurnUsage { .. }
            | Output::SessionTitle { .. } => Box::pin(async { Ok(()) }),
            output => self.0.emit(output),
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "observations and additional input share the original PTY and invocation"
)]
async fn observe(
    cursor: &mut Cursor,
    session: &str,
    input: &input::Submitted,
    output: &dyn OutputSink,
    io: &mut (impl tokio::io::AsyncWrite + Unpin + Send),
    screen: &mut tokio::sync::watch::Receiver<input::Screen>,
    start: &mut Start,
    stop: &CancellationToken,
    task: Option<(&mut journal::ProtocolSession, &mut steering::Steering)>,
) -> Result<Outcome, Error> {
    let (mut journal, mut steering) = match task {
        Some((journal, steering)) => (Some(journal), Some(steering)),
        None => (None, None),
    };
    let status_path = cursor.status_path.clone();
    let mut last_context = None;
    let mut deadline = Some(input_deadline(&input.prompt));
    let mut turn = LiveTurn {
        session,
        input,
        admitted: false,
        pending: Default::default(),
        assistant: false,
        open_message: None,
        final_message_id: None,
        closed_message_ids: Default::default(),
        row_ids: Default::default(),
        host_tool_calls: Default::default(),
        api_failure: None,
        usage: Default::default(),
        duration_ms: 0,
        waits: Default::default(),
    };
    let result = async {
        loop {
            // Keep this future across ready/take/paste. Dropping Cursor::next after it
            // drained a large row would also discard its in-flight blocking JSON parse.
            let next = async {
                loop {
                    if let Some(row) = cursor.next().await? {
                        return Ok::<_, Error>(row);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::pin!(next);
            let row = loop {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err(Error::Cancelled),
                    row = &mut next => break row?,
                    ready = async {
                        match steering.as_deref_mut() {
                            Some(steering) => steering.ready().await,
                            None => std::future::pending().await,
                        }
                    }, if turn.admitted => {
                        ready?;
                    }
                    () = async {
                        match deadline {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        return Err(Error::Invalid(
                            "Claude native JSONL did not confirm prompt admission within the input budget".into(),
                        ));
                    }
                }
                // Commit only outside select: cancellation of ready cannot consume input.
                if let Some(steering) = steering.as_deref_mut()
                    && let Some(request) = steering.take().await?
                {
                    let images = request["images"]
                        .as_array()
                        .expect("canonical steering images");
                    let prompt = input::text(runtime::string(&request, "/message")?);
                    turn.pending.push_back(
                        unless_stopped(stop, input::send(io, screen, &prompt, images, start)).await?,
                    );
                }
            };
            if turn.admitted && row["isSidechain"] != true
                && (row["type"] == "assistant" || (row["type"] == "system" && last_context.is_none()))
                && let Some(path) = &status_path
                && let Some(context) = context_usage(path, session, &row).await
                && last_context.as_ref() != Some(&context)
            {
                output.emit(context.clone()).await?;
                last_context = Some(context);
            }
            let terminal = row["type"] == "system"
                && row["subtype"] == "turn_duration"
                && row.get("isSidechain").and_then(Value::as_bool) != Some(true);
            // A ready batch at the final native boundary still belongs to this PTY.
            // Take it before row() can settle; an empty take does not create a new turn.
            if terminal
                && turn.admitted
                && row.get("sessionId").and_then(Value::as_str) == Some(session)
                && turn.pending.is_empty()
                && let Some(steering) = steering.as_deref_mut()
                && let Some(request) = steering.take().await?
            {
                let images = request["images"]
                    .as_array()
                    .expect("canonical steering images");
                let prompt = input::text(runtime::string(&request, "/message")?);
                turn.pending.push_back(
                    unless_stopped(stop, input::send(io, screen, &prompt, images, start)).await?,
                );
            }
            let pending = turn.pending.len();
            let admitted = turn.admitted;
            if let Some(outcome) = turn.row(row, output).await? {
                return Ok(outcome);
            }
            if !admitted
                && turn.admitted
                && let Some(journal) = journal.take()
            {
                journal
                    .bind_task(NativeTask::ClaudePty {
                        session: session.into(),
                    })
                    .await?;
            }
            if (!admitted && turn.admitted) || turn.pending.len() < pending {
                // A native busy queue can wait on arbitrarily long running tools.
                deadline = None;
            }
            if terminal
                && turn.admitted
                && deadline.is_none()
                && let Some(input) = turn.pending.front()
            {
                // Once a native turn ends, the queued input must be admitted, not lost.
                deadline = Some(input_deadline(&input.prompt));
            }
        }
    }
    .await;
    // The Host accepts the end of a turn only when every message it saw start has ended.
    if matches!(result, Err(Error::Cancelled)) {
        turn.end_message(output).await?;
    }
    result
}
/// Terminal input publishes nothing to the Host, so a stop may end it at any point.
async fn unless_stopped<T>(
    stop: &CancellationToken,
    input: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(Error::Cancelled),
        result = input => result,
    }
}
fn input_deadline(prompt: &str) -> tokio::time::Instant {
    tokio::time::Instant::now()
        + runtime::SETUP_TIMEOUT
        + Duration::from_secs(prompt.len() as u64 / (32 * 1024))
}
/// Claude Code may insert one ASCII space after the last image marker, even
/// before a pasted-content tag. Other whitespace belongs to the prompt.
fn matches_input(content: &Value, input: &input::Submitted) -> bool {
    let matches_prompt = |text: &str| text == input.prompt || matches_pasted(text, &input.prompt);
    content_text(content)
        .strip_prefix(input.markers.as_str())
        .is_some_and(|text| {
            matches_prompt(text)
                || (!input.markers.is_empty() && text.strip_prefix(' ').is_some_and(matches_prompt))
        })
        && content.as_array().map_or(input.images == 0, |blocks| {
            !blocks.iter().any(|b| b["type"] == "tool_result")
                && blocks.iter().filter(|b| b["type"] == "image").count() == input.images
        })
}
/// Claude ends the pasted text with a newline only when it has none, so the
/// record alone does not say whether the prompt ended with one.
fn matches_pasted(text: &str, prompt: &str) -> bool {
    let Some((id, body)) = text
        .trim_start_matches('\n')
        .strip_prefix("<pasted_content id=\"")
        .and_then(|rest| rest.split_once("\">\n"))
    else {
        return false;
    };
    let Some(rest) = body.strip_prefix(prompt) else {
        return false;
    };
    let rest = if prompt.ends_with('\n') {
        Some(rest)
    } else {
        rest.strip_prefix('\n')
    };
    !id.is_empty()
        && !id.contains(['"', '\n'])
        && rest.is_some_and(|rest| {
            rest.trim_end_matches('\n') == format!("</pasted_content id=\"{id}\">")
        })
}
/// The content of a row that records submitted input. Claude gives input that
/// arrives while it works to the running turn as a `queued_command` attachment
/// and writes no user row for it.
fn input_content(row: &Value) -> Option<&Value> {
    match row.get("type").and_then(Value::as_str)? {
        "user" => row.pointer("/message/content"),
        "attachment" if row["attachment"]["type"] == "queued_command" => {
            row.pointer("/attachment/prompt")
        }
        _ => None,
    }
}
struct LiveTurn<'a> {
    session: &'a str,
    input: &'a input::Submitted,
    admitted: bool,
    pending: std::collections::VecDeque<input::Submitted>,
    assistant: bool,
    open_message: Option<AssistantMessage>,
    final_message_id: Option<String>,
    closed_message_ids: std::collections::BTreeSet<String>,
    row_ids: std::collections::BTreeSet<String>,
    host_tool_calls: std::collections::BTreeSet<String>,
    api_failure: Option<String>,
    usage: BTreeMap<String, maka_agent_facts::model::ModelUsage>,
    duration_ms: u64,
    waits: crate::model_time::ToolIntervals,
}
struct AssistantMessage {
    id: String,
    has_body: bool,
    has_thinking: bool,
}
impl LiveTurn<'_> {
    async fn end_message(&mut self, output: &dyn OutputSink) -> Result<(), Error> {
        if let Some(message) = self.open_message.take() {
            output
                .emit(Output::MessageEnd {
                    message_id: message.id.clone(),
                })
                .await?;
            self.closed_message_ids.insert(message.id.clone());
            if message.has_body {
                self.final_message_id = Some(message.id);
            }
        }
        Ok(())
    }
    async fn row(&mut self, row: Value, output: &dyn OutputSink) -> Result<Option<Outcome>, Error> {
        if row
            .get("sessionId")
            .and_then(Value::as_str)
            .is_some_and(|id| id != self.session)
        {
            return Err(Error::Invalid(
                "Claude live transcript session mismatch".into(),
            ));
        }
        let at = || {
            row["timestamp"]
                .as_str()?
                .parse::<jiff::Timestamp>()
                .ok()?
                .as_millisecond()
                .try_into()
                .ok()
        };
        let kind = row.get("type").and_then(Value::as_str).unwrap_or_default();
        if row.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        if !self.admitted {
            if kind == "user"
                && row
                    .pointer("/message/content")
                    .is_some_and(|v| matches_input(v, self.input))
            {
                if row.get("sessionId").and_then(Value::as_str) != Some(self.session) {
                    return Err(Error::Invalid(
                        "Claude prompt missing native session identity".into(),
                    ));
                }
                self.admitted = true;
            }
            return Ok(None);
        }
        if let Some(input) = self.pending.front()
            && input_content(&row).is_some_and(|v| matches_input(v, input))
        {
            if row.get("sessionId").and_then(Value::as_str) != Some(self.session) {
                return Err(Error::Invalid(
                    "Claude steering missing native session identity".into(),
                ));
            }
            self.end_message(output).await?;
            self.pending.pop_front();
            // A previous assistant cannot prove that this additional input was answered.
            self.assistant = false;
            return Ok(None);
        }
        if kind == "assistant" {
            if row.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
                self.api_failure.get_or_insert_with(|| {
                    format!(
                        "Claude API request failed: {}",
                        content_text(&row["message"]["content"])
                    )
                });
                self.assistant = true;
                return Ok(None);
            }
            let content = &row["message"]["content"];
            let row_id = runtime::string(&row, "/uuid")?;
            if !self.row_ids.insert(row_id.into()) {
                return Ok(None);
            }
            self.assistant = true;
            let id = runtime::string(&row, "/message/id")?;
            if let Some(usage) = row.pointer("/message/usage").and_then(Value::as_object) {
                let tokens = super::model_usage(usage);
                if tokens != Default::default() {
                    self.usage.insert(id.into(), tokens);
                }
            }
            if self
                .open_message
                .as_ref()
                .map(|message| message.id.as_str())
                != Some(id)
            {
                self.end_message(output).await?;
                if self.closed_message_ids.contains(id) {
                    return Ok(None);
                }
                output
                    .emit(Output::MessageStart {
                        message_id: id.into(),
                    })
                    .await?;
                self.open_message = Some(AssistantMessage {
                    id: id.into(),
                    has_body: false,
                    has_thinking: false,
                });
            }
            if let Some(blocks) = content.as_array() {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("server_tool_use") => self.waits.unmeasured_tool(),
                        Some("text") => {
                            let text = runtime::string(block, "/text")?;
                            if !text.is_empty() {
                                let message =
                                    self.open_message.as_mut().expect("started API message");
                                let emitted = if message.has_body {
                                    format!("\n\n{text}")
                                } else {
                                    text.into()
                                };
                                message.has_body = true;
                                output
                                    .emit(Output::OutputDelta {
                                        message_id: id.into(),
                                        text: emitted,
                                    })
                                    .await?;
                            }
                        }
                        Some("tool_use") => {
                            self.waits.start(runtime::string(block, "/id")?, at());
                            let name = runtime::string(block, "/name")?;
                            if matches!(name, "AskUserQuestion" | "EnterPlanMode" | "ExitPlanMode")
                            {
                                return Err(Error::Invalid("Claude requested unsupported interactive question or plan UI; use Host tools".into()));
                            }
                            if name.starts_with("mcp__maka__") {
                                self.host_tool_calls
                                    .insert(runtime::string(block, "/id")?.into());
                            } else {
                                output
                                    .emit(Output::ToolStart {
                                        tool_call_id: runtime::string(block, "/id")?.into(),
                                        name: name.into(),
                                        input: block.get("input").cloned().unwrap_or(Value::Null),
                                    })
                                    .await?;
                            }
                        }
                        Some("thinking") => {
                            if let Some(text) = block.get("thinking").and_then(Value::as_str)
                                && !text.is_empty()
                            {
                                let message =
                                    self.open_message.as_mut().expect("started API message");
                                let emitted = if message.has_thinking {
                                    format!("\n\n{text}")
                                } else {
                                    text.into()
                                };
                                message.has_thinking = true;
                                output
                                    .emit(Output::ThinkingDelta {
                                        message_id: id.into(),
                                        text: emitted,
                                    })
                                    .await?;
                            }
                        }
                        _ => {}
                    }
                }
            } else if let Some(text) = content.as_str()
                && !text.is_empty()
            {
                let message = self.open_message.as_mut().expect("started API message");
                let emitted = if message.has_body {
                    format!("\n\n{text}")
                } else {
                    text.into()
                };
                message.has_body = true;
                output
                    .emit(Output::OutputDelta {
                        message_id: id.into(),
                        text: emitted,
                    })
                    .await?;
            }
        } else if kind == "user" {
            if let Some(blocks) = row.pointer("/message/content").and_then(Value::as_array) {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        self.waits
                            .end(runtime::string(block, "/tool_use_id")?, at());
                        if self
                            .host_tool_calls
                            .contains(runtime::string(block, "/tool_use_id")?)
                        {
                            continue;
                        }
                        output
                            .emit(Output::ToolResult {
                                tool_call_id: runtime::string(block, "/tool_use_id")?.into(),
                                text: content_text(&block["content"]),
                                is_error: block.get("is_error").and_then(Value::as_bool)
                                    == Some(true),
                                details: None,
                            })
                            .await?;
                    }
                }
            }
        } else if kind == "system"
            && row.get("subtype").and_then(Value::as_str) == Some("turn_duration")
        {
            if row.get("sessionId").and_then(Value::as_str) != Some(self.session) {
                return Err(Error::Invalid(
                    "Claude terminal lacks native session identity".into(),
                ));
            }
            if self.api_failure.is_none() {
                self.end_message(output).await?;
            }
            if let Some(duration) = row["durationMs"].as_u64() {
                self.duration_ms = self.duration_ms.saturating_add(duration);
            } else {
                self.waits.unmeasured_tool();
            }
            // The old native turn can finish after the next input was journaled.
            // Neither an unconsumed input nor one without its own assistant may settle.
            if !self.pending.is_empty() || !self.assistant {
                return Ok(None);
            }
            if !self.usage.is_empty() || self.duration_ms != 0 {
                use maka_agent_facts::{executor::TurnUsage, model::ModelUsage};
                let sum = |get: fn(&ModelUsage) -> Option<u64>| {
                    let mut samples = self.usage.values();
                    let first = get(samples.next()?)?;
                    samples.try_fold(first, |total, next| total.checked_add(get(next)?))
                };
                output
                    .turn_usage(
                        TurnUsage {
                            tokens: ModelUsage {
                                input_tokens: sum(|usage| usage.input_tokens),
                                output_tokens: sum(|usage| usage.output_tokens),
                                cache_read_tokens: sum(|usage| usage.cache_read_tokens),
                                cache_write_tokens: sum(|usage| usage.cache_write_tokens),
                                reasoning_tokens: sum(|usage| usage.reasoning_tokens),
                            },
                            total_tokens: None,
                            duration_ms: (self.duration_ms != 0).then_some(self.duration_ms),
                        },
                        self.waits.model_ms(self.duration_ms),
                    )
                    .await?;
            }
            return Ok(Some(match self.api_failure.take() {
                Some(message) => Outcome::Failed {
                    message,
                    code: Some("native_api_failed".into()),
                    recoverable: false,
                },
                None => Outcome::Completed {
                    message_id: self.final_message_id.clone(),
                },
            }));
        }
        Ok(None)
    }
}

#[test]
fn image_separator_preserves_exact_prompt_matching() {
    use serde_json::json;

    let pasted =
        "[Image #1] \n\n<pasted_content id=\"0db2\">\na\nb\nc\nd\n</pasted_content id=\"0db2\">\n";
    for (text, prompt, expected) in [
        ("[Image #1]short", "short", true),
        ("[Image #1] short", "short", true),
        (pasted, "a\nb\nc\nd", true),
        ("[Image #1]  short", "  short", true),
        ("[Image #1]  short", " short", true),
        ("[Image #1]  short", "short", false),
        ("[Image #1]\tshort", "short", false),
        ("[Image #1] short ", "short", false),
        ("[Image #2] short", "short", false),
    ] {
        let input = input::Submitted {
            markers: "[Image #1]".into(),
            prompt: prompt.into(),
            images: 1,
        };
        let content = json!([{"type":"text","text":text},{"type":"image"}]);
        assert_eq!(matches_input(&content, &input), expected, "{text:?}");
    }
    let plain = input::Submitted {
        markers: String::new(),
        prompt: "short".into(),
        images: 0,
    };
    assert!(!matches_input(&json!(" short"), &plain));
}

#[cfg(test)]
mod config_dir_tests {
    use super::*;

    fn env_from<'a>(entries: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            entries
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn windows_prefers_userprofile_and_account_home_over_home_and_skips_empty_values() {
        let dir = configuration_directory_with_fallback(
            env_from(&[
                ("CLAUDE_CONFIG_DIR", ""),
                ("HOME", r"C:\msys64\home\alice"),
                ("USERPROFILE", r"C:\Users\Alice"),
            ]),
            true,
            || Some(PathBuf::from(r"C:\Users\AccountHome")),
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from(r"C:\Users\Alice").join(".claude"));

        let fallback = configuration_directory_with_fallback(
            env_from(&[("HOME", r"C:\msys64\home\alice"), ("USERPROFILE", "")]),
            true,
            || Some(PathBuf::from(r"C:\Users\AccountHome")),
        )
        .unwrap();
        assert_eq!(
            fallback,
            PathBuf::from(r"C:\Users\AccountHome").join(".claude")
        );

        let explicit = configuration_directory_with_fallback(
            env_from(&[
                ("CLAUDE_CONFIG_DIR", r"D:\custom-claude"),
                ("USERPROFILE", r"C:\Users\Alice"),
            ]),
            true,
            || None,
        )
        .unwrap();
        assert_eq!(explicit, PathBuf::from(r"D:\custom-claude"));
    }

    #[test]
    fn unix_uses_non_empty_home_and_config_dir() {
        let dir = configuration_directory_with_fallback(
            env_from(&[("CLAUDE_CONFIG_DIR", ""), ("HOME", "/home/alice")]),
            false,
            || None,
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from("/home/alice").join(".claude"));

        let fallback = configuration_directory_with_fallback(
            env_from(&[("HOME", ""), ("USERPROFILE", "/fallback/profile")]),
            false,
            || None,
        )
        .unwrap();
        assert_eq!(fallback, PathBuf::from("/fallback/profile").join(".claude"));

        let empty =
            configuration_directory_with_fallback(env_from(&[("HOME", "")]), false, || None);
        assert!(empty.is_err());
    }

    #[cfg(windows)]
    #[test]
    fn command_env_matches_windows_keys_case_insensitively_and_ignores_empty_override() {
        use std::collections::BTreeMap;

        let mut env = BTreeMap::new();
        env.insert("USERPROFILE".to_owned(), r"C:\Users\Earlier".to_owned());
        env.insert("userprofile".to_owned(), r"C:\Users\LastWins".to_owned());
        env.insert("CLAUDE_CONFIG_DIR".to_owned(), r"D:\Earlier".to_owned());
        env.insert("claude_config_dir".to_owned(), String::new());
        let command = NativeCommand {
            executable: "claude.exe".to_owned(),
            args: Vec::new(),
            env,
        };
        assert_eq!(
            command_env(&command, "USERPROFILE").as_deref(),
            Some(r"C:\Users\LastWins")
        );
        assert_eq!(command_env(&command, "CLAUDE_CONFIG_DIR"), None);

        let mut env2 = BTreeMap::new();
        env2.insert("CLAUDE_CONFIG_DIR".to_owned(), String::new());
        env2.insert("claude_config_dir".to_owned(), r"D:\LastWins".to_owned());
        let command2 = NativeCommand {
            executable: "claude.exe".to_owned(),
            args: Vec::new(),
            env: env2,
        };
        assert_eq!(
            command_env(&command2, "CLAUDE_CONFIG_DIR").as_deref(),
            Some(r"D:\LastWins")
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command as StdCommand, Stdio};

    #[tokio::test]
    async fn status_line_command_executes_under_cmd_and_writes_utf8_context_usage() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let cmdline = windows_status_line_command();
        assert!(!cmdline.contains(['\'', '"', '$', '%', ';']));

        let dir = tempfile::tempdir().unwrap();
        let status_path = dir.path().join("status [1].json");
        let payload = serde_json::json!({
            "session_id": "sess-中文-1",
            "cwd": "C:\\Users\\测试\\项目",
            "model": {"id": "claude-sonnet-4-6"},
            "context_window": {
                "context_window_size": 200_000,
                "current_usage": {
                    "input_tokens": 1200,
                    "cache_read_input_tokens": 300,
                    "cache_creation_input_tokens": 50
                }
            }
        });

        let mut child = StdCommand::new("cmd.exe")
            .args(["/d", "/c", &cmdline])
            .creation_flags(CREATE_NO_WINDOW)
            .env("MAKA_CLAUDE_STATUS", &status_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stdout.is_empty(),
            "statusLine should produce no stdout"
        );
        assert!(
            output.stderr.is_empty(),
            "statusLine should produce no stderr: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );

        let raw = std::fs::read(&status_path).unwrap();
        assert_eq!(raw, payload.to_string().as_bytes());

        let row = serde_json::json!({"type": "system"});
        let usage = context_usage(&status_path, "sess-中文-1", &row)
            .await
            .expect("context_usage must parse written status file");
        assert_eq!(
            usage,
            Output::ContextUsage(maka_agent_facts::executor::ContextUsage {
                used: 1550,
                window: std::num::NonZeroU64::new(200_000).unwrap(),
                model: Some("claude-sonnet-4-6".to_owned()),
            })
        );

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("status [1].json")]);
    }
}
