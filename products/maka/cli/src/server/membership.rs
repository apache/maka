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

use maka_event_log::root::RootOwner;
use maka_host_runtime::{
    HostError,
    application::host::remote_access::{
        ExternalServerStatus, JoinServer, JoinedServer, LeftServer, ServerTrust,
    },
};
use maka_remote_pairing::{DeviceIdentity, HOST_IDENTITY_FILE, RelayEndpoint, default_host_name};
use maka_remote_transport::{
    PeerEndpoint, Relay, ServerProfile, TlsTrust, is_authenticated_https_fallback,
    lookup_relay_grant,
    maka_server::{
        DeviceJoinRequest, HostJoined, MakaServer, MakaServerClient, RegisteredRootId,
        ServerPeerId, dedupe_server_urls, race_reachable_server_client,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
};

const FILE: &str = "maka-server.json";

pub(crate) enum RoamOutcome {
    Switched(MakaServerClient),
    /// HTTPS candidates failed and no compatible live HostPeerTransport dialer can be reused;
    /// caller must stop any incompatible Host transport before binding a fresh relay client.
    NeedsFreshRelay,
    Unchanged,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Membership {
    server_profile: Option<ServerProfile>,
    root_id: RegisteredRootId,
    peer_id: ServerPeerId,
    pub(crate) server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) server_urls: Vec<String>,
    /// Origins supplied at join can be absent from the Server's own advertisements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    join_urls: Vec<String>,
    pub(crate) host_token: String,
    pub(crate) relay_urls: Vec<RelayEndpoint>,
    pub(crate) relay_auth_token: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) relay_grants: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) no_mirror: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) no_config_sync: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) allow_insecure_http: bool,
    trust: ServerTrust,
    /// Built-in Maka Server self-membership lives in memory only; never overwrite external maka-server.json.
    #[serde(skip)]
    pub(crate) ephemeral: bool,
    /// Optional loopback/bound socket override for custom-PEM DNS hostnames so TLS SNI + SAN
    /// and leaf-pin verification succeed against the local listener without external DNS.
    #[serde(skip)]
    pub(crate) local_override: Option<std::net::SocketAddr>,
    /// Stable state key for config_sync adoption tracking (distinguishes different built-in state dirs).
    #[serde(skip)]
    pub(crate) config_sync_key: Option<String>,
    #[serde(skip)]
    pub(crate) builtin_public_relays: Vec<Relay>,
    #[serde(skip)]
    pub(crate) builtin_local_relay_url: Option<String>,
    #[serde(skip)]
    pub(crate) builtin_room_relays: Vec<RelayEndpoint>,
    #[serde(skip)]
    pub(crate) builtin_room_relays_authenticated: bool,
}

impl Membership {
    pub(crate) async fn load(root: PathBuf) -> Result<Option<Self>, HostError> {
        let data = match tokio::fs::read(root.join(FILE)).await {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let value: serde_json::Value = serde_json::from_slice(&data)?;
        let upgrade = value.get("serverProfile").is_none();
        let mut membership: Self = serde_json::from_value(value)?;
        let before = membership.relay_urls.len();
        membership
            .relay_urls
            .retain(|route| !is_unspecified_relay_route(route));
        if upgrade || membership.relay_urls.len() != before {
            let data = serde_json::to_vec(&membership)?;
            tokio::task::spawn_blocking(move || write_membership(&root, &data)).await??;
        }
        Ok(Some(membership))
    }

    pub(crate) fn control_relays(&self) -> &[RelayEndpoint] {
        self.server_profile
            .as_ref()
            .map(|profile| profile.control_relays.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) async fn client_for_host(
        &self,
        identity: &DeviceIdentity,
    ) -> Result<MakaServerClient, HostError> {
        if let Some(profile) = &self.server_profile {
            return MakaServerClient::via_relay_with_identity(profile.target()?, Some(identity))
                .await;
        }
        MakaServerClient::new_with_local_override(
            &self.server_url,
            tls_trust(&self.trust),
            self.allow_insecure_http,
            self.local_override,
        )
    }

    pub(crate) async fn disable_mirror_if_requested(
        &self,
        identity: &DeviceIdentity,
    ) -> Result<(), HostError> {
        use maka_remote_transport::maka_server::{MirrorPush, MirrorPushed};

        if self.no_mirror {
            let client = self.client_for_host(identity).await?;
            let outcome = async {
                let previous_cursor = client.mirror_sync(&self.host_token, None).await?.cursor;
                let result = client
                    .mirror_push(&self.host_token, &MirrorPush::Disable { previous_cursor })
                    .await?;
                if !matches!(result, MirrorPushed::Disabled) {
                    return Err("Maka Server did not disable the Host mirror".into());
                }
                Ok::<_, HostError>(())
            }
            .await;
            client.close().await;
            outcome?;
        }
        Ok(())
    }

    pub(crate) fn receipt_with_companion(
        &self,
        companion: Option<CompanionReceipt>,
    ) -> JoinedServer {
        let (server_url, device_token) = match companion {
            Some(companion) => (companion.server_url, Some(companion.device_token)),
            None => (self.server_url.clone(), None),
        };
        JoinedServer {
            root_id: self.root_id.clone(),
            peer_id: self.peer_id.clone(),
            server_url,
            server_urls: self.server_urls.clone(),
            relay_urls: self.relay_urls.clone(),
            mirror_enabled: !self.no_mirror,
            config_sync_enabled: !self.no_config_sync,
            device_token,
        }
    }

    pub(crate) fn external_status(&self) -> ExternalServerStatus {
        let cert_sha256 = match &self.trust {
            ServerTrust::LeafSha256(pin) => Some(hex::encode(pin)),
            _ => None,
        };
        ExternalServerStatus {
            server_url: match &self.server_profile {
                Some(profile) => format!("maka://{}/", profile.control_peer_id),
                None => display_server_url(&self.server_url),
            },
            mirror_enabled: !self.no_mirror,
            config_sync_enabled: !self.no_config_sync,
            cert_sha256,
        }
    }

    pub(crate) async fn inspect_file(root: PathBuf) -> io::Result<MembershipFile> {
        let data = match tokio::fs::read(root.join(FILE)).await {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(MembershipFile::Absent);
            }
            Err(error) => return Err(error),
        };
        match serde_json::from_slice::<Self>(&data) {
            Ok(membership) => Ok(MembershipFile::Valid(Box::new(membership))),
            Err(_) => Ok(MembershipFile::Corrupt),
        }
    }

    pub(crate) async fn remove(owner: Arc<RootOwner>) -> Result<(), HostError> {
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            owner.validate_current()?;
            let dir = owner.canonical_path();
            match std::fs::remove_file(dir.join(FILE)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            }
            #[cfg(unix)]
            std::fs::File::open(dir)?.sync_all()?;
            Ok(())
        })
        .await??;
        Ok(())
    }

    pub(crate) fn relays(&self) -> Result<Vec<Relay>, HostError> {
        self.relay_urls
            .iter()
            .map(|endpoint| {
                let mut endpoint = endpoint.clone();
                let mut ca = None;
                if self.server_profile.is_none()
                    && endpoint.cert_sha256.is_none()
                    && endpoint.url.starts_with("https://")
                    && reqwest::Url::parse(&self.server_url)?.host()
                        == reqwest::Url::parse(&endpoint.url)?.host()
                {
                    match &self.trust {
                        ServerTrust::CaDer(cert) => ca = Some(cert.clone()),
                        ServerTrust::LeafSha256(pin) => {
                            endpoint.cert_sha256 = Some(hex::encode(pin))
                        }
                        ServerTrust::System => {}
                    }
                }
                let token = lookup_relay_grant(&self.relay_grants, &endpoint.url)
                    .map(str::to_owned)
                    .or_else(|| self.relay_auth_token.clone());
                Relay::new(&endpoint, ca, token)
            })
            .collect()
    }

    pub(crate) async fn clear_relay_grants(
        &mut self,
        owner: Arc<RootOwner>,
    ) -> Result<(), HostError> {
        let had_profile_grants = self
            .server_profile
            .as_ref()
            .is_some_and(|profile| !profile.relay_grants.is_empty());
        if self.relay_grants.is_empty() && !had_profile_grants {
            return Ok(());
        }
        self.relay_grants.clear();
        if let Some(profile) = self.server_profile.as_mut() {
            profile.relay_grants.clear();
            self.server_url = profile.locator()?;
        }
        if !self.ephemeral {
            self.persist(owner).await?;
        }
        Ok(())
    }

    pub(crate) async fn refresh_relays(
        &mut self,
        owner: Arc<RootOwner>,
        relay_urls: Vec<RelayEndpoint>,
        relay_auth_token: Option<String>,
        relay_grants: BTreeMap<String, String>,
    ) -> Result<RelayRefresh, HostError> {
        let updated_profile = self
            .server_profile
            .as_ref()
            .map(|profile| profile.with_grants_from(&relay_grants));
        let routes_changed =
            self.relay_urls != relay_urls || self.relay_auth_token != relay_auth_token;
        let grants_changed =
            self.relay_grants != relay_grants || self.server_profile != updated_profile;
        if !routes_changed && !grants_changed {
            return Ok(RelayRefresh::Unchanged);
        }
        let server_url = match &updated_profile {
            Some(profile) => profile.locator()?,
            None => self.server_url.clone(),
        };
        let updated = Self {
            server_profile: updated_profile,
            server_url,
            relay_urls,
            relay_auth_token,
            relay_grants,
            ..self.clone()
        };
        updated.relays()?;
        if !self.ephemeral {
            updated.persist(owner).await?;
        }
        *self = updated;
        if routes_changed {
            Ok(RelayRefresh::RoutesChanged)
        } else {
            Ok(RelayRefresh::GrantsUpdated)
        }
    }

    pub(crate) async fn persist<T: Borrow<RootOwner> + Send + 'static>(
        &self,
        owner: T,
    ) -> Result<T, HostError> {
        let data = serde_json::to_vec(self)?;
        Ok(tokio::task::spawn_blocking(move || -> io::Result<T> {
            let root = owner.borrow();
            root.validate_current()?;
            let dir = root.canonical_path();
            write_membership(dir, &data)?;
            Ok(owner)
        })
        .await??)
    }

    fn merged_server_urls(&self, reported: &[String]) -> Vec<String> {
        let mut urls = dedupe_server_urls(&self.server_url, reported, self.allow_insecure_http);
        for url in &self.join_urls {
            if !urls.contains(url) {
                urls.push(url.clone());
            }
        }
        urls
    }

    pub(crate) async fn refresh_server_urls<O: Borrow<RootOwner> + Send + 'static>(
        &mut self,
        root: O,
        reported: Vec<String>,
    ) -> Result<bool, HostError> {
        if self.ephemeral || reported.is_empty() {
            return Ok(false);
        }
        let merged = self.merged_server_urls(&reported);
        if merged == self.server_urls {
            return Ok(false);
        }
        self.server_urls = merged;
        self.persist(root).await?;
        Ok(true)
    }

    pub(crate) fn http_candidates(&self) -> Vec<String> {
        let has_profile = self.server_profile.is_some();
        let has_pin = matches!(self.trust, ServerTrust::LeafSha256(_));
        let mut urls = Vec::new();
        for url in self
            .server_urls
            .iter()
            .chain(self.join_urls.iter())
            .filter(|u| {
                if has_profile {
                    is_authenticated_https_fallback(u, has_pin)
                } else {
                    u.starts_with("http://") || u.starts_with("https://")
                }
            })
        {
            if !urls.contains(url) {
                urls.push(url.clone());
            }
        }
        urls
    }

    /// Re-race all known candidate server endpoints (including server-authenticated HTTPS fallback
    /// for relay-profile members recovering from an expired grant, or relay fallback when HTTPS
    /// leaves the LAN). When switching HTTP -> relay while a healthy HostPeerTransport dialer is
    /// already running, reuse that shared PeerEndpoint so the Host identity never self-preempts.
    pub(crate) async fn roam_to_reachable<O: Borrow<RootOwner> + Send + 'static>(
        &mut self,
        root: O,
        currently_relay: bool,
        shared_dialer: Option<Arc<PeerEndpoint>>,
    ) -> Result<RoamOutcome, HostError> {
        if self.ephemeral {
            return Ok(RoamOutcome::Unchanged);
        }
        let has_profile = self.server_profile.is_some();
        let http_candidates = self.http_candidates();
        let can_probe_http = !http_candidates.is_empty()
            && (currently_relay || http_candidates.len() > 1 || has_profile);
        if can_probe_http
            && let Ok((winner, health)) = race_reachable_server_client(
                &http_candidates,
                &tls_trust(&self.trust),
                if has_profile {
                    false
                } else {
                    self.allow_insecure_http
                },
            )
            .await
        {
            let winner_url = winner.server_url().to_owned();
            let mut changed = false;
            if self.server_profile.is_none() && self.server_url != winner_url {
                self.server_url = winner_url;
                changed = true;
            }
            if !health.server_urls.is_empty() {
                let merged = self.merged_server_urls(&health.server_urls);
                if merged != self.server_urls {
                    self.server_urls = merged;
                    changed = true;
                }
            }
            if changed {
                self.persist(root).await?;
            }
            return Ok(RoamOutcome::Switched(winner));
        }
        if !currently_relay && let Some(profile) = &self.server_profile {
            if let Some(dialer) = shared_dialer
                && !dialer.is_closed()
                && !dialer.has_relay_auth_denied()
                && profile
                    .control_relays
                    .iter()
                    .all(|route| dialer.has_route(route))
                && let Ok(shared) =
                    MakaServerClient::from_relay_endpoint(dialer, &profile.control_peer_id)
            {
                return Ok(RoamOutcome::Switched(shared));
            }
            return Ok(RoamOutcome::NeedsFreshRelay);
        }
        Ok(RoamOutcome::Unchanged)
    }

    pub(crate) fn verify_identity(&self, root_id: &str, peer_id: &str) -> Result<(), HostError> {
        if self.root_id.as_str() != root_id || self.peer_id.as_str() != peer_id {
            return Err("Maka Server membership belongs to another Host identity".into());
        }
        Ok(())
    }
}

fn write_membership(dir: &std::path::Path, data: &[u8]) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(FILE))?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

async fn identity(owner: &RootOwner) -> Result<DeviceIdentity, HostError> {
    let path = owner.canonical_path().join(HOST_IDENTITY_FILE);
    Ok(tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path)).await??)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelayRefresh {
    Unchanged,
    GrantsUpdated,
    RoutesChanged,
}

pub(crate) struct CompanionReceipt {
    pub(crate) device_token: String,
    pub(crate) server_url: String,
}

pub(crate) enum MembershipFile {
    Absent,
    Valid(Box<Membership>),
    Corrupt,
}

/// Redact embedded profile relay grants or URL credentials/queries for operator display.
pub(super) fn display_server_url(raw: &str) -> String {
    if let Ok(Some(profile)) = ServerProfile::from_url(raw) {
        return format!("maka://{}/", profile.control_peer_id);
    }
    if let Ok(mut url) = reqwest::Url::parse(raw) {
        if url.scheme() == "maka" {
            if let Some(host) = url.host_str() {
                return format!("maka://{host}/");
            }
        } else {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            return url.into();
        }
    }
    raw.to_owned()
}

pub(super) async fn join(owner: RootOwner, request: JoinServer) -> Result<JoinedServer, HostError> {
    crate::serve::remote_access::require_builtin_disabled(owner.canonical_path()).await?;
    let identity = identity(&owner).await?;
    let (membership, companion) = enroll(&owner, &identity, request).await?;
    membership.persist(owner).await?;
    membership.disable_mirror_if_requested(&identity).await?;
    Ok(membership.receipt_with_companion(companion))
}

pub(super) async fn leave(owner: RootOwner) -> Result<LeftServer, HostError> {
    crate::serve::remote_access::require_builtin_disabled_for_leave(owner.canonical_path()).await?;
    let server_url = match Membership::inspect_file(owner.canonical_path().to_owned()).await? {
        MembershipFile::Absent => {
            return Ok(LeftServer {
                left: false,
                server_url: None,
            });
        }
        MembershipFile::Valid(membership) => Some(membership.external_status().server_url),
        MembershipFile::Corrupt => None,
    };
    let owner = Arc::new(owner);
    crate::serve::remote_access::clear_adopted_config(&owner).await?;
    Membership::remove(owner).await?;
    Ok(LeftServer {
        left: true,
        server_url,
    })
}

pub(crate) async fn enroll(
    owner: &RootOwner,
    identity: &DeviceIdentity,
    request: JoinServer,
) -> Result<(Membership, Option<CompanionReceipt>), HostError> {
    let candidates = dedupe_server_urls(
        &request.server_url,
        &request.server_urls,
        request.allow_insecure_http,
    );
    let profile = ServerProfile::from_url(&request.server_url)?;
    let client = if let Some(profile) = &profile {
        MakaServerClient::via_relay_with_identity(profile.target()?, Some(identity)).await?
    } else if candidates.len() > 1 {
        race_reachable_server_client(
            &candidates,
            &tls_trust(&request.trust),
            request.allow_insecure_http,
        )
        .await?
        .0
    } else {
        MakaServerClient::new_with_insecure_http(
            &request.server_url,
            tls_trust(&request.trust),
            request.allow_insecure_http,
        )?
    };
    let root_id: RegisteredRootId = owner.root_id().parse()?;
    let peer_id = identity.public_key().to_string();
    if let Some(existing) = Membership::load(owner.canonical_path().to_owned()).await? {
        existing.verify_identity(root_id.as_str(), &peer_id)?;
        let same_server = if let Some(profile) = &profile {
            existing
                .server_profile
                .as_ref()
                .is_some_and(|saved| saved.control_peer_id == profile.control_peer_id)
                || existing
                    .server_urls
                    .iter()
                    .chain(std::iter::once(&existing.server_url))
                    .filter_map(|url| ServerProfile::from_url(url).ok().flatten())
                    .any(|saved| saved.control_peer_id == profile.control_peer_id)
        } else {
            let active_url = client.server_url();
            existing.server_url == active_url
                || existing.server_urls.iter().any(|url| url == &active_url)
        };
        if !same_server {
            return Err("this State Root has already joined a different Maka Server".into());
        }
    }
    let name = request.name.unwrap_or_else(default_host_name);
    let companion_device = request.companion_device.map(|dev| DeviceJoinRequest {
        peer_id: dev.peer_id,
        display_name: dev.display_name,
        proof: dev.proof,
    });
    let join_result = client
        .join_host_with_device(
            &request.invite,
            identity,
            root_id.clone(),
            name,
            companion_device,
        )
        .await;
    let client_server_url = client.server_url();
    client.close().await;
    let mut joined = join_result?;
    let companion = match joined.device.take() {
        Some(companion) => {
            let server_url = match &profile {
                Some(profile) => profile
                    .with_grants_from(&companion.directory.relay_grants)
                    .locator()?,
                None => client_server_url.clone(),
            };
            Some(CompanionReceipt {
                device_token: companion.device_token,
                server_url,
            })
        }
        None => None,
    };
    let mut membership = Membership::from_enrollment(
        root_id,
        peer_id.try_into()?,
        &client_server_url,
        request.trust,
        joined,
    );
    if let Some(profile) = profile {
        let updated = profile.with_grants_from(&membership.relay_grants);
        membership.server_url = updated.locator()?;
        membership.server_profile = Some(updated);
    }
    membership.no_mirror = request.no_mirror;
    membership.no_config_sync = request.no_config_sync;
    membership.allow_insecure_http = request.allow_insecure_http;
    membership.join_urls = candidates;
    membership.server_urls = membership.merged_server_urls(&membership.server_urls);
    membership.relays()?;
    Ok((membership, companion))
}

pub(super) fn tls_trust(trust: &ServerTrust) -> TlsTrust {
    match trust {
        ServerTrust::System => TlsTrust::System,
        ServerTrust::CaDer(cert) => TlsTrust::CaDer(cert.clone()),
        ServerTrust::LeafSha256(pin) => TlsTrust::LeafSha256(*pin),
    }
}

pub(super) async fn join_local(
    owner: RootOwner,
    server: &MakaServer,
    server_url: &str,
    trust: ServerTrust,
    allow_insecure_http: bool,
) -> Result<RootOwner, HostError> {
    crate::serve::remote_access::require_builtin_disabled(owner.canonical_path()).await?;
    let identity = identity(&owner).await?;
    let root_id: RegisteredRootId = owner.root_id().parse()?;
    let peer_id = identity.public_key().to_string();
    if let Some(existing) = Membership::load(owner.canonical_path().to_owned()).await? {
        existing.verify_identity(root_id.as_str(), &peer_id)?;
        if existing.server_url != server_url {
            return Err("this State Root has already joined a different Maka Server".into());
        }
        return Ok(owner);
    }
    let joined = server
        .join_local_host(&identity, root_id.clone(), default_host_name())
        .await?;
    let mut membership =
        Membership::from_enrollment(root_id, peer_id.try_into()?, server_url, trust, joined);
    membership.allow_insecure_http = allow_insecure_http;
    membership.persist(owner).await
}

pub(crate) struct BuiltinLocalEnrollment {
    pub(crate) server_url: String,
    pub(crate) local_override: Option<std::net::SocketAddr>,
    pub(crate) config_sync_key: String,
    pub(crate) trust: ServerTrust,
    pub(crate) allow_insecure_http: bool,
    pub(crate) no_mirror: bool,
}

pub(crate) async fn enroll_builtin_local(
    owner: &RootOwner,
    identity: &DeviceIdentity,
    server: &MakaServer,
    options: BuiltinLocalEnrollment,
) -> Result<Membership, HostError> {
    let root_id: RegisteredRootId = owner.root_id().parse()?;
    let peer_id = identity.public_key().to_string();
    let joined = server
        .join_local_host(identity, root_id.clone(), default_host_name())
        .await?;
    let mut membership = Membership::from_enrollment(
        root_id,
        peer_id.try_into()?,
        &options.server_url,
        options.trust,
        joined,
    );
    membership.allow_insecure_http = options.allow_insecure_http;
    membership.no_mirror = options.no_mirror;
    membership.ephemeral = true;
    membership.local_override = options.local_override;
    membership.config_sync_key = Some(options.config_sync_key);
    membership.relays()?;
    Ok(membership)
}

impl Membership {
    fn from_enrollment(
        root_id: RegisteredRootId,
        peer_id: ServerPeerId,
        server_url: &str,
        trust: ServerTrust,
        joined: HostJoined,
    ) -> Self {
        Self {
            root_id,
            peer_id,
            server_profile: None,
            server_url: server_url.to_owned(),
            server_urls: joined.server_urls,
            join_urls: Vec::new(),
            host_token: joined.host_token,
            relay_urls: joined.relay_urls,
            relay_auth_token: joined.directory.relay_auth_token,
            relay_grants: joined.directory.relay_grants,
            no_mirror: false,
            no_config_sync: false,
            allow_insecure_http: false,
            trust,
            ephemeral: false,
            local_override: None,
            config_sync_key: None,
            builtin_public_relays: Vec::new(),
            builtin_local_relay_url: None,
            builtin_room_relays: Vec::new(),
            builtin_room_relays_authenticated: false,
        }
    }
}

fn is_unspecified_relay_route(route: &RelayEndpoint) -> bool {
    reqwest::Url::parse(&route.url)
        .ok()
        .and_then(|url| {
            url.host_str()?
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|ip| ip.is_unspecified())
}
