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

mod delegated;
mod fanout;
pub use delegated::{DELEGATED_ALPNS, DedicatedAuthority};
pub use fanout::{EDGE_ALPNS, EdgeFanoutHub, EdgePublication};
mod guest;
mod plugins;
pub use plugins::{PluginClient, SpacePlugin};
pub const ROOM_ALPNS: [&[u8]; 3] = [ROOM_ALPN_V3, ROOM_ALPN_V2, ROOM_ALPN];
pub use guest::GuestRooms;
use maka_agent_facts::{
    attachment::StorageRef,
    durable::{RunOwner, Terminal},
};
use maka_agent_native::{Publication, RoomReceiver};
pub use maka_agent_state::room::{
    core::{CoreRequest, SelfAgentBinding},
    invite::{AgentHint, MemberEvent, Watermark},
    projection::{RoomProjection, RoomRequest},
};
use maka_agent_state::{
    artifacts::{ArtifactStore, SessionScope},
    room::{
        RoomStore,
        invite::{Invite, Membership, Redemption},
    },
};
use maka_event_log::root_store::DataWriter;
use maka_host_runtime::application::host::Host;
use maka_remote_pairing::{
    ROOM_INVITE_GRANT_MAX_TTL_SECS, ROOM_MEMBER_GRANT_BUCKET_SECS, ROOM_MEMBER_GRANT_MIN_TTL_SECS,
    RelayEndpoint, RelayGrantScope, RelaySecret, bucketed_rolling_exp,
    room_invite::{RoomInvite, RoomMode, RoomRelayRoute, RoomRoutes},
    validate_pairing_name,
};
use maka_remote_transport::{
    PeerEndpoint, PeerStream, ROOM_ALPN, ROOM_ALPN_V2, ROOM_ALPN_V3, Relay, Result, RoomConnection,
    host::HostPeerTransport,
    maka_server::{HostRelayGrantRequest, MakaServerClient, ServerPeerId},
    room_link_metrics, room_recv, room_recv_limited, room_send,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncWriteExt, join},
    sync::{Notify, watch},
    task::JoinSet,
};
use uuid::Uuid;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock predates Unix epoch")
        .as_millis() as u64
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Stream {
    Preview {
        uri: String,
    },
    Redeem {
        uri: String,
        join_id: String,
        name: String,
        agent: Option<AgentHint>,
    },
    Events {
        membership_id: String,
    },
    View {
        membership_id: String,
    },
    Core {
        membership_id: String,
        request: CoreRequest,
    },
    Request {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        binding_only: bool,
        membership_id: String,
        request: RoomRequest,
    },
    Complete {
        membership_id: String,
        op_id: Uuid,
        terminal: Terminal,
    },
    Publish {
        membership_id: String,
        post: Publication,
    },
    SetAvatar {
        membership_id: String,
        agent: bool,
        bytes: Option<u64>,
    },
    Leave {
        membership_id: String,
    },
    Routes {
        membership_id: String,
    },
}

#[derive(Serialize, Deserialize)]
struct BindingReply {
    self_agent: Option<SelfAgentBinding>,
}

#[derive(Serialize, Deserialize, Debug)]
struct Denied;
impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Room request denied")
    }
}
impl std::error::Error for Denied {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JoinResponse {
    pub membership_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<RoomRoutes>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RoomMemberEvent {
    SpaceWake(maka_agent_native::room_space::SpaceWake),
    Title(String),
    Revoked,
    Wake {
        op_id: Uuid,
        message_id: String,
        hop: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_session: Option<String>,
    },
    Routes(RoomRoutes),
}

impl From<MemberEvent> for RoomMemberEvent {
    fn from(event: MemberEvent) -> Self {
        match event {
            MemberEvent::Title(title) => Self::Title(title),
            MemberEvent::Revoked => Self::Revoked,
            MemberEvent::Wake {
                op_id,
                message_id,
                hop,
                target_session,
            } => Self::Wake {
                op_id,
                message_id,
                hop,
                target_session,
            },
        }
    }
}

#[derive(Default)]
struct RoomGrantState {
    local_secrets: Vec<(String, RelaySecret)>,
    local_auth_urls: Vec<String>,
    server_auth_urls: Vec<String>,
    server_room_relay_mapping: Option<(String, Vec<RelayEndpoint>)>,
    server_room_relays_authenticated: bool,
    joined_server: Option<(MakaServerClient, String)>,
    pending_announce_relays: Option<Vec<RelayEndpoint>>,
    active_v2_streams: HashSet<u64>,
    announce_target: u64,
    announce_pending: HashSet<u64>,
}

#[derive(Clone)]
pub struct RoomGrantSource {
    state: Arc<std::sync::RwLock<RoomGrantState>>,
    version: watch::Sender<u64>,
    next_stream_id: Arc<AtomicU64>,
    announce_notify: Arc<Notify>,
}

impl Default for RoomGrantSource {
    fn default() -> Self {
        let (version, _) = watch::channel(0);
        Self {
            state: Arc::new(std::sync::RwLock::new(RoomGrantState::default())),
            version,
            next_stream_id: Arc::new(AtomicU64::new(1)),
            announce_notify: Arc::new(Notify::new()),
        }
    }
}

pub struct ActiveStreamGuard {
    pub stream_id: u64,
    state: Arc<std::sync::RwLock<RoomGrantState>>,
    announce_notify: Arc<Notify>,
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        let mut state = self.state.write().unwrap();
        state.active_v2_streams.remove(&self.stream_id);
        if state.announce_pending.remove(&self.stream_id) && state.announce_pending.is_empty() {
            self.announce_notify.notify_waiters();
        }
    }
}

fn relay_urls_match(left: &str, right: &str) -> bool {
    left.trim_end_matches('/')
        .eq_ignore_ascii_case(right.trim_end_matches('/'))
}

impl RoomGrantSource {
    fn collect_local_secrets(relays: &[Relay]) -> (Vec<(String, RelaySecret)>, Vec<String>) {
        let mut secrets = Vec::new();
        let mut auth_urls = Vec::new();
        for relay in relays {
            if relay.has_auth_token() {
                auth_urls.push(relay.url().to_owned());
                if relay.grant_exp_unix_secs().is_none()
                    && let Some(secret) = relay.relay_secret()
                {
                    secrets.push((relay.url().to_owned(), secret.clone()));
                }
            }
        }
        (secrets, auth_urls)
    }

    pub fn set_local_relays(&self, relays: &[Relay]) {
        let (next, auth_urls) = Self::collect_local_secrets(relays);
        let changed = {
            let mut state = self.state.write().unwrap();
            let same = state.local_auth_urls == auth_urls
                && state.local_secrets.len() == next.len()
                && state
                    .local_secrets
                    .iter()
                    .zip(&next)
                    .all(|((u1, s1), (u2, s2))| u1 == u2 && s1.root_digest() == s2.root_digest());
            if same {
                false
            } else {
                state.local_secrets = next;
                state.local_auth_urls = auth_urls;
                true
            }
        };
        if changed {
            self.version.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    pub fn set_server_relays(&self, relays: &[Relay]) {
        let auth_urls: Vec<String> = relays
            .iter()
            .filter(|relay| relay.has_auth_token())
            .map(|relay| relay.url().to_owned())
            .collect();
        let changed = {
            let mut state = self.state.write().unwrap();
            if state.server_auth_urls == auth_urls {
                false
            } else {
                state.server_auth_urls = auth_urls;
                true
            }
        };
        if changed {
            self.version.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    pub fn set_server_room_relays(
        &self,
        mapping: Option<(String, Vec<RelayEndpoint>)>,
        authenticated: bool,
    ) {
        let mapping = mapping.filter(|(_, items)| !items.is_empty());
        let changed = {
            let mut state = self.state.write().unwrap();
            if state.server_room_relay_mapping == mapping
                && state.server_room_relays_authenticated == authenticated
            {
                false
            } else {
                state.server_room_relay_mapping = mapping;
                state.server_room_relays_authenticated = authenticated;
                true
            }
        };
        if changed {
            self.version.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    pub fn builtin_external_room_relays(&self) -> Option<Vec<RelayEndpoint>> {
        self.state
            .read()
            .unwrap()
            .server_room_relay_mapping
            .as_ref()
            .map(|(_, external)| external.clone())
    }

    pub fn map_server_room_relays(&self, routes: &[RelayEndpoint]) -> Vec<RelayEndpoint> {
        let mapping = self.state.read().unwrap().server_room_relay_mapping.clone();
        let Some((local_url, external)) = mapping else {
            return routes.to_vec();
        };
        let mut mapped = Vec::with_capacity(routes.len());
        for route in routes {
            if relay_urls_match(&route.url, &local_url) {
                for ext in &external {
                    if !mapped
                        .iter()
                        .any(|existing: &RelayEndpoint| relay_urls_match(&existing.url, &ext.url))
                    {
                        mapped.push(ext.clone());
                    }
                }
            } else if !mapped
                .iter()
                .any(|existing: &RelayEndpoint| relay_urls_match(&existing.url, &route.url))
            {
                mapped.push(route.clone());
            }
        }
        mapped
    }

    pub fn set_joined_server(&self, server: Option<(MakaServerClient, String)>) {
        let changed = {
            let mut state = self.state.write().unwrap();
            let same = match (&state.joined_server, &server) {
                (None, None) => true,
                (Some((c1, t1)), Some((c2, t2))) => t1 == t2 && c1.server_url() == c2.server_url(),
                _ => false,
            };
            if same {
                false
            } else {
                state.joined_server = server;
                true
            }
        };
        if changed {
            self.version.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    pub fn notify_routes_changed(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub async fn announce_relays_before_stop(
        &self,
        local_relays: Option<&[Relay]>,
        server_relays: Option<&[Relay]>,
        next_endpoints: Vec<RelayEndpoint>,
    ) {
        let mut target = 0u64;
        let has_pending = {
            let mut state = self.state.write().unwrap();
            if let Some(relays) = local_relays {
                let (secrets, auth_urls) = Self::collect_local_secrets(relays);
                state.local_secrets = secrets;
                state.local_auth_urls = auth_urls;
            }
            if let Some(relays) = server_relays {
                state.server_auth_urls = relays
                    .iter()
                    .filter(|relay| relay.has_auth_token())
                    .map(|relay| relay.url().to_owned())
                    .collect();
            }
            state.pending_announce_relays = Some(next_endpoints);
            self.version.send_modify(|v| {
                *v = v.wrapping_add(1);
                target = *v;
            });
            state.announce_target = target;
            state.announce_pending = state.active_v2_streams.clone();
            !state.announce_pending.is_empty()
        };
        if has_pending {
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let notified = self.announce_notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    let done = {
                        let state = self.state.read().unwrap();
                        state.announce_target != target || state.announce_pending.is_empty()
                    };
                    if done {
                        break;
                    }
                    notified.await;
                }
            })
            .await;
        }
        let mut state = self.state.write().unwrap();
        if state.announce_target == target {
            state.pending_announce_relays = None;
            state.announce_pending.clear();
        }
    }

    pub fn effective_room_relays(&self, host: &Host) -> Vec<RelayEndpoint> {
        if let Some(pending) = self.state.read().unwrap().pending_announce_relays.clone() {
            return pending;
        }
        let manual = host.manual_room_relays();
        if !manual.is_empty() {
            return manual;
        }
        let native = host.room_relays();
        if native.is_empty() {
            return native;
        }
        self.map_server_room_relays(&native)
    }

    pub fn enter_v2_stream(&self) -> ActiveStreamGuard {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        self.state
            .write()
            .unwrap()
            .active_v2_streams
            .insert(stream_id);
        ActiveStreamGuard {
            stream_id,
            state: self.state.clone(),
            announce_notify: self.announce_notify.clone(),
        }
    }

    pub fn record_routes_delivered(&self, version: u64, stream_id: u64) {
        let mut state = self.state.write().unwrap();
        if state.announce_target == version
            && state.pending_announce_relays.is_some()
            && state.announce_pending.remove(&stream_id)
            && state.announce_pending.is_empty()
        {
            self.announce_notify.notify_waiters();
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub async fn mint_invite_routes(
        &self,
        relays: Vec<RelayEndpoint>,
        direct_addrs: Vec<SocketAddr>,
        expires_at_ms: u64,
    ) -> Result<RoomRoutes> {
        self.mint_routes(
            relays,
            direct_addrs,
            RelayGrantScope::RoomInvite,
            None,
            Some(expires_at_ms),
        )
        .await
    }

    pub async fn mint_member_routes(
        &self,
        relays: Vec<RelayEndpoint>,
        direct_addrs: Vec<SocketAddr>,
        guest_peer_id: &str,
    ) -> Result<RoomRoutes> {
        self.mint_routes(
            relays,
            direct_addrs,
            RelayGrantScope::RoomMember,
            Some(guest_peer_id),
            None,
        )
        .await
    }

    async fn mint_routes(
        &self,
        relays: Vec<RelayEndpoint>,
        direct_addrs: Vec<SocketAddr>,
        scope: RelayGrantScope,
        peer_id: Option<&str>,
        expires_at_ms: Option<u64>,
    ) -> Result<RoomRoutes> {
        if relays.is_empty() {
            return Ok(RoomRoutes {
                relays: Vec::new(),
                direct_addrs,
            });
        }
        let (local_secrets, required_auth_urls, joined_server) = {
            let state = self.state.read().unwrap();
            let mut required = state.local_auth_urls.clone();
            required.extend(state.server_auth_urls.iter().cloned());
            if state.server_room_relays_authenticated
                && let Some((_, external)) = &state.server_room_relay_mapping
            {
                required.extend(external.iter().map(|route| route.url.clone()));
            }
            (
                state.local_secrets.clone(),
                required,
                state.joined_server.clone(),
            )
        };
        let now = now_ms();
        let now_secs = now / 1000;
        let sub = peer_id
            .map(maka_remote_pairing::parse_peer_id)
            .transpose()?;
        let mut local_exp: Option<u64> = None;
        let mut routes = Vec::with_capacity(relays.len());
        let mut missing = Vec::new();
        for (idx, endpoint) in relays.into_iter().enumerate() {
            let local = local_secrets
                .iter()
                .find(|(secret_url, _)| relay_urls_match(secret_url, &endpoint.url))
                .map(|(_, secret)| secret);
            let relay_grant = if let Some(secret) = local {
                let exp = match local_exp {
                    Some(exp) => exp,
                    None => {
                        let exp = match scope {
                            RelayGrantScope::RoomInvite => {
                                let expires_ms =
                                    expires_at_ms.ok_or("missing room invite expiry")?;
                                if expires_ms <= now {
                                    return Err("room invite expiry must be in the future".into());
                                }
                                let max_expires_ms = now.saturating_add(
                                    ROOM_INVITE_GRANT_MAX_TTL_SECS.saturating_mul(1000),
                                );
                                if expires_ms > max_expires_ms {
                                    return Err(
                                        "room invite expiry exceeds maximum relay grant lifetime"
                                            .into(),
                                    );
                                }
                                expires_ms.div_ceil(1000)
                            }
                            RelayGrantScope::RoomMember => bucketed_rolling_exp(
                                now_secs,
                                ROOM_MEMBER_GRANT_MIN_TTL_SECS,
                                ROOM_MEMBER_GRANT_BUCKET_SECS,
                            ),
                            _ => return Err("unsupported room relay grant scope".into()),
                        };
                        local_exp = Some(exp);
                        exp
                    }
                };
                Some(secret.mint_grant(scope, sub, exp)?)
            } else {
                missing.push(idx);
                None
            };
            routes.push(RoomRelayRoute {
                endpoint,
                relay_grant,
            });
        }

        if !missing.is_empty()
            && let Some((client, host_token)) = joined_server
        {
            let server_peer_id = peer_id
                .map(|id| ServerPeerId::try_from(id.to_owned()))
                .transpose()?;
            let minted = client
                .mint_host_relay_grant(
                    &host_token,
                    &HostRelayGrantRequest {
                        scope,
                        peer_id: server_peer_id,
                        expires_at_ms,
                    },
                )
                .await?;
            for idx in missing {
                if let Some((_, token)) = minted
                    .relay_grants
                    .iter()
                    .find(|(url, _)| relay_urls_match(url, &routes[idx].endpoint.url))
                {
                    routes[idx].relay_grant = Some(token.clone());
                }
            }
        }

        for route in &routes {
            if route.relay_grant.is_none()
                && required_auth_urls
                    .iter()
                    .any(|auth_url| relay_urls_match(auth_url, &route.endpoint.url))
            {
                return Err(format!(
                    "failed to mint scoped relay grant for authenticated relay {}",
                    route.endpoint.url
                )
                .into());
            }
        }

        let routes = RoomRoutes {
            relays: routes,
            direct_addrs,
        };
        match scope {
            RelayGrantScope::RoomInvite => routes.validate_invite()?,
            RelayGrantScope::RoomMember => {
                let expected_peer = sub.ok_or("missing guest peer ID for room member grant")?;
                routes.validate_member(&expected_peer)?;
            }
            _ => routes.validate()?,
        }
        Ok(routes)
    }
}

#[derive(Clone)]
pub struct RoomHome {
    plugins: plugins::Plugins,
    space_hub: Option<Arc<maka_agent_native::room_space::RoomSpaceHub>>,
    receiver: Option<Arc<std::sync::RwLock<Option<RoomReceiver>>>>,
    host: Arc<Host>,
    data: DataWriter,
    owner: RunOwner,
    grants: RoomGrantSource,
}

impl RoomHome {
    pub fn new(host: Arc<Host>, data: DataWriter, owner: RunOwner) -> Self {
        Self {
            host,
            data,
            owner,
            receiver: None,
            plugins: Default::default(),
            space_hub: None,
            grants: RoomGrantSource::default(),
        }
    }

    pub fn with_space_hub(mut self, hub: Arc<maka_agent_native::room_space::RoomSpaceHub>) -> Self {
        self.space_hub = Some(hub);
        self
    }

    pub(super) fn space_hub(&self) -> Option<Arc<maka_agent_native::room_space::RoomSpaceHub>> {
        self.space_hub
            .clone()
            .or_else(|| self.receiver()?.space_hub().ok())
    }

    pub fn with_grants(mut self, grants: RoomGrantSource) -> Self {
        self.grants = grants;
        self
    }

    pub fn effective_room_relays(&self) -> Vec<RelayEndpoint> {
        self.grants.effective_room_relays(&self.host)
    }
    fn receiver(&self) -> Option<RoomReceiver> {
        self.receiver
            .as_ref()
            .and_then(|slot| slot.read().unwrap().clone())
    }
    fn rooms(&self) -> RoomStore {
        RoomStore::new(self.data.clone(), self.owner.clone()).with_local_root(self.host.root_id())
    }

    pub async fn issue(
        &self,
        room_id: &str,
        host_name: &str,
        mode: RoomMode,
        routes: RoomRoutes,
        max_uses: u32,
        expires_at_ms: u64,
    ) -> Result<String> {
        maka_agent_state::room::invite::validate_invite_max_uses(max_uses)?;
        let rooms = self.rooms();
        let title = rooms.shared_title(room_id).await?;
        let (ticket, uri) = RoomInvite::issue(
            self.host.device_identity(),
            room_id.into(),
            title,
            host_name.into(),
            self.host.root_id().into(),
            mode,
            routes,
            expires_at_ms,
            now_ms(),
        )?;
        rooms
            .issue_invite(Invite {
                hash: ticket.secret_hash(),
                id: ticket.invite_id,
                room: ticket.room_id,
                label: ticket.host_name,
                mode: mode.as_str().into(),
                max_uses,
                expires_at: expires_at_ms,
            })
            .await?;
        Ok(uri)
    }

    pub async fn revoke_invite(&self, invite_id: String) -> Result<()> {
        Ok(self.rooms().revoke_invite(invite_id, None).await?)
    }

    pub async fn kick(&self, membership_id: &str) -> Result<()> {
        Ok(self.rooms().revoke_member(membership_id, None).await?)
    }

    pub fn attach(&self, transport: HostPeerTransport) -> Result<HostPeerTransport> {
        ROOM_ALPNS
            .into_iter()
            .try_fold(transport, |transport, alpn| {
                let home = self.clone();
                transport.with_alpn(alpn, move |connection| home.clone().serve(connection))
            })
    }

    pub async fn bind_direct(
        &self,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<(RoomRoutes, tokio::task::JoinHandle<Result<()>>)> {
        let endpoint = PeerEndpoint::bind_direct(
            self.host.device_identity(),
            ROOM_ALPNS.map(<[u8]>::to_vec).into(),
        )
        .await?;
        let routes = RoomRoutes {
            relays: Vec::new(),
            direct_addrs: endpoint.addr().ip_addrs().copied().collect(),
        };
        routes.validate()?;
        const MAX_DIRECT_CONNECTIONS: usize = 128;
        let home = self.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            let slots = Arc::new(tokio::sync::Semaphore::new(MAX_DIRECT_CONNECTIONS));
            loop {
                tokio::select! {
                    () = stop.cancelled() => break,
                    incoming = endpoint.accept() => {
                        let incoming = incoming.ok_or("Room endpoint closed")?;
                        let Ok(permit) = slots.clone().try_acquire_owned() else {
                            incoming.refuse();
                            continue;
                        };
                        let home = home.clone();
                        connections.spawn(async move {
                            let _permit = permit;
                            home.serve(incoming.await?).await
                        });
                    }
                    Some(result) = connections.join_next() => if let Err(error) = result? {
                        log::debug!("Room connection ended: {error}");
                    }
                }
            }
            endpoint.close().await;
            Ok(())
        });
        Ok((routes, task))
    }

    pub async fn serve(self, connection: RoomConnection) -> Result<()> {
        if connection.alpn() == ROOM_ALPN_V3 {
            return self.serve_plugins(connection).await;
        }
        const MAX_REQUEST_STREAMS: usize = 32;
        const MAX_SUBSCRIPTION_STREAMS: usize = 256;
        let peer = hex::encode(connection.remote_id().as_bytes());
        let v2 = connection.alpn() == ROOM_ALPN_V2;
        let mut streams = JoinSet::new();
        let request_slots = Arc::new(tokio::sync::Semaphore::new(MAX_REQUEST_STREAMS));
        let subscription_slots = Arc::new(tokio::sync::Semaphore::new(MAX_SUBSCRIPTION_STREAMS));
        loop {
            tokio::select! {
                accepted=connection.accept_bi()=>{
                    let (mut send,recv)=accepted?;
                    let Ok(request_permit) = request_slots.clone().try_acquire_owned() else {
                        let _ = send.reset(2u32.into());
                        continue;
                    };
                    let home=self.clone();
                    let peer=peer.clone();
                    let subscription_slots=subscription_slots.clone();
                    streams.spawn(async move{
                        let mut io=join(recv,send);
                        let request:Stream=room_recv_limited(&mut io,1024*1024).await?;
                        let _permit = if matches!(
                            request,
                            Stream::View { .. } | Stream::Events { .. }
                        ) {
                            drop(request_permit);
                            let Ok(permit) = subscription_slots.try_acquire_owned() else {
                                let _ = io.writer_mut().reset(2u32.into());
                                return Ok(());
                            };
                            permit
                        } else {
                            request_permit
                        };
                        if let Err(error) = home.dispatch(&peer, v2, request, &mut io).await {
                            io.writer_mut().reset(1u32.into())?;
                            return Err(error);
                        }
                        io.shutdown().await?;
                        Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
                    });
                }
                Some(result)=streams.join_next()=>if let Err(error)=result?{
                    log::debug!("Room stream ended: {error}");
                }
            }
        }
    }

    fn ticket(&self, uri: &str) -> Result<(String, [u8; 32])> {
        let ticket = RoomInvite::parse(uri, now_ms())?;
        if ticket.home_root_id != self.host.root_id()
            || ticket.home_peer_id != self.host.device_identity().public_key().to_string()
        {
            return Err(Denied.into());
        }
        let hash = ticket.secret_hash();
        Ok((ticket.invite_id, hash))
    }

    async fn dispatch(
        &self,
        peer: &str,
        v2: bool,
        request: Stream,
        io: &mut PeerStream,
    ) -> Result<()> {
        let rooms = self.rooms();
        match request {
            Stream::Preview { uri } => {
                let (id, hash) = self.ticket(&uri)?;
                reply(io, rooms.preview_invite(id, hash).await).await
            }
            Stream::Redeem {
                uri,
                join_id,
                name,
                agent,
            } => {
                let (id, hash) = self.ticket(&uri)?;
                let agent = agent
                    .map(|hint| {
                        Ok::<_, maka_remote_pairing::PairingNameError>(AgentHint {
                            session_id: validate_pairing_name(&hint.session_id)?.into(),
                            title: validate_pairing_name(&hint.title)?.into(),
                        })
                    })
                    .transpose()?;
                let guest = Redemption {
                    peer: peer.into(),
                    join_id: validate_pairing_name(&join_id)?.into(),
                    name: validate_pairing_name(&name)?.into(),
                    agent,
                };
                if !v2 {
                    return reply(io, rooms.redeem(id, hash, guest).await).await;
                }
                if let Err(error) = rooms
                    .verify_redeemable(id.clone(), hash, peer.to_owned(), guest.join_id.clone())
                    .await
                {
                    return reply::<JoinResponse>(io, Err(error)).await;
                }
                let relays = self.grants.effective_room_relays(&self.host);
                let routes = if relays.is_empty() {
                    None
                } else {
                    Some(
                        self.grants
                            .mint_member_routes(relays, Vec::new(), peer)
                            .await?,
                    )
                };
                match rooms.redeem(id, hash, guest).await {
                    Ok(membership_id) => {
                        reply(
                            io,
                            Ok(JoinResponse {
                                membership_id,
                                routes,
                            }),
                        )
                        .await
                    }
                    Err(error) => reply::<JoinResponse>(io, Err(error)).await,
                }
            }
            Stream::Routes { membership_id } => {
                if !v2 {
                    return room_send(io, &std::result::Result::<RoomRoutes, Denied>::Err(Denied))
                        .await;
                }
                if let Err(error) = rooms.authorize_member(peer, &membership_id).await {
                    return reply::<RoomRoutes>(io, Err(error)).await;
                }
                let relays = self.grants.effective_room_relays(&self.host);
                let routes = self
                    .grants
                    .mint_member_routes(relays, Vec::new(), peer)
                    .await?;
                reply(io, Ok(routes)).await
            }
            Stream::Complete {
                membership_id,
                op_id,
                terminal,
            } => {
                let member = rooms.membership(peer, &membership_id).await?;
                reply(io, member.complete(&self.data, op_id, terminal).await).await
            }
            Stream::Publish {
                membership_id,
                post,
            } => {
                const MAX_PUBLISH_ATTACHMENTS: usize = 32;
                const MAX_PUBLISH_BYTES: u64 = 64 * 1024 * 1024;
                let Some(receiver) = self.receiver() else {
                    return room_send(io, &std::result::Result::<String, Denied>::Err(Denied))
                        .await;
                };
                if rooms.membership(peer, &membership_id).await.is_err()
                    || rooms
                        .membership(peer, &membership_id)
                        .await?
                        .watermark(&self.data)
                        .await
                        .is_err()
                {
                    return room_send(io, &std::result::Result::<String, Denied>::Err(Denied))
                        .await;
                }
                let expected = post
                    .attachments
                    .iter()
                    .try_fold(0u64, |acc, item| acc.checked_add(item.bytes));
                let Some(expected) = expected.filter(|&n| {
                    post.attachments.len() <= MAX_PUBLISH_ATTACHMENTS && n <= MAX_PUBLISH_BYTES
                }) else {
                    return room_send(io, &std::result::Result::<String, Denied>::Err(Denied))
                        .await;
                };
                let max_bytes = if post.attachments.is_empty() {
                    0
                } else {
                    expected
                        .saturating_add((post.attachments.len() as u64).saturating_mul(4096))
                        .saturating_add(4096)
                        .min(MAX_PUBLISH_BYTES) as usize
                };
                let bytes = match io.reader_mut().read_to_end(max_bytes).await {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return room_send(io, &std::result::Result::<String, Denied>::Err(Denied))
                            .await;
                    }
                };
                if post.attachments.is_empty() && !bytes.is_empty() {
                    return room_send(io, &std::result::Result::<String, Denied>::Err(Denied))
                        .await;
                }
                match receiver.publish(peer, &membership_id, post, bytes).await {
                    Ok(message) => reply(io, Ok(message)).await,
                    Err(error) => {
                        log::debug!("Room publish rejected: {error}");
                        room_send(io, &std::result::Result::<String, Denied>::Err(Denied)).await
                    }
                }
            }
            Stream::SetAvatar {
                membership_id,
                agent,
                bytes,
            } => {
                const MAX_AVATAR_BYTES: u64 = 5 * 1024 * 1024;
                let Some(receiver) = self.receiver() else {
                    return room_send(
                        io,
                        &std::result::Result::<Option<String>, Denied>::Err(Denied),
                    )
                    .await;
                };
                if rooms.membership(peer, &membership_id).await.is_err() {
                    return room_send(
                        io,
                        &std::result::Result::<Option<String>, Denied>::Err(Denied),
                    )
                    .await;
                }
                let raw = match bytes {
                    Some(len) if len > 0 && len <= MAX_AVATAR_BYTES => {
                        let Ok(payload) = io.reader_mut().read_to_end(len as usize + 1).await
                        else {
                            return room_send(
                                io,
                                &std::result::Result::<Option<String>, Denied>::Err(Denied),
                            )
                            .await;
                        };
                        if payload.len() as u64 != len {
                            return room_send(
                                io,
                                &std::result::Result::<Option<String>, Denied>::Err(Denied),
                            )
                            .await;
                        }
                        Some(payload)
                    }
                    Some(_) => {
                        return room_send(
                            io,
                            &std::result::Result::<Option<String>, Denied>::Err(Denied),
                        )
                        .await;
                    }
                    None => {
                        let Ok(extra) = io.reader_mut().read_to_end(1).await else {
                            return room_send(
                                io,
                                &std::result::Result::<Option<String>, Denied>::Err(Denied),
                            )
                            .await;
                        };
                        if !extra.is_empty() {
                            return room_send(
                                io,
                                &std::result::Result::<Option<String>, Denied>::Err(Denied),
                            )
                            .await;
                        }
                        None
                    }
                };
                match receiver
                    .set_guest_avatar(peer, &membership_id, agent, raw)
                    .await
                {
                    Ok(avatar_id) => reply(io, Ok(avatar_id)).await,
                    Err(error) => {
                        log::debug!("Room set_avatar rejected: {error}");
                        room_send(
                            io,
                            &std::result::Result::<Option<String>, Denied>::Err(Denied),
                        )
                        .await
                    }
                }
            }
            Stream::Leave { membership_id } => {
                reply(
                    io,
                    rooms.revoke_member(&membership_id, Some(peer.into())).await,
                )
                .await
            }
            Stream::Core {
                membership_id,
                request,
            } => {
                let mut core = rooms.guest_core(peer, &membership_id, request).await;
                if let Ok(core) = &mut core {
                    maka_agent_state::room::strip_guest_layout(&mut core.layout);
                }
                reply(io, core).await
            }
            Stream::Request {
                membership_id,
                request: RoomRequest::State,
                binding_only: true,
            } => {
                let result = rooms
                    .self_agent(peer, &membership_id)
                    .await
                    .map(|self_agent| BindingReply { self_agent });
                reply(io, result).await
            }
            Stream::Request {
                membership_id,
                request,
                binding_only: _,
            } => {
                let request = match (request, self.receiver()) {
                    (
                        RoomRequest::Post {
                            text,
                            mentions,
                            reply_to,
                        },
                        Some(receiver),
                    ) => {
                        let message_id = match receiver
                            .publish(
                                peer,
                                &membership_id,
                                Publication {
                                    operation: Uuid::new_v4(),
                                    agent: false,
                                    text,
                                    mentions,
                                    reply_to,
                                    attachments: Vec::new(),
                                    hop: 0,
                                },
                                Vec::new(),
                            )
                            .await
                        {
                            Ok(id) => id,
                            Err(error) => {
                                log::debug!("Room request post rejected: {error}");
                                return room_send(
                                    io,
                                    &std::result::Result::<RoomProjection, Denied>::Err(Denied),
                                )
                                .await;
                            }
                        };
                        RoomRequest::Page {
                            position: maka_agent_facts::room::RoomPosition::Message { message_id },
                            through: None,
                            limit: 1,
                        }
                    }
                    (request, _) => request,
                };
                let projected = rooms.project(peer, &membership_id, request).await;
                match projected {
                    Ok(mut page) if page.attachment.is_some() => {
                        let Some((
                            message,
                            maka_agent_facts::attachment::AttachmentRef {
                                storage_ref:
                                    StorageRef::SessionFile {
                                        session_id,
                                        relative_path,
                                    },
                                mime_type,
                                bytes,
                                ..
                            },
                        )) = page.attachment.take()
                        else {
                            return Err(Denied.into());
                        };
                        let member = rooms.membership(peer, &membership_id).await?;
                        let scope = SessionScope {
                            owner: self.owner.clone(),
                            session: session_id,
                        };
                        tokio::select! {
                            biased;
                            result = member.watch_attachment(&self.data, &message,&relative_path) => Ok(result?),
                            result = self.send_attachment(io,(mime_type,bytes),scope,&relative_path) => result,
                        }
                    }
                    mut result => {
                        if let Ok(page) = &mut result
                            && let Some(layout) = &mut page.layout
                        {
                            maka_agent_state::room::strip_guest_layout(layout);
                        }
                        reply(io, result).await
                    }
                }
            }
            Stream::Events { membership_id } => {
                match rooms.membership(peer, &membership_id).await {
                    Ok(member) => self.events(peer, v2, &membership_id, member, io).await,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::SessionNotFound
                        ) =>
                    {
                        room_send(io, &RoomMemberEvent::Revoked).await?;
                        let _ = room_recv_limited::<_, ()>(&mut *io, 16).await;
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                }
            }
            Stream::View { membership_id } => {
                let member = rooms.membership(peer, &membership_id).await?;
                let mut changes = self.data.subscribe_session(&member.room)?;
                let mut last = None;
                loop {
                    let next = member.watermark(&self.data).await?;
                    if last.as_ref() != Some(&next) {
                        room_send(io, &next).await?;
                        last = Some(next);
                    }
                    tokio::select! {
                        _=io.writer().stopped()=>return Ok(()),
                        change=changes.changed()=>change?,
                    }
                }
            }
        }
    }

    async fn send_attachment(
        &self,
        io: &mut PeerStream,
        descriptor: (String, u64),
        scope: SessionScope,
        id: &str,
    ) -> Result<()> {
        reply(io, Ok(descriptor)).await?;
        let store = ArtifactStore::new(self.data.clone());
        let mut offset = 0;
        loop {
            let chunk = store
                .reference_chunk(scope.clone(), id.to_owned(), offset, 64 * 1024)
                .await?
                .ok_or(Denied)?;
            io.write_all(&chunk.bytes).await?;
            offset += chunk.bytes.len() as u64;
            if offset == chunk.total_bytes {
                return Ok(());
            }
            if chunk.bytes.is_empty() {
                return Err("Incomplete Room attachment".into());
            }
        }
    }

    async fn send_event_and_wait_ack(
        &self,
        member: &Membership,
        changes: &mut maka_event_log::SessionSubscription,
        io: &mut PeerStream,
        event: &RoomMemberEvent,
    ) -> Result<bool> {
        room_send(io, event).await?;
        let revoked = {
            let ack = room_recv_limited::<_, ()>(&mut *io, 16);
            tokio::pin!(ack);
            loop {
                tokio::select! {
                    result = &mut ack => {
                        result?;
                        break false;
                    }
                    update = changes.changed(), if !matches!(event, RoomMemberEvent::Revoked) => {
                        update?;
                        if member.is_revoked(&self.data).await? {
                            break true;
                        }
                    }
                }
            }
        };
        if revoked {
            room_send(io, &RoomMemberEvent::Revoked).await?;
            let _ = room_recv_limited::<_, ()>(&mut *io, 16).await;
            return Ok(true);
        }
        Ok(false)
    }

    async fn events(
        &self,
        peer: &str,
        v2: bool,
        membership_id: &str,
        member: Membership,
        io: &mut PeerStream,
    ) -> Result<()> {
        const ROUTES_REFRESH: Duration = Duration::from_secs(6 * 3600);
        let mut wakes = if v2 {
            self.space_hub()
                .map(|hub| hub.subscribe_wakes(membership_id))
        } else {
            None
        };
        let stream_guard = v2.then(|| self.grants.enter_v2_stream());
        let mut changes = self.data.subscribe_session(&member.room)?;
        let mut route_changes = self.grants.subscribe();
        let mut host_relays = self.host.subscribe_room_relays();
        let mut routes_tick = tokio::time::interval(ROUTES_REFRESH);
        routes_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        routes_tick.tick().await;
        let mut last_routes: Option<RoomRoutes> = None;
        let mut check_routes = v2;
        loop {
            let pending = match member.pending(&self.data).await {
                Ok(pending) => pending,
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::SessionNotFound
                    ) =>
                {
                    room_send(io, &RoomMemberEvent::Revoked).await?;
                    let _ = room_recv_limited::<_, ()>(&mut *io, 16).await;
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            if let Some((id, event)) = pending {
                let wire = RoomMemberEvent::from(event);
                if self
                    .send_event_and_wait_ack(&member, &mut changes, io, &wire)
                    .await?
                {
                    return Ok(());
                }
                member.ack(&self.data, id).await?;
                if matches!(wire, RoomMemberEvent::Revoked) {
                    return Ok(());
                }
                continue;
            }
            if v2 && check_routes {
                check_routes = false;
                let seen_version = *route_changes.borrow_and_update();
                let _ = *host_relays.borrow_and_update();
                if member.is_revoked(&self.data).await? {
                    continue;
                }
                let stream_id = stream_guard.as_ref().map(|g| g.stream_id).unwrap_or(0);
                let relays = self.grants.effective_room_relays(&self.host);
                if !relays.is_empty() {
                    match self
                        .grants
                        .mint_member_routes(relays, Vec::new(), peer)
                        .await
                    {
                        Ok(next) if last_routes.as_ref() != Some(&next) => {
                            if skip_loopback_route_broadcast(
                                &self.grants,
                                seen_version,
                                stream_id,
                                peer,
                                last_routes.as_ref(),
                                &next,
                            ) {
                                continue;
                            }
                            let wire = RoomMemberEvent::Routes(next.clone());
                            if self
                                .send_event_and_wait_ack(&member, &mut changes, io, &wire)
                                .await?
                            {
                                return Ok(());
                            }
                            last_routes = Some(next);
                            self.grants.record_routes_delivered(seen_version, stream_id);
                            continue;
                        }
                        Ok(_) => {
                            self.grants.record_routes_delivered(seen_version, stream_id);
                        }
                        Err(error) => {
                            log::warn!(
                                "failed to mint rolling room member relay grant for {}: {error}",
                                peer
                            );
                        }
                    }
                } else {
                    self.grants.record_routes_delivered(seen_version, stream_id);
                }
            }
            tokio::select! {
                _ = io.writer().stopped() => return Ok(()),
                change = changes.changed() => change?,
                wake = async { wakes.as_mut().unwrap().rx.recv().await }, if wakes.is_some() => {
                    let Some(wake) = wake else { wakes = None; continue };
                    if member.is_revoked(&self.data).await? {
                        continue;
                    }
                    if self.send_event_and_wait_ack(&member, &mut changes, io, &RoomMemberEvent::SpaceWake(wake)).await? {
                        return Ok(());
                    }
                }
                changed = route_changes.changed(), if v2 => {
                    if changed.is_ok() {
                        check_routes = true;
                    }
                }
                changed = host_relays.changed(), if v2 => {
                    if changed.is_ok() {
                        check_routes = true;
                    }
                }
                _ = routes_tick.tick(), if v2 => {
                    check_routes = true;
                }
            }
        }
    }
}

async fn reply<T: Serialize>(
    io: &mut PeerStream,
    result: std::result::Result<T, maka_event_log::StoreError>,
) -> Result<()> {
    let response = match result {
        Ok(value) => Ok(value),
        Err(error) => match error.underlying() {
            maka_event_log::StoreError::SessionNotFound
            | maka_event_log::StoreError::InvalidTransition(_)
            | maka_event_log::StoreError::EventConflict => Err(Denied),
            _ => return Err(error.into()),
        },
    };
    room_send(io, &response).await
}

#[derive(Clone)]
pub struct RoomClient(pub RoomConnection);

impl RoomClient {
    async fn open(&self, request: Stream) -> Result<PeerStream> {
        let (send, recv) = self.0.open_bi().await?;
        let mut io = join(recv, send);
        room_send(&mut io, &request).await?;
        Ok(io)
    }

    async fn call<T: DeserializeOwned>(&self, request: Stream) -> Result<T> {
        let mut io = self.open(request).await?;
        Ok(room_recv::<_, std::result::Result<T, Denied>>(&mut io).await??)
    }

    pub async fn preview(&self, uri: &str) -> Result<String> {
        self.call(Stream::Preview { uri: uri.into() }).await
    }
    pub fn is_v2(&self) -> bool {
        self.0.alpn() == ROOM_ALPN_V2
    }

    pub async fn redeem(
        &self,
        uri: &str,
        join_id: &str,
        name: &str,
        agent: Option<AgentHint>,
    ) -> Result<JoinResponse> {
        let request = Stream::Redeem {
            uri: uri.into(),
            join_id: join_id.into(),
            name: name.into(),
            agent,
        };
        if self.is_v2() {
            self.call(request).await
        } else {
            let membership_id: String = self.call(request).await?;
            Ok(JoinResponse {
                membership_id,
                routes: None,
            })
        }
    }

    pub async fn refresh_routes(&self, id: &str) -> Result<RoomRoutes> {
        self.call(Stream::Routes {
            membership_id: id.into(),
        })
        .await
    }
    async fn self_agent(&self, id: &str) -> Result<Option<SelfAgentBinding>> {
        // Older v1/v2 peers ignore bindingOnly and include self_agent in their full reply.
        let reply: BindingReply = self
            .call(Stream::Request {
                membership_id: id.into(),
                binding_only: true,
                request: RoomRequest::State,
            })
            .await?;
        Ok(reply.self_agent)
    }

    pub async fn request(&self, id: &str, request: RoomRequest) -> Result<RoomProjection> {
        self.call(Stream::Request {
            binding_only: false,
            membership_id: id.into(),
            request,
        })
        .await
    }
    pub async fn attachment(
        &self,
        id: &str,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<Vec<u8>> {
        Ok(self.read_attachment(id, message_id, attachment_id).await?.1)
    }

    async fn read_attachment(
        &self,
        id: &str,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<(String, Vec<u8>)> {
        let mut io = self
            .open(Stream::Request {
                binding_only: false,
                membership_id: id.into(),
                request: RoomRequest::Attachment {
                    message_id: message_id.into(),
                    attachment_id: attachment_id.into(),
                },
            })
            .await?;
        let (mime, size) =
            room_recv::<_, std::result::Result<(String, u64), Denied>>(&mut io).await??;
        let bytes = io.reader_mut().read_to_end(64 * 1024 * 1024).await?;
        if bytes.len() as u64 != size {
            return Err("Incomplete Room attachment".into());
        }
        Ok((mime, bytes))
    }
    pub async fn publish(&self, id: &str, post: Publication, bytes: Vec<u8>) -> Result<String> {
        let mut io = self
            .open(Stream::Publish {
                membership_id: id.into(),
                post,
            })
            .await?;
        io.write_all(&bytes).await?;
        io.shutdown().await?;
        Ok(room_recv::<_, std::result::Result<String, Denied>>(&mut io).await??)
    }
    pub async fn set_avatar(
        &self,
        id: &str,
        agent: bool,
        bytes: Option<Vec<u8>>,
    ) -> Result<Option<String>> {
        let len = bytes.as_ref().map(|b| b.len() as u64);
        let mut io = self
            .open(Stream::SetAvatar {
                membership_id: id.into(),
                agent,
                bytes: len,
            })
            .await?;
        if let Some(payload) = bytes {
            io.write_all(&payload).await?;
        }
        io.shutdown().await?;
        Ok(room_recv::<_, std::result::Result<Option<String>, Denied>>(&mut io).await??)
    }
    pub async fn leave(&self, id: &str) -> Result<()> {
        self.call(Stream::Leave {
            membership_id: id.into(),
        })
        .await
    }
    pub async fn subscribe(&self, id: &str) -> Result<View> {
        let mut io = self
            .open(Stream::View {
                membership_id: id.into(),
            })
            .await?;
        let first = room_recv(&mut io).await?;
        Ok(View {
            io,
            first: Some(first),
        })
    }
    pub async fn events(&self, id: &str) -> Result<Events> {
        let io = self
            .open(Stream::Events {
                membership_id: id.into(),
            })
            .await?;
        Ok(Events {
            io,
            v2: self.is_v2(),
        })
    }
}

pub struct View<R = PeerStream> {
    io: R,
    first: Option<Watermark>,
}
impl<R: tokio::io::AsyncRead + Unpin> View<R> {
    #[cfg(test)]
    pub(super) fn from_reader(io: R, first: Option<Watermark>) -> Self {
        Self { io, first }
    }

    pub async fn next(&mut self) -> Result<Watermark> {
        if let Some(first) = self.first.take() {
            return Ok(first);
        }
        room_recv(&mut self.io).await
    }
}

fn skip_loopback_route_broadcast(
    grants: &RoomGrantSource,
    seen_version: u64,
    stream_id: u64,
    peer: &str,
    last_routes: Option<&RoomRoutes>,
    next: &RoomRoutes,
) -> bool {
    if last_routes.is_some_and(|prev| prev.would_downgrade_to_loopback(next)) {
        log::warn!("skipping loopback-only room route update for remote peer {peer}");
        grants.record_routes_delivered(seen_version, stream_id);
        return true;
    }
    false
}

pub struct Events<IO = PeerStream> {
    pub(super) io: IO,
    v2: bool,
}
impl<IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin> Events<IO> {
    #[cfg(test)]
    pub(super) fn from_io(io: IO, v2: bool) -> Self {
        Self { io, v2 }
    }

    pub async fn next(&mut self) -> Result<RoomMemberEvent> {
        if self.v2 {
            room_recv(&mut self.io).await
        } else {
            room_recv::<_, MemberEvent>(&mut self.io)
                .await
                .map(RoomMemberEvent::from)
        }
    }
    pub async fn ack(&mut self) -> Result<()> {
        room_send(&mut self.io, &()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes_for(url: &str) -> RoomRoutes {
        RoomRoutes::from_endpoints(
            vec![RelayEndpoint {
                url: url.to_owned(),
                quic_port: None,
                cert_sha256: None,
            }],
            vec![],
        )
    }

    #[tokio::test]
    async fn skipping_loopback_route_broadcast_unblocks_pre_stop_announcement() {
        let grants = RoomGrantSource::default();
        let guard = grants.enter_v2_stream();
        let stream_id = guard.stream_id;
        let mut rx = grants.subscribe();

        let grants_announce = grants.clone();
        let loopback_ep = RelayEndpoint {
            url: "http://127.0.0.1:3340/".to_owned(),
            quic_port: None,
            cert_sha256: None,
        };
        let announce = tokio::spawn(async move {
            let started = std::time::Instant::now();
            grants_announce
                .announce_relays_before_stop(Some(&[]), None, vec![loopback_ep])
                .await;
            started.elapsed()
        });

        rx.changed().await.unwrap();
        let seen_version = *rx.borrow_and_update();
        let prev = routes_for("https://relay.example.com/");
        let next = routes_for("http://127.0.0.1:3340/");

        assert!(skip_loopback_route_broadcast(
            &grants,
            seen_version,
            stream_id,
            "peer-remote",
            Some(&prev),
            &next,
        ));
        let elapsed = announce.await.unwrap();
        assert!(
            elapsed < Duration::from_secs(1),
            "announce_relays_before_stop should complete immediately when loopback broadcast is skipped, took {elapsed:?}"
        );

        // Local loopback-to-loopback transitions remain allowed.
        let loopback_alt = routes_for("https://127.0.0.1:4443/");
        assert!(!skip_loopback_route_broadcast(
            &grants,
            seen_version,
            stream_id,
            "peer-local",
            Some(&next),
            &loopback_alt,
        ));
        drop(guard);
    }
}
