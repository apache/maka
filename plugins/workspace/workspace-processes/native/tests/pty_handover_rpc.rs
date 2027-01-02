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

#![cfg(unix)]

use futures_util::future::BoxFuture;
use maka_agent_api::{
    contract::{HostCapabilities, WorkspaceAccess, WorkspacePermissions},
    session::{ResolvedConfiguration, StoredSessionConfiguration},
};
use maka_agent_authority::{
    computer::{NativeCallAccess, NativeCallContext, RoomResource},
    permissions::{Access, PermissionGrant},
};
use maka_agent_facts::{
    durable::{
        AuthorizationObligation, ExecutionIdentity, ModelAttemptId, RunId, RunOwner, ToolKey,
    },
    execution::CollaborationMode,
    interaction::{
        ClosureReason, HumanHandoverPromptKind, InteractionAnswer, InteractionOutcome,
        InteractionRecord, InteractionRequest, PermissionSource,
    },
    language::Language,
    read::QualifiedResourceAddress,
    tool_call::ToolCallIdentity,
    tools::{ToolCallContext, ToolError},
};
use maka_agent_ports::execution::Interactions;
use maka_capabilities::call::{Attachments, Identity};
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::{
    application::{
        Context, NativeActivation, NativeContext, NativeRegistry, NativeRequest, NativeServices,
        host::{Client, Configuration, Host, LifecycleMode, LocalCall, Options},
        transport::{GATEWAY, Reply},
    },
    ipc::LocalListener,
    storage::instance_prefix,
};
use maka_packages::Package;
use maka_plugin_core::{
    composition::InstanceId,
    operation::{OperationOutcome, OperationReply, OperationResult, Receipt, RecoveryRef},
};
use maka_sandbox::Sandbox;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const CALLER_IMPL: &str = "test.pty_handover.caller";

fn make_package(id: &str, host: Value) -> Package {
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": id,
            "application": { "host": host }
        }))
        .unwrap(),
    )]))
    .unwrap()
}

fn unwrap_mutation(reply: OperationReply) -> Value {
    match reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            ..
        } => value,
        other => panic!("unexpected mutation receipt: {other:?}"),
    }
}

async fn process_call(ctx: &Context, method: &str, input: Value) -> Value {
    ctx.call("processes", 0, method.into(), input, Attachments::default())
        .unwrap()
        .await
        .unwrap()
}

async fn process_mutate(ctx: &Context, method: &str, input: Value) -> Value {
    let reply = ctx
        .mutate(
            "processes",
            0,
            method.into(),
            input,
            Uuid::new_v4(),
            json!({}),
            Attachments::default(),
        )
        .unwrap()
        .await
        .unwrap();
    unwrap_mutation(reply)
}

async fn prepare_mutation(client: &Client, method: &str, input: Value) -> LocalCall {
    let mut call = client
        .call("terminal", method.into(), input, Attachments::default())
        .await
        .unwrap();
    call.start().await.unwrap();
    let prepared = call.receive().await.unwrap();
    assert!(
        matches!(prepared, Reply::Prepared { .. }),
        "expected Prepared, got: {prepared:?}"
    );
    call
}

async fn client_query(client: &Client, method: &str, input: Value) -> Value {
    let mut call = client
        .call("terminal", method.into(), input, Attachments::default())
        .await
        .unwrap();
    call.start().await.unwrap();
    let value = match call.receive().await.unwrap() {
        Reply::Finished { result, cleanup } => {
            cleanup.unwrap();
            result.unwrap()
        }
        other => panic!("unexpected client query reply: {other:?}"),
    };
    call.close().await.unwrap();
    value
}

async fn client_mutate(client: &Client, method: &str, input: Value) -> Value {
    let mut call = prepare_mutation(client, method, input).await;
    let reply = call.confirm(json!({})).await.unwrap();
    let value = match reply {
        Reply::Mutation { reply, cleanup } => {
            cleanup.unwrap();
            unwrap_mutation(*reply)
        }
        other => panic!("unexpected client mutate reply: {other:?}"),
    };
    call.close().await.unwrap();
    value
}

#[derive(Default)]
struct InteractionStore {
    records: Mutex<BTreeMap<String, InteractionRecord>>,
}

impl InteractionStore {
    fn establish(
        &self,
        record: &InteractionRecord,
        changes: &watch::Sender<()>,
    ) -> InteractionRecord {
        let mut records = self.records.lock().unwrap();
        if let Some(existing) = records.get(&record.request_id) {
            return existing.clone();
        }
        records.insert(record.request_id.clone(), record.clone());
        let _ = changes.send(());
        record.clone()
    }

    fn read(&self, request_id: &str) -> Option<InteractionRecord> {
        self.records.lock().unwrap().get(request_id).cloned()
    }

    fn commit(
        &self,
        request_id: &str,
        outcome: InteractionOutcome,
        changes: &watch::Sender<()>,
    ) -> Result<InteractionRecord, String> {
        let mut records = self.records.lock().unwrap();
        let entry = records
            .get_mut(request_id)
            .ok_or_else(|| "interaction_missing".to_owned())?;
        if entry.outcome.is_none() {
            entry.outcome = Some(outcome);
            let _ = changes.send(());
        }
        Ok(entry.clone())
    }

    fn pending(&self) -> Vec<InteractionRecord> {
        self.records
            .lock()
            .unwrap()
            .values()
            .filter(|r| r.outcome.is_none())
            .cloned()
            .collect()
    }
}

struct HandoverAgentAccess {
    tool: ToolCallContext,
    run_owner: RunOwner,
    target: AuthorizationObligation,
    resolved: ResolvedConfiguration,
    ceiling: Sandbox,
    interactions: Arc<InteractionStore>,
    changes_tx: watch::Sender<()>,
}

impl Interactions for HandoverAgentAccess {
    fn execution(&self) -> &ExecutionIdentity {
        &self.tool.execution
    }
    fn changes(&self) -> Result<watch::Receiver<()>, String> {
        Ok(self.changes_tx.subscribe())
    }
    fn read<'a>(
        &'a self,
        request_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<InteractionRecord>, String>> {
        Box::pin(async move { Ok(self.interactions.read(request_id)) })
    }
    fn establish<'a>(
        &'a self,
        record: &'a InteractionRecord,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        Box::pin(async move { Ok(self.interactions.establish(record, &self.changes_tx)) })
    }
    fn commit_outcome<'a>(
        &'a self,
        request_id: &'a str,
        outcome: InteractionOutcome,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        Box::pin(async move {
            self.interactions
                .commit(request_id, outcome, &self.changes_tx)
        })
    }
}

impl Access for HandoverAgentAccess {
    fn permission_request_original(&self) -> Result<Option<&RecoveryRef>, ToolError> {
        Ok(None)
    }
    fn live_configuration(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        let cfg = self.resolved.clone();
        Box::pin(async move { Ok(cfg) })
    }
    fn permission_grants<'a>(
        &'a self,
        _target: &'a AuthorizationObligation,
        _basis: &'a maka_sandbox::workspace::PermissionBasis,
        _source: PermissionSource,
    ) -> BoxFuture<'a, Result<Vec<PermissionGrant>, ToolError>> {
        Box::pin(async { Ok(vec![]) })
    }
}

impl NativeCallAccess for HandoverAgentAccess {
    fn read_joined_room<'a>(
        &'a self,
        _address: &'a QualifiedResourceAddress,
        _context: &'a Context,
    ) -> BoxFuture<'a, Result<Option<RoomResource>, ToolError>> {
        Box::pin(async { Ok(None) })
    }
    fn call(&self) -> &ToolCallContext {
        &self.tool
    }
    fn run_owner(&self) -> &RunOwner {
        &self.run_owner
    }
    fn target(&self) -> &AuthorizationObligation {
        &self.target
    }
    fn language(&self) -> Language {
        Language::default()
    }
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        let cfg = self.resolved.clone();
        Box::pin(async move { Ok(cfg) })
    }
    fn permission_ceiling(&self) -> &Sandbox {
        &self.ceiling
    }
    fn file_approval_base(&self) -> Option<&Sandbox> {
        None
    }
    fn bind_original<'a>(
        &'a self,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<RecoveryRef, ToolError>> {
        Box::pin(async move {
            context
                .operation()
                .cloned()
                .ok_or_else(|| ToolError::Failed("missing operation".into()))
        })
    }
    fn authorize_session_read<'a>(
        &'a self,
        _session_id: &'a str,
        _context: &'a Context,
    ) -> BoxFuture<'a, Result<(), ToolError>> {
        Box::pin(async { Ok(()) })
    }
    fn render_session_resource<'a>(
        &'a self,
        _session_id: &'a str,
        _through: Option<u64>,
        _before: Option<&'a str>,
        _context: &'a Context,
    ) -> BoxFuture<'a, Result<maka_agent_authority::computer::RenderedSessionResource, ToolError>>
    {
        Box::pin(async { Ok(maka_agent_authority::computer::RenderedSessionResource::default()) })
    }
    fn read_external_history<'a>(
        &'a self,
        _task_id: &'a str,
        _request: &'a maka_agent_facts::read::ReadRequest,
        _budget: usize,
        _context: &'a Context,
    ) -> BoxFuture<'a, Result<maka_agent_facts::read::ReadPage, ToolError>> {
        Box::pin(async { Err(ToolError::Failed("External history unavailable".into())) })
    }
    fn human_handover_completed<'a>(
        &'a self,
        request: &'a str,
    ) -> BoxFuture<'a, Result<InteractionRecord, ToolError>> {
        Box::pin(async move {
            self.interactions
                .commit(
                    request,
                    InteractionOutcome::HumanHandoverCompleted {
                        committed_at: maka_agent_authority::now(),
                    },
                    &self.changes_tx,
                )
                .map_err(ToolError::Failed)
        })
    }
    fn human_handover_timed_out<'a>(
        &'a self,
        request: &'a str,
    ) -> BoxFuture<'a, Result<InteractionRecord, ToolError>> {
        Box::pin(async move {
            self.interactions
                .commit(
                    request,
                    InteractionOutcome::Closure {
                        reason: ClosureReason::TimedOut,
                        committed_at: maka_agent_authority::now(),
                    },
                    &self.changes_tx,
                )
                .map_err(ToolError::Failed)
        })
    }
}

struct RpcEnv {
    dir: tempfile::TempDir,
    host: Arc<Host>,
    serve_stop: CancellationToken,
    serve_task: tokio::task::JoinHandle<()>,
    session_id: String,
    agent_req: Arc<NativeRequest>,
    ui: Client,
    interactions: Arc<InteractionStore>,
    changes_tx: watch::Sender<()>,
    finish_work: Box<dyn FnOnce() + Send>,
}

impl RpcEnv {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
        let workspace_dir = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_dir).unwrap();
        let workspace_dir = workspace_dir.canonicalize().unwrap();

        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());

        let terminal_contract = maka_workspace_api::terminal::contract();
        let processes_contract = maka_workspace_api::processes::contract();
        let processes_pkg = make_package(
            "maka.workspace-processes",
            json!({
                "implementation": {
                    "kind": "native",
                    "implementation": maka_workspace_api::processes::IMPLEMENTATION
                },
                "configuration": maka_workspace_api::processes::configuration_schema(),
                "imports": {},
                "exports": {
                    maka_workspace_api::processes::EXPORT: {
                        "contract": processes_contract,
                        "availability": "required"
                    },
                    maka_workspace_api::terminal::EXPORT: {
                        "contract": terminal_contract,
                        "availability": "required"
                    }
                }
            }),
        );
        let caller_pkg = make_package(
            "test.handover.caller",
            json!({
                "implementation": { "kind": "native", "implementation": CALLER_IMPL },
                "configuration": { "type": "object" },
                "exports": {},
                "imports": {
                    "processes": { "contract": processes_contract, "cardinality": { "kind": "one" } },
                    "terminal": { "contract": terminal_contract, "cardinality": { "kind": "one" } }
                }
            }),
        );
        let gateway_pkg = make_package(
            "test.handover.gateway",
            json!({
                "implementation": { "kind": "native", "implementation": GATEWAY },
                "configuration": { "type": "object" },
                "exports": {},
                "imports": {
                    "terminal": { "contract": terminal_contract, "cardinality": { "kind": "one" } }
                }
            }),
        );

        let processes_key = Uuid::new_v4();
        let caller_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let session_owner_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let session_owner_id = InstanceId(vec![session_owner_key]);

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "processes": {
                            "key": processes_key,
                            "package": { "source": "pinned", "package": processes_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "isolatedWorkspaces": false,
                                    "filesystem": { "default": "write", "rules": [], "denyGlobs": [] },
                                    "network": "denied",
                                    "sessionOwner": [session_owner_key]
                                }
                            }
                        },
                        "caller": {
                            "key": caller_key,
                            "package": { "source": "pinned", "package": caller_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "processes": [{ "kind": "instance", "path": ["processes"], "export": maka_workspace_api::processes::EXPORT }],
                                "terminal": [{ "kind": "instance", "path": ["processes"], "export": maka_workspace_api::terminal::EXPORT }]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "terminal": [{ "kind": "instance", "path": ["processes"], "export": maka_workspace_api::terminal::EXPORT }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![processes_pkg, caller_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let all_terminal_methods = json!([
            "list",
            "watchList",
            "read",
            "watch",
            "readDisplay",
            "readOutput",
            "watchOutput",
            "start",
            "stop",
            "acquire",
            "control",
            "release"
        ]);
        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "terminal": {
                    "consumer": [gateway_key],
                    "import": "terminal",
                    "grant": { "methods": all_terminal_methods, "recovery": true }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source.clone(),
                serde_json::to_value(&configuration).unwrap(),
            )
            .await
            .unwrap();

        let captured_services: Arc<Mutex<Option<NativeServices>>> = Arc::new(Mutex::new(None));
        let capture_slot = captured_services.clone();
        let mut native = NativeRegistry::default();
        maka_processes_native::provide(&mut native).unwrap();
        native
            .insert(
                CALLER_IMPL.into(),
                Arc::new(move |context: NativeContext, _config: Value| {
                    let slot = capture_slot.clone();
                    Box::pin(async move {
                        *slot.lock().unwrap() = Some(context.services());
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let endpoint = dir.path().join("host.sock");
        let listener = LocalListener::bind(&endpoint).unwrap();
        let serving = host.clone();
        let serve_stop = CancellationToken::new();
        let serve_stop_task = serve_stop.clone();
        let serve_task = tokio::spawn(async move {
            let _ = serving.serve_local(listener, serve_stop_task).await;
        });

        let services = captured_services
            .lock()
            .unwrap()
            .clone()
            .expect("caller native services captured");

        let sess_prefix =
            instance_prefix(&source.state_domain, source.deployment, &session_owner_id);
        let session_id = format!("{sess_prefix}{:032x}", Uuid::new_v4().as_u128());
        let binding = store
            .attach_workspace(
                "test-scope",
                &json!({ "path": workspace_dir.to_string_lossy() }),
            )
            .await
            .unwrap();
        let stored_cfg = StoredSessionConfiguration {
            incognito: false,
            parent_session_id: None,
            home_room: None,
            schedule_id: None,
            backend: None,
            applied_role: None,
            collaboration_mode: CollaborationMode::default(),
            tools: None,
            compaction_prompt: None,
            system_prompt: None,
            title: "Handover RPC".into(),
            title_is_manual: false,
            pinned: false,
            labels: vec![],
            workspace: binding,
            permissions: WorkspacePermissions {
                access: WorkspaceAccess::DangerFullAccess,
                request_permissions: false,
            },
            host_capabilities: HostCapabilities::all(),
            host_capability_ceiling: None,
            native_access_before_external: None,
            boundary_revision: 0,
        };
        let session_store = store
            .create_session(&session_id, "fp-handover-test", &stored_cfg, 1)
            .await
            .unwrap();
        let stored_record = session_store
            .get::<StoredSessionConfiguration>()
            .await
            .unwrap()
            .unwrap();
        let resolved_cfg = maka_agent_authority::permissions::resolve_session(stored_record)
            .unwrap()
            .configuration;

        let (work_lease, _effects) = session_store
            .work_scope(Some(resolved_cfg.permission_basis()))
            .await
            .unwrap()
            .accept(CancellationToken::new());
        let custody = work_lease.store().work_custody().unwrap();
        let execution = ExecutionIdentity {
            session_id: session_id.clone(),
            turn_id: "turn-handover".into(),
            run_id: RunId::new(),
        };
        let interactions = Arc::new(InteractionStore::default());
        let (changes_tx, _changes_rx) = watch::channel(());
        let access: Arc<dyn NativeCallAccess> = Arc::new(HandoverAgentAccess {
            tool: ToolCallContext {
                execution: execution.clone(),
                operation_id: "op-handover".into(),
                call: ToolCallIdentity::standalone("call-handover".into()),
                custody: Some(custody.clone()),
            },
            run_owner: RunOwner {
                deployment,
                namespace: session_owner_id,
            },
            target: AuthorizationObligation::Tool {
                tool: ToolKey {
                    attempt: ModelAttemptId::new(),
                    call: "call-handover".into(),
                },
            },
            resolved: resolved_cfg,
            ceiling: Sandbox::Disabled,
            interactions: interactions.clone(),
            changes_tx: changes_tx.clone(),
        });
        let agent_req = services
            .request_with_work_and_context(
                Identity::Agent {
                    execution,
                    operation_id: Some("op-handover".into()),
                },
                CancellationToken::new(),
                custody,
                Arc::new(NativeCallContext::Agent(access)),
            )
            .unwrap();
        let ui = Client::connect(&endpoint, Some(host.epoch()))
            .await
            .unwrap();

        Self {
            dir,
            host,
            serve_stop,
            serve_task,
            session_id,
            agent_req: Arc::new(agent_req),
            ui,
            interactions,
            changes_tx,
            finish_work: Box::new(move || work_lease.finish()),
        }
    }

    async fn wait_for_secret_prompt(&self, proc_ref: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let snap = process_call(&self.agent_req, "read", json!({ "ref": proc_ref })).await;
            if snap["value"]["awaitingInput"]["kind"] == "secret_prompt" {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for secret_prompt, last snapshot: {snap}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_for_pending_handover(&self) -> InteractionRecord {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(rec) = self.interactions.pending().into_iter().next() {
                return rec;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for pending HumanHandover interaction"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn acquire_controller(&self, proc_ref: &str) -> (LocalCall, String) {
        let mut acquire = self
            .ui
            .call(
                "terminal",
                "acquire".into(),
                json!({ "sessionId": self.session_id, "ref": proc_ref }),
                Attachments::default(),
            )
            .await
            .unwrap();
        acquire.start().await.unwrap();
        let first = acquire.receive().await.unwrap();
        let item = if matches!(first, Reply::Subscribed) {
            acquire.pull().await.unwrap()
        } else {
            first
        };
        let controller_id = match item {
            Reply::Item { value } => {
                assert_eq!(value["kind"], "completed", "{value}");
                assert_eq!(value["value"]["held"], true, "{value}");
                value["value"]["controllerId"].as_str().unwrap().to_owned()
            }
            other => panic!("expected Item from terminal.acquire, got: {other:?}"),
        };
        (acquire, controller_id)
    }

    async fn shutdown(mut self) -> tempfile::TempDir {
        (self.finish_work)();
        let _ = self.ui.close().await;
        self.serve_stop.cancel();
        self.serve_task.abort();
        let agent_req = Arc::try_unwrap(self.agent_req)
            .ok()
            .expect("sole agent_req");
        let _ = agent_req.finish().await;
        self.host.shutdown().await.unwrap();
        self.dir
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secret_prompt_redacts_lease_replay_and_auto_completes_handover_without_leaking_password() {
    let env = RpcEnv::start().await;
    let started = process_mutate(
        &env.agent_req,
        "execute",
        json!({
            "command": "stty -echo; printf 'Password: '; IFS= read -r pw; stty echo; printf '\nAUTH_DONE\n'; sleep 5",
            "login": false,
            "run_in_background": true,
            "pty": true
        }),
    )
    .await;
    assert_eq!(started["kind"], "completed", "{started}");
    let proc_ref = started["value"]["ref"].as_str().unwrap().to_owned();

    env.wait_for_secret_prompt(&proc_ref).await;

    let agent_req = env.agent_req.clone();
    let handover_ref = proc_ref.clone();
    let handover_task = tokio::spawn(async move {
        process_mutate(
            &agent_req,
            "handover",
            json!({
                "ref": handover_ref,
                "timeoutMs": 10000
            }),
        )
        .await
    });

    let pending = env.wait_for_pending_handover().await;
    assert!(matches!(
        pending.request,
        InteractionRequest::HumanHandover {
            prompt_kind: HumanHandoverPromptKind::SecretPrompt,
            ..
        }
    ));

    let (mut acquire, controller_id) = env.acquire_controller(&proc_ref).await;
    let secret = "SuperSecret_ZeroLeak_42!";
    let ctrl_payload = json!({
        "controller": {
            "target": { "sessionId": env.session_id, "ref": proc_ref },
            "controllerId": controller_id
        },
        "sequence": 1,
        "input": format!("{secret}\r")
    });
    let first_write = client_query(&env.ui, "control", ctrl_payload.clone()).await;
    assert_eq!(first_write["kind"], "completed", "{first_write}");

    // Retrying the same sequence must fail because SecretPrompt redacted lease.replay (no plaintext cached).
    let retry_write = client_query(&env.ui, "control", ctrl_payload).await;
    assert_eq!(retry_write["kind"], "failed", "{retry_write}");
    assert!(
        retry_write["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Secret terminal input cannot be retried"),
        "unexpected retry message: {retry_write}"
    );
    assert!(!retry_write.to_string().contains(secret));

    // Handover must settle automatically as HumanHandoverCompleted upon !ECHO -> ECHO recovery.
    let handover_result = tokio::time::timeout(Duration::from_secs(5), handover_task)
        .await
        .expect("handover timed out")
        .unwrap();
    assert_eq!(handover_result["kind"], "completed", "{handover_result}");
    assert_eq!(handover_result["value"]["handover"]["status"], "completed");
    assert_eq!(
        handover_result["value"]["handover"]["controlHeldByUser"],
        true
    );
    assert!(!handover_result.to_string().contains(secret));

    let settled = env.interactions.read(&pending.request_id).unwrap();
    assert!(matches!(
        settled.outcome,
        Some(InteractionOutcome::HumanHandoverCompleted { .. })
    ));
    assert!(!serde_json::to_string(&settled).unwrap().contains(secret));

    let _ = client_mutate(
        &env.ui,
        "release",
        json!({
            "target": { "sessionId": env.session_id, "ref": proc_ref },
            "controllerId": controller_id
        }),
    )
    .await;
    let _ = acquire.close().await;
    let _ = process_mutate(&env.agent_req, "stop", json!({ "ref": proc_ref })).await;
    let dir = env.shutdown().await;

    // Hard SQLite zero-leakage gate: open the real Root SQLite DB read-only and decode every
    // zstd/packed row in application_operations and application_intents before asserting.
    let db_path = dir.path().join("root").join("runtime-rust.sqlite");
    let conn =
        rusqlite::Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open runtime-rust.sqlite");

    let mut ops_stmt = conn
        .prepare("SELECT request_json, request_encoding FROM application_operations")
        .expect("prepare application_operations");
    let decoded_ops: Vec<String> = ops_stmt
        .query_map([], |row| {
            let value = row.get_ref(0)?;
            let encoding: i64 = row.get(1)?;
            Ok(
                maka_event_log::content::decode_inline_text_with_conn(&conn, value, encoding)
                    .expect("decode application_operations.request_json"),
            )
        })
        .expect("query application_operations")
        .map(|row| row.expect("read operation row"))
        .collect();
    assert!(
        decoded_ops
            .iter()
            .any(|row| row.contains(r#""method":"execute""#))
            && decoded_ops
                .iter()
                .any(|row| row.contains(r#""method":"stop""#)),
        "positive control: expected durable execute/stop rows in decoded application_operations, got {decoded_ops:?}"
    );
    for row in &decoded_ops {
        assert!(
            !row.contains(secret),
            "secret leaked into decoded application_operations: {row}"
        );
        assert!(
            !row.contains(r#""method":"control""#),
            "terminal control must not persist into application_operations: {row}"
        );
    }

    let mut intents_stmt = conn
        .prepare(
            "SELECT reference_json, reference_encoding, recovery_json, recovery_encoding FROM application_intents",
        )
        .expect("prepare application_intents");
    let intent_rows = intents_stmt
        .query_map([], |row| {
            let mut decoded = Vec::new();
            for (val_idx, enc_idx) in [(0, 1), (2, 3)] {
                let value = row.get_ref(val_idx)?;
                if !matches!(value, rusqlite::types::ValueRef::Null) {
                    let encoding: i64 = row.get(enc_idx)?;
                    decoded.push(
                        maka_event_log::content::decode_inline_text_with_conn(
                            &conn, value, encoding,
                        )
                        .expect("decode application_intents column"),
                    );
                }
            }
            Ok(decoded)
        })
        .expect("query application_intents");
    for cols in intent_rows {
        for text in cols.expect("read intent row") {
            assert!(
                !text.contains(secret),
                "secret leaked into decoded application_intents: {text}"
            );
            assert!(
                !text.contains(r#""method":"control""#),
                "terminal control must not persist into application_intents: {text}"
            );
        }
    }

    for entry in std::fs::read_dir(dir.path().join("root")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "secret bytes found on disk in {}",
                path.display()
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handover_soft_timeout_settles_timed_out_and_preserves_live_pty() {
    let env = RpcEnv::start().await;
    let started = process_mutate(
        &env.agent_req,
        "execute",
        json!({
            "command": "stty -echo; printf 'Password: '; IFS= read -r pw; stty echo; printf '\nPRESERVED_ALIVE\n'; sleep 5",
            "login": false,
            "run_in_background": true,
            "pty": true
        }),
    )
    .await;
    assert_eq!(started["kind"], "completed", "{started}");
    let proc_ref = started["value"]["ref"].as_str().unwrap().to_owned();
    env.wait_for_secret_prompt(&proc_ref).await;

    let handover_result = process_mutate(
        &env.agent_req,
        "handover",
        json!({
            "ref": proc_ref,
            "reason": "Enter sudo password",
            "timeoutMs": 250
        }),
    )
    .await;
    assert_eq!(handover_result["kind"], "completed", "{handover_result}");
    assert_eq!(
        handover_result["value"]["handover"]["status"],
        "handover_timed_out"
    );
    assert_eq!(handover_result["value"]["status"], "running");

    let req_id = handover_result["value"]["handover"]["requestId"]
        .as_str()
        .unwrap();
    let settled = env.interactions.read(req_id).unwrap();
    assert!(matches!(
        settled.outcome,
        Some(InteractionOutcome::Closure {
            reason: ClosureReason::TimedOut,
            ..
        })
    ));

    assert_eq!(
        handover_result["value"]["handover"]["controlHeldByUser"],
        false
    );
    assert_eq!(
        handover_result["value"]["awaitingInput"]["kind"],
        "secret_prompt"
    );

    // Verify PTY was NOT killed: human can still enter password later and continue the exact process.
    let (mut acquire, controller_id) = env.acquire_controller(&proc_ref).await;
    let write_res = client_query(
        &env.ui,
        "control",
        json!({
            "controller": {
                "target": { "sessionId": env.session_id, "ref": proc_ref },
                "controllerId": controller_id
            },
            "sequence": 1,
            "input": "late-password\r"
        }),
    )
    .await;
    assert_eq!(write_res["kind"], "completed", "{write_res}");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let snap = process_call(&env.agent_req, "read", json!({ "ref": proc_ref })).await;
        if snap["value"]["output"]["screen"]
            .as_str()
            .is_some_and(|s| s.contains("PRESERVED_ALIVE"))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "preserved PTY did not finish after late input: {snap}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let _ = client_mutate(
        &env.ui,
        "release",
        json!({
            "target": { "sessionId": env.session_id, "ref": proc_ref },
            "controllerId": controller_id
        }),
    )
    .await;
    let _ = acquire.close().await;
    let _ = process_mutate(&env.agent_req, "stop", json!({ "ref": proc_ref })).await;
    let _dir = env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handover_explicit_confirm_settles_completed() {
    let env = RpcEnv::start().await;
    let started = process_mutate(
        &env.agent_req,
        "execute",
        json!({
            "command": "printf 'Complete browser 2FA\n'; sleep 10",
            "login": false,
            "run_in_background": true,
            "pty": true
        }),
    )
    .await;
    assert_eq!(started["kind"], "completed", "{started}");
    let proc_ref = started["value"]["ref"].as_str().unwrap().to_owned();

    let agent_req = env.agent_req.clone();
    let handover_ref = proc_ref.clone();
    let handover_task = tokio::spawn(async move {
        process_mutate(
            &agent_req,
            "handover",
            json!({
                "ref": handover_ref,
                "reason": "Complete 2FA login",
                "timeoutMs": 10000
            }),
        )
        .await
    });

    let pending = env.wait_for_pending_handover().await;
    assert!(matches!(
        pending.request,
        InteractionRequest::HumanHandover {
            prompt_kind: HumanHandoverPromptKind::ExplicitHandover,
            ..
        }
    ));

    let answer = InteractionAnswer::HumanHandoverConfirm {};
    assert!(answer.validate_for_request(&pending.request).is_ok());
    let outcome = answer.into_outcome(maka_agent_authority::now());
    env.interactions
        .commit(&pending.request_id, outcome, &env.changes_tx)
        .unwrap();

    let handover_result = tokio::time::timeout(Duration::from_secs(5), handover_task)
        .await
        .expect("handover timed out")
        .unwrap();
    assert_eq!(handover_result["kind"], "completed", "{handover_result}");
    assert_eq!(handover_result["value"]["handover"]["status"], "completed");
    assert_eq!(
        handover_result["value"]["handover"]["controlHeldByUser"],
        false
    );
    assert!(
        handover_result["value"].get("awaitingInput").is_none(),
        "explicit handover must be synchronously cleared before returning snapshot: {handover_result}"
    );

    let _ = process_mutate(&env.agent_req, "stop", json!({ "ref": proc_ref })).await;
    let _dir = env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handover_suspected_prompt_stays_writable_between_first_char_and_enter() {
    let env = RpcEnv::start().await;
    let started = process_mutate(
        &env.agent_req,
        "execute",
        json!({
            "command": r#"bash -c 'read -p "Continue? [y/N] " ans; printf "CONFIRMED=%s\n" "$ans"; sleep 5'"#,
            "login": false,
            "run_in_background": true,
            "pty": true
        }),
    )
    .await;
    assert_eq!(started["kind"], "completed", "{started}");
    let proc_ref = started["value"]["ref"].as_str().unwrap().to_owned();

    // Wait for Layer 2 heuristic to detect the idle confirmation prompt (~2.5s default).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let snap = process_call(&env.agent_req, "read", json!({ "ref": proc_ref })).await;
        if snap["value"]["awaitingInput"]["kind"] == "suspected_prompt" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for Layer 2 SuspectedPrompt: {snap}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Invoke ProcessHandover WITHOUT an explicit reason (pure Layer 2 SuspectedPrompt path).
    let agent_req = env.agent_req.clone();
    let handover_ref = proc_ref.clone();
    let handover_task = tokio::spawn(async move {
        process_mutate(
            &agent_req,
            "handover",
            json!({
                "ref": handover_ref,
                "timeoutMs": 10000
            }),
        )
        .await
    });

    let pending = env.wait_for_pending_handover().await;
    assert!(matches!(
        pending.request,
        InteractionRequest::HumanHandover {
            prompt_kind: HumanHandoverPromptKind::SuspectedPrompt,
            ..
        }
    ));

    let (mut acquire, controller_id) = env.acquire_controller(&proc_ref).await;

    // First write: send "y" without Enter.
    let first = client_query(
        &env.ui,
        "control",
        json!({
            "controller": {
                "target": { "sessionId": env.session_id, "ref": proc_ref },
                "controllerId": controller_id
            },
            "sequence": 1,
            "input": "y"
        }),
    )
    .await;
    assert_eq!(first["kind"], "completed", "{first}");

    // Even after the worker consumes "y" and clears suspected_prompt, awaitingInput must
    // remain active so the UI terminal stays writable for Enter.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mid_read = client_query(
        &env.ui,
        "read",
        json!({ "sessionId": env.session_id, "ref": proc_ref }),
    )
    .await;
    assert_eq!(mid_read["kind"], "completed", "{mid_read}");
    assert!(
        mid_read["value"]["result"].get("awaitingInput").is_some(),
        "awaitingInput must stay active after first character before Enter: {mid_read}"
    );

    // Second write: send Enter and verify it reaches the PTY.
    let second = client_query(
        &env.ui,
        "control",
        json!({
            "controller": {
                "target": { "sessionId": env.session_id, "ref": proc_ref },
                "controllerId": controller_id
            },
            "sequence": 2,
            "input": "\r"
        }),
    )
    .await;
    assert_eq!(second["kind"], "completed", "{second}");

    let confirm_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let snap = process_call(&env.agent_req, "read", json!({ "ref": proc_ref })).await;
        if snap["value"]["output"]["screen"]
            .as_str()
            .is_some_and(|s| s.contains("CONFIRMED=y"))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < confirm_deadline,
            "Enter did not reach PTY after first character: {snap}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Confirm handover and verify awaitingInput clears synchronously.
    let answer = InteractionAnswer::HumanHandoverConfirm {};
    assert!(answer.validate_for_request(&pending.request).is_ok());
    env.interactions
        .commit(
            &pending.request_id,
            answer.into_outcome(maka_agent_authority::now()),
            &env.changes_tx,
        )
        .unwrap();

    let handover_result = tokio::time::timeout(Duration::from_secs(5), handover_task)
        .await
        .expect("handover timed out")
        .unwrap();
    assert_eq!(handover_result["kind"], "completed", "{handover_result}");
    assert_eq!(handover_result["value"]["handover"]["status"], "completed");
    assert!(
        handover_result["value"].get("awaitingInput").is_none(),
        "handover must clear awaitingInput on completion: {handover_result}"
    );

    let _ = client_mutate(
        &env.ui,
        "release",
        json!({
            "target": { "sessionId": env.session_id, "ref": proc_ref },
            "controllerId": controller_id
        }),
    )
    .await;
    let _ = acquire.close().await;
    let _ = process_mutate(&env.agent_req, "stop", json!({ "ref": proc_ref })).await;
    let _dir = env.shutdown().await;
}
