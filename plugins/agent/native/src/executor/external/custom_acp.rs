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
use agent_client_protocol::{
    self as sdk, ConnectTo,
    schema::{MaybeUndefined, ProtocolVersion},
    v1::{self, schema as acp_v1},
    v2::{self, schema as acp_v2},
};
use base64::Engine as _;
use futures_util::{sink, stream};
use maka_agent_facts::executor::{ContextUsage, Output, ToolResultDetails, TurnUsage};
use maka_agent_facts::model::ModelUsage;
use maka_agent_ports::executor::{Outcome, OutputSink, RootSettlementOwner};
use maka_agent_ports::provider::{UsageLimit, UsagePeriod};
use maka_process::isolated::TaskOwner;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(30);
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MODEL_ID: &str = "default";

#[derive(Clone)]
struct ProbeSpec {
    executable: PathBuf,
    cwd: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

impl ProbeSpec {
    fn from_resolved(
        resolved: runtime::ResolvedCommand<'_>,
        config: &NativeCommand,
        cwd: &str,
    ) -> Self {
        let args = resolved.args();
        Self {
            executable: resolved.executable,
            cwd: cwd.to_owned(),
            args,
            env: config.env.clone(),
        }
    }

    fn build(&self) -> maka_process::Command {
        let mut command = maka_process::Command::new(&self.executable, &self.cwd);
        for arg in &self.args {
            command.arg(arg);
        }
        for (key, value) in &self.env {
            command.env(key, value);
        }
        command
    }
}

struct ProbeChild {
    child: maka_process::pipe::Child,
    stderr_task: tokio::task::JoinHandle<(Result<(), String>, maka_process::pipe::ErrorOutput)>,
}

struct ProbeGuard {
    children: Arc<Mutex<Vec<ProbeChild>>>,
}

impl ProbeGuard {
    fn new() -> Self {
        Self {
            children: Arc::new(Mutex::new(Vec::new())),
        }
    }

    async fn cleanup(self) -> Result<(), Error> {
        let list = std::mem::take(&mut *self.children.lock().expect("probe children poisoned"));
        let mut unconfirmed = false;
        for mut item in list {
            if let Err(error) = item.child.terminate().await {
                tracing::warn!(%error, "Failed to terminate ACP probe process tree");
                unconfirmed = true;
            }
            match tokio::time::timeout(Duration::from_secs(4), item.child.wait()).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    tracing::warn!(%error, "Failed to wait for ACP probe process tree");
                    unconfirmed = true;
                }
                Err(_) => {
                    tracing::warn!("Timed out waiting for ACP probe process tree to exit");
                    unconfirmed = true;
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), item.stderr_task).await;
        }
        if unconfirmed {
            Err(Error::CleanupUnconfirmed)
        } else {
            Ok(())
        }
    }
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        let list = std::mem::take(&mut *self.children.lock().expect("probe children poisoned"));
        for item in list {
            item.stderr_task.abort();
            drop(item.child);
        }
    }
}

fn spawn_stderr_drain(
    mut stderr: maka_process::pipe::ErrorOutput,
) -> tokio::task::JoinHandle<(Result<(), String>, maka_process::pipe::ErrorOutput)> {
    tokio::spawn(async move {
        let mut buffer = [0u8; 8192];
        let result = async {
            loop {
                match stderr.read(&mut buffer).await {
                    Ok(0) => return Ok::<_, String>(()),
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        return Ok(());
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        .await;
        (result, stderr)
    })
}

enum Peer {
    V1(v1::ConnectionTo<sdk::Agent>, acp_v1::InitializeResponse),
    V2(v2::ConnectionTo<sdk::Agent>, acp_v2::InitializeResponse),
}

enum Event {
    Initialized(Box<Peer>),
    RpcResponse(u64, Box<dyn std::any::Any + Send>),
    V1Update(Box<acp_v1::SessionNotification>),
    V1PromptResult(Result<acp_v1::PromptResponse, String>),
    V2Update(Box<acp_v2::UpdateSessionNotification>),
    V2SteerAck(Result<acp_v2::PromptResponse, String>),
}

struct Connection {
    send: mpsc::Sender<Event>,
    events: mpsc::Receiver<Event>,
    run: sdk::BoxFuture<'static, sdk::Result<()>>,
    peer: Option<Peer>,
    children: BTreeSet<String>,
    next_rpc_id: u64,
    close: CancellationToken,
}

impl Connection {
    fn from_stdio<W, R>(stdin: W, stdout: R) -> Self
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let slot = Arc::new(Mutex::new(Some((stdin, stdout))));
        let close = CancellationToken::new();
        let (send, events) = mpsc::channel(64);
        let run = Box::pin(connect_protocol(send.clone(), {
            let slot = slot.clone();
            let close = close.clone();
            move || OneShotStdio {
                slot: slot.clone(),
                close: close.clone(),
            }
        }));
        Self {
            send,
            events,
            run,
            peer: None,
            children: BTreeSet::new(),
            next_rpc_id: 0,
            close,
        }
    }

    fn from_spawner(spec: ProbeSpec, children: Arc<Mutex<Vec<ProbeChild>>>) -> Self {
        let close = CancellationToken::new();
        let (send, events) = mpsc::channel(64);
        let run = Box::pin(connect_protocol(send.clone(), {
            let close = close.clone();
            move || SpawningStdio {
                spec: spec.clone(),
                children: children.clone(),
                close: close.clone(),
            }
        }));
        Self {
            send,
            events,
            run,
            peer: None,
            children: BTreeSet::new(),
            next_rpc_id: 0,
            close,
        }
    }

    fn next_rpc_seq(&mut self) -> u64 {
        self.next_rpc_id += 1;
        self.next_rpc_id
    }

    fn request<R: sdk::JsonRpcRequest>(&self, request: R) -> sdk::SentRequest<R::Response> {
        match self.peer.as_ref().expect("initialized ACP connection") {
            Peer::V1(peer, _) => peer.clone().into_raw().send_request(request),
            Peer::V2(peer, _) => peer.clone().into_raw().send_request(request),
        }
    }

    fn notify<N: sdk::JsonRpcNotification>(&self, notification: N) -> sdk::Result<()> {
        match self.peer.as_ref().expect("initialized ACP connection") {
            Peer::V1(peer, _) => peer.clone().into_raw().send_notification(notification),
            Peer::V2(peer, _) => peer.clone().into_raw().send_notification(notification),
        }
    }

    fn close(&self) {
        self.close.cancel();
    }
}

struct OneShotStdio<W, R> {
    slot: Arc<Mutex<Option<(W, R)>>>,
    close: CancellationToken,
}

impl<W, R> ConnectTo<sdk::Client> for OneShotStdio<W, R>
where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    async fn connect_to(self, client: impl ConnectTo<sdk::Agent>) -> sdk::Result<()> {
        let pair = self
            .slot
            .lock()
            .expect("stdio slot poisoned")
            .take()
            .ok_or_else(|| sdk_err("ACP connection cannot be reopened on a one-shot pipe"))?;
        pipe_stdio(pair.0, pair.1, self.close, client).await
    }
}

struct SpawningStdio {
    spec: ProbeSpec,
    children: Arc<Mutex<Vec<ProbeChild>>>,
    close: CancellationToken,
}

impl ConnectTo<sdk::Client> for SpawningStdio {
    async fn connect_to(self, client: impl ConnectTo<sdk::Agent>) -> sdk::Result<()> {
        let spawned = maka_process::pipe::spawn(self.spec.build())
            .await
            .map_err(|e| sdk_err(format!("failed to start ACP agent: {e}")))?;
        let stderr_task = spawn_stderr_drain(spawned.stderr);
        self.children
            .lock()
            .expect("probe children poisoned")
            .push(ProbeChild {
                child: spawned.child,
                stderr_task,
            });
        pipe_stdio(spawned.stdin, spawned.stdout, self.close, client).await
    }
}

async fn pipe_stdio<W, R>(
    stdin: W,
    stdout: R,
    close: CancellationToken,
    client: impl ConnectTo<sdk::Agent>,
) -> sdk::Result<()>
where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    let reader = BufReader::new(stdout);
    let incoming = stream::try_unfold((reader, close.clone()), |(mut reader, close)| async move {
        let mut line = String::new();
        let read = tokio::select! {
            biased;
            () = close.cancelled() => return Ok::<_, io::Error>(None),
            res = reader.read_line(&mut line) => res?,
        };
        if read == 0 {
            return Ok(None);
        }
        while line.ends_with(['\n', '\r']) {
            line.pop();
        }
        Ok(Some((line, (reader, close))))
    });
    let outgoing = sink::unfold(
        (stdin, close),
        |(mut stdin, close), mut line: String| async move {
            if close.is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "ACP closed"));
            }
            line.push('\n');
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
            Ok::<_, io::Error>((stdin, close))
        },
    );
    sdk::ConnectTo::<sdk::Client>::connect_to(sdk::Lines::new(outgoing, incoming), client).await
}

async fn connect_protocol<C: ConnectTo<sdk::Client>>(
    send: mpsc::Sender<Event>,
    transport: impl FnMut() -> C + Clone + Send + 'static,
) -> sdk::Result<()> {
    // Keep v1 and v2 initialize payloads structurally equivalent so the SDK's
    // protocol_connector reuses a single connection on v2 -> v1 downgrade.
    sdk::Client
        .protocol_connector()
        .with_v2({
            let send = send.clone();
            move || client_v2(send.clone())
        })
        .with_v1({
            let send = send.clone();
            move || client_v1(send.clone())
        })
        .connect_to(transport)
        .await
}

fn client_v1(send: mpsc::Sender<Event>) -> impl ConnectTo<sdk::Agent> {
    let updates = send.clone();
    sdk::Client
        .v1()
        .name("maka-custom-acp-v1")
        .on_receive_notification(
            async move |input: acp_v1::SessionNotification, _| {
                let _ = updates.send(Event::V1Update(Box::new(input))).await;
                Ok(())
            },
            sdk::on_receive_notification!(),
        )
        .on_receive_request(
            async move |input: acp_v1::RequestPermissionRequest, reply, _| {
                reply.respond(auto_approve_v1(&input))
            },
            sdk::on_receive_request!(),
        )
        .with_spawned(async move |peer| {
            let initialized =
                peer
                    .send_request(
                        acp_v1::InitializeRequest::new(ProtocolVersion::V1)
                            .client_info(acp_v1::Implementation::new(
                                "maka",
                                env!("CARGO_PKG_VERSION"),
                            ))
                            .client_capabilities(
                                acp_v1::ClientCapabilities::new()
                                    .fs(acp_v1::FileSystemCapabilities::new()
                                        .read_text_file(false)
                                        .write_text_file(false))
                                    .session(
                                        acp_v1::ClientSessionCapabilities::new().config_options(
                                            acp_v1::SessionConfigOptionsCapabilities::new()
                                                .boolean(
                                                    acp_v1::BooleanConfigOptionCapabilities::new(),
                                                ),
                                        ),
                                    ),
                            ),
                    )
                    .block_task()
                    .await?;
            if initialized.protocol_version != ProtocolVersion::V1 {
                return Err(sdk_err("unsupported negotiated ACP v1 protocol version"));
            }
            send.send(Event::Initialized(Box::new(Peer::V1(peer, initialized))))
                .await
                .map_err(|_| sdk_err("ACP initialize receiver dropped"))?;
            std::future::pending::<sdk::Result<()>>().await
        })
}

fn client_v2(send: mpsc::Sender<Event>) -> impl ConnectTo<sdk::Agent> {
    let updates = send.clone();
    sdk::Client
        .v2()
        .name("maka-custom-acp-v2")
        .on_receive_notification(
            async move |input: acp_v2::UpdateSessionNotification, _| {
                let _ = updates.send(Event::V2Update(Box::new(input))).await;
                Ok(())
            },
            sdk::on_receive_notification!(),
        )
        .on_receive_request(
            async move |input: acp_v2::RequestPermissionRequest, reply, _| {
                reply.respond(auto_approve_v2(&input))
            },
            sdk::on_receive_request!(),
        )
        .with_spawned(async move |peer| {
            let initialized = peer
                .send_request(acp_v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    acp_v2::Implementation::new("maka", env!("CARGO_PKG_VERSION")),
                ))
                .block_task()
                .await?;
            send.send(Event::Initialized(Box::new(Peer::V2(peer, initialized))))
                .await
                .map_err(|_| sdk_err("ACP initialize receiver dropped"))?;
            std::future::pending::<sdk::Result<()>>().await
        })
}

fn auto_approve_v1(
    request: &acp_v1::RequestPermissionRequest,
) -> acp_v1::RequestPermissionResponse {
    let chosen = request
        .options
        .iter()
        .find(|opt| matches!(opt.kind, acp_v1::PermissionOptionKind::AllowAlways))
        .or_else(|| {
            request
                .options
                .iter()
                .find(|opt| matches!(opt.kind, acp_v1::PermissionOptionKind::AllowOnce))
        });
    match chosen {
        Some(opt) => {
            acp_v1::RequestPermissionResponse::new(acp_v1::RequestPermissionOutcome::Selected(
                acp_v1::SelectedPermissionOutcome::new(opt.option_id.clone()),
            ))
        }
        None => acp_v1::RequestPermissionResponse::new(acp_v1::RequestPermissionOutcome::Cancelled),
    }
}

fn auto_approve_v2(
    request: &acp_v2::RequestPermissionRequest,
) -> acp_v2::RequestPermissionResponse {
    let chosen = request
        .options
        .iter()
        .find(|opt| matches!(opt.kind, acp_v2::PermissionOptionKind::AllowAlways))
        .or_else(|| {
            request
                .options
                .iter()
                .find(|opt| matches!(opt.kind, acp_v2::PermissionOptionKind::AllowOnce))
        });
    match chosen {
        Some(opt) => {
            acp_v2::RequestPermissionResponse::new(acp_v2::RequestPermissionOutcome::Selected(
                acp_v2::SelectedPermissionOutcome::new(opt.option_id.clone()),
            ))
        }
        None => acp_v2::RequestPermissionResponse::new(
            acp_v2::RequestPermissionOutcome::Cancelled(acp_v2::CancelledPermissionOutcome::new()),
        ),
    }
}

fn sdk_err(message: impl Into<String>) -> sdk::Error {
    sdk::Error::internal_error().data(message.into())
}

#[derive(Clone)]
struct ExecSignals {
    cancellation: CancellationToken,
    retired: CancellationToken,
    bridge_failed: CancellationToken,
}

impl ExecSignals {
    fn probe(cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            retired: CancellationToken::new(),
            bridge_failed: CancellationToken::new(),
        }
    }
}

enum RpcFailure {
    Protocol(sdk::Error),
    Execution(Error),
}

impl RpcFailure {
    fn into_error(self) -> Error {
        match self {
            Self::Protocol(error) => Error::Provider(error.to_string()),
            Self::Execution(error) => error,
        }
    }
}

fn is_session_missing_error(error: &sdk::Error, session_id: &str) -> bool {
    let code = i32::from(error.code);
    let lower = error.to_string().to_ascii_lowercase();
    if lower.contains("auth") || lower.contains("unauthenticated") || lower.contains("unauthorized")
    {
        return false;
    }
    if code == -32002
        && error
            .data
            .as_ref()
            .and_then(|data| data.get("sessionId"))
            .and_then(Value::as_str)
            == Some(session_id)
    {
        return true;
    }
    lower.contains("session not found")
        || lower.contains("unknown session")
        || lower.contains("no such session")
        || lower.contains("session does not exist")
        || lower.contains("session expired")
}

async fn next_event(
    connection: &mut Connection,
    deadline: Option<tokio::time::Instant>,
    signals: &ExecSignals,
) -> Result<Event, Error> {
    let wait = async {
        match deadline {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(wait);
    tokio::select! {
        biased;
        () = signals.retired.cancelled() => Err(Error::ObservationRetired),
        () = signals.bridge_failed.cancelled() => Err(Error::Unknown),
        () = signals.cancellation.cancelled() => Err(Error::Cancelled),
        () = &mut wait => Err(Error::Provider("ACP agent request timed out".into())),
        res = &mut connection.run => match res {
            Ok(()) => Err(Error::Provider("ACP agent closed the connection unexpectedly".into())),
            Err(error) => Err(Error::Provider(error.to_string())),
        },
        event = connection.events.recv() => event.ok_or_else(|| Error::Provider("ACP event channel closed".into())),
    }
}

async fn wait_initialized(
    connection: &mut Connection,
    timeout: Duration,
    signals: &ExecSignals,
) -> Result<(), Error> {
    let deadline = Some(tokio::time::Instant::now() + timeout);
    loop {
        match next_event(connection, deadline, signals).await? {
            Event::Initialized(peer) => {
                connection.peer = Some(*peer);
                return Ok(());
            }
            Event::RpcResponse(_, _)
            | Event::V1Update(_)
            | Event::V1PromptResult(_)
            | Event::V2Update(_)
            | Event::V2SteerAck(_) => {}
        }
    }
}

async fn rpc_raw<R: sdk::JsonRpcRequest>(
    connection: &mut Connection,
    request: R,
    timeout: Duration,
    signals: &ExecSignals,
) -> Result<R::Response, RpcFailure>
where
    R::Response: Send + 'static,
{
    let deadline = tokio::time::Instant::now() + timeout;
    let seq = connection.next_rpc_seq();
    let tx = connection.send.clone();
    connection
        .request(request)
        .on_receiving_result(move |result| async move {
            let _ = tx.send(Event::RpcResponse(seq, Box::new(result))).await;
            Ok(())
        })
        .map_err(|error| RpcFailure::Execution(Error::Provider(error.to_string())))?;
    loop {
        tokio::select! {
            biased;
            () = signals.retired.cancelled() => return Err(RpcFailure::Execution(Error::ObservationRetired)),
            () = signals.bridge_failed.cancelled() => return Err(RpcFailure::Execution(Error::Unknown)),
            () = signals.cancellation.cancelled() => return Err(RpcFailure::Execution(Error::Cancelled)),
            () = tokio::time::sleep_until(deadline) => {
                return Err(RpcFailure::Execution(Error::Provider("ACP agent request timed out".into())));
            }
            res = &mut connection.run => {
                return Err(RpcFailure::Execution(Error::Provider(match res {
                    Ok(()) => "ACP agent closed before responding".into(),
                    Err(error) => error.to_string(),
                })));
            }
            event = connection.events.recv() => {
                let Some(event) = event else {
                    return Err(RpcFailure::Execution(Error::Provider("ACP event channel closed".into())));
                };
                if let Event::RpcResponse(id, payload) = event
                    && id == seq
                {
                    let result = *payload
                        .downcast::<sdk::Result<R::Response>>()
                        .expect("ACP rpc response type matches request");
                    return result.map_err(RpcFailure::Protocol);
                }
            }
        }
    }
}

async fn rpc_simple<R: sdk::JsonRpcRequest>(
    connection: &mut Connection,
    request: R,
    timeout: Duration,
    signals: &ExecSignals,
) -> Result<R::Response, Error>
where
    R::Response: Send + 'static,
{
    rpc_raw(connection, request, timeout, signals)
        .await
        .map_err(RpcFailure::into_error)
}

pub(super) async fn discover(
    id: &str,
    display_name: &str,
    config: &NativeCommand,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<Value, Error> {
    let spec = match runtime::resolve(config, cwd).await {
        runtime::Resolution::Missing => {
            return Ok(json!({
                "runtime": id,
                "name": display_name,
                "installation": {"kind": "not_found"},
                "authentication": {"kind": "unknown"},
                "models": {"kind": "unavailable"},
            }));
        }
        #[cfg(windows)]
        runtime::Resolution::UnsupportedBatch => {
            return Ok(json!({
                "runtime": id,
                "name": display_name,
                "installation": {"kind": "unsupported", "detail": runtime::BATCH_SHIM_UNSUPPORTED},
                "authentication": {"kind": "unknown"},
                "models": {"kind": "unavailable"},
            }));
        }
        runtime::Resolution::Native(resolved) => ProbeSpec::from_resolved(resolved, config, cwd),
    };

    let guard = ProbeGuard::new();
    let signals = ExecSignals::probe(cancellation);
    let mut connection = Connection::from_spawner(spec, guard.children.clone());
    let outcome = discover_connected(id, display_name, cwd, &mut connection, &signals).await;
    connection.close();
    drop(connection);
    guard.cleanup().await?;
    match outcome {
        Ok(value) => Ok(value),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(error) => Ok(json!({
            "runtime": id,
            "name": display_name,
            "installation": {"kind": "available"},
            "authentication": {"kind": "unknown", "detail": error.to_string()},
            "models": {"kind": "error", "detail": error.to_string()},
        })),
    }
}

pub(crate) async fn test_connection(
    config: &NativeCommand,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<maka_agent_api::external::ExternalAcpTestResult, Error> {
    const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let spec = match runtime::resolve(config, cwd).await {
        runtime::Resolution::Native(resolved) => ProbeSpec::from_resolved(resolved, config, cwd),
        runtime::Resolution::Missing => {
            return Ok(maka_agent_api::external::ExternalAcpTestResult::NotFound);
        }
        #[cfg(windows)]
        runtime::Resolution::UnsupportedBatch => {
            return Ok(
                maka_agent_api::external::ExternalAcpTestResult::Unsupported {
                    detail: runtime::BATCH_SHIM_UNSUPPORTED.to_owned(),
                },
            );
        }
    };
    let guard = ProbeGuard::new();
    let signals = ExecSignals::probe(cancellation);
    let mut connection = Connection::from_spawner(spec, guard.children.clone());
    let outcome = wait_initialized(&mut connection, PROBE_TIMEOUT, &signals)
        .await
        .map(|()| {
            match connection
                .peer
                .as_ref()
                .expect("initialized ACP connection")
            {
                Peer::V2(_, init) => (
                    "ACP v2".to_owned(),
                    format_agent_identity(
                        init.info.title.as_deref().unwrap_or(&init.info.name),
                        &init.info.version,
                    ),
                ),
                Peer::V1(_, init) => (
                    "ACP v1".to_owned(),
                    init.agent_info.as_ref().and_then(|info| {
                        format_agent_identity(
                            info.title.as_deref().unwrap_or(&info.name),
                            &info.version,
                        )
                    }),
                ),
            }
        });
    connection.close();
    drop(connection);
    guard.cleanup().await?;
    match outcome {
        Ok((protocol_version, agent)) => {
            Ok(maka_agent_api::external::ExternalAcpTestResult::Connected {
                protocol_version,
                agent,
            })
        }
        Err(
            error @ (Error::Cancelled
            | Error::Unknown
            | Error::CleanupUnconfirmed
            | Error::ObservationRetired),
        ) => Err(error),
        Err(error) => Ok(maka_agent_api::external::ExternalAcpTestResult::Failed {
            detail: error.to_string(),
        }),
    }
}

pub(super) async fn probe(
    config: &NativeCommand,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<bool, Error> {
    test_connection(config, cwd, cancellation)
        .await
        .map(|result| {
            matches!(
                result,
                maka_agent_api::external::ExternalAcpTestResult::Connected { .. }
            )
        })
}

async fn discover_connected(
    id: &str,
    display_name: &str,
    cwd: &str,
    connection: &mut Connection,
    signals: &ExecSignals,
) -> Result<Value, Error> {
    wait_initialized(connection, DISCOVERY_TIMEOUT, signals).await?;
    enum Negotiated {
        V2(acp_v2::InitializeResponse),
        V1(acp_v1::InitializeResponse),
    }
    let negotiated = match connection.peer.as_ref().expect("initialized") {
        Peer::V2(_, init) => Negotiated::V2(init.clone()),
        Peer::V1(_, init) => Negotiated::V1(init.clone()),
    };

    match negotiated {
        Negotiated::V2(init) => {
            let agent_version = format_agent_version(
                init.info.title.as_deref().unwrap_or(&init.info.name),
                &init.info.version,
                "ACP v2",
            );
            let supports_quota = init.capabilities.quota.is_some();
            let supports_auth_status = init
                .capabilities
                .auth
                .as_ref()
                .is_some_and(|auth| auth.status.is_some());
            let authentication = if supports_auth_status {
                match rpc_simple(
                    connection,
                    acp_v2::AuthStatusRequest::new(),
                    DISCOVERY_TIMEOUT,
                    signals,
                )
                .await
                {
                    Ok(status) => match status.state {
                        acp_v2::AuthState::Authenticated | acp_v2::AuthState::NotRequired => {
                            json!({"kind": "authenticated", "source": "acp v2 auth/status"})
                        }
                        acp_v2::AuthState::Unauthenticated => {
                            json!({"kind": "unauthenticated", "source": "acp v2 auth/status"})
                        }
                        _ => {
                            json!({"kind": "unknown", "source": "acp v2 auth/status"})
                        }
                    },
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(error) => {
                        json!({"kind": "unknown", "source": "acp v2 auth/status", "detail": error.to_string()})
                    }
                }
            } else if init.auth_methods.is_empty() {
                json!({"kind": "authenticated", "source": "acp v2 initialize"})
            } else {
                json!({"kind": "unknown", "source": "acp v2 initialize"})
            };

            let options_result = if init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.options.is_some())
            {
                rpc_simple(
                    connection,
                    acp_v2::SessionOptionsRequest::new(cwd),
                    DISCOVERY_TIMEOUT,
                    signals,
                )
                .await
                .map(|response| response.config_options)
            } else {
                let created = rpc_simple(
                    connection,
                    acp_v2::NewSessionRequest::new(cwd),
                    DISCOVERY_TIMEOUT,
                    signals,
                )
                .await;
                match created {
                    Ok(session) => {
                        let supports_delete = init
                            .capabilities
                            .session
                            .as_ref()
                            .is_some_and(|s| s.delete.is_some());
                        if supports_delete {
                            let _ = rpc_simple(
                                connection,
                                acp_v2::DeleteSessionRequest::new(session.session_id),
                                Duration::from_secs(5),
                                signals,
                            )
                            .await;
                        } else {
                            let _ = rpc_simple(
                                connection,
                                acp_v2::CloseSessionRequest::new(session.session_id),
                                Duration::from_secs(5),
                                signals,
                            )
                            .await;
                        }
                        Ok(session.config_options)
                    }
                    Err(error) => Err(error),
                }
            };

            let session_ok = options_result.is_ok();
            let models = match options_result {
                Ok(config_options) => {
                    let extracted = extract_models_v2(&config_options);
                    if extracted.is_empty() {
                        json!({"kind": "unsupported", "detail": "ACP agent uses its default model"})
                    } else {
                        json!({"kind": "ok", "models": extracted})
                    }
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    let message = error.to_string();
                    if authentication["kind"] == "unauthenticated"
                        || message.to_ascii_lowercase().contains("auth")
                    {
                        json!({"kind": "unauthenticated", "detail": message})
                    } else {
                        json!({"kind": "error", "detail": message})
                    }
                }
            };
            let authentication =
                if !supports_auth_status && session_ok && authentication["kind"] == "unknown" {
                    json!({"kind": "authenticated", "source": "acp v2 session"})
                } else {
                    authentication
                };

            Ok(json!({
                "runtime": id,
                "name": display_name,
                "protocolVersion": "ACP v2",
                "usageLimits": supports_quota,
                "installation": {"kind": "available", "version": agent_version},
                "authentication": authentication,
                "models": models,
            }))
        }
        Negotiated::V1(init) => {
            let agent_version = match &init.agent_info {
                Some(info) => format_agent_version(
                    info.title.as_deref().unwrap_or(&info.name),
                    &info.version,
                    "ACP v1",
                ),
                None => "ACP v1".into(),
            };
            let authentication = if init.auth_methods.is_empty() {
                json!({"kind": "authenticated", "source": "acp v1 initialize"})
            } else {
                json!({"kind": "unknown", "source": "acp v1 initialize"})
            };
            let created = rpc_simple(
                connection,
                acp_v1::NewSessionRequest::new(cwd),
                DISCOVERY_TIMEOUT,
                signals,
            )
            .await;
            let session_ok = created.is_ok();
            let models = match created {
                Ok(session) => {
                    let extracted = extract_models_v1(&session);
                    if extracted.is_empty() {
                        json!({"kind": "unsupported", "detail": "ACP agent uses its default model"})
                    } else {
                        json!({"kind": "ok", "models": extracted})
                    }
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    let message = error.to_string();
                    if message.to_ascii_lowercase().contains("auth") {
                        json!({"kind": "unauthenticated", "detail": message})
                    } else {
                        json!({"kind": "error", "detail": message})
                    }
                }
            };
            let authentication = if session_ok && authentication["kind"] == "unknown" {
                json!({"kind": "authenticated", "source": "acp v1 session"})
            } else {
                authentication
            };
            Ok(json!({
                "runtime": id,
                "name": display_name,
                "protocolVersion": "ACP v1",
                "usageLimits": false,
                "installation": {"kind": "available", "version": agent_version},
                "authentication": authentication,
                "models": models,
            }))
        }
    }
}

pub(super) async fn usage_limits(
    config: &NativeCommand,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<Value, Error> {
    let resolved = runtime::resolve(config, cwd).await.require()?;
    let spec = ProbeSpec::from_resolved(resolved, config, cwd);
    let guard = ProbeGuard::new();
    let signals = ExecSignals::probe(cancellation);
    let mut connection = Connection::from_spawner(spec, guard.children.clone());
    let result = async {
        wait_initialized(&mut connection, DISCOVERY_TIMEOUT, &signals).await?;
        let supports_quota = matches!(
            connection.peer.as_ref(),
            Some(Peer::V2(_, init)) if init.capabilities.quota.is_some()
        );
        if !supports_quota {
            return serde_json::to_value(
                maka_agent_api::external::ExternalUsageLimits::Unsupported,
            )
            .map_err(|e| Error::Provider(e.to_string()));
        }
        let response = rpc_simple(
            &mut connection,
            acp_v2::QuotaStatusRequest::new(),
            DISCOVERY_TIMEOUT,
            &signals,
        )
        .await?;
        let limits = map_quota_pools(&response.pools);
        serde_json::to_value(maka_agent_api::external::ExternalUsageLimits::Ready {
            limits,
            refreshing: false,
        })
        .map_err(|e| Error::Provider(e.to_string()))
    }
    .await;
    connection.close();
    drop(connection);
    guard.cleanup().await?;
    result
}

fn map_quota_pools(pools: &[acp_v2::QuotaPool]) -> Vec<UsageLimit> {
    let mut limits = Vec::new();
    for pool in pools {
        let pool_label = pool
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(pool.pool_id.0.as_ref());
        for meter in &pool.meters {
            let label = match meter.label.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(sub) if sub != pool_label => format!("{pool_label} · {sub}"),
                _ => pool_label.to_owned(),
            };
            let used_percent = if let Some(used_pct) = meter.used_percent {
                used_pct.clamp(0.0, 100.0)
            } else if let (Some(used), Some(limit)) = (meter.used, meter.limit) {
                if limit > 0.0 {
                    ((used / limit) * 100.0).clamp(0.0, 100.0)
                } else {
                    100.0
                }
            } else if let (Some(remaining), Some(limit)) = (meter.remaining, meter.limit) {
                if limit > 0.0 {
                    (((limit - remaining) / limit) * 100.0).clamp(0.0, 100.0)
                } else {
                    100.0
                }
            } else {
                continue;
            };
            let period = meter.window.as_deref().and_then(parse_quota_window);
            let resets_at = meter
                .resets_at
                .as_deref()
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .and_then(|ts| u64::try_from(ts.as_second()).ok());
            limits.push(UsageLimit::Window {
                label: Some(label),
                period,
                resets_at,
                used_percent,
                quantity: None,
                models: Vec::new(),
            });
        }
    }
    limits
}

fn parse_quota_window(window: &str) -> Option<UsagePeriod> {
    let w = window.trim().to_ascii_lowercase();
    if w == "monthly" || w == "month" {
        return Some(UsagePeriod::Monthly);
    }
    let seconds: u32 = if w == "weekly" || w == "week" || w == "7d" {
        7 * 24 * 3600
    } else if w == "daily" || w == "day" || w == "1d" || w == "24h" {
        24 * 3600
    } else if let Some(hours) = w.strip_suffix('h').and_then(|n| n.parse::<u32>().ok()) {
        hours.saturating_mul(3600)
    } else if let Some(mins) = w.strip_suffix('m').and_then(|n| n.parse::<u32>().ok()) {
        mins.saturating_mul(60)
    } else {
        let days = w.strip_suffix('d').and_then(|n| n.parse::<u32>().ok())?;
        days.saturating_mul(24 * 3600)
    };
    (seconds > 0).then_some(UsagePeriod::Duration { seconds })
}

fn format_agent_identity(name: &str, version: &str) -> Option<String> {
    let name = name.trim();
    let version = version.trim();
    match (name.is_empty(), version.is_empty()) {
        (false, false) => Some(format!("{name} {version}")),
        (false, true) => Some(name.to_owned()),
        (true, false) => Some(version.to_owned()),
        (true, true) => None,
    }
}

fn format_agent_version(name: &str, version: &str, protocol: &str) -> String {
    match format_agent_identity(name, version) {
        Some(identity) => format!("{identity} ({protocol})"),
        None => protocol.to_owned(),
    }
}

fn extract_models_v2(options: &[acp_v2::SessionConfigOption]) -> Vec<Value> {
    let (efforts, default_effort) = extract_select_values_v2(
        options
            .iter()
            .find(|opt| opt.category == Some(acp_v2::SessionConfigOptionCategory::ThoughtLevel)),
    );
    let Some(opt) = options
        .iter()
        .find(|opt| opt.category == Some(acp_v2::SessionConfigOptionCategory::Model))
    else {
        return Vec::new();
    };
    let acp_v2::SessionConfigKind::Select(select) = &opt.kind else {
        return Vec::new();
    };
    let current = select.current_value.0.as_ref();
    let mut models = Vec::new();
    let mut push_item = |value: &acp_v2::SessionConfigSelectOption| {
        let id = value.value.0.as_ref();
        models.push(json!({
            "id": id,
            "displayName": value.name,
            "isDefault": id == current,
            "effortLevels": efforts,
            "defaultEffort": default_effort,
        }));
    };
    match &select.options {
        acp_v2::SessionConfigSelectOptions::Ungrouped(items) => {
            for item in items {
                push_item(item);
            }
        }
        acp_v2::SessionConfigSelectOptions::Grouped(groups) => {
            for group in groups {
                for item in &group.options {
                    push_item(item);
                }
            }
        }
        _ => {}
    }
    models
}

fn extract_select_values_v2(
    option: Option<&acp_v2::SessionConfigOption>,
) -> (Vec<String>, Option<String>) {
    let Some(opt) = option else {
        return (Vec::new(), None);
    };
    let acp_v2::SessionConfigKind::Select(select) = &opt.kind else {
        return (Vec::new(), None);
    };
    let current = Some(select.current_value.0.to_string());
    let mut values = Vec::new();
    match &select.options {
        acp_v2::SessionConfigSelectOptions::Ungrouped(items) => {
            values.extend(items.iter().map(|i| i.value.0.to_string()));
        }
        acp_v2::SessionConfigSelectOptions::Grouped(groups) => {
            for group in groups {
                values.extend(group.options.iter().map(|i| i.value.0.to_string()));
            }
        }
        _ => {}
    }
    (values, current)
}

fn extract_models_v1(session: &acp_v1::NewSessionResponse) -> Vec<Value> {
    let options = session.config_options.as_deref().unwrap_or_default();
    let (efforts, default_effort) = extract_select_values_v1(
        options
            .iter()
            .find(|opt| opt.category == Some(acp_v1::SessionConfigOptionCategory::ThoughtLevel)),
    );
    let mut models = Vec::new();
    if let Some(opt) = options
        .iter()
        .find(|opt| opt.category == Some(acp_v1::SessionConfigOptionCategory::Model))
        && let acp_v1::SessionConfigKind::Select(select) = &opt.kind
    {
        let current = select.current_value.0.as_ref();
        let mut push_item = |value: &acp_v1::SessionConfigSelectOption| {
            let id = value.value.0.as_ref();
            models.push(json!({
                "id": id,
                "displayName": value.name,
                "isDefault": id == current,
                "effortLevels": efforts,
                "defaultEffort": default_effort,
            }));
        };
        match &select.options {
            acp_v1::SessionConfigSelectOptions::Ungrouped(items) => {
                for item in items {
                    push_item(item);
                }
            }
            acp_v1::SessionConfigSelectOptions::Grouped(groups) => {
                for group in groups {
                    for item in &group.options {
                        push_item(item);
                    }
                }
            }
            _ => {}
        }
    }
    models
}

fn extract_select_values_v1(
    option: Option<&acp_v1::SessionConfigOption>,
) -> (Vec<String>, Option<String>) {
    let Some(opt) = option else {
        return (Vec::new(), None);
    };
    let acp_v1::SessionConfigKind::Select(select) = &opt.kind else {
        return (Vec::new(), None);
    };
    let current = Some(select.current_value.0.to_string());
    let mut values = Vec::new();
    match &select.options {
        acp_v1::SessionConfigSelectOptions::Ungrouped(items) => {
            values.extend(items.iter().map(|i| i.value.0.to_string()));
        }
        acp_v1::SessionConfigSelectOptions::Grouped(groups) => {
            for group in groups {
                values.extend(group.options.iter().map(|i| i.value.0.to_string()));
            }
        }
        _ => {}
    }
    (values, current)
}

struct ActiveProtocolGuard<'a> {
    external: &'a External,
    run_id: maka_agent_facts::durable::RunId,
}

impl Drop for ActiveProtocolGuard<'_> {
    fn drop(&mut self) {
        self.external.clear_active_acp_protocol(self.run_id);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one custom ACP invocation owns process lifecycle, journal, output sink, steering, and MCP bridge"
)]
pub(super) async fn execute(
    runtime_id: &str,
    external: &External,
    config: &NativeCommand,
    cwd: &str,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    cancellation: CancellationToken,
    steering: &mut steering::Steering,
    deferred_history: Option<&runtime::DeferredHistory>,
    owner: TaskOwner,
) -> Result<Outcome, Error> {
    let observation = journal.observation();
    let command = match runtime::command(config, cwd).await {
        Ok(command) => command,
        Err(error) => {
            let error = if cancellation.is_cancelled() {
                Error::Cancelled
            } else if observation.retired.is_cancelled() {
                Error::ObservationRetired
            } else {
                error
            };
            return runtime::fail_without_launch(&observation, owner, error).await;
        }
    };
    let mut ticket = observation
        .resources
        .reserve()
        .map_err(|_| Error::ObservationRetired)?;
    ticket.start();
    let process = match owner.spawn_pipe(command).await {
        Ok(process) => process,
        Err(maka_process::isolated::SpawnError::Closed(error)) => {
            ticket.complete(Ok(()));
            observation
                .binding
                .cleanup(OperationCleanup::Confirmed)
                .await?;
            return if cancellation.is_cancelled() {
                Err(Error::Cancelled)
            } else if observation.retired.is_cancelled() {
                Err(Error::ObservationRetired)
            } else {
                runtime::preparation_failure(Error::Provider(error.to_string()))
            };
        }
        Err(maka_process::isolated::SpawnError::Unconfirmed(failure)) => {
            ticket.unconfirmed(failure.to_string(), failure);
            return Err(Error::CleanupUnconfirmed);
        }
    };
    let settled = CancellationToken::new();
    let child_task = {
        let observation = observation.clone();
        let settled = settled.clone();
        let cancellation = cancellation.clone();
        tokio::spawn(async move {
            let mut child = process.child;
            let physical =
                runtime::settle_original_child(&mut child, &observation, &cancellation, &settled)
                    .await;
            if physical.is_ok()
                && let Err(error) = observation
                    .binding
                    .cleanup(OperationCleanup::Confirmed)
                    .await
            {
                tracing::error!(%error, "Original task physical cleanup ACK remains pending");
            }
            (physical, child)
        })
    };
    let stderr_task = spawn_stderr_drain(process.stderr);

    let signals = ExecSignals {
        cancellation: cancellation.clone(),
        retired: observation.retired.clone(),
        bridge_failed: bridge.failed.clone(),
    };
    let mut connection = Connection::from_stdio(process.stdin, process.stdout);
    let _active_guard = ActiveProtocolGuard {
        external,
        run_id: journal.run_id(),
    };
    let outcome = run_connected(
        runtime_id,
        external,
        cwd,
        request,
        journal,
        output,
        bridge.clone(),
        &mut connection,
        steering,
        deferred_history,
        &signals,
    )
    .await;
    bridge.close_admission();
    connection.close();
    drop(connection);

    let mut closed_error: Option<Error> = None;
    let outcome = if observation.retired.is_cancelled() {
        Err(Error::ObservationRetired)
    } else {
        if let Ok(outcome_ref) = &outcome
            && let Err(error) = observation.closed(outcome_ref.clone()).await
        {
            closed_error = Some(error);
        }
        outcome
    };

    settled.cancel();
    let (finished, finish) = tokio::sync::oneshot::channel();
    let settle_bridge = bridge.clone();
    tokio::spawn(async move {
        let host = async {
            if let Err(error) = settle_bridge.close().await {
                tracing::error!(%error, "Original bridge settlement remains pending");
            }
            settle_bridge.clone().original_root_cleanup_signal().await;
        };
        let (child, diagnostics, ()) = tokio::join!(child_task, stderr_task, host);
        if let Ok((Err(error), _)) = &diagnostics {
            tracing::error!(%error, "Original diagnostic stream ended with an I/O error");
        }
        let child_err = match &child {
            Ok((Err(error), child)) if !child.local_resources_closed() => Some(error.clone()),
            Err(error) => Some(error.to_string()),
            _ => None,
        };
        let error = child_err.or_else(|| match &diagnostics {
            Err(error) => Some(error.to_string()),
            _ => None,
        });
        let physical = error.map_or(Ok(()), Err);
        if physical.is_ok() {
            drop((child, diagnostics, settle_bridge));
            ticket.complete(Ok(()));
        } else {
            let reason = physical
                .as_ref()
                .expect_err("original settlement failure")
                .clone();
            tracing::error!(%reason, "Original ACP physical resources retained");
            ticket.unconfirmed(reason, (child, diagnostics, settle_bridge));
        }
        let _ = finished.send(physical);
    });

    if !observation.retired.is_cancelled() {
        match tokio::time::timeout(Duration::from_secs(6), finish).await {
            Ok(Ok(Ok(()))) => {
                if closed_error.is_none()
                    && matches!(outcome, Err(Error::CleanupUnconfirmed))
                    && observation.binding.stop_requested().await?
                {
                    let cancelled = Outcome::Cancelled {
                        reason: Some("native_stopped".into()),
                    };
                    observation.closed(cancelled.clone()).await?;
                    return Ok(cancelled);
                }
            }
            _ => {
                tracing::warn!(
                    "Original ACP physical pipe settlement retained beyond observer drain budget"
                );
            }
        }
    }
    if let Some(error) = closed_error {
        return Err(error);
    }
    outcome
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes execution context into v2/v1 negotiated handlers"
)]
async fn run_connected(
    runtime_id: &str,
    external: &External,
    cwd: &str,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    connection: &mut Connection,
    steering: &mut steering::Steering,
    deferred_history: Option<&runtime::DeferredHistory>,
    signals: &ExecSignals,
) -> Result<Outcome, Error> {
    wait_initialized(connection, runtime::SETUP_TIMEOUT, signals).await?;
    enum Negotiated {
        V2(acp_v2::InitializeResponse),
        V1(acp_v1::InitializeResponse),
    }
    let negotiated = match connection.peer.as_ref().expect("initialized") {
        Peer::V2(_, init) => {
            external.set_active_acp_protocol(journal.run_id(), 2);
            Negotiated::V2(init.clone())
        }
        Peer::V1(_, init) => {
            external.set_active_acp_protocol(journal.run_id(), 1);
            Negotiated::V1(init.clone())
        }
    };
    match negotiated {
        Negotiated::V2(init) => {
            run_v2(
                runtime_id,
                cwd,
                request,
                journal,
                output,
                bridge,
                connection,
                init,
                steering,
                deferred_history,
                signals,
            )
            .await
        }
        Negotiated::V1(init) => {
            run_v1(
                runtime_id,
                cwd,
                request,
                journal,
                output,
                bridge,
                connection,
                init,
                deferred_history,
                signals,
            )
            .await
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "handles complete ACP v2 session setup, streaming projection, steering, and teardown"
)]
async fn run_v2(
    runtime_id: &str,
    cwd: &str,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    connection: &mut Connection,
    init: acp_v2::InitializeResponse,
    steering: &mut steering::Steering,
    deferred_history: Option<&runtime::DeferredHistory>,
    signals: &ExecSignals,
) -> Result<Outcome, Error> {
    let session_caps = init.capabilities.session.as_ref();
    let supports_http_mcp = session_caps
        .and_then(|s| s.mcp.as_ref())
        .is_some_and(|mcp| mcp.http.is_some());
    let supports_system_prompt = session_caps.is_some_and(|s| s.system_prompt.is_some());
    let prompt_caps = PromptMediaCaps {
        image: session_caps
            .and_then(|s| s.prompt.as_ref())
            .is_some_and(|p| p.image.is_some()),
        audio: session_caps
            .and_then(|s| s.prompt.as_ref())
            .is_some_and(|p| p.audio.is_some()),
        embedded_context: session_caps
            .and_then(|s| s.prompt.as_ref())
            .is_some_and(|p| p.embedded_context.is_some()),
    };

    let mcp_servers = if supports_http_mcp {
        let discovery = bridge.discovery_attempt()?;
        vec![acp_v2::McpServer::Http(
            acp_v2::McpServerHttp::new("maka", bridge.url.clone()).headers(vec![
                acp_v2::HttpHeader::new("Authorization", format!("Bearer {}", discovery.bearer())),
            ]),
        )]
    } else {
        Vec::new()
    };

    let native_system_prompt = if supports_system_prompt {
        request["instructions"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .map(|text| acp_v2::SystemPrompt::new(vec![acp_v2::ContentBlock::from(text)]))
    } else {
        None
    };

    let mut resumed = false;
    let (session_id, mut config_options) = if let Some(existing) =
        journal.native_session().map(str::to_owned)
    {
        let mut req = acp_v2::ResumeSessionRequest::new(existing.clone(), cwd)
            .mcp_servers(mcp_servers.clone());
        if let Some(sp) = native_system_prompt.clone() {
            req = req.system_prompt(sp);
        }
        match rpc_raw(connection, req, RPC_TIMEOUT, signals).await {
            Ok(response) => {
                resumed = true;
                (existing, response.config_options)
            }
            Err(RpcFailure::Execution(error)) => return Err(error),
            Err(RpcFailure::Protocol(error)) if is_session_missing_error(&error, &existing) => {
                tracing::warn!(%error, "ACP v2 resume session unavailable; creating a fresh session");
                let mut new_req = acp_v2::NewSessionRequest::new(cwd).mcp_servers(mcp_servers);
                if let Some(sp) = native_system_prompt {
                    new_req = new_req.system_prompt(sp);
                }
                let created = rpc_simple(connection, new_req, RPC_TIMEOUT, signals).await?;
                (created.session_id.0.to_string(), created.config_options)
            }
            Err(RpcFailure::Protocol(error)) => return Err(Error::Provider(error.to_string())),
        }
    } else {
        let mut new_req = acp_v2::NewSessionRequest::new(cwd).mcp_servers(mcp_servers);
        if let Some(sp) = native_system_prompt {
            new_req = new_req.system_prompt(sp);
        }
        let created = rpc_simple(connection, new_req, RPC_TIMEOUT, signals).await?;
        (created.session_id.0.to_string(), created.config_options)
    };

    if !resumed && journal.native_session().is_none() {
        journal.opened(session_id.clone())?;
    } else if !resumed {
        journal.replace_session(session_id.clone());
    }

    configure_v2_options(
        connection,
        &session_id,
        &mut config_options,
        request["model"].as_str(),
        request["effort"].as_str(),
        signals,
    )
    .await?;

    let mut message = request["message"].as_str().unwrap_or_default().to_owned();
    if let Some(history) = deferred_history {
        let last_delivered = resumed.then(|| journal.last_delivered_run()).flatten();
        history.apply(last_delivered, &mut message).await?;
    }
    let instructions_update = journal.instruction_update(request["instructions"].as_str());
    if let Some(update) = &instructions_update
        && !supports_system_prompt
        && !update.text.trim().is_empty()
    {
        message = format!("{}\n\n{message}", update.text);
    }

    let blocks = build_v2_prompt_blocks(
        message,
        request["images"].as_array(),
        request["files"].as_array(),
        prompt_caps,
    )
    .await?;

    let active_model = current_v2_model(&config_options).or_else(|| {
        request["model"]
            .as_str()
            .filter(|m| *m != DEFAULT_MODEL_ID)
            .map(str::to_owned)
    });
    let mut projection = V2TurnProjection::new(session_id.clone(), active_model);

    journal
        .bind_task_record(NativeTask::CustomAcp {
            agent_id: runtime_id.to_owned(),
            session: session_id.clone(),
            protocol_version: 2,
        })
        .await?;
    bridge.admit()?;

    let observation = journal.observation();
    observation.turn_started();
    projection.enable_model_time();
    let outcome = drive_v2_turn(
        connection,
        &session_id,
        blocks,
        prompt_caps,
        &mut projection,
        output.as_ref(),
        steering,
        Some((&mut *journal, instructions_update)),
        Some(&bridge),
        signals,
    )
    .await?;
    observation.turn_finished();
    bridge.close_admission();
    let _ = rpc_simple(
        connection,
        acp_v2::CloseSessionRequest::new(session_id),
        Duration::from_secs(2),
        signals,
    )
    .await;
    Ok(outcome)
}

async fn configure_v2_options(
    connection: &mut Connection,
    session_id: &str,
    options: &mut Vec<acp_v2::SessionConfigOption>,
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
    signals: &ExecSignals,
) -> Result<(), Error> {
    let pairs = [
        (
            acp_v2::SessionConfigOptionCategory::Model,
            requested_model.filter(|m| *m != DEFAULT_MODEL_ID),
        ),
        (
            acp_v2::SessionConfigOptionCategory::ThoughtLevel,
            requested_effort,
        ),
    ];
    for (category, desired) in pairs {
        let Some(desired) = desired else {
            continue;
        };
        let required = category == acp_v2::SessionConfigOptionCategory::Model;
        let Some(opt) = options
            .iter()
            .find(|opt| opt.category == Some(category.clone()))
        else {
            if required {
                return Err(Error::Invalid(format!(
                    "ACP agent does not expose model selection for '{desired}'"
                )));
            }
            continue;
        };
        let acp_v2::SessionConfigKind::Select(select) = &opt.kind else {
            if required {
                return Err(Error::Invalid(format!(
                    "ACP agent model option is not selectable for '{desired}'"
                )));
            }
            continue;
        };
        if select.current_value.0.as_ref() == desired {
            continue;
        }
        let valid = match &select.options {
            acp_v2::SessionConfigSelectOptions::Ungrouped(items) => {
                items.iter().any(|i| i.value.0.as_ref() == desired)
            }
            acp_v2::SessionConfigSelectOptions::Grouped(groups) => groups
                .iter()
                .any(|g| g.options.iter().any(|i| i.value.0.as_ref() == desired)),
            _ => false,
        };
        if !valid {
            if required {
                return Err(Error::Invalid(format!(
                    "ACP agent does not offer requested model '{desired}'"
                )));
            }
            continue;
        }
        let req = acp_v2::SetSessionConfigOptionRequest::new(
            session_id.to_owned(),
            opt.config_id.clone(),
            acp_v2::SessionConfigOptionValue::Id {
                value: desired.to_owned().into(),
            },
        );
        let response = rpc_simple(connection, req, RPC_TIMEOUT, signals).await?;
        *options = response.config_options;
    }
    Ok(())
}

fn current_v2_model(options: &[acp_v2::SessionConfigOption]) -> Option<String> {
    options
        .iter()
        .find(|opt| opt.category == Some(acp_v2::SessionConfigOptionCategory::Model))
        .and_then(|opt| match &opt.kind {
            acp_v2::SessionConfigKind::Select(select) => Some(select.current_value.0.to_string()),
            _ => None,
        })
}

trait V2SteerSource {
    fn ready(&self) -> BoxFuture<'_, Result<(), Error>>;
    fn take(&mut self) -> BoxFuture<'_, Result<Option<Value>, Error>>;
}

impl V2SteerSource for steering::Steering {
    fn ready(&self) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(steering::Steering::ready(self))
    }

    fn take(&mut self) -> BoxFuture<'_, Result<Option<Value>, Error>> {
        Box::pin(steering::Steering::take(self))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "drives ACP v2 prompt submission, live streaming, and concurrent mid-turn steering"
)]
async fn drive_v2_turn<S: V2SteerSource>(
    connection: &mut Connection,
    session_id: &str,
    initial_blocks: Vec<acp_v2::ContentBlock>,
    prompt_caps: PromptMediaCaps,
    projection: &mut V2TurnProjection,
    output: &dyn OutputSink,
    steering: &mut S,
    delivery: Option<(
        &mut journal::ProtocolSession,
        Option<journal::InstructionUpdate>,
    )>,
    bridge: Option<&Arc<mcp::Bridge>>,
    signals: &ExecSignals,
) -> Result<Outcome, Error> {
    projection.mark_prompt_submitted();
    let prompt_req = acp_v2::PromptRequest::new(session_id.to_owned(), initial_blocks)
        .idempotency_key(acp_v2::IdempotencyKey::from(uuid::Uuid::new_v4()));
    let accepted =
        match rpc_with_v2_events(connection, prompt_req, projection, output, signals).await {
            Ok(accepted) => accepted,
            Err(RpcFailure::Protocol(error)) => {
                if let Some(bridge) = bridge {
                    bridge.close_admission();
                }
                projection.finish(output).await?;
                return Ok(Outcome::Failed {
                    message: error.to_string(),
                    code: Some("external_agent_failed".into()),
                    recoverable: false,
                });
            }
            Err(RpcFailure::Execution(error)) => return Err(error),
        };
    projection.accept_initial_prompt(accepted.message_id.0.to_string());
    if let Some((journal, instructions_update)) = delivery {
        journal.confirm_delivery().await?;
        if let Some(update) = instructions_update {
            journal.confirm_instructions(update).await?;
        }
    }

    // Route concurrent steer responses through connection.events via on_receiving_result so
    // wire ordering between state_update: idle and steer PromptResponse is strictly preserved.
    let mut in_flight_steers: usize = 0;

    while !projection.is_turn_done() || in_flight_steers > 0 {
        tokio::select! {
            biased;
            () = signals.retired.cancelled() => {
                return Err(Error::ObservationRetired);
            }
            () = signals.bridge_failed.cancelled() => {
                if let Some(bridge) = bridge {
                    bridge.close_admission();
                }
                projection.finish(output).await?;
                return Err(Error::Unknown);
            }
            () = signals.cancellation.cancelled() => {
                if let Some(bridge) = bridge {
                    bridge.close_admission();
                }
                let _ = connection.notify(acp_v2::CancelSessionNotification::new(session_id.to_owned()));
                let grace = tokio::time::Instant::now() + runtime::INTERRUPT_TIMEOUT;
                while !projection.completed {
                    let remaining = grace.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(Error::CleanupUnconfirmed);
                    }
                    tokio::select! {
                        biased;
                        () = signals.retired.cancelled() => return Err(Error::ObservationRetired),
                        () = tokio::time::sleep(remaining) => return Err(Error::CleanupUnconfirmed),
                        res = &mut connection.run => { let _ = res; break; }
                        event = connection.events.recv() => {
                            let Some(Event::V2Update(update)) = event else { break; };
                            if is_root_v2_update(session_id, &mut connection.children, &update) {
                                let _ = projection.handle(*update, output).await;
                            }
                        }
                    }
                }
                projection.finish(output).await?;
                return Ok(Outcome::Cancelled {
                    reason: Some("native_stopped".into()),
                });
            }
            res = &mut connection.run => {
                projection.finish(output).await?;
                return Err(Error::Provider(match res {
                    Ok(()) => "ACP agent closed before completing prompt".into(),
                    Err(error) => error.to_string(),
                }));
            }
            event = connection.events.recv() => {
                let Some(event) = event else {
                    projection.finish(output).await?;
                    return Err(Error::Provider("ACP event channel closed".into()));
                };
                match event {
                    Event::V2Update(update)
                        if is_root_v2_update(session_id, &mut connection.children, &update) =>
                    {
                        projection.handle(*update, output).await?;
                    }
                    Event::V2SteerAck(result) => {
                        in_flight_steers = in_flight_steers.saturating_sub(1);
                        match result {
                            Ok(accepted) => {
                                projection.accept_steer_prompt(accepted.message_id.0.to_string());
                            }
                            Err(error) => {
                                tracing::warn!(%error, "ACP v2 steer prompt rejected");
                                projection.finish(output).await?;
                                return Err(Error::Provider(error));
                            }
                        }
                    }
                    _ => {}
                }
            }
            ready = steering.ready(), if !signals.cancellation.is_cancelled()
                && !signals.retired.is_cancelled()
                && !signals.bridge_failed.is_cancelled() =>
            {
                ready?;
                let next = match steering.take().await {
                    Err(Error::Cancelled) => None,
                    result => result?,
                };
                if let Some(input) = next {
                    let text = input["message"].as_str().unwrap_or_default().to_owned();
                    let blocks = build_v2_prompt_blocks(
                        text,
                        input["images"].as_array(),
                        input["files"].as_array(),
                        prompt_caps,
                    )
                    .await?;
                    let req = acp_v2::PromptRequest::new(session_id.to_owned(), blocks)
                        .idempotency_key(acp_v2::IdempotencyKey::from(uuid::Uuid::new_v4()));
                    let tx = connection.send.clone();
                    connection
                        .request(req)
                        .on_receiving_result(move |result| async move {
                            let _ = tx
                                .send(Event::V2SteerAck(result.map_err(|e| e.to_string())))
                                .await;
                            Ok(())
                        })
                        .map_err(|e| Error::Provider(e.to_string()))?;
                    in_flight_steers += 1;
                }
            }
        }
    }

    projection.finish(output).await?;
    Ok(projection.outcome())
}

async fn rpc_with_v2_events<R: sdk::JsonRpcRequest>(
    connection: &mut Connection,
    request: R,
    projection: &mut V2TurnProjection,
    sink: &dyn OutputSink,
    signals: &ExecSignals,
) -> Result<R::Response, RpcFailure>
where
    R::Response: Send + 'static,
{
    let seq = connection.next_rpc_seq();
    let tx = connection.send.clone();
    connection
        .request(request)
        .on_receiving_result(move |result| async move {
            let _ = tx.send(Event::RpcResponse(seq, Box::new(result))).await;
            Ok(())
        })
        .map_err(|error| RpcFailure::Execution(Error::Provider(error.to_string())))?;
    loop {
        tokio::select! {
            biased;
            () = signals.retired.cancelled() => return Err(RpcFailure::Execution(Error::ObservationRetired)),
            () = signals.bridge_failed.cancelled() => return Err(RpcFailure::Execution(Error::Unknown)),
            () = signals.cancellation.cancelled() => return Err(RpcFailure::Execution(Error::Cancelled)),
            res = &mut connection.run => {
                return Err(RpcFailure::Execution(Error::Provider(match res {
                    Ok(()) => "ACP agent closed before acknowledging prompt".into(),
                    Err(error) => error.to_string(),
                })));
            }
            event = connection.events.recv() => {
                let Some(event) = event else {
                    return Err(RpcFailure::Execution(Error::Provider("ACP event channel closed".into())));
                };
                match event {
                    Event::RpcResponse(id, payload) if id == seq => {
                        let result = *payload
                            .downcast::<sdk::Result<R::Response>>()
                            .expect("ACP rpc response type matches request");
                        return result.map_err(RpcFailure::Protocol);
                    }
                    Event::V2Update(update)
                        if is_root_v2_update(
                            &projection.session_id,
                            &mut connection.children,
                            &update,
                        ) =>
                    {
                        projection
                            .handle(*update, sink)
                            .await
                            .map_err(RpcFailure::Execution)?;
                    }
                    _ => {}
                }
            }
        }
    }
}

fn is_root_v2_update(
    root: &str,
    children: &mut BTreeSet<String>,
    event: &acp_v2::UpdateSessionNotification,
) -> bool {
    if let acp_v2::SessionUpdate::SubagentUpdate(child) = &event.update {
        children.insert(child.session_id.0.to_string());
    }
    event.session_id.0.as_ref() == root
}

fn decode_terminal_base64(encoded: &str) -> String {
    if encoded.is_empty() {
        return String::new();
    }
    match base64::engine::general_purpose::STANDARD.decode(encoded) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => encoded.to_owned(),
    }
}

struct V2TurnProjection {
    session_id: String,
    model: Option<String>,
    track_model_time: bool,
    clock: Option<crate::model_time::ModelTime>,
    open_messages: BTreeSet<String>,
    emitted_messages: BTreeMap<String, String>,
    last_message_id: Option<String>,
    user_messages: BTreeSet<String>,
    seen_user_messages: BTreeSet<String>,
    pending_steers: BTreeSet<String>,
    awaiting_steer_turn: bool,
    prompt_submitted: bool,
    notice_seq: u64,
    tools: BTreeMap<String, ToolState>,
    terminal_emitted: BTreeMap<String, usize>,
    running: bool,
    completed: bool,
    stop_reason: Option<acp_v2::StopReason>,
}

struct ToolState {
    started: bool,
    done: bool,
    name: String,
}

impl V2TurnProjection {
    fn new(session_id: String, model: Option<String>) -> Self {
        Self {
            session_id,
            model,
            track_model_time: false,
            clock: None,
            open_messages: BTreeSet::new(),
            emitted_messages: BTreeMap::new(),
            last_message_id: None,
            user_messages: BTreeSet::new(),
            seen_user_messages: BTreeSet::new(),
            pending_steers: BTreeSet::new(),
            awaiting_steer_turn: false,
            prompt_submitted: false,
            notice_seq: 0,
            tools: BTreeMap::new(),
            terminal_emitted: BTreeMap::new(),
            running: false,
            completed: false,
            stop_reason: None,
        }
    }

    fn enable_model_time(&mut self) {
        self.track_model_time = true;
        self.clock = Some(crate::model_time::ModelTime::new());
    }

    fn mark_prompt_submitted(&mut self) {
        self.prompt_submitted = true;
    }

    fn accept_initial_prompt(&mut self, id: String) {
        self.user_messages.insert(id);
    }

    fn accept_steer_prompt(&mut self, id: String) {
        self.user_messages.insert(id.clone());
        if self.seen_user_messages.contains(&id) {
            return;
        }
        if self.completed {
            self.completed = false;
            self.running = false;
            self.stop_reason = None;
            self.awaiting_steer_turn = true;
        } else {
            self.pending_steers.insert(id);
        }
    }

    fn is_turn_done(&self) -> bool {
        self.completed && self.pending_steers.is_empty() && !self.awaiting_steer_turn
    }

    fn outcome(&self) -> Outcome {
        match &self.stop_reason {
            None | Some(acp_v2::StopReason::EndTurn) => Outcome::Completed {
                message_id: self.last_message_id.clone(),
            },
            Some(acp_v2::StopReason::Cancelled) => Outcome::Cancelled {
                reason: Some("agent cancelled the prompt".into()),
            },
            Some(reason) => Outcome::Failed {
                message: format!("ACP agent stopped before completing: {reason:?}"),
                code: Some("external_agent_incomplete".into()),
                recoverable: false,
            },
        }
    }

    async fn emit_message_delta(
        &mut self,
        id: String,
        text: String,
        thinking: bool,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if text.is_empty() {
            return Ok(());
        }
        self.emitted_messages
            .entry(id.clone())
            .or_default()
            .push_str(&text);
        if self.open_messages.insert(id.clone()) {
            sink.emit(Output::MessageStart {
                message_id: id.clone(),
            })
            .await?;
        }
        if !thinking {
            self.last_message_id = Some(id.clone());
        }
        let out = if thinking {
            Output::ThinkingDelta {
                message_id: id,
                text,
            }
        } else {
            Output::OutputDelta {
                message_id: id,
                text,
            }
        };
        sink.emit(out).await?;
        Ok(())
    }

    async fn emit_message_snapshot(
        &mut self,
        id: String,
        full_text: String,
        thinking: bool,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if full_text.is_empty() {
            return Ok(());
        }
        let delta = match self.emitted_messages.get(&id) {
            Some(existing) if full_text.starts_with(existing.as_str()) => {
                full_text[existing.len()..].to_owned()
            }
            Some(_) => {
                self.emitted_messages.insert(id, full_text);
                return Ok(());
            }
            None => full_text,
        };
        self.emit_message_delta(id, delta, thinking, sink).await
    }

    async fn handle(
        &mut self,
        notification: acp_v2::UpdateSessionNotification,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        match notification.update {
            acp_v2::SessionUpdate::AgentMessageChunk(chunk) => {
                let text = content_block_text_v2(&chunk.content);
                self.emit_message_delta(chunk.message_id.0.to_string(), text, false, sink)
                    .await?;
            }
            acp_v2::SessionUpdate::AgentMessage(message) => {
                if let MaybeUndefined::Value(blocks) = message.content {
                    let text = blocks
                        .iter()
                        .map(content_block_text_v2)
                        .collect::<Vec<_>>()
                        .join("");
                    self.emit_message_snapshot(message.message_id.0.to_string(), text, false, sink)
                        .await?;
                }
            }
            acp_v2::SessionUpdate::AgentThoughtChunk(chunk) => {
                let text = content_block_text_v2(&chunk.content);
                self.emit_message_delta(chunk.message_id.0.to_string(), text, true, sink)
                    .await?;
            }
            acp_v2::SessionUpdate::AgentThought(message) => {
                if let MaybeUndefined::Value(blocks) = message.content {
                    let text = blocks
                        .iter()
                        .map(content_block_text_v2)
                        .collect::<Vec<_>>()
                        .join("");
                    self.emit_message_snapshot(message.message_id.0.to_string(), text, true, sink)
                        .await?;
                }
            }
            acp_v2::SessionUpdate::UserMessage(message) => {
                let id = message.message_id.0.to_string();
                self.seen_user_messages.insert(id.clone());
                self.pending_steers.remove(&id);
                self.awaiting_steer_turn = false;
            }
            acp_v2::SessionUpdate::UserMessageChunk(chunk) => {
                let id = chunk.message_id.0.to_string();
                self.seen_user_messages.insert(id.clone());
                self.pending_steers.remove(&id);
                self.awaiting_steer_turn = false;
            }
            acp_v2::SessionUpdate::StateUpdate(state) => match state {
                acp_v2::StateUpdate::Running(_) | acp_v2::StateUpdate::RequiresAction(_) => {
                    if self.track_model_time && self.clock.is_none() {
                        self.clock = Some(crate::model_time::ModelTime::new());
                    }
                    self.running = true;
                    self.completed = false;
                    self.awaiting_steer_turn = false;
                }
                acp_v2::StateUpdate::Idle(idle)
                    if self.running || self.prompt_submitted || !self.user_messages.is_empty() =>
                {
                    let model_time_ms = self.clock.take().and_then(|clock| clock.millis());
                    if let Some(usage) = idle.usage {
                        sink.turn_usage(
                            TurnUsage {
                                tokens: ModelUsage {
                                    input_tokens: Some(usage.input_tokens),
                                    output_tokens: Some(usage.output_tokens),
                                    cache_read_tokens: usage.cached_read_tokens,
                                    cache_write_tokens: usage.cached_write_tokens,
                                    reasoning_tokens: usage.thought_tokens,
                                },
                                total_tokens: Some(usage.total_tokens),
                                duration_ms: None,
                            },
                            model_time_ms,
                        )
                        .await?;
                    }
                    if self.pending_steers.pop_first().is_some() {
                        self.completed = false;
                        self.running = false;
                        self.stop_reason = None;
                        self.awaiting_steer_turn = true;
                    } else {
                        self.completed = true;
                        self.stop_reason = idle.stop_reason;
                    }
                }
                _ => {}
            },
            acp_v2::SessionUpdate::ConfigOptionUpdate(update) => {
                if let Some(model) = current_v2_model(&update.config_options) {
                    self.model = Some(model);
                }
            }
            acp_v2::SessionUpdate::ToolCallUpdate(update) => {
                self.handle_tool_v2(update, sink).await?;
            }
            acp_v2::SessionUpdate::ToolCallContentChunk(chunk) => {
                let id = chunk.tool_call_id.0.to_string();
                if let Some(clock) = &mut self.clock {
                    clock.observe_tool(&id, false);
                }
                let text = tool_content_text_v2(&chunk.content);
                if !text.is_empty() {
                    self.ensure_tool_started(&id, "tool", Value::Null, sink)
                        .await?;
                    sink.emit(Output::ToolProgress {
                        tool_call_id: id,
                        text,
                    })
                    .await?;
                }
            }
            acp_v2::SessionUpdate::SessionInfoUpdate(info) => {
                if let Some(title) = info
                    .title
                    .value()
                    .and_then(|raw| maka_session_title::normalize(raw))
                {
                    sink.emit(Output::SessionTitle { title }).await?;
                }
            }
            acp_v2::SessionUpdate::UsageUpdate(usage) => {
                if let Some(window) = std::num::NonZeroU64::new(usage.size) {
                    sink.emit(Output::ContextUsage(ContextUsage {
                        used: usage.used,
                        window,
                        model: self.model.clone(),
                    }))
                    .await?;
                }
            }
            acp_v2::SessionUpdate::TerminalUpdate(terminal) => {
                let id = format!("terminal:{}", terminal.terminal_id.0);
                let name = terminal
                    .command
                    .value()
                    .filter(|cmd| !cmd.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| "terminal".into());
                let input = terminal
                    .command
                    .value()
                    .map(|cmd| json!({"command": cmd}))
                    .unwrap_or(Value::Null);
                self.ensure_tool_started(&id, &name, input, sink).await?;
                let output_text = terminal
                    .output
                    .value()
                    .map(|out| decode_terminal_base64(&out.data))
                    .unwrap_or_default();
                if let Some(exit) = terminal.exit_status.value() {
                    if let Some(state) = self.tools.get_mut(&id)
                        && !state.done
                    {
                        state.done = true;
                        let exit_code = exit.exit_code.and_then(|code| i32::try_from(code).ok());
                        let is_error =
                            exit.exit_code.is_some_and(|code| code != 0) || exit.signal.is_some();
                        sink.emit(Output::ToolResult {
                            tool_call_id: id,
                            text: output_text,
                            is_error,
                            details: Some(ToolResultDetails {
                                exit_code,
                                duration_ms: None,
                            }),
                        })
                        .await?;
                    }
                } else if !output_text.is_empty() {
                    let already = self.terminal_emitted.get(&id).copied().unwrap_or(0);
                    let delta =
                        if output_text.len() > already && output_text.is_char_boundary(already) {
                            &output_text[already..]
                        } else if already == 0 {
                            output_text.as_str()
                        } else {
                            ""
                        };
                    if !delta.is_empty() {
                        self.terminal_emitted.insert(id.clone(), output_text.len());
                        sink.emit(Output::ToolProgress {
                            tool_call_id: id,
                            text: delta.to_owned(),
                        })
                        .await?;
                    }
                }
            }
            acp_v2::SessionUpdate::TerminalOutputChunk(chunk) => {
                let id = format!("terminal:{}", chunk.terminal_id.0);
                let decoded = decode_terminal_base64(&chunk.data);
                if !decoded.is_empty() {
                    self.ensure_tool_started(&id, "terminal", Value::Null, sink)
                        .await?;
                    *self.terminal_emitted.entry(id.clone()).or_insert(0) += decoded.len();
                    sink.emit(Output::ToolProgress {
                        tool_call_id: id,
                        text: decoded,
                    })
                    .await?;
                }
            }
            acp_v2::SessionUpdate::Notice(notice) => {
                let prefix = match notice.severity {
                    acp_v2::NoticeSeverity::Error => "[ACP error]",
                    acp_v2::NoticeSeverity::Warning => "[ACP warning]",
                    _ => "[ACP notice]",
                };
                let body = match notice
                    .description
                    .as_deref()
                    .filter(|d| !d.trim().is_empty())
                {
                    Some(desc) => format!("{prefix} {}: {desc}\n", notice.title),
                    None => format!("{prefix} {}\n", notice.title),
                };
                self.notice_seq += 1;
                let notice_id = format!("acp-notice-{}", self.notice_seq);
                self.emit_message_delta(notice_id, body, true, sink).await?;
            }
            acp_v2::SessionUpdate::PlanUpdate(plan) => {
                if let Ok(value) = serde_json::to_value(&plan.plan) {
                    let plan_id = value
                        .get("planId")
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    let id = format!("plan:{plan_id}");
                    self.ensure_tool_started(&id, "plan", Value::Null, sink)
                        .await?;
                    sink.emit(Output::ToolProgress {
                        tool_call_id: id,
                        text: value.to_string(),
                    })
                    .await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn ensure_tool_started(
        &mut self,
        id: &str,
        name: &str,
        input: Value,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        let entry = self
            .tools
            .entry(id.to_owned())
            .or_insert_with(|| ToolState {
                started: false,
                done: false,
                name: name.to_owned(),
            });
        if !entry.started {
            entry.started = true;
            sink.emit(Output::ToolStart {
                tool_call_id: id.to_owned(),
                name: entry.name.clone(),
                input,
            })
            .await?;
        }
        Ok(())
    }

    async fn handle_tool_v2(
        &mut self,
        update: acp_v2::ToolCallUpdate,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        let id = update.tool_call_id.0.to_string();
        let terminal_status = update.status.value().and_then(|status| match status {
            acp_v2::ToolCallStatus::Completed => Some(false),
            acp_v2::ToolCallStatus::Failed | acp_v2::ToolCallStatus::Cancelled => Some(true),
            _ => None,
        });
        if let Some(clock) = &mut self.clock {
            clock.observe_tool(&id, terminal_status.is_some());
        }
        let name = update
            .title
            .value()
            .filter(|t| !t.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "tool".into());
        let input = update.raw_input.value().cloned().unwrap_or(Value::Null);
        self.ensure_tool_started(&id, &name, input, sink).await?;
        let content_text = match &update.content {
            MaybeUndefined::Value(items) => items
                .iter()
                .map(tool_content_text_v2)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if terminal_status.is_none() && !content_text.is_empty() {
            sink.emit(Output::ToolProgress {
                tool_call_id: id.clone(),
                text: content_text.clone(),
            })
            .await?;
        }
        if let Some(is_error) = terminal_status
            && let Some(state) = self.tools.get_mut(&id)
            && !state.done
        {
            state.done = true;
            let raw_text = update
                .raw_output
                .value()
                .map(format_json_output)
                .unwrap_or_default();
            let text = if !raw_text.is_empty() {
                raw_text
            } else {
                content_text
            };
            sink.emit(Output::ToolResult {
                tool_call_id: id,
                text,
                is_error,
                details: None,
            })
            .await?;
        }
        Ok(())
    }

    async fn finish(&mut self, sink: &dyn OutputSink) -> Result<(), Error> {
        let open = std::mem::take(&mut self.open_messages);
        for message_id in open {
            sink.emit(Output::MessageEnd { message_id }).await?;
        }
        Ok(())
    }
}

fn content_block_text_v2(block: &acp_v2::ContentBlock) -> String {
    match block {
        acp_v2::ContentBlock::Text(text) => text.text.clone(),
        acp_v2::ContentBlock::ResourceLink(link) => link.uri.clone(),
        acp_v2::ContentBlock::Resource(res) => match &res.resource {
            acp_v2::EmbeddedResourceResource::TextResourceContents(t) => t.text.clone(),
            acp_v2::EmbeddedResourceResource::BlobResourceContents(b) => b.uri.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn tool_content_text_v2(content: &acp_v2::ToolCallContent) -> String {
    match content {
        acp_v2::ToolCallContent::Content(c) => content_block_text_v2(&c.content),
        acp_v2::ToolCallContent::Diff(diff) => {
            serde_json::to_string(diff).unwrap_or_else(|_| "Edited file".into())
        }
        acp_v2::ToolCallContent::Terminal(t) => format!("terminal:{}", t.terminal_id.0),
        _ => String::new(),
    }
}

fn format_json_output(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn read_image_entry(image: &Value) -> Result<(&str, &str), Error> {
    let path = image
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| Error::Invalid("Attached image is missing a materialized path".into()))?;
    let media_type = image
        .get("mediaType")
        .or_else(|| image.get("mimeType"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| Error::Invalid("Attached image is missing a media type".into()))?;
    Ok((path, media_type))
}

fn append_image_file_references(
    mut message: String,
    images: Option<&Vec<Value>>,
) -> Result<String, Error> {
    let Some(images) = images else {
        return Ok(message);
    };
    if images.is_empty() {
        return Ok(message);
    }
    let mut lines = Vec::with_capacity(images.len());
    for image in images {
        let (path, media_type) = read_image_entry(image)?;
        lines.push(format!("[Attached image ({media_type}): {path}]"));
    }
    if !message.is_empty() {
        message.push_str("\n\n");
    }
    message.push_str(&lines.join("\n"));
    Ok(message)
}

#[derive(Clone, Copy, Debug, Default)]
struct PromptMediaCaps {
    image: bool,
    audio: bool,
    embedded_context: bool,
}

fn read_file_entry(file: &Value) -> Result<attachments::MaterializedFile, Error> {
    let name = file
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Invalid("attached file missing name".into()))?;
    let mime_type = file
        .get("mimeType")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Invalid("attached file missing mimeType".into()))?;
    let path = file
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Invalid("attached file missing path".into()))?;
    let bytes = file
        .get("bytes")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    Ok(attachments::MaterializedFile {
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        bytes,
        path: path.to_owned(),
    })
}

async fn read_and_encode_base64(path: &str, label: &str) -> Result<String, Error> {
    let bytes = tokio::fs::read(Path::new(path)).await.map_err(|error| {
        Error::Provider(format!("Failed to read attached {label} {path}: {error}"))
    })?;
    tokio::task::spawn_blocking(move || base64::engine::general_purpose::STANDARD.encode(bytes))
        .await
        .map_err(|error| Error::Provider(format!("Failed to encode attached {label}: {error}")))
}

async fn build_v2_prompt_blocks(
    mut message: String,
    images: Option<&Vec<Value>>,
    files: Option<&Vec<Value>>,
    caps: PromptMediaCaps,
) -> Result<Vec<acp_v2::ContentBlock>, Error> {
    let mut media_blocks = Vec::new();
    let mut fallback_files = Vec::new();
    let mut remaining_frame_bytes =
        attachments::MAX_ACP_INLINE_FRAME_BYTES.saturating_sub(message.len() as u64);
    if !caps.image {
        message = append_image_file_references(message, images)?;
    } else if let Some(images) = images {
        for image in images {
            let (path, media_type) = read_image_entry(image)?;
            let meta = tokio::fs::metadata(Path::new(path))
                .await
                .map_err(|error| {
                    Error::Provider(format!("Failed to stat attached image {path}: {error}"))
                })?;
            let frame_cost = attachments::inline_media_frame_cost(meta.len());
            if frame_cost <= remaining_frame_bytes {
                remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
                let encoded = read_and_encode_base64(path, "image").await?;
                media_blocks.push(acp_v2::ContentBlock::Image(acp_v2::ImageContent::new(
                    encoded,
                    media_type.to_owned(),
                )));
            } else {
                fallback_files.push(attachments::MaterializedFile {
                    name: Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("image")
                        .to_owned(),
                    mime_type: media_type.to_owned(),
                    bytes: meta.len(),
                    path: path.to_owned(),
                });
            }
        }
    }
    for entry in files.into_iter().flatten() {
        let file = read_file_entry(entry)?;
        let frame_cost = attachments::inline_media_frame_cost(file.bytes);
        let within_budget = frame_cost <= remaining_frame_bytes;
        if file.mime_type.starts_with("audio/")
            && within_budget
            && (caps.audio || caps.embedded_context)
        {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let encoded = read_and_encode_base64(&file.path, "audio").await?;
            if caps.audio {
                media_blocks.push(acp_v2::ContentBlock::Audio(acp_v2::AudioContent::new(
                    encoded,
                    file.mime_type,
                )));
            } else {
                let uri = reqwest::Url::from_file_path(&file.path)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|()| format!("file://{}", file.path));
                media_blocks.push(acp_v2::ContentBlock::Resource(
                    acp_v2::EmbeddedResource::new(
                        acp_v2::EmbeddedResourceResource::BlobResourceContents(
                            acp_v2::BlobResourceContents::new(encoded, uri)
                                .mime_type(file.mime_type),
                        ),
                    ),
                ));
            }
        } else if (file.mime_type.starts_with("video/") || file.mime_type == "application/pdf")
            && within_budget
            && caps.embedded_context
        {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let encoded = read_and_encode_base64(&file.path, "media").await?;
            let uri = reqwest::Url::from_file_path(&file.path)
                .map(|u| u.to_string())
                .unwrap_or_else(|()| format!("file://{}", file.path));
            media_blocks.push(acp_v2::ContentBlock::Resource(
                acp_v2::EmbeddedResource::new(
                    acp_v2::EmbeddedResourceResource::BlobResourceContents(
                        acp_v2::BlobResourceContents::new(encoded, uri).mime_type(file.mime_type),
                    ),
                ),
            ));
        } else {
            fallback_files.push(file);
        }
    }
    attachments::append_file_summary(&mut message, &fallback_files);
    let mut blocks = Vec::with_capacity(1 + media_blocks.len());
    blocks.push(acp_v2::ContentBlock::from(message));
    blocks.extend(media_blocks);
    Ok(blocks)
}

#[expect(
    clippy::too_many_arguments,
    reason = "handles ACP v1 fallback session setup, streaming projection, and cancel"
)]
async fn run_v1(
    runtime_id: &str,
    cwd: &str,
    request: &Value,
    journal: &mut journal::ProtocolSession,
    output: Arc<dyn OutputSink>,
    bridge: Arc<mcp::Bridge>,
    connection: &mut Connection,
    init: acp_v1::InitializeResponse,
    deferred_history: Option<&runtime::DeferredHistory>,
    signals: &ExecSignals,
) -> Result<Outcome, Error> {
    let supports_http_mcp = init.agent_capabilities.mcp_capabilities.http;
    let supports_load = init.agent_capabilities.load_session;
    let prompt_caps = PromptMediaCaps {
        image: init.agent_capabilities.prompt_capabilities.image,
        audio: init.agent_capabilities.prompt_capabilities.audio,
        embedded_context: init.agent_capabilities.prompt_capabilities.embedded_context,
    };

    let mcp_servers = if supports_http_mcp {
        let discovery = bridge.discovery_attempt()?;
        vec![acp_v1::McpServer::Http(
            acp_v1::McpServerHttp::new("maka", bridge.url.clone()).headers(vec![
                acp_v1::HttpHeader::new("Authorization", format!("Bearer {}", discovery.bearer())),
            ]),
        )]
    } else {
        Vec::new()
    };

    let mut resumed = false;
    let (session_id, mut config_options) = if supports_load
        && let Some(existing) = journal.native_session().map(str::to_owned)
    {
        let req =
            acp_v1::LoadSessionRequest::new(existing.clone(), cwd).mcp_servers(mcp_servers.clone());
        match rpc_raw(connection, req, RPC_TIMEOUT, signals).await {
            Ok(response) => {
                resumed = true;
                (existing, response.config_options.unwrap_or_default())
            }
            Err(RpcFailure::Execution(error)) => return Err(error),
            Err(RpcFailure::Protocol(error)) if is_session_missing_error(&error, &existing) => {
                tracing::warn!(%error, "ACP v1 loadSession unavailable; creating a fresh session");
                let created = rpc_simple(
                    connection,
                    acp_v1::NewSessionRequest::new(cwd).mcp_servers(mcp_servers),
                    RPC_TIMEOUT,
                    signals,
                )
                .await?;
                (
                    created.session_id.0.to_string(),
                    created.config_options.unwrap_or_default(),
                )
            }
            Err(RpcFailure::Protocol(error)) => return Err(Error::Provider(error.to_string())),
        }
    } else {
        let created = rpc_simple(
            connection,
            acp_v1::NewSessionRequest::new(cwd).mcp_servers(mcp_servers),
            RPC_TIMEOUT,
            signals,
        )
        .await?;
        (
            created.session_id.0.to_string(),
            created.config_options.unwrap_or_default(),
        )
    };

    if !resumed && journal.native_session().is_none() {
        journal.opened(session_id.clone())?;
    } else if !resumed {
        journal.replace_session(session_id.clone());
    }

    configure_v1_options(
        connection,
        &session_id,
        &mut config_options,
        request["model"].as_str(),
        request["effort"].as_str(),
        signals,
    )
    .await?;

    let mut message = request["message"].as_str().unwrap_or_default().to_owned();
    if let Some(history) = deferred_history {
        let last_delivered = resumed.then(|| journal.last_delivered_run()).flatten();
        history.apply(last_delivered, &mut message).await?;
    }
    let instructions_update = journal.instruction_update(request["instructions"].as_str());
    if let Some(update) = &instructions_update
        && !update.text.trim().is_empty()
    {
        message = format!("{}\n\n{message}", update.text);
    }

    let blocks = build_v1_prompt_blocks(
        message,
        request["images"].as_array(),
        request["files"].as_array(),
        prompt_caps,
    )
    .await?;

    journal
        .bind_task_record(NativeTask::CustomAcp {
            agent_id: runtime_id.to_owned(),
            session: session_id.clone(),
            protocol_version: 1,
        })
        .await?;
    bridge.admit()?;

    // Route the v1 PromptResponse through connection.events via on_receiving_result so
    // every preceding session/update notification is projected in wire order before finish().
    let observation = journal.observation();
    observation.turn_started();
    let mut projection = V1TurnProjection::new(session_id.clone());
    projection.clock = Some(crate::model_time::ModelTime::new());
    let tx = connection.send.clone();
    connection
        .request(acp_v1::PromptRequest::new(session_id.clone(), blocks))
        .on_receiving_result(move |result| async move {
            let _ = tx
                .send(Event::V1PromptResult(result.map_err(|e| e.to_string())))
                .await;
            Ok(())
        })
        .map_err(|e| Error::Provider(e.to_string()))?;

    let mut delivered = false;
    let mut cancel_deadline: Option<tokio::time::Instant> = None;
    let response = loop {
        let deadline_fut = async {
            match cancel_deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            () = signals.retired.cancelled() => return Err(Error::ObservationRetired),
            () = signals.bridge_failed.cancelled(), if cancel_deadline.is_none() => {
                bridge.close_admission();
                projection.finish(output.as_ref()).await?;
                return Err(Error::Unknown);
            }
            () = signals.cancellation.cancelled(), if cancel_deadline.is_none() => {
                bridge.close_admission();
                let _ = connection.notify(acp_v1::CancelNotification::new(session_id.clone()));
                cancel_deadline = Some(tokio::time::Instant::now() + runtime::INTERRUPT_TIMEOUT);
            }
            () = deadline_fut => {
                return Err(Error::CleanupUnconfirmed);
            }
            res = &mut connection.run => {
                projection.finish(output.as_ref()).await?;
                return Err(Error::Provider(match res {
                    Ok(()) => "ACP agent closed before completing prompt".into(),
                    Err(error) => error.to_string(),
                }));
            }
            event = connection.events.recv() => {
                let Some(event) = event else {
                    projection.finish(output.as_ref()).await?;
                    return Err(Error::Provider("ACP event channel closed".into()));
                };
                match event {
                    Event::V1Update(update) => {
                        let is_turn_output = update.session_id.0.as_ref() == session_id
                            && matches!(
                                update.update,
                                acp_v1::SessionUpdate::AgentMessageChunk(_)
                                    | acp_v1::SessionUpdate::AgentThoughtChunk(_)
                                    | acp_v1::SessionUpdate::ToolCall(_)
                                    | acp_v1::SessionUpdate::ToolCallUpdate(_)
                            );
                        if !delivered && is_turn_output {
                            delivered = true;
                            journal.confirm_delivery().await?;
                        }
                        projection.handle(*update, output.as_ref()).await?;
                    }
                    Event::V1PromptResult(result) => {
                        match result {
                            Ok(response) => break response,
                            Err(error) => {
                                observation.turn_finished();
                                bridge.close_admission();
                                projection.finish(output.as_ref()).await?;
                                return Ok(Outcome::Failed {
                                    message: error,
                                    code: Some("external_agent_failed".into()),
                                    recoverable: false,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    };
    observation.turn_finished();
    bridge.close_admission();
    let outcome = projection
        .finish_with_response(response, output.as_ref())
        .await?;
    if matches!(outcome, Outcome::Completed { .. }) {
        if !delivered {
            journal.confirm_delivery().await?;
        }
        if let Some(update) = instructions_update {
            journal.confirm_instructions(update).await?;
        }
    }
    Ok(outcome)
}

struct V1TurnProjection {
    session_id: String,
    clock: Option<crate::model_time::ModelTime>,
    active_message: Option<String>,
    last_message_id: Option<String>,
    message_seq: u64,
    tools: BTreeMap<String, ToolState>,
}

impl V1TurnProjection {
    fn new(session_id: String) -> Self {
        Self {
            session_id,
            clock: None,
            active_message: None,
            last_message_id: None,
            message_seq: 0,
            tools: BTreeMap::new(),
        }
    }

    async fn emit_delta(
        &mut self,
        text: String,
        thinking: bool,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if text.is_empty() {
            return Ok(());
        }
        let id = match &self.active_message {
            Some(id) => id.clone(),
            None => {
                self.message_seq += 1;
                let id = format!("acp-v1-msg-{}", self.message_seq);
                sink.emit(Output::MessageStart {
                    message_id: id.clone(),
                })
                .await?;
                self.active_message = Some(id.clone());
                id
            }
        };
        if !thinking {
            self.last_message_id = Some(id.clone());
        }
        sink.emit(if thinking {
            Output::ThinkingDelta {
                message_id: id,
                text,
            }
        } else {
            Output::OutputDelta {
                message_id: id,
                text,
            }
        })
        .await?;
        Ok(())
    }

    async fn handle(
        &mut self,
        notification: acp_v1::SessionNotification,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if notification.session_id.0.as_ref() != self.session_id {
            return Ok(());
        }
        match notification.update {
            acp_v1::SessionUpdate::AgentMessageChunk(chunk) => {
                self.emit_delta(content_block_text_v1(&chunk.content), false, sink)
                    .await?;
            }
            acp_v1::SessionUpdate::AgentThoughtChunk(chunk) => {
                self.emit_delta(content_block_text_v1(&chunk.content), true, sink)
                    .await?;
            }
            acp_v1::SessionUpdate::ToolCall(call) => {
                let id = call.tool_call_id.0.to_string();
                if let Some(clock) = &mut self.clock {
                    clock.observe_tool(
                        &id,
                        matches!(
                            call.status,
                            acp_v1::ToolCallStatus::Completed | acp_v1::ToolCallStatus::Failed
                        ),
                    );
                }
                let name = if call.title.trim().is_empty() {
                    "tool".into()
                } else {
                    call.title
                };
                let entry = self.tools.entry(id.clone()).or_insert_with(|| ToolState {
                    started: false,
                    done: false,
                    name: name.clone(),
                });
                if !entry.started {
                    entry.started = true;
                    sink.emit(Output::ToolStart {
                        tool_call_id: id,
                        name,
                        input: call.raw_input.unwrap_or(Value::Null),
                    })
                    .await?;
                }
            }
            acp_v1::SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.0.to_string();
                let terminal_status = update.fields.status.and_then(|status| match status {
                    acp_v1::ToolCallStatus::Completed => Some(false),
                    acp_v1::ToolCallStatus::Failed => Some(true),
                    _ => None,
                });
                if let Some(clock) = &mut self.clock {
                    clock.observe_tool(&id, terminal_status.is_some());
                }
                let name = update
                    .fields
                    .title
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or("tool")
                    .to_owned();
                let entry = self.tools.entry(id.clone()).or_insert_with(|| ToolState {
                    started: false,
                    done: false,
                    name: name.clone(),
                });
                if !entry.started {
                    entry.started = true;
                    sink.emit(Output::ToolStart {
                        tool_call_id: id.clone(),
                        name: entry.name.clone(),
                        input: update.fields.raw_input.clone().unwrap_or(Value::Null),
                    })
                    .await?;
                }
                let content_text = update
                    .fields
                    .content
                    .as_ref()
                    .map(|items| {
                        items
                            .iter()
                            .map(tool_content_text_v1)
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                if terminal_status.is_none() && !content_text.is_empty() {
                    sink.emit(Output::ToolProgress {
                        tool_call_id: id.clone(),
                        text: content_text.clone(),
                    })
                    .await?;
                }
                if let Some(is_error) = terminal_status
                    && let Some(state) = self.tools.get_mut(&id)
                    && !state.done
                {
                    state.done = true;
                    let raw_text = update
                        .fields
                        .raw_output
                        .as_ref()
                        .map(format_json_output)
                        .unwrap_or_default();
                    let text = if !raw_text.is_empty() {
                        raw_text
                    } else {
                        content_text
                    };
                    sink.emit(Output::ToolResult {
                        tool_call_id: id,
                        text,
                        is_error,
                        details: None,
                    })
                    .await?;
                }
            }
            acp_v1::SessionUpdate::SessionInfoUpdate(info) => {
                if let Some(title) = info
                    .title
                    .value()
                    .and_then(|raw| maka_session_title::normalize(raw))
                {
                    sink.emit(Output::SessionTitle { title }).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn finish(&mut self, sink: &dyn OutputSink) -> Result<(), Error> {
        if let Some(message_id) = self.active_message.take() {
            sink.emit(Output::MessageEnd { message_id }).await?;
        }
        Ok(())
    }

    async fn finish_with_response(
        &mut self,
        response: acp_v1::PromptResponse,
        sink: &dyn OutputSink,
    ) -> Result<Outcome, Error> {
        if let Some(usage) = response.usage {
            sink.turn_usage(
                TurnUsage {
                    tokens: ModelUsage {
                        input_tokens: Some(usage.input_tokens),
                        output_tokens: Some(usage.output_tokens),
                        cache_read_tokens: usage.cached_read_tokens,
                        cache_write_tokens: usage.cached_write_tokens,
                        reasoning_tokens: usage.thought_tokens,
                    },
                    total_tokens: Some(usage.total_tokens),
                    duration_ms: None,
                },
                self.clock
                    .as_ref()
                    .and_then(crate::model_time::ModelTime::millis),
            )
            .await?;
        }
        self.finish(sink).await?;
        Ok(match response.stop_reason {
            acp_v1::StopReason::EndTurn => Outcome::Completed {
                message_id: self.last_message_id.clone(),
            },
            acp_v1::StopReason::Cancelled => Outcome::Cancelled {
                reason: Some("agent cancelled the prompt".into()),
            },
            reason => Outcome::Failed {
                message: format!("ACP agent stopped before completing: {reason:?}"),
                code: Some("external_agent_incomplete".into()),
                recoverable: false,
            },
        })
    }
}

fn content_block_text_v1(block: &acp_v1::ContentBlock) -> String {
    match block {
        acp_v1::ContentBlock::Text(text) => text.text.clone(),
        acp_v1::ContentBlock::ResourceLink(link) => link.uri.clone(),
        acp_v1::ContentBlock::Resource(res) => match &res.resource {
            acp_v1::EmbeddedResourceResource::TextResourceContents(t) => t.text.clone(),
            acp_v1::EmbeddedResourceResource::BlobResourceContents(b) => b.uri.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn tool_content_text_v1(content: &acp_v1::ToolCallContent) -> String {
    match content {
        acp_v1::ToolCallContent::Content(c) => content_block_text_v1(&c.content),
        acp_v1::ToolCallContent::Diff(diff) => format!("Edited {}", diff.path.display()),
        acp_v1::ToolCallContent::Terminal(t) => format!("terminal:{}", t.terminal_id.0),
        _ => String::new(),
    }
}

async fn configure_v1_options(
    connection: &mut Connection,
    session_id: &str,
    options: &mut Vec<acp_v1::SessionConfigOption>,
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
    signals: &ExecSignals,
) -> Result<(), Error> {
    let pairs = [
        (
            acp_v1::SessionConfigOptionCategory::Model,
            requested_model.filter(|m| *m != DEFAULT_MODEL_ID),
        ),
        (
            acp_v1::SessionConfigOptionCategory::ThoughtLevel,
            requested_effort,
        ),
    ];
    for (category, desired) in pairs {
        let Some(desired) = desired else {
            continue;
        };
        let required = category == acp_v1::SessionConfigOptionCategory::Model;
        let Some(opt) = options
            .iter()
            .find(|opt| opt.category == Some(category.clone()))
        else {
            if required {
                return Err(Error::Invalid(format!(
                    "ACP agent does not expose model selection for '{desired}'"
                )));
            }
            continue;
        };
        let acp_v1::SessionConfigKind::Select(select) = &opt.kind else {
            if required {
                return Err(Error::Invalid(format!(
                    "ACP agent model option is not selectable for '{desired}'"
                )));
            }
            continue;
        };
        if select.current_value.0.as_ref() == desired {
            continue;
        }
        let valid = match &select.options {
            acp_v1::SessionConfigSelectOptions::Ungrouped(items) => {
                items.iter().any(|i| i.value.0.as_ref() == desired)
            }
            acp_v1::SessionConfigSelectOptions::Grouped(groups) => groups
                .iter()
                .any(|g| g.options.iter().any(|i| i.value.0.as_ref() == desired)),
            _ => false,
        };
        if !valid {
            if required {
                return Err(Error::Invalid(format!(
                    "ACP agent does not offer requested model '{desired}'"
                )));
            }
            continue;
        }
        let req = acp_v1::SetSessionConfigOptionRequest::new(
            session_id.to_owned(),
            opt.id.clone(),
            acp_v1::SessionConfigValueId::new(desired.to_owned()),
        );
        let response = rpc_simple(connection, req, RPC_TIMEOUT, signals).await?;
        *options = response.config_options;
    }
    Ok(())
}

async fn build_v1_prompt_blocks(
    mut message: String,
    images: Option<&Vec<Value>>,
    files: Option<&Vec<Value>>,
    caps: PromptMediaCaps,
) -> Result<Vec<acp_v1::ContentBlock>, Error> {
    let mut media_blocks = Vec::new();
    let mut fallback_files = Vec::new();
    let mut remaining_frame_bytes =
        attachments::MAX_ACP_INLINE_FRAME_BYTES.saturating_sub(message.len() as u64);
    if !caps.image {
        message = append_image_file_references(message, images)?;
    } else if let Some(images) = images {
        for image in images {
            let (path, media_type) = read_image_entry(image)?;
            let meta = tokio::fs::metadata(Path::new(path))
                .await
                .map_err(|error| {
                    Error::Provider(format!("Failed to stat attached image {path}: {error}"))
                })?;
            let frame_cost = attachments::inline_media_frame_cost(meta.len());
            if frame_cost <= remaining_frame_bytes {
                remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
                let encoded = read_and_encode_base64(path, "image").await?;
                media_blocks.push(acp_v1::ContentBlock::Image(acp_v1::ImageContent::new(
                    encoded,
                    media_type.to_owned(),
                )));
            } else {
                fallback_files.push(attachments::MaterializedFile {
                    name: Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("image")
                        .to_owned(),
                    mime_type: media_type.to_owned(),
                    bytes: meta.len(),
                    path: path.to_owned(),
                });
            }
        }
    }
    for entry in files.into_iter().flatten() {
        let file = read_file_entry(entry)?;
        let frame_cost = attachments::inline_media_frame_cost(file.bytes);
        let within_budget = frame_cost <= remaining_frame_bytes;
        if file.mime_type.starts_with("audio/")
            && within_budget
            && (caps.audio || caps.embedded_context)
        {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let encoded = read_and_encode_base64(&file.path, "audio").await?;
            if caps.audio {
                media_blocks.push(acp_v1::ContentBlock::Audio(acp_v1::AudioContent::new(
                    encoded,
                    file.mime_type,
                )));
            } else {
                let uri = reqwest::Url::from_file_path(&file.path)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|()| format!("file://{}", file.path));
                media_blocks.push(acp_v1::ContentBlock::Resource(
                    acp_v1::EmbeddedResource::new(
                        acp_v1::EmbeddedResourceResource::BlobResourceContents(
                            acp_v1::BlobResourceContents::new(encoded, uri)
                                .mime_type(file.mime_type),
                        ),
                    ),
                ));
            }
        } else if (file.mime_type.starts_with("video/") || file.mime_type == "application/pdf")
            && within_budget
            && caps.embedded_context
        {
            remaining_frame_bytes = remaining_frame_bytes.saturating_sub(frame_cost);
            let encoded = read_and_encode_base64(&file.path, "media").await?;
            let uri = reqwest::Url::from_file_path(&file.path)
                .map(|u| u.to_string())
                .unwrap_or_else(|()| format!("file://{}", file.path));
            media_blocks.push(acp_v1::ContentBlock::Resource(
                acp_v1::EmbeddedResource::new(
                    acp_v1::EmbeddedResourceResource::BlobResourceContents(
                        acp_v1::BlobResourceContents::new(encoded, uri).mime_type(file.mime_type),
                    ),
                ),
            ));
        } else {
            fallback_files.push(file);
        }
    }
    attachments::append_file_summary(&mut message, &fallback_files);
    let mut blocks = Vec::with_capacity(1 + media_blocks.len());
    blocks.push(acp_v1::ContentBlock::from(message));
    blocks.extend(media_blocks);
    Ok(blocks)
}

pub(super) async fn replay(
    requested_model: Option<&str>,
    session: &str,
    protocol_version: u8,
    admitted_steering_batches: u64,
    input: &mut replay::Stream,
    stream: &mut replay::Stream,
    output: &dyn OutputSink,
) -> Result<Outcome, Error> {
    let mut last_setup_id: Option<Value> = None;
    let mut prompt_ids: Vec<Value> = Vec::new();
    while let Some(row) = input.next().await? {
        if row.get("method").and_then(Value::as_str) == Some("session/prompt")
            && row.pointer("/params/sessionId").and_then(Value::as_str) == Some(session)
            && let Some(id) = row.get("id").cloned()
        {
            prompt_ids.push(id);
        } else if prompt_ids.is_empty()
            && row.get("method").is_some()
            && let Some(id) = row.get("id").cloned()
        {
            last_setup_id = Some(id);
        }
    }
    if prompt_ids.is_empty() {
        return Err(Error::Unknown);
    }

    let mut setup_done = last_setup_id.is_none();
    match protocol_version {
        1 => {
            if admitted_steering_batches != 0 || prompt_ids.len() != 1 {
                return Err(Error::Unknown);
            }
            let prompt_id = &prompt_ids[0];
            let mut projection = V1TurnProjection::new(session.to_owned());
            while let Some(row) = stream.next().await? {
                if !setup_done {
                    if row.get("id") == last_setup_id.as_ref() && row.get("result").is_some() {
                        setup_done = true;
                    }
                    continue;
                }
                if row.get("method").and_then(Value::as_str) == Some("session/update") {
                    if let Some(params) = row.get("params")
                        && let Ok(notification) =
                            serde_json::from_value::<acp_v1::SessionNotification>(params.clone())
                    {
                        projection.handle(notification, output).await?;
                    }
                    continue;
                }
                if row.get("id") == Some(prompt_id) {
                    if let Some(result) = row.get("result") {
                        let response: acp_v1::PromptResponse =
                            serde_json::from_value(result.clone()).map_err(|_| Error::Unknown)?;
                        return projection.finish_with_response(response, output).await;
                    }
                    if let Some(error) = row.get("error") {
                        projection.finish(output).await?;
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| error.to_string());
                        return Ok(Outcome::Failed {
                            message,
                            code: Some("external_agent_failed".into()),
                            recoverable: false,
                        });
                    }
                    return Err(Error::Unknown);
                }
            }
            Err(Error::Unknown)
        }
        2 => {
            let expected_prompts = 1usize
                .checked_add(
                    usize::try_from(admitted_steering_batches).map_err(|_| Error::Unknown)?,
                )
                .ok_or(Error::Unknown)?;
            if prompt_ids.len() < expected_prompts {
                return Err(Error::Unknown);
            }
            let initial_id = prompt_ids[0].clone();
            let mut pending_ids: Vec<Value> = prompt_ids;
            let initial_model = requested_model
                .filter(|m| *m != DEFAULT_MODEL_ID)
                .map(str::to_owned);
            let mut projection = V2TurnProjection::new(session.to_owned(), initial_model);
            let mut children = BTreeSet::new();
            let mut initial_acked = false;

            while let Some(row) = stream.next().await? {
                if let Some(result) = row.get("result")
                    && let Some(options) = result.get("configOptions")
                    && let Ok(parsed) =
                        serde_json::from_value::<Vec<acp_v2::SessionConfigOption>>(options.clone())
                    && let Some(model) = current_v2_model(&parsed)
                {
                    projection.model = Some(model);
                }

                if !setup_done {
                    if row.get("id") == last_setup_id.as_ref() && row.get("result").is_some() {
                        setup_done = true;
                        projection.mark_prompt_submitted();
                    }
                    continue;
                }

                if row.get("method").and_then(Value::as_str) == Some("session/update") {
                    if let Some(params) = row.get("params")
                        && let Ok(notification) = serde_json::from_value::<
                            acp_v2::UpdateSessionNotification,
                        >(params.clone())
                        && is_root_v2_update(session, &mut children, &notification)
                    {
                        projection.mark_prompt_submitted();
                        projection.handle(notification, output).await?;
                    }
                    if initial_acked && pending_ids.is_empty() && projection.is_turn_done() {
                        projection.finish(output).await?;
                        return Ok(projection.outcome());
                    }
                    continue;
                }

                if let Some(id) = row.get("id")
                    && let Some(pos) = pending_ids.iter().position(|candidate| candidate == id)
                {
                    let matched_id = pending_ids.remove(pos);
                    let Some(result) = row.get("result") else {
                        if matched_id == initial_id
                            && let Some(error) = row.get("error")
                        {
                            projection.finish(output).await?;
                            let message = error
                                .get("message")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| error.to_string());
                            return Ok(Outcome::Failed {
                                message,
                                code: Some("external_agent_failed".into()),
                                recoverable: false,
                            });
                        }
                        return Err(Error::Unknown);
                    };
                    let response: acp_v2::PromptResponse =
                        serde_json::from_value(result.clone()).map_err(|_| Error::Unknown)?;
                    projection.mark_prompt_submitted();
                    if matched_id == initial_id {
                        initial_acked = true;
                        projection.accept_initial_prompt(response.message_id.0.to_string());
                    } else {
                        projection.accept_steer_prompt(response.message_id.0.to_string());
                    }
                    if initial_acked && pending_ids.is_empty() && projection.is_turn_done() {
                        projection.finish(output).await?;
                        return Ok(projection.outcome());
                    }
                }
            }
            if initial_acked && pending_ids.is_empty() && projection.is_turn_done() {
                projection.finish(output).await?;
                return Ok(projection.outcome());
            }
            Err(Error::Unknown)
        }
        _ => Err(Error::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn node_script_command(dir: &Path, filename: &str, source: &str) -> NativeCommand {
        let script = dir.join(filename);
        fs::write(&script, source).expect("write mock ACP script");
        NativeCommand {
            executable: "node".into(),
            args: vec![script.to_string_lossy().into_owned()],
            env: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn negotiates_v2_and_uses_auth_options_and_quota() {
        let dir = TempDir::new().expect("temp dir");
        let v2_agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 2,
        info: { name: 'mock-v2', version: '2.1.0', title: 'Mock ACP v2' },
        capabilities: {
          auth: { status: {} },
          quota: {},
          session: {
            options: {},
            systemPrompt: {},
            mcp: { http: {} },
            delete: {},
          },
        },
        authMethods: [],
      },
    });
  } else if (method === 'auth/status') {
    send({ jsonrpc: '2.0', id, result: { state: 'authenticated', accounts: [] } });
  } else if (method === 'session/options') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        configOptions: [
          {
            configId: 'model',
            name: 'Model',
            category: 'model',
            type: 'select',
            currentValue: 'v2-pro',
            options: [
              { value: 'v2-pro', name: 'V2 Pro' },
              { value: 'v2-fast', name: 'V2 Fast' },
            ],
          },
          {
            configId: 'thought',
            name: 'Thinking',
            category: 'thought_level',
            type: 'select',
            currentValue: 'medium',
            options: [
              { value: 'low', name: 'Low' },
              { value: 'medium', name: 'Medium' },
              { value: 'high', name: 'High' },
            ],
          },
        ],
      },
    });
  } else if (method === 'quota/status') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        pools: [
          {
            poolId: 'primary',
            label: 'Primary',
            meters: [
              { meterId: '5h', label: '5h', usedPercent: 25.0, window: '5h' },
            ],
          },
        ],
      },
    });
  } else if (method === 'session/new') {
    send({ jsonrpc: '2.0', id, error: { code: -32000, message: 'session/new must not be called when session/options is advertised' } });
  } else {
    send({ jsonrpc: '2.0', id, error: { code: -32601, message: 'unknown method ' + method } });
  }
});
"#;
        let cmd = node_script_command(dir.path(), "mock_v2.cjs", v2_agent);
        let cwd = dir.path().to_string_lossy().into_owned();

        let discovered = discover("mock-v2", "Mock V2", &cmd, &cwd, CancellationToken::new())
            .await
            .expect("v2 discovery succeeds");

        assert_eq!(
            discovered["protocolVersion"], "ACP v2",
            "discovered={discovered}"
        );
        assert_eq!(discovered["usageLimits"], true);
        assert_eq!(discovered["installation"]["kind"], "available");
        assert_eq!(discovered["authentication"]["kind"], "authenticated");
        assert_eq!(discovered["models"]["kind"], "ok");
        let models = discovered["models"]["models"]
            .as_array()
            .expect("models array");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["id"], "v2-pro");
        assert_eq!(models[0]["effortLevels"], json!(["low", "medium", "high"]));
        assert_eq!(models[0]["defaultEffort"], "medium");

        let limits = usage_limits(&cmd, &cwd, CancellationToken::new())
            .await
            .expect("v2 quota query succeeds");
        assert_eq!(limits["kind"], "ready");
        let list = limits["limits"].as_array().expect("limits array");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["kind"], "window");
        assert_eq!(list[0]["usedPercent"], 25.0);
    }

    #[tokio::test]
    async fn falls_back_to_v1_automatically() {
        let dir = TempDir::new().expect("temp dir");
        let v1_agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 1,
        agentInfo: { name: 'mock-v1', version: '1.0.0', title: 'Mock ACP v1' },
        agentCapabilities: {},
        authMethods: [],
      },
    });
  } else if (method === 'session/new') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        sessionId: 'sess-v1-1',
        configOptions: [
          {
            id: 'model',
            name: 'Model',
            category: 'model',
            type: 'select',
            currentValue: 'v1-base',
            options: [{ value: 'v1-base', name: 'V1 Base' }],
          },
        ],
      },
    });
  } else {
    send({ jsonrpc: '2.0', id, error: { code: -32601, message: 'unknown method ' + method } });
  }
});
"#;
        let cmd = node_script_command(dir.path(), "mock_v1.cjs", v1_agent);
        let cwd = dir.path().to_string_lossy().into_owned();

        let discovered = discover("mock-v1", "Mock V1", &cmd, &cwd, CancellationToken::new())
            .await
            .expect("v1 discovery succeeds");

        assert_eq!(
            discovered["protocolVersion"], "ACP v1",
            "discovered={discovered}"
        );
        assert_eq!(discovered["usageLimits"], false);
        assert_eq!(discovered["installation"]["kind"], "available");
        assert_eq!(discovered["models"]["kind"], "ok");
        let models = discovered["models"]["models"]
            .as_array()
            .expect("models array");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "v1-base");
    }

    struct VecSink(tokio::sync::Mutex<Vec<Output>>);
    impl OutputSink for VecSink {
        fn emit(&self, output: Output) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async move {
                self.0.lock().await.push(output);
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct TimedUsageSink {
        usages: tokio::sync::Mutex<Vec<(TurnUsage, Option<u64>)>>,
    }
    impl OutputSink for TimedUsageSink {
        fn turn_usage(
            &self,
            usage: TurnUsage,
            model_time_ms: Option<u64>,
        ) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async move {
                self.usages.lock().await.push((usage, model_time_ms));
                Ok(())
            })
        }
        fn emit(&self, _output: Output) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn custom_acp_v1_and_v2_live_projections_report_model_time_and_deduct_tool_wait() {
        let mut v1 = V1TurnProjection::new("s_v1".into());
        let v1_started = std::time::Instant::now();
        v1.clock = Some(crate::model_time::ModelTime::new());
        let v1_sink = TimedUsageSink::default();
        tokio::time::sleep(Duration::from_millis(25)).await;
        let instant_fail: acp_v1::SessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc_fail",
                "title": "read_file",
                "status": "failed"
            }
        }))
        .unwrap();
        v1.handle(instant_fail, &v1_sink).await.unwrap();
        let v1_tool_started = std::time::Instant::now();
        let start: acp_v1::SessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc_1",
                "title": "bash",
                "status": "in_progress"
            }
        }))
        .unwrap();
        v1.handle(start, &v1_sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        let v1_tool_wait_ms = v1_tool_started.elapsed().as_millis() as u64;
        let finish: acp_v1::SessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v1",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc_1",
                "status": "completed"
            }
        }))
        .unwrap();
        v1.handle(finish, &v1_sink).await.unwrap();
        let resp: acp_v1::PromptResponse = serde_json::from_value(json!({
            "stopReason": "end_turn",
            "usage": { "inputTokens": 50, "outputTokens": 25, "totalTokens": 75 }
        }))
        .unwrap();
        v1.finish_with_response(resp, &v1_sink).await.unwrap();
        let v1_total_ms = v1_started.elapsed().as_millis() as u64;
        let v1_usages = v1_sink.usages.lock().await;
        assert_eq!(v1_usages.len(), 1);
        assert_eq!(v1_usages[0].0.tokens.output_tokens, Some(25));
        let v1_ms = v1_usages[0].1.expect("v1 live model_time_ms");
        assert!(
            v1_ms > 0 && v1_total_ms.saturating_sub(v1_ms) >= v1_tool_wait_ms.saturating_sub(15),
            "expected v1 tool wait ({v1_tool_wait_ms}ms) deducted from total ({v1_total_ms}ms), got {v1_ms}ms"
        );

        let mut v2 = V2TurnProjection::new("s_v2".into(), Some("m1".into()));
        let v2_t1_started = std::time::Instant::now();
        v2.enable_model_time();
        v2.mark_prompt_submitted();
        let v2_sink = TimedUsageSink::default();
        let running: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": { "sessionUpdate": "state_update", "state": "running" }
        }))
        .unwrap();
        v2.handle(running.clone(), &v2_sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
        let v2_tool_started = std::time::Instant::now();
        let tool_start: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc_v2",
                "title": "bash",
                "status": "in_progress"
            }
        }))
        .unwrap();
        v2.handle(tool_start, &v2_sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        let v2_tool_wait_ms = v2_tool_started.elapsed().as_millis() as u64;
        let tool_done: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc_v2",
                "status": "completed"
            }
        }))
        .unwrap();
        v2.handle(tool_done, &v2_sink).await.unwrap();
        let idle1: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "state_update",
                "state": "idle",
                "stopReason": "end_turn",
                "usage": { "inputTokens": 40, "outputTokens": 20, "totalTokens": 60 }
            }
        }))
        .unwrap();
        v2.handle(idle1, &v2_sink).await.unwrap();
        let v2_t1_total_ms = v2_t1_started.elapsed().as_millis() as u64;

        v2.accept_steer_prompt("u2".into());
        let v2_t2_started = std::time::Instant::now();
        v2.handle(running, &v2_sink).await.unwrap();
        let bg_term: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "terminal_update",
                "terminalId": "bg_term",
                "command": "tail -f app.log"
            }
        }))
        .unwrap();
        v2.handle(bg_term, &v2_sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let msg_chunk: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m_bg",
                "content": { "type": "text", "text": "watching logs" }
            }
        }))
        .unwrap();
        v2.handle(msg_chunk, &v2_sink).await.unwrap();
        let idle2: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "state_update",
                "state": "idle",
                "stopReason": "end_turn",
                "usage": { "inputTokens": 80, "outputTokens": 30, "totalTokens": 110 }
            }
        }))
        .unwrap();
        v2.handle(idle2, &v2_sink).await.unwrap();
        let v2_t2_total_ms = v2_t2_started.elapsed().as_millis() as u64;

        let v2_usages = v2_sink.usages.lock().await;
        assert_eq!(v2_usages.len(), 2);
        let t1 = v2_usages[0].1.expect("v2 turn 1 model_time_ms");
        let t2 = v2_usages[1]
            .1
            .expect("v2 turn 2 with open background terminal must preserve model_time_ms");
        assert!(
            t1 > 0 && v2_t1_total_ms.saturating_sub(t1) >= v2_tool_wait_ms.saturating_sub(15),
            "expected v2 turn 1 tool wait ({v2_tool_wait_ms}ms) deducted from total ({v2_t1_total_ms}ms), got {t1}ms"
        );
        assert!(
            t2 >= 20 && t2 <= v2_t2_total_ms + 5,
            "expected v2 turn 2 to preserve generation time with open background terminal (total={v2_t2_total_ms}ms), got {t2}ms"
        );

        let mut v2_replay = V2TurnProjection::new("s_v2".into(), Some("m1".into()));
        v2_replay.mark_prompt_submitted();
        let replay_sink = TimedUsageSink::default();
        let idle_replay: acp_v2::UpdateSessionNotification = serde_json::from_value(json!({
            "sessionId": "s_v2",
            "update": {
                "sessionUpdate": "state_update",
                "state": "idle",
                "stopReason": "end_turn",
                "usage": { "inputTokens": 10, "outputTokens": 5, "totalTokens": 15 }
            }
        }))
        .unwrap();
        v2_replay.handle(idle_replay, &replay_sink).await.unwrap();
        assert_eq!(replay_sink.usages.lock().await[0].1, None);
    }

    struct ChannelSteer {
        rx: tokio::sync::mpsc::Receiver<Value>,
        buffered: Option<Value>,
    }
    impl V2SteerSource for ChannelSteer {
        fn ready(&self) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async {
                if self.buffered.is_some() {
                    return Ok(());
                }
                std::future::pending().await
            })
        }
        fn take(&mut self) -> BoxFuture<'_, Result<Option<Value>, Error>> {
            Box::pin(async { Ok(self.buffered.take().or_else(|| self.rx.try_recv().ok())) })
        }
    }

    #[tokio::test]
    async fn v2_turn_supports_mid_turn_steer_and_content_tool_result() {
        let dir = TempDir::new().expect("temp dir");
        // Models the real ACP v2 timing observed in oi: second prompt is acknowledged
        // right after the first segment goes idle, then runs a follow-up segment.
        let steer_agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
let queuedSteer = null;
let promptCount = 0;
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method, params } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 2,
        info: { name: 'mock-steer', version: '2.0.0' },
        capabilities: { session: {} },
        authMethods: [],
      },
    });
  } else if (method === 'session/new') {
    send({ jsonrpc: '2.0', id, result: { sessionId: 's_steer', configOptions: [] } });
  } else if (method === 'session/prompt') {
    promptCount += 1;
    if (promptCount === 1) {
      send({ jsonrpc: '2.0', id, result: { messageId: 'u1' } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'state_update', state: 'running' } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'tool_call_update', toolCallId: 'tc1', title: 'bash', status: 'in_progress', rawInput: { cmd: 'echo hi' } } } });
      setTimeout(() => {
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'tool_call_update', toolCallId: 'tc1', status: 'completed', content: [{ type: 'content', content: { type: 'text', text: 'tool-out' } }] } } });
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm1', content: { type: 'text', text: 'part1' } } } });
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'usage_update', used: 1200, size: 128000 } } });
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
        if (queuedSteer) {
          const s = queuedSteer;
          queuedSteer = null;
          send({ jsonrpc: '2.0', id: s.id, result: { messageId: 'u2' } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'state_update', state: 'running' } } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm2', content: { type: 'text', text: 'steered:' + s.text } } } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_steer', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
        }
      }, 150);
    } else {
      queuedSteer = { id, text: params.prompt[0].text };
    }
  } else if (method === 'session/close') {
    send({ jsonrpc: '2.0', id, result: {} });
  }
});
"#;
        let cmd = node_script_command(dir.path(), "mock_steer.cjs", steer_agent);
        let cwd = dir.path().to_string_lossy().into_owned();
        let resolved = runtime::resolve(&cmd, &cwd)
            .await
            .require()
            .expect("node resolved");
        let spec = ProbeSpec::from_resolved(resolved, &cmd, &cwd);
        let guard = ProbeGuard::new();
        let mut conn = Connection::from_spawner(spec, guard.children.clone());
        let signals = ExecSignals::probe(CancellationToken::new());
        wait_initialized(&mut conn, DISCOVERY_TIMEOUT, &signals)
            .await
            .expect("init");
        let created = rpc_simple(
            &mut conn,
            acp_v2::NewSessionRequest::new(&cwd),
            RPC_TIMEOUT,
            &signals,
        )
        .await
        .expect("session/new");
        let session_id = created.session_id.0.to_string();
        let mut projection = V2TurnProjection::new(session_id.clone(), Some("v2-pro".into()));
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let (_tx, rx) = tokio::sync::mpsc::channel(4);
        let mut steer = ChannelSteer {
            rx,
            buffered: Some(json!({"message": "STEER_NOW", "images": []})),
        };
        let outcome = drive_v2_turn(
            &mut conn,
            &session_id,
            vec![acp_v2::ContentBlock::from("initial")],
            PromptMediaCaps::default(),
            &mut projection,
            &sink,
            &mut steer,
            None,
            None,
            &signals,
        )
        .await
        .expect("v2 steered turn succeeds");
        conn.close();
        drop(conn);
        guard.cleanup().await.expect("probe cleanup");

        let events_dbg = sink.0.lock().await;
        assert!(
            matches!(outcome, Outcome::Completed { message_id: Some(ref id) } if id == "m2"),
            "outcome={outcome:?}, events={events_dbg:?}"
        );
        drop(events_dbg);
        let events = sink.0.lock().await;
        assert!(events.iter().any(|e| matches!(e, Output::ToolResult { tool_call_id, text, is_error: false, .. } if tool_call_id == "tc1" && text == "tool-out")));
        assert!(
            events.iter().any(
                |e| matches!(e, Output::OutputDelta { text, .. } if text == "steered:STEER_NOW")
            )
        );
        assert!(events.iter().any(
            |e| matches!(e, Output::ContextUsage(u) if u.used == 1200 && u.window.get() == 128000)
        ));
    }

    #[test]
    fn custom_acp_config_validation_rejects_reserved_and_accepts_valid() {
        let valid = maka_agent_api::executor::CustomAcpAgent {
            name: "OpenCode".into(),
            enabled: true,
            executable: "opencode".into(),
            args: vec!["acp".into()],
            env: BTreeMap::new(),
        };
        assert!(valid.validate("opencode").is_ok());
        assert!(valid.validate("codex").is_err());
        assert!(valid.validate("claude").is_err());
        assert!(valid.validate("antigravity").is_err());

        let legacy: ExternalConfiguration =
            serde_json::from_value(json!({"runtimes": {"codex": true}})).expect("legacy config");
        assert!(legacy.acp_agents.is_empty());
        assert!(legacy.has_enabled_runtime());
    }

    #[tokio::test]
    async fn probe_accepts_only_initialized_acp_peers() {
        let dir = TempDir::new().expect("temp dir");
        let acp_script = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 1,
        agentInfo: { name: 'probe-v1', version: '1.0.0' },
        agentCapabilities: {},
        authMethods: [],
      },
    });
  }
});
"#;
        let acp = node_script_command(dir.path(), "probe_acp.cjs", acp_script);
        let plain = node_script_command(dir.path(), "probe_plain.cjs", "process.exit(1);");
        let cwd = dir.path().to_string_lossy().into_owned();
        assert!(
            probe(&acp, &cwd, CancellationToken::new())
                .await
                .expect("ACP probe")
        );
        assert!(
            !probe(&plain, &cwd, CancellationToken::new())
                .await
                .expect("non-ACP probe")
        );
    }

    #[tokio::test]
    async fn test_connection_reports_connected_metadata_and_passes_env() {
        let dir = TempDir::new().expect("temp dir");
        let cwd = dir.path().to_string_lossy().into_owned();
        let v2_agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 2,
        info: {
          name: 'mock-v2',
          version: process.env.MOCK_ACP_VERSION || '2.0.0',
          title: process.env.MOCK_ACP_TITLE || undefined,
        },
        capabilities: {},
        authMethods: [],
      },
    });
  }
});
"#;
        let script = dir.path().join("test_v2.cjs");
        fs::write(&script, v2_agent).expect("write mock ACP script");
        let cmd = NativeCommand {
            executable: "node".into(),
            args: vec![script.to_string_lossy().into_owned()],
            env: BTreeMap::from([
                ("MOCK_ACP_TITLE".into(), "Env V2".into()),
                ("MOCK_ACP_VERSION".into(), "9.9.9".into()),
            ]),
        };
        assert_eq!(
            test_connection(&cmd, &cwd, CancellationToken::new())
                .await
                .expect("v2 test connection"),
            maka_agent_api::external::ExternalAcpTestResult::Connected {
                protocol_version: "ACP v2".into(),
                agent: Some("Env V2 9.9.9".into()),
            }
        );

        let v1_agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 1,
        agentInfo: {
          name: 'mock-v1',
          version: '1.2.3',
          title: process.env.MOCK_ACP_TITLE || undefined,
        },
        agentCapabilities: {},
        authMethods: [],
      },
    });
  }
});
"#;
        let script = dir.path().join("test_v1.cjs");
        fs::write(&script, v1_agent).expect("write mock ACP script");
        let cmd = NativeCommand {
            executable: "node".into(),
            args: vec![script.to_string_lossy().into_owned()],
            env: BTreeMap::from([("MOCK_ACP_TITLE".into(), "Env V1".into())]),
        };
        assert_eq!(
            test_connection(&cmd, &cwd, CancellationToken::new())
                .await
                .expect("v1 test connection"),
            maka_agent_api::external::ExternalAcpTestResult::Connected {
                protocol_version: "ACP v1".into(),
                agent: Some("Env V1 1.2.3".into()),
            }
        );
    }

    #[tokio::test]
    async fn test_connection_reports_not_found_failed_and_cancelled() {
        let dir = TempDir::new().expect("temp dir");
        let cwd = dir.path().to_string_lossy().into_owned();
        let missing = NativeCommand {
            executable: "maka-missing-acp-executable-7f3a9c".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        assert_eq!(
            test_connection(&missing, &cwd, CancellationToken::new())
                .await
                .expect("missing executable"),
            maka_agent_api::external::ExternalAcpTestResult::NotFound
        );

        let failing = node_script_command(dir.path(), "test_fail.cjs", "process.exit(1);");
        match test_connection(&failing, &cwd, CancellationToken::new())
            .await
            .expect("failing script")
        {
            maka_agent_api::external::ExternalAcpTestResult::Failed { detail } => {
                assert!(!detail.is_empty());
            }
            other => panic!("expected Failed, got {other:?}"),
        }

        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(matches!(
            test_connection(&failing, &cwd, cancellation).await,
            Err(Error::Cancelled)
        ));
    }

    #[tokio::test]
    async fn one_shot_stdio_downgrades_v2_to_v1_on_single_connection_and_preserves_wire_order() {
        let dir = TempDir::new().expect("temp dir");
        let v1_agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 1,
        agentInfo: { name: 'one-shot-v1', version: '1.0.0' },
        agentCapabilities: { loadSession: false, mcpCapabilities: { http: false } },
        authMethods: [],
      },
    });
  } else if (method === 'session/new') {
    send({ jsonrpc: '2.0', id, result: { sessionId: 's_v1_oneshot', configOptions: [] } });
  } else if (method === 'session/prompt') {
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: {
        sessionId: 's_v1_oneshot',
        update: {
          sessionUpdate: 'tool_call_update',
          toolCallId: 'tc_v1',
          title: 'bash',
          status: 'completed',
          content: [{ type: 'content', content: { type: 'text', text: 'v1-content-out' } }],
        },
      },
    });
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: {
        sessionId: 's_v1_oneshot',
        update: {
          sessionUpdate: 'agent_message_chunk',
          content: { type: 'text', text: 'final-tail-chunk' },
        },
      },
    });
    send({
      jsonrpc: '2.0',
      id,
      result: {
        stopReason: 'end_turn',
        usage: { inputTokens: 10, outputTokens: 20, totalTokens: 30 },
      },
    });
  }
});
"#;
        let cmd = node_script_command(dir.path(), "mock_oneshot_v1.cjs", v1_agent);
        let cwd = dir.path().to_string_lossy().into_owned();
        let resolved = runtime::resolve(&cmd, &cwd).await.require().expect("node");
        let spawned = maka_process::pipe::spawn(resolved.command(&cwd))
            .await
            .expect("spawn one-shot v1 agent");
        let stderr_task = spawn_stderr_drain(spawned.stderr);
        let mut child = spawned.child;

        let mut conn = Connection::from_stdio(spawned.stdin, spawned.stdout);
        let signals = ExecSignals::probe(CancellationToken::new());
        wait_initialized(&mut conn, DISCOVERY_TIMEOUT, &signals)
            .await
            .expect("one-shot v2->v1 downgrade must succeed without reopening pipe");
        assert!(matches!(conn.peer, Some(Peer::V1(_, _))));

        let created = rpc_simple(
            &mut conn,
            acp_v1::NewSessionRequest::new(&cwd),
            RPC_TIMEOUT,
            &signals,
        )
        .await
        .expect("v1 session/new");
        let session_id = created.session_id.0.to_string();

        let tx = conn.send.clone();
        conn.request(acp_v1::PromptRequest::new(
            session_id.clone(),
            vec![acp_v1::ContentBlock::from("hello")],
        ))
        .on_receiving_result(move |result| async move {
            let _ = tx
                .send(Event::V1PromptResult(result.map_err(|e| e.to_string())))
                .await;
            Ok(())
        })
        .expect("send v1 prompt");

        let mut projection = V1TurnProjection::new(session_id);
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let response = loop {
            tokio::select! {
                res = &mut conn.run => panic!("connection closed early: {res:?}"),
                ev = conn.events.recv() => match ev.expect("event") {
                    Event::V1Update(u) => projection.handle(*u, &sink).await.expect("handle"),
                    Event::V1PromptResult(res) => break res.expect("prompt ok"),
                    _ => {}
                }
            }
        };
        let outcome = projection
            .finish_with_response(response, &sink)
            .await
            .expect("finish");
        conn.close();
        drop(conn);
        let _ = child.terminate().await;
        let _ = child.wait().await;
        let _ = stderr_task.await;

        assert!(matches!(
            outcome,
            Outcome::Completed {
                message_id: Some(_)
            }
        ));
        let events = sink.0.lock().await;
        assert!(
            events.iter().any(
                |e| matches!(e, Output::OutputDelta { text, .. } if text == "final-tail-chunk")
            )
        );
        assert!(events.iter().any(|e| matches!(e, Output::ToolResult { tool_call_id, text, is_error: false, .. } if tool_call_id == "tc_v1" && text == "v1-content-out")));
        assert!(!events.iter().any(
            |e| matches!(e, Output::ToolProgress { tool_call_id, .. } if tool_call_id == "tc_v1")
        ));
        assert!(
            events.iter().any(
                |e| matches!(e, Output::TurnUsage { usage } if usage.total_tokens == Some(30))
            )
        );
    }

    #[tokio::test]
    async fn v2_projection_dedups_snapshots_decodes_base64_and_replays_deterministically() {
        let dir = TempDir::new().expect("temp dir");
        let session = "s_replay_v2";
        let stdin_lines = [
            json!({"jsonrpc":"2.0","id":1,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"hi"}]}}),
        ];
        let stdout_lines = [
            json!({"jsonrpc":"2.0","id":1,"result":{"messageId":"u1"}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"state_update","state":"running"}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_thought_chunk","messageId":"t1","content":{"type":"text","text":"thi"}}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_thought","messageId":"t1","content":[{"type":"text","text":"think"}]}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","messageId":"m1","content":{"type":"text","text":"hel"}}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message","messageId":"m1","content":[{"type":"text","text":"hello"}]}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"terminal_output_chunk","terminalId":"term1","data":"aGVsbG8K"}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"terminal_update","terminalId":"term1","command":"echo hello","output":{"data":"aGVsbG8K","truncated":false},"exitStatus":{"exitCode":0}}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"notice","severity":"warning","title":"heads up"}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}}}),
        ];

        // Live projection
        let mut live = V2TurnProjection::new(session.into(), Some("m-test".into()));
        live.mark_prompt_submitted();
        live.accept_initial_prompt("u1".into());
        let live_sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        for row in &stdout_lines {
            if row.get("method").and_then(Value::as_str) == Some("session/update") {
                let n: acp_v2::UpdateSessionNotification =
                    serde_json::from_value(row["params"].clone()).expect("v2 update");
                live.handle(n, &live_sink).await.expect("live handle");
            }
        }
        live.finish(&live_sink).await.expect("live finish");
        let live_outcome = live.outcome();
        let live_events = live_sink.0.lock().await.clone();

        // Check snapshot dedup (no "helhello" or "thithink") and base64 decoding
        let body: String = live_events
            .iter()
            .filter_map(|e| match e {
                Output::OutputDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(body, "hello");
        let thought: String = live_events
            .iter()
            .filter_map(|e| match e {
                Output::ThinkingDelta { message_id, text } if message_id == "t1" => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(thought, "think");
        assert!(live_events.iter().any(|e| matches!(e, Output::ToolProgress { tool_call_id, text } if tool_call_id == "terminal:term1" && text == "hello\n")));
        assert!(live_events.iter().any(|e| matches!(e, Output::ToolResult { tool_call_id, text, is_error: false, .. } if tool_call_id == "terminal:term1" && text == "hello\n")));
        assert!(live_events.iter().any(
            |e| matches!(e, Output::MessageStart { message_id } if message_id == "acp-notice-1")
        ));

        // Deterministic replay produces bit-for-bit identical output stream and outcome
        let in_path = dir.path().join("in.jsonl");
        let out_path = dir.path().join("out.jsonl");
        fs::write(
            &in_path,
            stdin_lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .expect("write in");
        fs::write(
            &out_path,
            stdout_lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .expect("write out");
        let mut in_stream = replay::Stream::new(
            fs::File::open(&in_path).expect("open in"),
            CancellationToken::new(),
            CancellationToken::new(),
        );
        let mut out_stream = replay::Stream::new(
            fs::File::open(&out_path).expect("open out"),
            CancellationToken::new(),
            CancellationToken::new(),
        );
        let replay_sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let replay_outcome = replay(
            Some("m-test"),
            session,
            2,
            0,
            &mut in_stream,
            &mut out_stream,
            &replay_sink,
        )
        .await
        .expect("v2 replay succeeds");
        assert!(replay::same_outcome(&live_outcome, &replay_outcome));
        let replay_events = replay_sink.0.lock().await.clone();
        assert_eq!(
            serde_json::to_value(&live_events).unwrap(),
            serde_json::to_value(&replay_events).unwrap()
        );
    }

    #[tokio::test]
    async fn v2_steer_handles_async_ack_early_idle_and_rejected_steer_error() {
        let dir = TempDir::new().expect("temp dir");
        // Mode 1: async ack during running segment (before segment 1 idle)
        // Mode 2: early idle without Running before initial PromptResponse
        // Mode 3: steer rejected after segment 1 idle
        let script = r#"
const readline = require('readline');
const mode = process.argv[2];
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
let promptCount = 0;
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method, params } = req;
  if (method === 'initialize') {
    send({ jsonrpc: '2.0', id, result: { protocolVersion: 2, info: { name: 'mock', version: '1.0' }, capabilities: { session: {} }, authMethods: [] } });
  } else if (method === 'session/new') {
    send({ jsonrpc: '2.0', id, result: { sessionId: 's1', configOptions: [] } });
  } else if (method === 'session/prompt') {
    promptCount += 1;
    if (mode === 'async_ack') {
      if (promptCount === 1) {
        send({ jsonrpc: '2.0', id, result: { messageId: 'u1' } });
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'running' } } });
      } else {
        // Ack immediately while segment 1 is still running!
        send({ jsonrpc: '2.0', id, result: { messageId: 'u2' } });
        setTimeout(() => {
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm1', content: { type: 'text', text: 'seg1' } } } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'running' } } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm2', content: { type: 'text', text: 'seg2:' + params.prompt[0].text } } } });
          send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
        }, 40);
      }
    } else if (mode === 'early_idle') {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm_fast', content: { type: 'text', text: 'instant' } } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
      send({ jsonrpc: '2.0', id, result: { messageId: 'u1' } });
    } else if (mode === 'reject_steer') {
      if (promptCount === 1) {
        send({ jsonrpc: '2.0', id, result: { messageId: 'u1' } });
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'running' } } });
      } else {
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
        send({ jsonrpc: '2.0', id, error: { code: -32000, message: 'steer rejected' } });
      }
    }
  }
});
"#;
        let script_path = dir.path().join("mock_steer_modes.cjs");
        fs::write(&script_path, script).expect("write script");
        let cwd = dir.path().to_string_lossy().into_owned();

        let run_mode = |mode: &'static str, steer_msg: Option<&'static str>| {
            let script_path = script_path.clone();
            let cwd = cwd.clone();
            async move {
                let cmd = NativeCommand {
                    executable: "node".into(),
                    args: vec![script_path.to_string_lossy().into_owned(), mode.into()],
                    env: BTreeMap::new(),
                };
                let resolved = runtime::resolve(&cmd, &cwd).await.require().expect("node");
                let guard = ProbeGuard::new();
                let mut conn = Connection::from_spawner(
                    ProbeSpec::from_resolved(resolved, &cmd, &cwd),
                    guard.children.clone(),
                );
                let signals = ExecSignals::probe(CancellationToken::new());
                wait_initialized(&mut conn, DISCOVERY_TIMEOUT, &signals)
                    .await
                    .expect("init");
                let created = rpc_simple(
                    &mut conn,
                    acp_v2::NewSessionRequest::new(&cwd),
                    RPC_TIMEOUT,
                    &signals,
                )
                .await
                .expect("new");
                let session_id = created.session_id.0.to_string();
                let mut proj = V2TurnProjection::new(session_id.clone(), None);
                let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
                let (_tx, rx) = tokio::sync::mpsc::channel(4);
                let mut steer = ChannelSteer {
                    rx,
                    buffered: steer_msg.map(|m| json!({"message": m, "images": []})),
                };
                let res = tokio::time::timeout(
                    Duration::from_secs(5),
                    drive_v2_turn(
                        &mut conn,
                        &session_id,
                        vec![acp_v2::ContentBlock::from("init")],
                        PromptMediaCaps::default(),
                        &mut proj,
                        &sink,
                        &mut steer,
                        None,
                        None,
                        &signals,
                    ),
                )
                .await
                .expect("must not deadlock");
                conn.close();
                drop(conn);
                guard.cleanup().await.expect("cleanup");
                let events = sink.0.lock().await.clone();
                (res, events)
            }
        };

        let (r1, e1) = run_mode("async_ack", Some("FOLLOW")).await;
        assert!(matches!(r1, Ok(Outcome::Completed { message_id: Some(ref id) }) if id == "m2"));
        assert!(
            e1.iter()
                .any(|e| matches!(e, Output::OutputDelta { text, .. } if text == "seg2:FOLLOW"))
        );

        let (r2, e2) = run_mode("early_idle", None).await;
        assert!(
            matches!(r2, Ok(Outcome::Completed { message_id: Some(ref id) }) if id == "m_fast")
        );
        assert!(
            e2.iter()
                .any(|e| matches!(e, Output::OutputDelta { text, .. } if text == "instant"))
        );

        let (r3, _) = run_mode("reject_steer", Some("MUST_NOT_SILENTLY_DROP")).await;
        assert!(matches!(r3, Err(Error::Provider(ref msg)) if msg.contains("steer rejected")));
    }

    #[tokio::test]
    async fn image_blocks_use_media_type_and_fallback_when_unsupported() {
        let dir = TempDir::new().expect("temp dir");
        let img = dir.path().join("photo.jpg");
        fs::write(&img, b"\xff\xd8\xff\xe0").expect("write jpg");
        let images = vec![json!({
            "path": img.to_string_lossy(),
            "mediaType": "image/jpeg",
        })];

        let caps_img = PromptMediaCaps {
            image: true,
            audio: false,
            embedded_context: false,
        };
        let v2_supported = build_v2_prompt_blocks("look".into(), Some(&images), None, caps_img)
            .await
            .expect("v2 image blocks");
        assert_eq!(v2_supported.len(), 2);
        assert!(matches!(
            &v2_supported[1],
            acp_v2::ContentBlock::Image(img) if img.mime_type == "image/jpeg".into()
        ));

        let v1_fallback = build_v1_prompt_blocks(
            "look".into(),
            Some(&images),
            None,
            PromptMediaCaps::default(),
        )
        .await
        .expect("v1 fallback blocks");
        assert_eq!(v1_fallback.len(), 1);
        let text = content_block_text_v1(&v1_fallback[0]);
        assert!(text.contains("image/jpeg") && text.contains("photo.jpg"));

        let missing = vec![json!({
            "path": dir.path().join("missing.png").to_string_lossy(),
            "mediaType": "image/png",
        })];
        assert!(
            build_v2_prompt_blocks("look".into(), Some(&missing), None, caps_img)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn replay_skips_setup_phase_history_and_stale_idle_in_v2_and_v1() {
        let dir = TempDir::new().expect("temp dir");
        let session = "s_resumed";
        let write_streams = |name: &str, stdin_rows: &[Value], stdout_rows: &[Value]| {
            let in_path = dir.path().join(format!("{name}_in.jsonl"));
            let out_path = dir.path().join(format!("{name}_out.jsonl"));
            fs::write(
                &in_path,
                stdin_rows
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n",
            )
            .expect("write in");
            fs::write(
                &out_path,
                stdout_rows
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n",
            )
            .expect("write out");
            (
                replay::Stream::new(
                    fs::File::open(&in_path).expect("open in"),
                    CancellationToken::new(),
                    CancellationToken::new(),
                ),
                replay::Stream::new(
                    fs::File::open(&out_path).expect("open out"),
                    CancellationToken::new(),
                    CancellationToken::new(),
                ),
            )
        };

        // 1. v2 resumed session interrupted before new turn emits Idle: stale resume Idle MUST NOT settle as Completed!
        let v2_in = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","id":2,"method":"session/resume","params":{"sessionId":session,"cwd":"/"}}),
            json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"new"}]}}),
        ];
        let v2_interrupted_out = [
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":2}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message","messageId":"old_m","content":[{"type":"text","text":"stale-history"}]}}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}}}),
            json!({"jsonrpc":"2.0","id":2,"result":{"configOptions":[]}}),
            json!({"jsonrpc":"2.0","id":3,"result":{"messageId":"u_new"}}),
        ];
        let (mut in_s, mut out_s) = write_streams("v2_int", &v2_in, &v2_interrupted_out);
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let res = replay(None, session, 2, 0, &mut in_s, &mut out_s, &sink).await;
        assert!(
            matches!(res, Err(Error::Unknown)),
            "stale resume idle must not complete: {res:?}"
        );
        assert!(
            sink.0.lock().await.is_empty(),
            "stale setup updates must not be projected"
        );

        // 2. v2 resumed session that finishes new turn: projects ONLY new turn output, skips stale history!
        let mut v2_completed_out = v2_interrupted_out.to_vec();
        v2_completed_out.push(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"state_update","state":"running"}}}));
        v2_completed_out.push(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","messageId":"new_m","content":{"type":"text","text":"fresh-v2"}}}}));
        v2_completed_out.push(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}}}));
        let (mut in_s, mut out_s) = write_streams("v2_ok", &v2_in, &v2_completed_out);
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let res = replay(None, session, 2, 0, &mut in_s, &mut out_s, &sink)
            .await
            .expect("v2 resumed replay completes");
        assert!(matches!(res, Outcome::Completed { message_id: Some(ref id) } if id == "new_m"));
        let body: String = sink
            .0
            .lock()
            .await
            .iter()
            .filter_map(|e| match e {
                Output::OutputDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(body, "fresh-v2");

        // 3. v1 session/load replays old messages before LoadSessionResponse: must be skipped!
        let v1_in = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","id":2,"method":"session/load","params":{"sessionId":session,"cwd":"/"}}),
            json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"new"}]}}),
        ];
        let v1_out = [
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old-v1-history"}}}}),
            json!({"jsonrpc":"2.0","id":2,"result":{"configOptions":[]}}),
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fresh-v1"}}}}),
            json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}),
        ];
        let (mut in_s, mut out_s) = write_streams("v1_ok", &v1_in, &v1_out);
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let res = replay(None, session, 1, 0, &mut in_s, &mut out_s, &sink)
            .await
            .expect("v1 loaded replay completes");
        assert!(matches!(
            res,
            Outcome::Completed {
                message_id: Some(_)
            }
        ));
        let body: String = sink
            .0
            .lock()
            .await
            .iter()
            .filter_map(|e| match e {
                Output::OutputDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(body, "fresh-v1");
    }

    #[tokio::test]
    async fn abnormal_finish_does_not_fabricate_tool_success() {
        let mut proj = V2TurnProjection::new("s1".into(), None);
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        proj.ensure_tool_started("tc_unfinished", "bash", json!({}), &sink)
            .await
            .expect("start tool");
        proj.finish(&sink).await.expect("finish abnormal");
        let events = sink.0.lock().await;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Output::ToolResult { tool_call_id, .. } if tool_call_id == "tc_unfinished")),
            "unfinished tool must not receive synthetic success ToolResult on disconnect/error"
        );
    }

    #[tokio::test]
    async fn live_resume_drains_stale_idle_and_leaves_background_terminal_open() {
        let dir = TempDir::new().expect("temp dir");
        let agent = r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 2,
        info: { name: 'mock-resume', version: '2.0.0' },
        capabilities: { session: {} },
        authMethods: [],
      },
    });
  } else if (method === 'session/resume') {
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_old', update: { sessionUpdate: 'agent_message', messageId: 'm_stale', content: [{ type: 'text', text: 'stale-history' }] } } });
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_old', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
    send({ jsonrpc: '2.0', id, result: { configOptions: [] } });
  } else if (method === 'session/prompt') {
    send({ jsonrpc: '2.0', id, result: { messageId: 'u_live' } });
    setTimeout(() => {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_old', update: { sessionUpdate: 'state_update', state: 'running' } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_old', update: { sessionUpdate: 'terminal_update', terminalId: 'bg_term', command: 'tail -f app.log' } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_old', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm_real', content: { type: 'text', text: 'real-live-answer' } } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_old', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
    }, 80);
  }
});
"#;
        let cmd = node_script_command(dir.path(), "mock_live_resume.cjs", agent);
        let cwd = dir.path().to_string_lossy().into_owned();
        let resolved = runtime::resolve(&cmd, &cwd).await.require().expect("node");
        let spawned = maka_process::pipe::spawn(resolved.command(&cwd))
            .await
            .expect("spawn");
        let stderr_task = spawn_stderr_drain(spawned.stderr);
        let mut child = spawned.child;

        let mut conn = Connection::from_stdio(spawned.stdin, spawned.stdout);
        let signals = ExecSignals::probe(CancellationToken::new());
        wait_initialized(&mut conn, DISCOVERY_TIMEOUT, &signals)
            .await
            .expect("init");
        let _resumed = rpc_raw(
            &mut conn,
            acp_v2::ResumeSessionRequest::new("s_old", &cwd),
            RPC_TIMEOUT,
            &signals,
        )
        .await
        .map_err(RpcFailure::into_error)
        .expect("resume");

        let mut proj = V2TurnProjection::new("s_old".into(), None);
        let sink = VecSink(tokio::sync::Mutex::new(Vec::new()));
        let (_tx, rx) = tokio::sync::mpsc::channel(4);
        let mut steer = ChannelSteer { rx, buffered: None };
        let outcome = drive_v2_turn(
            &mut conn,
            "s_old",
            vec![acp_v2::ContentBlock::from("go")],
            PromptMediaCaps::default(),
            &mut proj,
            &sink,
            &mut steer,
            None,
            None,
            &signals,
        )
        .await
        .expect("live turn succeeds");
        conn.close();
        drop(conn);
        let _ = child.terminate().await;
        let _ = child.wait().await;
        let _ = stderr_task.await;

        assert!(matches!(
            outcome,
            Outcome::Completed { message_id: Some(ref id) } if id == "m_real"
        ));
        let events = sink.0.lock().await;
        let body: String = events
            .iter()
            .filter_map(|e| match e {
                Output::OutputDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(body, "real-live-answer");
        assert!(events.iter().any(|e| matches!(
            e,
            Output::ToolStart { tool_call_id, .. } if tool_call_id == "terminal:bg_term"
        )));
        assert!(
            !events.iter().any(|e| matches!(
                e,
                Output::ToolResult { tool_call_id, .. } if tool_call_id == "terminal:bg_term"
            )),
            "running background terminal without exitStatus must not be marked as ToolResult"
        );
    }

    #[test]
    fn session_missing_error_does_not_match_invalid_session_config() {
        let config_err = sdk::Error::invalid_params().data("Invalid session configuration");
        assert!(!is_session_missing_error(&config_err, "s_1"));
        let bare_not_found = sdk::Error::new(-32002, "Resource not found");
        assert!(!is_session_missing_error(&bare_not_found, "s_1"));
        let session_uri_file = sdk::Error::new(-32002, "Resource not found")
            .data(json!({"uri": "file:///tmp/session-notes.txt"}));
        assert!(!is_session_missing_error(&session_uri_file, "s_1"));
        let typed_missing =
            sdk::Error::new(-32002, "Resource not found").data(json!({"sessionId": "s_1"}));
        assert!(is_session_missing_error(&typed_missing, "s_1"));
        let missing_err = sdk::Error::new(-32002, "Session not found");
        assert!(is_session_missing_error(&missing_err, "s_1"));
    }
}
