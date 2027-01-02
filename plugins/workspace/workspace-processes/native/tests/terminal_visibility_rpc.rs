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
    interaction::{InteractionOutcome, InteractionRecord, PermissionSource},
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
        Context, NativeActivation, NativeContext, NativeRegistry, NativeServices,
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

const CALLER_IMPL: &str = "test.terminal_visibility.caller";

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

async fn native_call(ctx: &Context, method: &str, input: Value) -> Value {
    ctx.call("terminal", 0, method.into(), input, Attachments::default())
        .unwrap()
        .await
        .unwrap()
}

async fn native_mutate(ctx: &Context, method: &str, input: Value) -> Value {
    let reply = ctx
        .mutate(
            "terminal",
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

struct TestAgentAccess {
    tool: ToolCallContext,
    run_owner: RunOwner,
    target: AuthorizationObligation,
    resolved: ResolvedConfiguration,
    ceiling: Sandbox,
    changes_tx: watch::Sender<()>,
}

impl Interactions for TestAgentAccess {
    fn execution(&self) -> &ExecutionIdentity {
        &self.tool.execution
    }
    fn changes(&self) -> Result<watch::Receiver<()>, String> {
        Ok(self.changes_tx.subscribe())
    }
    fn read<'a>(
        &'a self,
        _request_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<InteractionRecord>, String>> {
        Box::pin(async { Ok(None) })
    }
    fn establish<'a>(
        &'a self,
        record: &'a InteractionRecord,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        let cloned = record.clone();
        Box::pin(async move { Ok(cloned) })
    }
    fn commit_outcome<'a>(
        &'a self,
        _request_id: &'a str,
        _outcome: InteractionOutcome,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        Box::pin(async { Err("unused".into()) })
    }
}

impl Access for TestAgentAccess {
    fn permission_request_original(&self) -> Result<Option<&RecoveryRef>, ToolError> {
        Ok(None)
    }
    fn live_configuration(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        let resolved = self.resolved.clone();
        Box::pin(async move { Ok(resolved) })
    }
    fn permission_grants<'a>(
        &'a self,
        _target: &'a AuthorizationObligation,
        _basis: &'a maka_sandbox::workspace::PermissionBasis,
        _source: PermissionSource,
    ) -> BoxFuture<'a, Result<Vec<PermissionGrant>, ToolError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl NativeCallAccess for TestAgentAccess {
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
        Language::EN
    }
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        let resolved = self.resolved.clone();
        Box::pin(async move { Ok(resolved) })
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
        let op = context.operation().cloned();
        Box::pin(async move { op.ok_or_else(|| ToolError::Failed("missing operation".into())) })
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_service_rpc_enforces_user_visibility_isolation_and_single_controller_lock() {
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
        "test.terminal.caller",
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
        "test.terminal.gateway",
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

    let sess_prefix = instance_prefix(&source.state_domain, source.deployment, &session_owner_id);
    let session_id = format!("{sess_prefix}{:032x}", 0x123456789abcdef0_u128);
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
        title: "RPC isolation".into(),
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
        .create_session(&session_id, "fp-rpc-test", &stored_cfg, 1)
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

    let mut ui_a = Client::connect(&endpoint, Some(host.epoch()))
        .await
        .unwrap();
    let mut ui_b = Client::connect(&endpoint, Some(host.epoch()))
        .await
        .unwrap();

    // 1. UI starts a regular workspace PTY (ShellVisibility::Model) and a human-only PTY (ShellVisibility::User).
    let model_started = client_mutate(&ui_a, "start", json!({ "sessionId": session_id })).await;
    assert_eq!(model_started["kind"], "completed", "{model_started}");
    assert_eq!(model_started["value"]["visibility"], "model");
    let model_ref = model_started["value"]["result"]["ref"]
        .as_str()
        .unwrap()
        .to_owned();

    let user_started = client_mutate(
        &ui_a,
        "start",
        json!({ "sessionId": session_id, "humanOnly": true }),
    )
    .await;
    assert_eq!(user_started["kind"], "completed", "{user_started}");
    assert_eq!(user_started["value"]["visibility"], "user");
    let user_ref = user_started["value"]["result"]["ref"]
        .as_str()
        .unwrap()
        .to_owned();

    // Build a real NativeCallContext::Agent request bound to this session.
    let (work_lease, _effects) = session_store
        .work_scope(Some(resolved_cfg.permission_basis()))
        .await
        .unwrap()
        .accept(CancellationToken::new());
    let custody = work_lease.store().work_custody().unwrap();
    let execution = ExecutionIdentity {
        session_id: session_id.clone(),
        turn_id: "turn-rpc".into(),
        run_id: RunId::new(),
    };
    let (changes_tx, _changes_rx) = watch::channel(());
    let access: Arc<dyn NativeCallAccess> = Arc::new(TestAgentAccess {
        tool: ToolCallContext {
            execution: execution.clone(),
            operation_id: "op-rpc".into(),
            call: ToolCallIdentity::standalone("call-rpc".into()),
            custody: Some(custody.clone()),
        },
        run_owner: RunOwner {
            deployment,
            namespace: session_owner_id.clone(),
        },
        target: AuthorizationObligation::Tool {
            tool: ToolKey {
                attempt: ModelAttemptId::new(),
                call: "call-rpc".into(),
            },
        },
        resolved: resolved_cfg.clone(),
        ceiling: Sandbox::Disabled,
        changes_tx,
    });
    let agent_req = services
        .request_with_work_and_context(
            Identity::Agent {
                execution,
                operation_id: Some("op-rpc".into()),
            },
            CancellationToken::new(),
            custody,
            Arc::new(NativeCallContext::Agent(access)),
        )
        .unwrap();

    // 2. Agent start with humanOnly: true is rejected.
    let agent_human_start = native_mutate(
        &agent_req,
        "start",
        json!({ "sessionId": session_id, "humanOnly": true }),
    )
    .await;
    assert_eq!(agent_human_start["kind"], "failed", "{agent_human_start}");
    assert!(
        agent_human_start["message"]
            .as_str()
            .unwrap_or("")
            .contains("Human-only terminals cannot be started from an Agent context"),
        "{agent_human_start}"
    );

    // 3. Agent list & watchList return only the Model PTY (total == 1, excluding hidden User PTY).
    for human_only_arg in [
        json!({}),
        json!({ "humanOnly": true }),
        json!({ "humanOnly": false }),
    ] {
        let mut payload = json!({ "sessionId": session_id, "offset": 0 });
        if let Some(v) = human_only_arg.get("humanOnly") {
            payload["humanOnly"] = v.clone();
        }
        let listed = native_call(&agent_req, "list", payload.clone()).await;
        assert_eq!(listed["kind"], "completed", "{listed}");
        assert_eq!(listed["value"]["total"], 1, "{listed}");
        let resources = listed["value"]["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 1, "{listed}");
        assert_eq!(resources[0]["result"]["ref"], model_ref);

        let mut watched = agent_req
            .subscribe(
                "terminal",
                0,
                "watchList".into(),
                payload,
                Attachments::default(),
            )
            .unwrap()
            .await
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), watched.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first["kind"], "completed", "{first}");
        assert_eq!(first["value"]["total"], 1, "{first}");
        assert_eq!(first["value"]["resources"].as_array().unwrap().len(), 1);
        let _ = watched.completion().await;
    }

    // 4. Positive control: Agent can read the Model PTY through the real RPC handler.
    let model_read = native_call(
        &agent_req,
        "read",
        json!({ "sessionId": session_id, "ref": model_ref }),
    )
    .await;
    assert_eq!(model_read["kind"], "completed", "{model_read}");

    // 5. Agent read, readDisplay, readOutput, stop, acquire, release reject the active User PTY
    //    with the exact same error as a nonexistent ref (zero existence oracle).
    let bogus_ref = format!(
        "{}00000000000000000000000000000000",
        &user_ref[..user_ref.len().saturating_sub(32)]
    );
    let nonexistent_read = native_call(
        &agent_req,
        "read",
        json!({ "sessionId": session_id, "ref": bogus_ref }),
    )
    .await;
    let user_read = native_call(
        &agent_req,
        "read",
        json!({ "sessionId": session_id, "ref": user_ref }),
    )
    .await;
    assert_eq!(user_read["kind"], "failed", "{user_read}");
    assert_eq!(user_read["message"], nonexistent_read["message"]);

    let mut user_display_sub = agent_req
        .subscribe(
            "terminal",
            0,
            "readDisplay".into(),
            json!({ "sessionId": session_id, "ref": user_ref }),
            Attachments::default(),
        )
        .unwrap()
        .await
        .unwrap();
    assert!(user_display_sub.recv().await.is_none());
    let user_display = user_display_sub.completion().await.result.unwrap();
    assert_eq!(user_display["kind"], "failed", "{user_display}");
    assert_eq!(user_display["message"], nonexistent_read["message"]);

    let user_output = native_call(
        &agent_req,
        "readOutput",
        json!({ "target": { "sessionId": session_id, "ref": user_ref }, "after": 0 }),
    )
    .await;
    assert_eq!(user_output["kind"], "failed", "{user_output}");
    assert_eq!(user_output["message"], nonexistent_read["message"]);

    let user_stop = native_mutate(
        &agent_req,
        "stop",
        json!({ "sessionId": session_id, "ref": user_ref }),
    )
    .await;
    assert_eq!(user_stop["kind"], "failed", "{user_stop}");
    assert_eq!(user_stop["message"], nonexistent_read["message"]);

    let agent_acquire_res = async |r: &str| {
        let sub = agent_req
            .subscribe(
                "terminal",
                0,
                "acquire".into(),
                json!({ "sessionId": session_id, "ref": r }),
                Attachments::default(),
            )
            .unwrap()
            .await;
        match sub {
            Err(e) => format!("err:{e}"),
            Ok(mut s) => {
                let item = tokio::time::timeout(Duration::from_secs(5), s.recv())
                    .await
                    .unwrap();
                let fin = s.completion().await.result;
                format!("item:{item:?}|fin:{fin:?}")
            }
        }
    };
    let bogus_acq = agent_acquire_res(&bogus_ref).await;
    let user_acq = agent_acquire_res(&user_ref).await;
    assert!(
        user_acq.contains("Active PTY is not available")
            || user_acq.contains("authenticated caller"),
        "unexpected agent acquire result: {user_acq}"
    );
    assert_eq!(user_acq, bogus_acq);

    let agent_control = native_call(
        &agent_req,
        "control",
        json!({
            "controller": {
                "target": { "sessionId": session_id, "ref": user_ref },
                "controllerId": Uuid::new_v4()
            },
            "sequence": 1,
            "input": "id
        "
        }),
    )
    .await;
    assert_eq!(agent_control["kind"], "failed", "{agent_control}");

    let agent_release = native_mutate(
        &agent_req,
        "release",
        json!({
            "target": { "sessionId": session_id, "ref": user_ref },
            "controllerId": Uuid::new_v4()
        }),
    )
    .await;
    assert_eq!(agent_release["kind"], "failed", "{agent_release}");

    // 6. Single-controller exclusivity across differing Target.human_only values:
    let mut lease_a = ui_a
        .call(
            "terminal",
            "acquire".into(),
            json!({ "sessionId": session_id, "ref": user_ref, "humanOnly": true }),
            Attachments::default(),
        )
        .await
        .unwrap();
    lease_a.start().await.unwrap();
    let sub_ack = tokio::time::timeout(Duration::from_secs(5), lease_a.receive())
        .await
        .unwrap()
        .unwrap();
    let held_a = match sub_ack {
        Reply::Subscribed => match tokio::time::timeout(Duration::from_secs(5), lease_a.pull())
            .await
            .unwrap()
            .unwrap()
        {
            Reply::Item { value: v } => v,
            other => panic!("expected lease item after Subscribed, got: {other:?}"),
        },
        Reply::Item { value: v } => v,
        other => panic!("expected lease item, got: {other:?}"),
    };
    assert_eq!(held_a["kind"], "completed", "{held_a}");
    assert_eq!(held_a["value"]["held"], true, "{held_a}");
    let controller_id_a = held_a["value"]["controllerId"].as_str().unwrap().to_owned();

    // Second caller attempting acquire with humanOnly omitted (None) MUST be rejected by single-controller lock.
    let mut conflict_b = ui_b
        .call(
            "terminal",
            "acquire".into(),
            json!({ "sessionId": session_id, "ref": user_ref }),
            Attachments::default(),
        )
        .await
        .unwrap();
    conflict_b.start().await.unwrap();
    let conflict_first = tokio::time::timeout(Duration::from_secs(5), conflict_b.receive())
        .await
        .unwrap()
        .unwrap();
    let conflict_reply = if matches!(conflict_first, Reply::Subscribed) {
        tokio::time::timeout(Duration::from_secs(5), conflict_b.pull())
            .await
            .unwrap()
            .unwrap()
    } else {
        conflict_first
    };
    conflict_b.close().await.unwrap();
    let conflict_str = format!("{conflict_reply:?}");
    assert!(
        conflict_str.contains("Terminal already has a connected controller"),
        "expected single-controller lock rejection across differing humanOnly, got: {conflict_str}"
    );

    // Second caller attempting acquire with humanOnly: false MUST be rejected by visibility guard.
    let mut mismatch_b = ui_b
        .call(
            "terminal",
            "acquire".into(),
            json!({ "sessionId": session_id, "ref": user_ref, "humanOnly": false }),
            Attachments::default(),
        )
        .await
        .unwrap();
    mismatch_b.start().await.unwrap();
    let mismatch_first = tokio::time::timeout(Duration::from_secs(5), mismatch_b.receive())
        .await
        .unwrap()
        .unwrap();
    let mismatch_reply = if matches!(mismatch_first, Reply::Subscribed) {
        tokio::time::timeout(Duration::from_secs(5), mismatch_b.pull())
            .await
            .unwrap()
            .unwrap()
    } else {
        mismatch_first
    };
    mismatch_b.close().await.unwrap();
    let mismatch_str = format!("{mismatch_reply:?}");
    assert!(
        mismatch_str.contains("Active PTY is not available"),
        "expected visibility mismatch rejection, got: {mismatch_str}"
    );

    // Legitimate UI caller A can send control input and release cleanly.
    let controlled_a = client_query(
        &ui_a,
        "control",
        json!({
            "controller": {
                "target": { "sessionId": session_id, "ref": user_ref, "humanOnly": true },
                "controllerId": controller_id_a
            },
            "sequence": 1,
            "input": "true\r"
        }),
    )
    .await;
    assert_eq!(controlled_a["kind"], "completed", "{controlled_a}");

    let released_a = client_mutate(
        &ui_a,
        "release",
        json!({
            "target": { "sessionId": session_id, "ref": user_ref, "humanOnly": true },
            "controllerId": controller_id_a
        }),
    )
    .await;
    assert_eq!(released_a["kind"], "completed", "{released_a}");
    assert_eq!(released_a["value"]["released"], true, "{released_a}");
    let _ = lease_a.close().await;

    let id = maka_host_runtime::shell::request::require_ref(&model_ref).unwrap();
    let mut orphan = session_store
        .read_shell_run(&session_id, id)
        .await
        .unwrap()
        .unwrap();
    orphan.id.push_str("_orphan");
    orphan.state = maka_plugin_core::shell_run::ShellState::Starting;
    orphan.revision = 1;
    session_store.create_shell_run(orphan).await.unwrap();
    let mut stop = prepare_mutation(
        &ui_b,
        "stop",
        json!({ "sessionId": session_id, "ref": format!("{model_ref}_orphan") }),
    )
    .await;
    let failed_stop = stop.confirm(json!({})).await.unwrap();
    assert_eq!(
        failed_stop.cleanup().unwrap().as_ref().unwrap_err(),
        "tool cleanup unconfirmed: Active terminal has no native owner"
    );
    assert_eq!(
        stop.close().await.unwrap_err(),
        "remote cleanup remains unconfirmed"
    );

    let reply = agent_req
        .mutate(
            "processes",
            0,
            "execute".into(),
            json!({ "command": "printf alive", "login": false }),
            Uuid::new_v4(),
            json!({}),
            Attachments::default(),
        )
        .unwrap()
        .await
        .unwrap();
    let shell = unwrap_mutation(reply);
    assert_eq!(shell["kind"], "completed", "{shell}");
    assert_eq!(shell["value"]["exitCode"], 0);
    assert_eq!(shell["value"]["output"]["stdout"], "alive");

    let stopped = client_mutate(
        &ui_a,
        "stop",
        json!({ "sessionId": session_id, "ref": user_ref, "humanOnly": true }),
    )
    .await;
    assert_eq!(stopped["value"]["applied"], true, "{stopped}");
    let _ = client_mutate(
        &ui_a,
        "stop",
        json!({ "sessionId": session_id, "ref": model_ref, "humanOnly": false }),
    )
    .await;

    work_lease.finish();
    let _ = ui_a.close().await;
    let _ = ui_b.close().await;
    serve_stop.cancel();
    serve_task.abort();
    let _ = agent_req.finish().await;
    let error = host.shutdown().await.unwrap_err();
    assert!(
        error.contains("Active terminal has no native owner"),
        "{error}"
    );
}
