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
use std::{
    collections::BTreeMap,
    io,
    net::IpAddr,
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};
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
    revoked_devices: Vec<ServerPeerId>,
    relays: Vec<RelayEndpoint>,
    relay_token: Option<String>,
    relay_grants: BTreeMap<String, String>,
    control_endpoint: Option<Arc<PeerEndpoint>>,
    endpoints: Arc<Mutex<Vec<DirectoryEndpoint>>>,
}

struct DirectoryEndpoint {
    device: DevicePublicKey,
    routes: Vec<RelayEndpoint>,
    peer: Weak<PeerEndpoint>,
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
        if let Some(client) = old_relay {
            client.close_relay().await;
        }
        if needs_persist && self.maybe_persist_current().await {
            self.state.write().unwrap().grants_dirty = false;
        }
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
        let mut endpoints = self.endpoints.lock().await;
        endpoints.retain(|entry| {
            entry
                .peer
                .upgrade()
                .is_some_and(|existing| !existing.is_closed() && !Arc::ptr_eq(&existing, peer))
        });
        endpoints.push(DirectoryEndpoint {
            device: peer.local_key(),
            routes: sorted,
            peer: Arc::downgrade(peer),
        });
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
        let mut endpoints = self.endpoints.lock().await;
        endpoints.retain(|entry| {
            entry
                .peer
                .upgrade()
                .is_some_and(|peer| !peer.is_closed() && !peer.has_relay_auth_denied())
        });
        endpoints.iter().find_map(|entry| {
            if entry.device != device {
                return None;
            }
            let peer = entry.peer.upgrade()?;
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
            && let Ok(shared) =
                MakaServerReadClient::from_relay_endpoint(reusable, &profile.control_peer_id)
        {
            let previous = {
                let mut guard = self.state.write().unwrap();
                std::mem::replace(&mut guard.client, shared)
            };
            previous.close_relay_if_exclusive().await;
            return Ok(true);
        }
        current.close_relay().await;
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
            if previous.is_relay_backed() {
                previous.close_relay_if_exclusive().await;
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
        self.directory_observed(|_, _, _, _, _| {}).await
    }

    pub async fn directory_observed(
        &self,
        report: impl Fn(&str, bool, &'static str, Duration, Option<&ServerReadError>),
    ) -> Result<ServerDirectory, ServerReadError> {
        let token = self.token.clone();
        let report = &report;
        let (snapshot, health) = self
            .run_with_failover(move |c| {
                let token = token.clone();
                async move {
                    let started = std::time::Instant::now();

                    tokio::try_join!(
                        async {
                            let result = c.directory(&token).await;
                            report(
                                c.origin.as_str(),
                                c.is_relay_backed(),
                                "directory",
                                started.elapsed(),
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
                                started.elapsed(),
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
        self.refresh_relay_grants(&snapshot.relay_grants).await;
        let revoked = snapshot
            .revoked_hosts
            .into_iter()
            .map(|host| RootId::from(host.root_id))
            .collect::<Vec<_>>();
        let hosts = snapshot
            .hosts
            .into_iter()
            .filter(|host| {
                host.revoked_at_ms.is_none()
                    && !revoked
                        .iter()
                        .any(|root| root.as_str() == host.root_id.as_str())
            })
            .collect();
        Ok(ServerDirectory {
            hosts,
            revoked,
            devices: snapshot
                .devices
                .into_iter()
                .filter(|device| device.revoked_at_ms.is_none())
                .map(|device| device.peer_id)
                .collect(),
            revoked_devices: snapshot.revoked_peers,
            relays: health.relay_urls,
            relay_token: snapshot.relay_auth_token,
            relay_grants: snapshot.relay_grants,
            control_endpoint: self.active_client().relay_endpoint(),
            endpoints: self.endpoints.clone(),
        })
    }

    async fn refresh_relay_grants(&self, grants: &BTreeMap<String, String>) {
        if grants.is_empty() {
            return;
        }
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
                    let now_secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let rotate = next
                        .target()
                        .ok()
                        .is_some_and(|t| guard.client.grant_needs_rotation(now_secs, &t.relays));
                    let persist = (changed || guard.grants_dirty).then_some(next.clone());
                    (persist, rotate.then_some(next))
                }
                None => (None, None),
            }
        };
        if profile_to_persist.is_some() && self.maybe_persist_current().await {
            self.state.write().unwrap().grants_dirty = false;
        }
        if let Some(profile) = should_rotate_client
            && let Ok(target) = profile.target()
        {
            let _rebind = self.rebind_guard.lock().await;
            // Close the expiring relay endpoint before binding the replacement with the same
            // DeviceIdentity so the relay never observes two overlapping registrations.
            self.active_client().close_relay().await;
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
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut endpoints = self.endpoints.lock().await;
        endpoints.retain(|entry| {
            let Some(peer) = entry.peer.upgrade() else {
                return false;
            };
            if peer.is_closed() || peer.has_relay_auth_denied() {
                return false;
            }
            let next_relays: Vec<Relay> = entry
                .routes
                .iter()
                .filter_map(|route| {
                    let grant = lookup_relay_grant(grants, &route.url)?;
                    Relay::new(route, None, Some(grant.to_owned())).ok()
                })
                .collect();
            // Evict near-expiry or auth-denied cached endpoints so new dials bind a fresh
            // ActiveRelayActor with the rotated grant; live RemoteHostConnections keep their Arc.
            !peer.grant_needs_rotation(now_secs, &next_relays)
        });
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
        let device = identity.public_key();
        if let Some(control) = &self.control_endpoint
            && control.local_key() == device
            && !control.is_closed()
            && !control.has_relay_auth_denied()
            && routes.iter().any(|(route, _)| control.has_route(route))
        {
            return Ok(control.clone());
        }
        let route_keys: Vec<RelayEndpoint> =
            routes.iter().map(|(route, _)| route.clone()).collect();
        let mut endpoints = self.endpoints.lock().await;
        endpoints.retain(|entry| {
            entry
                .peer
                .upgrade()
                .is_some_and(|peer| !peer.is_closed() && !peer.has_relay_auth_denied())
        });
        if let Some(peer) = endpoints.iter().find_map(|entry| {
            if entry.device == device && entry.routes == route_keys {
                entry.peer.upgrade()
            } else {
                None
            }
        }) {
            return Ok(peer);
        }
        // Reuse any healthy endpoint for the same DeviceIdentity on an overlapping route identity
        // (ignoring daily auth_token rotation) so we never self-preempt on iroh-relay.
        if let Some(peer) = endpoints.iter().find_map(|entry| {
            if entry.device != device {
                return None;
            }
            let peer = entry.peer.upgrade()?;
            if route_keys.iter().any(|route| peer.has_route(route)) {
                Some(peer)
            } else {
                None
            }
        }) {
            return Ok(peer);
        }
        let relays = routes
            .iter()
            .map(|(route, token)| Relay::new(route, None, token.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(RemoteClientError::Transport)?;
        // A second registration of the same endpoint ID at a relay deactivates the first.
        let peer = Arc::new(
            PeerEndpoint::bind(identity, &relays, false)
                .await
                .map_err(RemoteClientError::Transport)?,
        );
        endpoints.push(DirectoryEndpoint {
            device,
            routes: route_keys,
            peer: Arc::downgrade(&peer),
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
        peer: Arc::downgrade(&peer),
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
                revoked_devices: Vec::new(),
                relays: vec![route.clone()],
                relay_token: None,
                relay_grants: BTreeMap::from([(route.url.clone(), day0)]),
                control_endpoint: None,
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
                revoked_devices: Vec::new(),
                relays: vec![route.clone()],
                relay_token: None,
                relay_grants: BTreeMap::from([(route.url.clone(), day1)]),
                control_endpoint: None,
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
}
