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

use crate::{
    DeviceIdentity, RegisteredRootId, RemoteClientError, RemoteHostConnection, RootId,
    ServerDirectorySnapshot, ServerHostEntry, ServerPeerId, link::Link,
};
use maka_remote_pairing::{DevicePublicKey, RelayEndpoint, parse_peer_id, valid_relay_bearer};
use maka_remote_transport::{
    PeerEndpoint, Relay, RelayAuthRejected, ServerApiRelayTransport, ServerProfile,
    ServerRelayTarget, TlsTrust, is_authenticated_https_fallback, lookup_relay_grant,
};
use reqwest::{Client, RequestBuilder, StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::BTreeMap, io, net::IpAddr, path::Path, sync::Arc, time::Duration};
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum ServerReadError {
    #[error("Maka Server URL must be an HTTPS origin or a loopback HTTP origin")]
    InvalidOrigin,
    #[error("Maka Server custom TLS trust requires HTTPS")]
    InsecureTrust,
    #[error("Maka Server TLS configuration failed")]
    Tls(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("invalid Maka Server Bearer token")]
    InvalidToken,
    #[error("invalid mirror session ID")]
    InvalidSessionId,
    #[error("Maka Server returned {0}")]
    Status(StatusCode),
    #[error("Maka Server relay request failed")]
    Relay(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error(
        "relay access grant expired; reconnect on the local network or re-scan a Maka Server invitation"
    )]
    RelayGrantExpired,
    #[error("Maka Server HTTP request failed")]
    Http(#[source] reqwest::Error),
    #[error("invalid Maka Server JSON")]
    Json(#[from] serde_json::Error),
    #[error("Maka Server background task failed")]
    DecodeTask(#[from] tokio::task::JoinError),
    #[error("invalid Maka Server certificate SHA-256 pin")]
    InvalidPin,
    #[error("could not access saved Maka Server membership")]
    Storage(#[from] io::Error),
}

impl ServerReadError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Status(StatusCode::UNAUTHORIZED))
    }

    pub fn is_auth_rejected(&self) -> bool {
        matches!(
            self,
            Self::Status(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        )
    }
}

#[derive(Debug, Default)]
pub struct MirrorReadFilter<'a> {
    pub repo_identity: Option<&'a str>,
    pub root_id: Option<&'a RegisteredRootId>,
    /// Pass the previous page's `nextCursor` when it contains a cursor.
    pub cursor: Option<&'a Value>,
    pub limit: Option<u32>,
}

#[derive(Clone)]
/// Authenticated access to the Maka Server directory and read-only mirror.
pub struct MakaServerReadClient {
    origin: Url,
    http: Client,
    relay: Option<Arc<ServerApiRelayTransport>>,
}

impl MakaServerReadClient {
    pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
    pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
    pub fn new(server_url: &str, trust: TlsTrust) -> Result<Self, ServerReadError> {
        Self::new_with_insecure_http(server_url, trust, false)
    }

    pub fn new_with_insecure_http(
        server_url: &str,
        trust: TlsTrust,
        allow_insecure_http: bool,
    ) -> Result<Self, ServerReadError> {
        let origin =
            normalize_server_origin(server_url, trust != TlsTrust::System, allow_insecure_http)?;
        let tls = trust.client_config(&origin).map_err(ServerReadError::Tls)?;
        let http = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Self::CONNECT_TIMEOUT)
            .timeout(Self::REQUEST_TIMEOUT)
            .tls_backend_preconfigured(tls)
            .build()
            .map_err(http_error)?;
        Ok(Self {
            origin,
            http,
            relay: None,
        })
    }

    pub async fn via_relay(target: ServerRelayTarget) -> Result<Self, ServerReadError> {
        Self::via_relay_with_identity(target, None).await
    }

    pub async fn via_relay_with_identity(
        target: ServerRelayTarget,
        identity: Option<&DeviceIdentity>,
    ) -> Result<Self, ServerReadError> {
        let relay = ServerApiRelayTransport::bind_with_identity(target, identity)
            .await
            .map_err(ServerReadError::Relay)?;
        Ok(Self {
            origin: relay.origin(),
            http: relay.request_client().map_err(ServerReadError::Relay)?,
            relay: Some(Arc::new(relay)),
        })
    }

    pub fn from_relay_endpoint(
        endpoint: Arc<PeerEndpoint>,
        server_peer_id: &str,
    ) -> Result<Self, ServerReadError> {
        let relay = ServerApiRelayTransport::from_endpoint(endpoint, server_peer_id)
            .map_err(ServerReadError::Relay)?;
        Ok(Self {
            origin: relay.origin(),
            http: relay.request_client().map_err(ServerReadError::Relay)?,
            relay: Some(Arc::new(relay)),
        })
    }

    pub fn relay_endpoint(&self) -> Option<Arc<PeerEndpoint>> {
        self.relay.as_ref().map(|relay| relay.endpoint())
    }

    pub fn is_relay_backed(&self) -> bool {
        self.relay.is_some()
    }

    pub fn is_relay_closed(&self) -> bool {
        self.relay.as_ref().is_some_and(|relay| relay.is_closed())
    }

    pub fn has_relay_auth_denied(&self) -> bool {
        self.relay
            .as_ref()
            .is_some_and(|relay| relay.has_relay_auth_denied())
    }

    pub fn has_newer_valid_grant(&self, now_unix_secs: u64, next_relays: &[Relay]) -> bool {
        self.relay
            .as_ref()
            .is_some_and(|relay| relay.has_newer_valid_grant(now_unix_secs, next_relays))
    }

    pub fn grant_needs_rotation(&self, now_unix_secs: u64, next_relays: &[Relay]) -> bool {
        self.relay
            .as_ref()
            .is_some_and(|relay| relay.grant_needs_rotation(now_unix_secs, next_relays))
    }

    fn same_relay_transport(&self, other: &Self) -> bool {
        match (&self.relay, &other.relay) {
            (Some(a), Some(b)) => a.shares_endpoint(b),
            _ => false,
        }
    }

    pub async fn close_relay(&self) {
        if let Some(relay) = &self.relay {
            relay.close().await;
        }
    }

    pub async fn close_relay_if_exclusive(&self) {
        if let Some(relay) = &self.relay {
            relay.close_if_exclusive().await;
        }
    }

    pub async fn connect(
        candidates: &[String],
        pin: Option<&str>,
        allow_insecure_http: bool,
        relay: Option<ServerRelayTarget>,
    ) -> Result<Self, ServerReadError> {
        let (client, _) = probe_fastest_client(candidates, pin, allow_insecure_http, relay).await?;
        Ok(client)
    }

    pub async fn directory(&self, token: &str) -> Result<ServerDirectorySnapshot, ServerReadError> {
        self.json(self.get(token, &["directory"], [])?).await
    }

    pub async fn mirror_projects(&self, token: &str) -> Result<Value, ServerReadError> {
        self.json(self.get(token, &["mirror", "projects"], [])?)
            .await
    }

    pub async fn mirror_sessions(
        &self,
        token: &str,
        filter: MirrorReadFilter<'_>,
    ) -> Result<Value, ServerReadError> {
        let cursor = filter.cursor.map(Value::to_string);
        let limit = filter.limit.map(|value| value.to_string());
        self.json(self.get(
            token,
            &["mirror", "sessions"],
            [
                ("repo_identity", filter.repo_identity),
                ("root_id", filter.root_id.map(RegisteredRootId::as_str)),
                ("cursor", cursor.as_deref()),
                ("limit", limit.as_deref()),
            ],
        )?)
        .await
    }

    /// Pass the previous page's non-null `nextCursor` to resume the transcript.
    /// A history change expires the cursor (409). A message that exceeds an empty page returns 413.
    pub async fn mirror_transcript(
        &self,
        token: &str,
        root: &RegisteredRootId,
        session: &str,
        cursor: Option<&Value>,
        limit: Option<u32>,
    ) -> Result<Value, ServerReadError> {
        if matches!(session, "" | "." | "..") {
            return Err(ServerReadError::InvalidSessionId);
        }
        let cursor = cursor.map(Value::to_string);
        let limit = limit.map(|value| value.to_string());
        self.json(self.get(
            token,
            &["mirror", "sessions", root.as_str(), session],
            [("cursor", cursor.as_deref()), ("limit", limit.as_deref())],
        )?)
        .await
    }

    pub async fn mirror_search(
        &self,
        token: &str,
        query: &str,
        limit: Option<u32>,
    ) -> Result<Value, ServerReadError> {
        let limit = limit.map(|value| value.to_string());
        self.json(self.get(
            token,
            &["mirror", "search"],
            [("q", Some(query)), ("limit", limit.as_deref())],
        )?)
        .await
    }

    fn get<'a>(
        &self,
        token: &str,
        path: &[&str],
        query: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<RequestBuilder, ServerReadError> {
        if !valid_relay_bearer(token) {
            return Err(ServerReadError::InvalidToken);
        }
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("validated HTTP(S) origin")
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(path.iter().copied());
        for (key, value) in query {
            if let Some(value) = value {
                url.query_pairs_mut().append_pair(key, value);
            }
        }
        Ok(self.http.get(url).bearer_auth(token))
    }

    pub async fn enroll(
        &self,
        identity: &DeviceIdentity,
        invite: &str,
        display_name: &str,
    ) -> Result<String, ServerReadError> {
        Ok(self
            .enroll_joined(identity, invite, display_name)
            .await?
            .device_token)
    }

    async fn enroll_joined(
        &self,
        identity: &DeviceIdentity,
        invite: &str,
        display_name: &str,
    ) -> Result<EnrolledDevice, ServerReadError> {
        if !valid_relay_bearer(invite) {
            return Err(ServerReadError::InvalidToken);
        }
        let proof = hex::encode(identity.sign_enrollment(format!("device\n{invite}").as_bytes()));
        let url = self
            .origin
            .join("/api/v1/devices/join")
            .expect("static API path");
        self.json(
            self.http
                .post(url)
                .bearer_auth(invite)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(serde_json::to_vec(&serde_json::json!({
                    "peerId": identity.public_key().to_string(),
                    "displayName": display_name,
                    "proof": proof,
                }))?),
        )
        .await
    }

    pub async fn revoke_host(
        &self,
        token: &str,
        root_id: &str,
        purge_mirror: bool,
    ) -> Result<bool, ServerReadError> {
        if !valid_relay_bearer(token) {
            return Err(ServerReadError::InvalidToken);
        }
        #[derive(Deserialize)]
        struct Revoked {
            revoked: bool,
        }
        let url = self
            .origin
            .join("/api/v1/hosts/revoke")
            .expect("static API path");
        let mut req = self
            .http
            .post(url)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&serde_json::json!({
                "rootId": root_id,
                "purgeMirror": purge_mirror,
            }))?);
        if purge_mirror {
            req = req.timeout(Duration::from_secs(60));
        }
        Ok(self.json::<Revoked>(req).await?.revoked)
    }

    pub async fn revoke_device(&self, token: &str, peer_id: &str) -> Result<bool, ServerReadError> {
        if !valid_relay_bearer(token) {
            return Err(ServerReadError::InvalidToken);
        }
        #[derive(Deserialize)]
        struct Revoked {
            revoked: bool,
        }
        let url = self
            .origin
            .join("/api/v1/devices/revoke")
            .expect("static API path");
        let req = self
            .http
            .post(url)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&serde_json::json!({
                "peerId": peer_id,
            }))?);
        Ok(self.json::<Revoked>(req).await?.revoked)
    }

    async fn health(&self) -> Result<HealthInfo, ServerReadError> {
        let url = self.origin.join("/api/v1/health").expect("static API path");
        self.json::<HealthInfo>(self.http.get(url)).await
    }

    async fn json<T: DeserializeOwned + Send + 'static>(
        &self,
        request: RequestBuilder,
    ) -> Result<T, ServerReadError> {
        let response = match &self.relay {
            Some(relay) => relay
                .send(request, Self::REQUEST_TIMEOUT)
                .await
                .map_err(ServerReadError::Relay)?,
            None => request.send().await.map_err(http_error)?,
        };
        if !response.status().is_success() {
            return Err(ServerReadError::Status(response.status()));
        }
        let body = response.bytes().await.map_err(http_error)?;
        Ok(tokio::task::spawn_blocking(move || serde_json::from_slice(&body)).await??)
    }
}

fn http_error(error: reqwest::Error) -> ServerReadError {
    ServerReadError::Http(error.without_url())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnrolledDevice {
    device_token: String,
    #[serde(default)]
    directory: EnrolledDirectory,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnrolledDirectory {
    #[serde(default)]
    relay_grants: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HealthInfo {
    #[serde(default)]
    ok: bool,
    relay_urls: Vec<RelayEndpoint>,
    #[serde(default)]
    server_urls: Vec<String>,
}

/// Credentials live in the private application support directory, outside
/// both the operation journal and the UI restoration snapshot.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Membership {
    server_profile: Option<ServerProfile>,
    #[serde(default)]
    enrollment_id: Uuid,
    server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    server_urls: Vec<String>,
    device_token: String,
    cert_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    allow_insecure_http: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerEnrollment {
    pub server_url: String,
    #[serde(default)]
    pub server_urls: Vec<String>,
    pub invite_token: String,
    pub cert_sha256: Option<String>,
    pub device_name: String,
    #[serde(default)]
    pub allow_insecure_http: bool,
}

impl ServerEnrollment {
    pub fn from_invite(uri: &str, device_name: String) -> Result<Self, ServerReadError> {
        let link =
            maka_remote_transport::ServerInvitation::parse(uri).map_err(ServerReadError::Relay)?;
        Ok(Self {
            server_url: link.server_url,
            server_urls: link.server_urls,
            invite_token: link.token,
            cert_sha256: link.cert_sha256,
            device_name,
            allow_insecure_http: false,
        })
    }
}

struct ActiveServerState {
    server_profile: Option<ServerProfile>,
    client: MakaServerReadClient,
    candidate_urls: Vec<String>,
    cert_sha256: Option<String>,
    allow_insecure_http: bool,
    persist_path: Option<std::path::PathBuf>,
    grants_dirty: bool,
}

#[derive(Clone)]
pub struct ServerConnection {
    enrollment_id: Uuid,
    identity: Option<DeviceIdentity>,
    state: std::sync::Arc<std::sync::RwLock<ActiveServerState>>,
    /// Serializes disk membership writes against `dispose()` so an in-flight roaming probe
    /// on a retired connection can never resurrect a deleted or replaced `server.json`.
    persist_guard: std::sync::Arc<tokio::sync::Mutex<bool>>,
    rebind_guard: std::sync::Arc<tokio::sync::Mutex<()>>,
    token: std::sync::Arc<str>,
    endpoints: Arc<Mutex<Vec<DirectoryEndpoint>>>,
}

#[derive(Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum MirrorRequest {
    Projects,
    Sessions {
        root_id: Option<RootId>,
        repo_identity: Option<String>,
        cursor: Option<Value>,
    },
    Transcript {
        root_id: RootId,
        session_id: String,
        cursor: Option<Value>,
    },
    Search {
        query: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ServerDeviceDenial {
    #[error("Server revoked access")]
    Revoked,
    #[error("This device is not authorized by Server")]
    NotAuthorized,
}

pub struct ServerDirectory {
    pub hosts: Vec<ServerHostEntry>,
    pub revoked: Vec<RootId>,
    devices: Vec<ServerPeerId>,
    device_host_roots: BTreeMap<ServerPeerId, RootId>,
    revoked_devices: Vec<ServerPeerId>,
    relays: Vec<RelayEndpoint>,
    relay_token: Option<String>,
    relay_grants: BTreeMap<String, String>,
    control_endpoint: Option<Arc<PeerEndpoint>>,
    endpoint_gate: Arc<Mutex<()>>,
    endpoints: Arc<Mutex<Vec<DirectoryEndpoint>>>,
}

struct DirectoryEndpoint {
    device: DevicePublicKey,
    routes: Vec<RelayEndpoint>,
    peer: Arc<PeerEndpoint>,
}

async fn close_evicted_endpoints(peers: Vec<Arc<PeerEndpoint>>) {
    let mut closed: Vec<Arc<PeerEndpoint>> = Vec::new();
    for peer in peers {
        if closed.iter().any(|seen| Arc::ptr_eq(seen, &peer)) {
            continue;
        }
        if !peer.is_closed() {
            peer.close().await;
        }
        closed.push(peer);
    }
}

impl Drop for DirectoryEndpoint {
    fn drop(&mut self) {
        if Arc::strong_count(&self.peer) > 1 || self.peer.is_closed() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let peer = self.peer.clone();
            handle.spawn(async move {
                peer.close().await;
            });
        }
    }
}

impl ServerConnection {
    /// Identifies this device enrollment across restarts and server endpoint changes.
    pub fn enrollment_id(&self) -> Uuid {
        self.enrollment_id
    }

    pub fn server_url(&self) -> String {
        self.state.read().unwrap().client.origin.to_string()
    }

    pub fn relay_endpoint(&self) -> Option<Arc<PeerEndpoint>> {
        self.state.read().unwrap().client.relay_endpoint()
    }

    pub fn candidate_urls(&self) -> Vec<String> {
        self.state.read().unwrap().candidate_urls.clone()
    }

    fn active_client(&self) -> MakaServerReadClient {
        self.state.read().unwrap().client.clone()
    }

    pub async fn load(path: &Path) -> Result<Option<Self>, ServerReadError> {
        Self::load_with_identity(path, None).await
    }

    pub async fn load_with_identity(
        path: &Path,
        identity: Option<&DeviceIdentity>,
    ) -> Result<Option<Self>, ServerReadError> {
        let persist_path = path.to_owned();
        let read_path = persist_path.clone();
        let membership =
            tokio::task::spawn_blocking(move || match std::fs::File::open(&read_path) {
                Ok(file) => {
                    let value: Value = serde_json::from_reader(io::BufReader::new(file))?;
                    let upgrade = value.get("serverProfile").is_none();
                    let mut membership: Membership = serde_json::from_value(value)?;
                    if upgrade || membership.enrollment_id.is_nil() {
                        if membership.enrollment_id.is_nil() {
                            membership.enrollment_id = Uuid::new_v4();
                        }
                        write_membership_atomic_sync(&read_path, &membership)?;
                    }
                    Ok(Some(membership))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(ServerReadError::Storage(error)),
            })
            .await??;
        let Some(membership) = membership else {
            return Ok(None);
        };
        let active = match &membership.server_profile {
            Some(profile) => {
                MakaServerReadClient::via_relay_with_identity(
                    profile.target().map_err(ServerReadError::Relay)?,
                    identity,
                )
                .await?
            }
            None => client(
                &membership.server_url,
                membership.cert_sha256.as_deref(),
                membership.allow_insecure_http,
            )?,
        };
        let candidate_urls = collect_candidate_urls(
            active.origin.as_str(),
            &membership.server_urls,
            membership.cert_sha256.as_deref(),
            membership.allow_insecure_http,
            membership.server_profile.is_some(),
        );
        let initial_endpoints =
            initial_directory_endpoints(&active, membership.server_profile.as_ref());
        Ok(Some(Self {
            identity: identity.cloned(),
            state: std::sync::Arc::new(std::sync::RwLock::new(ActiveServerState {
                server_profile: membership.server_profile,
                client: active,
                candidate_urls,
                cert_sha256: membership.cert_sha256,
                allow_insecure_http: membership.allow_insecure_http,
                persist_path: Some(persist_path),
                grants_dirty: false,
            })),
            persist_guard: std::sync::Arc::new(tokio::sync::Mutex::new(false)),
            rebind_guard: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            enrollment_id: membership.enrollment_id,
            token: membership.device_token.into(),
            endpoints: Arc::new(Mutex::new(initial_endpoints)),
        }))
    }

    pub async fn enroll(
        path: &Path,
        identity: &DeviceIdentity,
        input: ServerEnrollment,
        replacing: Option<&ServerConnection>,
    ) -> Result<Self, ServerReadError> {
        let mut profile =
            ServerProfile::from_url(&input.server_url).map_err(ServerReadError::Relay)?;
        let raw_candidates = merge_raw_candidates(&input.server_url, &input.server_urls);
        let (mut client, server_urls) = if let Some(profile) = &profile {
            let http_candidates = collect_candidate_urls(
                "",
                &input.server_urls,
                input.cert_sha256.as_deref(),
                input.allow_insecure_http,
                true,
            );
            (
                MakaServerReadClient::via_relay_with_identity(
                    profile.target().map_err(ServerReadError::Relay)?,
                    Some(identity),
                )
                .await?,
                http_candidates,
            )
        } else if raw_candidates.len() > 1 {
            let (winner, health) = probe_fastest_client(
                &raw_candidates,
                input.cert_sha256.as_deref(),
                input.allow_insecure_http,
                None,
            )
            .await?;
            let merged = merge_raw_candidates(
                winner.origin.as_str(),
                &[health.server_urls, raw_candidates].concat(),
            );
            let urls = collect_valid_urls(
                winner.origin.as_str(),
                &merged,
                input.cert_sha256.as_deref(),
                input.allow_insecure_http,
            );
            (winner, urls)
        } else {
            let c = client(
                &input.server_url,
                input.cert_sha256.as_deref(),
                input.allow_insecure_http,
            )?;
            let urls = vec![c.origin.to_string()];
            (c, urls)
        };
        let joined = client
            .enroll_joined(identity, &input.invite_token, &input.device_name)
            .await?;
        if let Some(current) = profile.take() {
            let updated = current.with_grants_from(&joined.directory.relay_grants);
            if updated != current {
                // iroh 1.6.0's ActiveRelayActor snapshots the short-lived ServerJoin token at bind.
                // Close the bootstrap transport and rebind with the persisted 30-day Fleet grant
                // so future reconnects never send the expired ServerJoin token.
                client.close_relay().await;
                let target = updated.target().map_err(ServerReadError::Relay)?;
                client =
                    MakaServerReadClient::via_relay_with_identity(target, Some(identity)).await?;
            }
            profile = Some(updated);
        }
        Self::persist_membership(
            path,
            Some(identity.clone()),
            client,
            profile,
            server_urls,
            joined.device_token,
            input.cert_sha256,
            input.allow_insecure_http,
            replacing,
        )
        .await
    }

    /// Enroll in memory without modifying persisted external server membership on disk.
    /// Used to auto-attach Desktop Workbench to its own running Built-in Maka Server.
    pub async fn enroll_ephemeral(
        identity: &DeviceIdentity,
        input: ServerEnrollment,
    ) -> Result<Self, ServerReadError> {
        let client = client(
            &input.server_url,
            input.cert_sha256.as_deref(),
            input.allow_insecure_http,
        )?;
        let token = client
            .enroll(identity, &input.invite_token, &input.device_name)
            .await?;
        Ok(Self::ephemeral(client, token))
    }

    pub fn ephemeral(client: MakaServerReadClient, token: String) -> Self {
        let candidate_urls = if client.relay.is_some() {
            Vec::new()
        } else {
            vec![client.origin.to_string()]
        };
        Self {
            identity: None,
            state: std::sync::Arc::new(std::sync::RwLock::new(ActiveServerState {
                client,
                candidate_urls,
                server_profile: None,
                cert_sha256: None,
                allow_insecure_http: false,
                persist_path: None,
                grants_dirty: false,
            })),
            persist_guard: std::sync::Arc::new(tokio::sync::Mutex::new(false)),
            rebind_guard: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            enrollment_id: Uuid::new_v4(),
            token: token.into(),
            endpoints: Default::default(),
        }
    }

    /// Persist a device token obtained atomically from companion Host+Device enrollment.
    pub async fn save_membership(
        path: &Path,
        server_url: &str,
        server_urls: Vec<String>,
        cert_sha256: Option<String>,
        device_token: String,
        allow_insecure_http: bool,
        replacing: Option<&ServerConnection>,
    ) -> Result<Self, ServerReadError> {
        Self::save_membership_with_identity(
            path,
            server_url,
            server_urls,
            cert_sha256,
            device_token,
            allow_insecure_http,
            replacing,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn save_membership_with_identity(
        path: &Path,
        server_url: &str,
        server_urls: Vec<String>,
        cert_sha256: Option<String>,
        device_token: String,
        allow_insecure_http: bool,
        replacing: Option<&ServerConnection>,
        identity: Option<&DeviceIdentity>,
    ) -> Result<Self, ServerReadError> {
        let profile = ServerProfile::from_url(server_url).map_err(ServerReadError::Relay)?;
        let client = match &profile {
            Some(profile) => {
                MakaServerReadClient::via_relay_with_identity(
                    profile.target().map_err(ServerReadError::Relay)?,
                    identity,
                )
                .await?
            }
            None => client(server_url, cert_sha256.as_deref(), allow_insecure_http)?,
        };
        let urls = collect_candidate_urls(
            client.origin.as_str(),
            &server_urls,
            cert_sha256.as_deref(),
            allow_insecure_http,
            profile.is_some(),
        );
        Self::persist_membership(
            path,
            identity.cloned(),
            client,
            profile,
            urls,
            device_token,
            cert_sha256,
            allow_insecure_http,
            replacing,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_membership(
        path: &Path,
        identity: Option<DeviceIdentity>,
        client: MakaServerReadClient,
        server_profile: Option<ServerProfile>,
        server_urls: Vec<String>,
        token: String,
        cert_sha256: Option<String>,
        allow_insecure_http: bool,
        replacing: Option<&ServerConnection>,
    ) -> Result<Self, ServerReadError> {
        let enrollment_id = Uuid::new_v4();
        let membership = Membership {
            server_profile: server_profile.clone(),
            enrollment_id,
            server_url: client.origin.to_string(),
            server_urls: server_urls.clone(),
            device_token: token.clone(),
            cert_sha256: cert_sha256.clone(),
            allow_insecure_http,
        };
        let previous_guard = match replacing {
            Some(old) => Some(old.persist_guard.clone().lock_owned().await),
            None => None,
        };
        let write_path = path.to_owned();
        // Hold the owned guard inside the blocking thread through persist + retirement so
        // cancelling the outer future cannot release the lock while rename is still in flight.
        tokio::task::spawn_blocking(move || -> Result<(), ServerReadError> {
            let mut previous_guard = previous_guard;
            write_membership_atomic_sync(&write_path, &membership)?;
            if let Some(disposed) = previous_guard.as_mut() {
                **disposed = true;
            }
            Ok(())
        })
        .await??;
        if let Some(old) = replacing {
            old.close_endpoints().await;
        }
        let initial_endpoints = initial_directory_endpoints(&client, server_profile.as_ref());
        Ok(Self {
            identity,
            state: std::sync::Arc::new(std::sync::RwLock::new(ActiveServerState {
                client,
                server_profile,
                candidate_urls: server_urls,
                cert_sha256,
                allow_insecure_http,
                persist_path: Some(path.to_owned()),
                grants_dirty: false,
            })),
            persist_guard: std::sync::Arc::new(tokio::sync::Mutex::new(false)),
            rebind_guard: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            enrollment_id,
            token: token.into(),
            endpoints: Arc::new(Mutex::new(initial_endpoints)),
        })
    }

    async fn maybe_persist_current(&self) -> bool {
        let disposed = self.persist_guard.clone().lock_owned().await;
        if *disposed {
            return true;
        }
        let snapshot = {
            let guard = self.state.read().unwrap();
            guard.persist_path.clone().map(|path| {
                (
                    path,
                    Membership {
                        server_profile: guard.server_profile.clone(),
                        enrollment_id: self.enrollment_id,
                        server_url: guard.client.origin.to_string(),
                        server_urls: guard.candidate_urls.clone(),
                        device_token: self.token.to_string(),
                        cert_sha256: guard.cert_sha256.clone(),
                        allow_insecure_http: guard.allow_insecure_http,
                    },
                )
            })
        };
        let Some((path, membership)) = snapshot else {
            return true;
        };
        match tokio::task::spawn_blocking(move || {
            let _guard = disposed;
            write_membership_atomic_sync(&path, &membership)
        })
        .await
        {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                tracing::warn!(%error, "failed to persist updated Maka Server membership");
                false
            }
            Err(error) => {
                tracing::warn!(%error, "Maka Server membership persistence task failed");
                false
            }
        }
    }

    /// Clear persisted relay grants when membership is explicitly revoked or denied.
    pub async fn clear_relay_grants(&self) {
        let (old_relay, needs_persist) = {
            let mut guard = self.state.write().unwrap();
            let had_grants = guard
                .server_profile
                .as_mut()
                .is_some_and(|profile| !std::mem::take(&mut profile.relay_grants).is_empty());
            if had_grants {
                guard.grants_dirty = true;
            }
            let old = if had_grants && guard.client.is_relay_backed() {
                Some(guard.client.clone())
            } else {
                None
            };
            (old, had_grants || guard.grants_dirty)
        };
        {
            let _gate = self.rebind_guard.lock().await;
            let mut to_close = Vec::new();
            if let Some(ep) = old_relay.and_then(|client| client.relay_endpoint()) {
                to_close.push(ep);
            }
            {
                let mut endpoints = self.endpoints.lock().await;
                to_close.extend(
                    std::mem::take(&mut *endpoints)
                        .into_iter()
                        .map(|e| e.peer.clone()),
                );
            }
            close_evicted_endpoints(to_close).await;
        }
        if needs_persist && self.maybe_persist_current().await {
            self.state.write().unwrap().grants_dirty = false;
        }
    }

    /// Close all relay endpoints owned by this server connection (control + shared dial pool).
    pub async fn close_endpoints(&self) {
        let _gate = self.rebind_guard.lock().await;
        let mut to_close = Vec::new();
        if let Some(ep) = self.active_client().relay_endpoint() {
            to_close.push(ep);
        }
        {
            let mut endpoints = self.endpoints.lock().await;
            to_close.extend(
                std::mem::take(&mut *endpoints)
                    .into_iter()
                    .map(|e| e.peer.clone()),
            );
        }
        close_evicted_endpoints(to_close).await;
    }

    /// Refresh routes on the control relay endpoint and all shared pooled PeerEndpoints
    /// (including idle/pending endpoints when no remote host is currently connected),
    /// then re-probe the fastest server endpoint.
    pub async fn notify_network_change(&self) -> bool {
        let mut to_refresh: Vec<Arc<PeerEndpoint>> = Vec::new();
        if let Some(control) = self.active_client().relay_endpoint()
            && !control.is_closed()
        {
            to_refresh.push(control);
        }
        {
            let mut endpoints = self.endpoints.lock().await;
            endpoints.retain(|entry| !entry.peer.is_closed());
            for entry in endpoints.iter() {
                if !to_refresh.iter().any(|ep| Arc::ptr_eq(ep, &entry.peer)) {
                    to_refresh.push(entry.peer.clone());
                }
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for peer in to_refresh {
            tasks.spawn(async move {
                peer.network_change().await;
            });
        }
        while tasks.join_next().await.is_some() {}
        self.reprobe_fastest().await
    }

    async fn update_server_urls_from_health(&self, reported: &[String]) {
        if reported.is_empty() {
            return;
        }
        let changed = {
            let mut guard = self.state.write().unwrap();
            if guard.persist_path.is_none() {
                // Ephemeral loopback built-in server attachment stays pinned to loopback.
                return;
            }
            let primary = if guard.client.is_relay_backed() {
                String::new()
            } else {
                guard.client.origin.to_string()
            };
            let mut combined = guard.candidate_urls.clone();
            combined.extend(reported.iter().cloned());
            let merged = collect_candidate_urls(
                &primary,
                &combined,
                guard.cert_sha256.as_deref(),
                guard.allow_insecure_http,
                guard.server_profile.is_some(),
            );
            if merged != guard.candidate_urls {
                guard.candidate_urls = merged;
                true
            } else {
                false
            }
        };
        if changed {
            let _ = self.maybe_persist_current().await;
        }
    }

    async fn register_endpoint(&self, peer: &Arc<PeerEndpoint>, routes: Vec<RelayEndpoint>) {
        let mut sorted = routes;
        sorted.sort_unstable_by(|a, b| a.url.cmp(&b.url));
        let mut evicted = Vec::new();
        {
            let mut endpoints = self.endpoints.lock().await;
            endpoints.retain(|entry| {
                let keep = !entry.peer.is_closed()
                    && !Arc::ptr_eq(&entry.peer, peer)
                    && entry.device != peer.local_key();
                if !keep && !Arc::ptr_eq(&entry.peer, peer) && !entry.peer.is_closed() {
                    evicted.push(entry.peer.clone());
                }
                keep
            });
            endpoints.push(DirectoryEndpoint {
                device: peer.local_key(),
                routes: sorted,
                peer: peer.clone(),
            });
        }
        close_evicted_endpoints(evicted).await;
    }

    async fn find_reusable_control_endpoint(
        &self,
        profile: &ServerProfile,
        now_secs: u64,
        next_relays: &[Relay],
        exclude: Option<&Arc<PeerEndpoint>>,
        require_latest_grant: bool,
    ) -> Option<Arc<PeerEndpoint>> {
        let device = self.identity.as_ref()?.public_key();
        // Read-only candidate selection: never silently drop live/auth-denied endpoints from
        // the pool here so callers' explicit eviction paths always close them before rebinding.
        let endpoints = self.endpoints.lock().await;
        endpoints.iter().find_map(|entry| {
            if entry.device != device
                || entry.peer.is_closed()
                || entry.peer.has_relay_auth_denied()
            {
                return None;
            }
            let peer = entry.peer.clone();
            if exclude.is_some_and(|bad| Arc::ptr_eq(&peer, bad)) {
                return None;
            }
            if profile
                .control_relays
                .iter()
                .all(|route| peer.has_route(route))
                && !peer.grant_needs_rotation(now_secs, next_relays)
                && (!require_latest_grant || !peer.has_newer_valid_grant(now_secs, next_relays))
            {
                Some(peer)
            } else {
                None
            }
        })
    }

    /// Rebind the relay-backed control client when the current endpoint was closed or bound with
    /// an older grant than what is already stored in memory. Never swallows bind failures.
    async fn try_rebind_with_newer_grant(
        &self,
        failed_client: &MakaServerReadClient,
    ) -> Result<bool, ServerReadError> {
        let _rebind = self.rebind_guard.lock().await;
        let (current, profile) = {
            let guard = self.state.read().unwrap();
            (guard.client.clone(), guard.server_profile.clone())
        };
        if !current.same_relay_transport(failed_client) {
            return Ok(true);
        }
        let Some(profile) = profile else {
            return Ok(false);
        };
        let target = profile.target().map_err(ServerReadError::Relay)?;
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if !current.is_relay_closed() && !current.has_newer_valid_grant(now_secs, &target.relays) {
            return Ok(false);
        }
        let failed_ep = current.relay_endpoint();
        if let Some(reusable) = self
            .find_reusable_control_endpoint(
                &profile,
                now_secs,
                &target.relays,
                failed_ep.as_ref(),
                true,
            )
            .await
            && let Ok(shared) = MakaServerReadClient::from_relay_endpoint(
                reusable.clone(),
                &profile.control_peer_id,
            )
        {
            let mut evicted = Vec::new();
            if let Some(failed) = &failed_ep
                && !Arc::ptr_eq(failed, &reusable)
            {
                let mut endpoints = self.endpoints.lock().await;
                endpoints.retain(|entry| !Arc::ptr_eq(&entry.peer, failed));
                evicted.push(failed.clone());
            }
            {
                let mut guard = self.state.write().unwrap();
                guard.client = shared;
            }
            close_evicted_endpoints(evicted).await;
            return Ok(true);
        }
        let device = failed_ep
            .as_ref()
            .map(|ep| ep.local_key())
            .or_else(|| self.identity.as_ref().map(|id| id.public_key()));
        let mut evicted = Vec::new();
        if let Some(failed) = &failed_ep {
            evicted.push(failed.clone());
        }
        {
            let mut endpoints = self.endpoints.lock().await;
            endpoints.retain(|entry| {
                let drop_entry = failed_ep
                    .as_ref()
                    .is_some_and(|failed| Arc::ptr_eq(&entry.peer, failed))
                    || device.is_some_and(|dev| entry.device == dev);
                if drop_entry {
                    evicted.push(entry.peer.clone());
                }
                !drop_entry
            });
        }
        // Always close evicted endpoints directly from the pool before binding a replacement
        // with the same DeviceIdentity, never relying on ServerApiRelayTransport::owned_endpoint.
        close_evicted_endpoints(evicted).await;
        let fresh =
            MakaServerReadClient::via_relay_with_identity(target, self.identity.as_ref()).await?;
        if let Some(ep) = fresh.relay_endpoint() {
            self.register_endpoint(&ep, profile.control_relays.clone())
                .await;
        }
        self.state.write().unwrap().client = fresh;
        Ok(true)
    }

    /// Re-race all known server endpoints (including server-authenticated HTTPS fallback for
    /// relay-profile members recovering from an expired grant, or relay fallback when HTTPS leaves
    /// the LAN) and switch to a reachable transport.
    pub async fn reprobe_fastest(&self) -> bool {
        let (candidates, cert_sha256, allow_insecure_http, is_ephemeral, server_profile, is_relay) = {
            let guard = self.state.read().unwrap();
            let filtered = collect_candidate_urls(
                "",
                &guard.candidate_urls,
                guard.cert_sha256.as_deref(),
                guard.allow_insecure_http,
                guard.server_profile.is_some(),
            );
            (
                filtered,
                guard.cert_sha256.clone(),
                guard.allow_insecure_http,
                guard.persist_path.is_none(),
                guard.server_profile.clone(),
                guard.client.is_relay_backed(),
            )
        };
        if is_ephemeral {
            return false;
        }
        let has_profile = server_profile.is_some();
        let can_probe_http =
            !candidates.is_empty() && (is_relay || candidates.len() > 1 || has_profile);
        if can_probe_http
            && let Ok((winner, health)) = probe_fastest_client(
                &candidates,
                cert_sha256.as_deref(),
                if has_profile {
                    false
                } else {
                    allow_insecure_http
                },
                None,
            )
            .await
        {
            let previous = {
                let mut guard = self.state.write().unwrap();
                let winner_url = winner.origin.to_string();
                let prev = std::mem::replace(&mut guard.client, winner);
                if !health.server_urls.is_empty() {
                    let mut combined = guard.candidate_urls.clone();
                    combined.extend(health.server_urls);
                    let merged = collect_candidate_urls(
                        &winner_url,
                        &combined,
                        guard.cert_sha256.as_deref(),
                        guard.allow_insecure_http,
                        guard.server_profile.is_some(),
                    );
                    if merged != guard.candidate_urls {
                        guard.candidate_urls = merged;
                    }
                }
                prev
            };
            if let Some(ep) = previous.relay_endpoint() {
                drop(previous);
                // Keep healthy shared endpoints open for the pool and live peer links;
                // close only if this transport held the sole remaining reference.
                if Arc::strong_count(&ep) == 1 {
                    ep.close().await;
                }
            }
            let _ = self.maybe_persist_current().await;
            return true;
        }
        if !is_relay
            && let Some(profile) = server_profile
            && let Ok(target) = profile.target()
        {
            let _rebind = self.rebind_guard.lock().await;
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if let Some(reusable) = self
                .find_reusable_control_endpoint(&profile, now_secs, &target.relays, None, false)
                .await
                && let Ok(shared) =
                    MakaServerReadClient::from_relay_endpoint(reusable, &profile.control_peer_id)
            {
                self.state.write().unwrap().client = shared;
                return true;
            }
            if let Some(device) = self.identity.as_ref().map(|id| id.public_key()) {
                let mut evicted = Vec::new();
                {
                    let mut endpoints = self.endpoints.lock().await;
                    endpoints.retain(|entry| {
                        let drop_entry = entry.device == device;
                        if drop_entry {
                            evicted.push(entry.peer.clone());
                        }
                        !drop_entry
                    });
                }
                close_evicted_endpoints(evicted).await;
            }
            if let Ok(relay_client) =
                MakaServerReadClient::via_relay_with_identity(target, self.identity.as_ref()).await
            {
                if let Some(ep) = relay_client.relay_endpoint() {
                    self.register_endpoint(&ep, profile.control_relays.clone())
                        .await;
                }
                self.state.write().unwrap().client = relay_client;
                return true;
            }
        }
        false
    }

    async fn run_with_failover<T, F, Fut>(&self, op: F) -> Result<T, ServerReadError>
    where
        F: Fn(MakaServerReadClient) -> Fut,
        Fut: std::future::Future<Output = Result<T, ServerReadError>>,
    {
        let current = self.active_client();
        match op(current.clone()).await {
            Ok(value) => Ok(value),
            Err(err @ ServerReadError::Status(StatusCode::UNAUTHORIZED)) => {
                self.clear_relay_grants().await;
                Err(err)
            }
            Err(mut err @ (ServerReadError::Http(_) | ServerReadError::Relay(_))) => {
                let mut auth_denied = matches!(&err, ServerReadError::Relay(cause) if cause.is::<RelayAuthRejected>())
                    || current.has_relay_auth_denied();
                if current.is_relay_backed()
                    && (auth_denied || current.is_relay_closed())
                    && self.try_rebind_with_newer_grant(&current).await?
                {
                    let rebound = self.active_client();
                    match op(rebound.clone()).await {
                        Ok(value) => return Ok(value),
                        Err(e @ ServerReadError::Status(StatusCode::UNAUTHORIZED)) => {
                            self.clear_relay_grants().await;
                            return Err(e);
                        }
                        Err(e @ (ServerReadError::Http(_) | ServerReadError::Relay(_))) => {
                            auth_denied = matches!(&e, ServerReadError::Relay(cause) if cause.is::<RelayAuthRejected>())
                                || rebound.has_relay_auth_denied();
                            err = e;
                        }
                        Err(e) => return Err(e),
                    }
                }
                if self.reprobe_fastest().await {
                    let next = self.active_client();
                    match op(next).await {
                        Ok(value) => Ok(value),
                        Err(e @ ServerReadError::Status(StatusCode::UNAUTHORIZED)) => {
                            self.clear_relay_grants().await;
                            Err(e)
                        }
                        Err(e) => Err(e),
                    }
                } else if auth_denied {
                    Err(ServerReadError::RelayGrantExpired)
                } else {
                    Err(err)
                }
            }
            Err(err) => Err(err),
        }
    }

    pub async fn remove(
        path: &Path,
        retiring: Option<&ServerConnection>,
    ) -> Result<(), ServerReadError> {
        let previous_guard = match retiring {
            Some(old) => Some(old.persist_guard.clone().lock_owned().await),
            None => None,
        };
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(), ServerReadError> {
            let mut previous_guard = previous_guard;
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(ServerReadError::Storage(error)),
            }
            if let Some(disposed) = previous_guard.as_mut() {
                **disposed = true;
            }
            Ok(())
        })
        .await??;
        if let Some(old) = retiring {
            old.close_endpoints().await;
        }
        Ok(())
    }

    pub async fn server_update(&self, request: Value) -> Result<Value, ServerReadError> {
        let client = self.active_client();
        let url = client
            .origin
            .join("/api/v1/server/update")
            .expect("static API path");
        let request = client
            .http
            .post(url)
            .bearer_auth(&*self.token)
            .timeout(Duration::from_secs(90))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&request)?);
        client.json(request).await
    }

    pub async fn snapshot(&self) -> Result<ServerDirectorySnapshot, ServerReadError> {
        let token = self.token.clone();
        self.run_with_failover(move |c| {
            let token = token.clone();
            async move { c.directory(&token).await }
        })
        .await
    }

    pub async fn revoke_host(
        &self,
        root_id: &str,
        purge_mirror: bool,
    ) -> Result<bool, ServerReadError> {
        let token = self.token.clone();
        let root_id = root_id.to_owned();
        self.run_with_failover(move |c| {
            let token = token.clone();
            let root_id = root_id.clone();
            async move { c.revoke_host(&token, &root_id, purge_mirror).await }
        })
        .await
    }

    pub async fn revoke_device(&self, peer_id: &str) -> Result<bool, ServerReadError> {
        let token = self.token.clone();
        let peer_id = peer_id.to_owned();
        self.run_with_failover(move |c| {
            let token = token.clone();
            let peer_id = peer_id.clone();
            async move { c.revoke_device(&token, &peer_id).await }
        })
        .await
    }

    pub async fn directory(&self) -> Result<ServerDirectory, ServerReadError> {
        self.directory_observed(|| {}, |_, _, _, _| {}).await
    }

    pub async fn directory_observed(
        &self,
        begin: impl Fn(),
        report: impl Fn(&str, bool, &'static str, Option<&ServerReadError>),
    ) -> Result<ServerDirectory, ServerReadError> {
        let token = self.token.clone();
        let begin = &begin;
        let report = &report;
        let (snapshot, health) = self
            .run_with_failover(move |c| {
                let token = token.clone();
                async move {
                    begin();

                    tokio::try_join!(
                        async {
                            let result = c.directory(&token).await;
                            report(
                                c.origin.as_str(),
                                c.is_relay_backed(),
                                "directory",
                                result.as_ref().err(),
                            );
                            result
                        },
                        async {
                            let result = c.health().await;
                            report(
                                c.origin.as_str(),
                                c.is_relay_backed(),
                                "health",
                                result.as_ref().err(),
                            );
                            result
                        }
                    )
                }
            })
            .await?;
        self.update_server_urls_from_health(&health.server_urls)
            .await;
        let revoked = snapshot
            .revoked_hosts
            .into_iter()
            .map(|host| RootId::from(host.root_id))
            .collect::<Vec<_>>();
        let hosts: Vec<ServerHostEntry> = snapshot
            .hosts
            .into_iter()
            .filter(|host| {
                host.revoked_at_ms.is_none()
                    && !revoked
                        .iter()
                        .any(|root| root.as_str() == host.root_id.as_str())
            })
            .collect();
        self.prune_retired_relays(&health.relay_urls, &hosts).await;
        self.refresh_relay_grants(&snapshot.relay_grants).await;
        let mut devices = Vec::new();
        let mut device_host_roots = BTreeMap::new();
        for device in snapshot.devices {
            if device.revoked_at_ms.is_none() {
                if let Some(root_id) = device.host_root_id {
                    device_host_roots.insert(device.peer_id.clone(), RootId::from(root_id));
                }
                devices.push(device.peer_id);
            }
        }
        Ok(ServerDirectory {
            hosts,
            revoked,
            devices,
            device_host_roots,
            revoked_devices: snapshot.revoked_peers,
            relays: health.relay_urls,
            relay_token: snapshot.relay_auth_token,
            relay_grants: snapshot.relay_grants,
            control_endpoint: self.active_client().relay_endpoint(),
            endpoint_gate: self.rebind_guard.clone(),
            endpoints: self.endpoints.clone(),
        })
    }

    async fn prune_retired_relays(
        &self,
        server_relays: &[RelayEndpoint],
        hosts: &[ServerHostEntry],
    ) {
        let mut keep: Vec<RelayEndpoint> = {
            let guard = self.state.read().unwrap();
            guard
                .server_profile
                .as_ref()
                .map(|profile| profile.control_relays.clone())
                .unwrap_or_default()
        };
        for route in server_relays
            .iter()
            .chain(hosts.iter().flat_map(|host| host.relay_urls.iter()))
        {
            if !keep.contains(route) {
                keep.push(route.clone());
            }
        }
        if keep.is_empty() {
            return;
        }
        let control = self.active_client().relay_endpoint();
        if let Some(ep) = &control
            && !ep.is_closed()
        {
            let _ = ep.prune_relays(&keep).await;
        }
        let mut endpoints = self.endpoints.lock().await;
        for entry in endpoints.iter_mut() {
            if entry.peer.is_closed() {
                continue;
            }
            if !control
                .as_ref()
                .is_some_and(|ctrl| Arc::ptr_eq(ctrl, &entry.peer))
            {
                let _ = entry.peer.prune_relays(&keep).await;
            }
            let mut updated = entry.peer.configured_routes();
            updated.sort_unstable_by(|a, b| a.url.cmp(&b.url));
            entry.routes = updated;
        }
    }

    async fn refresh_relay_grants(&self, grants: &BTreeMap<String, String>) {
        if grants.is_empty() {
            return;
        }
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (profile_to_persist, should_rotate_client) = {
            let mut guard = self.state.write().unwrap();
            match &guard.server_profile {
                Some(current) => {
                    let next = current.with_grants_from(grants);
                    let changed = next != *current;
                    if changed {
                        guard.server_profile = Some(next.clone());
                        guard.grants_dirty = true;
                    }
                    // Evaluate rotation across ALL routes currently configured on the live
                    // control_endpoint (control_relays + dynamically inserted Host relays) so
                    // control_endpoint and the shared pool never diverge into dual registrations.
                    let rotate = if let Some(control_ep) = guard.client.relay_endpoint() {
                        if control_ep.is_closed() || control_ep.has_relay_auth_denied() {
                            true
                        } else {
                            let mut all_routes = next.control_relays.clone();
                            for route in control_ep.configured_routes() {
                                if !all_routes.contains(&route) {
                                    all_routes.push(route);
                                }
                            }
                            let all_next_relays: Vec<Relay> = all_routes
                                .iter()
                                .filter_map(|route| {
                                    let grant =
                                        lookup_relay_grant(grants, &route.url).or_else(|| {
                                            lookup_relay_grant(&next.relay_grants, &route.url)
                                        })?;
                                    Relay::new(route, None, Some(grant.to_owned())).ok()
                                })
                                .collect();
                            control_ep.grant_needs_rotation(now_secs, &all_next_relays)
                        }
                    } else {
                        false
                    };
                    let persist = (changed || guard.grants_dirty).then_some(next.clone());
                    (persist, rotate.then_some(next))
                }
                None => (None, None),
            }
        };
        if profile_to_persist.is_some() && self.maybe_persist_current().await {
            self.state.write().unwrap().grants_dirty = false;
        }
        let _gate = self.rebind_guard.lock().await;
        if let Some(profile) = should_rotate_client
            && let Ok(target) = profile.target()
        {
            let old_control = self.active_client().relay_endpoint();
            let device = old_control
                .as_ref()
                .map(|ep| ep.local_key())
                .or_else(|| self.identity.as_ref().map(|id| id.public_key()));
            let mut evicted = Vec::new();
            if let Some(old) = &old_control {
                evicted.push(old.clone());
            }
            {
                let mut endpoints = self.endpoints.lock().await;
                endpoints.retain(|entry| {
                    let drop_entry = old_control
                        .as_ref()
                        .is_some_and(|old| Arc::ptr_eq(&entry.peer, old))
                        || device.is_some_and(|dev| entry.device == dev);
                    if drop_entry {
                        evicted.push(entry.peer.clone());
                    }
                    !drop_entry
                });
            }
            // Unconditionally close the expiring/auth-denied endpoint directly from the pool
            // before binding a replacement with the same DeviceIdentity, even when the control
            // wrapper borrowed it via from_relay_endpoint (owned_endpoint == false) or live
            // PeerLinks still hold strong Arc references.
            close_evicted_endpoints(evicted).await;
            match MakaServerReadClient::via_relay_with_identity(target, self.identity.as_ref())
                .await
            {
                Ok(fresh) => {
                    if let Some(ep) = fresh.relay_endpoint() {
                        self.register_endpoint(&ep, profile.control_relays.clone())
                            .await;
                    }
                    self.state.write().unwrap().client = fresh;
                }
                Err(error) => {
                    tracing::warn!(%error, "failed to rebind relay client after grant rotation");
                }
            }
        }
        let active_control = self.active_client().relay_endpoint();
        let mut evicted = Vec::new();
        {
            let mut endpoints = self.endpoints.lock().await;
            endpoints.retain(|entry| {
                if active_control
                    .as_ref()
                    .is_some_and(|ctrl| Arc::ptr_eq(ctrl, &entry.peer))
                {
                    let keep = !entry.peer.is_closed() && !entry.peer.has_relay_auth_denied();
                    if !keep && !entry.peer.is_closed() {
                        evicted.push(entry.peer.clone());
                    }
                    return keep;
                }
                let keep = if entry.peer.is_closed() || entry.peer.has_relay_auth_denied() {
                    false
                } else {
                    let next_relays: Vec<Relay> = entry
                        .routes
                        .iter()
                        .filter_map(|route| {
                            let grant = lookup_relay_grant(grants, &route.url)?;
                            Relay::new(route, None, Some(grant.to_owned())).ok()
                        })
                        .collect();
                    // Evict near-expiry or auth-denied cached endpoints and close them directly so
                    // the next dial can bind a fresh PeerEndpoint with the rotated grant without
                    // overlapping registrations for the same DeviceIdentity at iroh-relay.
                    !entry.peer.grant_needs_rotation(now_secs, &next_relays)
                };
                if !keep && !entry.peer.is_closed() {
                    evicted.push(entry.peer.clone());
                }
                keep
            });
        }
        close_evicted_endpoints(evicted).await;
    }

    /// Return a discriminated status across the native/JS boundary so clients
    /// can restart an expired page without parsing error messages.
    pub async fn mirror(&self, request: MirrorRequest) -> Result<Value, ServerReadError> {
        let result = self
            .run_with_failover(|client| {
                let token = self.token.clone();
                let request = &request;
                async move { mirror_once(&client, &token, request).await }
            })
            .await;
        match result {
            Ok(value) => Ok(serde_json::json!({"kind":"ready","value":value})),
            Err(ServerReadError::Status(StatusCode::CONFLICT)) => {
                Ok(serde_json::json!({"kind":"changed"}))
            }
            Err(ServerReadError::Status(StatusCode::PAYLOAD_TOO_LARGE)) => {
                Ok(serde_json::json!({"kind":"too_large"}))
            }
            Err(error) => Err(error),
        }
    }
}

impl ServerDirectory {
    pub const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
    /// Check the snapshot fetched for this attempt, not a cached directory after an auth failure.
    pub fn device_denial(&self, identity: &DeviceIdentity) -> Option<ServerDeviceDenial> {
        let peer = identity.public_key().to_string();
        if self.revoked_devices.iter().any(|id| id.as_str() == peer) {
            Some(ServerDeviceDenial::Revoked)
        } else if !self.devices.iter().any(|id| id.as_str() == peer) {
            Some(ServerDeviceDenial::NotAuthorized)
        } else {
            None
        }
    }

    pub fn device_host_roots(&self) -> &BTreeMap<ServerPeerId, RootId> {
        &self.device_host_roots
    }

    async fn endpoint(
        &self,
        identity: &DeviceIdentity,
        routes: &[RelayEndpoint],
    ) -> Result<Arc<PeerEndpoint>, RemoteClientError> {
        if routes.is_empty() {
            return Err(RemoteClientError::NoNativeRoute);
        }
        let mut routes = routes
            .iter()
            .map(|route| {
                let token = lookup_relay_grant(&self.relay_grants, &route.url)
                    .map(str::to_owned)
                    .or_else(|| {
                        if self.relays.contains(route) {
                            self.relay_token.clone()
                        } else {
                            None
                        }
                    });
                (route.clone(), token)
            })
            .collect::<Vec<_>>();
        routes.sort_unstable_by(|(a, _), (b, _)| a.url.cmp(&b.url));
        let relays = routes
            .iter()
            .map(|(route, token)| Relay::new(route, None, token.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(RemoteClientError::Transport)?;
        let device = identity.public_key();
        // Serialize endpoint lifecycle mutations with control-plane rotation/rebind so a
        // concurrent dial never observes a transiently empty pool and double-binds.
        let _gate = self.endpoint_gate.lock().await;
        let mut endpoints = self.endpoints.lock().await;
        let mut evicted = Vec::new();
        endpoints.retain(|entry| {
            let keep = !entry.peer.is_closed() && !entry.peer.has_relay_auth_denied();
            if !keep && !entry.peer.is_closed() {
                evicted.push(entry.peer.clone());
            }
            keep
        });
        // Reuse the live control_endpoint or the single shared long-lived PeerEndpoint for this
        // DeviceIdentity and dynamically register any missing relay routes on it so we never
        // self-preempt on iroh-relay and never cold-start a new endpoint inside DIAL_TIMEOUT.
        if let Some(control) = &self.control_endpoint
            && control.local_key() == device
            && !control.is_closed()
        {
            if control.has_relay_auth_denied() {
                // Never bind a second same-DeviceIdentity endpoint while an auth-denied
                // control_endpoint is still open.
                evicted.push(control.clone());
            } else {
                control
                    .ensure_relays(&relays)
                    .await
                    .map_err(RemoteClientError::Transport)?;
                let mut updated_routes = control.configured_routes();
                updated_routes.sort_unstable_by(|a, b| a.url.cmp(&b.url));
                if let Some(entry) = endpoints.iter_mut().find(|e| Arc::ptr_eq(&e.peer, control)) {
                    entry.routes = updated_routes;
                } else {
                    endpoints.retain(|e| {
                        let keep = e.device != device;
                        if !keep && !Arc::ptr_eq(&e.peer, control) && !e.peer.is_closed() {
                            evicted.push(e.peer.clone());
                        }
                        keep
                    });
                    endpoints.push(DirectoryEndpoint {
                        device,
                        routes: updated_routes,
                        peer: control.clone(),
                    });
                }
                drop(endpoints);
                close_evicted_endpoints(evicted).await;
                return Ok(control.clone());
            }
        }
        if let Some(entry) = endpoints.iter_mut().find(|entry| entry.device == device) {
            let peer = entry.peer.clone();
            peer.ensure_relays(&relays)
                .await
                .map_err(RemoteClientError::Transport)?;
            let mut updated_routes = peer.configured_routes();
            updated_routes.sort_unstable_by(|a, b| a.url.cmp(&b.url));
            entry.routes = updated_routes;
            drop(endpoints);
            close_evicted_endpoints(evicted).await;
            return Ok(peer);
        }
        close_evicted_endpoints(evicted).await;
        let route_keys: Vec<RelayEndpoint> =
            routes.iter().map(|(route, _)| route.clone()).collect();
        // A second registration of the same endpoint ID at a relay deactivates the first.
        let peer = Arc::new(
            PeerEndpoint::bind(identity, &relays, false)
                .await
                .map_err(RemoteClientError::Transport)?,
        );
        endpoints.push(DirectoryEndpoint {
            device,
            routes: route_keys,
            peer: peer.clone(),
        });
        Ok(peer)
    }

    pub async fn connect(
        &self,
        identity: &DeviceIdentity,
        host: &ServerHostEntry,
    ) -> Result<RemoteHostConnection, RemoteClientError> {
        let dial = async {
            let key = parse_peer_id(host.peer_id.as_str())?;
            let endpoint = self.endpoint(identity, &host.relay_urls).await?;
            crate::DialStage::enter_route(&endpoint, host.peer_id.as_str());
            let peer = endpoint
                .connect_routes(&key, &host.relay_urls)
                .await
                .map_err(|cause| {
                    if cause.is::<maka_remote_transport::LocalAccessBlocked>() {
                        RemoteClientError::LocalAccessBlocked
                    } else if cause.is::<maka_remote_transport::PeerAccessRevoked>() {
                        RemoteClientError::PeerAccessRevoked
                    } else {
                        match cause.downcast::<RelayAuthRejected>() {
                            Ok(rejected) => RemoteClientError::RelayAuth(*rejected),
                            Err(cause) => RemoteClientError::Transport(cause),
                        }
                    }
                })?;
            RemoteHostConnection::connect(
                Link::peer(endpoint, peer),
                host.root_id.as_str(),
                identity.public_key().to_string().into(),
            )
            .await
            .map_err(|cause| match cause {
                RemoteClientError::LocalAccessBlocked | RemoteClientError::PeerAccessRevoked => {
                    cause
                }
                _ => RemoteClientError::HostHandshakeFailed(Box::new(cause)),
            })
        };
        tokio::time::timeout(Self::DIAL_TIMEOUT, dial)
            .await
            .map_err(|error| {
                RemoteClientError::Io(io::Error::new(io::ErrorKind::TimedOut, error))
            })?
    }
}

async fn mirror_once(
    c: &MakaServerReadClient,
    token: &str,
    req: &MirrorRequest,
) -> Result<Value, ServerReadError> {
    match req {
        MirrorRequest::Projects => c.mirror_projects(token).await,
        MirrorRequest::Sessions {
            root_id,
            repo_identity,
            cursor,
        } => {
            let root = root_id
                .clone()
                .map(TryInto::try_into)
                .transpose()
                .map_err(|_| ServerReadError::InvalidSessionId)?;
            c.mirror_sessions(
                token,
                MirrorReadFilter {
                    root_id: root.as_ref(),
                    repo_identity: repo_identity.as_deref(),
                    cursor: cursor.as_ref(),
                    limit: Some(100),
                },
            )
            .await
        }
        MirrorRequest::Transcript {
            root_id,
            session_id,
            cursor,
        } => {
            let root = root_id
                .clone()
                .try_into()
                .map_err(|_| ServerReadError::InvalidSessionId)?;
            c.mirror_transcript(token, &root, session_id, cursor.as_ref(), Some(100))
                .await
        }
        MirrorRequest::Search { query } => c.mirror_search(token, query, Some(50)).await,
    }
}

fn write_membership_atomic_sync(
    path: &Path,
    membership: &Membership,
) -> Result<(), ServerReadError> {
    let parent = path.parent().expect("membership path has a parent");
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, membership)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn merge_raw_candidates(primary: &str, extras: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in std::iter::once(primary).chain(extras.iter().map(String::as_str)) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn normalize_server_origin(
    server_url: &str,
    custom_tls_trust: bool,
    allow_insecure_http: bool,
) -> Result<Url, ServerReadError> {
    let origin = Url::parse(server_url).map_err(|_| ServerReadError::InvalidOrigin)?;
    let host = origin.host_str().ok_or(ServerReadError::InvalidOrigin)?;
    if !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || origin.path() != "/"
    {
        return Err(ServerReadError::InvalidOrigin);
    }
    let parsed_ip = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
    if parsed_ip.is_some_and(|ip| ip.is_unspecified()) {
        return Err(ServerReadError::InvalidOrigin);
    }
    let is_loopback =
        host.eq_ignore_ascii_case("localhost") || parsed_ip.is_some_and(|ip| ip.is_loopback());
    match origin.scheme() {
        "https" => Ok(origin),
        "http" if is_loopback || allow_insecure_http => {
            if custom_tls_trust {
                return Err(ServerReadError::InsecureTrust);
            }
            Ok(origin)
        }
        _ => Err(ServerReadError::InvalidOrigin),
    }
}

fn initial_directory_endpoints(
    client: &MakaServerReadClient,
    profile: Option<&ServerProfile>,
) -> Vec<DirectoryEndpoint> {
    let Some(peer) = client.relay_endpoint() else {
        return Vec::new();
    };
    let mut routes = profile
        .map(|p| p.control_relays.clone())
        .unwrap_or_default();
    routes.sort_unstable_by(|a, b| a.url.cmp(&b.url));
    vec![DirectoryEndpoint {
        device: peer.local_key(),
        routes,
        peer,
    }]
}

fn collect_candidate_urls(
    primary: &str,
    extras: &[String],
    pin: Option<&str>,
    allow_insecure_http: bool,
    has_server_profile: bool,
) -> Vec<String> {
    if has_server_profile {
        let mut out = Vec::new();
        for raw in extras {
            if is_authenticated_https_fallback(raw, pin.is_some())
                && let Ok(origin) = normalize_server_origin(raw.trim(), pin.is_some(), false)
            {
                let canonical = origin.to_string();
                if !out.contains(&canonical) {
                    out.push(canonical);
                }
            }
        }
        return out;
    }
    collect_valid_urls(primary, extras, pin, allow_insecure_http)
}

fn collect_valid_urls(
    primary: &str,
    extras: &[String],
    pin: Option<&str>,
    allow_insecure_http: bool,
) -> Vec<String> {
    let has_pin = pin.is_some();
    let mut out = Vec::new();
    for raw in std::iter::once(primary).chain(extras.iter().map(String::as_str)) {
        if let Ok(origin) = normalize_server_origin(raw.trim(), has_pin, allow_insecure_http) {
            let canonical = origin.to_string();
            if !out.contains(&canonical) {
                out.push(canonical);
            }
        }
    }
    out
}

async fn probe_fastest_client(
    candidates: &[String],
    pin: Option<&str>,
    allow_insecure_http: bool,
    relay: Option<ServerRelayTarget>,
) -> Result<(MakaServerReadClient, HealthInfo), ServerReadError> {
    use futures_util::future::select_ok;

    const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

    let mut clients = Vec::new();
    let mut first_err = None;
    let mut seen = Vec::new();
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match client(trimmed, pin, allow_insecure_http) {
            Ok(c) => {
                let canonical = c.origin.to_string();
                if !seen.contains(&canonical) {
                    seen.push(canonical);
                    clients.push(c);
                }
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    if let Some(target) = relay {
        match MakaServerReadClient::via_relay(target).await {
            Ok(client) => clients.push(client),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    if clients.is_empty() {
        return Err(first_err.unwrap_or(ServerReadError::InvalidOrigin));
    }
    if clients.len() == 1 {
        let c = clients.pop().unwrap();
        let health = tokio::time::timeout(PROBE_TIMEOUT, c.health())
            .await
            .map_err(|_| ServerReadError::Status(StatusCode::GATEWAY_TIMEOUT))??;
        if !health.ok {
            return Err(ServerReadError::Status(StatusCode::SERVICE_UNAVAILABLE));
        }
        return Ok((c, health));
    }
    let probes = clients
        .into_iter()
        .map(|c| {
            Box::pin(async move {
                let health = tokio::time::timeout(PROBE_TIMEOUT, c.health())
                    .await
                    .map_err(|_| ServerReadError::Status(StatusCode::GATEWAY_TIMEOUT))??;
                if !health.ok {
                    return Err(ServerReadError::Status(StatusCode::SERVICE_UNAVAILABLE));
                }
                Ok::<_, ServerReadError>((c, health))
            })
        })
        .collect::<Vec<_>>();
    let (winner, _rest) = select_ok(probes).await?;
    Ok(winner)
}

fn client(
    url: &str,
    pin: Option<&str>,
    allow_insecure_http: bool,
) -> Result<MakaServerReadClient, ServerReadError> {
    let trust = match pin {
        Some(pin) => {
            let mut digest = [0; 32];
            hex::decode_to_slice(pin, &mut digest).map_err(|_| ServerReadError::InvalidPin)?;
            TlsTrust::LeafSha256(digest)
        }
        None => TlsTrust::System,
    };
    MakaServerReadClient::new_with_insecure_http(url, trust, allow_insecure_http)
}

/// Sign a Maka Server device enrollment proof for atomic companion Host+Device enrollment.
pub fn sign_device_enrollment_proof(identity: &DeviceIdentity, invite: &str) -> String {
    hex::encode(
        identity.sign_enrollment(
            format!(
                "device
{invite}"
            )
            .as_bytes(),
        ),
    )
}

#[cfg(test)]
mod r3_grant_recovery_tests {
    use super::*;
    use maka_remote_pairing::{RelayGrantError, RelayGrantScope, RelaySecret};
    use maka_remote_transport::{
        maka_server::{InviteRequest, InviteRole, MakaServer, MakaServerConfig, ServerUpdates},
        server::{RelayServer, RelayTls},
    };

    fn test_server_config(state: &tempfile::TempDir, https_api: bool) -> MakaServerConfig {
        let loopback = "127.0.0.1:0".parse().unwrap();
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        MakaServerConfig {
            state_dir: state.path().join("server"),
            relay_http: None,
            relay_https: Some(loopback),
            quic: Some(loopback),
            api_http: if https_api { None } else { Some(loopback) },
            api_https: if https_api { Some(loopback) } else { None },
            advertise_host: None,
            extra_advertise_hosts: Vec::new(),
            credentials: Some(tls),
            publish_pin: true,
            relay_auth_token: None,
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: Vec::new(),
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        }
    }

    #[tokio::test]
    async fn hibernation_wake_rebinds_using_newer_held_fleet_grant_without_https() {
        tokio::time::timeout(Duration::from_secs(25), async {
            let state = tempfile::tempdir().unwrap();
            let root_secret = "r3-hibernation-rebind-secret";
            let secret = RelaySecret::new(root_secret).unwrap();
            let tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
            let relay = RelayServer::bind(
                None,
                Some("127.0.0.1:0".parse().unwrap()),
                None,
                Some(&tls),
                Some(root_secret),
            )
            .await
            .unwrap();
            let relay_addr = relay.https_addr().unwrap();
            let route = RelayEndpoint {
                url: format!("https://localhost:{}/", relay_addr.port()),
                quic_port: None,
                cert_sha256: relay.cert_sha256().map(hex::encode),
            };
            let configured = Relay::new(&route, None, Some(root_secret.into())).unwrap();
            let (server, _ready) = MakaServer::bind_with_control_relays(
                test_server_config(&state, false),
                &[configured],
            )
            .await
            .unwrap();

            let invite = server
                .inviter()
                .create_invite(InviteRequest {
                    role: InviteRole::Device,
                    label: Some("sleep-device".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                })
                .await
                .unwrap();
            let profile = invite.profile.expect("control relay profile");
            let device = DeviceIdentity::generate().unwrap();
            let file = state.path().join("sleep.server.json");
            let enrolled = ServerConnection::enroll(
                &file,
                &device,
                ServerEnrollment {
                    server_url: profile.locator().unwrap(),
                    server_urls: Vec::new(),
                    invite_token: invite.token,
                    cert_sha256: None,
                    device_name: "SleepDevice".into(),
                    allow_insecure_http: false,
                },
                None,
            )
            .await
            .unwrap();
            drop(enrolled);

            // Day 0: bind live endpoint with short-lived G0 (2s).
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let g0 = secret
                .mint_grant(
                    RelayGrantScope::Fleet,
                    Some(device.public_key()),
                    now_secs + 2,
                )
                .unwrap();
            let g1 = secret
                .mint_grant(
                    RelayGrantScope::Fleet,
                    Some(device.public_key()),
                    now_secs + 30 * 24 * 3600,
                )
                .unwrap();
            let mut disk: serde_json::Value =
                serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
            disk["serverProfile"]["relayGrants"][&route.url] = serde_json::json!(g0);
            tokio::fs::write(&file, serde_json::to_vec(&disk).unwrap())
                .await
                .unwrap();

            let conn = ServerConnection::load_with_identity(&file, Some(&device))
                .await
                .unwrap()
                .unwrap();
            // Simulate Day 20 where newer G1 is stored in server_profile while the live
            // ActiveRelayActor still holds G0.
            let old_ep = conn.active_client().relay_endpoint().unwrap();
            {
                let mut guard = conn.state.write().unwrap();
                guard
                    .server_profile
                    .as_mut()
                    .unwrap()
                    .relay_grants
                    .insert(route.url.clone(), g1.clone());
            }
            assert!(old_ep.has_newer_valid_grant(
                now_secs,
                &[Relay::new(&route, None, Some(g1.clone())).unwrap()]
            ));

            // Sleep past G0 expiry and restart relay to sever the old WebSocket so the stale
            // ActiveRelayActor gets ServerDeniedAuth on redial.
            tokio::time::sleep(Duration::from_secs(3)).await;
            let now_after = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            assert_eq!(
                secret.verify_grant(&g0, &device.public_key(), now_after),
                Err(RelayGrantError::Expired)
            );
            assert!(
                !old_ep.has_newer_valid_grant(
                    now_after,
                    &[Relay::new(&route, None, Some(g0.clone())).unwrap()]
                ),
                "expired grant must not be treated as a newer valid grant"
            );

            relay.shutdown().await.unwrap();
            let restarted =
                RelayServer::bind(None, Some(relay_addr), None, Some(&tls), Some(root_secret))
                    .await
                    .unwrap();

            // Zero HTTPS candidates: live ServerConnection must detect G1 > G0 and rebind cleanly.
            let mut recovered = false;
            for _ in 0..80 {
                if conn.directory().await.is_ok() {
                    recovered = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            assert!(
                recovered,
                "live ServerConnection failed to rebind using already-held newer Fleet grant G1"
            );
            let new_ep = conn.active_client().relay_endpoint().unwrap();
            assert!(
                !Arc::ptr_eq(&old_ep, &new_ep),
                "stale G0 endpoint must have been replaced by a fresh G1 endpoint"
            );

            drop(conn);
            server.shutdown().await.unwrap();
            restarted.shutdown().await.unwrap();
        })
        .await
        .expect("R3-2 hibernation recovery test timed out");
    }

    #[tokio::test]
    async fn directory_endpoint_pool_reuses_healthy_endpoint_across_daily_grant_rotation_and_keeps_single_https()
     {
        tokio::time::timeout(Duration::from_secs(20), async {
            let state = tempfile::tempdir().unwrap();
            let root_secret = "r3-daily-rotation-reuse-secret";
            let secret = RelaySecret::new(root_secret).unwrap();
            let tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
            let relay = RelayServer::bind(
                None,
                Some("127.0.0.1:0".parse().unwrap()),
                None,
                Some(&tls),
                Some(root_secret),
            )
            .await
            .unwrap();
            let route = RelayEndpoint {
                url: format!("https://localhost:{}/", relay.https_addr().unwrap().port()),
                quic_port: None,
                cert_sha256: relay.cert_sha256().map(hex::encode),
            };
            let device = DeviceIdentity::generate().unwrap();
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let day0 = secret
                .mint_grant(
                    RelayGrantScope::Fleet,
                    Some(device.public_key()),
                    now_secs + 29 * 24 * 3600,
                )
                .unwrap();
            let day1 = secret
                .mint_grant(
                    RelayGrantScope::Fleet,
                    Some(device.public_key()),
                    now_secs + 30 * 24 * 3600,
                )
                .unwrap();
            assert_ne!(day0, day1);

            let pool: Arc<Mutex<Vec<DirectoryEndpoint>>> = Default::default();
            let dir_day0 = ServerDirectory {
                hosts: Vec::new(),
                revoked: Vec::new(),
                devices: Vec::new(),
                device_host_roots: BTreeMap::new(),
                revoked_devices: Vec::new(),
                relays: vec![route.clone()],
                relay_token: None,
                relay_grants: BTreeMap::from([(route.url.clone(), day0)]),
                control_endpoint: None,
                endpoint_gate: Arc::new(Mutex::new(())),
                endpoints: pool.clone(),
            };
            let ep_day0 = dir_day0.endpoint(&device, std::slice::from_ref(&route)).await.unwrap();

            // Day 1: rotated grant string arrives while ep_day0 is still healthy (29d left).
            // Pool lookup must reuse ep_day0 by route identity rather than binding a second
            // same-DeviceIdentity PeerEndpoint that would self-preempt on iroh-relay.
            let dir_day1 = ServerDirectory {
                hosts: Vec::new(),
                revoked: Vec::new(),
                devices: Vec::new(),
                device_host_roots: BTreeMap::new(),
                revoked_devices: Vec::new(),
                relays: vec![route.clone()],
                relay_token: None,
                relay_grants: BTreeMap::from([(route.url.clone(), day1)]),
                control_endpoint: None,
                endpoint_gate: Arc::new(Mutex::new(())),
                endpoints: pool.clone(),
            };
            let ep_day1 = dir_day1.endpoint(&device, std::slice::from_ref(&route)).await.unwrap();
            assert!(
                Arc::ptr_eq(&ep_day0, &ep_day1),
                "daily grant rotation must reuse healthy endpoint instead of self-preempting"
            );
            ep_day0.close().await;
            drop(ep_day1);

            // Also verify reprobe_fastest() does not blindly open a relay endpoint when currently
            // on a single healthy pinned HTTPS endpoint.
            let configured = Relay::new(&route, None, Some(root_secret.into())).unwrap();
            let (server, ready) =
                MakaServer::bind_with_control_relays(test_server_config(&state, true), &[configured])
                    .await
                    .unwrap();
            let https_url = format!("https://{}/", ready.api_https_addr.unwrap());
            let pin = ready.cert_sha256.clone().unwrap();
            let invite = server
                .inviter()
                .create_invite(InviteRequest {
                    role: InviteRole::Device,
                    label: Some("https-stay".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                })
                .await
                .unwrap();
            let profile = invite.profile.expect("control relay profile");
            let file = state.path().join("https-stay.server.json");
            let conn = ServerConnection::enroll(
                &file,
                &device,
                ServerEnrollment {
                    server_url: profile.locator().unwrap(),
                    server_urls: vec![https_url.clone()],
                    invite_token: invite.token,
                    cert_sha256: Some(pin),
                    device_name: "HttpsStay".into(),
                    allow_insecure_http: false,
                },
                None,
            )
            .await
            .unwrap();
            // Switch onto the single pinned HTTPS candidate, then run reprobe_fastest() again.
            assert!(conn.reprobe_fastest().await);
            assert!(!conn.active_client().is_relay_backed());
            assert!(conn.reprobe_fastest().await);
            assert!(
                !conn.active_client().is_relay_backed(),
                "reprobe_fastest must keep healthy single pinned HTTPS instead of switching to relay"
            );

            drop(conn);
            server.shutdown().await.unwrap();
            relay.shutdown().await.unwrap();
        })
        .await
        .expect("R3-3 reuse and single HTTPS reprobe test timed out");
    }

    #[tokio::test]
    async fn shared_endpoint_persists_across_idle_and_adds_missing_relays_dynamically() {
        let device = DeviceIdentity::generate().unwrap();
        let route_a = RelayEndpoint {
            url: "https://relay-a.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("11".repeat(32)),
        };
        let route_b = RelayEndpoint {
            url: "https://relay-b.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("22".repeat(32)),
        };
        let pool: Arc<Mutex<Vec<DirectoryEndpoint>>> = Default::default();
        let dir = ServerDirectory {
            hosts: Vec::new(),
            revoked: Vec::new(),
            devices: Vec::new(),
            device_host_roots: BTreeMap::new(),
            revoked_devices: Vec::new(),
            relays: vec![route_a.clone(), route_b.clone()],
            relay_token: None,
            relay_grants: BTreeMap::new(),
            control_endpoint: None,
            endpoint_gate: Arc::new(Mutex::new(())),
            endpoints: pool.clone(),
        };

        let ep1 = dir
            .endpoint(&device, std::slice::from_ref(&route_a))
            .await
            .unwrap();
        let ep1_ptr = Arc::as_ptr(&ep1);
        assert!(ep1.has_route(&route_a));
        assert!(!ep1.has_route(&route_b));
        // Drop caller's Arc as happens after a failed/timed-out dial; pool must keep it warm.
        drop(ep1);
        assert_eq!(pool.lock().await.len(), 1);

        // Dialing another host advertising [route_a, route_b] must reuse the exact same
        // long-lived PeerEndpoint and dynamically insert route_b instead of partial-route reuse.
        let ep2 = dir
            .endpoint(&device, &[route_a.clone(), route_b.clone()])
            .await
            .unwrap();
        assert_eq!(
            Arc::as_ptr(&ep2),
            ep1_ptr,
            "shared long-lived PeerEndpoint must persist across idle dials"
        );
        assert!(ep2.has_route(&route_a));
        assert!(ep2.has_route(&route_b));
        ep2.close().await;
    }

    #[tokio::test]
    async fn directory_endpoint_drop_closes_idle_peer_and_dynamic_host_grant_triggers_rotation() {
        let device = DeviceIdentity::generate().unwrap();
        let secret = RelaySecret::new("rotation-test-secret-0123456789abcdef").unwrap();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let control_route = RelayEndpoint {
            url: "https://control.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("aa".repeat(32)),
        };
        let host_route = RelayEndpoint {
            url: "https://host-only.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("bb".repeat(32)),
        };
        // Control relay grant has 25d remaining (does not need rotation); dynamic host relay
        // grant is within FLEET_GRANT_ROTATE_LEAD_SECS so grant_needs_rotation must detect it.
        let control_grant = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + 25 * 24 * 3600,
            )
            .unwrap();
        let host_expiring = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + 300,
            )
            .unwrap();
        let host_fresh = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + 30 * 24 * 3600,
            )
            .unwrap();

        let control_relay = Relay::new(&control_route, None, Some(control_grant.clone())).unwrap();
        let host_relay_old = Relay::new(&host_route, None, Some(host_expiring.clone())).unwrap();
        let host_relay_new = Relay::new(&host_route, None, Some(host_fresh.clone())).unwrap();
        let ep = Arc::new(
            PeerEndpoint::bind(&device, std::slice::from_ref(&control_relay), true)
                .await
                .unwrap(),
        );
        assert!(
            ep.ensure_relays(std::slice::from_ref(&host_relay_old))
                .await
                .unwrap()
        );
        assert!(
            ep.grant_needs_rotation(now_secs, &[control_relay, host_relay_new]),
            "expiring grant on dynamically inserted host relay must trigger rotation"
        );

        // 1. Borrowed control endpoint (from_relay_endpoint -> owned_endpoint == false) with an
        //    extra strong Arc holder (simulating a live PeerLink): rotating grants must still
        //    close the expiring endpoint so the replacement never double-registers on iroh-relay.
        let control_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let mut initial_grants = BTreeMap::new();
        initial_grants.insert(control_route.url.clone(), control_grant.clone());
        initial_grants.insert(host_route.url.clone(), host_expiring.clone());
        let mut rotated_grants = BTreeMap::new();
        rotated_grants.insert(control_route.url.clone(), control_grant.clone());
        rotated_grants.insert(host_route.url.clone(), host_fresh.clone());
        let profile = ServerProfile {
            control_peer_id: control_peer.clone(),
            control_relays: vec![control_route.clone()],
            relay_grants: initial_grants,
        };
        let borrowed_client =
            MakaServerReadClient::from_relay_endpoint(ep.clone(), &control_peer).unwrap();
        let pool = Arc::new(Mutex::new(vec![DirectoryEndpoint {
            device: device.public_key(),
            routes: vec![control_route.clone(), host_route.clone()],
            peer: ep.clone(),
        }]));
        let conn = ServerConnection {
            enrollment_id: Uuid::new_v4(),
            identity: Some(device.clone()),
            state: Arc::new(std::sync::RwLock::new(ActiveServerState {
                server_profile: Some(profile.clone()),
                client: borrowed_client,
                candidate_urls: Vec::new(),
                cert_sha256: None,
                allow_insecure_http: false,
                persist_path: None,
                grants_dirty: false,
            })),
            persist_guard: Arc::new(Mutex::new(false)),
            rebind_guard: Arc::new(Mutex::new(())),
            token: Arc::from("test-token"),
            endpoints: pool,
        };
        // Keep an external Arc holder so strong_count > 1 throughout rotation.
        let live_link_holder = ep.clone();
        conn.refresh_relay_grants(&rotated_grants).await;
        assert!(
            live_link_holder.is_closed(),
            "rotating a borrowed control endpoint must close it even while external Arc holders exist"
        );
        conn.close_endpoints().await;
        drop(live_link_holder);
        drop(ep);

        // 2. HTTPS control plane with an expiring pooled endpoint also held by an active link
        //    (strong_count > 1): refresh_relay_grants must evict AND close the pooled endpoint.
        let pooled_ep = Arc::new(
            PeerEndpoint::bind(&device, std::slice::from_ref(&host_relay_old), true)
                .await
                .unwrap(),
        );
        let https_client =
            MakaServerReadClient::new("https://server.example.test:443", TlsTrust::System).unwrap();
        let https_pool = Arc::new(Mutex::new(vec![DirectoryEndpoint {
            device: device.public_key(),
            routes: vec![host_route.clone()],
            peer: pooled_ep.clone(),
        }]));
        let https_conn = ServerConnection {
            enrollment_id: Uuid::new_v4(),
            identity: Some(device.clone()),
            state: Arc::new(std::sync::RwLock::new(ActiveServerState {
                server_profile: Some(profile),
                client: https_client,
                candidate_urls: vec!["https://server.example.test:443".into()],
                cert_sha256: None,
                allow_insecure_http: false,
                persist_path: None,
                grants_dirty: false,
            })),
            persist_guard: Arc::new(Mutex::new(false)),
            rebind_guard: Arc::new(Mutex::new(())),
            token: Arc::from("test-token"),
            endpoints: https_pool.clone(),
        };
        let https_link_holder = pooled_ep.clone();
        https_conn.refresh_relay_grants(&rotated_grants).await;
        assert!(
            https_link_holder.is_closed(),
            "evicting an expiring data-pool endpoint under HTTPS control must close it even when strong_count > 1"
        );
        assert!(https_pool.lock().await.is_empty());
    }

    #[tokio::test]
    async fn reprobe_fastest_closes_auth_denied_pooled_endpoint_with_external_holder() {
        use maka_remote_transport::server::RelayServer;

        let relay = RelayServer::bind(
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            None,
            None,
            Some("real-relay-secret-0123456789abcdef"),
        )
        .await
        .unwrap();
        let route = RelayEndpoint {
            url: format!("http://{}", relay.http_addr().unwrap()),
            quic_port: None,
            cert_sha256: None,
        };
        let device = DeviceIdentity::generate().unwrap();
        let secret = RelaySecret::new("real-relay-secret-0123456789abcdef").unwrap();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let good_grant = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + 30 * 24 * 3600,
            )
            .unwrap();
        let bad_relay = Relay::new(&route, None, Some("wrong-bearer-token".into())).unwrap();
        let denied_ep = Arc::new(
            PeerEndpoint::bind(&device, std::slice::from_ref(&bad_relay), true)
                .await
                .unwrap(),
        );
        // Wait for the relay server to reject the bad token so has_relay_auth_denied() flips true.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !denied_ep.has_relay_auth_denied() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("relay with bad bearer must mark PeerEndpoint auth-denied");

        let control_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let profile = ServerProfile {
            control_peer_id: control_peer,
            control_relays: vec![route.clone()],
            relay_grants: BTreeMap::from([(route.url.clone(), good_grant)]),
        };
        let https_client =
            MakaServerReadClient::new("https://server.example.test:443", TlsTrust::System).unwrap();
        let pool = Arc::new(Mutex::new(vec![DirectoryEndpoint {
            device: device.public_key(),
            routes: vec![route.clone()],
            peer: denied_ep.clone(),
        }]));
        let state_dir = tempfile::tempdir().unwrap();
        let conn = ServerConnection {
            enrollment_id: Uuid::new_v4(),
            identity: Some(device.clone()),
            state: Arc::new(std::sync::RwLock::new(ActiveServerState {
                server_profile: Some(profile),
                client: https_client,
                candidate_urls: Vec::new(),
                cert_sha256: None,
                allow_insecure_http: false,
                persist_path: Some(state_dir.path().join("maka-server.json")),
                grants_dirty: false,
            })),
            persist_guard: Arc::new(Mutex::new(false)),
            rebind_guard: Arc::new(Mutex::new(())),
            token: Arc::from("test-token"),
            endpoints: pool.clone(),
        };

        // Keep an external Arc holder (strong_count > 1) simulating a live PeerLink.
        // find_reusable_control_endpoint() must NOT silently drop denied_ep; reprobe_fastest()
        // must explicitly evict and close it before binding the replacement endpoint.
        let external_holder = denied_ep.clone();
        assert!(conn.reprobe_fastest().await);
        assert!(
            external_holder.is_closed(),
            "reprobe_fastest must close an auth-denied pooled endpoint even when strong_count > 1"
        );
        let replacement = conn
            .active_client()
            .relay_endpoint()
            .expect("replacement control endpoint bound");
        assert!(!Arc::ptr_eq(&external_holder, &replacement));
        assert!(!replacement.is_closed());

        conn.close_endpoints().await;
        relay.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn control_rotation_and_directory_endpoint_serialize_on_shared_gate() {
        let device = DeviceIdentity::generate().unwrap();
        let route = RelayEndpoint {
            url: "https://gate-test.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("cc".repeat(32)),
        };
        let secret = RelaySecret::new("gate-test-secret-0123456789abcdef").unwrap();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let grant_old = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + 300,
            )
            .unwrap();
        let grant_fresh = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + 30 * 24 * 3600,
            )
            .unwrap();
        let relay_old = Relay::new(&route, None, Some(grant_old.clone())).unwrap();
        let relay_fresh = Relay::new(&route, None, Some(grant_fresh.clone())).unwrap();
        let ep_old = Arc::new(
            PeerEndpoint::bind(&device, std::slice::from_ref(&relay_old), true)
                .await
                .unwrap(),
        );
        let ep_new = Arc::new(
            PeerEndpoint::bind(&device, std::slice::from_ref(&relay_fresh), true)
                .await
                .unwrap(),
        );

        let gate = Arc::new(Mutex::new(()));
        let pool = Arc::new(Mutex::new(Vec::<DirectoryEndpoint>::new()));
        let dir = ServerDirectory {
            hosts: Vec::new(),
            revoked: Vec::new(),
            devices: Vec::new(),
            device_host_roots: BTreeMap::new(),
            revoked_devices: Vec::new(),
            relays: vec![route.clone()],
            relay_token: None,
            relay_grants: BTreeMap::from([(route.url.clone(), grant_fresh.clone())]),
            control_endpoint: Some(ep_old.clone()),
            endpoint_gate: gate.clone(),
            endpoints: pool.clone(),
        };

        // Hold the shared lifecycle gate while the pool is transiently empty (simulating mid-rotation
        // between evicting ep_old and registering ep_new). Concurrent ServerDirectory::endpoint()
        // must wait on the gate instead of binding a second same-DeviceIdentity PeerEndpoint.
        let held_gate = gate.lock().await;
        let dial_task = tokio::spawn({
            let device = device.clone();
            let route = route.clone();
            async move { dir.endpoint(&device, std::slice::from_ref(&route)).await }
        });
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert!(
            !dial_task.is_finished(),
            "ServerDirectory::endpoint must wait while control rotation holds endpoint_gate"
        );

        // Complete the simulated rotation: close ep_old, publish ep_new into pool, release gate.
        ep_old.close().await;
        pool.lock().await.push(DirectoryEndpoint {
            device: device.public_key(),
            routes: vec![route.clone()],
            peer: ep_new.clone(),
        });
        drop(held_gate);

        let dialed_ep = tokio::time::timeout(Duration::from_secs(3), dial_task)
            .await
            .expect("dial must resume once rotation releases endpoint_gate")
            .unwrap()
            .unwrap();
        assert!(
            Arc::ptr_eq(&dialed_ep, &ep_new),
            "concurrent dial must reuse the rotated endpoint instead of double-binding"
        );
        assert_eq!(pool.lock().await.len(), 1);
        ep_new.close().await;
    }

    #[test]
    fn no_native_route_maps_to_explicit_server_connect_failure() {
        let failure = RemoteClientError::NoNativeRoute.server_connect_failure();
        assert_eq!(failure.code(), "noNativeRoute");
    }
}
