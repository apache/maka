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
    ROOM_ALPN_V3, RoomConnection, RoomRecvStream, RoomSendStream, room_recv_limited, room_send,
};
use crate::{PeerEndpoint, Result};
pub use bytes::Bytes;
use bytes::BytesMut;
use futures_util::{
    future::BoxFuture,
    stream::{FuturesUnordered, StreamExt},
};
pub use iroh::endpoint::SendDatagramError;
use maka_remote_pairing::room_invite::RoomRoutes;
use maka_room_runtime::{Direction, LaneGrant, LaneId, LaneSpec, OpenLane, RoutePlan};
use std::{collections::HashMap, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{mpsc, oneshot},
    task::JoinSet,
};

mod media;
pub use media::{MediaLane, write_media_input, write_media_update};

pub const AUDIENCE_ALPN: &str = "maka-room/audience/1";
pub const DELEGATED_ALPN: &str = "maka-room/delegated/1";

fn header(id: LaneId) -> Result<Bytes> {
    let (width, prefix) = match id.0 {
        0..64 => (1, 0),
        64..16_384 => (2, 0x40),
        16_384..1_073_741_824 => (4, 0x80),
        1_073_741_824..4_611_686_018_427_387_904 => (8, 0xc0),
        _ => return Err("invalid QUIC lane ID".into()),
    };
    let mut bytes = id.0.to_be_bytes();
    bytes[8 - width] |= prefix;
    Ok(Bytes::copy_from_slice(&bytes[8 - width..]))
}

fn decode(bytes: &[u8]) -> Option<(LaneId, usize)> {
    let len = 1 << (bytes.first()? >> 6);
    let mut value = [0; 8];
    value[8 - len..].copy_from_slice(bytes.get(..len)?);
    value[8 - len] &= 0x3f;
    Some((LaneId(u64::from_be_bytes(value)), len))
}

async fn read_id(recv: &mut RoomRecvStream) -> Result<LaneId> {
    let mut bytes = [0; 8];
    bytes[0] = recv.read_u8().await?;
    let len = 1 << (bytes[0] >> 6);
    recv.read_exact(&mut bytes[1..len]).await?;
    Ok(decode(&bytes).unwrap().0)
}

pub struct Reliable {
    pub id: LaneId,
    send: RoomSendStream,
    recv: RoomRecvStream,
    direction: Direction,
    home: bool,
}

impl Reliable {
    pub async fn read(&mut self, bytes: &mut [u8]) -> Result<Option<usize>> {
        if matches!(
            (self.home, self.direction),
            (true, Direction::FromHome) | (false, Direction::ToHome)
        ) {
            return Err("send-only lane".into());
        }
        Ok(self.recv.read(bytes).await?)
    }

    pub async fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        if matches!(
            (self.home, self.direction),
            (true, Direction::ToHome) | (false, Direction::FromHome)
        ) {
            return Err("receive-only lane".into());
        }
        Ok(self.send.write_all(bytes).await?)
    }

    pub async fn finish(&mut self) -> Result<()> {
        self.send.finish()?;
        self.send.stopped().await?;
        Ok(())
    }

    pub fn reset(&mut self) {
        let _ = self.send.reset(1u32.into());
        let _ = self.recv.stop(1u32.into());
    }

    pub fn into_split(self) -> (ReliableSend, ReliableRecv) {
        (
            ReliableSend {
                id: self.id,
                send: self.send,
                direction: self.direction,
                home: self.home,
            },
            ReliableRecv {
                id: self.id,
                recv: self.recv,
                direction: self.direction,
                home: self.home,
                frame: FrameReader::default(),
            },
        )
    }
}

pub struct ReliableSend {
    pub id: LaneId,
    send: RoomSendStream,
    direction: Direction,
    home: bool,
}

impl ReliableSend {
    pub async fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        if matches!(
            (self.home, self.direction),
            (true, Direction::ToHome) | (false, Direction::FromHome)
        ) {
            return Err("receive-only lane".into());
        }
        Ok(self.send.write_all(bytes).await?)
    }

    pub async fn write_frame(&mut self, payload: &[u8]) -> Result<()> {
        let len = u32::try_from(payload.len()).map_err(|_| "reliable frame too large")?;
        self.write_all(&len.to_be_bytes()).await?;
        self.write_all(payload).await
    }

    pub fn reset(&mut self) {
        let _ = self.send.reset(1u32.into());
    }
}

#[derive(Default)]
struct FrameReader {
    header: [u8; 4],
    header_read: usize,
    body: Option<Vec<u8>>,
    body_read: usize,
}

pub struct ReliableRecv {
    pub id: LaneId,
    recv: RoomRecvStream,
    direction: Direction,
    home: bool,
    frame: FrameReader,
}

impl ReliableRecv {
    pub async fn read(&mut self, bytes: &mut [u8]) -> Result<Option<usize>> {
        if matches!(
            (self.home, self.direction),
            (true, Direction::FromHome) | (false, Direction::ToHome)
        ) {
            return Err("send-only lane".into());
        }
        Ok(self.recv.read(bytes).await?)
    }

    /// Cancel-safe length-prefixed frame reader: partial header/body progress lives on `self`.
    pub async fn read_frame(&mut self, max_bytes: usize) -> Result<Option<Vec<u8>>> {
        if matches!(
            (self.home, self.direction),
            (true, Direction::FromHome) | (false, Direction::ToHome)
        ) {
            return Err("send-only lane".into());
        }
        while self.frame.header_read < 4 {
            match self
                .recv
                .read(&mut self.frame.header[self.frame.header_read..])
                .await?
            {
                None if self.frame.header_read == 0 => return Ok(None),
                None => {
                    self.frame = FrameReader::default();
                    return Err("unexpected EOF in reliable frame header".into());
                }
                Some(n) => self.frame.header_read += n,
            }
        }
        let len = u32::from_be_bytes(self.frame.header) as usize;
        if len > max_bytes {
            self.frame = FrameReader::default();
            return Err("reliable frame exceeds limit".into());
        }
        let body = self.frame.body.get_or_insert_with(|| vec![0u8; len]);
        while self.frame.body_read < body.len() {
            match self.recv.read(&mut body[self.frame.body_read..]).await? {
                None => {
                    self.frame = FrameReader::default();
                    return Err("unexpected EOF in reliable frame body".into());
                }
                Some(n) => self.frame.body_read += n,
            }
        }
        let completed = self.frame.body.take().unwrap_or_default();
        self.frame.header_read = 0;
        self.frame.body_read = 0;
        Ok(Some(completed))
    }

    pub fn stop(&mut self) {
        let _ = self.recv.stop(1u32.into());
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudienceJoin {
    pub grant_token: String,
    pub direction: Direction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AudienceFrame {
    Snapshot(Bytes),
    Event(Bytes),
    Datagram(Bytes),
    Media(maka_room_media::MediaUpdate),
}

const MAX_PUBLIC_FRAME: usize = 4 * 1024 * 1024;

impl AudienceFrame {
    pub async fn write(self, connection: &RoomConnection, send: &mut RoomSendStream) -> Result<()> {
        let (tag, payload) = match self {
            Self::Snapshot(bytes) => (0, bytes),
            Self::Event(bytes) => (1, bytes),
            Self::Media(_) => return Err("use the audience media stream".into()),
            Self::Datagram(bytes) => return Ok(connection.send_datagram(bytes)?),
        };
        if payload.len() > MAX_PUBLIC_FRAME {
            return Err("public frame exceeds limit".into());
        }
        let mut header = [0; 5];
        header[..4].copy_from_slice(&(1 + payload.len() as u32).to_be_bytes());
        header[4] = tag;
        send.write_all(&header).await?;
        Ok(send.write_chunk(payload).await?)
    }
}

pub struct AudienceStream {
    connection: RoomConnection,
    reliable: ReliableRecv,
    media: Option<ReliableRecv>,
    _join: Option<RoomSendStream>,
}

impl AudienceStream {
    pub fn from_publisher(connection: RoomConnection, recv: RoomRecvStream) -> Self {
        Self {
            connection,
            reliable: ReliableRecv {
                id: LaneId(recv.id().index()),
                recv,
                direction: Direction::FromHome,
                home: false,
                frame: FrameReader::default(),
            },
            media: None,
            _join: None,
        }
    }

    pub async fn recv(&mut self) -> Result<AudienceFrame> {
        tokio::select! {
            update = media::receive_audience(&self.connection, &mut self.media) => Ok(AudienceFrame::Media(update?)),
            data = self.connection.read_datagram() => Ok(AudienceFrame::Datagram(data?)),
            frame = self.reliable.read_frame(MAX_PUBLIC_FRAME + 1) => {
                let bytes = Bytes::from(frame?.ok_or("publication closed")?);
                match bytes.first() {
                    Some(0) => Ok(AudienceFrame::Snapshot(bytes.slice(1..))),
                    Some(1) => Ok(AudienceFrame::Event(bytes.slice(1..))),
                    _ => Err("invalid public frame".into()),
                }
            }
        }
    }

    pub async fn closed(&self) {
        self.connection.closed().await;
    }
}

pub struct Datagram {
    connection: RoomConnection,
    prefix: Bytes,
    inbox: async_channel::Receiver<Bytes>,
    control: RoomSendStream,
    _registration: Registration,
    monitor: tokio::task::JoinHandle<()>,
}

impl Drop for Datagram {
    fn drop(&mut self) {
        let _ = self.control.reset(1u32.into());
        self.inbox.close();
        self.monitor.abort();
    }
}

impl Datagram {
    pub fn max_payload(&self) -> Result<usize> {
        self.connection
            .max_datagram_size()
            .and_then(|size| size.checked_sub(self.prefix.len()))
            .ok_or_else(|| "QUIC datagrams unavailable".into())
    }

    pub fn send(&self, payload: &[u8]) -> Result<()> {
        if self.inbox.is_closed() {
            return Err("datagram lane closed".into());
        }
        if payload.len() > self.max_payload()? {
            return Err("datagram exceeds path MTU".into());
        }
        let mut packet = BytesMut::with_capacity(self.prefix.len() + payload.len());
        packet.extend_from_slice(&self.prefix);
        packet.extend_from_slice(payload);
        Ok(self.connection.send_datagram(packet.freeze())?)
    }

    pub async fn recv(&self) -> Result<Bytes> {
        let bytes = self.inbox.recv().await?;
        if self.inbox.is_closed() {
            return Err("datagram lane closed".into());
        }
        Ok(bytes)
    }
}

pub enum Lane {
    Reliable(Reliable),
    Datagram(Datagram),
}

enum Route {
    Datagram(async_channel::Sender<Bytes>),
    Incoming(oneshot::Sender<RoomRecvStream>),
}

enum Command {
    Register(LaneId, Route, oneshot::Sender<()>),
    Remove(LaneId),
}

struct Registration(LaneId, mpsc::UnboundedSender<Command>);

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = self.1.send(Command::Remove(self.0));
    }
}

#[derive(Clone)]
pub struct RoomMux {
    endpoint: Option<Arc<PeerEndpoint>>,
    connection: RoomConnection,
    commands: mpsc::UnboundedSender<Command>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct LaneRequest<T> {
    #[serde(flatten)]
    lane: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_session: Option<String>,
}

pub struct Offer {
    pub agent_session: Option<String>,
    mux: RoomMux,
    id: LaneId,
    send: RoomSendStream,
    recv: RoomRecvStream,
    spec: LaneSpec,
}

type Handler = Arc<dyn Fn(OpenLane, Offer) -> BoxFuture<'static, Result<()>> + Send + Sync>;

impl RoomMux {
    pub fn is_closed(&self) -> bool {
        self.connection.close_reason().is_some() || self.commands.is_closed()
    }

    pub async fn connect(endpoint: &PeerEndpoint, peer: &str, routes: &RoomRoutes) -> Result<Self> {
        let connection = endpoint
            .connect_routes_alpn(peer, routes, ROOM_ALPN_V3)
            .await?;
        Ok(Self::client(connection, Some(Arc::new(endpoint.clone()))))
    }

    fn client(connection: RoomConnection, endpoint: Option<Arc<PeerEndpoint>>) -> Self {
        let (commands, rx) = mpsc::unbounded_channel();
        let guest = connection.clone();
        tokio::spawn(async move {
            if let Err(error) = dispatch(guest, rx, None).await {
                log::debug!("Room plugin connection ended: {error}");
            }
        });
        Self {
            endpoint,
            connection,
            commands,
        }
    }

    pub async fn serve<F, Fut>(connection: RoomConnection, handler: F) -> Result<()>
    where
        F: Fn(OpenLane, Offer) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let (commands, rx) = mpsc::unbounded_channel();
        let mux = Self {
            endpoint: None,
            connection: connection.clone(),
            commands,
        };
        dispatch(
            connection,
            rx,
            Some((
                mux,
                Arc::new(move |open, offer| Box::pin(handler(open, offer))),
            )),
        )
        .await
    }

    pub async fn single_offer(connection: RoomConnection) -> Result<(OpenLane, Offer)> {
        let (send, recv) = connection.accept_bi().await?;
        Self::client(connection, None).read_offer(send, recv).await
    }

    async fn read_offer(
        self,
        send: RoomSendStream,
        mut recv: RoomRecvStream,
    ) -> Result<(OpenLane, Offer)> {
        let LaneRequest {
            lane,
            agent_session,
        }: LaneRequest<OpenLane> = room_recv_limited(&mut recv, 1024 * 1024).await?;
        let offer = Offer {
            mux: self,
            id: LaneId(recv.id().index()),
            send,
            recv,
            spec: lane.spec,
            agent_session,
        };
        Ok((lane, offer))
    }

    async fn register(&self, id: LaneId, route: Route) -> Result<Registration> {
        let (tx, rx) = oneshot::channel();
        self.commands.send(Command::Register(id, route, tx))?;
        let registration = Registration(id, self.commands.clone());
        rx.await?;
        Ok(registration)
    }

    async fn request(
        &self,
        open: &OpenLane,
        agent_session: Option<&str>,
    ) -> Result<(Offer, RoutePlan)> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        room_send(
            &mut send,
            &LaneRequest {
                lane: open,
                agent_session: agent_session.map(str::to_owned),
            },
        )
        .await?;
        let LaneGrant { id, route } =
            room_recv_limited::<_, Option<LaneGrant>>(&mut recv, 1024 * 1024)
                .await?
                .ok_or("Room plugin lane denied")?;
        if id.0 != recv.id().index() {
            return Err("lane grant does not match stream".into());
        }
        Ok((
            Offer {
                agent_session: None,
                mux: self.clone(),
                id,
                send,
                recv,
                spec: open.spec,
            },
            route,
        ))
    }

    pub async fn open(&self, open: OpenLane) -> Result<Lane> {
        self.open_for(open, None).await
    }

    pub async fn open_for(&self, open: OpenLane, agent_session: Option<&str>) -> Result<Lane> {
        if matches!(open.spec, LaneSpec::Bulk { .. }) {
            return Err("use bulk transfer".into());
        }
        let (offer, route) = self.request(&open, agent_session).await?;
        match route {
            RoutePlan::Home => offer.establish(false).await,
            route => {
                Self::open_delegated(
                    self.endpoint.as_deref().ok_or("nested delegation")?,
                    open,
                    route,
                )
                .await
            }
        }
    }

    pub async fn audience_join(
        endpoint: &PeerEndpoint,
        route: RoutePlan,
    ) -> Result<AudienceStream> {
        let RoutePlan::EdgeFanout {
            peer_id,
            routes,
            alpn,
            grant_token,
            ..
        } = route
        else {
            return Err("missing audience route".into());
        };
        if alpn != AUDIENCE_ALPN {
            return Err("unsupported audience ALPN".into());
        }
        routes.validate()?;
        let connection = endpoint
            .connect_delegated(peer_id.as_str(), &routes, alpn.as_bytes())
            .await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        room_send(
            &mut send,
            &AudienceJoin {
                grant_token,
                direction: Direction::FromHome,
            },
        )
        .await?;
        if !room_recv_limited::<_, bool>(&mut recv, 5).await? {
            return Err("audience grant denied".into());
        }
        let mut audience = AudienceStream::from_publisher(connection, recv);
        audience._join = Some(send);
        Ok(audience)
    }

    pub async fn open_delegated(
        endpoint: &PeerEndpoint,
        open: OpenLane,
        route: RoutePlan,
    ) -> Result<Lane> {
        let RoutePlan::Delegated {
            peer_id,
            routes,
            alpn,
            grant_token,
            ..
        } = route
        else {
            return Err("missing delegated route".into());
        };
        if alpn != DELEGATED_ALPN {
            return Err("unsupported delegated ALPN".into());
        }
        routes.validate()?;
        let connection = endpoint
            .connect_delegated(peer_id.as_str(), &routes, alpn.as_bytes())
            .await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        room_send(&mut send, &grant_token).await?;
        send.finish()?;
        if !room_recv_limited::<_, bool>(&mut recv, 5).await? {
            return Err("delegated grant denied".into());
        }
        let mux = Self::client(connection, None);
        let (offer, route) = mux.request(&open, None).await?;
        if !matches!(route, RoutePlan::Home) {
            return Err("nested delegation".into());
        }
        offer.establish(false).await
    }

    pub async fn bulk(&self, open: OpenLane) -> Result<RoomRecvStream> {
        let LaneSpec::Bulk { .. } = open.spec else {
            return Err("expected bulk lane".into());
        };
        let (mut offer, RoutePlan::Home) = self.request(&open, None).await? else {
            return Err("bulk must stay on Home".into());
        };
        let (tx, rx) = oneshot::channel();
        let _registration = self.register(offer.id, Route::Incoming(tx)).await?;
        offer.send.write_all(&header(offer.id)?).await?;
        tokio::select! {
            stream = rx => {
                let stream = stream?;
                offer.send.finish()?;
                Ok(stream)
            }
            _ = offer.recv.read_u8() => Err("bulk control closed before stream arrived".into()),
        }
    }
}

impl Offer {
    pub async fn redirect(mut self, route: RoutePlan) -> Result<()> {
        room_send(&mut self.send, &Some(LaneGrant { id: self.id, route })).await?;
        Ok(self.send.finish()?)
    }

    pub async fn deny(mut self) -> Result<()> {
        room_send(&mut self.send, &None::<LaneGrant>).await?;
        self.send.finish()?;
        if self.mux.connection.alpn() == DELEGATED_ALPN.as_bytes() {
            self.send.stopped().await?;
        }
        Ok(())
    }

    async fn grant(&mut self) -> Result<()> {
        room_send(
            &mut self.send,
            &Some(LaneGrant {
                id: self.id,
                route: RoutePlan::Home,
            }),
        )
        .await?;
        if read_id(&mut self.recv).await? != self.id {
            return Err("lane ID mismatch".into());
        }
        Ok(())
    }

    pub async fn send_bulk(mut self, source: &mut (impl AsyncRead + Unpin)) -> Result<()> {
        self.grant().await?;
        let mut stream = self.mux.connection.open_uni().await?;
        stream.write_all(&header(self.id)?).await?;
        tokio::io::copy(source, &mut stream).await?;
        stream.finish()?;
        self.recv.read_to_end(0).await?;
        stream.stopped().await?;
        Ok(())
    }

    pub async fn accept(self) -> Result<Lane> {
        self.establish(true).await
    }

    async fn handshake(&mut self, home: bool, prefix: &[u8]) -> Result<()> {
        if home {
            self.grant().await
        } else {
            Ok(self.send.write_all(prefix).await?)
        }
    }

    async fn establish(mut self, home: bool) -> Result<Lane> {
        let prefix = header(self.id)?;
        match self.spec {
            LaneSpec::Reliable { direction } => {
                self.handshake(home, &prefix).await?;
                if home {
                    self.send.write_all(&prefix).await?;
                } else if read_id(&mut self.recv).await? != self.id {
                    return Err("reliable lane ID mismatch".into());
                }
                Ok(Lane::Reliable(Reliable {
                    id: self.id,
                    send: self.send,
                    recv: self.recv,
                    direction,
                    home,
                }))
            }
            LaneSpec::Datagram => {
                let (tx, inbox) = async_channel::bounded(1);
                let registration = self.mux.register(self.id, Route::Datagram(tx)).await?;
                self.handshake(home, &prefix).await?;
                let mut control = self.recv;
                let closed = inbox.clone();
                let monitor = tokio::spawn(async move {
                    let _ = control.read_u8().await;
                    closed.close();
                });
                Ok(Lane::Datagram(Datagram {
                    connection: self.mux.connection,
                    prefix,
                    inbox,
                    control: self.send,
                    _registration: registration,
                    monitor,
                }))
            }
            LaneSpec::Bulk { .. } => Err("use bulk transfer".into()),
            LaneSpec::Media => Err("use media lane".into()),
        }
    }
}

async fn dispatch(
    connection: RoomConnection,
    mut commands: mpsc::UnboundedReceiver<Command>,
    home: Option<(RoomMux, Handler)>,
) -> Result<()> {
    let mut routes = HashMap::new();
    let mut tasks = JoinSet::<Result<()>>::new();
    let mut incoming = FuturesUnordered::new();
    loop {
        tokio::select! {
            accepted = connection.accept_bi() => {
                let (send, recv) = accepted?;
                let Some((mux, handler)) = &home else { continue };
                let mux = mux.clone();
                let handler = handler.clone();
                tasks.spawn(async move {
                    let (open, offer) = mux.read_offer(send, recv).await?;
                    handler(open, offer).await
                });
            }
            accepted = connection.accept_uni() => {
                let mut stream = accepted?;
                incoming.push(async move {
                    let id = read_id(&mut stream).await?;
                    Result::Ok((id, stream))
                });
            }
            Some(result) = incoming.next() => {
                if let Ok((id, stream)) = result && matches!(routes.get(&id), Some(Route::Incoming(_)))
                    && let Some(Route::Incoming(tx)) = routes.remove(&id) {
                    let _ = tx.send(stream);
                }
            }
            packet = connection.read_datagram() => {
                let bytes = packet?;
                if let Some((id, offset)) = decode(&bytes)
                    && let Some(Route::Datagram(tx)) = routes.get(&id) {
                    let _ = tx.force_send(bytes.slice(offset..));
                }
            }
            command = commands.recv() => match command {
                Some(Command::Register(id, route, ready)) => {
                    routes.insert(id, route);
                    let _ = ready.send(());
                }
                Some(Command::Remove(id)) => { routes.remove(&id); }
                None => return Ok(()),
            },
            Some(result) = tasks.join_next() => match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::debug!("Room plugin lane ended: {error}"),
                Err(error) => log::warn!("Room plugin lane task failed: {error}"),
            }
        }
    }
}
