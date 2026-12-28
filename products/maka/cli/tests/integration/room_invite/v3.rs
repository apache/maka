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

#[tokio::test]
async fn datagram_lane_enforces_the_negotiated_payload_boundary() -> Result<()> {
    use iroh::{
        Endpoint, RelayMode,
        endpoint::{QuicTransportConfig, presets},
    };
    use maka_remote_pairing::DeviceIdentity;
    use maka_remote_transport::{PeerEndpoint, mux::RoomMux};

    // QUIC can increase the sender's path MTU between max_payload() and send().
    let server = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![ROOM_ALPN_V3.to_vec()])
        .transport_config(
            QuicTransportConfig::builder()
                .mtu_discovery_config(None)
                .build(),
        )
        .bind()
        .await?;
    let routes = RoomRoutes {
        relays: vec![],
        direct_addrs: server.addr().ip_addrs().copied().collect(),
    };
    let client = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
    let peer = server.addr().id.to_string();
    let (outgoing, incoming) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(
            async {
                let mux = RoomMux::connect(&client, &peer, &routes).await?;
                mux.open(request("room", "player", "game", LaneSpec::Datagram))
                    .await
            },
            async {
                let connection = server.accept().await.unwrap().await?;
                RoomMux::single_offer(connection).await?.1.accept().await
            }
        )
    })
    .await??;
    let (Lane::Datagram(rx), Lane::Datagram(tx)) = (outgoing, incoming) else {
        panic!("expected datagrams");
    };
    let limit = tx.max_payload()?;
    let payload = vec![1; limit + 1];
    assert_eq!(
        tx.send(&payload).unwrap_err().to_string(),
        "datagram exceeds path MTU"
    );
    tx.send(&payload[..limit])?;
    assert_eq!(
        timeout(Duration::from_secs(3), rx.recv()).await??.as_ref(),
        &payload[..limit]
    );
    Ok(())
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
        let too_large = vec![0; usize::from(u16::MAX)];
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_zero_install_cas_host_entry_isolation_and_60hz_datagram() -> Result<()> {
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

        let host_js = r#"
function createSpace() {
  let pot = 0;
  let seq = 1;
  let failSnapshotFor;
  const seats = new Map();
  function snap(seat) {
    return {
      type: 'snapshot',
      spaceId: 'poker',
      seat: { ...seat, isSelf: true },
      members: Array.from(seats.values()),
      view: { pot, secretForSeat: 'card:' + seat.seatId },
      legalActions: [{ action: 'bet' }],
      turn: 't' + seq,
    };
  }
  return {
    __makaHostCall(op, arg) {
      if (op === 'init') return { ok: true, hasDatagram: true, wakeupOn: [] };
      if (op === 'join') {
        seats.set(arg.seat.seatId, arg.seat);
        const snapshots = {};
        for (const s of seats.values()) snapshots[s.seatId] = snap(s);
        return { snapshots, events: {}, datagrams: [], wake: [] };
      }
      if (op === 'observe') {
        if (arg.seatId === failSnapshotFor) {
          failSnapshotFor = undefined;
          return null;
        }
        const s = seats.get(arg.seatId);
        return s ? snap(s) : null;
      }
      if (op === 'act') {
        const {target, count, failSnapshot} = arg.params || {};
        const events = target ? {[target]:Array.from({length:count},
          (_,i) => ({kind:'move', payload:{seq:i+1}}))} : {};
        if (arg.action === 'emit') {
          if (failSnapshot) failSnapshotFor = target;
          return {reply:{ok:true}, events};
        }
        pot += Number(arg.params?.amount || 0);
        seq += 1;
        const snapshots = {};
        for (const s of seats.values()) snapshots[s.seatId] = snap(s);
        return {
          reply: { type: 'action_result', requestId: arg.requestId, ok: true, result: { pot } },
          snapshots,
          events,
          datagrams: [],
          wake: arg.params?.wake || [],
        };
      }
      if (op === 'datagram') {
        const bytes = arg.bytes.slice();
        bytes.push(0xaa);
        return [{ recipients: [arg.seatId], bytes }];
      }
      if (op === 'leave') {
        seats.delete(arg.seatId);
        const wake = [...seats.keys()];
        const events = Object.fromEntries(wake.map(id => [id, [{kind: 'player_left'}]]));
        return { snapshots: {}, events, datagrams: [], wake };
      }
      throw new Error('bad op ' + op);
    },
  };
}
export default createSpace();
"#;
        let ui_js = "export default function PokerGuestSurface() { return 'ok'; }
";
        let manifest = json!({
            "id": "m4n5ter.room-poker",
            "displayName": "Texas Hold'em Poker",
            "version": "0.1.0",
            "roomSpaces": [{
                "id": "poker",
                "displayName": "Texas Hold'em",
                "description": "Multiplayer poker",
                "hostEntry": "dist/room.host.js",
                "uiEntry": "dist/room.ui.js",
                "defaultCompanionSpaces": ["maka.room.chat"],
                "capabilities": ["reliable", "datagram"]
            }]
        });
        let mut files = std::collections::BTreeMap::new();
        files.insert("maka.extension.json".into(), serde_json::to_vec(&manifest)?);
        files.insert("dist/room.host.js".into(), host_js.as_bytes().to_vec());
        files.insert("dist/room.ui.js".into(), ui_js.as_bytes().to_vec());
        let pkg = maka_packages::Package::new(files)?;

        let hub = Arc::new(maka_agent_native::room_space::RoomSpaceHub::new(
            store.clone(),
            host.source().deployment,
        ));
        hub.register_package(pkg);

        let home = RoomHome::new(host.clone(), data.clone(), owner).with_space_hub(hub.clone());
        let guest = GuestRooms::new(guest_store.data_writer()?, b.root.clone());
        guest.set_host(&guest_host);

        let layout: RoomLayout = serde_json::from_value(json!({
            "primary": "poker",
            "bindings": [],
            "spaces": [
                {
                    "id": "poker",
                    "package": "m4n5ter.room-poker",
                    "entry": "poker",
                    "config": {},
                    "authority": "home"
                },
                {
                    "id": "chat",
                    "package": "maka.room.chat",
                    "entry": "main",
                    "config": {},
                    "authority": "home"
                }
            ]
        }))?;
        store
            .create_session(
                "poker-room",
                "poker-room",
                &json!({"title":"Poker","kind":"room"}),
                1,
            )
            .await?;
        data.write(rooms.create_with_layout("poker-room".into(), layout))
            .await?;

        let stop = CancellationToken::new();
        let (routes, serving) = home.bind_direct(stop.clone()).await?;
        let expires = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 120_000;
        let uri = home
            .issue(
                "poker-room",
                "Home",
                RoomMode::Collaborate,
                routes,
                1,
                expires,
            )
            .await?;
        let membership = guest.join(&uri, "GuestAda", None).await?;

        // Guest connects with ZERO local installation and pulls uiEntry via Bulk CAS
        let mut conn = guest
            .space_connect(&membership, "poker")
            .await
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        assert_eq!(conn.ui_source, ui_js);
        assert_eq!(
            conn.content_hash,
            hex::encode(Sha256::digest(ui_js.as_bytes()))
        );

        // Verify hostEntry SHA-256 is DENIED over Bulk CAS (never leaked to Guest)
        let plugin_client = guest.plugins(&membership).await?;
        let host_hash: [u8; 32] = Sha256::digest(host_js.as_bytes()).into();
        let leaked = plugin_client
            .fetch(OpenLane {
                room: "poker-room".into(),
                member: MemberId::new(&membership).unwrap(),
                space: SpaceId::new("poker").unwrap(),
                spec: LaneSpec::Bulk { sha256: host_hash },
            })
            .await;
        assert!(
            leaked.is_err(),
            "Home must deny Bulk CAS requests for hostEntry"
        );

        // Reliable ready + action round-trip
        conn.tx
            .cmd
            .send(maka_agent_native::SpaceBridgeCommand::Message(
                json!({ "type": "ready" }),
            ))?;
        let initial = timeout(Duration::from_secs(5), conn.reliable_rx.recv())
            .await?
            .expect("initial snapshot");
        assert_eq!(initial["type"], "snapshot");
        assert_eq!(initial["view"]["pot"], 0);

        conn.tx
            .cmd
            .send(maka_agent_native::SpaceBridgeCommand::Message(json!({
                "type": "action",
                "requestId": "req-1",
                "action": "bet",
                "params": { "amount": 75 },
                "turn": "t1"
            })))?;
        let mut saw_pot_75 = false;
        for _ in 0..4 {
            let msg = timeout(Duration::from_secs(5), conn.reliable_rx.recv())
                .await?
                .expect("reliable response");
            if msg["type"] == "snapshot" && msg["view"]["pot"] == 75 {
                saw_pot_75 = true;
                break;
            }
        }
        assert!(saw_pot_75, "expected updated snapshot with pot=75");

        // 60Hz raw binary Datagram passthrough (non-UTF8 bytes, zero JSON / SQLite)
        for seq in 0u8..20u8 {
            let raw = vec![0x80, 0xff, seq, 0x00, 0xfe];
            conn.tx
                .cmd
                .send(maka_agent_native::SpaceBridgeCommand::Binary(raw))?;
            let echoed = timeout(
                Duration::from_secs(5),
                conn.datagram_rx.as_mut().expect("datagram_rx").recv(),
            )
            .await?
            .expect("echoed datagram");
            assert_eq!(echoed, vec![0x80, 0xff, seq, 0x00, 0xfe, 0xaa]);
        }

        // R2: concurrent bidirectional large reliable frames (>64 KiB) never corrupt framing
        let big_pad = "X".repeat(70 * 1024);
        for i in 0..4 {
            conn.tx
                .cmd
                .send(maka_agent_native::SpaceBridgeCommand::Message(json!({
                    "type": "action",
                    "requestId": format!("big-{i}"),
                    "action": "bet",
                    "params": { "amount": 1, "note": big_pad },
                    "turn": format!("t{}", 2 + i)
                })))?;
        }
        let mut saw_final_pot = false;
        for _ in 0..12 {
            let msg = timeout(Duration::from_secs(5), conn.reliable_rx.recv())
                .await?
                .expect("reliable response under large frames");
            if msg["type"] == "snapshot" && msg["view"]["pot"] == 79 {
                saw_final_pot = true;
                break;
            }
        }
        assert!(
            saw_final_pot,
            "expected all 4 large frames delivered cleanly without desync"
        );

        drop(conn);

        // R5: Guest Agent Observe/Act on a fresh room must NOT create a phantom human seat
        let layout_r5: RoomLayout = serde_json::from_value(json!({
            "primary": "poker",
            "bindings": [],
            "spaces": [{
                "id": "poker",
                "package": "m4n5ter.room-poker",
                "entry": "poker",
                "config": {},
                "authority": "home"
            }]
        }))?;
        store
            .create_session(
                "poker-r5",
                "poker-r5",
                &json!({"title":"Poker R5","kind":"room"}),
                1,
            )
            .await?;
        data.write(rooms.create_with_layout("poker-r5".into(), layout_r5.clone()))
            .await?;
        let (routes_r5, serving_r5) = home.bind_direct(stop.clone()).await?;
        let uri_r5 = home
            .issue(
                "poker-r5",
                "Home",
                RoomMode::Collaborate,
                routes_r5,
                2,
                expires,
            )
            .await?;
        guest_store
            .create_session(
                "guest-agent-sess",
                "guest-agent-sess",
                &json!({"title":"Guest Agent"}),
                1,
            )
            .await?;
        let membership_r5 = guest
            .join(&uri_r5, "GuestAda", Some("guest-agent-sess".into()))
            .await?;

        let poker_seat = || maka_agent_native::room_space::NetworkSeat::Guest {
            membership: membership_r5.clone(),
            space: Some("poker".into()),
        };
        let obs =
            maka_agent_native::RoomNetwork::space_observe(&guest, poker_seat(), "guest-agent-sess")
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        assert!(
            !obs.seat_id.starts_with("guest:"),
            "Agent seat must be the bound agent, not phantom human: {}",
            obs.seat_id
        );
        assert_eq!(obs.dropped_event_count, Some(0));
        assert!(obs.events.is_empty());
        // Verify zero phantom human seat was created in the Space runtime
        let r5_instance = hub
            .ensure_instance("poker-r5", &layout_r5.spaces[0])
            .await
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        let seated = r5_instance.seated_ids();
        assert_eq!(
            seated,
            vec![obs.seat_id.clone()],
            "Guest agent observe must not create a phantom human seat: {seated:?}"
        );
        let act = maka_agent_native::RoomNetwork::space_act(
            &guest,
            poker_seat(),
            "guest-agent-sess",
            "bet",
            json!({ "amount": 25 }),
            Some(&obs.turn),
        )
        .await
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        assert!(act.ok, "Guest agent act should succeed directly: {act:?}");
        assert_eq!(
            act.result.as_ref().and_then(|v| v.get("pot")),
            Some(&json!(25))
        );

        use maka_cli::room_protocol::{AgentHint, RoomMemberEvent};
        let client = guest.connection(&membership_r5).await?;
        let second = client
            .redeem(
                &uri_r5,
                "second",
                "Player",
                Some(AgentHint {
                    session_id: "player-two".into(),
                    title: "Player Two".into(),
                }),
            )
            .await?
            .membership_id;
        let mut events = client.events(&second).await?;
        assert_eq!(
            events.next().await?,
            RoomMemberEvent::Title("Poker R5".into())
        );
        events.ack().await?;
        let Lane::Reliable(lane) = guest
            .plugins(&membership_r5)
            .await?
            .open(request("poker-r5", &second, "poker", DUPLEX))
            .await?
        else {
            panic!("expected reliable seat")
        };
        let (mut tx, mut rx) = lane.into_split();
        let _manifest = rx.read_frame(4096).await?.unwrap();
        tx.write_frame(br#"{"type":"agent_observe","sessionId":"player-two"}"#)
            .await?;
        let snapshot: serde_json::Value =
            serde_json::from_slice(&rx.read_frame(4096).await?.unwrap())?;
        let target = snapshot["seatId"].as_str().unwrap();
        assert_eq!(snapshot["droppedEventCount"], 0);
        let emit = |recipient: &str, count: usize, fail_snapshot: bool| {
            guest.space_act(
                poker_seat(),
                "guest-agent-sess",
                "emit",
                json!({"target":recipient, "count":count, "failSnapshot":fail_snapshot}),
                None,
            )
        };
        let moves = |first, last| {
            (first..=last)
                .map(|seq| json!({"kind":"move","payload":{"seq":seq}}))
                .collect::<Vec<_>>()
        };
        assert!(emit(target, 80, true).await?.ok);
        assert!(emit(&obs.seat_id, 65, false).await?.ok);
        let observed = guest
            .space_observe(poker_seat(), "guest-agent-sess")
            .await?;
        assert_eq!(observed.dropped_event_count, Some(1));
        assert_eq!(observed.events, moves(2, 65));
        assert_eq!(serde_json::to_value(&observed)?["droppedEventCount"], 1);
        let empty = guest
            .space_observe(poker_seat(), "guest-agent-sess")
            .await?;
        assert_eq!(empty.dropped_event_count, Some(0));
        assert!(empty.events.is_empty());

        let observe = br#"{"type":"agent_observe","sessionId":"player-two"}"#;
        tx.write_frame(observe).await?;
        let failed: serde_json::Value =
            serde_json::from_slice(&rx.read_frame(4096).await?.unwrap())?;
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["error"], "Seat snapshot unavailable");
        tx.write_frame(observe).await?;
        let raw: serde_json::Value = serde_json::from_slice(&rx.read_frame(16384).await?.unwrap())?;
        assert_eq!(raw["droppedEventCount"], 16);
        assert_eq!(raw["events"], json!(moves(17, 80)));
        assert_eq!(raw["seatId"], target);
        assert_eq!(raw["view"], snapshot["view"]);
        assert_eq!(raw["legalActions"], snapshot["legalActions"]);

        assert!(emit(target, 65, false).await?.ok);
        tx.write_frame(observe).await?;
        assert_eq!(rx.read(&mut [0; 1]).await?, Some(1));
        rx.stop();
        tx.reset();
        let Lane::Reliable(reopened) = guest
            .plugins(&membership_r5)
            .await?
            .open(request("poker-r5", &second, "poker", DUPLEX))
            .await?
        else {
            panic!("expected reliable seat")
        };
        let (mut tx, mut rx) = reopened.into_split();
        let _manifest = rx.read_frame(4096).await?.unwrap();
        tx.write_frame(observe).await?;
        let fresh: serde_json::Value =
            serde_json::from_slice(&rx.read_frame(4096).await?.unwrap())?;
        assert_eq!(fresh["droppedEventCount"], 0);
        assert_eq!(fresh["events"], json!([]));

        let mut read = async || -> Result<serde_json::Value> {
            tx.write_frame(observe).await?;
            Ok(serde_json::from_slice(
                &rx.read_frame(16384).await?.unwrap(),
            )?)
        };
        let (during, bet) = tokio::join!(
            read(),
            guest.space_act(
                poker_seat(),
                "guest-agent-sess",
                "bet",
                json!({"amount": 5, "target":target, "count":65}),
                Some("t2"),
            )
        );
        assert!(bet?.ok);
        let during = during?;
        let after = read().await?;
        assert_eq!(after["turn"], "t3");
        assert_eq!(after["view"]["pot"], 30);
        let batch = if during["turn"] == "t2" {
            assert_eq!(during, fresh);
            &after
        } else {
            assert_eq!(during["turn"], after["turn"]);
            assert_eq!(during["view"], after["view"]);
            assert_eq!(after["events"], json!([]));
            assert_eq!(after["droppedEventCount"], 0);
            &during
        };
        assert_eq!(batch["events"], json!(moves(2, 65)));
        assert_eq!(batch["droppedEventCount"], 1);

        let result = guest
            .space_act(
                poker_seat(),
                "guest-agent-sess",
                "bet",
                json!({"amount":10, "wake":[target, target, obs.seat_id]}),
                None,
            )
            .await?;
        assert!(result.ok);
        let RoomMemberEvent::SpaceWake(wake) = events.next().await? else {
            panic!("expected a Space wake without a chat message");
        };
        assert_eq!(wake.session, "player-two");
        assert_eq!(wake.space_id, "poker");
        assert_eq!(wake.seat_id, target);
        assert_eq!(wake.event, None);
        events.ack().await?;
        r5_instance.leave_raw(&obs.seat_id).await?;
        let RoomMemberEvent::SpaceWake(next) = events.next().await? else {
            panic!("expected the remaining player to wake on leave");
        };
        assert_eq!(next.seat_id, target);
        assert_eq!(next.event.as_deref(), Some("player_left"));
        events.ack().await?;
        assert_eq!(rooms.capture("poker-r5").await?, 0);

        stop.cancel();
        let _ = serving.await;
        let _ = serving_r5.await;
        host.shutdown().await?;
        guest_host.shutdown().await?;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_space_routes_frames_and_revokes_both_clients() -> Result<()> {
    timeout(Duration::from_secs(60), delegated_scenario(None, None)).await?
}

async fn test_relay() -> Result<(RelayServer, RelayEndpoint)> {
    let tls = RelayTls::self_signed(vec!["127.0.0.1".into()])?;
    let relay =
        RelayServer::bind(None, Some("127.0.0.1:0".parse()?), None, Some(&tls), None).await?;
    let route = RelayEndpoint {
        url: format!("https://{}", relay.https_addr().unwrap()),
        cert_sha256: Some(hex::encode(tls.cert_sha256())),
        quic_port: None,
    };
    Ok((relay, route))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_space_can_use_relay_only() -> Result<()> {
    let (relay, route) = test_relay().await?;
    let result = timeout(
        Duration::from_secs(60),
        delegated_scenario(Some(&route), Some(&route)),
    )
    .await?;
    relay.shutdown().await?;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_space_dials_direct_from_relay_only_home() -> Result<()> {
    let (relay, route) = test_relay().await?;
    let result = timeout(
        Duration::from_secs(60),
        delegated_scenario(Some(&route), None),
    )
    .await?;
    relay.shutdown().await?;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_space_switches_relays() -> Result<()> {
    let (home, a) = test_relay().await?;
    let (game, b) = test_relay().await?;
    let result = timeout(
        Duration::from_secs(60),
        delegated_scenario(Some(&a), Some(&b)),
    )
    .await?;
    home.shutdown().await?;
    game.shutdown().await?;
    result
}

async fn delegated_scenario(
    home_relay: Option<&RelayEndpoint>,
    relay: Option<&RelayEndpoint>,
) -> Result<()> {
    use maka_cli::room_protocol::{DELEGATED_ALPNS, DedicatedAuthority};
    use maka_remote_pairing::DeviceIdentity;
    use maka_remote_transport::{PeerEndpoint, room_recv_limited, room_send};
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
    let server = DeviceIdentity::generate()?;
    let relays = relay
        .map(|route| Relay::new(route, None, None))
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
    let endpoint = PeerEndpoint::bind_alpn(
        &server,
        &relays,
        relay.is_some(),
        DELEGATED_ALPNS.map(<[u8]>::to_vec).into(),
    )
    .await?;
    let routes = if relay.is_some() {
        assert!(endpoint.addr().ip_addrs().next().is_none());
        RoomRoutes::from_endpoints(endpoint.wait_for_relay().await?, vec![])
    } else {
        RoomRoutes::from_endpoints(vec![], endpoint.addr().ip_addrs().copied().collect())
    };
    let authority = Arc::new(DedicatedAuthority::new(
        host.device_identity().public_key(),
        server.public_key(),
        Arc::new(Game {
            client: a.root.join("unused"),
            hash: [0; 32],
            requests: AtomicUsize::new(0),
        }),
    ));
    let listener = tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        while let Some(incoming) = endpoint.accept().await {
            let authority = authority.clone();
            tasks.spawn(async move { authority.serve(incoming.await?).await });
        }
    });
    let probe = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
    let peer = server.public_key().to_string();
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    };
    let register = async |open: &OpenLane, expires: u64, signer: &DeviceIdentity| -> Result<_> {
        let conn = probe
            .connect_routes_alpn(&peer, &routes, DELEGATED_ALPNS[0])
            .await?;
        let (mut send, recv) = conn.open_bi().await?;
        let payload = serde_json::to_vec(&json!({
            "open": open,
            "seat_id": "human:owner", "authority_peer": peer,
            "client_peer": probe.local_key().to_string(), "control_peer": probe.local_key().to_string(),
            "expires_at": expires,
        }))?;
        let token = format!(
            "{}.{}",
            hex::encode(signer.sign_room_lane(&payload)),
            hex::encode(payload)
        );
        room_send(&mut send, &token).await?;
        Ok((conn, send, recv, token))
    };
    for (expires, signer, allowed) in [
        (now() + 30_000, guest_host.device_identity(), false),
        (now() - 1, host.device_identity(), false),
        (now() + 30_000, host.device_identity(), true),
    ] {
        let open = request("arena", "home", "game", DUPLEX);
        let (_control, _send, mut recv, token) = register(&open, expires, signer).await?;
        assert_eq!(room_recv_limited::<_, bool>(&mut recv, 5).await?, allowed);
        if allowed {
            use maka_remote_transport::mux::{DELEGATED_ALPN, RoomMux};
            let route = maka_room_runtime::RoutePlan::Delegated {
                peer_id: maka_room_runtime::ProviderRef::new(&peer)?,
                routes: routes.clone(),
                alpn: DELEGATED_ALPN.into(),
                grant_token: token,
                expires_at: expires,
            };
            let _granted = RoomMux::open_delegated(&probe, open.clone(), route.clone()).await?;
            let Err(replay) = RoomMux::open_delegated(&probe, open, route).await else {
                panic!("second redemption of a one-lane grant");
            };
            assert_eq!(replay.to_string(), "delegated grant denied");
        }
    }
    if home_relay.is_none() {
        use maka_remote_transport::mux::{DELEGATED_ALPN, RoomMux};
        let one_way = request(
            "arena",
            "home",
            "game",
            LaneSpec::Reliable {
                direction: Direction::FromHome,
            },
        );
        let expires = now() + 30_000;
        let (control, _send, mut recv, token) =
            register(&one_way, expires, host.device_identity()).await?;
        assert!(room_recv_limited::<_, bool>(&mut recv, 5).await?);
        let route = maka_room_runtime::RoutePlan::Delegated {
            peer_id: maka_room_runtime::ProviderRef::new(&peer)?,
            routes: routes.clone(),
            alpn: DELEGATED_ALPN.into(),
            grant_token: token,
            expires_at: expires,
        };
        let Lane::Reliable(mut finished) = RoomMux::open_delegated(&probe, one_way, route).await?
        else {
            panic!("expected a reliable reply");
        };
        let mut tag = [0];
        assert_eq!(finished.read(&mut tag).await?, Some(1));
        assert_eq!(tag, *b"g");
        timeout(Duration::from_secs(2), control.closed())
            .await
            .expect("completed lane retained control");
        for idle in [false, true] {
            let open = request(
                "arena",
                "home",
                "game",
                LaneSpec::Reliable {
                    direction: Direction::ToHome,
                },
            );
            let expires = now() + if idle { 1_000 } else { 30_000 };
            let (control, _send, mut recv, token) =
                register(&open, expires, host.device_identity()).await?;
            assert!(room_recv_limited::<_, bool>(&mut recv, 5).await?);
            let data = probe
                .connect_routes_alpn(&peer, &routes, DELEGATED_ALPNS[1])
                .await?;
            let (mut auth, mut ack) = data.open_bi().await?;
            room_send(&mut auth, &token).await?;
            auth.finish()?;
            assert!(room_recv_limited::<_, bool>(&mut ack, 5).await?);
            if !idle {
                let (mut send, mut recv) = data.open_bi().await?;
                room_send(&mut send, &open).await?;
                let grant: Option<maka_room_runtime::LaneGrant> =
                    room_recv_limited(&mut recv, 1024).await?;
                assert!(grant.is_none());
            }
            timeout(Duration::from_secs(2), data.closed())
                .await
                .expect("unused data connection survived");
            assert_eq!(now() >= expires, idle);
            timeout(Duration::from_secs(2), control.closed())
                .await
                .expect("unused grant retained control");
        }
    }
    let layout: RoomLayout = serde_json::from_value(json!({
        "primary":"game", "bindings":[], "spaces":[{
            "id":"game", "package":"test.game", "entry":"main",
            "authority":{"delegated": peer}, "config":{"delegatedAuthority":{"routes":routes}}
        }]
    }))?;
    store
        .create_session("arena", "arena", &json!({"title":"arena","kind":"room"}), 1)
        .await?;
    data.write(rooms.create_with_layout("arena".into(), layout.clone()))
        .await?;
    let stop = CancellationToken::new();
    let (send, _recv) = HostPeerTransport::ingress();
    let (home_routes, serving) = if let Some(route) = home_relay {
        let transport = home.attach(
            HostPeerTransport::bind(&host, &[Relay::new(route, None, None)?], true).await?,
        )?;
        assert!(transport.dialer().addr().ip_addrs().next().is_none());
        let advertised = transport.wait_for_relay().await?;
        (
            RoomRoutes::from_endpoints(advertised, vec![]),
            tokio::spawn(transport.serve(send, stop.clone(), |_, _| {})),
        )
    } else {
        home.bind_direct(stop.clone()).await?
    };
    store
        .create_session("lobby", "lobby", &json!({"title":"lobby","kind":"room"}), 1)
        .await?;
    data.write(rooms.create_statement("lobby".into())).await?;
    let lobby_invite = home
        .issue(
            "lobby",
            "Home",
            RoomMode::Collaborate,
            home_routes.clone(),
            1,
            now() + 120_000,
        )
        .await?;
    let lobby = guest.join(&lobby_invite, "Ada", None).await?;
    let invite = home
        .issue(
            "arena",
            "Home",
            RoomMode::Collaborate,
            home_routes,
            2,
            now() + 120_000,
        )
        .await?;
    let member = guest.join(&invite, "Ada", None).await?;
    let client = guest.plugins(&member).await?;
    let Lane::Reliable(mut spectator) = client
        .open(request(
            "arena",
            &member,
            "game",
            LaneSpec::Reliable {
                direction: Direction::FromHome,
            },
        ))
        .await?
    else {
        panic!("wrong spectator lane");
    };
    let mut tag = [0];
    assert_eq!(spectator.read(&mut tag).await?, Some(1));
    assert_eq!(tag, *b"g");
    assert_eq!(spectator.read(&mut tag).await?, None);
    let unsupported = LaneSpec::Reliable {
        direction: Direction::ToHome,
    };
    let Err(denied) = home
        .open_local_lane(request("arena", "home", "game", unsupported))
        .await
    else {
        panic!("dedicated server accepted unsupported local lane");
    };
    assert_eq!(denied.to_string(), "Room plugin lane denied");
    assert_denied(&client, request("arena", &member, "game", unsupported)).await;
    let mut remote = GameLanes::open(&client, "arena", &member, "game").await?;
    let (Lane::Reliable(stream), Lane::Datagram(packets)) = tokio::try_join!(
        home.open_local_lane(request("arena", "home", "game", DUPLEX)),
        home.open_local_lane(request("arena", "home", "game", LaneSpec::Datagram)),
    )?
    else {
        panic!("wrong local lane kind")
    };
    let mut local = GameLanes {
        stream,
        packets,
        tag: b'g',
    };
    let mut clock = tokio::time::interval(Duration::from_secs_f64(1.0 / 60.0));
    for frame in 0..60 {
        clock.tick().await;
        tokio::try_join!(remote.exchange(frame), local.exchange(255 - frame))?;
    }
    data.write(rooms.set_layout_statement("arena".into(), RoomLayout::chat()))
        .await?;
    tokio::join!(
        async {
            timeout(Duration::from_secs(2), remote.terminated())
                .await
                .expect("Guest lanes survived unmount")
        },
        async {
            timeout(Duration::from_secs(2), local.terminated())
                .await
                .expect("Home lanes survived unmount")
        },
    );
    assert_denied(&client, request("arena", &member, "game", DUPLEX)).await;
    data.write(rooms.set_layout_statement("arena".into(), layout))
        .await?;
    let mut rejoined = GameLanes::open(&client, "arena", &member, "game").await?;
    rejoined.exchange(65).await?;
    home.kick(&member).await?;
    timeout(Duration::from_secs(2), rejoined.terminated())
        .await
        .expect("Guest lanes survived kick");
    assert_denied(
        &client,
        request("arena", &member, "game", LaneSpec::Datagram),
    )
    .await;
    assert_eq!(
        guest
            .core(&lobby, CoreRequest::Read)
            .await?
            .layout
            .primary
            .as_str(),
        "chat"
    );
    stop.cancel();
    serving.await??;
    listener.abort();
    host.shutdown().await?;
    guest_host.shutdown().await?;
    Ok(())
}
