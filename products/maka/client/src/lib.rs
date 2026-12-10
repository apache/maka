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

//! View-independent Maka calls. The launcher retains this scope until `close` succeeds.
mod fleet;
mod journal;
mod wsl;
pub use fleet::{
    BuiltinAttachState, FleetClient, FleetServerStatus, PendingRootMutation, RootConnectionState,
    RootInfo, RootKind, RootMutation, RootScope, RootSubscription, ScopedDirectorySnapshot,
    ServerScope, WebSocketRoot,
};
pub use journal::{
    Draft, DraftAttachment, DraftEdit, DraftKey, DraftReference, Journal, Operation, RecentModel,
    RecentWorkspace, UploadReference,
};
use maka_capabilities::call::{Attachments, ReadResource, ResourceEncoding};
use maka_host_runtime::application::{
    CallResources,
    host::{Client as HostClient, LocalCall},
    transport::{Description, wire::Reply},
};
use maka_plugin_core::work::resources::Resources;
use maka_plugin_core::{
    composition::InstanceId,
    contract::text_resource_type,
    deployment::DeploymentRef,
    operation::{OperationReply, RecoveryContract, receipt_reader_contract},
};
pub use maka_remote_client::{InvalidRootId, MirrorRequest, RootId, ServerEnrollment};
pub use maka_remote_client::{SLEEP_WATCH_TICK, sleep_resume_detected};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
pub use wsl::{
    BoxFuture, CloseFuture, WslConnectOptions, WslConnection, WslDistroEntry, WslEnvironment,
    WslEnvironmentState, WslProgress, WslProvider,
};

pub type Result<T> = std::result::Result<T, String>;

const CONTROL_METHODS: &[&str] = &[
    "saveFile",
    "create",
    "predictNextMessage",
    "trustProjectMcp",
    "declineProjectMcp",
    "selectBackend",
    "compact",
    "continueRun",
    "setCompactionPrompt",
    "setSystemPrompt",
    "markRead",
    "markBotRead",
    "roomManage",
    "stop",
    "stopComputerApp",
    "respond",
    "requestSystemPermission",
    "editQueue",
    "metadata",
    "changeSession",
    "changeSessionWorkspace",
    "fork",
    "openBot",
    "changeGoal",
    "schedule",
    "testScheduleScript",
    "project",
    "changeSessionGroup",
    "githubSubmitReview",
    "githubReplyComment",
    "githubCommentPullRequest",
];
const CONTROL_KIND: &str = "agent-control";
const SETTINGS_KIND: &str = "settings";
const TERMINAL_KIND: &str = "terminal";
const TERMINAL_METHODS: [&str; 4] = ["start", "stop", "control", "release"];
const SETTINGS_ENDPOINTS: [&str; 7] = [
    "settings",
    "agent",
    "skills",
    "setup",
    "management",
    "authentication",
    "web",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ServiceOwner {
    pub namespace: InstanceId,
    pub export: String,
}
impl ServiceOwner {
    fn from_description(description: &Description) -> Self {
        Self {
            namespace: description.provider.clone(),
            export: description.export.clone(),
        }
    }
    fn correlation(&self, kind: &str) -> Value {
        serde_json::json!({"kind":kind,"owner":self})
    }
}
const SETTINGS_METHODS: [&str; 12] = [
    "create",
    "update",
    "remove",
    "saveCredential",
    "saveUsageCredential",
    "deleteCredential",
    "updateModelSettings",
    "setDefault",
    "updateAssistantPreferences",
    "updateNetwork",
    "storageCleanup",
    "channelSave",
];
fn settings_route(endpoint: &str, method: &str) -> bool {
    (endpoint == "settings" && SETTINGS_METHODS.contains(&method))
        || (endpoint == "agent"
            && matches!(
                method,
                "updateGlobalInstructions"
                    | "selectWorkspace"
                    | "manageMcpServer"
                    | "setProjectMcpDecision"
                    | "saveRole"
                    | "deleteRole"
                    | "changeMemory"
                    | "reconcileMemories"
                    | "extractMemories"
                    | "setAutomaticMemory"
                    | "saveGitHubToken"
                    | "deleteGitHubToken"
            ))
        || (endpoint == "skills" && matches!(method, "install" | "update" | "delete"))
        || (endpoint == "setup" && method == "discoverModels")
        || (endpoint == "management"
            && matches!(
                method,
                "setEnabled" | "configure" | "configureBatch" | "installUrl" | "editComposition"
            ))
        || (endpoint == "authentication" && method == "loginCredential")
        || (endpoint == "web" && matches!(method, "save" | "saveKey" | "deleteKey" | "checkKey"))
        || (endpoint == "decisions_api" && matches!(method, "save" | "credential"))
}
fn settings_owner(operation: &Operation, owner: &ServiceOwner) -> bool {
    operation.draft.is_none()
        && operation.session_id.is_none()
        && settings_route(&operation.endpoint, &operation.method)
        && operation.correlation == owner.correlation(SETTINGS_KIND)
}
fn control_correlation(method: &str, input: &Value, owner: &ServiceOwner) -> Result<Value> {
    let mut correlation = owner.correlation(CONTROL_KIND);
    let key = match method {
        "stop" => Some("runId"),
        "continueRun" => Some("sourceRunId"),
        "respond" | "requestSystemPermission" => Some("requestId"),
        "stopComputerApp" => Some("operationId"),
        _ => None,
    };
    if let Some(key) = key {
        let target = input
            .get(key)
            .and_then(Value::as_str)
            .filter(|target| !target.is_empty())
            .ok_or(if key == "operationId" {
                "agent control requires a valid operationId"
            } else {
                "agent control requires a valid runId or requestId"
            })?;
        correlation[key] = if matches!(key, "runId" | "sourceRunId") {
            let id =
                Uuid::parse_str(target).map_err(|_| "agent control requires a durable Run UUID")?;
            if id.is_nil() {
                return Err("agent control requires a non-nil Run UUID".into());
            }
            Value::String(id.to_string())
        } else {
            Value::String(target.to_owned())
        };
    }
    if method == "continueRun" {
        correlation["sourceHighWater"] = input
            .get("sourceHighWater")
            .and_then(Value::as_u64)
            .filter(|revision| (1..=9_007_199_254_740_991).contains(revision))
            .ok_or("agent Run control requires an exact observation fence")?
            .into();
        correlation["model"] = input
            .get("model")
            .filter(|model| model.is_object())
            .ok_or("Run continuation requires an explicit model")?
            .clone();
        if let Some(thinking) = input.get("thinkingLevel") {
            correlation["thinkingLevel"] = thinking.clone();
        }
    }
    if method == "requestSystemPermission" {
        let grant = input
            .get("grant")
            .and_then(Value::as_str)
            .filter(|grant| !grant.is_empty())
            .ok_or("system permission control requires a grant")?;
        correlation["grant"] = Value::String(grant.to_owned());
    }
    if matches!(
        method,
        "metadata"
            | "setCompactionPrompt"
            | "setSystemPrompt"
            | "changeSession"
            | "changeSessionWorkspace"
            | "fork"
    ) {
        let revision = input
            .get("expectedRevision")
            .and_then(Value::as_u64)
            .filter(|revision| (1..=9_007_199_254_740_991).contains(revision))
            .ok_or("agent lifecycle control requires a valid expectedRevision")?;
        correlation["expectedRevision"] = revision.into();
        if method == "changeSession" {
            let action = input
                .get("action")
                .and_then(Value::as_str)
                .filter(|action| matches!(*action, "archive" | "restore" | "remove"))
                .ok_or("agent lifecycle control requires a valid action")?;
            correlation["action"] = action.into();
        }
        if method == "fork" {
            let position = input
                .get("position")
                .ok_or("agent fork control requires an original position")?;
            let valid = match position.get("kind").and_then(Value::as_str) {
                Some("start" | "end") => position.as_object().is_some_and(|value| value.len() == 1),
                Some("before_turn" | "through_turn") => {
                    position.as_object().is_some_and(|value| value.len() == 2)
                        && position
                            .get("turnId")
                            .and_then(Value::as_str)
                            .is_some_and(|turn| !turn.is_empty())
                }
                // The Host validates the qualified row address itself.
                Some("before_source_turn" | "through_source_turn") => {
                    position.as_object().is_some_and(|value| value.len() == 2)
                        && position.get("position").is_some_and(Value::is_object)
                }
                _ => false,
            };
            if !valid {
                return Err("agent fork control requires a valid position".into());
            }
            correlation["position"] = position.clone();
        }
    }
    Ok(correlation)
}

/// A shell-owned scope over one launcher-selected, authenticated Host connection.
/// Clones share custody; dropping a JS handle does not retire an accepted request.
#[derive(Clone)]
pub struct Client(Arc<Scope>);
struct Scope {
    host: Mutex<HostClient>,
    source: DeploymentRef,
    receipts: String,
    journal: Journal,
    requests: Mutex<BTreeMap<Uuid, Arc<Request>>>,
    refresh_generation: AtomicU64,
    retired_generation: AtomicU64,
    upload_updates: tokio::sync::watch::Sender<()>,
    parent: Option<(Weak<Scope>, Uuid)>,
    children: Mutex<BTreeMap<Uuid, Client>>,
    requests_changed: Notify,
    shutdown: CancellationToken,
    opening_stop: CancellationToken,
    openings: Arc<Resources>,
}
struct Request {
    id: Uuid,
    opened_generation: u64,
    operation: Option<Uuid>,
    observation_ended: AtomicBool,
    preparation: std::sync::Mutex<Option<std::fs::File>>,
    stop: CancellationToken,
    state: Mutex<State>,
}
impl Request {
    fn end_observation(&self) {
        self.observation_ended.store(true, Ordering::Release);
        self.preparation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}
struct State {
    call: LocalCall,
    phase: Phase,
}
enum Drained {
    Finished {
        reply: Box<OperationReply>,
        cleanup: Result<()>,
    },
    NotDispatched,
    Closed {
        cleanup: Result<()>,
    },
}
#[derive(PartialEq)]
enum Phase {
    New,
    Preparing,
    Prepared,
    Confirming,
    Streaming,
    Pulling,
    Interrupted,
    Complete,
}

impl Client {
    pub fn new(host: HostClient, journal: Journal, receipts: String) -> Result<Self> {
        if host.catalogue().describe(&receipts)?.contract != receipt_reader_contract() {
            return Err("client receipt endpoint has a different contract".into());
        }
        Ok(Self(Arc::new(Scope {
            source: host.source().clone(),
            host: Mutex::new(host),
            journal,
            receipts,
            requests: Mutex::new(BTreeMap::new()),
            refresh_generation: AtomicU64::new(1),
            retired_generation: AtomicU64::new(0),
            upload_updates: tokio::sync::watch::channel(()).0,
            parent: None,
            children: Mutex::new(BTreeMap::new()),
            requests_changed: Notify::new(),
            shutdown: CancellationToken::new(),
            opening_stop: CancellationToken::new(),
            openings: Arc::default(),
        })))
    }
    /// Capture a UI consumer's declared bindings in an owned child session. Its
    /// calls share this journal and recover through the original receipt reader.
    pub async fn bind_ui(
        &self,
        source: DeploymentRef,
        instance: InstanceId,
    ) -> Result<(Self, BTreeMap<String, Vec<String>>)> {
        let capture = {
            let host = self.0.host.lock().await;
            if self.0.opening_stop.is_cancelled() {
                return Err("client scope is closing".into());
            }
            host.bind_ui(source, instance)
        };
        let host = capture.await?;
        let imports = host.ui_imports().ok_or("Host omitted UI bindings")?.clone();
        let id = Uuid::new_v4();
        let child = Self(Arc::new(Scope {
            source: host.source().clone(),
            host: Mutex::new(host),
            receipts: self.0.receipts.clone(),
            journal: self.0.journal.clone(),
            requests: Mutex::new(BTreeMap::new()),
            refresh_generation: AtomicU64::new(1),
            retired_generation: AtomicU64::new(0),
            upload_updates: self.0.upload_updates.clone(),
            parent: Some((Arc::downgrade(&self.0), id)),
            children: Mutex::new(BTreeMap::new()),
            requests_changed: Notify::new(),
            shutdown: self.0.shutdown.child_token(),
            opening_stop: CancellationToken::new(),
            openings: Arc::default(),
        }));
        let owner = self.0.host.lock().await;
        self.0.children.lock().await.insert(id, child.clone());
        let closing = self.0.opening_stop.is_cancelled();
        drop(owner);
        if closing {
            child.close().await?;
            return Err("client scope is closing".into());
        }
        Ok((child, imports))
    }

    /// A typed admission refusal retired this captured service generation.
    /// It does not authorize replaying any request made through this scope.
    pub fn binding_retired(&self) -> bool {
        let current = self.0.refresh_generation.load(Ordering::Acquire);
        self.0.retired_generation.load(Ordering::Acquire) >= current
    }

    pub fn refresh_generation(&self) -> u64 {
        self.0.refresh_generation.load(Ordering::Acquire)
    }

    pub fn same_admission(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn source(&self) -> &DeploymentRef {
        &self.0.source
    }

    /// Read the descriptor captured by this original Host connection.
    /// This does not open a request or grant access to its service.
    pub async fn describe(&self, endpoint: &str) -> Result<Description> {
        Ok(self
            .0
            .host
            .lock()
            .await
            .catalogue()
            .describe(endpoint)?
            .clone())
    }

    pub async fn is_local_owner(&self) -> bool {
        self.0.host.lock().await.is_local_owner()
    }

    pub async fn local_owner_control(
        &self,
        request: maka_host_runtime::application::host::protocol::Request,
    ) -> Result<maka_host_runtime::application::host::protocol::Response> {
        let call = {
            let host = self.0.host.lock().await;
            if self.0.opening_stop.is_cancelled() {
                return Err("client scope is closing".into());
            }
            host.local_owner_control(request)
        };
        call.await
    }

    async fn service_owner(&self, endpoint: &str) -> Result<ServiceOwner> {
        Ok(ServiceOwner::from_description(
            &self.describe(endpoint).await?,
        ))
    }

    pub async fn refresh(&self) -> Result<()> {
        let mut host = self.0.host.lock().await;
        if self.0.opening_stop.is_cancelled() {
            return Err("client scope is closing".into());
        }
        tokio::select! {
            biased;
            () = self.0.opening_stop.cancelled() => return Err("client scope is closing".into()),
            result = host.refresh() => result?,
        }
        self.0.refresh_generation.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub async fn refresh_if_retired(&self) -> Result<()> {
        let mut host = self.0.host.lock().await;
        if self.0.opening_stop.is_cancelled() {
            return Err("client scope is closing".into());
        }
        if !self.binding_retired() {
            return Ok(());
        }
        tokio::select! {
            biased;
            () = self.0.opening_stop.cancelled() => return Err("client scope is closing".into()),
            result = host.refresh() => result?,
        }
        self.0.refresh_generation.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    async fn open(
        &self,
        endpoint: &str,
        method: &str,
        input: Value,
        resources: Attachments,
        mutation: Option<(Uuid, std::fs::File)>,
    ) -> Result<(Arc<Request>, Description)> {
        let (opened, opening) = tokio::sync::oneshot::channel();
        {
            let host = self.0.host.lock().await;
            if self.0.opening_stop.is_cancelled() {
                return Err("client scope is closing".into());
            }
            let opened_generation = self.0.refresh_generation.load(Ordering::Acquire);
            let description = host.catalogue().describe(endpoint)?.clone();
            let call = host.call(endpoint, method.into(), input, resources);
            let mut ticket = self.0.openings.reserve().map_err(error)?;
            ticket.start();
            let client = self.clone();
            // The scope retains physical opening work even if its caller disappears.
            tokio::spawn(async move {
                let result = tokio::select! {
                    biased;
                    () = client.0.opening_stop.cancelled() => Err("client scope is closing".into()),
                    result = call => result,
                };
                let result = match (result, mutation) {
                    (Ok(call), mutation) => {
                        let (operation, preparation) = match mutation {
                            Some((operation, preparation)) => (Some(operation), Some(preparation)),
                            None => (None, None),
                        };
                        let request = Arc::new(Request {
                            id: Uuid::new_v4(),
                            opened_generation,
                            operation,
                            observation_ended: AtomicBool::new(false),
                            preparation: std::sync::Mutex::new(preparation),
                            stop: CancellationToken::new(),
                            state: Mutex::new(State {
                                call,
                                phase: Phase::New,
                            }),
                        });
                        if client.0.opening_stop.is_cancelled() {
                            request.stop.cancel();
                        }
                        client
                            .0
                            .requests
                            .lock()
                            .await
                            .insert(request.id, request.clone());
                        Ok((request, description))
                    }
                    (Err(error), _) => Err(error),
                };
                if let Err(Ok((request, _))) = opened.send(result) {
                    request.end_observation();
                    client.0.requests_changed.notify_waiters();
                }
                ticket.complete(Ok(()));
            });
        }
        opening
            .await
            .map_err(|_| "client channel opening cleanup remains unconfirmed".to_owned())?
    }
    async fn release_if_clean(&self, request: &Request, state: &State) {
        if state.call.binding_retired() {
            self.0
                .retired_generation
                .fetch_max(request.opened_generation, Ordering::AcqRel);
        }
        if matches!(state.phase, Phase::Complete | Phase::Interrupted)
            || state.call.cleanup_confirmed()
        {
            request.end_observation();
            self.0.requests_changed.notify_waiters();
        }
        if state.call.cleanup_confirmed() {
            self.0.requests.lock().await.remove(&request.id);
        }
    }
    async fn observe_mutation(&self, request: &Request, reply: &OperationReply) -> Result<()> {
        let id = request
            .operation
            .ok_or("Host returned a mutation for a non-mutation request")?;
        let operation = self.operation(id).await?;
        if operation.reference.as_ref() != Some(&reply.reference) {
            return Err("Host completion differs from the original client operation".into());
        }
        self.0.journal.observe(&operation, &reply.receipt).await?;
        if operation.upload.is_some() {
            self.notify_uploads();
        }
        Ok(())
    }
    async fn drain_request(&self, request: &Request, state: &mut State) -> Result<Drained> {
        let unconfirmed = state.call.awaiting_confirmation();
        state.phase = Phase::Interrupted;
        let drained = match state.call.drain().await? {
            Some(Reply::Mutation { reply, cleanup }) => {
                self.observe_mutation(request, &reply).await?;
                Drained::Finished { reply, cleanup }
            }
            Some(Reply::Aborted { cleanup, .. })
                if unconfirmed && cleanup.is_ok() && request.operation.is_some() =>
            {
                let operation = self.operation(request.operation.unwrap()).await?;
                let reference = state
                    .call
                    .reference()
                    .ok_or("original undispatched preparation has no reference")?;
                self.0
                    .journal
                    .abandon_undispatched(&self.0.source, operation.id, reference)
                    .await?;
                if operation.upload.is_some() {
                    self.notify_uploads();
                }
                Drained::NotDispatched
            }
            Some(reply) => Drained::Closed {
                cleanup: reply
                    .cleanup()
                    .expect("drain returns a terminal reply")
                    .clone(),
            },
            None => Drained::Closed { cleanup: Ok(()) },
        };
        state.phase = Phase::Complete;
        Ok(drained)
    }
    pub async fn query(&self, endpoint: &str, method: &str, input: Value) -> Result<Value> {
        let (request, _) = self
            .open(endpoint, method, input, Attachments::new(), None)
            .await?;
        let mut state = request.state.lock().await;
        let result = tokio::select! {
            biased;
            () = request.stop.cancelled() => Err("client query cancelled".into()),
            result = async {
                state.call.start().await?;
                match state.call.receive().await? {
                    Reply::Finished { result, cleanup } => { cleanup?; result }
                    Reply::Aborted { reason, cleanup } | Reply::BindingRetired { reason, cleanup } => { cleanup?; Err(reason) }
                    _ => Err("Host method is not a query".into()),
                }
            } => result,
        };
        if result.is_err() {
            let _ = state.call.close().await;
        }
        self.release_if_clean(&request, &state).await;
        result
    }
    /// Reserve an attempt before opening it. An existing ID is recovery-only,
    /// including when the previous observer disappeared before preparation.
    #[allow(clippy::too_many_arguments)]
    pub async fn mutation(
        &self,
        id: Uuid,
        endpoint: &str,
        method: &str,
        input: Value,
        resources: Attachments,
        session_id: Option<String>,
        correlation: Value,
    ) -> Result<Mutation> {
        let operation = Operation {
            id,
            host: self.0.source.clone(),
            endpoint: endpoint.into(),
            method: method.into(),
            session_id,
            correlation,
            draft: None,
            upload: None,
            abandoned: false,
            reference: None,
            receipt: None,
        };
        self.begin_mutation(operation, input, resources).await
    }
    async fn begin_mutation(
        &self,
        operation: Operation,
        input: Value,
        resources: Attachments,
    ) -> Result<Mutation> {
        let preparation = self
            .0
            .journal
            .preparation_lease(false)
            .await?
            .expect("shared preparation lease");
        self.0.journal.reserve(&operation).await?;
        if operation.upload.is_some() {
            self.notify_uploads();
        }
        self.open_mutation(operation, input, resources, preparation)
            .await
    }
    async fn open_mutation(
        &self,
        operation: Operation,
        input: Value,
        resources: Attachments,
        preparation: std::fs::File,
    ) -> Result<Mutation> {
        let descriptors = CallResources::from(resources.clone()).descriptors()?;
        let reacquisition = if descriptors.is_empty() {
            serde_json::json!({"kind": "none"})
        } else {
            serde_json::json!({"kind": "unavailable", "reason": "live_only_request_resources"})
        };
        let recovery = serde_json::json!({
            "kind": "maka_client_mutation",
            "version": 1,
            "clientOperation": operation.id,
            "host": operation.host,
            "sessionId": operation.session_id,
            "correlation": operation.correlation,
            "draft": operation.draft,
            "upload": operation.upload,
            "request": {"endpoint": operation.endpoint, "method": operation.method, "input": input},
            "resources": {"descriptors": descriptors, "reacquisition": reacquisition},
        });
        let (request, description) = self
            .open(
                &operation.endpoint,
                &operation.method,
                input,
                resources,
                Some((operation.id, preparation)),
            )
            .await?;
        if matches!(
            operation.correlation.get("kind").and_then(Value::as_str),
            Some(CONTROL_KIND | SETTINGS_KIND | TERMINAL_KIND)
        ) && let Some(owner) = operation.correlation.get("owner")
            && *owner
                != serde_json::to_value(ServiceOwner::from_description(&description))
                    .map_err(error)?
        {
            let mut state = request.state.lock().await;
            let closed = state.call.close().await;
            self.release_if_clean(&request, &state).await;
            closed?;
            return Err("client operation target changed before opening its original call".into());
        }
        Ok(Mutation {
            client: self.clone(),
            request,
            operation,
            description,
            recovery,
        })
    }
    /// Reserve one Settings attempt across terminal launchers before opening it.
    /// An unresolved original blocks new Settings writes, including after restart.
    pub async fn settings_mutation(
        &self,
        id: Uuid,
        endpoint: &str,
        method: &str,
        input: Value,
        resources: Attachments,
    ) -> Result<Mutation> {
        if !settings_route(endpoint, method) {
            return Err("unsupported settings mutation method".into());
        }
        if (endpoint == "settings" && matches!(method, "saveCredential" | "saveUsageCredential"))
            || (endpoint == "web" && method == "saveKey")
            || (endpoint == "agent" && method == "saveGitHubToken")
        {
            if resources.len() != 1
                || !resources.get("secret").is_some_and(|secret| {
                    secret.resource_type() == text_resource_type()
                        && secret.encoding() == ResourceEncoding::Utf8
                })
            {
                return Err("settings credential requires one UTF-8 secret resource".into());
            }
        } else if endpoint == "settings" && method == "updateNetwork" {
            match input.get("credential").and_then(Value::as_str) {
                Some("replace") => {
                    if resources.len() != 1
                        || !resources.get("secret").is_some_and(|secret| {
                            let bytes = secret.bytes();
                            secret.resource_type() == text_resource_type()
                                && secret.encoding() == ResourceEncoding::Utf8
                                && bytes > 0
                                && secret.read(0..bytes).is_ok_and(|value| {
                                    value.len() == bytes && std::str::from_utf8(&value).is_ok()
                                })
                        })
                    {
                        return Err("settings network credential requires one nonempty UTF-8 secret resource".into());
                    }
                }
                Some("keep" | "delete") if resources.is_empty() => {}
                Some("keep" | "delete") => {
                    return Err("settings mutation does not accept resources".into());
                }
                _ => return Err("settings network credential action is invalid".into()),
            }
        } else if endpoint == "settings" && method == "channelSave" {
            match input.get("credential").and_then(Value::as_str) {
                Some("replace") => {
                    if resources.len() != 1
                        || !resources.get("secret").is_some_and(|secret| {
                            let bytes = secret.bytes();
                            secret.resource_type() == text_resource_type()
                                && secret.encoding() == ResourceEncoding::Utf8
                                && bytes > 0
                                && secret.read(0..bytes).is_ok_and(|value| {
                                    value.len() == bytes && std::str::from_utf8(&value).is_ok()
                                })
                        })
                    {
                        return Err("settings channel credential requires one nonempty UTF-8 secret resource".into());
                    }
                }
                Some("keep" | "delete") if resources.is_empty() => {}
                Some("keep" | "delete") => {
                    return Err("settings mutation does not accept resources".into());
                }
                _ => return Err("settings channel credential action is invalid".into()),
            }
        } else if endpoint == "decisions_api" && method == "credential" {
            match input.get("change").and_then(Value::as_str) {
                Some("replace") => {
                    if resources.len() != 1
                        || !resources.get("secret").is_some_and(|secret| {
                            secret.resource_type() == text_resource_type()
                                && secret.encoding() == ResourceEncoding::Utf8
                        })
                    {
                        return Err(
                            "decisions_api credential replace requires one UTF-8 secret resource"
                                .into(),
                        );
                    }
                }
                Some("remove") if resources.is_empty() => {}
                Some("remove") => {
                    return Err("settings mutation does not accept resources".into());
                }
                _ => return Err("decisions_api credential action is invalid".into()),
            }
        } else if !resources.is_empty() {
            return Err("settings mutation does not accept resources".into());
        }
        let owner = self.service_owner(endpoint).await?;
        let operation = Operation {
            id,
            host: self.0.source.clone(),
            endpoint: endpoint.into(),
            method: method.into(),
            session_id: None,
            correlation: owner.correlation(SETTINGS_KIND),
            draft: None,
            upload: None,
            abandoned: false,
            reference: None,
            receipt: None,
        };
        let preparation = self
            .0
            .journal
            .preparation_lease(false)
            .await?
            .expect("shared preparation lease");
        self.0.journal.reserve_settings(&operation).await?;
        self.open_mutation(operation, input, resources, preparation)
            .await
    }
    /// Upload bytes selected by native input, with the original editor/provider owner.
    pub async fn upload_attachment(
        &self,
        id: Uuid,
        session: &str,
        editor: &str,
        resource: Arc<dyn ReadResource>,
    ) -> Result<Mutation> {
        let key = self.draft_key("agent", session, editor).await?;
        let metadata = resource.metadata();
        let name = metadata["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .ok_or("invalid selected filename")?
            .to_owned();
        let bytes = metadata["bytes"]
            .as_u64()
            .and_then(|bytes| usize::try_from(bytes).ok())
            .filter(|bytes| *bytes == resource.bytes())
            .ok_or("invalid selected file size")?;
        let digest = metadata["digest"]
            .as_str()
            .filter(|digest| {
                digest.strip_prefix("sha256:").is_some_and(|hash| {
                    hash.len() == 64
                        && hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
            })
            .ok_or("invalid selected file digest")?
            .to_owned();
        let input = serde_json::json!({"sessionId": session, "name": name, "bytes": bytes, "digest": digest});
        self.begin_mutation(
            Operation {
                id,
                host: self.0.source.clone(),
                endpoint: "agent".into(),
                method: "uploadAttachment".into(),
                session_id: Some(session.into()),
                correlation: Value::Null,
                draft: None,
                upload: Some(UploadReference {
                    key,
                    name,
                    bytes,
                    digest,
                }),
                abandoned: false,
                reference: None,
                receipt: None,
            },
            input,
            Attachments::from([("file".into(), resource)]),
        )
        .await
    }
    pub async fn pending_uploads(&self, session: &str, editor: &str) -> Result<Vec<Operation>> {
        let key = self.draft_key("agent", session, editor).await?;
        self.0.journal.pending_uploads(&self.0.source, &key).await
    }
    /// In-process invalidation only. Read the original journal after every wake.
    /// Subscribe before the first read; a new ScopedHost shares this same sender.
    pub fn watch_uploads(&self) -> tokio::sync::watch::Receiver<()> {
        self.0.upload_updates.subscribe()
    }
    fn notify_uploads(&self) {
        self.0.upload_updates.send_replace(());
    }
    pub async fn operation_for_upload(
        &self,
        session: &str,
        editor: &str,
        id: Uuid,
    ) -> Result<Operation> {
        let key = self.draft_key("agent", session, editor).await?;
        let operation = self.operation(id).await?;
        journal::validate_upload(&operation, &key)?;
        Ok(operation)
    }
    /// Exact lookup distinguishes a pre-reservation selection failure from an
    /// unknown original upload. List truncation and lookup errors are not absence.
    pub async fn find_upload(
        &self,
        session: &str,
        editor: &str,
        id: Uuid,
    ) -> Result<Option<Operation>> {
        let key = self.draft_key("agent", session, editor).await?;
        let operation = self.0.journal.find(&self.0.source, id).await?;
        if let Some(operation) = &operation {
            journal::validate_upload(operation, &key)?;
        }
        Ok(operation)
    }
    /// Reserve a shell control attempt separately from composer draft sends.
    pub async fn control(&self, id: Uuid, method: &str, input: Value) -> Result<Mutation> {
        self.control_with_resources(id, method, input, Attachments::new())
            .await
    }
    pub async fn control_with_resources(
        &self,
        id: Uuid,
        method: &str,
        input: Value,
        resources: Attachments,
    ) -> Result<Mutation> {
        if !CONTROL_METHODS.contains(&method) {
            return Err("unsupported agent control method".into());
        }
        let owner = self.service_owner("agent").await?;
        let correlation = control_correlation(method, &input, &owner)?;
        // Some controls are scoped to the Host, rather than a Session.
        let session_id = if matches!(
            method,
            "create" | "openBot" | "schedule" | "project" | "changeSessionGroup"
        ) {
            None
        } else {
            Some(
                input
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or("agent control requires a sessionId")?
                    .to_owned(),
            )
        };
        self.mutation(
            id,
            "agent",
            method,
            input,
            resources,
            session_id,
            correlation,
        )
        .await
    }

    pub async fn terminal_mutation(
        &self,
        id: Uuid,
        method: &str,
        input: Value,
        session: &str,
    ) -> Result<Mutation> {
        if !TERMINAL_METHODS.contains(&method) {
            return Err("unsupported terminal mutation method".into());
        }
        let owner = self.service_owner("terminal").await?;
        self.mutation(
            id,
            "terminal",
            method,
            input,
            Attachments::new(),
            Some(session.into()),
            owner.correlation(TERMINAL_KIND),
        )
        .await
    }
    async fn workspace_owner(&self) -> Result<String> {
        let owner = self.service_owner("agent").await?;
        serde_json::to_string(&(&self.0.source.state_domain, self.0.source.deployment, owner))
            .map_err(|error| error.to_string())
    }

    pub async fn recent_workspaces(&self) -> Result<Vec<RecentWorkspace>> {
        self.0
            .journal
            .recent_workspaces(&self.workspace_owner().await?)
            .await
    }

    /// Move a directory to the front of the recent folders.
    pub async fn set_recent_workspace(&self, path: String) -> Result<Vec<RecentWorkspace>> {
        self.0
            .journal
            .set_recent_workspace(self.workspace_owner().await?, path)
            .await
    }

    pub async fn recent_model(&self) -> Result<Option<RecentModel>> {
        self.0
            .journal
            .recent_model(&self.workspace_owner().await?)
            .await
    }

    pub async fn set_recent_model(&self, model: RecentModel) -> Result<RecentModel> {
        self.0
            .journal
            .set_recent_model(self.workspace_owner().await?, model)
            .await
    }

    async fn draft_key(&self, endpoint: &str, session: &str, editor: &str) -> Result<DraftKey> {
        let host = self.0.host.lock().await;
        let target = host.catalogue().describe(endpoint)?;
        DraftKey::new(
            &self.0.source,
            &target.provider,
            &target.export,
            session,
            editor,
        )
    }
    pub async fn load_draft(
        &self,
        endpoint: &str,
        session: &str,
        editor: &str,
    ) -> Result<Option<Draft>> {
        let key = self.draft_key(endpoint, session, editor).await?;
        self.0.journal.load_draft(&key).await
    }
    pub async fn save_draft(
        &self,
        endpoint: &str,
        session: &str,
        editor: &str,
        expected_revision: Option<u64>,
        edit: DraftEdit,
    ) -> Result<Draft> {
        let key = self.draft_key(endpoint, session, editor).await?;
        let adopted = !edit.settled_uploads.is_empty();
        let saved = self
            .0
            .journal
            .save_draft(&key, expected_revision, edit)
            .await?;
        if adopted {
            self.notify_uploads();
        }
        Ok(saved)
    }
    /// Transfer one saved draft to a recoverable send before opening a Host call.
    #[allow(clippy::too_many_arguments)]
    pub async fn reserve_send_draft(
        &self,
        id: Uuid,
        endpoint: &str,
        session: &str,
        editor: &str,
        revision: u64,
        selection: Value,
    ) -> Result<DraftSend> {
        let key = self.draft_key(endpoint, session, editor).await?;
        let draft = self
            .0
            .journal
            .load_draft(&key)
            .await?
            .ok_or("saved draft not found")?;
        if draft.revision != revision {
            return Err("saved draft revision changed before sending".into());
        }
        if draft.text.trim().is_empty() && draft.attachments.is_empty() && draft.quotes.is_empty() {
            return Err("saved draft is empty or already consumed".into());
        }
        if !selection.is_object() {
            return Err("send selection must be an object".into());
        }
        let snapshot = journal::SendSnapshot { draft, selection };
        let operation = Operation {
            id,
            host: self.0.source.clone(),
            endpoint: endpoint.into(),
            method: "send".into(),
            session_id: Some(session.into()),
            correlation: serde_json::to_value(snapshot).map_err(error)?,
            draft: Some(DraftReference { key, revision }),
            upload: None,
            abandoned: false,
            reference: None,
            receipt: None,
        };
        let preparation = self
            .0
            .journal
            .preparation_lease(false)
            .await?
            .expect("shared preparation lease");
        self.0.journal.reserve_send(&operation).await?;
        Ok(DraftSend {
            client: self.clone(),
            operation,
            preparation,
        })
    }

    /// Retry only a known unsent attempt, preserving its content and the new editor draft.
    pub async fn retry_send(
        &self,
        original: Uuid,
        id: Uuid,
        selection: Value,
    ) -> Result<DraftSend> {
        let previous = self.operation(original).await?;
        if previous.draft.is_none()
            || previous.method != "send"
            || (!journal::retryable_send(&previous)
                && self.send_delivery(original).await? != SendDelivery::Cancelled)
        {
            return Err("original send must be confirmed unsent before retrying".into());
        }
        if !selection.is_object() {
            return Err("send selection must be an object".into());
        }
        let mut snapshot: journal::SendSnapshot =
            serde_json::from_value(previous.correlation).map_err(error)?;
        snapshot.selection = selection;
        let operation = Operation {
            id,
            host: previous.host,
            endpoint: previous.endpoint,
            method: previous.method,
            session_id: previous.session_id,
            correlation: serde_json::to_value(snapshot).map_err(error)?,
            draft: previous.draft,
            upload: None,
            abandoned: false,
            reference: None,
            receipt: None,
        };
        let preparation = self
            .0
            .journal
            .preparation_lease(false)
            .await?
            .expect("shared preparation lease");
        self.0.journal.retry_send(original, &operation).await?;
        Ok(DraftSend {
            client: self.clone(),
            operation,
            preparation,
        })
    }

    /// Observe delivery using the native message ledger, independently of the queue view.
    pub async fn send_delivery(&self, id: Uuid) -> Result<SendDelivery> {
        let operation = self.operation(id).await?;
        let Some((message, mut revision)) = journal::queued_send(&operation) else {
            return Ok(SendDelivery::Unknown);
        };
        loop {
            let reply = self
                .query(
                    &operation.endpoint,
                    "queueMessage",
                    serde_json::json!({
                        "sessionId": operation.session_id,
                        "messageId": message,
                        "expectedRevision": revision,
                    }),
                )
                .await?;
            match reply["kind"].as_str() {
                Some("ready") => return Ok(SendDelivery::Accepted),
                Some("revision_conflict") => {
                    revision = reply["actual"].as_u64().ok_or("invalid queue revision")?;
                }
                Some("missing") => {
                    return match reply["reason"].as_str() {
                        Some("delivered") => {
                            self.0.journal.dismiss_send(id).await?;
                            Ok(SendDelivery::Delivered)
                        }
                        Some("cancelled") => Ok(SendDelivery::Cancelled),
                        Some("unknown") => Ok(SendDelivery::Unknown),
                        _ => Err("invalid message delivery reason".into()),
                    };
                }
                _ => return Err("invalid message delivery result".into()),
            }
        }
    }

    /// Restore a confirmed unsent message and its verified attachments into the
    /// persisted draft and dismiss the pending send in a single journal transaction.
    pub async fn restore_send(
        &self,
        original: Uuid,
        endpoint: &str,
        session: &str,
        editor: &str,
        expected: Option<u64>,
    ) -> Result<Draft> {
        let key = self.draft_key(endpoint, session, editor).await?;
        let previous = self.operation(original).await?;
        if previous.draft.as_ref().map(|draft| &draft.key) != Some(&key)
            || previous.method != "send"
            || (!journal::retryable_send(&previous)
                && self.send_delivery(original).await? != SendDelivery::Cancelled)
        {
            return Err("original send must be confirmed unsent before restoring".into());
        }
        self.0
            .journal
            .restore_send(&self.0.source, &key, original, expected)
            .await
    }

    /// Dismiss presentation without cancelling or changing the original outcome.
    pub async fn dismiss_send(&self, id: Uuid) -> Result<()> {
        let operation = self.operation(id).await?;
        if operation.draft.is_none() || operation.method != "send" {
            return Err("original operation is not a draft send".into());
        }
        self.0.journal.dismiss_send(id).await
    }

    pub async fn operation(&self, id: Uuid) -> Result<Operation> {
        self.0.journal.load(&self.0.source, id).await
    }
    /// A settled or abandoned original still retains its control owner.
    pub async fn operation_for_control(&self, id: Uuid) -> Result<Operation> {
        let operation = self.operation(id).await?;
        let owner = self.service_owner("agent").await?;
        let correlation = control_correlation(&operation.method, &operation.correlation, &owner);
        if operation.draft.is_some()
            || operation.endpoint != "agent"
            || !CONTROL_METHODS.contains(&operation.method.as_str())
            || correlation.ok().as_ref() != Some(&operation.correlation)
        {
            return Err("original client operation belongs to another control owner".into());
        }
        Ok(operation)
    }
    /// This shell's user-initiated unsettled controls on the current Host deployment.
    /// Automatic predictions retain their receipts without prompting for manual recovery.
    pub async fn pending_controls(&self) -> Result<Vec<Operation>> {
        let owner = self.service_owner("agent").await?;
        Ok(self
            .0
            .journal
            .pending_controls(&self.0.source, &owner)
            .await?
            .into_iter()
            .filter(|operation| {
                !matches!(
                    operation.method.as_str(),
                    "predictNextMessage"
                        | "testScheduleScript"
                        | "githubSubmitReview"
                        | "githubReplyComment"
                        | "githubCommentPullRequest"
                )
            })
            .collect())
    }
    /// Stop prompting for this original without cancelling, replaying, or changing its outcome.
    pub async fn dismiss_control(&self, id: Uuid) -> Result<()> {
        let operation = self.operation_for_control(id).await?;
        if operation.reference.is_none() {
            return Err("unprepared controls must be abandoned before dismissing".into());
        }
        self.0.journal.dismiss_control(id).await
    }
    /// A settled or abandoned Settings attempt retains its original owner.
    pub async fn operation_for_settings(&self, id: Uuid) -> Result<Operation> {
        let operation = self.operation(id).await?;
        let owner = self.service_owner(&operation.endpoint).await?;
        if !settings_owner(&operation, &owner) {
            return Err("original client operation belongs to another settings owner".into());
        }
        Ok(operation)
    }
    /// Unsettled terminal attempts for this exact Host and immutable Agent session.
    pub async fn pending_terminals(&self, session: &str) -> Result<Vec<Operation>> {
        let owner = self.service_owner("terminal").await?;
        self.0
            .journal
            .pending_terminals(&self.0.source, session, &owner)
            .await
    }

    pub async fn operation_for_terminal(&self, id: Uuid, session: &str) -> Result<Operation> {
        let operation = self.operation(id).await?;
        let owner = self.service_owner("terminal").await?;
        if operation.endpoint != "terminal"
            || operation.session_id.as_deref() != Some(session)
            || operation.draft.is_some()
            || operation.upload.is_some()
            || !TERMINAL_METHODS.contains(&operation.method.as_str())
            || operation.correlation != owner.correlation(TERMINAL_KIND)
        {
            return Err("original terminal action belongs to another owner".into());
        }
        Ok(operation)
    }
    /// Unsettled Settings attempts for this exact Host deployment.
    pub async fn pending_settings(&self) -> Result<Vec<Operation>> {
        let owners = {
            let host = self.0.host.lock().await;
            SETTINGS_ENDPOINTS
                .iter()
                .filter_map(|endpoint| host.catalogue().describe(endpoint).ok())
                .map(ServiceOwner::from_description)
                .collect::<Vec<_>>()
        };
        Ok(self
            .0
            .journal
            .pending_settings(&self.0.source, &owners)
            .await?
            .into_iter()
            .filter(|operation| {
                !(operation.endpoint == "agent"
                    && matches!(
                        operation.method.as_str(),
                        "saveGitHubToken" | "deleteGitHubToken"
                    ))
            })
            .collect())
    }
    /// Pending plugin operations belong to a stable UI instance, across package
    /// and binding updates. Endpoint aliases are never recovery identities.
    pub async fn pending_ui(&self, instance: &InstanceId) -> Result<Vec<Operation>> {
        self.0.journal.pending_ui(&self.0.source, instance).await
    }

    pub async fn operation_for_ui(&self, instance: &InstanceId, id: Uuid) -> Result<Operation> {
        let operation = self.operation(id).await?;
        if operation.correlation.get("kind").and_then(Value::as_str) != Some("ui")
            || operation.correlation.get("instance")
                != Some(&serde_json::to_value(instance).map_err(error)?)
        {
            return Err("original client operation belongs to another UI instance".into());
        }
        Ok(operation)
    }

    /// Check the immutable product owner independently of a mutable pending list.
    /// A settled or abandoned original still belongs to the same draft editor.
    pub async fn operation_for_draft(
        &self,
        endpoint: &str,
        session: &str,
        editor: &str,
        id: Uuid,
    ) -> Result<Operation> {
        let key = self.draft_key(endpoint, session, editor).await?;
        let operation = self.operation(id).await?;
        if operation.draft.as_ref().map(|draft| &draft.key) != Some(&key) {
            return Err("original client operation belongs to another draft owner".into());
        }
        Ok(operation)
    }
    /// Atomically fence an attempt with no committed original reference. If
    /// preparation won that race, the returned operation remains recovery-only.
    /// This never authorizes resending the same ID or acknowledges physical cleanup.
    pub async fn abandon_unprepared(&self, id: Uuid) -> Result<Operation> {
        let operation = self.0.journal.abandon(&self.0.source, id).await?;
        if operation.upload.is_some() {
            self.notify_uploads();
        }
        if operation.abandoned {
            let mut owners = vec![self.clone()];
            owners.extend(self.0.children.lock().await.values().cloned());
            for owner in owners {
                let requests: Vec<_> = owner
                    .0
                    .requests
                    .lock()
                    .await
                    .values()
                    .filter(|request| request.operation == Some(id))
                    .cloned()
                    .collect();
                for request in requests {
                    request.stop.cancel();
                }
            }
        }
        Ok(operation)
    }
    /// Unacknowledged send presentations, including failures with frozen content.
    pub async fn pending_operations(
        &self,
        endpoint: &str,
        session: &str,
        editor: &str,
    ) -> Result<Vec<Operation>> {
        let key = self.draft_key(endpoint, session, editor).await?;
        self.0.journal.pending(&self.0.source, &key).await
    }
    /// Query only the exact reference recorded before confirmation. A missing or
    /// unknown receipt never authorizes replay of the business method.
    pub async fn recover(&self, id: Uuid) -> Result<OperationReply> {
        let mut operation = self.operation(id).await?;
        if operation.reference.is_none() {
            let _lease = self
                .0
                .journal
                .preparation_lease(true)
                .await?
                .ok_or("client journal still has active preparation")?;
            operation = self.abandon_unprepared(id).await?;
        }
        let original = operation
            .reference
            .as_ref()
            .ok_or("client operation ended before dispatch")?;
        let reader = match &self.0.parent {
            Some((owner, _)) => Self(owner.upgrade().ok_or("original receipt reader is closed")?),
            None => self.clone(),
        };
        let value = reader
            .query(
                &reader.0.receipts,
                "read",
                serde_json::to_value(original).map_err(error)?,
            )
            .await?;
        let reply: OperationReply = serde_json::from_value(value).map_err(error)?;
        if &reply.reference != original {
            return Err("Host receipt differs from the original client operation".into());
        }
        self.0.journal.observe(&operation, &reply.receipt).await?;
        if operation.upload.is_some() {
            self.notify_uploads();
        }
        Ok(reply)
    }
    pub async fn subscribe(
        &self,
        endpoint: &str,
        method: &str,
        input: Value,
    ) -> Result<Subscription> {
        let (request, _) = self
            .open(endpoint, method, input, Attachments::new(), None)
            .await?;
        let mut state = request.state.lock().await;
        let result = tokio::select! {
            biased;
            () = request.stop.cancelled() => Err("client subscription cancelled".into()),
            result = async {
                state.call.start().await?;
                match state.call.receive().await? {
                    Reply::Subscribed => { state.phase = Phase::Streaming; Ok(()) },
                    Reply::Aborted { reason, cleanup } | Reply::BindingRetired { reason, cleanup } => { cleanup?; Err(reason) }
                    _ => Err("Host method is not a subscription".into()),
                }
            } => result,
        };
        if result.is_err() {
            let _ = state.call.close().await;
        }
        self.release_if_clean(&request, &state).await;
        drop(state);
        result?;
        Ok(Subscription {
            client: self.clone(),
            request,
        })
    }
    pub async fn pending_requests(&self) -> usize {
        self.0.requests.lock().await.len()
    }
    /// Retire captured bindings without cancelling accepted mutations. Read calls
    /// stop immediately; original mutations retain this session until they settle.
    pub async fn retire(&self) -> Result<()> {
        self.0.opening_stop.cancel();
        let reads: Vec<_> = {
            let _host = self.0.host.lock().await;
            self.0.openings.settle().await.map_err(error)?;
            self.0
                .requests
                .lock()
                .await
                .values()
                .filter(|request| request.operation.is_none())
                .cloned()
                .collect()
        };
        for request in &reads {
            request.stop.cancel();
        }
        for request in reads {
            let mut state = request.state.lock().await;
            let _ = self.drain_request(&request, &mut state).await;
            self.release_if_clean(&request, &state).await;
        }
        loop {
            let changed = self.0.requests_changed.notified();
            let pending = self.0.requests.lock().await.values().any(|request| {
                request.operation.is_some() && !request.observation_ended.load(Ordering::Acquire)
            });
            if !pending {
                break;
            }
            tokio::select! {
                () = changed => {},
                () = self.0.shutdown.cancelled() => break,
            }
        }
        self.close().await
    }

    /// Request cancellation and drain this exact session. A recovered business
    /// result does not prove physical cleanup; only this session's own close ack
    /// can release disconnected requests. Retain the scope if this returns an error.
    pub async fn close(&self) -> Result<()> {
        self.close_session(false).await
    }

    /// Close this desktop's session and ask its ephemeral Host to quit if it is unshared.
    pub async fn quit_ephemeral(&self) -> Result<()> {
        self.close_session(true).await
    }

    async fn close_session(&self, quit_ephemeral: bool) -> Result<()> {
        self.0.opening_stop.cancel();
        self.0.shutdown.cancel();
        let mut host = self.0.host.lock().await;
        for request in self.0.requests.lock().await.values() {
            request.stop.cancel();
        }
        self.0.openings.settle().await.map_err(error)?;
        let children: Vec<_> = self.0.children.lock().await.values().cloned().collect();
        for child in &children {
            let _ = Box::pin(child.close()).await;
        }
        let requests: Vec<_> = self.0.requests.lock().await.values().cloned().collect();
        for request in &requests {
            request.stop.cancel();
        }
        // Closing the anchor revokes transport reply delivery. Drain original
        // Calls first so their business receipts survive session shutdown.
        for request in requests {
            let mut state = request.state.lock().await;
            let _ = self.drain_request(&request, &mut state).await;
            self.release_if_clean(&request, &state).await;
        }
        if quit_ephemeral {
            host.quit_ephemeral().await?;
        } else {
            host.close().await?;
        }
        self.0.requests.lock().await.clear();
        self.0.requests_changed.notify_waiters();
        for child in children {
            child.0.requests.lock().await.clear();
            child.0.requests_changed.notify_waiters();
        }
        self.0.children.lock().await.clear();
        if let Some((owner, id)) = &self.0.parent
            && let Some(owner) = owner.upgrade()
        {
            owner.children.lock().await.remove(id);
        }
        Ok(())
    }
}

/// Current native disposition of an accepted message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SendDelivery {
    Accepted,
    Delivered,
    Cancelled,
    Unknown,
}

/// A locally frozen send. Its lease prevents recovery from abandoning a live preparation.
pub struct DraftSend {
    client: Client,
    operation: Operation,
    preparation: std::fs::File,
}
impl DraftSend {
    pub fn id(&self) -> Uuid {
        self.operation.id
    }

    pub async fn open(self) -> Result<Mutation> {
        let snapshot: journal::SendSnapshot =
            serde_json::from_value(self.operation.correlation.clone()).map_err(error)?;
        let mut input = snapshot
            .selection
            .as_object()
            .cloned()
            .ok_or("send selection must be an object")?;
        input.insert(
            "sessionId".into(),
            serde_json::to_value(&self.operation.session_id).map_err(error)?,
        );
        input.insert("message".into(), Value::String(snapshot.draft.text));
        input.insert(
            "quotes".into(),
            serde_json::to_value(snapshot.draft.quotes).map_err(error)?,
        );
        input.insert(
            "mentions".into(),
            serde_json::to_value(snapshot.draft.mentions).map_err(error)?,
        );
        input.insert(
            "replyTo".into(),
            serde_json::to_value(snapshot.draft.reply_to).map_err(error)?,
        );
        input.insert(
            "attachments".into(),
            serde_json::to_value(
                snapshot
                    .draft
                    .attachments
                    .iter()
                    .map(|attachment| &attachment.id)
                    .collect::<Vec<_>>(),
            )
            .map_err(error)?,
        );
        self.client
            .open_mutation(
                self.operation,
                Value::Object(input),
                Attachments::new(),
                self.preparation,
            )
            .await
    }
}

/// A handle into the shell scope's original request, not a replayable command.
pub struct Mutation {
    client: Client,
    request: Arc<Request>,
    operation: Operation,
    description: Description,
    recovery: Value,
}
impl Drop for Mutation {
    fn drop(&mut self) {
        self.request.end_observation();
        self.client.0.requests_changed.notify_waiters();
    }
}

/// One observation from the original mutation. Cleanup never replaces its business receipt.
#[derive(Debug)]
pub enum MutationEvent {
    Progress(Value),
    /// The original preparation was cleanly aborted before confirmation began.
    NotDispatched,
    Finished {
        reply: Box<OperationReply>,
        cleanup: Result<()>,
    },
}
impl Mutation {
    pub fn id(&self) -> Uuid {
        self.operation.id
    }
    pub async fn prepare(&self) -> Result<Operation> {
        let mut state = self.request.state.lock().await;
        if state.phase != Phase::New {
            return Err("client mutation has already started; recover or close it".into());
        }
        state.phase = Phase::Preparing;
        let result = tokio::select! {
            biased;
            () = self.request.stop.cancelled() => Err("client mutation preparation cancelled".into()),
            result = async {
                state.call.start().await?;
                let reference = match state.call.receive().await? {
                    Reply::Prepared { reference } => reference,
                    Reply::Aborted { reason, cleanup } | Reply::BindingRetired { reason, cleanup } => { cleanup?; return Err(reason); }
                    _ => return Err("Host method is not a mutation".into()),
                };
                let contract = RecoveryContract::for_method(&self.description.contract, &self.operation.method).map_err(error)?;
                // The connection's source witness predates live configuration edits.
                // The Host freezes the selected consumer's revision in this original receipt.
                if reference.source.state_domain != self.operation.host.state_domain
                    || reference.source.deployment != self.operation.host.deployment
                    || reference.namespace != self.description.provider
                    || reference.export != self.description.export || reference.method != self.operation.method || reference.contract != contract {
                    return Err("Host preparation differs from the original client target".into());
                }
                if self.operation.draft.as_ref().is_some_and(|draft| !draft.key.matches(&reference))
                    || self.operation.upload.as_ref().is_some_and(|upload| !upload.key.matches(&reference)) {
                    return Err("Host preparation belongs to another draft owner".into());
                }
                self.client.0.journal.prepared(self.operation.id, &reference).await?;
                self.request.preparation.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                if self.operation.upload.is_some() { self.client.notify_uploads(); }
                state.phase = Phase::Prepared;
                self.client.operation(self.operation.id).await
            } => result,
        };
        if result.is_err() {
            state.phase = Phase::Interrupted;
            let _ = self.client.drain_request(&self.request, &mut state).await;
        }
        self.client.release_if_clean(&self.request, &state).await;
        result
    }
    /// Confirm only after successful durable preparation. Cancellation of this
    /// observer leaves the original Call in the shell scope and fences a second confirm.
    pub async fn confirm(&self) -> Result<OperationReply> {
        let mut event = self.next_step(true).await?;
        loop {
            match event {
                Some(MutationEvent::Progress(_)) => event = self.next().await?,
                Some(MutationEvent::Finished { reply, .. }) => {
                    return Ok(*reply);
                }
                Some(MutationEvent::NotDispatched) => {
                    return Err("client mutation was cancelled before dispatch".into());
                }
                None => return Err("client mutation ended without a business receipt".into()),
            }
        }
    }
    /// Read one original progress item or final receipt, confirming once on the first read.
    /// A dropped observation cannot continue or confirm again; close or recover its receipt.
    pub async fn next(&self) -> Result<Option<MutationEvent>> {
        self.next_step(false).await
    }
    /// Request cancellation of this exact call. Continue reading its original final receipt.
    pub fn request_cancel(&self) {
        self.request.stop.cancel();
    }
    async fn next_step(&self, first: bool) -> Result<Option<MutationEvent>> {
        let mut state = self.request.state.lock().await;
        if first && state.phase != Phase::Prepared {
            return Err("client mutation is not durably prepared".into());
        }
        let confirm = match &state.phase {
            Phase::Prepared => true,
            Phase::Confirming => false,
            Phase::Complete => return Ok(None),
            _ => return Err("original mutation lost its observer; close or recover it".into()),
        };
        state.phase = Phase::Pulling;
        // Only the wire observation races cancellation. Once a final business reply
        // arrives, recording it must finish even if cancellation wins afterwards.
        let received = tokio::select! {
            biased;
            () = self.request.stop.cancelled() => None,
            result = async {
                if confirm {
                    state.call.confirm(self.recovery.clone()).await
                } else {
                    state.call.receive().await
                }
            } => Some(result),
        };
        let result = async {
            match received {
                Some(Ok(Reply::Progress { value })) => {
                    state.phase = Phase::Confirming;
                    Ok(Some(MutationEvent::Progress(value)))
                }
                Some(Ok(Reply::Mutation { reply, cleanup })) => {
                    self.client.observe_mutation(&self.request, &reply).await?;
                    state.phase = Phase::Complete;
                    Ok(Some(MutationEvent::Finished { reply, cleanup }))
                }
                received => {
                    let failure = match received {
                        Some(Err(error)) => Some(error),
                        Some(Ok(
                            Reply::Aborted { reason, cleanup }
                            | Reply::BindingRetired { reason, cleanup },
                        )) => Some(cleanup.err().unwrap_or(reason)),
                        Some(Ok(_)) => {
                            Some("Host mutation did not return its original receipt".into())
                        }
                        None => None,
                    };
                    match self.client.drain_request(&self.request, &mut state).await {
                        Ok(Drained::Finished { reply, cleanup }) => {
                            Ok(Some(MutationEvent::Finished { reply, cleanup }))
                        }
                        Ok(Drained::NotDispatched) => Ok(Some(MutationEvent::NotDispatched)),
                        Ok(Drained::Closed { cleanup }) => {
                            cleanup?;
                            failure.map_or(Ok(None), Err)
                        }
                        Err(error) => Err(failure.unwrap_or(error)),
                    }
                }
            }
        }
        .await;
        self.client.release_if_clean(&self.request, &state).await;
        result
    }
    /// Release a presentation observer without submitting an unconfirmed call
    /// or cancelling work whose confirmation has already begun.
    pub async fn detach(&self) -> Result<()> {
        let mut state = self.request.state.lock().await;
        let result = if matches!(state.phase, Phase::New | Phase::Prepared) {
            self.client
                .drain_request(&self.request, &mut state)
                .await
                .and_then(|drained| match drained {
                    Drained::Finished { cleanup, .. } | Drained::Closed { cleanup } => cleanup,
                    Drained::NotDispatched => Ok(()),
                })
        } else {
            loop {
                if state.phase == Phase::Complete {
                    break Ok(());
                }
                let received = tokio::select! {
                    biased;
                    () = self.request.stop.cancelled() => {
                        break self.client.drain_request(&self.request, &mut state).await.and_then(|drained| match drained {
                            Drained::Finished { cleanup, .. } | Drained::Closed { cleanup } => cleanup,
                            Drained::NotDispatched => Ok(()),
                        });
                    }
                    result = state.call.receive() => result,
                };
                match received {
                    Ok(Reply::Progress { .. }) => state.phase = Phase::Confirming,
                    Ok(Reply::Mutation { reply, cleanup }) => {
                        let recorded = self.client.observe_mutation(&self.request, &reply).await;
                        state.phase = Phase::Complete;
                        break recorded.and(cleanup);
                    }
                    Ok(
                        Reply::Aborted { reason, cleanup }
                        | Reply::BindingRetired { reason, cleanup },
                    ) => {
                        state.phase = Phase::Complete;
                        break Err(cleanup.err().unwrap_or(reason));
                    }
                    Ok(_) => break Err("Host mutation did not return its original receipt".into()),
                    Err(error) => break Err(error),
                }
            }
        };
        self.request.end_observation();
        self.client.0.requests_changed.notify_waiters();
        self.client.release_if_clean(&self.request, &state).await;
        result
    }

    /// Lose only the physical observer. The shell still owns the original request.
    pub async fn disconnect(&self) -> Result<()> {
        let mut state = self.request.state.lock().await;
        let undispatched = state
            .call
            .awaiting_confirmation()
            .then(|| state.call.reference().cloned())
            .flatten();
        state.call.disconnect();
        state.phase = Phase::Interrupted;
        let recorded = if let Some(reference) = undispatched {
            // Disconnect fences this caller from ever confirming. It does not
            // acknowledge remote cleanup of the prepared call.
            self.client
                .0
                .journal
                .abandon_undispatched(&self.client.0.source, self.operation.id, &reference)
                .await
                .map(|_| ())
        } else {
            Ok(())
        };
        self.client.release_if_clean(&self.request, &state).await;
        recorded
    }
    pub async fn close(&self) -> Result<()> {
        self.request_cancel();
        let mut state = self.request.state.lock().await;
        let result = self
            .client
            .drain_request(&self.request, &mut state)
            .await
            .and_then(|drained| match drained {
                Drained::Finished { cleanup, .. } | Drained::Closed { cleanup } => cleanup,
                Drained::NotDispatched => Ok(()),
            });
        self.client.release_if_clean(&self.request, &state).await;
        result
    }
}

pub enum SubscriptionEvent {
    Item(Value),
    Finished(Value),
}
pub struct Subscription {
    client: Client,
    request: Arc<Request>,
}
impl Subscription {
    pub async fn next(&self) -> Result<Option<SubscriptionEvent>> {
        let mut state = self.request.state.lock().await;
        if state.call.cleanup_confirmed() {
            return Ok(None);
        }
        if state.phase != Phase::Streaming {
            return Err(
                "original subscription pull lost its observer; close the subscription".into(),
            );
        }
        state.phase = Phase::Pulling;
        let result = tokio::select! {
            biased;
            () = self.request.stop.cancelled() => Err("client subscription cancelled".into()),
            result = async {
                match state.call.pull().await? {
                    Reply::Item { value } => Ok(Some(SubscriptionEvent::Item(value))),
                    Reply::Finished { result, cleanup } => { cleanup?; Ok(Some(SubscriptionEvent::Finished(result?))) }
                    Reply::Aborted { reason, cleanup } | Reply::BindingRetired { reason, cleanup } => { cleanup?; Err(reason) }
                    _ => Err("Host subscription returned an unexpected response".into()),
                }
            } => result,
        };
        if result.is_err() {
            let _ = state.call.close().await;
        }
        state.phase = if state.call.cleanup_confirmed() {
            Phase::Complete
        } else {
            Phase::Streaming
        };
        self.client.release_if_clean(&self.request, &state).await;
        result
    }
    pub async fn close(&self) -> Result<()> {
        self.request.stop.cancel();
        let mut state = self.request.state.lock().await;
        let result = state.call.close().await;
        self.client.release_if_clean(&self.request, &state).await;
        result
    }
}
fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_host_runtime::{
        application::{
            host::{
                VERSION,
                protocol::{Connected, Opening, Request, Response, SessionControl},
            },
            transport::{Catalogue, wire},
        },
        ipc::LocalListener,
    };
    use serde_json::json;
    use std::time::Duration;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn quit_ephemeral_unblocks_in_flight_refresh() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = dir.path().join("host.sock");
        let mut listener = LocalListener::bind(&socket).unwrap();
        let epoch = Uuid::new_v4();
        let session = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let provider: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let consumer: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let catalogue: Catalogue = serde_json::from_value(json!({
            "endpoints": {
                "receipts": {
                    "provider": provider,
                    "export": "Receipts",
                    "contract": receipt_reader_contract(),
                    "registration_epoch": Uuid::new_v4(),
                }
            }
        }))
        .unwrap();
        let connected = Connected {
            version: VERSION,
            epoch,
            session,
            source: DeploymentRef {
                state_domain: "0".repeat(64),
                deployment,
                revision: 1,
            },
            consumers: BTreeMap::from([("receipts".into(), consumer)]),
            catalogue,
            ui: None,
        };

        let refresh_arrived = Arc::new(Notify::new());
        let server_refresh_arrived = refresh_arrived.clone();
        let server = tokio::spawn(async move {
            let mut anchor = wire::Reader::new(listener.accept().await.unwrap());
            let opening: Opening = anchor.read().await.unwrap();
            assert!(matches!(opening.request, Request::Connect));
            wire::write(&mut anchor.inner, &Response::Connected(connected))
                .await
                .unwrap();

            // Hold the anchor Refresh request open until the separate Quit arrives.
            let control: SessionControl = anchor.read().await.unwrap();
            assert!(matches!(control, SessionControl::Refresh));
            server_refresh_arrived.notify_one();

            let mut quit_channel = wire::Reader::new(listener.accept().await.unwrap());
            let quit_opening: Opening = quit_channel.read().await.unwrap();
            assert!(matches!(
                quit_opening.request,
                Request::Quit {
                    session: s,
                    ephemeral_only: true
                } if s == session
            ));
            wire::write(&mut quit_channel.inner, &Response::Closed)
                .await
                .unwrap();
            drop(anchor);
        });

        let host_client = HostClient::connect(&socket, Some(epoch)).await.unwrap();
        let journal = Journal::open(&dir.path().join("journal.sqlite"))
            .await
            .unwrap();
        let client = Client::new(host_client, journal, "receipts".into()).unwrap();

        let refresh_client = client.clone();
        let refresh_task = tokio::spawn(async move { refresh_client.refresh().await });

        tokio::time::timeout(Duration::from_secs(5), refresh_arrived.notified())
            .await
            .expect("refresh must reach Host anchor");

        tokio::time::timeout(Duration::from_secs(5), client.quit_ephemeral())
            .await
            .expect("quit_ephemeral must not deadlock on in-flight refresh")
            .expect("quit_ephemeral must succeed");

        let refresh_error = tokio::time::timeout(Duration::from_secs(5), refresh_task)
            .await
            .expect("refresh must terminate on client close")
            .unwrap()
            .expect_err("refresh must fail when client is closing");
        assert!(
            refresh_error.contains("closing"),
            "unexpected refresh error: {refresh_error}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn close_unblocks_in_flight_refresh() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = dir.path().join("host.sock");
        let mut listener = LocalListener::bind(&socket).unwrap();
        let epoch = Uuid::new_v4();
        let session = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let provider: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let consumer: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let catalogue: Catalogue = serde_json::from_value(json!({
            "endpoints": {
                "receipts": {
                    "provider": provider,
                    "export": "Receipts",
                    "contract": receipt_reader_contract(),
                    "registration_epoch": Uuid::new_v4(),
                }
            }
        }))
        .unwrap();
        let connected = Connected {
            version: VERSION,
            epoch,
            session,
            source: DeploymentRef {
                state_domain: "0".repeat(64),
                deployment,
                revision: 1,
            },
            consumers: BTreeMap::from([("receipts".into(), consumer)]),
            catalogue,
            ui: None,
        };

        let refresh_arrived = Arc::new(Notify::new());
        let server_refresh_arrived = refresh_arrived.clone();
        let server = tokio::spawn(async move {
            let mut anchor = wire::Reader::new(listener.accept().await.unwrap());
            let opening: Opening = anchor.read().await.unwrap();
            assert!(matches!(opening.request, Request::Connect));
            wire::write(&mut anchor.inner, &Response::Connected(connected))
                .await
                .unwrap();

            let control: SessionControl = anchor.read().await.unwrap();
            assert!(matches!(control, SessionControl::Refresh));
            server_refresh_arrived.notify_one();

            let mut close_channel = wire::Reader::new(listener.accept().await.unwrap());
            let close_opening: Opening = close_channel.read().await.unwrap();
            assert!(matches!(
                close_opening.request,
                Request::CloseSession { session: s } if s == session
            ));
            wire::write(&mut close_channel.inner, &Response::Closed)
                .await
                .unwrap();
            drop(anchor);
        });

        let host_client = HostClient::connect(&socket, Some(epoch)).await.unwrap();
        let journal = Journal::open(&dir.path().join("journal.sqlite"))
            .await
            .unwrap();
        let client = Client::new(host_client, journal, "receipts".into()).unwrap();

        let refresh_client = client.clone();
        let refresh_task = tokio::spawn(async move { refresh_client.refresh().await });

        tokio::time::timeout(Duration::from_secs(5), refresh_arrived.notified())
            .await
            .expect("refresh must reach Host anchor");

        tokio::time::timeout(Duration::from_secs(5), client.close())
            .await
            .expect("close must not deadlock on in-flight refresh")
            .expect("close must succeed via CloseSession");

        let refresh_error = tokio::time::timeout(Duration::from_secs(5), refresh_task)
            .await
            .expect("refresh must terminate on client close")
            .unwrap()
            .expect_err("refresh must fail when client is closing");
        assert!(
            refresh_error.contains("closing"),
            "unexpected refresh error: {refresh_error}"
        );
        server.await.unwrap();
    }

    struct Utf8Secret(String);
    impl ReadResource for Utf8Secret {
        fn encoding(&self) -> ResourceEncoding {
            ResourceEncoding::Utf8
        }
        fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
            text_resource_type()
        }
        fn bytes(&self) -> usize {
            self.0.len()
        }
        fn metadata(&self) -> Value {
            json!({})
        }
        fn read(&self, range: std::ops::Range<usize>) -> Result<Vec<u8>> {
            self.0
                .get(range)
                .map(|s| s.as_bytes().to_vec())
                .ok_or_else(|| "out of bounds".into())
        }
    }

    fn channel_save_secret(value: &str) -> Attachments {
        Attachments::from([(
            "secret".into(),
            Arc::new(Utf8Secret(value.to_owned())) as Arc<dyn ReadResource>,
        )])
    }

    fn settings_channel_save_contract() -> maka_plugin_core::contract::Contract {
        serde_json::from_value(json!({
            "name": "maka.settings.Settings",
            "version": 1,
            "transport": "remote",
            "interface": {
                "kind": "service",
                "methods": {
                    "channelSave": {
                        "mode": "mutation",
                        "input": { "type": "object" },
                        "output": { "type": "object" },
                        "resources": {
                            "secret": {
                                "type": { "name": "maka.text.utf8", "version": 1 },
                                "optional": true
                            }
                        }
                    }
                }
            }
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn settings_mutation_channel_save_validates_attachments_and_routes_on_ui_child() {
        use maka_host_runtime::application::host::protocol::UiConnection;

        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = dir.path().join("host.sock");
        let mut listener = LocalListener::bind(&socket).unwrap();
        let epoch = Uuid::new_v4();
        let root_session = Uuid::new_v4();
        let ui_session = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let provider: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let consumer: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let ui_instance: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let source = DeploymentRef {
            state_domain: "1".repeat(64),
            deployment,
            revision: 1,
        };
        let catalogue: Catalogue = serde_json::from_value(json!({
            "endpoints": {
                "receipts": {
                    "provider": provider,
                    "export": "Receipts",
                    "contract": receipt_reader_contract(),
                    "registration_epoch": Uuid::new_v4(),
                },
                "settings": {
                    "provider": provider,
                    "export": "Settings",
                    "contract": settings_channel_save_contract(),
                    "registration_epoch": Uuid::new_v4(),
                }
            }
        }))
        .unwrap();
        let root_connected = Connected {
            version: VERSION,
            epoch,
            session: root_session,
            source: source.clone(),
            consumers: BTreeMap::from([
                ("receipts".into(), consumer.clone()),
                ("settings".into(), consumer),
            ]),
            catalogue: catalogue.clone(),
            ui: None,
        };
        let ui_catalogue: Catalogue = serde_json::from_value(json!({
            "endpoints": {
                "settings": {
                    "provider": provider,
                    "export": "Settings",
                    "contract": settings_channel_save_contract(),
                    "registration_epoch": Uuid::new_v4(),
                }
            }
        }))
        .unwrap();
        let ui_connected = Connected {
            version: VERSION,
            epoch,
            session: ui_session,
            source: source.clone(),
            consumers: BTreeMap::from([("settings".into(), ui_instance.clone())]),
            catalogue: ui_catalogue,
            ui: Some(UiConnection {
                instance: ui_instance.clone(),
                imports: BTreeMap::from([("settings".into(), vec!["settings".into()])]),
            }),
        };

        let received_sessions = Arc::new(std::sync::Mutex::new(Vec::<Uuid>::new()));
        let server_sessions = received_sessions.clone();
        let server = tokio::spawn(async move {
            let mut root_anchor = wire::Reader::new(listener.accept().await.unwrap());
            let opening: Opening = root_anchor.read().await.unwrap();
            assert!(matches!(opening.request, Request::Connect));
            wire::write(&mut root_anchor.inner, &Response::Connected(root_connected))
                .await
                .unwrap();

            // Accept ConnectUi for UI child session.
            let mut ui_anchor = wire::Reader::new(listener.accept().await.unwrap());
            let ui_open: Opening = ui_anchor.read().await.unwrap();
            assert!(matches!(ui_open.request, Request::ConnectUi { .. }));
            wire::write(&mut ui_anchor.inner, &Response::Connected(ui_connected))
                .await
                .unwrap();

            // Accept 4 valid channelSave calls (3 on root session, 1 on UI child session).
            for _ in 0..4 {
                let mut call_conn = wire::Reader::new(listener.accept().await.unwrap());
                let call_open: Opening = call_conn.read().await.unwrap();
                match call_open.request {
                    Request::Call { session } => {
                        server_sessions.lock().unwrap().push(session);
                    }
                    _ => panic!("expected Request::Call"),
                }
                wire::write(&mut call_conn.inner, &Response::Accepted)
                    .await
                    .unwrap();
            }
            drop(ui_anchor);
            drop(root_anchor);
        });

        let host_client = HostClient::connect(&socket, Some(epoch)).await.unwrap();
        let journal = Journal::open(&dir.path().join("journal.sqlite"))
            .await
            .unwrap();
        let client = Client::new(host_client, journal, "receipts".into()).unwrap();

        // Validation rejections happen before opening a call.
        assert!(
            client
                .settings_mutation(
                    Uuid::new_v4(),
                    "settings",
                    "channelSave",
                    json!({ "credential": "replace" }),
                    Attachments::new(),
                )
                .await
                .is_err()
        );
        assert!(
            client
                .settings_mutation(
                    Uuid::new_v4(),
                    "settings",
                    "channelSave",
                    json!({ "credential": "replace" }),
                    channel_save_secret(""),
                )
                .await
                .is_err()
        );
        assert!(
            client
                .settings_mutation(
                    Uuid::new_v4(),
                    "settings",
                    "channelSave",
                    json!({ "credential": "keep" }),
                    channel_save_secret("should-reject"),
                )
                .await
                .is_err()
        );
        assert!(
            client
                .settings_mutation(
                    Uuid::new_v4(),
                    "settings",
                    "channelSave",
                    json!({ "credential": "delete" }),
                    channel_save_secret("should-reject"),
                )
                .await
                .is_err()
        );
        assert!(
            client
                .settings_mutation(
                    Uuid::new_v4(),
                    "settings",
                    "channelSave",
                    json!({ "credential": "bogus" }),
                    Attachments::new(),
                )
                .await
                .is_err()
        );

        // Bind a UI child session (ApplicationClient::Ui path) before opening valid mutations.
        let (ui_client, imports) = client.bind_ui(source, ui_instance).await.unwrap();
        assert_eq!(imports.get("settings"), Some(&vec!["settings".to_owned()]));

        // Root client: replace (with nonempty secret), keep (no secret), delete (no secret).
        for (input, resources) in [
            (
                json!({ "credential": "replace" }),
                channel_save_secret(r#"{"v":1,"token":"123:AAH_valid_token_123456"}"#),
            ),
            (json!({ "credential": "keep" }), Attachments::new()),
            (json!({ "credential": "delete" }), Attachments::new()),
        ] {
            let op_id = Uuid::new_v4();
            let mutation = client
                .settings_mutation(op_id, "settings", "channelSave", input, resources)
                .await
                .expect("valid channelSave must open cleanly");
            drop(mutation);
            client.abandon_unprepared(op_id).await.unwrap();
        }

        // UI child client: replace with nonempty secret routes cleanly on the bound UI session.
        let ui_op_id = Uuid::new_v4();
        let ui_mutation = ui_client
            .settings_mutation(
                ui_op_id,
                "settings",
                "channelSave",
                json!({ "credential": "replace" }),
                channel_save_secret(r#"{"v":1,"token":"123:AAH_ui_child_token_123456"}"#),
            )
            .await
            .expect("UI child channelSave must route cleanly");
        drop(ui_mutation);
        client.abandon_unprepared(ui_op_id).await.unwrap();

        server.await.unwrap();
        let sessions = received_sessions.lock().unwrap();
        assert_eq!(
            *sessions,
            vec![root_session, root_session, root_session, ui_session]
        );
    }
}
