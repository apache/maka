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

use super::{
    RoomHome,
    delegated::{GRANT_MS, deny},
    now_ms,
};
use maka_remote_pairing::{DeviceIdentity, DevicePublicKey, room_invite::RoomRoutes};
use maka_remote_transport::{
    PeerEndpoint, Result, RoomConnection, RoomRecvStream, RoomSendStream,
    mux::{AUDIENCE_ALPN, AudienceFrame, AudienceJoin, AudienceStream, Bytes, SendDatagramError},
    room_recv_limited, room_send,
};
use maka_room_media::{MediaFeed, MediaSubscription};
use maka_room_runtime::{
    AuthorityPlacement, Direction, LaneSpec, MemberId, MemberRole, OpenLane, ProviderRef,
    RoutePlan, SpaceId,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::{Notify, broadcast, watch},
};
use tokio_util::sync::CancellationToken;

const RELIABLE_CAPACITY: usize = 64;
const PUBLISH: &[u8] = b"maka-room/publish/1";
pub const EDGE_ALPNS: [&[u8]; 2] = [PUBLISH, AUDIENCE_ALPN.as_bytes()];

#[derive(Serialize, Deserialize)]
struct AudienceGrant {
    room_id: String,
    space_id: SpaceId,
    edge_peer: ProviderRef,
    publisher_peer: String,
    expires_at: u64,
}

impl AudienceGrant {
    fn sign(&self, home: &DeviceIdentity) -> Result<String> {
        let payload = serde_json::to_vec(self)?;
        Ok(format!(
            "{}.{}",
            hex::encode(home.sign_room_audience(&payload)),
            hex::encode(payload)
        ))
    }

    fn verify(token: &str, home: DevicePublicKey, edge: DevicePublicKey) -> Result<Self> {
        let (signature, payload) = token.split_once('.').ok_or("invalid audience grant")?;
        let mut bytes = [0; 64];
        hex::decode_to_slice(signature, &mut bytes)?;
        let payload = hex::decode(payload)?;
        home.verify_room_audience(&payload, &bytes)?;
        let grant: Self = serde_json::from_slice(&payload)?;
        if grant.edge_peer.as_str() != edge.to_string() || grant.expires_at <= now_ms() {
            return Err("wrong edge or expired audience grant".into());
        }
        Ok(grant)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct AudienceCount(u64);

pub struct EdgePublication {
    home: DeviceIdentity,
    grant: AudienceGrant,
    routes: RoomRoutes,
    connection: RoomConnection,
    send: RoomSendStream,
}

impl EdgePublication {
    pub fn audience_route(&mut self) -> Result<RoutePlan> {
        if self.connection.close_reason().is_some() {
            return Err("publication closed".into());
        }
        self.grant.expires_at = now_ms() + GRANT_MS;
        Ok(RoutePlan::EdgeFanout {
            peer_id: self.grant.edge_peer.clone(),
            routes: self.routes.stripped_grants(),
            alpn: AUDIENCE_ALPN.into(),
            grant_token: self.grant.sign(&self.home)?,
            expires_at: self.grant.expires_at,
        })
    }

    pub async fn publish(&mut self, frame: AudienceFrame) -> Result<()> {
        frame.write(&self.connection, &mut self.send).await
    }
}

impl Drop for EdgePublication {
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"publication revoked");
    }
}

impl RoomHome {
    pub async fn publish_edge(
        &self,
        room: &str,
        space: SpaceId,
        edge: DevicePublicKey,
        routes: RoomRoutes,
    ) -> Result<EdgePublication> {
        let rooms = self.rooms();
        let mut lease = rooms
            .local_lane(OpenLane {
                room: room.into(),
                space: space.clone(),
                member: MemberId::new("home")?,
                spec: LaneSpec::Reliable {
                    direction: Direction::FromHome,
                },
            })
            .await?;
        if lease.binding.authority != AuthorityPlacement::Home {
            return Err("only Home can publish this Space".into());
        }
        let instance = self
            .space_hub()
            .ok_or("missing Space hub")?
            .ensure_instance_monitored(room, &lease.binding, Some(rooms))
            .await?;
        let counter = instance.start_audience()?;
        let endpoint = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
        let home = self.host.device_identity();
        let mut pending = None;
        let register = async {
            let connection = pending.insert(
                endpoint
                    .connect_routes_alpn(&edge.to_string(), &routes, PUBLISH)
                    .await?,
            );
            let grant = AudienceGrant {
                room_id: room.into(),
                space_id: space,
                edge_peer: ProviderRef::new(edge.to_string())?,
                publisher_peer: endpoint.local_key().to_string(),
                expires_at: now_ms() + GRANT_MS,
            };
            let (mut send, mut recv) = connection.open_bi().await?;
            room_send(&mut send, &grant.sign(home)?).await?;
            if !room_recv_limited::<_, bool>(&mut recv, 5).await? {
                return Err("edge denied publication".into());
            }
            Result::Ok((grant, send, recv))
        };
        let registration = tokio::select! {
            biased;
            revoked = lease.revoked() => Err(match revoked {
                Ok(()) => "publication revoked".into(),
                Err(error) => error.into(),
            }),
            _ = instance.retired() => Err("Space retired".into()),
            _ = tokio::time::sleep(Duration::from_millis(GRANT_MS)) => Err("edge registration timed out".into()),
            result = register => result,
        };
        let (grant, send, mut recv) = match registration {
            Ok(registered) => registered,
            Err(error) => {
                if let Some(connection) = pending {
                    connection.close(1u32.into(), b"publication failed");
                }
                endpoint.close().await;
                return Err(error);
            }
        };
        let connection = pending.expect("registered publication has a connection");
        let link = connection.clone();
        let media = instance.media.as_ref().map(|hub| hub.audience());
        tokio::spawn(async move {
            let counts = async {
                loop {
                    let AudienceCount(count) = room_recv_limited(&mut recv, 20).await?;
                    counter.report(count);
                }
            };
            let result: Result<()> = tokio::select! {
                revoked = lease.revoked() => revoked.map_err(Into::into),
                _ = instance.retired() => Ok(()),
                result = async {
                    match media {
                        Some(media) => forward_media(&link, media).await,
                        None => std::future::pending().await,
                    }
                } => result,
                result = counts => result,
            };
            if let Err(error) = result {
                log::debug!("Edge publication ended: {error}");
            }
            drop(counter);
            link.close(0u32.into(), b"publication ended");
            endpoint.close().await;
        });
        Ok(EdgePublication {
            home: home.clone(),
            grant,
            routes,
            connection,
            send,
        })
    }
}

type Key = (String, SpaceId);

async fn forward_media(connection: &RoomConnection, mut media: MediaSubscription) -> Result<()> {
    let Some(first) = media.recv().await else {
        return Ok(());
    };
    let mut stream = connection.open_uni().await?;
    maka_remote_transport::mux::write_media_update(&mut stream, first).await?;
    while let Some(update) = media.recv().await {
        maka_remote_transport::mux::write_media_update(&mut stream, update).await?;
    }
    Ok(())
}

struct Feed {
    media: MediaFeed,
    publisher: String,
    snapshot: Mutex<Option<AudienceFrame>>,
    reliable: broadcast::Sender<AudienceFrame>,
    published: Notify,
    datagrams: broadcast::Sender<Bytes>,
    count: watch::Sender<AudienceCount>,
    stop: CancellationToken,
}

pub struct EdgeFanoutHub {
    home: DevicePublicKey,
    edge: DevicePublicKey,
    feeds: Mutex<HashMap<Key, Arc<Feed>>>,
}

struct Publication<'a>(&'a EdgeFanoutHub, Key);

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        let feed = self.0.feeds.lock().unwrap().remove(&self.1).unwrap();
        feed.stop.cancel();
    }
}

struct Viewer<'a>(&'a Feed);

impl Drop for Viewer<'_> {
    fn drop(&mut self) {
        self.0.count.send_modify(|n| n.0 -= 1);
    }
}

impl EdgeFanoutHub {
    pub fn new(home: DevicePublicKey, edge: DevicePublicKey) -> Self {
        Self {
            home,
            edge,
            feeds: Mutex::default(),
        }
    }

    pub async fn serve(&self, connection: RoomConnection) -> Result<()> {
        let (send, mut recv) = connection.accept_bi().await?;
        let publishing = connection.alpn() == PUBLISH;
        let token = if publishing {
            room_recv_limited::<_, String>(&mut recv, 16384).await?
        } else if connection.alpn() == AUDIENCE_ALPN.as_bytes() {
            let join: AudienceJoin = room_recv_limited(&mut recv, 16384).await?;
            if !MemberRole::Audience.allows(join.direction) {
                return deny(send).await;
            }
            join.grant_token
        } else {
            return deny(send).await;
        };
        let Ok(grant) = AudienceGrant::verify(&token, self.home, self.edge) else {
            return deny(send).await;
        };
        let key = (grant.room_id, grant.space_id);
        if publishing {
            if grant.publisher_peer != hex::encode(connection.remote_id().as_bytes()) {
                return deny(send).await;
            }
            return self
                .ingest(key, grant.publisher_peer, connection, send, recv)
                .await;
        }
        let feed = self.feeds.lock().unwrap().get(&key).cloned();
        let Some(feed) = feed.filter(|feed| feed.publisher == grant.publisher_peer) else {
            return deny(send).await;
        };
        let result = tokio::select! {
            biased;
            _ = feed.stop.cancelled() => Ok(()),
            read = recv.read_u8() => match read {
                Ok(_) => Err("audience cannot send actions".into()),
                Err(_) => Ok(()),
            },
            incoming = connection.accept_bi() => match incoming {
                Ok(_) => Err("audience cannot open lanes".into()),
                Err(_) => Ok(()),
            },
            incoming = connection.accept_uni() => match incoming {
                Ok(_) => Err("audience cannot send streams".into()),
                Err(_) => Ok(()),
            },
            incoming = connection.read_datagram() => match incoming {
                Ok(_) => Err("audience cannot send datagrams".into()),
                Err(_) => Ok(()),
            },
            result = feed.forward(&connection, send) => result,
        };
        connection.close(u32::from(result.is_err()).into(), b"audience closed");
        result
    }

    async fn ingest(
        &self,
        key: Key,
        publisher: String,
        connection: RoomConnection,
        mut send: RoomSendStream,
        recv: RoomRecvStream,
    ) -> Result<()> {
        let (count, mut reports) = watch::channel(AudienceCount(0));
        let feed = Arc::new(Feed {
            media: MediaFeed::default(),
            publisher,
            snapshot: Mutex::default(),
            reliable: broadcast::Sender::new(RELIABLE_CAPACITY),
            published: Notify::new(),
            datagrams: broadcast::Sender::new(8),
            count,
            stop: CancellationToken::new(),
        });
        let registered = match self.feeds.lock().unwrap().entry(key.clone()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(feed.clone());
                true
            }
            std::collections::hash_map::Entry::Occupied(_) => false,
        };
        if !registered {
            return deny(send).await;
        }
        let _publication = Publication(self, key);
        room_send(&mut send, &true).await?;
        let mut input = AudienceStream::from_publisher(connection, recv);
        tokio::select! {
            result = async {
                loop {
                    let frame = input.recv().await?;
                    match frame {
                        AudienceFrame::Media(update) => {
                            feed.media.send(update);
                            continue;
                        }
                        AudienceFrame::Datagram(bytes) => {
                            let _ = feed.datagrams.send(bytes);
                            continue;
                        }
                        AudienceFrame::Snapshot(_) => {
                            let mut snapshot = feed.snapshot.lock().unwrap();
                            *snapshot = Some(frame.clone());
                            let _ = feed.reliable.send(frame);
                        }
                        AudienceFrame::Event(_) => { let _ = feed.reliable.send(frame); }
                    }
                    feed.published.notify_waiters();
                }
            } => result,
            result = async {
                loop {
                    reports.changed().await?;
                    let count = *reports.borrow_and_update();
                    room_send(&mut send, &count).await?;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            } => result,
        }
    }
}

impl Feed {
    async fn lagged(&self, frames: &broadcast::Receiver<AudienceFrame>) {
        loop {
            let published = self.published.notified();
            tokio::pin!(published);
            published.as_mut().enable();
            if frames.len() > RELIABLE_CAPACITY {
                return;
            }
            published.await;
        }
    }

    async fn forward(&self, connection: &RoomConnection, mut send: RoomSendStream) -> Result<()> {
        let (snapshot, mut frames) = {
            let current = self.snapshot.lock().unwrap();
            (current.clone(), self.reliable.subscribe())
        };
        let mut datagrams = self.datagrams.subscribe();
        let media = self.media.subscribe();
        room_send(&mut send, &true).await?;
        self.count.send_modify(|n| n.0 += 1);
        let _viewer = Viewer(self);
        tokio::select! {
            result = forward_media(connection, media) => result,
            result = async {
                let mut cached = snapshot;
                loop {
                    let frame = match cached.take() {
                        Some(frame) => frame,
                        None => frames.recv().await?,
                    };
                    tokio::select! {
                        biased;
                        result = frame.write(connection, &mut send) => result?,
                        _ = self.lagged(&frames) => return Err("audience fell behind reliable stream".into()),
                    }
                }
            } => result,
            result = async {
                loop {
                    match datagrams.recv().await {
                        Ok(bytes) => match connection.send_datagram(bytes) {
                            Ok(()) | Err(SendDatagramError::TooLarge) => {}
                            Err(error) => return Err(error.into()),
                        },
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
            } => result,
        }
    }
}
