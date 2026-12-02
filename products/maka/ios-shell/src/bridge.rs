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

use maka_remote_client::{
    Attachments, DeviceIdentity, HostProfile, PairingNameError, PendingPairing, ReadResource,
    RelayAuthorization, RemoteCallHandle, RemoteClientError, RemoteHostConnection,
    RemoteSubscription, SavedHosts, TlsTrust, validate_pairing_name,
};
use nsh_engine::{HostCall, HostChannel, HostSender};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex as SyncMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    runtime::Handle,
    sync::{Mutex, Semaphore, oneshot, watch},
    task::AbortHandle,
};
use tokio_util::sync::CancellationToken;

const PAIR_SCHEME: &str = "maka://pair/v1?payload=";
const PROGRESS_WINDOW: u64 = 8;
const RECEIPT_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const UPLOAD_RECEIPT_TIMEOUT: Duration = Duration::from_secs(15);
const CHAT_MUTATION_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_ACK_STALL_TIMEOUT: Duration = Duration::from_secs(30);
pub const ALLOWED_HOST_CALLS: &[&str] = &[
    "ios.bootstrap",
    "ios.beginPairing",
    "ios.confirmPairing",
    "ios.cancelPairing",
    "ios.connectWebSocket",
    "ios.connectHost",
    "ios.disconnectHost",
    "ios.removeHost",
    "ios.networkChange",
    "ios.renameHost",
    "ios.setFilter",
    "ios.hostQuery",
    "ios.hostMutate",
    "ios.ackMutationProgress",
    "ios.subscribe",
    "ios.unsubscribe",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Begin {
    uri: String,
    relay_url: Option<String>,
    relay_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Confirm {
    pairing_id: u64,
    sas: String,
    device_label: Option<String>,
    host_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Direct {
    endpoint: String,
    bearer: String,
    client_instance: Option<String>,
    root_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Root {
    root_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameHost {
    root_id: String,
    host_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum NameField {
    HostName,
    DeviceLabel,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum NameEditOutcome {
    Saved {
        snapshot: Value,
    },
    InvalidName {
        field: NameField,
        reason: PairingNameError,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConnectHost {
    root_id: String,
    #[serde(default)]
    automatic: bool,
    relay_url: Option<String>,
    relay_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rpc {
    root_id: Option<RootId>,
    anchor_session: Option<String>,
    generation: Option<u64>,
    endpoint: String,
    method: String,
    input: Value,
    subscription_id: Option<String>,
    progress_id: Option<String>,
    prepare_message: Option<MessageKind>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MessageKind {
    Agent,
    Room,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubscriptionHandle {
    root_id: RootId,
    subscription_id: String,
    generation: u64,
}

type RootId = String;

struct Attempt {
    id: u64,
    cancel: CancellationToken,
}

enum Admission {
    Connecting(Attempt),
    Error { reason: String, can_retry: bool },
}

struct Redeeming {
    root: RootId,
    pause_on_save: bool,
}

struct RelayCredential {
    url: String,
    token: String,
}

impl RelayCredential {
    fn authorization(&self) -> RelayAuthorization<'_> {
        RelayAuthorization {
            relay_url: &self.url,
            bearer: &self.token,
        }
    }
}

struct Pending {
    id: u64,
    pairing: PendingPairing,
    credential: Option<Arc<RelayCredential>>,
}

struct ActiveHost {
    image_slots: Arc<Semaphore>,
    id: u64,
    info: Value,
    calls: RemoteCallHandle,
    receipt_scope: Option<ReceiptScope>,
    retired: CancellationToken,
    subscriptions: BTreeMap<String, (u64, AbortHandle)>,
}

impl Drop for ActiveHost {
    fn drop(&mut self) {
        self.retired.cancel();
        for (_, task) in self.subscriptions.values() {
            task.abort();
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ReceiptScope {
    root: String,
    host_peer_id: String,
}

struct UncertainOperation {
    reference: Value,
    upload: Option<UploadReceipt>,
}

struct UploadReceipt {
    reply: oneshot::Sender<Option<Value>>,
    cancel: CancellationToken,
}

#[derive(Clone)]
pub(crate) struct AttachmentHost(Bridge);

pub(crate) struct AttachmentConnection {
    calls: RemoteCallHandle,
    retired: CancellationToken,
    receipt_scope: Option<ReceiptScope>,
}

impl AttachmentHost {
    pub(crate) fn runtime(&self) -> &Handle {
        &self.0.runtime
    }

    pub(crate) fn upload_started(&self, attempt_id: &str) {
        self.0.emit(
            "ios.attachmentProgress",
            json!({"attemptId": attempt_id, "phase": "uploading"}),
        );
    }

    pub(crate) async fn connection(
        &self,
        root: &str,
        generation: u64,
    ) -> Option<AttachmentConnection> {
        let state = self.0.state.lock().await;
        let active = state.current(root, generation)?;
        Some(AttachmentConnection {
            calls: active.calls.clone(),
            retired: active.retired.clone(),
            receipt_scope: active.receipt_scope.clone(),
        })
    }

    pub(crate) async fn receipt(
        &self,
        connection: AttachmentConnection,
        generation: u64,
        attempt_id: &str,
        reference: Value,
        cancel: &CancellationToken,
    ) -> Option<Value> {
        let scope = connection.receipt_scope?;
        if cancel.is_cancelled() {
            return None;
        }
        self.0.emit(
            "ios.attachmentProgress",
            json!({"attemptId": attempt_id, "phase": "confirming"}),
        );
        let (reply, receive) = oneshot::channel();
        let cancel = cancel.child_token();
        self.0
            .register_uncertain_operation(
                generation,
                scope.clone(),
                reference.clone(),
                Some(UploadReceipt {
                    reply,
                    cancel: cancel.clone(),
                }),
            )
            .await;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {}
            _ = self.0.shutdown.cancelled() => {}
            reply = receive => return reply.ok().flatten(),
            _ = tokio::time::sleep(UPLOAD_RECEIPT_TIMEOUT) => {}
        }
        cancel.cancel();
        let mut state = self.0.state.lock().await;
        if let Some(operations) = state.uncertain.get_mut(&scope) {
            operations
                .retain(|operation| operation.upload.is_none() || operation.reference != reference);
            if operations.is_empty() {
                state.uncertain.remove(&scope);
            }
        }
        None
    }
}

impl AttachmentConnection {
    pub(crate) fn calls(&self) -> &RemoteCallHandle {
        &self.calls
    }

    pub(crate) fn retired(&self) -> &CancellationToken {
        &self.retired
    }
}

struct ProgressWindow {
    sent: u64,
    acknowledged: watch::Sender<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressAck {
    delivery_id: u64,
    sequence: u64,
}

#[derive(Default)]
struct State {
    generation: u64,
    pairing: Option<Attempt>,
    pending: Option<Pending>,
    redeeming: BTreeMap<u64, Redeeming>,
    mutation_progress: BTreeMap<u64, ProgressWindow>,
    // The legacy pairing screen also uses cancelPairing for manual WebSocket admission.
    manual: Option<RootId>,
    connections: BTreeMap<RootId, ActiveHost>,
    admissions: BTreeMap<RootId, Admission>,
    profiles: BTreeMap<RootId, HostProfile>,
    credentials: BTreeMap<RootId, Arc<RelayCredential>>,
    filter: Option<RootId>,
    uncertain: BTreeMap<ReceiptScope, Vec<UncertainOperation>>,
}

impl State {
    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    fn cancel_pairing(&mut self) {
        if let Some(pairing) = self.pairing.take() {
            pairing.cancel.cancel();
        }
        self.pending = None;
    }

    fn start_admission(&mut self, root: &str, cancel: CancellationToken) -> u64 {
        self.clear_admission(root);
        let id = self.next_generation();
        self.admissions
            .insert(root.into(), Admission::Connecting(Attempt { id, cancel }));
        id
    }

    fn clear_admission(&mut self, root: &str) {
        if let Some(Admission::Connecting(attempt)) = self.admissions.remove(root) {
            attempt.cancel.cancel();
        }
        if self.manual.as_deref() == Some(root) {
            self.manual = None;
        }
    }

    fn admitting(&self, root: &str, id: u64) -> bool {
        matches!(self.admissions.get(root), Some(Admission::Connecting(attempt)) if attempt.id == id)
    }

    fn remove_connection(&mut self, root: &str) {
        self.connections.remove(root);
    }

    fn latest_connection(&self) -> Option<(&RootId, &ActiveHost)> {
        self.connections.iter().max_by_key(|(_, active)| active.id)
    }

    fn current(&self, root: &str, id: u64) -> Option<&ActiveHost> {
        self.connections.get(root).filter(|active| active.id == id)
    }
}

pub struct HostBridge {
    bridge: Bridge,
}

#[derive(Clone)]
struct Bridge {
    state: Arc<Mutex<State>>,
    identity: Arc<DeviceIdentity>,
    peer_id: Arc<str>,
    saved: Arc<SyncMutex<SavedHosts>>,
    profile_path: PathBuf,
    profile_edits: Arc<Mutex<()>>,
    pending_uri: Arc<SyncMutex<Option<String>>>,
    channel: HostChannel,
    snapshot_revision: Arc<AtomicU64>,
    shutdown: CancellationToken,
    progress_ack_stall_timeout: Duration,
    chat_mutation_timeout: Duration,
    runtime: Handle,
}

struct MutationProgress<'a> {
    sender: HostSender,
    progress_id: &'a str,
    delivery_id: u64,
    retired: CancellationToken,
    ack: watch::Receiver<u64>,
    stalled: AtomicBool,
}

impl MutationProgress<'_> {
    async fn emit(
        &self,
        bridge: &Bridge,
        root: &str,
        generation: u64,
        value: Value,
        requires_observer: bool,
    ) -> Option<u64> {
        if self.stalled.load(Ordering::Relaxed) {
            return None;
        }
        let mut ack = self.ack.clone();
        let mut event = json!({
            "rootId": root, "generation": generation, "progressId": self.progress_id,
            "deliveryId": self.delivery_id,
        });
        event["value"] = value;
        if requires_observer {
            event["requiresObserver"] = true.into();
        }
        loop {
            let mut state = bridge.state.lock().await;
            if self.retired.is_cancelled() || state.current(root, generation).is_none() {
                return None;
            }
            let window = state
                .mutation_progress
                .get_mut(&self.delivery_id)
                .expect("active delivery");
            if window.sent - *ack.borrow_and_update() < PROGRESS_WINDOW {
                let sequence = window.sent + 1;
                event["sequence"] = sequence.into();
                if self
                    .sender
                    .send("ios.mutationProgress", event)
                    .expect("valid progress event name")
                {
                    window.sent = sequence;
                    return Some(sequence);
                }
                return None;
            }
            drop(state);
            // A dead or stalled consumer must not hold up the terminal receipt.
            tokio::select! {
                biased;
                _ = self.retired.cancelled() => return None,
                _ = self.sender.closed() => return None,
                changed = ack.changed() => {
                    if changed.is_err() {
                        return None;
                    }
                }
                _ = tokio::time::sleep(bridge.progress_ack_stall_timeout) => {
                    self.stalled.store(true, Ordering::Relaxed);
                    log::warn!(
                        "iOS mutation progress ACK stalled for Host {root}, delivery {}; continuing without progress",
                        self.delivery_id,
                    );
                    return None;
                }
            }
        }
    }
}

impl HostBridge {
    pub fn attach(
        channel: HostChannel,
        support_dir: PathBuf,
        runtime: Handle,
    ) -> Result<Self, String> {
        Self::attach_with_timeouts(
            channel,
            support_dir,
            runtime,
            PROGRESS_ACK_STALL_TIMEOUT,
            CHAT_MUTATION_TIMEOUT,
        )
    }

    fn attach_with_timeouts(
        channel: HostChannel,
        support_dir: PathBuf,
        runtime: Handle,
        progress_ack_stall_timeout: Duration,
        chat_mutation_timeout: Duration,
    ) -> Result<Self, String> {
        let identity = crate::identity::load(&support_dir)?;
        let profile_path = support_dir.join("hosts.json");
        let saved = SavedHosts::load(&profile_path).map_err(error)?;
        let profiles = saved
            .hosts()
            .map(|host| (host.root_id().to_owned(), host.clone()))
            .collect();
        let bridge = Bridge {
            state: Arc::new(Mutex::new(State {
                profiles,
                ..State::default()
            })),
            peer_id: identity.public_key().to_string().into(),
            identity: Arc::new(identity),
            saved: Arc::new(SyncMutex::new(saved)),
            profile_path,
            profile_edits: Default::default(),
            pending_uri: Default::default(),
            runtime,
            channel: channel.clone(),
            snapshot_revision: Arc::new(AtomicU64::new(0)),
            shutdown: CancellationToken::new(),
            progress_ack_stall_timeout,
            chat_mutation_timeout,
        };
        for &name in ALLOWED_HOST_CALLS {
            let bridge = bridge.clone();
            channel.handle(name, move |mut call: HostCall| {
                let data = call.take_data();
                let bridge = bridge.clone();
                bridge.runtime.clone().spawn(async move {
                    if name == "ios.subscribe" {
                        let caller = call.sender();
                        let opened = tokio::select! {
                            biased;
                            _ = caller.closed() => return,
                            result = tokio::time::timeout(
                                Duration::from_secs(30),
                                bridge.open_subscription(data, caller.clone()),
                            ) => result.unwrap_or_else(|_| Err("Host subscription setup timed out".into())),
                        };
                        match opened {
                            Ok((root, id, generation, start)) => {
                                call.reply(Ok(
                                    json!({ "rootId": root, "subscriptionId": id, "generation": generation }),
                                ));
                                let _ = start.send(());
                            }
                            Err(err) => call.reply(Err(err)),
                        }
                    } else if name == "ios.hostMutate" {
                        let result = match bridge.mutate(data, Some(&call)).await {
                            Ok(value) => Ok(value),
                            Err(MutationFailure::NotSubmitted(detail)) => {
                                Ok(json!({"notSubmitted": detail}))
                            }
                            Err(MutationFailure::Unconfirmed(detail)) => Err(detail),
                        };
                        call.reply(result);
                    } else {
                        call.reply(bridge.dispatch(name, data).await);
                    }
                });
            });
        }
        Ok(Self { bridge })
    }

    pub(crate) fn attachment_host(&self) -> AttachmentHost {
        AttachmentHost(self.bridge.clone())
    }

    pub fn queue_pairing_uri(&self, uri: String) {
        if uri.starts_with(PAIR_SCHEME) {
            *self.bridge.pending_uri.lock().expect("pairing URI lock") = Some(uri);
        }
    }
}

impl Drop for HostBridge {
    fn drop(&mut self) {
        self.bridge.shutdown.cancel();
        for name in ALLOWED_HOST_CALLS {
            self.bridge.channel.remove_handler(name);
        }
        let state = self.bridge.state.clone();
        self.bridge.runtime.spawn(async move {
            let mut state = state.lock().await;
            state.cancel_pairing();
            for admission in std::mem::take(&mut state.admissions).into_values() {
                if let Admission::Connecting(attempt) = admission {
                    attempt.cancel.cancel();
                }
            }
            state.connections.clear();
        });
    }
}

fn is_chat_mutation(endpoint: &str, method: &str) -> bool {
    endpoint == "agent"
        && matches!(
            method,
            "send" | "continueRun" | "stop" | "predictNextMessage"
        )
}

#[derive(Debug)]
enum MutationFailure {
    NotSubmitted(String),
    Unconfirmed(String),
}

impl From<String> for MutationFailure {
    fn from(cause: String) -> Self {
        Self::NotSubmitted(cause)
    }
}

impl From<RemoteClientError> for MutationFailure {
    fn from(cause: RemoteClientError) -> Self {
        match cause {
            RemoteClientError::MutationNotExecuted => Self::NotSubmitted(error(cause)),
            _ => Self::Unconfirmed(error(cause)),
        }
    }
}

impl Bridge {
    fn emit(&self, event: &str, data: Value) {
        self.channel
            .send(event, data)
            .expect("valid iOS Host event name");
    }

    fn snapshot(&self, state: &State) -> Value {
        let mut connections = BTreeMap::new();
        for (root, admission) in &state.admissions {
            let info = match admission {
                Admission::Connecting(_) => json!({"status": "connecting"}),
                Admission::Error { reason, can_retry } => json!({
                    "status": "error", "error": reason,
                    "autoReconnect": *can_retry
                        && !state.profiles.get(root).is_some_and(HostProfile::reconnect_paused),
                }),
            };
            connections.insert(root.clone(), info);
        }
        for (root, active) in &state.connections {
            let mut status = json!({"status": "connected", "connection": active.info});
            status["connection"]["hostName"] = json!(
                state
                    .profiles
                    .get(root)
                    .map_or("WebSocket", HostProfile::host_name)
            );
            connections.insert(root.clone(), status);
        }
        let mut hosts: Vec<_> = state
            .profiles
            .values()
            .map(|host| {
                let root = host.root_id();
                let status = connections.entry(root.to_owned()).or_insert_with(
                    || json!({"status": "offline", "autoReconnect": !host.reconnect_paused()}),
                );
                json!({
                    "rootId": root,
                    "hostName": host.host_name(),
                    "platform": host.platform(),
                    "peerId": host.host_peer_id(),
                    "endpoints": host.direct_endpoints(),
                    "relays": host.relays().iter().map(|relay| json!({
                        "url": relay.url, "quicPort": relay.quic_port,
                    })).collect::<Vec<_>>(),
                    "status": status["status"],
                })
            })
            .collect();
        hosts.extend(
            state
                .connections
                .keys()
                .filter(|root| !state.profiles.contains_key(*root))
                .map(|root| {
                    json!({
                        "rootId": root,
                        "hostName": connections[root]["connection"]["hostName"],
                        "peerId": "",
                        "endpoints": [],
                        "ephemeral": true,
                        "status": "connected",
                    })
                }),
        );
        let active = state
            .latest_connection()
            .map(|(root, _)| &connections[root]["connection"]);
        json!({
            "revision": self.snapshot_revision.fetch_add(1, Ordering::Relaxed) + 1,
            "devicePeerId": self.peer_id,
            "hosts": hosts,
            "active": active,
            "connections": connections,
            "filter": match &state.filter {
                Some(root) => json!({"kind": "single_computer", "root_id": root}),
                None => json!({"kind": "all_computers"}),
            },
        })
    }

    async fn dispatch(&self, name: &str, data: Value) -> Result<Value, String> {
        match name {
            "ios.bootstrap" => {
                let mut snapshot = self.snapshot(&*self.state.lock().await);
                if let Some(uri) = self.pending_uri.lock().expect("pairing URI lock").take() {
                    snapshot["pendingPairUri"] = Value::String(uri);
                }
                Ok(snapshot)
            }
            "ios.beginPairing" => self.begin(decode(data)?).await,
            "ios.confirmPairing" => self
                .confirm(decode(data)?)
                .await
                .map(|outcome| json!(outcome)),
            "ios.cancelPairing" => {
                let mut state = self.state.lock().await;
                if let Some(root) = optional_root(&data)? {
                    if matches!(state.admissions.get(root), Some(Admission::Connecting(_))) {
                        state.clear_admission(root);
                        self.emit("ios.hostState", self.snapshot(&state));
                    }
                } else if state.pairing.is_some() {
                    if state.redeeming.is_empty() {
                        state.cancel_pairing();
                    }
                } else if let Some(root) = state.manual.take() {
                    state.clear_admission(&root);
                    self.emit("ios.hostState", self.snapshot(&state));
                }
                Ok(Value::Null)
            }
            "ios.connectHost" => self.connect(decode(data)?).await,
            "ios.connectWebSocket" => self.direct(decode(data)?).await,
            "ios.disconnectHost" => self.disconnect(optional_root(&data)?).await,
            "ios.removeHost" => {
                let Root { root_id } = decode(data)?;
                self.remove(root_id).await
            }
            "ios.networkChange" => {
                let calls: Vec<_> = self
                    .state
                    .lock()
                    .await
                    .connections
                    .values()
                    .map(|active| active.calls.clone())
                    .collect();
                for active in calls {
                    active.network_change().await;
                }
                Ok(Value::Null)
            }
            "ios.renameHost" => self
                .rename(decode(data)?)
                .await
                .map(|outcome| json!(outcome)),
            "ios.setFilter" => {
                let filter = &data["filter"];
                let mut state = self.state.lock().await;
                state.filter = match filter["kind"].as_str() {
                    Some("all_computers") => None,
                    Some("single_computer") => Some(field(filter, "root_id")?.to_owned()),
                    _ => return Err("invalid Host filter".into()),
                };
                Ok(self.snapshot(&state))
            }
            "ios.hostQuery" => {
                let rpc = read_only_rpc(data)?;
                let (root, id, calls, image) = {
                    let state = self.state.lock().await;
                    let (root, active) = Self::target(&state, &rpc)?;
                    let image = (rpc.endpoint == "agent" && rpc.method == "attachmentImage")
                        .then(|| (active.image_slots.clone(), active.retired.clone()));
                    (root.clone(), active.id, active.calls.clone(), image)
                };
                let query = calls.query(&rpc.endpoint, &rpc.method, rpc.input);
                let value = if let Some((slots, retired)) = image {
                    // Bound actual remote streams across overlapping/replaced previews.
                    // A JS host.call timeout alone doesn't drop the native query.
                    tokio::select! {
                        biased;
                        _ = retired.cancelled() => return Err("remote Host changed during the call".into()),
                        result = tokio::time::timeout(Duration::from_secs(30), async {
                            let _slot = slots.acquire().await.expect("image slots never close");
                            query.await
                        }) => result.map_err(|_| "attachment image query timed out")?,
                    }
                } else {
                    query.await
                }.map_err(error)?;
                self.check_active(&root, id).await?;
                Ok(json!({"value": value}))
            }
            "ios.ackMutationProgress" => {
                let ProgressAck {
                    delivery_id,
                    sequence,
                } = decode(data)?;
                // JS receives events in order, but its ACK tasks can run out of order.
                if let Some(window) = self.state.lock().await.mutation_progress.get(&delivery_id)
                    && sequence <= window.sent
                {
                    window.acknowledged.send_if_modified(|acknowledged| {
                        if sequence <= *acknowledged {
                            return false;
                        }
                        *acknowledged = sequence;
                        true
                    });
                }
                Ok(Value::Null)
            }
            "ios.unsubscribe" => {
                let SubscriptionHandle {
                    root_id,
                    subscription_id,
                    generation,
                } = decode(data)?;
                let mut state = self.state.lock().await;
                let task = state.connections.get_mut(&root_id).and_then(|host| {
                    if host
                        .subscriptions
                        .get(&subscription_id)
                        .is_some_and(|(id, _)| *id == generation)
                    {
                        host.subscriptions.remove(&subscription_id)
                    } else {
                        None
                    }
                });
                if let Some((_, task)) = &task {
                    task.abort();
                }
                Ok(json!({"cancelled": task.is_some()}))
            }
            _ => unreachable!("registered iOS Host call"),
        }
    }

    async fn mutate(
        &self,
        mut data: Value,
        caller: Option<&HostCall>,
    ) -> Result<Value, MutationFailure> {
        // Do not feed a credential to serde's diagnostics or the Host's JSON input.
        let secret = match data.as_object_mut().and_then(|data| data.remove("secret")) {
            Some(Value::String(secret)) => Some(secret),
            None | Some(Value::Null) => None,
            Some(_) => return Err("secret must be UTF-8 text".to_owned().into()),
        };
        let rpc: Rpc = decode(data)?;
        let deadline = is_chat_mutation(&rpc.endpoint, &rpc.method)
            .then(|| tokio::time::Instant::now() + self.chat_mutation_timeout);
        let message = if let Some(kind) = rpc.prepare_message {
            if rpc.endpoint != "agent" || rpc.method != "send" {
                return Err("Message preparation requires agent.send".to_owned().into());
            }
            Some((
                kind,
                rpc.input["sessionId"]
                    .as_str()
                    .ok_or_else(|| "Message session is required".to_owned())?
                    .to_owned(),
            ))
        } else {
            None
        };
        let attachments = credential_attachments(&rpc, secret)?;
        if rpc.root_id.is_some() && rpc.generation.is_none() {
            return Err("root-scoped mutations require a connection generation"
                .to_owned()
                .into());
        }
        let (root, id, calls, receipt_scope, progress) = {
            let mut state = self.state.lock().await;
            let (root, host) = Self::target(&state, &rpc)?;
            let retired = host.retired.clone();
            let (root, id, calls, receipt_scope) = (
                root.clone(),
                host.id,
                host.calls.clone(),
                host.receipt_scope.clone(),
            );
            let progress = caller
                .filter(|call| !call.is_post())
                .zip(rpc.progress_id.as_deref())
                .map(|(caller, progress_id)| {
                    let delivery_id = state.next_generation();
                    let (acknowledged, ack) = watch::channel(0);
                    state.mutation_progress.insert(
                        delivery_id,
                        ProgressWindow {
                            sent: 0,
                            acknowledged,
                        },
                    );
                    MutationProgress {
                        sender: caller.sender(),
                        progress_id,
                        delivery_id,
                        retired,
                        ack,
                        stalled: AtomicBool::new(false),
                    }
                });
            (root, id, calls, receipt_scope, progress)
        };
        let prepare = async {
            let prepared = calls
                .prepare_mutation(&rpc.endpoint, &rpc.method, rpc.input, attachments)
                .await
                .map_err(error)?;
            if let Some((kind, session)) = message {
                let unavailable =
                    || "Message identity could not be delivered before confirmation".to_owned();
                let progress = progress.as_ref().ok_or_else(unavailable)?;
                let reference = prepared.reference().get().as_bytes();
                let message_id = match kind {
                    MessageKind::Room => maka_operation_id::room_post(&session, reference),
                    MessageKind::Agent => maka_operation_id::agent_message(&session, reference),
                }
                .ok_or_else(|| "Invalid message session ID".to_owned())?;
                let sequence = progress
                    .emit(
                        self,
                        &root,
                        id,
                        json!({
                            "kind":"message_prepared", "messageId":message_id,
                        }),
                        true,
                    )
                    .await
                    .ok_or_else(unavailable)?;
                // Watches are independent streams. Wait for the UI to install
                // the identity before submitting the write.
                let mut ack = progress.ack.clone();
                tokio::select! {
                    biased;
                    _ = progress.retired.cancelled() => return Err(unavailable()),
                    _ = progress.sender.closed() => return Err(unavailable()),
                    seen = ack.wait_for(|value| *value >= sequence) => seen.map(drop).map_err(|_| unavailable())?,
                    _ = tokio::time::sleep(self.progress_ack_stall_timeout) => return Err(unavailable()),
                }
            }
            Ok::<_, String>(prepared)
        };
        let result = async {
            let prepared = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, prepare)
                    .await
                    .map_err(|_| "Timed out preparing the Host mutation".to_owned())??,
                None => prepare.await?,
            };
            let on_progress = async |value| {
                if let Some(progress) = &progress {
                    progress.emit(self, &root, id, value, false).await;
                }
            };
            // Keep the operation reference on a confirm timeout so recovery can
            // still query the original receipt. Only the first phase is retryable.
            let result = if let Some(deadline) = deadline {
                let reference = serde_json::from_str(prepared.reference().get()).map_err(error)?;
                tokio::time::timeout_at(deadline, prepared.confirm(on_progress))
                    .await
                    .unwrap_or_else(|cause| {
                        Err(RemoteClientError::MutationUncertain {
                            reference,
                            cause: Box::new(RemoteClientError::Io(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                cause,
                            ))),
                        })
                    })
            } else {
                prepared.confirm(on_progress).await
            };
            Ok::<_, String>(result)
        }
        .await;
        if let Some(progress) = progress {
            self.state
                .lock()
                .await
                .mutation_progress
                .remove(&progress.delivery_id);
        }
        let result = result?;
        if let Err(
            RemoteClientError::MutationUncertain { reference, .. }
            | RemoteClientError::MutationCleanupUnconfirmed { reference, .. },
        ) = &result
            && let Some(scope) = receipt_scope
        {
            self.register_uncertain(id, scope, reference.clone()).await;
        }
        let value = match result {
            Err(RemoteClientError::MutationCleanup {
                reference, result, ..
            }) => {
                log::warn!(
                    "remote Host mutation cleanup failed (operation {})",
                    reference["operation"]
                );
                result.map_err(MutationFailure::from)?
            }
            result => result.map_err(MutationFailure::from)?,
        };
        Ok(json!({"value": value}))
    }

    async fn new_pairing(&self) -> (u64, CancellationToken) {
        let mut state = self.state.lock().await;
        state.cancel_pairing();
        let id = state.next_generation();
        let cancel = CancellationToken::new();
        state.pairing = Some(Attempt {
            id,
            cancel: cancel.clone(),
        });
        (id, cancel)
    }

    async fn finish_pairing(&self, id: u64) {
        let mut state = self.state.lock().await;
        if state
            .pairing
            .as_ref()
            .is_some_and(|attempt| attempt.id == id)
        {
            state.cancel_pairing();
        }
    }

    async fn begin(&self, begin: Begin) -> Result<Value, String> {
        let credential = match (begin.relay_url, begin.relay_token) {
            (None, None) => None,
            (Some(url), Some(token)) => Some(Arc::new(RelayCredential { url, token })),
            _ => return Err("relay authorization requires both URL and Bearer token".into()),
        };
        let (id, cancel) = self.new_pairing().await;
        let result = self.begin_pairing(begin.uri, credential, id, cancel).await;
        if result.is_err() {
            self.finish_pairing(id).await;
        }
        result
    }

    async fn begin_pairing(
        &self,
        uri: String,
        credential: Option<Arc<RelayCredential>>,
        id: u64,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        let path = self.profile_path.clone();
        let saved = tokio::task::spawn_blocking(move || SavedHosts::load(path))
            .await
            .map_err(error)?
            .map_err(error)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(error)?
            .as_millis()
            .try_into()
            .map_err(error)?;
        let pairing = cancel
            .run_until_cancelled(PendingPairing::begin(
                &self.identity,
                uri.trim(),
                now,
                credential.as_deref().map(RelayCredential::authorization),
                &saved,
            ))
            .await
            .ok_or("connection cancelled")?
            .map_err(error)?;
        let mut state = self.state.lock().await;
        if cancel.is_cancelled() {
            return Err("pairing was superseded".into());
        }
        let info = json!({
            "pairingId": id,
            "rootId": pairing.root_id(), "hostName": pairing.host_name(), "platform": pairing.platform(),
            "peerId": pairing.host_peer_id(), "devicePeerId": self.peer_id,
            "sasCode": pairing.sas(), "pathSummary": path_summary(pairing.path_summary()),
        });
        state.pending = Some(Pending {
            id,
            pairing,
            credential,
        });
        Ok(info)
    }

    async fn confirm(
        &self,
        Confirm {
            pairing_id,
            sas,
            device_label,
            host_name,
        }: Confirm,
    ) -> Result<NameEditOutcome, String> {
        let (pending, root, id, cancel, label) = {
            let mut state = self.state.lock().await;
            let pending = state
                .pending
                .as_mut()
                .filter(|pending| pending.id == pairing_id)
                .ok_or("there is no matching pairing to confirm")?;
            // Validation errors leave the pending pairing and its invite untouched.
            let label =
                match validate_pairing_name(device_label.as_deref().unwrap_or("Maka for iOS")) {
                    Ok(label) => label,
                    Err(reason) => {
                        return Ok(NameEditOutcome::InvalidName {
                            field: NameField::DeviceLabel,
                            reason,
                        });
                    }
                };
            if let Err(reason) = pending.pairing.select_host_name(host_name.as_deref()) {
                return Ok(NameEditOutcome::InvalidName {
                    field: NameField::HostName,
                    reason,
                });
            }
            let pending = state.pending.take().expect("matched pending pairing");
            let root = pending.pairing.root_id().to_owned();
            let cancel = state
                .pairing
                .as_ref()
                .expect("pending pairing has an attempt")
                .cancel
                .child_token();
            let id = state.start_admission(&root, cancel.clone());
            state.redeeming.insert(
                id,
                Redeeming {
                    root: root.clone(),
                    pause_on_save: false,
                },
            );
            self.emit("ios.hostState", self.snapshot(&state));
            (pending, root, id, cancel, label)
        };
        let result = self
            .confirm_pairing(pending, id, &cancel, &sas, label)
            .await;
        self.state.lock().await.redeeming.remove(&id);
        self.finish_admission(&root, id, &cancel, &result, true)
            .await;
        self.finish_pairing(pairing_id).await;
        result.map(|snapshot| {
            self.emit("ios.hostState", snapshot.clone());
            NameEditOutcome::Saved { snapshot }
        })
    }

    async fn confirm_pairing(
        &self,
        pending: Pending,
        id: u64,
        cancel: &CancellationToken,
        sas: &str,
        label: &str,
    ) -> Result<Value, String> {
        let redeemed = pending
            .pairing
            .redeem(sas, Some(label.to_owned()))
            .await
            .map_err(error)?;
        self.save_redeemed(id, redeemed.profile().clone(), pending.credential)
            .await?;
        if cancel.is_cancelled() {
            return Err("pairing saved; connection cancelled".into());
        }
        let (_, connection) = cancel
            .run_until_cancelled(redeemed.admit())
            .await
            .ok_or("pairing saved; connection cancelled")?
            .map_err(error)?;
        self.install(id, connection, "quic", None).await
    }

    async fn save_redeemed(
        &self,
        id: u64,
        mut profile: HostProfile,
        credential: Option<Arc<RelayCredential>>,
    ) -> Result<(), String> {
        // Redeem spends the invite. Save even after cancellation, unless unpaired.
        let root = profile.root_id().to_owned();
        let _edit = self.profile_edits.lock().await;
        let paused = self
            .state
            .lock()
            .await
            .redeeming
            .get(&id)
            .ok_or("Host was removed during pairing")?
            .pause_on_save;
        profile.set_reconnect_paused(paused);
        self.persist_profile(&profile).await?;
        {
            let mut state = self.state.lock().await;
            state.profiles.insert(root.to_owned(), profile);
            match credential {
                Some(credential) => {
                    state.credentials.insert(root.to_owned(), credential);
                }
                None => {
                    state.credentials.remove(&root);
                }
            }
        }
        Ok(())
    }

    // Serialize saves and admission changes, but never hold State across disk I/O.
    async fn persist_profile(&self, profile: &HostProfile) -> Result<(), String> {
        let saved = self.saved.clone();
        let profile = profile.clone();
        tokio::task::spawn_blocking(move || saved.lock().expect("saved Host lock").save(profile))
            .await
            .map_err(error)?
            .map_err(error)
    }

    async fn disconnect(&self, root: Option<&str>) -> Result<Value, String> {
        let _edit = self.profile_edits.lock().await;
        let (root, profile) = {
            let state = self.state.lock().await;
            let Some(root) = root
                .map(str::to_owned)
                .or_else(|| state.latest_connection().map(|(root, _)| root.clone()))
            else {
                return Ok(self.snapshot(&state));
            };
            let profile = state
                .profiles
                .get(&root)
                .filter(|profile| !profile.reconnect_paused())
                .cloned();
            (root, profile)
        };
        let profile = if let Some(mut profile) = profile {
            profile.set_reconnect_paused(true);
            self.persist_profile(&profile).await?;
            Some(profile)
        } else {
            None
        };
        let mut state = self.state.lock().await;
        if let Some(profile) = profile {
            state.profiles.insert(root.clone(), profile);
        }
        for redeem in state
            .redeeming
            .values_mut()
            .filter(|redeem| redeem.root == root)
        {
            redeem.pause_on_save = true;
        }
        state.clear_admission(&root);
        state.remove_connection(&root);
        let snapshot = self.snapshot(&state);
        self.emit("ios.hostState", snapshot.clone());
        Ok(snapshot)
    }

    async fn connect(&self, request: ConnectHost) -> Result<Value, String> {
        let root = &request.root_id;
        let supplied = match (request.relay_url, request.relay_token) {
            (None, None) => None,
            (Some(url), Some(token)) => Some(Arc::new(RelayCredential { url, token })),
            _ => return Err("relay authorization requires both URL and Bearer token".into()),
        };
        let cancel = CancellationToken::new();
        let (id, profile, credential) = {
            let _edit = self.profile_edits.lock().await;
            let state = self.state.lock().await;
            let mut profile = state
                .profiles
                .get(root)
                .cloned()
                .ok_or("unknown paired Host")?;
            if request.automatic
                && (profile.reconnect_paused()
                    || state.connections.contains_key(root)
                    || !matches!(
                        state.admissions.get(root),
                        None | Some(Admission::Error {
                            can_retry: true,
                            ..
                        })
                    ))
            {
                return Ok(self.snapshot(&state));
            }
            let mut state = if profile.reconnect_paused() {
                drop(state);
                profile.set_reconnect_paused(false);
                self.persist_profile(&profile).await?;
                let mut state = self.state.lock().await;
                state.profiles.insert(root.clone(), profile.clone());
                state
            } else {
                state
            };
            let credential = supplied.or_else(|| state.credentials.get(root).cloned());
            let id = state.start_admission(root, cancel.clone());
            self.emit("ios.hostState", self.snapshot(&state));
            (id, profile, credential)
        };
        let mut can_retry = true;
        let result = async {
            let connection = cancel
                .run_until_cancelled(profile.reconnect(
                    &self.identity,
                    credential.as_deref().map(RelayCredential::authorization),
                ))
                .await
                .ok_or("connection cancelled")?
                .map_err(|cause| {
                    can_retry = retryable(&cause);
                    error(cause)
                })?;
            self.install(id, connection, "quic", credential).await
        }
        .await;
        self.finish_admission(root, id, &cancel, &result, can_retry)
            .await;
        result
    }

    async fn direct(&self, direct: Direct) -> Result<Value, String> {
        let root = direct.root_id.trim();
        if root.is_empty() {
            return Err("missing rootId".into());
        }
        let cancel = CancellationToken::new();
        let id = {
            let mut state = self.state.lock().await;
            let id = state.start_admission(root, cancel.clone());
            state.manual = Some(root.into());
            self.emit("ios.hostState", self.snapshot(&state));
            id
        };
        let result = async {
            let connection = cancel
                .run_until_cancelled(RemoteHostConnection::connect_websocket(
                    direct.endpoint.trim(),
                    TlsTrust::System,
                    direct.bearer.into(),
                    root,
                    direct
                        .client_instance
                        .map_or_else(|| self.peer_id.clone(), Into::into),
                ))
                .await
                .ok_or("connection cancelled")?
                .map_err(error)?;
            self.install(id, connection, "websocket", None).await
        }
        .await;
        self.finish_admission(root, id, &cancel, &result, true)
            .await;
        result
    }

    async fn finish_admission(
        &self,
        root: &str,
        id: u64,
        cancel: &CancellationToken,
        result: &Result<Value, String>,
        can_retry: bool,
    ) {
        let Err(reason) = result else {
            return;
        };
        let mut state = self.state.lock().await;
        if state.admitting(root, id) {
            let cancelled = cancel.is_cancelled();
            state.clear_admission(root);
            if !cancelled && !state.connections.contains_key(root) {
                state.admissions.insert(
                    root.into(),
                    Admission::Error {
                        reason: reason.clone(),
                        can_retry,
                    },
                );
            }
            self.emit("ios.hostState", self.snapshot(&state));
        }
    }

    async fn rename(
        &self,
        RenameHost { root_id, host_name }: RenameHost,
    ) -> Result<NameEditOutcome, String> {
        let _edit = self.profile_edits.lock().await;
        let mut profile = self
            .state
            .lock()
            .await
            .profiles
            .get(&root_id)
            .cloned()
            .ok_or("unknown paired Host")?;
        if let Err(reason) = profile.set_host_name(&host_name) {
            return Ok(NameEditOutcome::InvalidName {
                field: NameField::HostName,
                reason,
            });
        }
        self.persist_profile(&profile).await?;
        let mut state = self.state.lock().await;
        state.profiles.insert(root_id, profile);
        let snapshot = self.snapshot(&state);
        self.emit("ios.hostState", snapshot.clone());
        Ok(NameEditOutcome::Saved { snapshot })
    }

    async fn remove(&self, root: String) -> Result<Value, String> {
        let _edit = self.profile_edits.lock().await;
        let saved = self.saved.clone();
        let key = root.clone();
        tokio::task::spawn_blocking(move || saved.lock().expect("saved Host lock").remove(&key))
            .await
            .map_err(error)?
            .map_err(error)?;
        let mut state = self.state.lock().await;
        state.redeeming.retain(|_, redeem| redeem.root != root);
        state.profiles.remove(&root);
        state.credentials.remove(&root);
        state.uncertain.retain(|scope, _| scope.root != root);
        if state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.pairing.root_id() == root)
        {
            state.cancel_pairing();
        }
        state.clear_admission(&root);
        state.remove_connection(&root);
        if state.filter.as_deref() == Some(&root) {
            state.filter = None;
        }
        Ok(self.snapshot(&state))
    }

    async fn install(
        &self,
        id: u64,
        connection: RemoteHostConnection,
        transport: &str,
        credential: Option<Arc<RelayCredential>>,
    ) -> Result<Value, String> {
        let retired = self.shutdown.child_token();
        let endpoints = connection.endpoint_names();
        let (snapshot, reconcile) = {
            let mut state = self.state.lock().await;
            let root = connection.root_id();
            if !matches!(state.admissions.get(root), Some(Admission::Connecting(attempt)) if attempt.id == id && !attempt.cancel.is_cancelled())
            {
                return Err("connection was superseded".into());
            }
            state.clear_admission(root);
            if let Some(credential) = credential {
                state.credentials.insert(root.into(), credential);
            }
            let receipt_scope =
                if transport == "quic" && endpoints.iter().any(|endpoint| endpoint == "receipts") {
                    state
                        .profiles
                        .get(connection.root_id())
                        .map(|profile| ReceiptScope {
                            root: profile.root_id().to_owned(),
                            host_peer_id: profile.host_peer_id().to_owned(),
                        })
                } else {
                    None
                };
            // A replacement binding without this receipt scope cannot settle
            // the upload. Send recovery keeps its existing journal references.
            state.uncertain.retain(|scope, operations| {
                if scope.root == root && Some(scope) != receipt_scope.as_ref() {
                    operations.retain(|operation| operation.upload.is_none());
                }
                !operations.is_empty()
            });
            let reconcile = receipt_scope.as_ref().and_then(|scope| {
                let mut references = Vec::new();
                let mut uploads = Vec::new();
                for operation in state.uncertain.get(scope)? {
                    if operation.upload.is_some() {
                        uploads.push(operation.reference.clone());
                    } else {
                        references.push(operation.reference.clone());
                    }
                }
                Some((scope.clone(), references, uploads, connection.call_handle()))
            });
            let info = json!({
                "rootId": connection.root_id(), "epoch": connection.epoch(),
                "session": connection.session(), "generation": id, "endpoints": endpoints,
                "pathSummary": path_summary(connection.path_summary()), "transport": transport,
            });
            state.connections.insert(
                root.into(),
                ActiveHost {
                    image_slots: Arc::new(Semaphore::new(4)),
                    id,
                    calls: connection.call_handle(),
                    receipt_scope,
                    retired: retired.clone(),
                    subscriptions: BTreeMap::new(),
                    info,
                },
            );
            (self.snapshot(&state), reconcile)
        };
        let bridge = self.clone();
        self.runtime.spawn(async move {
            bridge.monitor(id, connection, retired).await;
        });
        if let Some((scope, references, uploads, calls)) = reconcile {
            // A live attachment waiter has its own deadline, independent of journal recovery.
            for reference in uploads {
                self.spawn_reconcile(id, scope.clone(), vec![reference], calls.clone());
            }
            if !references.is_empty() {
                self.spawn_reconcile(id, scope, references, calls);
            }
        }
        Ok(snapshot)
    }

    async fn register_uncertain(&self, id: u64, scope: ReceiptScope, reference: Value) {
        self.register_uncertain_operation(id, scope, reference, None)
            .await;
    }

    async fn register_uncertain_operation(
        &self,
        id: u64,
        scope: ReceiptScope,
        reference: Value,
        upload: Option<UploadReceipt>,
    ) {
        let is_upload = upload.is_some();
        let late = {
            let mut state = self.state.lock().await;
            if is_upload
                && state
                    .connections
                    .get(&scope.root)
                    .is_some_and(|active| active.receipt_scope.as_ref() != Some(&scope))
            {
                return;
            }
            if state
                .profiles
                .get(&scope.root)
                .is_some_and(|profile| profile.host_peer_id() == scope.host_peer_id)
            {
                state
                    .uncertain
                    .entry(scope.clone())
                    .or_default()
                    .push(UncertainOperation {
                        reference: reference.clone(),
                        upload,
                    });
                state
                    .connections
                    .get(&scope.root)
                    .filter(|active| {
                        (is_upload || active.id != id)
                            && active.receipt_scope.as_ref() == Some(&scope)
                    })
                    .map(|active| (active.id, active.calls.clone()))
            } else {
                None
            }
        };
        if let Some((active, calls)) = late {
            self.spawn_reconcile(active, scope, vec![reference], calls);
        }
    }

    fn spawn_reconcile(
        &self,
        id: u64,
        scope: ReceiptScope,
        references: Vec<Value>,
        calls: RemoteCallHandle,
    ) {
        let bridge = self.clone();
        self.runtime.spawn(async move {
            bridge.reconcile(id, scope, references, calls).await;
        });
    }

    async fn reconcile(
        &self,
        id: u64,
        scope: ReceiptScope,
        references: Vec<Value>,
        calls: RemoteCallHandle,
    ) {
        let mut settled = 0;
        for reference in references {
            let (retired, cancelled) =
                {
                    let state = self.state.lock().await;
                    let Some(active) = state.current(&scope.root, id) else {
                        return;
                    };
                    let Some(operation) = state.uncertain.get(&scope).and_then(|operations| {
                        operations.iter().find(|op| op.reference == reference)
                    }) else {
                        continue;
                    };
                    (
                        active.retired.clone(),
                        operation
                            .upload
                            .as_ref()
                            .map(|upload| upload.cancel.clone()),
                    )
                };
            let cancelled = async {
                match cancelled {
                    Some(cancel) => cancel.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            // Retirement leaves the original reference for the successor.
            let reply = tokio::select! {
                biased;
                _ = retired.cancelled() => return,
                _ = cancelled => continue,
                result = tokio::time::timeout(RECEIPT_QUERY_TIMEOUT, calls.query("receipts", "read", reference.clone())) => result,
            };
            let reply = match reply {
                Ok(Ok(reply)) => Some(reply),
                Ok(Err(err)) => {
                    log::warn!("read remote operation receipt: {err}");
                    None
                }
                Err(err) => {
                    log::warn!("read remote operation receipt: {err}");
                    None
                }
            };
            let returned = reply.filter(|reply| terminal_receipt(&reference, reply));
            let terminal = returned.is_some();
            let mut state = self.state.lock().await;
            if state.current(&scope.root, id).is_none() {
                return;
            }
            if let Some(refs) = state.uncertain.get_mut(&scope) {
                if let Some(index) = refs.iter().position(|item| {
                    item.reference == reference && (terminal || item.upload.is_some())
                }) {
                    let operation = refs.remove(index);
                    settled += usize::from(terminal);
                    if let Some(upload) = operation.upload {
                        let _ = upload.reply.send(returned);
                    }
                }
                if refs.is_empty() {
                    state.uncertain.remove(&scope);
                }
            }
        }
        let state = self.state.lock().await;
        if let Some(active) = state.current(&scope.root, id) {
            let pending = state.uncertain.get(&scope).map_or(0, Vec::len);
            self.emit(
                "ios.operationRecovery",
                json!({
                    "rootId": scope.root, "session": active.info["session"], "settled": settled, "pending": pending
                }),
            );
        }
    }

    async fn monitor(
        &self,
        id: u64,
        mut connection: RemoteHostConnection,
        retired: CancellationToken,
    ) {
        let root = connection.root_id().to_owned();
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        {
            let calls = connection.call_handle();
            let disconnected = connection.disconnected();
            tokio::pin!(disconnected);
            loop {
                tokio::select! {
                    biased;
                    _ = retired.cancelled() => {
                        break;
                    }
                    disconnected = &mut disconnected => {
                        let mut state = self.state.lock().await;
                        if state.current(&root, id).is_some() {
                            state.remove_connection(&root);
                            let error = disconnected.err();
                            if let Some(cause) = &error
                                && state.profiles.contains_key(&root)
                            {
                                state.admissions.entry(root.clone()).or_insert_with(|| Admission::Error {
                                    reason: cause.to_string(),
                                    can_retry: retryable(cause),
                                });
                            }
                            let mut snapshot = self.snapshot(&state);
                            if let Some(error) = error
                                && state.profiles.contains_key(&root)
                            {
                                snapshot["disconnectedRootId"] = json!(root);
                                snapshot["disconnectReason"] = json!(error.to_string());
                            }
                            self.emit("ios.hostState", snapshot);
                        }
                        return;
                    }
                    _ = interval.tick() => {
                        let path = path_summary(calls.path_summary());
                        let mut state = self.state.lock().await;
                        if let Some(active) = state.connections.get_mut(&root).filter(|active| active.id == id)
                            && active.info["pathSummary"] != path
                        {
                            active.info["pathSummary"] = path.clone();
                            self.emit("ios.hostPath", json!({ "rootId": root, "generation": id, "pathSummary": path }));
                        }
                    }
                }
            }
        }
        match tokio::time::timeout(Duration::from_secs(3), connection.close()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => log::warn!("close remote Host: {err}"),
            Err(err) => log::warn!("close remote Host timed out: {err}"),
        }
    }

    async fn calls(&self, rpc: &Rpc) -> Result<(RootId, u64, RemoteCallHandle), String> {
        let state = self.state.lock().await;
        let (root, active) = Self::target(&state, rpc)?;
        Ok((root.clone(), active.id, active.calls.clone()))
    }

    fn target<'a>(state: &'a State, rpc: &Rpc) -> Result<(&'a RootId, &'a ActiveHost), String> {
        // Without an explicit root, require the selected anchor as before.
        // Explicit-root callers can independently pin a connection generation.
        let target = match &rpc.root_id {
            Some(root) => state.connections.get_key_value(root),
            None => state.latest_connection().filter(|(_, active)| {
                rpc.anchor_session
                    .as_ref()
                    .is_some_and(|session| active.info["session"] == *session)
            }),
        };
        target
            .filter(|(_, active)| {
                rpc.anchor_session
                    .as_ref()
                    .is_none_or(|session| active.info["session"] == *session)
                    && rpc
                        .generation
                        .is_none_or(|generation| generation == active.id)
            })
            .ok_or_else(|| match &rpc.root_id {
                Some(root) if !state.connections.contains_key(root) => {
                    "remote Host is not connected".to_owned()
                }
                _ => "remote Host anchor no longer matches UI".to_owned(),
            })
    }

    async fn check_active(&self, root: &str, id: u64) -> Result<(), String> {
        if self.state.lock().await.current(root, id).is_some() {
            Ok(())
        } else {
            Err("remote Host changed during the call".into())
        }
    }

    async fn open_subscription(
        &self,
        data: Value,
        sender: HostSender,
    ) -> Result<(RootId, String, u64, oneshot::Sender<()>), String> {
        let rpc = read_only_rpc(data)?;
        let (root, active, calls) = self.calls(&rpc).await?;
        let id = rpc.subscription_id.ok_or("missing subscription ID")?;
        let subscription = calls
            .subscribe(&rpc.endpoint, &rpc.method, rpc.input)
            .await
            .map_err(error)?;
        self.register_subscription(root, active, id, sender, subscription)
            .await
    }

    async fn register_subscription(
        &self,
        root: RootId,
        active: u64,
        id: String,
        sender: HostSender,
        mut subscription: RemoteSubscription,
    ) -> Result<(RootId, String, u64, oneshot::Sender<()>), String> {
        let mut state = self.state.lock().await;
        if sender.is_closed() {
            return Err("app closed during subscription setup".into());
        }
        if state.current(&root, active).is_none() {
            return Err("remote Host changed during subscription setup".into());
        }
        let generation = state.next_generation();
        let (start, wait) = oneshot::channel::<()>();
        let bridge = self.clone();
        let key = id.clone();
        let host_root = root.clone();
        let task = self.runtime.spawn(async move {
            let outcome = tokio::select! {
                biased;
                _ = sender.closed() => None,
                outcome = async {
                    wait.await.ok()?;
                    loop {
                        match subscription.next().await {
                            Ok(Some(item)) => {
                                if !sender.send(
                                    "ios.subscriptionItem",
                                    json!({
                                        "rootId": host_root, "subscriptionId": key, "generation": generation, "item": item,
                                    }),
                                ).expect("valid subscription event name") {
                                    return None;
                                }
                            }
                            Ok(None) => return Some(Ok(())),
                            Err(err) => return Some(Err(err)),
                        }
                    }
                } => outcome,
            };
            drop(subscription);
            let mut state = bridge.state.lock().await;
            if let Some(host) = state.connections.get_mut(&host_root)
                && host.subscriptions.get(&key).is_some_and(|(current, _)| *current == generation)
            {
                host.subscriptions.remove(&key);
                if let Some(outcome) = outcome {
                    sender.send(
                        "ios.subscriptionEnded",
                        json!({
                            "rootId": host_root, "subscriptionId": key, "generation": generation,
                            "error": outcome.err().map(error),
                        }),
                    ).expect("valid subscription event name");
                }
            }
        });
        let host = state
            .connections
            .get_mut(&root)
            .expect("matched active Host");
        if let Some((_, replaced)) = host
            .subscriptions
            .insert(id.clone(), (generation, task.abort_handle()))
        {
            replaced.abort();
        }
        Ok((root, id, generation, start))
    }
}

fn optional_root(data: &Value) -> Result<Option<&str>, String> {
    match data.get("rootId") {
        Some(Value::String(root)) => Ok(Some(root)),
        None | Some(Value::Null) => Ok(None),
        _ => Err("invalid rootId".into()),
    }
}

fn contains_secret(value: &Value) -> bool {
    match value {
        Value::Object(fields) => {
            fields.contains_key("secret") || fields.values().any(contains_secret)
        }
        Value::Array(items) => items.iter().any(contains_secret),
        _ => false,
    }
}

fn read_only_rpc(data: Value) -> Result<Rpc, String> {
    if data.get("secret").is_some() || contains_secret(&data["input"]) {
        return Err("only credential mutations accept a secret attachment".into());
    }
    let rpc: Rpc = decode(data)?;
    if rpc.progress_id.is_some() {
        return Err("progress is only available for mutations".into());
    }
    Ok(rpc)
}

fn credential_attachments(rpc: &Rpc, secret: Option<String>) -> Result<Attachments, String> {
    if contains_secret(&rpc.input) {
        return Err("secret belongs in the request attachment, not JSON input".into());
    }
    let operation = (rpc.endpoint.as_str(), rpc.method.as_str());
    if matches!(
        operation,
        (
            "settings",
            "saveCredential" | "saveUsageCredential" | "updateNetwork"
        ) | ("web", "saveKey")
    ) && !rpc.input.is_object()
    {
        return Err("credential mutation input must be a JSON object".into());
    }
    let required = match operation {
        ("settings", "saveCredential" | "saveUsageCredential") | ("web", "saveKey") => true,
        ("settings", "updateNetwork") => {
            match rpc.input.get("credential").and_then(Value::as_str) {
                Some("replace") => true,
                Some("keep" | "delete") => false,
                _ => return Err("settings network credential action is invalid".into()),
            }
        }
        _ => false,
    };
    match (required, secret) {
        (true, Some(secret)) => Ok(Attachments::from([(
            "secret".into(),
            ReadResource::utf8(secret),
        )])),
        (false, None) => Ok(Attachments::new()),
        (true, None) => Err("this mutation requires a secret attachment".into()),
        (false, Some(_)) => Err("this mutation does not accept a secret attachment".into()),
    }
}

fn terminal_receipt(reference: &Value, reply: &Value) -> bool {
    reply.get("reference") == Some(reference)
        && reply["receipt"]["kind"] == "recorded"
        && matches!(
            reply["receipt"]["outcome"]["kind"].as_str(),
            Some("returned" | "not_executed")
        )
}

fn path_summary(path: Option<maka_remote_client::PathSummary>) -> Value {
    match path {
        Some(path) => {
            json!({"kind": if path.direct { "direct" } else { "relay" }, "rttMs": path.rtt.as_millis()})
        }
        None => Value::Null,
    }
}

fn decode<T: serde::de::DeserializeOwned>(data: Value) -> Result<T, String> {
    serde_json::from_value(data).map_err(error)
}

fn field<'a>(data: &'a Value, key: &str) -> Result<&'a str, String> {
    data[key].as_str().ok_or_else(|| format!("missing {key}"))
}

fn retryable(cause: &RemoteClientError) -> bool {
    !matches!(
        cause,
        RemoteClientError::RelayAuth(_) | RemoteClientError::PeerAccessRevoked
    )
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};
    use uuid::Uuid;

    async fn open_anchor(
        listener: &TcpListener,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let (socket, _) = listener.accept().await.unwrap();
        let mut finalizing = accept_async(socket).await.unwrap();
        let finalize = read_frame(&mut finalizing).await;
        assert_eq!(finalize["request"]["kind"], "finalize_access_for_root");
        send_frame(
            &mut finalizing,
            json!({"kind":"finalized","value":{"Ok":null}}),
        )
        .await;

        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let open = read_frame(&mut ws).await;
        assert_eq!(open["request"]["kind"], "connect");
        assert_eq!(open["client_instance"], finalize["client_instance"]);
        ws
    }

    fn input(listener: &TcpListener) -> Value {
        json!({"endpoint": format!("ws://{}/runtime-host", listener.local_addr().unwrap()),
               "bearer":"fixture", "rootId":"root", "clientInstance":"test"})
    }

    #[tokio::test]
    async fn reserved_secret_fields_and_non_object_credential_inputs_fail_before_host_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let attached =
            HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current()).unwrap();
        let bridge = &attached.bridge;
        for input in [
            json!({"nested":{"secret":"not-on-wire"}}),
            json!({"nested":[{"secret":null}]}),
        ] {
            for call in ["ios.hostQuery", "ios.subscribe", "ios.hostMutate"] {
                let args = json!({"endpoint":"web","method":"saveKey","input":input});
                let error = if call == "ios.subscribe" {
                    bridge
                        .open_subscription(args, HostSender::default())
                        .await
                        .unwrap_err()
                } else if call == "ios.hostMutate" {
                    let Err(MutationFailure::NotSubmitted(detail)) =
                        bridge.mutate(args, None).await
                    else {
                        panic!("invalid mutation must not be submitted");
                    };
                    detail
                } else {
                    bridge.dispatch(call, args).await.unwrap_err()
                };
                assert!(error.contains("secret"), "{error}");
            }
        }
        for (endpoint, method) in [
            ("web", "saveKey"),
            ("settings", "saveCredential"),
            ("settings", "saveUsageCredential"),
            ("settings", "updateNetwork"),
        ] {
            let error = bridge
                .mutate(
                    json!({
                        "endpoint":endpoint, "method":method, "input":[], "secret":"attachment"
                    }),
                    None,
                )
                .await
                .unwrap_err();
            assert!(matches!(error, MutationFailure::NotSubmitted(detail)
                if detail.contains("must be a JSON object")));
        }
    }

    #[tokio::test]
    async fn a_redeemed_profile_waiting_to_save_survives_disconnect_but_not_remove() {
        for unpair in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let attached =
                HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
                    .unwrap();
            let bridge = &attached.bridge;
            let profile: HostProfile = serde_json::from_value(json!({
                "rootId":"root", "hostName":"Paired Host", "hostPeerId":bridge.peer_id,
                "relays":[], "directEndpoints":[],
            }))
            .unwrap();
            let cancel = CancellationToken::new();
            let id = {
                let mut state = bridge.state.lock().await;
                let id = state.start_admission("root", cancel.clone());
                state.redeeming.insert(
                    id,
                    Redeeming {
                        root: "root".into(),
                        pause_on_save: false,
                    },
                );
                id
            };
            let edit = bridge.profile_edits.lock().await;
            let action = bridge.dispatch(
                if unpair {
                    "ios.removeHost"
                } else {
                    "ios.disconnectHost"
                },
                json!({"rootId":"root"}),
            );
            tokio::pin!(action);
            assert!(futures_util::poll!(&mut action).is_pending());
            // This is the post-redeem path: the invite is spent and a profile is ready.
            let save = bridge.save_redeemed(id, profile, None);
            tokio::pin!(save);
            assert!(futures_util::poll!(&mut save).is_pending());
            drop(edit);
            action.await.unwrap();
            if unpair {
                assert!(save.await.unwrap_err().contains("removed"));
            } else {
                save.await.unwrap();
            }
            assert!(cancel.is_cancelled());
            let stored = SavedHosts::load(&bridge.profile_path).unwrap();
            assert_eq!(
                stored.get("root").map(HostProfile::reconnect_paused),
                (!unpair).then_some(true)
            );
            let snapshot = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
            assert!(snapshot["active"].is_null());
            assert_eq!(
                snapshot["hosts"].as_array().unwrap().len(),
                usize::from(!unpair)
            );
        }
    }

    #[tokio::test]
    async fn cancelled_websocket_anchor_drops_the_connection_before_admission() {
        let dir = tempfile::tempdir().unwrap();
        let attached =
            HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current()).unwrap();
        let bridge = attached.bridge.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let args = input(&listener);
        let connecting =
            tokio::spawn(async move { bridge.dispatch("ios.connectWebSocket", args).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut ws = open_anchor(&listener).await;
            attached
                .bridge
                .dispatch("ios.cancelPairing", Value::Null)
                .await
                .unwrap();
            assert_eq!(
                connecting.await.unwrap().unwrap_err(),
                "connection cancelled"
            );
            assert!(matches!(ws.next().await, None | Some(Err(_))));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn stale_ui_anchor_cannot_put_query_mutation_or_subscription_on_the_new_host() {
        let dir = tempfile::tempdir().unwrap();
        let attached =
            HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current()).unwrap();
        let bridge = attached.bridge.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let args = input(&listener);
        let connecting =
            tokio::spawn(async move { bridge.dispatch("ios.connectWebSocket", args).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut ws = open_anchor(&listener).await;
            let session = Uuid::new_v4();
            let connected = json!({"kind":"connected", "value":{
                "version":1,"epoch":Uuid::new_v4(),"session":session,
                "source":{"stateDomain":"root","deployment":Uuid::new_v4(),"revision":1},
                "consumers":{"agent":[Uuid::new_v4()]},
                "catalogue":{"endpoints":{"agent":{"registration_epoch":Uuid::new_v4()}}},
            }});
            let bytes = serde_json::to_vec(&connected).unwrap();
            let mut frame = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
            frame.extend_from_slice(&bytes);
            ws.send(Message::Binary(frame.into())).await.unwrap();
            let state = connecting.await.unwrap().unwrap();
            assert_eq!(state["active"]["session"], session.to_string());
            let stale = json!({"anchorSession":Uuid::new_v4(),"endpoint":"agent","method":"openBot",
                               "input":{},"subscriptionId":"watch"});
            let (query, mutation) = tokio::join!(
                attached.bridge.dispatch("ios.hostQuery", stale.clone()),
                attached.bridge.mutate(stale.clone(), None),
            );
            assert_eq!(
                query.unwrap_err(),
                "remote Host anchor no longer matches UI"
            );
            assert!(
                matches!(mutation, Err(MutationFailure::NotSubmitted(reason))
                if reason == "remote Host anchor no longer matches UI")
            );
            assert!(
                matches!(attached.bridge.open_subscription(stale, HostSender::default()).await,
                Err(reason) if reason == "remote Host anchor no longer matches UI")
            );
        })
        .await
        .unwrap();
    }

    async fn send_frame(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        value: impl serde::Serialize,
    ) {
        let bytes = serde_json::to_vec(&value).unwrap();
        let mut frame = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
        frame.extend_from_slice(&bytes);
        ws.send(Message::Binary(frame.into())).await.unwrap();
    }

    async fn read_frame(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> Value {
        let _prefix = ws.next().await.unwrap().unwrap();
        serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap()
    }

    #[tokio::test]
    async fn stalled_image_pages_do_not_use_another_connections_slots() {
        let dir = tempfile::tempdir().unwrap();
        let attached =
            HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current()).unwrap();
        let bridge = &attached.bridge;
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            let (ga, sa, _aa) = progress_host(bridge, &a, "a").await;
            let (gb, sb, _ab) = progress_host(bridge, &b, "b").await;
            let read = |root: &str, generation, offset| bridge.dispatch("ios.hostQuery", json!({
                "rootId":root,"generation":generation,"endpoint":"agent","method":"attachmentImage",
                "input":{"sessionId":"chat","source":{"kind":"uploaded","id":"photo"},"offset":offset}
            }));
            let finish = json!({"kind":"finished","result":{"Ok":"page"},"cleanup":{"Ok":null}});
            let (pages, ()) = tokio::join!(
                futures_util::future::join_all((0..5).map(|n| read("a", ga, n * 32768))),
                async {
                    let mut held = Vec::new();
                    for _ in 0..4 {
                        held.push(open_rpc(&a, sa).await.1);
                    }
                    let (page, ()) = tokio::join!(read("b", gb, 0), async {
                        let (_, mut b_page) = open_rpc(&b, sb).await;
                        send_frame(&mut b_page, finish.clone()).await;
                    });
                    assert_eq!(page.unwrap()["value"], "page");
                    assert!(futures_util::poll!(Box::pin(a.accept())).is_pending());
                    send_frame(held.last_mut().unwrap(), finish.clone()).await;
                    let (_, mut last) = open_rpc(&a, sa).await;
                    send_frame(&mut last, finish.clone()).await;
                    for stream in &mut held[..3] {
                        send_frame(stream, finish.clone()).await;
                    }
                },
            );
            assert!(pages.into_iter().all(|page| page.unwrap()["value"] == "page"));
        }).await.unwrap();
    }

    #[tokio::test]
    async fn another_host_can_disconnect_while_a_query_and_a_mutation_are_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let attached =
            HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current()).unwrap();
        let bridge = &attached.bridge;
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            let session_a = Uuid::new_v4();
            let session_b = Uuid::new_v4();
            let connect = |listener: &TcpListener, root: &str| {
                let mut args = input(listener);
                args["rootId"] = json!(root);
                bridge.dispatch("ios.connectWebSocket", args)
            };
            let (a_state, b_state, anchor_a, _anchor_b) = tokio::join!(
                connect(&a, "a"),
                connect(&b, "b"),
                admit_anchor(&a, "a", session_a),
                admit_anchor(&b, "b", session_b),
            );
            a_state.unwrap();
            let b_generation = b_state.unwrap()["connections"]["b"]["connection"]["generation"].clone();
            let args = |method| {
                json!({
                    "rootId": "b", "generation": b_generation, "endpoint": "agent", "method": method, "input": {}
                })
            };
            let (query, mutation, ()) =
                tokio::join!(
                    bridge.dispatch("ios.hostQuery", args("read")),
                    bridge.mutate(args("write"), None),
                    async {
                        let (method, first) = open_rpc(&b, session_b).await;
                        let (other, second) = open_rpc(&b, session_b).await;
                        assert_ne!(method, other);
                        let (mut query, mut mutation) = if method == "read" {
                            (first, second)
                        } else {
                            (second, first)
                        };
                        let reference = json!({"operation": Uuid::new_v4()});
                        send_frame(
                            &mut mutation,
                            json!({"kind":"prepared","reference":reference}),
                        )
                        .await;
                        assert_eq!(read_frame(&mut mutation).await["kind"], "confirm");

                        drop(anchor_a);
                        loop {
                            let state = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
                            if state["connections"]["a"]["status"] != "connected" {
                                assert_eq!(
                                    state["connections"]["b"]["connection"]["session"],
                                    session_b.to_string()
                                );
                                break;
                            }
                            tokio::task::yield_now().await;
                        }

                        send_frame(&mut query, json!({
                        "kind":"finished","result":{"Ok":"read result"},"cleanup":{"Ok":null}
                    })).await;
                        send_frame(
                            &mut mutation,
                            json!({
                                "kind":"mutation","cleanup":{"Ok":null},
                                "reply":{"reference":reference,"receipt":{
                                    "kind":"recorded","outcome":{"kind":"returned",
                                        "result":{"kind":"success","value":"write result"}}
                                }}
                            }),
                        )
                        .await;
                    },
                );
            assert_eq!(query.unwrap()["value"], "read result");
            assert_eq!(mutation.unwrap()["value"], "write result");
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn progress_backpressure_is_lossless_and_isolated_to_the_call() {
        let (_dir, host, app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (a_generation, a_session, _anchor_a) = progress_host(bridge, &a, "a").await;
            let (b_generation, b_session, _anchor_b) = progress_host(bridge, &b, "b").await;
            let (mut a_call, a_ref) =
                start_progress(bridge, &a, "a", a_generation, a_session).await;
            for step in 0..PROGRESS_WINDOW * 2 {
                send_frame(&mut a_call, json!({"kind":"progress","value":step})).await;
            }
            finish_mutation(&mut a_call, a_ref).await;

            let mut last = Value::Null;
            for step in 0..PROGRESS_WINDOW {
                last = events.recv().await.unwrap();
                assert_progress(&last, "a", a_generation, json!(step));
            }

            // B's only prompt and its terminal error arrive while A is still unacked.
            let (mut b_call, _) = start_progress(bridge, &b, "b", b_generation, b_session).await;
            let prompt = json!({"url":"https://login.example.test/device","user_code":"SINGLE"});
            send_frame(&mut b_call, json!({"kind":"progress","value":prompt})).await;
            send_frame(
                &mut b_call,
                json!({"kind":"aborted","reason":"login failed"}),
            )
            .await;
            assert_progress(&events.recv().await.unwrap(), "b", b_generation, prompt);
            let terminal = events.recv().await.unwrap();
            assert_eq!(terminal["rootId"], "b");
            assert!(terminal["error"].as_str().unwrap().contains("login failed"));
            assert!(events.try_recv().is_err(), "unacked A exceeded its window");

            // Returning only one credit must deliver exactly the next frame.
            ack_progress(bridge, &last, 1);
            assert_progress(
                &events.recv().await.unwrap(),
                "a",
                a_generation,
                json!(PROGRESS_WINDOW),
            );
            ack_progress(bridge, &last, PROGRESS_WINDOW);
            for step in PROGRESS_WINDOW + 1..PROGRESS_WINDOW * 2 {
                assert_progress(
                    &events.recv().await.unwrap(),
                    "a",
                    a_generation,
                    json!(step),
                );
            }
            // The terminal reply does not require ACKs for the last window.
            assert_eq!(
                events.recv().await.unwrap(),
                json!({"rootId":"a","reply":{"value":"done"}}),
            );
        })
        .await
        .unwrap();
        drop(app);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retiring_the_host_wakes_unacked_progress_without_masking_the_error() {
        let (_dir, host, app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (old, session, _anchor) = progress_host(bridge, &listener, "root").await;
            let (mut blocked, _) = start_progress(bridge, &listener, "root", old, session).await;
            fill_progress_window(&mut blocked, &mut events, old).await;
            send_frame(
                &mut blocked,
                json!({"kind":"aborted","reason":"original error"}),
            )
            .await;

            let (new, session, _anchor) = progress_host(bridge, &listener, "root").await;
            assert_ne!(old, new);
            let terminal = events.recv().await.unwrap();
            assert_eq!(terminal["rootId"], "root");
            assert!(
                terminal["error"]
                    .as_str()
                    .unwrap()
                    .contains("original error")
            );

            let (mut call, reference) =
                start_progress(bridge, &listener, "root", new, session).await;
            send_frame(&mut call, json!({"kind":"progress","value":"fresh"})).await;
            finish_mutation(&mut call, reference).await;
            assert_progress(&events.recv().await.unwrap(), "root", new, json!("fresh"));
            assert_eq!(
                events.recv().await.unwrap(),
                json!({"rootId":"root","reply":{"value":"done"}}),
            );
        })
        .await
        .unwrap();
        drop(app);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn detaching_the_app_or_dropping_the_bridge_wakes_unacked_progress() {
        for detach_app in [true, false] {
            let (_dir, host, app, mut events) =
                progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
            let bridge = host.bridge.clone();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                let (generation, session, _anchor) =
                    progress_host(&bridge, &listener, "root").await;
                let (mut call, _) =
                    start_progress(&bridge, &listener, "root", generation, session).await;
                fill_progress_window(&mut call, &mut events, generation).await;
                send_frame(&mut call, json!({"kind":"aborted","reason":"last error"})).await;
                if detach_app {
                    drop(app);
                    assert!(matches!(call.next().await, None | Some(Err(_))));
                } else {
                    drop(host);
                    let terminal = events.recv().await.unwrap();
                    assert!(terminal["error"].as_str().unwrap().contains("last error"));
                    drop(app);
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stalled_progress_leaves_the_terminal_host_error_visible() {
        let stall_timeout = Duration::from_millis(50);
        let (_dir, host, _app, mut events) = progress_fixture(stall_timeout, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            let (mut call, _) =
                start_progress(bridge, &listener, "root", generation, session).await;
            for step in 0..PROGRESS_WINDOW {
                send_frame(&mut call, json!({"kind":"progress","value":step})).await;
                assert_progress(
                    &events.recv().await.unwrap(),
                    "root",
                    generation,
                    json!(step),
                );
            }

            let start = tokio::time::Instant::now();
            for step in PROGRESS_WINDOW..2 * PROGRESS_WINDOW {
                send_frame(&mut call, json!({"kind":"progress","value":step})).await;
            }
            send_frame(
                &mut call,
                json!({"kind":"aborted","reason":"Host aborted the mutation"}),
            )
            .await;

            let reply = events.recv().await.unwrap();
            assert_eq!(reply["rootId"], "root");
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("Host aborted the mutation")
            );
            assert!(start.elapsed() >= stall_timeout);
            assert!(
                events.try_recv().is_err(),
                "stalled call exceeded the progress window"
            );
        })
        .await
        .expect("stalled progress blocked the terminal Host error");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn message_identity_reaches_the_ui_before_confirm_even_if_the_receipt_is_lost() {
        let (_dir, host, _app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            let namespace = format!("ma_{}", "b".repeat(64));
            for room in [true, false] {
                bridge.channel.send("test.mutate", json!({
                    "rootId":"root","generation":generation,"endpoint":"agent","method":"send",
                    "progressId":"shared","prepareMessage":if room {"room"} else {"agent"},
                    "input":{"sessionId":format!("{namespace}_{}", "0".repeat(32)),"message":"hello"},
                })).unwrap();
                let (method, mut call) = open_rpc(&listener, session).await;
                assert_eq!(method, "send");
                let reference = json!({
                    "source":{"stateDomain":"a".repeat(64),"deployment":"00000000-0000-4000-8000-000000000001","revision":1},
                    "namespace":["00000000-0000-4000-8000-000000000002"],
                    "export":"agent","method":"send","operation":"00000000-0000-4000-8000-000000000003",
                    "fingerprint":"c".repeat(64),
                    "contract":{"name":"agent","version":1,"transport":"remote","digest":"d".repeat(64)},
                    "recovery":"journal_v1",
                });
                let prepared = maka_host_runtime::application::transport::Reply::Prepared {
                    reference: serde_json::from_value(reference.clone()).unwrap(),
                };
                send_frame(&mut call, prepared).await;

                let event = events.recv().await.unwrap();
                assert_eq!(event["requiresObserver"], true);
                assert_progress(&event, "root", generation, json!({
                    "kind":"message_prepared",
                    "messageId":format!("m_{namespace}_d890eb52ae2e14fd98c6e212a7a0f214{}", if room { "" } else { "_aa2c0a3f8a5be49f" }),
                }));
                assert!(tokio::time::timeout(Duration::from_millis(50), call.next()).await.is_err(),
                    "the Host could commit before the UI installed the message ID");
                ack_progress(bridge, &event, event["sequence"].as_u64().unwrap());
                assert_eq!(read_frame(&mut call).await["kind"], "confirm");
                if !room {
                    drop(call);
                    let reply = events.recv().await.unwrap();
                    assert!(reply["error"].as_str().unwrap().contains("not acknowledged"), "{reply}");
                    continue;
                }
                finish_mutation(&mut call, reference).await;
                assert_eq!(events.recv().await.unwrap(), json!({"rootId":"root","reply":{"value":"done"}}));
            }
        }).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn send_timeout_only_reports_not_submitted_before_confirm() {
        let (_dir, host, _app, mut events) =
            progress_fixture(Duration::from_millis(60), Duration::from_millis(500));
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            for room in [false, true] {
                let start_send = || bridge.channel.send("test.mutate", json!({
                    "rootId":"root","generation":generation,"endpoint":"agent","method":"send",
                    "progressId":"shared","prepareMessage":room.then_some("room"),
                    "input":{"sessionId":format!("ma_test_{}", "0".repeat(32)),"message":"Keep this"},
                })).unwrap();

                start_send();
                let (_, mut call) = open_rpc(&listener, session).await;
                let reference = json!({"operation":Uuid::new_v4()});
                if room {
                    send_frame(&mut call, json!({"kind":"prepared","reference":reference})).await;
                    assert_eq!(events.recv().await.unwrap()["value"]["kind"], "message_prepared");
                    // The UI never ACKs this Prepared event.
                }
                let reply = events.recv().await.unwrap();
                assert!(reply["reply"]["notSubmitted"].is_string(), "{reply}");
                assert!(matches!(call.next().await, None | Some(Err(_))), "pre-confirm timeout sent a frame");
                assert!(bridge.state.lock().await.mutation_progress.is_empty());

                start_send();
                let (_, mut call) = open_rpc(&listener, session).await;
                let reference = json!({"operation":Uuid::new_v4()});
                send_frame(&mut call, json!({"kind":"prepared","reference":reference})).await;
                if room {
                    let event = events.recv().await.unwrap();
                    ack_progress(bridge, &event, event["sequence"].as_u64().unwrap());
                }
                assert_eq!(read_frame(&mut call).await["kind"], "confirm");
                // No terminal receipt: the Host might already have committed.
                let reply = events.recv().await.unwrap();
                assert!(reply["error"].as_str().unwrap().contains("not acknowledged"), "{reply}");
                assert!(bridge.state.lock().await.mutation_progress.is_empty());
            }
        }).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prediction_deadline_distinguishes_preparation_from_confirmation() {
        let (_dir, host, _app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, Duration::from_secs(1));
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            let start = |turn| {
                bridge
                    .channel
                    .send(
                        "test.mutate",
                        json!({
                            "rootId":"root","generation":generation,"endpoint":"agent",
                            "method":"predictNextMessage",
                            "input":{"sessionId":"chat","expectedTurnId":turn,"trigger":"live"},
                        }),
                    )
                    .unwrap();
            };

            start("t1");
            let (method, mut call) = open_rpc(&listener, session).await;
            assert_eq!(method, "predictNextMessage");
            let reply = events.recv().await.unwrap();
            assert_eq!(
                reply["reply"]["notSubmitted"],
                "Timed out preparing the Host mutation"
            );
            assert!(matches!(call.next().await, None | Some(Err(_))));

            start("t1");
            let (method, mut call) = open_rpc(&listener, session).await;
            assert_eq!(method, "predictNextMessage");
            prepare_mutation(&mut call).await;
            let reply = events.recv().await.unwrap();
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("not acknowledged"),
                "{reply}"
            );
            assert!(reply.get("reply").is_none(), "{reply}");

            start("t2");
            let (method, mut call) = open_rpc(&listener, session).await;
            assert_eq!(method, "predictNextMessage");
            let reference = prepare_mutation(&mut call).await;
            finish_mutation(&mut call, reference).await;
            assert_eq!(
                events.recv().await.unwrap(),
                json!({"rootId":"root","reply":{"value":"done"}})
            );
        })
        .await
        .expect("prediction calls did not observe the native deadline");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_controls_can_retry_after_prepare_failure() {
        let (_dir, host, _app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            for method in ["continueRun", "stop", "changeGoal"] {
                let data = json!({"rootId":"root","generation":generation,"endpoint":"agent",
                    "method":method,"input":{"sessionId":"chat","runId":"run","sourceRunId":"run"}});
                bridge.channel.send("test.mutate", data.clone()).unwrap();
                let (actual, mut call) = open_rpc(&listener, session).await;
                assert_eq!(actual, method);
                send_frame(&mut call, json!({"kind":"aborted","reason":"prepare refused"})).await;

                let reply = events.recv().await.unwrap();
                assert!(reply["reply"]["notSubmitted"].as_str().unwrap().contains("prepare refused"), "{reply}");
                assert!(matches!(call.next().await, None | Some(Err(_))));

                bridge.channel.send("test.mutate", data).unwrap();
                let (actual, mut retry) = open_rpc(&listener, session).await;
                assert_eq!(actual, method);
                let reference = prepare_mutation(&mut retry).await;
                finish_mutation(&mut retry, reference).await;
                assert_eq!(events.recv().await.unwrap(), json!({"rootId":"root","reply":{"value":"done"}}));
            }
        }).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn known_non_execution_is_retryable_after_confirm() {
        let (_dir, host, _app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            for method in ["send", "changeGoal"] {
                bridge.channel.send("test.mutate", json!({
                    "rootId":"root","generation":generation,"endpoint":"agent","method":method,
                    "input":{"sessionId":"chat"},
                })).unwrap();
                let (_, mut call) = open_rpc(&listener, session).await;
                let reference = prepare_mutation(&mut call).await;
                send_frame(&mut call, json!({
                    "kind":"mutation","cleanup":{"Ok":null},
                    "reply":{"reference":reference,"receipt":{"kind":"recorded",
                        "outcome":{"kind":"not_executed","proof":{"kind":"provider_prevented_before_start"}}}},
                })).await;
                let reply = events.recv().await.unwrap();
                assert!(reply["reply"]["notSubmitted"].is_string(), "{reply}");
                assert!(reply.get("error").is_none(), "{reply}");
            }
        }).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_controls_losing_the_connection_after_confirm_have_no_retryable_receipt() {
        let (_dir, host, _app, mut events) =
            progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT);
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
            for method in ["continueRun", "stop", "changeGoal"] {
                bridge.channel.send("test.mutate", json!({
                    "rootId":"root","generation":generation,"endpoint":"agent","method":method,
                    "input":{"sessionId":"chat","runId":"run","sourceRunId":"run"},
                })).unwrap();
                let (actual, mut call) = open_rpc(&listener, session).await;
                assert_eq!(actual, method);
                let _reference = prepare_mutation(&mut call).await;
                drop(call);

                let reply = events.recv().await.unwrap();
                assert!(
                    reply["error"]
                        .as_str()
                        .unwrap()
                        .contains("not acknowledged"),
                    "{reply}"
                );
                assert!(reply.get("reply").is_none(), "{reply}");
            }
        })
        .await
        .unwrap();
    }

    fn progress_fixture(
        stall_timeout: Duration,
        chat_mutation_timeout: Duration,
    ) -> (
        tempfile::TempDir,
        HostBridge,
        nsh_testing::Headless,
        tokio::sync::mpsc::UnboundedReceiver<Value>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let channel = HostChannel::new();
        let host = HostBridge::attach_with_timeouts(
            channel.clone(),
            dir.path().into(),
            Handle::current(),
            stall_timeout,
            chat_mutation_timeout,
        )
        .unwrap();
        let bundle = nsh_engine::Bundle::source(
            r#"
            import { host } from 'nsh';
            host.on('ios.mutationProgress', event => host.post('test.event', event));
            host.on('test.ack', ack => host.post('ios.ackMutationProgress', ack));
            host.on('test.mutate', async (data) => {
                const {rootId} = data;
                try {
                    const reply = await host.call('ios.hostMutate', data, {timeout: 0});
                    host.post('test.event', {rootId, reply});
                } catch (error) {
                    host.post('test.event', {rootId, error: String(error)});
                }
            });
        "#
            .to_owned(),
        )
        .with_capabilities_json(Some(r#"{"host":true}"#))
        .unwrap();
        let (events, received) = tokio::sync::mpsc::unbounded_channel();
        channel.handle("test.event", move |mut call| {
            events.send(call.take_data()).unwrap();
        });
        let mut engine = nsh_engine::EngineConfig::new(bundle);
        engine.host = channel;
        engine.runtime = Some(Handle::current());
        (
            dir,
            host,
            nsh_testing::Headless::start(engine).unwrap(),
            received,
        )
    }

    async fn progress_host(
        bridge: &Bridge,
        listener: &TcpListener,
        root: &str,
    ) -> (
        u64,
        Uuid,
        tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) {
        let session = Uuid::new_v4();
        let mut args = input(listener);
        args["rootId"] = json!(root);
        let (snap, anchor) = tokio::join!(
            bridge.dispatch("ios.connectWebSocket", args),
            admit_anchor(listener, root, session),
        );
        (
            snap.unwrap()["active"]["generation"].as_u64().unwrap(),
            session,
            anchor,
        )
    }

    async fn start_progress(
        bridge: &Bridge,
        listener: &TcpListener,
        root: &str,
        generation: u64,
        session: Uuid,
    ) -> (
        tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        Value,
    ) {
        bridge
            .channel
            .send(
                "test.mutate",
                json!({
                    "rootId":root, "generation":generation, "endpoint":"agent",
                    "method":"write", "input":{}, "progressId":"shared",
                }),
            )
            .unwrap();
        let (_, mut call) = open_rpc(listener, session).await;
        let reference = prepare_mutation(&mut call).await;
        (call, reference)
    }

    async fn fill_progress_window(
        call: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
        generation: u64,
    ) {
        for step in 0..=PROGRESS_WINDOW {
            send_frame(call, json!({"kind":"progress","value":step})).await;
        }
        for step in 0..PROGRESS_WINDOW {
            assert_progress(
                &events.recv().await.unwrap(),
                "root",
                generation,
                json!(step),
            );
        }
    }

    fn assert_progress(event: &Value, root: &str, generation: u64, value: Value) {
        assert_eq!(event["rootId"], root, "{event}");
        assert_eq!(event["generation"], generation, "{event}");
        assert_eq!(event["progressId"], "shared", "{event}");
        assert_eq!(event["value"], value, "{event}");
    }

    fn ack_progress(bridge: &Bridge, event: &Value, sequence: u64) {
        bridge
            .channel
            .send(
                "test.ack",
                json!({
                    "deliveryId":event["deliveryId"], "sequence":sequence,
                }),
            )
            .unwrap();
    }

    async fn prepare_mutation(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> Value {
        let reference = json!({"operation":Uuid::new_v4()});
        send_frame(ws, json!({"kind":"prepared","reference":reference})).await;
        assert_eq!(read_frame(ws).await["kind"], "confirm");
        reference
    }

    async fn finish_mutation(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        reference: Value,
    ) {
        send_frame(
            ws,
            json!({
                "kind":"mutation","cleanup":{"Ok":null},
                "reply":{"reference":reference,"receipt":{"kind":"recorded","outcome":{
                    "kind":"returned","result":{"kind":"success","value":"done"},
                }}},
            }),
        )
        .await;
    }

    async fn admit_anchor(
        listener: &TcpListener,
        root: &str,
        session: Uuid,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let mut ws = open_anchor(listener).await;
        send_frame(
            &mut ws,
            json!({"kind":"connected", "value":{
                "version":1,"epoch":Uuid::new_v4(),"session":session,
                "source":{"stateDomain":root,"deployment":Uuid::new_v4(),"revision":1},
                "consumers":{"agent":[Uuid::new_v4()]},
                "catalogue":{"endpoints":{"agent":{"registration_epoch":Uuid::new_v4()}}},
            }}),
        )
        .await;
        ws
    }

    async fn open_rpc(
        listener: &TcpListener,
        session: Uuid,
    ) -> (
        String,
        tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        assert_eq!(
            read_frame(&mut ws).await["request"]["session"],
            session.to_string()
        );
        send_frame(&mut ws, json!({"kind":"accepted"})).await;
        let call = read_frame(&mut ws).await;
        assert_eq!(read_frame(&mut ws).await, json!({}));
        send_frame(&mut ws, json!({"kind":"ready"})).await;
        (call["method"].as_str().unwrap().to_owned(), ws)
    }

    async fn accept_subscription(
        listener: &TcpListener,
        session: Uuid,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let (method, mut stream) = open_rpc(listener, session).await;
        assert_eq!(method, "watch");
        send_frame(&mut stream, json!({"kind":"subscribed"})).await;
        stream
    }

    #[tokio::test]
    async fn reloading_closes_live_subscriptions_and_rejects_late_registrations() {
        let dir = tempfile::tempdir().unwrap();
        let channel = HostChannel::new();
        let host =
            HostBridge::attach(channel.clone(), dir.path().into(), Handle::current()).unwrap();
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        channel.handle("test.event", move |mut call| {
            events.send((call.sender(), call.take_data())).unwrap();
        });
        let bundle = nsh_engine::Bundle::source(
            r#"
            import { host } from 'nsh';
            host.on('ios.subscriptionItem', event => host.post('test.event', {item: event.item}));
            host.on('ios.subscriptionEnded', event => host.post('test.event', {ended: event}));
            host.on('test.subscribe', async data => {
                const handle = await host.call('ios.subscribe', data, {timeout: 0});
                host.post('test.event', {handle});
            });
            host.on('test.unsubscribe', async handle => {
                const reply = await host.call('ios.unsubscribe', handle);
                host.post('test.event', reply);
            });
            host.post('test.event', 'ready');
            "#
            .to_owned(),
        )
        .with_capabilities_json(Some(r#"{"host":true}"#))
        .unwrap();
        let mut config = nsh_engine::EngineConfig::new(bundle);
        config.host = channel.clone();
        let bridge = &host.bridge;
        let _original = nsh_testing::Headless::start(config.clone()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (active, session, _anchor) = progress_host(bridge, &listener, "root").await;
            let (old_caller, ready) = received.recv().await.unwrap();
            assert_eq!(ready, "ready");
            let id = "stream";
            let input = json!({
                "rootId":"root", "generation":active, "endpoint":"agent",
                "method":"watch", "subscriptionId":id, "input":{},
            });
            let accept = || accept_subscription(&listener, session);
            channel.send("test.subscribe", input.clone()).unwrap();
            let mut old_stream = accept().await;
            let (_, reply) = received.recv().await.unwrap();
            let old_handle = &reply["handle"];
            assert_eq!(old_handle["subscriptionId"], id);
            assert_eq!(read_frame(&mut old_stream).await["kind"], "pull");
            send_frame(&mut old_stream, json!({"kind":"item","value":"old app"})).await;
            assert_eq!(received.recv().await.unwrap().1, json!({"item":"old app"}));
            assert_eq!(read_frame(&mut old_stream).await["kind"], "pull");

            let (_, _, calls) = bridge
                .calls(&read_only_rpc(input.clone()).unwrap())
                .await
                .unwrap();
            // Park a second old call after its handshake, before registration.
            let (late_subscription, mut late_stream) =
                tokio::join!(calls.subscribe("agent", "watch", json!({})), accept());
            let late_subscription = late_subscription.unwrap();

            // Keep the original engine alive: taking over its channel must
            // wake the idle stream without waiting for the next remote item.
            let _replacement = nsh_testing::Headless::start(config).unwrap();
            assert_eq!(received.recv().await.unwrap().1, "ready");
            // On this single-thread runtime, the task closes the stream and
            // unregisters it before the server can observe the disconnect.
            assert!(matches!(old_stream.next().await, None | Some(Err(_))));
            channel
                .send("test.unsubscribe", old_handle.clone())
                .unwrap();
            assert_eq!(received.recv().await.unwrap().1, json!({"cancelled":false}));

            channel.send("test.subscribe", input).unwrap();
            let mut new_stream = accept().await;
            assert_eq!(
                received.recv().await.unwrap().1["handle"]["subscriptionId"],
                id
            );
            assert_eq!(read_frame(&mut new_stream).await["kind"], "pull");
            let late = bridge
                .register_subscription(
                    "root".into(),
                    active,
                    id.into(),
                    old_caller,
                    late_subscription,
                )
                .await;
            assert_eq!(late.unwrap_err(), "app closed during subscription setup");
            assert!(matches!(late_stream.next().await, None | Some(Err(_))));
            send_frame(&mut new_stream, json!({"kind":"item","value":"new app"})).await;
            assert_eq!(received.recv().await.unwrap().1, json!({"item":"new app"}));
        })
        .await
        .expect("reloading must close the old stream without disturbing the replacement");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn receipts_are_read_for_both_early_and_late_registrations() {
        let dir = tempfile::tempdir().unwrap();
        let attached =
            HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current()).unwrap();
        let bridge = attached.bridge.clone();
        let host_peer_id = bridge.peer_id.to_string();
        let scope = ReceiptScope {
            root: "root".into(),
            host_peer_id: host_peer_id.clone(),
        };
        let original = bridge.state.lock().await.next_generation();
        bridge.state.lock().await.profiles.insert(scope.root.clone(), serde_json::from_value(json!({
            "rootId":"root","hostName":"test","hostPeerId":host_peer_id,"relays":[],"directEndpoints":[]
        })).unwrap());
        let early = json!({"operation":Uuid::new_v4()});
        let late = json!({"operation":Uuid::new_v4()});
        bridge
            .register_uncertain(original, scope.clone(), early.clone())
            .await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}/runtime-host", listener.local_addr().unwrap());
        let new = bridge
            .state
            .lock()
            .await
            .start_admission("root", CancellationToken::new());
        let connecting = tokio::spawn({
            let bridge = bridge.clone();
            async move {
                let connection = RemoteHostConnection::connect_websocket(
                    &endpoint,
                    TlsTrust::System,
                    "fixture".into(),
                    "root",
                    "test".into(),
                )
                .await
                .unwrap();
                // Use the local wire fixture for RPC bytes; production uses the same
                // receipt query framing over the admitted QUIC connection.
                bridge.install(new, connection, "quic", None).await.unwrap()
            }
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut anchor = open_anchor(&listener).await;
            let session = Uuid::new_v4();
            send_frame(
                &mut anchor,
                json!({"kind":"connected","value":{
                    "version":1,"epoch":Uuid::new_v4(),"session":session,
                    "source":{"stateDomain":"root","deployment":Uuid::new_v4(),"revision":1},
                    "consumers":{"receipts":[Uuid::new_v4()]},
                    "catalogue":{"endpoints":{"receipts":{"registration_epoch":Uuid::new_v4()}}}
                }}),
            )
            .await;
            connecting.await.unwrap();

            let mut config = crate::engine_config(bridge.channel.clone(), Handle::current());
            config.viewport =
                nsh_core::Size::new(nsh_core::prelude::px(390.), nsh_core::prelude::px(844.));
            config.environment.reduce_motion = true;
            let mut app = nsh_testing::Headless::start(config).unwrap();
            app.wait_for("text:test · Online").unwrap();

            answer_receipt(&listener, session, &early, json!({"kind":"not_recorded"})).await;
            app.wait_for("text:/Recovered 0 results.*1 operation is still unconfirmed/")
                .unwrap();
            bridge
                .register_uncertain(original, scope, late.clone())
                .await;
            answer_receipt(
                &listener,
                session,
                &late,
                json!({"kind":"recorded","outcome":{"kind":"returned"}}),
            )
            .await;
            app.wait_for("text:/Recovered 1 result.*1 operation is still unconfirmed/")
                .unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attachment_cancel_before_prepare_closes_without_confirm() {
        let dir = tempfile::tempdir().unwrap();
        let channel = HostChannel::new();
        let attached =
            HostBridge::attach(channel.clone(), dir.path().into(), Handle::current()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (generation, session, _anchor) =
            progress_host(&attached.bridge, &listener, "root").await;
        let (_app, mut events) = attachment_driver(&attached, &channel);
        tokio::time::timeout(Duration::from_secs(5), async {
            channel
                .send("test.upload", json!({"generation": generation}))
                .unwrap();
            let mut call = accept_upload(&listener, session).await;
            channel.send("test.leaveUpload", json!("attempt")).unwrap();
            assert_eq!(events.recv().await.unwrap(), json!({"left":"attempt"}));
            assert_eq!(events.recv().await.unwrap()["kind"], "cancelled");
            assert!(matches!(
                call.next().await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnect_recovers_confirmed_upload_ahead_of_stalled_journal_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let channel = HostChannel::new();
        let attached =
            HostBridge::attach(channel.clone(), dir.path().into(), Handle::current()).unwrap();
        let bridge = &attached.bridge;
        save_upload_test_host(bridge).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (generation, session, _anchor) = upload_receipt_connection(bridge, &listener).await;
        let (_app, mut events) = attachment_driver(&attached, &channel);
        let scope = ReceiptScope {
            root: "root".into(),
            host_peer_id: bridge.peer_id.to_string(),
        };
        let journal: Vec<_> = (0..3)
            .map(|_| json!({"operation":Uuid::new_v4()}))
            .collect();
        for reference in &journal {
            bridge
                .register_uncertain(generation, scope.clone(), reference.clone())
                .await;
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            channel
                .send("test.upload", json!({"generation": generation}))
                .unwrap();
            let mut upload = accept_upload(&listener, session).await;
            let reference = prepare_mutation(&mut upload).await;
            channel.send("test.leaveUpload", json!("attempt")).unwrap();
            assert_eq!(events.recv().await.unwrap(), json!({"left":"attempt"}));
            drop(upload);
            assert_eq!(
                events.recv().await.unwrap(),
                json!({"attemptId":"attempt","phase":"confirming"})
            );
            let _old_receipt = accept_receipt(&listener, session, &reference).await;
            bridge.state.lock().await.remove_connection("root");
            let (_, reconnected, _new_anchor) = upload_receipt_connection(bridge, &listener).await;
            let restored = json!({"kind":"uploaded","attachment":{
                "sessionId":"conversation","id":"original-id","bytes":2,
                "name":"raw.bin","mimeType":"application/octet-stream",
            }});
            // Accept both streams in whichever order they start. The journal
            // never replies, and all three entries precede the upload.
            let (first, first_stream) = open_receipt(&listener, reconnected).await;
            let (second, second_stream) = open_receipt(&listener, reconnected).await;
            let (mut receipt, _stalled) = if first == reference {
                assert!(journal.contains(&second));
                (first_stream, second_stream)
            } else {
                assert!(journal.contains(&first));
                assert_eq!(second, reference);
                (second_stream, first_stream)
            };
            finish_receipt(
                &mut receipt,
                &reference,
                json!({
                    "kind":"recorded","outcome":{"kind":"returned",
                        "result":{"kind":"success","value":restored}},
                }),
            )
            .await;
            assert_eq!(events.recv().await.unwrap(), restored);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaving_chat_cancels_queued_upload_without_waiting_for_the_slot() {
        let dir = tempfile::tempdir().unwrap();
        let channel = HostChannel::new();
        let attached =
            HostBridge::attach(channel.clone(), dir.path().into(), Handle::current()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (generation, session, _anchor) =
            progress_host(&attached.bridge, &listener, "root").await;
        let (_app, mut events) = attachment_driver(&attached, &channel);
        tokio::time::timeout(Duration::from_secs(5), async {
            channel
                .send("test.upload", json!({"generation":generation}))
                .unwrap();
            let mut first = accept_upload(&listener, session).await;
            let reference = prepare_mutation(&mut first).await;
            channel
                .send(
                    "test.upload",
                    json!({"generation":generation,"attempt":"queued"}),
                )
                .unwrap();
            channel.send("test.leaveUpload", json!("queued")).unwrap();
            assert_eq!(events.recv().await.unwrap(), json!({"left":"queued"}));
            assert_eq!(events.recv().await.unwrap(), json!({"kind":"cancelled"}));
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
            finish_mutation(&mut first, reference).await;
            assert_eq!(events.recv().await.unwrap(), "done");
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upload_receipt_stream_failure_timeout_and_cancel_settle_without_reupload() {
        enum ReceiptStream {
            Disconnect,
            Stall,
            Cancel,
        }
        for fault in [
            ReceiptStream::Disconnect,
            ReceiptStream::Stall,
            ReceiptStream::Cancel,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let channel = HostChannel::new();
            let attached =
                HostBridge::attach(channel.clone(), dir.path().into(), Handle::current()).unwrap();
            let bridge = &attached.bridge;
            save_upload_test_host(bridge).await;
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (generation, session, _anchor) = upload_receipt_connection(bridge, &listener).await;
            let (_app, mut events) = attachment_driver(&attached, &channel);
            tokio::time::timeout(Duration::from_secs(10), async {
                channel
                    .send("test.upload", json!({"generation": generation}))
                    .unwrap();
                let mut upload = accept_upload(&listener, session).await;
                let reference = prepare_mutation(&mut upload).await;
                drop(upload);
                assert_eq!(
                    events.recv().await.unwrap(),
                    json!({"attemptId":"attempt","phase":"confirming"})
                );
                let receipt = accept_receipt(&listener, session, &reference).await;
                let (_stalled, deadline) = match fault {
                    ReceiptStream::Disconnect => {
                        drop(receipt);
                        (None, Duration::from_secs(2))
                    }
                    ReceiptStream::Stall => (
                        Some(receipt),
                        RECEIPT_QUERY_TIMEOUT + Duration::from_secs(2),
                    ),
                    ReceiptStream::Cancel => {
                        channel.send("test.cancelUpload", json!(null)).unwrap();
                        (Some(receipt), Duration::from_secs(2))
                    }
                };
                let result = tokio::time::timeout(deadline, events.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(result["kind"], "unconfirmed");
                assert!(
                    bridge
                        .state
                        .lock()
                        .await
                        .current("root", generation)
                        .is_some()
                );
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), listener.accept())
                        .await
                        .is_err(),
                    "a failed receipt lookup must not start another upload"
                );
            })
            .await
            .unwrap();
        }
    }

    async fn save_upload_test_host(bridge: &Bridge) {
        bridge.state.lock().await.profiles.insert(
            "root".into(),
            serde_json::from_value(json!({
                "rootId":"root","hostName":"test","hostPeerId":bridge.peer_id.to_string(),
                "relays":[],"directEndpoints":[],
            }))
            .unwrap(),
        );
    }

    fn attachment_driver(
        attached: &HostBridge,
        channel: &HostChannel,
    ) -> (
        nsh_testing::Headless,
        tokio::sync::mpsc::UnboundedReceiver<Value>,
    ) {
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        channel.handle("test.uploadEvent", move |mut call| {
            send.send(call.take_data()).unwrap();
        });
        let mut config =
            crate::engine_config_with_bridge(channel.clone(), Handle::current(), attached);
        config.app = nsh_engine::Bundle::source(
            r#"
            import { host } from 'nsh';
            import { iosAttachments } from 'maka/host';
            host.on('ios.attachmentProgress', event => {
                if (event.phase === 'confirming') host.post('test.uploadEvent', event);
            });
            host.on('test.upload', async ({generation, attempt = 'attempt'}) => {
                const url = URL.createObjectURL(new File([new Uint8Array([0, 255])], 'raw.bin'));
                try {
                    const result = await iosAttachments.upload('root', generation, 'conversation',
                        attempt, 'raw.bin', url);
                    host.post('test.uploadEvent', result);
                } catch (err) {
                    host.post('test.uploadEvent', {error: String(err)});
                } finally {
                    URL.revokeObjectURL(url);
                }
            });
            host.on('test.cancelUpload', () => iosAttachments.cancel('attempt'));
            host.on('test.leaveUpload', attempt => {
                iosAttachments.cancelBeforeConfirm(attempt);
                host.post('test.uploadEvent', {left: attempt});
            });
        "#
            .into(),
        )
        .with_capabilities_json(Some(r#"{"host":true}"#))
        .unwrap()
        .into();
        (nsh_testing::Headless::start(config).unwrap(), receive)
    }

    async fn upload_receipt_connection(
        bridge: &Bridge,
        listener: &TcpListener,
    ) -> (
        u64,
        Uuid,
        tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) {
        let generation = bridge
            .state
            .lock()
            .await
            .start_admission("root", CancellationToken::new());
        let session = Uuid::new_v4();
        let endpoint = format!("ws://{}/runtime-host", listener.local_addr().unwrap());
        let (snapshot, anchor) =
            tokio::join!(
                async {
                    let connection = RemoteHostConnection::connect_websocket(
                        &endpoint,
                        TlsTrust::System,
                        "fixture".into(),
                        "root",
                        "test".into(),
                    )
                    .await
                    .unwrap();
                    bridge
                        .install(generation, connection, "quic", None)
                        .await
                        .unwrap()
                },
                async {
                    let mut anchor = open_anchor(listener).await;
                    send_frame(&mut anchor, json!({"kind":"connected","value":{
                    "version":1,"epoch":Uuid::new_v4(),"session":session,
                    "source":{"stateDomain":"root","deployment":Uuid::new_v4(),"revision":1},
                    "consumers":{"agent":[Uuid::new_v4()], "receipts":[Uuid::new_v4()]},
                    "catalogue":{"endpoints":{
                        "agent":{"registration_epoch":Uuid::new_v4()},
                        "receipts":{"registration_epoch":Uuid::new_v4()},
                    }},
                }})).await;
                    anchor
                },
            );
        assert_eq!(snapshot["active"]["generation"], generation);
        (generation, session, anchor)
    }

    async fn accept_upload(
        listener: &TcpListener,
        session: Uuid,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        assert_eq!(
            read_frame(&mut ws).await["request"]["session"],
            session.to_string()
        );
        send_frame(&mut ws, json!({"kind":"accepted"})).await;
        let call = read_frame(&mut ws).await;
        assert_eq!(call["endpoint"], "agent");
        assert_eq!(call["method"], "uploadAttachment");
        assert_eq!(call["input"]["bytes"], 2);
        let resource = read_frame(&mut ws).await;
        assert_eq!(resource["file"]["encoding"], "bytes");
        send_frame(&mut ws, json!({"kind":"ready"})).await;
        let mut bytes = Vec::new();
        while bytes.len() < 6 {
            let Message::Binary(part) = ws.next().await.unwrap().unwrap() else {
                panic!("expected binary resource")
            };
            bytes.extend_from_slice(&part);
        }
        assert_eq!(bytes, [0, 0, 0, 2, 0, 255]);
        ws
    }

    async fn answer_receipt(
        listener: &TcpListener,
        session: Uuid,
        reference: &Value,
        receipt: Value,
    ) {
        let mut ws = accept_receipt(listener, session, reference).await;
        finish_receipt(&mut ws, reference, receipt).await;
    }

    async fn finish_receipt(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        reference: &Value,
        receipt: Value,
    ) {
        send_frame(
            ws,
            json!({"kind":"finished",
                "result":{"Ok":{"reference":reference,"receipt":receipt}},
                "cleanup":{"Ok":null}
            }),
        )
        .await;
    }

    async fn accept_receipt(
        listener: &TcpListener,
        session: Uuid,
        reference: &Value,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let (request, ws) = open_receipt(listener, session).await;
        assert_eq!(&request, reference);
        ws
    }

    async fn open_receipt(
        listener: &TcpListener,
        session: Uuid,
    ) -> (
        Value,
        tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        assert_eq!(
            read_frame(&mut ws).await["request"]["session"],
            session.to_string()
        );
        send_frame(&mut ws, json!({"kind":"accepted"})).await;
        let mut call = read_frame(&mut ws).await;
        assert_eq!(call["endpoint"], "receipts");
        assert_eq!(call["method"], "read");
        let _descriptors = read_frame(&mut ws).await;
        send_frame(&mut ws, json!({"kind":"ready"})).await;
        (call["input"].take(), ws)
    }
}
