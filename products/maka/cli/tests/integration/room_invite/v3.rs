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
use futures_util::future::BoxFuture;
use maka_agent_native::RoomNetwork;
use maka_cli::{
    direct_listener::DirectAlpnListener,
    room_protocol::{CoreRequest, PluginClient, ROOM_ALPNS, SpacePlugin},
};
use maka_remote_transport::{
    ROOM_ALPN_V3, Result,
    mux::{Datagram, Lane, Reliable},
};
use maka_room_runtime::{Direction, LaneSpec, MemberId, OpenLane, RoomLayout, SpaceId};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Game {
    client: PathBuf,
    hash: [u8; 32],
    requests: AtomicUsize,
}

impl SpacePlugin for Game {
    fn accepts(&self, spec: LaneSpec) -> bool {
        matches!(
            spec,
            LaneSpec::Datagram
                | LaneSpec::Reliable {
                    direction: Direction::Duplex | Direction::FromHome
                }
        )
    }

    fn client_asset(&self, hash: &[u8; 32]) -> Option<PathBuf> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        (*hash == self.hash || *hash == [42; 32]).then(|| self.client.clone())
    }

    fn serve<'a>(&'a self, open: OpenLane, lane: &'a mut Lane) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let tag = open.space.as_str().as_bytes()[0];
            match lane {
                Lane::Reliable(stream) => {
                    if open.spec != DUPLEX {
                        return stream.write_all(&[tag]).await;
                    }
                    let mut buffer = [0; 4096];
                    while let Some(n) = stream.read(&mut buffer).await? {
                        if buffer[0] == 0xff {
                            panic!("Room plugin panic requested by test");
                        }
                        stream.write_all(&buffer[..n]).await?;
                    }
                    Ok(())
                }
                Lane::Datagram(channel) => loop {
                    let bytes = channel.recv().await?;
                    if bytes[0] != tag {
                        return Err("wrong Space".into());
                    }
                    channel.send(&bytes)?;
                },
            }
        })
    }
}

const DUPLEX: LaneSpec = LaneSpec::Reliable {
    direction: Direction::Duplex,
};

fn request(room: &str, member: &str, space: &str, spec: LaneSpec) -> OpenLane {
    OpenLane {
        room: room.into(),
        member: MemberId::new(member).unwrap(),
        space: SpaceId::new(space).unwrap(),
        spec,
    }
}

async fn assert_denied(client: &PluginClient, open: OpenLane) {
    let Err(error) = client.open(open).await else {
        panic!("unexpected grant")
    };
    assert_eq!(error.to_string(), "Room plugin lane denied");
}

struct GameLanes {
    stream: Reliable,
    packets: Datagram,
    tag: u8,
}

impl GameLanes {
    async fn open(client: &PluginClient, room: &str, member: &str, space: &str) -> Result<Self> {
        let (Lane::Reliable(stream), Lane::Datagram(packets)) = tokio::try_join!(
            client.open(request(room, member, space, DUPLEX)),
            client.open(request(room, member, space, LaneSpec::Datagram)),
        )?
        else {
            panic!("wrong lane kind")
        };
        let too_large = vec![0; packets.max_payload()? + 1];
        assert_eq!(
            packets.send(&too_large).unwrap_err().to_string(),
            "datagram exceeds path MTU"
        );
        Ok(Self {
            stream,
            packets,
            tag: space.as_bytes()[0],
        })
    }

    async fn exchange(&mut self, frame: u8) -> Result<()> {
        let payload = [self.tag, frame, 0, 255, 128, 1, 0];
        self.packets.send(&payload)?;
        self.stream.write_all(&payload).await?;
        let mut buf = [0; 7];
        let mut offset = 0;
        while offset < buf.len() {
            offset += self
                .stream
                .read(&mut buf[offset..])
                .await?
                .ok_or("early EOF")?;
        }
        assert_eq!(buf, payload);
        assert_eq!(self.packets.recv().await?.as_ref(), payload);
        Ok(())
    }

    async fn terminated(&mut self) {
        let (stream, packet) = tokio::join!(
            async { self.stream.read(&mut [0]).await },
            self.packets.recv()
        );
        assert!(stream.is_err());
        assert!(packet.is_err());
        assert!(self.packets.send(&[self.tag]).is_err());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_hosts_multiplex_spaces_cache_and_revoke_live_lanes() -> Result<()> {
    timeout(Duration::from_secs(60), scenario_v3()).await?
}

async fn scenario_v3() -> Result<()> {
    let a = Sandbox::new().await?;
    let b = Sandbox::new().await?;
    let (host, store) = machine(&a).await;
    let (guest_host, guest_store) = machine(&b).await;
    assert_ne!(host.root_id(), guest_host.root_id());
    let owner = RunOwner {
        deployment: host.source().deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()]))?,
    };
    let data = store.data_writer()?;
    let rooms = RoomStore::new(data.clone(), owner.clone());
    let home = RoomHome::new(host.clone(), data.clone(), owner);
    let guest = GuestRooms::new(guest_store.data_writer()?, b.root.clone());
    guest.set_host(&guest_host);
    let mut layout: RoomLayout = serde_json::from_value(json!({
        "primary":"one", "bindings":[], "spaces":[
          {"id":"one","package":"test.game","entry":"main","config":{"private":"secret"},"authority":"home"},
          {"id":"two","package":"test.game","entry":"main","config":{},"authority":"home"}
        ]
    }))?;
    let source = b"export const controller = () => 42;\n".repeat(32768);
    let game = Arc::new(Game {
        client: a.root.join("client.js"),
        hash: Sha256::digest(&source).into(),
        requests: AtomicUsize::new(0),
    });
    tokio::fs::write(&game.client, &source).await?;
    home.register_plugin(
        layout.spaces[0].package.clone(),
        "main".into(),
        game.clone(),
    );
    let stop = CancellationToken::new();
    let (routes, serving) = home.bind_direct(stop.clone()).await?;
    for id in ["room-a", "room-b", "chat-only"] {
        store
            .create_session(id, id, &json!({"title":id,"kind":"room"}), 1)
            .await?;
        data.write(rooms.create_with_layout(id.into(), layout.clone()))
            .await?;
    }
    let join = |room: &'static str, mode| {
        let routes = routes.clone();
        let home = &home;
        let guest = &guest;
        async move {
            let expires =
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 120_000;
            let uri = home.issue(room, "Home", mode, routes, 1, expires).await?;
            guest.join(&uri, "Ada", None).await
        }
    };
    let ma = join("room-a", RoomMode::Collaborate).await?;
    let mb = join("room-b", RoomMode::Collaborate).await?;
    let chat = join("chat-only", RoomMode::ChatOnly).await?;
    let core = guest.core(&ma, CoreRequest::Read).await?;
    assert_eq!(core.layout.spaces[0].config, json!({}));
    assert_eq!(
        rooms.core("room-a").await?.layout.spaces[0].config,
        json!({"private":"secret"})
    );
    let client = guest.plugins(&ma).await?;
    let open = |space, spec| request("room-a", &ma, space, spec);
    let (mut one, mut two, mut other) = tokio::try_join!(
        GameLanes::open(&client, "room-a", &ma, "one"),
        GameLanes::open(&client, "room-a", &ma, "two"),
        GameLanes::open(&client, "room-b", &mb, "one"),
    )?;
    let Lane::Reliable(mut spectator) = client
        .open(open(
            "one",
            LaneSpec::Reliable {
                direction: Direction::FromHome,
            },
        ))
        .await?
    else {
        unreachable!()
    };
    assert_eq!(
        spectator.write_all(b"input").await.unwrap_err().to_string(),
        "receive-only lane"
    );
    let mut tag = [0];
    assert_eq!(spectator.read(&mut tag).await?, Some(1));
    assert_eq!(tag, *b"o");
    for denied in [
        open("missing", DUPLEX),
        open(
            "one",
            LaneSpec::Reliable {
                direction: Direction::ToHome,
            },
        ),
        request("room-b", &ma, "one", DUPLEX),
        request("chat-only", &chat, "one", LaneSpec::Datagram),
    ] {
        assert_denied(&client, denied).await;
    }
    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / 60.0));
    for frame in 0..60 {
        tick.tick().await;
        tokio::try_join!(
            one.exchange(frame),
            two.exchange(frame),
            other.exchange(255 - frame)
        )?;
    }
    let fetch = |sha256| client.fetch(open("one", LaneSpec::Bulk { sha256 }));
    let path = fetch(game.hash).await?;
    assert!(path.starts_with(&b.root));
    assert_eq!(tokio::fs::read(&path).await?, source);
    assert_eq!(fetch(game.hash).await?, path);
    tokio::fs::write(&path, b"tampered").await?;
    assert_eq!(
        fetch(game.hash).await.unwrap_err().to_string(),
        "Cached Room client SHA-256 mismatch"
    );
    assert_eq!(game.requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        fetch([42; 32]).await.unwrap_err().to_string(),
        "Room client SHA-256 mismatch"
    );
    assert!(!tokio::fs::try_exists(path.with_file_name(hex::encode([42; 32]))).await?);
    assert!(fetch(Sha256::digest(b"secret").into()).await.is_err());

    let mut previous = two.stream.id;
    layout.spaces.pop();
    data.write(rooms.set_layout_statement("room-a".into(), layout))
        .await?;
    timeout(Duration::from_secs(2), two.terminated()).await?;
    assert_denied(&client, open("two", DUPLEX)).await;
    tokio::try_join!(one.exchange(61), other.exchange(62))?;
    let mut held = Vec::new();
    for _ in 0..65 {
        let Lane::Reliable(stream) = client.open(open("one", DUPLEX)).await? else {
            unreachable!()
        };
        assert!(stream.id.0 > previous.0);
        previous = stream.id;
        held.push(stream);
    }
    let mut later = GameLanes::open(&client, "room-a", &ma, "one").await?;
    later.exchange(63).await?;
    home.kick(&ma).await?;
    timeout(Duration::from_secs(2), async {
        tokio::join!(one.terminated(), later.terminated())
    })
    .await?;
    assert_denied(&client, open("one", DUPLEX)).await;
    assert_denied(&client, open("one", LaneSpec::Datagram)).await;
    other.exchange(64).await?;
    data.write(rooms.remove_members_statement("room-b".into(), vec![format!("guest_human_{mb}")]))
        .await?;
    timeout(Duration::from_secs(2), other.terminated()).await?;
    stop.cancel();
    serving.await??;
    host.shutdown().await?;
    guest_host.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plugin_connection_recovers_and_isolates_lane_and_room_failures() -> Result<()> {
    timeout(Duration::from_secs(60), async {
        let a = Sandbox::new().await?;
        let b = Sandbox::new().await?;
        let (host, store) = machine(&a).await;
        let (guest_host, guest_store) = machine(&b).await;
        let owner = RunOwner {
            deployment: host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()]))?,
        };
        let data = store.data_writer()?;
        let rooms = RoomStore::new(data.clone(), owner.clone());
        let home = RoomHome::new(host.clone(), data.clone(), owner);
        let guest = GuestRooms::new(guest_store.data_writer()?, b.root.clone());
        guest.set_host(&guest_host);
        let mut layout = RoomLayout::chat();
        let game = serde_json::from_value(json!({
            "id":"game","package":"test.game","entry":"main","config":{},"authority":"home"
        }))?;
        layout.spaces.push(game);
        let source = b"export default 'game';\n".repeat(32768);
        let sha256 = Sha256::digest(&source).into();
        let asset = a.root.join("game.js");
        tokio::fs::write(&asset, &source).await?;
        home.register_plugin(
            layout.spaces[1].package.clone(),
            "main".into(),
            Arc::new(Game {
                client: asset,
                hash: sha256,
                requests: AtomicUsize::new(0),
            }),
        );
        let listener = DirectAlpnListener::new();
        let (accepted, mut connections) = tokio::sync::mpsc::unbounded_channel();
        for alpn in ROOM_ALPNS {
            let home = home.clone();
            let accepted = accepted.clone();
            listener.register(alpn, move |conn| {
                if conn.alpn() == ROOM_ALPN_V3 {
                    accepted.send(conn.clone()).unwrap();
                }
                home.clone().serve(conn)
            });
        }
        let routes = listener.ensure_routes(&host).await?;
        let expires = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 120_000;
        let join = async |id: &str| -> Result<String> {
            store
                .create_session(id, id, &json!({"kind":"room","title":id}), 1)
                .await?;
            data.write(rooms.create_with_layout(id.into(), layout.clone()))
                .await?;
            let uri = home
                .issue(
                    id,
                    "Home",
                    RoomMode::Collaborate,
                    routes.clone(),
                    1,
                    expires,
                )
                .await?;
            guest.join(&uri, "Ada", None).await
        };
        let ma = join("room-a").await?;
        let mb = join("room-b").await?;
        let chat = guest.connection(&ma).await?;
        let initial = guest.plugins(&ma).await?;
        let mut first = GameLanes::open(&initial, "room-a", &ma, "game").await?;
        first.exchange(1).await?;
        let old = connections.recv().await.unwrap();
        old.close(1u32.into(), b"disconnect v3 only");
        timeout(Duration::from_secs(2), first.terminated()).await?;
        let client = guest.plugins(&ma).await?;
        let mut a_lanes = GameLanes::open(&client, "room-a", &ma, "game").await?;
        let live = connections.recv().await.unwrap();
        assert_ne!(old.stable_id(), live.stable_id());
        assert_eq!(
            chat.0.stable_id(),
            guest.connection(&ma).await?.0.stable_id()
        );
        assert_eq!(guest.core(&ma, CoreRequest::Read).await?.layout, layout);

        let mut b_lanes = GameLanes::open(&client, "room-b", &mb, "game").await?;
        b_lanes.exchange(2).await?;
        let bulk = LaneSpec::Bulk { sha256 };
        let (path_a, path_b) = tokio::try_join!(
            client.fetch(request("room-a", &ma, "game", bulk)),
            client.fetch(request("room-b", &mb, "game", bulk))
        )?;
        assert_eq!(path_a, path_b);
        assert_eq!(tokio::fs::read(&path_a).await?, source);
        let open_a = || request("room-a", &ma, "game", DUPLEX);
        let Lane::Reliable(mut crashing) = client.open(open_a()).await? else {
            unreachable!()
        };
        crashing.write_all(&[0xff]).await?;
        assert_eq!(crashing.read(&mut [0]).await?, None);
        tokio::try_join!(a_lanes.exchange(3), b_lanes.exchange(4))?;

        data.write(rooms.post_statement(Post {
            session: "room-a".into(),
            id: "chat-1".into(),
            at: UnixMillis(2),
            author: RoomAuthor::Human,
            content: "ordinary chat".into(),
            reply_to: None,
            mentions: vec![],
            deliveries: vec![],
            published_evidence: vec![],
        }))
        .await?;
        a_lanes.exchange(5).await?;
        store
            .set_session_archived::<serde_json::Value>("room-a", true, 3)
            .await?;
        timeout(Duration::from_secs(2), a_lanes.terminated()).await?;
        assert_denied(&client, open_a()).await;
        b_lanes.exchange(6).await?;
        let restored = store
            .set_session_archived::<serde_json::Value>("room-a", false, 4)
            .await?;
        let mut restored_lanes = GameLanes::open(&client, "room-a", &ma, "game").await?;
        restored_lanes.exchange(7).await?;
        store
            .remove_session_family("room-a", restored.revision)
            .await?;
        timeout(Duration::from_secs(2), restored_lanes.terminated()).await?;
        assert_denied(&client, open_a()).await;
        b_lanes.exchange(8).await?;
        assert!(live.close_reason().is_none());
        let revision = store
            .get_session::<serde_json::Value>("room-b")
            .await?
            .unwrap()
            .revision;
        store.begin_session_removal("room-b", revision).await?;
        timeout(Duration::from_secs(2), b_lanes.terminated()).await?;
        listener.shutdown().await;
        host.shutdown().await?;
        guest_host.shutdown().await?;
        Ok(())
    })
    .await?
}
