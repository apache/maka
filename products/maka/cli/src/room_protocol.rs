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

mod guest;
pub use guest::GuestRooms;
use maka_agent_facts::{
    attachment::StorageRef,
    durable::{RunOwner, Terminal},
};
use maka_agent_native::{Publication, RoomReceiver};
pub use maka_agent_state::room::{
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
    room_invite::{RoomInvite, RoomMode, RoomRoutes},
    validate_pairing_name,
};
use maka_remote_transport::{
    PeerEndpoint, PeerStream, ROOM_ALPN, Result, RoomConnection, host::HostPeerTransport,
    room_link_metrics, room_recv, room_recv_limited, room_send,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncWriteExt, join},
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
    Request {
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
    Leave {
        membership_id: String,
    },
}

#[derive(Serialize, Deserialize, Debug)]
struct Denied;
impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Room request denied")
    }
}
impl std::error::Error for Denied {}

#[derive(Clone)]
pub struct RoomHome {
    receiver: Option<Arc<std::sync::RwLock<Option<RoomReceiver>>>>,
    host: Arc<Host>,
    data: DataWriter,
    owner: RunOwner,
}

impl RoomHome {
    pub fn new(host: Arc<Host>, data: DataWriter, owner: RunOwner) -> Self {
        Self {
            host,
            data,
            owner,
            receiver: None,
        }
    }
    fn receiver(&self) -> Option<RoomReceiver> {
        self.receiver
            .as_ref()
            .and_then(|slot| slot.read().unwrap().clone())
    }
    fn rooms(&self) -> RoomStore {
        RoomStore::new(self.data.clone(), self.owner.clone())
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
        if max_uses == 0 {
            return Err("Invite must allow at least one use".into());
        }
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
        let home = self.clone();
        transport.with_alpn(ROOM_ALPN, move |connection| home.clone().serve(connection))
    }

    pub async fn bind_direct(
        &self,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<(RoomRoutes, tokio::task::JoinHandle<Result<()>>)> {
        let endpoint =
            PeerEndpoint::bind_direct(self.host.device_identity(), vec![ROOM_ALPN.to_vec()])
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
                            let _ = incoming.refuse();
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
        const MAX_REQUEST_STREAMS: usize = 32;
        const MAX_SUBSCRIPTION_STREAMS: usize = 256;
        let peer = hex::encode(connection.remote_id().as_bytes());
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
                        if let Err(error) = home.dispatch(&peer, request, &mut io).await {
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

    async fn dispatch(&self, peer: &str, request: Stream, io: &mut PeerStream) -> Result<()> {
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
                if let Some(hint) = &agent {
                    validate_pairing_name(&hint.session_id)?;
                    validate_pairing_name(&hint.title)?;
                }
                let guest = Redemption {
                    peer: peer.into(),
                    join_id: validate_pairing_name(&join_id)?.into(),
                    name: validate_pairing_name(&name)?.into(),
                    agent,
                };
                reply(io, rooms.redeem(id, hash, guest).await).await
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
            Stream::Leave { membership_id } => {
                reply(
                    io,
                    rooms.revoke_member(&membership_id, Some(peer.into())).await,
                )
                .await
            }
            Stream::Request {
                membership_id,
                request,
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
                    result => reply(io, result).await,
                }
            }
            Stream::Events { membership_id } => {
                match rooms.membership(peer, &membership_id).await {
                    Ok(member) => self.events(member, io).await,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::SessionNotFound
                        ) =>
                    {
                        room_send(io, &MemberEvent::Revoked).await?;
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

    async fn events(&self, member: Membership, io: &mut PeerStream) -> Result<()> {
        let mut changes = self.data.subscribe_session(&member.room)?;
        loop {
            let pending = match member.pending(&self.data).await {
                Ok(pending) => pending,
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::SessionNotFound
                    ) =>
                {
                    room_send(io, &MemberEvent::Revoked).await?;
                    let _ = room_recv_limited::<_, ()>(&mut *io, 16).await;
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            if let Some((id, event)) = pending {
                room_send(io, &event).await?;
                let revoked = {
                    let ack = room_recv_limited::<_, ()>(&mut *io, 16);
                    tokio::pin!(ack);
                    loop {
                        tokio::select! {
                            result=&mut ack=>{result?;break false;}
                            update=changes.changed(), if event!=MemberEvent::Revoked=>{
                                update?;
                                if member.is_revoked(&self.data).await? {
                                    break true;
                                }
                            }
                        }
                    }
                };
                if revoked {
                    room_send(io, &MemberEvent::Revoked).await?;
                    let _ = room_recv_limited::<_, ()>(&mut *io, 16).await;
                    return Ok(());
                }
                member.ack(&self.data, id).await?;
                if event == MemberEvent::Revoked {
                    return Ok(());
                }
            } else {
                tokio::select! {
                    _=io.writer().stopped()=>return Ok(()),
                    change=changes.changed()=>change?,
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
    pub async fn redeem(
        &self,
        uri: &str,
        join_id: &str,
        name: &str,
        agent: Option<AgentHint>,
    ) -> Result<String> {
        self.call(Stream::Redeem {
            uri: uri.into(),
            join_id: join_id.into(),
            name: name.into(),
            agent,
        })
        .await
    }
    pub async fn request(&self, id: &str, request: RoomRequest) -> Result<RoomProjection> {
        self.call(Stream::Request {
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
        Ok(Events(
            self.open(Stream::Events {
                membership_id: id.into(),
            })
            .await?,
        ))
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

pub struct Events(PeerStream);
impl Events {
    pub async fn next(&mut self) -> Result<MemberEvent> {
        room_recv(&mut self.0).await
    }
    pub async fn ack(&mut self) -> Result<()> {
        room_send(&mut self.0, &()).await
    }
}
