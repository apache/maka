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

use super::{
    CONTROL_METHODS, Client, Result, Subscription, SubscriptionEvent, error, settings_route,
};
use maka_capabilities::call::Attachments;
use maka_host_runtime::application::host::{
    Client as HostClient, default_host_name, remote_access::CompanionDeviceJoin, update,
};
use maka_plugin_core::operation::{
    OperationCleanup, OperationOutcome, OperationReply, OperationResult, Receipt,
};
use maka_remote_client::{
    DeviceIdentity, FleetRouter, MirrorRequest, PendingOperationJournal, RemoteCallHandle,
    RemoteClientError, RemoteHostConnection, RemoteSubscription, RootId, ServerConnection,
    ServerDirectorySnapshot, ServerEnrollment, ServerPeerId, ServerReadError, TlsTrust,
    sign_device_enrollment_proof,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, OnceCell, mpsc};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

const WORKBENCH_SCOPE: &str = "workbench";
const RECONNECT_GRACE: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootKind {
    Local,
    Wsl,
    Remote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RootConnectionState {
    Local,
    ConnectedDirect,
    ConnectedRelay,
    Connecting,
    Reconnecting,
    Offline,
}

#[derive(Clone, Debug)]
pub struct RootInfo {
    pub root_id: RootId,
    pub name: String,
    pub kind: RootKind,
    pub wsl_distro: Option<String>,
    pub state: RootConnectionState,
    pub rtt_ms: Option<u32>,
    pub last_error: Option<String>,
    pub server_connect_failure: Option<maka_remote_client::ServerConnectFailure>,
    pub connected: bool,
    pub connecting: bool,
    pub mirrored: bool,
    pub update_supported: bool,
    pub admission: Option<String>,
    pub endpoints: Vec<String>,
}

pub struct WebSocketRoot {
    pub root_id: RootId,
    pub endpoint: String,
    pub bearer: String,
    pub name: Option<String>,
    pub client_instance: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerScope {
    Builtin,
    External,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetServerStatus {
    /// Persisted external Maka Server URL when this Desktop is enrolled as a client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
    /// True when this Desktop has an active ephemeral attachment to its own Built-in Server.
    pub builtin_attached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin_instance_id: Option<String>,
    /// Local Desktop client's Ed25519 peer ID.
    pub device_peer_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuiltinAttachState {
    Detached,
    Attached,
    Rejected(String),
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedDirectorySnapshot {
    pub instance_id: String,
    #[serde(flatten)]
    pub snapshot: ServerDirectorySnapshot,
}

#[derive(Clone)]
struct EphemeralAttachment {
    instance_id: String,
    connection: ServerConnection,
}

#[derive(Clone)]
enum EphemeralState {
    Detached,
    /// Transitioning to a specific built-in server instance; prior instance state has been evicted.
    Connecting {
        instance_id: String,
    },
    Attached(EphemeralAttachment),
    /// This Desktop's identity was rejected/revoked (HTTP 401/403) by this specific built-in
    /// server instance. Stops repeated invite minting until a new server instance starts.
    Rejected {
        instance_id: String,
        reason: String,
    },
}

#[derive(Clone)]
struct ExternalAttachment {
    instance_id: String,
    connection: ServerConnection,
}

/// The shell's original IPC scope and its independently admitted remote Roots.
pub struct FleetClient {
    local: Client,
    wsl: crate::wsl::WslManager,
    remotes: Arc<StdMutex<BTreeMap<RootId, Registration>>>,
    mutations: OnceCell<RemoteMutations>,
    server: OnceCell<StdMutex<Option<ExternalAttachment>>>,
    /// In-memory connection state for this Desktop's own running Built-in Maka Server.
    /// Never overwrites persisted external `server.json` and drops cleanly when Built-in Server stops.
    ephemeral_server: StdMutex<EphemeralState>,
    server_epoch: AtomicU64,
    server_update: Mutex<()>,
    revoked: StdMutex<HashSet<RootId>>,
    reconnect_tx: mpsc::Sender<()>,
    reconnect_rx: StdMutex<Option<mpsc::Receiver<()>>>,
    shutdown: CancellationToken,
    anchors: TaskTracker,
}

fn clear_server_managed_remotes_locked(
    remotes: &StdMutex<BTreeMap<RootId, Registration>>,
    server_epoch: &AtomicU64,
    revoked: &StdMutex<HashSet<RootId>>,
) {
    // Hold remotes lock while advancing server_epoch and clearing server-managed entries
    // so directory publication (apply_directory_if_current) and dial installation are
    // strictly serialized against rejection/disconnect cleanup.
    let mut roots = remotes.lock().unwrap();
    server_epoch.fetch_add(1, Ordering::AcqRel);
    roots.retain(|_, root| {
        if root.server_peer.is_some() {
            if let Some(connection) = root.connection.take() {
                connection.stop.cancel();
            }
            false
        } else {
            true
        }
    });
    revoked.lock().unwrap().clear();
}

#[allow(clippy::too_many_arguments)]
fn apply_directory_if_current(
    remotes: &StdMutex<BTreeMap<RootId, Registration>>,
    server_epoch: &AtomicU64,
    revoked_slot: &StdMutex<HashSet<RootId>>,
    shutdown: &CancellationToken,
    expected_epoch: u64,
    local: &str,
    hosts: &[maka_remote_client::ServerHostEntry],
    revoked: &HashSet<RootId>,
) -> Result<Vec<(RootId, maka_remote_client::ServerHostEntry)>> {
    let mut roots = remotes.lock().unwrap();
    if shutdown.is_cancelled() {
        return Err("client fleet is closing".into());
    }
    // Discard stale snapshots if the server attachment was rejected, switched, or cleared
    // while the network request was in flight.
    if server_epoch.load(Ordering::Acquire) != expected_epoch {
        return Ok(Vec::new());
    }
    revoked_slot.lock().unwrap().clone_from(revoked);
    roots.retain(|id, registration| {
        let current = hosts
            .iter()
            .find(|host| host.root_id.as_str() == id.as_str());
        let removed =
            revoked.contains(id) || (registration.server_peer.is_some() && current.is_none());
        if removed {
            if let Some(connection) = registration.connection.take() {
                connection.stop.cancel();
            }
            return false;
        }
        true
    });
    let mut to_dial = Vec::new();
    for host in hosts {
        if host.root_id.as_str() == local {
            continue;
        }
        let id: RootId = host.root_id.clone().into();
        let now = Instant::now();
        let root = roots.entry(id.clone()).or_insert_with(|| Registration {
            name: host.display_name.clone(),
            server_peer: Some(host.peer_id.clone()),
            server_online: host.online,
            update_supported: false,
            last_relay_urls: host.relay_urls.clone(),
            dial_failures: 0,
            next_dial_at: None,
            disconnected: if host.online {
                DisconnectedState::Connecting
            } else {
                DisconnectedState::Offline
            },
            last_error: None,
            server_connect_failure: None,
            endpoints: Vec::new(),
            connection: None,
        });
        let peer_changed = root.server_peer.as_ref() != Some(&host.peer_id);
        let route_changed = peer_changed
            || root.last_relay_urls != host.relay_urls
            || (!root.server_online && host.online);
        if route_changed || !host.online {
            root.server_connect_failure = None;
        }
        if (peer_changed || !host.online)
            && let Some(connection) = root.connection.take()
        {
            connection.stop.cancel();
        }
        root.name.clone_from(&host.display_name);
        root.server_peer = Some(host.peer_id.clone());
        root.server_online = host.online;
        root.update_supported = host.capabilities.iter().any(|cap| cap == "host-update");
        root.last_relay_urls.clone_from(&host.relay_urls);
        if route_changed {
            root.dial_failures = 0;
            root.next_dial_at = None;
        }
        if !host.online {
            root.disconnected = DisconnectedState::Offline;
            root.dial_failures = 0;
            root.next_dial_at = None;
        } else if root.connection.is_none() {
            let due = root.next_dial_at.is_none_or(|at| now >= at);
            if due {
                if !matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until)
                {
                    root.disconnected = DisconnectedState::Connecting;
                }
                to_dial.push((id, host.clone()));
            }
        }
    }
    Ok(to_dial)
}

#[derive(Clone, Copy, Debug)]
enum DisconnectedState {
    Offline,
    Connecting,
    Reconnecting { until: Instant },
}

struct Registration {
    server_peer: Option<ServerPeerId>,
    server_online: bool,
    update_supported: bool,
    last_relay_urls: Vec<maka_remote_client::RelayEndpoint>,
    dial_failures: u32,
    next_dial_at: Option<Instant>,
    disconnected: DisconnectedState,
    last_error: Option<String>,
    server_connect_failure: Option<maka_remote_client::ServerConnectFailure>,
    name: String,
    endpoints: Vec<String>,
    connection: Option<Arc<RemoteRoot>>,
}

impl Registration {
    fn update_connection(&self) -> Result<&Arc<RemoteRoot>> {
        use maka_remote_client::ServerConnectFailure::*;
        match (&self.connection, self.server_connect_failure) {
            (Some(root), _) => Ok(root),
            (
                None,
                Some(LocalAccessBlocked | AccessDenied | ServerRevoked | ServerNotAuthorized),
            ) => Err("Host update access denied".into()),
            (None, _) => Err("Selected Host disconnected".into()),
        }
    }

    fn info(&self, root_id: &RootId, now: Instant) -> RootInfo {
        let (state, rtt_ms) = if let Some(conn) = &self.connection {
            match conn.calls.path_summary() {
                Some(summary) => {
                    let state = if summary.direct {
                        RootConnectionState::ConnectedDirect
                    } else {
                        RootConnectionState::ConnectedRelay
                    };
                    let rtt = summary.rtt.as_millis().min(u32::MAX as u128) as u32;
                    (state, Some(rtt))
                }
                None => (RootConnectionState::ConnectedDirect, None),
            }
        } else {
            // Once a Reconnecting grace window expires, transition directly to Offline rather
            // than falling back to Connecting so read-only Mirror browsing is never locked out.
            match self.disconnected {
                DisconnectedState::Reconnecting { until } if now < until => {
                    (RootConnectionState::Reconnecting, None)
                }
                DisconnectedState::Reconnecting { .. } | DisconnectedState::Offline => {
                    (RootConnectionState::Offline, None)
                }
                DisconnectedState::Connecting => (RootConnectionState::Connecting, None),
            }
        };
        RootInfo {
            root_id: root_id.clone(),
            name: self.name.clone(),
            kind: RootKind::Remote,
            wsl_distro: None,
            state,
            rtt_ms,
            last_error: self.last_error.clone(),
            server_connect_failure: self.server_connect_failure,
            connected: self.connection.is_some(),
            connecting: matches!(
                state,
                RootConnectionState::Connecting | RootConnectionState::Reconnecting
            ),
            mirrored: self.server_peer.is_some(),
            update_supported: self.connection.as_ref().is_some_and(|root| {
                root.calls.supports_host_update()
                    && (root.server_scope.is_none() || self.update_supported)
            }),
            admission: self
                .connection
                .as_ref()
                .map(|root| root.session.to_string()),
            endpoints: self.endpoints.clone(),
        }
    }
}

struct RemoteMutations {
    router: FleetRouter,
    journal: PendingOperationJournal,
    active: StdMutex<HashSet<Uuid>>,
}

struct ActiveMutation<'a> {
    active: &'a StdMutex<HashSet<Uuid>>,
    id: Uuid,
}

impl Drop for ActiveMutation<'_> {
    fn drop(&mut self) {
        self.active.lock().unwrap().remove(&self.id);
    }
}

pub enum RootMutation {
    Returned(Value),
    Rejected(String),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRootMutation {
    pub root_id: RootId,
    pub operation_id: Uuid,
    pub endpoint: String,
    pub method: String,
    pub input: Value,
}

impl RemoteMutations {
    async fn open(path: PathBuf) -> Result<Self> {
        let journal = PendingOperationJournal::open(path).await.map_err(error)?;
        let router = FleetRouter::new(journal.clone());
        Ok(Self {
            router,
            journal,
            active: StdMutex::default(),
        })
    }

    async fn pending(&self, root_id: &RootId) -> Result<Vec<PendingRootMutation>> {
        let unresolved = self.journal.unresolved(root_id).await.map_err(error)?;
        tokio::task::spawn_blocking(move || {
            unresolved
                .into_iter()
                .filter(|operation| operation.scope == WORKBENCH_SCOPE)
                .map(|operation| {
                    Ok(PendingRootMutation {
                        root_id: operation.root_id,
                        operation_id: operation.op_id,
                        endpoint: operation.endpoint,
                        method: operation.method,
                        input: serde_json::from_str(&operation.payload_json).map_err(error)?,
                    })
                })
                .collect()
        })
        .await
        .map_err(error)?
    }

    async fn mutate(
        &self,
        calls: &RemoteCallHandle,
        id: Uuid,
        endpoint: &str,
        method: &str,
        input: Value,
    ) -> Result<RootMutation> {
        if !self.active.lock().unwrap().insert(id) {
            return Err(error(RemoteClientError::OperationInProgress(id)));
        }
        let _active = ActiveMutation {
            active: &self.active,
            id,
        };
        let result = self
            .router
            .call_remote_idempotent(
                calls,
                id,
                WORKBENCH_SCOPE,
                (endpoint, method, input),
                maka_remote_client::Attachments::new(),
                (
                    |_| std::future::ready(Ok(())),
                    |_| std::future::ready(()),
                    None,
                ),
            )
            .await;
        let result = match result {
            // begin() has already checked the Root, method and input against the journal.
            Err(
                RemoteClientError::OperationInProgress(_)
                | RemoteClientError::OperationNeedsReconciliation(_),
            ) => {
                self.router
                    .reconcile_remote(calls, id, "receipts", true)
                    .await
            }
            result => result,
        };
        let result = match result {
            Err(RemoteClientError::MutationCleanup {
                diagnostic, result, ..
            }) => {
                eprintln!(
                    "Remote Root '{}' operation {id} cleanup failed: {diagnostic}",
                    calls.root_id()
                );
                *result
            }
            result => result,
        };
        match result {
            Ok(value) => Ok(RootMutation::Returned(value)),
            Err(RemoteClientError::HostRejected(diagnostic)) => {
                Ok(RootMutation::Rejected(diagnostic))
            }
            Err(cause) => Err(error(cause)),
        }
    }
}

struct RemoteRoot {
    server_scope: Option<ServerScope>,
    session: Uuid,
    calls: RemoteCallHandle,
    application: OnceCell<Client>,
    stop: CancellationToken,
}

impl RemoteRoot {
    async fn update(&self, request: update::Request) -> Result<update::Status> {
        self.stop
            .run_until_cancelled(async {
                let channel = self.calls.open_channel().await.map_err(|err| match err {
                    RemoteClientError::Transport(_) | RemoteClientError::Io(_) => {
                        "Selected Host disconnected".to_owned()
                    }
                    other => error(other),
                })?;
                HostClient::update_channel(channel, self.calls.epoch(), request).await
            })
            .await
            .ok_or("Selected Host disconnected")?
    }

    async fn read<T>(
        &self,
        call: impl Future<Output = std::result::Result<T, RemoteClientError>>,
    ) -> Result<T> {
        self.stop
            .run_until_cancelled(call)
            .await
            .ok_or_else(|| format!("Root '{}' is disconnected", self.calls.root_id()))?
            .map_err(error)
    }
}

impl Drop for RemoteRoot {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl FleetClient {
    pub fn new(local: Client) -> Self {
        let (reconnect_tx, reconnect_rx) = mpsc::channel(1);
        let shutdown = CancellationToken::new();
        let wsl = crate::wsl::WslManager::new(reconnect_tx.clone(), shutdown.clone());
        Self {
            local,
            wsl,
            remotes: Default::default(),
            mutations: OnceCell::new(),
            server: OnceCell::new(),
            ephemeral_server: StdMutex::new(EphemeralState::Detached),
            server_epoch: AtomicU64::new(0),
            server_update: Mutex::new(()),
            revoked: StdMutex::new(HashSet::new()),
            reconnect_tx,
            reconnect_rx: StdMutex::new(Some(reconnect_rx)),
            shutdown,
            anchors: TaskTracker::new(),
        }
    }

    pub fn set_wsl_provider(&self, provider: Arc<dyn crate::wsl::WslProvider>) {
        self.wsl.set_provider(provider);
    }

    pub fn snapshot_wsl_targets(&self) -> Vec<crate::wsl::WslTargetSnapshot> {
        self.wsl.snapshot_targets()
    }

    pub fn restore_wsl_targets(&self, targets: Vec<crate::wsl::WslTargetSnapshot>) {
        self.wsl.restore_targets(targets);
    }

    pub async fn refresh_wsl_environments(&self) -> Result<Vec<crate::wsl::WslEnvironment>> {
        self.wsl.refresh().await
    }

    pub fn wsl_environments(&self) -> Vec<crate::wsl::WslEnvironment> {
        self.wsl.environments()
    }

    pub async fn activate_wsl(
        &self,
        distro: &str,
        override_root: Option<String>,
    ) -> Result<RootInfo> {
        self.wsl.activate(distro, override_root).await
    }

    pub fn wsl_distro_for_root(&self, root_id: &RootId) -> Option<String> {
        self.wsl.distro_for_root(root_id)
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    pub fn take_reconnect_rx(&self) -> Option<mpsc::Receiver<()>> {
        self.reconnect_rx.lock().unwrap().take()
    }

    pub fn has_reconnecting_roots(&self) -> bool {
        if self.wsl.has_reconnecting() {
            return true;
        }
        let now = Instant::now();
        self.remotes.lock().unwrap().values().any(|root| {
            root.connection.is_none()
                && matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until)
        })
    }

    /// Prompt all active QUIC peer endpoints to refresh routes (e.g. after sleep resume or
    /// Wi-Fi change) and immediately re-run directory sync to recover disconnected peers.
    pub async fn notify_network_change(&self) -> Result<()> {
        if self.shutdown.is_cancelled() {
            return Ok(());
        }
        let active_handles: Vec<RemoteCallHandle> = self
            .remotes
            .lock()
            .unwrap()
            .values()
            .filter_map(|root| root.connection.as_ref().map(|conn| conn.calls.clone()))
            .collect();
        let mut tasks = tokio::task::JoinSet::new();
        for calls in active_handles {
            tasks.spawn(async move {
                calls.network_change().await;
            });
        }
        while self
            .shutdown
            .run_until_cancelled(tasks.join_next())
            .await
            .flatten()
            .is_some()
        {}
        if self.shutdown.is_cancelled() {
            return Ok(());
        }
        {
            let mut roots = self.remotes.lock().unwrap();
            for root in roots.values_mut() {
                root.dial_failures = 0;
                root.next_dial_at = None;
            }
        }
        if let Ok(Some((server, _))) = self.active_server().await {
            let _ = self
                .shutdown
                .run_until_cancelled(server.reprobe_fastest())
                .await;
        }
        if self.shutdown.is_cancelled() {
            return Ok(());
        }
        self.refresh_directory().await
    }

    pub fn local(&self) -> &Client {
        &self.local
    }

    pub async fn local_info(&self) -> Result<RootInfo> {
        let endpoints = self.local.0.host.lock().await.catalogue().epochs();
        Ok(RootInfo {
            root_id: self.local.source().state_domain.parse().map_err(error)?,
            name: default_host_name(),
            kind: RootKind::Local,
            wsl_distro: None,
            state: RootConnectionState::Local,
            rtt_ms: None,
            last_error: None,
            server_connect_failure: None,
            connected: true,
            connecting: false,
            mirrored: false,
            update_supported: false,
            admission: None,
            endpoints: endpoints.into_keys().collect(),
        })
    }

    pub async fn roots(&self) -> Result<Vec<RootInfo>> {
        let now = Instant::now();
        let mut roots = vec![self.local_info().await?];
        roots.extend(self.wsl.roots());
        roots.extend(
            self.remotes
                .lock()
                .unwrap()
                .iter()
                .map(|(id, root)| root.info(id, now)),
        );
        Ok(roots)
    }

    fn server_path(&self) -> PathBuf {
        self.local.0.journal.path().with_extension("server.json")
    }

    async fn server(&self) -> Result<&StdMutex<Option<ExternalAttachment>>> {
        self.server
            .get_or_try_init(|| async {
                let identity = self.device_identity().await?;
                let loaded =
                    ServerConnection::load_with_identity(&self.server_path(), Some(&identity))
                        .await
                        .map_err(error)?
                        .map(|connection| ExternalAttachment {
                            instance_id: Uuid::new_v4().to_string(),
                            connection,
                        });
                Ok(StdMutex::new(loaded))
            })
            .await
    }

    async fn current_external_connection(&self) -> Option<ServerConnection> {
        let cell = self.server().await.ok()?;
        cell.lock()
            .unwrap()
            .as_ref()
            .map(|ext| ext.connection.clone())
    }

    async fn set_external_attachment(&self, attachment: Option<ExternalAttachment>) {
        if let Some(cell) = self.server.get() {
            *cell.lock().unwrap() = attachment;
            return;
        }
        let mut pending = Some(attachment);
        let cell = self
            .server
            .get_or_init(|| async { StdMutex::new(pending.take().unwrap()) })
            .await;
        if let Some(remaining) = pending {
            *cell.lock().unwrap() = remaining;
        }
    }

    async fn device_identity(&self) -> Result<DeviceIdentity> {
        let path = self.local.0.journal.path().with_extension("device.ed25519");
        tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path).map_err(error))
            .await
            .map_err(error)?
    }

    async fn active_server(&self) -> Result<Option<(ServerConnection, Option<String>)>> {
        match self.ephemeral_server.lock().unwrap().clone() {
            EphemeralState::Attached(ephemeral) => {
                return Ok(Some((ephemeral.connection, Some(ephemeral.instance_id))));
            }
            EphemeralState::Connecting { .. } | EphemeralState::Rejected { .. } => {
                // Built-in server is actively attaching or rejected this Desktop: do not fall back
                // to a persisted external server while built-in mode is active.
                return Ok(None);
            }
            EphemeralState::Detached => {}
        }
        Ok(self
            .server()
            .await?
            .lock()
            .unwrap()
            .clone()
            .map(|ext| (ext.connection, None)))
    }

    async fn server_for_scope(
        &self,
        scope: ServerScope,
    ) -> Result<(ServerConnection, String, bool)> {
        match scope {
            ServerScope::Builtin => match self.ephemeral_server.lock().unwrap().clone() {
                EphemeralState::Attached(ephemeral) => {
                    Ok((ephemeral.connection, ephemeral.instance_id, true))
                }
                EphemeralState::Rejected { reason, .. } => Err(reason),
                EphemeralState::Detached | EphemeralState::Connecting { .. } => {
                    Err("Built-in Maka Server is not attached to this Desktop".into())
                }
            },
            ServerScope::External => {
                let ext = self
                    .server()
                    .await?
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or("Not connected to an external Maka Server")?;
                Ok((ext.connection, ext.instance_id, false))
            }
        }
    }

    async fn server_for_instance(
        &self,
        scope: ServerScope,
        expected_instance_id: &str,
    ) -> Result<(ServerConnection, String, bool)> {
        let (conn, actual_id, is_builtin) = self.server_for_scope(scope).await?;
        if actual_id != expected_instance_id {
            return Err(
                "The selected Maka Server changed before confirmation; refresh and try again."
                    .into(),
            );
        }
        Ok((conn, actual_id, is_builtin))
    }

    fn reject_ephemeral_if_auth_failed(&self, instance_id: &str, err: &ServerReadError) {
        if err.is_auth_rejected() {
            let reason = format!(
                "This Desktop client is no longer authorized on the built-in Maka Server ({err})"
            );
            let transitioned = {
                let mut guard = self.ephemeral_server.lock().unwrap();
                match &*guard {
                    EphemeralState::Attached(a) if a.instance_id == instance_id => {
                        *guard = EphemeralState::Rejected {
                            instance_id: instance_id.to_owned(),
                            reason,
                        };
                        true
                    }
                    _ => false,
                }
            };
            if transitioned {
                self.clear_server_managed_remotes();
            }
        }
    }

    fn clear_server_managed_remotes(&self) {
        clear_server_managed_remotes_locked(&self.remotes, &self.server_epoch, &self.revoked);
    }

    pub async fn prepare_companion_device_join(
        &self,
        invite_token: &str,
        display_name: Option<String>,
    ) -> Result<CompanionDeviceJoin> {
        let identity = self.device_identity().await?;
        let peer_id = identity
            .public_key()
            .to_string()
            .try_into()
            .map_err(error)?;
        let proof = sign_device_enrollment_proof(&identity, invite_token);
        let name = display_name
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(default_host_name);
        Ok(CompanionDeviceJoin {
            peer_id,
            display_name: name,
            proof,
        })
    }

    pub async fn enroll_server(&self, input: ServerEnrollment) -> Result<()> {
        let _update = self.server_update.lock().await;
        let identity = self.device_identity().await?;
        let previous = self.current_external_connection().await;
        let server =
            ServerConnection::enroll(&self.server_path(), &identity, input, previous.as_ref())
                .await
                .map_err(error)?;
        self.clear_server_managed_remotes();
        self.set_external_attachment(Some(ExternalAttachment {
            instance_id: Uuid::new_v4().to_string(),
            connection: server,
        }))
        .await;
        Ok(())
    }

    pub async fn adopt_server_membership(
        &self,
        server_url: String,
        server_urls: Vec<String>,
        cert_sha256: Option<String>,
        device_token: String,
        allow_insecure_http: bool,
    ) -> Result<()> {
        let _update = self.server_update.lock().await;
        let identity = self.device_identity().await?;
        let previous = self.current_external_connection().await;
        let server = ServerConnection::save_membership_with_identity(
            &self.server_path(),
            &server_url,
            server_urls,
            cert_sha256,
            device_token,
            allow_insecure_http,
            previous.as_ref(),
            Some(&identity),
        )
        .await
        .map_err(error)?;
        self.clear_server_managed_remotes();
        self.set_external_attachment(Some(ExternalAttachment {
            instance_id: Uuid::new_v4().to_string(),
            connection: server,
        }))
        .await;
        Ok(())
    }

    pub fn builtin_attach_state(&self, instance_id: &str, target_url: &str) -> BuiltinAttachState {
        let target = target_url.trim_end_matches('/');
        match &*self.ephemeral_server.lock().unwrap() {
            EphemeralState::Attached(existing)
                if existing.instance_id == instance_id
                    && existing.connection.server_url().trim_end_matches('/') == target =>
            {
                BuiltinAttachState::Attached
            }
            EphemeralState::Rejected {
                instance_id: rejected_id,
                reason,
            } if rejected_id == instance_id => BuiltinAttachState::Rejected(reason.clone()),
            _ => BuiltinAttachState::Detached,
        }
    }

    pub async fn connect_builtin_server(
        &self,
        instance_id: String,
        input: ServerEnrollment,
    ) -> Result<()> {
        let _update = self.server_update.lock().await;
        match self.builtin_attach_state(&instance_id, &input.server_url) {
            BuiltinAttachState::Attached => return Ok(()),
            BuiltinAttachState::Rejected(reason) => return Err(reason),
            BuiltinAttachState::Detached => {}
        }
        // Evict any prior instance slot before enrolling the new instance so a 401/403 from
        // the new instance is always recorded and late responses from the old instance cannot overwrite it.
        *self.ephemeral_server.lock().unwrap() = EphemeralState::Connecting {
            instance_id: instance_id.clone(),
        };
        self.clear_server_managed_remotes();
        let identity = self.device_identity().await?;
        let server = match ServerConnection::enroll_ephemeral(&identity, input).await {
            Ok(server) => server,
            Err(err) => {
                let mut guard = self.ephemeral_server.lock().unwrap();
                if matches!(&*guard, EphemeralState::Connecting { instance_id: cur } if cur == &instance_id)
                {
                    if err.is_auth_rejected() {
                        *guard = EphemeralState::Rejected {
                            instance_id,
                            reason: format!(
                                "This Desktop client is not authorized on the built-in Maka Server ({err})"
                            ),
                        };
                    } else {
                        *guard = EphemeralState::Detached;
                    }
                }
                drop(guard);
                self.clear_server_managed_remotes();
                return Err(error(err));
            }
        };
        let mut guard = self.ephemeral_server.lock().unwrap();
        if matches!(&*guard, EphemeralState::Connecting { instance_id: cur } if cur == &instance_id)
        {
            *guard = EphemeralState::Attached(EphemeralAttachment {
                instance_id,
                connection: server,
            });
        }
        Ok(())
    }

    pub async fn disconnect_builtin_server(&self) -> Result<()> {
        let _update = self.server_update.lock().await;
        let had = !matches!(
            std::mem::replace(
                &mut *self.ephemeral_server.lock().unwrap(),
                EphemeralState::Detached,
            ),
            EphemeralState::Detached
        );
        if had {
            self.clear_server_managed_remotes();
        }
        Ok(())
    }

    pub async fn leave_server(&self) -> Result<()> {
        let _update = self.server_update.lock().await;
        let previous = self.current_external_connection().await;
        ServerConnection::remove(&self.server_path(), previous.as_ref())
            .await
            .map_err(error)?;
        self.set_external_attachment(None).await;
        if matches!(
            *self.ephemeral_server.lock().unwrap(),
            EphemeralState::Detached
        ) {
            self.clear_server_managed_remotes();
        }
        Ok(())
    }

    pub async fn server_status(&self) -> Result<FleetServerStatus> {
        let external_url = self
            .server()
            .await?
            .lock()
            .unwrap()
            .as_ref()
            .map(|ext| ext.connection.server_url());
        let builtin_instance_id = match &*self.ephemeral_server.lock().unwrap() {
            EphemeralState::Attached(ephemeral) => Some(ephemeral.instance_id.clone()),
            EphemeralState::Detached
            | EphemeralState::Connecting { .. }
            | EphemeralState::Rejected { .. } => None,
        };
        let identity = self.device_identity().await?;
        Ok(FleetServerStatus {
            server_url: external_url,
            builtin_attached: builtin_instance_id.is_some(),
            builtin_instance_id,
            device_peer_id: identity.public_key().to_string(),
        })
    }

    pub async fn server_directory(&self, scope: ServerScope) -> Result<ScopedDirectorySnapshot> {
        let (server, instance_id, is_builtin) = self.server_for_scope(scope).await?;
        let snapshot = server.snapshot().await.map_err(|err| {
            if is_builtin {
                self.reject_ephemeral_if_auth_failed(&instance_id, &err);
            }
            error(err)
        })?;
        Ok(ScopedDirectorySnapshot {
            instance_id,
            snapshot,
        })
    }

    pub async fn server_update(&self, expected_instance_id: &str, request: Value) -> Result<Value> {
        let (server, _, _) = self
            .server_for_instance(ServerScope::External, expected_instance_id)
            .await?;
        let polling = request["kind"] == "status";
        server
            .server_update(request)
            .await
            .map_err(|err| match err {
                ServerReadError::Status(code) if matches!(code.as_u16(), 404 | 405) => {
                    "This Server version does not support remote updates.".to_owned()
                }
                ServerReadError::Status(code) if polling && matches!(code.as_u16(), 502..=504) => {
                    "Maka Server temporarily unavailable".to_owned()
                }
                other => error(other),
            })
    }

    pub async fn server_host_update(
        &self,
        scope: ServerScope,
        expected_instance_id: &str,
        root_id: &str,
        peer_id: &str,
        request: update::Request,
    ) -> Result<update::Status> {
        let root_id = root_id.parse::<RootId>().map_err(error)?;
        let epoch = self.server_epoch.load(Ordering::Acquire);
        self.server_for_instance(scope, expected_instance_id)
            .await?;
        if scope == ServerScope::External
            && !matches!(
                *self.ephemeral_server.lock().unwrap(),
                EphemeralState::Detached
            )
        {
            return Err("External Maka Server is not active".into());
        }
        let root = {
            let remotes = self.remotes.lock().unwrap();
            let root = remotes
                .get(&root_id)
                .filter(|entry| {
                    entry.server_peer.as_ref().map(ServerPeerId::as_str) == Some(peer_id)
                })
                .ok_or("Selected Host changed")?
                .update_connection()?;
            if root.server_scope != Some(scope)
                || self.server_epoch.load(Ordering::Acquire) != epoch
            {
                return Err("Selected Host changed".into());
            }
            root.clone()
        };
        root.update(request).await
    }

    pub async fn peer_host_update(
        &self,
        root_id: &RootId,
        admission: Uuid,
        deployment_id: Option<Uuid>,
        request: update::Request,
    ) -> Result<(Uuid, update::Status)> {
        let follow = deployment_id.is_some() && matches!(request, update::Request::Status);
        let root = self
            .remotes
            .lock()
            .unwrap()
            .get(root_id)
            .ok_or("Selected peer changed")?
            .update_connection()?
            .clone();
        if !root.calls.is_authenticated_peer() || (root.session != admission && !follow) {
            return Err("Selected peer changed; reopen Host updates".into());
        }
        let status = root.update(request).await?;
        if deployment_id.is_some_and(|id| id != status.target.deployment_id) {
            return Err("Selected Host deployment changed".into());
        }
        Ok((root.session, status))
    }

    pub async fn revoke_server_host(
        &self,
        scope: ServerScope,
        expected_instance_id: &str,
        root_id: &str,
        purge_mirror: bool,
    ) -> Result<bool> {
        let (server, instance_id, is_builtin) = self
            .server_for_instance(scope, expected_instance_id)
            .await?;
        server
            .revoke_host(root_id, purge_mirror)
            .await
            .map_err(|err| {
                if is_builtin {
                    self.reject_ephemeral_if_auth_failed(&instance_id, &err);
                }
                error(err)
            })
    }

    pub async fn revoke_server_device(
        &self,
        scope: ServerScope,
        expected_instance_id: &str,
        peer_id: &str,
    ) -> Result<bool> {
        let (server, instance_id, is_builtin) = self
            .server_for_instance(scope, expected_instance_id)
            .await?;
        server.revoke_device(peer_id).await.map_err(|err| {
            if is_builtin {
                self.reject_ephemeral_if_auth_failed(&instance_id, &err);
            }
            error(err)
        })
    }

    pub async fn mirror(&self, request: MirrorRequest) -> Result<Value> {
        let (server, instance_id) = self
            .active_server()
            .await?
            .ok_or("Maka Server is not configured")?;
        server.mirror(request).await.map_err(|err| {
            if let Some(id) = instance_id.as_deref() {
                self.reject_ephemeral_if_auth_failed(id, &err);
            }
            error(err)
        })
    }

    fn apply_directory_snapshot(
        &self,
        expected_epoch: u64,
        local: &str,
        hosts: &[maka_remote_client::ServerHostEntry],
        revoked: &HashSet<RootId>,
    ) -> Result<Vec<(RootId, maka_remote_client::ServerHostEntry)>> {
        apply_directory_if_current(
            &self.remotes,
            &self.server_epoch,
            &self.revoked,
            &self.shutdown,
            expected_epoch,
            local,
            hosts,
            revoked,
        )
    }

    pub async fn refresh_directory(&self) -> Result<()> {
        let _update = self.server_update.lock().await;
        // Capture epoch BEFORE reading active_server / awaiting network I/O so any concurrent
        // rejection/disconnect (which flips ephemeral_server then advances server_epoch under
        // the remotes lock) strictly invalidates this in-flight directory response.
        let expected_epoch = self.server_epoch.load(Ordering::Acquire);
        let Some((server, instance_id)) = self.active_server().await? else {
            return Ok(());
        };
        let Some(directory_result) = self.shutdown.run_until_cancelled(server.directory()).await
        else {
            return Ok(());
        };
        let directory = match directory_result {
            Ok(directory) => Arc::new(directory),
            Err(err) => {
                if let Some(id) = instance_id.as_deref() {
                    self.reject_ephemeral_if_auth_failed(id, &err);
                } else if err.is_auth_rejected() {
                    server.clear_relay_grants().await;
                }
                return Err(error(err));
            }
        };
        let revoked_set: HashSet<RootId> = directory.revoked.iter().cloned().collect();
        let to_dial = self.apply_directory_snapshot(
            expected_epoch,
            &self.local.source().state_domain,
            &directory.hosts,
            &revoked_set,
        )?;
        if to_dial.is_empty() {
            return Ok(());
        }
        let identity = Arc::new(self.device_identity().await?);
        let device_denial = directory.device_denial(&identity);
        if device_denial.is_some() && instance_id.is_none() {
            server.clear_relay_grants().await;
        }
        let mut dials = tokio::task::JoinSet::new();
        for (id, host) in to_dial {
            let directory = directory.clone();
            let identity = identity.clone();
            let expected_peer = host.peer_id.clone();
            dials.spawn(async move {
                let result = match device_denial {
                    Some(denial) => Err(denial.into()),
                    None => directory.connect(&identity, &host).await,
                };
                (id, expected_peer, host.display_name, result)
            });
        }
        while let Some(result) = self
            .shutdown
            .run_until_cancelled(dials.join_next())
            .await
            .flatten()
        {
            let (id, expected_peer, name, result) = result.map_err(error)?;
            match result {
                Ok(connection) => {
                    self.register_server_remote(
                        if instance_id.is_some() {
                            ServerScope::Builtin
                        } else {
                            ServerScope::External
                        },
                        expected_epoch,
                        id,
                        &expected_peer,
                        Some(name),
                        connection,
                    )?;
                }
                Err(error) => {
                    let is_revoked = matches!(
                        error,
                        RemoteClientError::PeerAccessRevoked
                            | RemoteClientError::LocalAccessBlocked
                            | RemoteClientError::ServerDeviceDenied(_)
                    );
                    let err_msg = error.to_string();
                    let mut should_log = false;
                    if self.server_epoch.load(Ordering::Acquire) == expected_epoch {
                        let now = Instant::now();
                        let mut roots = self.remotes.lock().unwrap();
                        if let Some(root) = roots.get_mut(&id)
                            && root.server_peer.as_ref() == Some(&expected_peer)
                            && root.connection.is_none()
                        {
                            should_log = root.last_error.as_deref() != Some(err_msg.as_str());
                            root.last_error = Some(err_msg.clone());
                            root.server_connect_failure = Some(error.server_connect_failure());
                            root.dial_failures = root.dial_failures.saturating_add(1);
                            let shift = root.dial_failures.saturating_sub(1).min(3);
                            let backoff = Duration::from_secs((5u64 << shift).min(30));
                            root.next_dial_at = Some(now + backoff);
                            let in_grace = !is_revoked
                                && matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until);
                            if !in_grace {
                                root.disconnected = DisconnectedState::Offline;
                            }
                        }
                    }
                    if should_log {
                        tracing::warn!(root = %id, error = %err_msg, "Connect to Maka Server Root failed");
                    }
                }
            }
        }
        Ok(())
    }

    fn require_remote(&self, root: &RootId) -> Result<()> {
        if self.shutdown.is_cancelled() {
            return Err("client fleet is closing".into());
        }
        if self.revoked.lock().unwrap().contains(root) {
            return Err(format!("Root '{root}' was revoked by Maka Server"));
        }
        if root.as_str() == self.local.source().state_domain {
            return Err(format!(
                "Root '{root}' already uses the local IPC connection"
            ));
        }
        Ok(())
    }

    pub async fn connect_websocket(&self, input: WebSocketRoot) -> Result<RootInfo> {
        self.require_remote(&input.root_id)?;
        let client_instance = input
            .client_instance
            .unwrap_or_else(|| self.local.source().state_domain.clone());
        let connection = self
            .shutdown
            .run_until_cancelled(RemoteHostConnection::connect_websocket(
                input.endpoint.trim(),
                TlsTrust::System,
                input.bearer.into(),
                input.root_id.as_str(),
                client_instance.into(),
            ))
            .await
            .ok_or("client fleet is closing")?
            .map_err(error)?;
        self.register_remote(input.root_id, input.name, connection)
    }

    /// Install a server-managed dial only if the server attachment epoch and peer registration
    /// are still current; stale dials after rejection/disconnect are discarded rather than
    /// resurrected as unmanaged manual entries.
    fn register_server_remote(
        &self,
        scope: ServerScope,
        expected_epoch: u64,
        root_id: RootId,
        expected_peer: &ServerPeerId,
        name: Option<String>,
        connection: RemoteHostConnection,
    ) -> Result<()> {
        self.install_remote(
            root_id,
            name,
            connection,
            Some((expected_epoch, expected_peer, scope)),
        )
        .map(|_| ())
    }

    /// Install an authenticated session. Existing scopes retain the admission
    /// they acquired even when this Root reconnects.
    pub fn register_remote(
        &self,
        root_id: RootId,
        name: Option<String>,
        connection: RemoteHostConnection,
    ) -> Result<RootInfo> {
        self.install_remote(root_id, name, connection, None)?
            .ok_or_else(|| "remote registration was discarded".into())
    }

    fn install_remote(
        &self,
        root_id: RootId,
        name: Option<String>,
        mut connection: RemoteHostConnection,
        server_fence: Option<(u64, &ServerPeerId, ServerScope)>,
    ) -> Result<Option<RootInfo>> {
        if connection.root_id() != root_id.as_str() {
            return Err(error(RemoteClientError::RootIdMismatch {
                expected: root_id.to_string(),
                actual: connection.root_id().into(),
            }));
        }
        let session = connection.session();
        let stop = self.shutdown.child_token();
        let root = Arc::new(RemoteRoot {
            server_scope: server_fence.map(|(_, _, scope)| scope),
            session,
            calls: connection.call_handle(),
            application: OnceCell::new(),
            stop: stop.clone(),
        });
        let mut remotes = self.remotes.lock().unwrap();
        if let Some((expected_epoch, expected_peer, _)) = server_fence
            && (self.server_epoch.load(Ordering::Acquire) != expected_epoch
                || !remotes
                    .get(&root_id)
                    .is_some_and(|old| old.server_peer.as_ref() == Some(expected_peer)))
        {
            return Ok(None);
        }
        self.require_remote(&root_id)?;
        let prev = remotes.get(&root_id);
        let registration = Registration {
            server_peer: prev.and_then(|old| old.server_peer.clone()),
            update_supported: prev.is_some_and(|old| old.update_supported),
            server_online: prev.is_some_and(|old| old.server_online),
            last_relay_urls: prev
                .map(|old| old.last_relay_urls.clone())
                .unwrap_or_default(),
            dial_failures: 0,
            next_dial_at: None,
            disconnected: DisconnectedState::Offline,
            last_error: None,
            server_connect_failure: None,
            name: name
                .filter(|name| !name.trim().is_empty())
                .or_else(|| prev.map(|root| root.name.clone()))
                .unwrap_or_else(|| root_id.to_string()),
            endpoints: connection.endpoint_names(),
            connection: Some(root.clone()),
        };
        let info = registration.info(&root_id, Instant::now());
        if let Some(previous) = remotes.insert(root_id.clone(), registration)
            && let Some(old) = previous.connection
        {
            old.stop.cancel();
        }
        let registry = Arc::downgrade(&self.remotes);
        let reconnect_tx = self.reconnect_tx.clone();
        self.anchors.spawn(async move {
            let disconnected = tokio::select! {
                biased;
                () = stop.cancelled() => None,
                result = connection.disconnected() => Some(result),
            };
            let mut should_reconnect = false;
            if let Some(registry) = registry.upgrade() {
                let mut roots = registry.lock().unwrap();
                if let Some(root) = roots.get_mut(&root_id)
                    && root
                        .connection
                        .as_ref()
                        .is_some_and(|root| root.session == session)
                {
                    root.connection = None;
                    let is_revoked = matches!(
                        &disconnected,
                        Some(Err(RemoteClientError::PeerAccessRevoked
                            | RemoteClientError::LocalAccessBlocked))
                    );
                    if let Some(Err(err)) = &disconnected {
                        root.last_error = Some(err.to_string());
                        root.server_connect_failure = (root.server_peer.is_some() || is_revoked)
                            .then(|| err.server_connect_failure());
                    }
                    if disconnected.is_some() && !is_revoked && root.server_peer.is_some() {
                        root.disconnected = DisconnectedState::Reconnecting {
                            until: Instant::now() + RECONNECT_GRACE,
                        };
                        should_reconnect = true;
                    } else {
                        root.disconnected = DisconnectedState::Offline;
                    }
                }
            }
            if should_reconnect {
                let _ = reconnect_tx.try_send(());
            }
            stop.cancel();
            if let Some(application) = root.application.get() {
                match tokio::time::timeout(Duration::from_secs(3), application.close()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        eprintln!("Close application on remote Root {root_id}: {error}")
                    }
                    Err(error) => eprintln!("Close application on remote Root {root_id}: {error}"),
                }
            }
            let cleanup = match disconnected {
                Some(result) => result.map_err(error),
                None => tokio::time::timeout(Duration::from_secs(3), connection.close())
                    .await
                    .map_err(error)
                    .and_then(|result| result.map_err(error)),
            };
            if let Err(error) = cleanup {
                eprintln!("Remote Root {root_id} session ended: {error}");
            }
        });
        Ok(Some(info))
    }

    pub fn root(&self, root_id: &RootId) -> Result<RootScope<'_>> {
        if root_id.as_str() == self.local.source().state_domain {
            return Ok(RootScope {
                target: Target::Local(self.local.clone()),
            });
        }
        if let Some(wsl_client) = self.wsl.client_for_root(root_id) {
            return Ok(RootScope {
                target: Target::Local(wsl_client),
            });
        }
        let remotes = self.remotes.lock().unwrap();
        let root = remotes
            .get(root_id)
            .ok_or_else(|| error(RemoteClientError::UnknownRoot(root_id.clone())))?
            .connection
            .clone()
            .ok_or_else(|| format!("Root '{root_id}' is disconnected"))?;
        Ok(RootScope {
            target: Target::Remote(self, root),
        })
    }

    /// List this admitted Root's interrupted Workbench writes from the client journal.
    pub async fn pending_mutations(&self, root_id: &RootId) -> Result<Vec<PendingRootMutation>> {
        match self.root(root_id)?.target {
            Target::Local(_) => Ok(Vec::new()),
            Target::Remote(_, _) => self.mutations().await?.pending(root_id).await,
        }
    }

    pub async fn close_remotes(&self) {
        {
            let mut remotes = self.remotes.lock().unwrap();
            self.shutdown.cancel();
            remotes.clear();
            self.anchors.close();
        }
        self.wsl.close_all().await;
        self.anchors.wait().await;
    }

    /// Close the journal after the shell has drained its remote mutation tasks.
    pub async fn close_remote_journal(&self) -> Result<()> {
        if let Some(mutations) = self.mutations.get() {
            mutations.journal.clone().close().await.map_err(error)?;
        }
        Ok(())
    }

    async fn mutations(&self) -> Result<&RemoteMutations> {
        self.mutations
            .get_or_try_init(|| {
                RemoteMutations::open(self.local.0.journal.path().with_extension("remote.sqlite"))
            })
            .await
    }
}

impl Drop for FleetClient {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Calls and subscriptions stay on the Root selected by the caller.
pub struct RootScope<'a> {
    target: Target<'a>,
}

enum Target<'a> {
    Local(Client),
    Remote(&'a FleetClient, Arc<RemoteRoot>),
}

impl RootScope<'_> {
    /// Full application capabilities on the transport pinned by this Root.
    pub async fn application(&self) -> Result<Client> {
        let (fleet, root) = match &self.target {
            Target::Local(client) => return Ok(client.clone()),
            Target::Remote(fleet, root) => (*fleet, root),
        };
        let application = root.application.get_or_try_init(|| async {
            let calls = root.calls.clone();
            let peer = calls.is_authenticated_peer();
            let client_instance = calls.client_instance();
            let lifetime = root.stop.clone();
            let open: maka_host_runtime::application::host::OpenChannel = Arc::new(move || {
                let calls = calls.clone();
                let lifetime = lifetime.clone();
                Box::pin(async move {
                    let channel = lifetime
                        .run_until_cancelled(calls.open_channel())
                        .await
                        .ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::NotConnected,
                                "remote Root admission retired",
                            )
                        })?
                        .map_err(std::io::Error::other)?;
                    Ok(Box::new(channel) as _)
                })
            });
            let host = if peer {
                HostClient::connect_authenticated_peer(open, None).await?
            } else {
                HostClient::connect_on(open, None, Some(client_instance)).await?
            };
            if host.source().state_domain != root.calls.root_id() {
                return Err("remote application admission changed Roots".into());
            }
            // Separate journal ownership keeps workspace and draft state scoped
            // to the selected Root, including across live admissions.
            let path = fleet
                .local
                .0
                .journal
                .path()
                .with_extension(format!("root-{}.sqlite", root.calls.root_id()));
            let journal = super::Journal::open(&path).await?;
            Client::new(host, journal, "receipts".into())
        });
        root.stop
            .run_until_cancelled(application)
            .await
            .ok_or_else(|| format!("Root '{}' is disconnected", root.calls.root_id()))?
            .cloned()
    }

    pub async fn query(&self, endpoint: &str, method: &str, input: Value) -> Result<Value> {
        match &self.target {
            Target::Local(client) => client.query(endpoint, method, input).await,
            Target::Remote(_, root) => root.read(root.calls.query(endpoint, method, input)).await,
        }
    }

    /// Reuse the same ID and input to retrieve or reconcile an interrupted remote write.
    pub async fn mutate(
        &self,
        id: Uuid,
        endpoint: &str,
        method: &str,
        input: Value,
    ) -> Result<RootMutation> {
        if id.is_nil() {
            return Err("operation ID must not be nil".into());
        }
        match &self.target {
            Target::Local(client) => {
                let mutation = if endpoint == "agent" && CONTROL_METHODS.contains(&method) {
                    client.control(id, method, input).await?
                } else if settings_route(endpoint, method) {
                    client
                        .settings_mutation(id, endpoint, method, input, Attachments::new())
                        .await?
                } else {
                    let session = input
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    client
                        .mutation(
                            id,
                            endpoint,
                            method,
                            input,
                            Attachments::new(),
                            session,
                            json!({}),
                        )
                        .await?
                };
                mutation.prepare().await?;
                mutation_output(mutation.confirm().await?).map(RootMutation::Returned)
            }
            Target::Remote(fleet, root) => {
                fleet
                    .mutations()
                    .await?
                    .mutate(&root.calls, id, endpoint, method, input)
                    .await
            }
        }
    }

    pub async fn subscribe(
        &self,
        endpoint: &str,
        method: &str,
        input: Value,
    ) -> Result<RootSubscription> {
        let subscription = match &self.target {
            Target::Local(client) => {
                Stream::Local(client.subscribe(endpoint, method, input).await?)
            }
            Target::Remote(_, root) => {
                let stream = root
                    .read(root.calls.subscribe(endpoint, method, input))
                    .await?;
                Stream::Remote {
                    stream: Mutex::new(Some(stream)),
                    stop: root.stop.child_token(),
                    _root: root.clone(),
                }
            }
        };
        Ok(RootSubscription(subscription))
    }
}

fn mutation_output(reply: OperationReply) -> Result<Value> {
    match reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            cleanup: OperationCleanup::Confirmed,
        } => Ok(value),
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Failure { diagnostic },
                },
            cleanup: OperationCleanup::Confirmed,
        }
        | Receipt::Unavailable { diagnostic }
        | Receipt::Recorded {
            cleanup: OperationCleanup::Failed { diagnostic },
            ..
        }
        | Receipt::Recorded {
            outcome: OperationOutcome::Unknown { diagnostic },
            ..
        } => Err(diagnostic),
        Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            ..
        } => Err("Host prevented the operation before execution".into()),
        _ => Err("Host operation has no confirmed result".into()),
    }
}

pub struct RootSubscription(Stream);

impl From<Subscription> for RootSubscription {
    fn from(subscription: Subscription) -> Self {
        Self(Stream::Local(subscription))
    }
}

enum Stream {
    Local(Subscription),
    Remote {
        stream: Mutex<Option<RemoteSubscription>>,
        stop: CancellationToken,
        _root: Arc<RemoteRoot>,
    },
}

impl RootSubscription {
    pub async fn next(&self) -> Result<Option<Value>> {
        match &self.0 {
            Stream::Local(subscription) => {
                Ok(subscription.next().await?.map(|event| match event {
                    SubscriptionEvent::Item(value) | SubscriptionEvent::Finished(value) => value,
                }))
            }
            Stream::Remote { stream, stop, .. } => {
                let mut stream = stream.lock().await;
                let Some(stream) = stream.as_mut() else {
                    return Ok(None);
                };
                match stop.run_until_cancelled(stream.next()).await {
                    Some(result) => result.map_err(error),
                    None => Ok(None),
                }
            }
        }
    }

    pub async fn close(&self) -> Result<()> {
        match &self.0 {
            Stream::Local(subscription) => subscription.close().await,
            Stream::Remote { stream, stop, .. } => {
                stop.cancel();
                let stream = stream.lock().await.take();
                match stream {
                    Some(stream) => stream.cancel().await.map_err(error),
                    None => Ok(()),
                }
            }
        }
    }
}
