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

//! Discover and admit local callers while the trusted CLI owns Host startup.
use super::{
    Client,
    discovery::{self, Discovery},
};
use crate::application::{
    Result,
    transport::{HostEndpoint, wire},
};
use crate::ipc;
use maka_event_log::root::RootNamespaces;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStderr, ChildStdin, Command},
    task::JoinHandle,
};
use uuid::Uuid;

/// Whether a State Root ID has its canonical lowercase hexadecimal representation.
pub fn valid_root_id(root_id: &str) -> bool {
    root_id.len() == 64
        && root_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub root: PathBuf,
    pub state_domain: Option<String>,
    pub deployment: Uuid,
    pub endpoints: BTreeMap<String, HostEndpoint>,
}
impl Request {
    pub fn validate(&self) -> Result<()> {
        if !self.root.is_absolute()
            || self.deployment.is_nil()
            || self
                .state_domain
                .as_ref()
                .is_some_and(|domain| !valid_root_id(domain))
            || self.endpoints.is_empty()
        {
            return Err("invalid local Host startup selection".into());
        }
        for (name, endpoint) in &self.endpoints {
            if name.is_empty() {
                return Err("invalid Host endpoint name".into());
            }
            endpoint.validate()?;
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub root_id: String,
    pub epoch: Uuid,
}
/// Discover or start the explicitly selected Host and admit an owned caller.
/// `executable` must be an absolute path to the trusted CLI launcher. Startup
/// uses the current account's Root namespaces and never installs or repairs it.
/// Endpoint/native selections prepare startup; a live Host retains its published
/// catalogue and grants.
/// Close the returned Client to detach without cancelling accepted work.
/// Reconnecting never retries an unconfirmed mutation or confirms its cleanup.
pub async fn connect(executable: &Path, request: Request) -> Result<Client> {
    connect_target(executable, Target::Configured(&request)).await
}

/// Connect to a Root's live Host, or ask the trusted CLI to initialize/start it
/// under the existing deployment policy. The Root path must be absolute.
pub async fn connect_root(executable: &Path, root: &Path) -> Result<Client> {
    connect_target(executable, Target::Root(root)).await
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Configured(&'a Request),
    Root(&'a Path),
}

impl<'a> Target<'a> {
    fn root(self) -> &'a Path {
        match self {
            Self::Configured(request) => &request.root,
            Self::Root(root) => root,
        }
    }

    fn request(self) -> Option<&'a Request> {
        match self {
            Self::Configured(request) => Some(request),
            Self::Root(_) => None,
        }
    }
}

const STARTUP_STALL_TIMEOUT: Duration = Duration::from_secs(40);
const MIGRATION_POLL_INTERVAL: Duration = Duration::from_millis(500);

async fn wait_with_migration_liveness<T, F>(
    root: &Path,
    stall_timeout: Duration,
    poll_interval: Duration,
    future: F,
) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    tokio::pin!(future);
    let mut deadline = tokio::time::Instant::now() + stall_timeout;
    loop {
        let wake = deadline.min(tokio::time::Instant::now() + poll_interval);
        tokio::select! {
            result = &mut future => return result,
            _ = tokio::time::sleep_until(wake) => {
                if maka_event_log::migration_status::StartupMigrationStatus::read_active(root).is_some() {
                    deadline = tokio::time::Instant::now() + stall_timeout;
                } else if tokio::time::Instant::now() >= deadline {
                    return Err("local Host connection/startup deadline elapsed".into());
                }
            }
        }
    }
}

async fn connect_target(executable: &Path, target: Target<'_>) -> Result<Client> {
    let root = target.root().to_path_buf();
    wait_with_migration_liveness(
        &root,
        STARTUP_STALL_TIMEOUT,
        MIGRATION_POLL_INTERVAL,
        async {
            let namespaces =
                RootNamespaces::for_current_account().map_err(|error| error.to_string())?;
            let prepared = prepare_target(executable, target, &namespaces).await?;
            let client = Client::connect(
                &prepared.discovery.endpoint,
                Some(prepared.discovery.host_epoch),
            )
            .await?;
            if client.source() != &prepared.discovery.source {
                return Err("local Host source changed during admission".into());
            }
            drop(prepared);
            Ok(client)
        },
    )
    .await
}

pub struct Prepared {
    discovery: Discovery,
    _startup: Anchor,
}

impl Prepared {
    pub fn discovery(&self) -> &Discovery {
        &self.discovery
    }
}

/// Retains startup residency until the caller's actual session is admitted.
pub async fn prepare(
    executable: &Path,
    request: &Request,
    namespaces: &RootNamespaces,
) -> Result<Prepared> {
    prepare_target(executable, Target::Configured(request), namespaces).await
}

async fn prepare_target(
    executable: &Path,
    target: Target<'_>,
    namespaces: &RootNamespaces,
) -> Result<Prepared> {
    if let Some(request) = target.request() {
        request.validate()?;
        wire::encode_bounded(request, usize::MAX)?;
    } else if !target.root().is_absolute() {
        return Err("local Host startup root must be absolute".into());
    }
    if !executable.is_absolute() {
        return Err("local Host startup executable must be absolute".into());
    }
    // The launcher owns update and retirement policy even when a Host is live.
    let (startup, ready) = launch(executable, target).await?;
    let discovered = discover(target.root(), namespaces)
        .await
        .map_err(|error| error.to_string())?;
    check_selection(&discovered, target)?;
    let stream = ipc::connect(&discovered.endpoint)
        .await
        .map_err(|error| error.to_string())?;
    let status = Client::status_stream(stream, Some(discovered.host_epoch)).await?;
    discovered
        .verify(&status)
        .map_err(|error| error.to_string())?;
    if discovered.host_epoch != ready.epoch || discovered.root_id != ready.root_id {
        return Err("local Host identity changed during startup".into());
    }
    Ok(Prepared {
        discovery: discovered,
        _startup: startup,
    })
}

fn check_selection(discovered: &Discovery, target: Target<'_>) -> Result<()> {
    if let Some(request) = target.request()
        && (discovered.source.deployment != request.deployment
            || request
                .state_domain
                .as_ref()
                .is_some_and(|expected| *expected != discovered.root_id))
    {
        return Err("discovered Host differs from its configured deployment or State Root".into());
    }
    Ok(())
}

async fn discover(root: &Path, namespaces: &RootNamespaces) -> std::io::Result<Discovery> {
    let root = root.to_owned();
    let namespaces = namespaces.clone();
    tokio::task::spawn_blocking(move || discovery::read_with_namespaces(&root, &namespaces))
        .await
        .map_err(std::io::Error::other)?
}

const MAX_STARTUP_STDERR_BYTES: usize = 8 * 1024;
const STDERR_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct BoundedStderr {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl BoundedStderr {
    fn push(&mut self, chunk: &[u8]) {
        if chunk.len() >= MAX_STARTUP_STDERR_BYTES {
            self.bytes.clear();
            self.bytes
                .extend(&chunk[chunk.len() - MAX_STARTUP_STDERR_BYTES..]);
            self.truncated = true;
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(chunk.len())
            .saturating_sub(MAX_STARTUP_STDERR_BYTES);
        if overflow > 0 {
            self.bytes.drain(..overflow);
            self.truncated = true;
        }
        self.bytes.extend(chunk);
    }

    fn render_trimmed(&self) -> String {
        let mut bytes: Vec<u8> = self.bytes.iter().copied().collect();
        if self.truncated {
            let first_char_boundary = bytes
                .iter()
                .position(|byte| (byte & 0xC0) != 0x80)
                .unwrap_or(bytes.len());
            bytes.drain(..first_char_boundary);
        }
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }
}

struct StderrCollector {
    buffer: Arc<Mutex<BoundedStderr>>,
    task: JoinHandle<()>,
}

impl StderrCollector {
    fn spawn(mut stderr: ChildStderr) -> Self {
        let buffer = Arc::new(Mutex::new(BoundedStderr::default()));
        let sink = buffer.clone();
        // Continuously drain stderr into a bounded tail so a chatty helper never fills
        // the OS pipe buffer and deadlocks while stdout awaits Ready.
        let task = tokio::spawn(async move {
            let mut chunk = [0u8; 1024];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => sink.lock().unwrap().push(&chunk[..read]),
                }
            }
        });
        Self { buffer, task }
    }

    async fn finish_trimmed(mut self) -> String {
        if tokio::time::timeout(STDERR_DRAIN_TIMEOUT, &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
        }
        self.buffer.lock().unwrap().render_trimmed()
    }
}

fn attach_stderr(error: String, stderr: String) -> String {
    if stderr.is_empty() {
        error
    } else {
        format!("{error}: {stderr}")
    }
}

/// Owns only a finite helper's startup pipe, never a Host process or UI calls.
struct Anchor {
    _child: Child,
    _input: ChildStdin,
    _stderr: StderrCollector,
}

async fn launch(executable: &Path, target: Target<'_>) -> Result<(Anchor, Ready)> {
    let mut command = Command::new(executable);
    command.args(["host", "ensure"]);
    if let Target::Root(root) = target {
        command.arg("--root").arg(root);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    launch_command(command, target).await
}

async fn launch_command(mut command: Command, target: Target<'_>) -> Result<(Anchor, Ready)> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("local Host startup helper: {error}"))?;
    let mut input = child.stdin.take().expect("piped startup input");
    let output = child.stdout.take().expect("piped startup output");
    let stderr = StderrCollector::spawn(child.stderr.take().expect("piped startup stderr"));
    if let Some(request) = target.request()
        && let Err(error) = wire::write(&mut input, request).await
    {
        drop(input);
        return Err(attach_stderr(error, stderr.finish_trimmed().await));
    }
    let ready: Ready = match wire::Reader::new(output).read_bounded(4096).await {
        Ok(ready) => ready,
        Err(error) => {
            drop(input);
            return Err(attach_stderr(error, stderr.finish_trimmed().await));
        }
    };
    if !valid_root_id(&ready.root_id)
        || ready.epoch.is_nil()
        || target
            .request()
            .and_then(|request| request.state_domain.as_ref())
            .is_some_and(|expected| *expected != ready.root_id)
    {
        drop(input);
        return Err(attach_stderr(
            "local Host startup returned a foreign identity".into(),
            stderr.finish_trimmed().await,
        ));
    }
    Ok((
        Anchor {
            _child: child,
            _input: input,
            _stderr: stderr,
        },
        ready,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_event_log::migration_status::StartupMigrationStatus;

    #[tokio::test]
    async fn startup_timeout_extends_while_migration_is_active_and_fires_when_idle() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Without an active migration status file, stall timeout fires promptly.
        let err = wait_with_migration_liveness(
            dir.path(),
            Duration::from_millis(60),
            Duration::from_millis(15),
            async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok::<(), String>(())
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("deadline elapsed"), "{err}");

        // 2. While a live PID publishes StartupMigrationStatus, startup does not time out.
        let status_path = StartupMigrationStatus::path_for_root(dir.path());
        let active = StartupMigrationStatus {
            pid: std::process::id(),
            completed: 1,
            total: 5,
            version: 89,
            description: "compress recall".into(),
            started_at_ms: 1,
            updated_at_ms: 1,
        };
        std::fs::write(&status_path, serde_json::to_vec(&active).unwrap()).unwrap();
        let value = wait_with_migration_liveness(
            dir.path(),
            Duration::from_millis(50),
            Duration::from_millis(15),
            async {
                tokio::time::sleep(Duration::from_millis(140)).await;
                Ok::<_, String>(42u32)
            },
        )
        .await
        .unwrap();
        assert_eq!(value, 42);
        let _ = std::fs::remove_file(&status_path);
    }

    #[tokio::test]
    async fn launch_command_includes_bounded_stderr_when_ready_frame_hits_eof() {
        let dir = tempfile::tempdir().unwrap();
        let command = {
            #[cfg(unix)]
            {
                let mut cmd = Command::new("/bin/sh");
                cmd.args([
                    "-c",
                    r#"s='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; printf '%s
plugin stage-browser: invalid type: map, expected a sequence
' "$s" >&2; exit 1"#,
                ]);
                cmd
            }
            #[cfg(windows)]
            {
                let mut cmd = Command::new("cmd.exe");
                cmd.args([
                    "/d",
                    "/c",
                    "echo plugin stage-browser: invalid type: map, expected a sequence 1>&2 & exit /b 1",
                ]);
                cmd
            }
        };

        let err = tokio::time::timeout(
            Duration::from_secs(5),
            launch_command(command, Target::Root(dir.path())),
        )
        .await
        .expect("draining large stderr must not deadlock child")
        .err()
        .expect("helper exiting without Ready frame must fail");

        assert!(
            err.contains("Application channel ended before a complete frame"),
            "missing EOF error context: {err}"
        );
        assert!(
            err.contains("plugin stage-browser: invalid type: map, expected a sequence"),
            "missing surfaced stderr diagnostic: {err}"
        );
        assert!(
            err.len() <= MAX_STARTUP_STDERR_BYTES + 256,
            "stderr tail must stay bounded, got {} bytes",
            err.len()
        );
    }
}
