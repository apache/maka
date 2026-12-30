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

use super::*;
use futures_util::{
    future::BoxFuture,
    stream::{self, BoxStream},
};
use maka_agent_api::contract::{
    InviteMode, RoomInviteCreated, RoomInvitePreview, RoomJoined, RoomLink, RoomLinkKind,
    RoomSpaceObserveOutput, RoomWatermark,
};
use maka_agent_native::room_space::NetworkSeat;
use maka_agent_native::{RoomJoinSource, WakeOutcome};
use maka_agent_state::room::{
    guest::{
        ActiveMembership, AttachedLocalSessions, BeginJoin, BindableAgent, Change, Completion,
        Deny, Home, Joined, JoinedRoom, JoinedState, LeavingMembership, Resume, Settle,
        UnsettledWakeSessions, Update, room_uri,
    },
    invite::validate_display_name,
};
use maka_remote_pairing::{DeviceIdentity, DevicePublicKey};
use maka_remote_transport::mux::RoomMux;
use std::result::Result as StdResult;
use std::sync::{
    OnceLock, RwLock, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::Duration};
use tokio::sync::OnceCell;
use tokio_util::task::AbortOnDropHandle;

const NEUTRAL_RECOVERY_AGENT_TITLE: &str = "Agent";

fn classify_bindable_agent(result: StdResult<String, maka_event_log::StoreError>) -> Result<bool> {
    match result {
        Ok(_) => Ok(true),
        Err(maka_event_log::StoreError::SessionNotFound) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn public_recovery_title(home_title: Option<&str>) -> String {
    home_title
        .and_then(|title| validate_display_name(title).ok())
        .unwrap_or(NEUTRAL_RECOVERY_AGENT_TITLE)
        .to_owned()
}

fn selected_room_link(conn: &RoomConnection) -> Option<RoomLink> {
    let metrics = room_link_metrics(conn)?;
    Some(RoomLink {
        kind: if metrics.direct {
            RoomLinkKind::Direct
        } else {
            RoomLinkKind::Relay
        },
        rtt_ms: metrics.rtt_ms,
    })
}

async fn next_view_watermark<R: tokio::io::AsyncRead + Unpin>(
    mut view: View<R>,
) -> (View<R>, Result<Watermark>) {
    let result = view.next().await;
    (view, result)
}

async fn pump_room_watch<R, P, F>(
    view: View<R>,
    paths: P,
    mut sample_link: F,
    refresh: Duration,
    tx: tokio::sync::mpsc::Sender<StdResult<RoomWatermark, String>>,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    P: futures_util::Stream<Item = ()>,
    F: FnMut() -> Option<RoomLink>,
{
    use futures_util::StreamExt as _;
    let (view, first) = next_view_watermark(view).await;
    let Watermark {
        mut through,
        mut revision,
    } = match first {
        Ok(wm) => wm,
        Err(error) => {
            let _ = tx.send(Err(error.to_string())).await;
            return;
        }
    };
    let mut last_link = sample_link();
    if tx
        .send(Ok(RoomWatermark {
            through,
            revision,
            link: last_link,
        }))
        .await
        .is_err()
    {
        return;
    }

    tokio::pin!(paths);
    let mut paths_open = paths.next().await.is_some();
    let mut tick = tokio::time::interval(refresh);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;

    // Keep the in-flight frame read pinned across tick/path wakeups because room_recv reads
    // a 4-byte length prefix followed by the body and is not cancel-safe.
    let mut next_wm = Box::pin(next_view_watermark(view));
    loop {
        tokio::select! {
            (view, next) = &mut next_wm => {
                match next {
                    Ok(wm) => {
                        through = wm.through;
                        revision = wm.revision;
                        last_link = sample_link();
                        if tx
                            .send(Ok(RoomWatermark {
                                through,
                                revision,
                                link: last_link,
                            }))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        next_wm = Box::pin(next_view_watermark(view));
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error.to_string())).await;
                        return;
                    }
                }
            }
            path_event = paths.next(), if paths_open => {
                if path_event.is_none() {
                    paths_open = false;
                    let link = sample_link();
                    if link != last_link {
                        last_link = link;
                        if tx
                            .send(Ok(RoomWatermark {
                                through,
                                revision,
                                link,
                            }))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    continue;
                }
                let link = sample_link();
                if link != last_link {
                    last_link = link;
                    if tx
                        .send(Ok(RoomWatermark {
                            through,
                            revision,
                            link,
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            _ = tick.tick(), if paths_open => {
                let link = sample_link();
                if link != last_link {
                    last_link = link;
                    if tx
                        .send(Ok(RoomWatermark {
                            through,
                            revision,
                            link,
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

struct Link {
    mux: tokio::sync::Mutex<Option<RoomMux>>,
    routes: RoomRoutes,
    local_peer: DevicePublicKey,
    endpoint: PeerEndpoint,
    client: RoomClient,
    in_flight: Arc<tokio::sync::RwLock<()>>,
    closing: AtomicBool,
}

enum FollowOutcome {
    Done,
    Reconnect,
}

async fn next_room_event(mut events: Events) -> (Events, Result<RoomMemberEvent>) {
    let result = events.next().await;
    (events, result)
}

type SharedDialOutcome = StdResult<(Arc<Link>, RoomClient), String>;

struct InFlightDial {
    target: Option<(String, RoomRoutes)>,
    outcome: tokio::sync::watch::Sender<Option<SharedDialOutcome>>,
}

struct InFlightDialGuard {
    dials: Arc<Mutex<HashMap<String, Arc<InFlightDial>>>>,
    key: String,
    entry: Arc<InFlightDial>,
}

impl Drop for InFlightDialGuard {
    fn drop(&mut self) {
        let mut dials = self.dials.lock().unwrap();
        if dials
            .get(&self.key)
            .is_some_and(|current| Arc::ptr_eq(current, &self.entry))
        {
            dials.remove(&self.key);
        }
    }
}

type RoomJoinKey = (String, String, String);

struct RoomJoinGuard {
    locks: Arc<Mutex<HashMap<RoomJoinKey, Weak<tokio::sync::Mutex<()>>>>>,
    key: RoomJoinKey,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for RoomJoinGuard {
    fn drop(&mut self) {
        // Release the mutex guard (and its strong Arc) before pruning the map entry.
        drop(self.guard.take());
        let mut locks = self.locks.lock().unwrap();
        if locks
            .get(&self.key)
            .is_some_and(|weak| weak.strong_count() == 0)
        {
            locks.remove(&self.key);
        }
    }
}

struct Guest {
    plugins: plugins::Plugins,
    receiver: Arc<RwLock<Option<RoomReceiver>>>,
    host: OnceLock<Weak<Host>>,
    grants: RoomGrantSource,
    direct: OnceCell<(RoomRoutes, AbortOnDropHandle<Result<()>>)>,
    direct_listener: OnceLock<Weak<crate::direct_listener::DirectAlpnListener>>,
    stop: tokio_util::sync::CancellationToken,
    data: DataWriter,
    root: PathBuf,
    links: Mutex<HashMap<String, Arc<Link>>>,
    in_flight_dials: Arc<Mutex<HashMap<String, Arc<InFlightDial>>>>,
    join_locks: Arc<Mutex<HashMap<RoomJoinKey, Weak<tokio::sync::Mutex<()>>>>>,
    binding_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    binding_watches: Mutex<HashMap<String, watch::Sender<u64>>>,
    pending_intents: Mutex<HashMap<String, Option<String>>>,
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Guest {
    fn home(&self) -> Result<RoomHome> {
        let host = self
            .host
            .get()
            .and_then(Weak::upgrade)
            .ok_or("Room Host unavailable")?;
        let receiver = self.receiver()?;
        Ok(RoomHome {
            plugins: self.plugins.clone(),
            space_hub: None,
            host,
            owner: receiver.run_owner()?,
            data: self.data.clone(),
            receiver: Some(self.receiver.clone()),
            grants: self.grants.clone(),
        })
    }
}

#[derive(Clone)]
pub struct GuestRooms {
    guest: Arc<Guest>,
    subscriptions: Arc<Mutex<HashMap<String, AbortOnDropHandle<()>>>>,
}

impl GuestRooms {
    pub fn new(data: DataWriter, root: PathBuf) -> Self {
        Self {
            guest: Arc::new(Guest {
                plugins: Default::default(),
                receiver: Default::default(),
                host: Default::default(),
                grants: RoomGrantSource::default(),
                direct: Default::default(),
                direct_listener: OnceLock::new(),
                stop: tokio_util::sync::CancellationToken::new(),
                data,
                root,
                links: Default::default(),
                in_flight_dials: Default::default(),
                join_locks: Default::default(),
                binding_locks: Default::default(),
                binding_watches: Default::default(),
                pending_intents: Default::default(),
            }),
            subscriptions: Default::default(),
        }
    }

    pub fn set_host(&self, host: &Arc<Host>) {
        self.guest
            .host
            .set(Arc::downgrade(host))
            .expect("Host bound once");
    }

    pub fn set_direct_listener(&self, listener: &Arc<crate::direct_listener::DirectAlpnListener>) {
        let _ = self.guest.direct_listener.set(Arc::downgrade(listener));
        for alpn in ROOM_ALPNS {
            let guest = Arc::downgrade(&self.guest);
            listener.register(alpn, move |conn| {
                let guest = guest.clone();
                async move {
                    let Some(guest) = guest.upgrade() else {
                        conn.close(0u32.into(), b"shutting down");
                        return Ok(());
                    };
                    guest.home()?.serve(conn).await
                }
            });
        }
    }

    pub fn set_local_relay_secrets(&self, relays: &[Relay]) {
        self.guest.grants.set_local_relays(relays);
    }

    pub fn set_server_relays(&self, relays: &[Relay]) {
        self.guest.grants.set_server_relays(relays);
    }

    pub fn set_server_room_relays(
        &self,
        mapping: Option<(String, Vec<RelayEndpoint>)>,
        authenticated: bool,
    ) {
        self.guest
            .grants
            .set_server_room_relays(mapping, authenticated);
    }

    pub fn builtin_external_room_relays(&self) -> Option<Vec<RelayEndpoint>> {
        self.guest.grants.builtin_external_room_relays()
    }

    pub fn map_server_room_relays(&self, routes: &[RelayEndpoint]) -> Vec<RelayEndpoint> {
        self.guest.grants.map_server_room_relays(routes)
    }

    pub fn set_joined_server(&self, server: Option<(MakaServerClient, String)>) {
        self.guest.grants.set_joined_server(server);
    }

    pub async fn announce_relays_before_stop(
        &self,
        local_relays: Option<&[Relay]>,
        server_relays: Option<&[Relay]>,
        next_endpoints: Vec<RelayEndpoint>,
    ) {
        self.guest
            .grants
            .announce_relays_before_stop(local_relays, server_relays, next_endpoints)
            .await;
    }

    pub fn grants(&self) -> RoomGrantSource {
        self.guest.grants.clone()
    }

    pub fn home(&self) -> Result<RoomHome> {
        self.guest.home()
    }

    pub async fn joined(&self, id: &str) -> Result<Option<JoinedRoom>> {
        Ok(self.guest.data.query(Joined(id.to_owned())).await?)
    }

    pub async fn preview(&self, uri: &str) -> Result<String> {
        Ok(self.preview_invite(uri).await?.title)
    }

    async fn preview_invite(&self, uri: &str) -> Result<RoomInvitePreview> {
        let invite = RoomInvite::parse(uri, 0)?;
        let existing = self
            .guest
            .data
            .query(ActiveMembership {
                peer: invite.home_peer_id.clone(),
                root: invite.home_root_id.clone(),
                room: invite.room_id.clone(),
            })
            .await?;
        let (title, session_id, membership_id, needs_route_refresh) =
            if let Some((id, title)) = existing {
                let needs_refresh = if invite.expires_at_ms <= now_ms() {
                    false
                } else if let Some(room) = self.joined(&id).await? {
                    let current_routes = serde_json::from_str::<RoomRoutes>(&room.routes_json).ok();
                    let endpoints_differ = current_routes
                        .as_ref()
                        .is_none_or(|cur| !cur.same_route_endpoints(&invite.routes));
                    let missing_grants = invite.routes.has_grants()
                        && current_routes.as_ref().is_none_or(|cur| !cur.has_grants());
                    let link_unhealthy = room
                        .key_file
                        .as_deref()
                        .is_none_or(|key| self.guest.live_link(key).is_none());
                    endpoints_differ || missing_grants || link_unhealthy
                } else {
                    false
                };
                (
                    title,
                    Some(room_uri(&invite.home_root_id, &invite.room_id)),
                    Some(id),
                    needs_refresh,
                )
            } else {
                if invite.expires_at_ms <= now_ms() {
                    return Err(maka_remote_pairing::PairingError::Expired.into());
                }
                let endpoint =
                    PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &invite.routes).await?;
                let result = async {
                    let client = RoomClient(
                        endpoint
                            .connect_room(&invite.home_peer_id, &invite.routes)
                            .await?,
                    );
                    client.preview(uri).await
                }
                .await;
                endpoint.close().await;
                (result?, None, None, false)
            };
        Ok(RoomInvitePreview {
            title,
            host_name: invite.host_name,
            home_root_id: invite.home_root_id,
            room_id: invite.room_id,
            mode: match invite.mode {
                RoomMode::Collaborate => InviteMode::Collaborate,
                RoomMode::ChatOnly => InviteMode::ChatOnly,
            },
            direct_only: invite.routes.relays.is_empty(),
            expires_at_ms: invite.expires_at_ms,
            membership_id,
            session_id,
            needs_route_refresh,
        })
    }

    pub async fn join(
        &self,
        uri: &str,
        name: &str,
        local_session_id: Option<String>,
    ) -> Result<String> {
        self.join_with_agent_name(uri, name, local_session_id, None)
            .await
    }

    pub async fn join_with_agent_name(
        &self,
        uri: &str,
        name: &str,
        local_session_id: Option<String>,
        agent_display_name: Option<String>,
    ) -> Result<String> {
        let invite = RoomInvite::parse(uri, now_ms())?;
        self.join_invite(
            invite,
            uri,
            name,
            local_session_id,
            agent_display_name,
            false,
        )
        .await
    }

    async fn join_invite(
        &self,
        invite: RoomInvite,
        uri: &str,
        name: &str,
        local_session_id: Option<String>,
        agent_display_name: Option<String>,
        new_agent: bool,
    ) -> Result<String> {
        let local_session_id = local_session_id
            .as_deref()
            .map(validate_pairing_name)
            .transpose()?
            .map(str::to_owned);
        let custom_agent_title = match agent_display_name.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                if local_session_id.is_none() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "Agent display name requires a bound Agent session",
                    )
                    .into());
                }
                Some(validate_pairing_name(raw)?.to_owned())
            }
            _ => None,
        };
        let human_display_name = validate_pairing_name(name)?.to_owned();
        let home = Home {
            peer_id: invite.home_peer_id,
            root_id: invite.home_root_id,
        };
        // Never persist short-lived RoomInvite grants to SQLite; Redeem returns the
        // durable peer-bound RoomMember routes persisted on activation.
        let pending_routes = invite.routes.stripped_grants();
        let pending_routes_json = serde_json::to_string(&pending_routes)?;
        let _room_join_guard = self.guest.lock_room_join(&home, &invite.room_id).await;
        if let Some(leaving_id) = self
            .guest
            .data
            .query(LeavingMembership {
                home: home.clone(),
                room: invite.room_id.clone(),
            })
            .await?
        {
            if let Some(session_id) = local_session_id.as_deref() {
                self.guest
                    .data
                    .query(BindableAgent(session_id.to_owned()))
                    .await?;
            }
            self.supersede_leaving_room(&leaving_id, &home, &invite.routes)
                .await?;
        }
        let mut join = self
            .guest
            .data
            .write(BeginJoin {
                home: home.clone(),
                invite_id: invite.invite_id,
                room_id: invite.room_id,
                room_title: invite.room_title,
                home_name: invite.host_name,
                mode: invite.mode.as_str().into(),
                routes_json: pending_routes_json,
                local_session_id,
                human_display_name,
                at: now_ms() as i64,
            })
            .await?;
        if let (Some(agent), Some(custom_title)) = (&mut join.agent, custom_agent_title) {
            agent.title = custom_title;
        }
        let id = if let Some(id) = join.membership_id {
            let existing = self.joined(&id).await?;
            let current_routes = existing
                .as_ref()
                .and_then(|room| serde_json::from_str::<RoomRoutes>(&room.routes_json).ok());
            let endpoints_differ = current_routes
                .as_ref()
                .is_none_or(|cur| !cur.same_route_endpoints(&invite.routes));
            let missing_grants = invite.routes.has_grants()
                && current_routes.as_ref().is_none_or(|cur| !cur.has_grants());
            let needs_refresh = endpoints_differ
                || missing_grants
                || self.guest.live_link(&join.key_file).is_none();
            if needs_refresh {
                let _guard = self.guest.lock_exclusive_dial(&join.key_file).await;
                if endpoints_differ
                    || missing_grants
                    || self.guest.live_link(&join.key_file).is_none()
                {
                    // If a healthy link to this Home is already open, query authoritative routes
                    // over it first so a stale invite cannot tear down an active shared link.
                    let refreshed_from_live = if let Some((link, _inflight)) =
                        self.guest.live_link_in_flight(&join.key_file).await
                    {
                        if link.client.is_v2() {
                            match link.client.refresh_routes(&id).await {
                                Ok(routes) if !routes.relays.is_empty() => {
                                    if link.routes.would_downgrade_to_loopback(&routes) {
                                        log::warn!(
                                            "Ignoring loopback-only refreshed routes for remote room membership {id}"
                                        );
                                        !endpoints_differ && !missing_grants
                                    } else {
                                        routes.validate_member(&link.local_peer)?;
                                        self.guest
                                            .update(
                                                &id,
                                                Change::Routes(serde_json::to_string(&routes)?),
                                            )
                                            .await?;
                                        if Guest::link_needs_rebind(&link, &routes) {
                                            self.subscriptions.lock().unwrap().remove(&id);
                                        }
                                        true
                                    }
                                }
                                Err(error) if error.is::<super::Denied>() => return Err(error),
                                _ => false,
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !refreshed_from_live {
                        self.guest.drop_cached_link_now(&join.key_file).await;
                        let path = self.guest.root.join(&join.key_file);
                        let identity = tokio::task::spawn_blocking(move || {
                            DeviceIdentity::load_or_create(&path)
                        })
                        .await??;
                        let local_pub = identity.public_key();
                        let bootstrap_ep =
                            PeerEndpoint::bind_room(&identity, &invite.routes).await?;
                        let refreshed: Result<Option<RoomRoutes>> = async {
                            let client = RoomClient(
                                bootstrap_ep
                                    .connect_room(&home.peer_id, &invite.routes)
                                    .await?,
                            );
                            if client.is_v2() {
                                Ok(Some(client.refresh_routes(&id).await?))
                            } else {
                                Ok(None)
                            }
                        }
                        .await;
                        bootstrap_ep.close().await;
                        let next_routes = resolve_bootstrap_refreshed_routes(
                            &id,
                            &local_pub,
                            &invite.routes,
                            current_routes.as_ref(),
                            pending_routes,
                            refreshed?,
                        )?;
                        self.guest
                            .update(&id, Change::Routes(serde_json::to_string(&next_routes)?))
                            .await?;
                        self.subscriptions.lock().unwrap().remove(&id);
                    }
                }
            }
            id
        } else {
            let (local_pub, existing_link_routes, result) = if let Some((link, _inflight)) =
                self.guest.live_link_in_flight(&join.key_file).await
            {
                (
                    link.local_peer,
                    Some(link.routes.clone()),
                    link.client
                        .redeem(uri, &join.join_id, &join.human_display_name, join.agent)
                        .await,
                )
            } else {
                let _guard = self.guest.lock_exclusive_dial(&join.key_file).await;
                if let Some((link, _inflight)) =
                    self.guest.live_link_in_flight(&join.key_file).await
                {
                    (
                        link.local_peer,
                        Some(link.routes.clone()),
                        link.client
                            .redeem(uri, &join.join_id, &join.human_display_name, join.agent)
                            .await,
                    )
                } else {
                    self.guest.drop_cached_link_now(&join.key_file).await;
                    let path = self.guest.root.join(&join.key_file);
                    let identity =
                        tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path))
                            .await??;
                    let local_pub = identity.public_key();
                    let bootstrap_ep = PeerEndpoint::bind_room(&identity, &invite.routes).await?;
                    let result = async {
                        let client = RoomClient(
                            bootstrap_ep
                                .connect_room(&home.peer_id, &invite.routes)
                                .await?,
                        );
                        client
                            .redeem(uri, &join.join_id, &join.human_display_name, join.agent)
                            .await
                    }
                    .await;
                    // Always close the bootstrap RoomInvite endpoint before subscribing with
                    // the durable RoomMember grant so iroh-relay never sees two overlapping
                    // registrations for the same guest identity.
                    bootstrap_ep.close().await;
                    (local_pub, None, result)
                }
            };
            let response = match result {
                Ok(response) => response,
                Err(error) => {
                    if error.is::<super::Denied>() {
                        let key = self.guest.data.write(Deny(join.join_id)).await?;
                        self.guest.cleanup(key).await?;
                    }
                    return Err(error);
                }
            };
            let routes_json = resolve_redeem_routes_json(
                &response.membership_id,
                &local_pub,
                &invite.routes,
                existing_link_routes.as_ref(),
                response.routes,
            )?;
            self.guest
                .update(
                    &response.membership_id,
                    Change::Activate {
                        new_agent,
                        join_id: join.join_id,
                        routes_json,
                    },
                )
                .await?;
            response.membership_id
        };
        self.subscribe(id.clone());
        Ok(id)
    }

    async fn active_link(&self, id: &str) -> Result<(Arc<Link>, RoomClient)> {
        let room = self
            .joined(id)
            .await?
            .filter(|room| room.state == JoinedState::Active)
            .ok_or("inactive room membership")?;
        self.guest.open(&room).await
    }

    async fn active_link_in_flight(
        &self,
        id: &str,
    ) -> Result<(RoomClient, tokio::sync::OwnedRwLockReadGuard<()>)> {
        let room = self
            .joined(id)
            .await?
            .filter(|room| room.state == JoinedState::Active)
            .ok_or("inactive room membership")?;
        let (_link, client, guard) = self.guest.open_in_flight(&room).await?;
        Ok((client, guard))
    }

    async fn agent_lane(
        &self,
        target: NetworkSeat,
        caller: &str,
    ) -> Result<(String, String, maka_remote_transport::mux::Reliable)> {
        use maka_room_runtime::{Direction, LaneSpec, MemberId, OpenLane, SpaceId};
        let (client, room, member, space) = match target {
            NetworkSeat::Guest { membership, space } => {
                let joined = self
                    .joined(&membership)
                    .await?
                    .filter(|room| room.state == JoinedState::Active)
                    .ok_or("Room not joined")?;
                let space = match space {
                    Some(id) => SpaceId::new(id)?,
                    None => {
                        maka_agent_native::RoomNetwork::core(self, &membership, CoreRequest::Read)
                            .await?
                            .layout
                            .primary
                    }
                };
                (
                    SpaceClient::Guest(self.plugins(&membership).await?),
                    joined.room_id,
                    membership,
                    space,
                )
            }
            NetworkSeat::Delegated { room, space } => {
                (SpaceClient::Local(self.home()?), room, "home".into(), space)
            }
        };
        let open = OpenLane {
            room: room.clone(),
            member: MemberId::new(&member)?,
            space: space.clone(),
            spec: LaneSpec::Reliable {
                direction: Direction::Duplex,
            },
        };
        let (id, lane) = match client {
            SpaceClient::Guest(client) => (member, client.mux.open_for(open, Some(caller)).await?),
            SpaceClient::Local(home) => (room, home.open_local_for(open, Some(caller)).await?),
        };
        let maka_remote_transport::mux::Lane::Reliable(stream) = lane else {
            return Err("Expected reliable space lane".into());
        };
        Ok((id, space.as_str().to_owned(), stream))
    }

    pub async fn plugins(&self, id: &str) -> Result<PluginClient> {
        let (link, _) = self.active_link(id).await?;
        let mut cached = link.mux.lock().await;
        let mux = match cached.as_ref() {
            Some(mux) if !mux.is_closed() => mux.clone(),
            _ => {
                let peer = link.client.0.remote_id().to_string();
                let mux = RoomMux::connect(&link.endpoint, &peer, &link.routes).await?;
                cached.insert(mux).clone()
            }
        };
        drop(cached);
        Ok(PluginClient {
            mux,
            cache: self.guest.root.join("room-client-cas"),
        })
    }

    pub async fn connection(&self, id: &str) -> Result<RoomClient> {
        Ok(self.active_link(id).await?.1)
    }

    async fn supersede_leaving_room(
        &self,
        old_id: &str,
        home: &Home,
        fresh_routes: &RoomRoutes,
    ) -> Result<()> {
        const SUPERSEDE_LEAVE_TIMEOUT: Duration = Duration::from_secs(5);
        let lock = self.guest.binding_lock(old_id);
        let _guard = lock.lock().await;
        let room = self.joined(old_id).await?;
        let Some(room) = room else {
            self.guest.drop_binding_state(old_id);
            return Ok(());
        };
        if room.state != JoinedState::Leaving {
            if room.state == JoinedState::Revoked {
                self.guest.drop_binding_state(old_id);
            }
            return Ok(());
        }
        // Only abort background follow after taking binding_lock so a racing finish_leave
        // that already committed revoke finishes cleanup(key) before we proceed.
        self.subscriptions.lock().unwrap().remove(old_id);
        if let Some(key_file) = room.key_file.as_deref() {
            self.guest
                .best_effort_leave_via_routes(
                    old_id,
                    key_file,
                    &home.peer_id,
                    fresh_routes,
                    SUPERSEDE_LEAVE_TIMEOUT,
                )
                .await;
        }
        let result = self.guest.cleanup(self.guest.revoke(old_id).await?).await;
        self.guest.drop_binding_state(old_id);
        result
    }

    async fn begin_leave(&self, id: &str) -> Result<()> {
        self.guest.update(id, Change::Leave).await?;
        self.subscriptions.lock().unwrap().remove(id);
        Ok(())
    }

    pub async fn leave(&self, id: &str) -> Result<()> {
        {
            let lock = self.guest.binding_lock(id);
            let _guard = lock.lock().await;
            self.begin_leave(id).await?;
        }
        let room = self.joined(id).await?.ok_or("unknown room membership")?;
        if room.state == JoinedState::Revoked {
            return Ok(());
        }
        self.subscriptions.lock().unwrap().remove(id);
        match self.guest.finish_leave(id, &room).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.subscribe(id.to_owned());
                Err(error)
            }
        }
    }

    pub async fn resume(&self) -> Result<()> {
        for id in self.guest.data.query(Resume).await? {
            self.subscribe(id);
        }
        Ok(())
    }

    fn subscribe(&self, id: String) {
        let mut subscriptions = self.subscriptions.lock().unwrap();
        subscriptions.entry(id.clone()).or_insert_with(|| {
            let guest = self.guest.clone();
            let owner = Arc::downgrade(&self.subscriptions);
            AbortOnDropHandle::new(tokio::spawn(async move {
                let mut delay = Duration::from_secs(1);
                loop {
                    match guest.follow(&id, &mut delay).await {
                        Ok(FollowOutcome::Done) => break,
                        Ok(FollowOutcome::Reconnect) => {
                            delay = Duration::from_secs(1);
                        }
                        Err(error) => {
                            log::warn!("Room membership {id} disconnected: {error}");
                            tokio::time::sleep(delay).await;
                            delay = (delay * 2).min(Duration::from_secs(60));
                        }
                    }
                }
                if let Some(subscriptions) = owner.upgrade() {
                    subscriptions.lock().unwrap().remove(&id);
                }
            }))
        });
    }
}

impl Guest {
    async fn wait_for_dial_slot(
        mut rx: tokio::sync::watch::Receiver<Option<SharedDialOutcome>>,
    ) -> Option<SharedDialOutcome> {
        loop {
            if let Some(result) = rx.borrow().clone() {
                return Some(result);
            }
            if rx.changed().await.is_err() {
                return rx.borrow().clone();
            }
        }
    }

    async fn lock_exclusive_dial(&self, key: &str) -> InFlightDialGuard {
        loop {
            let rx = {
                let mut dials = self.in_flight_dials.lock().unwrap();
                if let Some(existing) = dials.get(key) {
                    existing.outcome.subscribe()
                } else {
                    let (outcome, _) = tokio::sync::watch::channel(None);
                    let entry = Arc::new(InFlightDial {
                        target: None,
                        outcome,
                    });
                    dials.insert(key.to_owned(), entry.clone());
                    return InFlightDialGuard {
                        dials: self.in_flight_dials.clone(),
                        key: key.to_owned(),
                        entry,
                    };
                }
            };
            let _ = Self::wait_for_dial_slot(rx).await;
        }
    }

    fn receiver(&self) -> Result<RoomReceiver> {
        self.receiver
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| "Agent unavailable".into())
    }

    fn link_is_healthy(link: &Link) -> bool {
        !link.closing.load(Ordering::Acquire)
            && link.client.0.close_reason().is_none()
            && !link.endpoint.is_closed()
            && !link.endpoint.has_relay_auth_denied()
    }

    fn live_link(&self, key: &str) -> Option<Arc<Link>> {
        let links = self.links.lock().unwrap();
        let link = links.get(key)?;
        Self::link_is_healthy(link).then(|| link.clone())
    }

    async fn live_link_in_flight(
        &self,
        key: &str,
    ) -> Option<(Arc<Link>, tokio::sync::OwnedRwLockReadGuard<()>)> {
        loop {
            let link = self.live_link(key)?;
            let guard = link.in_flight.clone().read_owned().await;
            if Self::link_is_healthy(&link) {
                return Some((link, guard));
            }
            drop(guard);
        }
    }

    async fn drop_cached_link_now(&self, key: &str) {
        let old = self.links.lock().unwrap().remove(key);
        if let Some(old) = old {
            old.closing.store(true, Ordering::Release);
            old.endpoint.close().await;
        }
    }

    fn link_is_reusable(link: &Link, routes: &RoomRoutes, next_relays: &[Relay]) -> bool {
        let now_secs = now_ms() / 1000;
        link.routes.same_route_endpoints(routes)
            && Self::link_is_healthy(link)
            && !link.endpoint.grant_needs_rotation(now_secs, next_relays)
    }

    fn link_needs_rebind(link: &Link, latest_routes: &RoomRoutes) -> bool {
        if !link.routes.same_route_endpoints(latest_routes) || !Self::link_is_healthy(link) {
            return true;
        }
        let Ok(next_relays) = PeerEndpoint::room_relays(latest_routes) else {
            return false;
        };
        if !link
            .endpoint
            .grant_needs_rotation(now_ms() / 1000, &next_relays)
        {
            return false;
        }
        // Defer planned 7-day rotation whenever a Room RPC or attachment transfer is active.
        link.in_flight.try_write().is_ok()
    }

    async fn link(
        &self,
        key: &str,
        peer: &str,
        routes: RoomRoutes,
    ) -> Result<(Arc<Link>, RoomClient)> {
        let next_relays = PeerEndpoint::room_relays(&routes)?;
        loop {
            if let Some(link) = {
                let links = self.links.lock().unwrap();
                links
                    .get(key)
                    .filter(|link| Self::link_is_reusable(link, &routes, &next_relays))
                    .cloned()
            } {
                let client = link.client.clone();
                return Ok((link, client));
            }

            enum DialRole {
                Leader(InFlightDialGuard),
                Waiter {
                    same_target: bool,
                    rx: tokio::sync::watch::Receiver<Option<SharedDialOutcome>>,
                },
            }

            let role = {
                let mut dials = self.in_flight_dials.lock().unwrap();
                if let Some(link) = {
                    let links = self.links.lock().unwrap();
                    links
                        .get(key)
                        .filter(|link| Self::link_is_reusable(link, &routes, &next_relays))
                        .cloned()
                } {
                    let client = link.client.clone();
                    return Ok((link, client));
                }
                if let Some(existing) = dials.get(key) {
                    let same_target = existing
                        .target
                        .as_ref()
                        .is_some_and(|(p, r)| p == peer && r == &routes);
                    DialRole::Waiter {
                        same_target,
                        rx: existing.outcome.subscribe(),
                    }
                } else {
                    let (outcome, _) = tokio::sync::watch::channel(None);
                    let entry = Arc::new(InFlightDial {
                        target: Some((peer.to_owned(), routes.clone())),
                        outcome,
                    });
                    dials.insert(key.to_owned(), entry.clone());
                    DialRole::Leader(InFlightDialGuard {
                        dials: self.in_flight_dials.clone(),
                        key: key.to_owned(),
                        entry,
                    })
                }
            };

            match role {
                DialRole::Waiter { same_target, rx } => {
                    let outcome = Self::wait_for_dial_slot(rx).await;
                    if same_target && let Some(result) = outcome {
                        return result.map_err(Into::into);
                    }
                }
                DialRole::Leader(guard) => {
                    let result = self.dial_and_cache_link(key, peer, routes).await;
                    let shared = match &result {
                        Ok(pair) => Ok(pair.clone()),
                        Err(error) => Err(error.to_string()),
                    };
                    let entry = guard.entry.clone();
                    drop(guard);
                    let _ = entry.outcome.send(Some(shared));
                    return result;
                }
            }
        }
    }

    async fn dial_and_cache_link(
        &self,
        key: &str,
        peer: &str,
        routes: RoomRoutes,
    ) -> Result<(Arc<Link>, RoomClient)> {
        let path = self.root.join(key);
        let identity =
            tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path)).await??;
        let local_peer = identity.public_key();
        routes.validate_member(&local_peer)?;

        // Always close the previous PeerEndpoint before binding a replacement for the same
        // guest identity so iroh-relay never evicts the new registration. Planned 7-day
        // rotation skips if any Room RPC/attachment is in flight and otherwise holds the
        // write guard across cache removal and endpoint.close().
        let existing = self.links.lock().unwrap().get(key).cloned();
        if let Some(old) = existing {
            let planned_rotation =
                old.routes.same_route_endpoints(&routes) && Self::link_is_healthy(&old);
            if planned_rotation {
                match old.in_flight.clone().try_write_owned() {
                    Ok(_drain_guard) => {
                        old.closing.store(true, Ordering::Release);
                        self.links.lock().unwrap().remove(key);
                        old.endpoint.close().await;
                    }
                    Err(_) => {
                        let client = old.client.clone();
                        return Ok((old, client));
                    }
                }
            } else {
                old.closing.store(true, Ordering::Release);
                self.links.lock().unwrap().remove(key);
                old.endpoint.close().await;
            }
        }

        let endpoint = PeerEndpoint::bind_room(&identity, &routes).await?;
        let connection = match endpoint.connect_room(peer, &routes).await {
            Ok(connection) => connection,
            Err(error) => {
                endpoint.close().await;
                return Err(error);
            }
        };
        let client = RoomClient(connection);
        let link = Arc::new(Link {
            mux: Default::default(),
            routes,
            local_peer,
            endpoint,
            client: client.clone(),
            in_flight: Arc::new(tokio::sync::RwLock::new(())),
            closing: AtomicBool::new(false),
        });
        self.links
            .lock()
            .unwrap()
            .insert(key.to_owned(), link.clone());
        Ok((link, client))
    }

    async fn open_in_flight(
        &self,
        room: &JoinedRoom,
    ) -> Result<(Arc<Link>, RoomClient, tokio::sync::OwnedRwLockReadGuard<()>)> {
        loop {
            let (link, client) = self.open(room).await?;
            let guard = link.in_flight.clone().read_owned().await;
            if !link.closing.load(Ordering::Acquire) {
                return Ok((link, client, guard));
            }
            drop(guard);
        }
    }

    async fn open(&self, room: &JoinedRoom) -> Result<(Arc<Link>, RoomClient)> {
        let key = room.key_file.as_deref().ok_or("missing guest identity")?;
        self.link(
            key,
            &room.home.peer_id,
            serde_json::from_str(&room.routes_json)?,
        )
        .await
    }

    async fn update(&self, id: &str, change: Change) -> Result<Option<String>> {
        Ok(self
            .data
            .write(Update {
                membership_id: id.to_owned(),
                change,
                at: now_ms() as i64,
            })
            .await?)
    }

    async fn lock_room_join(&self, home: &Home, room_id: &str) -> RoomJoinGuard {
        let key = (
            home.peer_id.clone(),
            home.root_id.clone(),
            room_id.to_owned(),
        );
        let lock = {
            let mut locks = self.join_locks.lock().unwrap();
            locks.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
                let fresh = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(key.clone(), Arc::downgrade(&fresh));
                fresh
            })
        };
        let guard = lock.lock_owned().await;
        RoomJoinGuard {
            locks: self.join_locks.clone(),
            key,
            guard: Some(guard),
        }
    }

    fn binding_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.binding_locks
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    fn subscribe_binding(&self, id: &str) -> watch::Receiver<u64> {
        let mut watches = self.binding_watches.lock().unwrap();
        watches
            .entry(id.to_owned())
            .or_insert_with(|| watch::channel(0).0)
            .subscribe()
    }

    fn notify_binding(&self, id: &str) {
        if let Some(tx) = self.binding_watches.lock().unwrap().get(id) {
            tx.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    fn set_pending_intent(&self, id: &str, session_id: Option<String>) {
        self.pending_intents
            .lock()
            .unwrap()
            .insert(id.to_owned(), session_id);
    }

    fn pending_intent(&self, id: &str) -> Option<Option<String>> {
        self.pending_intents.lock().unwrap().get(id).cloned()
    }

    fn clear_pending_intent(&self, id: &str) {
        self.pending_intents.lock().unwrap().remove(id);
    }

    fn drop_binding_state(&self, id: &str) {
        if let Some(tx) = self.binding_watches.lock().unwrap().remove(id) {
            tx.send_modify(|v| *v = v.wrapping_add(1));
        }
        self.pending_intents.lock().unwrap().remove(id);
        self.binding_locks.lock().unwrap().remove(id);
    }

    async fn is_bindable_agent(&self, session_id: &str) -> Result<bool> {
        classify_bindable_agent(self.data.query(BindableAgent(session_id.to_owned())).await)
    }

    async fn align_binding_with_home(&self, id: &str, client: &RoomClient) -> Result<()> {
        let lock = self.binding_lock(id);
        let _guard = lock.lock().await;
        let Some(joined) = self.data.query(Joined(id.to_owned())).await? else {
            self.clear_pending_intent(id);
            return Ok(());
        };
        if joined.state != JoinedState::Active || joined.mode != "collaborate" {
            self.clear_pending_intent(id);
            return Ok(());
        }
        let self_agent = match client.self_agent(id).await {
            Ok(binding) => binding,
            Err(error) if error.is::<super::Denied>() => return Ok(()),
            Err(error) => return Err(error),
        };
        let Some(self_agent) = self_agent else {
            return Ok(());
        };
        self.reconcile_default_binding(id, joined.local_session_id, &self_agent, client)
            .await?;
        self.reconcile_attached_bindings(id, &self_agent.attached_session_hints, client)
            .await
    }

    async fn reconcile_default_binding(
        &self,
        id: &str,
        local: Option<String>,
        self_agent: &maka_agent_state::room::core::SelfAgentBinding,
        client: &RoomClient,
    ) -> Result<()> {
        let home_bound = self_agent.title.is_some();
        let home_hint = self_agent
            .title
            .as_ref()
            .and(self_agent.session_hint.as_ref())
            .cloned();

        if let Some(intent) = self.pending_intent(id) {
            if home_hint == intent && (intent.is_some() || !home_bound) {
                let target_valid = match intent.as_deref() {
                    Some(session_id) => self.is_bindable_agent(session_id).await?,
                    None => true,
                };
                if target_valid {
                    let changed = local != intent;
                    if changed {
                        self.update(id, Change::LocalSession(intent)).await?;
                    }
                    self.clear_pending_intent(id);
                    if changed {
                        self.notify_binding(id);
                    }
                    return Ok(());
                }
            }
            self.clear_pending_intent(id);
        }

        let matches_home = match (&local, home_bound, &home_hint) {
            (None, false, None) => true,
            (Some(local_id), true, Some(hint)) => local_id == hint,
            (Some(_), true, None) => true,
            _ => false,
        };
        if matches_home {
            return Ok(());
        }

        let (next_title, next_hint) = match local.as_deref() {
            Some(session_id) => {
                if self.is_bindable_agent(session_id).await? {
                    (
                        Some(public_recovery_title(self_agent.title.as_deref())),
                        Some(session_id.to_owned()),
                    )
                } else {
                    (None, None)
                }
            }
            None => (None, None),
        };
        match client
            .request(
                id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: next_title,
                    agent_session_hint: next_hint.clone(),
                },
            )
            .await
        {
            Ok(_) => {
                if next_hint != local {
                    self.update(id, Change::LocalSession(next_hint)).await?;
                    self.notify_binding(id);
                }
                Ok(())
            }
            Err(error) if error.is::<super::Denied>() => {
                log::debug!("Room {id} rejected binding alignment: {error}");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    async fn reconcile_attached_bindings(
        &self,
        id: &str,
        remote_hints: &[String],
        client: &RoomClient,
    ) -> Result<()> {
        self.reconcile_attached_bindings_with(id, remote_hints, |session_id| async move {
            client
                .call::<maka_agent_facts::room::RoomCore>(Stream::Core {
                    membership_id: id.into(),
                    request: CoreRequest::Detach { session_id },
                })
                .await
                .map(|_| ())
        })
        .await
    }

    async fn reconcile_attached_bindings_with<F, Fut>(
        &self,
        id: &str,
        remote_hints: &[String],
        mut detach: F,
    ) -> Result<()>
    where
        F: FnMut(String) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        if remote_hints.is_empty() {
            return Ok(());
        }
        let local_attached: std::collections::HashSet<String> = self
            .data
            .query(AttachedLocalSessions(id.to_owned()))
            .await?
            .into_iter()
            .collect();
        for hint in remote_hints {
            if local_attached.contains(hint) {
                continue;
            }
            match detach(hint.clone()).await {
                Ok(()) => {}
                Err(error) if error.is::<super::Denied>() => {
                    log::debug!(
                        "Room {id} rejected stale attached actor detach for {hint}: {error}"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    async fn revoke(&self, id: &str) -> Result<Option<String>> {
        self.update(id, Change::Revoke).await
    }

    async fn cleanup(&self, key: Option<String>) -> Result<()> {
        if let Some(key) = key {
            self.drop_cached_link_now(&key).await;
            let path = self.root.join(key);
            if let Err(error) = tokio::fs::remove_file(&path).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    async fn best_effort_leave_on_link(
        id: &str,
        client: &RoomClient,
        deadline: tokio::time::Instant,
    ) -> bool {
        match tokio::time::timeout_at(deadline, client.leave(id)).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) if error.is::<super::Denied>() => {
                log::debug!("Home already rejected leaving room membership {id}: {error}");
                true
            }
            Ok(Err(error)) => {
                log::warn!("Best-effort leave for {id} on cached link failed: {error}");
                false
            }
            Err(_) => {
                log::warn!("Best-effort leave for {id} on cached link timed out");
                false
            }
        }
    }

    async fn best_effort_leave_via_routes(
        &self,
        id: &str,
        key_file: &str,
        home_peer_id: &str,
        routes: &RoomRoutes,
        budget: Duration,
    ) {
        let deadline = tokio::time::Instant::now() + budget;
        if let Some((link, _inflight)) = self.live_link_in_flight(key_file).await
            && (Self::best_effort_leave_on_link(id, &link.client, deadline).await
                || Self::link_is_healthy(&link))
        {
            return;
        }
        let _dial_guard =
            match tokio::time::timeout_at(deadline, self.lock_exclusive_dial(key_file)).await {
                Ok(guard) => guard,
                Err(_) => {
                    log::warn!("Best-effort leave for {id} timed out waiting for dial slot");
                    return;
                }
            };
        if let Some((link, _inflight)) = self.live_link_in_flight(key_file).await {
            let _ = Self::best_effort_leave_on_link(id, &link.client, deadline).await;
            return;
        }
        self.drop_cached_link_now(key_file).await;
        let path = self.root.join(key_file);
        let identity = match tokio::task::spawn_blocking(move || DeviceIdentity::load(&path)).await
        {
            Ok(Ok(identity)) => identity,
            Ok(Err(error)) => {
                log::debug!(
                    "Skipping best-effort leave for {id}: guest identity key unavailable ({error})"
                );
                return;
            }
            Err(error) => {
                log::warn!("Skipping best-effort leave for {id}: key load task failed ({error})");
                return;
            }
        };
        let bootstrap_ep =
            match tokio::time::timeout_at(deadline, PeerEndpoint::bind_room(&identity, routes))
                .await
            {
                Ok(Ok(ep)) => ep,
                Ok(Err(error)) => {
                    log::warn!("Best-effort leave for {id} failed to bind endpoint: {error}");
                    return;
                }
                Err(_) => {
                    log::warn!("Best-effort leave for {id} timed out binding endpoint");
                    return;
                }
            };
        let leave_result = tokio::time::timeout_at(deadline, async {
            let client = RoomClient(bootstrap_ep.connect_room(home_peer_id, routes).await?);
            client.leave(id).await
        })
        .await;
        bootstrap_ep.close().await;
        match leave_result {
            Ok(Ok(())) => {}
            Ok(Err(error)) if error.is::<super::Denied>() => {
                log::debug!("Home already rejected leaving room membership {id}: {error}");
            }
            Ok(Err(error)) => {
                log::warn!("Best-effort leave for {id} over fresh invite routes failed: {error}");
            }
            Err(_) => {
                log::warn!("Best-effort leave for {id} over fresh invite routes timed out");
            }
        }
    }

    async fn finish_leave(&self, id: &str, room: &JoinedRoom) -> Result<()> {
        {
            let (_link, client, _inflight) = self.open_in_flight(room).await?;
            match client.leave(id).await {
                Ok(()) => {}
                Err(error) if error.is::<super::Denied>() => {}
                Err(error) => return Err(error),
            }
        }
        let lock = self.binding_lock(id);
        let _guard = lock.lock().await;
        let result = self.cleanup(self.revoke(id).await?).await;
        self.drop_binding_state(id);
        result
    }

    async fn follow(&self, id: &str, delay: &mut Duration) -> Result<FollowOutcome> {
        let mut binding_rx = self.subscribe_binding(id);
        let room = self
            .data
            .query(Joined(id.to_owned()))
            .await?
            .ok_or("unknown room membership")?;
        match room.state {
            JoinedState::Revoked => {
                self.drop_binding_state(id);
                return Ok(FollowOutcome::Done);
            }
            JoinedState::Leaving => {
                self.finish_leave(id, &room).await?;
                return Ok(FollowOutcome::Done);
            }
            JoinedState::Active => {}
        }
        let (link, client) = self.open(&room).await?;
        if room.mode == "collaborate" {
            self.align_binding_with_home(id, &client).await?;
        }
        let room = self
            .data
            .query(Joined(id.to_owned()))
            .await?
            .ok_or("unknown room membership")?;
        if room.state != JoinedState::Active {
            return Ok(FollowOutcome::Reconnect);
        }
        let mut bound_session: Option<String> = None;
        let mut watched: HashMap<String, maka_event_log::SessionSubscription> = HashMap::new();
        let sync_watched = |latest: &JoinedRoom,
                            bound: &mut Option<String>,
                            watched: &mut HashMap<String, maka_event_log::SessionSubscription>,
                            unsettled: Vec<String>|
         -> Result<()> {
            *bound = latest.local_session_id.clone();
            let mut desired: HashSet<String> = HashSet::new();
            if let Some(session) = latest.local_session_id.as_ref() {
                desired.insert(session.clone());
            }
            for session in unsettled {
                desired.insert(session);
            }
            watched.retain(|session, _| desired.contains(session));
            for session in desired {
                if !watched.contains_key(&session) {
                    watched.insert(session.clone(), self.data.subscribe_session(&session)?);
                }
            }
            Ok(())
        };
        let initial_unsettled = if room.mode == "collaborate" {
            self.data.query(UnsettledWakeSessions(id.into())).await?
        } else {
            Vec::new()
        };
        sync_watched(&room, &mut bound_session, &mut watched, initial_unsettled)?;
        let completions = async {
            loop {
                if !watched.is_empty() {
                    let mut settled_any = false;
                    while let Some((op_id, terminal)) =
                        self.data.query(Completion(id.into())).await?
                    {
                        {
                            let _inflight = link.in_flight.read().await;
                            if link.closing.load(Ordering::Acquire) {
                                return Ok(FollowOutcome::Reconnect);
                            }
                            client
                                .call::<()>(Stream::Complete {
                                    membership_id: id.into(),
                                    op_id,
                                    terminal,
                                })
                                .await?;
                        }
                        self.data.write(Settle(id.into(), op_id)).await?;
                        settled_any = true;
                    }
                    if settled_any && watched.len() > usize::from(bound_session.is_some()) {
                        let Some(latest) = self.data.query(Joined(id.to_owned())).await? else {
                            return Ok(FollowOutcome::Done);
                        };
                        if latest.state != JoinedState::Active {
                            return Ok(FollowOutcome::Reconnect);
                        }
                        let unsettled = if latest.mode == "collaborate" {
                            self.data.query(UnsettledWakeSessions(id.into())).await?
                        } else {
                            Vec::new()
                        };
                        sync_watched(&latest, &mut bound_session, &mut watched, unsettled)?;
                    }
                }
                tokio::select! {
                    changed = binding_rx.changed() => {
                        if changed.is_err() {
                            return Ok(FollowOutcome::Reconnect);
                        }
                        if self.pending_intent(id).is_some() {
                            let _inflight = link.in_flight.read().await;
                            if link.closing.load(Ordering::Acquire) {
                                return Ok(FollowOutcome::Reconnect);
                            }
                            self.align_binding_with_home(id, &client).await?;
                        }
                        let Some(latest) = self.data.query(Joined(id.to_owned())).await? else {
                            return Ok(FollowOutcome::Done);
                        };
                        if latest.state != JoinedState::Active {
                            return Ok(FollowOutcome::Reconnect);
                        }
                        let unsettled = if latest.mode == "collaborate" {
                            self.data.query(UnsettledWakeSessions(id.into())).await?
                        } else {
                            Vec::new()
                        };
                        sync_watched(&latest, &mut bound_session, &mut watched, unsettled)?;
                    }
                    changed = async {
                        let futs: Vec<_> = watched
                            .values_mut()
                            .map(|sub| Box::pin(sub.changed()))
                            .collect();
                        let (result, _, _) = futures_util::future::select_all(futs).await;
                        result
                    }, if !watched.is_empty() => {
                        changed?;
                    }
                }
            }
        };
        let outcome = tokio::select! {
            result = self.consume(id, delay, &link, &client) => result,
            result = completions => result,
        };
        match outcome {
            Err(error) if error.is::<super::Denied>() => {
                let key = self.revoke(id).await?;
                self.cleanup(key).await?;
                self.drop_binding_state(id);
                Ok(FollowOutcome::Done)
            }
            other => other,
        }
    }

    async fn consume(
        &self,
        id: &str,
        delay: &mut Duration,
        link: &Arc<Link>,
        client: &RoomClient,
    ) -> Result<FollowOutcome> {
        const ROTATION_CHECK: Duration = Duration::from_secs(3600);
        let events = client.events(id).await?;
        let mut latest_routes = link.routes.clone();
        let mut rotation_tick = tokio::time::interval(ROTATION_CHECK);
        rotation_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        rotation_tick.tick().await;

        // Pin the in-flight frame read across rotation ticks because room_recv is not cancel-safe.
        let mut next_event = Box::pin(next_room_event(events));
        loop {
            tokio::select! {
                (mut events, event) = &mut next_event => {
                    let event = event?;
                    match event {
                        RoomMemberEvent::SpaceWake(wake) => {
                            if let Err(error) = self.receiver()?.guest_space_wake(id, wake).await {
                                log::warn!("Guest Space wake failed: {error}");
                            }
                            events.ack().await?;
                        }
                        RoomMemberEvent::Wake {
                            op_id,
                            message_id,
                            hop,
                            target_session,
                        } => {
                            let outcome = self
                                .receiver()?
                                .wake(id, op_id, message_id.clone(), hop, target_session.clone())
                                .await?;
                            match outcome {
                                WakeOutcome::Delivered => {
                                    events.ack().await?;
                                }
                                WakeOutcome::BindingMismatch => {
                                    self.align_binding_with_home(id, client).await?;
                                    let retry = self
                                        .receiver()?
                                        .wake(id, op_id, message_id, hop, target_session.clone())
                                        .await?;
                                    match retry {
                                        WakeOutcome::Delivered => {
                                            events.ack().await?;
                                        }
                                        WakeOutcome::BindingMismatch => {
                                            if let Some(self_agent) = client.self_agent(id).await? {
                                                let home_bound = self_agent.title.is_some();
                                                let home_hint = self_agent
                                                    .title
                                                    .as_ref()
                                                    .and(self_agent.session_hint.as_ref());
                                                let stale_wake = !home_bound
                                                    || (target_session.is_some()
                                                        && home_hint.map(String::as_str)
                                                            != target_session.as_deref());
                                                if stale_wake {
                                                    return Ok(FollowOutcome::Reconnect);
                                                }
                                            }
                                            return Err(
                                                "Room wake target session does not match local binding"
                                                    .into(),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        RoomMemberEvent::Title(title) => {
                            self.update(id, Change::Title(title)).await?;
                            events.ack().await?;
                        }
                        RoomMemberEvent::Routes(next_routes) => {
                            if handle_incoming_member_routes(
                                id,
                                &link.routes,
                                &link.local_peer,
                                &next_routes,
                                &mut events,
                                |routes_json| self.update(id, Change::Routes(routes_json)),
                            )
                            .await?
                            {
                                latest_routes = next_routes;
                                if Self::link_needs_rebind(link, &latest_routes) {
                                    return Ok(FollowOutcome::Reconnect);
                                }
                            }
                        }
                        RoomMemberEvent::Revoked => {
                            let key = self.revoke(id).await?;
                            let ack = async {
                                events.ack().await?;
                                events.io.reader_mut().read_to_end(0).await?;
                                Result::Ok(())
                            }
                            .await;
                            self.cleanup(key).await?;
                            self.drop_binding_state(id);
                            ack?;
                            return Ok(FollowOutcome::Done);
                        }
                    }
                    *delay = Duration::from_secs(1);
                    next_event.set(next_room_event(events));
                }
                _ = rotation_tick.tick() => {
                    if let Some(room) = self.data.query(Joined(id.to_owned())).await?
                        && let Ok(persisted) = serde_json::from_str::<RoomRoutes>(&room.routes_json)
                    {
                        latest_routes = persisted;
                    }
                    if Self::link_needs_rebind(link, &latest_routes) {
                        return Ok(FollowOutcome::Reconnect);
                    }
                }
            }
        }
    }
}

enum SpaceClient {
    Guest(PluginClient),
    Local(RoomHome),
}

impl SpaceClient {
    async fn open(
        &self,
        open: maka_room_runtime::OpenLane,
    ) -> Result<maka_remote_transport::mux::Lane> {
        match self {
            Self::Guest(client) => client.open(open).await,
            Self::Local(home) => home.open_local_lane(open).await,
        }
    }

    async fn connect(
        self,
        room: &str,
        id: &str,
        space_id: &str,
    ) -> StdResult<maka_agent_native::RemoteSpaceConnection, String> {
        let client = self;
        let member = maka_room_runtime::MemberId::new(id).map_err(str::to_owned)?;
        let space = maka_room_runtime::SpaceId::new(space_id).map_err(str::to_owned)?;
        let lane = client
            .open(maka_room_runtime::OpenLane {
                room: room.to_owned(),
                member: member.clone(),
                space: space.clone(),
                spec: maka_room_runtime::LaneSpec::Reliable {
                    direction: maka_room_runtime::Direction::Duplex,
                },
            })
            .await
            .map_err(|e| e.to_string())?;
        let maka_remote_transport::mux::Lane::Reliable(reliable) = lane else {
            return Err("Expected reliable lane from Home".into());
        };
        let (mut send, mut recv) = reliable.into_split();

        let raw_manifest = recv
            .read_frame(super::plugins::MAX_SPACE_RELIABLE_FRAME_BYTES)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Home closed space lane before sending manifest")?;
        let manifest: serde_json::Value =
            serde_json::from_slice(&raw_manifest).map_err(|e| e.to_string())?;
        let ui_sha_hex = manifest
            .get("uiSha256")
            .and_then(serde_json::Value::as_str)
            .ok_or("Missing uiSha256 in Home space manifest")?
            .to_owned();
        let sha_bytes = hex::decode(&ui_sha_hex).map_err(|e| e.to_string())?;
        let sha256: [u8; 32] = sha_bytes
            .try_into()
            .map_err(|_| "Invalid uiSha256 length in Home space manifest")?;
        let capabilities: Vec<String> = manifest
            .get("capabilities")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let ui_runtime = match manifest
            .get("uiRuntime")
            .and_then(serde_json::Value::as_str)
        {
            Some("webview") => maka_plugin_core::package::RoomSpaceUiRuntime::Webview,
            _ => maka_plugin_core::package::RoomSpaceUiRuntime::Nsh,
        };
        let ui_entry = manifest
            .get("uiEntry")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let is_community = manifest
            .get("isCommunity")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);

        let fetch_asset_bytes = |target_sha: [u8; 32]| {
            let client = &client;
            let member = member.clone();
            let space = space.clone();
            async move {
                match client {
                    SpaceClient::Guest(client) => {
                        let asset_path = client
                            .fetch(maka_room_runtime::OpenLane {
                                room: room.to_owned(),
                                member,
                                space,
                                spec: maka_room_runtime::LaneSpec::Bulk { sha256: target_sha },
                            })
                            .await
                            .map_err(|e| e.to_string())?;
                        tokio::fs::read(asset_path).await.map_err(|e| e.to_string())
                    }
                    SpaceClient::Local(home) => {
                        let hub = home.space_hub().ok_or("Room space hub unavailable")?;
                        let core = home
                            .rooms()
                            .active_core(room)
                            .await
                            .map_err(|e| e.to_string())?;
                        let binding = core
                            .layout
                            .spaces
                            .iter()
                            .find(|b| b.id == space)
                            .ok_or("Space unmounted")?;
                        hub.client_asset(binding.package.as_str(), &binding.entry, &target_sha)
                            .await
                            .ok_or_else(|| "Missing local space UI".to_owned())
                    }
                }
            }
        };

        let ui_source_bytes = fetch_asset_bytes(sha256).await?;
        let ui_source = String::from_utf8(ui_source_bytes.clone()).map_err(|e| e.to_string())?;
        let mut ui_assets = std::collections::BTreeMap::new();
        if matches!(
            ui_runtime,
            maka_plugin_core::package::RoomSpaceUiRuntime::Webview
        ) {
            if let Some(map) = manifest
                .get("uiAssets")
                .and_then(serde_json::Value::as_object)
            {
                for (raw_path, hash_val) in map {
                    let norm_path =
                        maka_plugin_core::space_web::normalize_space_asset_path(raw_path)?;
                    let Some(hash_hex) = hash_val.as_str() else {
                        return Err(format!("Invalid sha256 for web asset: {norm_path}"));
                    };
                    let decoded = hex::decode(hash_hex).map_err(|e| e.to_string())?;
                    let asset_sha: [u8; 32] = decoded
                        .try_into()
                        .map_err(|_| format!("Invalid sha256 length for web asset: {norm_path}"))?;
                    let bytes = if asset_sha == sha256 {
                        ui_source_bytes.clone()
                    } else {
                        fetch_asset_bytes(asset_sha).await?
                    };
                    ui_assets.insert(norm_path, bytes);
                }
            }
            if let Some(ref entry_rel) = ui_entry
                && let Ok(norm) = maka_plugin_core::space_web::normalize_space_asset_path(entry_rel)
                && !ui_assets.contains_key(&norm)
            {
                ui_assets.insert(norm, ui_source_bytes);
            }
        }

        let datagram = if capabilities.iter().any(|cap| cap == "datagram") {
            match client
                .open(maka_room_runtime::OpenLane {
                    room: room.to_owned(),
                    member: member.clone(),
                    space: space.clone(),
                    spec: maka_room_runtime::LaneSpec::Datagram,
                })
                .await
            {
                Ok(maka_remote_transport::mux::Lane::Datagram(dg)) => Some(dg),
                Ok(_) => return Err("Expected datagram lane".into()),
                Err(e) => return Err(e.to_string()),
            }
        } else {
            None
        };

        let media = if capabilities.iter().any(|cap| cap == "media") {
            let SpaceClient::Guest(client) = &client else {
                return Err("Room media requires Home authority".into());
            };
            let lane = client
                .media(maka_room_runtime::OpenLane {
                    room: room.to_owned(),
                    member,
                    space,
                    spec: maka_room_runtime::LaneSpec::Media,
                })
                .await
                .map_err(|e| e.to_string())?;
            let (media, port) = maka_room_media::Client::seat()?;
            tokio::spawn(async move {
                if let Err(error) = lane.drive(port).await {
                    log::debug!("Room media lane closed: {error}");
                }
            });
            Some(media)
        } else {
            None
        };
        let (cmd_tx, mut cmd_rx) =
            tokio::sync::mpsc::unbounded_channel::<maka_agent_native::SpaceBridgeCommand>();
        let (reliable_tx, reliable_rx) = tokio::sync::mpsc::unbounded_channel();
        let (datagram_tx, datagram_rx) = if datagram.is_some() {
            let (tx, rx) = maka_agent_native::room_space::datagram_channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        tokio::spawn(async move {
            let dg_task = match (datagram, datagram_tx) {
                (Some(dg), Some(dg_in_tx)) => {
                    let (dg_out_tx, mut dg_out_rx) =
                        maka_agent_native::room_space::datagram_channel();
                    let handle = tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                biased;
                                out = dg_out_rx.recv() => match out {
                                    Some(bytes) => { let _ = dg.send(&bytes); }
                                    None => break,
                                },
                                incoming = dg.recv() => match incoming {
                                    Ok(bytes) => {
                                        if !dg_in_tx.send(bytes.to_vec()) {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                        dg_in_tx.close();
                    });
                    Some((dg_out_tx, handle))
                }
                _ => None,
            };

            loop {
                tokio::select! {
                    biased;
                    cmd = cmd_rx.recv() => match cmd {
                        Some(maka_agent_native::SpaceBridgeCommand::Message(payload)) => {
                            if let Ok(bytes) = serde_json::to_vec(&payload)
                                && send.write_frame(&bytes).await.is_err()
                            {
                                break;
                            }
                        }
                        Some(maka_agent_native::SpaceBridgeCommand::Binary(bytes)) => {
                            if let Some((ref tx, _)) = dg_task {
                                tx.send(bytes);
                            }
                        }
                        None => break,
                    },
                    frame = recv.read_frame(super::plugins::MAX_SPACE_RELIABLE_FRAME_BYTES) => match frame {
                        Ok(Some(raw)) => {
                            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw)
                                && reliable_tx.send(val).is_err()
                            {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            }
            send.reset();
            recv.stop();
            if let Some((tx, handle)) = dg_task {
                tx.close();
                handle.abort();
            }
        });

        Ok(maka_agent_native::RemoteSpaceConnection {
            ui_source,
            content_hash: ui_sha_hex,
            capabilities,
            ui_runtime,
            ui_entry,
            ui_assets,
            is_community,
            tx: maka_agent_native::SpaceBridgeTx { cmd: cmd_tx, media },
            reliable_rx,
            datagram_rx,
        })
    }
}

fn decode_agent_observation(
    mut response: serde_json::Value,
    room_id: String,
    resolved_space: &str,
) -> StdResult<RoomSpaceObserveOutput, String> {
    use serde_json::Value;
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("RoomSpaceObserve rejected by Home")
            .to_owned());
    }
    let dropped_event_count = match response.get("droppedEventCount") {
        None | Some(Value::Null) => None,
        Some(count) => Some(
            count
                .as_u64()
                .ok_or("Invalid RoomSpaceObserve droppedEventCount")?,
        ),
    };
    let events = match response.get_mut("events").map(Value::take) {
        Some(Value::Array(events)) => events,
        _ if dropped_event_count.is_some() => {
            return Err(
                "RoomSpaceObserve events must be an array when droppedEventCount is present".into(),
            );
        }
        _ => Vec::new(),
    };
    Ok(RoomSpaceObserveOutput {
        audience_count: response.get("audienceCount").and_then(Value::as_u64),
        room_id,
        space_id: response
            .get("spaceId")
            .and_then(Value::as_str)
            .unwrap_or(resolved_space)
            .to_owned(),
        seat_id: response
            .get("seatId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        turn: response
            .get("turn")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        view: response["view"].take(),
        legal_actions: match response.get_mut("legalActions").map(Value::take) {
            Some(Value::Array(actions)) => actions,
            _ => Vec::new(),
        },
        events,
        dropped_event_count,
    })
}

impl maka_agent_native::RoomNetwork for GuestRooms {
    fn bind(&self, receiver: RoomReceiver) {
        *self.guest.receiver.write().unwrap() = Some(receiver);
    }
    fn direct_only(&self) -> StdResult<bool, String> {
        Ok(self
            .home()
            .map_err(|e| e.to_string())?
            .effective_room_relays()
            .is_empty())
    }
    fn preview<'a>(&'a self, uri: &'a str) -> BoxFuture<'a, StdResult<RoomInvitePreview, String>> {
        Box::pin(async move { self.preview_invite(uri).await.map_err(|e| e.to_string()) })
    }
    fn watch<'a>(&'a self, id: &'a str) -> BoxStream<'a, StdResult<RoomWatermark, String>> {
        use futures_util::StreamExt as _;
        const LINK_REFRESH: Duration = Duration::from_secs(5);
        let guest = self.clone();
        let membership = id.to_owned();
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let task = AbortOnDropHandle::new(tokio::spawn(async move {
            let client = match guest.connection(&membership).await {
                Ok(client) => client,
                Err(error) => {
                    let _ = tx.send(Err(error.to_string())).await;
                    return;
                }
            };
            let view = match client.subscribe(&membership).await {
                Ok(view) => view,
                Err(error) => {
                    let _ = tx.send(Err(error.to_string())).await;
                    return;
                }
            };
            let conn = client.0;
            let paths = conn.paths_stream().map(|_| ());
            let sample = || selected_room_link(&conn);
            pump_room_watch(view, paths, sample, LINK_REFRESH, tx).await;
        }));
        Box::pin(stream::unfold((rx, task), |(mut rx, task)| async move {
            rx.recv().await.map(|item| (item, (rx, task)))
        }))
    }
    fn request<'a>(
        &'a self,
        id: &'a str,
        request: RoomRequest,
    ) -> BoxFuture<'a, StdResult<RoomProjection, String>> {
        Box::pin(async move {
            let (client, _inflight) = self
                .active_link_in_flight(id)
                .await
                .map_err(|e| e.to_string())?;
            client.request(id, request).await.map_err(|e| e.to_string())
        })
    }
    fn publish<'a>(
        &'a self,
        id: &'a str,
        post: Publication,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, StdResult<String, String>> {
        Box::pin(async move {
            let (client, _inflight) = self
                .active_link_in_flight(id)
                .await
                .map_err(|e| e.to_string())?;
            client
                .publish(id, post, bytes)
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn attachment<'a>(
        &'a self,
        id: &'a str,
        message: &'a str,
        file: &'a str,
    ) -> BoxFuture<'a, StdResult<(String, Vec<u8>), String>> {
        Box::pin(async move {
            let (client, _inflight) = self
                .active_link_in_flight(id)
                .await
                .map_err(|e| e.to_string())?;
            client
                .read_attachment(id, message, file)
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn set_avatar<'a>(
        &'a self,
        id: &'a str,
        agent: bool,
        bytes: Option<Vec<u8>>,
    ) -> BoxFuture<'a, StdResult<Option<String>, String>> {
        Box::pin(async move {
            let (client, _inflight) = self
                .active_link_in_flight(id)
                .await
                .map_err(|e| e.to_string())?;
            client
                .set_avatar(id, agent, bytes)
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn join<'a>(
        &'a self,
        uri: &'a str,
        name: &'a str,
        session: Option<String>,
        agent_display_name: Option<String>,
        source: RoomJoinSource,
    ) -> BoxFuture<'a, StdResult<RoomJoined, String>> {
        Box::pin(async move {
            let invite = RoomInvite::parse(uri, now_ms()).map_err(|e| e.to_string())?;
            if matches!(source, RoomJoinSource::JoinRoom { .. })
                && invite.mode == RoomMode::ChatOnly
                && session.is_some()
            {
                return Err("A chat-only Room invite cannot bind an Agent".into());
            }
            let session_id = room_uri(&invite.home_root_id, &invite.room_id);
            let membership_id = self
                .join_invite(
                    invite,
                    uri,
                    name,
                    session,
                    agent_display_name,
                    matches!(source, RoomJoinSource::JoinRoom { new_agent: true }),
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(RoomJoined {
                session_id,
                membership_id,
            })
        })
    }
    fn leave_committed(&self, id: &str) {
        self.guest.notify_binding(id);
    }
    fn issue<'a>(
        &'a self,
        room: &'a str,
        mode: InviteMode,
        max_uses: u32,
        expires: u64,
    ) -> BoxFuture<'a, StdResult<RoomInviteCreated, String>> {
        Box::pin(async move {
            let home = self.home().map_err(|e| e.to_string())?;
            let relays = home.effective_room_relays();
            let routes = if relays.is_empty() {
                if let Some(shared) = self.guest.direct_listener.get().and_then(Weak::upgrade) {
                    shared
                        .ensure_routes(&home.host)
                        .await
                        .map_err(|e| e.to_string())?
                } else {
                    let (routes, _) = self
                        .guest
                        .direct
                        .get_or_try_init(|| async {
                            let (routes, handle) =
                                home.bind_direct(self.guest.stop.child_token()).await?;
                            Result::Ok((routes, AbortOnDropHandle::new(handle)))
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                    routes.clone()
                }
            } else {
                home.grants
                    .mint_invite_routes(relays, Vec::new(), expires)
                    .await
                    .map_err(|e| e.to_string())?
            };
            let mode = match mode {
                InviteMode::Collaborate => RoomMode::Collaborate,
                InviteMode::ChatOnly => RoomMode::ChatOnly,
            };
            let uri = home
                .issue(
                    room,
                    &maka_remote_pairing::default_host_name(),
                    mode,
                    routes,
                    max_uses,
                    expires,
                )
                .await
                .map_err(|e| e.to_string())?;
            let ticket = RoomInvite::parse(&uri, now_ms()).map_err(|e| e.to_string())?;
            Ok(RoomInviteCreated {
                invite_id: ticket.invite_id,
                uri,
                direct_only: ticket.routes.relays.is_empty(),
            })
        })
    }
    fn core<'a>(
        &'a self,
        id: &'a str,
        request: CoreRequest,
    ) -> BoxFuture<'a, StdResult<maka_agent_facts::room::RoomCore, String>> {
        Box::pin(async move {
            let lock = self.guest.binding_lock(id);
            let _guard = match request {
                CoreRequest::Read => None,
                _ => Some(lock.lock().await),
            };
            let (client, _inflight) = self
                .active_link_in_flight(id)
                .await
                .map_err(|e| e.to_string())?;
            let change = match &request {
                CoreRequest::Read => None,
                CoreRequest::Attach { session_id, .. } => Some(Change::Attach(session_id.clone())),
                CoreRequest::Detach { session_id } => Some(Change::Detach(session_id.clone())),
            };
            let core = client
                .call(Stream::Core {
                    membership_id: id.into(),
                    request,
                })
                .await
                .map_err(|e| e.to_string())?;
            if let Some(change) = change {
                self.guest
                    .update(id, change)
                    .await
                    .map_err(|e| e.to_string())?;
                self.guest.notify_binding(id);
            }
            Ok(core)
        })
    }

    fn update_guest_agent<'a>(
        &'a self,
        id: &'a str,
        local_session_id: Option<String>,
        agent_title: Option<String>,
        at: i64,
    ) -> BoxFuture<'a, StdResult<Option<String>, String>> {
        Box::pin(async move {
            let lock = self.guest.binding_lock(id);
            let guard = lock.lock().await;
            let joined = self
                .joined(id)
                .await
                .map_err(|e| e.to_string())?
                .filter(|room| room.state == JoinedState::Active)
                .ok_or_else(|| "Room not joined".to_owned())?;
            if joined.mode != "collaborate" {
                return Err("Chat-only rooms cannot bind an agent".into());
            }
            let (client, inflight) = self
                .active_link_in_flight(id)
                .await
                .map_err(|e| e.to_string())?;
            let projected = match client
                .request(
                    id,
                    RoomRequest::UpdateAgentBinding {
                        agent_title,
                        agent_session_hint: local_session_id.clone(),
                    },
                )
                .await
            {
                Ok(projected) => {
                    self.guest.clear_pending_intent(id);
                    projected
                }
                Err(error) => {
                    if !error.is::<super::Denied>() {
                        self.guest.set_pending_intent(id, local_session_id.clone());
                        drop(inflight);
                        drop(guard);
                        self.guest.notify_binding(id);
                    }
                    return Err(error.to_string());
                }
            };
            let resolved_agent = if local_session_id.is_some() {
                let agent_key = format!("guest_agent_{id}");
                let name = projected
                    .members
                    .iter()
                    .find(|m| m.id == agent_key)
                    .map(|m| m.name.clone())
                    .ok_or_else(|| {
                        "Updated agent membership missing from Room projection".to_owned()
                    })?;
                Some(name)
            } else {
                None
            };
            self.guest
                .data
                .write(Update {
                    membership_id: id.to_owned(),
                    change: Change::LocalSession(local_session_id),
                    at,
                })
                .await
                .map_err(|e| e.to_string())?;
            self.guest.notify_binding(id);
            Ok(resolved_agent)
        })
    }

    fn sync_unbound_guest_agent<'a>(
        &'a self,
        id: &'a str,
        at: i64,
    ) -> BoxFuture<'a, StdResult<(), String>> {
        Box::pin(async move {
            let lock = self.guest.binding_lock(id);
            let guard = lock.lock().await;
            let Some(joined) = self
                .joined(id)
                .await
                .map_err(|e| e.to_string())?
                .filter(|room| room.state == JoinedState::Active && room.mode == "collaborate")
            else {
                return Ok(());
            };
            if joined.local_session_id.is_some()
                || matches!(self.guest.pending_intent(id), Some(Some(_)))
            {
                return Ok(());
            }
            let (client, inflight) = match self.active_link_in_flight(id).await {
                Ok(pair) => pair,
                Err(error) => {
                    self.guest.set_pending_intent(id, None);
                    drop(guard);
                    self.guest.notify_binding(id);
                    return Err(error.to_string());
                }
            };
            match client
                .request(
                    id,
                    RoomRequest::UpdateAgentBinding {
                        agent_title: None,
                        agent_session_hint: None,
                    },
                )
                .await
            {
                Ok(_) => {
                    self.guest.clear_pending_intent(id);
                    self.guest
                        .data
                        .write(Update {
                            membership_id: id.to_owned(),
                            change: Change::LocalSession(None),
                            at,
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                    drop(inflight);
                    drop(guard);
                    self.guest.notify_binding(id);
                    Ok(())
                }
                Err(error) => {
                    if !error.is::<super::Denied>() {
                        self.guest.set_pending_intent(id, None);
                        drop(inflight);
                        drop(guard);
                        self.guest.notify_binding(id);
                    }
                    Err(error.to_string())
                }
            }
        })
    }

    fn delegated_space_connect<'a>(
        &'a self,
        room: &'a str,
        space_id: &'a str,
    ) -> BoxFuture<'a, StdResult<maka_agent_native::RemoteSpaceConnection, String>> {
        Box::pin(async move {
            let home = self.home().map_err(|e| e.to_string())?;
            SpaceClient::Local(home)
                .connect(room, "home", space_id)
                .await
        })
    }

    fn space_connect<'a>(
        &'a self,
        id: &'a str,
        space_id: &'a str,
    ) -> BoxFuture<'a, StdResult<maka_agent_native::RemoteSpaceConnection, String>> {
        Box::pin(async move {
            let joined = self
                .joined(id)
                .await
                .map_err(|e| e.to_string())?
                .filter(|room| room.state == JoinedState::Active)
                .ok_or_else(|| "Room not joined".to_owned())?;
            let client = self.plugins(id).await.map_err(|e| e.to_string())?;
            SpaceClient::Guest(client)
                .connect(&joined.room_id, id, space_id)
                .await
        })
    }

    fn space_observe<'a>(
        &'a self,
        target: NetworkSeat,
        caller_session: &'a str,
    ) -> BoxFuture<'a, StdResult<RoomSpaceObserveOutput, String>> {
        Box::pin(async move {
            let (id, resolved_space, reliable) = self
                .agent_lane(target, caller_session)
                .await
                .map_err(|e| e.to_string())?;
            let (mut send, mut recv) = reliable.into_split();
            let _ = recv
                .read_frame(super::plugins::MAX_SPACE_RELIABLE_FRAME_BYTES)
                .await
                .map_err(|e| e.to_string())?;
            let req = serde_json::json!({
                "type": "agent_observe",
                "sessionId": caller_session,
            });
            send.write_frame(&serde_json::to_vec(&req).map_err(|e| e.to_string())?)
                .await
                .map_err(|e| e.to_string())?;
            loop {
                let Some(raw) = recv
                    .read_frame(super::plugins::MAX_SPACE_RELIABLE_FRAME_BYTES)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    return Err("Home closed space lane during observe".into());
                };
                let val: serde_json::Value =
                    serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
                if val.get("type").and_then(serde_json::Value::as_str)
                    != Some("agent_observe_result")
                {
                    continue;
                }
                return decode_agent_observation(val, id, &resolved_space);
            }
        })
    }

    fn space_act<'a>(
        &'a self,
        target: NetworkSeat,
        caller_session: &'a str,
        action: &'a str,
        params: serde_json::Value,
        turn: Option<&'a str>,
    ) -> BoxFuture<'a, StdResult<maka_agent_api::contract::RoomSpaceActOutput, String>> {
        Box::pin(async move {
            let (id, resolved_space, reliable) = self
                .agent_lane(target, caller_session)
                .await
                .map_err(|e| e.to_string())?;
            let (mut send, mut recv) = reliable.into_split();
            let _ = recv
                .read_frame(super::plugins::MAX_SPACE_RELIABLE_FRAME_BYTES)
                .await
                .map_err(|e| e.to_string())?;
            let req = serde_json::json!({
                "type": "agent_act",
                "sessionId": caller_session,
                "action": action,
                "params": params,
                "turn": turn,
            });
            send.write_frame(&serde_json::to_vec(&req).map_err(|e| e.to_string())?)
                .await
                .map_err(|e| e.to_string())?;
            loop {
                let Some(raw) = recv
                    .read_frame(super::plugins::MAX_SPACE_RELIABLE_FRAME_BYTES)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    return Err("Home closed space lane during act".into());
                };
                let val: serde_json::Value =
                    serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
                if val.get("type").and_then(serde_json::Value::as_str) != Some("agent_act_result") {
                    continue;
                }
                return Ok(maka_agent_api::contract::RoomSpaceActOutput {
                    ok: val
                        .get("ok")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    room_id: id.to_owned(),
                    space_id: val
                        .get("spaceId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&resolved_space)
                        .to_owned(),
                    result: val.get("result").cloned(),
                    error: val
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    code: val
                        .get("code")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    turn: val
                        .get("turn")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    view: val.get("view").cloned(),
                    legal_actions: val
                        .get("legalActions")
                        .and_then(serde_json::Value::as_array)
                        .cloned(),
                });
            }
        })
    }
}

fn resolve_bootstrap_refreshed_routes(
    membership_id: &str,
    local_pub: &DevicePublicKey,
    invite_routes: &RoomRoutes,
    current_routes: Option<&RoomRoutes>,
    pending_routes: RoomRoutes,
    refreshed: Option<RoomRoutes>,
) -> Result<RoomRoutes> {
    match refreshed {
        Some(routes) if !routes.relays.is_empty() => {
            // Only runs after bootstrap_ep connected to and verified home.peer_id over
            // invite_routes: allow explicit loopback invites to migrate away from a prior
            // LAN/remote route, while still rejecting loopback responses to remote invites.
            if invite_routes.would_downgrade_to_loopback(&routes) {
                log::warn!(
                    "Ignoring loopback-only refreshed routes for remote room membership {membership_id}"
                );
                if let Some(cur) = current_routes.filter(|cur| !cur.is_loopback_only()) {
                    Ok(cur.clone())
                } else if invite_routes.has_grants() {
                    Err("Room host returned loopback-only routes for an authenticated relay".into())
                } else {
                    Ok(pending_routes)
                }
            } else {
                routes.validate_member(local_pub)?;
                Ok(routes)
            }
        }
        _ => Ok(pending_routes),
    }
}

fn resolve_redeem_routes_json(
    membership_id: &str,
    local_pub: &DevicePublicKey,
    invite_routes: &RoomRoutes,
    existing_link_routes: Option<&RoomRoutes>,
    response_routes: Option<RoomRoutes>,
) -> Result<Option<String>> {
    match response_routes {
        Some(routes) => {
            let downgrades_invite = invite_routes.would_downgrade_to_loopback(&routes);
            let downgrades_existing =
                existing_link_routes.is_some_and(|cur| cur.would_downgrade_to_loopback(&routes));
            if downgrades_invite || downgrades_existing {
                log::warn!(
                    "Ignoring loopback-only member routes from redeem for remote room membership {membership_id}"
                );
                if let Some(cur) = existing_link_routes.filter(|cur| !cur.is_loopback_only()) {
                    Ok(Some(serde_json::to_string(cur)?))
                } else if invite_routes.has_grants() {
                    Err("Room host returned loopback-only routes for an authenticated relay".into())
                } else {
                    Ok(None)
                }
            } else {
                routes.validate_member(local_pub)?;
                Ok(Some(serde_json::to_string(&routes)?))
            }
        }
        None => Ok(None),
    }
}

async fn handle_incoming_member_routes<IO, F, Fut>(
    membership_id: &str,
    link_routes: &RoomRoutes,
    local_peer: &DevicePublicKey,
    next_routes: &RoomRoutes,
    events: &mut Events<IO>,
    persist: F,
) -> Result<bool>
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<String>>>,
{
    next_routes.validate_member(local_peer)?;
    if link_routes.would_downgrade_to_loopback(next_routes) {
        log::warn!(
            "Ignoring loopback-only route update for remote room membership {membership_id}"
        );
        events.ack().await?;
        return Ok(false);
    }
    persist(serde_json::to_string(next_routes)?).await?;
    events.ack().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::io::AsyncWriteExt as _;

    #[test]
    fn agent_observation_distinguishes_unknown_overflow_from_zero_and_invalid_frames() {
        use serde_json::{Value, json};

        let decode = |response| decode_agent_observation(response, "room".into(), "space");
        let mut frame = json!({
            "ok": true, "seatId": "player", "turn": "t1", "legalActions": [{"action":"bet"}],
            "view": {"droppedEventCount": 99},
            "events": [{"kind":"bet","payload":{"droppedEventCount": 42}}]
        });
        for count in [
            None,
            Some(Value::Null),
            Some(json!(0)),
            Some(json!(16)),
            Some(json!(u64::MAX)),
        ] {
            if let Some(value) = &count {
                frame["droppedEventCount"] = value.clone();
            }
            let observed = decode(frame.clone()).unwrap();
            assert_eq!(observed.space_id, "space");
            assert_eq!(
                observed.dropped_event_count,
                count.as_ref().and_then(Value::as_u64)
            );
            let wire = serde_json::to_value(observed).unwrap();
            assert_eq!(
                wire.get("droppedEventCount"),
                count.as_ref().filter(|v| !v.is_null())
            );
            for field in ["view", "legalActions", "events", "seatId", "turn"] {
                assert_eq!(wire[field], frame[field]);
            }
        }
        for invalid in [
            json!(-1),
            json!(1.5),
            json!("1"),
            json!(false),
            serde_json::from_str("18446744073709551616").unwrap(),
        ] {
            frame["droppedEventCount"] = invalid;
            assert!(decode(frame.clone()).is_err());
        }
        for invalid in [
            json!({"ok":true, "droppedEventCount":0}),
            json!({"ok":true, "droppedEventCount":1, "events":null}),
            json!({"ok":true, "droppedEventCount":1, "events":{}}),
        ] {
            assert!(decode(invalid).is_err());
        }
        assert_eq!(
            decode(json!({"ok":false, "error":"Seat is not joined"})).unwrap_err(),
            "Seat is not joined"
        );
    }

    #[tokio::test]
    async fn watch_stream_preserves_fragmented_frames_across_link_ticks_and_clears_link() {
        let (mut writer, reader) = tokio::io::duplex(64);
        let view = View::from_reader(
            reader,
            Some(Watermark {
                through: 1,
                revision: 1,
            }),
        );
        let (path_tx, path_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        path_tx.send(()).unwrap();
        let paths = stream::unfold(path_rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });

        let rtt = Arc::new(AtomicU64::new(40));
        let rtt_reader = rtt.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let pump = tokio::spawn(pump_room_watch(
            view,
            paths,
            move || match rtt_reader.load(Ordering::Relaxed) {
                0 => None,
                ms if ms <= 10 => Some(RoomLink {
                    kind: RoomLinkKind::Direct,
                    rtt_ms: ms,
                }),
                ms => Some(RoomLink {
                    kind: RoomLinkKind::Relay,
                    rtt_ms: ms,
                }),
            },
            Duration::from_millis(5),
            tx,
        ));

        let initial = rx.recv().await.unwrap().unwrap();
        assert_eq!(initial.through, 1);
        assert_eq!(
            initial.link,
            Some(RoomLink {
                kind: RoomLinkKind::Relay,
                rtt_ms: 40
            })
        );

        // Dribble a complete Room frame byte-by-byte across multiple 5ms link ticks and a
        // Relay -> Direct path flip to prove the pinned frame reader is never cancelled mid-frame.
        let payload = serde_json::to_vec(&Watermark {
            through: 2,
            revision: 3,
        })
        .unwrap();
        let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(&payload);
        let mid = frame.len() / 2;
        writer.write_all(&frame[..mid]).await.unwrap();
        writer.flush().await.unwrap();

        rtt.store(8, Ordering::Relaxed);
        path_tx.send(()).unwrap();
        let flipped = rx.recv().await.unwrap().unwrap();
        assert_eq!(flipped.through, 1);
        assert_eq!(
            flipped.link,
            Some(RoomLink {
                kind: RoomLinkKind::Direct,
                rtt_ms: 8
            })
        );

        // Let several ticks pass while the second half of the frame is still pending.
        tokio::time::sleep(Duration::from_millis(25)).await;
        writer.write_all(&frame[mid..]).await.unwrap();
        writer.flush().await.unwrap();

        let next = rx.recv().await.unwrap().unwrap();
        assert_eq!(next.through, 2);
        assert_eq!(next.revision, 3);
        assert_eq!(
            next.link,
            Some(RoomLink {
                kind: RoomLinkKind::Direct,
                rtt_ms: 8
            })
        );

        // Clearing the selected path + closing paths_stream emits link = None cleanly.
        rtt.store(0, Ordering::Relaxed);
        drop(path_tx);
        let cleared = rx.recv().await.unwrap().unwrap();
        assert_eq!(cleared.through, 2);
        assert_eq!(cleared.link, None);

        drop(writer);
        let _ = rx.recv().await;
        pump.await.unwrap();
    }

    #[test]
    fn classify_bindable_agent_propagates_storage_errors_and_only_maps_not_found() {
        assert!(classify_bindable_agent(Ok("Private Title".into())).unwrap());
        assert!(
            !classify_bindable_agent(Err(maka_event_log::StoreError::SessionNotFound)).unwrap()
        );
        assert!(classify_bindable_agent(Err(maka_event_log::StoreError::WriterBusy)).is_err());
    }

    #[test]
    fn public_recovery_title_never_uses_local_session_title() {
        assert_eq!(public_recovery_title(Some("Public Bot")), "Public Bot");
        assert_eq!(public_recovery_title(Some("  ")), "Agent");
        assert_eq!(public_recovery_title(None), "Agent");
    }

    fn routes_with(url: &str, grant: Option<String>) -> RoomRoutes {
        RoomRoutes {
            relays: vec![maka_remote_pairing::room_invite::RoomRelayRoute {
                endpoint: RelayEndpoint {
                    url: url.to_owned(),
                    quic_port: None,
                    cert_sha256: None,
                },
                relay_grant: grant,
            }],
            direct_addrs: vec![],
        }
    }

    #[tokio::test]
    async fn incoming_loopback_route_update_is_acked_and_ignored_for_remote_link() {
        let local_peer = DeviceIdentity::generate().unwrap().public_key();
        let remote_routes = routes_with("https://relay.example.com/", None);
        let loopback_routes = routes_with("http://127.0.0.1:3340/", None);

        let (mut host_io, guest_io) = tokio::io::duplex(256);
        let mut events = Events::from_io(guest_io, true);

        let persisted = Arc::new(Mutex::new(Vec::<String>::new()));
        let persisted_writer = persisted.clone();
        let recv_task = tokio::spawn(async move {
            let event = events.next().await.unwrap();
            let RoomMemberEvent::Routes(next_routes) = event else {
                panic!("expected Routes event");
            };
            handle_incoming_member_routes(
                "m-remote",
                &remote_routes,
                &local_peer,
                &next_routes,
                &mut events,
                move |json| {
                    persisted_writer.lock().unwrap().push(json);
                    async { Ok(None) }
                },
            )
            .await
            .unwrap()
        });

        room_send(&mut host_io, &RoomMemberEvent::Routes(loopback_routes))
            .await
            .unwrap();
        let () = room_recv_limited(&mut host_io, 16).await.unwrap();
        let applied = recv_task.await.unwrap();
        assert!(!applied);
        assert!(persisted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn incoming_loopback_route_update_applies_for_local_loopback_link() {
        let local_peer = DeviceIdentity::generate().unwrap().public_key();
        let local_routes = routes_with("http://127.0.0.1:3340/", None);
        let next_local_routes = routes_with("https://127.0.0.1:4443/", None);

        let (mut host_io, guest_io) = tokio::io::duplex(256);
        let mut events = Events::from_io(guest_io, true);

        let persisted = Arc::new(Mutex::new(Vec::<String>::new()));
        let persisted_writer = persisted.clone();
        let recv_task = tokio::spawn(async move {
            let event = events.next().await.unwrap();
            let RoomMemberEvent::Routes(next_routes) = event else {
                panic!("expected Routes event");
            };
            handle_incoming_member_routes(
                "m-local",
                &local_routes,
                &local_peer,
                &next_routes,
                &mut events,
                move |json| {
                    persisted_writer.lock().unwrap().push(json);
                    async { Ok(None) }
                },
            )
            .await
            .unwrap()
        });

        room_send(
            &mut host_io,
            &RoomMemberEvent::Routes(next_local_routes.clone()),
        )
        .await
        .unwrap();
        let () = room_recv_limited(&mut host_io, 16).await.unwrap();
        let applied = recv_task.await.unwrap();
        assert!(applied);
        assert_eq!(
            persisted.lock().unwrap().as_slice(),
            &[serde_json::to_string(&next_local_routes).unwrap()]
        );
    }

    #[test]
    fn bootstrap_and_redeem_guards_preserve_non_loopback_grants_on_loopback_response() {
        let secret = maka_remote_pairing::RelaySecret::new("test-secret-0123456789abcdef").unwrap();
        let local_peer = DeviceIdentity::generate().unwrap().public_key();
        let exp = now_ms() / 1000 + 3600;
        let invite_grant = secret
            .mint_grant(maka_remote_pairing::RelayGrantScope::RoomInvite, None, exp)
            .unwrap();
        let member_grant = secret
            .mint_grant(
                maka_remote_pairing::RelayGrantScope::RoomMember,
                Some(local_peer),
                exp,
            )
            .unwrap();

        let auth_invite = routes_with("https://relay.example.com/", Some(invite_grant));
        let valid_member = routes_with("https://relay.example.com/", Some(member_grant));
        let loopback = routes_with("http://127.0.0.1:3340/", None);

        // Bootstrap refresh with valid existing remote member grants must preserve them,
        // never clobbering with grant-less pending_routes.
        let kept = resolve_bootstrap_refreshed_routes(
            "m-1",
            &local_peer,
            &auth_invite,
            Some(&valid_member),
            auth_invite.stripped_grants(),
            Some(loopback.clone()),
        )
        .unwrap();
        assert_eq!(kept, valid_member);

        // Bootstrap refresh for an authenticated invite when existing routes were already
        // loopback must fail rather than persisting unusable stripped-grant pending_routes.
        assert!(
            resolve_bootstrap_refreshed_routes(
                "m-2",
                &local_peer,
                &auth_invite,
                Some(&loopback),
                auth_invite.stripped_grants(),
                Some(loopback.clone()),
            )
            .is_err()
        );

        // Sibling redeem over an existing remote link must preserve existing_link_routes
        // instead of overwriting sibling memberships with loopback or stripped grants.
        let redeem_json = resolve_redeem_routes_json(
            "m-3",
            &local_peer,
            &auth_invite,
            Some(&valid_member),
            Some(loopback),
        )
        .unwrap();
        assert_eq!(
            redeem_json.as_deref(),
            Some(serde_json::to_string(&valid_member).unwrap().as_str())
        );
    }

    #[test]
    fn bootstrap_refresh_allows_explicit_loopback_invite_migration_from_lan_route() {
        let secret = maka_remote_pairing::RelaySecret::new("test-secret-0123456789abcdef").unwrap();
        let local_peer = DeviceIdentity::generate().unwrap().public_key();
        let exp = now_ms() / 1000 + 3600;
        let lan_member_grant = secret
            .mint_grant(
                maka_remote_pairing::RelayGrantScope::RoomMember,
                Some(local_peer),
                exp,
            )
            .unwrap();
        let loopback_invite_grant = secret
            .mint_grant(maka_remote_pairing::RelayGrantScope::RoomInvite, None, exp)
            .unwrap();
        let loopback_member_grant = secret
            .mint_grant(
                maka_remote_pairing::RelayGrantScope::RoomMember,
                Some(local_peer),
                exp,
            )
            .unwrap();

        let lan_current = routes_with("http://192.168.1.50:3340/", Some(lan_member_grant));
        let loopback_invite = routes_with("http://127.0.0.1:3340/", Some(loopback_invite_grant));
        let loopback_member = routes_with("http://127.0.0.1:3340/", Some(loopback_member_grant));

        // When the user explicitly provides a loopback invite and bootstrap dial already
        // connected to and verified the target Home, migration from LAN -> loopback succeeds.
        let migrated = resolve_bootstrap_refreshed_routes(
            "m-lan-to-loopback",
            &local_peer,
            &loopback_invite,
            Some(&lan_current),
            loopback_invite.stripped_grants(),
            Some(loopback_member.clone()),
        )
        .unwrap();
        assert_eq!(migrated, loopback_member);
    }

    #[test]
    fn initial_redeem_rejects_loopback_routes_for_authenticated_invite() {
        let secret = maka_remote_pairing::RelaySecret::new("test-secret-0123456789abcdef").unwrap();
        let local_peer = DeviceIdentity::generate().unwrap().public_key();
        let exp = now_ms() / 1000 + 3600;
        let invite_grant = secret
            .mint_grant(maka_remote_pairing::RelayGrantScope::RoomInvite, None, exp)
            .unwrap();
        let member_grant = secret
            .mint_grant(
                maka_remote_pairing::RelayGrantScope::RoomMember,
                Some(local_peer),
                exp,
            )
            .unwrap();

        let auth_invite = routes_with("https://relay.example.com/", Some(invite_grant));
        let open_remote_invite = routes_with("https://relay.example.com/", None);
        let loopback_invite = routes_with("http://127.0.0.1:3340/", None);
        let loopback_member = routes_with("http://127.0.0.1:3340/", Some(member_grant));
        let loopback_plain = routes_with("http://127.0.0.1:3340/", None);

        // First-time join over an authenticated relay (existing_link_routes = None) must fail
        // rather than returning Ok(None) and activating grant-less pending_routes via COALESCE.
        assert!(
            resolve_redeem_routes_json(
                "m-initial-auth",
                &local_peer,
                &auth_invite,
                None,
                Some(loopback_plain.clone()),
            )
            .is_err()
        );

        // First-time join over an open (grant-less) remote relay may still fall back to None
        // so Change::Activate keeps the reachable open pending_routes.
        assert_eq!(
            resolve_redeem_routes_json(
                "m-initial-open",
                &local_peer,
                &open_remote_invite,
                None,
                Some(loopback_plain),
            )
            .unwrap(),
            None
        );

        // First-time join using an explicit loopback invite accepts validated loopback member routes.
        assert_eq!(
            resolve_redeem_routes_json(
                "m-initial-loopback",
                &local_peer,
                &loopback_invite,
                None,
                Some(loopback_member.clone()),
            )
            .unwrap()
            .as_deref(),
            Some(serde_json::to_string(&loopback_member).unwrap().as_str())
        );
    }

    async fn open_guest_test_root(
        base: &std::path::Path,
    ) -> (Arc<maka_event_log::RootStore>, DataWriter, RunOwner) {
        let ns = maka_event_log::root::RootNamespaces {
            ownership: base.join("owners"),
            control: base.join("control"),
        };
        let owner =
            Arc::new(maka_event_log::root::RootOwner::create(&base.join("root"), &ns).unwrap());
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            maka_event_log::RootStore::open(owner, &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let run_owner: RunOwner = serde_json::from_value(serde_json::json!({
            "deployment": uuid::Uuid::new_v4(),
            "namespace": [uuid::Uuid::new_v4()],
        }))
        .unwrap();
        (root, data, run_owner)
    }

    async fn create_guest_test_session(
        root: &maka_event_log::RootStore,
        id: &str,
        title: &str,
        now: u64,
    ) {
        root.create_session(
            id,
            id,
            &serde_json::json!({ "title": title, "labels": [] }),
            now,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn sync_unbound_guest_agent_respects_binding_lock_and_preserves_rebound_agent() {
        use maka_agent_native::RoomNetwork as _;

        let dir = tempfile::tempdir().unwrap();
        let (root, data, _owner) = open_guest_test_root(dir.path()).await;
        create_guest_test_session(&root, "s_agent_b", "Agent B", 10).await;

        let join = data
            .write(BeginJoin {
                home: Home {
                    peer_id: "peer_home".into(),
                    root_id: "root_home".into(),
                },
                invite_id: "inv_rebind".into(),
                room_id: "room_rebind".into(),
                room_title: "Rebind Room".into(),
                home_name: "Host".into(),
                mode: "collaborate".into(),
                routes_json: r#"{"relays":[]}"#.into(),
                local_session_id: None,
                human_display_name: "Alice".into(),
                at: 100,
            })
            .await
            .unwrap();
        data.write(Update {
            membership_id: "m_rebind".into(),
            change: Change::Activate {
                new_agent: false,
                join_id: join.join_id,
                routes_json: None,
            },
            at: 101,
        })
        .await
        .unwrap();

        let guest_rooms = GuestRooms::new(data.clone(), dir.path().join("guest"));

        // 1. Hold binding_lock while delayed cleanup runs; rebind to Agent B before releasing lock.
        let lock = guest_rooms.guest.binding_lock("m_rebind");
        let guard = lock.lock().await;
        let rooms_for_task = guest_rooms.clone();
        let cleanup = tokio::spawn(async move {
            rooms_for_task
                .sync_unbound_guest_agent("m_rebind", 200)
                .await
        });
        tokio::task::yield_now().await;
        data.write(Update {
            membership_id: "m_rebind".into(),
            change: Change::LocalSession(Some("s_agent_b".into())),
            at: 150,
        })
        .await
        .unwrap();
        drop(guard);

        cleanup
            .await
            .unwrap()
            .expect("delayed cleanup must become a no-op once rebound under binding_lock");
        assert_eq!(
            data.query(Joined("m_rebind".into()))
                .await
                .unwrap()
                .unwrap()
                .local_session_id
                .as_deref(),
            Some("s_agent_b")
        );
        assert_eq!(guest_rooms.guest.pending_intent("m_rebind"), None);

        // 2. Offline rebind (local_session_id still None, pending_intent = Some(Some(B))) must
        // also be preserved and never overwritten with Some(None).
        data.write(Update {
            membership_id: "m_rebind".into(),
            change: Change::LocalSession(None),
            at: 160,
        })
        .await
        .unwrap();
        guest_rooms
            .guest
            .set_pending_intent("m_rebind", Some("s_agent_b".into()));
        guest_rooms
            .sync_unbound_guest_agent("m_rebind", 210)
            .await
            .expect("delayed cleanup must not clobber pending offline rebind");
        assert_eq!(
            guest_rooms.guest.pending_intent("m_rebind"),
            Some(Some("s_agent_b".into()))
        );

        // 3. When truly still unbound and offline, delayed cleanup records pending_intent(None)
        // and notifies binding watchers so mounted UI refreshes immediately.
        guest_rooms.guest.clear_pending_intent("m_rebind");
        let mut binding_watch = guest_rooms.guest.subscribe_binding("m_rebind");
        binding_watch.borrow_and_update();
        assert!(
            guest_rooms
                .sync_unbound_guest_agent("m_rebind", 220)
                .await
                .is_err(),
            "offline unbind without a live link returns an error after recording intent"
        );
        assert_eq!(guest_rooms.guest.pending_intent("m_rebind"), Some(None));
        assert!(
            binding_watch.has_changed().unwrap(),
            "offline unbind must still notify local binding watchers"
        );
    }

    #[tokio::test]
    async fn reconcile_attached_bindings_detaches_offline_deleted_non_default_actor() {
        use maka_agent_state::room::{
            RoomStore,
            guest::detach_removed_local_session_in_tx,
            invite::{Invite, Redemption},
        };
        use maka_event_log::{
            StoreError,
            writeback::{Notification, Prepared, Statement},
        };

        let home_dir = tempfile::tempdir().unwrap();
        let (home_root, home_data, home_owner) = open_guest_test_root(home_dir.path()).await;
        let home_rooms = RoomStore::new(home_data.clone(), home_owner);
        create_guest_test_session(&home_root, "room_home", "Home Room", 10).await;
        home_data
            .write(home_rooms.create_statement("room_home".into()))
            .await
            .unwrap();
        let hash = [9u8; 32];
        home_rooms
            .issue_invite(Invite {
                id: "inv_attach".into(),
                room: "room_home".into(),
                hash,
                label: "Guest".into(),
                mode: "collaborate".into(),
                max_uses: 2,
                expires_at: u64::MAX / 2,
            })
            .await
            .unwrap();
        let membership_id = home_rooms
            .redeem(
                "inv_attach".into(),
                hash,
                Redemption {
                    peer: "peer_guest".into(),
                    join_id: "join_attach".into(),
                    name: "Alice".into(),
                    agent: None,
                },
            )
            .await
            .unwrap();

        home_rooms
            .guest_core(
                "peer_guest",
                &membership_id,
                CoreRequest::Attach {
                    session_id: "s_deleted".into(),
                    title: "Deleted Seat".into(),
                },
            )
            .await
            .unwrap();
        home_rooms
            .guest_core(
                "peer_guest",
                &membership_id,
                CoreRequest::Attach {
                    session_id: "s_keep".into(),
                    title: "Kept Seat".into(),
                },
            )
            .await
            .unwrap();

        let guest_dir = tempfile::tempdir().unwrap();
        let (guest_root, guest_data, _guest_owner) = open_guest_test_root(guest_dir.path()).await;
        create_guest_test_session(&guest_root, "s_deleted", "Deleted Seat", 10).await;
        create_guest_test_session(&guest_root, "s_keep", "Kept Seat", 11).await;
        let join = guest_data
            .write(BeginJoin {
                home: Home {
                    peer_id: "peer_home".into(),
                    root_id: "root_home".into(),
                },
                invite_id: "inv_attach".into(),
                room_id: "room_home".into(),
                room_title: "Home Room".into(),
                home_name: "Host".into(),
                mode: "collaborate".into(),
                routes_json: r#"{"relays":[]}"#.into(),
                local_session_id: None,
                human_display_name: "Alice".into(),
                at: 100,
            })
            .await
            .unwrap();
        guest_data
            .write(Update {
                membership_id: membership_id.clone(),
                change: Change::Activate {
                    new_agent: false,
                    join_id: join.join_id,
                    routes_json: None,
                },
                at: 101,
            })
            .await
            .unwrap();
        guest_data
            .write(Update {
                membership_id: membership_id.clone(),
                change: Change::Attach("s_deleted".into()),
                at: 102,
            })
            .await
            .unwrap();
        guest_data
            .write(Update {
                membership_id: membership_id.clone(),
                change: Change::Attach("s_keep".into()),
                at: 103,
            })
            .await
            .unwrap();

        // Simulate deleting s_deleted locally while Home is offline: local actor row is removed,
        // while Home still retains both s_deleted and s_keep in agent_room_actors.
        struct OfflineDetach(String);
        impl Statement for OfflineDetach {
            type Value = ();
            type Output = ();
            fn execute(&self, db: &rusqlite::Connection) -> StdResult<Prepared<()>, StoreError> {
                let (changed, _) = detach_removed_local_session_in_tx(db, &self.0, 200)?;
                Ok(Prepared {
                    value: (),
                    changed,
                    notification: Notification::METADATA,
                })
            }
            fn committed(_v: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        guest_data
            .write(OfflineDetach("s_deleted".into()))
            .await
            .unwrap();

        let home_before = home_rooms
            .self_agent("peer_guest", &membership_id)
            .await
            .unwrap()
            .expect("collaborate membership reports self_agent");
        assert_eq!(
            home_before.attached_session_hints,
            vec!["s_deleted".to_owned(), "s_keep".to_owned()]
        );

        let guest_rooms = GuestRooms::new(guest_data.clone(), guest_dir.path().join("guest"));
        guest_rooms
            .guest
            .reconcile_attached_bindings_with(
                &membership_id,
                &home_before.attached_session_hints,
                |session_id| {
                    let home_rooms = home_rooms.clone();
                    let membership_id = membership_id.clone();
                    async move {
                        home_rooms
                            .guest_core(
                                "peer_guest",
                                &membership_id,
                                CoreRequest::Detach { session_id },
                            )
                            .await
                            .map(|_| ())
                            .map_err(Into::into)
                    }
                },
            )
            .await
            .unwrap();

        let home_after = home_rooms
            .self_agent("peer_guest", &membership_id)
            .await
            .unwrap()
            .expect("collaborate membership still active");
        assert_eq!(
            home_after.attached_session_hints,
            vec!["s_keep".to_owned()],
            "reconnect reconciliation must detach offline-deleted non-default actor while keeping active ones"
        );
    }
}
