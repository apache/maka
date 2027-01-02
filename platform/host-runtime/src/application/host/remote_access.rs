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

//! Trusted local control of the product-owned peer transport.
use super::{Host, PeerId, Result, access::now};
use maka_config::access::HostDevicePolicy;
pub use maka_config::access::PairingInviteState;
pub use maka_config::remote_access::{
    RelayAuthUpdate, RemoteAccessConfig, RemoteAccessUpdate, RemoteRelayUpdate, RemoteTransport,
};
use maka_remote_pairing::RelayEndpoint;
pub use maka_remote_pairing::directory::ServerDeviceRole;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub fn normalize_relay_url(url: String) -> Option<String> {
    maka_remote_pairing::RelayEndpoint {
        url,
        quic_port: None,
        cert_sha256: None,
    }
    .validate()
    .ok()
    .map(|endpoint| endpoint.url.to_string())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerTrust {
    System,
    CaDer(Vec<u8>),
    LeafSha256([u8; 32]),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompanionDeviceJoin {
    pub peer_id: maka_remote_pairing::directory::ServerPeerId,
    pub display_name: String,
    pub proof: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JoinServer {
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    pub invite: String,
    pub name: Option<String>,
    pub trust: ServerTrust,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_mirror: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_config_sync: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_insecure_http: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_device: Option<CompanionDeviceJoin>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinedServer {
    pub root_id: maka_remote_pairing::directory::RegisteredRootId,
    pub peer_id: maka_remote_pairing::directory::ServerPeerId,
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    pub relay_urls: Vec<maka_remote_pairing::RelayEndpoint>,
    pub mirror_enabled: bool,
    pub config_sync_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalServerStatus {
    pub server_url: String,
    pub mirror_enabled: bool,
    pub config_sync_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftServer {
    pub left: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAccessUpdateReceipt {
    #[serde(flatten)]
    pub config: RemoteAccessConfig,
    pub applied_live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_overrides: Option<CliOverrides>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinServerInviteRole {
    Host,
    Device,
    Any,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuiltinServerInviteRequest {
    pub role: BuiltinServerInviteRole,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default = "default_invite_ttl_secs")]
    pub ttl_secs: u64,
    #[serde(default = "default_invite_max_uses")]
    pub max_uses: u32,
    #[serde(default)]
    pub control: bool,
    /// Optional server instance fence: if set, the Host refuses to mint an invite when
    /// the running Built-in Server has switched to a different instance_id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

fn default_invite_ttl_secs() -> u64 {
    3600
}

fn default_invite_max_uses() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinServerInvite {
    pub instance_id: String,
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    pub local_api_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_web_url: Option<String>,
    #[serde(default)]
    pub allow_insecure_http: bool,
    pub token: String,
    pub cert_sha256: Option<String>,
    pub role: BuiltinServerInviteRole,
    pub control: bool,
    pub expires_at_ms: u64,
    pub max_uses: u32,
    pub invite_uri: String,
    pub cli_command: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuiltinServerBindMode {
    /// Kept as enum default so legacy persisted configs missing `bindMode` stay loopback-only;
    /// new installs created via `BuiltinServerConfig::default()` bind `Network` (0.0.0.0).
    #[default]
    LocalOnly,
    Network,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuiltinServerConfig {
    pub enabled: bool,
    pub api_port: u16,
    pub relay_port: u16,
    #[serde(default)]
    pub bind_mode: BuiltinServerBindMode,
    #[serde(default)]
    pub bind_ip: Option<String>,
    #[serde(default)]
    pub advertise_host: Option<String>,
    /// Additional reachable hostnames or IPs (e.g. userspace VPN IP or public domain)
    /// embedded in auto-generated TLS SANs and multi-channel invitations.
    #[serde(default)]
    pub extra_hosts: Vec<String>,
    #[serde(default)]
    pub allow_insecure_http: bool,
    #[serde(default)]
    pub quic_port: Option<u16>,
    #[serde(default)]
    pub tls_cert_path: Option<String>,
    #[serde(default)]
    pub tls_key_path: Option<String>,
    #[serde(default)]
    pub tls_sans: Vec<String>,
    #[serde(default = "default_true")]
    pub web_enabled: bool,
    #[serde(default)]
    pub web_origins: Vec<String>,
    #[serde(default)]
    pub relay_auth_token: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relay_auth_token_clear: bool,
    #[serde(default)]
    pub notify_webhook: Option<String>,
    #[serde(default)]
    pub state_dir: Option<String>,
    #[serde(default = "default_true")]
    pub mirror_enabled: bool,
}

impl Default for BuiltinServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            api_port: 3341,
            relay_port: 3340,
            bind_mode: BuiltinServerBindMode::Network,
            bind_ip: None,
            advertise_host: None,
            extra_hosts: Vec::new(),
            allow_insecure_http: false,
            quic_port: None,
            tls_cert_path: None,
            tls_key_path: None,
            tls_sans: Vec::new(),
            web_enabled: true,
            web_origins: Vec::new(),
            relay_auth_token: None,
            relay_auth_token_clear: false,
            notify_webhook: None,
            state_dir: None,
            mirror_enabled: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuiltinServerState {
    #[default]
    Stopped,
    Running,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuiltinServerBlockedReason {
    ExternalServer,
    InvalidMembership,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuiltinServerAddressKind {
    Lan,
    Vpn,
    Public,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinServerAddress {
    pub host: String,
    pub url: String,
    pub kind: BuiltinServerAddressKind,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinServerStatus {
    pub config: BuiltinServerConfig,
    #[serde(default)]
    pub has_relay_auth_token: bool,
    pub state: BuiltinServerState,
    pub web_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_web_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_api_url: Option<String>,
    pub server_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reachable_addresses: Vec<BuiltinServerAddress>,
    pub cert_sha256: Option<String>,
    pub admin_token: Option<String>,
    pub error: Option<String>,
    pub blocked_reason: Option<BuiltinServerBlockedReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
}

impl BuiltinServerStatus {
    /// Strip plaintext relay auth token before exposing status over IPC while preserving
    /// whether a token is configured.
    pub fn redacted(mut self) -> Self {
        self.has_relay_auth_token |= self.config.relay_auth_token.is_some();
        self.config.relay_auth_token = None;
        self.config.relay_auth_token_clear = false;
        self
    }
}

#[derive(Clone, Default)]
pub struct HostManagementReader(Arc<std::sync::OnceLock<std::sync::Weak<super::Host>>>);

impl HostManagementReader {
    pub(super) fn bind(&self, host: &Arc<super::Host>) {
        let _ = self.0.set(Arc::downgrade(host));
    }

    /// Evaluate live Host management authority consistent with `Host::can_manage_host`.
    pub async fn can_manage_host(
        &self,
        authority: &crate::application::HostCallerAuthority,
    ) -> Result<bool> {
        let Some(host) = self.0.get().and_then(std::sync::Weak::upgrade) else {
            return Ok(false);
        };
        let host_authority = match authority {
            crate::application::HostCallerAuthority::Local => super::Authority::Local,
            crate::application::HostCallerAuthority::AuthenticatedPeer(peer_id) => {
                super::Authority::AuthenticatedPeer {
                    peer_id: peer_id.clone(),
                }
            }
        };
        host.can_manage_host(&host_authority).await
    }
}

#[derive(Clone, Default)]
pub struct BuiltinServerReader(std::sync::Weak<Mutex<RuntimeState>>);

impl Runtime {
    pub(super) fn builtin_server_reader(&self) -> BuiltinServerReader {
        BuiltinServerReader(Arc::downgrade(&self.state))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuiltinServerTlsMode {
    Disabled,
    Automatic,
    Custom,
}

impl BuiltinServerConfig {
    pub fn parsed_bind_ip(&self) -> Option<std::net::IpAddr> {
        self.bind_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse::<std::net::IpAddr>().ok())
    }

    pub fn effective_bind_ip(&self) -> std::result::Result<std::net::IpAddr, String> {
        match self.bind_mode {
            BuiltinServerBindMode::LocalOnly => {
                Ok(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
            }
            BuiltinServerBindMode::Network => {
                Ok(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
            }
            BuiltinServerBindMode::Custom => {
                let raw = self
                    .bind_ip
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Custom bind mode requires a valid IP address".to_owned())?;
                raw.parse::<std::net::IpAddr>()
                    .map_err(|_| format!("Invalid bind IP address: {raw}"))
            }
        }
    }

    pub fn has_custom_tls(&self) -> bool {
        self.tls_cert_path.is_some() || self.tls_key_path.is_some()
    }

    pub fn tls_mode_for_bind_ip(&self, bind_ip: Option<std::net::IpAddr>) -> BuiltinServerTlsMode {
        if self.allow_insecure_http || self.bind_mode == BuiltinServerBindMode::LocalOnly {
            return BuiltinServerTlsMode::Disabled;
        }
        let custom_tls = self.has_custom_tls();
        if bind_ip.is_some_and(|ip| ip.is_loopback()) && !custom_tls {
            BuiltinServerTlsMode::Disabled
        } else if custom_tls {
            BuiltinServerTlsMode::Custom
        } else {
            BuiltinServerTlsMode::Automatic
        }
    }

    pub fn tls_mode(&self) -> BuiltinServerTlsMode {
        self.tls_mode_for_bind_ip(self.effective_bind_ip().ok())
    }

    pub fn uses_https_for_bind_ip(&self, bind_ip: std::net::IpAddr) -> bool {
        self.tls_mode_for_bind_ip(Some(bind_ip)) != BuiltinServerTlsMode::Disabled
    }

    pub fn uses_https(&self) -> bool {
        self.effective_bind_ip()
            .is_ok_and(|bind_ip| self.uses_https_for_bind_ip(bind_ip))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinServerSummary {
    enabled: bool,
    state: BuiltinServerState,
    bind_mode: BuiltinServerBindMode,
    bind_ip: Option<std::net::IpAddr>,
    api_port: u16,
    relay_port: u16,
    quic_port: Option<u16>,
    advertise_host: Option<String>,
    extra_hosts: Vec<String>,
    tls_mode: BuiltinServerTlsMode,
    allow_insecure_http: bool,
    web_enabled: bool,
    mirror_enabled: bool,
    relay_auth_configured: bool,
    notify_webhook_configured: bool,
}

impl BuiltinServerReader {
    pub fn summary(&self) -> Option<BuiltinServerSummary> {
        let state = self.0.upgrade()?;
        let state = state.lock().unwrap();
        let status = state.builtin_server.as_ref()?;
        let config = &status.config;
        let bind_ip = config.parsed_bind_ip();
        let tls_mode = config.tls_mode();
        let host = |s: &String| {
            let trimmed = s.trim();
            maka_network::is_bare_host(trimmed).then(|| trimmed.to_owned())
        };
        Some(BuiltinServerSummary {
            enabled: config.enabled,
            state: status.state,
            bind_mode: config.bind_mode,
            bind_ip,
            api_port: config.api_port,
            relay_port: config.relay_port,
            quic_port: config.quic_port,
            advertise_host: config.advertise_host.as_ref().and_then(host),
            extra_hosts: config.extra_hosts.iter().filter_map(host).collect(),
            tls_mode,
            allow_insecure_http: config.allow_insecure_http,
            web_enabled: config.web_enabled,
            mirror_enabled: config.mirror_enabled,
            relay_auth_configured: status.has_relay_auth_token,
            notify_webhook_configured: config.notify_webhook.is_some(),
        })
    }
}

pub enum RemoteAccessCommand {
    Update {
        update: RemoteAccessUpdate,
        reply: oneshot::Sender<Result<RemoteAccessUpdateReceipt>>,
    },
    Join {
        request: JoinServer,
        reply: oneshot::Sender<Result<JoinedServer>>,
    },
    LeaveServer {
        reply: oneshot::Sender<Result<LeftServer>>,
    },
    UpdateBuiltinServer {
        config: BuiltinServerConfig,
        reply: oneshot::Sender<Result<BuiltinServerStatus>>,
    },
    BuiltinServerInvite {
        request: BuiltinServerInviteRequest,
        reply: oneshot::Sender<Result<BuiltinServerInvite>>,
    },
}

/// Supervisor-side handle returned by [`Host::remote_access_commands`].
///
/// Status queries wait until [`Self::into_commands`] is called after initial
/// remote-access and built-in server bootstrap finishes, or fail if the
/// handle is dropped before bootstrap completes.
pub struct RemoteAccessControl {
    commands: mpsc::Receiver<RemoteAccessCommand>,
    ready: watch::Sender<bool>,
}

impl RemoteAccessControl {
    /// Publish that initial remote-access and built-in server state is populated
    /// and transition into the steady-state command loop.
    pub fn into_commands(self) -> mpsc::Receiver<RemoteAccessCommand> {
        self.ready.send_replace(true);
        self.commands
    }
}

pub(super) struct Runtime {
    supervisor: OnceLock<SupervisorChannel>,
    directory_refresh: Notify,
    directory_generation: AtomicU64,
    room_relays_watch: watch::Sender<u64>,
    inbound_peer_connected: broadcast::Sender<String>,
    server_roster: Mutex<Option<ServerRoster>>,
    state: Arc<Mutex<RuntimeState>>,
}

impl Default for Runtime {
    fn default() -> Self {
        let (room_relays_watch, _) = watch::channel(0);
        let (inbound_peer_connected, _) = broadcast::channel(32);
        Self {
            supervisor: OnceLock::new(),
            directory_refresh: Notify::new(),
            directory_generation: AtomicU64::new(0),
            room_relays_watch,
            inbound_peer_connected,
            server_roster: Mutex::new(None),
            state: Arc::default(),
        }
    }
}

struct SupervisorChannel {
    apply: mpsc::Sender<RemoteAccessCommand>,
    ready: watch::Receiver<bool>,
}

#[derive(Default)]
struct RuntimeState {
    paths: BTreeMap<PathSource, Result<Vec<RelayEndpoint>>>,
    shared_pairing_relays: Vec<RelayEndpoint>,
    cli_overrides: CliOverrides,
    sas_generation: u64,
    sas: Option<SasNotice>,
    builtin_server: Option<BuiltinServerStatus>,
    external_server: Option<ExternalServerStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DirectoryRole {
    None,
    Builtin,
    Joined,
    InvalidMembership,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PathSource {
    ServerDefault,
    ManualPublic,
    LocalDirect,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePath {
    pub source: PathSource,
    pub status: ConnectionStatus,
    pub registered_relays: Vec<RelayEndpoint>,
    pub error: Option<String>,
}

pub struct HandshakeObservation {
    peer: PeerId,
    sas: String,
    at: std::time::SystemTime,
    generation: u64,
}

impl RuntimeState {
    fn clear_peer_sas(&mut self, peer: &PeerId) {
        // Fence already queued observations without keeping per-peer tombstones.
        self.sas_generation += 1;
        if self
            .sas
            .as_ref()
            .is_some_and(|notice| notice.peer_id == peer.as_str())
        {
            self.sas = None;
        }
    }

    fn publish_sas(&mut self, generation: u64, notice: SasNotice) {
        if self.sas_generation == generation {
            self.sas = Some(notice);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SasNotice {
    pub peer_id: String,
    pub sas: String,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionStatus {
    Disabled,
    Starting,
    Connected,
    Error,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliOverrides {
    pub relays: bool,
    pub relay_only: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAccessStatus {
    pub local_computer_name: String,
    pub directory_role: DirectoryRole,
    pub paths: Vec<RemotePath>,
    pub pairing_paths: Vec<PathSource>,
    pub room_paths: Vec<PathSource>,
    pub config: RemoteAccessConfig,
    pub status: ConnectionStatus,
    pub peer_id: String,
    pub connected_relays: Vec<String>,
    pub server_devices: Option<ServerDevices>,
    pub sas: Option<SasNotice>,
    pub invite_state: Option<PairingInviteState>,
    pub error: Option<String>,
    pub cli_overrides: CliOverrides,
    pub builtin_status: BuiltinServerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_server: Option<ExternalServerStatus>,
}

struct ServerRoster {
    id: Uuid,
    devices: BTreeMap<PeerId, (String, ServerDeviceRole)>,
    error: Option<String>,
}

impl ServerRoster {
    fn control_device(&self, peer: &PeerId) -> bool {
        self.error.is_none()
            && matches!(self.devices.get(peer), Some((_, ServerDeviceRole::Control)))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerDevices {
    pub roster_id: Uuid,
    pub devices: Vec<ServerDeviceAccess>,
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerDeviceAccess {
    pub can_set_admin: bool,
    pub peer_id: String,
    pub name: String,
    #[serde(flatten)]
    pub policy: HostDevicePolicy,
}

impl Host {
    pub fn server_directory_generation(&self) -> u64 {
        self.remote_access
            .directory_generation
            .load(Ordering::Acquire)
    }

    pub async fn apply_server_directory(
        self: &Arc<Self>,
        id: Uuid,
        generation: u64,
        names: BTreeMap<PeerId, (String, ServerDeviceRole)>,
        web_peer: Option<PeerId>,
        hosts: BTreeMap<PeerId, String>,
        revoked: Vec<PeerId>,
    ) -> Result<bool> {
        let host = self.clone();
        tokio::spawn(async move {
            let _gate = host.access_gate.lock().await;
            if host.server_directory_generation() != generation {
                return Ok(false);
            }
            let devices = names.keys().cloned().chain(web_peer).collect();
            host.sync_peer_access_locked(super::PeerAccessSync::Snapshot, devices, hosts, revoked)
                .await?;
            *host.remote_access.server_roster.lock().unwrap() = Some(ServerRoster {
                id,
                devices: names,
                error: None,
            });
            Ok(true)
        })
        .await
        .map_err(|error| error.to_string())?
    }

    pub async fn clear_server_devices(&self) {
        let _gate = self.access_gate.lock().await;
        *self.remote_access.server_roster.lock().unwrap() = None;
    }

    pub(super) fn server_roster_contains(&self, peer: &PeerId) -> bool {
        self.remote_access
            .server_roster
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|roster| roster.devices.contains_key(peer))
    }

    pub(super) fn remove_revoked_server_devices(&self, revoked: &[PeerId]) {
        if let Some(roster) = self.remote_access.server_roster.lock().unwrap().as_mut() {
            for peer in revoked {
                roster.devices.remove(peer);
            }
        }
    }

    pub fn set_server_directory_error(&self, error: Option<String>) {
        if let Some(roster) = self.remote_access.server_roster.lock().unwrap().as_mut() {
            roster.error = error;
        }
    }

    pub(super) async fn can_manage_host(&self, authority: &super::Authority) -> Result<bool> {
        match authority {
            super::Authority::Local => Ok(true),
            super::Authority::AuthenticatedPeer { peer_id } => {
                let _gate = self.access_gate.lock().await;
                if !self
                    .remote_access
                    .server_roster
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|roster| roster.control_device(peer_id))
                {
                    return Ok(false);
                }
                self.access
                    .is_host_admin(peer_id.clone(), self.device_grant.clone())
                    .await
                    .map_err(|error| error.to_string())
            }
            _ => Ok(false),
        }
    }

    pub(super) async fn require_host_management(&self, authority: &super::Authority) -> Result<()> {
        self.can_manage_host(authority)
            .await?
            .then_some(())
            .ok_or("Host management permission required".into())
    }

    pub(super) async fn set_host_admin(
        &self,
        roster_id: Uuid,
        peer: PeerId,
        enabled: bool,
    ) -> Result<()> {
        let _gate = self.access_gate.lock().await;
        if !self
            .remote_access
            .server_roster
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|roster| {
                roster.id == roster_id
                    && if enabled {
                        roster.control_device(&peer)
                    } else {
                        roster.devices.contains_key(&peer)
                    }
            })
        {
            return Err("Current Server Control device required".into());
        }
        self.access
            .set_host_admin(peer, self.device_grant.clone(), enabled)
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn set_server_device_access(
        self: &Arc<Self>,
        roster_id: Uuid,
        peer: PeerId,
        allowed: bool,
    ) -> Result<()> {
        let host = self.clone();
        tokio::spawn(async move {
            let _gate = host.access_gate.lock().await;
            if !host
                .remote_access
                .server_roster
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|roster| roster.id == roster_id && roster.devices.contains_key(&peer))
            {
                return Err("This device is no longer in this Host's Server directory".into());
            }
            if allowed {
                if host
                    .access
                    .clear_host_peer_local_revocation(peer)
                    .await
                    .map_err(|error| error.to_string())?
                {
                    host.remote_access
                        .directory_generation
                        .fetch_add(1, Ordering::Release);
                    host.remote_access.directory_refresh.notify_one();
                }
            } else {
                host.block_server_device_locked(&peer).await?;
            }
            Ok(())
        })
        .await
        .map_err(|error| error.to_string())?
    }

    async fn server_devices(&self, owner: bool) -> Result<Option<ServerDevices>> {
        let _gate = self.access_gate.lock().await;
        let peers = match self.remote_access.server_roster.lock().unwrap().as_ref() {
            Some(roster) => roster
                .devices
                .keys()
                .map(|peer| peer.as_str().into())
                .collect(),
            None => return Ok(None),
        };
        let policies = self
            .access
            .host_device_policies(peers, self.device_grant.clone())
            .await
            .map_err(|error| error.to_string())?;
        let roster = self.remote_access.server_roster.lock().unwrap();
        Ok(roster.as_ref().map(|roster| ServerDevices {
            roster_id: roster.id,
            error: roster.error.clone(),
            devices: roster
                .devices
                .iter()
                .map(|(peer, (name, _))| {
                    let id = peer.as_str();
                    ServerDeviceAccess {
                        can_set_admin: owner
                            && policies[id].grant_applied
                            && (policies[id].host_admin || roster.control_device(peer)),
                        peer_id: id.into(),
                        name: name.clone(),
                        policy: policies[id],
                    }
                })
                .collect(),
        }))
    }

    pub async fn directory_refresh_requested(&self) {
        self.remote_access.directory_refresh.notified().await;
    }

    pub fn remote_access_commands(&self) -> Result<RemoteAccessControl> {
        let (apply, commands) = mpsc::channel(1);
        let (ready_tx, ready) = watch::channel(false);
        self.remote_access
            .supervisor
            .set(SupervisorChannel { apply, ready })
            .map_err(|_| "remote access transport control already installed")?;
        Ok(RemoteAccessControl {
            commands,
            ready: ready_tx,
        })
    }

    async fn wait_for_remote_access_ready(&self) -> Result<()> {
        let Some(supervisor) = self.remote_access.supervisor.get() else {
            return Ok(());
        };
        if *supervisor.ready.borrow() {
            return Ok(());
        }
        let mut ready = supervisor.ready.clone();
        tokio::select! {
            biased;
            () = self.accept_closed.cancelled() => Err("Host is closing".into()),
            result = ready.wait_for(|ready| *ready) => {
                result
                    .map(|_| ())
                    .map_err(|_| "remote access transport is stopping".into())
            }
        }
    }

    pub async fn remote_transport_config(&self) -> Result<RemoteTransport> {
        self.access
            .remote_transport()
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn save_remote_access(
        &self,
        update: RemoteAccessUpdate,
    ) -> Result<RemoteAccessConfig> {
        self.access
            .update_remote_access(update, now()?)
            .await
            .map_err(|error| error.to_string())
    }

    pub fn set_cli_relay_override(&self, relay_only: bool) {
        self.remote_access.state.lock().unwrap().cli_overrides = CliOverrides {
            relays: true,
            relay_only,
        };
    }

    pub fn start_remote_path(&self, source: PathSource) {
        self.remote_access
            .state
            .lock()
            .unwrap()
            .paths
            .insert(source, Ok(Vec::new()));
    }

    pub fn stop_remote_path(&self, source: PathSource) {
        let mut state = self.remote_access.state.lock().unwrap();
        if source == PathSource::ServerDefault {
            state.shared_pairing_relays.clear();
        }
        if let Some(path) = state.paths.remove(&source) {
            if source == PathSource::ManualPublic {
                state.sas_generation += 1;
                state.sas = None;
            }
            if path.is_ok_and(|relays| !relays.is_empty()) {
                self.remote_access.directory_refresh.notify_one();
                self.remote_access
                    .room_relays_watch
                    .send_modify(|v| *v = v.wrapping_add(1));
            }
        }
    }

    pub fn set_shared_pairing_relays(&self, relays: Vec<RelayEndpoint>) {
        let mut state = self.remote_access.state.lock().unwrap();
        let clearing = !state.shared_pairing_relays.is_empty() && relays.is_empty();
        state.shared_pairing_relays = relays;
        if clearing && !state.paths.contains_key(&PathSource::ManualPublic) {
            state.sas_generation += 1;
            state.sas = None;
        }
    }

    pub fn allows_shared_pairing(&self) -> bool {
        !self
            .remote_access
            .state
            .lock()
            .unwrap()
            .shared_pairing_relays
            .is_empty()
    }

    pub fn remote_path_error(&self, source: PathSource, error: String) {
        self.remote_access
            .state
            .lock()
            .unwrap()
            .paths
            .insert(source, Err(error));
    }

    pub fn set_native_relays(&self, source: PathSource, relays: Vec<RelayEndpoint>) -> Result<()> {
        for relay in &relays {
            relay.validate().map_err(|error| error.to_string())?;
        }
        let mut state = self.remote_access.state.lock().unwrap();
        if state.paths.get(&source).and_then(|path| path.as_ref().ok()) == Some(&relays) {
            return Ok(());
        }
        let refresh = !relays.is_empty() || source == PathSource::ManualPublic;
        state.paths.insert(source, Ok(relays));
        if refresh {
            self.remote_access.directory_refresh.notify_one();
        }
        self.remote_access
            .room_relays_watch
            .send_modify(|v| *v = v.wrapping_add(1));
        Ok(())
    }

    pub fn native_relays(&self) -> Vec<RelayEndpoint> {
        let mut relays = Vec::new();
        for route in self
            .remote_access
            .state
            .lock()
            .unwrap()
            .paths
            .values()
            .filter_map(|p| p.as_ref().ok())
            .flatten()
        {
            if !relays.contains(route) {
                relays.push(route.clone());
            }
        }
        relays
    }

    pub fn subscribe_room_relays(&self) -> watch::Receiver<u64> {
        self.remote_access.room_relays_watch.subscribe()
    }

    pub fn notify_inbound_peer_connected(&self, peer_id: &PeerId) {
        let _ = self
            .remote_access
            .inbound_peer_connected
            .send(peer_id.as_str().to_owned());
    }

    pub fn subscribe_inbound_peers(&self) -> broadcast::Receiver<String> {
        self.remote_access.inbound_peer_connected.subscribe()
    }

    pub fn manual_room_relays(&self) -> Vec<RelayEndpoint> {
        self.remote_access
            .state
            .lock()
            .unwrap()
            .paths
            .get(&PathSource::ManualPublic)
            .and_then(|p| p.as_ref().ok())
            .cloned()
            .unwrap_or_default()
    }

    pub fn room_relays(&self) -> Vec<RelayEndpoint> {
        let state = self.remote_access.state.lock().unwrap();
        let manual = state
            .paths
            .get(&PathSource::ManualPublic)
            .and_then(|p| p.as_ref().ok())
            .filter(|relays| !relays.is_empty())
            .cloned();
        if let Some(relays) = manual {
            return relays;
        }
        state
            .paths
            .get(&PathSource::ServerDefault)
            .and_then(|p| p.as_ref().ok())
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn pairing_relays(&self) -> Vec<RelayEndpoint> {
        let state = self.remote_access.state.lock().unwrap();
        let mut relays = state
            .paths
            .get(&PathSource::ManualPublic)
            .and_then(|p| p.as_ref().ok())
            .cloned()
            .unwrap_or_default();
        if !state.shared_pairing_relays.is_empty()
            && let Some(Ok(server_routes)) = state.paths.get(&PathSource::ServerDefault)
        {
            for route in server_routes {
                if state.shared_pairing_relays.contains(route) && !relays.contains(route) {
                    relays.push(route.clone());
                }
            }
        }
        relays
    }

    pub fn set_builtin_server_status(&self, status: BuiltinServerStatus) {
        self.remote_access.state.lock().unwrap().builtin_server = Some(status.redacted());
    }

    pub fn set_external_server_status(&self, status: Option<ExternalServerStatus>) {
        self.remote_access.state.lock().unwrap().external_server = status;
    }

    pub async fn builtin_server_status(&self) -> Result<BuiltinServerStatus> {
        self.wait_for_remote_access_ready().await?;
        Ok(self
            .remote_access
            .state
            .lock()
            .unwrap()
            .builtin_server
            .clone()
            .unwrap_or_default())
    }

    pub(super) fn clear_peer_sas(&self, peer: &PeerId) {
        self.remote_access
            .state
            .lock()
            .unwrap()
            .clear_peer_sas(peer);
    }

    pub fn peer_handshake_observation(&self, peer: PeerId, sas: String) -> HandshakeObservation {
        HandshakeObservation {
            peer,
            sas,
            at: std::time::SystemTime::now(),
            generation: self.remote_access.state.lock().unwrap().sas_generation,
        }
    }

    pub async fn observe_peer_handshakes(
        &self,
        mut observations: mpsc::Receiver<HandshakeObservation>,
        stop: CancellationToken,
    ) -> Result<()> {
        if stop.is_cancelled() {
            return Ok(());
        }
        let store = maka_config::ConfigurationStore::for_root(self.root.clone())
            .await
            .map_err(|error| error.to_string())?;
        loop {
            let observation = tokio::select! {
                biased;
                () = stop.cancelled() => break,
                next = observations.recv() => match next {
                    Some(next) => next,
                    None => break,
                },
            };
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                result = self.observe_peer_handshake(&store, observation) => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "could not record peer handshake");
                    }
                }
            }
        }
        store.close().await.map_err(|error| error.to_string())
    }

    async fn observe_peer_handshake(
        &self,
        store: &maka_config::ConfigurationStore,
        HandshakeObservation {
            peer,
            sas,
            at,
            generation,
        }: HandshakeObservation,
    ) -> Result<()> {
        let at = time::OffsetDateTime::from(at);
        let timestamp = at
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|error| error.to_string())?;
        let at = u64::try_from(at.unix_timestamp_nanos() / 1_000_000)
            .map_err(|_| "clock precedes Unix epoch")?;
        let peer_id = peer.as_str().to_owned();
        if !store
            .record_host_peer_activity(peer, self.device_grant.clone(), timestamp)
            .await
            .map_err(|error| error.to_string())?
        {
            self.remote_access
                .state
                .lock()
                .unwrap()
                .publish_sas(generation, SasNotice { peer_id, sas, at });
        }
        Ok(())
    }

    pub fn external_server_status(&self) -> Option<ExternalServerStatus> {
        self.remote_access
            .state
            .lock()
            .unwrap()
            .external_server
            .clone()
    }

    pub(super) async fn request_remote_access_update(
        &self,
        update: RemoteAccessUpdate,
    ) -> Result<RemoteAccessUpdateReceipt> {
        let apply = &self
            .remote_access
            .supervisor
            .get()
            .ok_or("this Host does not accept remote access updates")?
            .apply;
        let (reply, receive) = oneshot::channel();
        apply
            .send(RemoteAccessCommand::Update { update, reply })
            .await
            .map_err(|_| "remote access transport is stopping")?;
        receive
            .await
            .map_err(|_| "remote access transport stopped before applying settings")?
    }

    pub(super) async fn request_server_join(&self, request: JoinServer) -> Result<JoinedServer> {
        let apply = &self
            .remote_access
            .supervisor
            .get()
            .ok_or("this Host does not accept Maka Server enrollment")?
            .apply;
        let (reply, receive) = oneshot::channel();
        apply
            .send(RemoteAccessCommand::Join { request, reply })
            .await
            .map_err(|_| "remote access transport is stopping")?;
        receive
            .await
            .map_err(|_| "remote access transport stopped before completing enrollment")?
    }

    pub(super) async fn request_server_leave(&self) -> Result<LeftServer> {
        let apply = &self
            .remote_access
            .supervisor
            .get()
            .ok_or("this Host does not accept Maka Server changes")?
            .apply;
        let (reply, receive) = oneshot::channel();
        apply
            .send(RemoteAccessCommand::LeaveServer { reply })
            .await
            .map_err(|_| "remote access transport is stopping")?;
        receive
            .await
            .map_err(|_| "remote access transport stopped before leaving Maka Server")?
    }

    pub(super) async fn request_builtin_server_update(
        &self,
        config: BuiltinServerConfig,
    ) -> Result<BuiltinServerStatus> {
        let apply = &self
            .remote_access
            .supervisor
            .get()
            .ok_or("this Host does not support a built-in Maka Server")?
            .apply;
        let (reply, receive) = oneshot::channel();
        apply
            .send(RemoteAccessCommand::UpdateBuiltinServer { config, reply })
            .await
            .map_err(|_| "remote access transport is stopping")?;
        receive
            .await
            .map_err(|_| "remote access transport stopped before updating built-in server")?
    }

    pub(super) async fn request_builtin_server_invite(
        &self,
        request: BuiltinServerInviteRequest,
    ) -> Result<BuiltinServerInvite> {
        let apply = &self
            .remote_access
            .supervisor
            .get()
            .ok_or("this Host does not support a built-in Maka Server")?
            .apply;
        let (reply, receive) = oneshot::channel();
        apply
            .send(RemoteAccessCommand::BuiltinServerInvite { request, reply })
            .await
            .map_err(|_| "remote access transport is stopping")?;
        receive
            .await
            .map_err(|_| "remote access transport stopped before creating built-in server invite")?
    }

    pub(super) async fn remote_access_status(
        &self,
        invite_id: Option<String>,
        owner: bool,
    ) -> Result<RemoteAccessStatus> {
        self.wait_for_remote_access_ready().await?;
        let config = self
            .access
            .remote_access_config()
            .await
            .map_err(|error| error.to_string())?;
        let server_devices = self.server_devices(owner).await?;
        let now = now()?;
        let invite_state = match invite_id {
            Some(invite_id) => {
                let grant = self.access_grant.lock().unwrap().clone();
                Some(
                    self.access
                        .host_peer_pairing_invite_state(invite_id, grant, now)
                        .await
                        .map_err(|error| error.to_string())?,
                )
            }
            None => None,
        };
        let state = self.remote_access.state.lock().unwrap();
        let builtin_status = state.builtin_server.clone().unwrap_or_default();
        let directory_role = if state.external_server.is_some() {
            DirectoryRole::Joined
        } else if builtin_status.blocked_reason
            == Some(BuiltinServerBlockedReason::InvalidMembership)
        {
            DirectoryRole::InvalidMembership
        } else if builtin_status.config.enabled {
            DirectoryRole::Builtin
        } else {
            DirectoryRole::None
        };
        let paths: Vec<_> = state
            .paths
            .iter()
            .map(|(&source, path)| {
                let status = match path {
                    Err(_) => ConnectionStatus::Error,
                    Ok(routes) if routes.is_empty() => ConnectionStatus::Starting,
                    Ok(_) => ConnectionStatus::Connected,
                };
                RemotePath {
                    source,
                    status,
                    registered_relays: path.as_ref().ok().cloned().unwrap_or_default(),
                    error: path.as_ref().err().cloned(),
                }
            })
            .collect();
        let connected_relays: Vec<_> = paths
            .iter()
            .flat_map(|p| p.registered_relays.iter().map(|relay| relay.url.clone()))
            .collect();
        let error = paths.iter().find_map(|path| path.error.clone());
        let status = if !connected_relays.is_empty() {
            ConnectionStatus::Connected
        } else if error.is_some() {
            ConnectionStatus::Error
        } else if state.paths.is_empty() {
            ConnectionStatus::Disabled
        } else {
            ConnectionStatus::Starting
        };
        let room_paths: Vec<_> = paths
            .iter()
            .filter(|p| p.status == ConnectionStatus::Connected)
            .map(|p| p.source)
            .collect();
        let has_shared_pairing = !state.shared_pairing_relays.is_empty()
            && state
                .paths
                .get(&PathSource::ServerDefault)
                .and_then(|p| p.as_ref().ok())
                .is_some_and(|routes| {
                    routes
                        .iter()
                        .any(|route| state.shared_pairing_relays.contains(route))
                });
        let pairing_paths = room_paths
            .iter()
            .copied()
            .filter(|source| {
                *source == PathSource::ManualPublic
                    || (has_shared_pairing && *source == PathSource::ServerDefault)
            })
            .collect();
        Ok(RemoteAccessStatus {
            local_computer_name: super::default_host_name(),
            directory_role,
            paths,
            pairing_paths,
            room_paths,
            config,
            status,
            peer_id: self.device_identity().public_key().to_string(),
            connected_relays,
            server_devices,
            invite_state,
            sas: state
                .sas
                .as_ref()
                .filter(|notice| now.saturating_sub(notice.at) < 120_000)
                .cloned(),
            error,
            builtin_status,
            cli_overrides: state.cli_overrides,
            external_server: state.external_server.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_server_config_trims_bind_ip_and_shares_tls_mode_with_https_check() {
        let custom_loopback = BuiltinServerConfig {
            bind_mode: BuiltinServerBindMode::Custom,
            bind_ip: Some(" 127.0.0.1 ".into()),
            ..Default::default()
        };
        assert_eq!(
            custom_loopback.parsed_bind_ip(),
            Some(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
        );
        assert_eq!(
            custom_loopback.effective_bind_ip(),
            Ok(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
        );
        assert_eq!(custom_loopback.tls_mode(), BuiltinServerTlsMode::Disabled);
        assert!(!custom_loopback.uses_https());

        let custom_loopback_tls = BuiltinServerConfig {
            tls_cert_path: Some("/cert.pem".into()),
            ..custom_loopback.clone()
        };
        assert_eq!(custom_loopback_tls.tls_mode(), BuiltinServerTlsMode::Custom);
        assert!(custom_loopback_tls.uses_https());

        let custom_loopback_insecure = BuiltinServerConfig {
            allow_insecure_http: true,
            ..custom_loopback_tls
        };
        assert_eq!(
            custom_loopback_insecure.tls_mode(),
            BuiltinServerTlsMode::Disabled
        );
        assert!(!custom_loopback_insecure.uses_https());

        let network_default = BuiltinServerConfig::default();
        assert_eq!(network_default.tls_mode(), BuiltinServerTlsMode::Automatic);
        assert!(network_default.uses_https());

        let state = Arc::new(Mutex::new(RuntimeState::default()));
        state.lock().unwrap().builtin_server = Some(BuiltinServerStatus {
            config: BuiltinServerConfig {
                enabled: true,
                bind_mode: BuiltinServerBindMode::Custom,
                bind_ip: Some(" 127.0.0.1 ".into()),
                advertise_host: Some("api_key_secret".into()),
                extra_hosts: vec![
                    " 192.168.1.9 ".into(),
                    "::1".into(),
                    "api_key_secret".into(),
                    "user:pw@invalid".into(),
                ],
                ..Default::default()
            },
            ..Default::default()
        });
        let reader = BuiltinServerReader(Arc::downgrade(&state));
        let summary = serde_json::to_value(reader.summary().expect("summary")).unwrap();
        assert_eq!(summary["bindIp"], "127.0.0.1");
        assert_eq!(summary["tlsMode"], "disabled");
        assert!(summary["advertiseHost"].is_null());
        assert_eq!(
            summary["extraHosts"],
            serde_json::json!(["192.168.1.9", "::1"])
        );
    }
}
