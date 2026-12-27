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

use super::RoomHome;
use futures_util::future::BoxFuture;
use maka_agent_native::room_space::{RoomSpaceHub, SeatJoinId, SpaceSeatDescriptor};
use maka_agent_state::room::{RoomStore, core::AgentTarget};
use maka_remote_transport::{
    Result, RoomConnection,
    mux::{Lane, Offer, RoomMux},
};
use maka_room_runtime::{
    AuthorityPlacement, Direction, LaneSpec, OpenLane, PackageRef, Principal, SpaceBinding,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Cursor, ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use tokio::{fs::File, io::AsyncWriteExt};

pub(super) const MAX_SPACE_RELIABLE_FRAME_BYTES: usize = 4 * 1024 * 1024;

pub trait SpacePlugin: Send + Sync {
    fn accepts(&self, spec: LaneSpec) -> bool;
    fn client_asset(&self, sha256: &[u8; 32]) -> Option<PathBuf>;
    fn serve_delegated<'a>(
        &'a self,
        open: OpenLane,
        _seat: maka_room_runtime::SeatId,
        lane: &'a mut Lane,
    ) -> BoxFuture<'a, Result<()>> {
        self.serve(open, lane)
    }
    fn serve<'a>(&'a self, open: OpenLane, lane: &'a mut Lane) -> BoxFuture<'a, Result<()>>;
}

pub(super) type Plugins = Arc<RwLock<HashMap<(PackageRef, String), Arc<dyn SpacePlugin>>>>;

async fn serve_hub_space(
    hub: Arc<RoomSpaceHub>,
    rooms: RoomStore,
    peer: String,
    open: OpenLane,
    plugin_ref: (PackageRef, String),
    mut lease: maka_agent_state::room::core::LaneLease,
    offer: Offer,
) -> Result<()> {
    let (package, entry) = plugin_ref;
    if let LaneSpec::Bulk { sha256 } = open.spec {
        let Some(bytes) = hub.client_asset(package.as_str(), &entry, &sha256).await else {
            return offer.deny().await;
        };
        let mut cursor = Cursor::new(bytes);
        return tokio::select! {
            biased;
            result = lease.revoked() => Ok(result?),
            result = offer.send_bulk(&mut cursor) => result,
        };
    }

    let core = rooms.core(&open.room).await?;
    let Some(binding) = core
        .layout
        .spaces
        .iter()
        .find(|space| space.id == open.space)
        .cloned()
    else {
        return offer.deny().await;
    };

    let Ok(instance) = hub
        .ensure_instance_monitored(&open.room, &binding, Some(rooms.clone()))
        .await
    else {
        return offer.deny().await;
    };

    if open.spec == LaneSpec::Media {
        let (Some(media), None) = (&instance.media, &offer.agent_session) else {
            return offer.deny().await;
        };
        let seat = media.seat(open.member.as_str().to_owned());
        return tokio::select! {
            biased;
            revoked = lease.revoked() => Ok(revoked?),
            _ = instance.retired() => Ok(()),
            result = offer.serve_media(seat) => result,
        };
    }

    let display_name = core
        .actors
        .iter()
        .find(|actor| actor.principal.member.as_str() == open.member.as_str())
        .map(|actor| actor.name.clone())
        .unwrap_or_else(|| open.member.as_str().to_owned());
    let human_seat = SpaceSeatDescriptor {
        seat_id: format!("guest:{}", open.member.as_str()),
        actor_id: open.member.as_str().to_owned(),
        member_id: open.member.as_str().to_owned(),
        display_name,
        kind: "human".into(),
    };

    match open.spec {
        LaneSpec::Reliable {
            direction: Direction::Duplex,
        } => {
            let lane = offer.accept().await?;
            let Lane::Reliable(reliable) = lane else {
                return Err("expected reliable lane".into());
            };
            let (mut send, mut recv) = reliable.into_split();
            let ui_meta = instance.ui_metadata();
            let ui_assets_json: serde_json::Map<String, Value> = ui_meta
                .ui_asset_hashes
                .iter()
                .map(|(path, hash)| (path.clone(), Value::String(hex::encode(hash))))
                .collect();
            let manifest = json!({
                "type": "space_manifest",
                "uiSha256": hex::encode(ui_meta.ui_sha256),
                "uiRuntime": ui_meta.ui_runtime.as_str(),
                "uiEntry": ui_meta.ui_entry,
                "uiAssets": ui_assets_json,
                "isCommunity": ui_meta.is_community,
                "displayName": ui_meta.display_name,
                "capabilities": ui_meta.capabilities,
            });
            let manifest_bytes = serde_json::to_vec(&manifest)?;
            send.write_frame(&manifest_bytes).await?;

            // Lazily join human_seat only when a UI frame arrives; Agent observe/act frames
            // must never create a phantom human seat in the Space runtime.
            let mut human_conn: Option<maka_agent_native::room_space::SpaceSeatConnection> = None;
            let mut human_rx: Option<tokio::sync::mpsc::UnboundedReceiver<Value>> = None;

            let loop_res: Result<()> = async {
                loop {
                    let has_human_rx = human_rx.is_some();
                    tokio::select! {
                        biased;
                        revoked = lease.revoked() => {
                            send.reset();
                            recv.stop();
                            return Ok(revoked?);
                        }
                        _ = instance.retired() => {
                            send.reset();
                            recv.stop();
                            return Ok(());
                        }
                        frame = recv.read_frame(MAX_SPACE_RELIABLE_FRAME_BYTES) => {
                            let Some(raw) = frame? else { break };
                            let msg: Value = match serde_json::from_slice(&raw) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            let kind = msg.get("type").and_then(Value::as_str).unwrap_or_default();
                            match kind {
                                "agent_observe" => {
                                    let session_id = msg.get("sessionId").and_then(Value::as_str).unwrap_or_default();
                                    let resp = handle_guest_agent_observe(
                                        &rooms,
                                        &peer,
                                        &open,
                                        &instance,
                                        &binding,
                                        session_id,
                                    ).await.unwrap_or_else(|error| json!({
                                        "type": "agent_observe_result", "ok": false, "error": error
                                    }));
                                    send.write_frame(&serde_json::to_vec(&resp)?).await?;
                                }
                                "agent_act" => {
                                    let session_id = msg.get("sessionId").and_then(Value::as_str).unwrap_or_default();
                                    let action = msg.get("action").and_then(Value::as_str).unwrap_or_default().to_owned();
                                    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                                    let turn = msg.get("turn").and_then(Value::as_str).map(str::to_owned);
                                    let resp = handle_guest_agent_act(
                                        &rooms,
                                        &peer,
                                        &open,
                                        &instance,
                                        GuestAgentAct {
                                            session_id,
                                            action,
                                            params,
                                            turn,
                                        },
                                    )
                                    .await;
                                    send.write_frame(&serde_json::to_vec(&resp)?).await?;
                                }
                                _ => {
                                    if human_conn.is_none() {
                                        let mut conn = instance
                                            .connect_reliable_seat(human_seat.clone())
                                            .await
                                            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
                                        human_rx = conn.reliable_rx.take();
                                        human_conn = Some(conn);
                                    }
                                    if let Some(ref conn) = human_conn
                                        && let Err(err) = conn.send_message(msg).await
                                    {
                                        let err_frame = json!({
                                            "type": "action_result",
                                            "ok": false,
                                            "error": err,
                                        });
                                        send.write_frame(&serde_json::to_vec(&err_frame)?).await?;
                                    }
                                }
                            }
                        }
                        outbound = async {
                            match human_rx.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => None,
                            }
                        }, if has_human_rx => {
                            let Some(payload) = outbound else { break };
                            send.write_frame(&serde_json::to_vec(&payload)?).await?;
                        }
                    }
                }
                Ok(())
            }
            .await;

            if let Some(conn) = human_conn {
                conn.close().await;
            }
            loop_res
        }
        LaneSpec::Datagram => {
            let lane = offer.accept().await?;
            let Lane::Datagram(datagram) = lane else {
                return Err("expected datagram lane".into());
            };
            let mut conn = instance
                .connect_datagram_seat(human_seat)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let mut datagram_rx = conn
                .datagram_rx
                .take()
                .expect("datagram seat has datagram_rx");

            let loop_res: Result<()> = async {
                loop {
                    tokio::select! {
                        biased;
                        revoked = lease.revoked() => return Ok(revoked?),
                        _ = instance.retired() => return Ok(()),
                        incoming = datagram.recv() => {
                            match incoming {
                                Ok(bytes) => {
                                    let _ = conn.send_datagram(bytes.to_vec()).await;
                                }
                                Err(_) => break,
                            }
                        }
                        outbound = datagram_rx.recv() => {
                            let Some(bytes) = outbound else { break };
                            let _ = datagram.send(&bytes);
                        }
                    }
                }
                Ok(())
            }
            .await;

            conn.close().await;
            loop_res
        }
        _ => offer.deny().await,
    }
}

fn guest_agent_target(peer: &str, session_id: &str) -> AgentTarget {
    AgentTarget::Guest {
        peer: peer.into(),
        session: session_id.into(),
    }
}

async fn join_guest_agent_seat(
    instance: &maka_agent_native::room_space::SpaceInstance,
    rooms: &RoomStore,
    peer: &str,
    open: &OpenLane,
    session_id: &str,
) -> std::result::Result<(SpaceSeatDescriptor, Principal, SeatJoinId), String> {
    let target = guest_agent_target(peer, session_id);
    let removal = rooms
        .subscribe_agent_removal(&open.room, open.member.as_str(), &target)
        .map_err(|e| e.to_string())?;
    let (principal, title) = rooms
        .guest_agent_actor(peer, open.member.as_str(), session_id)
        .await
        .map_err(|e| e.to_string())?;
    let seat = SpaceSeatDescriptor {
        seat_id: format!("{}:{}", principal.member.as_str(), principal.actor.as_str()),
        actor_id: principal.actor.as_str().to_owned(),
        member_id: principal.member.as_str().to_owned(),
        display_name: title,
        kind: "agent".into(),
    };
    let join_id = instance.ensure_agent_joined(&seat, target, removal).await?;
    Ok((seat, principal, join_id))
}

async fn handle_guest_agent_observe(
    rooms: &RoomStore,
    peer: &str,
    open: &OpenLane,
    instance: &Arc<maka_agent_native::room_space::SpaceInstance>,
    binding: &SpaceBinding,
    session_id: &str,
) -> std::result::Result<Value, String> {
    let (seat, principal, join_id) =
        join_guest_agent_seat(instance, rooms, peer, open, session_id).await?;
    let snapshot = instance
        .observe_raw(&seat.seat_id)
        .await?
        .ok_or("Seat snapshot unavailable")?;
    let current = rooms
        .seat_target(
            &open.room,
            &open.space,
            &principal,
            &guest_agent_target(peer, session_id),
        )
        .await
        .map_err(|err| err.to_string())?;
    if current != *binding {
        return Err("Seat binding changed".into());
    }
    let (events, dropped) = instance.take_events(&seat.seat_id, join_id)?.into_parts();
    let events: Vec<Value> = events
        .into_iter()
        .map(|ev| json!({ "kind": ev.name, "payload": ev.payload }))
        .collect();
    let mut response = json!({
        "type": "agent_observe_result",
        "audienceCount": snapshot.get("audienceCount"),
        "ok": true,
        "spaceId": open.space.as_str(),
        "seatId": seat.seat_id,
        "turn": snapshot.get("turn").and_then(Value::as_str).unwrap_or_default(),
        "view": snapshot.get("view").cloned().unwrap_or(Value::Null),
        "legalActions": snapshot.get("legalActions").cloned().unwrap_or_else(|| json!([])),
        "droppedEventCount": dropped,
    });
    response["events"] = Value::Array(events);
    Ok(response)
}

struct GuestAgentAct<'a> {
    session_id: &'a str,
    action: String,
    params: Value,
    turn: Option<String>,
}

async fn handle_guest_agent_act(
    rooms: &RoomStore,
    peer: &str,
    open: &OpenLane,
    instance: &Arc<maka_agent_native::room_space::SpaceInstance>,
    act: GuestAgentAct<'_>,
) -> Value {
    let GuestAgentAct {
        session_id,
        action,
        params,
        turn,
    } = act;
    let (seat, _, _) = match join_guest_agent_seat(instance, rooms, peer, open, session_id).await {
        Ok(seat) => seat,
        Err(err) => return json!({ "type": "agent_act_result", "ok": false, "error": err }),
    };
    let reply = match instance.act_raw(&seat, None, action, params, turn).await {
        Ok(reply) => reply,
        Err(err) => return json!({ "type": "agent_act_result", "ok": false, "error": err }),
    };
    let post = instance.observe_raw(&seat.seat_id).await.ok().flatten();
    json!({
        "type": "agent_act_result",
        "ok": reply.get("ok").and_then(Value::as_bool).unwrap_or(false),
        "spaceId": open.space.as_str(),
        "result": reply.get("result").cloned(),
        "error": reply.get("error").cloned(),
        "code": reply.get("code").cloned(),
        "turn": post.as_ref().and_then(|s| s.get("turn")).cloned().or_else(|| reply.get("currentTurn").cloned()),
        "view": post.as_ref().and_then(|s| s.get("view")).cloned(),
        "legalActions": post.as_ref().and_then(|s| s.get("legalActions")).cloned(),
    })
}

impl RoomHome {
    pub fn register_plugin(
        &self,
        package: PackageRef,
        entry: String,
        plugin: Arc<dyn SpacePlugin>,
    ) {
        self.plugins
            .write()
            .unwrap()
            .insert((package, entry), plugin);
    }

    pub(super) async fn serve_plugins(self, connection: RoomConnection) -> Result<()> {
        let peer = hex::encode(connection.remote_id().as_bytes());
        RoomMux::serve(connection, move |open, offer| {
            let home = self.clone();
            let peer = peer.clone();
            let rooms = self.rooms();
            let plugins = self.plugins.clone();
            let hub = self.space_hub();
            async move {
                let mut lease = match rooms.authorize_lane(peer.clone(), open.clone()).await {
                    Ok(lease) => lease,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::SessionNotFound
                        ) =>
                    {
                        return offer.deny().await;
                    }
                    Err(error) => return Err(error.into()),
                };
                match &lease.binding.authority {
                    AuthorityPlacement::Delegated(_) if open.spec == LaneSpec::Media => {
                        return offer.deny().await;
                    }
                    AuthorityPlacement::Peer => return offer.deny().await,
                    AuthorityPlacement::Delegated(_)
                        if !matches!(open.spec, LaneSpec::Bulk { .. }) =>
                    {
                        return home.redirect(open, peer, lease, offer).await;
                    }
                    _ => {}
                }
                let plugin_ref = (lease.binding.package.clone(), lease.binding.entry.clone());
                let plugin = plugins.read().unwrap().get(&plugin_ref).cloned();
                let Some(plugin) = plugin else {
                    if let Some(hub) = hub {
                        return serve_hub_space(hub, rooms, peer, open, plugin_ref, lease, offer)
                            .await;
                    }
                    return offer.deny().await;
                };
                let mut active = None;
                tokio::select! {
                    biased;
                    result = lease.revoked() => {
                        if let Some(Lane::Reliable(stream)) = &mut active {
                            stream.reset();
                        }
                        Ok(result?)
                    }
                    result = async {
                        if let LaneSpec::Bulk { sha256 } = open.spec {
                            let Some(path) = plugin.client_asset(&sha256) else {
                                return offer.deny().await;
                            };
                            return offer.send_bulk(&mut File::open(path).await?).await;
                        }
                        if !plugin.accepts(open.spec) {
                            return offer.deny().await;
                        }
                        let lane = active.insert(offer.accept().await?);
                        plugin.serve(open, lane).await
                    } => result,
                }
            }
        })
        .await
    }
}

pub struct PluginClient {
    pub(super) mux: RoomMux,
    pub(super) cache: PathBuf,
}

impl PluginClient {
    pub async fn open(&self, open: OpenLane) -> Result<Lane> {
        self.mux.open(open).await
    }

    pub async fn media(&self, open: OpenLane) -> Result<maka_remote_transport::mux::MediaLane> {
        self.mux.media(open).await
    }

    pub async fn fetch(&self, open: OpenLane) -> Result<PathBuf> {
        let LaneSpec::Bulk { sha256 } = open.spec else {
            return Err("expected bulk lane".into());
        };
        let target = self.cache.join(hex::encode(sha256));
        let cached = target.clone();
        if tokio::task::spawn_blocking(move || cached_asset(&cached, sha256)).await?? {
            return Ok(target);
        }
        let mut stream = self.mux.bulk(open).await?;
        let cache = self.cache.clone();
        let (file, temp) = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&cache)?;
            tempfile::NamedTempFile::new_in(cache).map(|file| file.into_parts())
        })
        .await??;
        let mut file = File::from_std(file);
        let mut hash = Sha256::new();
        while let Some(chunk) = stream.read_chunk(64 * 1024).await? {
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);
        if <[u8; 32]>::from(hash.finalize()) != sha256 {
            return Err("Room client SHA-256 mismatch".into());
        }
        tokio::task::spawn_blocking(move || match temp.persist_noclobber(&target) {
            Ok(()) => Result::Ok(target),
            Err(error)
                if matches!(
                    error.error.kind(),
                    ErrorKind::AlreadyExists | ErrorKind::PermissionDenied
                ) && cached_asset(&target, sha256)? =>
            {
                Ok(target)
            }
            Err(error) => Err(error.into()),
        })
        .await?
    }
}

fn cached_asset(cached: &Path, sha256: [u8; 32]) -> Result<bool> {
    let mut file = match std::fs::File::open(cached) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if <[u8; 32]>::from(hash.finalize()) != sha256 {
        return Err("Cached Room client SHA-256 mismatch".into());
    }
    Ok(true)
}
