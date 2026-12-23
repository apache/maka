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

use super::{RoomHome, SpacePlugin, now_ms};
use maka_agent_state::room::core::LaneLease;
use maka_remote_pairing::{DeviceIdentity, DevicePublicKey, room_invite::RoomRoutes};
use maka_remote_transport::{
    PeerEndpoint, Result, RoomConnection, RoomRecvStream, RoomSendStream,
    mux::{DELEGATED_ALPN, Lane, Offer, RoomMux},
    room_recv_limited, room_send,
};
use maka_room_runtime::{AuthorityPlacement, LaneSpec, OpenLane, RoutePlan, SeatId};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, sync::oneshot};

const CONTROL: &[u8] = b"maka-room/delegation/1";
pub const DELEGATED_ALPNS: [&[u8]; 2] = [CONTROL, DELEGATED_ALPN.as_bytes()];
pub(super) const GRANT_MS: u64 = 30_000;

#[derive(Serialize, Deserialize)]
struct Grant {
    open: OpenLane,
    seat_id: SeatId,
    authority_peer: String,
    client_peer: String,
    control_peer: String,
    expires_at: u64,
}

impl Grant {
    fn sign(&self, home: &DeviceIdentity) -> Result<String> {
        let payload = serde_json::to_vec(self)?;
        Ok(format!(
            "{}.{}",
            hex::encode(home.sign_room_lane(&payload)),
            hex::encode(payload)
        ))
    }

    fn verify(token: &str, home: DevicePublicKey, authority: DevicePublicKey) -> Result<Self> {
        let (signature, payload) = token.split_once('.').ok_or("invalid lane grant")?;
        let mut bytes = [0; 64];
        hex::decode_to_slice(signature, &mut bytes)?;
        let payload = hex::decode(payload)?;
        home.verify_room_lane(&payload, &bytes)?;
        let grant: Self = serde_json::from_slice(&payload)?;
        if grant.authority_peer != authority.to_string() || grant.expires_at <= now_ms() {
            return Err("wrong authority or expired lane grant".into());
        }
        Ok(grant)
    }
}

pub struct DedicatedAuthority {
    home: DevicePublicKey,
    authority: DevicePublicKey,
    plugin: Arc<dyn SpacePlugin>,
    pending: Mutex<HashMap<String, oneshot::Sender<ActiveLane>>>,
}

impl DedicatedAuthority {
    pub fn new(
        home: DevicePublicKey,
        authority: DevicePublicKey,
        plugin: Arc<dyn SpacePlugin>,
    ) -> Self {
        Self {
            home,
            authority,
            plugin,
            pending: Mutex::default(),
        }
    }

    pub async fn serve(&self, connection: RoomConnection) -> Result<()> {
        let _lane = (connection.alpn() == DELEGATED_ALPN.as_bytes())
            .then(|| ActiveLane(connection.clone()));
        let (mut send, mut recv) = connection.accept_bi().await?;
        let token: String = room_recv_limited(&mut recv, 1024 * 1024).await?;
        let peer = hex::encode(connection.remote_id().as_bytes());
        let Ok(grant) = Grant::verify(&token, self.home, self.authority) else {
            return deny(send).await;
        };
        if connection.alpn() == CONTROL && peer == grant.control_peer {
            let (tx, rx) = oneshot::channel();
            self.pending.lock().unwrap().insert(token.clone(), tx);
            let pending = Pending {
                authority: self,
                token,
            };
            room_send(&mut send, &true).await?;
            let data = tokio::select! {
                biased;
                _ = recv.read_u8() => return Ok(()),
                _ = tokio::time::sleep(Duration::from_millis(grant.expires_at.saturating_sub(now_ms()))) => return Ok(()),
                data = rx => data?,
            };
            drop(pending);
            tokio::select! {
                _ = recv.read_u8() => {},
                _ = data.0.closed() => {}
            }
            return Ok(());
        }
        if connection.alpn() != DELEGATED_ALPN.as_bytes() || peer != grant.client_peer {
            return deny(send).await;
        }
        let registered = self
            .pending
            .lock()
            .unwrap()
            .remove(&token)
            .is_some_and(|tx| tx.send(ActiveLane(connection.clone())).is_ok());
        if !registered {
            return deny(send).await;
        }
        let remaining = Duration::from_millis(grant.expires_at.saturating_sub(now_ms()));
        let lane = tokio::time::timeout(remaining, async {
            room_send(&mut send, &true).await?;
            send.finish()?;
            let (open, offer) = RoomMux::single_offer(connection).await?;
            if open != grant.open || now_ms() >= grant.expires_at || !self.plugin.accepts(open.spec)
            {
                offer.deny().await?;
                return Result::Ok(None);
            }
            Ok(Some(offer.accept().await?))
        })
        .await??;
        let Some(mut lane) = lane else { return Ok(()) };
        self.plugin
            .serve_delegated(grant.open, grant.seat_id, &mut lane)
            .await?;
        if let Lane::Reliable(stream) = &mut lane {
            stream.finish().await?;
        }
        Ok(())
    }
}

struct ActiveLane(RoomConnection);

impl Drop for ActiveLane {
    fn drop(&mut self) {
        self.0.close(1u32.into(), b"delegated lane closed");
    }
}

struct Pending<'a> {
    authority: &'a DedicatedAuthority,
    token: String,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.authority.pending.lock().unwrap().remove(&self.token);
    }
}

pub(super) async fn deny(mut send: RoomSendStream) -> Result<()> {
    room_send(&mut send, &false).await?;
    send.finish()?;
    send.stopped().await?;
    Ok(())
}

struct Control {
    endpoint: PeerEndpoint,
    _send: RoomSendStream,
    recv: RoomRecvStream,
}

impl Control {
    async fn establish<T>(
        &self,
        lease: &mut LaneLease,
        handshake: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let result = tokio::select! {
            biased;
            revoked = lease.revoked() => Err(match revoked {
                Ok(()) => "delegated lane revoked".into(),
                Err(error) => error.into(),
            }),
            result = handshake => result,
        };
        if result.is_err() {
            self.endpoint.close().await;
        }
        result
    }

    async fn hold(mut self, mut lease: LaneLease) -> Result<()> {
        let result = tokio::select! {
            result = lease.revoked() => result,
            _ = self.recv.read_u8() => Ok(()),
        };
        // iroh needs the endpoint alive to deliver QUIC close to both local lanes and the peer.
        self.endpoint.close().await;
        Ok(result?)
    }
}

impl RoomHome {
    async fn delegate(
        &self,
        open: OpenLane,
        guest: Option<String>,
        seat_id: SeatId,
        binding: &maka_room_runtime::SpaceBinding,
    ) -> Result<(RoutePlan, Control)> {
        let AuthorityPlacement::Delegated(peer_id) = &binding.authority else {
            return Err("space has no dedicated authority".into());
        };
        if matches!(open.spec, LaneSpec::Bulk { .. }) {
            return Err("bulk must stay on Home".into());
        }
        let routes: RoomRoutes =
            serde_json::from_value(binding.config["delegatedAuthority"]["routes"].clone())?;
        let endpoint = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
        let registration = async {
            let connection = endpoint
                .connect_routes_alpn(peer_id.as_str(), &routes, CONTROL)
                .await?;
            let (mut send, mut recv) = connection.open_bi().await?;
            let control_peer = endpoint.local_key().to_string();
            let expires_at = now_ms() + GRANT_MS;
            let token = Grant {
                open,
                seat_id,
                authority_peer: peer_id.as_str().into(),
                client_peer: guest.unwrap_or_else(|| control_peer.clone()),
                control_peer,
                expires_at,
            }
            .sign(self.host.device_identity())?;
            room_send(&mut send, &token).await?;
            if !tokio::time::timeout(
                Duration::from_millis(GRANT_MS),
                room_recv_limited::<_, bool>(&mut recv, 5),
            )
            .await??
            {
                return Err("dedicated authority refused registration".into());
            }
            let route = RoutePlan::Delegated {
                peer_id: peer_id.clone(),
                routes: routes.stripped_grants(),
                alpn: DELEGATED_ALPN.into(),
                grant_token: token,
                expires_at,
            };
            Result::Ok((route, send, recv))
        }
        .await;
        match registration {
            Ok((route, send, recv)) => Ok((
                route,
                Control {
                    endpoint,
                    _send: send,
                    recv,
                },
            )),
            Err(error) => {
                endpoint.close().await;
                Err(error)
            }
        }
    }

    pub(super) async fn redirect(
        &self,
        open: OpenLane,
        peer: String,
        mut lease: LaneLease,
        offer: Offer,
    ) -> Result<()> {
        let seat = match &offer.agent_session {
            Some(session) => {
                let (principal, _) = self
                    .rooms()
                    .guest_agent_actor(&peer, open.member.as_str(), session)
                    .await?;
                format!("{}:{}", principal.member.as_str(), principal.actor.as_str())
            }
            None => format!("guest:{}", open.member.as_str()),
        };
        let (route, control) = self
            .delegate(open, Some(peer), SeatId::new(seat)?, &lease.binding)
            .await?;
        control.establish(&mut lease, offer.redirect(route)).await?;
        control.hold(lease).await
    }

    pub async fn open_local_lane(&self, open: OpenLane) -> Result<Lane> {
        self.open_local_for(open, None).await
    }

    pub(super) async fn open_local_for(
        &self,
        open: OpenLane,
        session: Option<&str>,
    ) -> Result<Lane> {
        use maka_agent_state::room::core::{AgentTarget, agent_id};
        use maka_room_runtime::{ActorId, Principal};
        let rooms = self.rooms();
        let mut lease = rooms.local_lane(open.clone()).await?;
        let seat = match session {
            Some(session) => {
                let actor = agent_id(&open.room, session);
                let principal = Principal {
                    member: open.member.clone(),
                    actor: ActorId::new(&actor)?,
                };
                rooms
                    .seat_target(
                        &open.room,
                        &open.space,
                        &principal,
                        &AgentTarget::Local {
                            session: session.into(),
                        },
                    )
                    .await?;
                SeatId::new(format!("home:{actor}"))?
            }
            None => SeatId::new("human:owner")?,
        };
        let (route, control) = self
            .delegate(open.clone(), None, seat, &lease.binding)
            .await?;
        let lane = control
            .establish(
                &mut lease,
                RoomMux::open_delegated(&control.endpoint, open, route),
            )
            .await?;
        tokio::spawn(async move {
            if let Err(error) = control.hold(lease).await {
                log::debug!("local delegated lane ended: {error}");
            }
        });
        Ok(lane)
    }
}
