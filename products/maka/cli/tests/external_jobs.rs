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

#[path = "support/acp_release.rs"]
mod acp_release;
use crate::host_support as host;

use futures_util::FutureExt;
use host::{Host, Result, Sandbox};
use maka_agent_facts::durable::{
    AuthorityStage, BlockerId, BlockerKind, Fact, FactId, RunId, Trigger, UnixMillis,
};
use maka_agent_state::{
    Change, DriverDomain, Store,
    queue::{QueueCommand, QueueEdit, SteeringTarget},
};
use maka_app_client::{Client, Journal};
use maka_capabilities::call::Attachments;
use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_host_runtime::application::host::Client as HostClient;
use maka_plugin_core::composition::ConfigurationField;
use maka_plugin_core::deployment::DeploymentRef;
use maka_plugin_core::operation::{
    OperationCleanup, OperationOutcome, OperationReply, OperationResult, Receipt, RecoveryRef,
};
use maka_process::isolated::{self, Descriptor, EvidenceInterest, EvidenceWatch};
use serde_json::{Value, json};
use std::{
    future::Future,
    io::Read,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn phase<T>(name: &str, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(45), work)
        .await
        .map_err(|_| format!("deadline: {name}"))?
        .map_err(|error| format!("{name}: {error}"))
}

struct Peer {
    pid: Option<u64>,
    send: mpsc::UnboundedSender<Value>,
}
struct ControlState {
    peers: Vec<Peer>,
    events: Vec<Value>,
}
struct Controller {
    address: String,
    namespace: PathBuf,
    state: Arc<Mutex<ControlState>>,
    changed: watch::Sender<u64>,
    stop: CancellationToken,
    task: Option<JoinHandle<Result<()>>>,
}
impl Controller {
    async fn open() -> Result<Self> {
        let namespace = tokio::task::spawn_blocking(maka_sandbox::native_task_namespace)
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let address = format!(
            "tcp://{}",
            listener.local_addr().map_err(|e| e.to_string())?
        );
        let state = Arc::new(Mutex::new(ControlState {
            peers: vec![],
            events: vec![],
        }));
        let (changed, _) = watch::channel(0);
        let stop = CancellationToken::new();
        let (shared, wake, stopped) = (state.clone(), changed.clone(), stop.clone());
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    () = stopped.cancelled() => break,
                    joined = connections.join_next(), if !connections.is_empty() => {
                        joined.ok_or("missing control connection")?.map_err(|e| e.to_string())??;
                    }
                    incoming = listener.accept() => {
                        let (stream, _) = incoming.map_err(|e| e.to_string())?;
                        let (send, receive) = mpsc::unbounded_channel();
                        let index = {
                            let mut state = shared.lock().unwrap();
                            let index = state.peers.len();
                            state.peers.push(Peer { pid: None, send });
                            index
                        };
                        connections.spawn(control_connection(stream, receive, index, shared.clone(), wake.clone(), stopped.clone()));
                    }
                }
            }
            while let Some(joined) = connections.join_next().await {
                joined.map_err(|e| e.to_string())??;
            }
            Ok(())
        });
        Ok(Self {
            address,
            namespace,
            state,
            changed,
            stop,
            task: Some(task),
        })
    }
    fn events(&self) -> Vec<Value> {
        self.state.lock().unwrap().events.clone()
    }
    async fn event(&self, label: &str, kind: &str) -> Result<Value> {
        let mut changed = self.changed.subscribe();
        loop {
            let events = self.events();
            if let Some(failure) = events.iter().find(|e| e["kind"] == "failure") {
                return Err(format!("provider: {}", failure["message"]));
            }
            if let Some(event) = events
                .iter()
                .find(|e| e["job"] == label && e["kind"] == kind)
            {
                return Ok(event.clone());
            }
            changed.changed().await.map_err(|e| e.to_string())?;
        }
    }
    fn send(&self, pid: u64, value: Value) -> Result<()> {
        self.state
            .lock()
            .unwrap()
            .peers
            .iter()
            .find(|p| p.pid == Some(pid))
            .ok_or("original provider connection missing")?
            .send
            .send(value)
            .map_err(|e| e.to_string())
    }
    fn exit_all(&self) {
        for peer in &self.state.lock().unwrap().peers {
            let _closed = peer.send.send(json!({"action":"exit"}));
        }
    }
    fn resource(&self, pid: u64) -> Result<Descriptor> {
        let hello = self
            .events()
            .into_iter()
            .find(|e| e["kind"] == "hello" && e["pid"] == pid)
            .ok_or("original provider hello missing")?;
        let tmp = PathBuf::from(hello["tmp"].as_str().ok_or("task tmp missing")?);
        let resource = tmp.parent().ok_or("task resource missing")?.to_path_buf();
        if resource.parent() != Some(self.namespace.as_path()) {
            return Err("provider did not enter the actual private namespace".into());
        }
        Ok(Descriptor {
            resource_ref: resource,
        })
    }
    fn assert_submissions(&self, jobs: usize, resumes: usize) {
        let events = self.events();
        assert!(!events.iter().any(|e| e["kind"] == "failure"), "{events:?}");
        assert_eq!(
            events.iter().filter(|e| e["kind"] == "hello").count(),
            jobs,
            "no replacement process: {events:?}"
        );
        for (method, count) in [
            ("thread/start", jobs - resumes),
            ("thread/resume", resumes),
            ("turn/start", jobs),
        ] {
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e["kind"] == "method" && e["method"] == method)
                    .count(),
                count,
                "{events:?}"
            );
        }
        assert!(
            !events
                .iter()
                .any(|e| e["kind"] == "method" && e["method"] == "turn/steer")
        );
        assert_eq!(
            events.iter().filter(|e| e["kind"] == "host_call").count(),
            1,
            "{events:?}"
        );
        assert_eq!(
            events.iter().filter(|e| e["kind"] == "effect").count(),
            1,
            "{events:?}"
        );
    }
}
async fn control_connection(
    stream: TcpStream,
    mut commands: mpsc::UnboundedReceiver<Value>,
    index: usize,
    state: Arc<Mutex<ControlState>>,
    changed: watch::Sender<u64>,
    stop: CancellationToken,
) -> Result<()> {
    let (input, mut output) = stream.into_split();
    let mut lines = BufReader::new(input).lines();
    loop {
        tokio::select! {
            () = stop.cancelled() => return Ok(()),
            command = commands.recv() => {
                let Some(command) = command else { return Ok(()); };
                output.write_all(format!("{}\n", command).as_bytes()).await.map_err(|e| e.to_string())?;
            }
            read = lines.next_line() => {
                let line = match read {
                    Ok(Some(line)) => line,
                    Ok(None) => return Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => return Ok(()),
                    Err(error) => return Err(error.to_string()),
                };
                if line.len() > 65536 { return Err("oversized controller frame".into()); }
                let event: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                let mut state = state.lock().unwrap();
                let pid = event["pid"].as_u64().ok_or("provider PID missing")?;
                if let Some(original) = state.peers[index].pid {
                    if original != pid { return Err("control connection changed its original PID".into()); }
                } else {
                    if event["kind"] != "hello" { return Err("first provider frame is not hello".into()); }
                    state.peers[index].pid = Some(pid);
                }
                state.events.push(event);
                changed.send_modify(|revision| *revision += 1);
            }
        }
    }
}

struct Transcript {
    input: Vec<Value>,
    output: Vec<Value>,
}
impl Transcript {
    fn task_prompt(&self) -> &Value {
        let mut prompts = self
            .input
            .iter()
            .filter(|row| row["method"] == "session/prompt");
        let task = prompts.next().expect("original task prompt");
        assert!(prompts.next().is_none(), "expected a single ACP prompt");
        task
    }
}
async fn sealed(descriptor: Descriptor) -> Result<Transcript> {
    let mut watch = EvidenceWatch::open(&descriptor, EvidenceInterest::Cleanup)
        .await
        .map_err(|e| e.to_string())?;
    let waited = watch.wait().await.map_err(|e| e.to_string());
    let closed = watch.close().await.map_err(|e| e.to_string());
    waited?;
    closed?;
    let evidence = isolated::closed_evidence(&descriptor)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("original Domain closure absent after notification")?;
    tokio::task::spawn_blocking(move || {
        fn frames(mut file: std::fs::File) -> Result<Vec<Value>> {
            if file.metadata().map_err(|e| e.to_string())?.len() > 2 * 1024 * 1024 {
                return Err("unexpected protocol size".into());
            }
            let mut bytes = String::new();
            file.read_to_string(&mut bytes).map_err(|e| e.to_string())?;
            bytes
                .lines()
                .map(|line| serde_json::from_str(line).map_err(|e| e.to_string()))
                .collect()
        }
        assert!(
            evidence.snapshot.is_none(),
            "built-in CLI must not stage a workspace snapshot"
        );
        assert!(matches!(
            evidence.receipt,
            isolated::TaskReceipt::Task {
                terminal_size: None,
                ..
            }
        ));
        Ok(Transcript {
            input: frames(evidence.stdin)?,
            output: frames(evidence.stdout)?,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
fn check_transcript(transcript: &Transcript, ready: &Value, terminal: Option<&str>) {
    for method in ["initialize", "thread/start", "turn/start"] {
        let sent: Vec<_> = transcript
            .input
            .iter()
            .filter(|v| v["method"] == method)
            .collect();
        assert_eq!(sent.len(), 1, "original {method} only");
        let response = transcript
            .output
            .iter()
            .find(|v| v["id"] == sent[0]["id"] && v.get("method").is_none())
            .expect("original response");
        assert!(response.get("error").is_none());
        if method == "thread/start" {
            assert_eq!(
                sent[0]["params"]["config"]["mcp_servers"]["maka"]["required"],
                true
            );
            assert_eq!(response["result"]["thread"]["id"], ready["thread"]);
        }
        if method == "turn/start" {
            assert_eq!(response["result"]["turn"]["id"], ready["turn"]);
        }
    }
    assert!(
        !transcript
            .input
            .iter()
            .any(|v| matches!(v["method"].as_str(), Some("thread/resume" | "turn/steer")))
    );
    let start = transcript
        .input
        .iter()
        .find(|v| v["method"] == "thread/start")
        .expect("original thread/start request");
    assert_ne!(
        start["params"]["config"]["features"]["sleep_tool"], false,
        "non-Baka Codex sessions keep Codex's built-in sleep tool"
    );
    let completed: Vec<_> = transcript
        .output
        .iter()
        .filter(|v| v["method"] == "turn/completed")
        .collect();
    if let Some(status) = terminal {
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0]["params"]["threadId"], ready["thread"]);
        assert_eq!(completed[0]["params"]["turn"]["id"], ready["turn"]);
        assert_eq!(completed[0]["params"]["turn"]["status"], status);
    } else {
        assert!(completed.is_empty(), "never fabricate a native terminal");
    }
}

async fn node_executable() -> Result<PathBuf> {
    let output = Command::new("node")
        .args(["-e", "if (+process.versions.node.split('.')[0] < 24) process.exit(1); process.stdout.write(process.execPath)"])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output().await.map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Node 24+ is required: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(PathBuf::from(
        String::from_utf8(output.stdout).map_err(|e| e.to_string())?,
    ))
}

struct Rig {
    sandbox: Sandbox,
    endpoint: Option<PathBuf>,
    root_pid: Option<u32>,
    hosts: Vec<Host>,
    commands: Vec<Child>,
    clients: Vec<Client>,
    evidence: Vec<JoinHandle<Result<Transcript>>>,
    resources: std::collections::HashMap<u64, Descriptor>,
    controller: Controller,
}
impl Rig {
    async fn new() -> Result<Self> {
        Ok(Self {
            sandbox: Sandbox::new().await?,
            endpoint: None,
            root_pid: None,
            hosts: vec![],
            commands: vec![],
            clients: vec![],
            evidence: vec![],
            resources: std::collections::HashMap::new(),
            controller: Controller::open().await?,
        })
    }
    async fn start(&mut self) -> Result<(HostClient, Client)> {
        self.hosts.push(Host::spawn(&self.sandbox)?);
        let (anchor, address) = self.hosts.last_mut().unwrap().ready().await?;
        self.endpoint = Some(address.clone());
        let journal = Journal::open(&self.sandbox.journal).await?;
        let sdk = Client::new(
            HostClient::connect(&address, Some(anchor.epoch())).await?,
            journal,
            "receipts".into(),
        )?;
        self.clients.push(sdk.clone());
        Ok((anchor, sdk))
    }
    async fn configure(
        &mut self,
        anchor: &mut HostClient,
        sdk: &Client,
        runtime: &str,
    ) -> Result<DeploymentRef> {
        self.configure_with_env(anchor, sdk, runtime, &[]).await
    }
    async fn configure_with_env(
        &mut self,
        anchor: &mut HostClient,
        sdk: &Client,
        runtime: &str,
        extra_env: &[(&str, String)],
    ) -> Result<DeploymentRef> {
        let node = node_executable().await?;
        let path = self.sandbox.workspace.join("external-codex-cli.mjs");
        tokio::fs::write(&path, include_bytes!("support/external_codex_cli.mjs"))
            .await
            .map_err(|error| error.to_string())?;
        let external = query(sdk, "agent", "externalAgents", json!({"inspect":true})).await?;
        assert_eq!(external["configured"], false);
        let source = query(sdk, "management", "read", json!({})).await?;
        let target = &external["target"];
        let original_epoch = anchor.catalogue().describe("agent")?.registration_epoch;
        let status = HostClient::status(
            self.endpoint
                .as_deref()
                .ok_or("held ready endpoint missing")?,
            Some(anchor.epoch()),
        )
        .await?;
        self.root_pid = Some(status.pid.get());
        let mut deployment: maka_plugin_core::deployment::management::ManagedDeployment =
            serde_json::from_value(source).map_err(|error| error.to_string())?;
        let external_path: Vec<String> =
            serde_json::from_value(target["path"].clone()).map_err(|error| error.to_string())?;
        let mut env = serde_json::Map::from_iter([
            ("FAKE_CONTROL".into(), json!(self.controller.address)),
            ("FAKE_ROOT_PID".into(), json!(status.pid.get().to_string())),
        ]);
        for (key, value) in extra_env {
            env.insert((*key).to_owned(), json!(value));
        }
        let runtime_config = json!({
            "runtimes": {runtime: true},
            "commands": {runtime: {"executable": node, "args":[path], "env": env}}
        });
        deployment
            .source
            .input
            .configure(
                &["agent".into()],
                vec![
                    ConfigurationField {
                        path: external_path,
                        value: Some(runtime_config),
                    },
                    ConfigurationField {
                        path: vec!["assistant".into(), "home".into()],
                        value: Some(json!(self.sandbox.home)),
                    },
                ],
            )
            .map_err(|error| error.to_string())?;
        let configured = mutate(
            sdk,
            "management",
            "replaceSource",
            json!({
                "expectedRevision": deployment.source.reference.revision,
                "document": {"input":deployment.source.input, "packages":deployment.packages,
                    "remoteExports":deployment.source.remote_exports}
            }),
        )
        .await?;
        assert_eq!(configured["status"], "committed", "{configured}");
        let committed: DeploymentRef = serde_json::from_value(configured["value"].clone())
            .map_err(|error| error.to_string())?;
        loop {
            anchor.refresh().await?;
            let current = anchor.catalogue().describe("agent")?.registration_epoch;
            if current.is_some() && current != original_epoch {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok(committed)
    }
    async fn resource(&mut self, pid: u64) -> Result<Descriptor> {
        if let Some(descriptor) = self.resources.get(&pid) {
            return Ok(descriptor.clone());
        }
        let descriptor = self.resolve_resource(pid).await?;
        self.resources.insert(pid, descriptor.clone());
        Ok(descriptor)
    }
    async fn resolve_resource(&self, pid: u64) -> Result<Descriptor> {
        let events = self.controller.events();
        if !events
            .iter()
            .any(|e| e["kind"] == "hello" && e["pid"] == pid && e["acp"] == true)
        {
            return self.controller.resource(pid);
        }
        if let Some(pending) = events
            .iter()
            .find(|e| e["kind"] == "resume_pending" && e["pid"] == pid)
            && !events
                .iter()
                .any(|e| e["kind"] == "ready" && e["pid"] == pid)
        {
            let thread = pending["thread"].as_str().unwrap().to_owned();
            let path = self.sandbox.root.join("runtime-rust.sqlite");
            return phase("locate pre-bind ACP resource", async {
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                loop {
                    tick.tick().await;
                    let path = path.clone();
                    let thread = thread.clone();
                    let resource = tokio::task::spawn_blocking(move || {
                        let db = rusqlite::Connection::open_with_flags(
                            path,
                            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                        )?;
                        maka_event_log::content::register_sql_functions(&db)
                            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                        let mut stmt = db.prepare(
                            "SELECT json_extract(maka_content_text(c.payload, c.encoding), '$.payload.privateResource.resourceRef')
                               FROM agent_runs r JOIN contents c
                                 ON c.content_sha256 = json_extract(r.external, '$.descriptor.digest')
                              WHERE json_extract(r.external, '$.binding') IS NULL
                              ORDER BY r.rowid DESC",
                        )?;
                        let rows = stmt.query_map([], |row| row.get::<_, Option<String>>(0))?;
                        for row in rows {
                            if let Some(resource_ref) = row? {
                                let stdin = PathBuf::from(&resource_ref).join("owner/stdin.bin");
                                if let Ok(body) = std::fs::read_to_string(&stdin)
                                    && body.contains("\"session/resume\"")
                                    && body.contains(&thread)
                                {
                                    return Ok(Some(resource_ref));
                                }
                            }
                        }
                        Ok::<_, rusqlite::Error>(None)
                    })
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                    if let Some(resource) = resource {
                        return Ok(Descriptor {
                            resource_ref: resource.into(),
                        });
                    }
                }
            })
            .await;
        }
        let ready = events
            .iter()
            .find(|e| e["kind"] == "ready" && e["pid"] == pid)
            .ok_or("missing ACP worker ready")?;
        let marker = if ready["held"] == true {
            ready["text"].as_str().unwrap().to_owned()
        } else {
            format!(r#""label":"{}""#, ready["job"].as_str().unwrap())
        };
        let thread = ready["thread"].as_str().unwrap();
        let path = self.sandbox.root.join("runtime-rust.sqlite");
        // The provider can report ready before the Host commits the recovery binding.
        phase("record original ACP recovery binding", async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                let path = path.clone();
                let thread = thread.to_owned();
                let marker = marker.clone();
                let resource = tokio::task::spawn_blocking(move || {
                    use rusqlite::OptionalExtension;
                    let db = rusqlite::Connection::open_with_flags(
                        path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )?;
                    maka_event_log::content::register_sql_functions(&db)
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                    db.query_row(
                        "SELECT json_extract(maka_content_text(c.payload, c.encoding), '$.payload.privateResource.resourceRef')
                           FROM agent_runs r JOIN contents c
                             ON c.content_sha256 = json_extract(r.external, '$.binding.digest')
                          WHERE json_extract(maka_content_text(c.payload, c.encoding), '$.payload.recovery.binding.task.session') = ?1
                            AND instr(json_extract(maka_content_text(c.payload, c.encoding), '$.payload.request.content.text'), ?2) > 0
                          ORDER BY r.rowid DESC LIMIT 1",
                        rusqlite::params![thread, marker],
                        |row| row.get::<_, String>(0),
                    ).optional()
                }).await.map_err(|error| error.to_string())?
                  .map_err(|error| error.to_string())?;
                if let Some(resource) = resource {
                    return Ok(Descriptor { resource_ref: resource.into() });
                }
            }
        }).await
    }
    async fn transcript(&mut self, pid: u64) -> Result<Transcript> {
        let descriptor = self.resource(pid).await?;
        self.evidence.push(tokio::spawn(sealed(descriptor)));
        let result = self.evidence.last_mut().unwrap().await;
        self.evidence.pop();
        result.map_err(|e| e.to_string())?
    }
    async fn inspect(&mut self, session: &str, run: &Value) -> Result<Vec<Value>> {
        let child = host::command(&self.sandbox)?
            .args(["inspect", "--root"])
            .arg(&self.sandbox.root)
            .args(["--session", session])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| e.to_string())?;
        self.commands.push(child);
        let child = self.commands.last_mut().unwrap();
        let mut stdout = child.stdout.take().ok_or("inspection stdout missing")?;
        let mut bytes = Vec::new();
        let (read, status) = tokio::join!(stdout.read_to_end(&mut bytes), child.wait());
        read.map_err(|e| e.to_string())?;
        if !status.map_err(|e| e.to_string())?.success() {
            return Err("public canonical inspection failed".into());
        }
        let page: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        assert_eq!(page["truncated"], false);
        Ok(page["facts"]
            .as_array()
            .ok_or("inspection facts missing")?
            .iter()
            .filter(|row| row["item"]["recorded"]["run"] == *run)
            .map(|row| row["item"]["recorded"]["fact"].clone())
            .collect())
    }
    async fn cleanup(&mut self) -> Vec<String> {
        let mut errors = vec![];
        self.controller.exit_all();
        for client in self.clients.drain(..) {
            if let Err(error) = phase("close retained SDK request resources", client.close()).await
            {
                errors.push(error);
            }
        }
        for host in &mut self.hosts {
            if let Err(error) = phase("reap exact Host", host.cleanup()).await {
                errors.push(error);
            }
        }
        for child in &mut self.commands {
            let result = phase("reap exact probe/inspection child", async {
                if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                    child.start_kill().map_err(|e| e.to_string())?;
                    child.wait().await.map_err(|e| e.to_string())?;
                }
                Ok(())
            })
            .await;
            if let Err(error) = result {
                errors.push(error);
            }
        }
        // Only descriptors observed from this fixture's original connected children.
        let pids: Vec<_> = self
            .controller
            .events()
            .iter()
            .filter(|e| e["kind"] == "hello")
            .filter_map(|e| e["pid"].as_u64())
            .collect();
        for pid in pids {
            if let Err(error) = phase(
                "original provider Domain/group/streams closure",
                self.transcript(pid),
            )
            .await
            {
                errors.push(error);
            }
        }
        while let Some(task) = self.evidence.pop() {
            if let Err(error) = phase("join retained original evidence observer", async {
                task.await.map_err(|e| e.to_string())?.map(|_| ())
            })
            .await
            {
                errors.push(error);
            }
        }
        self.controller.stop.cancel();
        if let Some(mut task) = self.controller.task.take()
            && let Err(error) = phase("join owned controller and original connections", async {
                (&mut task).await.map_err(|e| e.to_string())?
            })
            .await
        {
            errors.push(error);
        }
        errors
    }
}

async fn query(client: &Client, endpoint: &str, method: &str, input: Value) -> Result<Value> {
    client.query(endpoint, method, input).await
}
async fn mutate(client: &Client, endpoint: &str, method: &str, input: Value) -> Result<Value> {
    let mutation = client
        .mutation(
            Uuid::new_v4(),
            endpoint,
            method,
            input,
            Attachments::new(),
            None,
            json!({"kind":"external-jobs"}),
        )
        .await?;
    mutation.prepare().await?;
    let reply = mutation.confirm().await?;
    receipt_value(&reply)
}
fn receipt_value(reply: &OperationReply) -> Result<Value> {
    match &reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Ok(value.clone()),
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Failure { diagnostic },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Err(diagnostic.clone()),
        _ => Err(
            "actual provider mutation did not return known success with independent cleanup".into(),
        ),
    }
}
async fn launch(
    client: &Client,
    workspace: &Path,
    label: &str,
    title: &str,
    effect: bool,
    runtime: &str,
) -> Result<(String, Value)> {
    let created = mutate(client, "agent", "create", json!({
        "title":format!("External job {label}"),"automaticTitle":false,"labels":[],
        "workspace":{"kind":"directory","path":workspace},
        "backend":{"kind":"executor","selection":{"executor":"external","settings":{"runtime":runtime,"model":if runtime == "codex" { "gpt-fixture" } else { "default" }}}}
    })).await?;
    assert_eq!(created["kind"], "created", "{created}");
    let session = created["session"].clone();
    let id = session["id"]
        .as_str()
        .ok_or("session id missing")?
        .to_owned();
    let requested_access = if effect {
        "danger_full_access"
    } else {
        "read_only"
    };
    let changed = mutate(client,"agent","metadata",json!({
        "sessionId":id,"expectedRevision":session["revision"],"title":session["title"],"labels":[],
        "permissions":{"settings":{"access":requested_access,"requestPermissions":true},"revokeGrants":false}
    })).await?;
    assert_eq!(changed["kind"], "committed", "{changed}");
    assert_eq!(
        changed["session"]["permissions"]["access"],
        "danger_full_access"
    );
    let run = send_native(client, &id, label, title, effect).await?;
    Ok((id, run))
}
async fn send_native(
    client: &Client,
    id: &str,
    label: &str,
    title: &str,
    effect: bool,
) -> Result<Value> {
    let message = format!(
        "MAKA_EXTERNAL_CASE {}",
        json!({"label":label,"session":id,"title":title,"effect":effect})
    );
    let sent = mutate(
        client,
        "agent",
        "send",
        json!({"sessionId":id,"message":message,"delivery":"queue"}),
    )
    .await?;
    assert_eq!(sent["kind"], "queued", "{sent}");
    delivered_run(client, id, &sent["messageId"]).await
}

async fn delivered_run(client: &Client, id: &str, message: &Value) -> Result<Value> {
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        tick.tick().await;
        let work = query(
            client,
            "agent",
            "work",
            json!({"sessionId":id,"target":{"kind":"message","messageId":message}}),
        )
        .await?;
        match work["kind"].as_str() {
            Some("pending") => {}
            Some("delivered") => return Ok(work["execution"]["runId"].clone()),
            _ => return Err(format!("original admission unavailable: {work}")),
        }
    }
}
async fn checkpoint(client: &Client, session: &str, run: &Value, marker: &Value) -> Result<Value> {
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        tick.tick().await;
        let work = query(
            client,
            "agent",
            "work",
            json!({"sessionId":session,"target":{"kind":"run","runId":run}}),
        )
        .await?;
        if work["kind"] != "delivered" {
            return Err(format!("original Run missing: {work}"));
        }
        let history = query(
            client,
            "agent",
            "history",
            json!({"sessionId":session,"position":{"kind":"tail"},"includeThinking":false}),
        )
        .await?;
        if history["kind"] != "ready" {
            return Err(format!("original history unavailable: {history}"));
        }
        if let Some(chunk) = history["chunks"]
            .as_array()
            .ok_or("history chunks missing")?
            .iter()
            .find(|chunk| {
                chunk["role"] == "assistant"
                    && chunk["text"]
                        .as_str()
                        .is_some_and(|text| text == marker.as_str().unwrap())
            })
        {
            return Ok(json!({"execution":work["execution"],"prefix":{
                "text":chunk["text"],"messageId":chunk["messageId"],"position":chunk["position"],"offset":chunk["offset"]
            }}));
        }
        if !matches!(
            work["execution"]["state"]["kind"].as_str(),
            Some("running" | "waiting" | "admitted")
        ) {
            return Err(format!("no committed original output: {work}"));
        }
    }
}
async fn terminal_state(
    client: &Client,
    session: &str,
    run: &Value,
    expected: &str,
) -> Result<Value> {
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        tick.tick().await;
        let result = query(
            client,
            "agent",
            "execution",
            json!({"sessionId":session,"runId":run}),
        )
        .await?;
        if result["kind"] != "found" {
            return Err("original execution disappeared".into());
        }
        let state = &result["execution"]["state"];
        if state["kind"] == expected {
            return Ok(result["execution"].clone());
        }
        if !matches!(
            state["kind"].as_str(),
            Some("running" | "waiting" | "admitted")
        ) {
            return Err(format!("unexpected original state: {state}"));
        }
    }
}
async fn readiness(client: &Client, session: &str, run: &Value) -> Result<()> {
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        tick.tick().await;
        let result = query(
            client,
            "agent",
            "workReadiness",
            json!({"sessionId":session,"target":{"kind":"run","runId":run}}),
        )
        .await?;
        match result["kind"].as_str() {
            Some("ready") => return Ok(()),
            Some("pending") => {}
            _ => return Err("original physical readiness unavailable".into()),
        }
    }
}
async fn unique_effect(client: &Client, title: &str, id: &Value, parent: &str) -> Result<()> {
    let page = query(
        client,
        "agent",
        "list",
        json!({"filter":"all","position":{"kind":"start"},"titleQuery":title}),
    )
    .await?;
    let sessions = page["sessions"].as_array().ok_or("session list missing")?;
    assert_eq!(sessions.len(), 1, "one actual Host effect only: {page}");
    assert_eq!(sessions[0]["id"], *id);
    assert_eq!(sessions[0]["title"], title);
    assert_eq!(sessions[0]["parentSessionId"], parent);
    Ok(())
}
fn task_facts(facts: &[Value]) -> (&Value, &Value) {
    let prepared: Vec<_> = facts
        .iter()
        .filter(|f| f["kind"] == "external_task_prepared")
        .collect();
    let bound: Vec<_> = facts
        .iter()
        .filter(|f| f["kind"] == "external_task_bound")
        .collect();
    assert_eq!(prepared.len(), 1);
    assert_eq!(bound.len(), 1);
    assert_eq!(prepared[0]["task"], bound[0]["task"]);
    assert!(
        facts
            .iter()
            .any(|f| f["kind"] == "external_task_observed" && f["task"] == bound[0]["task"])
    );
    (prepared[0], bound[0])
}
fn confirmed_task(facts: &[Value], task: &Value) {
    assert!(
        facts
            .iter()
            .any(|f| f["kind"] == "external_task_cleanup_observed"
                && f["task"] == *task
                && f["cleanup"]["kind"] == "confirmed"),
        "independent original Domain ACK: {facts:?}"
    );
}

fn confirmed_effect(facts: &[Value], task: &Value, effect: &Value, title: &str, parent: &str) {
    let child_effects: Vec<_> = facts
        .iter()
        .filter(|fact| fact["kind"] == "cell")
        .map(|fact| &fact["event"])
        .collect();
    let prepared: Vec<_> = child_effects
        .iter()
        .filter(|event| event["kind"] == "child_prepared" && event["name"] == "SessionCreate")
        .collect();
    assert_eq!(prepared.len(), 1, "one original SessionCreate");
    let original = prepared[0];
    assert!(
        child_effects.iter().any(|event| {
            event["kind"] == "started"
                && event["cell"] == original["cell"]
                && event["owner"]["key"]["task"] == *task
        }),
        "SessionCreate ran inside the original external task's code cell"
    );
    let events: Vec<_> = child_effects
        .iter()
        .filter(|event| {
            event["cell"] == original["cell"] && event["operation"] == original["operation"]
        })
        .collect();
    for kind in ["child_admitted", "child_bound", "child_result_recorded"] {
        assert_eq!(
            events.iter().filter(|event| event["kind"] == kind).count(),
            1,
            "{kind}"
        );
    }
    let bound = events
        .iter()
        .find(|event| event["kind"] == "child_bound")
        .unwrap();
    let reference: RecoveryRef = serde_json::from_value(bound["reference"].clone())
        .expect("complete original Host reference");
    reference.validate().expect("valid original Host reference");
    let observations: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == "child_observed")
        .map(|event| &event["reply"])
        .collect();
    let final_receipt = &observations.last().expect("final Host observation")["receipt"];
    assert!(
        observations
            .iter()
            .all(|observation| observation["reference"] == bound["reference"])
    );
    assert_eq!(final_receipt["kind"], "recorded");
    assert_eq!(final_receipt["cleanup"]["kind"], "confirmed");
    assert_eq!(final_receipt["outcome"]["kind"], "returned");
    let result = &final_receipt["outcome"]["result"];
    assert!(
        result["kind"] == "success"
            || (result["kind"] == "referenced" && result["is_error"] == false)
    );
    assert_eq!(effect["title"], title);
    assert_ne!(effect["session"], parent);
}

async fn configured_case(
    runtime: &str,
    name: &str,
    run: impl AsyncFnOnce(&mut Rig, &mut HostClient, Client, DeploymentRef) -> Result<()>,
) {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let work = async {
        let (mut anchor, sdk, deployment) = phase("configure external runtime", async {
            let (mut anchor, bootstrap) = rig.start().await?;
            let deployment = rig.configure(&mut anchor, &bootstrap, runtime).await?;
            bootstrap.close().await?;
            rig.clients.pop();
            let sdk = connect_sdk(&mut rig, &anchor).await?;
            Ok((anchor, sdk, deployment))
        })
        .await?;
        phase(name, run(&mut rig, &mut anchor, sdk, deployment)).await
    };
    let outcome = AssertUnwindSafe(work).catch_unwind().await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

async fn connect_sdk(rig: &mut Rig, anchor: &HostClient) -> Result<Client> {
    let client = Client::new(
        HostClient::connect(
            rig.endpoint.as_deref().ok_or("ready endpoint missing")?,
            Some(anchor.epoch()),
        )
        .await?,
        Journal::open(&rig.sandbox.journal).await?,
        "receipts".into(),
    )?;
    rig.clients.push(client.clone());
    Ok(client)
}
async fn run_case(crash: bool) {
    let mut rig = Rig::new()
        .await
        .expect("owned Root/home/workspace/controller");
    let outcome = AssertUnwindSafe(async {
        tokio::time::timeout(Duration::from_secs(180), async {
            let (mut anchor, bootstrap) = phase("default Host and Journal", rig.start()).await?;
            let committed_source = phase("configure actual external runtime", rig.configure(&mut anchor, &bootstrap, "codex")).await?;
            phase("close bootstrap SDK observer", bootstrap.close()).await?;
            rig.clients.pop();
            let sdk = phase("current SDK registration", connect_sdk(&mut rig, &anchor)).await?;
            let metadata = phase("post-config source from public SDK",query(&sdk,"management","read",json!({}))).await?;
            let post_config_source: DeploymentRef = serde_json::from_value(metadata["source"]["reference"].clone())
                .map_err(|error| error.to_string())?;
            assert_eq!(post_config_source,committed_source,"current source must equal the exact configured commit");
            let enabled = query(&sdk,"agent","externalAgents",json!({"inspect":true})).await?;
            assert!(enabled["runtimes"].as_array().unwrap().iter().any(|r| r["id"] == "codex" && r["enabled"] == true));
            let title = format!("external-effect-{}", Uuid::new_v4().simple());
            let label = if crash { "C" } else { "A" };
            let (session, run) = phase("launch exact original external task",
                launch(&sdk, &rig.sandbox.workspace, label, &title, true, "codex")).await?;
            let ready = phase("original provider accepted turn and actual MCP effect", rig.controller.event(label,"ready")).await?;
            let effect = phase("actual MCP creation result", rig.controller.event(label,"effect")).await?;
            let pid = ready["pid"].as_u64().ok_or("original PID missing")?;
            let before = phase("canonical bound-task output prefix", checkpoint(&sdk,&session,&run,&ready["checkpoint"])).await?;
            assert!(before["execution"]["highWater"].as_u64().unwrap() > 1);
            phase("independent unique side-effect readback", unique_effect(&sdk,&title,&effect["session"],&session)).await?;
            let descriptor = rig.controller.resource(pid)?;
            assert!(isolated::closed_evidence(&descriptor).await.map_err(|e| e.to_string())?.is_none(), "original task must still be physically live");
            if crash {
                let epoch = anchor.epoch();
                phase("close completed frontend calls, not the original native job",sdk.close()).await?;
                rig.clients.pop();
                assert!(isolated::closed_evidence(&descriptor).await.map_err(|e| e.to_string())?.is_none());
                phase("SIGKILL/reap exact held original Host", rig.hosts[0].sigkill()).await?;
                rig.controller.send(pid,json!({"action":"root_reaped","pid":rig.root_pid.ok_or("original Root PID missing")?}))?;
                phase("original native process observes its actual Root death", rig.controller.event("C","root_gone")).await?;
                let transcript = phase("original helper immutable group/stream closure", rig.transcript(pid)).await?;
                check_transcript(&transcript,&ready,None);
                assert!(!transcript.input.iter().any(|v| v["method"] == "turn/interrupt"));
                let original = phase("public offline original identities", rig.inspect(&session,&run)).await?;
                let (prepared, bound) = task_facts(&original);
                let prepared = prepared.clone();
                let bound = bound.clone();
                assert!(!original.iter().any(|f| f["kind"] == "external_task_closed"), "crash did not produce a business terminal");
                assert!(!original.iter().any(|f| f["kind"] == "external_task_cleanup_observed" && f["cleanup"]["kind"] == "confirmed"),
                    "dead Root did not ACK the later physical closure");
                let observed: Vec<_> = original.iter().filter(|f| f["kind"] == "external_task_observed").cloned().collect();
                let effects: Vec<_> = original.iter().filter(|f| f["kind"] == "external_effect").cloned().collect();
                confirmed_effect(&original,&bound["task"],&effect,&title,&session);
                // No clean quit, no replacement submission, no manual continuation.
                drop(sdk);
                let (mut reopened, recovery) = phase("same Root new Host epoch", rig.start()).await?;
                assert_ne!(reopened.epoch(),epoch);
                assert_eq!(reopened.source(),&post_config_source);
                phase("end the original run without resubmitting it",
                    terminal_state(&recovery,&session,&run,"cancelled")).await?;
                let after = phase("same canonical output prefix after crash",
                    checkpoint(&recovery,&session,&run,&ready["checkpoint"])).await?;
                assert_eq!(after["execution"]["runId"],run);
                assert_eq!(after["prefix"],before["prefix"]);
                phase("reopen did not duplicate the Host mutation", unique_effect(&recovery,&title,&effect["session"],&session)).await?;
                rig.controller.assert_submissions(1,0);
                let again = phase("same sealed source, never a new generation",rig.transcript(pid)).await?;
                assert_eq!(again.input,transcript.input);
                assert_eq!(again.output,transcript.output);
                phase("close recovery reader",recovery.close()).await?;
                rig.clients.pop();
                phase("new Host actual quit/wait",rig.hosts[1].quit(&mut reopened)).await?;
                let recovered = phase("public offline reconciled task facts",rig.inspect(&session,&run)).await?;
                let (new_prepared,new_bound) = task_facts(&recovered);
                assert_eq!(*new_prepared,prepared);
                assert_eq!(*new_bound,bound);
                assert_eq!(recovered.iter().filter(|f| f["kind"] == "external_task_observed").cloned().collect::<Vec<_>>(),observed);
                assert_eq!(recovered.iter().filter(|f| f["kind"] == "external_effect").cloned().collect::<Vec<_>>(),effects);
                confirmed_task(&recovered,&bound["task"]);
                assert!(recovered.iter().any(|f| f["kind"] == "external_task_closed" && f["outcome"] == "cancelled"));
                assert_eq!(recovered.iter().filter(|f| f["kind"] == "run_admitted").count(),1);
            } else {
                let (session_b,run_b) = phase("parallel original job B",
                    launch(&sdk,&rig.sandbox.workspace,"B",&title,false,"codex")).await?;
                let ready_b = phase("original B connection ready",rig.controller.event("B","ready")).await?;
                let pid_b = ready_b["pid"].as_u64().unwrap();
                assert_ne!(pid,pid_b);
                assert_ne!(ready["thread"],ready_b["thread"]);
                assert_ne!(ready["turn"],ready_b["turn"]);
                phase("B canonical bound output",checkpoint(&sdk,&session_b,&run_b,&ready_b["checkpoint"])).await?;
                let resource_b = rig.controller.resource(pid_b)?;
                assert_ne!(descriptor.resource_ref,resource_b.resource_ref);
                let hellos = rig.controller.events();
                let hello_a = hellos.iter().find(|e| e["kind"] == "hello" && e["pid"] == pid).unwrap();
                let hello_b = hellos.iter().find(|e| e["kind"] == "hello" && e["pid"] == pid_b).unwrap();
                let home = rig.sandbox.home.canonicalize().map_err(|error| error.to_string())?;
                let workspace = rig.sandbox.workspace.canonicalize().map_err(|error| error.to_string())?;
                for hello in [hello_a, hello_b] {
                    assert_eq!(Path::new(hello["home"].as_str().unwrap()).canonicalize().unwrap(), home);
                    assert_eq!(Path::new(hello["cwd"].as_str().unwrap()).canonicalize().unwrap(), workspace);
                }
                let expected = rig.sandbox.workspace.join("direct-write-B");
                assert_eq!(tokio::fs::read_to_string(expected).await.map_err(|error| error.to_string())?, "B");
                for target in [pid,pid_b] {
                    rig.controller.send(target,json!({"action":"challenge","nonce":"before-stop"}))?;
                }
                phase("original A initial challenge",rig.controller.event("A","challenge")).await?;
                phase("original B initial challenge",rig.controller.event("B","challenge")).await?;
                let stopped = phase("Stop exact A Run",mutate(&sdk,"agent","stop",json!({"sessionId":session,"runId":run}))).await?;
                assert_eq!(stopped["requested"],true);
                let interrupt = phase("upstream exact A interrupt",rig.controller.event("A","interrupt")).await?;
                assert_eq!(interrupt["thread"],ready["thread"]); assert_eq!(interrupt["turn"],ready["turn"]);
                phase("A canonical cancelled state",terminal_state(&sdk,&session,&run,"cancelled")).await?;
                let transcript = phase("original A Domain closure",rig.transcript(pid)).await?;
                check_transcript(&transcript,&ready,Some("interrupted"));
                phase("A independent physical readiness",readiness(&sdk,&session,&run)).await?;
                assert!(isolated::closed_evidence(&resource_b).await.map_err(|e| e.to_string())?.is_none(),"B was not cancelled with A");
                let nonce = Uuid::new_v4().to_string();
                rig.controller.send(pid_b,json!({"action":"challenge","nonce":nonce}))?;
                phase("original B answers a fresh challenge after A Stop/cleanup",async {
                    let mut changes = rig.controller.changed.subscribe();
                    loop {
                        if let Some(event) = rig.controller.events().iter().find(|e| e["kind"] == "challenge" && e["nonce"] == nonce) {
                            assert_eq!(event["pid"],pid_b); assert_eq!(event["thread"],ready_b["thread"]); assert_eq!(event["turn"],ready_b["turn"]);
                            return Ok(());
                        }
                        changes.changed().await.map_err(|e| e.to_string())?;
                    }
                }).await?;
                assert!(!rig.controller.events().iter().any(|e| e["job"] == "B" && e["kind"] == "interrupt"));
                rig.controller.send(pid_b,json!({"action":"complete"}))?;
                phase("same original B completes",terminal_state(&sdk,&session_b,&run_b,"completed")).await?;
                let b = phase("original B Domain closure",rig.transcript(pid_b)).await?;
                check_transcript(&b,&ready_b,Some("completed"));
                phase("B independent physical readiness",readiness(&sdk,&session_b,&run_b)).await?;
                phase("actual side effect remains unique",unique_effect(&sdk,&title,&effect["session"],&session)).await?;
                rig.controller.assert_submissions(2,0);
                phase("close original SDK reader",sdk.close()).await?;
                rig.clients.pop();
                phase("Host quit/wait",rig.hosts[0].quit(&mut anchor)).await?;
                let a_facts = phase("public A canonical facts",rig.inspect(&session,&run)).await?;
                let b_facts = phase("public B canonical facts",rig.inspect(&session_b,&run_b)).await?;
                let (_,a_bound) = task_facts(&a_facts);
                let (_,b_bound) = task_facts(&b_facts);
                assert_ne!(a_bound["task"],b_bound["task"]);
                confirmed_task(&a_facts,&a_bound["task"]); confirmed_task(&b_facts,&b_bound["task"]);
                confirmed_effect(&a_facts,&a_bound["task"],&effect,&title,&session);
                assert!(!b_facts.iter().any(|f| f["kind"] == "external_effect"));
                let (mut reopened, continuation) = phase("reopen Host before the next native turn",rig.start()).await?;
                assert_ne!(anchor.epoch(),reopened.epoch());
                let resumed_run = phase("send a new turn on the same Maka session",
                    send_native(&continuation,&session_b,"D",&title,false)).await?;
                let resumed = phase("native provider accepted resumed turn",rig.controller.event("D","ready")).await?;
                assert_eq!(resumed["thread"],ready_b["thread"]);
                assert_ne!(resumed["turn"],ready_b["turn"]);
                let resumed_pid = resumed["pid"].as_u64().unwrap();
                rig.controller.send(resumed_pid,json!({"action":"complete"}))?;
                phase("resumed native turn completes",terminal_state(&continuation,&session_b,&resumed_run,"completed")).await?;
                let resumed_wire = phase("read resumed native wire",rig.transcript(resumed_pid)).await?;
                assert!(b.input.iter().any(|row| row["method"] == "thread/inject_items"
                    && row["params"]["items"][0]["role"] == "user"
                    && row["params"]["items"][0]["content"][0]["text"].as_str().unwrap().contains("<maka_system_instructions>")));
                let resume_request = resumed_wire.input.iter().find(|row| row["method"] == "thread/resume").unwrap();
                assert_eq!(resume_request["params"]["config"]["mcp_servers"]["maka"]["required"], true);
                assert_ne!(
                    resume_request["params"]["config"]["features"]["sleep_tool"], false,
                    "non-Baka Codex resume keeps Codex's built-in sleep tool"
                );
                assert!(resumed_wire.input.iter().any(|row| row["method"] == "thread/resume"
                    && row["params"]["threadId"] == ready_b["thread"]));
                assert!(!resumed_wire.input.iter().any(|row| matches!(row["method"].as_str(), Some("thread/start" | "thread/inject_items"))));
                let input = resumed_wire.input.iter().find(|row| row["method"] == "turn/start").unwrap();
                assert!(input["params"]["input"][0]["text"].as_str().unwrap().starts_with("MAKA_EXTERNAL_CASE "));
                let history = query(&continuation,"agent","history",json!({"sessionId":session_b,"position":{"kind":"start"},"includeThinking":false})).await?;
                let chunks = history["chunks"].as_array().ok_or("resumed history unavailable")?;
                for expected in [10,5] {
                    assert!(chunks.iter().any(|chunk| chunk["timing"]["executorUsage"]["totalTokens"] == expected),
                        "missing per-turn usage {expected}: {history}");
                }
                rig.controller.assert_submissions(3,1);
                phase("close resumed SDK reader",continuation.close()).await?;
                rig.clients.pop();
                phase("reopened Host quit/wait",rig.hosts[1].quit(&mut reopened)).await?;
            }
            Ok::<_,String>(())
        }).await.map_err(|_| "overall external-job case deadline".to_owned())?
    }).catch_unwind().await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => {
            if !cleanup.is_empty() {
                eprintln!("external case cleanup: {cleanup:?}");
            }
            std::panic::resume_unwind(panic)
        }
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[cfg(windows)]
#[path = "support/windows_sandbox.rs"]
pub(crate) mod windows_sandbox;
#[cfg(windows)]
use windows_sandbox::WindowsSandboxGuard;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composed_acp_setup_checks_a_provider_without_exposing_state_root()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    async fn run(command: &mut Command) -> Result<()> {
        let result = command
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if result.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{:?}: {}",
                result.status,
                String::from_utf8_lossy(&result.stderr)
            ))
        }
    }

    let sandbox = Sandbox::new().await?;
    let deployment = Uuid::new_v4().to_string();
    let source = sandbox.directory.path().join("composition");
    let config = sandbox.directory.path().join("installation.json");
    run(host::command(&sandbox)?
        .args(["host", "init", "--root"])
        .arg(&sandbox.root))
    .await?;
    let secret = dunce::canonicalize(&sandbox.root)?.join("private-probe");
    std::fs::write(&secret, "private")?;

    let executable = node_executable().await?;
    let args = [
        "-e",
        r#"
        const fs = require('node:fs');
        const assert = require('node:assert/strict');
        const lines = require('node:readline').createInterface({input:process.stdin});
        const send = msg => console.log(JSON.stringify({jsonrpc:'2.0', ...msg}));
        const update = value => send({method:'session/update', params:{sessionId:'root',update:value}});
        const ask = (id, sessionId) => send({id, method:'session/request_permission',
            params:{sessionId, title:'Child consent', options:[{optionId:'no',name:'Deny',kind:'reject_once'}]}});
        let prompt;
        lines.on('line', line => {
            const {id, method, params, result, error} = JSON.parse(line);
            if (method === 'initialize') {
                assert.throws(() => fs.readFileSync(process.env.ACP_PRIVATE_PROBE),
                    e => ['EPERM','EACCES','ENOENT'].includes(e.code));
                send({id,result:{protocolVersion:2,info:{name:'isolated-probe',version:'1'},
                    capabilities:{session:{}},authMethods:[]}});
            } else if (method === 'session/new') {
                send({id,result:{sessionId:'root'}});
            } else if (method === 'session/prompt') {
                prompt = id;
                update({sessionUpdate:'user_message',messageId:'input',content:params.prompt});
                update({sessionUpdate:'state_update',state:'running'});
                ask('unannounced', 'child');
            } else if (id === 'unannounced') {
                assert.equal(error?.code, -32602);
                update({sessionUpdate:'subagent_update',sessionId:'child'});
                ask('announced', 'child');
            } else if (id === 'announced') {
                assert.deepEqual(result?.outcome, {outcome:'selected',optionId:'no'});
                send({id:prompt,result:{messageId:'input'}});
                update({sessionUpdate:'agent_message',messageId:'result',
                    content:[{type:'text',text:'Child permission denied.'}]});
                update({sessionUpdate:'state_update',state:'idle',stopReason:'end_turn'});
                lines.close();
                process.stdin.destroy();
            }
        });
    "#,
    ];
    let helper = std::env::var_os("CARGO_BIN_EXE_maka").ok_or("missing CLI helper")?;
    let configuration = json!({
        "locale":"en","hostDeployment":deployment,
        "agent":{"permissions":{"access":"read_only","requestPermissions":false},"tools":[]},
        "acpExecutors":[{"name":"probe","configuration":{"agent":{"id":"probe","displayName":"Probe",
            "executable":executable,"args":args,"env":{"ACP_PRIVATE_PROBE":secret}}}}],
        "executorProcesses":{"setupDirectory":sandbox.workspace, "helper":PathBuf::from(helper),
            "filesystem":{"default":"read","rules":[],"denyGlobs":[]},"network":"denied"}
    });
    std::fs::write(&config, serde_json::to_vec(&configuration)?)?;
    run(host::command(&sandbox)?
        .args(["application", "compose", "--configuration"])
        .arg(config)
        .arg("--output")
        .arg(&source))
    .await?;
    let mut commit = host::command(&sandbox)?;
    commit
        .args(["application", "commit", "--root"])
        .arg(&sandbox.root)
        .args([
            "--deployment",
            &deployment,
            "--expected-revision",
            "0",
            "--input",
        ])
        .arg(source.join("host.json"));
    for package in std::fs::read_dir(source.join("packages"))? {
        commit.arg("--package").arg(package?.path());
    }
    run(&mut commit).await?;
    #[cfg(windows)]
    let sandbox_guard = WindowsSandboxGuard::setup(&sandbox.root).await?;
    let mut serve = host::command(&sandbox)?;
    // Account isolation walks the denied native-task directory under the Host's TEMP.
    #[cfg(windows)]
    serve
        .env("TMP", sandbox.directory.path())
        .env("TEMP", sandbox.directory.path());
    serve
        .args(["application", "serve", "--root"])
        .arg(&sandbox.root)
        .args(["--deployment", &deployment, "--endpoints"])
        .arg(source.join("endpoints.json"));
    let mut host = Host::spawn_service(serve)?;
    let result = phase("composed ACP setup", async {
        let (mut anchor, address) = host.ready().await?;
        let client = Client::new(
            HostClient::connect(&address, Some(anchor.epoch())).await?,
            Journal::open(&sandbox.journal).await?,
            "receipts".into(),
        )?;
        let checked = mutate(
            &client,
            "agent",
            "executorSetup",
            json!({"executor":"probe","action":{"kind":"check"}}),
        )
        .await?;
        if checked != json!({
            "kind": "checked",
            "info": {"title": null, "name": "isolated-probe", "version": "1"},
            "methods": []
        }) {
            return Err(format!("ACP provider check: {checked}"));
        }
        let created = mutate(&client, "agent", "create", json!({
            "title":"ACP child permission", "automaticTitle":false, "labels":[],
            "workspace":{"kind":"directory","path":sandbox.workspace},
            "backend":{"kind":"executor","selection":{"executor":"probe","settings":{}}}
        })).await?;
        let session = created["session"]["id"].as_str().ok_or("missing ACP session")?;
        let run = send_native(&client, session, "permission", "Child consent", false).await?;
        let wait_form = async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                let pending = query(&client, "agent", "pendingInteractions", json!({"sessionId":session})).await?;
                if let Some(id) = pending["entries"][0]["requestId"].as_str() {
                    break Ok::<_,String>(id.to_owned());
                }
            }
        };
        let request = tokio::select! {
            id = wait_form => id?,
            result = terminal_state(&client, session, &run, "completed") => return Err(format!("ACP ended before child form: {result:?}")),
        };
        let form = query(&client, "agent", "interaction", json!({"sessionId":session,"requestId":request})).await?;
        let message = form["request"]["message"].as_str().ok_or_else(||format!("expected form: {form}"))?;
        assert!(message.contains(r#""sessionId":"child""#), "{message}");
        let answer = mutate(&client, "agent", "respond", json!({"sessionId":session,"requestId":request,
            "answer":{"kind":"form","action":"accept","values":{"permission":"no"}}})).await?;
        assert_eq!(answer["kind"], "recorded", "{answer}");
        terminal_state(&client, session, &run, "completed").await?;
        client.close().await?;
        host.quit(&mut anchor).await?;
        Ok(())
    })
    .await;
    host.cleanup().await?;
    #[cfg(windows)]
    sandbox_guard.teardown().await?;
    result?;
    Ok(())
}

fn remove_task_resource(root: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fn make_writable(dir: &Path) -> std::io::Result<()> {
            let mut stack = vec![dir.to_owned()];
            while let Some(path) = stack.pop() {
                let meta = std::fs::symlink_metadata(&path)?;
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
                    for entry in std::fs::read_dir(&path)? {
                        stack.push(entry?.path());
                    }
                }
            }
            Ok(())
        }
        make_writable(root)?;
    }
    #[cfg(windows)]
    {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match std::fs::remove_dir_all(root) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(error),
            }
        }
    }
    #[cfg(not(windows))]
    std::fs::remove_dir_all(root)
}

fn file_digest(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut hash = sha2::Sha256::default();
    {
        use sha2::Digest;
        let mut input = std::fs::File::open(path)?;
        let mut buffer = [0; 65536];
        loop {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
    }
    Ok(sha2::Digest::finalize(hash).into())
}

async fn private_release_task(
    source: &Path,
    state: &Path,
) -> std::result::Result<isolated::TaskOwner, Box<dyn std::error::Error>> {
    use maka_sandbox::{
        Destination, Network, Sandbox as ProcessSandbox,
        filesystem::{Access, Policy},
    };
    let helper = std::env::var_os("CARGO_BIN_EXE_maka").ok_or("missing CLI helper")?;
    let policy = ProcessSandbox::Managed {
        filesystem: Policy::uniform(Access::Read),
        network: Network::destination(Destination::new("127.0.0.1", 9)?),
    };
    let runtime = isolated::SandboxRuntime::default();
    #[cfg(target_os = "linux")]
    let runtime = runtime.with_network_helper(PathBuf::from(&helper));
    #[cfg(windows)]
    let runtime = runtime.with_backend(Arc::new(
        maka_host_runtime::sandbox::windows::Backend::new(state, Path::new(&helper)),
    ));
    Ok(isolated::TaskOwner::prepare(
        source,
        state,
        Path::new(&helper),
        &policy,
        &Policy::uniform(Access::Read),
        &runtime,
        CancellationToken::new(),
    )
    .await?)
}

#[tokio::test]
async fn installed_program_runs_with_private_inputs_and_publishes_its_snapshot()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let state = temp.path().join("root");
    std::fs::create_dir(&source)?;
    std::fs::create_dir(&state)?;
    std::fs::write(source.join("document"), b"original")?;
    std::fs::write(state.join("secret"), b"private")?;
    #[cfg(windows)]
    let sandbox_guard = WindowsSandboxGuard::setup(&state).await?;
    let outcome: std::result::Result<(), Box<dyn std::error::Error>> = async {
    let mut owner = private_release_task(&source, &state).await?;
    let descriptor = owner.descriptor();
    owner.seed_home([
        Ok(isolated::HomeEntry {
            relative_path: PathBuf::from(".config/profile"),
            mode: 0o700,
            kind: isolated::HomeEntryKind::Directory,
        }),
        #[cfg(unix)]
        Ok(isolated::HomeEntry {
            relative_path: PathBuf::from(".config/profile-link"),
            mode: 0o777,
            kind: isolated::HomeEntryKind::Symlink {
                target: PathBuf::from("profile"),
            },
        }),
    ])?;
    let home = owner.home_capture().cloned().expect("managed HOME custody");
    let candidate = owner.candidate_capture()?;
    // Use a real native program in both release slots so the kernel must load
    // both delivered files. The originals deliberately live under StateRoot.
    let installation = state.join("plugin-data").join("fixture");
    std::fs::create_dir_all(&installation)?;
    let node = node_executable().await?;
    let digest = file_digest(&node)?;
    let installed_file = |name: &'static str| -> std::io::Result<isolated::ProgramFile> {
        let path = installation.join(name);
        std::fs::copy(&node, &path)?;
        Ok(isolated::ProgramFile {
            name,
            source: std::fs::File::open(path)?,
            sha256: digest,
        })
    };
    let program = isolated::InstalledProgram {
        executable: installed_file(if cfg!(windows) {
            "agy_acp_server.exe"
        } else {
            "agy_acp_server.par"
        })?,
        helper: installed_file(if cfg!(windows) {
            "localharness_external.exe"
        } else {
            "localharness_external"
        })?,
        helper_env: "ANTIGRAVITY_HARNESS_PATH",
    };
    let mut command =
        maka_process::Command::private_task(installation.join(program.executable.name));
    command.args(["-e", r#"
        const fs = require('node:fs'), os = require('node:os'), path = require('node:path'), assert = require('node:assert/strict');
        assert.equal(fs.readFileSync('document', 'utf8'), 'original');
        assert.throws(() => fs.readFileSync(process.argv[1]), e => ['EACCES','EPERM','ENOENT'].includes(e.code));
        const helper = process.env.ANTIGRAVITY_HARNESS_PATH;
        // Use file-backed stdout in TMP rather than libuv's default stdio:'pipe':
        // Windows NPFS ignores TokenDefaultDacl for CreateNamedPipeW(..., NULL), so
        // WRITE_RESTRICTED tokens (Account backend) reject libuv's pipe client open.
        const helperOut = path.join(os.tmpdir(), 'helper.out');
        const fd = fs.openSync(helperOut, 'w');
        const helperRun = require('node:child_process').spawnSync(helper, ['-p', '42'], { stdio: ['ignore', fd, 'inherit'] });
        fs.closeSync(fd);
        assert.equal(helperRun.error, undefined);
        assert.equal(helperRun.status, 0);
        assert.equal(fs.readFileSync(helperOut, 'utf8').trim(), '42');
        assert.throws(() => fs.writeFileSync(path.join(path.dirname(helper), 'extra'), ''), e => ['EACCES','EPERM','EROFS'].includes(e.code));
        assert.ok(process.env.HTTP_PROXY);
        fs.writeFileSync('document', 'candidate');
        fs.writeFileSync(path.join(process.env.HOME, '.config', process.platform === 'win32' ? 'profile' : 'profile-link', 'settings'), 'config');
    "#]).arg(dunce::canonicalize(&state)?.join("secret"));
    owner
        .bind_installed_program(&mut command, Arc::new(program))
        .await?;
    assert!(
        !descriptor.resource_ref.join("inputs/runtime").exists(),
        "bind must defer runtime staging until spawn"
    );
    let mut watch = EvidenceWatch::open(&descriptor, EvidenceInterest::Cleanup).await?;
    let process = owner.spawn_pipe(command).await?;
    let maka_process::pipe::Spawned {
        mut child,
        stdin,
        stdout: _,
        mut stderr,
    } = process;
    drop(stdin);
    let mut diagnostics = String::new();
    let (status, _) = tokio::time::timeout(Duration::from_secs(45), async {
        tokio::try_join!(child.wait(), stderr.read_to_string(&mut diagnostics))
    })
    .await??;
    let observed = tokio::time::timeout(Duration::from_secs(45), watch.wait()).await;
    watch.close().await?;
    observed??;
    assert!(status.success(), "{status}: {diagnostics}");

    assert!(
        !descriptor.resource_ref.join("inputs/runtime").exists(),
        "closed task must reclaim staged inputs/runtime"
    );
    let evidence = isolated::closed_evidence(&descriptor)
        .await?
        .expect("closed managed task evidence");
    assert!(evidence.snapshot.is_some());
    assert_eq!(std::fs::read(source.join("document")).unwrap(), b"original");
    let candidate = candidate.freeze().await?;
    let isolated::BaselineEntry::File { file, mode } =
        candidate.open_entry(Path::new("document"))?
    else {
        panic!("candidate did not contain document");
    };
    use maka_fs_tools::{MutationExecutor, WriteCoordinator, WriteScope, publication::*};
    let writer = MutationExecutor::new(
        &source,
        WriteScope::Restricted {
            roots: vec![source.clone()],
        },
        WriteCoordinator::shared(),
    )?;
    let identity = candidate.snapshot().source_identity();
    let content = |bytes: &[u8]| maka_agent_facts::durable::ContentRef {
        digest: maka_agent_facts::artifact::content_digest(bytes),
        bytes: bytes.len() as u64,
    };
    let source_id = SourceIdentity {
        device: identity.device,
        inode: identity.inode.into(),
    };
    let change = PublicationChange {
        path: "document".into(),
        expected: PublicationEntry::File {
            content: content(b"original"),
            mode,
        },
        candidate: PublicationEntry::File {
            content: content(b"candidate"),
            mode,
        },
    };
    let published = writer
        .publish_change(
            change,
            source_id,
            Some(Box::new(file)),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(published, PublicationResult::Applied);
    assert_eq!(std::fs::read(source.join("document"))?, b"candidate");
    let home = home.freeze().await?;
    let settings = home
        .entries()?
        .find_map(|entry| match entry {
            Ok(entry) if entry.relative_path == Path::new(".config/profile/settings") => {
                Some(Ok(entry.kind))
            }
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .transpose()?;
    let Some(isolated::HomeEntryKind::File { mut file }) = settings else {
        panic!("frozen HOME did not contain settings");
    };
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    assert_eq!(contents, "config");
    drop((file, home, candidate, evidence, child));
    remove_task_resource(&descriptor.resource_ref)?;
    Ok(())
    }
    .await;
    #[cfg(windows)]
    sandbox_guard.teardown().await?;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pinned_memory_is_skipped_for_external_executor_without_blocking_send() {
    let mut rig = Rig::new().await.expect("owned external job fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
        rig.configure(&mut anchor, &bootstrap, "codex").await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let prefs = query(&sdk, "settings", "assistantPreferences", json!({})).await?;
        mutate(&sdk, "settings", "updateAssistantPreferences", json!({
            "expectedRevision": prefs["revision"], "mutation": {"kind":"memory","value":{"enabled":true,"agentReadEnabled":true}}
        })).await?;
        let pin = mutate(&sdk,"agent","changeMemory",json!({"kind":"create","content":"External boundary fixture","pinned":true})).await?;
        assert_eq!(pin["kind"], "saved", "{pin}");
        let session = mutate(&sdk,"agent","create",json!({
            "title":"External memory boundary","automaticTitle":false,"labels":[],
            "workspace":{"kind":"directory","path":rig.sandbox.workspace},
            "backend":{"kind":"executor","selection":{"executor":"external","settings":{"runtime":"codex","model":"gpt-fixture"}}}
        })).await?;
        assert_eq!(session["kind"],"created","{session}");
        let session_id = session["session"]["id"].as_str().ok_or("missing session id")?;
        let run = send_native(&sdk, session_id, "B", "External memory boundary", false).await?;
        let ready = rig.controller.event("B", "ready").await?;
        let pid = ready["pid"].as_u64().unwrap();
        rig.controller.send(pid, json!({"action":"complete"}))?;
        terminal_state(&sdk, session_id, &run, "completed").await?;
        let loaded = query(&sdk, "agent", "loadedMemories", json!({"sessionId": session_id, "runId": run})).await?;
        assert_eq!(loaded, json!([]), "external executor should skip pinned memories: {loaded}");
        let wire = rig.transcript(pid).await?;
        assert!(
            !wire.input.iter().any(|row| row.to_string().contains("External boundary fixture")),
            "pinned memory leaked into external executor prompt: {:?}",
            wire.input
        );
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].quit(&mut anchor).await?;
        Ok::<_, String>(())
    }).catch_unwind().await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_host_reaps_the_active_original_external_process() {
    let mut rig = Rig::new().await.expect("owned external job fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        phase(
            "configure external runtime",
            rig.configure(&mut anchor, &bootstrap, "codex"),
        )
        .await?;
        phase("close bootstrap session", bootstrap.close()).await?;
        rig.clients.pop();
        let sdk = phase("connect to the active Host", connect_sdk(&mut rig, &anchor)).await?;
        let (session, run) = phase(
            "start an external task that waits for the fixture",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "A",
                "quit-active-external",
                true,
                "codex",
            ),
        )
        .await?;
        let ready = phase("provider is running", rig.controller.event("A", "ready")).await?;
        phase(
            "provider is bound",
            checkpoint(&sdk, &session, &run, &ready["checkpoint"]),
        )
        .await?;
        let pid = ready["pid"].as_u64().ok_or("original PID missing")?;
        let resource = rig.controller.resource(pid)?;
        assert!(
            isolated::closed_evidence(&resource)
                .await
                .map_err(|error| error.to_string())?
                .is_none()
        );
        phase("close UI session", sdk.close()).await?;
        rig.clients.pop();
        phase(
            "quit original Host without completing the task",
            rig.hosts[0].quit(&mut anchor),
        )
        .await?;
        assert!(
            isolated::closed_evidence(&resource)
                .await
                .map_err(|error| error.to_string())?
                .is_some()
        );
        rig.controller.assert_submissions(1, 0);
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_stop_isolates_parallel_original_external_jobs() {
    run_case(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_concurrent_section_creation_and_writer_lock_failure() {
    let mut rig = Rig::new().await.expect("owned external job fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        let state_dir = rig.sandbox.home.to_string_lossy().into_owned();
        phase(
            "configure codex runtime with slow section creation",
            rig.configure_with_env(
                &mut anchor,
                &bootstrap,
                "codex",
                &[
                    ("FAKE_STATE_DIR", state_dir),
                    ("FAKE_SECTION_CREATE_DELAY_MS", "150".into()),
                ],
            ),
        )
        .await?;
        phase("close bootstrap session", bootstrap.close()).await?;
        rig.clients.pop();
        let sdk = phase("connect to active Host", connect_sdk(&mut rig, &anchor)).await?;

        let (launched_b, launched_e) = tokio::join!(
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "B",
                "codex-section-race-b",
                false,
                "codex",
            ),
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "E",
                "codex-section-race-e",
                false,
                "codex",
            ),
        );
        let (session_b, run_b) = launched_b?;
        let (session_e, run_e) = launched_e?;
        let (ready_b, ready_e) = tokio::join!(
            rig.controller.event("B", "ready"),
            rig.controller.event("E", "ready"),
        );
        let ready_b = ready_b?;
        let ready_e = ready_e?;
        let thread_b = ready_b["thread"]
            .as_str()
            .ok_or("thread_b missing")?
            .to_owned();
        let thread_e = ready_e["thread"]
            .as_str()
            .ok_or("thread_e missing")?
            .to_owned();

        rig.controller.send(
            ready_b["pid"].as_u64().unwrap(),
            json!({"action":"complete"}),
        )?;
        rig.controller.send(
            ready_e["pid"].as_u64().unwrap(),
            json!({"action":"complete"}),
        )?;
        phase(
            "first concurrent turn B completes",
            terminal_state(&sdk, &session_b, &run_b, "completed"),
        )
        .await?;
        phase(
            "first concurrent turn E completes",
            terminal_state(&sdk, &session_e, &run_e, "completed"),
        )
        .await?;

        let events = rig.controller.events();
        let creates: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "thread_section_create")
            .collect();
        assert_eq!(
            creates.len(),
            1,
            "concurrent fresh sessions must create at most one Maka section: {events:?}"
        );
        assert_eq!(creates[0]["name"], "Maka");
        let section_id = creates[0]["sectionId"]
            .as_str()
            .ok_or("created section id missing")?
            .to_owned();

        let moves: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "thread_section_move")
            .collect();
        assert_eq!(moves.len(), 2, "{moves:?}");
        assert!(moves.iter().all(|e| e["sectionId"] == section_id));
        assert!(moves.iter().any(|e| e["thread"] == thread_b));
        assert!(moves.iter().any(|e| e["thread"] == thread_e));

        let names: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "thread_name_set")
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names.iter().all(|e| {
                e["name"]
                    .as_str()
                    .is_some_and(|name| name.ends_with(" (Maka)"))
            }),
            "{names:?}"
        );

        let lock_file = rig.sandbox.home.join(format!("lock-thread-{thread_b}"));
        tokio::fs::write(&lock_file, b"locked")
            .await
            .map_err(|error| error.to_string())?;
        let locked_run = phase(
            "send follow-up while Codex thread writer lock is held",
            send_native(&sdk, &session_b, "F", "locked-followup", false),
        )
        .await?;
        phase(
            "locked resume fails cleanly",
            terminal_state(&sdk, &session_b, &locked_run, "failed"),
        )
        .await?;
        let locked_history = phase(
            "read writer-lock failure from session history",
            query(
                &sdk,
                "agent",
                "history",
                json!({"sessionId":session_b,"position":{"kind":"start"},"includeThinking":false}),
            ),
        )
        .await?;
        let locked_text = serde_json::to_string(&locked_history).unwrap();
        assert!(
            locked_text.contains("Codex Desktop") && locked_text.contains(&thread_b),
            "writer-lock failure should explain Codex Desktop lock and thread id: {locked_history}"
        );

        tokio::fs::remove_file(&lock_file)
            .await
            .map_err(|error| error.to_string())?;
        let unlocked_run = phase(
            "retry follow-up after clearing Codex thread lock",
            send_native(&sdk, &session_b, "D", "unlocked-followup", false),
        )
        .await?;
        let resumed = phase(
            "resumed turn reuses original Codex thread",
            rig.controller.event("D", "ready"),
        )
        .await?;
        assert_eq!(resumed["thread"], thread_b);
        rig.controller.send(
            resumed["pid"].as_u64().unwrap(),
            json!({"action":"complete"}),
        )?;
        phase(
            "unlocked retry completes",
            terminal_state(&sdk, &session_b, &unlocked_run, "completed"),
        )
        .await?;

        phase("close UI session", sdk.close()).await?;
        rig.clients.pop();
        phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_keeps_the_peer_alive_while_a_worker_fails_to_close() {
    let mut rig = Rig::new().await.expect("isolated ACP Host");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = rig.start().await?;
        rig.configure(&mut anchor, &bootstrap, "antigravity")
            .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let (a, run_a) = phase(
            "launch A",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-stuck-close",
                "A",
                true,
                "antigravity",
            ),
        )
        .await?;
        let (b, run_b) = phase(
            "launch B",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-peer",
                "B",
                true,
                "antigravity",
            ),
        )
        .await?;
        let first = phase(
            "A is live",
            rig.controller.event("ACP-stuck-close", "ready"),
        )
        .await?;
        let peer = phase("B is live", rig.controller.event("ACP-peer", "ready")).await?;
        assert_ne!(first["front"], peer["front"]);
        assert_ne!(first["pid"], peer["pid"]);

        let original_a = rig.resource(first["pid"].as_u64().unwrap()).await?;
        let original_b = rig.resource(peer["pid"].as_u64().unwrap()).await?;

        let stopped = phase(
            "stop A while B stays active",
            mutate(&sdk, "agent", "stop", json!({"sessionId":a,"runId":run_a})),
        )
        .await?;
        assert_eq!(stopped["requested"], true);
        phase(
            "A's close is outstanding",
            rig.controller.event("ACP-stuck-close", "close_pending"),
        )
        .await?;
        // A must seal and cancel without waiting for peer B to finish.
        phase("A seals independently of B", sealed(original_a)).await?;
        phase(
            "A is cancelled while B is still running",
            terminal_state(&sdk, &a, &run_a, "cancelled"),
        )
        .await?;
        assert!(
            isolated::cleanup_evidence(&original_b)
                .await
                .map_err(|e| e.to_string())?
                .is_none(),
            "B must stay physically live while A's stuck worker is reaped"
        );
        rig.controller.send(
            peer["pid"].as_u64().unwrap(),
            json!({"action":"complete","promptId":peer["promptId"]}),
        )?;
        phase("B completes", terminal_state(&sdk, &b, &run_b, "completed")).await?;
        phase("B seals on completion", sealed(original_b)).await?;
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].quit(&mut anchor).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_stop_cancels_stuck_session_resume_without_blocking_peer() {
    let mut rig = Rig::new().await.expect("isolated ACP Host");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = rig.start().await?;
        rig.configure(&mut anchor, &bootstrap, "antigravity")
            .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        // Establish a native Antigravity session on A first so turn 2 uses session/resume.
        let (a, run_a1) = phase(
            "launch A turn 1",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-steer-1",
                "A-resume",
                true,
                "antigravity",
            ),
        )
        .await?;
        let first = phase(
            "A turn 1 is live",
            rig.controller.event("ACP-steer-1", "ready"),
        )
        .await?;
        phase(
            "A turn 1 completes",
            terminal_state(&sdk, &a, &run_a1, "completed"),
        )
        .await?;

        // Start a long-running peer session B that stays active across A's stuck resume.
        let (b, run_b) = phase(
            "launch peer B",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-peer",
                "B-active",
                true,
                "antigravity",
            ),
        )
        .await?;
        let peer = phase("peer B is live", rig.controller.event("ACP-peer", "ready")).await?;
        let original_b = rig.resource(peer["pid"].as_u64().unwrap()).await?;

        // Hang A's session/resume without replying, mirroring an upstream loadCodeAssist stall.
        let hold_resume = rig.sandbox.workspace.join("hold-acp-resume");
        tokio::fs::write(&hold_resume, "hold")
            .await
            .map_err(|e| e.to_string())?;
        let run_a2 = phase(
            "send A turn 2 with hung session/resume",
            send_native(&sdk, &a, "ACP-hung", "A-resume", false),
        )
        .await?;
        phase(
            "A's session/resume is hung",
            rig.controller.event("ACP-handoff", "resume_pending"),
        )
        .await?;

        let stopped = phase(
            "stop hung session/resume on A",
            mutate(&sdk, "agent", "stop", json!({"sessionId":a,"runId":run_a2})),
        )
        .await?;
        assert_eq!(stopped["requested"], true);
        phase(
            "A turn 2 cancels immediately without waiting for B",
            terminal_state(&sdk, &a, &run_a2, "cancelled"),
        )
        .await?;

        // A can immediately resume and complete a new turn while B is still running.
        tokio::fs::remove_file(&hold_resume)
            .await
            .map_err(|e| e.to_string())?;
        let run_a3 = phase(
            "send A turn 3 while B is still active",
            send_native(&sdk, &a, "ACP-wake", "A-resume", false),
        )
        .await?;
        let recovered = phase(
            "A turn 3 resumes",
            rig.controller.event("ACP-wake", "ready"),
        )
        .await?;
        assert_eq!(recovered["thread"], first["thread"]);
        phase(
            "A turn 3 completes",
            terminal_state(&sdk, &a, &run_a3, "completed"),
        )
        .await?;

        // Peer B remained untouched the entire time and still completes cleanly.
        assert!(
            isolated::cleanup_evidence(&original_b)
                .await
                .map_err(|e| e.to_string())?
                .is_none()
        );
        rig.controller.send(
            peer["pid"].as_u64().unwrap(),
            json!({"action":"complete","promptId":peer["promptId"]}),
        )?;
        phase("B completes", terminal_state(&sdk, &b, &run_b, "completed")).await?;
        phase("B seals on completion", sealed(original_b)).await?;

        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].quit(&mut anchor).await?;
        let facts = rig.inspect(&a, &run_a2).await?;
        assert!(
            facts.iter().any(|f| {
                f["kind"] == "external_task_cleanup_observed" && f["cleanup"]["kind"] == "confirmed"
            }),
            "hung session/resume run must confirm cleanup independently of peer B: {facts:?}"
        );
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_reopens_original_external_transcript_without_resubmission() {
    run_case(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_can_continue_after_host_restarts_during_a_prompt() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    tokio::fs::write(
        rig.sandbox.workspace.join("restart-video.mp4"),
        include_bytes!("../../../../third-party/nsh/crates/nsh-platform-web/tests/video/clip.mp4"),
    )
    .await
    .expect("stage the original video fixture");
    let outcome =
        AssertUnwindSafe(async {
            let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
            phase(
                "enable Antigravity ACP",
                rig.configure(&mut anchor, &bootstrap, "antigravity"),
            )
            .await?;
            bootstrap.close().await?;
            rig.clients.pop();
            let sdk = connect_sdk(&mut rig, &anchor).await?;
            let (session, run) = phase(
                "send first prompt",
                launch(
                    &sdk,
                    &rig.sandbox.workspace,
                    "ACP-original",
                    "Antigravity restart",
                    true,
                    "antigravity",
                ),
            )
            .await?;
            let original = phase(
                "first ACP prompt delivered",
                rig.controller.event("ACP-original", "ready"),
            )
            .await?;
            let before = phase(
                "first ACP output saved",
                checkpoint(&sdk, &session, &run, &original["checkpoint"]),
            )
            .await?;
            let pid = original["pid"].as_u64().unwrap();
            assert!(
                isolated::closed_evidence(&rig.resource(pid).await?)
                    .await
                    .map_err(|e| e.to_string())?
                    .is_none()
            );
            sdk.close().await?;
            rig.clients.pop();
            phase("kill and reap original Host", rig.hosts[0].sigkill()).await?;
            let (mut reopened, recovery) = phase("reopen the same Root", rig.start()).await?;
            assert_ne!(reopened.epoch(), anchor.epoch());
            let transcript = phase(
                "original ACP process exited and all streams drained",
                rig.transcript(pid),
            )
            .await?;
            assert!(
                !transcript
                    .output
                    .iter()
                    .any(|row| row["id"] == transcript.task_prompt()["id"]
                        && row.get("method").is_none())
            );
            phase(
                "interrupted Run",
                terminal_state(&recovery, &session, &run, "cancelled"),
            )
            .await?;
            let after = phase(
                "original partial answer remains",
                checkpoint(&recovery, &session, &run, &original["checkpoint"]),
            )
            .await?;
            assert_eq!(after["prefix"], before["prefix"]);
            let maka_home = rig.sandbox.home.join(".maka");
            tokio::fs::create_dir_all(&maka_home)
                .await
                .map_err(|e| e.to_string())?;
            tokio::fs::write(
                maka_home.join("AGENTS.md"),
                "ACP resumed instruction revision",
            )
            .await
            .map_err(|e| e.to_string())?;
            let next = phase(
                "send a new message in the original conversation",
                send_native(
                    &recovery,
                    &session,
                    "ACP-followup",
                    "Antigravity restart",
                    false,
                ),
            )
            .await?;
            assert_ne!(next, run);
            let resumed = phase(
                "new prompt reaches Antigravity",
                rig.controller.event("ACP-followup", "ready"),
            )
            .await?;
            assert_eq!(resumed["thread"], original["thread"]);
            phase(
                "read pre-restart archive and mixed video through EOF",
                rig.controller
                    .event("ACP-followup", "restart_archives_verified"),
            )
            .await?;
            phase(
                "follow-up completes",
                terminal_state(&recovery, &session, &next, "completed"),
            )
            .await?;
            let resumed_transcript = phase(
                "seal resumed process",
                rig.transcript(resumed["pid"].as_u64().unwrap()),
            )
            .await?;
            for (wire, method, label, revised) in [
                (&transcript, "session/new", "ACP-original", false),
                (&resumed_transcript, "session/resume", "ACP-followup", true),
            ] {
                let open = wire
                    .input
                    .iter()
                    .find(|row| row["method"] == method)
                    .unwrap();
                assert_eq!(
                    Path::new(open["params"]["cwd"].as_str().unwrap())
                        .canonicalize()
                        .unwrap(),
                    rig.sandbox.workspace.canonicalize().unwrap()
                );
                let instructions = open
                    .pointer("/params/_meta/antigravity/systemPrompt/append")
                    .and_then(Value::as_str)
                    .unwrap();
                assert!(instructions.contains("mcp_maka_exec"));
                assert_eq!(
                    instructions.contains("ACP resumed instruction revision"),
                    revised
                );
                let [user] = wire.task_prompt()["params"]["prompt"]
                    .as_array()
                    .unwrap()
                    .as_slice()
                else {
                    panic!(
                        "expected only the user task block when systemPrompt.append is supported"
                    );
                };
                let task = user["text"].as_str().unwrap();
                assert!(task.contains(label));
                assert!(!task.contains("<maka_system_instructions>"));
                if revised {
                    assert!(!task.contains("ACP-original"));
                }
            }
            let events = rig.controller.events();
            assert_eq!(
                events.iter().filter(|e| e["kind"] == "hello").count(),
                2,
                "{events:?}"
            );
            assert!(events.iter().all(|e| e["kind"] != "failure"), "{events:?}");
            phase(
                "resumed Run settles before Host quit",
                readiness(&recovery, &session, &next),
            )
            .await?;
            let observed =
                query(&recovery, "agent", "observe", json!({"sessionId":session})).await?;
            assert_eq!(observed["session"]["hasUnread"], true);
            let history = query(&recovery, "agent", "history", json!({
            "sessionId":session,"position":{"kind":"tail"},"includeThinking":false,"view":"chat"
        })).await?;
            let final_reply = history["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|chunk| {
                    chunk["role"] == "assistant" && chunk["text"] == "ACP follow-up final reply"
                })
                .ok_or("external final reply missing from history")?;
            let message = final_reply["messageId"]
                .as_str()
                .ok_or("final reply identity missing")?;
            assert_eq!(observed["session"]["tailMessageId"], message);
            let read = recovery
                .control(
                    Uuid::new_v4(),
                    "markRead",
                    json!({
                        "sessionId":session,"messageId":message
                    }),
                )
                .await?;
            read.prepare().await?;
            receipt_value(&read.confirm().await?)?;
            let observed =
                query(&recovery, "agent", "observe", json!({"sessionId":session})).await?;
            assert_eq!(observed["session"]["hasUnread"], false);
            let external = query(
                &recovery,
                "agent",
                "externalAgents",
                json!({"inspect":true}),
            )
            .await?;
            let target = &external["target"];
            let source = query(&recovery, "management", "read", json!({})).await?;
            let original_epoch = reopened.catalogue().describe("agent")?.registration_epoch;
            let mut setting = target["path"]
                .as_array()
                .ok_or("external target path missing")?
                .clone();
            setting.extend([json!("runtimes"), json!("antigravity")]);
            let changed = mutate(
                &recovery,
                "management",
                "configureBatch",
                json!({
                    "expectedRevision":source["source"]["reference"]["revision"],
                    "edits":[{"instance":target["source"]["namespace"],"changes":[
                        {"path":setting,"value":{"kind":"boolean","value":false}}
                    ]}]
                }),
            )
            .await?;
            assert_eq!(changed["status"], "committed", "{changed}");
            phase("apply the disabled Antigravity runtime", async {
                loop {
                    reopened.refresh().await?;
                    let epoch = reopened.catalogue().describe("agent")?.registration_epoch;
                    if epoch.is_some() && epoch != original_epoch {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                Ok(())
            })
            .await?;
            recovery.close().await?;
            rig.clients.pop();
            phase("quit reopened Host", rig.hosts[1].quit(&mut reopened)).await?;
            Ok::<_, String>(())
        })
        .catch_unwind()
        .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_steers_new_and_queued_messages_before_older_followups() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let work = async {
        let (mut anchor, bootstrap) = rig.start().await?;
        rig.configure(&mut anchor, &bootstrap, "antigravity")
            .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let (session, _) = launch(
            &sdk,
            &rig.sandbox.workspace,
            "ACP-original",
            "Steering",
            true,
            "antigravity",
        )
        .await?;
        let original = rig.controller.event("ACP-original", "ready").await?;
        let message = |label: &str| {
            format!(
                "MAKA_EXTERNAL_CASE {}",
                json!({"label":label, "session":session})
            )
        };
        let backlog = mutate(
            &sdk,
            "agent",
            "send",
            json!({"sessionId":session, "message":message("ACP-wake"), "delivery":"queue"}),
        )
        .await?;
        let queued = mutate(
            &sdk,
            "agent",
            "send",
            json!({"sessionId":session, "message":message("ACP-promoted"), "delivery":"queue"}),
        )
        .await?;
        let promoted = mutate(
            &sdk,
            "agent",
            "editQueue",
            json!({
                "sessionId": session, "expectedRevision":queued["revision"],
                "edit":{"kind":"promote", "messageId":queued["messageId"]}
            }),
        )
        .await?;
        assert_eq!(promoted["kind"], "committed", "{promoted}");
        let first = rig.controller.event("ACP-promoted", "ready").await?;
        assert_eq!(first["thread"], original["thread"]);

        let direct = mutate(
            &sdk,
            "agent",
            "send",
            json!({"sessionId":session, "message":message("ACP-peer")}),
        )
        .await?;
        assert_eq!(direct["kind"], "queued", "{direct}");
        let second = rig.controller.event("ACP-peer", "ready").await?;
        assert_eq!(second["thread"], original["thread"]);
        let pending = query(&sdk, "agent", "queue", json!({"sessionId":session})).await?;
        let entries = pending["entries"]
            .as_array()
            .ok_or("queue entries missing")?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["messageId"], backlog["messageId"]);
        for id in [&queued["messageId"], &direct["messageId"]] {
            let work = query(
                &sdk,
                "agent",
                "work",
                json!({"sessionId":session,"target":{"kind":"message","messageId":id}}),
            )
            .await?;
            assert_eq!(work["kind"], "delivered", "{work}");
        }
        rig.controller.send(
            second["pid"].as_u64().unwrap(),
            json!({"action":"complete","promptId":second["promptId"]}),
        )?;
        let wake = rig.controller.event("ACP-wake", "ready").await?;
        let delivered = query(
            &sdk,
            "agent",
            "work",
            json!({
                "sessionId":session,"target":{"kind":"message","messageId":backlog["messageId"]}
            }),
        )
        .await?;
        let run = &delivered["execution"]["runId"];
        terminal_state(&sdk, &session, run, "completed").await?;
        rig.transcript(wake["pid"].as_u64().unwrap()).await?;
        let jobs: Vec<_> = rig
            .controller
            .events()
            .into_iter()
            .filter(|event| event["kind"] == "ready")
            .map(|event| event["job"].clone())
            .collect();
        assert_eq!(
            jobs,
            ["ACP-original", "ACP-promoted", "ACP-peer", "ACP-wake"]
        );
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].quit(&mut anchor).await?;
        Ok::<_, String>(())
    };
    let outcome = AssertUnwindSafe(phase("AGY steering order", work))
        .catch_unwind()
        .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_accepts_steers_through_cancel_and_resume() {
    configured_case("antigravity", "ACP steering handoff", async |rig, anchor, sdk, _| {
        let (session, parent) = launch(
            &sdk,
            &rig.sandbox.workspace,
            "ACP-parent",
            "Handoff",
            true,
            "antigravity",
        )
        .await?;
        let child = rig.controller.event("ACP-child", "ready").await?;
        terminal_state(&sdk, &session, &parent, "completed").await?;
        let original = send_native(&sdk, &session, "ACP-handoff", "Handoff", true).await?;
        let original_prompt = rig.controller.event("ACP-handoff", "ready").await?;
        rig.controller.send(
            child["pid"].as_u64().unwrap(),
            json!({"action":"complete","promptId":child["promptId"]}),
        )?;
        let receipt = loop {
            let queue = query(&sdk, "agent", "queue", json!({"sessionId":session})).await?;
            if let Some(item) = queue["entries"]
                .as_array()
                .and_then(|entries| entries.first())
            {
                assert_eq!(item["origin"]["kind"], "session_completion", "{item}");
                break item["messageId"].clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        let steer = |label: &str, expected: Option<&Value>| {
            let mut input = json!({"sessionId":session, "message":format!("MAKA_EXTERNAL_CASE {}", json!({"label":label}))});
            if let Some(run) = expected {
                input["expectedRunId"] = run.clone();
            }
            mutate(&sdk, "agent", "send", input)
        };
        let enqueue = |label: &str| {
            mutate(
                &sdk,
                "agent",
                "send",
                json!({
                    "sessionId":session, "delivery":"queue",
                    "message":format!("MAKA_EXTERNAL_CASE {}", json!({"label":label}))
                }),
            )
        };
        let during_cancel = enqueue("ACP-steer-promote-cancel").await?;
        let during_resume = enqueue("ACP-steer-promote-resume").await?;
        let snapshot = || query(&sdk, "agent", "queue", json!({"sessionId":session}));
        let promote = |message: &Value, snapshot: &Value| {
            mutate(
                &sdk,
                "agent",
                "editQueue",
                json!({
                    "sessionId":session, "expectedRevision":snapshot["revision"],
                    "edit":{"kind":"promote", "messageId":message["messageId"]}
                }),
            )
        };
        let gate = rig.sandbox.workspace.join("hold-acp-resume");
        std::fs::write(&gate, []).map_err(|e| e.to_string())?;
        let first = steer("ACP-peer", Some(&original)).await?;
        assert_eq!(first["kind"], "queued", "{first}");
        let cancel = rig
            .controller
            .event("ACP-handoff", "cancel_pending")
            .await?;
        let initial = snapshot().await?;
        let (one, two) = tokio::try_join!(
            promote(&during_cancel, &initial),
            promote(&during_cancel, &initial),
        )?;
        let mut outcomes = [one["kind"].as_str(), two["kind"].as_str()];
        outcomes.sort();
        assert_eq!(outcomes, [Some("committed"), Some("revision_conflict")]);
        for (label, expected) in [("ACP-steer-2", Some(&original)), ("ACP-steer-3", None)] {
            let sent = steer(label, expected).await?;
            assert_eq!(sent["kind"], "queued", "{sent}");
        }
        let queue = snapshot().await?;
        assert_eq!(
            promote(&during_cancel, &queue).await?,
            json!({"kind":"committed","revision":queue["revision"]})
        );
        rig.controller.send(
            cancel["pid"].as_u64().unwrap(),
            json!({"action":"release_cancel"}),
        )?;
        let resume = rig
            .controller
            .event("ACP-handoff", "resume_pending")
            .await?;
        assert_eq!(original_prompt["thread"], resume["thread"]);
        let promoted = promote(&during_resume, &snapshot().await?).await?;
        assert_eq!(promoted["kind"], "committed", "{promoted}");
        for (label, expected) in [("ACP-steer-4", None), ("ACP-steer-5", Some(&original))] {
            let sent = steer(label, expected).await?;
            assert_eq!(sent["kind"], "queued", "{sent}");
        }
        let queue = snapshot().await?;
        let (repeat, concurrent) = tokio::try_join!(
            promote(&during_resume, &queue),
            promote(&during_resume, &queue),
        )?;
        assert_eq!(
            repeat,
            json!({"kind":"committed","revision":queue["revision"]})
        );
        assert_eq!(concurrent, repeat);
        let stale = steer("unexpected", Some(&parent)).await?;
        assert_eq!(stale["reason"], "turn_stopped", "{stale}");
        std::fs::remove_file(gate).map_err(|e| e.to_string())?;
        rig.controller.send(
            resume["pid"].as_u64().unwrap(),
            json!({"action":"release_resume"}),
        )?;
        let peer = rig.controller.event("ACP-peer", "ready").await?;
        let queue = snapshot().await?;
        assert_eq!(
            promote(&during_cancel, &queue).await?,
            json!({"kind":"committed","revision":queue["revision"]})
        );
        assert_eq!(promote(&first, &queue).await?["reason"], "missing");
        rig.controller.send(
            peer["pid"].as_u64().unwrap(),
            json!({"action":"complete","promptId":peer["promptId"]}),
        )?;
        let receipt_run = loop {
            let work = query(
                &sdk,
                "agent",
                "work",
                json!({"sessionId":session,"target":{"kind":"message","messageId":receipt}}),
            )
            .await?;
            if work["kind"] == "delivered" {
                break work["execution"]["runId"].clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        terminal_state(&sdk, &session, &receipt_run, "completed").await?;
        let events = rig.controller.events();
        let jobs: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "ready" && e["thread"] == resume["thread"])
            .map(|e| e["job"].as_str().unwrap())
            .collect();
        assert_eq!(
            jobs,
            [
                "ACP-parent",
                "ACP-handoff",
                "ACP-peer",
                "ACP-steer-promote-cancel",
                "ACP-steer-2",
                "ACP-steer-3",
                "ACP-steer-promote-resume",
                "ACP-steer-4",
                "ACP-steer-5",
                "ACP-receipt"
            ]
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| e["method"] == "session/cancel")
                .count(),
            1
        );
        let manual = send_native(&sdk, &session, "ACP-manual", "Manual stop", true).await?;
        rig.controller.event("ACP-manual", "ready").await?;
        let stopped = mutate(
            &sdk,
            "agent",
            "stop",
            json!({"sessionId":session, "runId":manual}),
        )
        .await?;
        assert_eq!(stopped["requested"], true);
        let cancel = rig.controller.event("ACP-manual", "cancel_pending").await?;
        let rejected = steer("unexpected", Some(&manual)).await?;
        assert_eq!(rejected["reason"], "turn_stopped", "{rejected}");
        let after_manual = steer("ACP-steer-after-manual-stop", None).await?;
        let after_manual_msg = after_manual["messageId"]
            .as_str()
            .ok_or_else(|| format!("queued messageId missing: {after_manual}"))?
            .to_owned();
        let pending_work = query(
            &sdk,
            "agent",
            "work",
            json!({"sessionId":session,"target":{"kind":"message","messageId":after_manual_msg}}),
        )
        .await?;
        assert_eq!(
            pending_work["kind"], "pending",
            "follow-up must stay pending while manual stop still owns the session: {pending_work}"
        );
        rig.controller.send(
            cancel["pid"].as_u64().unwrap(),
            json!({"action":"release_cancel"}),
        )?;
        terminal_state(&sdk, &session, &manual, "cancelled").await?;
        rig.controller
            .event("ACP-steer-after-manual-stop", "ready")
            .await?;
        let after_manual_run = loop {
            let work = query(
                &sdk,
                "agent",
                "work",
                json!({"sessionId":session,"target":{"kind":"message","messageId":after_manual_msg}}),
            )
            .await?;
            if work["kind"] == "delivered" {
                break work["execution"]["runId"].clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        terminal_state(&sdk, &session, &after_manual_run, "completed").await?;
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].quit(anchor).await?;
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_executor_change_releases_only_undelivered_steering() {
    check_interrupted_antigravity_steering(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enabling_codex_keeps_the_antigravity_thread_for_undelivered_steering() {
    check_interrupted_antigravity_steering(false).await;
}

async fn check_interrupted_antigravity_steering(replace_command: bool) {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let work = async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        let deployment = phase(
            "enable Antigravity",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let settings = query(&sdk, "agent", "externalAgents", json!({"inspect":true})).await?;
        let target = &settings["target"];
        let (session, run) = phase(
            "start the original prompt",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-original",
                "Executor change",
                true,
                "antigravity",
            ),
        )
        .await?;
        let original = phase(
            "original prompt delivered",
            rig.controller.event("ACP-original", "ready"),
        )
        .await?;
        let before = phase(
            "original output saved",
            checkpoint(&sdk, &session, &run, &original["checkpoint"]),
        )
        .await?;
        let message = format!(
            "MAKA_EXTERNAL_CASE {}",
            json!({"label":"ACP-wake","session":session})
        );
        let sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({"sessionId":session,"message":message,"delivery":"queue"}),
        )
        .await?;
        assert_eq!(sent["kind"], "queued", "{sent}");
        sdk.close().await?;
        rig.clients.pop();
        phase("kill original Host", rig.hosts[0].sigkill()).await?;

        let directory = rig.sandbox.directory.path();
        let owner = RootOwner::open(
            &rig.sandbox.root,
            &RootNamespaces {
                ownership: directory.join("upgrade-owners"),
                control: directory.join("upgrade-control"),
            },
        )
        .map_err(|e| e.to_string())?;
        let store =
            maka_transport::open_store(Arc::new(owner), &maka_product_native::root_migrations())
                .await
                .map_err(|e| e.to_string())?;
        let data = store.data_writer().map_err(|e| e.to_string())?;
        let domain = DriverDomain::new(data.clone()).map_err(|e| e.to_string())?;
        let state = Store::new(data, domain).map_err(|e| e.to_string())?;
        let queue = state
            .queue()
            .read(session.clone())
            .await
            .map_err(|e| e.to_string())?;
        let [pending] = queue.entries.as_slice() else {
            return Err("expected one pending message".into());
        };
        assert_eq!(pending.request.message_id, sent["messageId"]);
        let run_id: RunId = serde_json::from_value(run.clone()).map_err(|e| e.to_string())?;
        let original_view = state.frontier(run_id).await.map_err(|e| e.to_string())?;
        let Trigger::Message {
            message_id: original_message,
        } = &original_view.spec.trigger
        else {
            return Err("expected an interactive Run".into());
        };
        let at = UnixMillis(jiff::Timestamp::now().as_millisecond());
        state
            .queue()
            .execute(
                session.clone(),
                QueueCommand {
                    id: FactId::new(),
                    at,
                    expected_revision: queue.revision,
                    edit: QueueEdit::Promote {
                        request: pending.request.id.clone(),
                        target: SteeringTarget {
                            run: run_id,
                            expected_head: (&original_view).into(),
                        },
                    },
                },
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?;
        let claim = state.claim(run_id).await.map_err(|e| e.to_string())?;
        state
            .append(
                &claim,
                (&original_view).into(),
                vec![Change::new(
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::CurrentAuthorityUnavailable {
                            stage: AuthorityStage::BackendScope,
                            diagnostic: "invalid execution input: agent_executor_changed".into(),
                        },
                    },
                    at,
                )],
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?;
        drop(claim);
        let loaded = store
            .load_application_at(&deployment)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("deployment missing")?;
        let (mut source, packages, plan, _) = loaded.into_parts();
        let namespace = serde_json::from_value(target["source"]["namespace"].clone())
            .map_err(|e| e.to_string())?;
        let instance = plan
            .instances()
            .get(&namespace)
            .ok_or("agent instance missing")?;
        let mut path: Vec<String> =
            serde_json::from_value(target["path"].clone()).map_err(|e| e.to_string())?;
        let value = if replace_command {
            path.extend(["commands", "antigravity", "env", "FAKE_GENERATION"].map(str::to_owned));
            json!("2")
        } else {
            path.extend(["runtimes", "codex"].map(str::to_owned));
            json!(true)
        };
        source
            .input
            .configure(
                &instance.path,
                vec![ConfigurationField {
                    path,
                    value: Some(value),
                }],
            )
            .map_err(|e| e.to_string())?;
        store
            .commit_application(
                deployment.deployment,
                deployment.revision,
                source.input,
                source.remote_exports,
                packages,
            )
            .await
            .map_err(|e| e.to_string())?;
        drop(state);
        store.shutdown().await.map_err(|e| e.to_string())?;
        drop(store);

        let (mut reopened, recovery) = phase("start upgraded Host", rig.start()).await?;
        let pid = original["pid"].as_u64().unwrap();
        let transcript = phase("old ACP process exited", rig.transcript(pid)).await?;
        assert!(
            !transcript
                .output
                .iter()
                .any(|row| row["id"] == transcript.task_prompt()["id"]
                    && row.get("method").is_none())
        );
        phase(
            "retire old execution",
            terminal_state(&recovery, &session, &run, "cancelled"),
        )
        .await?;
        let resumed = phase(
            "undelivered steering reaches Antigravity",
            rig.controller.event("ACP-wake", "ready"),
        )
        .await?;
        if replace_command {
            assert_ne!(resumed["thread"], original["thread"]);
        } else {
            assert_eq!(resumed["thread"], original["thread"]);
        }
        let delivery = query(
            &recovery,
            "agent",
            "work",
            json!({
                "sessionId":session,"target":{"kind":"message","messageId":sent["messageId"]},
            }),
        )
        .await?;
        assert_eq!(delivery["kind"], "delivered", "{delivery}");
        let next = &delivery["execution"]["runId"];
        assert_ne!(*next, run);
        phase(
            "follow-up completes",
            terminal_state(&recovery, &session, next, "completed"),
        )
        .await?;
        let after = checkpoint(&recovery, &session, &run, &original["checkpoint"]).await?;
        assert_eq!(after["prefix"], before["prefix"]);
        let original_delivery = query(
            &recovery,
            "agent",
            "work",
            json!({
                "sessionId":session,"target":{"kind":"message","messageId":original_message},
            }),
        )
        .await?;
        assert_eq!(
            original_delivery["kind"], "delivered",
            "{original_delivery}"
        );
        assert_eq!(original_delivery["execution"]["runId"], run);
        let resumed_transcript = phase(
            "seal resumed ACP process",
            rig.transcript(resumed["pid"].as_u64().unwrap()),
        )
        .await?;
        let blocks = resumed_transcript.task_prompt()["params"]["prompt"]
            .as_array()
            .unwrap();
        let task = blocks.last().unwrap()["text"].as_str().unwrap();
        let current = if replace_command {
            let (history, current) = task
                .split_once("\n\n--- Current user message ---\n")
                .expect("new Antigravity thread receives prior context");
            assert!(history.contains("ACP-original"), "{history}");
            current
        } else {
            task
        };
        assert_eq!(current, message);
        phase(
            "follow-up settles before Host quit",
            readiness(&recovery, &session, next),
        )
        .await?;
        let events = rig.controller.events();
        assert_eq!(
            events.iter().filter(|e| e["kind"] == "hello").count(),
            2,
            "{events:?}"
        );
        assert!(events.iter().all(|e| e["kind"] != "failure"), "{events:?}");
        recovery.close().await?;
        rig.clients.pop();
        phase("quit upgraded Host", rig.hosts[1].quit(&mut reopened)).await?;
        let facts = phase("inspect original run", rig.inspect(&session, &run)).await?;
        assert_eq!(
            facts
                .iter()
                .any(|fact| fact["diagnostic"] == maka_agent_state::queue::EXECUTOR_REPLACED),
            replace_command,
            "{facts:?}"
        );
        Ok::<_, String>(())
    };
    let outcome = AssertUnwindSafe(work).catch_unwind().await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_resumes_from_a_room_mention_and_replies_in_the_room() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome =
        AssertUnwindSafe(async {
            let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
            phase(
                "enable Antigravity",
                rig.configure(&mut anchor, &bootstrap, "antigravity"),
            )
            .await?;
            bootstrap.close().await?;
            rig.clients.pop();
            let sdk = connect_sdk(&mut rig, &anchor).await?;
            let (session, run) = phase(
                "open an ACP conversation",
                launch(
                    &sdk,
                    &rig.sandbox.workspace,
                    "ACP-wake",
                    "Room reviewer",
                    true,
                    "antigravity",
                ),
            )
            .await?;
            phase(
                "finish the initial turn",
                terminal_state(&sdk, &session, &run, "completed"),
            )
            .await?;
            let original = phase(
                "find the original ACP thread",
                rig.controller.event("ACP-wake", "ready"),
            )
            .await?;
            let room = mutate(&sdk, "agent", "create", json!({
            "kind":"room", "title":"Release discussion", "automaticTitle":false, "labels":[],
            "workspace":{"kind":"directory","path":rig.sandbox.workspace}
        })).await?;
            assert_eq!(room["kind"], "created", "{room}");
            let room = &room["session"]["id"];
            let post = format!("{}The patch is ready.", "details ".repeat(1200));
            let first = mutate(
                &sdk,
                "agent",
                "send",
                json!({
                    "sessionId":room,"message":post
                }),
            )
            .await?;
            assert_eq!(first["kind"], "posted", "{first}");
            let message = format!("MAKA_EXTERNAL_CASE {}", json!({"label":"ACP-room"}));
            let mention = mutate(&sdk, "agent", "send", json!({
            "sessionId":room, "message":message, "mentions":[session], "replyTo":first["messageId"]
        })).await?;
            assert_eq!(mention["deliveries"][0]["kind"], "accepted", "{mention}");
            phase(
                "ACP reads the earlier Room post and replies",
                rig.controller.event("ACP-room", "room_replied"),
            )
            .await?;
            let resumed = phase(
                "find the resumed ACP prompt",
                rig.controller.event("ACP-room", "ready"),
            )
            .await?;
            assert_eq!(resumed["thread"], original["thread"]);
            let transcript = phase(
                "read the sealed ACP request",
                rig.transcript(resumed["pid"].as_u64().unwrap()),
            )
            .await?;
            let prompt = transcript.task_prompt()["params"]["prompt"]
                .as_array()
                .unwrap()
                .last()
                .and_then(|block| block["text"].as_str())
                .ok_or("ACP mention prompt missing")?;
            let read = json!({"sessionId":room,"messageId":mention["messageId"],"anchor":"before"});
            let reply = json!({"sessionId":room,"replyTo":mention["messageId"]});
            assert!(prompt.contains(&format!("SessionRead({read})")), "{prompt}");
            assert!(prompt.contains(&reply.to_string()), "{prompt}");
            assert!(prompt.contains(&message), "{prompt}");
            let history = query(
                &sdk,
                "agent",
                "history",
                json!({
                    "sessionId":room,"position":{"kind":"tail"}
                }),
            )
            .await?;
            let posts = history["page"]["items"]
                .as_array()
                .ok_or("missing Room history")?;
            let posted = posts
                .iter()
                .find(|post| post["content"]["text"] == "ACP reply in the Room")
                .ok_or("ACP reply was not posted in the Room")?;
            assert_eq!(posted["replyTo"], mention["messageId"]);
            assert_eq!(posted["author"]["execution"]["sessionId"], session);
            sdk.close().await?;
            rig.clients.pop();
            phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
            Ok::<_, String>(())
        })
        .catch_unwind()
        .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_goal_resumes_after_stop_with_ui_approval() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
        phase(
            "enable Antigravity",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let (session, run) = phase(
            "start a prompt that creates a Goal",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-goal",
                "Create a persistent Goal",
                true,
                "antigravity",
            ),
        )
        .await?;
        let original = phase(
            "AGY creates the Goal through MCP",
            rig.controller.event("ACP-goal", "goal_created"),
        )
        .await?;
        let stopped = mutate(
            &sdk,
            "agent",
            "stop",
            json!({"sessionId":session,"runId":run}),
        )
        .await?;
        assert_eq!(stopped["requested"], true);
        let paused = phase("the stopped Goal becomes resumable", async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                let view = query(&sdk, "agent", "goal", json!({"sessionId":session})).await?;
                let current = &view["current"];
                if current["status"] == "paused" && current["pending"] == false {
                    return Ok(current.clone());
                }
            }
        })
        .await?;
        assert_eq!(paused["id"], original["goalId"]);

        let observed = query(&sdk, "agent", "observe", json!({"sessionId":session})).await?;
        let current = &observed["session"];
        let approval = json!({
            "target": {
                "sessionId":current["id"],
                "workspace":current["workspace"],
                "permissions":current["permissions"],
                "boundaryRevision":current["boundaryRevision"],
                "binding":current["binding"],
            },
            "backend": {
                "kind":"executor",
                "selection":{
                    "executor":"external",
                    "settings":{"runtime":"antigravity","model":"default"},
                },
            },
        });
        let resumed = mutate(
            &sdk,
            "agent",
            "changeGoal",
            json!({
                "kind":"control",
                "sessionId":session,
                "goalId":paused["id"],
                "revision":paused["revision"],
                "action":"resume",
                "approval":approval,
            }),
        )
        .await?;
        assert_eq!(resumed["kind"], "committed", "{resumed}");

        let continued = phase(
            "the resumed Goal submits another ACP turn",
            rig.controller.event("ACP-goal-resumed", "ready"),
        )
        .await?;
        assert_eq!(continued["thread"], original["thread"]);
        let achieved = phase("AGY reports Goal achievement and finishes", async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                let view = query(&sdk, "agent", "goal", json!({"sessionId":session})).await?;
                let current = &view["current"];
                if current["status"] == "achieved" && current["pending"] == false {
                    return Ok(current.clone());
                }
            }
        })
        .await?;
        assert_eq!(achieved["iterations"], 2);
        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

struct DecisionsFixtureKey;
impl maka_capabilities::call::ReadResource for DecisionsFixtureKey {
    fn encoding(&self) -> maka_capabilities::call::ResourceEncoding {
        maka_capabilities::call::ResourceEncoding::Utf8
    }
    fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
        maka_plugin_core::contract::ResourceType {
            name: "maka.text.utf8".into(),
            version: 1,
        }
    }
    fn bytes(&self) -> usize {
        b"test-decisions-key".len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: std::ops::Range<usize>) -> Result<Vec<u8>> {
        b"test-decisions-key"
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid decisions fixture key range".into())
    }
}

async fn mutate_with_resources(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    resources: Attachments,
) -> Result<Value> {
    let mutation = client
        .mutation(
            Uuid::new_v4(),
            endpoint,
            method,
            input,
            resources,
            None,
            json!({"kind":"external-jobs"}),
        )
        .await?;
    mutation.prepare().await?;
    let reply = mutation.confirm().await?;
    receipt_value(&reply)
}

async fn spawn_decisions_service() -> Result<(String, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| error.to_string())?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let url = format!("http://{address}/v1/decisions");
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let header_end = loop {
                    let Ok(read) = stream.read(&mut buffer).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n")
                    {
                        break index + 4;
                    }
                    if request.len() > 1024 * 1024 {
                        return;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while request.len() < header_end + content_length {
                    let Ok(read) = stream.read(&mut buffer).await else {
                        return;
                    };
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let body = json!({
                    "model": "test-risk",
                    "answers": [{"type": "predicate", "name": "yes", "probability": 0.99}],
                    "usage": {"input_tokens": 10, "output_tokens": 1}
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((url, server))
}

async fn configure_decisions_service(sdk: &Client, url: &str) -> Result<()> {
    let snapshot = query(sdk, "decisions_api", "snapshot", json!({})).await?;
    let saved = mutate(
        sdk,
        "decisions_api",
        "save",
        json!({
            "revision": snapshot["revision"],
            "settings": {
                "protocol": "openai_decisions",
                "enabled": true,
                "url": url,
                "model": "test-risk",
                "timeoutMs": 2000
            }
        }),
    )
    .await?;
    assert_eq!(saved["kind"], "updated", "{saved}");
    let credential = mutate_with_resources(
        sdk,
        "decisions_api",
        "credential",
        json!({
            "url": url,
            "revision": saved["snapshot"]["credentialRevision"],
            "target": {"kind": "api_key"},
            "change": "replace"
        }),
        Attachments::from([(
            "secret".into(),
            Arc::new(DecisionsFixtureKey) as Arc<dyn maka_capabilities::call::ReadResource>,
        )]),
    )
    .await?;
    assert_eq!(credential["kind"], "updated", "{credential}");
    Ok(())
}

async fn launch_baka(rig: &Rig, sdk: &Client, label: &str) -> Result<(String, Value)> {
    launch_baka_with_text(rig, sdk, label, "").await
}

async fn launch_baka_with_text(
    rig: &Rig,
    sdk: &Client,
    label: &str,
    user_text: &str,
) -> Result<(String, Value)> {
    launch_baka_runtime(rig, sdk, "antigravity", "default", label, user_text).await
}

async fn launch_baka_runtime(
    rig: &Rig,
    sdk: &Client,
    runtime: &str,
    model: &str,
    label: &str,
    user_text: &str,
) -> Result<(String, Value)> {
    tokio::fs::write(rig.sandbox.home.join("expect-baka-tools"), b"")
        .await
        .map_err(|e| e.to_string())?;
    let opened = mutate(sdk, "agent", "openBaka", json!({})).await?;
    let session = opened["sessionId"].as_str().ok_or("missing Baka")?;
    let pin = mutate(
        sdk,
        "agent",
        "changeMemory",
        json!({
            "kind":"create","content":"Baka private marker","pinned":true
        }),
    )
    .await?;
    assert_eq!(pin["kind"], "saved", "{pin}");
    let marker = format!(
        "MAKA_EXTERNAL_CASE {}",
        json!({
            "label":label,"session":session,"workspace":rig.sandbox.workspace
        })
    );
    let message = if user_text.is_empty() {
        marker
    } else {
        format!("{marker}\n{user_text}")
    };
    let sent = mutate(
        sdk,
        "agent",
        "send",
        json!({
            "sessionId":session,"message":message,"delivery":"queue",
            "backend":{"kind":"executor","selection":{"executor":"external",
                "settings":{"runtime":runtime,"model":model}}}
        }),
    )
    .await?;
    assert_eq!(sent["kind"], "queued", "{sent}");
    let run = delivered_run(sdk, session, &sent["messageId"]).await?;
    Ok((session.to_owned(), run))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_recovers_work_facts_and_only_delivers_changed_choices() {
    configured_case("antigravity", "Baka work facts", async |rig, anchor, sdk, _| {
        let (session, seed) = launch_baka(rig, &sdk, "ACP-baka-choice").await?;
        terminal_state(&sdk, &session, &seed, "completed").await?;
        let slept = rig.controller.event("ACP-baka-choice", "slept").await?;
        let (_, receipt) = slept["text"].as_str().and_then(|text| text.split_once("\nchoices="))
            .ok_or("missing choice receipt")?;
        let receipt: Value = serde_json::from_str(receipt).map_err(|e| e.to_string())?;
        assert_eq!(receipt, json!([{"choiceId":"release","sequence":1}]));
        let created = mutate(
            &sdk,
            "agent",
            "create",
            json!({
                "title":"Release review","automaticTitle":false,"labels":[],
                "workspace":{"kind":"directory","path":rig.sandbox.workspace},
                "backend":{"kind":"executor","selection":{"executor":"external",
                    "settings":{"runtime":"antigravity","model":"default"}}}
            }),
        )
        .await?;
        let worker = created["session"]["id"].as_str().ok_or("missing worker")?;
        mutate(
            &sdk,
            "agent",
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":worker,"mode":"direct"}),
        )
        .await?;

        let label = "ACP-baka-work";
        let run = send_native(&sdk, &session, label, "Review", false).await?;
        let ready = rig.controller.event(label, "ready").await?;
        let text = ready["text"].as_str().ok_or("missing ACP prompt")?;
        let (input, facts) = text.split_once("<work_facts_delta>\n").ok_or("missing work facts")?;
        assert!(input.contains(label), "{text}");
        let (work, cards) = facts.split_once("<open_choices>\n").ok_or("missing choices")?;
        assert!(work.contains(worker) && work.trim_end().ends_with("</work_facts_delta>"), "{text}");
        let (cards, _) = cards.split_once("\n</open_choices>").ok_or("incomplete choices")?;
        let cards: Vec<Value> = serde_json::from_str(cards).map_err(|e| e.to_string())?;
        let [card] = cards.as_slice() else {
            return Err(format!("expected one open choice in {text}"));
        };
        assert_eq!(card["sequence"], 1);
        assert_eq!(card["choices"]["id"], "release");
        assert_eq!(card["choices"]["prompt"], "Publish now?");
        assert_eq!(card["choices"]["allowOther"], false);
        assert_eq!(card["choices"]["options"][0]["label"], "Publish");
        let stopped = mutate(
            &sdk,
            "agent",
            "stop",
            json!({"sessionId":session,"runId":run}),
        )
        .await?;
        assert_eq!(stopped["requested"], true, "{stopped}");
        terminal_state(&sdk, &session, &run, "cancelled").await?;

        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].quit(anchor).await?;
        let (_reopened, sdk) = rig.start().await?;
        let followup = "ACP-steer-baka-review";
        let next = send_native(&sdk, &session, followup, "Review again", false).await?;
        let resumed = rig.controller.event(followup, "ready").await?;
        assert_eq!(resumed["thread"], ready["thread"]);
        let current = resumed["text"]
            .as_str()
            .and_then(|text| text.split_once(followup))
            .ok_or("missing followup prompt")?
            .1;
        assert!(!current.contains("<work_facts_delta>"), "{current}");
        assert!(!current.contains("<open_choices>"), "{current}");
        assert!(!current.contains("Publish now?"), "{current}");
        terminal_state(&sdk, &session, &next, "completed").await?;

        let history_tail = || query(
            &sdk,
            "agent",
            "history",
            json!({"sessionId":session,"position":{"kind":"tail"},"includeThinking":false}),
        );
        let history = history_tail().await?;
        let chunks = history["chunks"].as_array().ok_or("missing history")?;
        let inputs: Vec<_> = chunks
            .iter()
            .filter(|chunk| {
                chunk["role"] == "user" && (chunk["runId"] == run || chunk["runId"] == next)
            })
            .collect();
        let [user, facts, resumed_user] = inputs.as_slice() else {
            return Err(format!("unexpected Baka inputs: {history}"));
        };
        let id = user["messageId"].as_str().ok_or("missing user id")?;
        let body = user["text"].as_str().ok_or("missing user text")?;
        assert!(
            input.contains(&format!("[userMessageId: {id}]\n{body}")),
            "{text}"
        );
        assert_eq!(facts["origin"]["kind"], "work_facts_delta", "{history}");
        assert_eq!(facts["runId"], run, "{history}");
        assert_ne!(facts["messageId"], id, "{history}");
        let delta = facts["text"].as_str().ok_or("missing work facts")?;
        assert!(delta.contains(worker) && delta.contains("<open_choices>"), "{history}");
        assert_eq!(text.matches(delta).count(), 1, "{text}");
        assert_eq!(resumed_user["runId"], next, "{history}");

        let dismissed = mutate(
            &sdk, "agent", "dismissBakaChoice",
            json!({"sessionId":session,"sequence":card["sequence"],"choiceId":card["choices"]["id"]}),
        ).await?;
        assert_eq!(dismissed["kind"], "dismissed", "{dismissed}");
        let observed = query(&sdk, "agent", "observe", json!({"sessionId":session})).await?;
        assert_eq!(observed["latestRunId"], next, "{observed}");

        let label = "ACP-steer-baka-cleared";
        let cleared = send_native(&sdk, &session, label, "Check release", false).await?;
        let prompt = rig.controller.event(label, "ready").await?;
        let current = prompt["text"].as_str().and_then(|text| text.split_once(label))
            .ok_or("missing prompt after dismissal")?.1;
        let empty = "<open_choices>\n[]\n</open_choices>";
        assert_eq!(current.matches(empty).count(), 1, "{current}");
        assert!(!current.contains("<work_facts_delta>"), "{current}");
        terminal_state(&sdk, &session, &cleared, "completed").await?;
        let history = history_tail().await?;
        let cleared_facts: Vec<_> = history["chunks"].as_array().ok_or("missing history")?
            .iter()
            .filter(|chunk| chunk["runId"] == cleared && chunk["origin"]["kind"] == "work_facts_delta")
            .map(|chunk| chunk["text"].as_str())
            .collect();
        assert_eq!(cleared_facts, [Some(empty)], "{history}");
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_concurrent_sleep_sends_only_one_reply() {
    configured_case("antigravity", "concurrent sleep", async |rig, _, sdk, _| {
        let (session, run) = launch_baka(rig, &sdk, "ACP-racing-sleep").await?;
        let race = rig.controller.event("ACP-racing-sleep", "race").await?;
        let results = race["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        let winner = results
            .iter()
            .position(|r| r["isError"] != true)
            .expect("one successful sleep");
        assert!(
            results[winner]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("Sent 1 message(s) to the user. Turn ended.")
        );
        let loser = &results[1 - winner];
        assert_eq!(loser["isError"], true, "{race}");
        assert!(
            loser["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Turn ended. No further tools can be called."),
            "{race}"
        );
        terminal_state(&sdk, &session, &run, "completed").await?;
        let wire = rig.transcript(race["pid"].as_u64().unwrap()).await?;
        assert!(
            !wire
                .input
                .iter()
                .any(|row| row["method"] == "session/cancel")
        );
        let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
        assert_eq!(outbox["through"], 1, "{outbox}");
        assert_eq!(outbox["messages"][0]["text"], ["first", "second"][winner]);
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_stopped_caller_keeps_private_receipt_held_until_user_resumes() {
    configured_case("antigravity", "held completion", async |rig, _, sdk, _| {
        let (session, run) = launch_baka(rig, &sdk, "ACP-stop-parent").await?;
        let original = rig
            .controller
            .event("ACP-stop-parent", "registered")
            .await?;
        let child = rig.controller.event("ACP-child", "ready").await?;
        let stopped = mutate(
            &sdk,
            "agent",
            "stop",
            json!({"sessionId":session,"runId":run}),
        )
        .await?;
        assert_eq!(stopped["requested"], true);
        terminal_state(&sdk, &session, &run, "cancelled").await?;
        rig.controller.send(
            child["pid"].as_u64().unwrap(),
            json!({"action":"complete","promptId":child["promptId"]}),
        )?;
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        let message = loop {
            tick.tick().await;
            let queue = query(&sdk, "agent", "queue", json!({"sessionId":session})).await?;
            if let Some(entry) = queue["entries"].as_array().unwrap().first() {
                assert_eq!(entry["kind"], "held", "{entry}");
                assert_eq!(entry["origin"]["kind"], "session_completion", "{entry}");
                break entry["messageId"].clone();
            }
        };
        let resume = send_native(&sdk, &session, "ACP-steer-resume", "Resume", false).await?;
        terminal_state(&sdk, &session, &resume, "completed").await?;
        let receipt = rig.controller.event("ACP-receipt", "ready").await?;
        assert_eq!(receipt["thread"], original["thread"]);
        let delivered = delivered_run(&sdk, &session, &message).await?;
        terminal_state(&sdk, &session, &delivered, "completed").await?;
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_legacy_schedule_resumes_single_thread() {
    configured_case(
        "antigravity",
        "legacy schedule",
        async |rig, anchor, sdk, _| {
            let (session, run) = launch_baka(rig, &sdk, "ACP-steer-seed").await?;
            terminal_state(&sdk, &session, &run, "completed").await?;
            let private = rig.controller.event("ACP-steer-seed", "ready").await?;
            let observed = query(&sdk, "agent", "observe", json!({"sessionId":session})).await?;
            let current = &observed["session"];
            let run_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() + 3_600_000;
            let wake = json!({"label":"ACP-wake", "session":session});
            let mut input = json!({
                "timezone":"UTC", "misfire":"skip",
                "task":{
                    "title":"Existing plan",
                    "intentBody":format!("MAKA_EXTERNAL_CASE {wake}"),
                    "schedule":{"kind":"once", "runAt":run_at},
                    "effect":{"kind":"executor_session", "target":{
                        "sessionId":session, "workspace":current["workspace"],
                        "permissions":current["permissions"], "binding":current["binding"],
                        "boundaryRevision":current["boundaryRevision"]
                    }, "selection":{
                        "executor":"external",
                        "settings":{"runtime":"antigravity", "model":"default"}
                    }}
                }
            });
            let created = mutate(
                &sdk, "agent", "schedule", json!({"kind":"create", "input":input}),
            ).await?;
            assert_eq!(created["kind"], "committed", "{created}");
            let id = &created["taskId"];
            sdk.close().await?;
            rig.clients.pop();
            rig.hosts[0].quit(anchor).await?;
            // Inject a legacy allowBakaMemory field in SQLite to verify persisted plans deserialize cleanly.
            let path = rig.sandbox.root.join("runtime-rust.sqlite");
            let task_id = id.as_str().unwrap().to_owned();
            tokio::task::spawn_blocking(move || {
                let db = rusqlite::Connection::open(path).unwrap();
                let changed = db.execute(
                    "UPDATE plugin_data
                     SET value_json=json_set(value_json,'$.authorization.approval.allowBakaMemory',json('true'))
                     WHERE package_id='maka.agent.scheduler'
                       AND json_extract(value_json,'$.task.id')=?1",
                    [task_id],
                ).unwrap();
                assert_eq!(changed, 1);
            })
            .await
            .unwrap();
            let (_anchor, sdk) = rig.start().await?;
            let detail = query(&sdk, "agent", "schedules", json!({"kind":"get", "taskId":id})).await?;
            input["task"]["title"] = json!("Renamed plan");
            let saved = mutate(
                &sdk, "agent", "schedule",
                json!({"kind":"update", "taskId":id,
                    "revision":detail["detail"]["revision"], "input":input}),
            ).await?;
            assert_eq!(saved["kind"], "committed", "{saved}");
            let fire = mutate(
                &sdk, "agent", "schedule",
                json!({"kind":"trigger_now", "taskId":id, "revision":saved["revision"]}),
            ).await?;
            assert_eq!(fire["kind"], "committed", "{fire}");
            let wake = rig.controller.event("ACP-wake", "ready").await?;
            assert_eq!(wake["thread"], private["thread"]);
            let observed = query(&sdk, "agent", "observe", json!({"sessionId": session})).await?;
            let wake_run = observed["latestRunId"].clone();
            assert_ne!(wake_run, run);
            terminal_state(&sdk, &session, &wake_run, "completed").await?;
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_sleep_returns_before_prompt_end_and_fences_late_tools() {
    configured_case("antigravity", "Baka sleep", async |rig, _, sdk, _| {
        let (session, run) = launch_baka(rig, &sdk, "ACP-baka-sleep").await?;
        let slept = rig.controller.event("ACP-baka-sleep", "slept").await?;
        assert!(
            slept["text"]
                .as_str()
                .unwrap()
                .starts_with("Sent 1 message(s) to the user. Turn ended."),
            "{slept}"
        );
        terminal_state(&sdk, &session, &run, "completed").await?;
        let transcript = rig.transcript(slept["pid"].as_u64().unwrap()).await?;
        assert!(
            !transcript
                .input
                .iter()
                .any(|row| row["method"] == "session/cancel")
        );
        assert!(
            transcript
                .output
                .iter()
                .any(|row| row["id"] == transcript.task_prompt()["id"]
                    && row["result"]["stopReason"] == "end_turn")
        );
        let run = send_native(&sdk, &session, "ACP-baka-overrun", "Late call", false).await?;
        let late = rig.controller.event("ACP-baka-overrun", "late").await?;
        assert_eq!(late["result"]["isError"], true, "{late}");
        terminal_state(&sdk, &session, &run, "completed").await?;
        let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
        assert_eq!(outbox["through"], 2, "{outbox}");
        let messages = outbox["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(
            messages
                .iter()
                .all(|message| message["text"] == "All done.")
        );
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_baka_interrupted_empty_message_completes() {
    configured_case(
        "codex",
        "Baka codex sleep interrupted empty message",
        async |rig, _, sdk, _| {
            let label = "Baka-sleep-empty";
            let (session, run) =
                launch_baka_runtime(rig, &sdk, "codex", "gpt-fixture", label, "").await?;
            let slept = rig.controller.event(label, "slept").await?;
            assert!(
                slept["text"].as_str().unwrap().contains("Turn ended"),
                "{slept}"
            );
            rig.controller.event(label, "interrupt").await?;
            terminal_state(&sdk, &session, &run, "completed").await?;
            let transcript = rig.transcript(slept["pid"].as_u64().unwrap()).await?;
            assert!(
                transcript
                    .input
                    .iter()
                    .any(|row| row["method"] == "turn/interrupt"),
                "Baka sleep must interrupt the Codex turn: {:?}",
                transcript.input
            );
            let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
            assert_eq!(outbox["through"], 1, "{outbox}");
            assert_eq!(outbox["messages"][0]["text"], "All done.");
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_baka_disables_codex_builtin_sleep_tool() {
    configured_case("codex", "Baka codex sleep", async |rig, _, sdk, _| {
        let label = "Baka-sleep";
        let (session, run) =
            launch_baka_runtime(rig, &sdk, "codex", "gpt-fixture", label, "").await?;
        let slept = rig.controller.event(label, "slept").await?;
        assert!(
            slept["text"].as_str().unwrap().contains("Turn ended"),
            "{slept}"
        );
        terminal_state(&sdk, &session, &run, "completed").await?;
        let transcript = rig.transcript(slept["pid"].as_u64().unwrap()).await?;
        let start = transcript
            .input
            .iter()
            .find(|row| row["method"] == "thread/start")
            .expect("Baka thread/start request");
        assert_eq!(
            start["params"]["config"]["features"]["sleep_tool"], false,
            "Baka Codex sessions must disable the built-in clock.sleep: {start}"
        );
        let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
        assert_eq!(outbox["through"], 1, "{outbox}");
        assert_eq!(outbox["messages"][0]["text"], "All done.");
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_periodic_sleep_nudge_is_one_shot() {
    configured_case(
        "antigravity",
        "Baka periodic nudge",
        async |rig, _, sdk, _| {
            let (url, server) = spawn_decisions_service().await?;
            configure_decisions_service(&sdk, &url).await?;
            let label = "ACP-baka-nudge";
            let (session, run) =
                launch_baka_with_text(rig, &sdk, label, "帮我每半小时检查下 maka 的代码提交")
                    .await?;
            let first = rig.controller.event(label, "first_sleep").await?;
            let first_result = &first["result"];
            assert_eq!(first_result["isError"], true, "{first}");
            let first_text = first_result["content"]
                .as_array()
                .and_then(|content| content.first())
                .and_then(|part| part["text"].as_str())
                .unwrap_or("");
            assert!(first_text.contains("Commitment check:"), "{first}");
            let second = rig.controller.event(label, "second_sleep").await?;
            assert_ne!(second["result"]["isError"], true, "{second}");
            terminal_state(&sdk, &session, &run, "completed").await?;
            let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
            let messages = outbox["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 1, "{outbox}");
            assert_eq!(messages[0]["text"], "本轮已结束，等待下次定时检查。");
            let schedules = query(
                &sdk,
                "agent",
                "schedules",
                json!({"kind": "list", "sessionId": session}),
            )
            .await?;
            assert_eq!(
                schedules["tasks"].as_array().map(Vec::len),
                Some(0),
                "nudge test must not create a scheduled task: {schedules}"
            );
            server.abort();
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_sleep_cancels_prompt_after_host_tool_ack() {
    configured_case(
        "antigravity",
        "sleep tool ack",
        async |rig, anchor, sdk, _| {
            let label = "ACP-baka-ack-cancel";
            let (session, run) = launch_baka(rig, &sdk, label).await?;
            let slept = rig.controller.event(label, "slept").await?;
            assert!(
                slept["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("Sent 1 message(s) to the user. Turn ended."),
                "{slept}"
            );
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(300),
                    rig.controller.event(label, "cancel"),
                )
                .await
                .is_err(),
                "must not send session/cancel before terminal tool_call_update ACK"
            );
            let acked_at = std::time::Instant::now();
            rig.controller.send(
                slept["pid"].as_u64().unwrap(),
                json!({"action":"ack_sleep"}),
            )?;
            let cancel = tokio::time::timeout(
                Duration::from_secs(5),
                rig.controller.event(label, "cancel"),
            )
            .await
            .expect("expected immediate session/cancel after terminal host tool ACK")?;
            assert!(
                acked_at.elapsed() < Duration::from_secs(5),
                "expected fast cancel after ACK, got {:?}",
                acked_at.elapsed()
            );
            let terminal = terminal_state(&sdk, &session, &run, "completed").await;
            let wire = rig.transcript(cancel["pid"].as_u64().unwrap()).await?;
            assert!(
                wire.input
                    .iter()
                    .any(|row| row["method"] == "session/cancel")
            );
            assert!(
                wire.output
                    .iter()
                    .any(|row| row["id"] == wire.task_prompt()["id"]
                        && row["result"]["stopReason"] == "cancelled")
            );
            let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
            assert_eq!(outbox["through"], 1, "{outbox}");
            assert_eq!(outbox["messages"][0]["text"], "All done.");
            sdk.close().await?;
            rig.clients.pop();
            rig.hosts[0].quit(anchor).await?;
            let facts = rig.inspect(&session, &run).await?;
            let closed = facts
                .iter()
                .find(|f| f["kind"] == "external_task_closed")
                .unwrap();
            terminal.map_err(|error| format!("{error}, closure: {closed}"))?;
            assert_eq!(closed["outcome"], "completed");
            assert_eq!(closed.get("final_message"), Some(&Value::Null));
            let outputs: Vec<_> = facts
                .iter()
                .filter(|f| f["kind"] == "external_task_observed")
                .map(|f| &f["output"])
                .collect();
            assert!(
                !outputs
                    .iter()
                    .any(|o| matches!(o["type"].as_str(), Some("thinking_delta" | "text_delta"))),
                "unexpected post-sleep output: {outputs:?}"
            );
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_sleep_timeout_closes_thinking_without_a_final_answer() {
    configured_case(
        "antigravity",
        "sleep timeout",
        async |rig, anchor, sdk, _| {
            let label = "ACP-baka-cancel";
            let started = std::time::Instant::now();
            let (session, run) = launch_baka(rig, &sdk, label).await?;
            let cancel = rig.controller.event(label, "cancel").await?;
            assert!(started.elapsed() >= Duration::from_secs(30));
            let terminal = terminal_state(&sdk, &session, &run, "completed").await;
            let wire = rig.transcript(cancel["pid"].as_u64().unwrap()).await?;
            assert!(
                wire.input
                    .iter()
                    .any(|row| row["method"] == "session/cancel")
            );
            assert!(
                wire.output
                    .iter()
                    .any(|row| row["id"] == wire.task_prompt()["id"]
                        && row["result"]["stopReason"] == "cancelled")
            );
            let outbox = query(&sdk, "agent", "bakaOutbox", json!({"after":0})).await?;
            assert_eq!(outbox["through"], 1, "{outbox}");
            sdk.close().await?;
            rig.clients.pop();
            rig.hosts[0].quit(anchor).await?;
            let facts = rig.inspect(&session, &run).await?;
            let closed = facts
                .iter()
                .find(|f| f["kind"] == "external_task_closed")
                .unwrap();
            terminal.map_err(|error| format!("{error}, closure: {closed}"))?;
            assert_eq!(closed["outcome"], "completed");
            assert_eq!(closed.get("final_message"), Some(&Value::Null));
            let returns: Vec<_> = facts
                .iter()
                .filter(|f| f["kind"] == "external_effect" && f["event"]["kind"] == "returned")
                .collect();
            assert_eq!(returns.len(), 1);
            assert_eq!(returns[0]["event"]["finish_turn"], true);
            let outputs: Vec<_> = facts
                .iter()
                .filter(|f| f["kind"] == "external_task_observed")
                .map(|f| &f["output"])
                .collect();
            let [start, thought, context, usage, end] = outputs.as_slice() else {
                panic!("unexpected ACP output: {outputs:?}");
            };
            assert_eq!(start["type"], "message_start");
            assert_eq!(thought["type"], "thinking_delta");
            assert_eq!(thought["text"], "After sleep");
            assert_eq!(context["type"], "context_usage");
            assert_eq!(context["used"], 1320);
            assert_eq!(usage["type"], "turn_usage");
            assert_eq!(usage["usage"]["totalTokens"], 1320);
            assert_eq!(end["type"], "message_end");
            assert_eq!(start["messageId"], thought["messageId"]);
            assert_eq!(start["messageId"], end["messageId"]);
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_stop_after_sleep_stays_cancelled() {
    configured_case("antigravity", "stop after sleep", async |rig, _, sdk, _| {
        let label = "ACP-baka-cancel";
        let (session, run) = launch_baka(rig, &sdk, label).await?;
        rig.controller.event(label, "thinking").await?;
        let stop = mutate(
            &sdk,
            "agent",
            "stop",
            json!({"sessionId":session,"runId":run}),
        )
        .await?;
        assert_eq!(stop["requested"], true, "{stop}");
        terminal_state(&sdk, &session, &run, "cancelled").await?;
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_wakes_resume_the_private_thread() {
    for label in ["ACP-schedule", "ACP-parent", "ACP-watch"] {
        configured_case("antigravity", label, async |rig, _, sdk, _| {
            let (session, run) = launch_baka(rig, &sdk, label).await?;
            let original = rig.controller.event(label, "ready").await?;
            let wake = if label == "ACP-schedule" {
                let schedule = rig.controller.event(label, "scheduled").await?;
                rig.controller.send(
                    schedule["pid"].as_u64().unwrap(),
                    json!({"action":"complete","promptId":schedule["promptId"]}),
                )?;
                terminal_state(&sdk, &session, &run, "completed").await?;
                rig.controller.event("ACP-wake", "ready").await?
            } else {
                let child = rig.controller.event("ACP-child", "ready").await?;
                terminal_state(&sdk, &session, &run, "completed").await?;
                rig.controller.send(
                    child["pid"].as_u64().unwrap(),
                    json!({"action":"complete","promptId":child["promptId"]}),
                )?;
                rig.controller.event("ACP-receipt", "ready").await?
            };
            if label == "ACP-watch" {
                let header = wake["text"].as_str().unwrap().lines().next().unwrap();
                let origin: Value =
                    serde_json::from_str(&header[header.find('{').unwrap()..header.len() - 1])
                        .unwrap();
                assert_eq!(origin["kind"], "baka_worker", "{header}");
            }
            assert_eq!(wake["thread"], original["thread"], "{label}");
            let transcript = rig.transcript(wake["pid"].as_u64().unwrap()).await?;
            assert!(
                transcript
                    .input
                    .iter()
                    .any(|row| row["method"] == "session/resume"
                        && row["params"]["sessionId"] == original["thread"])
            );
            Ok(())
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_baka_room_mention_and_schedule_share_single_thread() {
    configured_case(
        "antigravity",
        "Baka Room schedule",
        async |rig, _, sdk, _| {
            let (session, run) = launch_baka(rig, &sdk, "ACP-steer-seed").await?;
            terminal_state(&sdk, &session, &run, "completed").await?;
            let private = rig.controller.event("ACP-steer-seed", "ready").await?;
            let first = rig.transcript(private["pid"].as_u64().unwrap()).await?;
            assert!(first.input.iter().any(|row| {
                row.pointer("/params/_meta/antigravity/systemPrompt/append")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.contains("Baka private marker"))
            }));
            let room = mutate(
                &sdk,
                "agent",
                "create",
                json!({
                  "kind":"room","title":"Trusted Team Room","labels":[],
                  "workspace":{"kind":"directory","path":rig.sandbox.workspace}
                }),
            )
            .await?;
            let job = json!({"label":"ACP-schedule","session":session});
            let mention = mutate(
                &sdk,
                "agent",
                "send",
                json!({
                    "sessionId":room["session"]["id"],"mentions":[session],
                    "message":format!("MAKA_EXTERNAL_CASE {job}")
                }),
            )
            .await?;
            assert_eq!(mention["deliveries"][0]["kind"], "accepted", "{mention}");
            let schedule = rig.controller.event("ACP-schedule", "scheduled").await?;
            assert_eq!(schedule["thread"], private["thread"]);
            rig.controller.send(
                schedule["pid"].as_u64().unwrap(),
                json!({"action":"complete","promptId":schedule["promptId"]}),
            )?;
            let wake = rig.controller.event("ACP-wake", "ready").await?;
            assert_eq!(wake["thread"], private["thread"]);
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_automation_wakes_the_original_conversation_after_the_turn() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
        phase(
            "enable Antigravity",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let (session, run) = phase(
            "start the scheduling prompt",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-schedule",
                "Wake up",
                true,
                "antigravity",
            ),
        )
        .await?;
        let original = phase(
            "AGY creates an automation through MCP",
            rig.controller.event("ACP-schedule", "scheduled"),
        )
        .await?;
        let task = phase("scheduled fire waits for the busy conversation", async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                let result = query(
                    &sdk,
                    "agent",
                    "schedules",
                    json!({"kind":"get","taskId":original["taskId"]}),
                )
                .await?;
                assert_eq!(result["kind"], "task", "{result}");
                let detail = &result["detail"];
                if detail["pendingFire"].is_string() {
                    return Ok(detail.clone());
                }
            }
        })
        .await?;
        assert_eq!(task["task"]["effect"]["target"]["sessionId"], session);
        assert_eq!(task["task"]["effect"]["kind"], "executor_session");
        assert!(
            !rig.controller
                .events()
                .iter()
                .any(|event| event["job"] == "ACP-wake")
        );
        let pid = original["pid"].as_u64().unwrap();
        rig.controller.send(
            pid,
            json!({"action":"complete","promptId":original["promptId"]}),
        )?;
        phase(
            "the original prompt finishes",
            terminal_state(&sdk, &session, &run, "completed"),
        )
        .await?;
        let wake = phase(
            "the automation resumes AGY without user input",
            rig.controller.event("ACP-wake", "ready"),
        )
        .await?;
        assert_eq!(wake["thread"], original["thread"]);
        let transcript = phase(
            "the wake-up prompt finishes",
            rig.transcript(wake["pid"].as_u64().unwrap()),
        )
        .await?;
        let wake_prompts = transcript.task_prompt()["params"]["prompt"].as_array().unwrap();
        assert!(
            matches!(
                wake_prompts.as_slice(),
                [prompt] if prompt["text"].as_str().is_some_and(|text| text.contains("ACP-wake") && !text.contains("<maka_system_instructions>"))
            ),
            "wake-up turn must preserve instructions_digest without re-injecting system instructions: {wake_prompts:?}"
        );
        assert!(
            transcript
                .output
                .iter()
                .any(|row| row["id"] == transcript.task_prompt()["id"]
                    && row["result"]["stopReason"] == "end_turn")
        );
        assert_eq!(
            rig.controller
                .events()
                .iter()
                .filter(|event| event["job"] == "ACP-wake" && event["kind"] == "ready")
                .count(),
            1
        );
        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_automatic_title_falls_back_to_first_message() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
        phase(
            "enable Antigravity ACP",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        let created = mutate(
            &sdk,
            "agent",
            "create",
            json!({
                "title": "New conversation",
                "automaticTitle": true,
                "labels": [],
                "workspace": {"kind": "directory", "path": rig.sandbox.workspace},
                "backend": {
                    "kind": "executor",
                    "selection": {
                        "executor": "external",
                        "settings": {"runtime": "antigravity", "model": "default"}
                    }
                }
            }),
        )
        .await?;
        assert_eq!(created["kind"], "created", "{created}");
        let session = created["session"]["id"]
            .as_str()
            .ok_or("session ID missing")?
            .to_owned();
        let marker = format!(
            "MAKA_EXTERNAL_CASE {}",
            json!({"label": "ACP-steer-title", "session": session})
        );
        let message = format!("  Fix ACP   title fallback
{marker}");
        let expected: String = message
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(80)
            .collect();
        let sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({"sessionId": session, "message": message, "delivery": "queue"}),
        )
        .await?;
        assert_eq!(sent["kind"], "queued", "{sent}");
        let run = phase("first turn admitted", async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                let work = query(
                    &sdk,
                    "agent",
                    "work",
                    json!({"sessionId": session, "target": {"kind": "message", "messageId": sent["messageId"]}}),
                )
                .await?;
                match work["kind"].as_str() {
                    Some("pending") => {}
                    Some("delivered") => return Ok::<_, String>(work["execution"]["runId"].clone()),
                    _ => return Err(format!("original admission unavailable: {work}")),
                }
            }
        })
        .await?;
        phase(
            "first turn completes",
            terminal_state(&sdk, &session, &run, "completed"),
        )
        .await?;
        phase("automatic fallback title is committed", async {
            loop {
                let state = query(&sdk, "agent", "observe", json!({"sessionId": session})).await?;
                if state["session"]["title"].as_str() == Some(expected.as_str()) {
                    return Ok::<_, String>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        let send_and_finish = |msg: String| {
            let (sdk, session) = (&sdk, session.clone());
            async move {
                let sent = mutate(sdk, "agent", "send", json!({"sessionId": session, "message": msg, "delivery": "queue"})).await?;
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                let run = loop {
                    tick.tick().await;
                    let work = query(sdk, "agent", "work", json!({"sessionId": session, "target": {"kind": "message", "messageId": sent["messageId"]}})).await?;
                    if work["kind"].as_str() == Some("delivered") {
                        break work["execution"]["runId"].clone();
                    }
                };
                terminal_state(sdk, &session, &run, "completed").await
            }
        };

        // Live session_info_update overwrites fallback and ignores omitted / null / blank titles.
        let live_case = json!({
            "label": "ACP-steer-title-live",
            "sessionInfoUpdates": [
                {"sessionUpdate": "session_info_update", "updatedAt": "2026-11-26T00:00:00Z"},
                {"sessionUpdate": "session_info_update", "title": null},
                {"sessionUpdate": "session_info_update", "title": "  \t\n  "},
                {"sessionUpdate": "session_info_update", "title": "  Fixing ACP\tTitle   Sync  "}
            ]
        });
        phase("live session_info_update turn", send_and_finish(format!("Follow-up\nMAKA_EXTERNAL_CASE {live_case}"))).await?;
        assert_eq!(query(&sdk, "agent", "observe", json!({"sessionId": session})).await?["session"]["title"], "Fixing ACP Title Sync");

        // Setup session_info_update during session/resume refines the title while title_is_manual is false.
        let resume_titles = rig.sandbox.home.join("acp-resume-title.json");
        tokio::fs::write(
            &resume_titles,
            serde_json::to_vec(&json!([
                {"sessionUpdate": "session_info_update", "title": "Refined via Resume Setup"},
                {"sessionUpdate": "session_info_update", "title": null}
            ])).unwrap(),
        ).await.map_err(|e| e.to_string())?;
        phase("resume setup title turn", send_and_finish(format!("Refine\nMAKA_EXTERNAL_CASE {}", json!({"label": "ACP-steer-title-resume"})))).await?;
        let after_resume = query(&sdk, "agent", "observe", json!({"sessionId": session})).await?;
        assert_eq!(after_resume["session"]["title"], "Refined via Resume Setup");
        let resume_rev = after_resume["session"]["revision"].as_u64();
        let same_case = json!({"label": "ACP-steer-title-same", "sessionInfoUpdates": [{"sessionUpdate": "session_info_update", "title": "  Refined via\tResume Setup  "}]});
        phase("identical ACP title turn", send_and_finish(format!("Same\nMAKA_EXTERNAL_CASE {same_case}"))).await?;
        assert_eq!(query(&sdk, "agent", "observe", json!({"sessionId": session})).await?["session"]["revision"].as_u64(), resume_rev);

        let renamed = mutate(
            &sdk,
            "agent",
            "metadata",
            json!({
                "sessionId": session,
                "expectedRevision": after_resume["session"]["revision"],
                "title": "Manual override",
                "labels": []
            }),
        )
        .await?;
        assert_eq!(renamed["kind"], "committed", "{renamed}");
        assert_eq!(renamed["session"]["title"], "Manual override");
        let manual_rev = renamed["session"]["revision"].as_u64();

        // Subsequent ACP title updates must not overwrite a manual rename.
        let locked_case = json!({
            "label": "ACP-steer-title-locked",
            "sessionInfoUpdates": [{"sessionUpdate": "session_info_update", "title": "Must Not Overwrite"}]
        });
        phase("post-manual ACP turn", send_and_finish(format!("Locked\nMAKA_EXTERNAL_CASE {locked_case}"))).await?;
        let after_locked = query(&sdk, "agent", "observe", json!({"sessionId": session})).await?;
        assert_eq!(after_locked["session"]["title"], "Manual override");
        assert_eq!(after_locked["session"]["revision"].as_u64(), manual_rev);

        let (manual_session, manual_run) = phase(
            "launch manual-title turn",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-steer-manual",
                "unused",
                false,
                "antigravity",
            ),
        )
        .await?;
        phase(
            "manual-title turn completes",
            terminal_state(&sdk, &manual_session, &manual_run, "completed"),
        )
        .await?;
        let manual_state = query(
            &sdk,
            "agent",
            "observe",
            json!({"sessionId": manual_session}),
        )
        .await?;
        assert_eq!(
            manual_state["session"]["title"],
            "External job ACP-steer-manual"
        );

        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_falls_back_to_user_block_and_supersedes_after_upgrade() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let disable_flag = rig.sandbox.home.join("disable-acp-system-prompt-append");
        tokio::fs::write(&disable_flag, "1")
            .await
            .map_err(|e| e.to_string())?;
        let (mut anchor, bootstrap) = phase("start Host with legacy agy", rig.start()).await?;
        phase(
            "enable Antigravity ACP",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        let (session, first_run) = phase(
            "launch legacy ACP turn",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-steer-legacy",
                "unused",
                false,
                "antigravity",
            ),
        )
        .await?;
        let first_ready = phase(
            "legacy ACP turn admitted",
            rig.controller.event("ACP-steer-legacy", "ready"),
        )
        .await?;
        phase(
            "legacy ACP turn completes",
            terminal_state(&sdk, &session, &first_run, "completed"),
        )
        .await?;
        let legacy_wire = phase(
            "seal legacy ACP transcript",
            rig.transcript(first_ready["pid"].as_u64().unwrap()),
        )
        .await?;
        let legacy_open = legacy_wire
            .input
            .iter()
            .find(|row| row["method"] == "session/new")
            .unwrap();
        assert_eq!(
            legacy_open.pointer("/params/_meta/antigravity/systemPrompt"),
            None
        );
        let [instructions_block, user_block] = legacy_wire.task_prompt()["params"]["prompt"]
            .as_array()
            .unwrap()
            .as_slice()
        else {
            panic!("expected legacy [instructions, user] prompt blocks");
        };
        let fallback = instructions_block["text"].as_str().unwrap();
        assert!(fallback.starts_with("<maka_system_instructions>"));
        assert!(fallback.contains("mcp_maka_exec"));
        assert!(
            user_block["text"]
                .as_str()
                .unwrap()
                .contains("ACP-steer-legacy")
        );

        sdk.close().await?;
        rig.clients.pop();
        phase("quit legacy Host", rig.hosts[0].quit(&mut anchor)).await?;

        tokio::fs::remove_file(&disable_flag)
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::create_dir_all(rig.sandbox.home.join(".maka"))
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::write(
            rig.sandbox.home.join(".maka/AGENTS.md"),
            "Upgraded instruction set",
        )
        .await
        .map_err(|e| e.to_string())?;

        let (mut upgraded, next_sdk) = phase("reopen Host with upgraded agy", rig.start()).await?;
        let second_run = phase(
            "send upgraded ACP turn",
            send_native(&next_sdk, &session, "ACP-steer-upgraded", "unused", false),
        )
        .await?;
        let upgraded_ready = phase(
            "upgraded ACP turn admitted",
            rig.controller.event("ACP-steer-upgraded", "ready"),
        )
        .await?;
        assert_eq!(upgraded_ready["thread"], first_ready["thread"]);
        phase(
            "upgraded ACP turn completes",
            terminal_state(&next_sdk, &session, &second_run, "completed"),
        )
        .await?;
        let upgraded_wire = phase(
            "seal upgraded ACP transcript",
            rig.transcript(upgraded_ready["pid"].as_u64().unwrap()),
        )
        .await?;
        let resume_open = upgraded_wire
            .input
            .iter()
            .find(|row| row["method"] == "session/resume")
            .unwrap();
        let append = resume_open
            .pointer("/params/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_str)
            .unwrap();
        assert!(append.contains("replace all earlier Maka instruction blocks"));
        assert!(append.contains("mcp_maka_exec"));
        assert!(append.contains("Upgraded instruction set"));
        let [upgraded_user] = upgraded_wire.task_prompt()["params"]["prompt"]
            .as_array()
            .unwrap()
            .as_slice()
        else {
            panic!("expected only user prompt block after upgrading to systemPrompt.append");
        };
        assert!(
            upgraded_user["text"]
                .as_str()
                .unwrap()
                .contains("ACP-steer-upgraded")
        );

        next_sdk.close().await?;
        rig.clients.pop();
        phase("quit upgraded Host", rig.hosts[1].quit(&mut upgraded)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_recovers_after_front_supervisor_sigkill_without_closure_receipt() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        phase(
            "enable Antigravity ACP",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let (session, run) = phase(
            "send first prompt",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-sigkill-front",
                "Antigravity front crash",
                true,
                "antigravity",
            ),
        )
        .await?;
        let original = phase(
            "first ACP prompt delivered",
            rig.controller.event("ACP-sigkill-front", "ready"),
        )
        .await?;
        let _before = phase(
            "first ACP output saved",
            checkpoint(&sdk, &session, &run, &original["checkpoint"]),
        )
        .await?;
        let agy_pid = original["pid"].as_u64().unwrap();
        let resource = rig.resource(agy_pid).await?;
        let started: Value = serde_json::from_slice(
            &tokio::fs::read(resource.resource_ref.join("owner/started.json"))
                .await
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let helper_pid = started["helperPid"].as_u64().unwrap() as i32;

        sdk.close().await?;
        rig.clients.pop();
        // Kill the front supervisor process group with SIGKILL so owner/closure.json is never written.
        // SAFETY: sending SIGKILL to isolated test-owned child process group and worker PID.
        unsafe {
            libc::kill(-helper_pid, libc::SIGKILL);
            libc::kill(agy_pid as i32, libc::SIGKILL);
        }
        phase("kill and reap original Host", rig.hosts[0].sigkill()).await?;
        assert!(
            !resource.resource_ref.join("owner/closure.json").exists(),
            "SIGKILLed supervisor must not have written closure.json"
        );

        let (mut reopened, recovery) = phase("reopen the same Root", rig.start()).await?;
        phase(
            "interrupted Run converges via released session.lock",
            terminal_state(&recovery, &session, &run, "cancelled"),
        )
        .await?;
        let next = phase(
            "send a follow-up message after unsealed crash recovery",
            send_native(
                &recovery,
                &session,
                "ACP-wake",
                "Antigravity front crash",
                false,
            ),
        )
        .await?;
        assert_ne!(next, run);
        let resumed = phase(
            "follow-up prompt reaches Antigravity",
            rig.controller.event("ACP-wake", "ready"),
        )
        .await?;
        assert_eq!(resumed["thread"], original["thread"]);
        phase(
            "follow-up completes",
            terminal_state(&recovery, &session, &next, "completed"),
        )
        .await?;

        recovery.close().await?;
        rig.clients.pop();
        phase("quit reopened Host", rig.hosts[1].quit(&mut reopened)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

async fn set_runtime_enabled(
    sdk: &Client,
    revision: u64,
    runtime: &str,
    enabled: bool,
) -> Result<u64> {
    let catalogue: maka_plugin_core::deployment::management::UiCatalog =
        serde_json::from_value(query(sdk, "management", "readUi", json!({})).await?)
            .map_err(|error| error.to_string())?;
    let settings = catalogue
        .instances
        .into_iter()
        .find(|instance| instance.package.id == "maka.agent.settings")
        .ok_or("settings UI missing")?;
    let external = query(sdk, "agent", "externalAgents", json!({"inspect":true})).await?;
    let target = &external["target"];
    let mut path = target["path"]
        .as_array()
        .ok_or("missing configuration path")?
        .clone();
    path.extend([json!("runtimes"), json!(runtime)]);
    let changed = mutate(
        sdk,
        "management",
        "configureBatch",
        json!({
            "expectedRevision": revision,
            "edits":[{"instance":target["source"]["namespace"],"changes":[
                {"path":path,"value":{"kind":"boolean","value":enabled}}
            ]}]
        }),
    )
    .await?;
    assert_eq!(changed["status"], "committed", "{changed}");
    let committed: DeploymentRef =
        serde_json::from_value(changed["value"].clone()).map_err(|error| error.to_string())?;
    let (ui, imports) = sdk.bind_ui(committed.clone(), settings.instance).await?;
    let current = query(
        &ui,
        &imports["agent"][0],
        "externalAgents",
        json!({"inspect":true}),
    )
    .await;
    ui.close().await?;
    let state = current?;
    assert!(
        state["runtimes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == runtime && item["enabled"] == enabled),
        "{state}"
    );
    Ok(committed.revision)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enabling_runtimes_keeps_native_requests_and_the_original_external_process() {
    use maka_mock_ai::{MockAiBuilder, TurnPlan};

    let mut rig = Rig::new().await.expect("isolated Host and Codex fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
        let source = phase(
            "configure Codex command",
            rig.configure(&mut anchor, &bootstrap, "codex"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        let (revision, epoch) = phase("disable the configured Codex runtime", async {
            let first = anchor.catalogue().describe("agent")?.registration_epoch;
            let revision = set_runtime_enabled(&sdk, source.revision, "codex", false).await?;
            sdk.refresh().await?;
            anchor.refresh().await?;
            let epoch = anchor.catalogue().describe("agent")?.registration_epoch;
            assert!(epoch.is_some() && epoch != first);
            let before = query(&sdk, "agent", "executors", json!({})).await?;
            assert!(
                !before["executors"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("external"))
            );
            Ok((revision, epoch))
        })
        .await?;

        let release = CancellationToken::new();
        let _release_on_exit = release.clone().drop_guard();
        let gate = release.clone();
        let tags = ["native-first", "native-second"];
        let (started, mut requests) = mpsc::unbounded_channel();
        let model = MockAiBuilder::new()
            .handler_async(move |request, _| {
                let gate = gate.clone();
                let messages = request.raw_body["messages"].to_string();
                let session = tags.into_iter().find(|tag| messages.contains(tag));
                if let Some(tag) = session {
                    started.send(tag).unwrap();
                }
                async move {
                    if session.is_some() {
                        gate.cancelled().await;
                    }
                    Some(TurnPlan::text("original completion"))
                }
            })
            .start()
            .await
            .map_err(|error| error.to_string())?;
        let active = phase("receive both original native requests", async {
            let connection = crate::baka_watch::save_connection(&anchor, &model.base_url()).await;
            let mut active = Vec::new();
            for tag in tags {
                let created = mutate(
                    &sdk,
                    "agent",
                    "create",
                    json!({
                        "title":tag,"automaticTitle":false,"labels":[],"tools":[],
                        "workspace":{"kind":"directory","path":rig.sandbox.workspace},
                        "backend":{"kind":"model","connectionId":connection,"modelId":"gpt-4.1"}
                    }),
                )
                .await?;
                let session = created["session"]["id"]
                    .as_str()
                    .ok_or("native session missing")?;
                let sent = mutate(
                    &sdk,
                    "agent",
                    "send",
                    json!({"sessionId":session,"message":tag}),
                )
                .await?;
                let run = delivered_run(&sdk, session, &sent["messageId"]).await?;
                assert_eq!(requests.recv().await, Some(tag));
                active.push((session.to_owned(), run));
            }
            Ok(active)
        })
        .await?;

        let (revision, session, run, ready) =
            phase("enable Codex and start the external task", async {
                let revision = set_runtime_enabled(&sdk, revision, "codex", true).await?;
                anchor.refresh().await?;
                assert_eq!(
                    anchor.catalogue().describe("agent")?.registration_epoch,
                    epoch
                );
                let after = query(&sdk, "agent", "executors", json!({})).await?;
                assert!(
                    after["executors"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("external"))
                );
                let (session, run) = launch(
                    &sdk,
                    &rig.sandbox.workspace,
                    "B",
                    "New Codex session",
                    false,
                    "codex",
                )
                .await?;
                let ready = rig.controller.event("B", "ready").await?;
                Ok((revision, session, run, ready))
            })
            .await?;
        phase(
            "enable Claude and complete the original Codex task",
            async {
                set_runtime_enabled(&sdk, revision, "claude", true).await?;
                anchor.refresh().await?;
                assert_eq!(
                    anchor.catalogue().describe("agent")?.registration_epoch,
                    epoch
                );
                let state = query(&sdk, "agent", "externalAgents", json!({"inspect":true})).await?;
                for runtime in ["codex", "claude"] {
                    assert!(
                        state["runtimes"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|item| item["id"] == runtime && item["enabled"] == true)
                    );
                }
                rig.controller.send(
                    ready["pid"].as_u64().ok_or("missing Codex PID")?,
                    json!({"action":"complete"}),
                )?;
                terminal_state(&sdk, &session, &run, "completed").await
            },
        )
        .await?;
        phase("complete both original native tasks", async {
            release.cancel();
            for (session, run) in active {
                terminal_state(&sdk, &session, &run, "completed").await?;
            }
            assert!(requests.try_recv().is_err());
            model.assert_no_panics();
            model.shutdown().await;
            Ok(())
        })
        .await
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

enum RecoveryChange {
    Locale,
    ReenableCodex,
    EnableClaude,
}

async fn configure_offline(
    sandbox: &Sandbox,
    deployment: &DeploymentRef,
    target: &Value,
    field: ConfigurationField,
) -> Result<()> {
    let directory = sandbox.directory.path();
    let owner = RootOwner::open(
        &sandbox.root,
        &RootNamespaces {
            ownership: directory.join("recovery-owners"),
            control: directory.join("recovery-control"),
        },
    )
    .map_err(|e| e.to_string())?;
    let store =
        maka_transport::open_store(Arc::new(owner), &maka_product_native::root_migrations())
            .await
            .map_err(|e| e.to_string())?;
    let loaded = store
        .load_application_at(deployment)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("deployment missing")?;
    let (mut source, packages, plan, _) = loaded.into_parts();
    let namespace =
        serde_json::from_value(target["source"]["namespace"].clone()).map_err(|e| e.to_string())?;
    let instance = plan
        .instances()
        .get(&namespace)
        .ok_or("agent instance missing")?;
    source
        .input
        .configure(&instance.path, vec![field])
        .map_err(|e| e.to_string())?;
    store
        .commit_application(
            deployment.deployment,
            deployment.revision,
            source.input,
            source.remote_exports,
            packages,
        )
        .await
        .map_err(|e| e.to_string())?;
    store.shutdown().await.map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_recovery_survives_unrelated_agent_configuration_change() {
    check_external_recovery(RecoveryChange::Locale).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn re_enabling_codex_resumes_an_admitted_run_waiting_for_authority() {
    check_external_recovery(RecoveryChange::ReenableCodex).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_recovery_survives_enabling_claude_before_host_crash() {
    check_external_recovery(RecoveryChange::EnableClaude).await;
}

async fn check_external_recovery(change: RecoveryChange) {
    let mut rig = Rig::new()
        .await
        .expect("isolated Host and external fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        let deployment = phase(
            "enable codex runtime",
            rig.configure(&mut anchor, &bootstrap, "codex"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let external = query(&sdk, "agent", "externalAgents", json!({"inspect":true})).await?;
        let target = external["target"].clone();
        let title = format!("external-recovery-{}", Uuid::new_v4().simple());
        let (session, run) = phase(
            "launch original external task",
            launch(&sdk, &rig.sandbox.workspace, "C", &title, true, "codex"),
        )
        .await?;
        let ready = phase("original turn ready", rig.controller.event("C", "ready")).await?;
        let pid = ready["pid"].as_u64().ok_or("original PID missing")?;
        let before = phase(
            "canonical bound-task output prefix",
            checkpoint(&sdk, &session, &run, &ready["checkpoint"]),
        )
        .await?;
        if matches!(change, RecoveryChange::EnableClaude) {
            let epoch = anchor.catalogue().describe("agent")?.registration_epoch;
            phase(
                "enable Claude while Codex is running",
                set_runtime_enabled(&sdk, deployment.revision, "claude", true),
            )
            .await?;
            anchor.refresh().await?;
            assert!(epoch.is_some());
            assert_eq!(
                anchor.catalogue().describe("agent")?.registration_epoch,
                epoch
            );
        }
        sdk.close().await?;
        rig.clients.pop();
        phase("SIGKILL original Host", rig.hosts[0].sigkill()).await?;
        rig.controller.send(
            pid,
            json!({"action":"root_reaped","pid":rig.root_pid.ok_or("original Root PID missing")?}),
        )?;
        phase(
            "original process observes Root death",
            rig.controller.event("C", "root_gone"),
        )
        .await?;
        let _ = phase("original helper closed", rig.transcript(pid)).await?;

        let field = match change {
            RecoveryChange::EnableClaude => None,
            RecoveryChange::Locale => Some(ConfigurationField {
                path: vec!["locale".into()],
                value: Some(json!("zh-CN")),
            }),
            RecoveryChange::ReenableCodex => {
                let mut path: Vec<String> = serde_json::from_value(target["path"].clone())
                    .map_err(|error| error.to_string())?;
                path.extend(["runtimes", "codex"].map(str::to_owned));
                Some(ConfigurationField {
                    path,
                    value: Some(json!(false)),
                })
            }
        };
        if let Some(field) = field {
            configure_offline(&rig.sandbox, &deployment, &target, field).await?;
        }
        let (mut reopened, recovery) = phase("reopen Host", rig.start()).await?;
        if matches!(change, RecoveryChange::ReenableCodex) {
            let waiting = phase(
                "original run waits for its disabled runtime",
                terminal_state(&recovery, &session, &run, "waiting"),
            )
            .await?;
            assert_eq!(waiting["state"]["authorityUnavailable"], true, "{waiting}");
            let epoch = reopened.catalogue().describe("agent")?.registration_epoch;
            phase(
                "re-enable Codex in place",
                set_runtime_enabled(&recovery, reopened.source().revision, "codex", true),
            )
            .await?;
            reopened.refresh().await?;
            assert!(epoch.is_some());
            assert_eq!(
                reopened.catalogue().describe("agent")?.registration_epoch,
                epoch
            );
        }
        phase(
            "original run settles without executor-changed retirement",
            terminal_state(&recovery, &session, &run, "cancelled"),
        )
        .await?;
        let after = phase(
            "same canonical output prefix after recovery",
            checkpoint(&recovery, &session, &run, &ready["checkpoint"]),
        )
        .await?;
        assert_eq!(after["prefix"], before["prefix"]);
        rig.controller.assert_submissions(1, 0);
        recovery.close().await?;
        rig.clients.pop();
        phase("quit reopened Host", rig.hosts[1].quit(&mut reopened)).await?;

        let recovered = phase("inspect reconciled facts", rig.inspect(&session, &run)).await?;
        if matches!(change, RecoveryChange::ReenableCodex) {
            let blocked = recovered
                .iter()
                .find(|f| {
                    f["kind"] == "blocked"
                        && f["reason"]["kind"] == "current_authority_unavailable"
                        && f["reason"]["stage"] == "backend_scope"
                })
                .expect("original run blocked on the external backend");
            assert!(
                recovered.iter().any(|f| {
                    f["kind"] == "blocker_resolved" && f["blocker"] == blocked["blocker"]
                }),
                "{recovered:?}"
            );
        }
        assert!(
            recovered
                .iter()
                .any(|f| f["kind"] == "external_task_closed" && f["outcome"] == "cancelled"),
            "expected normal replay closure, got: {recovered:?}"
        );
        assert!(
            !recovered.iter().any(|f| {
                f["diagnostic"]
                    .as_str()
                    .is_some_and(|d| d.contains("external executor changed"))
            }),
            "unchanged Codex must not trigger replaced-executor retirement: {recovered:?}"
        );
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_runs_quiet_background_update_once_and_respects_disable() {
    let run_scenario = |extra_env: Vec<(&'static str, String)>, expect_update: bool| async move {
        let mut rig = Rig::new().await.expect("isolated ACP Host");
        let update_log = rig.sandbox.directory.path().join("agy-update.log");
        let mut env = extra_env;
        env.push(("FAKE_AGY_UPDATE_LOG", update_log.display().to_string()));
        let outcome = AssertUnwindSafe(async {
            let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
            phase(
                "enable Antigravity",
                rig.configure_with_env(&mut anchor, &bootstrap, "antigravity", &env),
            )
            .await?;
            bootstrap.close().await?;
            rig.clients.pop();
            let sdk = connect_sdk(&mut rig, &anchor).await?;
            let (session, first_run) = phase(
                "run first Antigravity turn",
                launch(
                    &sdk,
                    &rig.sandbox.workspace,
                    "ACP-wake",
                    "Background update 1",
                    false,
                    "antigravity",
                ),
            )
            .await?;
            phase(
                "first turn completes",
                terminal_state(&sdk, &session, &first_run, "completed"),
            )
            .await?;
            let count_lines = || async {
                match tokio::fs::read_to_string(&update_log).await {
                    Ok(text) => Ok::<_, String>(text.lines().count()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
                    Err(error) => Err(error.to_string()),
                }
            };
            if expect_update {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                loop {
                    if count_lines().await? > 0 {
                        break;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err("expected background agy update to run".into());
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            let second_run = phase(
                "run second Antigravity turn while Host stays alive",
                send_native(&sdk, &session, "ACP-wake", "Background update 2", false),
            )
            .await?;
            phase(
                "second turn completes",
                terminal_state(&sdk, &session, &second_run, "completed"),
            )
            .await?;
            if expect_update {
                let third_run = phase(
                    "run third Antigravity turn to ensure second turn exited before observing log",
                    send_native(&sdk, &session, "ACP-wake", "Background update 3", false),
                )
                .await?;
                phase(
                    "third turn completes",
                    terminal_state(&sdk, &session, &third_run, "completed"),
                )
                .await?;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(
                count_lines().await?,
                usize::from(expect_update),
                "update log lines before Host shutdown",
            );
            sdk.close().await?;
            rig.clients.pop();
            phase(
                "quit Host after background update assertions",
                rig.hosts[0].quit(&mut anchor),
            )
            .await?;
            assert_eq!(
                count_lines().await?,
                usize::from(expect_update),
                "update log lines after Host shutdown",
            );
            Ok::<_, String>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.cleanup().await;
        match outcome {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
            Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
        }
    };

    run_scenario(vec![], true).await;
    let key = if cfg!(windows) {
        "agy_cli_disable_auto_update"
    } else {
        "AGY_CLI_DISABLE_AUTO_UPDATE"
    };
    run_scenario(vec![(key, "YeS".into())], false).await;
}

#[tokio::test]
async fn custom_acp_v2_and_v1_persistent_stdio_agents_complete_and_redact_env() {
    let mut rig = Rig::new().await.expect("rig");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start Host", rig.start()).await?;
        let node = node_executable().await?;

        // Persistent stdio ACP v2 CLI: keeps listening after session/close and writes >128 KiB to stderr.
        let v2_script = rig.sandbox.workspace.join("custom-acp-v2-persistent.cjs");
        tokio::fs::write(
            &v2_script,
            r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const keepAlive = setInterval(() => {}, 60000);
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
        info: { name: 'persistent-v2', version: '2.0.0' },
        capabilities: { session: {} },
        authMethods: [],
      },
    });
  } else if (method === 'session/new') {
    send({ jsonrpc: '2.0', id, result: { sessionId: 's_v2_live', configOptions: [] } });
  } else if (method === 'session/resume') {
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_v2_live', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
    send({ jsonrpc: '2.0', id, result: { configOptions: [] } });
  } else if (method === 'session/prompt') {
    const body = JSON.stringify(req.params || {});
    if (body.includes('REJECT_PROMPT')) {
      send({ jsonrpc: '2.0', id, error: { code: -32000, message: 'explicit prompt rejection' } });
      return;
    }
    // Wait for >160 KiB stderr write flush before responding to prove active stderr draining.
    process.stderr.write('diag-line\n'.repeat(16000), () => {
      send({ jsonrpc: '2.0', id, result: { messageId: 'u_v2_1' } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_v2_live', update: { sessionUpdate: 'state_update', state: 'running' } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_v2_live', update: { sessionUpdate: 'agent_message_chunk', messageId: 'm_v2_1', content: { type: 'text', text: 'persistent-v2-ok' } } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_v2_live', update: { sessionUpdate: 'state_update', state: 'idle', stopReason: 'end_turn' } } });
    });
  } else if (method === 'session/close') {
    send({ jsonrpc: '2.0', id, result: {} });
    // Intentionally stay alive after session/close (standard persistent stdio ACP server).
  }
});
"#,
        )
        .await
        .map_err(|error| error.to_string())?;

        // Persistent stdio ACP v1 CLI: downgrades from v2 on OneShotStdio and keeps listening after prompt.
        let v1_script = rig.sandbox.workspace.join("custom-acp-v1-persistent.cjs");
        tokio::fs::write(
            &v1_script,
            r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const keepAlive = setInterval(() => {}, 60000);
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
        agentInfo: { name: 'persistent-v1', version: '1.0.0' },
        agentCapabilities: { loadSession: false, mcpCapabilities: { http: false } },
        authMethods: [],
      },
    });
  } else if (method === 'session/new') {
    send({ jsonrpc: '2.0', id, result: { sessionId: 's_v1_live', configOptions: [] } });
  } else if (method === 'session/prompt') {
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's_v1_live', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'persistent-v1-ok' } } } });
    send({ jsonrpc: '2.0', id, result: { stopReason: 'end_turn' } });
    // Intentionally stay alive after completing prompt.
  }
});
"#,
        )
        .await
        .map_err(|error| error.to_string())?;

        let external =
            query(&bootstrap, "agent", "externalAgents", json!({"inspect": true})).await?;
        assert_eq!(external["configured"], false);
        let source = query(&bootstrap, "management", "read", json!({})).await?;
        let revision = source["source"]["reference"]["revision"]
            .as_u64()
            .ok_or("missing deployment revision")?;
        let target_namespace = external["target"]["source"]["namespace"].clone();
        let target_path: Vec<String> = serde_json::from_value(external["target"]["path"].clone())
            .map_err(|error| error.to_string())?;

        // 1. Schema boundary rejects reserved runtime IDs atomically before commit.
        let mut bad_path = target_path.clone();
        bad_path.extend(["acpAgents".into(), "codex".into()]);
        let rejected = mutate(
            &bootstrap,
            "management",
            "configureBatch",
            json!({
                "expectedRevision": revision,
                "edits": [{
                    "instance": target_namespace,
                    "changes": [
                        {"path": target_path},
                        {
                            "path": bad_path,
                            "value": {
                                "kind": "json",
                                "value": {
                                    "name": "Bad",
                                    "enabled": true,
                                    "executable": node,
                                    "args": [],
                                    "env": {}
                                }
                            }
                        }
                    ]
                }]
            }),
        )
        .await?;
        assert_eq!(rejected["status"], "rejected", "{rejected}");

        // 2. First-time add from external: null succeeds with configureBatch.
        let original_epoch = anchor.catalogue().describe("agent")?.registration_epoch;
        let mut v2_path = target_path.clone();
        v2_path.extend(["acpAgents".into(), "mock-v2".into()]);
        let mut v1_path = target_path.clone();
        v1_path.extend(["acpAgents".into(), "mock-v1".into()]);
        let secret = "SECRET_ACP_TOKEN_VALUE_98765";
        let committed = mutate(
            &bootstrap,
            "management",
            "configureBatch",
            json!({
                "expectedRevision": revision,
                "edits": [{
                    "instance": target_namespace,
                    "changes": [
                        {"path": target_path},
                        {
                            "path": v2_path,
                            "value": {
                                "kind": "json",
                                "value": {
                                    "name": "Persistent V2",
                                    "enabled": true,
                                    "executable": node,
                                    "args": [v2_script],
                                    "env": {"API_SECRET_TOKEN": secret}
                                }
                            }
                        },
                        {
                            "path": v1_path,
                            "value": {
                                "kind": "json",
                                "value": {
                                    "name": "Persistent V1",
                                    "enabled": true,
                                    "executable": node,
                                    "args": [v1_script],
                                    "env": {}
                                }
                            }
                        }
                    ]
                }]
            }),
        )
        .await?;
        assert_eq!(committed["status"], "committed", "{committed}");
        let new_source_ref = committed["value"].clone();
        loop {
            anchor.refresh().await?;
            let current = anchor.catalogue().describe("agent")?.registration_epoch;
            if current.is_some() && current != original_epoch {
                break;
            }
            tokio::task::yield_now().await;
        }

        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        // 3. Ordinary agent.externalAgents status query must never expose env secrets.
        let status = query(&sdk, "agent", "externalAgents", json!({"inspect": true})).await?;
        assert!(
            !status.to_string().contains(secret),
            "externalAgents leaked env secret: {status}"
        );
        // Authorized management.readSettings path returns the env value for the editor.
        let mut env_path = target_path.clone();
        env_path.extend(["acpAgents".into(), "mock-v2".into(), "env".into()]);
        let settings_env = query(
            &sdk,
            "management",
            "readSettings",
            json!({
                "source": new_source_ref,
                "instance": target_namespace,
                "path": env_path,
                "after": null
            }),
        )
        .await?;
        assert!(
            settings_env.to_string().contains(secret),
            "management.readSettings must return configured env for editor: {settings_env}"
        );

        // 4. Execute a real turn on persistent stdio ACP v2 agent (must not hang on settlement).
        let (session_v2, run_v2) = phase(
            "run custom ACP v2 turn",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "v2",
                "Custom ACP v2",
                false,
                "mock-v2",
            ),
        )
        .await?;
        phase(
            "custom ACP v2 turn settles cleanly",
            terminal_state(&sdk, &session_v2, &run_v2, "completed"),
        )
        .await?;

        // 5. Execute a real turn on persistent stdio ACP v1 agent (one-shot downgrade + settlement).
        let (session_v1, run_v1) = phase(
            "run custom ACP v1 turn",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "v1",
                "Custom ACP v1",
                false,
                "mock-v1",
            ),
        )
        .await?;
        phase(
            "custom ACP v1 turn settles cleanly",
            terminal_state(&sdk, &session_v1, &run_v1, "completed"),
        )
        .await?;

        // 6. Persistent stdio ACP CLI explicitly rejecting session/prompt must terminate and confirm cleanup.
        let reject_v2_run = phase(
            "send prompt rejected by persistent stdio v2 CLI",
            send_native(&sdk, &session_v2, "reject", "REJECT_PROMPT", false),
        )
        .await?;
        phase(
            "rejected prompt fails and settles physical cleanup cleanly",
            terminal_state(&sdk, &session_v2, &reject_v2_run, "failed"),
        )
        .await?;

        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host cleanly", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_delayed_close_completes_without_unconfirmed_cleanup_errors() {
    let mut rig = Rig::new().await.expect("isolated ACP Host");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = rig.start().await?;
        rig.configure(&mut anchor, &bootstrap, "antigravity")
            .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let endpoint = rig
            .endpoint
            .as_ref()
            .ok_or("missing Host endpoint")?
            .clone();

        // Phase 1: with zero active subscriptions or pending calls, idle retirement must still
        // be rejected while the completed external executor run is in pending teardown.
        let (session, run_idle) = phase(
            "launch delayed-close ACP run without subscriptions",
            launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-delayed-close-idle",
                "Delayed close idle",
                true,
                "antigravity",
            ),
        )
        .await?;
        let started_idle = phase(
            "idle-check delayed-close worker is live",
            rig.controller.event("ACP-delayed-close-idle", "ready"),
        )
        .await?;
        let pid_idle = started_idle["pid"].as_u64().ok_or("missing worker pid")?;
        let original_idle = rig.resource(pid_idle).await?;

        rig.controller.send(
            pid_idle,
            json!({"action":"complete","promptId":started_idle["promptId"]}),
        )?;
        phase(
            "idle-check worker enters session/close",
            rig.controller
                .event("ACP-delayed-close-idle", "close_pending"),
        )
        .await?;
        phase(
            "idle-check run commits terminal completed state before worker close finishes",
            terminal_state(&sdk, &session, &run_idle, "completed"),
        )
        .await?;
        assert!(
            isolated::cleanup_evidence(&original_idle)
                .await
                .map_err(|e| e.to_string())?
                .is_none(),
            "worker process must still be alive before close is released"
        );
        let while_closing = query(
            &sdk,
            "agent",
            "workReadiness",
            json!({"sessionId": &session, "target": {"kind": "run", "runId": &run_idle}}),
        )
        .await?;
        assert_eq!(
            while_closing["kind"], "pending",
            "original work lease must stay pending during normal teardown: {while_closing}"
        );
        let retired_while_pending =
            HostClient::retire_with_options(&endpoint, anchor.epoch(), false, true).await?;
        assert!(
            !retired_while_pending,
            "idle retirement must be rejected by Agent Owner while teardown is pending"
        );
        rig.controller
            .send(pid_idle, json!({"action":"release_close"}))?;
        phase(
            "idle-check worker acknowledges release_close",
            rig.controller
                .event("ACP-delayed-close-idle", "close_released"),
        )
        .await?;
        phase("idle-check worker seals after delayed close", sealed(original_idle)).await?;
        phase(
            "idle-check work readiness settles to ready after teardown",
            readiness(&sdk, &session, &run_idle),
        )
        .await?;

        // Phase 2: disconnecting sessionMcp during pending teardown awaits normal settlement
        // without poisoning subsequent MCP attaches.
        let mcp_lease = sdk
            .subscribe(
                "agent",
                "sessionMcp",
                json!({"sessionId": &session, "servers": []}),
            )
            .await?;
        assert!(
            mcp_lease.next().await?.is_some(),
            "sessionMcp must emit initial attached event"
        );
        let run_mcp = phase(
            "send delayed-close ACP run with sessionMcp attached",
            send_native(
                &sdk,
                &session,
                "ACP-delayed-close-mcp",
                "Delayed close MCP",
                true,
            ),
        )
        .await?;
        let started_mcp = phase(
            "MCP delayed-close worker is live",
            rig.controller.event("ACP-delayed-close-mcp", "ready"),
        )
        .await?;
        let pid_mcp = started_mcp["pid"].as_u64().ok_or("missing worker pid")?;
        let original_mcp = rig.resource(pid_mcp).await?;

        rig.controller.send(
            pid_mcp,
            json!({"action":"complete","promptId":started_mcp["promptId"]}),
        )?;
        phase(
            "MCP worker enters session/close",
            rig.controller
                .event("ACP-delayed-close-mcp", "close_pending"),
        )
        .await?;
        phase(
            "MCP run commits terminal completed state before worker close finishes",
            terminal_state(&sdk, &session, &run_mcp, "completed"),
        )
        .await?;

        let mcp_close = tokio::spawn(async move { mcp_lease.close().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            !mcp_close.is_finished(),
            "sessionMcp disconnect must await pending teardown settlement rather than failing or releasing early"
        );
        assert!(
            isolated::cleanup_evidence(&original_mcp)
                .await
                .map_err(|e| e.to_string())?
                .is_none(),
            "worker process must still be awaiting release_close before MCP settlement completes"
        );

        rig.controller
            .send(pid_mcp, json!({"action":"release_close"}))?;
        phase(
            "MCP worker acknowledges release_close",
            rig.controller
                .event("ACP-delayed-close-mcp", "close_released"),
        )
        .await?;
        phase("MCP worker seals after delayed close", sealed(original_mcp)).await?;
        phase(
            "sessionMcp close settles cleanly after pending teardown",
            async {
                mcp_close
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())
            },
        )
        .await?;
        phase(
            "MCP run work readiness settles to ready after teardown",
            readiness(&sdk, &session, &run_mcp),
        )
        .await?;

        let reattached = sdk
            .subscribe(
                "agent",
                "sessionMcp",
                json!({"sessionId": &session, "servers": []}),
            )
            .await?;
        assert!(
            reattached.next().await?.is_some(),
            "sessionMcp must re-attach cleanly without poisoned cleanup state"
        );
        reattached.close().await?;

        let follow_up = phase(
            "send follow-up turn on same session",
            send_native(
                &sdk,
                &session,
                "ACP-steer-after-delayed-close",
                "Follow-up after delayed close",
                true,
            ),
        )
        .await?;
        phase(
            "follow-up turn completes cleanly",
            terminal_state(&sdk, &session, &follow_up, "completed"),
        )
        .await?;
        phase(
            "follow-up work readiness settles cleanly",
            readiness(&sdk, &session, &follow_up),
        )
        .await?;

        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host cleanly", rig.hosts[0].quit(&mut anchor)).await?;

        let resolved =
            maka_event_log::root::resolve(&rig.sandbox.root).map_err(|e| e.to_string())?;
        let namespaces = RootNamespaces::for_current_account().map_err(|e| e.to_string())?;
        let log_source = maka_host_runtime::logs::Source::for_root(resolved.root_id(), &namespaces)
            .map_err(|e| e.to_string())?;
        let host_logs = std::fs::read_to_string(log_source.path()).map_err(|e| e.to_string())?;
        assert!(
            !host_logs.trim().is_empty(),
            "isolated Host must write diagnostics to {}",
            log_source.path().display()
        );
        for forbidden in [
            "Original driver finish left cleanup unconfirmed",
            "queue_cleanup_unconfirmed",
            "Original executor cleanup remained unconfirmed after teardown",
        ] {
            assert!(
                !host_logs.contains(forbidden),
                "normal delayed ACP teardown must not log {forbidden}:\n{host_logs}"
            );
        }
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_pending_teardown_with_session_mcp_unblocks_host_quit() {
    let mut rig = Rig::new().await.expect("isolated ACP Host");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = rig.start().await?;
        rig.configure(&mut anchor, &bootstrap, "antigravity")
            .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;
        let created = mutate(
            &sdk,
            "agent",
            "create",
            json!({
                "title": "External job ACP-delayed-close quit",
                "automaticTitle": false,
                "labels": [],
                "workspace": {"kind": "directory", "path": &rig.sandbox.workspace},
                "backend": {"kind": "executor", "selection": {"executor": "external", "settings": {"runtime": "antigravity", "model": "default"}}},
            }),
        )
        .await?;
        assert_eq!(created["kind"], "created", "{created}");
        let session = created["session"]["id"]
            .as_str()
            .ok_or("session id missing")?
            .to_owned();
        let changed = mutate(
            &sdk,
            "agent",
            "metadata",
            json!({
                "sessionId": &session,
                "expectedRevision": created["session"]["revision"],
                "title": created["session"]["title"],
                "labels": [],
                "permissions": {"settings": {"access": "danger_full_access", "requestPermissions": true}, "revokeGrants": false},
            }),
        )
        .await?;
        assert_eq!(changed["kind"], "committed", "{changed}");

        let mcp_lease = sdk
            .subscribe(
                "agent",
                "sessionMcp",
                json!({"sessionId": &session, "servers": []}),
            )
            .await?;
        assert!(mcp_lease.next().await?.is_some());

        let run = phase(
            "send delayed-close ACP run",
            send_native(&sdk, &session, "ACP-delayed-close", "Delayed close quit", true),
        )
        .await?;
        let started = phase(
            "delayed-close worker is live",
            rig.controller.event("ACP-delayed-close", "ready"),
        )
        .await?;
        let pid = started["pid"].as_u64().ok_or("missing worker pid")?;
        let original = rig.resource(pid).await?;

        rig.controller.send(
            pid,
            json!({"action":"complete","promptId":started["promptId"]}),
        )?;
        phase(
            "worker enters session/close",
            rig.controller.event("ACP-delayed-close", "close_pending"),
        )
        .await?;
        phase(
            "run commits terminal completed state",
            terminal_state(&sdk, &session, &run, "completed"),
        )
        .await?;

        let mcp_close = tokio::spawn(async move { mcp_lease.close().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!mcp_close.is_finished());

        // Trigger interrupting Host retirement while child is still blocked in session/close:
        // Host::drain notifies native retiring before transport drain, waking the Pending observer
        // to escalate and unblock the MCP waiter before supervisor close timeout expires.
        let endpoint = rig.endpoint.as_ref().ok_or("missing Host endpoint")?;
        let retiring =
            HostClient::retire_with_options(endpoint, anchor.epoch(), true, true).await?;
        assert!(retiring, "interrupting Host retirement must be accepted");
        let close_result = tokio::time::timeout(Duration::from_secs(1), mcp_close)
            .await
            .map_err(|_| "sessionMcp waiter did not unblock promptly on Host shutdown".to_owned())?
            .map_err(|e| e.to_string())?;
        assert!(
            close_result.is_err(),
            "sessionMcp close must not report clean confirmation when shutdown interrupts pending teardown: {close_result:?}"
        );
        assert!(
            isolated::cleanup_evidence(&original)
                .await
                .map_err(|e| e.to_string())?
                .is_none(),
            "MCP waiter must unblock before child close finishes or hits supervisor timeout"
        );

        rig.controller
            .send(pid, json!({"action":"release_close"}))?;
        phase(
            "worker acknowledges release_close after shutdown unblocked MCP waiter",
            rig.controller.event("ACP-delayed-close", "close_released"),
        )
        .await?;
        phase("worker seals after delayed close", sealed(original)).await?;
        let _ = sdk.close().await;
        rig.clients.pop();
        let _ = anchor.close().await;
        let host_status = phase("Host exits on its own after shutdown", rig.hosts[0].wait_exit())
            .await?;
        assert!(
            host_status.code().is_some(),
            "Host must exit cleanly on its own rather than requiring SIGKILL: {host_status}"
        );
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => panic!("{error}; cleanup={cleanup:?}"),
        Ok(Ok(())) => assert!(cleanup.is_empty(), "{cleanup:?}"),
    }
}

enum BridgeCut {
    Bound,
    Pair,
    NestedPair,
    LocalReturned,
    ChildAdmitted,
    #[cfg(unix)]
    ChildStarted,
    WaitAdmitted,
    WaitInterrupted,
    CleanupConfirmed,
}

async fn bridge_cut(rig: &Rig, run: &Value, cut: BridgeCut) -> Result<()> {
    let path = rig.sandbox.root.join("runtime-rust.sqlite");
    let run = run.as_str().unwrap().to_owned();
    let cleanup = matches!(cut, BridgeCut::CleanupConfirmed);
    #[cfg(unix)]
    let child = matches!(
        cut,
        BridgeCut::ChildAdmitted | BridgeCut::ChildStarted | BridgeCut::NestedPair
    );
    #[cfg(not(unix))]
    let child = matches!(cut, BridgeCut::ChildAdmitted | BridgeCut::NestedPair);
    let local = matches!(cut, BridgeCut::LocalReturned);
    let count = if matches!(cut, BridgeCut::Pair | BridgeCut::NestedPair) {
        2
    } else {
        1
    };
    let wait = matches!(cut, BridgeCut::WaitAdmitted | BridgeCut::WaitInterrupted);
    let status = if matches!(cut, BridgeCut::WaitInterrupted) {
        "interrupted"
    } else {
        "running"
    };
    loop {
        let path = path.clone();
        let run = run.clone();
        let reached = tokio::task::spawn_blocking(move || {
            let db = rusqlite::Connection::open_with_flags(
                path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            if cleanup {
                return db.query_row(
                    "SELECT json_extract(external,'$.cleanup.kind')='confirmed' FROM agent_runs WHERE run=?",
                    [run],
                    |r| r.get::<_,bool>(0),
                );
            }
            maka_event_log::content::register_sql_functions(&db)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            db.query_row(
                "SELECT count(DISTINCT c.cell)=?5 AND count(DISTINCT e.operation)=?5
                    AND (?3=0 OR max(EXISTS (
                        SELECT 1 FROM json_each(maka_content_text(c.body,c.body_encoding),'$.children')
                        WHERE json_extract(value,'$.admitted')=1 AND json_extract(value,'$.reply') IS NULL))=1)
                    AND (?6=0 OR max(EXISTS (
                        SELECT 1 FROM json_each(maka_content_text(c.body,c.body_encoding),'$.children')
                        WHERE json_extract(value,'$.name')='todo_read'
                        AND json_extract(value,'$.localResult') IS NOT NULL))=1)
                    FROM agent_cells c JOIN agent_external_effects e ON e.run=c.run
                    JOIN agent_runs r ON r.run=c.run
                    WHERE c.run=?1 AND e.pending=1 AND json_extract(e.body,'$.admitted')=1
                    AND json_extract(e.body,'$.returned') IS NULL
                    AND json_extract(e.body,'$.missingReturn') IS NULL
                    AND json_extract(r.external,'$.cleanup.kind')='unconfirmed'
                    AND json_extract(maka_content_text(c.body,c.body_encoding),'$.vm') IS NOT NULL
                    AND json_extract(maka_content_text(c.body,c.body_encoding),'$.status.kind')=?2
                    AND (?4=0 OR (SELECT count(*) FROM agent_external_effects WHERE run=?1)=2)",
                rusqlite::params![run,status,child,wait,count,local],
                |r| r.get::<_,bool>(0),
            )
        }).await.map_err(|e|e.to_string())?.map_err(|e|e.to_string())?;
        if reached {
            #[cfg(unix)]
            let child_started_ok = !matches!(cut, BridgeCut::ChildStarted)
                || tokio::fs::try_exists(rig.sandbox.workspace.join("nested-shell-started"))
                    .await
                    .map_err(|e| e.to_string())?;
            #[cfg(not(unix))]
            let child_started_ok = true;
            if child_started_ok {
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildGap {
    Service,
    Local,
    MissingService,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PairState {
    Active,
    Stopped,
    FailedAfterStop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Startup {
    AdmittedChild(ChildGap),
    MixedPair(PairState),
    FailedBound(Option<ChildGap>),
    AdmittedOnly,
    Active,
    Stopped,
    Failed,
    FailedThenCleaned,
}

impl Startup {
    fn child_gap(self) -> Option<ChildGap> {
        match self {
            Self::AdmittedChild(gap) => Some(gap),
            Self::MixedPair(_) => Some(ChildGap::Service),
            Self::FailedBound(gap) => gap,
            _ => None,
        }
    }

    fn historical(self) -> bool {
        matches!(
            self,
            Self::Failed
                | Self::FailedThenCleaned
                | Self::FailedBound(_)
                | Self::MixedPair(PairState::FailedAfterStop)
        )
    }

    fn stopped(self) -> bool {
        matches!(
            self,
            Self::Stopped | Self::MixedPair(PairState::Stopped | PairState::FailedAfterStop)
        )
    }

    fn cleanup_before_restart(self) -> bool {
        matches!(
            self,
            Self::AdmittedOnly | Self::FailedThenCleaned | Self::MixedPair(PairState::Stopped)
        )
    }
}

fn failed_bridge(cell: maka_agent_facts::cells::CellId, at: UnixMillis) -> Vec<Change> {
    vec![
        Change::new(
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::CodeCellRecoveryUnavailable {
                    cell: cell.to_string(),
                },
            },
            at,
        ),
        Change::new(
            Fact::RunTerminated {
                terminal: maka_agent_facts::durable::Terminal::Failed,
                diagnostic: Some(
                    "Could not recover the result of the original code execution.".into(),
                ),
            },
            at,
        ),
    ]
}

async fn append_bridge_fixture(
    rig: &Rig,
    run: &Value,
    startup: Startup,
    deployment: DeploymentRef,
) -> Result<()> {
    use maka_agent_facts::{
        cells::{CellEvent, CellOwner},
        durable::{SCHEMA_VERSION, StopRequester},
        executor::TaskDescriptor,
        external_effects::{ExternalEffectEvent, ExternalEffectKey},
    };
    use maka_agent_state::ContentBlob;
    let root = rig.sandbox.root.clone();
    let owner = tokio::task::spawn_blocking(move || {
        RootOwner::open(&root, &RootNamespaces::for_current_account()?)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let store =
        maka_transport::open_store(Arc::new(owner), &maka_product_native::root_migrations())
            .await
            .map_err(|e| e.to_string())?;
    let data = store.data_writer().unwrap();
    let state = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    let run: RunId = serde_json::from_value(run.clone()).unwrap();
    let view = state.frontier(run).await.unwrap();
    let at = UnixMillis(jiff::Timestamp::now().as_millisecond());
    let task = view.external.as_ref().unwrap();
    let stop = || {
        Change::new(
            Fact::StopRequested {
                diagnostic: "stop during startup".into(),
                requester: StopRequester::User,
            },
            at,
        )
    };
    let cleanup = || {
        Change::new(
            Fact::ExternalTaskCleanupObserved {
                task: task.task,
                cleanup: OperationCleanup::Confirmed,
            },
            at,
        )
    };
    if !view.cells.is_empty() {
        let first = view.cells.values().next().unwrap();
        let cell = first.id;
        let operation = Uuid::new_v4();
        let mut contents = Vec::new();
        let mut changes = Vec::new();
        if let Some(gap) = startup.child_gap() {
            let (name, semantics, input) = if gap == ChildGap::Local {
                let original = first.children.values().next().unwrap();
                assert_eq!(original.name, "todo_read");
                assert!(original.known_success());
                (
                    original.name.clone(),
                    original.semantics,
                    original.input.clone(),
                )
            } else {
                assert!(view.cells.values().all(|c| c.children.is_empty()));
                let input = ContentBlob::json(
                    &json!({"command":"sleep 30","title":"Hold child","login":false}),
                )
                .unwrap();
                let reference = input.reference().clone();
                contents.push(input);
                (
                    "Shell".into(),
                    maka_agent_facts::tools::ToolSemantics::ExclusiveStep,
                    reference,
                )
            };
            let selection: Value = serde_json::from_slice(
                &state
                    .content(run, view.spec.tool_selection.clone())
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(
                selection["definitions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["name"] == name)
            );
            assert_eq!(
                selection["services"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s["selection"]["name"] == name),
                gap != ChildGap::Local
            );
            let events = [
                CellEvent::ChildPrepared {
                    cell,
                    operation,
                    name,
                    semantics,
                    input,
                    resources: vec![],
                },
                CellEvent::ChildDisplayRecorded {
                    cell,
                    operation,
                    display: Default::default(),
                },
                CellEvent::ChildAdmitted { cell, operation },
            ];
            changes.extend(
                events
                    .into_iter()
                    .map(|event| Change::new(Fact::Cell { event }, at)),
            );
        }
        if matches!(startup, Startup::MixedPair(_)) {
            use maka_agent_facts::cells::{CellObservation, SessionPublication};
            let second = view.cells.values().nth(1).unwrap().id;
            let result = ContentBlob::json(&CellObservation::Completed {
                cell_id: second,
                content: vec![],
                result: json!({"ok":true, "value":42, "toolCalls":[]}),
            })
            .unwrap();
            let value = ContentBlob::json(&42).unwrap();
            let event = CellEvent::Completed {
                cell: second,
                result: result.reference().clone(),
                publication: SessionPublication {
                    values: [("answer".into(), value.reference().clone())].into(),
                    loaded_tools: Some(["todo_read".into()].into()),
                },
            };
            changes.push(Change::new(Fact::Cell { event }, at));
            contents.extend([result, value]);
            if startup.stopped() {
                changes.push(stop());
            }
            if startup.cleanup_before_restart() {
                changes.push(cleanup());
            }
        }
        if startup.historical() {
            changes.extend(failed_bridge(cell, at));
        }
        let claim = state.claim(run).await.unwrap();
        state
            .append(&claim, (&view).into(), changes, contents)
            .await
            .unwrap();
        drop(claim);
        drop(state);
        if startup.child_gap() == Some(ChildGap::MissingService) {
            let loaded = store
                .load_application_at(&deployment)
                .await
                .unwrap()
                .unwrap();
            let (mut source, packages, plan, _) = loaded.into_parts();
            let agent = plan
                .instances()
                .values()
                .find(|i| i.path == ["agent"])
                .unwrap();
            let mut tools = agent.configuration["tools"].as_array().unwrap().clone();
            let shell = tools.iter().position(|t| t["name"] == "Shell").unwrap();
            tools.remove(shell);
            source
                .input
                .configure(
                    &agent.path,
                    vec![ConfigurationField {
                        path: vec!["tools".into()],
                        value: Some(Value::Array(tools)),
                    }],
                )
                .unwrap();
            store
                .commit_application(
                    deployment.deployment,
                    deployment.revision,
                    source.input,
                    source.remote_exports,
                    packages,
                )
                .await
                .unwrap();
        }
        return store.shutdown().await.map_err(|e| e.to_string());
    }
    let binding: TaskDescriptor<Value> = serde_json::from_slice(
        &state
            .content(run, task.binding.clone().unwrap())
            .await
            .unwrap(),
    )
    .unwrap();
    let key = ExternalEffectKey {
        task: task.task,
        operation: Uuid::new_v4(),
    };
    let owner = CellOwner::External { run, key };
    let cell = owner.cell_id().unwrap();
    let source = ContentBlob::new(b"text(1)".to_vec());
    let definition = ContentBlob::json(
        &json!({"name":"exec","description":"exec","inputSchema":{"type":"object"}}),
    )
    .unwrap();
    let descriptor = ContentBlob::json(&json!({
        "schemaVersion":SCHEMA_VERSION, "protocol":"maka.external-host-effect",
        "execution":{"sessionId":view.spec.session_id,"runId":run,"turnId":view.spec.turn_id},
        "key":key,
        "origin":{"kind":"external","task":task.task,"operation":key.operation,
            "package_id":binding.source.package_id,"entry_id":binding.source.entry_id,"activation":binding.source.activation},
        "operationId":format!("external:{}:{}",task.task,key.operation),
        "name":"exec","input":{"code":"text(1)"},"definitionRef":definition.reference(),
        "catalogDigest":view.spec.tool_selection.digest,"resources":[]
    })).unwrap();
    let mut changes = vec![
        ExternalEffectEvent::Prepared {
            key,
            descriptor: descriptor.reference().clone(),
        },
        ExternalEffectEvent::DisplayRecorded {
            key,
            display: Default::default(),
        },
        ExternalEffectEvent::Admitted {
            key,
            approval: None,
        },
    ]
    .into_iter()
    .map(|event| Change::new(Fact::ExternalEffect { event }, at))
    .collect::<Vec<_>>();
    if startup != Startup::AdmittedOnly {
        changes.push(Change {
            id: cell.started_fact_id(),
            at,
            fact: Fact::Cell {
                event: CellEvent::Started {
                    cell,
                    owner,
                    source: source.reference().clone(),
                },
            },
        });
    }
    if startup == Startup::Failed {
        changes.push(Change::new(
            Fact::ExternalTaskClosed {
                task: task.task,
                outcome: maka_agent_facts::durable::Terminal::Failed,
                diagnostic: Some("Original bridge closed".into()),
                final_message: None,
            },
            at,
        ));
    }
    if startup.stopped() {
        changes.push(stop());
    }
    if matches!(startup, Startup::Failed | Startup::FailedThenCleaned) {
        changes.extend(failed_bridge(cell, at));
    }
    let claim = state.claim(run).await.unwrap();
    state
        .append(
            &claim,
            (&view).into(),
            changes,
            vec![source, definition, descriptor],
        )
        .await
        .unwrap();
    drop(claim);
    if startup.cleanup_before_restart() {
        state.observe(run, vec![cleanup()], vec![]).await.unwrap();
    }
    if matches!(startup, Startup::Failed | Startup::FailedThenCleaned) {
        assert!(state.frontier(run).await.unwrap().blocks_followup());
    }
    drop(state);
    store.shutdown().await.map_err(|e| e.to_string())
}

fn check_bound_cells(
    path: &Path,
    facts: &[Value],
    lost: usize,
    end: usize,
    startup: Startup,
    pair: bool,
) {
    use maka_agent_facts::cells::CellInterruption;
    use maka_process::lifetime::{self, ProcessIdentity, ProcessObservation};

    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let read = |reference: &Value| {
        maka_event_log::content::read(&db, reference["digest"].as_str().unwrap())
            .unwrap()
            .unwrap()
    };
    let events = |kind: &'static str| {
        facts
            .iter()
            .map(|f| &f["event"])
            .filter(move |e| e["kind"] == kind)
    };
    let bound: std::collections::BTreeMap<_, _> = events("vm_bound")
        .map(|e| (e["cell"].as_str().unwrap(), &e["binding"]["descriptor"]))
        .collect();
    assert_eq!(bound.len(), if pair { 2 } else { 1 });
    let child = events("child_admitted").next_back();
    if pair && startup.child_gap().is_some() {
        assert_eq!(child.unwrap()["cell"], *bound.keys().next().unwrap());
    }
    for (cell, descriptor) in bound {
        let binding: Value = serde_json::from_slice(&read(descriptor)).unwrap();
        let process: ProcessIdentity = serde_json::from_value(binding["process"].clone()).unwrap();
        assert!(matches!(
            lifetime::observe(&process).unwrap(),
            ProcessObservation::Gone(_)
        ));
        assert_eq!(
            events("return_unavailable")
                .filter(|e| e["cell"] == cell)
                .count(),
            1
        );
        if matches!(startup, Startup::MixedPair(_)) && child.unwrap()["cell"] != cell {
            let one = |kind| {
                let mut matching = events(kind);
                let event = matching.next().unwrap();
                assert_eq!(event["cell"], cell);
                assert!(matching.next().is_none(), "duplicate {kind}");
                event
            };
            let draft = one("completed");
            if startup.stopped() {
                for kind in [
                    "result_accepted",
                    "session_value_published",
                    "loaded_tools_published",
                ] {
                    assert!(
                        events(kind).next().is_none(),
                        "unexpected {kind} after Stop"
                    );
                }
                continue;
            }
            let accepted = one("result_accepted");
            let value = one("session_value_published");
            let tools = one("loaded_tools_published");
            assert_eq!(value["key"], "answer");
            assert_eq!(value["value"], draft["publication"]["values"]["answer"]);
            assert_eq!(read(&value["value"]), b"42");
            assert_eq!(tools["names"], json!(["todo_read"]));
            let interrupted = facts
                .iter()
                .position(|f| f["event"]["kind"] == "interrupted")
                .unwrap();
            for event in [accepted, value, tools] {
                assert!(
                    facts[interrupted + 1..end.min(lost)]
                        .iter()
                        .any(|f| f["event"] == *event)
                );
            }
            continue;
        }
        let closed = facts
            .iter()
            .position(|f| f["event"]["cell"] == cell && f["event"]["kind"] == "interrupted")
            .unwrap();
        assert!(closed < lost);
        assert_eq!(closed < end, !startup.historical());
        let report: CellInterruption =
            serde_json::from_slice(&read(&facts[closed]["event"]["report"])).unwrap();
        assert_eq!(report.cell.to_string(), cell);
        assert!(
            report.diagnostic.contains(&format!("{process:?}")),
            "{report:?}"
        );
        if let Some(admitted) = child.filter(|e| e["cell"] == cell) {
            let operation: Uuid = serde_json::from_value(admitted["operation"].clone()).unwrap();
            let original = &report.children[&operation];
            assert!(original.admitted && !original.known(), "{original:?}");
        } else {
            assert!(report.children.is_empty());
        }
    }
}

async fn lost_bridge_case(label: &str, startup: Startup) {
    let codex = matches!(label, "lost-wait" | "C");
    let unbound = matches!(label, "ACP-original" | "C");
    let automatic = startup == Startup::AdmittedOnly;
    let pair = matches!(label, "ACP-pair" | "ACP-nested-pair");
    let historical = startup.historical();
    let runtime = if codex { "codex" } else { "antigravity" };
    configured_case(runtime, label, async |rig, _, sdk, deployment| {
        let (session, run) = launch(
            &sdk,
            &rig.sandbox.workspace,
            label,
            "Lost MCP return",
            label != "C",
            runtime,
        )
        .await?;
        let original = rig.controller.event(label, "ready").await?;
        let pid = original["pid"].as_u64().unwrap();
        let resource = rig.resource(pid).await?;
        match label {
            "ACP-original" | "C" => {
                checkpoint(&sdk, &session, &run, &original["checkpoint"]).await?;
            }
            "ACP-nested-pair" => bridge_cut(rig, &run, BridgeCut::NestedPair).await?,
            "ACP-pair" => bridge_cut(rig, &run, BridgeCut::Pair).await?,
            "ACP-local" => bridge_cut(rig, &run, BridgeCut::LocalReturned).await?,
            "ACP-bound" => bridge_cut(rig, &run, BridgeCut::Bound).await?,
            "ACP-nested" => bridge_cut(rig, &run, BridgeCut::ChildAdmitted).await?,
            "lost-wait" => bridge_cut(rig, &run, BridgeCut::WaitAdmitted).await?,
            _ => unreachable!(),
        }
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].sigkill().await?;
        if startup.cleanup_before_restart() {
            rig.transcript(pid).await?;
        }
        if automatic {
            tokio::fs::write(rig.sandbox.workspace.join("hold-acp-prompt"), b"")
                .await
                .map_err(|e| e.to_string())?;
        }
        let child_gap = startup.child_gap().is_some();
        let child = matches!(label, "ACP-nested" | "ACP-nested-pair") || child_gap;
        if unbound || child_gap || historical {
            append_bridge_fixture(rig, &run, startup, deployment).await?;
        }
        let before = rig.inspect(&session, &run).await?;
        assert_eq!(
            before
                .iter()
                .any(|f| f["kind"] == "external_task_cleanup_observed"
                    && f["cleanup"]["kind"] == "confirmed"),
            startup.cleanup_before_restart()
        );
        assert_eq!(
            before.iter().any(|f| f["kind"] == "stop_requested"),
            startup.stopped()
        );
        assert_eq!(
            before.iter().any(|f| f["kind"] == "run_terminated"),
            historical
        );
        assert_eq!(
            before
                .iter()
                .any(|f| f["kind"] == "cell" && f["event"]["kind"] == "started"),
            !automatic
        );
        assert_eq!(
            before.iter().any(|f| f["kind"] == "external_task_closed"),
            startup == Startup::Failed
        );
        assert_eq!(
            before
                .iter()
                .any(|f| f["kind"] == "cell" && f["event"]["kind"] == "vm_bound"),
            !unbound
        );
        assert_eq!(
            before
                .iter()
                .any(|f| f["kind"] == "cell" && f["event"]["kind"] == "child_admitted"),
            child
        );
        assert!(
            !before
                .iter()
                .any(|f| f["kind"] == "cell" && f["event"]["kind"] == "interrupted")
        );
        let (mut reopened, recovery) = rig.start().await?;
        if codex {
            if historical {
                let rejected = mutate(
                    &recovery,
                    "agent",
                    "send",
                    json!({
                        "sessionId": session, "message":"too early", "delivery":"queue"
                    }),
                )
                .await?;
                assert_eq!(
                    rejected["reason"], "original_operation_unsettled",
                    "{rejected}"
                );
            } else {
                bridge_cut(rig, &run, BridgeCut::WaitInterrupted).await?;
            }
            assert!(
                isolated::cleanup_evidence(&resource)
                    .await
                    .map_err(|e| e.to_string())?
                    .is_none()
            );
            rig.controller.send(
                pid,
                json!({"action":"root_reaped","pid":rig.root_pid.unwrap()}),
            )?;
        }
        terminal_state(
            &recovery,
            &session,
            &run,
            if startup.stopped() && !historical {
                "cancelled"
            } else {
                "failed"
            },
        )
        .await?;
        bridge_cut(rig, &run, BridgeCut::CleanupConfirmed).await?;
        if startup.child_gap() == Some(ChildGap::MissingService) {
            let rejected = mutate(
                &recovery,
                "agent",
                "send",
                json!({
                    "sessionId": session, "message":"still blocked", "delivery":"queue"
                }),
            )
            .await?;
            assert_eq!(
                rejected["reason"], "original_operation_unsettled",
                "{rejected}"
            );
            let rev = session_revision(&recovery, &session).await?;
            let blocked_remove = mutate(
                &recovery,
                "agent",
                "changeSession",
                json!({ "sessionId": session, "expectedRevision": rev, "action": "remove" }),
            )
            .await?;
            assert_eq!(blocked_remove["kind"], "rejected", "{blocked_remove}");
            assert_eq!(blocked_remove["reason"], "busy", "{blocked_remove}");
            recovery.close().await?;
            rig.clients.pop();
            rig.hosts[1].quit(&mut reopened).await?;
            let facts = rig.inspect(&session, &run).await?;
            assert!(
                facts
                    .iter()
                    .any(|f| f["reason"]["kind"] == "code_cell_recovery_unavailable")
            );
            assert!(!facts.iter().any(|f| matches!(
                f["event"]["kind"].as_str(),
                Some("interrupted" | "return_unavailable")
            )));
            return Ok(());
        }
        let label_next = if automatic {
            "ACP-peer"
        } else if codex {
            "B"
        } else {
            "ACP-wake"
        };
        let (followup, next) = if automatic {
            let prompt = rig.controller.event(label_next, "ready").await?;
            let message = json!(format!("m_recover-external-{}", run.as_str().unwrap()));
            (delivered_run(&recovery, &session, &message).await?, prompt)
        } else {
            let sent = send_native(&recovery, &session, label_next, "Follow-up", false).await?;
            (sent, rig.controller.event(label_next, "ready").await?)
        };
        assert_ne!(followup, run);
        let text = next["text"].as_str().unwrap();
        assert!(
            text.contains("outcome_unknown") && text.contains("Do not repeat them"),
            "{text}"
        );
        if label == "lost-wait" {
            assert!(text.contains(original["cell_id"].as_str().unwrap()));
        }
        if child {
            let name = if startup.child_gap() == Some(ChildGap::Local) {
                "todo_read"
            } else {
                "Shell"
            };
            assert!(text.contains(name), "{text}");
        }
        if matches!(startup, Startup::MixedPair(_)) {
            assert!(text.contains("cell_completed"), "{text}");
        }
        if automatic {
            assert_eq!(next["thread"], original["thread"]);
        }
        if codex || automatic {
            rig.controller.send(
                next["pid"].as_u64().unwrap(),
                json!({"action":"complete","promptId":next["promptId"]}),
            )?;
        }
        terminal_state(&recovery, &session, &followup, "completed").await?;
        recovery.close().await?;
        rig.clients.pop();
        rig.hosts[1].quit(&mut reopened).await?;
        let facts = rig.inspect(&session, &run).await?;
        let proof = facts
            .iter()
            .position(|f| {
                f["kind"] == "external_task_cleanup_observed" && f["cleanup"]["kind"] == "confirmed"
            })
            .unwrap();
        let lost = facts
            .iter()
            .position(|f| {
                f["kind"] == "external_effect" && f["event"]["kind"] == "return_unavailable"
            })
            .unwrap();
        let end = facts
            .iter()
            .position(|f| f["kind"] == "run_terminated")
            .unwrap();
        assert_eq!(&facts[..before.len()], before);
        assert_eq!(
            facts
                .iter()
                .filter(|f| f["kind"] == "run_terminated")
                .count(),
            1
        );
        assert_eq!(
            facts
                .iter()
                .filter(|f| f["event"]["kind"] == "return_unavailable")
                .count(),
            if pair { 2 } else { 1 }
        );
        if child_gap {
            let admission = before
                .iter()
                .rfind(|f| f["event"]["kind"] == "child_admitted")
                .unwrap();
            let operation = &admission["event"]["operation"];
            assert!(text.contains(operation.as_str().unwrap()), "{text}");
            assert!(!facts[before.len()..].iter().any(|f| {
                let event = &f["event"];
                event["operation"] == *operation
                    || matches!(
                        event["kind"].as_str(),
                        Some(
                            "child_prepared"
                                | "child_admitted"
                                | "child_bound"
                                | "child_observed"
                                | "child_rejected"
                                | "child_result_recorded"
                                | "local_child_returned"
                        )
                    )
            }));
        }
        assert!(proof < lost);
        if historical {
            assert!(end < proof);
        } else {
            assert!(
                lost < end || end < proof,
                "proof={proof} lost={lost} end={end}"
            );
        }
        assert_eq!(
            facts.iter().any(|f| f["kind"] == "cell"
                && (f["event"]["kind"] == "interrupted"
                    || (matches!(startup, Startup::MixedPair(_))
                        && f["event"]["kind"] == "completed"))
                && f["event"]["cell"] == facts[lost]["event"]["cell"]),
            !automatic
        );
        let events = rig.controller.events();
        let jobs: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "ready")
            .map(|e| e["job"].as_str().unwrap())
            .collect();
        assert_eq!(jobs, [label, label_next]);
        assert!(!events.iter().any(|e| e["kind"] == "failure"), "{events:?}");
        if !unbound && (pair || child_gap || historical) {
            let path = rig.sandbox.root.join("runtime-rust.sqlite");
            tokio::task::spawn_blocking(move || {
                check_bound_cells(&path, &facts, lost, end, startup, pair)
            })
            .await
            .unwrap();
        }
        Ok(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_preserves_eligible_antigravity_notification() {
    lost_bridge_case("ACP-original", Startup::AdmittedOnly).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_before_vm_binding() {
    lost_bridge_case("ACP-original", Startup::Active).await;
    lost_bridge_case("ACP-original", Startup::Stopped).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_with_admitted_child() {
    lost_bridge_case("ACP-nested", Startup::Active).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_after_child_admission_before_caller_intent() {
    lost_bridge_case("ACP-bound", Startup::AdmittedChild(ChildGap::Service)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_with_bound_vm() {
    lost_bridge_case("ACP-bound", Startup::Active).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_codex_wait_requires_original_cleanup() {
    lost_bridge_case("lost-wait", Startup::Active).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_repairs_failed_run_after_late_cleanup() {
    lost_bridge_case("ACP-original", Startup::FailedThenCleaned).await;
    lost_bridge_case("C", Startup::Failed).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_observes_both_bound_cells_before_failure() {
    lost_bridge_case("ACP-pair", Startup::AdmittedChild(ChildGap::Service)).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_with_concurrent_exec_and_nested_shell() {
    lost_bridge_case("ACP-nested-pair", Startup::Active).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_retains_unknown_local_child() {
    lost_bridge_case("ACP-local", Startup::AdmittedChild(ChildGap::Local)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_rejects_missing_native_service() {
    lost_bridge_case(
        "ACP-bound",
        Startup::AdmittedChild(ChildGap::MissingService),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_repairs_failed_bound_cell() {
    lost_bridge_case("ACP-bound", Startup::FailedBound(None)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_accepts_completed_peer_before_recovery_failure() {
    lost_bridge_case("ACP-pair", Startup::MixedPair(PairState::Active)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_settles_stopped_pair_without_publishing_draft() {
    lost_bridge_case("ACP-pair", Startup::MixedPair(PairState::Stopped)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_repairs_failed_stopped_pair_without_publishing_draft() {
    lost_bridge_case("ACP-pair", Startup::MixedPair(PairState::FailedAfterStop)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_repairs_failed_run_with_local_child() {
    lost_bridge_case("ACP-local", Startup::FailedBound(Some(ChildGap::Local))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_repairs_failed_run_before_caller_intent() {
    lost_bridge_case("ACP-bound", Startup::FailedBound(Some(ChildGap::Service))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_rejects_service_drift_in_failed_run() {
    lost_bridge_case(
        "ACP-bound",
        Startup::FailedBound(Some(ChildGap::MissingService)),
    )
    .await;
}

async fn session_revision(client: &Client, session: &str) -> Result<u64> {
    let read = query(
        client,
        "agent",
        "sessionRead",
        json!({ "sessionId": session }),
    )
    .await?;
    read["session"]["revision"]
        .as_u64()
        .ok_or_else(|| format!("missing session revision: {read}"))
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_bridge_sessions_can_be_archived_and_removed() {
    configured_case("antigravity", "ACP-bound", async |rig, _, sdk, _| {
        let (session, run) = launch(
            &sdk,
            &rig.sandbox.workspace,
            "ACP-bound",
            "Lost MCP return before delete",
            true,
            "antigravity",
        )
        .await?;
        let original = rig.controller.event("ACP-bound", "ready").await?;
        let _ = rig.resource(original["pid"].as_u64().unwrap()).await?;
        bridge_cut(rig, &run, BridgeCut::Bound).await?;
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].sigkill().await?;

        let (mut reopened, recovery) = rig.start().await?;
        terminal_state(&recovery, &session, &run, "failed").await?;
        bridge_cut(rig, &run, BridgeCut::CleanupConfirmed).await?;

        let followup = send_native(&recovery, &session, "ACP-wake", "Follow-up", false).await?;
        let wake = rig.controller.event("ACP-wake", "ready").await?;
        let _ = rig.resource(wake["pid"].as_u64().unwrap()).await?;
        terminal_state(&recovery, &session, &followup, "completed").await?;

        let rev = session_revision(&recovery, &session).await?;
        let archived = mutate(
            &recovery,
            "agent",
            "changeSession",
            json!({ "sessionId": session, "expectedRevision": rev, "action": "archive" }),
        )
        .await?;
        assert_eq!(archived["kind"], "changed", "{archived}");
        assert_eq!(archived["session"]["archived"], true, "{archived}");

        let rev = archived["session"]["revision"].as_u64().unwrap();
        let removed = mutate(
            &recovery,
            "agent",
            "changeSession",
            json!({ "sessionId": session, "expectedRevision": rev, "action": "remove" }),
        )
        .await?;
        assert_eq!(removed["kind"], "removed", "{removed}");

        recovery.close().await?;
        rig.clients.pop();
        rig.hosts[1].quit(&mut reopened).await?;
        Ok(())
    })
    .await;

    configured_case("antigravity", "ACP-nested", async |rig, _, sdk, _| {
        let (session, run) = launch(
            &sdk,
            &rig.sandbox.workspace,
            "ACP-nested",
            "Lost MCP return with unconfirmed bound child stays busy",
            true,
            "antigravity",
        )
        .await?;
        let original = rig.controller.event("ACP-nested", "ready").await?;
        let _ = rig.resource(original["pid"].as_u64().unwrap()).await?;
        bridge_cut(rig, &run, BridgeCut::ChildStarted).await?;
        sdk.close().await?;
        rig.clients.pop();
        rig.hosts[0].sigkill().await?;

        let (mut reopened, recovery) = rig.start().await?;
        terminal_state(&recovery, &session, &run, "failed").await?;
        bridge_cut(rig, &run, BridgeCut::CleanupConfirmed).await?;

        let followup = send_native(&recovery, &session, "ACP-wake", "Follow-up", false).await?;
        let wake = rig.controller.event("ACP-wake", "ready").await?;
        let _ = rig.resource(wake["pid"].as_u64().unwrap()).await?;
        terminal_state(&recovery, &session, &followup, "completed").await?;

        let rev = session_revision(&recovery, &session).await?;
        for action in ["archive", "remove"] {
            let rejected = mutate(
                &recovery,
                "agent",
                "changeSession",
                json!({ "sessionId": session, "expectedRevision": rev, "action": action }),
            )
            .await?;
            assert_eq!(rejected["kind"], "rejected", "{action}: {rejected}");
            assert_eq!(rejected["reason"], "busy", "{action}: {rejected}");
        }

        recovery.close().await?;
        rig.clients.pop();
        rig.hosts[1].quit(&mut reopened).await?;
        Ok(())
    })
    .await;

    configured_case(
        "antigravity",
        "ACP-original",
        async |rig, _, sdk, deployment| {
            let (session, run) = launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-original",
                "Historical lost bridge direct delete",
                true,
                "antigravity",
            )
            .await?;
            let original = rig.controller.event("ACP-original", "ready").await?;
            let pid = original["pid"].as_u64().unwrap();
            checkpoint(&sdk, &session, &run, &original["checkpoint"]).await?;
            sdk.close().await?;
            rig.clients.pop();
            rig.hosts[0].sigkill().await?;
            rig.transcript(pid).await?;
            append_bridge_fixture(rig, &run, Startup::FailedThenCleaned, deployment).await?;

            let (mut reopened, recovery) = rig.start().await?;
            terminal_state(&recovery, &session, &run, "failed").await?;
            bridge_cut(rig, &run, BridgeCut::CleanupConfirmed).await?;

            let rev = session_revision(&recovery, &session).await?;
            let removed = mutate(
                &recovery,
                "agent",
                "changeSession",
                json!({ "sessionId": session, "expectedRevision": rev, "action": "remove" }),
            )
            .await?;
            assert_eq!(removed["kind"], "removed", "{removed}");

            recovery.close().await?;
            rig.clients.pop();
            rig.hosts[1].quit(&mut reopened).await?;
            Ok(())
        },
    )
    .await;

    configured_case(
        "antigravity",
        "ACP-original",
        async |rig, _, sdk, deployment| {
            let (session, run) = launch(
                &sdk,
                &rig.sandbox.workspace,
                "ACP-original",
                "Historical lost bridge direct fork",
                true,
                "antigravity",
            )
            .await?;
            let original = rig.controller.event("ACP-original", "ready").await?;
            let pid = original["pid"].as_u64().unwrap();
            checkpoint(&sdk, &session, &run, &original["checkpoint"]).await?;
            sdk.close().await?;
            rig.clients.pop();
            rig.hosts[0].sigkill().await?;
            rig.transcript(pid).await?;
            append_bridge_fixture(rig, &run, Startup::FailedThenCleaned, deployment).await?;

            let (mut reopened, recovery) = rig.start().await?;
            terminal_state(&recovery, &session, &run, "failed").await?;
            bridge_cut(rig, &run, BridgeCut::CleanupConfirmed).await?;

            let rev = session_revision(&recovery, &session).await?;
            let forked = mutate(
                &recovery,
                "agent",
                "fork",
                json!({
                    "sessionId": session,
                    "expectedRevision": rev,
                    "position": { "kind": "end" },
                    "title": "Forked historical lost bridge",
                    "labels": [],
                }),
            )
            .await?;
            assert_eq!(forked["kind"], "forked", "{forked}");

            recovery.close().await?;
            rig.clients.pop();
            rig.hosts[1].quit(&mut reopened).await?;
            Ok(())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_paginates_oversized_canonical_history_via_mcp_read_resource() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        phase(
            "enable Antigravity ACP",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        // Seed > 72 KiB of canonical history so it exceeds both the 32 KiB inline
        // threshold and a single 64 KiB Code Mode Read page.
        let created = mutate(
            &sdk,
            "agent",
            "create",
            json!({
                "title": "Antigravity oversized history",
                "automaticTitle": false,
                "labels": [],
                "workspace": { "kind": "directory", "path": rig.sandbox.workspace },
                "backend": {
                    "kind": "executor",
                    "selection": {
                        "executor": "external",
                        "settings": { "runtime": "antigravity", "model": "default" }
                    }
                }
            }),
        )
        .await?;
        assert_eq!(created["kind"], "created", "{created}");
        let session = created["session"]["id"].as_str().unwrap().to_owned();

        // Two ~38 KiB turns stay under the test controller's 64 KiB line limit while
        // producing > 76 KiB of canonical history (exceeding both the 32 KiB inline
        // threshold and a single 64 KiB Code Mode Read page).
        for (label, start_marker, end_marker) in [
            ("ACP-history-seed-1", "HISTORY_START_MARKER", ""),
            ("ACP-history-seed-2", "", "HISTORY_END_MARKER"),
        ] {
            let seed_message = format!(
                "{start_marker}\n{}\n{end_marker}\nMAKA_EXTERNAL_CASE {}",
                "oversized-canonical-history-line-0123456789\n".repeat(860),
                json!({ "label": label })
            );
            let seed_sent = mutate(
                &sdk,
                "agent",
                "send",
                json!({ "sessionId": session, "message": seed_message, "delivery": "queue" }),
            )
            .await?;
            assert_eq!(seed_sent["kind"], "queued", "{seed_sent}");
            let seed_run = delivered_run(&sdk, &session, &seed_sent["messageId"]).await?;
            phase(
                "seed turn completes",
                terminal_state(&sdk, &session, &seed_run, "completed"),
            )
            .await?;
            phase("seed turn settles", readiness(&sdk, &session, &seed_run)).await?;
        }

        // Fork the session so Antigravity starts without a prior native session
        // and must deliver the full > 72 KiB canonical history via Read resource.
        let rev = session_revision(&sdk, &session).await?;
        let forked = mutate(
            &sdk,
            "agent",
            "fork",
            json!({
                "sessionId": session,
                "expectedRevision": rev,
                "position": { "kind": "end" },
                "title": "Forked oversized history",
                "labels": [],
            }),
        )
        .await?;
        assert_eq!(forked["kind"], "forked", "{forked}");
        let forked_session = forked["session"]["id"].as_str().unwrap().to_owned();

        // First forked turn reads only page 1 of the oversized history resource and is
        // stopped before reading the unread tail containing HISTORY_END_MARKER. Because
        // delivery confirmation is deferred until the resource is read to EOF, resuming
        // in the same native thread must still expose the unread history via a fresh URI.
        let partial_sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({
                "sessionId": forked_session,
                "message": format!(
                    "MAKA_EXTERNAL_CASE {}",
                    json!({ "label": "ACP-history-partial-stop" })
                ),
                "delivery": "queue"
            }),
        )
        .await?;
        assert_eq!(partial_sent["kind"], "queued", "{partial_sent}");
        let partial_run = delivered_run(&sdk, &forked_session, &partial_sent["messageId"]).await?;
        let partial_event = phase(
            "ACP reads page 1 of external-history resource before interruption",
            rig.controller
                .event("ACP-history-partial-stop", "history_partial"),
        )
        .await?;
        assert_eq!(partial_event["hasStart"], true, "{partial_event}");
        assert_eq!(partial_event["hasEnd"], false, "{partial_event}");
        assert_eq!(partial_event["hasNext"], true, "{partial_event}");
        let partial_uri = partial_event["historyUri"]
            .as_str()
            .ok_or("missing partial historyUri")?
            .to_owned();
        let partial_thread = partial_event["thread"]
            .as_str()
            .ok_or("missing partial thread")?
            .to_owned();
        let partial_ready = phase(
            "find initial ACP prompt event",
            rig.controller.event("ACP-history-partial-stop", "ready"),
        )
        .await?;

        let stopped = phase(
            "stop forked turn mid-pagination before page 2 is read",
            mutate(
                &sdk,
                "agent",
                "stop",
                json!({ "sessionId": forked_session, "runId": partial_run }),
            ),
        )
        .await?;
        assert_eq!(stopped["requested"], true, "{stopped}");
        phase(
            "interrupted turn reaches cancelled",
            terminal_state(&sdk, &forked_session, &partial_run, "cancelled"),
        )
        .await?;
        phase(
            "interrupted turn settles",
            readiness(&sdk, &forked_session, &partial_run),
        )
        .await?;

        // Resume in the same native thread: must receive a fresh task-bound URI covering
        // the unread history, reject the expired previous URI, and recover HISTORY_END_MARKER.
        let read_sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({
                "sessionId": forked_session,
                "message": format!(
                    "MAKA_EXTERNAL_CASE {}",
                    json!({ "label": "ACP-history-read", "staleUri": partial_uri })
                ),
                "delivery": "queue"
            }),
        )
        .await?;
        assert_eq!(read_sent["kind"], "queued", "{read_sent}");
        let read_run = delivered_run(&sdk, &forked_session, &read_sent["messageId"]).await?;

        let read_event = match phase(
            "resumed ACP paginates fresh external-history resource via MCP tools.Read",
            rig.controller.event("ACP-history-read", "history_read"),
        )
        .await
        {
            Ok(event) => event,
            Err(err) => {
                let events = rig.controller.events();
                return Err(format!("{err}; controller events: {events:?}"));
            }
        };
        assert_eq!(
            read_event["thread"].as_str(),
            Some(partial_thread.as_str()),
            "resume must stay on the same native thread: {read_event}"
        );
        assert_ne!(
            read_event["historyUri"].as_str(),
            Some(partial_uri.as_str()),
            "resumed turn must bind a fresh task-scoped URI: {read_event}"
        );
        assert!(
            read_event["pages"].as_u64().unwrap_or(0) >= 2,
            "expected multi-page Read.next pagination across > 64 KiB history: {read_event}"
        );
        assert_eq!(read_event["hasStart"], true, "{read_event}");
        assert_eq!(read_event["hasEnd"], true, "{read_event}");
        assert_eq!(read_event["forgedKind"], "failed", "{read_event}");
        assert_eq!(read_event["staleKind"], "failed", "{read_event}");

        let ready = phase(
            "find resumed ACP prompt event",
            rig.controller.event("ACP-history-read", "ready"),
        )
        .await?;
        phase(
            "resumed turn completes",
            terminal_state(&sdk, &forked_session, &read_run, "completed"),
        )
        .await?;
        phase(
            "resumed turn settles",
            readiness(&sdk, &forked_session, &read_run),
        )
        .await?;

        // Once the resource has been read through EOF and the turn completed, delivery
        // is confirmed so the next turn in the same native thread does not re-issue the
        // oversized history resource URI.
        let followup_sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({
                "sessionId": forked_session,
                "message": format!(
                    "MAKA_EXTERNAL_CASE {}",
                    json!({ "label": "ACP-history-after-confirmed" })
                ),
                "delivery": "queue"
            }),
        )
        .await?;
        assert_eq!(followup_sent["kind"], "queued", "{followup_sent}");
        let followup_run =
            delivered_run(&sdk, &forked_session, &followup_sent["messageId"]).await?;
        let followup_event = phase(
            "follow-up turn after confirmed delivery",
            rig.controller
                .event("ACP-history-after-confirmed", "history_after_confirmed"),
        )
        .await?;
        assert_eq!(
            followup_event["thread"].as_str(),
            Some(partial_thread.as_str()),
            "{followup_event}"
        );
        assert_eq!(
            followup_event["hasHistoryUri"], false,
            "confirmed delivery must advance last_delivered_run: {followup_event}"
        );
        phase(
            "follow-up turn completes",
            terminal_state(&sdk, &forked_session, &followup_run, "completed"),
        )
        .await?;

        let transcript = phase(
            "read initial sealed ACP transcript",
            rig.transcript(partial_ready["pid"].as_u64().unwrap()),
        )
        .await?;
        let open = transcript
            .input
            .iter()
            .find(|row| row["method"] == "session/new")
            .ok_or("missing session/new request")?;
        let instructions = open
            .pointer("/params/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_str)
            .ok_or("missing systemPrompt.append")?;
        assert!(instructions.contains("read_file"), "{instructions}");
        assert!(
            !instructions.contains("prior conversation context files"),
            "{instructions}"
        );

        let prompt_text = ready["text"].as_str().ok_or("missing ready prompt text")?;
        assert!(
            prompt_text.contains("maka://runtime/external-history/"),
            "{prompt_text}"
        );
        assert!(prompt_text.contains("await tools.Read("), "{prompt_text}");
        assert!(
            !prompt_text.contains("canonical-history.md"),
            "{prompt_text}"
        );
        assert!(!prompt_text.contains("maka://session/"), "{prompt_text}");

        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(result) => {
            result.expect("antigravity oversized canonical history pagination");
            assert!(cleanup.is_empty(), "Host cleanup errors: {cleanup:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_oversized_history_clean_completion_without_full_read_advances_cursor() {
    let mut rig = Rig::new().await.expect("isolated Host and ACP fixture");
    let outcome = AssertUnwindSafe(async {
        let (mut anchor, bootstrap) = phase("start original Host", rig.start()).await?;
        phase(
            "enable Antigravity ACP",
            rig.configure(&mut anchor, &bootstrap, "antigravity"),
        )
        .await?;
        bootstrap.close().await?;
        rig.clients.pop();
        let sdk = connect_sdk(&mut rig, &anchor).await?;

        let created = mutate(
            &sdk,
            "agent",
            "create",
            json!({
                "title": "Antigravity skip-read cursor advancement",
                "automaticTitle": false,
                "labels": [],
                "workspace": { "kind": "directory", "path": rig.sandbox.workspace },
                "backend": {
                    "kind": "executor",
                    "selection": {
                        "executor": "external",
                        "settings": { "runtime": "antigravity", "model": "default" }
                    }
                }
            }),
        )
        .await?;
        assert_eq!(created["kind"], "created", "{created}");
        let session = created["session"]["id"].as_str().unwrap().to_owned();

        for (label, start_marker, end_marker) in [
            ("ACP-history-seed-1", "HISTORY_START_MARKER", ""),
            ("ACP-history-seed-2", "", "HISTORY_END_MARKER"),
        ] {
            let chunk = "x".repeat(38 * 1024);
            let sent = mutate(
                &sdk,
                "agent",
                "send",
                json!({
                    "sessionId": session,
                    "message": format!(
                        "MAKA_EXTERNAL_CASE {}\n{start_marker}\n{chunk}\n{end_marker}",
                        json!({ "label": label })
                    ),
                    "delivery": "queue"
                }),
            )
            .await?;
            assert_eq!(sent["kind"], "queued", "{sent}");
            let run = delivered_run(&sdk, &session, &sent["messageId"]).await?;
            terminal_state(&sdk, &session, &run, "completed").await?;
            readiness(&sdk, &session, &run).await?;
        }

        let rev = session_revision(&sdk, &session).await?;
        let forked = mutate(
            &sdk,
            "agent",
            "fork",
            json!({
                "sessionId": session,
                "expectedRevision": rev,
                "position": { "kind": "end" },
                "title": "Skip-read fork",
                "labels": [],
            }),
        )
        .await?;
        assert_eq!(forked["kind"], "forked", "{forked}");
        let forked_session = forked["session"]["id"].as_str().unwrap().to_owned();

        // Turn 1 gets an external-history URI, completes cleanly WITHOUT reading it to EOF.
        let turn1_sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({
                "sessionId": forked_session,
                "message": format!("MAKA_EXTERNAL_CASE {}", json!({ "label": "ACP-history-skip-read" })),
                "delivery": "queue"
            }),
        )
        .await?;
        assert_eq!(turn1_sent["kind"], "queued", "{turn1_sent}");
        let turn1_run = delivered_run(&sdk, &forked_session, &turn1_sent["messageId"]).await?;
        let skip_event = rig.controller.event("ACP-history-skip-read", "history_skip_read").await?;
        let thread = skip_event["thread"].as_str().ok_or("missing thread")?.to_owned();
        terminal_state(&sdk, &forked_session, &turn1_run, "completed").await?;
        readiness(&sdk, &forked_session, &turn1_run).await?;

        // Turn 2 resumes the same native thread: must NOT re-inject the stale external-history URI.
        let turn2_sent = mutate(
            &sdk,
            "agent",
            "send",
            json!({
                "sessionId": forked_session,
                "message": format!("MAKA_EXTERNAL_CASE {}", json!({ "label": "ACP-history-after-confirmed" })),
                "delivery": "queue"
            }),
        )
        .await?;
        assert_eq!(turn2_sent["kind"], "queued", "{turn2_sent}");
        let turn2_run = delivered_run(&sdk, &forked_session, &turn2_sent["messageId"]).await?;
        let followup_event = rig
            .controller
            .event("ACP-history-after-confirmed", "history_after_confirmed")
            .await?;
        assert_eq!(followup_event["thread"].as_str(), Some(thread.as_str()));
        assert_eq!(
            followup_event["hasHistoryUri"], false,
            "clean turn completion must advance last_delivered_run even when oversized history was not read to EOF: {followup_event}"
        );
        terminal_state(&sdk, &forked_session, &turn2_run, "completed").await?;

        sdk.close().await?;
        rig.clients.pop();
        phase("quit Host", rig.hosts[0].quit(&mut anchor)).await?;
        Ok::<_, String>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.cleanup().await;
    match outcome {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(result) => {
            result.expect("antigravity oversized history clean completion advances cursor");
            assert!(cleanup.is_empty(), "Host cleanup errors: {cleanup:?}");
        }
    }
}
