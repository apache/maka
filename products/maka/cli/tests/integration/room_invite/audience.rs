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
use futures_util::future::{join_all, try_join_all};
use iroh::{
    Endpoint, EndpointAddr, RelayMode,
    endpoint::{ConnectionError, QuicTransportConfig, presets},
};
use maka_agent_native::room_space::{RoomSpaceHub, SpaceInstance};
use maka_cli::room_protocol::{EDGE_ALPNS, EdgeFanoutHub, EdgePublication};
use maka_event_log::connection::Query;
use maka_remote_pairing::DeviceIdentity;
use maka_remote_transport::{
    PeerEndpoint, Result,
    mux::{
        AUDIENCE_ALPN, AudienceFrame, AudienceJoin, AudienceStream, Bytes, RoomMux,
        write_media_input,
    },
    room_recv_limited, room_send,
};
use maka_room_media::{
    MediaFrame, MediaInput, MediaKind, MediaPacket, MediaTrackId, MediaUpdate, Track,
};
use maka_room_runtime::{Direction, LaneSpec, MemberId, OpenLane, RoomLayout, RoutePlan, SpaceId};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

struct Memberships;

impl Query for Memberships {
    type Output = u64;

    fn execute(
        self,
        db: &rusqlite::Connection,
    ) -> std::result::Result<u64, maka_event_log::StoreError> {
        Ok(
            db.query_row("SELECT COUNT(*) FROM agent_room_memberships", [], |row| {
                row.get(0)
            })?,
        )
    }
}

async fn expect_count(instance: &SpaceInstance, count: Option<u64>) {
    timeout(Duration::from_secs(3), async {
        while instance.audience_count() != count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {count:?}, got {:?}", instance.audience_count()));
}

async fn check_permissions(home: &DeviceIdentity, route: &RoutePlan) -> Result<()> {
    let RoutePlan::EdgeFanout {
        routes,
        peer_id,
        grant_token,
        ..
    } = route
    else {
        panic!("expected edge route")
    };
    let probe = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, routes).await?;
    let connect = async |token: &str, direction| -> Result<_> {
        let connection = probe
            .connect_routes_alpn(peer_id.as_str(), routes, AUDIENCE_ALPN.as_bytes())
            .await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        room_send(
            &mut send,
            &AudienceJoin {
                grant_token: token.into(),
                direction,
            },
        )
        .await?;
        let accepted: bool = room_recv_limited(&mut recv, 5).await?;
        Ok((accepted, connection, send, recv))
    };
    for direction in [Direction::Duplex, Direction::ToHome] {
        assert!(!connect(grant_token, direction).await?.0);
    }
    let (_, payload) = grant_token.split_once('.').unwrap();
    let payload = hex::decode(payload)?;
    let forged = DeviceIdentity::generate()?.sign_room_audience(&payload);
    let wrong_domain = home.sign_room_lane(&payload);
    for sig in [forged, wrong_domain] {
        let token = format!("{}.{}", hex::encode(sig), hex::encode(&payload));
        assert!(!connect(&token, Direction::FromHome).await?.0);
    }
    let mut expired: serde_json::Value = serde_json::from_slice(&payload)?;
    assert_eq!(expired["room_id"], "arena");
    assert_eq!(expired["space_id"], "match");
    assert_eq!(expired["edge_peer"], peer_id.as_str());
    expired["expires_at"] = json!(1);
    let bytes = serde_json::to_vec(&expired)?;
    let expired = format!(
        "{}.{}",
        hex::encode(home.sign_room_audience(&bytes)),
        hex::encode(bytes)
    );
    assert!(!connect(&expired, Direction::FromHome).await?.0);

    for kind in ["action", "datagram", "uni", "lane", "leave"] {
        let (accepted, conn, mut send, _recv) = connect(grant_token, Direction::FromHome).await?;
        assert!(accepted);
        match kind {
            "action" => room_send(&mut send, &json!({"type":"action","action":"raise"})).await?,
            "datagram" => conn.send_datagram(Bytes::from_static(b"write"))?,
            "leave" => send.finish()?,
            "uni" => {
                let mut stream = conn.open_uni().await?;
                stream.write_all(b"new stream").await?;
            }
            _ => {
                let (mut stream, _) = conn.open_bi().await?;
                stream.write_all(b"new lane").await?;
            }
        }
        let reason = timeout(Duration::from_secs(2), conn.closed())
            .await
            .unwrap_or_else(|_| panic!("edge did not close on {kind}"));
        let ConnectionError::ApplicationClosed(close) = reason else {
            panic!("unexpected close on {kind}: {reason:?}");
        };
        assert_eq!(
            close.error_code.into_inner(),
            u64::from(kind != "leave"),
            "{kind}"
        );
    }
    Ok(())
}

async fn check_slow_viewer(
    feed: &mut EdgePublication,
    instance: &SpaceInstance,
    addr: EndpointAddr,
    active: &mut AudienceStream,
) -> Result<()> {
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .transport_config(
            QuicTransportConfig::builder()
                .datagram_receive_buffer_size(Some(512))
                .build(),
        )
        .bind()
        .await?;
    let conn = endpoint.connect(addr, AUDIENCE_ALPN.as_bytes()).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let RoutePlan::EdgeFanout { grant_token, .. } = feed.audience_route()? else {
        panic!("expected edge route")
    };
    room_send(
        &mut send,
        &AudienceJoin {
            grant_token,
            direction: Direction::FromHome,
        },
    )
    .await?;
    assert!(room_recv_limited::<_, bool>(&mut recv, 5).await?);
    let mut stalled = AudienceStream::from_publisher(conn, recv);
    expect_count(instance, Some(2)).await;

    let large = AudienceFrame::Datagram(Bytes::from(vec![7; 1024]));
    feed.publish(large.clone()).await?;
    assert_eq!(active.recv().await?, large);
    for frame in [
        AudienceFrame::Datagram(Bytes::from_static(b"small")),
        AudienceFrame::Snapshot(Bytes::from_static(b"ready")),
    ] {
        feed.publish(frame.clone()).await?;
        assert_eq!(active.recv().await?, frame);
        assert_eq!(stalled.recv().await?, frame);
    }
    for seq in 0..128u8 {
        let event = AudienceFrame::Event(Bytes::from(vec![seq; 256 * 1024]));
        feed.publish(event.clone()).await?;
        assert_eq!(active.recv().await?, event);
    }
    timeout(Duration::from_secs(2), stalled.closed())
        .await
        .expect("stalled viewer survived reliable backlog");
    expect_count(instance, Some(1)).await;
    let live = AudienceFrame::Datagram(Bytes::from_static(b"still live"));
    feed.publish(live.clone()).await?;
    assert_eq!(active.recv().await?, live);
    endpoint.close().await;
    Ok(())
}

const VIEWERS: usize = 100;
const FRAMES: usize = 60;

async fn receive(mut viewer: AudienceStream) -> Result<(AudienceStream, Vec<Instant>, Instant)> {
    let mut packets = [None; FRAMES];
    let mut event = None;
    for _ in 0..=FRAMES {
        let frame = viewer.recv().await?;
        let now = Instant::now();
        match frame {
            AudienceFrame::Datagram(bytes) => {
                let seq = bytes[0];
                assert_eq!(bytes.as_ref(), &[seq; 256]);
                assert!(packets[seq as usize].replace(now).is_none());
            }
            AudienceFrame::Event(bytes) => {
                assert_eq!(bytes.as_ref(), b"round started");
                assert!(event.replace(now).is_none());
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
    Ok((
        viewer,
        packets.into_iter().map(Option::unwrap).collect(),
        event.unwrap(),
    ))
}

async fn arena(
    host: &Arc<Host>,
    store: &Arc<RootStore>,
    capabilities: [&str; 2],
) -> Result<(RoomHome, Arc<RoomSpaceHub>, RoomStore, RoomLayout)> {
    let owner = RunOwner {
        deployment: host.source().deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()]))?,
    };
    let data = store.data_writer()?;
    let rooms = RoomStore::new(data.clone(), owner.clone());
    let hub = Arc::new(RoomSpaceHub::new(store.clone(), host.source().deployment));
    let manifest = json!({
        "id": "test.arena", "displayName": "Arena", "version":"0.1.0",
        "roomSpaces": [{
            "id":"match", "displayName":"Match", "hostEntry":"host.js", "uiEntry":"ui.js",
            "capabilities":capabilities
        }]
    });
    let js = br#"export default {__makaHostCall(op) {
        if (op === "init") return {ok:true};
        if (op === "observe") return {type:"snapshot", members:[]};
        throw new Error("unexpected mutation: " + op);
    }}"#;
    hub.register_package(maka_packages::Package::new(
        [
            ("maka.extension.json".into(), serde_json::to_vec(&manifest)?),
            ("host.js".into(), js.to_vec()),
            ("ui.js".into(), b"export default {};".to_vec()),
        ]
        .into(),
    )?);
    let home = RoomHome::new(host.clone(), data.clone(), owner).with_space_hub(hub.clone());
    let layout: RoomLayout = serde_json::from_value(json!({
        "primary":"match", "bindings":[], "spaces":[{
            "id":"match", "package":"test.arena", "entry":"match", "config":{}, "authority":"home"
        }]
    }))?;
    store
        .create_session("arena", "arena", &json!({"kind":"room","title":"Arena"}), 1)
        .await?;
    data.write(rooms.create_with_layout("arena".into(), layout.clone()))
        .await?;
    Ok((home, hub, rooms, layout))
}

fn serve_edge(
    home: &DeviceIdentity,
    edge: &DeviceIdentity,
    endpoint: PeerEndpoint,
) -> (tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
    let fanout = Arc::new(EdgeFanoutHub::new(home.public_key(), edge.public_key()));
    let publishers = Arc::new(AtomicUsize::new(0));
    let seen = publishers.clone();
    let listener = tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        while let Some(incoming) = endpoint.accept().await {
            let fanout = fanout.clone();
            let seen = seen.clone();
            tasks.spawn(async move {
                let connection = incoming.await?;
                if connection.alpn() == EDGE_ALPNS[0] {
                    seen.fetch_add(1, Ordering::SeqCst);
                }
                fanout.serve(connection).await
            });
        }
    });
    (listener, publishers)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn edge_fanout_one_home_to_100_read_only_viewers() -> Result<()> {
    timeout(Duration::from_secs(60), scenario()).await?
}

async fn scenario() -> Result<()> {
    let sandbox = Sandbox::new().await?;
    let (host, store) = machine(&sandbox).await;
    let (home, hub, rooms, layout) = arena(&host, &store, ["reliable", "datagram"]).await?;
    let data = store.data_writer()?;
    let edge = DeviceIdentity::generate()?;
    let endpoint = PeerEndpoint::bind_direct(&edge, EDGE_ALPNS.map(<[u8]>::to_vec).into()).await?;
    let addr = endpoint.addr();
    let routes = RoomRoutes::from_endpoints(vec![], addr.ip_addrs().copied().collect());
    let publish = async || {
        home.publish_edge(
            "arena",
            SpaceId::new("match")?,
            edge.public_key(),
            routes.clone(),
        )
        .await
    };
    for retire in [false, true] {
        let reject = async {
            let connection = endpoint.accept().await.unwrap().await?;
            let (mut send, mut recv) = connection.accept_bi().await?;
            let _: String = room_recv_limited(&mut recv, 16384).await?;
            if retire {
                hub.retire_space("arena", "match").await;
            } else {
                room_send(&mut send, &false).await?;
            }
            let reason = timeout(Duration::from_secs(2), connection.closed())
                .await
                .expect("Home left a failed publication open");
            assert!(
                matches!(reason, ConnectionError::ApplicationClosed(close) if close.error_code.into_inner() == 1)
            );
            Result::Ok(())
        };
        let (attempt, closed) = tokio::join!(publish(), reject);
        closed?;
        let Err(error) = attempt else {
            panic!("unexpected publication")
        };
        assert_eq!(
            error.to_string(),
            if retire {
                "Space retired"
            } else {
                "edge denied publication"
            }
        );
    }
    let (listener, publishers) = serve_edge(host.device_identity(), &edge, endpoint);
    let mut feed = publish().await?;
    let instance = hub.ensure_instance("arena", &layout.spaces[0]).await?;
    assert!(publish().await.is_err());
    let route: RoutePlan = serde_json::from_value(serde_json::to_value(feed.audience_route()?)?)?;
    check_permissions(host.device_identity(), &route).await?;
    let probe = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
    let mut first = RoomMux::audience_join(&probe, route.clone()).await?;
    timeout(
        Duration::from_secs(20),
        check_slow_viewer(&mut feed, &instance, addr, &mut first),
    )
    .await
    .expect("slow viewer blocked the active viewer")?;
    let snapshot = AudienceFrame::Snapshot(Bytes::from_static(b"current board"));
    for frame in [
        AudienceFrame::Snapshot(Bytes::from_static(b"old board")),
        snapshot.clone(),
        AudienceFrame::Event(Bytes::from_static(b"not a snapshot")),
    ] {
        feed.publish(frame.clone()).await?;
        assert_eq!(first.recv().await?, frame);
    }
    drop(first);
    let start = Instant::now();
    let viewers = try_join_all((0..VIEWERS).map(|_| async {
        let endpoint = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
        let mut viewer = RoomMux::audience_join(&endpoint, route.clone()).await?;
        assert_eq!(viewer.recv().await?, snapshot);
        Result::Ok((endpoint, viewer))
    }))
    .await?;
    let joined = start.elapsed();
    expect_count(&instance, Some(100)).await;
    assert_eq!(publishers.load(Ordering::SeqCst), 1);
    assert!(instance.seated_ids().is_empty());
    assert_eq!(
        instance.observe_raw("observer").await?.unwrap(),
        json!({
            "type": "snapshot", "members": [], "audienceCount": 100
        })
    );
    assert_eq!(data.query(Memberships).await?, 0);

    let (endpoints, streams): (Vec<_>, Vec<_>) = viewers.into_iter().unzip();
    let readers: Vec<_> = streams
        .into_iter()
        .map(|stream| tokio::spawn(receive(stream)))
        .collect();
    let period = Duration::from_secs_f64(1. / 60.);
    let mut clock = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    let mut sent = Vec::new();
    let started = Instant::now();
    feed.publish(AudienceFrame::Event(Bytes::from_static(b"round started")))
        .await?;
    for seq in 0..FRAMES {
        clock.tick().await;
        sent.push(Instant::now());
        feed.publish(AudienceFrame::Datagram(Bytes::from(vec![seq as u8; 256])))
            .await?;
    }
    let mut latency = Vec::new();
    let mut reliable = Vec::new();
    let mut streams = Vec::new();
    let mut last = started;
    for result in timeout(Duration::from_secs(5), try_join_all(readers))
        .await
        .expect("100-viewer frame delivery timed out")?
    {
        let (stream, packets, event) = result?;
        streams.push(stream);
        reliable.push(event.duration_since(started));
        for (arrival, sent) in packets.into_iter().zip(&sent) {
            latency.push(arrival.duration_since(*sent));
            last = last.max(arrival);
        }
    }
    assert_eq!(latency.len(), 6000);
    latency.sort_unstable();
    reliable.sort_unstable();
    let elapsed = last.duration_since(started);
    eprintln!(
        "1→100 cached joins {joined:?}, Reliable 100/100 p95 {:?}, 60Hz × 256B 6000/6000 in {elapsed:?} ({:.0} deliveries/s), p50 {:?}, p95 {:?}, p99 {:?}, max {:?}",
        reliable[94],
        6000. / elapsed.as_secs_f64(),
        latency[2999],
        latency[5699],
        latency[5939],
        latency[5999]
    );
    drop(streams.pop().unwrap());
    expect_count(&instance, Some(99)).await;
    let mut late = RoomMux::audience_join(&probe, route.clone()).await?;
    assert_eq!(late.recv().await?, snapshot);
    streams.push(late);
    expect_count(&instance, Some(100)).await;
    let unmount = Instant::now();
    data.write(rooms.set_layout_statement("arena".into(), RoomLayout::chat()))
        .await?;
    timeout(
        Duration::from_secs(2),
        join_all(streams.iter().map(AudienceStream::closed)),
    )
    .await?;
    eprintln!("unmount → 100/100 closed {:?}", unmount.elapsed());
    expect_count(&instance, None).await;
    assert_eq!(data.query(Memberships).await?, 0);
    assert!(feed.audience_route().is_err());
    data.write(rooms.set_layout_statement("arena".into(), layout))
        .await?;
    let mut next = publish().await?;
    assert!(RoomMux::audience_join(&probe, route).await.is_err());
    let mut after = RoomMux::audience_join(&probe, next.audience_route()?).await?;
    let fresh = AudienceFrame::Snapshot(Bytes::from_static(b"next match"));
    next.publish(fresh.clone()).await?;
    assert_eq!(after.recv().await?, fresh);
    drop(next);
    timeout(Duration::from_secs(2), after.closed()).await?;
    drop(endpoints);
    listener.abort();
    host.shutdown().await?;
    Ok(())
}

async fn reject_audience_media(route: RoutePlan, packet: MediaPacket) -> Result<()> {
    let RoutePlan::EdgeFanout {
        routes,
        peer_id,
        grant_token,
        ..
    } = route
    else {
        panic!("expected edge route")
    };
    let probe = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
    let conn = probe
        .connect_routes_alpn(peer_id.as_str(), &routes, AUDIENCE_ALPN.as_bytes())
        .await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    room_send(
        &mut send,
        &AudienceJoin {
            grant_token,
            direction: Direction::FromHome,
        },
    )
    .await?;
    assert!(room_recv_limited::<_, bool>(&mut recv, 5).await?);
    let mut stream = conn.open_uni().await?;
    write_media_input(&mut stream, MediaInput::Packet(packet)).await?;
    let reason = timeout(Duration::from_secs(2), conn.closed())
        .await
        .expect("edge did not close on audience media");
    let ConnectionError::ApplicationClosed(close) = reason else {
        panic!("unexpected close on audience media: {reason:?}");
    };
    assert_eq!(close.error_code.into_inner(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_from_two_guests_to_20_viewers() -> Result<()> {
    timeout(Duration::from_secs(60), media_scenario()).await?
}

async fn media_scenario() -> Result<()> {
    let sandbox = Sandbox::new().await?;
    let (host, store) = machine(&sandbox).await;
    let (home, hub, _, layout) = arena(&host, &store, ["reliable", "media"]).await?;
    let stop = CancellationToken::new();
    let (routes, serving) = home.bind_direct(stop.clone()).await?;
    let expires = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 120_000;
    let uri = home
        .issue("arena", "Home", RoomMode::Collaborate, routes, 2, expires)
        .await?;
    let join = async |sandbox: &Sandbox, name: &str| -> Result<_> {
        let (guest_host, store) = machine(sandbox).await;
        let guest = GuestRooms::new(store.data_writer()?, sandbox.root.clone());
        guest.set_host(&guest_host);
        let owner = guest.join(&uri, name, None).await?;
        let lane = guest
            .plugins(&owner)
            .await?
            .media(OpenLane {
                room: "arena".into(),
                member: MemberId::new(&owner)?,
                space: SpaceId::new("match")?,
                spec: LaneSpec::Media,
            })
            .await?;
        let track = |kind| Track {
            track_id: MediaTrackId::new(),
            owner: owner.clone(),
            kind,
            muted: false,
        };
        Ok((
            guest_host,
            guest,
            lane,
            [track(MediaKind::Audio), track(MediaKind::Video)],
        ))
    };
    let a = Sandbox::new().await?;
    let b = Sandbox::new().await?;
    let ((alice, _a, mut first, a_tracks), (bob, _b, mut second, b_tracks)) =
        tokio::try_join!(join(&a, "Alice"), join(&b, "Bob"),)?;
    assert_ne!(a_tracks[0].owner, b_tracks[0].owner);

    let edge = DeviceIdentity::generate()?;
    let endpoint = PeerEndpoint::bind_direct(&edge, EDGE_ALPNS.map(<[u8]>::to_vec).into()).await?;
    let routes = RoomRoutes::from_endpoints(vec![], endpoint.addr().ip_addrs().copied().collect());
    let (listener, publishers) = serve_edge(host.device_identity(), &edge, endpoint);
    let mut feed = home
        .publish_edge(
            "arena",
            SpaceId::new("match")?,
            edge.public_key(),
            routes.clone(),
        )
        .await?;
    let route = feed.audience_route()?;
    let mut viewers = try_join_all((0..20).map(|_| async {
        let endpoint = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
        let viewer = RoomMux::audience_join(&endpoint, route.clone()).await?;
        Result::Ok((endpoint, viewer))
    }))
    .await?;
    let instance = hub.ensure_instance("arena", &layout.spaces[0]).await?;
    expect_count(&instance, Some(20)).await;
    assert_eq!(publishers.load(Ordering::SeqCst), 1);

    let publish = |track: &Track| MediaInput::Publish {
        track_id: track.track_id,
        kind: track.kind,
    };
    for i in 0..2 {
        tokio::try_join!(
            first.send(publish(&a_tracks[i])),
            second.send(publish(&b_tracks[i]))
        )?;
    }
    let mut tracks = [a_tracks.clone(), b_tracks.clone()].concat();
    tracks.sort_by_key(|t| t.track_id);
    try_join_all(viewers.iter_mut().map(async |(_, viewer)| {
        loop {
            let AudienceFrame::Media(MediaUpdate::Tracks(mut current)) = viewer.recv().await?
            else {
                panic!("expected media tracks")
            };
            if current.len() < 4 {
                assert!(current.iter().all(|t| tracks.contains(t)));
                continue;
            }
            current.sort_by_key(|t| t.track_id);
            assert_eq!(current, tracks);
            return Result::Ok(());
        }
    }))
    .await?;

    let packets = |tracks: &[Track; 2], value: u8| {
        [
            MediaPacket::new(
                tracks[0].track_id,
                7,
                140_000,
                MediaFrame::Pcm(Bytes::from([value, 0xa5].repeat(320))),
            ),
            MediaPacket::new(
                tracks[1].track_id,
                9,
                300_000,
                MediaFrame::Rgba {
                    width: 160,
                    height: 120,
                    rgba: Bytes::from([value, 0x34, 0x56, 0xff].repeat(160 * 120)),
                },
            ),
        ]
    };
    let a_packets = packets(&a_tracks, 0x5a);
    let b_packets = packets(&b_tracks, 0x12);
    for i in 0..2 {
        tokio::try_join!(
            first.send(MediaInput::Packet(a_packets[i].clone())),
            second.send(MediaInput::Packet(b_packets[i].clone()))
        )?;
    }
    try_join_all(viewers.iter_mut().map(async |(_, viewer)| {
        let mut expected = [a_packets.clone(), b_packets.clone()].concat();
        while !expected.is_empty() {
            let AudienceFrame::Media(MediaUpdate::Packet(packet)) = viewer.recv().await? else {
                panic!("expected media packet")
            };
            let index = expected
                .iter()
                .position(|p| p.header.track_id == packet.header.track_id)
                .expect("duplicate or unknown track");
            assert_eq!(packet, expected.swap_remove(index));
        }
        Result::Ok(())
    }))
    .await?;

    for ended in &b_tracks {
        second
            .send(MediaInput::Unpublish {
                track_id: ended.track_id,
            })
            .await?;
        tracks.retain(|track| track.track_id != ended.track_id);
        timeout(
            Duration::from_secs(2),
            try_join_all(viewers.iter_mut().map(async |(_, viewer)| {
                let AudienceFrame::Media(MediaUpdate::Tracks(mut current)) = viewer.recv().await?
                else {
                    panic!("expected end of track")
                };
                current.sort_by_key(|track| track.track_id);
                assert_eq!(current, tracks);
                Result::Ok(())
            })),
        )
        .await
        .expect("unpublish did not reach all viewers")?;
    }
    reject_audience_media(route, a_packets[0].clone()).await?;

    drop(viewers);
    drop(feed);
    listener.abort();
    stop.cancel();
    serving.await??;
    alice.shutdown().await?;
    bob.shutdown().await?;
    host.shutdown().await?;
    Ok(())
}
