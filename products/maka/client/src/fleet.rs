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
    DeviceIdentity, FleetRouter, HostReachability, MirrorRequest, PendingOperationJournal,
    RemoteCallHandle, RemoteClientError, RemoteHostConnection, RemoteSubscription, RootId,
    ServerConnectFailure, ServerConnection, ServerDirectorySnapshot, ServerEnrollment,
    ServerPeerId, ServerReadError, TlsTrust, sign_device_enrollment_proof,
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
use tokio::sync::{Mutex, OnceCell, mpsc, oneshot, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

const WORKBENCH_SCOPE: &str = "workbench";
// Strictly exceeds ServerDirectory::DIAL_TIMEOUT (5s) plus initial fast retry so transient drops
// remain visibly Reconnecting instead of flickering straight to Offline on the first dial attempt.
const RECONNECT_GRACE: Duration = Duration::from_secs(12);
const EPHEMERAL_UNAUTHORIZED_COOLDOWN: Duration = Duration::from_secs(15);
// Strictly exceeds Client's 3s inner read-drain timeout so outer teardown does not abort it first.
const REMOTE_APPLICATION_CLOSE_TIMEOUT: Duration = Duration::from_secs(6);

fn dial_backoff(failures: u32) -> Duration {
    match failures {
        0 | 1 => Duration::from_secs(1),
        2 => Duration::from_secs(3),
        3 => Duration::from_secs(6),
        _ => Duration::from_secs(15),
    }
}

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
    /// Transient credential failure (HTTP 401) during built-in enrollment. Suppresses tight
    /// invite-minting loops during the cooldown window, then automatically retries.
    RetryBackoff {
        instance_id: String,
        reason: String,
        retry_after: Instant,
    },
    /// This Desktop's identity was explicitly revoked (HTTP 403) by this specific built-in
    /// server instance. Never auto-mints new join tokens until the server instance changes
    /// or the user explicitly disconnects/re-pairs.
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
    peer_host_roots: StdMutex<BTreeMap<ServerPeerId, RootId>>,
    roots_changed: watch::Sender<u64>,
    reconnect_tx: mpsc::Sender<()>,
    reconnect_rx: StdMutex<Option<mpsc::Receiver<()>>>,
    shutdown: CancellationToken,
    anchors: TaskTracker,
}

fn bump_roots_changed(tx: &watch::Sender<u64>) {
    tx.send_modify(|rev| *rev = rev.wrapping_add(1));
}

fn clear_server_managed_remotes_locked(
    remotes: &StdMutex<BTreeMap<RootId, Registration>>,
    server_epoch: &AtomicU64,
    revoked: &StdMutex<HashSet<RootId>>,
    peer_host_roots: &StdMutex<BTreeMap<ServerPeerId, RootId>>,
    roots_changed: &watch::Sender<u64>,
) {
    // Hold remotes lock while advancing server_epoch and clearing server-managed entries
    // so directory publication (apply_directory_if_current) and dial installation are
    // strictly serialized against rejection/disconnect cleanup.
    let mut roots = remotes.lock().unwrap();
    server_epoch.fetch_add(1, Ordering::AcqRel);
    let before = roots.len();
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
    peer_host_roots.lock().unwrap().clear();
    if roots.len() != before {
        bump_roots_changed(roots_changed);
    }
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
        if revoked.contains(&id) {
            continue;
        }
        let now = Instant::now();
        let reachability = host.reachability();
        let root = roots.entry(id.clone()).or_insert_with(|| Registration {
            name: host.display_name.clone(),
            server_peer: Some(host.peer_id.clone()),
            server_online: host.online,
            update_supported: false,
            last_relay_urls: host.relay_urls.clone(),
            dial_failures: 0,
            next_dial_at: None,
            disconnected: match reachability {
                HostReachability::NativeRouteReady => DisconnectedState::Connecting,
                HostReachability::ControlOnly | HostReachability::Offline => {
                    DisconnectedState::Offline
                }
            },
            last_error: None,
            server_connect_failure: match reachability {
                HostReachability::ControlOnly => Some(ServerConnectFailure::NoNativeRoute),
                HostReachability::Offline | HostReachability::NativeRouteReady => None,
            },
            endpoints: Vec::new(),
            connection: None,
        });
        let peer_changed = root.server_peer.as_ref() != Some(&host.peer_id);
        let route_changed = peer_changed
            || root.last_relay_urls != host.relay_urls
            || (!root.server_online && host.online);
        // Only tear down an active data-plane connection when the remote identity changed
        // (revocation/removal is already handled above). Transient control-plane heartbeat
        // jitter (!host.online) must never kill a healthy QUIC session.
        if peer_changed && let Some(connection) = root.connection.take() {
            connection.stop.cancel();
        }
        root.name.clone_from(&host.display_name);
        root.server_peer = Some(host.peer_id.clone());
        root.server_online = host.online;
        root.update_supported = host.capabilities.iter().any(|cap| cap == "host-update");
        root.last_relay_urls.clone_from(&host.relay_urls);
        if root.connection.is_some() {
            root.dial_failures = 0;
            root.next_dial_at = None;
            root.server_connect_failure = None;
            continue;
        }
        match reachability {
            HostReachability::Offline => {
                root.disconnected = DisconnectedState::Offline;
                root.dial_failures = 0;
                root.next_dial_at = None;
                root.server_connect_failure = None;
                root.last_error = None;
            }
            HostReachability::ControlOnly => {
                // Control-plane heartbeat is live, but the Host has no connected native relay yet.
                // Do not spin on NoNativeRoute dials; clear backoff so we dial immediately once
                // the Host publishes a relay route.
                if !matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until)
                {
                    root.disconnected = DisconnectedState::Offline;
                }
                root.dial_failures = 0;
                root.next_dial_at = None;
                root.server_connect_failure = Some(ServerConnectFailure::NoNativeRoute);
                root.last_error =
                    Some("Host is online on Maka Server, waiting for a native relay route".into());
            }
            HostReachability::NativeRouteReady => {
                if route_changed {
                    root.dial_failures = 0;
                    root.next_dial_at = None;
                    root.server_connect_failure = None;
                    root.last_error = None;
                }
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
    application: Mutex<Option<Client>>,
    fault: StdMutex<Option<oneshot::Sender<RemoteClientError>>>,
    stop: CancellationToken,
}

fn is_fatal_remote_fault(is_authenticated_peer: bool, err: &RemoteClientError) -> bool {
    matches!(
        err,
        RemoteClientError::PeerAccessRevoked | RemoteClientError::LocalAccessBlocked
    ) || (is_authenticated_peer
        && matches!(err, RemoteClientError::Transport(_))
        && !err.is_stream_budget_exhausted())
}

impl RemoteRoot {
    fn fault_from_error(&self, err: RemoteClientError) -> String {
        let message = error(&err);
        if is_fatal_remote_fault(self.calls.is_authenticated_peer(), &err)
            && let Some(tx) = self.fault.lock().unwrap().take()
        {
            let _ = tx.send(err);
        }
        message
    }

    async fn connect_application(self: &Arc<Self>, fleet: &FleetClient) -> Result<Client> {
        let calls = self.calls.clone();
        let peer = calls.is_authenticated_peer();
        let client_instance = calls.client_instance();
        let lifetime = self.stop.clone();
        let root_weak = Arc::downgrade(self);
        let open: maka_host_runtime::application::host::OpenChannel = Arc::new(move || {
            let calls = calls.clone();
            let lifetime = lifetime.clone();
            let root_weak = root_weak.clone();
            Box::pin(async move {
                let result = lifetime
                    .run_until_cancelled(calls.open_channel())
                    .await
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotConnected,
                            "remote Root admission retired",
                        )
                    })?;
                match result {
                    Ok(channel) => Ok(Box::new(channel) as _),
                    Err(err) => {
                        let message = if let Some(root) = root_weak.upgrade() {
                            root.fault_from_error(err)
                        } else {
                            error(err)
                        };
                        Err(std::io::Error::other(message))
                    }
                }
            })
        });
        let host = if peer {
            HostClient::connect_authenticated_peer(open, None).await?
        } else {
            HostClient::connect_on(open, None, Some(client_instance)).await?
        };
        if host.source().state_domain != self.calls.root_id() {
            return Err("remote application admission changed Roots".into());
        }
        // Separate journal ownership keeps workspace and draft state scoped
        // to the selected Root, including across live admissions.
        let path = fleet
            .local
            .0
            .journal
            .path()
            .with_extension(format!("root-{}.sqlite", self.calls.root_id()));
        let journal = super::Journal::open(&path).await?;
        Client::new(host, journal, "receipts".into())
    }

    async fn update(&self, request: update::Request) -> Result<update::Status> {
        self.stop
            .run_until_cancelled(async {
                let channel = self.calls.open_channel().await.map_err(|err| {
                    let disconnected = (matches!(err, RemoteClientError::Transport(_))
                        && !err.is_stream_budget_exhausted())
                        || matches!(err, RemoteClientError::Io(_));
                    let message = self.fault_from_error(err);
                    if disconnected {
                        "Selected Host disconnected".to_owned()
                    } else {
                        message
                    }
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
            .map_err(|err| self.fault_from_error(err))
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
        let (roots_changed, _) = watch::channel(0u64);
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
            peer_host_roots: StdMutex::new(BTreeMap::new()),
            roots_changed,
            reconnect_tx,
            reconnect_rx: StdMutex::new(Some(reconnect_rx)),
            shutdown,
            anchors: TaskTracker::new(),
        }
    }

    pub fn subscribe_roots_changed(&self) -> watch::Receiver<u64> {
        self.roots_changed.subscribe()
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

    /// True when at least one server-managed remote root with an active route is inside its
    /// Reconnecting grace window (excludes WSL and ControlOnly empty-relay hosts).
    pub fn has_reconnecting_server_roots(&self) -> bool {
        let now = Instant::now();
        self.remotes.lock().unwrap().values().any(|root| {
            root.connection.is_none()
                && root.server_peer.is_some()
                && root.server_online
                && !root.last_relay_urls.is_empty()
                && matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until)
        })
    }

    /// Delay until the next Reconnecting remote root's scheduled dial backoff becomes due
    /// (within its grace window), or None if no root has a scheduled retry before grace expires.
    /// Deliberately excludes WSL roots and ControlOnly/unscheduled roots (next_dial_at == None)
    /// so directory refresh failures or empty relay lists never trigger a 200ms HTTP storm.
    pub fn next_reconnecting_delay(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut best: Option<Duration> = None;
        let roots = self.remotes.lock().unwrap();
        for root in roots.values() {
            if root.connection.is_some() {
                continue;
            }
            if let DisconnectedState::Reconnecting { until } = root.disconnected
                && now < until
                && let Some(due) = root.next_dial_at
                && due < until
            {
                let delay = due
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(200));
                best = Some(best.map_or(delay, |cur| cur.min(delay)));
            }
        }
        best
    }

    /// Called when the local Host accepts an authorized inbound connection from peer_id.
    /// Clears dial backoff for the corresponding remote Root (if currently disconnected)
    /// and immediately triggers a directory refresh + dial.
    pub fn note_inbound_peer_connected(&self, peer_id: &str) -> bool {
        if self.shutdown.is_cancelled() {
            return false;
        }
        let mapped_root = self
            .peer_host_roots
            .lock()
            .unwrap()
            .iter()
            .find(|(peer, _)| peer.as_str() == peer_id)
            .map(|(_, root)| root.clone());
        let now = Instant::now();
        let woke = {
            let mut roots = self.remotes.lock().unwrap();
            let target_id = mapped_root.filter(|id| roots.contains_key(id)).or_else(|| {
                roots.iter().find_map(|(id, root)| {
                    root.server_peer
                        .as_ref()
                        .is_some_and(|p| p.as_str() == peer_id)
                        .then(|| id.clone())
                })
            });
            if let Some(root) = target_id.and_then(|id| roots.get_mut(&id))
                && root.connection.is_none()
            {
                root.dial_failures = 0;
                root.next_dial_at = None;
                root.server_connect_failure = None;
                if root.server_online
                    && !root.last_relay_urls.is_empty()
                    && !matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until)
                {
                    root.disconnected = DisconnectedState::Connecting;
                }
                true
            } else {
                false
            }
        };
        if woke {
            bump_roots_changed(&self.roots_changed);
            let _ = self.reconnect_tx.try_send(());
        }
        woke
    }

    /// Prompt all active QUIC peer endpoints, control relay endpoints, and pooled idle endpoints
    /// to refresh routes (e.g. after sleep resume or Wi-Fi change) and immediately re-run
    /// directory sync to recover disconnected peers.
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
        let server = self.active_server().await.ok().flatten().map(|(s, _)| s);
        let mut tasks = tokio::task::JoinSet::new();
        for calls in active_handles {
            tasks.spawn(async move {
                calls.network_change().await;
            });
        }
        if let Some(server) = server {
            tasks.spawn(async move {
                let _ = server.notify_network_change().await;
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
            EphemeralState::Connecting { .. }
            | EphemeralState::RetryBackoff { .. }
            | EphemeralState::Rejected { .. } => {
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
                EphemeralState::Rejected { reason, .. }
                | EphemeralState::RetryBackoff { reason, .. } => Err(reason),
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

    fn reject_ephemeral_if_auth_failed(
        &self,
        instance_id: &str,
        enrollment_id: Uuid,
        err: &ServerReadError,
    ) {
        if err.is_auth_rejected() {
            let reason = format!(
                "This Desktop client is no longer authorized on the built-in Maka Server ({err})"
            );
            self.apply_ephemeral_auth_failure(
                instance_id,
                enrollment_id,
                err.is_unauthorized(),
                reason,
            );
        }
    }

    fn apply_ephemeral_auth_failure(
        &self,
        instance_id: &str,
        enrollment_id: Uuid,
        unauthorized: bool,
        reason: String,
    ) {
        let detached_conn = {
            let mut guard = self.ephemeral_server.lock().unwrap();
            match &*guard {
                EphemeralState::Attached(a)
                    if a.instance_id == instance_id
                        && a.connection.enrollment_id() == enrollment_id =>
                {
                    let old = a.connection.clone();
                    // Fence by enrollment_id so a delayed 401/403 from an earlier enrollment on
                    // the same built-in instance can never tear down a freshly re-enrolled
                    // connection. On 401, enter an immediately-elapsed RetryBackoff instead of
                    // Detached so builtin_attach_state() allows immediate re-enrollment while
                    // active_server() preserves built-in ownership (never falling back to a
                    // persisted external Server). On 403 (explicit device revocation), stay
                    // Rejected for this instance until disconnect_builtin_server() or instance change.
                    if unauthorized {
                        *guard = EphemeralState::RetryBackoff {
                            instance_id: instance_id.to_owned(),
                            reason,
                            retry_after: Instant::now(),
                        };
                    } else {
                        *guard = EphemeralState::Rejected {
                            instance_id: instance_id.to_owned(),
                            reason,
                        };
                    }
                    Some(old)
                }
                _ => None,
            }
        };
        if let Some(old) = detached_conn {
            self.clear_server_managed_remotes();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    old.close_endpoints().await;
                });
            }
        }
    }

    fn clear_server_managed_remotes(&self) {
        clear_server_managed_remotes_locked(
            &self.remotes,
            &self.server_epoch,
            &self.revoked,
            &self.peer_host_roots,
            &self.roots_changed,
        );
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
            EphemeralState::RetryBackoff {
                instance_id: rejected_id,
                reason,
                retry_after,
            } if rejected_id == instance_id && Instant::now() < *retry_after => {
                BuiltinAttachState::Rejected(reason.clone())
            }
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
        let previous = std::mem::replace(
            &mut *self.ephemeral_server.lock().unwrap(),
            EphemeralState::Connecting {
                instance_id: instance_id.clone(),
            },
        );
        if let EphemeralState::Attached(old) = previous {
            old.connection.close_endpoints().await;
        }
        self.clear_server_managed_remotes();
        let identity = self.device_identity().await?;
        let server = match ServerConnection::enroll_ephemeral(&identity, input).await {
            Ok(server) => server,
            Err(err) => {
                let mut guard = self.ephemeral_server.lock().unwrap();
                if matches!(&*guard, EphemeralState::Connecting { instance_id: cur } if cur == &instance_id)
                {
                    if err.is_unauthorized() {
                        *guard = EphemeralState::RetryBackoff {
                            instance_id,
                            reason: format!(
                                "This Desktop client could not authenticate to the built-in Maka Server ({err})"
                            ),
                            retry_after: Instant::now() + EPHEMERAL_UNAUTHORIZED_COOLDOWN,
                        };
                    } else if err.is_auth_rejected() {
                        *guard = EphemeralState::Rejected {
                            instance_id,
                            reason: format!(
                                "This Desktop client is not authorized on the built-in Maka Server ({err})"
                            ),
                        };
                    } else {
                        // Preserve built-in server ownership across transient non-auth errors
                        // (e.g. HTTP 500 / connection reset during re-auth) so active_server()
                        // never falls back to a persisted external Server while built-in mode
                        // is running; retry_after == now lets the next sync retry immediately.
                        *guard = EphemeralState::RetryBackoff {
                            instance_id,
                            reason: format!("Could not reach the built-in Maka Server ({err})"),
                            retry_after: Instant::now(),
                        };
                    }
                }
                drop(guard);
                self.clear_server_managed_remotes();
                return Err(error(err));
            }
        };
        let superseded = {
            let mut guard = self.ephemeral_server.lock().unwrap();
            if matches!(&*guard, EphemeralState::Connecting { instance_id: cur } if cur == &instance_id)
            {
                *guard = EphemeralState::Attached(EphemeralAttachment {
                    instance_id,
                    connection: server,
                });
                None
            } else {
                Some(server)
            }
        };
        if let Some(unused) = superseded {
            unused.close_endpoints().await;
        }
        Ok(())
    }

    pub async fn disconnect_builtin_server(&self) -> Result<()> {
        let _update = self.server_update.lock().await;
        let prev = std::mem::replace(
            &mut *self.ephemeral_server.lock().unwrap(),
            EphemeralState::Detached,
        );
        let had = !matches!(prev, EphemeralState::Detached);
        if let EphemeralState::Attached(ephemeral) = prev {
            ephemeral.connection.close_endpoints().await;
        }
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
            | EphemeralState::RetryBackoff { .. }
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
        let enrollment_id = server.enrollment_id();
        let snapshot = server.snapshot().await.map_err(|err| {
            if is_builtin {
                self.reject_ephemeral_if_auth_failed(&instance_id, enrollment_id, &err);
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
        let enrollment_id = server.enrollment_id();
        server
            .revoke_host(root_id, purge_mirror)
            .await
            .map_err(|err| {
                if is_builtin {
                    self.reject_ephemeral_if_auth_failed(&instance_id, enrollment_id, &err);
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
        let enrollment_id = server.enrollment_id();
        server.revoke_device(peer_id).await.map_err(|err| {
            if is_builtin {
                self.reject_ephemeral_if_auth_failed(&instance_id, enrollment_id, &err);
            }
            error(err)
        })
    }

    pub async fn mirror(&self, request: MirrorRequest) -> Result<Value> {
        let (server, instance_id) = self
            .active_server()
            .await?
            .ok_or("Maka Server is not configured")?;
        let enrollment_id = server.enrollment_id();
        server.mirror(request).await.map_err(|err| {
            if let Some(id) = instance_id.as_deref() {
                self.reject_ephemeral_if_auth_failed(id, enrollment_id, &err);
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
        let enrollment_id = server.enrollment_id();
        let Some(directory_result) = self.shutdown.run_until_cancelled(server.directory()).await
        else {
            return Ok(());
        };
        let directory = match directory_result {
            Ok(directory) => Arc::new(directory),
            Err(err) => {
                if let Some(id) = instance_id.as_deref() {
                    self.reject_ephemeral_if_auth_failed(id, enrollment_id, &err);
                } else if err.is_auth_rejected() {
                    server.clear_relay_grants().await;
                }
                return Err(error(err));
            }
        };
        let revoked_set: HashSet<RootId> = directory.revoked.iter().cloned().collect();
        if self.server_epoch.load(Ordering::Acquire) == expected_epoch {
            *self.peer_host_roots.lock().unwrap() = directory.device_host_roots().clone();
        }
        let to_dial = self.apply_directory_snapshot(
            expected_epoch,
            &self.local.source().state_domain,
            &directory.hosts,
            &revoked_set,
        )?;
        bump_roots_changed(&self.roots_changed);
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
                            let backoff = dial_backoff(root.dial_failures);
                            root.next_dial_at = Some(now + backoff);
                            let in_grace = !is_revoked
                                && matches!(root.disconnected, DisconnectedState::Reconnecting { until } if now < until);
                            if !in_grace {
                                root.disconnected = DisconnectedState::Offline;
                            }
                            bump_roots_changed(&self.roots_changed);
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
        let (fault_tx, mut fault_rx) = oneshot::channel();
        let root = Arc::new(RemoteRoot {
            server_scope: server_fence.map(|(_, _, scope)| scope),
            session,
            calls: connection.call_handle(),
            application: Mutex::new(None),
            fault: StdMutex::new(Some(fault_tx)),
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
        bump_roots_changed(&self.roots_changed);
        let registry = Arc::downgrade(&self.remotes);
        let reconnect_tx = self.reconnect_tx.clone();
        let roots_changed = self.roots_changed.clone();
        self.anchors.spawn(async move {
            let (disconnected, faulted) = tokio::select! {
                biased;
                () = stop.cancelled() => (None, false),
                result = connection.disconnected() => (Some(result), false),
                Ok(err) = &mut fault_rx => (Some(Err(err)), true),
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
                    bump_roots_changed(&roots_changed);
                }
            }
            if should_reconnect {
                let _ = reconnect_tx.try_send(());
            }
            stop.cancel();
            let application = root.application.lock().await.take();
            if let Some(application) = application {
                match tokio::time::timeout(REMOTE_APPLICATION_CLOSE_TIMEOUT, application.close())
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        eprintln!("Close application on remote Root {root_id}: {error}")
                    }
                    Err(error) => eprintln!("Close application on remote Root {root_id}: {error}"),
                }
            }
            let cleanup = match disconnected {
                Some(result) => {
                    if faulted {
                        connection.abort();
                    }
                    result.map_err(error)
                }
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
        let ephemeral_conn = match std::mem::replace(
            &mut *self.ephemeral_server.lock().unwrap(),
            EphemeralState::Detached,
        ) {
            EphemeralState::Attached(ephemeral) => Some(ephemeral.connection),
            _ => None,
        };
        let external_conn = self
            .server
            .get()
            .and_then(|cell| cell.lock().unwrap().take())
            .map(|ext| ext.connection);
        {
            let mut remotes = self.remotes.lock().unwrap();
            self.shutdown.cancel();
            remotes.clear();
            self.anchors.close();
        }
        if let Some(conn) = ephemeral_conn {
            conn.close_endpoints().await;
        }
        if let Some(conn) = external_conn {
            conn.close_endpoints().await;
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
        let application = async {
            let mut slot = root.application.lock().await;
            if let Some(existing) = slot.as_ref() {
                if existing.is_alive().await {
                    return Ok(existing.clone());
                }
                if let Some(stale) = slot.take() {
                    let stop = root.stop.clone();
                    fleet.anchors.spawn(async move {
                        tokio::select! {
                            biased;
                            _ = stale.retire() => {}
                            () = stop.cancelled() => {
                                let _ = tokio::time::timeout(
                                    REMOTE_APPLICATION_CLOSE_TIMEOUT,
                                    stale.close(),
                                )
                                .await;
                            }
                        }
                    });
                }
            }
            let client = root.connect_application(fleet).await?;
            *slot = Some(client.clone());
            Ok(client)
        };
        root.stop
            .run_until_cancelled(application)
            .await
            .ok_or_else(|| format!("Root '{}' is disconnected", root.calls.root_id()))?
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Journal;
    use futures_util::{SinkExt, StreamExt};
    use maka_host_runtime::{
        application::{
            host::{
                VERSION,
                protocol::{Connected, Opening, Request, Response, SessionControl},
            },
            transport::{
                Catalogue,
                wire::{self, Reply},
            },
        },
        ipc::LocalListener,
    };
    use maka_plugin_core::{
        composition::InstanceId, deployment::DeploymentRef, operation::receipt_reader_contract,
    };
    use std::sync::atomic::AtomicUsize;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_tungstenite::tungstenite::Message;

    fn test_connected(root_id: &str, epoch: Uuid, session: Uuid) -> Connected {
        let provider: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let consumer: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let events_contract: maka_plugin_core::contract::Contract = serde_json::from_value(json!({
            "name": "maka.test.Events",
            "version": 1,
            "transport": "remote",
            "interface": {
                "kind": "service",
                "methods": {
                    "ping": {
                        "mode": "query",
                        "input": { "type": "object" },
                        "output": { "type": "object" },
                        "resources": {}
                    },
                    "write": {
                        "mode": "mutation",
                        "input": { "type": "object" },
                        "output": { "type": "object" },
                        "resources": {}
                    }
                }
            }
        }))
        .unwrap();
        let catalogue: Catalogue = serde_json::from_value(json!({
            "endpoints": {
                "receipts": {
                    "provider": provider,
                    "export": "Receipts",
                    "contract": receipt_reader_contract(),
                    "registration_epoch": Uuid::new_v4(),
                },
                "events": {
                    "provider": provider,
                    "export": "Events",
                    "contract": events_contract,
                    "registration_epoch": Uuid::new_v4(),
                }
            }
        }))
        .unwrap();
        Connected {
            version: VERSION,
            update_supported: false,
            epoch,
            session,
            source: DeploymentRef {
                state_domain: root_id.to_owned(),
                deployment: Uuid::new_v4(),
                revision: 1,
            },
            consumers: BTreeMap::from([
                ("receipts".into(), consumer.clone()),
                ("events".into(), consumer),
            ]),
            catalogue,
            ui: None,
        }
    }

    async fn bridge_ws(tcp: tokio::net::TcpStream) -> tokio::io::DuplexStream {
        let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let (mut ws_tx, mut ws_rx) = ws.split();
        let (app_io, bridge_io) = tokio::io::duplex(65536);
        let (mut bridge_r, mut bridge_w) = tokio::io::split(bridge_io);
        tokio::spawn(async move {
            while let Some(Ok(msg)) = ws_rx.next().await {
                match msg {
                    Message::Binary(bytes) => {
                        if bridge_w.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            let _ = bridge_w.shutdown().await;
        });
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            loop {
                match bridge_r.read(&mut buf).await {
                    Ok(0) | Err(_) => {
                        let _ = ws_tx.close().await;
                        break;
                    }
                    Ok(n) => {
                        if ws_tx
                            .send(Message::Binary(buf[..n].to_vec().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        app_io
    }

    async fn make_local_fleet(dir: &std::path::Path) -> (FleetClient, tokio::task::JoinHandle<()>) {
        let socket = crate::test_local_socket(dir, "local-host");
        let mut listener = LocalListener::bind(&socket).unwrap();
        let epoch = Uuid::new_v4();
        let session = Uuid::new_v4();
        let connected = test_connected(&"1".repeat(64), epoch, session);
        let server = tokio::spawn(async move {
            let mut anchor = wire::Reader::new(listener.accept().await.unwrap());
            let _opening: Opening = anchor.read().await.unwrap();
            wire::write(&mut anchor.inner, &Response::Connected(connected))
                .await
                .unwrap();
            let _ = anchor.read::<SessionControl>().await;
            let _ = wire::write(&mut anchor.inner, &Response::Closed).await;
        });
        let host = HostClient::connect(&socket, Some(epoch)).await.unwrap();
        let journal = Journal::open(&dir.join("journal.sqlite")).await.unwrap();
        let local = Client::new(host, journal, "receipts".into()).unwrap();
        (FleetClient::new(local), server)
    }

    #[tokio::test]
    async fn remote_root_application_rebuilds_after_lost_host_session() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (fleet, local_server) = make_local_fleet(dir.path()).await;

        let remote_root_id = "2".repeat(64);
        let remote_id: RootId = remote_root_id.parse().unwrap();
        let remote_epoch = Uuid::new_v4();
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();

        let connect_count = Arc::new(AtomicUsize::new(0));
        let server_connect_count = connect_count.clone();
        let server_root_id = remote_root_id.clone();
        let remote_server = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = ws_listener.accept().await else {
                    break;
                };
                let count = server_connect_count.clone();
                let root_id = server_root_id.clone();
                tokio::spawn(async move {
                    let mut stream = wire::Reader::new(bridge_ws(tcp).await);
                    let Ok(opening) = stream.read::<Opening>().await else {
                        return;
                    };
                    match opening.request {
                        Request::FinalizeAccessForRoot { .. } => {
                            let _ =
                                wire::write(&mut stream.inner, &Response::Finalized(Ok(()))).await;
                        }
                        Request::Connect => {
                            let nth = count.fetch_add(1, Ordering::AcqRel);
                            let session = Uuid::new_v4();
                            let connected = test_connected(&root_id, remote_epoch, session);
                            let _ = wire::write(&mut stream.inner, &Response::Connected(connected))
                                .await;
                            // 0 = RemoteHostConnection anchor, 1 = first application (drops on Refresh),
                            // 2 = rebuilt application (healthy).
                            if nth == 1 {
                                let _ = stream.read::<SessionControl>().await;
                                // Drop without replying to force HostClient into Phase::Lost.
                                return;
                            }
                            if let Ok(SessionControl::Close) = stream.read::<SessionControl>().await
                            {
                                let _ = wire::write(&mut stream.inner, &Response::Closed).await;
                            }
                        }
                        Request::Call { .. } => {
                            let _ = wire::write(&mut stream.inner, &Response::Accepted).await;
                            let _open: Value = stream.read().await.unwrap();
                            let _desc: Value = stream.read().await.unwrap();
                            let _ = wire::write(&mut stream.inner, &Reply::Ready).await;
                            let _ = wire::write(
                                &mut stream.inner,
                                &Reply::Finished {
                                    result: Ok(json!({ "recovered": true })),
                                    cleanup: Ok(()),
                                },
                            )
                            .await;
                        }
                        _ => {}
                    }
                });
            }
        });

        fleet
            .connect_websocket(WebSocketRoot {
                root_id: remote_id.clone(),
                name: Some("remote-box".into()),
                endpoint: format!("ws://{ws_addr}"),
                bearer: "test-bearer".into(),
                client_instance: None,
            })
            .await
            .unwrap();

        let app1 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(app1.is_alive().await);

        // Force app1's HostClient into Phase::Lost while outer RemoteHostConnection stays alive.
        assert!(app1.refresh().await.is_err());
        assert!(!app1.is_alive().await);

        // RemoteRoot.application() must evict the dead Client and rebuild a working one.
        let app2 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(!app1.same_admission(&app2));
        assert!(app2.is_alive().await);
        let value = app2.query("events", "ping", json!({})).await.unwrap();
        assert_eq!(value, json!({ "recovered": true }));

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        remote_server.abort();
        local_server.await.unwrap();
    }

    async fn install_direct_peer_remote(
        fleet: &FleetClient,
        remote_id: &RootId,
        server_endpoint: &maka_remote_transport::PeerEndpoint,
        server_id: &DeviceIdentity,
        server_managed: bool,
    ) -> Arc<maka_remote_transport::PeerEndpoint> {
        let client_id = DeviceIdentity::generate().unwrap();
        let client_endpoint = Arc::new(
            maka_remote_transport::PeerEndpoint::bind_direct(&client_id, vec![])
                .await
                .unwrap(),
        );
        let addrs: Vec<_> = server_endpoint.addr().ip_addrs().copied().collect();
        let peer_conn = client_endpoint
            .connect_direct(&server_id.public_key(), addrs)
            .await
            .unwrap();
        let remote_conn = RemoteHostConnection::connect_peer(
            client_endpoint.clone(),
            peer_conn,
            remote_id.as_str(),
            client_id.public_key().to_string().into(),
        )
        .await
        .unwrap();
        fleet
            .install_remote(
                remote_id.clone(),
                Some("peer-host".into()),
                remote_conn,
                None,
            )
            .unwrap();
        if server_managed {
            let mut remotes = fleet.remotes.lock().unwrap();
            let reg = remotes.get_mut(remote_id).unwrap();
            reg.server_peer =
                Some(serde_json::from_value(json!(server_id.public_key().to_string())).unwrap());
        }
        client_endpoint
    }

    #[tokio::test]
    async fn stream_budget_exhausted_does_not_abort_healthy_peer_remote_root() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let mut reconnect_rx = fleet.take_reconnect_rx().unwrap();

        let remote_root_id = "3".repeat(64);
        let remote_id: RootId = remote_root_id.parse().unwrap();
        let remote_epoch = Uuid::new_v4();
        let server_id = DeviceIdentity::generate().unwrap();
        let server_ep = Arc::new(
            maka_remote_transport::PeerEndpoint::bind_direct(
                &server_id,
                vec![maka_remote_transport::HOST_ALPN.to_vec()],
            )
            .await
            .unwrap(),
        );
        let accept_ep = server_ep.clone();
        let server_root_id = remote_root_id.clone();
        let server_task = tokio::spawn(async move {
            let conn = accept_ep.accept().await.unwrap().await.unwrap();
            loop {
                let Ok((send, recv)) = conn.accept_bi().await else {
                    break;
                };
                let root_id = server_root_id.clone();
                tokio::spawn(async move {
                    let mut stream = wire::Reader::new(tokio::io::join(recv, send));
                    let Ok(opening) = stream.read::<Opening>().await else {
                        return;
                    };
                    match opening.request {
                        Request::Connect => {
                            let connected = test_connected(&root_id, remote_epoch, Uuid::new_v4());
                            let _ = wire::write(&mut stream.inner, &Response::Connected(connected))
                                .await;
                            if let Ok(SessionControl::Close) = stream.read::<SessionControl>().await
                            {
                                let _ = wire::write(&mut stream.inner, &Response::Closed).await;
                            }
                        }
                        Request::Call { .. } => {
                            let _ = wire::write(&mut stream.inner, &Response::Accepted).await;
                            let _open: Value = stream.read().await.unwrap();
                            let _desc: Value = stream.read().await.unwrap();
                            let _ = wire::write(&mut stream.inner, &Reply::Ready).await;
                            let _ = wire::write(
                                &mut stream.inner,
                                &Reply::Finished {
                                    result: Ok(json!({ "still_healthy": true })),
                                    cleanup: Ok(()),
                                },
                            )
                            .await;
                        }
                        _ => {}
                    }
                });
            }
        });

        let client_ep =
            install_direct_peer_remote(&fleet, &remote_id, &server_ep, &server_id, true).await;

        let app = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(app.is_alive().await);

        let remote_root = fleet
            .remotes
            .lock()
            .unwrap()
            .get(&remote_id)
            .unwrap()
            .connection
            .clone()
            .unwrap();
        assert!(remote_root.calls.is_authenticated_peer());

        // Route StreamBudgetExhausted through real fault_from_error classification:
        // it must NOT abort the healthy peer connection or trigger reconnect.
        let msg = remote_root.fault_from_error(RemoteClientError::Transport(Box::new(
            maka_remote_client::StreamBudgetExhausted {
                timeout: Duration::from_secs(15),
            },
        )));
        assert!(msg.contains("stream budget"), "{msg}");

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            matches!(
                reconnect_rx.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ),
            "StreamBudgetExhausted must not trigger root teardown/reconnect"
        );
        assert!(
            fleet.root(&remote_id).is_ok(),
            "healthy peer Root must stay connected after StreamBudgetExhausted"
        );
        let value = app.query("events", "ping", json!({})).await.unwrap();
        assert_eq!(value, json!({ "still_healthy": true }));

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        client_ep.close().await;
        server_ep.close().await;
        server_task.abort();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn peer_fatal_transport_fault_disconnects_and_triggers_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let mut reconnect_rx = fleet.take_reconnect_rx().unwrap();

        let remote_root_id = "4".repeat(64);
        let remote_id: RootId = remote_root_id.parse().unwrap();
        let remote_epoch = Uuid::new_v4();
        let server_id = DeviceIdentity::generate().unwrap();
        let server_ep = Arc::new(
            maka_remote_transport::PeerEndpoint::bind_direct(
                &server_id,
                vec![maka_remote_transport::HOST_ALPN.to_vec()],
            )
            .await
            .unwrap(),
        );
        let accept_ep = server_ep.clone();
        let server_root_id = remote_root_id.clone();
        let server_closed = Arc::new(tokio::sync::Notify::new());
        let notify_server_closed = server_closed.clone();
        let server_task = tokio::spawn(async move {
            let conn = accept_ep.accept().await.unwrap().await.unwrap();
            let close_watch = conn.clone();
            tokio::spawn(async move {
                let _ = close_watch.closed().await;
                notify_server_closed.notify_one();
            });
            loop {
                let Ok((send, recv)) = conn.accept_bi().await else {
                    break;
                };
                let root_id = server_root_id.clone();
                tokio::spawn(async move {
                    let mut stream = wire::Reader::new(tokio::io::join(recv, send));
                    let Ok(opening) = stream.read::<Opening>().await else {
                        return;
                    };
                    if matches!(opening.request, Request::Connect) {
                        let connected = test_connected(&root_id, remote_epoch, Uuid::new_v4());
                        let _ =
                            wire::write(&mut stream.inner, &Response::Connected(connected)).await;
                        let _ = stream.read::<SessionControl>().await;
                    }
                });
            }
        });

        let client_ep =
            install_direct_peer_remote(&fleet, &remote_id, &server_ep, &server_id, true).await;

        let app = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(app.is_alive().await);

        // Route a genuine peer connection transport failure through fault_from_error.
        let remote_root = fleet
            .remotes
            .lock()
            .unwrap()
            .get(&remote_id)
            .unwrap()
            .connection
            .clone()
            .unwrap();
        assert!(remote_root.calls.is_authenticated_peer());
        let _ = remote_root.fault_from_error(RemoteClientError::Transport(Box::new(
            std::io::Error::new(std::io::ErrorKind::ConnectionReset, "peer connection lost"),
        )));

        tokio::time::timeout(Duration::from_secs(3), reconnect_rx.recv())
            .await
            .expect("fatal peer transport fault must wake reconnect watcher")
            .expect("reconnect channel must stay open");
        tokio::time::timeout(Duration::from_secs(3), server_closed.notified())
            .await
            .expect("fatal peer fault must abort the underlying QUIC PeerConnection");

        assert!(
            fleet.root(&remote_id).is_err(),
            "faulted remote Root must be detached from active connections"
        );
        let info = fleet
            .roots()
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.root_id == remote_id)
            .expect("remote Root info present");
        assert!(!info.connected);
        assert_eq!(info.state, RootConnectionState::Reconnecting);
        assert!(
            info.last_error
                .as_deref()
                .is_some_and(|msg| msg.contains("peer connection lost")),
            "expected transport fault diagnostic, got {:?}",
            info.last_error
        );

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        client_ep.close().await;
        server_ep.close().await;
        server_task.abort();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn rebuilding_application_preserves_inflight_mutation_on_retiring_client() {
        use maka_plugin_core::operation::{RecoveryContract, RecoveryProtocol, RecoveryRef};
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (fleet, local_server) = make_local_fleet(dir.path()).await;

        let remote_root_id = "5".repeat(64);
        let remote_id: RootId = remote_root_id.parse().unwrap();
        let remote_epoch = Uuid::new_v4();
        let server_id = DeviceIdentity::generate().unwrap();
        let server_ep = Arc::new(
            maka_remote_transport::PeerEndpoint::bind_direct(
                &server_id,
                vec![maka_remote_transport::HOST_ALPN.to_vec()],
            )
            .await
            .unwrap(),
        );
        let accept_ep = server_ep.clone();
        let server_root_id = remote_root_id.clone();

        let confirmed_on_host = Arc::new(tokio::sync::Notify::new());
        let release_mutation = Arc::new(tokio::sync::Notify::new());
        let cancel_observed = Arc::new(AtomicBool::new(false));
        let server_confirmed = confirmed_on_host.clone();
        let server_release = release_mutation.clone();
        let server_cancel_observed = cancel_observed.clone();

        let connect_count = Arc::new(AtomicUsize::new(0));
        let sessions = Arc::new(StdMutex::new(BTreeMap::<
            Uuid,
            (DeploymentRef, InstanceId, String, RecoveryContract),
        >::new()));
        let server_task = tokio::spawn(async move {
            let conn = accept_ep.accept().await.unwrap().await.unwrap();
            loop {
                let Ok((send, recv)) = conn.accept_bi().await else {
                    break;
                };
                let root_id = server_root_id.clone();
                let count = connect_count.clone();
                let sessions = sessions.clone();
                let confirmed = server_confirmed.clone();
                let release = server_release.clone();
                let cancel_flag = server_cancel_observed.clone();
                tokio::spawn(async move {
                    let mut stream = wire::Reader::new(tokio::io::join(recv, send));
                    let Ok(opening) = stream.read::<Opening>().await else {
                        return;
                    };
                    match opening.request {
                        Request::Connect => {
                            let _ = count.fetch_add(1, Ordering::AcqRel);
                            let session = Uuid::new_v4();
                            let connected = test_connected(&root_id, remote_epoch, session);
                            let desc = connected.catalogue.describe("events").unwrap();
                            let contract =
                                RecoveryContract::for_method(&desc.contract, "write").unwrap();
                            sessions.lock().unwrap().insert(
                                session,
                                (
                                    connected.source.clone(),
                                    desc.provider.clone(),
                                    desc.export.clone(),
                                    contract,
                                ),
                            );
                            let _ = wire::write(&mut stream.inner, &Response::Connected(connected))
                                .await;
                            if let Ok(SessionControl::Close) = stream.read::<SessionControl>().await
                            {
                                let _ = wire::write(&mut stream.inner, &Response::Closed).await;
                            }
                        }
                        Request::Call { session } => {
                            let (source, namespace, export, contract) =
                                sessions.lock().unwrap().get(&session).cloned().unwrap();
                            let _ = wire::write(&mut stream.inner, &Response::Accepted).await;
                            let open: Value = stream.read().await.unwrap();
                            let _desc: Value = stream.read().await.unwrap();
                            let _ = wire::write(&mut stream.inner, &Reply::Ready).await;
                            let method = open["method"].as_str().unwrap().to_owned();
                            if method == "write" {
                                let operation: Uuid =
                                    serde_json::from_value(open["source"]["request"].clone())
                                        .unwrap();
                                let reference = RecoveryRef {
                                    source,
                                    namespace,
                                    export,
                                    method: "write".into(),
                                    fingerprint: format!("sha256-{}", "a".repeat(64)),
                                    contract,
                                    recovery: RecoveryProtocol::JournalV1,
                                    operation,
                                };
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Prepared {
                                        reference: Box::new(reference.clone()),
                                    },
                                )
                                .await;
                                let confirm: Value = stream.read().await.unwrap();
                                assert_eq!(confirm["kind"], "confirm");
                                confirmed.notify_one();

                                // Ensure stale eviction does NOT send Control::Cancel before completion.
                                tokio::select! {
                                    _ = release.notified() => {}
                                    frame = stream.read::<Value>() => {
                                        if frame.is_ok_and(|v| v["kind"] == "cancel") {
                                            cancel_flag.store(true, Ordering::Release);
                                        }
                                        return;
                                    }
                                }
                                let reply = OperationReply {
                                    reference,
                                    receipt: Receipt::Recorded {
                                        outcome: OperationOutcome::Returned {
                                            result: OperationResult::Success {
                                                value: json!({ "committed": true }),
                                            },
                                        },
                                        cleanup: OperationCleanup::Confirmed,
                                    },
                                };
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Mutation {
                                        reply: Box::new(reply),
                                        cleanup: Ok(()),
                                    },
                                )
                                .await;
                            } else {
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Finished {
                                        result: Ok(json!({ "fresh_app": true })),
                                        cleanup: Ok(()),
                                    },
                                )
                                .await;
                            }
                        }
                        _ => {}
                    }
                });
            }
        });

        let client_ep =
            install_direct_peer_remote(&fleet, &remote_id, &server_ep, &server_id, false).await;

        let app1 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        let mutation = app1
            .mutation(
                Uuid::new_v4(),
                "events",
                "write",
                json!({}),
                Attachments::new(),
                None,
                json!({}),
            )
            .await
            .unwrap();
        mutation.prepare().await.unwrap();

        let confirm_task = tokio::spawn(async move { mutation.confirm().await });
        tokio::time::timeout(Duration::from_secs(3), confirmed_on_host.notified())
            .await
            .expect("mutation confirm must reach Host");

        // Start graceful retire() on app1: opening_stop cancels (so is_alive() becomes false),
        // while the accepted mutation must stay untouched until it settles.
        let retiring_app1 = app1.clone();
        let retire_task = tokio::spawn(async move { retiring_app1.retire().await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!app1.is_alive().await);

        // Next application() must rebuild a fresh app2 and retire (NOT force-close) app1.
        let app2 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(!app1.same_admission(&app2));
        assert!(app2.is_alive().await);

        // Give any background eviction task time to run; mutation must NOT be cancelled.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !cancel_observed.load(Ordering::Acquire),
            "rebuilding application() must not cancel an in-flight mutation on the retiring client"
        );

        // Release Host completion: app1's mutation finishes cleanly with its receipt.
        release_mutation.notify_one();
        let reply = tokio::time::timeout(Duration::from_secs(3), confirm_task)
            .await
            .expect("in-flight mutation must settle")
            .unwrap()
            .expect("in-flight mutation must succeed without cancellation");
        assert_eq!(
            mutation_output(reply).unwrap(),
            json!({ "committed": true })
        );
        tokio::time::timeout(Duration::from_secs(3), retire_task)
            .await
            .expect("app1 retire must finish once mutation settles")
            .unwrap()
            .unwrap();

        let val = app2.query("events", "ping", json!({})).await.unwrap();
        assert_eq!(val, json!({ "fresh_app": true }));

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        client_ep.close().await;
        server_ep.close().await;
        server_task.abort();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn remote_root_application_rebuilds_when_only_application_anchor_drops() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (fleet, local_server) = make_local_fleet(dir.path()).await;

        let remote_root_id = "6".repeat(64);
        let remote_id: RootId = remote_root_id.parse().unwrap();
        let remote_epoch = Uuid::new_v4();
        let server_id = DeviceIdentity::generate().unwrap();
        let server_ep = Arc::new(
            maka_remote_transport::PeerEndpoint::bind_direct(
                &server_id,
                vec![maka_remote_transport::HOST_ALPN.to_vec()],
            )
            .await
            .unwrap(),
        );
        let accept_ep = server_ep.clone();
        let server_root_id = remote_root_id.clone();

        let drop_app1_anchor = Arc::new(tokio::sync::Notify::new());
        let server_drop_app1 = drop_app1_anchor.clone();
        let connect_count = Arc::new(AtomicUsize::new(0));
        let call_count = Arc::new(AtomicUsize::new(0));
        let server_task = tokio::spawn(async move {
            let conn = accept_ep.accept().await.unwrap().await.unwrap();
            loop {
                let Ok((send, recv)) = conn.accept_bi().await else {
                    break;
                };
                let root_id = server_root_id.clone();
                let count = connect_count.clone();
                let calls = call_count.clone();
                let drop_app1 = server_drop_app1.clone();
                tokio::spawn(async move {
                    let mut stream = wire::Reader::new(tokio::io::join(recv, send));
                    let Ok(opening) = stream.read::<Opening>().await else {
                        return;
                    };
                    match opening.request {
                        Request::Connect => {
                            let nth = count.fetch_add(1, Ordering::AcqRel);
                            let connected = test_connected(&root_id, remote_epoch, Uuid::new_v4());
                            let _ = wire::write(&mut stream.inner, &Response::Connected(connected))
                                .await;
                            // 0 = RemoteHostConnection anchor (stays alive),
                            // 1 = app1 anchor (dropped on signal while outer link stays alive),
                            // 2 = rebuilt app2 anchor (stays alive).
                            if nth == 1 {
                                drop_app1.notified().await;
                                let _ = stream.inner.get_mut().shutdown().await;
                                return;
                            }
                            if let Ok(SessionControl::Close) = stream.read::<SessionControl>().await
                            {
                                let _ = wire::write(&mut stream.inner, &Response::Closed).await;
                            }
                        }
                        Request::Call { .. } => {
                            let n = calls.fetch_add(1, Ordering::AcqRel);
                            let _ = wire::write(&mut stream.inner, &Response::Accepted).await;
                            let _open: Value = stream.read().await.unwrap();
                            let _desc: Value = stream.read().await.unwrap();
                            let _ = wire::write(&mut stream.inner, &Reply::Ready).await;
                            if n == 0 {
                                // First call on app2 returns a normal business rejection.
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Aborted {
                                        reason: "business denied".into(),
                                        cleanup: Ok(()),
                                    },
                                )
                                .await;
                            } else {
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Finished {
                                        result: Ok(json!({ "rebuilt": true })),
                                        cleanup: Ok(()),
                                    },
                                )
                                .await;
                            }
                        }
                        _ => {}
                    }
                });
            }
        });

        let client_ep =
            install_direct_peer_remote(&fleet, &remote_id, &server_ep, &server_id, false).await;

        let app1 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(app1.is_alive().await);

        // Independently drop ONLY app1's anchor stream without calling refresh() and
        // without touching the outer RemoteHostConnection anchor.
        drop_app1_anchor.notify_one();
        let became_dead = tokio::time::timeout(Duration::from_secs(2), async {
            while app1.is_alive().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            became_dead.is_ok(),
            "is_alive() must detect an independently closed application anchor"
        );

        let app2 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(!app1.same_admission(&app2));
        assert!(app2.is_alive().await);

        // Normal business rejection must NOT mark app2 dead or trigger spurious rebuild.
        let err = app2
            .query("events", "ping", json!({}))
            .await
            .expect_err("expected business rejection");
        assert!(err.contains("business denied"), "{err}");
        assert!(app2.is_alive().await);
        let app2_again = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(app2.same_admission(&app2_again));

        let val = app2.query("events", "ping", json!({})).await.unwrap();
        assert_eq!(val, json!({ "rebuilt": true }));

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        client_ep.close().await;
        server_ep.close().await;
        server_task.abort();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn rebuilding_application_preserves_inflight_mutation_on_ui_child_client() {
        use maka_host_runtime::application::host::protocol::UiConnection;
        use maka_plugin_core::operation::{RecoveryContract, RecoveryProtocol, RecoveryRef};
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (fleet, local_server) = make_local_fleet(dir.path()).await;

        let remote_root_id = "7".repeat(64);
        let remote_id: RootId = remote_root_id.parse().unwrap();
        let remote_epoch = Uuid::new_v4();
        let ui_instance: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let server_id = DeviceIdentity::generate().unwrap();
        let server_ep = Arc::new(
            maka_remote_transport::PeerEndpoint::bind_direct(
                &server_id,
                vec![maka_remote_transport::HOST_ALPN.to_vec()],
            )
            .await
            .unwrap(),
        );
        let accept_ep = server_ep.clone();
        let server_root_id = remote_root_id.clone();

        let confirmed_on_host = Arc::new(tokio::sync::Notify::new());
        let release_mutation = Arc::new(tokio::sync::Notify::new());
        let cancel_observed = Arc::new(AtomicBool::new(false));
        let server_confirmed = confirmed_on_host.clone();
        let server_release = release_mutation.clone();
        let server_cancel_observed = cancel_observed.clone();

        let sessions = Arc::new(StdMutex::new(BTreeMap::<
            Uuid,
            (DeploymentRef, InstanceId, String, RecoveryContract),
        >::new()));
        let server_task = tokio::spawn(async move {
            let conn = accept_ep.accept().await.unwrap().await.unwrap();
            loop {
                let Ok((send, recv)) = conn.accept_bi().await else {
                    break;
                };
                let root_id = server_root_id.clone();
                let sessions = sessions.clone();
                let confirmed = server_confirmed.clone();
                let release = server_release.clone();
                let cancel_flag = server_cancel_observed.clone();
                tokio::spawn(async move {
                    let mut stream = wire::Reader::new(tokio::io::join(recv, send));
                    let Ok(opening) = stream.read::<Opening>().await else {
                        return;
                    };
                    match opening.request {
                        Request::Connect => {
                            let session = Uuid::new_v4();
                            let connected = test_connected(&root_id, remote_epoch, session);
                            let desc = connected.catalogue.describe("events").unwrap();
                            let contract =
                                RecoveryContract::for_method(&desc.contract, "write").unwrap();
                            sessions.lock().unwrap().insert(
                                session,
                                (
                                    connected.source.clone(),
                                    desc.provider.clone(),
                                    desc.export.clone(),
                                    contract,
                                ),
                            );
                            let _ = wire::write(&mut stream.inner, &Response::Connected(connected))
                                .await;
                            if let Ok(SessionControl::Close) = stream.read::<SessionControl>().await
                            {
                                let _ = wire::write(&mut stream.inner, &Response::Closed).await;
                            }
                        }
                        Request::ConnectUi {
                            source, instance, ..
                        } => {
                            let session = Uuid::new_v4();
                            let mut connected = test_connected(&root_id, remote_epoch, session);
                            connected.source = source;
                            connected.ui = Some(UiConnection {
                                instance,
                                imports: BTreeMap::from([("events".into(), vec!["events".into()])]),
                            });
                            let desc = connected.catalogue.describe("events").unwrap();
                            let contract =
                                RecoveryContract::for_method(&desc.contract, "write").unwrap();
                            sessions.lock().unwrap().insert(
                                session,
                                (
                                    connected.source.clone(),
                                    desc.provider.clone(),
                                    desc.export.clone(),
                                    contract,
                                ),
                            );
                            let _ = wire::write(&mut stream.inner, &Response::Connected(connected))
                                .await;
                            if let Ok(SessionControl::Close) = stream.read::<SessionControl>().await
                            {
                                let _ = wire::write(&mut stream.inner, &Response::Closed).await;
                            }
                        }
                        Request::Call { session } => {
                            let (source, namespace, export, contract) =
                                sessions.lock().unwrap().get(&session).cloned().unwrap();
                            let _ = wire::write(&mut stream.inner, &Response::Accepted).await;
                            let open: Value = stream.read().await.unwrap();
                            let _desc: Value = stream.read().await.unwrap();
                            let _ = wire::write(&mut stream.inner, &Reply::Ready).await;
                            let method = open["method"].as_str().unwrap().to_owned();
                            if method == "write" {
                                let operation: Uuid =
                                    serde_json::from_value(open["source"]["request"].clone())
                                        .unwrap();
                                let reference = RecoveryRef {
                                    source,
                                    namespace,
                                    export,
                                    method: "write".into(),
                                    fingerprint: format!("sha256-{}", "b".repeat(64)),
                                    contract,
                                    recovery: RecoveryProtocol::JournalV1,
                                    operation,
                                };
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Prepared {
                                        reference: Box::new(reference.clone()),
                                    },
                                )
                                .await;
                                let confirm: Value = stream.read().await.unwrap();
                                assert_eq!(confirm["kind"], "confirm");
                                confirmed.notify_one();

                                tokio::select! {
                                    _ = release.notified() => {}
                                    frame = stream.read::<Value>() => {
                                        if frame.is_ok_and(|v| v["kind"] == "cancel") {
                                            cancel_flag.store(true, Ordering::Release);
                                        }
                                        return;
                                    }
                                }
                                let reply = OperationReply {
                                    reference,
                                    receipt: Receipt::Recorded {
                                        outcome: OperationOutcome::Returned {
                                            result: OperationResult::Success {
                                                value: json!({ "ui_child_committed": true }),
                                            },
                                        },
                                        cleanup: OperationCleanup::Confirmed,
                                    },
                                };
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Mutation {
                                        reply: Box::new(reply),
                                        cleanup: Ok(()),
                                    },
                                )
                                .await;
                            } else {
                                let _ = wire::write(
                                    &mut stream.inner,
                                    &Reply::Finished {
                                        result: Ok(json!({ "fresh_parent": true })),
                                        cleanup: Ok(()),
                                    },
                                )
                                .await;
                            }
                        }
                        _ => {}
                    }
                });
            }
        });

        let client_ep =
            install_direct_peer_remote(&fleet, &remote_id, &server_ep, &server_id, false).await;

        let app1 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        let (ui_child, _) = app1
            .bind_ui(app1.source().clone(), ui_instance)
            .await
            .unwrap();

        // Start an accepted in-flight mutation on the UI child (parent has zero mutations).
        let mutation = ui_child
            .mutation(
                Uuid::new_v4(),
                "events",
                "write",
                json!({}),
                Attachments::new(),
                None,
                json!({}),
            )
            .await
            .unwrap();
        mutation.prepare().await.unwrap();
        let confirm_task = tokio::spawn(async move { mutation.confirm().await });
        tokio::time::timeout(Duration::from_secs(3), confirmed_on_host.notified())
            .await
            .expect("UI child mutation confirm must reach Host");

        // Trigger parent retire() + application() rebuild while UI child mutation is in flight.
        let retiring_app1 = app1.clone();
        let retire_task = tokio::spawn(async move { retiring_app1.retire().await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!app1.is_alive().await);

        let app2 = fleet.root(&remote_id).unwrap().application().await.unwrap();
        assert!(!app1.same_admission(&app2));
        assert!(app2.is_alive().await);

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !cancel_observed.load(Ordering::Acquire),
            "parent retire() / application() rebuild must not cancel an in-flight UI child mutation"
        );

        release_mutation.notify_one();
        let reply = tokio::time::timeout(Duration::from_secs(3), confirm_task)
            .await
            .expect("UI child mutation must settle")
            .unwrap()
            .expect("UI child mutation must succeed without cancellation");
        assert_eq!(
            mutation_output(reply).unwrap(),
            json!({ "ui_child_committed": true })
        );
        tokio::time::timeout(Duration::from_secs(3), retire_task)
            .await
            .expect("parent retire must finish once UI child mutation settles")
            .unwrap()
            .unwrap();

        let val = app2.query("events", "ping", json!({})).await.unwrap();
        assert_eq!(val, json!({ "fresh_parent": true }));

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        client_ep.close().await;
        server_ep.close().await;
        server_task.abort();
        local_server.await.unwrap();
    }

    fn private_tempdir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    fn test_server_host_entry(
        root_id: &str,
        peer_id: &str,
        online: bool,
        relay_urls: Vec<maka_remote_client::RelayEndpoint>,
    ) -> maka_remote_client::ServerHostEntry {
        maka_remote_client::ServerHostEntry {
            root_id: root_id.to_owned().try_into().unwrap(),
            peer_id: peer_id.to_owned().try_into().unwrap(),
            display_name: "Remote Mac".into(),
            relay_urls,
            capabilities: vec!["native-peer".into()],
            last_heartbeat_at_ms: Some(1_000),
            authorization_id: None,
            joined_at_ms: 1_000,
            revoked_at_ms: None,
            revision: 1,
            online,
        }
    }

    #[tokio::test]
    async fn heartbeat_offline_does_not_teardown_healthy_connection_while_peer_change_and_revoke_do()
     {
        let dir = private_tempdir();
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let remote_id: RootId = "2".repeat(64).parse().unwrap();
        let server_id = DeviceIdentity::generate().unwrap();
        let server_peer = server_id.public_key().to_string();
        let server_ep = maka_remote_transport::PeerEndpoint::bind_alpn(
            &server_id,
            &[],
            false,
            vec![maka_remote_transport::HOST_ALPN.to_vec()],
        )
        .await
        .unwrap();
        let remote_id_s = remote_id.to_string();
        let accept_ep = server_ep.clone();
        let server_task = tokio::spawn(async move {
            let incoming = accept_ep.accept().await.unwrap();
            let conn = incoming.await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let mut reader = wire::Reader::new(&mut recv);
            let _: Opening = reader.read().await.unwrap();
            let connected = test_connected(&remote_id_s, Uuid::new_v4(), Uuid::new_v4());
            wire::write(&mut send, &Response::Connected(connected))
                .await
                .unwrap();
            let _ = reader.read_opt::<SessionControl>().await;
        });

        let relay = maka_remote_client::RelayEndpoint {
            url: "https://relay.example.test:443".into(),
            quic_port: None,
            cert_sha256: None,
        };
        let host_online =
            test_server_host_entry(remote_id.as_str(), &server_peer, true, vec![relay.clone()]);
        let epoch = fleet.server_epoch.load(Ordering::Acquire);
        let to_dial = fleet
            .apply_directory_snapshot(
                epoch,
                &fleet.local.source().state_domain,
                std::slice::from_ref(&host_online),
                &HashSet::new(),
            )
            .unwrap();
        assert_eq!(to_dial.len(), 1);

        let client_ep =
            install_direct_peer_remote(&fleet, &remote_id, &server_ep, &server_id, false).await;
        assert!(fleet.root(&remote_id).is_ok());

        // Control-plane 90s heartbeat flap (!host.online) must NOT tear down the live QUIC connection.
        let host_offline =
            test_server_host_entry(remote_id.as_str(), &server_peer, false, vec![relay.clone()]);
        let to_dial = fleet
            .apply_directory_snapshot(
                epoch,
                &fleet.local.source().state_domain,
                std::slice::from_ref(&host_offline),
                &HashSet::new(),
            )
            .unwrap();
        assert!(to_dial.is_empty());
        assert!(
            fleet.root(&remote_id).is_ok(),
            "!host.online control-plane jitter must keep healthy QUIC connection alive"
        );

        // Peer identity change MUST tear down the stale connection and queue a fresh dial.
        let rotated_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let host_rotated =
            test_server_host_entry(remote_id.as_str(), &rotated_peer, true, vec![relay]);
        let to_dial = fleet
            .apply_directory_snapshot(
                epoch,
                &fleet.local.source().state_domain,
                std::slice::from_ref(&host_rotated),
                &HashSet::new(),
            )
            .unwrap();
        assert_eq!(to_dial.len(), 1);
        assert!(
            fleet.root(&remote_id).is_err(),
            "peer_changed must tear down old connection"
        );

        // Revocation must remove the entry completely.
        let revoked = HashSet::from([remote_id.clone()]);
        let to_dial = fleet
            .apply_directory_snapshot(
                epoch,
                &fleet.local.source().state_domain,
                std::slice::from_ref(&host_rotated),
                &revoked,
            )
            .unwrap();
        assert!(to_dial.is_empty());
        assert!(!fleet.remotes.lock().unwrap().contains_key(&remote_id));

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        client_ep.close().await;
        server_ep.close().await;
        server_task.abort();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn control_only_empty_relays_skips_dial_and_recovers_immediately_on_route_publish() {
        let dir = private_tempdir();
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let remote_id: RootId = "3".repeat(64).parse().unwrap();
        let peer_id = DeviceIdentity::generate().unwrap().public_key().to_string();
        let epoch = fleet.server_epoch.load(Ordering::Acquire);

        // Host is online on control plane but currently has no native relay route (relay_urls: []).
        let host_no_route = test_server_host_entry(remote_id.as_str(), &peer_id, true, vec![]);
        let to_dial = fleet
            .apply_directory_snapshot(
                epoch,
                &fleet.local.source().state_domain,
                std::slice::from_ref(&host_no_route),
                &HashSet::new(),
            )
            .unwrap();
        assert!(
            to_dial.is_empty(),
            "ControlOnly host with relay_urls: [] must not wastefully dial NoNativeRoute"
        );
        let roots = fleet.roots().await.unwrap();
        let info = roots.iter().find(|r| r.root_id == remote_id).unwrap();
        assert_eq!(info.state, RootConnectionState::Offline);
        assert_eq!(
            info.server_connect_failure.map(ServerConnectFailure::code),
            Some("noNativeRoute")
        );

        // Once the Host publishes a relay route, Fleet must clear the error and dial immediately.
        let relay = maka_remote_client::RelayEndpoint {
            url: "https://relay.example.test:443".into(),
            quic_port: None,
            cert_sha256: None,
        };
        let host_ready = test_server_host_entry(remote_id.as_str(), &peer_id, true, vec![relay]);
        let to_dial = fleet
            .apply_directory_snapshot(
                epoch,
                &fleet.local.source().state_domain,
                std::slice::from_ref(&host_ready),
                &HashSet::new(),
            )
            .unwrap();
        assert_eq!(to_dial.len(), 1);
        let roots = fleet.roots().await.unwrap();
        let info = roots.iter().find(|r| r.root_id == remote_id).unwrap();
        assert_eq!(info.state, RootConnectionState::Connecting);
        assert!(info.server_connect_failure.is_none());

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn reconnect_backoff_and_grace_window_schedule_fast_retry_within_grace() {
        assert!(
            RECONNECT_GRACE > maka_remote_client::ServerDirectory::DIAL_TIMEOUT,
            "RECONNECT_GRACE must exceed DIAL_TIMEOUT so the first attempt does not expire grace"
        );
        assert_eq!(dial_backoff(1), Duration::from_secs(1));
        assert_eq!(dial_backoff(2), Duration::from_secs(3));
        assert_eq!(dial_backoff(3), Duration::from_secs(6));
        assert_eq!(dial_backoff(4), Duration::from_secs(15));
        assert_eq!(dial_backoff(10), Duration::from_secs(15));

        let dir = private_tempdir();
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let remote_id: RootId = "remote-backoff-1".parse().unwrap();
        let peer_id: ServerPeerId = DeviceIdentity::generate()
            .unwrap()
            .public_key()
            .to_string()
            .try_into()
            .unwrap();
        let now = Instant::now();
        fleet.remotes.lock().unwrap().insert(
            remote_id.clone(),
            Registration {
                server_peer: Some(peer_id),
                server_online: true,
                update_supported: false,
                last_relay_urls: vec![maka_remote_client::RelayEndpoint {
                    url: "https://relay.example.test:443".into(),
                    quic_port: None,
                    cert_sha256: None,
                }],
                dial_failures: 1,
                next_dial_at: Some(now + dial_backoff(1)),
                disconnected: DisconnectedState::Reconnecting {
                    until: now + RECONNECT_GRACE,
                },
                last_error: Some("transient".into()),
                server_connect_failure: Some(ServerConnectFailure::TimedOut),
                name: "Remote Win".into(),
                endpoints: Vec::new(),
                connection: None,
            },
        );
        let delay = fleet
            .next_reconnecting_delay()
            .expect("first backoff (1s) must fit cleanly inside RECONNECT_GRACE (12s)");
        assert!(delay <= Duration::from_secs(1));
        assert!(fleet.has_reconnecting_server_roots());

        // ControlOnly (empty relay_urls) or unscheduled (next_dial_at: None) Reconnecting roots
        // must NEVER return a 200ms busy-loop delay.
        {
            let mut remotes = fleet.remotes.lock().unwrap();
            let reg = remotes.get_mut(&remote_id).unwrap();
            reg.next_dial_at = None;
            reg.last_relay_urls.clear();
        }
        assert_eq!(
            fleet.next_reconnecting_delay(),
            None,
            "unscheduled/ControlOnly Reconnecting roots must not spin at 200ms"
        );
        assert!(
            !fleet.has_reconnecting_server_roots(),
            "ControlOnly empty-relay roots must not trigger directory error retry loops"
        );

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn ephemeral_attached_401_recovers_while_403_stays_rejected_without_minting_loop() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = private_tempdir();
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_url = format!("http://{addr}");

        // Minimal loopback HTTP server: 200 OK (E1), then transient 500 during re-auth,
        // then 200 OK (E2).
        let mock_server = tokio::spawn(async move {
            for status in ["200 OK", "500 Internal Server Error", "200 OK"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let body = if status.starts_with("200") {
                    r#"{"deviceToken":"ephemeral-dev-token","serverUrls":[]}"#
                } else {
                    r#"{"error":"temporary failure"}"#
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let instance_id = "builtin-instance-1";
        let enroll = |token: &str| ServerEnrollment {
            server_url: server_url.clone(),
            server_urls: Vec::new(),
            invite_token: token.into(),
            cert_sha256: None,
            device_name: "Test Mac".into(),
            allow_insecure_http: true,
        };

        // Configure a persisted external server alongside the built-in server to prove
        // transient 401 re-auth never falls back to external while built-in mode is active.
        let external_url = "https://external.example.test";
        fleet
            .adopt_server_membership(
                external_url.into(),
                Vec::new(),
                None,
                "external-token".into(),
                false,
            )
            .await
            .unwrap();

        // 1. Attach ephemeral built-in server (enrollment E1), then simulate HTTP 401 on E1:
        //    builtin_attach_state must allow immediate re-enrollment, while active_server()
        //    must return None instead of falling back to the persisted external Server.
        fleet
            .connect_builtin_server(instance_id.into(), enroll("invite-1"))
            .await
            .unwrap();
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Attached
        );
        let (conn_e1, active_inst1) = fleet.active_server().await.unwrap().unwrap();
        assert_eq!(active_inst1.as_deref(), Some(instance_id));
        let e1 = conn_e1.enrollment_id();

        fleet.apply_ephemeral_auth_failure(instance_id, e1, true, "401 unauthorized".into());
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Detached,
            "401 on an attached ephemeral session must permit immediate re-enrollment"
        );
        assert!(
            fleet.active_server().await.unwrap().is_none(),
            "waiting for built-in 401 re-auth must NOT fall back to persisted external Server"
        );

        // 1b. If the re-auth enrollment attempt hits a transient HTTP 500 / network error,
        //     built-in ownership must STILL be preserved (active_server() stays None instead of
        //     falling back to external Server) while allowing immediate retry on the next sync.
        assert!(
            fleet
                .connect_builtin_server(instance_id.into(), enroll("invite-500"))
                .await
                .is_err()
        );
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Detached,
            "transient 500 during built-in re-auth must allow immediate retry"
        );
        assert!(
            fleet.active_server().await.unwrap().is_none(),
            "transient 500 during built-in re-auth must NOT fall back to persisted external Server"
        );

        // 2. Re-attach succeeds with a new enrollment E2 (E2 != E1). A delayed 401 or 403 from
        //    an in-flight request carrying old enrollment E1 must NOT tear down E2 or wipe
        //    server-managed remote roots.
        fleet
            .connect_builtin_server(instance_id.into(), enroll("invite-2"))
            .await
            .unwrap();
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Attached
        );
        let (conn_e2, _) = fleet.active_server().await.unwrap().unwrap();
        let e2 = conn_e2.enrollment_id();
        assert_ne!(e1, e2, "re-enrollment must mint a distinct enrollment_id");

        let remote_id: RootId = "b".repeat(64).parse().unwrap();
        let host_peer_str = DeviceIdentity::generate().unwrap().public_key().to_string();
        let entry = test_server_host_entry(remote_id.as_str(), &host_peer_str, true, vec![]);
        let epoch = fleet.server_epoch.load(Ordering::Acquire);
        fleet
            .apply_directory_snapshot(epoch, "local-mac", &[entry], &HashSet::new())
            .unwrap();
        assert!(fleet.remotes.lock().unwrap().contains_key(&remote_id));

        fleet.apply_ephemeral_auth_failure(instance_id, e1, true, "stale 401 from E1".into());
        fleet.apply_ephemeral_auth_failure(instance_id, e1, false, "stale 403 from E1".into());
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Attached,
            "stale 401/403 from old enrollment E1 must not tear down active enrollment E2"
        );
        assert!(
            fleet.remotes.lock().unwrap().contains_key(&remote_id),
            "stale 401/403 from old enrollment E1 must not clear server-managed remotes"
        );

        // 3. HTTP 403 on current enrollment E2 (explicit device revocation):
        //    must stay permanently Rejected for this instance_id (no join_tokens minting loop),
        //    not fall back to external Server, and only clear on a new instance_id or explicit
        //    disconnect_builtin_server().
        fleet.apply_ephemeral_auth_failure(instance_id, e2, false, "403 forbidden".into());
        assert!(matches!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Rejected(_)
        ));
        assert!(
            fleet.active_server().await.unwrap().is_none(),
            "rejected built-in server must not fall back to external Server"
        );
        assert!(
            fleet
                .connect_builtin_server(instance_id.into(), enroll("invite-3"))
                .await
                .is_err(),
            "revoked instance_id must stay rejected and refuse re-enrollment"
        );
        assert_eq!(
            fleet.builtin_attach_state("builtin-instance-2", &server_url),
            BuiltinAttachState::Detached,
            "a new server instance_id must be allowed to attach"
        );
        fleet.disconnect_builtin_server().await.unwrap();
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Detached
        );
        let (ext_conn, ext_inst) = fleet
            .active_server()
            .await
            .unwrap()
            .expect("disconnecting built-in server must restore external Server fallback");
        assert!(ext_inst.is_none());
        assert_eq!(
            ext_conn.server_url().trim_end_matches('/'),
            external_url.trim_end_matches('/')
        );

        // 3. Transient enrollment 401 uses bounded RetryBackoff then recovers once cooldown elapses.
        *fleet.ephemeral_server.lock().unwrap() = EphemeralState::RetryBackoff {
            instance_id: instance_id.into(),
            reason: "401 invite expired".into(),
            retry_after: Instant::now() + Duration::from_secs(15),
        };
        assert!(matches!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Rejected(_)
        ));
        *fleet.ephemeral_server.lock().unwrap() = EphemeralState::RetryBackoff {
            instance_id: instance_id.into(),
            reason: "401 invite expired".into(),
            retry_after: Instant::now() - Duration::from_secs(1),
        };
        assert_eq!(
            fleet.builtin_attach_state(instance_id, &server_url),
            BuiltinAttachState::Detached
        );

        mock_server.await.unwrap();
        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        local_server.await.unwrap();
    }

    #[tokio::test]
    async fn inbound_peer_connection_clears_backoff_and_wakes_disconnected_host_only() {
        let dir = private_tempdir();
        let (fleet, local_server) = make_local_fleet(dir.path()).await;
        let mut reconnect_rx = fleet.take_reconnect_rx().unwrap();
        let roots_rx = fleet.subscribe_roots_changed();

        let remote_id: RootId = "remote-win-1".parse().unwrap();
        let host_peer: ServerPeerId = DeviceIdentity::generate()
            .unwrap()
            .public_key()
            .to_string()
            .try_into()
            .unwrap();
        let desktop_device_peer: ServerPeerId = DeviceIdentity::generate()
            .unwrap()
            .public_key()
            .to_string()
            .try_into()
            .unwrap();
        let phone_peer = DeviceIdentity::generate().unwrap().public_key().to_string();

        fleet
            .peer_host_roots
            .lock()
            .unwrap()
            .insert(desktop_device_peer.clone(), remote_id.clone());
        fleet.remotes.lock().unwrap().insert(
            remote_id.clone(),
            Registration {
                server_peer: Some(host_peer),
                server_online: true,
                update_supported: false,
                last_relay_urls: vec![maka_remote_client::RelayEndpoint {
                    url: "https://relay.example.test:443".into(),
                    quic_port: None,
                    cert_sha256: None,
                }],
                dial_failures: 4,
                next_dial_at: Some(Instant::now() + Duration::from_secs(15)),
                disconnected: DisconnectedState::Offline,
                last_error: Some("timed out".into()),
                server_connect_failure: Some(ServerConnectFailure::TimedOut),
                name: "Windows PC".into(),
                endpoints: Vec::new(),
                connection: None,
            },
        );

        // Unknown phone peer must not wake Fleet.
        assert!(!fleet.note_inbound_peer_connected(&phone_peer));
        assert!(reconnect_rx.try_recv().is_err());

        // Authorized desktop peer mapped to Windows PC must clear backoff, flip to Connecting,
        // emit roots_changed, and wake reconnect_rx immediately.
        assert!(fleet.note_inbound_peer_connected(desktop_device_peer.as_str()));
        assert!(reconnect_rx.try_recv().is_ok());
        assert!(roots_rx.has_changed().unwrap());

        let roots = fleet.roots().await.unwrap();
        let info = roots.iter().find(|r| r.root_id == remote_id).unwrap();
        assert_eq!(info.state, RootConnectionState::Connecting);
        assert!(info.server_connect_failure.is_none());
        {
            let reg = fleet.remotes.lock().unwrap();
            let entry = reg.get(&remote_id).unwrap();
            assert_eq!(entry.dial_failures, 0);
            assert!(entry.next_dial_at.is_none());
        }

        fleet.close_remotes().await;
        fleet.local().close().await.unwrap();
        local_server.await.unwrap();
    }
}
