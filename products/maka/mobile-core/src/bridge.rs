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

mod consent;
mod diagnostics;
mod log_store;
mod operation;
pub mod preview_stream;
pub(crate) mod refresh;

use diagnostics::Trace;
use maka_remote_client::{
    ConnectionStats, DialStage, FleetRouter, HostProfile, HostReachability, MirrorRequest,
    PairingDevice, PairingNameError, PendingOperationJournal, PendingPairing, RelayAuthorization,
    RemoteCallHandle, RemoteClientError, RemoteHostConnection, RemoteSubscription, RootId,
    SavedHosts, ServerConnectFailure, ServerConnection, ServerDeviceDenial, ServerDirectory,
    ServerEnrollment, ServerHostEntry, TlsTrust, validate_pairing_name,
};
use nsh_engine::{HostCall, HostChannel, HostSender};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::PathBuf,
    sync::{
        Arc, Mutex as SyncMutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    runtime::Handle,
    sync::{Mutex, Semaphore, oneshot},
    task::AbortHandle,
};
use tokio_tungstenite::tungstenite::{Error as WsError, error::ProtocolError};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use operation::Operations;

const RECEIPT_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const UPLOAD_RECEIPT_TIMEOUT: Duration = Duration::from_secs(15);
const CHAT_MUTATION_TIMEOUT: Duration = Duration::from_secs(30);
pub const ALLOWED_HOST_CALLS: &[&str] = &[
    "ios.bootstrap",
    #[cfg(any(target_os = "ios", test))]
    "ios.diagnostics",
    "ios.takeSessionHead",
    "ios.notificationActions",
    "ios.liveActivity",
    "ios.enrollServer",
    "ios.refreshServer",
    "ios.readMirror",
    "ios.beginPairing",
    "ios.confirmPairing",
    "ios.cancelPairing",
    "ios.connectWebSocket",
    "ios.connectHost",
    "ios.disconnectHost",
    "ios.removeHost",
    "ios.networkChange",
    "ios.renameHost",
    "ios.setDictation",
    "ios.hostQuery",
    "ios.hostMutate",
    "ios.ackMutationProgress",
    "ios.subscribe",
    "ios.unsubscribe",
    "ios.registerSpaceWebAssets",
    "ios.unregisterSpaceWebAssets",
];

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum LiveActivity {
    Update {
        running: i32,
        waiting: i32,
        observed_at: f64,
        partial: bool,
        offline_waiting: bool,
    },
    Reconcile,
    Clear,
}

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
    root_id: RootId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Root {
    root_id: RootId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameHost {
    root_id: RootId,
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
    root_id: RootId,
    #[serde(default)]
    automatic: bool,
    relay_url: Option<String>,
    relay_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rpc {
    root_id: RootId,
    anchor_session: Option<String>,
    generation: Option<u64>,
    endpoint: String,
    method: String,
    input: Value,
    subscription_id: Option<String>,
    progress_id: Option<String>,
    prepare_message: Option<MessageKind>,
    operation_id: Option<uuid::Uuid>,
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

#[derive(Debug)]
enum SubscriptionSetup {
    Opened(RootId, String, u64, oneshot::Sender<()>),
    Interrupted(String),
}

struct Attempt {
    id: u64,
    cancel: CancellationToken,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Authority {
    Independent,
    Server,
}

enum Admission {
    Connecting(Attempt, Authority),
    Error {
        reason: String,
        can_retry: bool,
        server_failure: Option<ServerConnectFailure>,
    },
}

impl Admission {
    fn via_server(&self) -> bool {
        matches!(
            self,
            Self::Connecting(_, Authority::Server)
                | Self::Error {
                    server_failure: Some(_),
                    ..
                }
        )
    }
}

struct Redeeming {
    root: String,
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
    dictation_scope: Option<consent::Scope>,
    dictation: CancellationToken,
    authority: Authority,
    image_slots: Arc<Semaphore>,
    receipt_scope: Option<ReceiptScope>,
    id: u64,
    info: Value,
    retired: CancellationToken,
    subscriptions: BTreeMap<String, Subscription>,
}

struct Subscription {
    generation: u64,
    task: AbortHandle,
    stage: Option<Arc<SyncMutex<preview_stream::Stage>>>,
}

impl Subscription {
    fn abort(&self) {
        if let Some(stage) = &self.stage {
            stage.lock().unwrap().clear();
        }
        self.task.abort();
    }
}

impl Drop for ActiveHost {
    fn drop(&mut self) {
        self.retired.cancel();
        for subscription in self.subscriptions.values() {
            subscription.abort();
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ReceiptScope {
    root: String,
    host_peer_id: String,
}

struct UploadReceipt {
    reference: Value,
    reply: oneshot::Sender<Option<Value>>,
    cancel: CancellationToken,
}

#[derive(Clone)]
pub struct AttachmentHost(Weak<Bridge>);

pub(crate) struct AttachmentConnection {
    calls: RemoteCallHandle,
    retired: CancellationToken,
    receipt_scope: Option<ReceiptScope>,
}

impl AttachmentHost {
    pub(crate) async fn export_diagnostics(
        &self,
        filtered: Option<String>,
    ) -> Result<tempfile::TempDir, String> {
        let bridge = self.0.upgrade().ok_or("Host unavailable")?;
        bridge
            .logs
            .as_ref()
            .ok_or("Diagnostics unavailable")?
            .export(filtered)
            .await
    }

    pub(crate) fn runtime(&self) -> Option<Handle> {
        self.0.upgrade().map(|bridge| bridge.runtime.clone())
    }

    pub(crate) fn upload_started(&self, attempt_id: &str) {
        if let Some(bridge) = self.0.upgrade() {
            bridge.emit(
                "ios.attachmentProgress",
                json!({"attemptId": attempt_id, "phase": "uploading"}),
            );
        }
    }

    pub(crate) async fn connection(
        &self,
        root: &str,
        generation: u64,
    ) -> Option<AttachmentConnection> {
        let bridge = self.0.upgrade()?;
        let state = bridge.state.lock().await;
        let active = state.current(root, generation)?;
        Some(AttachmentConnection {
            calls: bridge.fleet.remote_calls(&root.parse().ok()?).ok()?,
            retired: active.retired.clone(),
            receipt_scope: active.receipt_scope.clone(),
        })
    }

    pub(crate) async fn receipt(
        &self,
        connection: AttachmentConnection,
        attempt_id: &str,
        reference: Value,
        cancel: &CancellationToken,
    ) -> Option<Value> {
        let scope = connection.receipt_scope?;
        if cancel.is_cancelled() {
            return None;
        }
        let bridge = self.0.upgrade()?;
        bridge.emit(
            "ios.attachmentProgress",
            json!({"attemptId": attempt_id, "phase": "confirming"}),
        );
        let (reply, receive) = oneshot::channel();
        let cancel = cancel.child_token();
        bridge
            .register_upload(
                scope.clone(),
                UploadReceipt {
                    reference: reference.clone(),
                    reply,
                    cancel: cancel.clone(),
                },
            )
            .await;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {}
            _ = bridge.shutdown.cancelled() => {}
            reply = receive => return reply.ok().flatten(),
            _ = tokio::time::sleep(UPLOAD_RECEIPT_TIMEOUT) => {}
        }
        cancel.cancel();
        let mut state = bridge.state.lock().await;
        if let Some(uploads) = state.uploads.get_mut(&scope) {
            uploads.retain(|upload| upload.reference != reference);
            if uploads.is_empty() {
                state.uploads.remove(&scope);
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

#[derive(Deserialize)]
struct DirectoryRefresh {
    generation: u64,
}

#[derive(Deserialize)]
struct MirrorRead {
    generation: u64,
    request: MirrorRequest,
}

struct JoinedServer {
    connection: ServerConnection,
    generation: u64,
    refresh: Arc<Mutex<()>>,
    sync: DirectorySync,
    revoked: BTreeSet<String>,
}

impl JoinedServer {
    fn new(connection: ServerConnection, generation: u64) -> Self {
        Self {
            connection,
            generation,
            refresh: Arc::default(),
            sync: DirectorySync::Loading,
            revoked: BTreeSet::new(),
        }
    }
}

enum DirectorySync {
    Loading,
    Ready(Arc<ServerDirectory>),
    Unavailable(Option<Arc<ServerDirectory>>),
    AccessDenied,
    DeviceDenied(ServerDeviceDenial, Vec<RootId>),
}

impl DirectorySync {
    fn denied(&self) -> bool {
        matches!(self, Self::AccessDenied | Self::DeviceDenied(..))
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready(_) => "ready",
            Self::Unavailable(_) => "unavailable",
            Self::AccessDenied | Self::DeviceDenied(..) => "accessDenied",
        }
    }
}

#[derive(Default)]
struct State {
    refreshed: BTreeMap<String, refresh::Head>,
    refresh_cursor: usize,
    generation: u64,
    pairing: Option<Attempt>,
    pending: Option<Pending>,
    redeeming: BTreeMap<u64, Redeeming>,
    connections: BTreeMap<String, ActiveHost>,
    admissions: BTreeMap<String, Admission>,
    profiles: BTreeMap<String, HostProfile>,
    grants: BTreeMap<String, consent::Grant>,
    server: Option<JoinedServer>,
    paused_directory_hosts: BTreeMap<String, String>,
    credentials: BTreeMap<String, Arc<RelayCredential>>,
    uploads: BTreeMap<ReceiptScope, Vec<UploadReceipt>>,
}

impl State {
    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    fn joined_server(&self, generation: u64) -> Result<&JoinedServer, String> {
        self.server
            .as_ref()
            .filter(|server| server.generation == generation)
            .ok_or_else(|| "Maka Server membership changed".into())
    }

    fn mirror_server(&self, generation: u64) -> Result<&ServerConnection, String> {
        self.server
            .as_ref()
            .filter(|server| server.generation == generation && !server.sync.denied())
            .map(|server| &server.connection)
            .ok_or_else(|| "Maka Server access changed".into())
    }

    fn cancel_pairing(&mut self) {
        if let Some(pairing) = self.pairing.take() {
            pairing.cancel.cancel();
        }
        self.pending = None;
    }

    fn start_admission(
        &mut self,
        root: &str,
        cancel: CancellationToken,
        authority: Authority,
    ) -> u64 {
        self.clear_admission(root);
        let id = self.next_generation();
        self.admissions.insert(
            root.into(),
            Admission::Connecting(Attempt { id, cancel }, authority),
        );
        id
    }

    fn clear_admission(&mut self, root: &str) {
        if let Some(Admission::Connecting(attempt, _)) = self.admissions.remove(root) {
            attempt.cancel.cancel();
        }
    }

    fn admitting(&self, root: &str, id: u64) -> bool {
        matches!(self.admissions.get(root), Some(Admission::Connecting(attempt, _)) if attempt.id == id)
    }

    fn current(&self, root: &str, id: u64) -> Option<&ActiveHost> {
        self.connections.get(root).filter(|active| active.id == id)
    }

    fn directory(&self) -> Option<&Arc<ServerDirectory>> {
        match &self.server.as_ref()?.sync {
            DirectorySync::Ready(directory) | DirectorySync::Unavailable(Some(directory)) => {
                Some(directory)
            }
            _ => None,
        }
    }

    fn directory_host(&self, root: &str) -> Option<&ServerHostEntry> {
        self.directory()?
            .hosts
            .iter()
            .find(|host| host.root_id.as_str() == root)
    }

    fn revoked(&self, root: &str) -> bool {
        self.server
            .as_ref()
            .is_some_and(|server| server.revoked.contains(root))
    }

    fn peer(&self, root: &str) -> Option<&str> {
        self.directory_host(root)
            .map(|entry| entry.peer_id.as_str())
            .or_else(|| self.profiles.get(root).map(HostProfile::host_peer_id))
    }

    fn reconnect_paused(&self, root: &str, peer: &str) -> bool {
        self.paused_directory_hosts.get(root).map(String::as_str) == Some(peer)
            || self
                .profiles
                .get(root)
                .is_some_and(|profile| profile.host_peer_id() == peer && profile.reconnect_paused())
    }

    fn knows_root(&self, root: &str) -> bool {
        self.profiles.contains_key(root)
            || self.connections.contains_key(root)
            || self.admissions.contains_key(root)
            || self.redeeming.values().any(|redeem| redeem.root == root)
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.pairing.root_id() == root)
    }
}

pub struct HostBridge {
    bridge: Arc<Bridge>,
}

pub struct Bridge {
    logs: Option<log_store::Recorder>,
    state: Mutex<State>,
    fleet: FleetRouter,
    operations: Operations,
    device: PairingDevice,
    peer_id: Arc<str>,
    saved: Arc<SyncMutex<SavedHosts>>,
    profile_path: PathBuf,
    dictation_path: PathBuf,
    paused_directory_path: PathBuf,
    server_path: PathBuf,
    server_enrollment: Mutex<()>,
    profile_edits: Mutex<()>,
    pending_uri: SyncMutex<Option<String>>,
    channel: HostChannel,
    snapshot_revision: AtomicU64,
    shutdown: CancellationToken,
    chat_mutation_timeout: Duration,
    tasks: TaskTracker,
    runtime: Handle,
    web_mounts: maka_plugin_core::space_web::SpaceWebMountScope<'static>,
}

impl HostBridge {
    pub async fn attach(
        channel: HostChannel,
        support_dir: PathBuf,
        runtime: Handle,
    ) -> Result<Self, String> {
        Self::attach_with_timeouts(
            channel,
            support_dir,
            runtime,
            operation::PROGRESS_ACK_STALL_TIMEOUT,
            CHAT_MUTATION_TIMEOUT,
        )
        .await
    }

    async fn attach_with_timeouts(
        channel: HostChannel,
        support_dir: PathBuf,
        runtime: Handle,
        progress_ack_stall_timeout: Duration,
        chat_mutation_timeout: Duration,
    ) -> Result<Self, String> {
        let profile_path = support_dir.join("hosts.json");
        let dictation_path = support_dir.join("dictation.json");
        let paused_directory_path = support_dir.join("paused-directory-hosts.json");
        let server_path = support_dir.join("maka-server.json");
        let (identity, saved, paused_directory_hosts, grants) = tokio::task::spawn_blocking({
            let support_dir = support_dir.clone();
            let profile_path = profile_path.clone();
            let dictation_path = dictation_path.clone();
            let paused_directory_path = paused_directory_path.clone();
            move || {
                std::fs::create_dir_all(&support_dir).map_err(error)?;
                let identity = crate::platform::platform().load_identity(&support_dir)?;
                let saved = SavedHosts::load(&profile_path).map_err(error)?;
                let paused = match std::fs::read(paused_directory_path) {
                    Ok(bytes) => serde_json::from_slice(&bytes).map_err(error)?,
                    Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
                    Err(cause) => return Err(error(cause)),
                };
                Ok::<_, String>((identity, saved, paused, consent::load(&dictation_path)?))
            }
        })
        .await
        .map_err(error)??;
        let server = ServerConnection::load_with_identity(&server_path, Some(&identity))
            .await
            .map_err(error)?;
        let journal = PendingOperationJournal::open(support_dir.join("pending-operations.sqlite3"))
            .await
            .map_err(error)?;
        let profiles = saved
            .hosts()
            .map(|host| (host.root_id().to_owned(), host.clone()))
            .collect();
        let logs = if cfg!(any(
            target_os = "ios",
            all(test, not(target_os = "android"))
        )) {
            let dir = support_dir.join("Diagnostics");
            let sender = channel.clone();
            tokio::task::spawn_blocking(move || log_store::Recorder::open(dir, sender))
                .await
                .map_err(error)?
                .map_err(|e| log::error!("Diagnostics unavailable: {}", e.kind()))
                .ok()
        } else {
            None
        };
        let bridge = Arc::new(Bridge {
            logs,
            state: Mutex::new(State {
                profiles,
                grants,
                paused_directory_hosts,
                server: server.map(|connection| JoinedServer::new(connection, 0)),
                ..State::default()
            }),
            fleet: FleetRouter::new(journal.clone()),
            operations: Operations::new(journal, progress_ack_stall_timeout),
            peer_id: identity.public_key().to_string().into(),
            device: PairingDevice::new(identity),
            saved: Arc::new(SyncMutex::new(saved)),
            profile_path,
            dictation_path,
            paused_directory_path,
            server_path,
            server_enrollment: Mutex::new(()),
            profile_edits: Default::default(),
            pending_uri: Default::default(),
            runtime,
            channel: channel.clone(),
            snapshot_revision: AtomicU64::new(0),
            shutdown: CancellationToken::new(),
            chat_mutation_timeout,
            tasks: TaskTracker::new(),
            web_mounts: maka_plugin_core::space_web::SpaceWebMountScope::global(),
        });
        for &name in ALLOWED_HOST_CALLS {
            let bridge = bridge.clone();
            channel.handle(name, move |call| {
                bridge
                    .tasks
                    .spawn_on(bridge.clone().handle(name, call), &bridge.runtime);
            });
        }
        Ok(Self { bridge })
    }

    pub fn bridge(&self) -> &Arc<Bridge> {
        &self.bridge
    }

    pub fn attachment_host(&self) -> AttachmentHost {
        AttachmentHost(Arc::downgrade(&self.bridge))
    }

    pub async fn close(self) -> Result<(), String> {
        self.stop();
        self.bridge.tasks.wait().await;
        self.bridge.operations.close().await
    }

    fn stop(&self) {
        self.bridge.web_mounts.clear();
        if !self.bridge.shutdown.is_cancelled() {
            for name in ALLOWED_HOST_CALLS {
                self.bridge.channel.remove_handler(name);
            }
            self.bridge.shutdown.cancel();
            self.bridge.tasks.close();
        }
    }

    pub fn queue_launch_uri(&self, uri: String) {
        if uri.starts_with("maka://pair/v1?payload=")
            || uri.starts_with("maka://server/v1?")
            || uri.starts_with("maka://room-invite/v1?")
        {
            *self.bridge.pending_uri.lock().expect("launch URI lock") = Some(uri);
        }
    }
}

impl Drop for HostBridge {
    fn drop(&mut self) {
        self.stop();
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
    Rejected(String),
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
            // Unlike a preflight failure, this receipt retires the operation ID.
            RemoteClientError::MutationNotExecuted => Self::Rejected(error(cause)),
            _ => Self::Unconfirmed(error(cause)),
        }
    }
}

impl Bridge {
    async fn handle(self: Arc<Self>, name: &str, mut call: HostCall) {
        let data = call.take_data();
        if name == "ios.hostMutate" {
            if self.shutdown.is_cancelled() {
                call.reply(Err("iOS Host bridge is closing".into()));
                return;
            }
            let caller = call.sender();
            // Retiring the bridge releases progress backpressure. A caller still
            // listening can receive the terminal result of its admitted write.
            let abandoned = async {
                self.shutdown.cancelled().await;
                caller.closed().await;
            };
            tokio::select! {
                biased;
                () = abandoned => {},
                result = self.mutate(data, Some(&call)) => {
                    call.reply(match result {
                        Ok(value) => Ok(value),
                        Err(MutationFailure::NotSubmitted(detail)) =>
                            Ok(json!({"notSubmitted": detail})),
                        Err(MutationFailure::Rejected(detail)) => Ok(json!({"rejected": detail})),
                        Err(MutationFailure::Unconfirmed(detail)) => Err(detail),
                    });
                },
            }
            return;
        }

        if name == "ios.setDictation" {
            call.reply(self.dispatch(name, data).await);
            return;
        }
        self.shutdown
            .run_until_cancelled(async {
                if name != "ios.subscribe" {
                    call.reply(self.dispatch(name, data).await);
                    return;
                }
                let caller = call.sender();
                let opened = tokio::select! {
                    biased;
                    _ = caller.closed() => return,
                    result = tokio::time::timeout(
                        Duration::from_secs(30),
                        Box::pin(self.open_subscription(data, caller.clone())),
                    ) => result.unwrap_or_else(|_| Ok(SubscriptionSetup::Interrupted(
                        "Host subscription setup timed out".into(),
                    ))),
                };
                match opened {
                    Ok(SubscriptionSetup::Interrupted(detail)) => {
                        call.reply(Ok(json!({"interrupted": detail})));
                    }
                    Ok(SubscriptionSetup::Opened(root, id, generation, start)) => {
                        call.reply(Ok(json!({
                            "rootId": root, "subscriptionId": id, "generation": generation,
                        })));
                        let _ = start.send(());
                    }
                    Err(err) => call.reply(Err(err)),
                }
            })
            .await;
    }

    fn emit(&self, event: &str, data: Value) {
        self.channel
            .send(event, data)
            .expect("valid iOS Host event name");
    }

    fn snapshot(&self, state: &State) -> Value {
        let mut connections = BTreeMap::new();
        for (root, admission) in &state.admissions {
            let info = match admission {
                Admission::Connecting(..) => json!({"status": "connecting"}),
                Admission::Error {
                    reason,
                    can_retry,
                    server_failure,
                } => json!({
                    "status": "error", "error": reason,
                    "serverConnectFailure": server_failure.map(|failure| failure.code()),
                    "autoReconnect": *can_retry
                        && !state.peer(root).is_some_and(|peer| state.reconnect_paused(root, peer)),
                }),
            };
            connections.insert(root.clone(), info);
        }
        for (root, active) in &state.connections {
            let mut status = json!({"status": "connected", "connection": active.info});
            status["connection"]["hostName"] = json!(
                state
                    .directory_host(root)
                    .map(|host| host.display_name.as_str())
                    .or_else(|| state.profiles.get(root).map(HostProfile::host_name))
                    .unwrap_or("WebSocket")
            );
            if active.dictation_scope.is_some() {
                status["connection"]["dictation"] = json!(state.dictation_choice(root, active));
            }
            connections.insert(root.clone(), status);
        }
        let mut hosts: Vec<_> = state
            .profiles
            .values()
            .filter(|host| {
                !state.revoked(host.root_id()) && state.directory_host(host.root_id()).is_none()
            })
            .map(|host| {
                let root = host.root_id();
                let status = connections.entry(root.to_owned()).or_insert_with(
                    || json!({"status": "offline", "autoReconnect": !state.reconnect_paused(root, host.host_peer_id())}),
                );
                json!({
                    "rootId": root,
                    "hostName": host.host_name(),
                    "platform": host.platform(),
                    "peerId": host.host_peer_id(),
                    "pairingId": host.pairing_id(),
                    "paired": true,
                    "endpoints": host.direct_endpoints(),
                    "relays": host.relays().iter().map(|relay| json!({
                        "url": relay.url, "quicPort": relay.quic_port,
                    })).collect::<Vec<_>>(),
                    "status": status["status"],
                })
            })
            .collect();
        if let (Some(server), Some(directory)) = (&state.server, state.directory()) {
            for host in &directory.hosts {
                let root = host.root_id.as_str();
                let status = connections.entry(root.to_owned()).or_insert_with(|| {
                    json!({"status": "offline", "autoReconnect": !state.reconnect_paused(root, host.peer_id.as_str())})
                });
                // A same-peer independent connection can outlive a directory refresh.
                let binding = match state.connections.get(root) {
                    Some(active) if active.authority != Authority::Server => None,
                    _ => consent::Scope::notification_binding(
                        server.connection.enrollment_id(),
                        host,
                    ),
                };
                let paired = state
                    .profiles
                    .get(root)
                    .filter(|profile| profile.host_peer_id() == host.peer_id.as_str());
                let mut entry = json!({
                    "serverBinding": binding,
                    "rootId": root, "hostName": host.display_name, "peerId": host.peer_id,
                    "endpoints": [], "mirrored": true, "status": status["status"],
                    "paired": paired.is_some(),
                });
                if let Some(profile) = paired {
                    entry["pairingId"] = json!(profile.pairing_id());
                    entry["endpoints"] = json!(profile.direct_endpoints());
                    entry["platform"] = json!(profile.platform());
                }
                hosts.push(entry);
            }
        }
        if let Some(DirectorySync::DeviceDenied(denial, roots)) =
            state.server.as_ref().map(|s| &s.sync)
        {
            let reason = RemoteClientError::ServerDeviceDenied(*denial);
            for root in roots {
                connections.entry(root.as_str().to_owned()).or_insert_with(|| json!({
                    "status": "error", "error": reason.to_string(),
                    "serverConnectFailure": reason.server_connect_failure().code(), "autoReconnect": false,
                }));
            }
        }
        hosts.extend(
            state
                .connections
                .keys()
                .filter(|root| {
                    !state.profiles.contains_key(*root) && state.directory_host(root).is_none()
                })
                .map(|root| {
                    json!({
                        "rootId": root,
                        "hostName": connections[root]["connection"]["hostName"],
                        "peerId": "",
                        "endpoints": [],
                        "ephemeral": true, "paired": false,
                        "status": "connected",
                    })
                }),
        );
        json!({
            "revision": self.snapshot_revision.fetch_add(1, Ordering::Relaxed) + 1,
            "devicePeerId": self.peer_id,
            "server": state.server.as_ref().map(|server| json!({
                "origin": server.connection.server_url().trim_end_matches('/'),
                "generation": server.generation,
                "sync": server.sync.code(),
            })),
            "hosts": hosts,
            "connections": connections,
        })
    }

    async fn dispatch(self: &Arc<Self>, name: &str, data: Value) -> Result<Value, String> {
        match name {
            "ios.diagnostics" => self.diagnostic_request(data).await,
            "ios.notificationActions" => {
                let [view, remind]: [String; 2] = decode(data)?;
                crate::platform::platform().register_notification_actions(&view, &remind);
                Ok(Value::Null)
            }
            "ios.takeSessionHead" => Ok(self.state.lock().await.take_session_head()),
            "ios.bootstrap" => {
                let mut snapshot = self.snapshot(&*self.state.lock().await);
                let available = tokio::task::spawn_blocking(|| {
                    crate::platform::platform().live_activity_available()
                })
                .await
                .map_err(error)?;
                if let Some(logs) = &self.logs {
                    snapshot["diagnosticEpoch"] = json!(logs.epoch());
                }
                if available {
                    snapshot["liveActivityAvailable"] = json!(true);
                }
                if let Some(uri) = self.pending_uri.lock().expect("launch URI lock").take() {
                    snapshot["pendingUri"] = Value::String(uri);
                }
                Ok(snapshot)
            }
            "ios.liveActivity" => {
                let action: LiveActivity = decode(data)?;
                let platform = crate::platform::platform();
                match action {
                    LiveActivity::Update {
                        running,
                        waiting,
                        observed_at,
                        partial,
                        offline_waiting,
                    } if running >= 0
                        && waiting >= 0
                        && observed_at.is_finite()
                        && observed_at >= 0.0 =>
                    {
                        platform.live_activity_update(
                            running,
                            waiting,
                            observed_at,
                            partial,
                            offline_waiting,
                        )?;
                    }
                    LiveActivity::Update { .. } => {
                        return Err("invalid Live Activity snapshot".into());
                    }
                    LiveActivity::Reconcile => platform.live_activity_control(false)?,
                    LiveActivity::Clear => platform.live_activity_control(true)?,
                }
                Ok(Value::Null)
            }
            "ios.beginPairing" => self.begin(decode(data)?).await,
            "ios.confirmPairing" => self
                .confirm(decode(data)?)
                .await
                .map(|outcome| json!(outcome)),
            "ios.cancelPairing" => {
                let mut state = self.state.lock().await;
                if let Some(root) = decode::<Option<RootId>>(data["rootId"].clone())? {
                    if matches!(
                        state.admissions.get(root.as_str()),
                        Some(Admission::Connecting(..))
                    ) {
                        state.clear_admission(root.as_str());
                        self.emit("ios.hostState", self.snapshot(&state));
                    }
                } else if state.redeeming.is_empty() {
                    state.cancel_pairing();
                }
                Ok(Value::Null)
            }
            "ios.enrollServer" => {
                let _enrollment = self.server_enrollment.lock().await;
                let input: ServerEnrollment = decode(data)?;
                let trace = self.trace("server", "").endpoint(&input.server_url);
                let previous = self
                    .state
                    .lock()
                    .await
                    .server
                    .as_ref()
                    .map(|s| s.connection.clone());
                let started = Instant::now();
                let trace = self.checkpoint(trace, "enroll", started);
                let server = ServerConnection::enroll(
                    &self.server_path,
                    self.device.identity(),
                    input,
                    previous.as_ref(),
                )
                .await
                .inspect_err(|cause| self.server_error(trace.clone(), "enroll", started, cause))
                .map_err(error)?;
                self.record_step(trace, "enroll", started, "ok");
                let _edit = self.profile_edits.lock().await;
                let mut state = self.state.lock().await;
                self.retire_directory(&mut state);
                state.server = Some(JoinedServer::new(server, state.next_generation()));
                let snapshot = self.snapshot(&state);
                self.emit("ios.hostState", snapshot.clone());
                Ok(snapshot)
            }
            "ios.refreshServer" => {
                let DirectoryRefresh { generation } = decode(data)?;
                self.refresh_directory(generation, None).await
            }
            "ios.readMirror" => {
                let MirrorRead {
                    generation,
                    request,
                } = decode(data)?;
                let server = self.state.lock().await.mirror_server(generation)?.clone();
                let started = Instant::now();
                let trace = self.server_trace(&server);
                let result = server.mirror(request).await.inspect_err(|cause| {
                    self.server_error(trace.clone(), "mirror", started, cause)
                });
                self.state.lock().await.mirror_server(generation)?;
                result.map_err(error)
            }
            "ios.connectHost" => self.connect(decode(data)?).await,
            "ios.connectWebSocket" => self.direct(decode(data)?).await,
            "ios.disconnectHost" => {
                let Root { root_id } = decode(data)?;
                self.disconnect(&root_id).await
            }
            "ios.removeHost" => {
                let Root { root_id } = decode(data)?;
                self.remove(&root_id).await
            }
            "ios.networkChange" => {
                let (calls, server) = {
                    let state = self.state.lock().await;
                    let calls = self
                        .fleet
                        .roots()
                        .iter()
                        .map(|root| self.fleet.remote_calls(root))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(error)?;
                    let server = state
                        .server
                        .as_ref()
                        .map(|joined| joined.connection.clone());
                    (calls, server)
                };
                let mut tasks = tokio::task::JoinSet::new();
                for calls in calls {
                    tasks.spawn(async move {
                        calls.network_change().await;
                    });
                }
                if let Some(server) = server {
                    tasks.spawn(async move {
                        let _ = server.notify_network_change().await;
                    });
                }
                while tasks.join_next().await.is_some() {}
                Ok(Value::Null)
            }
            "ios.setDictation" => self.set_dictation(decode(data)?).await,
            "ios.renameHost" => self
                .rename(decode(data)?)
                .await
                .map(|outcome| json!(outcome)),
            "ios.hostQuery" => {
                let rpc = read_only_rpc(data)?;
                let (root, id, calls, image) = {
                    let state = self.state.lock().await;
                    let active = Self::target(&state, &rpc)?;
                    let image = (rpc.endpoint == "agent"
                        && matches!(rpc.method.as_str(), "attachmentImage" | "readFileRange"))
                    .then(|| (active.image_slots.clone(), active.retired.clone()));
                    (
                        rpc.root_id.clone(),
                        active.id,
                        self.fleet.remote_calls(&rpc.root_id).map_err(error)?,
                        image,
                    )
                };
                let query = Box::pin(calls.query(&rpc.endpoint, &rpc.method, rpc.input));
                let value = if let Some((slots, retired)) = image {
                    // Bound actual remote streams across overlapping/replaced previews.
                    // A JS host.call timeout alone doesn't drop the native query.
                    tokio::select! {
                        biased;
                        _ = retired.cancelled() => return Err("remote Host changed during the call".into()),
                        result = tokio::time::timeout(Duration::from_secs(30), async {
                            let _slot = slots.acquire().await.expect("image slots never close");
                            query.await
                        }) => result.map_err(|_| "attachment query timed out")?,
                    }
                } else {
                    query.await
                }.map_err(error)?;
                self.check_active(root.as_str(), id).await?;
                Ok(json!({"value": value}))
            }
            "ios.ackMutationProgress" => self.operations.acknowledge(data),
            "ios.unsubscribe" => {
                let SubscriptionHandle {
                    root_id,
                    subscription_id,
                    generation,
                } = decode(data)?;
                let mut state = self.state.lock().await;
                let subscription = state
                    .connections
                    .get_mut(root_id.as_str())
                    .and_then(|host| {
                        if host
                            .subscriptions
                            .get(&subscription_id)
                            .is_some_and(|sub| sub.generation == generation)
                        {
                            host.subscriptions.remove(&subscription_id)
                        } else {
                            None
                        }
                    });
                if let Some(sub) = &subscription {
                    sub.abort();
                }
                Ok(json!({"cancelled": subscription.is_some()}))
            }
            "ios.registerSpaceWebAssets" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct RegisterSpaceWebAssetsInput {
                    space_id: String,
                    entry_path: String,
                    files: std::collections::BTreeMap<String, String>,
                }
                let input: RegisterSpaceWebAssetsInput = decode(data)?;
                crate::register_space_web_scheme();
                let mut decoded = std::collections::BTreeMap::new();
                for (path, b64) in input.files {
                    let bytes =
                        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64)
                            .map_err(|e| {
                                format!("invalid base64 for space web asset {path}: {e}")
                            })?;
                    decoded.insert(path, bytes);
                }
                let mount_id =
                    self.web_mounts
                        .register(&input.space_id, &input.entry_path, decoded)?;
                Ok(json!({"ok": true, "mountId": mount_id}))
            }
            "ios.unregisterSpaceWebAssets" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct UnregisterSpaceWebAssetsInput {
                    mount_id: String,
                }
                let input: UnregisterSpaceWebAssetsInput = decode(data)?;
                self.web_mounts.unregister(&input.mount_id);
                Ok(json!({"ok": true}))
            }
            _ => unreachable!("registered iOS Host call"),
        }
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
        // In debug builds, inline dial futures can overflow small iOS thread
        // stacks through nested cancellation and dispatch frames.
        let pairing = cancel
            .run_until_cancelled(Box::pin(self.dial(
                &mut self.trace("pair", ""),
                DialStage::Ticket,
                PendingPairing::begin(
                    &self.device,
                    uri.trim(),
                    now,
                    credential.as_deref().map(RelayCredential::authorization),
                    &saved,
                ),
            )))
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
        self: &Arc<Self>,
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
            let id = state.start_admission(&root, cancel.clone(), Authority::Independent);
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
        self.finish_admission(&root, id, &cancel, &result, true, None)
            .await;
        self.finish_pairing(pairing_id).await;
        result.map(|snapshot| {
            self.emit("ios.hostState", snapshot.clone());
            NameEditOutcome::Saved { snapshot }
        })
    }

    async fn confirm_pairing(
        self: &Arc<Self>,
        pending: Pending,
        id: u64,
        cancel: &CancellationToken,
        sas: &str,
        label: &str,
    ) -> Result<Value, String> {
        let mut trace = self
            .trace("pair", pending.pairing.root_id())
            .named(pending.pairing.host_name())
            .peer(pending.pairing.host_peer_id());
        if self.recording(&trace) {
            trace = trace.with_path(pending.pairing.path_summary());
        }
        let redeemed = Box::pin(self.dial(
            &mut trace,
            DialStage::Redeem,
            pending.pairing.redeem(sas, Some(label.to_owned())),
        ))
        .await
        .map_err(error)?;
        let started = Instant::now();
        self.save_redeemed(id, redeemed.profile().clone(), pending.credential)
            .await
            .inspect_err(|_| self.record_step(trace.clone(), "save", started, "failed"))?;
        if cancel.is_cancelled() {
            return Err("pairing saved; connection cancelled".into());
        }
        let (_, connection) = cancel
            .run_until_cancelled(Box::pin(self.dial(
                &mut trace,
                DialStage::Channel,
                redeemed.admit(),
            )))
            .await
            .ok_or("pairing saved; connection cancelled")?
            .map_err(error)?;
        self.install_observed(trace, id, connection, "quic", None)
            .await
    }

    async fn save_redeemed(
        &self,
        id: u64,
        mut profile: HostProfile,
        credential: Option<Arc<RelayCredential>>,
    ) -> Result<(), String> {
        // Redeem spends the invite. Save even after cancellation, unless unpaired.
        let root = profile.root_id().parse::<RootId>().map_err(error)?;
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
            self.remove_connection(&mut state, &root);
            state.profiles.insert(root.to_string(), profile);
            match credential {
                Some(credential) => {
                    state.credentials.insert(root.to_string(), credential);
                }
                None => {
                    state.credentials.remove(root.as_str());
                }
            }
            self.emit("ios.hostState", self.snapshot(&state));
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

    // Serialized with paired profile changes by profile_edits.
    async fn set_directory_pause(
        &self,
        root: &str,
        peer: &str,
        paused: bool,
    ) -> Result<(), String> {
        let mut next = {
            let state = self.state.lock().await;
            if (state.paused_directory_hosts.get(root).map(String::as_str) == Some(peer)) == paused
            {
                return Ok(());
            }
            state.paused_directory_hosts.clone()
        };
        if paused {
            next.insert(root.to_owned(), peer.to_owned());
        } else {
            next.remove(root);
        }
        let path = self.paused_directory_path.clone();
        let next = tokio::task::spawn_blocking(move || {
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().expect("pause file directory"))
                    .map_err(error)?;
            serde_json::to_writer(&mut file, &next).map_err(error)?;
            file.as_file().sync_all().map_err(error)?;
            file.persist(path).map_err(error)?;
            Ok::<_, String>(next)
        })
        .await
        .map_err(error)??;
        self.state.lock().await.paused_directory_hosts = next;
        Ok(())
    }

    async fn resume_profile(&self, mut profile: HostProfile) -> Result<HostProfile, String> {
        if profile.reconnect_paused() {
            profile.set_reconnect_paused(false);
            self.persist_profile(&profile).await?;
            self.state
                .lock()
                .await
                .profiles
                .insert(profile.root_id().to_owned(), profile.clone());
        }
        Ok(profile)
    }

    async fn disconnect(&self, root_id: &RootId) -> Result<Value, String> {
        let _edit = self.profile_edits.lock().await;
        let root = root_id.as_str();
        let (profile, directory_peer) = {
            let state = self.state.lock().await;
            let directory_peer = state.directory_host(root).map(|host| host.peer_id.as_str());
            if !state.knows_root(root) && directory_peer.is_none() {
                return Err(error(RemoteClientError::UnknownRoot(root_id.clone())));
            }
            let profile = state
                .profiles
                .get(root)
                .filter(|profile| directory_peer.is_none_or(|peer| profile.host_peer_id() == peer));
            (
                profile
                    .filter(|profile| !profile.reconnect_paused())
                    .cloned(),
                directory_peer
                    .filter(|_| profile.is_none())
                    .map(str::to_owned),
            )
        };
        if let Some(peer) = directory_peer {
            self.set_directory_pause(root, &peer, true).await?;
        }
        let profile = if let Some(mut profile) = profile {
            profile.set_reconnect_paused(true);
            self.persist_profile(&profile).await?;
            Some(profile)
        } else {
            None
        };
        let mut state = self.state.lock().await;
        if let Some(profile) = profile {
            state.profiles.insert(root.to_owned(), profile);
        }
        for redeem in state
            .redeeming
            .values_mut()
            .filter(|redeem| redeem.root == root)
        {
            redeem.pause_on_save = true;
        }
        state.clear_admission(root);
        self.end_connection(&mut state, root_id, "disconnect", None);
        let snapshot = self.snapshot(&state);
        self.emit("ios.hostState", snapshot.clone());
        Ok(snapshot)
    }

    fn retire_directory(&self, state: &mut State) {
        let Some(directory) = state.directory() else {
            return;
        };
        let directory = Arc::clone(directory);
        for host in &directory.hosts {
            self.retire_server_host(state, &host.root_id.clone().into());
        }
    }

    fn retire_server_host(&self, state: &mut State, root: &RootId) {
        if state
            .admissions
            .get(root.as_str())
            .is_some_and(Admission::via_server)
        {
            state.clear_admission(root.as_str());
        }
        if state
            .connections
            .get(root.as_str())
            .is_some_and(|active| active.authority == Authority::Server)
        {
            self.remove_connection(state, root);
        }
    }

    fn deny_server(&self, state: &mut State, denial: DirectorySync) {
        self.retire_directory(state);
        // Fence reads already in flight even if access recovers before they return.
        if !state.server.as_ref().unwrap().sync.denied() {
            let generation = state.next_generation();
            state.server.as_mut().unwrap().generation = generation;
        }
        state.server.as_mut().unwrap().sync = denial;
    }

    async fn refresh_directory(
        self: &Arc<Self>,
        generation: u64,
        manual_root: Option<&str>,
    ) -> Result<Value, String> {
        // Serialize polls and manual retries only within this membership, never across replacement.
        let refresh = {
            let state = self.state.lock().await;
            state.joined_server(generation)?.refresh.clone()
        };
        let (directory, admissions, control_only, directory_attempt) = {
            let _refresh = refresh.lock().await;
            let (server, initial, recovering) = {
                let state = self.state.lock().await;
                let joined = state.joined_server(generation)?;
                (
                    joined.connection.clone(),
                    matches!(joined.sync, DirectorySync::Loading),
                    matches!(joined.sync, DirectorySync::Unavailable(_)),
                )
            };
            let observation = self.logs.as_ref().and_then(|logs| {
                let mut trace = self.server_trace(&server);
                if let Some(root) = manual_root
                    && trace.epoch != 0
                {
                    trace.source = "serverManual";
                    trace.context["requestedRoot"] = json!(root);
                }
                logs.directory(trace, initial || manual_root.is_some())
            });
            let response = server
                .directory_observed(
                    || {
                        if let Some(log) = &observation {
                            log.begin();
                        }
                    },
                    |origin, relay, stage, cause| {
                        if let Some(log) = &observation {
                            log.part(|elapsed| {
                                Self::directory_part(origin, relay, stage, elapsed, cause)
                            });
                        }
                    },
                )
                .await;
            if let Some(log) = &observation {
                log.complete();
            }
            let _edit = self.profile_edits.lock().await;
            let mut state = self.state.lock().await;
            state.joined_server(generation)?;
            let observation = observation.and_then(log_store::DirectoryTrace::finish);
            let mut directory = match response {
                Ok(directory) => directory,
                Err(cause) => {
                    if let Some(log) = observation {
                        self.server_error(log.trace, "directory", log.started, &cause);
                    }
                    let auth_rejected = cause.is_auth_rejected();
                    if auth_rejected {
                        self.deny_server(&mut state, DirectorySync::AccessDenied);
                    } else if !state.server.as_ref().unwrap().sync.denied() {
                        let last = state.directory().cloned();
                        state.server.as_mut().unwrap().sync = DirectorySync::Unavailable(last);
                    }
                    let snapshot = self.snapshot(&state);
                    drop(state);
                    if auth_rejected {
                        server.clear_relay_grants().await;
                    }
                    self.emit("ios.hostState", snapshot.clone());
                    return if manual_root.is_some() {
                        Err(error(cause))
                    } else {
                        Ok(snapshot)
                    };
                }
            };
            let device_denial = directory.device_denial(self.device.identity());
            if device_denial.is_none() {
                state.server.as_mut().unwrap().revoked.clear();
            }
            for root in directory.revoked.drain(..) {
                state.clear_admission(root.as_str());
                self.remove_connection(&mut state, &root);
                state
                    .server
                    .as_mut()
                    .unwrap()
                    .revoked
                    .insert(root.as_str().to_owned());
            }
            if let Some(denial) = device_denial {
                if let Some(log) = observation {
                    self.record_step(log.trace, "directory", log.started, "accessDenied");
                }
                let roots = directory
                    .hosts
                    .into_iter()
                    .map(|host| host.root_id.into())
                    .collect();
                self.deny_server(&mut state, DirectorySync::DeviceDenied(denial, roots));
                let snapshot = self.snapshot(&state);
                drop(state);
                server.clear_relay_grants().await;
                self.emit("ios.hostState", snapshot.clone());
                return if manual_root.is_some() {
                    Err(error(denial))
                } else {
                    Ok(snapshot)
                };
            }
            let directory = Arc::new(directory);
            let mut retired = Vec::new();
            for host in &directory.hosts {
                let root = host.root_id.as_str();
                let previous = state.directory_host(root);
                let peer = previous
                    .map(|entry| entry.peer_id.as_str())
                    .or_else(|| state.profiles.get(root).map(HostProfile::host_peer_id));
                if peer != Some(host.peer_id.as_str()) {
                    // A connection to a different peer must never back the new directory entry.
                    state.clear_admission(host.root_id.as_str());
                    self.remove_connection(&mut state, &host.root_id.clone().into());
                } else if previous.is_some_and(|old| old.authorization_id != host.authorization_id)
                    || (!host.online && !state.connections.contains_key(root))
                {
                    // Transient control-plane heartbeat expiry (!host.online) must not tear down
                    // a live healthy QUIC connection; only clear non-connected server admissions.
                    retired.push(host.root_id.clone().into());
                }
            }
            if let Some(previous) = state.directory() {
                retired.extend(
                    previous
                        .hosts
                        .iter()
                        .filter(|host| {
                            !directory
                                .hosts
                                .iter()
                                .any(|current| current.root_id == host.root_id)
                        })
                        .map(|host| RootId::from(host.root_id.clone())),
                );
            }
            for root in retired {
                self.retire_server_host(&mut state, &root);
            }
            let mut admissions = Vec::new();
            let mut control_only = Vec::new();
            for host in &directory.hosts {
                let root = host.root_id.as_str();
                match host.reachability() {
                    HostReachability::NativeRouteReady => {
                        if !state.reconnect_paused(root, host.peer_id.as_str())
                            && !state.connections.contains_key(root)
                            && match state.admissions.get(root) {
                                Some(Admission::Connecting(..)) => false,
                                Some(Admission::Error {
                                    can_retry: false, ..
                                }) => manual_root == Some(root),
                                _ => true,
                            }
                        {
                            let cancel = self.shutdown.child_token();
                            let id = state.start_admission(root, cancel.clone(), Authority::Server);
                            admissions.push((host.clone(), id, cancel));
                        }
                    }
                    HostReachability::ControlOnly => {
                        // Host is heartbeat-online on the control plane but currently advertises
                        // no native relay routes: surface NoNativeRoute without starting a futile
                        // dial admission or touching PeerEndpoint.
                        if !state.reconnect_paused(root, host.peer_id.as_str())
                            && !state.connections.contains_key(root)
                            && match state.admissions.get(root) {
                                Some(Admission::Connecting(..)) => false,
                                Some(Admission::Error {
                                    can_retry: false, ..
                                }) => manual_root == Some(root),
                                _ => true,
                            }
                        {
                            state.admissions.insert(
                                root.to_owned(),
                                Admission::Error {
                                    reason: error(RemoteClientError::NoNativeRoute),
                                    can_retry: true,
                                    server_failure: Some(ServerConnectFailure::NoNativeRoute),
                                },
                            );
                            control_only.push(host.clone());
                        }
                    }
                    HostReachability::Offline => {}
                }
            }
            let directory_attempt = observation.and_then(|mut log| {
                let parent = log.trace.attempt.map(|id| (log.trace.epoch, id));
                if recovering {
                    log.trace.context["recovered"] = json!(true);
                }
                if !admissions.is_empty()
                    || !control_only.is_empty()
                    || initial
                    || recovering
                    || manual_root.is_some()
                {
                    self.record_step(log.trace, "directory", log.started, "ok");
                }
                parent
            });
            state.server.as_mut().unwrap().sync = DirectorySync::Ready(directory.clone());
            self.emit("ios.hostState", self.snapshot(&state));
            (directory, admissions, control_only, directory_attempt)
        };
        for host in control_only {
            let manual = manual_root == Some(host.root_id.as_str());
            let mut trace = self
                .trace(
                    if manual { "serverManual" } else { "server" },
                    host.root_id.as_str(),
                )
                .named(&host.display_name)
                .peer(host.peer_id.as_str())
                .candidates(&host.relay_urls, &[]);
            if trace.epoch != 0 {
                if let Some((epoch, parent)) = directory_attempt
                    && epoch == trace.epoch
                {
                    trace.context["directoryAttempt"] = json!(parent);
                }
                trace.context["online"] = json!(host.online);
                trace.context["lastHeartbeatAtMs"] = json!(host.last_heartbeat_at_ms);
                trace.failure(&RemoteClientError::NoNativeRoute);
                self.record_step(
                    trace,
                    "endpoint",
                    Instant::now(),
                    diagnostics::category(&RemoteClientError::NoNativeRoute),
                );
            }
        }
        // Admissions are now fenced by id; a slow dial must not delay the next revocation.
        let mut dials = tokio::task::JoinSet::new();
        for (host, id, cancel) in admissions {
            let bridge = self.clone();
            let directory = directory.clone();
            let manual = manual_root == Some(host.root_id.as_str());
            dials.spawn(async move {
                let root: RootId = host.root_id.clone().into();
                let mut can_retry = true;
                let mut server_failure = ServerConnectFailure::Unknown;
                let mut trace = bridge
                    .trace(
                        if manual { "serverManual" } else { "server" },
                        root.as_str(),
                    )
                    .named(&host.display_name)
                    .peer(host.peer_id.as_str())
                    .candidates(&host.relay_urls, &[]);
                if trace.epoch != 0 {
                    if let Some((epoch, parent)) = directory_attempt
                        && epoch == trace.epoch
                    {
                        trace.context["directoryAttempt"] = json!(parent);
                    }
                    trace.context["online"] = json!(host.online);
                    trace.context["lastHeartbeatAtMs"] = json!(host.last_heartbeat_at_ms);
                }
                let result = async {
                    let connection = cancel
                        .run_until_cancelled(Box::pin(bridge.dial(
                            &mut trace,
                            DialStage::Endpoint,
                            directory.connect(bridge.device.identity(), &host),
                        )))
                        .await
                        .ok_or("connection cancelled")?
                        .map_err(|cause| {
                            can_retry = retryable(&cause);
                            server_failure = directory_failure(&cause);
                            error(cause)
                        })?;
                    bridge
                        .install_observed(trace, id, connection, "quic", None)
                        .await
                }
                .await;
                bridge
                    .finish_admission(
                        root.as_str(),
                        id,
                        &cancel,
                        &result,
                        can_retry,
                        Some(server_failure),
                    )
                    .await;
            });
        }
        while let Some(result) = dials.join_next().await {
            result.map_err(error)?;
        }
        Ok(self.snapshot(&*self.state.lock().await))
    }

    async fn connect(self: &Arc<Self>, request: ConnectHost) -> Result<Value, String> {
        let root = request.root_id.as_str();
        let cancel = CancellationToken::new();
        let (id, profile, credential) = {
            let edit = self.profile_edits.lock().await;
            let state = self.state.lock().await;
            if state.revoked(root) {
                return Err("Host membership was revoked".into());
            }
            if let Some(host) = state.directory_host(root) {
                if request.automatic {
                    return Ok(self.snapshot(&state));
                }
                let generation = state.server.as_ref().unwrap().generation;
                let peer = host.peer_id.to_string();
                let profile = state
                    .profiles
                    .get(root)
                    .filter(|profile| profile.host_peer_id() == peer)
                    .cloned();
                drop(state);
                if let Some(profile) = profile {
                    self.resume_profile(profile).await?;
                }
                self.set_directory_pause(root, &peer, false).await?;
                drop(edit);
                return self.refresh_directory(generation, Some(root)).await;
            }
            let supplied = match (request.relay_url, request.relay_token) {
                (None, None) => None,
                (Some(url), Some(token)) => Some(Arc::new(RelayCredential { url, token })),
                _ => return Err("relay authorization requires both URL and Bearer token".into()),
            };
            let profile = state
                .profiles
                .get(root)
                .cloned()
                .ok_or("unknown paired Host")?;
            if request.automatic
                && (state.reconnect_paused(root, profile.host_peer_id())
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
            let (mut state, profile) =
                if !request.automatic && state.reconnect_paused(root, profile.host_peer_id()) {
                    drop(state);
                    let profile = self.resume_profile(profile).await?;
                    self.set_directory_pause(root, profile.host_peer_id(), false)
                        .await?;
                    (self.state.lock().await, profile)
                } else {
                    (state, profile)
                };
            let credential = supplied.or_else(|| state.credentials.get(root).cloned());
            let id = state.start_admission(root, cancel.clone(), Authority::Independent);
            self.emit("ios.hostState", self.snapshot(&state));
            (id, profile, credential)
        };
        let mut can_retry = true;
        let mut trace = self
            .trace(
                if request.automatic {
                    "automatic"
                } else {
                    "saved"
                },
                root,
            )
            .named(profile.host_name())
            .peer(profile.host_peer_id())
            .candidates(profile.relays(), profile.direct_endpoints());
        let result = async {
            let connection = cancel
                .run_until_cancelled(Box::pin(self.dial(
                    &mut trace,
                    DialStage::Endpoint,
                    profile.reconnect(
                        &self.device,
                        credential.as_deref().map(RelayCredential::authorization),
                    ),
                )))
                .await
                .ok_or("connection cancelled")?
                .map_err(|cause| {
                    can_retry = retryable(&cause);
                    error(cause)
                })?;
            self.install_observed(trace, id, connection, "quic", credential)
                .await
        }
        .await;
        self.finish_admission(root, id, &cancel, &result, can_retry, None)
            .await;
        result
    }

    async fn direct(self: &Arc<Self>, direct: Direct) -> Result<Value, String> {
        let root = direct.root_id.as_str();
        let mut trace = Trace {
            route: Some("websocket"),
            ..self
                .trace("websocket", root)
                .endpoint(direct.endpoint.trim())
        };
        let cancel = CancellationToken::new();
        let id = {
            let mut state = self.state.lock().await;
            let id = state.start_admission(root, cancel.clone(), Authority::Independent);
            self.emit("ios.hostState", self.snapshot(&state));
            id
        };
        let result = async {
            let connection = cancel
                .run_until_cancelled(Box::pin(
                    self.dial(
                        &mut trace,
                        DialStage::WebSocket,
                        RemoteHostConnection::connect_websocket(
                            direct.endpoint.trim(),
                            TlsTrust::System,
                            direct.bearer.into(),
                            root,
                            direct
                                .client_instance
                                .map_or_else(|| self.peer_id.clone(), Into::into),
                        ),
                    ),
                ))
                .await
                .ok_or("connection cancelled")?
                .map_err(error)?;
            self.install_observed(trace, id, connection, "websocket", None)
                .await
        }
        .await;
        self.finish_admission(root, id, &cancel, &result, true, None)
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
        server_failure: Option<ServerConnectFailure>,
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
                        server_failure,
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
            .get(root_id.as_str())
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
        state.profiles.insert(root_id.to_string(), profile);
        let snapshot = self.snapshot(&state);
        self.emit("ios.hostState", snapshot.clone());
        Ok(NameEditOutcome::Saved { snapshot })
    }

    async fn remove(&self, root_id: &RootId) -> Result<Value, String> {
        let _edit = self.profile_edits.lock().await;
        let saved = self.saved.clone();
        let root = root_id.as_str();
        if !self.state.lock().await.knows_root(root) {
            return Err(error(RemoteClientError::UnknownRoot(root_id.clone())));
        }
        let key = root.to_owned();
        tokio::task::spawn_blocking(move || saved.lock().expect("saved Host lock").remove(&key))
            .await
            .map_err(error)?
            .map_err(error)?;
        let mut state = self.state.lock().await;
        state.redeeming.retain(|_, redeem| redeem.root != root);
        state.profiles.remove(root);
        state.credentials.remove(root);
        if state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.pairing.root_id() == root)
        {
            state.cancel_pairing();
        }
        if !state
            .admissions
            .get(root)
            .is_some_and(Admission::via_server)
        {
            state.clear_admission(root);
        }
        if state
            .connections
            .get(root)
            .is_some_and(|active| active.authority == Authority::Independent)
        {
            self.end_connection(&mut state, root_id, "unpair", None);
        }
        Ok(self.snapshot(&state))
    }

    async fn install_observed(
        self: &Arc<Self>,
        trace: Trace,
        id: u64,
        connection: RemoteHostConnection,
        transport: &str,
        credential: Option<Arc<RelayCredential>>,
    ) -> Result<Value, String> {
        let started = Instant::now();
        let mut trace = trace;
        let change = if transport == "quic" && self.recording(&trace) {
            trace.update_path(connection.path_summary())
        } else {
            None
        };
        let installed = self
            .install(id, connection, transport, credential, trace.clone())
            .await;
        self.record_step(
            change.unwrap_or(trace),
            "install",
            started,
            if installed.is_ok() { "ok" } else { "failed" },
        );
        installed
    }

    async fn install(
        self: &Arc<Self>,
        id: u64,
        connection: RemoteHostConnection,
        transport: &str,
        credential: Option<Arc<RelayCredential>>,
        trace: Trace,
    ) -> Result<Value, String> {
        let retired = self.shutdown.child_token();
        let calls = connection.call_handle();
        let root_id = connection.root_id().parse::<RootId>().map_err(error)?;
        let root = root_id.as_str();
        let endpoints = connection.endpoint_names();
        let can_recover = endpoints.iter().any(|endpoint| endpoint == "receipts");
        let (snapshot, uploads) = {
            let mut state = self.state.lock().await;
            let authority = match state.admissions.get(root) {
                Some(Admission::Connecting(attempt, authority))
                    if attempt.id == id
                        && !attempt.cancel.is_cancelled()
                        && !retired.is_cancelled()
                        && !state.revoked(root) =>
                {
                    *authority
                }
                _ => return Err("connection was superseded".into()),
            };
            self.fleet
                .register(root_id.clone(), Arc::new(calls.clone()))
                .map_err(error)?;
            state.clear_admission(root);
            if let Some(credential) = credential {
                state.credentials.insert(root.into(), credential);
            }
            let receipt_scope =
                if transport == "quic" && endpoints.iter().any(|endpoint| endpoint == "receipts") {
                    state.peer(root).map(|peer| ReceiptScope {
                        root: root.to_owned(),
                        host_peer_id: peer.to_owned(),
                    })
                } else {
                    None
                };
            state
                .uploads
                .retain(|scope, _| scope.root != root || Some(scope) == receipt_scope.as_ref());
            let uploads = receipt_scope.as_ref().and_then(|scope| {
                let references = state
                    .uploads
                    .get(scope)?
                    .iter()
                    .map(|upload| upload.reference.clone())
                    .collect::<Vec<_>>();
                Some((scope.clone(), references))
            });
            let info = json!({
                "rootId": root_id, "epoch": connection.epoch(),
                "session": connection.session(), "generation": id, "endpoints": endpoints,
                "pathSummary": path_summary(connection.path_summary()), "transport": transport,
            });
            let dictation_scope = if transport == "quic" {
                state.dictation_scope(root, authority)
            } else {
                None
            };
            if let Some(logs) = &self.logs
                && trace.epoch != 0
            {
                logs.track(id, trace);
            }
            let previous = state.connections.insert(
                root.into(),
                ActiveHost {
                    dictation_scope,
                    dictation: retired.child_token(),
                    authority,
                    image_slots: Arc::new(Semaphore::new(4)),
                    receipt_scope,
                    id,
                    retired: retired.clone(),
                    subscriptions: BTreeMap::new(),
                    info,
                },
            );
            if let Some(active) = previous {
                self.record_end(&active, "retired", None);
            }
            (self.snapshot(&state), uploads)
        };
        let bridge = self.clone();
        let monitor_retired = retired.clone();
        let monitor_root = root_id.clone();
        self.tasks.spawn_on(
            async move {
                bridge
                    .monitor(monitor_root, id, connection, monitor_retired)
                    .await;
            },
            &self.runtime,
        );
        if can_recover {
            self.start_reconciliation(root_id, retired, calls.clone());
        }
        if let Some((scope, references)) = uploads {
            for reference in references {
                self.spawn_upload_recovery(id, scope.clone(), reference, calls.clone());
            }
        }
        Ok(snapshot)
    }

    async fn register_upload(self: &Arc<Self>, scope: ReceiptScope, upload: UploadReceipt) {
        let reference = upload.reference.clone();
        let active = {
            let mut state = self.state.lock().await;
            if state.peer(&scope.root) != Some(scope.host_peer_id.as_str())
                || state
                    .connections
                    .get(&scope.root)
                    .is_some_and(|active| active.receipt_scope.as_ref() != Some(&scope))
            {
                return;
            }
            state.uploads.entry(scope.clone()).or_default().push(upload);
            state.connections.get(&scope.root).and_then(|active| {
                let root = scope.root.parse().ok()?;
                Some((active.id, self.fleet.remote_calls(&root).ok()?))
            })
        };
        if let Some((id, calls)) = active {
            self.spawn_upload_recovery(id, scope, reference, calls);
        }
    }

    fn spawn_upload_recovery(
        self: &Arc<Self>,
        id: u64,
        scope: ReceiptScope,
        reference: Value,
        calls: RemoteCallHandle,
    ) {
        let bridge = self.clone();
        self.tasks.spawn_on(
            async move {
                bridge.recover_upload(id, scope, reference, calls).await;
            },
            &self.runtime,
        );
    }

    async fn recover_upload(
        &self,
        id: u64,
        scope: ReceiptScope,
        reference: Value,
        calls: RemoteCallHandle,
    ) {
        let (retired, cancelled) =
            {
                let state = self.state.lock().await;
                let Some(active) = state.current(&scope.root, id) else {
                    return;
                };
                let Some(upload) = state.uploads.get(&scope).and_then(|uploads| {
                    uploads.iter().find(|upload| upload.reference == reference)
                }) else {
                    return;
                };
                (active.retired.clone(), upload.cancel.clone())
            };
        let reply = tokio::select! {
            biased;
            _ = retired.cancelled() => return,
            _ = cancelled.cancelled() => return,
            result = tokio::time::timeout(RECEIPT_QUERY_TIMEOUT, calls.query("receipts", "read", reference.clone())) => result,
        };
        let returned = match reply {
            Ok(Ok(reply)) => Some(reply).filter(|reply| terminal_receipt(&reference, reply)),
            Ok(Err(error)) => {
                log::warn!("read remote upload receipt: {error}");
                None
            }
            Err(error) => {
                log::warn!("read remote upload receipt: {error}");
                None
            }
        };
        let mut state = self.state.lock().await;
        if state.current(&scope.root, id).is_some()
            && let Some(uploads) = state.uploads.get_mut(&scope)
            && let Some(index) = uploads
                .iter()
                .position(|upload| upload.reference == reference)
        {
            let upload = uploads.swap_remove(index);
            if uploads.is_empty() {
                state.uploads.remove(&scope);
            }
            let _ = upload.reply.send(returned);
        }
    }

    fn remove_connection(&self, state: &mut State, root_id: &RootId) {
        self.end_connection(state, root_id, "retired", None);
    }

    fn end_connection(
        &self,
        state: &mut State,
        root_id: &RootId,
        stage: &'static str,
        cause: Option<&RemoteClientError>,
    ) {
        self.fleet.unregister(root_id);
        if let Some(active) = state.connections.remove(root_id.as_str()) {
            self.record_end(&active, stage, cause);
        }
    }

    fn record_end(
        &self,
        active: &ActiveHost,
        stage: &'static str,
        cause: Option<&RemoteClientError>,
    ) {
        if let Some(log_store::TimedTrace { mut trace, started }) =
            self.logs.as_ref().and_then(|logs| logs.finish(active.id))
        {
            let outcome = if let Some(cause) = cause {
                trace.failure(cause);
                diagnostics::category(cause)
            } else if stage == "lost" {
                "closed"
            } else {
                "ok"
            };
            self.record_step(trace, stage, started, outcome);
        }
    }

    fn sample_path(
        &self,
        active: &ActiveHost,
        summary: Option<maka_remote_client::PathSummary>,
        stats: impl FnOnce() -> Option<ConnectionStats>,
        force: bool,
    ) {
        if let Some(logs) = &self.logs
            && logs.epoch() != 0
            && active.info["transport"] == "quic"
        {
            if let Some(change) = logs.observe_path(active.id, summary) {
                self.record_step(change.trace, "path", change.started, "ok");
            }
            if let Some(stats) = stats()
                && let Some(change) =
                    logs.observe_keepalive(active.id, &stats, Instant::now(), force)
            {
                self.record_step(change.trace, "path", change.started, "ok");
            }
        }
    }

    async fn monitor(
        &self,
        root_id: RootId,
        id: u64,
        mut connection: RemoteHostConnection,
        retired: CancellationToken,
    ) {
        let root = root_id.as_str();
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
                        if let Some(active) = state.current(root, id) {
                            let mirrored = active.authority == Authority::Server;
                            if self.logs.as_ref().is_some_and(|logs| logs.epoch() != 0) {
                                self.sample_path(active, calls.path_summary(), || calls.stats(), true);
                            }
                            self.end_connection(&mut state, &root_id, "lost", disconnected.as_ref().err());
                            if let Err(cause) = disconnected
                                && (mirrored || state.profiles.contains_key(root))
                            {
                                state.admissions.entry(root.to_owned()).or_insert_with(|| Admission::Error {
                                    reason: cause.to_string(),
                                    can_retry: retryable(&cause),
                                    server_failure: mirrored.then(|| directory_failure(&cause)),
                                });
                            }
                            self.emit("ios.hostState", self.snapshot(&state));
                        }
                        return;
                    }
                    _ = interval.tick() => {
                        let summary = calls.path_summary();
                        let path = path_summary(summary.clone());
                        let mut state = self.state.lock().await;
                        if let Some(active) = state.connections.get_mut(root).filter(|active| active.id == id)
                        {
                            self.sample_path(active, summary, || calls.stats(), false);
                            if active.info["pathSummary"] == path {
                                continue;
                            }
                            active.info["pathSummary"] = path.clone();
                            self.emit("ios.hostPath", json!({ "rootId": root, "generation": id, "pathSummary": path }));
                        }
                    }
                }
            }
        }
        {
            let mut state = self.state.lock().await;
            if state.current(root, id).is_some() {
                self.remove_connection(&mut state, &root_id);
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
        let active = Self::target(&state, rpc)?;
        let calls = self.fleet.remote_calls(&rpc.root_id).map_err(error)?;
        Ok((rpc.root_id.clone(), active.id, calls))
    }

    fn target<'a>(state: &'a State, rpc: &Rpc) -> Result<&'a ActiveHost, String> {
        let active = state.connections.get(rpc.root_id.as_str()).ok_or_else(|| {
            if state.knows_root(rpc.root_id.as_str()) {
                format!("remote Host '{}' is not connected", rpc.root_id)
            } else {
                error(RemoteClientError::UnknownRoot(rpc.root_id.clone()))
            }
        })?;
        if rpc
            .anchor_session
            .as_ref()
            .is_some_and(|session| active.info["session"] != *session)
            || rpc
                .generation
                .is_some_and(|generation| generation != active.id)
        {
            return Err("remote Host anchor no longer matches UI".into());
        }
        Ok(active)
    }

    async fn check_active(&self, root: &str, id: u64) -> Result<(), String> {
        if self.state.lock().await.current(root, id).is_some() {
            Ok(())
        } else {
            Err("remote Host changed during the call".into())
        }
    }

    async fn open_subscription(
        self: &Arc<Self>,
        data: Value,
        sender: HostSender,
    ) -> Result<SubscriptionSetup, String> {
        let rpc = read_only_rpc(data)?;
        let (root, active, calls) = self.calls(&rpc).await?;
        let id = rpc.subscription_id.ok_or("missing subscription ID")?;
        let subscription = match calls.subscribe(&rpc.endpoint, &rpc.method, rpc.input).await {
            Ok(subscription) => subscription,
            Err(cause) if subscription_interrupted(&cause) => {
                return Ok(SubscriptionSetup::Interrupted(error(cause)));
            }
            Err(cause) => return Err(error(cause)),
        };
        let stage = rpc.endpoint == "computer" && rpc.method == "watchStage";
        self.register_subscription(root, active, id, sender, subscription, stage)
            .await
    }

    async fn register_subscription(
        self: &Arc<Self>,
        root: RootId,
        active: u64,
        id: String,
        sender: HostSender,
        mut subscription: RemoteSubscription,
        is_stage: bool,
    ) -> Result<SubscriptionSetup, String> {
        let mut state = self.state.lock().await;
        if sender.is_closed() {
            return Err("app closed during subscription setup".into());
        }
        let Some(host) = state.current(root.as_str(), active) else {
            return Err("remote Host changed during subscription setup".into());
        };
        let stage = is_stage.then(|| {
            let stage = preview_stream::Stage::new(host.retired.clone());
            Arc::new(SyncMutex::new(stage))
        });
        let updates = stage.clone();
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
                                if let Some(stage) = &updates {
                                    stage.lock().unwrap().update(&item);
                                }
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
            if let Some(stage) = updates {
                stage.lock().unwrap().clear();
            }
            drop(subscription);
            let mut state = bridge.state.lock().await;
            if let Some(host) = state.connections.get_mut(host_root.as_str())
                && host.subscriptions.get(&key).is_some_and(|sub| sub.generation == generation)
            {
                host.subscriptions.remove(&key);
                if let Some(outcome) = outcome {
                    sender.send(
                        "ios.subscriptionEnded",
                        json!({
                            "rootId": host_root, "subscriptionId": key, "generation": generation,
                            "interrupted": outcome.as_ref().is_err_and(subscription_interrupted),
                            "error": outcome.err().map(error),
                        }),
                    ).expect("valid subscription event name");
                }
            }
        });
        let host = state
            .connections
            .get_mut(root.as_str())
            .expect("matched active Host");
        let subscription = Subscription {
            generation,
            task: task.abort_handle(),
            stage,
        };
        if let Some(replaced) = host.subscriptions.insert(id.clone(), subscription) {
            replaced.abort();
        }
        Ok(SubscriptionSetup::Opened(root, id, generation, start))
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

fn directory_failure(cause: &RemoteClientError) -> ServerConnectFailure {
    match cause {
        RemoteClientError::RelayAuth(_) => ServerConnectFailure::AccessDenied,
        _ => cause.server_connect_failure(),
    }
}

fn subscription_interrupted(cause: &RemoteClientError) -> bool {
    let error = match cause {
        RemoteClientError::Io(error) => error,
        RemoteClientError::Transport(cause) => {
            let Some(error) = cause.downcast_ref::<std::io::Error>() else {
                return false;
            };
            error
        }
        _ => return false,
    };
    // WsByteChannel preserves tungstenite's error inside io::Error::other.
    let kind = match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<WsError>())
    {
        Some(WsError::Io(inner)) => inner.kind(),
        Some(
            WsError::ConnectionClosed
            | WsError::AlreadyClosed
            | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
        ) => return true,
        Some(_) => return false,
        None => error.kind(),
    };
    matches!(
        kind,
        ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected
            | ErrorKind::BrokenPipe
            | ErrorKind::TimedOut
    )
}

fn retryable(cause: &RemoteClientError) -> bool {
    !matches!(
        cause,
        RemoteClientError::RelayAuth(_)
            | RemoteClientError::PeerAccessRevoked
            | RemoteClientError::ServerDeviceDenied(_)
            | RemoteClientError::LocalAccessBlocked
    )
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Bridge {
    pub fn runtime(&self) -> &Handle {
        &self.runtime
    }

    pub fn has_refresh_target_nonblocking(&self) -> bool {
        // Never block UIKit on a busy bridge. The worker rechecks every
        // binding before dialing, so contention costs at most a spare wake.
        self.state
            .try_lock()
            .map_or(true, |state| state.has_refresh_target())
    }

    pub async fn open_preview_target(
        &self,
        root_id: &RootId,
        generation: u64,
        stage_id: &str,
        target: &preview_stream::Target,
    ) -> std::result::Result<
        (RemoteCallHandle, CancellationToken),
        Box<dyn std::error::Error + Send + Sync>,
    > {
        let state = self.state.lock().await;
        let active = state
            .current(root_id.as_str(), generation)
            .ok_or("Host retired")?;
        let grant = active
            .subscriptions
            .get(stage_id)
            .and_then(|sub| sub.stage.as_ref())
            .and_then(|stage| stage.lock().unwrap().grant(target))
            .ok_or("Preview target retired")?;
        Ok((self.fleet.remote_calls(root_id)?, grant))
    }

    pub async fn open_dictation_target(
        &self,
        root: &str,
        generation: u64,
        connection: &str,
        revision: u64,
    ) -> Result<(RemoteCallHandle, CancellationToken), &'static str> {
        let _edit = self.profile_edits.lock().await;
        let state = self.state.lock().await;
        let active = state.dictation_target(root, generation, connection, revision)?;
        let root_id: RootId = root.parse().map_err(|_| "unavailable")?;
        Ok((
            self.fleet
                .remote_calls(&root_id)
                .map_err(|_| "unavailable")?,
            active.dictation.clone(),
        ))
    }

    pub async fn verify_dictation_target(
        &self,
        root: &str,
        generation: u64,
        connection: &str,
        revision: u64,
    ) -> Result<(), &'static str> {
        self.verify_dictation(root, generation, connection, revision)
            .await
    }

    pub async fn check_active_generation(&self, root: &str, generation: u64) -> Result<(), String> {
        self.check_active(root, generation).await
    }

    pub async fn intent_hosts_snapshot(&self) -> IntentHostsSnapshot {
        let state = self.state.lock().await;
        let has_profile = state
            .profiles
            .values()
            .any(|host| !state.revoked(host.root_id()));
        let has_connection = state.connections.keys().any(|root| !state.revoked(root));
        let has_server = state
            .server
            .as_ref()
            .is_some_and(|server| match &server.sync {
                DirectorySync::AccessDenied | DirectorySync::DeviceDenied(..) => false,
                DirectorySync::Ready(directory) | DirectorySync::Unavailable(Some(directory)) => {
                    directory
                        .hosts
                        .iter()
                        .any(|host| !state.revoked(host.root_id.as_str()))
                }
                DirectorySync::Loading | DirectorySync::Unavailable(None) => true,
            });
        let has_configured_hosts = has_profile || has_server || has_connection;

        let mut seen = BTreeSet::new();
        let mut hosts = Vec::new();
        let mut push_host = |root: &str, host_name: String, paused: bool| {
            if !seen.insert(root.to_owned()) {
                return;
            }
            let active = state.connections.get(root);
            let has_agent = active.is_some_and(|conn| {
                conn.info["endpoints"]
                    .as_array()
                    .is_some_and(|endpoints| endpoints.iter().any(|ep| ep == "agent"))
            });
            hosts.push(IntentHostInfo {
                root_id: root.to_owned(),
                host_name,
                connected: active.is_some(),
                has_agent,
                generation: active.map(|conn| conn.id),
                paused,
            });
        };

        if let Some(directory) = state.directory() {
            for host in &directory.hosts {
                let root = host.root_id.as_str();
                if state.revoked(root) {
                    continue;
                }
                let paused = state.reconnect_paused(root, host.peer_id.as_str());
                push_host(root, host.display_name.clone(), paused);
            }
        }

        for profile in state.profiles.values() {
            let root = profile.root_id();
            if state.revoked(root) {
                continue;
            }
            let paused = state.reconnect_paused(root, profile.host_peer_id());
            push_host(root, profile.host_name().to_owned(), paused);
        }

        for root in state.connections.keys() {
            if state.revoked(root) {
                continue;
            }
            let name = state
                .directory_host(root)
                .map(|host| host.display_name.clone())
                .or_else(|| state.profiles.get(root).map(|p| p.host_name().to_owned()))
                .unwrap_or_else(|| "WebSocket".to_owned());
            push_host(root, name, false);
        }

        IntentHostsSnapshot {
            has_configured_hosts,
            hosts,
        }
    }

    pub async fn ensure_intent_connected(
        self: &Arc<Self>,
        target_root: Option<&str>,
        deadline: tokio::time::Instant,
    ) {
        if self.shutdown.is_cancelled() || tokio::time::Instant::now() >= deadline {
            return;
        }

        let (server_generation, profile_roots) = {
            let state = self.state.lock().await;
            if let Some(root) = target_root
                && (state.connections.contains_key(root) || state.revoked(root))
            {
                return;
            }

            let server_generation = state.server.as_ref().and_then(|server| {
                if server.sync.denied() {
                    return None;
                }
                let needs_refresh = match target_root {
                    Some(root) => match state.directory() {
                        None => true,
                        Some(_) => state.directory_host(root).is_some_and(|host| {
                            !state.reconnect_paused(root, host.peer_id.as_str())
                        }),
                    },
                    None => match state.directory() {
                        None => true,
                        Some(directory) => directory.hosts.iter().any(|host| {
                            let root = host.root_id.as_str();
                            host.online
                                && !state.revoked(root)
                                && !state.reconnect_paused(root, host.peer_id.as_str())
                                && !state.connections.contains_key(root)
                        }),
                    },
                };
                needs_refresh.then_some(server.generation)
            });

            let profile_roots: Vec<RootId> = state
                .profiles
                .values()
                .filter(|profile| {
                    let root = profile.root_id();
                    if let Some(target) = target_root
                        && root != target
                    {
                        return false;
                    }
                    !state.revoked(root)
                        && state.directory_host(root).is_none()
                        && !state.reconnect_paused(root, profile.host_peer_id())
                        && !state.connections.contains_key(root)
                        && matches!(
                            state.admissions.get(root),
                            None | Some(Admission::Error {
                                can_retry: true,
                                ..
                            })
                        )
                })
                .filter_map(|profile| profile.root_id().parse().ok())
                .collect();

            (server_generation, profile_roots)
        };

        struct PendingGuard(Arc<std::sync::atomic::AtomicUsize>);
        impl Drop for PendingGuard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }

        // Spawn onto Bridge::tasks rather than a local JoinSet so timing out an
        // App Intent caller never aborts an in-flight connect()/refresh_directory()
        // and leaves state.admissions stuck in Admission::Connecting.
        let total = usize::from(server_generation.is_some()) + profile_roots.len();
        let pending = Arc::new(std::sync::atomic::AtomicUsize::new(total));

        if let Some(generation) = server_generation {
            let bridge = self.clone();
            let guard = PendingGuard(pending.clone());
            self.tasks.spawn_on(
                async move {
                    let _guard = guard;
                    if let Err(err) = bridge.refresh_directory(generation, None).await {
                        log::warn!("iOS AppIntent server directory refresh failed: {err}");
                    }
                },
                &self.runtime,
            );
        }
        for root_id in profile_roots {
            let bridge = self.clone();
            let guard = PendingGuard(pending.clone());
            self.tasks.spawn_on(
                async move {
                    let _guard = guard;
                    let request = ConnectHost {
                        root_id,
                        automatic: true,
                        relay_url: None,
                        relay_token: None,
                    };
                    if let Err(err) = bridge.connect(request).await {
                        log::warn!("iOS AppIntent on-demand connect failed: {err}");
                    }
                },
                &self.runtime,
            );
        }

        let wait_ready = async {
            loop {
                if self.shutdown.is_cancelled() {
                    break;
                }
                let done = {
                    let state = self.state.lock().await;
                    let still_launching = pending.load(Ordering::Acquire) > 0;
                    match target_root {
                        Some(root) => {
                            state.connections.contains_key(root)
                                || (!still_launching
                                    && !matches!(
                                        state.admissions.get(root),
                                        Some(Admission::Connecting(..))
                                    ))
                        }
                        None => {
                            !still_launching
                                && !state.admissions.iter().any(|(root, admission)| {
                                    !state.connections.contains_key(root)
                                        && matches!(admission, Admission::Connecting(..))
                                })
                        }
                    }
                };
                if done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };

        let _ = tokio::time::timeout_at(deadline, wait_ready).await;
    }

    pub async fn intent_mutate(
        self: &Arc<Self>,
        root_id: &str,
        generation: u64,
        endpoint: &str,
        method: &str,
        input: Value,
        deadline: tokio::time::Instant,
    ) -> Result<Value, IntentMutationError> {
        let op_id = uuid::Uuid::new_v4();
        let payload = json!({
            "rootId": root_id,
            "generation": generation,
            "endpoint": endpoint,
            "method": method,
            "input": input,
            "operationId": op_id,
        });
        match tokio::time::timeout_at(deadline, self.mutate(payload, None)).await {
            Ok(Ok(mut wrapped)) => Ok(wrapped
                .as_object_mut()
                .and_then(|obj| obj.remove("value"))
                .unwrap_or(Value::Null)),
            Ok(Err(MutationFailure::NotSubmitted(msg))) => {
                Err(IntentMutationError::NotSubmitted(msg))
            }
            Ok(Err(MutationFailure::Rejected(msg))) => Err(IntentMutationError::Rejected(msg)),
            Ok(Err(MutationFailure::Unconfirmed(msg))) => {
                Err(IntentMutationError::Unconfirmed(msg))
            }
            Err(_) => Err(IntentMutationError::Unconfirmed(
                "intent mutation confirmation timed out".to_owned(),
            )),
        }
    }

    pub fn remote_calls_for_root(
        &self,
        root_id: &RootId,
    ) -> Result<RemoteCallHandle, RemoteClientError> {
        self.fleet.remote_calls(root_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentHostInfo {
    pub root_id: String,
    pub host_name: String,
    pub connected: bool,
    pub has_agent: bool,
    pub generation: Option<u64>,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentHostsSnapshot {
    pub has_configured_hosts: bool,
    pub hosts: Vec<IntentHostInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentMutationError {
    NotSubmitted(String),
    Rejected(String),
    Unconfirmed(String),
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
mod attachment_tests;

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
mod tests;
