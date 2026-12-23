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

use super::{ServerApiRelayTransport, ServerRelayTarget, wire::*};
use crate::{Result, TlsTrust, peer::validate_bearer, tls};
use maka_remote_pairing::DeviceIdentity;
use reqwest::{Client, Method, RequestBuilder, Response, Url, redirect::Policy};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::{fmt, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;
use uuid::Uuid;

struct ActiveClient {
    relay: Option<ServerApiRelayTransport>,
    origin: Url,
    http: Client,
    allow_insecure_http: bool,
}

#[derive(Clone)]
pub struct MakaServerClient {
    active: Arc<std::sync::RwLock<Arc<ActiveClient>>>,
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub(super) fn origin(input: &str) -> Result<Url> {
    origin_with_policy(input, false)
}

pub(super) fn origin_with_policy(input: &str, allow_insecure_http: bool) -> Result<Url> {
    let url = Url::parse(input)?;
    let unspecified_host = matches!(
        url.host(),
        Some(url::Host::Ipv4(ip)) if ip.is_unspecified()
    ) || matches!(
        url.host(),
        Some(url::Host::Ipv6(ip)) if ip.is_unspecified()
    );
    if url.host().is_none()
        || unspecified_host
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err("Maka Server URL must be an HTTP(S) origin".into());
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if allow_insecure_http || is_loopback_host(&url) => Ok(url),
        _ => Err(
            "Maka Server requires HTTPS except on loopback (pass --allow-insecure-http to opt in on private networks)"
                .into(),
        ),
    }
}

#[derive(Debug)]
pub struct ApiError {
    pub status: reqwest::StatusCode,
    detail: Option<String>,
    pub actual_revision: Option<u64>,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Maka Server returned {}", self.status)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        if let Some(revision) = self.actual_revision {
            write!(f, " (current revision {revision})")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

impl MakaServerClient {
    /// Verify the advertised HTTPS endpoint before exporting its leaf as an enrollment pin.
    pub async fn ca_verified_leaf_sha256(server_url: &str, ca_der: Vec<u8>) -> Result<[u8; 32]> {
        let origin = origin(server_url)?;
        if origin.scheme() != "https" {
            return Err("Maka Server custom TLS trust requires HTTPS".into());
        }
        let config = TlsTrust::CaDer(ca_der).client_config(&origin)?;
        let name = tls::server_name(&origin)?;
        let port = origin.port().unwrap_or(443);
        timeout(Duration::from_secs(5), async {
            let stream = match origin.host().expect("validated origin") {
                url::Host::Domain(host) => TcpStream::connect((host, port)).await?,
                url::Host::Ipv4(ip) => TcpStream::connect((ip, port)).await?,
                url::Host::Ipv6(ip) => TcpStream::connect((ip, port)).await?,
            };
            let tls = TlsConnector::from(Arc::new(config))
                .connect(name, stream)
                .await?;
            let leaf = tls
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|chain| chain.first())
                .ok_or("Maka Server did not present a TLS leaf certificate")?;
            Ok(Sha256::digest(leaf.as_ref()).into())
        })
        .await?
    }

    pub fn new(server_url: &str, trust: TlsTrust) -> Result<Self> {
        Self::new_with_insecure_http(server_url, trust, false)
    }

    /// Opt in to plaintext HTTP on non-loopback hosts (for example over an
    /// already-encrypted Tailscale/WireGuard network).
    pub fn new_with_insecure_http(
        server_url: &str,
        trust: TlsTrust,
        allow_insecure_http: bool,
    ) -> Result<Self> {
        Self::new_with_local_override(server_url, trust, allow_insecure_http, None)
    }

    /// Build a client that optionally directs connections for the server's logical
    /// hostname to a specific local socket address while preserving SNI and SAN checks.
    pub fn new_with_local_override(
        server_url: &str,
        trust: TlsTrust,
        allow_insecure_http: bool,
        local_override: Option<std::net::SocketAddr>,
    ) -> Result<Self> {
        let origin = origin_with_policy(server_url, allow_insecure_http)?;
        // web_host_upgrade() uses HTTP/1.1 Connection/Upgrade headers, which HTTP/2 strips.
        let mut builder = Client::builder()
            .http1_only()
            .redirect(Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(5));
        if let Some(addr) = local_override
            && let Some(host) = origin.host_str()
        {
            builder = builder.resolve(host, addr);
        }
        if trust != TlsTrust::System {
            if origin.scheme() != "https" {
                return Err("Maka Server custom TLS trust requires HTTPS".into());
            }
            builder = builder.tls_backend_preconfigured(trust.client_config(&origin)?);
        }
        Ok(Self::from_active(ActiveClient {
            origin,
            http: builder.build()?,
            allow_insecure_http,
            relay: None,
        }))
    }

    pub async fn via_relay(target: ServerRelayTarget) -> Result<Self> {
        Self::via_relay_with_identity(target, None).await
    }

    pub async fn via_relay_with_identity(
        target: ServerRelayTarget,
        identity: Option<&DeviceIdentity>,
    ) -> Result<Self> {
        let relay = ServerApiRelayTransport::bind_with_identity(target, identity).await?;
        Ok(Self::from_active(ActiveClient {
            origin: relay.origin(),
            http: relay.request_client()?,
            allow_insecure_http: false,
            relay: Some(relay),
        }))
    }

    pub fn from_relay_endpoint(
        endpoint: Arc<crate::PeerEndpoint>,
        server_peer_id: &str,
    ) -> Result<Self> {
        let relay = ServerApiRelayTransport::from_endpoint(endpoint, server_peer_id)?;
        Ok(Self::from_active(ActiveClient {
            origin: relay.origin(),
            http: relay.request_client()?,
            allow_insecure_http: false,
            relay: Some(relay),
        }))
    }

    pub fn is_relay_backed(&self) -> bool {
        self.active().relay.is_some()
    }

    pub fn relay_control_peer_id(&self) -> Option<String> {
        self.active()
            .relay
            .as_ref()
            .map(ServerApiRelayTransport::server_peer_id)
    }

    pub fn is_relay_closed(&self) -> bool {
        self.active()
            .relay
            .as_ref()
            .is_some_and(ServerApiRelayTransport::is_closed)
    }

    pub fn has_relay_auth_denied(&self) -> bool {
        self.active()
            .relay
            .as_ref()
            .is_some_and(ServerApiRelayTransport::has_relay_auth_denied)
    }

    pub fn has_newer_valid_grant(&self, now_unix_secs: u64, next_relays: &[crate::Relay]) -> bool {
        self.active()
            .relay
            .as_ref()
            .is_some_and(|relay| relay.has_newer_valid_grant(now_unix_secs, next_relays))
    }

    fn from_active(active: ActiveClient) -> Self {
        Self {
            active: Arc::new(std::sync::RwLock::new(Arc::new(active))),
        }
    }

    pub fn server_url(&self) -> String {
        self.active().origin.to_string()
    }

    pub fn switch_endpoint(&self, next: &Self) {
        let next = next.active();
        *self.active.write().unwrap() = next;
    }

    pub async fn close(&self) {
        let active = self.active();
        if let Some(relay) = &active.relay {
            relay.close().await;
        }
    }

    pub async fn switch_and_close_previous(&self, next: &Self) {
        let previous = {
            let next = next.active();
            let mut guard = self.active.write().unwrap();
            std::mem::replace(&mut *guard, next)
        };
        if let Some(relay) = &previous.relay {
            relay.close().await;
        }
    }

    fn active(&self) -> Arc<ActiveClient> {
        self.active.read().unwrap().clone()
    }
}

impl ActiveClient {
    fn supports_web_host_streams(&self) -> bool {
        self.relay.is_some()
            || self.origin.scheme() == "https"
            || self.allow_insecure_http
            || is_loopback_host(&self.origin)
    }

    fn request(&self, method: Method, endpoint: &str) -> RequestBuilder {
        self.http
            .request(method, self.origin.join(endpoint).expect("static API path"))
    }

    async fn execute(&self, request: RequestBuilder) -> Result<Response> {
        match &self.relay {
            Some(relay) => relay.send(request, Duration::from_secs(5)).await,
            None => Ok(request.send().await.map_err(reqwest::Error::without_url)?),
        }
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let response = self.execute(request).await?;
        if !response.status().is_success() {
            let status = response.status();
            #[derive(serde::Deserialize)]
            struct ErrorBody {
                error: String,
                #[serde(rename = "actualRevision")]
                actual_revision: Option<u64>,
            }
            let body = response.json::<ErrorBody>().await.ok();
            let actual_revision = body.as_ref().and_then(|body| body.actual_revision);
            let detail = body.map(|body| body.error);
            return Err(ApiError {
                status,
                detail,
                actual_revision,
            }
            .into());
        }
        Ok(response)
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        Ok(self
            .send(request)
            .await?
            .json()
            .await
            .map_err(reqwest::Error::without_url)?)
    }

    async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
        body: &impl serde::Serialize,
    ) -> Result<T> {
        let request = self
            .request(Method::POST, path)
            .bearer_auth(token)
            .json(body);
        self.json(request).await
    }

    fn mirror_get<'a>(
        &self,
        token: &str,
        path: &[&str],
        params: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<RequestBuilder> {
        validate_bearer(token)?;
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("validated origin")
            .pop_if_empty()
            .extend(["api", "v1", "mirror"])
            .extend(path.iter().copied());
        for (key, value) in params {
            if let Some(value) = value {
                url.query_pairs_mut().append_pair(key, value);
            }
        }
        Ok(self.http.get(url).bearer_auth(token))
    }
}

impl MakaServerClient {
    pub async fn publish_config(
        &self,
        token: &str,
        request: &PublishConfig,
    ) -> Result<ConfigRevision> {
        validate_bearer(token)?;
        self.active()
            .post_json("/api/v1/config/publish", token, request)
            .await
    }

    pub async fn latest_config(
        &self,
        token: &str,
        since: Option<u64>,
    ) -> Result<Option<SharedConfigSnapshot>> {
        validate_bearer(token)?;
        let active = self.active();
        let mut url = active
            .origin
            .join("/api/v1/config/latest")
            .expect("static API path");
        if let Some(since) = since {
            url.query_pairs_mut()
                .append_pair("sinceRevision", &since.to_string());
        }
        let response = active.send(active.http.get(url).bearer_auth(token)).await?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            return Ok(None);
        }
        Ok(Some(
            response.json().await.map_err(reqwest::Error::without_url)?,
        ))
    }

    pub fn supports_web_host_streams(&self) -> bool {
        self.active().supports_web_host_streams()
    }

    pub async fn web_host_control(&self, token: &str) -> Result<reqwest::Upgraded> {
        self.web_host_upgrade(WEB_HOST_CONTROL_PATH, token).await
    }

    pub async fn web_host_stream(&self, token: &str, id: Uuid) -> Result<reqwest::Upgraded> {
        self.web_host_upgrade(&format!("{WEB_HOST_STREAM_PATH}/{id}"), token)
            .await
    }

    async fn web_host_upgrade(&self, endpoint: &str, token: &str) -> Result<reqwest::Upgraded> {
        let active = self.active();
        if !active.supports_web_host_streams() {
            return Err("Host Web streams require HTTPS or explicit --allow-insecure-http".into());
        }
        validate_bearer(token)?;
        let req = active
            .request(Method::GET, endpoint)
            .bearer_auth(token)
            .header(reqwest::header::CONNECTION, "upgrade")
            .header(reqwest::header::UPGRADE, WEB_HOST_UPGRADE);
        let response = active.execute(req).await?;
        if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS
            || !response
                .headers()
                .get(reqwest::header::UPGRADE)
                .is_some_and(|header| header == WEB_HOST_UPGRADE)
        {
            return Err(format!(
                "Maka Server refused Host Web stream ({})",
                response.status()
            )
            .into());
        }
        Ok(response
            .upgrade()
            .await
            .map_err(reqwest::Error::without_url)?)
    }

    pub async fn health(&self) -> Result<Health> {
        let active = self.active();
        active
            .json(active.request(Method::GET, "/api/v1/health"))
            .await
    }

    pub async fn invite(&self, token: &str, request: &InviteRequest) -> Result<Invite> {
        validate_bearer(token)?;
        self.active()
            .post_json("/api/v1/invites", token, request)
            .await
    }

    pub async fn join_host(
        &self,
        token: &str,
        identity: &DeviceIdentity,
        root_id: RegisteredRootId,
        display_name: String,
    ) -> Result<HostJoined> {
        self.join_host_with_device(token, identity, root_id, display_name, None)
            .await
    }

    pub async fn join_host_with_device(
        &self,
        token: &str,
        identity: &DeviceIdentity,
        root_id: RegisteredRootId,
        display_name: String,
        device: Option<DeviceJoinRequest>,
    ) -> Result<HostJoined> {
        validate_bearer(token)?;
        let mut request = host_join_request(token, identity, root_id, display_name)?;
        request.device = device;
        self.active()
            .post_json("/api/v1/hosts/join", token, &request)
            .await
    }

    pub async fn join_device(
        &self,
        token: &str,
        identity: &DeviceIdentity,
        display_name: String,
    ) -> Result<DeviceJoined> {
        validate_bearer(token)?;
        let request = device_join_request(token, identity, display_name)?;
        self.active()
            .post_json("/api/v1/devices/join", token, &request)
            .await
    }

    pub async fn heartbeat(&self, token: &str, request: &HeartbeatRequest) -> Result<Heartbeat> {
        validate_bearer(token)?;
        self.active()
            .post_json("/api/v1/hosts/heartbeat", token, request)
            .await
    }

    pub async fn mint_host_relay_grant(
        &self,
        host_token: &str,
        request: &HostRelayGrantRequest,
    ) -> Result<HostRelayGrantResponse> {
        validate_bearer(host_token)?;
        self.active()
            .post_json("/api/v1/host/relay-grant", host_token, request)
            .await
    }

    pub async fn directory(&self, token: &str) -> Result<ServerDirectorySnapshot> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::GET, "/api/v1/directory")
            .bearer_auth(token);
        active.json(req).await
    }

    pub async fn check_host_device(
        &self,
        token: &str,
        request: &CheckHostDeviceRequest,
    ) -> Result<bool> {
        validate_bearer(token)?;
        self.active()
            .post_json("/api/v1/hosts/check-device", token, request)
            .await
    }

    pub async fn revoke(&self, token: &str, peer_id: ServerPeerId) -> Result<Revoked> {
        validate_bearer(token)?;
        self.active()
            .post_json(
                "/api/v1/devices/revoke",
                token,
                &RevokeDeviceRequest { peer_id },
            )
            .await
    }

    pub async fn revoke_host(&self, token: &str, root_id: RegisteredRootId) -> Result<Revoked> {
        self.revoke_host_with_options(token, root_id, false).await
    }

    pub async fn revoke_host_with_options(
        &self,
        token: &str,
        root_id: RegisteredRootId,
        purge_mirror: bool,
    ) -> Result<Revoked> {
        validate_bearer(token)?;
        let active = self.active();
        let mut request = active
            .request(Method::POST, "/api/v1/hosts/revoke")
            .bearer_auth(token)
            .json(&RevokeHostRequest {
                root_id,
                purge_mirror,
            });
        if purge_mirror {
            request = request.timeout(Duration::from_secs(65));
        }
        active.json(request).await
    }

    pub async fn notify(&self, token: &str, notification: &Notification) -> Result<()> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/notify")
            .bearer_auth(token)
            .json(notification);
        active.send(req).await?;
        Ok(())
    }

    pub async fn host_offline(&self, token: &str) -> Result<()> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/hosts/offline")
            .bearer_auth(token)
            .timeout(Duration::from_secs(1));
        active.send(req).await?;
        Ok(())
    }

    pub async fn mirror_sync(&self, token: &str, cursor: Option<Uuid>) -> Result<MirrorSync> {
        let cursor = cursor.map(|cursor| cursor.to_string());
        let active = self.active();
        let request = active.mirror_get(token, &["push"], [("cursor", cursor.as_deref())])?;
        active.json(request).await
    }

    pub async fn mirror_push(&self, token: &str, push: &MirrorPush) -> Result<MirrorPushed> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/mirror/push")
            .bearer_auth(token)
            .timeout(Duration::from_secs(16))
            .json(push);
        active.json(req).await
    }

    pub async fn mirror_projects(&self, token: &str) -> Result<MirrorProjects> {
        let active = self.active();
        let request = active.mirror_get(token, &["projects"], [])?;
        active.json(request).await
    }

    pub async fn mirror_sessions(
        &self,
        token: &str,
        filter: &MirrorSessionFilter,
    ) -> Result<MirrorSessions> {
        let cursor = filter
            .cursor
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let limit = filter.limit.map(|value| value.to_string());
        let active = self.active();
        let request = active.mirror_get(
            token,
            &["sessions"],
            [
                ("repo_identity", filter.repo_identity.as_deref()),
                (
                    "root_id",
                    filter.root_id.as_ref().map(RegisteredRootId::as_str),
                ),
                ("cursor", cursor.as_deref()),
                ("limit", limit.as_deref()),
            ],
        )?;
        active.json(request).await
    }

    /// Pass the previous page's cursor to resume. A history change expires the cursor (409).
    /// A message that exceeds an empty page returns HTTP 413.
    pub async fn mirror_transcript(
        &self,
        token: &str,
        root: &RegisteredRootId,
        session: &str,
        cursor: Option<&MirrorTranscriptCursor>,
        limit: Option<u32>,
    ) -> Result<MirrorTranscript> {
        let cursor = cursor.map(serde_json::to_string).transpose()?;
        let limit = limit.map(|value| value.to_string());
        let active = self.active();
        let req = active
            .mirror_get(
                token,
                &["sessions", root.as_str(), session],
                [("cursor", cursor.as_deref()), ("limit", limit.as_deref())],
            )?
            .timeout(Duration::from_secs(15));
        active.json(req).await
    }

    pub async fn mirror_search(
        &self,
        token: &str,
        query: &str,
        limit: Option<u32>,
    ) -> Result<MirrorSearch> {
        let limit = limit.map(|value| value.to_string());
        let active = self.active();
        let request = active.mirror_get(
            token,
            &["search"],
            [("q", Some(query)), ("limit", limit.as_deref())],
        )?;
        active.json(request).await
    }

    pub async fn storage_overview(&self, token: &str) -> Result<StorageOverview> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::GET, "/api/v1/storage")
            .bearer_auth(token)
            .timeout(Duration::from_secs(20));
        active.json(req).await
    }

    pub async fn storage_policy_preview(
        &self,
        token: &str,
        request: &StoragePolicyPreviewRequest,
    ) -> Result<StoragePolicyPreview> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/storage/policy/preview")
            .bearer_auth(token)
            .timeout(Duration::from_secs(20))
            .json(request);
        active.json(req).await
    }

    pub async fn storage_update_policy(
        &self,
        token: &str,
        request: &StoragePolicyUpdateRequest,
    ) -> Result<StorageActionResult> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::PUT, "/api/v1/storage/policy")
            .bearer_auth(token)
            .timeout(Duration::from_secs(65))
            .json(request);
        active.json(req).await
    }

    pub async fn storage_set_host_pause(
        &self,
        token: &str,
        root_id: &RegisteredRootId,
        request: &HostMirrorPauseRequest,
    ) -> Result<StorageActionResult> {
        validate_bearer(token)?;
        let active = self.active();
        let mut url = active.origin.clone();
        url.path_segments_mut()
            .expect("validated origin")
            .pop_if_empty()
            .extend(["api", "v1", "storage", "hosts", root_id.as_str(), "pause"]);
        let req = active
            .http
            .post(url)
            .bearer_auth(token)
            .timeout(Duration::from_secs(65))
            .json(request);
        active.json(req).await
    }

    pub async fn storage_delete_host(
        &self,
        token: &str,
        root_id: &RegisteredRootId,
        compact: bool,
    ) -> Result<StorageActionResult> {
        validate_bearer(token)?;
        let active = self.active();
        let mut url = active.origin.clone();
        url.path_segments_mut()
            .expect("validated origin")
            .pop_if_empty()
            .extend(["api", "v1", "storage", "hosts", root_id.as_str()]);
        url.query_pairs_mut()
            .append_pair("compact", if compact { "true" } else { "false" });
        let req = active
            .http
            .delete(url)
            .bearer_auth(token)
            .timeout(Duration::from_secs(65));
        active.json(req).await
    }

    pub async fn storage_prune_orphans(
        &self,
        token: &str,
        request: &PruneOrphansRequest,
    ) -> Result<StorageActionResult> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/storage/prune-orphans")
            .bearer_auth(token)
            .timeout(Duration::from_secs(65))
            .json(request);
        active.json(req).await
    }

    pub async fn storage_exclude_session(
        &self,
        token: &str,
        request: &ExcludeSessionRequest,
    ) -> Result<StorageActionResult> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/storage/sessions/exclude")
            .bearer_auth(token)
            .timeout(Duration::from_secs(65))
            .json(request);
        active.json(req).await
    }

    pub async fn storage_restore_session(
        &self,
        token: &str,
        request: &RestoreSessionRequest,
    ) -> Result<RestoreSessionResponse> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/storage/sessions/restore")
            .bearer_auth(token)
            .timeout(Duration::from_secs(20))
            .json(request);
        active.json(req).await
    }

    pub async fn storage_compact(&self, token: &str) -> Result<StorageActionResult> {
        validate_bearer(token)?;
        let active = self.active();
        let req = active
            .request(Method::POST, "/api/v1/storage/compact")
            .bearer_auth(token)
            .timeout(Duration::from_secs(65));
        active.json(req).await
    }
}

/// Deduplicate and normalize candidate Maka Server API origin URLs, keeping only valid
/// origins permitted by `allow_insecure_http`.
pub fn dedupe_server_urls(
    primary: &str,
    extras: &[String],
    allow_insecure_http: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw in std::iter::once(primary).chain(extras.iter().map(String::as_str)) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(url) = origin_with_policy(trimmed, allow_insecure_http) {
            let canonical = url.to_string();
            if !out.contains(&canonical) {
                out.push(canonical);
            }
        }
    }
    out
}

/// Concurrently probe candidate Maka Server API origins (Happy Eyeballs) and return the
/// first client that passes TLS verification and responds with `ok: true` on `/api/v1/health`.
pub async fn race_reachable_server_client(
    candidates: &[String],
    trust: &TlsTrust,
    allow_insecure_http: bool,
) -> Result<(MakaServerClient, Health)> {
    race_reachable_server_client_with_relay(candidates, trust, allow_insecure_http, None).await
}

pub async fn race_reachable_server_client_with_relay(
    candidates: &[String],
    trust: &TlsTrust,
    allow_insecure_http: bool,
    relay: Option<ServerRelayTarget>,
) -> Result<(MakaServerClient, Health)> {
    use futures_util::future::select_ok;

    const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

    let mut valid_clients = Vec::new();
    let mut first_err: Option<Box<dyn std::error::Error + Send + Sync>> = None;
    let mut seen = Vec::new();
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match MakaServerClient::new_with_insecure_http(trimmed, trust.clone(), allow_insecure_http)
        {
            Ok(client) => {
                let canonical = client.server_url();
                if !seen.contains(&canonical) {
                    seen.push(canonical);
                    valid_clients.push(client);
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
        match MakaServerClient::via_relay(target).await {
            Ok(client) => valid_clients.push(client),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    if valid_clients.is_empty() {
        return Err(first_err.unwrap_or_else(|| "no valid Maka Server URLs to connect to".into()));
    }
    if valid_clients.len() == 1 {
        let client = valid_clients.pop().unwrap();
        let health = timeout(PROBE_TIMEOUT, client.health())
            .await
            .map_err(|_| "Maka Server health probe timed out")??;
        if !health.ok {
            return Err("Maka Server health check reported not ok".into());
        }
        return Ok((client, health));
    }
    let probes = valid_clients
        .into_iter()
        .map(|client| {
            Box::pin(async move {
                let health = timeout(PROBE_TIMEOUT, client.health()).await.map_err(
                    |_| -> Box<dyn std::error::Error + Send + Sync> {
                        "Maka Server health probe timed out".into()
                    },
                )??;
                if !health.ok {
                    return Err("Maka Server health check reported not ok".into());
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((client, health))
            })
        })
        .collect::<Vec<_>>();
    let (winner, _rest) = select_ok(probes).await?;
    Ok(winner)
}

pub fn device_join_request(
    token: &str,
    identity: &DeviceIdentity,
    display_name: String,
) -> Result<DeviceJoinRequest> {
    Ok(DeviceJoinRequest {
        peer_id: identity.public_key().to_string().try_into()?,
        display_name,
        proof: Enrollment::Device.proof(identity, token),
    })
}

pub(super) fn host_join_request(
    token: &str,
    identity: &DeviceIdentity,
    root_id: RegisteredRootId,
    display_name: String,
) -> Result<HostJoinRequest> {
    Ok(HostJoinRequest {
        peer_id: identity.public_key().to_string().try_into()?,
        proof: Enrollment::Host(&root_id).proof(identity, token),
        root_id,
        display_name,
        device: None,
    })
}
