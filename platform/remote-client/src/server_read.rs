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
    ServerRelayTarget, TlsTrust,
};
use reqwest::{Client, RequestBuilder, StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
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
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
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
        let relay = ServerApiRelayTransport::bind(target)
            .await
            .map_err(ServerReadError::Relay)?;
        Ok(Self {
            origin: relay.origin(),
            http: relay.request_client().map_err(ServerReadError::Relay)?,
            relay: Some(Arc::new(relay)),
        })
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
        if !valid_relay_bearer(invite) {
            return Err(ServerReadError::InvalidToken);
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Joined {
            device_token: String,
        }
        let proof = hex::encode(identity.sign_enrollment(format!("device\n{invite}").as_bytes()));
        let url = self
            .origin
            .join("/api/v1/devices/join")
            .expect("static API path");
        let joined: Joined = self
            .json(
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
            .await?;
        Ok(joined.device_token)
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
                .send(request, Duration::from_secs(15))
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
}

#[derive(Clone)]
pub struct ServerConnection {
    enrollment_id: Uuid,
    state: std::sync::Arc<std::sync::RwLock<ActiveServerState>>,
    /// Serializes disk membership writes against `dispose()` so an in-flight roaming probe
    /// on a retired connection can never resurrect a deleted or replaced `server.json`.
    persist_guard: std::sync::Arc<tokio::sync::Mutex<bool>>,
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
    endpoints: Arc<Mutex<Vec<DirectoryEndpoint>>>,
}

struct DirectoryEndpoint {
    device: DevicePublicKey,
    routes: Vec<(RelayEndpoint, Option<String>)>,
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

    pub fn candidate_urls(&self) -> Vec<String> {
        self.state.read().unwrap().candidate_urls.clone()
    }

    fn active_client(&self) -> MakaServerReadClient {
        self.state.read().unwrap().client.clone()
    }

    pub async fn load(path: &Path) -> Result<Option<Self>, ServerReadError> {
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
                MakaServerReadClient::via_relay(profile.target().map_err(ServerReadError::Relay)?)
                    .await?
            }
            None => client(
                &membership.server_url,
                membership.cert_sha256.as_deref(),
                membership.allow_insecure_http,
            )?,
        };
        let candidate_urls = collect_valid_urls(
            active.origin.as_str(),
            &membership.server_urls,
            membership.cert_sha256.as_deref(),
            membership.allow_insecure_http,
        );
        Ok(Some(Self {
            state: std::sync::Arc::new(std::sync::RwLock::new(ActiveServerState {
                server_profile: membership.server_profile,
                client: active,
                candidate_urls,
                cert_sha256: membership.cert_sha256,
                allow_insecure_http: membership.allow_insecure_http,
                persist_path: Some(persist_path),
            })),
            persist_guard: std::sync::Arc::new(tokio::sync::Mutex::new(false)),
            enrollment_id: membership.enrollment_id,
            token: membership.device_token.into(),
            endpoints: Default::default(),
        }))
    }

    pub async fn enroll(
        path: &Path,
        identity: &DeviceIdentity,
        input: ServerEnrollment,
        replacing: Option<&ServerConnection>,
    ) -> Result<Self, ServerReadError> {
        let profile = ServerProfile::from_url(&input.server_url).map_err(ServerReadError::Relay)?;
        let raw_candidates = merge_raw_candidates(&input.server_url, &input.server_urls);
        let (client, server_urls) = if let Some(profile) = &profile {
            (
                MakaServerReadClient::via_relay(profile.target().map_err(ServerReadError::Relay)?)
                    .await?,
                Vec::new(),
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
        let token = client
            .enroll(identity, &input.invite_token, &input.device_name)
            .await?;
        Self::persist_membership(
            path,
            client,
            profile,
            server_urls,
            token,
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
            state: std::sync::Arc::new(std::sync::RwLock::new(ActiveServerState {
                client,
                candidate_urls,
                server_profile: None,
                cert_sha256: None,
                allow_insecure_http: false,
                persist_path: None,
            })),
            persist_guard: std::sync::Arc::new(tokio::sync::Mutex::new(false)),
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
        let profile = ServerProfile::from_url(server_url).map_err(ServerReadError::Relay)?;
        let client = match &profile {
            Some(profile) => {
                MakaServerReadClient::via_relay(profile.target().map_err(ServerReadError::Relay)?)
                    .await?
            }
            None => client(server_url, cert_sha256.as_deref(), allow_insecure_http)?,
        };
        let urls = collect_valid_urls(
            client.origin.as_str(),
            &server_urls,
            cert_sha256.as_deref(),
            allow_insecure_http,
        );
        Self::persist_membership(
            path,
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

    async fn persist_membership(
        path: &Path,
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
        Ok(Self {
            state: std::sync::Arc::new(std::sync::RwLock::new(ActiveServerState {
                client,
                server_profile,
                candidate_urls: server_urls,
                cert_sha256,
                allow_insecure_http,
                persist_path: Some(path.to_owned()),
            })),
            persist_guard: std::sync::Arc::new(tokio::sync::Mutex::new(false)),
            enrollment_id,
            token: token.into(),
            endpoints: Default::default(),
        })
    }

    async fn maybe_persist_current(&self) {
        let disposed = self.persist_guard.clone().lock_owned().await;
        if *disposed {
            return;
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
        if let Some((path, membership)) = snapshot {
            let _ = tokio::task::spawn_blocking(move || {
                let _guard = disposed;
                let _ = write_membership_atomic_sync(&path, &membership);
            })
            .await;
        }
    }

    async fn update_server_urls_from_health(&self, reported: &[String]) {
        if reported.is_empty() {
            return;
        }
        let changed = {
            let mut guard = self.state.write().unwrap();
            if guard.persist_path.is_none() || guard.server_profile.is_some() {
                // Ephemeral loopback built-in server attachment stays pinned to loopback.
                return;
            }
            let active = guard.client.origin.to_string();
            let merged = collect_valid_urls(
                &active,
                reported,
                guard.cert_sha256.as_deref(),
                guard.allow_insecure_http,
            );
            if merged != guard.candidate_urls {
                guard.candidate_urls = merged;
                true
            } else {
                false
            }
        };
        if changed {
            self.maybe_persist_current().await;
        }
    }

    /// Re-race all known server endpoints and switch to the fastest reachable one.
    /// Returns `true` if a working endpoint was selected (possibly different from previous).
    pub async fn reprobe_fastest(&self) -> bool {
        let (candidates, cert_sha256, allow_insecure_http, is_ephemeral) = {
            let guard = self.state.read().unwrap();
            (
                guard.candidate_urls.clone(),
                guard.cert_sha256.clone(),
                guard.allow_insecure_http,
                guard.persist_path.is_none() || guard.server_profile.is_some(),
            )
        };
        if is_ephemeral || candidates.len() <= 1 {
            return false;
        }
        let Ok((winner, health)) = probe_fastest_client(
            &candidates,
            cert_sha256.as_deref(),
            allow_insecure_http,
            None,
        )
        .await
        else {
            return false;
        };
        let changed = {
            let mut guard = self.state.write().unwrap();
            let prev_url = guard.client.origin.to_string();
            let winner_url = winner.origin.to_string();
            let mut changed = prev_url != winner_url;
            guard.client = winner;
            if !health.server_urls.is_empty() {
                let merged = collect_valid_urls(
                    &winner_url,
                    &health.server_urls,
                    guard.cert_sha256.as_deref(),
                    guard.allow_insecure_http,
                );
                if merged != guard.candidate_urls {
                    guard.candidate_urls = merged;
                    changed = true;
                }
            }
            changed
        };
        if changed {
            self.maybe_persist_current().await;
        }
        true
    }

    async fn run_with_failover<T, F, Fut>(&self, op: F) -> Result<T, ServerReadError>
    where
        F: Fn(MakaServerReadClient) -> Fut,
        Fut: std::future::Future<Output = Result<T, ServerReadError>>,
    {
        let current = self.active_client();
        match op(current).await {
            Ok(value) => Ok(value),
            Err(err @ ServerReadError::Http(_)) => {
                if self.reprobe_fastest().await {
                    let next = self.active_client();
                    op(next).await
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
        let token = self.token.clone();
        let (snapshot, health) = self
            .run_with_failover(move |c| {
                let token = token.clone();
                async move { tokio::try_join!(c.directory(&token), c.health()) }
            })
            .await?;
        self.update_server_urls_from_health(&health.server_urls)
            .await;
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
            endpoints: self.endpoints.clone(),
        })
    }

    /// Return a discriminated status across the native/JS boundary so clients
    /// can restart an expired page without parsing error messages.
    pub async fn mirror(&self, request: MirrorRequest) -> Result<Value, ServerReadError> {
        let client = self.active_client();
        let result = match mirror_once(&client, &self.token, &request).await {
            Err(ServerReadError::Http(_)) if self.reprobe_fastest().await => {
                mirror_once(&self.active_client(), &self.token, &request).await
            }
            other => other,
        };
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
                let token = if self.relays.contains(route) {
                    self.relay_token.clone()
                } else {
                    None
                };
                (route.clone(), token)
            })
            .collect::<Vec<_>>();
        routes.sort_unstable_by(|(a, _), (b, _)| a.url.cmp(&b.url));
        let device = identity.public_key();
        let mut endpoints = self.endpoints.lock().await;
        endpoints.retain(|entry| entry.peer.strong_count() != 0);
        if let Some(peer) = endpoints.iter().find_map(|entry| {
            if entry.device == device && entry.routes == routes {
                entry.peer.upgrade()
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
            routes,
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
            let peer = endpoint.connect_shared(&key).await.map_err(|cause| {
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
        tokio::time::timeout(Duration::from_secs(5), dial)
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
