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
    RoomWatermark,
};
use maka_agent_native::RoomJoinSource;
use maka_agent_state::room::guest::{
    ActiveMembership, BeginJoin, Change, Completion, Deny, Home, Joined, JoinedRoom, JoinedState,
    Resume, Settle, Update, room_uri,
};
use maka_remote_pairing::DeviceIdentity;
use std::result::Result as StdResult;
use std::sync::{OnceLock, RwLock, Weak};
use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::Duration};
use tokio::sync::OnceCell;
use tokio_util::task::AbortOnDropHandle;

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
    routes: RoomRoutes,
    client: OnceCell<(PeerEndpoint, RoomClient)>,
}

struct Guest {
    receiver: Arc<RwLock<Option<RoomReceiver>>>,
    host: OnceLock<Weak<Host>>,
    direct: OnceCell<(RoomRoutes, AbortOnDropHandle<Result<()>>)>,
    stop: tokio_util::sync::CancellationToken,
    data: DataWriter,
    root: PathBuf,
    links: Mutex<HashMap<String, Arc<Link>>>,
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.stop.cancel();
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
                receiver: Default::default(),
                host: Default::default(),
                direct: Default::default(),
                stop: tokio_util::sync::CancellationToken::new(),
                data,
                root,
                links: Default::default(),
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

    pub fn home(&self) -> Result<RoomHome> {
        let guest = &self.guest;
        let host = guest
            .host
            .get()
            .and_then(Weak::upgrade)
            .ok_or("Room Host unavailable")?;
        let receiver = guest.receiver()?;
        Ok(RoomHome {
            host,
            owner: receiver.run_owner()?,
            data: guest.data.clone(),
            receiver: Some(guest.receiver.clone()),
        })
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
        let (title, session_id, membership_id) = if let Some((id, title)) = existing {
            (
                title,
                Some(room_uri(&invite.home_root_id, &invite.room_id)),
                Some(id),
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
            (result?, None, None)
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
        })
    }

    pub async fn join(
        &self,
        uri: &str,
        name: &str,
        local_session_id: Option<String>,
    ) -> Result<String> {
        let invite = RoomInvite::parse(uri, now_ms())?;
        self.join_invite(invite, uri, name, local_session_id).await
    }

    async fn join_invite(
        &self,
        invite: RoomInvite,
        uri: &str,
        name: &str,
        local_session_id: Option<String>,
    ) -> Result<String> {
        let home = Home {
            peer_id: invite.home_peer_id,
            root_id: invite.home_root_id,
        };
        let join = self
            .guest
            .data
            .write(BeginJoin {
                home: home.clone(),
                invite_id: invite.invite_id,
                room_id: invite.room_id,
                room_title: invite.room_title,
                home_name: invite.host_name,
                mode: invite.mode.as_str().into(),
                routes_json: serde_json::to_string(&invite.routes)?,
                local_session_id: local_session_id
                    .as_deref()
                    .map(validate_pairing_name)
                    .transpose()?
                    .map(str::to_owned),
                human_display_name: validate_pairing_name(name)?.to_owned(),
                at: now_ms() as i64,
            })
            .await?;
        let id = if let Some(id) = join.membership_id {
            id
        } else {
            let (_link, client) = self
                .guest
                .link(&join.key_file, &home.peer_id, invite.routes)
                .await?;
            let result = client
                .redeem(uri, &join.join_id, &join.human_display_name, join.agent)
                .await;
            let id = match result {
                Ok(id) => id,
                Err(error) => {
                    if error.is::<super::Denied>() {
                        let key = self.guest.data.write(Deny(join.join_id)).await?;
                        self.guest.cleanup(key).await?;
                    }
                    return Err(error);
                }
            };
            self.guest
                .update(&id, Change::Activate(join.join_id))
                .await?;
            id
        };
        self.subscribe(id.clone());
        Ok(id)
    }

    pub async fn connection(&self, id: &str) -> Result<RoomClient> {
        let room = self
            .joined(id)
            .await?
            .filter(|room| room.state == JoinedState::Active)
            .ok_or("inactive room membership")?;
        Ok(self.guest.open(&room).await?.1)
    }

    async fn begin_leave(&self, id: &str) -> Result<()> {
        self.guest.update(id, Change::Leave).await?;
        self.subscriptions.lock().unwrap().remove(id);
        Ok(())
    }

    pub async fn leave(&self, id: &str) -> Result<()> {
        self.begin_leave(id).await?;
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
                while let Err(error) = guest.follow(&id, &mut delay).await {
                    log::warn!("Room membership {id} disconnected: {error}");
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(60));
                }
                if let Some(subscriptions) = owner.upgrade() {
                    subscriptions.lock().unwrap().remove(&id);
                }
            }))
        });
    }
}

impl Guest {
    fn receiver(&self) -> Result<RoomReceiver> {
        self.receiver
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| "Agent unavailable".into())
    }

    async fn link(
        &self,
        key: &str,
        peer: &str,
        routes: RoomRoutes,
    ) -> Result<(Arc<Link>, RoomClient)> {
        let (link, replaced) = {
            let mut links = self.links.lock().unwrap();
            if let Some(link) = links.get(key)
                && link.routes == routes
                && link
                    .client
                    .get()
                    .is_none_or(|(_, c)| c.0.close_reason().is_none())
            {
                (link.clone(), None)
            } else {
                let link = Arc::new(Link {
                    routes,
                    client: OnceCell::new(),
                });
                let old = links.insert(key.to_owned(), link.clone());
                (link, old)
            }
        };
        if let Some(old) = replaced
            && let Some((endpoint, _)) = old.client.get()
        {
            endpoint.close().await;
        }
        let (_, client) = link
            .client
            .get_or_try_init(|| async {
                let path = self.root.join(key);
                let identity =
                    tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path))
                        .await??;
                let endpoint = PeerEndpoint::bind_room(&identity, &link.routes).await?;
                match endpoint.connect_room(peer, &link.routes).await {
                    Ok(connection) => Result::Ok((endpoint, RoomClient(connection))),
                    Err(error) => {
                        endpoint.close().await;
                        Err(error)
                    }
                }
            })
            .await?;
        let client = client.clone();
        Ok((link, client))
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

    async fn cleanup(&self, key: Option<String>) -> Result<()> {
        if let Some(key) = key {
            let old = self.links.lock().unwrap().remove(&key);
            if let Some(old) = old
                && let Some((endpoint, _)) = old.client.get()
            {
                endpoint.close().await;
            }
            let path = self.root.join(key);
            if let Err(error) = tokio::fs::remove_file(&path).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    async fn finish_leave(&self, id: &str, room: &JoinedRoom) -> Result<()> {
        let (_link, client) = self.open(room).await?;
        match client.leave(id).await {
            Ok(()) => {}
            Err(error) if error.is::<super::Denied>() => {}
            Err(error) => return Err(error),
        }
        self.cleanup(self.update(id, Change::Revoke).await?).await
    }

    async fn follow(&self, id: &str, delay: &mut Duration) -> Result<()> {
        let room = self
            .data
            .query(Joined(id.to_owned()))
            .await?
            .ok_or("unknown room membership")?;
        match room.state {
            JoinedState::Revoked => return Ok(()),
            JoinedState::Leaving => {
                return self.finish_leave(id, &room).await;
            }
            JoinedState::Active => {}
        }
        let (_link, client) = self.open(&room).await?;
        let Some(session) = room.local_session_id else {
            return self.consume(id, delay, &client).await;
        };
        let mut changes = self.data.subscribe_session(&session)?;
        let completions = async {
            loop {
                while let Some((op_id, terminal)) = self.data.query(Completion(id.into())).await? {
                    client
                        .call::<()>(Stream::Complete {
                            membership_id: id.into(),
                            op_id,
                            terminal,
                        })
                        .await?;
                    self.data.write(Settle(id.into(), op_id)).await?;
                }
                changes.changed().await?;
            }
        };
        tokio::select! {
            result=self.consume(id,delay,&client)=>result,
            result=completions=>result,
        }
    }

    async fn consume(&self, id: &str, delay: &mut Duration, client: &RoomClient) -> Result<()> {
        let mut events = client.events(id).await?;
        loop {
            let event = events.next().await?;
            match event {
                MemberEvent::Wake {
                    op_id,
                    message_id,
                    hop,
                } => {
                    self.receiver()?.wake(id, op_id, message_id, hop).await?;
                    events.ack().await?;
                }
                MemberEvent::Title(title) => {
                    self.update(id, Change::Title(title)).await?;
                    events.ack().await?;
                }
                MemberEvent::Revoked => {
                    let key = self.update(id, Change::Revoke).await?;
                    let ack = async {
                        events.ack().await?;
                        events.0.reader_mut().read_to_end(0).await?;
                        Result::Ok(())
                    }
                    .await;
                    self.cleanup(key).await?;
                    return ack;
                }
            }
            *delay = Duration::from_secs(1);
        }
    }
}

impl maka_agent_native::RoomNetwork for GuestRooms {
    fn bind(&self, receiver: RoomReceiver) {
        *self.guest.receiver.write().unwrap() = Some(receiver);
    }
    fn direct_only(&self) -> StdResult<bool, String> {
        Ok(self
            .home()
            .map_err(|e| e.to_string())?
            .host
            .room_relays()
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
            self.connection(id)
                .await
                .map_err(|e| e.to_string())?
                .request(id, request)
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn publish<'a>(
        &'a self,
        id: &'a str,
        post: Publication,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, StdResult<String, String>> {
        Box::pin(async move {
            self.connection(id)
                .await
                .map_err(|e| e.to_string())?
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
            self.connection(id)
                .await
                .map_err(|e| e.to_string())?
                .read_attachment(id, message, file)
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn join<'a>(
        &'a self,
        uri: &'a str,
        name: &'a str,
        session: Option<String>,
        source: RoomJoinSource,
    ) -> BoxFuture<'a, StdResult<RoomJoined, String>> {
        Box::pin(async move {
            let invite = RoomInvite::parse(uri, now_ms()).map_err(|e| e.to_string())?;
            if matches!(source, RoomJoinSource::JoinRoom)
                && invite.mode == RoomMode::ChatOnly
                && session.is_some()
            {
                return Err("A chat-only Room invite cannot bind an Agent".into());
            }
            let session_id = room_uri(&invite.home_root_id, &invite.room_id);
            let membership_id = self
                .join_invite(invite, uri, name, session)
                .await
                .map_err(|e| e.to_string())?;
            Ok(RoomJoined {
                session_id,
                membership_id,
            })
        })
    }
    fn leave<'a>(&'a self, id: &'a str) -> BoxFuture<'a, StdResult<(), String>> {
        Box::pin(async move {
            self.begin_leave(id).await.map_err(|e| e.to_string())?;
            self.subscribe(id.to_owned());
            Ok(())
        })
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
            let relays = home.host.room_relays();
            let routes = if relays.is_empty() {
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
            } else {
                RoomRoutes {
                    relays,
                    direct_addrs: Vec::new(),
                }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::io::AsyncWriteExt as _;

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
}
