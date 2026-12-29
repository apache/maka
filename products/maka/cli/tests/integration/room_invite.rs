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

mod audience;
mod v3;

use crate::{host_support::Sandbox, peer_access::open_stored_host};
use maka_agent_facts::{
    artifact::{Artifact, ArtifactKind, ArtifactSource, content_digest, upload_artifact_id},
    attachment::{AttachmentKind, AttachmentRef, StorageRef},
    durable::{RunOwner, UnixMillis},
    room::{RoomActor, RoomAuthor, RoomPosition},
};
use maka_agent_state::{
    artifacts::{ArtifactStore, SessionScope, Upload},
    room::{Post, RoomStore},
};
use maka_cli::room_protocol::{GuestRooms, RoomClient, RoomHome, RoomRequest};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_host_runtime::application::host::Host;
use maka_remote_pairing::{
    RelayEndpoint,
    room_invite::{RoomMode, RoomRoutes},
};
use maka_remote_transport::{
    Relay, TlsTrust,
    host::HostPeerTransport,
    maka_server::{
        HeartbeatRequest, MakaServer, MakaServerClient, MakaServerConfig, ServerUpdates,
    },
    server::{RelayServer, RelayTls},
};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn machine(sandbox: &Sandbox) -> (Arc<Host>, Arc<RootStore>) {
    let path = sandbox.root.clone();
    let root = tokio::task::spawn_blocking(move || {
        let ns = RootNamespaces {
            ownership: path.with_file_name("owners"),
            control: path.with_file_name("control"),
        };
        RootOwner::create(&path, &ns).unwrap()
    })
    .await
    .unwrap();
    let migrations: Vec<_> = ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let store = Arc::new(RootStore::open(Arc::new(root), &migrations).await.unwrap());
    (open_stored_host(store.clone()).await, store)
}

#[tokio::test]
async fn direct_udp_room_invite() {
    timeout(Duration::from_secs(60), scenario(None, false))
        .await
        .unwrap();
}

#[tokio::test]
async fn public_relay_only_room_invite() {
    let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
    let relay = RelayServer::bind(
        None,
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        Some(&tls),
        None,
    )
    .await
    .unwrap();
    let endpoint = RelayEndpoint {
        url: format!("https://{}", relay.https_addr().unwrap()),
        cert_sha256: Some(hex::encode(tls.cert_sha256())),
        quic_port: None,
    };
    timeout(Duration::from_secs(60), scenario(Some(endpoint), false))
        .await
        .unwrap();
    relay.shutdown().await.unwrap();
}

#[tokio::test]
async fn guest_keeps_own_directory_online() {
    timeout(Duration::from_secs(60), scenario(None, true))
        .await
        .unwrap();
}

async fn scenario(relay: Option<RelayEndpoint>, own_server: bool) {
    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let (guest_host, guest_store) = machine(&a).await;
    let (host, store) = machine(&b).await;
    let directory = tempfile::tempdir().unwrap();
    let stop = CancellationToken::new();
    let own = if own_server {
        let addr = Some("127.0.0.1:0".parse().unwrap());
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let trust = TlsTrust::LeafSha256(tls.cert_sha256());
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            state_dir: directory.path().into(),
            relay_http: None,
            api_http: None,
            relay_https: addr,
            api_https: addr,
            quic: None,
            advertise_host: None,
            extra_advertise_hosts: vec![],
            credentials: Some(tls),
            publish_pin: true,
            relay_auth_token: Some("private-a".into()),
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: vec![],
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        })
        .await
        .unwrap();
        let client = MakaServerClient::new(&ready.server_url, trust).unwrap();
        let joined = server
            .join_local_host(
                guest_host.device_identity(),
                guest_host.root_id().parse().unwrap(),
                "Guest".into(),
            )
            .await
            .unwrap();
        let private = Relay::new(&ready.relay_urls[0], None, Some("private-a".into())).unwrap();
        let transport_a = HostPeerTransport::bind(&guest_host, &[private], true)
            .await
            .unwrap()
            .require_directory_grant(client.clone(), joined.host_token.clone())
            .unwrap();
        let urls = transport_a.wait_for_relay().await.unwrap();
        client
            .heartbeat(
                &joined.host_token,
                &HeartbeatRequest {
                    relay_urls: urls.clone(),
                    capabilities: vec!["native-peer".into()],
                    since_revision: None,
                },
            )
            .await
            .unwrap();
        let (send_a, _recv_a) = HostPeerTransport::ingress();
        let serving_a = tokio::spawn(transport_a.serve(send_a, stop.clone(), |_, _| {}));

        Some((server, client, joined, urls, serving_a, _recv_a))
    } else {
        None
    };
    let owner = RunOwner {
        deployment: host.source().deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
    };
    let data = store.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    let home = RoomHome::new(host.clone(), data.clone(), owner.clone());
    let guest = GuestRooms::new(guest_store.data_writer().unwrap(), a.root.clone());
    let (send, _recv) = HostPeerTransport::ingress();
    let (routes, serving) = if let Some(ref route) = relay {
        let transport = home
            .attach(
                HostPeerTransport::bind(&host, &[Relay::new(route, None, None).unwrap()], true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let relays = transport.wait_for_relay().await.unwrap();
        assert!(transport.dialer().addr().ip_addrs().next().is_none());
        (
            RoomRoutes::from_endpoints(relays, vec![]),
            tokio::spawn(transport.serve(send, stop.clone(), |_, _| {})),
        )
    } else {
        home.bind_direct(stop.clone()).await.unwrap()
    };
    for (id, title, incognito) in [
        ("s_room", "Workshop", false),
        ("s_other", "Other", false),
        ("s_private", "Hidden", true),
    ] {
        let config =
            json!({"title":title,"incognito":incognito,"kind":"room","labels":[],"pinned":false});
        store.create_session(id, id, &config, 1000).await.unwrap();
        data.write(rooms.create_statement(id.into())).await.unwrap();
    }
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let issue = |room| {
        home.issue(
            room,
            "Home",
            RoomMode::Collaborate,
            routes.clone(),
            1,
            expires,
        )
    };
    assert!(issue("s_private").await.is_err());
    let uri = issue("s_room").await.unwrap();
    assert_eq!(guest.preview(&uri).await.unwrap(), "Workshop");
    let id = guest.join(&uri, "Ada", None).await.unwrap();
    let peer = guest.connection(&id).await.unwrap();
    let mut view = peer.subscribe(&id).await.unwrap();
    let mut changes = guest_store
        .data_writer()
        .unwrap()
        .subscribe_changes()
        .unwrap();
    store
        .update_session_metadata("s_room", 1, |config: &mut serde_json::Value| {
            config["title"] = json!("Renamed");
            Ok(())
        })
        .await
        .unwrap();
    while guest.joined(&id).await.unwrap().unwrap().room_title != "Renamed" {
        changes.changed().await.unwrap();
    }
    let post = |room: &str, id: &str, text: &str| Post {
        session: room.into(),
        id: id.into(),
        at: UnixMillis(2000),
        author: RoomAuthor::Human,
        content: text.into(),
        reply_to: None,
        mentions: vec![],
        deliveries: vec![],
        published_evidence: vec![],
    };
    data.write(rooms.post_statement(post("s_other", "rm_hidden", "orchid private")))
        .await
        .unwrap();
    let mut hello = post("s_room", "rm_first", "orchid hello");
    let bytes = b"sample";
    let file = ArtifactStore::new(data.clone())
        .upload(Upload::new(
            SessionScope {
                owner,
                session: "s_room".into(),
            },
            "upload-note".into(),
            "note".into(),
            Artifact {
                id: upload_artifact_id("s_room", "note"),
                session_id: "s_room".into(),
                turn_id: "upload_note".into(),
                created_at: 1900,
                name: "note.txt".into(),
                kind: ArtifactKind::File,
                size_bytes: bytes.len() as u64,
                mime_type: Some("text/plain".into()),
                summary: Some(content_digest(bytes)),
                source: ArtifactSource::UserUpload,
            },
            bytes.to_vec(),
        ))
        .await
        .unwrap()
        .artifact;
    hello.content.attachments = Some(vec![AttachmentRef {
        kind: AttachmentKind::from_metadata("text/plain", &file.name),
        name: file.name,
        mime_type: file.mime_type.unwrap(),
        bytes: file.size_bytes,
        storage_ref: StorageRef::SessionFile {
            session_id: file.session_id,
            relative_path: file.id,
        },
    }]);
    data.write(rooms.post_statement(hello)).await.unwrap();
    while view.next().await.unwrap().through < 1 {}
    {
        use futures_util::StreamExt as _;
        use maka_agent_api::contract::RoomLinkKind;
        use maka_agent_native::RoomNetwork as _;
        let mut watched = guest.watch(&id);
        let wm = watched.next().await.unwrap().unwrap();
        assert!(wm.through >= 1);
        let link = wm.link.expect("watchRoom should report live link metrics");
        assert_eq!(
            link.kind,
            if relay.is_some() {
                RoomLinkKind::Relay
            } else {
                RoomLinkKind::Direct
            }
        );
        assert!(link.rtt_ms < 5_000, "unexpected RTT: {} ms", link.rtt_ms);
    }
    let request = |r| peer.request(&id, r);
    let (mut send_post, mut recv_post) = peer.0.open_bi().await.unwrap();
    maka_remote_transport::room_send(
        &mut send_post,
        &json!({
            "kind":"request", "membershipId":id,
            "request":{"kind":"post","text":"guest reply","mentions":[],
              "caller":{"kind":"human"},"execution":{"sessionId":"s_other"}}
        }),
    )
    .await
    .unwrap();
    let posted: serde_json::Value = maka_remote_transport::room_recv(&mut recv_post)
        .await
        .unwrap();
    assert_eq!(
        posted["Ok"]["items"][0]["author"],
        format!("guest_human_{id}")
    );
    let page = request(tail()).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].text, "guest reply");
    let reply = page.items[0].id.clone();
    assert_eq!(page.before.as_ref(), Some(&reply));
    let saved = rooms.get("s_room", &reply).await.unwrap().unwrap();
    assert_eq!(saved.content.text, "guest reply");
    assert_eq!(
        saved.author,
        RoomAuthor::GuestHuman {
            membership_id: id.clone(),
            display_name: "Ada".into()
        }
    );
    let first = request(RoomRequest::Page {
        through: None,
        position: RoomPosition::Before {
            message_id: reply.clone(),
        },
        limit: 1,
    })
    .await
    .unwrap();
    assert_eq!(first.items[0].text, "orchid hello");
    assert_eq!(first.after.as_deref(), Some("rm_first"));
    let next = request(RoomRequest::Page {
        through: None,
        position: RoomPosition::After {
            message_id: first.after.unwrap(),
        },
        limit: 1,
    })
    .await
    .unwrap();
    assert_eq!(next.items[0].id, reply);
    let found = request(RoomRequest::Search {
        query: "orchid".into(),
        limit: 10,
    })
    .await
    .unwrap();
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].id, "rm_first");
    let react = |remove| RoomRequest::React {
        message_id: "rm_first".into(),
        emoji: "👍".into(),
        remove,
    };
    request(react(false)).await.unwrap();
    assert_eq!(
        rooms
            .get("s_room", "rm_first")
            .await
            .unwrap()
            .unwrap()
            .reactions[0]
            .emoji,
        "👍"
    );
    request(react(true)).await.unwrap();
    assert!(
        rooms
            .get("s_room", "rm_first")
            .await
            .unwrap()
            .unwrap()
            .reactions
            .is_empty()
    );
    for forbidden in [
        RoomRequest::Edit {
            message_id: "rm_first".into(),
            text: "changed".into(),
        },
        RoomRequest::Delete {
            message_id: "rm_first".into(),
        },
        say("[@outside](maka://session/s_other)"),
        RoomRequest::Post {
            text: "outside".into(),
            mentions: vec!["s_other".into()],
            reply_to: None,
        },
        RoomRequest::Page {
            through: None,
            position: RoomPosition::Message {
                message_id: "rm_hidden".into(),
            },
            limit: 1,
        },
    ] {
        assert!(request(forbidden).await.is_err());
    }
    assert_eq!(request(tail()).await.unwrap().through, 2);
    assert!(peer.request("s_other", tail()).await.is_err());
    let attachment = &first.items[0].attachments[0].id;
    assert_eq!(
        peer.attachment(&id, "rm_first", attachment).await.unwrap(),
        b"sample"
    );
    data.write(rooms.delete_message_statement(
        "s_room".into(),
        "rm_first".into(),
        RoomActor::Human,
        UnixMillis(3000),
    ))
    .await
    .unwrap();
    assert!(peer.attachment(&id, "rm_first", attachment).await.is_err());
    assert_eq!(request(tail()).await.unwrap().items[0].text, "guest reply");
    let second = home
        .issue(
            "s_other",
            "Home",
            RoomMode::ChatOnly,
            routes.clone(),
            1,
            expires,
        )
        .await
        .unwrap();
    for (session, private) in [("s_baka", false), ("s_secret", true)] {
        guest_store
            .create_session(
                session,
                session,
                &json!({"title":"Ada’s baka","incognito":private}),
                1000,
            )
            .await
            .unwrap();
    }
    assert!(
        guest
            .join(&second, "Ada", Some("s_secret".into()))
            .await
            .is_err()
    );
    let other = guest
        .join(&second, "Ada", Some("s_baka".into()))
        .await
        .unwrap();
    let live = guest.connection(&other).await.unwrap();
    assert_eq!(peer.0.stable_id(), live.0.stable_id());
    let projection = live.request(&other, tail()).await.unwrap();
    assert!(
        projection
            .members
            .iter()
            .any(|m| m.name == "Ada’s baka" && m.id == format!("guest_agent_{other}"))
    );
    assert!(
        !serde_json::to_string(&projection)
            .unwrap()
            .contains("s_baka")
    );
    let mut active = peer.subscribe(&id).await.unwrap();
    assert_eq!(active.next().await.unwrap().through, 2);
    let stranger = maka_remote_transport::PeerEndpoint::bind_room(
        &maka_remote_pairing::DeviceIdentity::generate().unwrap(),
        &routes,
    )
    .await
    .unwrap();
    let stranger_client = RoomClient(
        stranger
            .connect_room(&host.device_identity().public_key().to_string(), &routes)
            .await
            .unwrap(),
    );
    denied(&stranger_client, &id).await;
    stranger.close().await;
    home.kick(&id).await.unwrap();
    assert!(active.next().await.is_err());
    denied(&peer, &id).await;
    if let Some((_, client, joined, urls, _, _)) = &own {
        let snapshot = client.directory(&joined.host_token).await.unwrap();
        assert_eq!(snapshot.hosts.len(), 1);
        let entry = &snapshot.hosts[0];
        assert!(entry.online);
        assert_eq!(entry.root_id.to_string(), guest_host.root_id());
        assert_eq!(&entry.relay_urls, urls);
    }
    assert!(host.list_peer_access().await.unwrap().is_empty());

    assert_eq!(
        live.request(&other, tail()).await.unwrap().items[0].text,
        "orchid private"
    );
    let key = guest
        .joined(&other)
        .await
        .unwrap()
        .unwrap()
        .key_file
        .unwrap();
    drop(guest);
    let guest = GuestRooms::new(guest_store.data_writer().unwrap(), a.root.clone());
    guest.resume().await.unwrap();
    let live = guest.connection(&other).await.unwrap();
    let sent = live
        .request(
            &other,
            RoomRequest::Post {
                text: format!("[@baka](maka://session/guest_agent_{other})"),
                mentions: vec![format!("guest_agent_{other}")],
                reply_to: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.items[0].mentions, [format!("guest_agent_{other}")]);
    assert!(sent.items[0].deliveries.is_empty());
    let mine = sent.items[0].id.clone();
    let edited = live
        .request(
            &other,
            RoomRequest::Edit {
                message_id: mine.clone(),
                text: "after restart".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(edited.items[0].text, "after restart");
    live.request(&other, RoomRequest::Delete { message_id: mine })
        .await
        .unwrap();
    let revoked = issue("s_room").await.unwrap();
    let ticket =
        maka_remote_pairing::room_invite::RoomInvite::parse(&revoked, expires - 1).unwrap();
    home.revoke_invite(ticket.invite_id).await.unwrap();
    assert!(live.preview(&revoked).await.is_err());
    let single = issue("s_room").await.unwrap();
    let keys = [
        Uuid::new_v4().simple().to_string(),
        Uuid::new_v4().simple().to_string(),
    ];
    let redeem = |index: usize| live.redeem(&single, &keys[index], "Ada", None);
    let (left, right) = tokio::join!(redeem(0), redeem(1));
    let (index, winner) = match (left, right) {
        (Ok(joined), Err(_)) => (0, joined.membership_id),
        (Err(_), Ok(joined)) => (1, joined.membership_id),
        _ => panic!("single-use invite must admit exactly one join"),
    };
    assert_eq!(redeem(index).await.unwrap().membership_id, winner);
    assert_eq!(
        live.request(&winner, tail()).await.unwrap().items[0].text,
        "guest reply"
    );
    assert_ne!(winner, id);
    assert!(
        live.request(
            &winner,
            RoomRequest::Delete {
                message_id: reply.clone()
            }
        )
        .await
        .is_err()
    );
    if !own_server && routes.relays.is_empty() {
        use maka_cli::room_protocol::{AgentHint, RoomMemberEvent};
        let hint = || {
            Some(AgentHint {
                session_id: "s_agent".into(),
                title: "External agent".into(),
            })
        };
        let ticket = issue("s_room").await.unwrap();
        let member = live
            .redeem(&ticket, "offline", "Ada", hint())
            .await
            .unwrap()
            .membership_id;
        let mut events = live.events(&member).await.unwrap();
        assert_eq!(
            events.next().await.unwrap(),
            RoomMemberEvent::Title("Renamed".into())
        );
        events.ack().await.unwrap();
        let mention = |member: &str, id: &str| {
            let mut msg = post("s_room", id, id);
            msg.mentions.push(format!("guest_agent_{member}"));
            rooms.post_statement(msg)
        };
        data.write(mention(&member, "rm_pending")).await.unwrap();
        let wake = events.next().await.unwrap();
        assert!(matches!(&wake,RoomMemberEvent::Wake{message_id,..} if message_id=="rm_pending"));
        drop(events);
        let mut replay = live.events(&member).await.unwrap();
        assert_eq!(replay.next().await.unwrap(), wake);
        drop(replay);
        data.write(rooms.delete_message_statement(
            "s_room".into(),
            "rm_pending".into(),
            RoomActor::Human,
            UnixMillis(4000),
        ))
        .await
        .unwrap();
        data.write(mention(&member, "rm_new")).await.unwrap();
        let mut stream = live.events(&member).await.unwrap();
        assert!(
            matches!(stream.next().await.unwrap(),RoomMemberEvent::Wake{message_id,..} if message_id=="rm_new")
        );
        drop(stream);
        live.leave(&member).await.unwrap();
        let ticket = issue("s_room").await.unwrap();
        let fresh = live
            .redeem(&ticket, "fresh", "Ada", hint())
            .await
            .unwrap()
            .membership_id;
        assert_ne!(member, fresh);
        let mut stream = live.events(&fresh).await.unwrap();
        assert_eq!(
            stream.next().await.unwrap(),
            RoomMemberEvent::Title("Renamed".into())
        );
        stream.ack().await.unwrap();
        data.write(mention(&fresh, "rm_fresh")).await.unwrap();
        assert!(
            matches!(stream.next().await.unwrap(),RoomMemberEvent::Wake{message_id,..} if message_id=="rm_fresh")
        );
        stream.ack().await.unwrap();
        assert_eq!(
            live.events(&member).await.unwrap().next().await.unwrap(),
            RoomMemberEvent::Revoked
        );
    }
    home.kick(&winner).await.unwrap();
    assert!(redeem(index).await.is_err());
    while guest.joined(&id).await.unwrap().unwrap().state
        != maka_agent_state::room::guest::JoinedState::Revoked
    {
        changes.changed().await.unwrap();
    }
    guest.leave(&other).await.unwrap();
    assert!(!a.root.join(key).try_exists().unwrap());
    denied(&live, &other).await;
    stop.cancel();
    serving.await.unwrap().unwrap();
    if let Some((server, _, _, _, serving_a, _recv_a)) = own {
        serving_a.await.unwrap().unwrap();
        server.shutdown().await.unwrap();
    }
    host.shutdown().await.unwrap();
    guest_host.shutdown().await.unwrap();
}

fn tail() -> RoomRequest {
    RoomRequest::Page {
        through: None,
        position: RoomPosition::Tail,
        limit: 1,
    }
}

fn say(text: &str) -> RoomRequest {
    RoomRequest::Post {
        text: text.into(),
        mentions: vec![],
        reply_to: None,
    }
}

async fn denied(peer: &RoomClient, id: &str) {
    assert!(peer.request(id, tail()).await.is_err());
    assert!(peer.request(id, say("revoked")).await.is_err());
    assert!(peer.subscribe(id).await.is_err());
}

async fn agent(
    client: &maka_host_runtime::application::host::Client,
    method: &str,
    input: serde_json::Value,
) -> serde_json::Value {
    crate::baka_watch::call(client, "agent", method, input, Default::default()).await
}

async fn room_output(sandbox: &Sandbox, args: &[&str]) -> std::process::Output {
    crate::host_support::command(sandbox)
        .unwrap()
        .arg("room")
        .args(args)
        .arg("--root")
        .arg(&sandbox.root)
        .output()
        .await
        .unwrap()
}

async fn room_cli(sandbox: &Sandbox, args: &[&str]) -> serde_json::Value {
    let output = room_output(sandbox, args).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn room_cli_invite_join_leave() {
    use crate::host_support::Host as Process;
    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let roles = b.workspace.join(".maka/agents");
    tokio::fs::create_dir_all(&roles).await.unwrap();
    tokio::fs::write(
        roles.join("reader.md"),
        "---\nname: Reader\n---\nRead the discussion.",
    )
    .await
    .unwrap();
    let mut first = Process::spawn(&a).unwrap();
    let mut second = Process::spawn(&b).unwrap();
    let (mut home, _) = first.ready().await.unwrap();
    let (mut guest, _) = second.ready().await.unwrap();
    let created = agent(
        &home,
        "create",
        json!({
            "kind":"room", "title":"Workshop", "labels":[],
            "workspace":{"kind":"directory","path":a.workspace}
        }),
    )
    .await;
    let room = created["session"]["id"].as_str().unwrap();
    let now = || jiff::Timestamp::now().as_millisecond();
    let before = now();
    let invite = room_cli(
        &a,
        &[
            "invite",
            room,
            "--mode",
            "chat_only",
            "--ttl-hours",
            "2",
            "--max-uses",
            "4",
        ],
    )
    .await;
    let uri = invite["uri"].as_str().unwrap();
    let issued = agent(&home, "roomInvites", json!({"sessionId":room})).await;
    let saved = &issued["invites"][0];
    assert_eq!(saved["inviteId"], invite["inviteId"]);
    assert_eq!(saved["maxUses"], 4);
    assert!((before..=now()).contains(&(saved["expiresAtMs"].as_i64().unwrap() - 7_200_000)));

    for args in [
        &["join", uri, "--new-role", "reader"][..],
        &["join", uri, "--baka"],
    ] {
        let rejected = room_output(&b, args).await;
        assert_eq!(rejected.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("chat_only"));
    }
    assert_eq!(
        agent(&guest, "sessionList", json!({})).await["sessions"],
        json!([])
    );
    assert!(agent(&guest, "bakaOutbox", json!({"limit":0})).await["sessionId"].is_null());

    let visit = async |uri: &str, binding: &[&str], key: &str| {
        let mut args = vec!["join", uri, "--name", "Ada"];
        args.extend_from_slice(binding);
        let joined = room_cli(&b, &args).await;
        let mut list = agent(&guest, "joinedRooms", json!({})).await;
        let entry = list["rooms"][0].take();
        assert_eq!(entry["name"], "Ada");
        assert_eq!(entry["roomId"], room);
        assert_eq!(entry["sessionId"], joined["sessionId"]);
        assert_eq!(entry["membershipId"], joined["membershipId"]);
        if binding.contains(&"--new-role") {
            assert_eq!(room_cli(&b, &args).await, joined);
            let detail = agent(
                &guest,
                "observe",
                json!({"sessionId":entry["localSessionId"]}),
            )
            .await;
            assert_eq!(
                detail["session"]["homeRoom"]["membershipId"],
                joined["membershipId"]
            );
            assert_eq!(
                detail["session"]["permissions"]["access"],
                "danger_full_access"
            );
        } else if binding.contains(&"--session") {
            let detail = agent(
                &guest,
                "observe",
                json!({"sessionId":entry["localSessionId"]}),
            )
            .await;
            assert!(detail["session"].get("homeRoom").is_none());
        }
        assert_eq!(
            room_cli(&b, &["leave", joined[key].as_str().unwrap()]).await,
            true
        );
        assert_eq!(
            agent(&guest, "joinedRooms", json!({})).await["rooms"],
            json!([])
        );
        entry
    };
    let human = visit(uri, &[], "membershipId").await;
    assert_eq!(human["mode"], "chat_only");
    assert!(human.get("localSessionId").is_none());

    let invite = room_cli(&a, &["invite", room, "--max-uses", "3"]).await;
    let uri = invite["uri"].as_str().unwrap();
    let created = visit(uri, &["--new-role", "reader"], "sessionId").await;
    assert_eq!(created["mode"], "collaborate");
    let local = created["localSessionId"].as_str().unwrap();
    let read = agent(&guest, "sessionRead", json!({"sessionId":local})).await;
    assert_eq!(read["session"]["roleSlug"], "reader");
    let existing = visit(uri, &["--session", local], "sessionId").await;
    assert_eq!(existing["localSessionId"], local);
    let bound = visit(uri, &["--baka"], "membershipId").await;
    let baka = agent(&guest, "bakaOutbox", json!({"limit":0})).await;
    assert_eq!(bound["localSessionId"].as_str().unwrap(), baka["sessionId"]);

    let ticket = room_cli(&a, &["invite", room]).await;
    let link = ticket["uri"].as_str().unwrap();
    let preview = agent(&guest, "previewRoomInvite", json!({"uri":link})).await;
    assert_eq!(preview["title"], "Workshop");
    let joined = room_cli(&b, &["join", link, "--name", "Lin"]).await;
    let guest_id = format!("guest_human_{}", joined["membershipId"].as_str().unwrap());
    let state = agent(&home, "roomState", json!({"sessionId":room})).await;
    assert!(
        state["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sessionId"] == guest_id && m["title"] == "Lin")
    );

    // Home renames a local Agent member and itself ("human") via roomManage; Guest sees updates
    // in joined roomState and is rejected if it tries to call rename_member.
    let home_baka = agent(
        &home,
        "create",
        json!({
            "kind": "agent",
            "title": "Baka",
            "labels": [],
            "workspace": {"kind": "directory", "path": a.workspace}
        }),
    )
    .await;
    let home_baka_id = home_baka["session"]["id"].as_str().unwrap().to_owned();
    let original_baka_title = "Baka".to_owned();
    agent(
        &home,
        "roomManage",
        json!({"sessionId": room, "action": {"kind": "add_members", "memberSessionIds": [&home_baka_id]}}),
    )
    .await;
    let renamed_baka = agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room,
            "action": {"kind": "rename_member", "sessionId": &home_baka_id, "displayName": "Room Baka"}
        }),
    )
    .await;
    assert_eq!(renamed_baka["kind"], "member_renamed");
    assert_eq!(renamed_baka["title"], "Room Baka");
    assert_eq!(
        agent(&home, "sessionRead", json!({"sessionId": &home_baka_id})).await["session"]["title"],
        original_baka_title,
        "rename_member must not mutate underlying session title"
    );
    let renamed_owner = agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room,
            "action": {"kind": "rename_member", "sessionId": "human", "displayName": "Host Captain"}
        }),
    )
    .await;
    assert_eq!(renamed_owner["kind"], "member_renamed");
    assert_eq!(renamed_owner["title"], "Host Captain");
    let home_after = agent(&home, "roomState", json!({"sessionId": room})).await;
    assert_eq!(home_after["ownerDisplayName"], "Host Captain");
    assert!(
        home_after["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sessionId"] == home_baka_id && m["title"] == "Room Baka")
    );
    let joined_room_uri = joined["sessionId"].as_str().unwrap();
    let guest_after = agent(&guest, "roomState", json!({"sessionId": joined_room_uri})).await;
    assert_eq!(guest_after["ownerDisplayName"], "Host Captain");
    assert!(
        guest_after["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sessionId"] == "human" && m["title"] == "Host Captain")
    );
    assert!(
        guest_after["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["title"] == "Room Baka")
    );
    // Guest must be rejected when attempting rename_member on either "human" or any agent.
    for target in ["human", home_baka_id.as_str()] {
        let mut call = guest
            .call(
                "agent",
                "roomManage".into(),
                json!({
                    "sessionId": joined_room_uri,
                    "action": {"kind": "rename_member", "sessionId": target, "displayName": "Hijack"}
                }),
                Default::default(),
            )
            .await
            .unwrap();
        call.start().await.unwrap();
        let mut reply = call.receive().await.unwrap();
        if let maka_host_runtime::application::transport::Reply::Prepared { .. } = reply {
            reply = call.confirm(json!({"purpose": "room-test"})).await.unwrap();
        }
        let error_text = format!("{reply:?}");
        assert!(
            error_text.contains("Only renaming your own membership"),
            "Guest must be rejected when calling rename_member for {target}, got: {error_text}"
        );
    }
    // Clearing aliases with whitespace restores defaults on both Home and Guest views.
    agent(
        &home,
        "roomManage",
        json!({"sessionId": room, "action": {"kind": "rename_member", "sessionId": &home_baka_id, "displayName": "   "}}),
    )
    .await;
    agent(
        &home,
        "roomManage",
        json!({"sessionId": room, "action": {"kind": "rename_member", "sessionId": "human", "displayName": ""}}),
    )
    .await;
    let home_cleared = agent(&home, "roomState", json!({"sessionId": room})).await;
    assert!(home_cleared.get("ownerDisplayName").is_none());
    assert!(
        home_cleared["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sessionId"] == home_baka_id && m["title"] == original_baka_title)
    );
    let guest_cleared = agent(&guest, "roomState", json!({"sessionId": joined_room_uri})).await;
    assert!(guest_cleared.get("ownerDisplayName").is_none());
    assert!(
        guest_cleared["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sessionId"] == "human" && m["title"] == "Human")
    );
    let removed = agent(
        &home,
        "roomManage",
        json!({
            "sessionId":room, "action":{"kind":"remove_members","memberSessionIds":[guest_id]}
        }),
    )
    .await;
    assert_eq!(removed["removed"], json!([guest_id]));
    first.quit(&mut home).await.unwrap();
    second.quit(&mut guest).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bound_agent_and_baka_reply_from_real_hosts() {
    use crate::{
        baka_watch::{save_connection, upload_bytes, wait_completed},
        host_support::Host as Process,
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest,
        NormalizedRole, TurnContext, TurnPlan, Usage,
    };
    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let mut first = Process::spawn(&a).unwrap();
    let mut second = Process::spawn(&b).unwrap();
    let (mut home, _) = first.ready().await.unwrap();
    let (mut guest, _) = second.ready().await.unwrap();
    let outgoing = Arc::new(std::sync::Mutex::new(String::new()));
    let upload = outgoing.clone();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![
                ModelEntry::simple("gpt-4.1"),
                ModelEntry::simple("gpt-4.1-mini"),
            ],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _: &TurnContext| {
            let plan = TurnPlan::new().with_usage(Usage::new(100, 10));
            let Some(wake) = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == NormalizedRole::User)
                .map(|m| &m.text)
                .filter(|t| t.contains("Scope: room-only") && t.contains("fetch-and-reply"))
            else {
                return plan.push_text("done").finish(FinishReason::Stop);
            };
            let call = |id: &str, name: &str, args| {
                plan.push_tool_call(id, name, args)
                    .finish(FinishReason::ToolCalls)
            };
            let last = req.messages.last().unwrap();
            let tool = last.tool_call_id.as_deref();
            let parse = |prefix: &str| -> serde_json::Value {
                let line = wake.lines().find_map(|s| s.strip_prefix(prefix)).unwrap();
                serde_json::from_str(line.strip_suffix(')').unwrap()).unwrap()
            };
            match tool {
                Some("pin") => {
                    assert!(last.text.contains("pin-tail-verified"), "{}", last.text);
                    let path = wake
                        .lines()
                        .find(|s| s.starts_with("Attachment "))
                        .unwrap()
                        .split_once(": ")
                        .unwrap()
                        .1;
                    call("file", "Read", json!({"path":path}))
                }
                Some("file") => {
                    assert!(last.text.contains("visible-on-demand"), "{}", last.text);
                    let reply = parse("Reply with SessionSend(");
                    call("room", "Read", json!({"path":reply["sessionId"]}))
                }
                Some("room") => {
                    assert!(
                        last.text.contains("fetch-and-reply")
                            && last.text.contains("pin-tail-verified"),
                        "{}",
                        last.text
                    );
                    let mut reply = parse("Reply with SessionSend(");
                    reply["message"] = json!("read-and-replied");
                    reply["attachments"] = json!([*upload.lock().unwrap()]);
                    call("reply", "SessionSend", reply)
                }
                Some("reply") => {
                    assert!(last.text.contains("posted"), "{}", last.text);
                    TurnPlan::new()
                        .push_text("done")
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::Stop)
                }
                _ if req.tools.iter().any(|t| t.name == "SessionRead")
                    || tool == Some("discover") =>
                {
                    call("pin", "SessionRead", parse("SessionRead("))
                }
                _ => call(
                    "discover",
                    "tool_search",
                    json!({"query":"SessionRead SessionSend Read","limit":8}),
                ),
            }
        })
        .start()
        .await
        .unwrap();
    let connection = save_connection(&guest, &server.base_url()).await;
    let model =
        json!({"kind":"model","connectionId":connection,"modelId":"gpt-4.1","thinkingLevel":null});
    for baka in [true, false] {
        let created = agent(
            &home,
            "create",
            json!({
                "kind": "room", "title": "Workshop", "labels": [],
                "workspace": {"kind": "directory", "path": a.workspace}
            }),
        )
        .await;
        let room = created["session"]["id"].as_str().unwrap();
        let pin = agent(
            &home,
            "send",
            json!({"sessionId":room,"message":format!("{}pin-tail-verified","x".repeat(300))}),
        )
        .await;
        agent(
            &home,
            "roomManage",
            json!({"sessionId":room,"action":{"kind":"pin","messageId":pin["messageId"]}}),
        )
        .await;
        let local = if baka {
            let opened = agent(&guest, "openBaka", json!({"title":"Room Baka"})).await;
            let baka = opened["sessionId"].as_str().unwrap();
            let start = agent(
                &guest,
                "send",
                json!({"sessionId":baka,"message":"start","backend":model}),
            )
            .await;
            wait_completed(&guest, baka, &start["messageId"]).await;
            baka.to_owned()
        } else {
            let created = agent(
                &guest,
                "create",
                json!({
                    "title": "Room agent", "labels": [], "backend": model,
                    "workspace": {"kind": "directory", "path": b.workspace}
                }),
            )
            .await;
            created["session"]["id"].as_str().unwrap().to_owned()
        };
        *outgoing.lock().unwrap() =
            upload_bytes(&guest, &local, "answer.txt", b"uploaded-by-guest".to_vec()).await;
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 120_000;
        let invite = agent(&home, "sessionManage", json!({
            "sessionId": room,
            "action": {"kind": "create_room_invite", "mode": "collaborate", "maxUses": 1, "expiresAtMs": expires}
        })).await;
        let joined = agent(
            &guest,
            "sessionManage",
            json!({
                "sessionId": local,
                "action": {"kind": "join_room", "uri": invite["uri"], "name": "Ada"}
            }),
        )
        .await;
        let member = joined["membershipId"].as_str().unwrap();
        let target = format!("guest_agent_{member}");
        let list = agent(&guest, "sessionList", json!({"kind":"room"})).await;
        assert!(
            list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == joined["sessionId"])
        );
        let file = upload_bytes(&home, room, "note.txt", b"visible-on-demand".to_vec()).await;
        let sent = agent(&home, "send", json!({
            "sessionId": room, "message": "fetch-and-reply", "mentions": [target], "attachments": [file]
        })).await;
        assert_eq!(sent["deliveries"][0]["kind"], "accepted", "{sent}");
        let read = || agent(&home, "sessionRead", json!({"sessionId":room}));
        let mut page = read().await;
        for _ in 0..200 {
            if page["transcript"]["items"][1]["deliveryStates"][0]["kind"] == "replied" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            page = read().await;
        }
        let items = &page["transcript"]["items"];
        assert_eq!(items[1]["deliveryStates"][0]["kind"], "replied", "{items}");
        assert_eq!(items[2]["text"], "read-and-replied");
        assert_eq!(items[2]["author"]["kind"], "guest_agent");
        assert_eq!(items[2]["author"]["membershipId"], member);
        assert_eq!(items[2]["replyTo"], sent["messageId"]);
        assert_eq!(items[2]["attachments"][0]["name"], "answer.txt");
        let anchor = agent(
            &guest,
            "sessionRead",
            json!({
                "sessionId":joined["sessionId"], "messageId":pin["messageId"], "anchor":"at"
            }),
        )
        .await;
        assert_eq!(anchor["transcript"]["items"][0]["id"], pin["messageId"]);
        assert!(
            anchor["transcript"]["items"][0]["text"]
                .as_str()
                .unwrap()
                .contains("pin-tail-verified")
        );
        let before = agent(
            &guest,
            "sessionRead",
            json!({
                "sessionId":joined["sessionId"], "messageId":items[2]["id"], "anchor":"before"
            }),
        )
        .await;
        assert_eq!(before["transcript"]["items"][0]["id"], pin["messageId"]);
        assert_eq!(before["transcript"]["items"][1]["id"], sent["messageId"]);
        let cursor = before["transcript"]["afterCursor"]
            .as_str()
            .expect("before-reply page should expose an afterCursor");
        let next = agent(
            &guest,
            "sessionRead",
            json!({
                "sessionId":joined["sessionId"], "cursor":cursor
            }),
        )
        .await;
        assert_eq!(next["transcript"]["items"][0]["id"], items[2]["id"]);
        let found = agent(
            &guest,
            "sessionRead",
            json!({"sessionId":joined["sessionId"],"searchQuery":"read-and-replied"}),
        )
        .await;
        assert_eq!(found["transcript"]["items"][0]["id"], items[2]["id"]);
        if baka {
            second.quit(&mut guest).await.unwrap();
            let withdrawn=agent(&home,"send",json!({"sessionId":room,"message":"withdrawn-secret","mentions":[target],"attachments":[file]})).await;
            agent(&home,"roomManage",json!({"sessionId":room,"action":{"kind":"delete_message","messageId":withdrawn["messageId"]}})).await;
            let offline = agent(
                &home,
                "send",
                json!({"sessionId":room,"message":"offline-silent","mentions":[target]}),
            )
            .await;
            second = Process::spawn(&b).unwrap();
            guest = second.ready().await.unwrap().0;
            let mut last = serde_json::Value::Null;
            for _ in 0..200 {
                let status = agent(
                    &home,
                    "sessionRead",
                    json!({"sessionId":room,"messageId":offline["messageId"],"anchor":"at"}),
                )
                .await;
                last = status["transcript"]["items"][0]["deliveryStates"][0]["kind"].clone();
                if last == "silent" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert_eq!(last, "silent");
            let transcript = agent(&guest, "sessionRead", json!({"sessionId":local})).await;
            let messages = transcript["transcript"]["items"].as_array().unwrap();
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("offline-silent")))
                    .count(),
                1,
                "{transcript}"
            );
            assert!(!transcript.to_string().contains("withdrawn-secret"));
            let history = agent(
                &guest,
                "history",
                json!({"sessionId":local,"position":{"kind":"tail"}}),
            )
            .await;
            let marks = agent(
                &guest,
                "historyLandmarks",
                json!({"sessionId":local,"through":history["through"]}),
            )
            .await;
            assert!(
                marks["landmarks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|mark| mark["roomReply"]
                        == json!({"sessionId":joined["sessionId"],"messageId":items[2]["id"]})
                        && mark["label"].as_str().unwrap().contains("read-and-replied")),
                "{marks}"
            );
        }
        agent(
            &guest,
            "sessionManage",
            json!({"sessionId":joined["sessionId"],"action":{"kind":"leave_room"}}),
        )
        .await;
    }
    first.quit(&mut home).await.unwrap();
    second.quit(&mut guest).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn scoped_room_grants_enforce_auth_survive_invite_expiry_and_relay_restart_and_wipe_on_kick()
{
    use maka_agent_state::room::guest::JoinedState;
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_host_runtime::application::host::remote_access::PathSource;
    use maka_remote_pairing::{
        DeviceIdentity, ROOM_MEMBER_GRANT_BUCKET_SECS, ROOM_MEMBER_GRANT_MIN_TTL_SECS,
        RelayGrantError, RelayGrantScope, RelaySecret, room_invite::RoomInvite,
    };
    use maka_remote_transport::PeerEndpoint;

    timeout(Duration::from_secs(90), async {
        let root_secret_str = "room-private-root-secret-must-never-leak-K";
        let secret = RelaySecret::new(root_secret_str).unwrap();
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_server = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(root_secret_str),
        )
        .await
        .unwrap();
        let relay_addr = relay_server.https_addr().unwrap();
        let endpoint = RelayEndpoint {
            url: format!("https://{relay_addr}"),
            cert_sha256: Some(hex::encode(tls.cert_sha256())),
            quic_port: None,
        };

        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "Private Relay Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session("s_scoped", "s_scoped", &room_cfg, 1000)
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_scoped".into()))
            .await
            .unwrap();

        let alice_relay = Relay::new(&endpoint, None, Some(root_secret_str.into())).unwrap();
        let grants = RoomGrantSource::default();
        grants.set_local_relays(std::slice::from_ref(&alice_relay));
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop = CancellationToken::new();
        let (send, _recv) = HostPeerTransport::ingress();
        let transport = home
            .attach(
                HostPeerTransport::bind(&alice_host, &[alice_relay], true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_relays = transport.wait_for_relay().await.unwrap();
        alice_host.set_native_relays(PathSource::ManualPublic, ready_relays.clone()).unwrap();
        let serving = tokio::spawn(transport.serve(send, stop.clone(), |_, _| {}));

        // 1. Issue a short-lived (3s) Room invite; verify zero root secret K leakage and
        // cryptographic RoomInvite grant claims.
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_expires_ms = now_ms + 3_000;
        let invite_routes = grants
            .mint_invite_routes(ready_relays.clone(), vec![], invite_expires_ms)
            .await
            .unwrap();
        let invite_uri = home
            .issue(
                "s_scoped",
                "Alice",
                RoomMode::Collaborate,
                invite_routes,
                2,
                invite_expires_ms,
            )
            .await
            .unwrap();
        assert!(
            !invite_uri.contains(root_secret_str),
            "invite URI must never contain raw root secret K"
        );
        let parsed_invite = RoomInvite::parse(&invite_uri, now_ms).unwrap();
        let invite_grant = parsed_invite.routes.relays[0]
            .relay_grant
            .as_deref()
            .expect("private relay invite must carry a scoped mrg1 grant");
        assert!(invite_grant.starts_with("mrg1."));
        let any_peer = DeviceIdentity::generate().unwrap().public_key();
        let verified_invite = secret
            .verify_grant(invite_grant, &any_peer, now_ms / 1000)
            .unwrap();
        assert_eq!(verified_invite.scope, RelayGrantScope::RoomInvite);
        assert_eq!(verified_invite.sub, None);

        // 2. Zero-config relay-only Guest Bob previews and joins without knowing K.
        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
        assert_eq!(
            bob.preview(&invite_uri).await.unwrap(),
            "Private Relay Room"
        );
        let membership_id = bob.join(&invite_uri, "Bob", None).await.unwrap();

        // Wait for subscription connection to be ready and post a message.
        let initial_post = bob
            .connection(&membership_id)
            .await
            .unwrap()
            .request(
                &membership_id,
                RoomRequest::Post {
                    text: "hello via scoped grant".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(initial_post.items.len(), 1);

        // 3. Verify Bob's persisted routes_json contains zero K and a peer-bound 29-30d RoomMember grant.
        let bob_row = bob.joined(&membership_id).await.unwrap().unwrap();
        assert!(
            !bob_row.routes_json.contains(root_secret_str),
            "guest SQLite routes_json must never contain raw root secret K"
        );
        let bob_routes: RoomRoutes = serde_json::from_str(&bob_row.routes_json).unwrap();
        let member_grant = bob_routes.relays[0]
            .relay_grant
            .as_deref()
            .expect("persisted guest routes must hold a peer-bound RoomMember grant");
        assert_ne!(member_grant, invite_grant);
        let bob_key_path = bob_sb.root.join(bob_row.key_file.as_deref().unwrap());
        let bob_identity = DeviceIdentity::load_or_create(&bob_key_path).unwrap();
        let bob_pub = bob_identity.public_key();
        let verify_now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let verified_member = secret
            .verify_grant(member_grant, &bob_pub, verify_now)
            .unwrap();
        assert_eq!(verified_member.scope, RelayGrantScope::RoomMember);
        assert_eq!(verified_member.sub, Some(bob_pub));
        assert!(verified_member.exp_unix_secs >= verify_now + ROOM_MEMBER_GRANT_MIN_TTL_SECS - 60);
        assert!(
            verified_member.exp_unix_secs
                <= verify_now + ROOM_MEMBER_GRANT_MIN_TTL_SECS + ROOM_MEMBER_GRANT_BUCKET_SECS + 60
        );

        // 4. Eve steals Bob's RoomMember grant and tries to connect to RelayServer -> rejected!
        let eve = DeviceIdentity::generate().unwrap();
        let eve_ep = PeerEndpoint::bind_room(&eve, &bob_routes).await.unwrap();
        let eve_dial = timeout(
            Duration::from_secs(10),
            eve_ep.connect_room(&alice_host.device_identity().public_key().to_string(), &bob_routes),
        )
        .await;
        assert!(
            eve_dial.is_err() || eve_dial.unwrap().is_err(),
            "Eve must not connect with Bob's peer-bound RoomMember grant"
        );
        assert!(
            eve_ep.has_relay_auth_denied(),
            "RelayServer must reject Eve with ServerDeniedAuth"
        );
        eve_ep.close().await;

        // 5. Wait for the 3s RoomInvite grant to expire, then restart RelayServer on the same
        // address + TLS + K and verify both live reconnect AND cold restart of Bob succeed.
        tokio::time::sleep(Duration::from_secs(4)).await;
        let after_expiry = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(
            secret.verify_grant(invite_grant, &bob_pub, after_expiry),
            Err(RelayGrantError::Expired)
        );
        relay_server.shutdown().await.unwrap();
        let restarted_relay = RelayServer::bind(
            None,
            Some(relay_addr),
            None,
            Some(&tls),
            Some(root_secret_str),
        )
        .await
        .unwrap();

        // First verify LIVE reconnect of the existing Bob instance (without dropping bob).
        let mut live_reconnected = false;
        for _ in 0..40 {
            if let Ok(client) = bob.connection(&membership_id).await
                && client
                    .request(
                        &membership_id,
                        RoomRequest::Post {
                            text: "live reconnect after invite expiry and relay restart".into(),
                            mentions: vec![],
                            reply_to: None,
                        },
                    )
                    .await
                    .is_ok()
            {
                live_reconnected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(
            live_reconnected,
            "existing live Guest Bob must reconnect using RoomMember grant after RoomInvite expires and RelayServer restarts"
        );

        // Next simulate a cold restart of Bob (fresh GuestRooms from the same SQLite + key directory).
        drop(bob);
        let bob_cold = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
        bob_cold.resume().await.unwrap();
        let mut reconnected = false;
        for _ in 0..40 {
            if let Ok(client) = bob_cold.connection(&membership_id).await
                && client
                    .request(
                        &membership_id,
                        RoomRequest::Post {
                            text: "survived invite expiry and relay restart".into(),
                            mentions: vec![],
                            reply_to: None,
                        },
                    )
                    .await
                    .is_ok()
            {
                reconnected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(
            reconnected,
            "cold-restarted Guest Bob must reconnect using RoomMember grant after RoomInvite expires and RelayServer restarts"
        );

        // 6. Alice kicks Bob -> immediate rejection on already-open connection + revocation and wiped grants.
        let open_client = bob_cold.connection(&membership_id).await.unwrap();
        let mut bob_changes = bob_data.subscribe_changes().unwrap();
        home.kick(&membership_id).await.unwrap();
        let kicked_rpc = open_client
            .request(
                &membership_id,
                RoomRequest::Post {
                    text: "must be rejected immediately after kick".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await;
        assert!(
            kicked_rpc.is_err(),
            "already-open connection must reject RPC immediately after Home kicks Guest"
        );
        while bob_cold.joined(&membership_id).await.unwrap().unwrap().state != JoinedState::Revoked {
            bob_changes.changed().await.unwrap();
        }
        let revoked_row = bob_cold.joined(&membership_id).await.unwrap().unwrap();
        assert_eq!(revoked_row.state, JoinedState::Revoked);
        assert!(
            !revoked_row.routes_json.contains("mrg1.")
                && !revoked_row.routes_json.contains(root_secret_str),
            "revoked guest row must strip all relay grants: {}",
            revoked_row.routes_json
        );
        let revoked_routes: RoomRoutes = serde_json::from_str(&revoked_row.routes_json).unwrap();
        assert!(!revoked_routes.has_grants());
        for _ in 0..40 {
            if !bob_key_path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !bob_key_path.exists(),
            "guest identity key file must be deleted after last room for Home is revoked"
        );

        // A revoked Guest that kept a copy of its DeviceIdentity and unexpired RoomMember
        // grant must be rejected by Stream::Routes (no infinite 30-day grant renewal).
        let revoked_ep = PeerEndpoint::bind_room(&bob_identity, &bob_routes)
            .await
            .unwrap();
        let revoked_conn = revoked_ep
            .connect_room(
                &alice_host.device_identity().public_key().to_string(),
                &bob_routes,
            )
            .await
            .unwrap();
        let revoked_refresh = maka_cli::room_protocol::RoomClient(revoked_conn)
            .refresh_routes(&membership_id)
            .await;
        assert!(
            revoked_refresh.is_err(),
            "revoked Guest must never be allowed to mint a fresh RoomMember grant via Stream::Routes"
        );
        revoked_ep.close().await;

        stop.cancel();
        serving.await.unwrap().unwrap();
        restarted_relay.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn joined_host_mints_room_grants_via_maka_server_without_local_root_secret() {
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_host_runtime::application::host::remote_access::PathSource;
    use maka_remote_pairing::{
        DeviceIdentity, RelayGrantScope, RelaySecret, room_invite::RoomInvite,
    };

    timeout(Duration::from_secs(90), async {
        let root_secret_str = "server-only-private-relay-secret-K";
        let secret = RelaySecret::new(root_secret_str).unwrap();
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_server = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(root_secret_str),
        )
        .await
        .unwrap();
        let relay_endpoint = RelayEndpoint {
            url: format!("https://{}", relay_server.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls.cert_sha256())),
            quic_port: None,
        };
        let server_control_relay =
            Relay::new(&relay_endpoint, None, Some(root_secret_str.into())).unwrap();

        let server_dir = tempfile::tempdir().unwrap();
        let server_tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let server_trust = TlsTrust::LeafSha256(server_tls.cert_sha256());
        let server_addr = Some("127.0.0.1:0".parse().unwrap());
        let server_cfg = MakaServerConfig {
            state_dir: server_dir.path().into(),
            relay_http: None,
            api_http: None,
            relay_https: server_addr,
            api_https: server_addr,
            quic: None,
            advertise_host: None,
            extra_advertise_hosts: vec![],
            credentials: Some(server_tls),
            publish_pin: true,
            relay_auth_token: None,
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: vec![],
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        };
        let (maka_server, ready) =
            MakaServer::bind_with_control_relays(server_cfg, &[server_control_relay])
                .await
                .unwrap();
        let server_client = MakaServerClient::new(&ready.server_url, server_trust).unwrap();

        // Alice is a Joined Host: she does NOT possess root_secret_str locally, only her
        // fleet grant from MakaServer and her host_token for POST /api/v1/host/relay-grant.
        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;

        let joined = maka_server
            .join_local_host(
                alice_host.device_identity(),
                alice_host.root_id().parse().unwrap(),
                "Alice Joined".into(),
            )
            .await
            .unwrap();
        let alice_fleet_grant = joined
            .directory
            .relay_grants
            .get(&relay_endpoint.url)
            .expect("MakaServer must issue a fleet grant for control relay")
            .clone();
        assert!(!alice_fleet_grant.contains(root_secret_str));
        assert!(alice_fleet_grant.starts_with("mrg1."));

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "Joined Host Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session("s_joined_host", "s_joined_host", &room_cfg, 1000)
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_joined_host".into()))
            .await
            .unwrap();

        // Wire ONLY joined_server (no local relay secrets!) on Alice's RoomGrantSource.
        let grants = RoomGrantSource::default();
        grants.set_joined_server(Some((server_client.clone(), joined.host_token.clone())));
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop = CancellationToken::new();
        let (send, _recv) = HostPeerTransport::ingress();
        let alice_fleet_relay = Relay::new(&relay_endpoint, None, Some(alice_fleet_grant)).unwrap();
        let transport = home
            .attach(
                HostPeerTransport::bind(&alice_host, &[alice_fleet_relay], true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_relays = transport.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ServerDefault, ready_relays.clone())
            .unwrap();
        let serving = tokio::spawn(transport.serve(send, stop.clone(), |_, _| {}));

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let expires_ms = now_ms + 60_000;
        let invite_routes = grants
            .mint_invite_routes(ready_relays, vec![], expires_ms)
            .await
            .unwrap();
        let invite_uri = home
            .issue(
                "s_joined_host",
                "Alice Joined",
                RoomMode::Collaborate,
                invite_routes,
                1,
                expires_ms,
            )
            .await
            .unwrap();
        assert!(!invite_uri.contains(root_secret_str));
        let parsed = RoomInvite::parse(&invite_uri, now_ms).unwrap();
        let invite_grant = parsed.routes.relays[0]
            .relay_grant
            .as_deref()
            .expect("Joined Host invite must receive RoomInvite grant from MakaServer");
        let verified_invite = secret
            .verify_grant(
                invite_grant,
                &DeviceIdentity::generate().unwrap().public_key(),
                now_ms / 1000,
            )
            .unwrap();
        assert_eq!(verified_invite.scope, RelayGrantScope::RoomInvite);

        // Zero-config Guest Bob joins the Joined Host's Room and exchanges messages.
        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data, bob_sb.root.clone());
        let membership_id = bob.join(&invite_uri, "Bob", None).await.unwrap();
        let posted = bob
            .connection(&membership_id)
            .await
            .unwrap()
            .request(
                &membership_id,
                RoomRequest::Post {
                    text: "hello joined host via server-minted grant".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(posted.items.len(), 1);
        assert_eq!(
            posted.items[0].text,
            "hello joined host via server-minted grant"
        );

        let bob_row = bob.joined(&membership_id).await.unwrap().unwrap();
        assert!(!bob_row.routes_json.contains(root_secret_str));
        let bob_routes: RoomRoutes = serde_json::from_str(&bob_row.routes_json).unwrap();
        let member_grant = bob_routes.relays[0]
            .relay_grant
            .as_deref()
            .expect("Joined Host Redeem must mint RoomMember grant via MakaServer");
        let bob_pub =
            DeviceIdentity::load_or_create(&bob_sb.root.join(bob_row.key_file.as_deref().unwrap()))
                .unwrap()
                .public_key();
        let verified_member = secret
            .verify_grant(
                member_grant,
                &bob_pub,
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
            )
            .unwrap();
        assert_eq!(verified_member.scope, RelayGrantScope::RoomMember);
        assert_eq!(verified_member.sub, Some(bob_pub));

        stop.cancel();
        serving.await.unwrap().unwrap();
        maka_server.shutdown().await.unwrap();
        relay_server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn room_relay_switch_pushes_routes_online_and_recovers_offline_guest_via_new_invite() {
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_host_runtime::application::host::remote_access::PathSource;
    use maka_remote_pairing::{DeviceIdentity, RelayGrantScope, RelaySecret};

    timeout(Duration::from_secs(90), async {
        let secret_a_str = "relay-switch-secret-A";
        let secret_b_str = "relay-switch-secret-B";
        let secret_b = RelaySecret::new(secret_b_str).unwrap();
        let tls_a = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let tls_b = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_a_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_a),
            Some(secret_a_str),
        )
        .await
        .unwrap();
        let relay_b_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_b),
            Some(secret_b_str),
        )
        .await
        .unwrap();
        let ep_a = RelayEndpoint {
            url: format!("https://{}", relay_a_srv.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls_a.cert_sha256())),
            quic_port: None,
        };
        let ep_b = RelayEndpoint {
            url: format!("https://{}", relay_b_srv.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls_b.cert_sha256())),
            quic_port: None,
        };
        let relay_a = Relay::new(&ep_a, None, Some(secret_a_str.into())).unwrap();
        let relay_b = Relay::new(&ep_b, None, Some(secret_b_str.into())).unwrap();

        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let carol_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;
        let (_carol_host, carol_store) = machine(&carol_sb).await;

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "Relay Switch Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session("s_switch", "s_switch", &room_cfg, 1000)
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_switch".into()))
            .await
            .unwrap();

        let grants = RoomGrantSource::default();
        grants.set_local_relays(std::slice::from_ref(&relay_a));
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop_a = CancellationToken::new();
        let (send_a, _recv_a) = HostPeerTransport::ingress();
        let transport_a = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_a), true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_a = transport_a.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ManualPublic, ready_a.clone())
            .unwrap();
        let serving_a = tokio::spawn(transport_a.serve(send_a, stop_a.clone(), |_, _| {}));

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_a_routes = grants
            .mint_invite_routes(ready_a, vec![], now_ms + 60_000)
            .await
            .unwrap();
        let invite_a = home
            .issue(
                "s_switch",
                "Alice",
                RoomMode::Collaborate,
                invite_a_routes,
                2,
                now_ms + 60_000,
            )
            .await
            .unwrap();

        let bob_data = bob_store.data_writer().unwrap();
        let bob_online = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
        let bob_id = bob_online.join(&invite_a, "Bob", None).await.unwrap();
        bob_online
            .connection(&bob_id)
            .await
            .unwrap()
            .request(
                &bob_id,
                RoomRequest::Post {
                    text: "bob on relay A".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();

        let carol_agent_cfg = json!({
            "title": "Carol Agent",
            "incognito": false,
            "kind": "agent",
            "labels": [],
            "pinned": false
        });
        carol_store
            .create_session("s_carol_agent", "s_carol_agent", &carol_agent_cfg, 1000)
            .await
            .unwrap();
        let carol_data = carol_store.data_writer().unwrap();
        let carol_initial = GuestRooms::new(carol_data.clone(), carol_sb.root.clone());
        let carol_id = carol_initial
            .join(&invite_a, "Carol", Some("s_carol_agent".into()))
            .await
            .unwrap();
        // Wait until Bob's event stream is active on Home, then take Carol offline.
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(carol_initial);

        // Switch Alice from Relay A to Relay B: announce BEFORE stopping A!
        grants
            .announce_relays_before_stop(
                Some(std::slice::from_ref(&relay_b)),
                None,
                vec![ep_b.clone()],
            )
            .await;
        stop_a.cancel();
        serving_a.await.unwrap().unwrap();
        alice_host.stop_remote_path(PathSource::ManualPublic);
        relay_a_srv.shutdown().await.unwrap();

        let stop_b = CancellationToken::new();
        let (send_b, _recv_b) = HostPeerTransport::ingress();
        let transport_b = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_b), true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_b = transport_b.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ManualPublic, ready_b.clone())
            .unwrap();
        let serving_b = tokio::spawn(transport_b.serve(send_b, stop_b.clone(), |_, _| {}));

        // Online Bob must have persisted Relay B's RoomMember grant and communicate over Relay B.
        let mut bob_on_b = false;
        for _ in 0..40 {
            if let Ok(client) = bob_online.connection(&bob_id).await
                && client
                    .request(
                        &bob_id,
                        RoomRequest::Post {
                            text: "bob auto-migrated to relay B".into(),
                            mentions: vec![],
                            reply_to: None,
                        },
                    )
                    .await
                    .is_ok()
            {
                bob_on_b = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(
            bob_on_b,
            "online Guest Bob must receive pre-stop Routes push and migrate to Relay B"
        );
        let bob_row = bob_online.joined(&bob_id).await.unwrap().unwrap();
        assert!(bob_row.routes_json.contains(&ep_b.url));
        assert!(!bob_row.routes_json.contains(secret_b_str));

        // Offline Carol wakes up still pointing at dead Relay A; joining a new invite on Relay B
        // must preserve her membership_id and refresh her routes to Relay B's RoomMember grant.
        let carol_recovered = GuestRooms::new(carol_data, carol_sb.root.clone());
        let now_b = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_b_routes = grants
            .mint_invite_routes(ready_b, vec![], now_b + 60_000)
            .await
            .unwrap();
        let invite_b = home
            .issue(
                "s_switch",
                "Alice",
                RoomMode::Collaborate,
                invite_b_routes,
                1,
                now_b + 60_000,
            )
            .await
            .unwrap();
        let preview_before = maka_agent_native::RoomNetwork::preview(&carol_recovered, &invite_b)
            .await
            .unwrap();
        assert_eq!(
            preview_before.membership_id.as_deref(),
            Some(carol_id.as_str())
        );
        assert!(
            preview_before.needs_route_refresh,
            "previewRoomInvite must flag needsRouteRefresh=true when active room routes changed"
        );
        let rejoined_id = carol_recovered
            .join(&invite_b, "Carol", None)
            .await
            .unwrap();
        assert_eq!(
            rejoined_id, carol_id,
            "re-joining via new invite must preserve existing membership_id"
        );
        let carol_row = carol_recovered.joined(&carol_id).await.unwrap().unwrap();
        assert_eq!(
            carol_row.local_session_id.as_deref(),
            Some("s_carol_agent"),
            "refreshing routes with session=None must preserve the existing bound local Agent"
        );
        let rebind_err = carol_recovered
            .join(&invite_b, "Carol", Some("s_other_agent".into()))
            .await;
        assert!(
            rebind_err.is_err(),
            "explicitly passing a different local sessionId must still be rejected"
        );
        let carol_routes: RoomRoutes = serde_json::from_str(&carol_row.routes_json).unwrap();
        assert_eq!(carol_routes.relays[0].endpoint.url, ep_b.url);
        let carol_pub = DeviceIdentity::load_or_create(
            &carol_sb.root.join(carol_row.key_file.as_deref().unwrap()),
        )
        .unwrap()
        .public_key();
        let verified = secret_b
            .verify_grant(
                carol_routes.relays[0].relay_grant.as_deref().unwrap(),
                &carol_pub,
                now_b / 1000,
            )
            .unwrap();
        assert_eq!(verified.scope, RelayGrantScope::RoomMember);
        assert_eq!(verified.sub, Some(carol_pub));
        let carol_post = carol_recovered
            .connection(&carol_id)
            .await
            .unwrap()
            .request(
                &carol_id,
                RoomRequest::Post {
                    text: "carol recovered on relay B".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(carol_post.items[0].text, "carol recovered on relay B");
        let preview_after = maka_agent_native::RoomNetwork::preview(&carol_recovered, &invite_b)
            .await
            .unwrap();
        assert_eq!(
            preview_after.membership_id.as_deref(),
            Some(carol_id.as_str())
        );
        assert!(
            !preview_after.needs_route_refresh,
            "previewRoomInvite must clear needsRouteRefresh once routes and live link match"
        );

        stop_b.cancel();
        serving_b.await.unwrap().unwrap();
        relay_b_srv.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn legacy_v1_home_interoperates_with_current_guest_rooms() {
    use maka_agent_state::room::{guest::JoinedState, invite::MemberEvent};
    use maka_remote_pairing::{DeviceIdentity, room_invite::RoomInvite};
    use maka_remote_transport::{PeerEndpoint, ROOM_ALPN, room_recv_limited, room_send};
    use tokio::io::join;

    timeout(Duration::from_secs(30), async {
        let legacy_home_id = DeviceIdentity::generate().unwrap();
        let legacy_ep = PeerEndpoint::bind_direct(&legacy_home_id, vec![ROOM_ALPN.to_vec()])
            .await
            .unwrap();
        let routes = RoomRoutes {
            relays: vec![],
            direct_addrs: legacy_ep.addr().ip_addrs().copied().collect(),
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let (_ticket, invite_uri) = RoomInvite::issue(
            &legacy_home_id,
            "s_legacy_v1".into(),
            "Legacy Room".into(),
            "Old Home".into(),
            "r_legacy_home".into(),
            RoomMode::ChatOnly,
            routes,
            now_ms + 60_000,
            now_ms,
        )
        .unwrap();

        let stop = CancellationToken::new();
        let server_stop = stop.clone();
        let server = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt as _;
            loop {
                let incoming = tokio::select! {
                    () = server_stop.cancelled() => break,
                    incoming = legacy_ep.accept() => match incoming {
                        Some(incoming) => incoming,
                        None => break,
                    },
                };
                let Ok(conn) = incoming.await else {
                    continue;
                };
                assert_eq!(conn.alpn(), ROOM_ALPN);
                tokio::spawn(async move {
                    while let Ok((send, recv)) = conn.accept_bi().await {
                        let mut io = join(recv, send);
                        let req: serde_json::Value =
                            match room_recv_limited(&mut io, 1024 * 1024).await {
                                Ok(v) => v,
                                Err(_) => break,
                            };
                        match req.get("kind").and_then(|v| v.as_str()) {
                            Some("redeem") => {
                                // Legacy v1 wire format returns plain String membership_id.
                                let resp: std::result::Result<String, serde_json::Value> =
                                    Ok("m_legacy_v1".into());
                                let _ = room_send(&mut io, &resp).await;
                                let _ = io.shutdown().await;
                            }
                            Some("events") => {
                                let _ = room_send(
                                    &mut io,
                                    &MemberEvent::Title("Renamed Legacy Room".into()),
                                )
                                .await;
                                let _ = room_recv_limited::<_, ()>(&mut io, 16).await;
                                let _ = room_send(&mut io, &MemberEvent::Revoked).await;
                                let _ = room_recv_limited::<_, ()>(&mut io, 16).await;
                                let _ = io.shutdown().await;
                            }
                            _ => {}
                        }
                    }
                });
            }
            legacy_ep.close().await;
        });

        let bob_sb = Sandbox::new().await.unwrap();
        let (_bob_host, bob_store) = machine(&bob_sb).await;
        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
        let mut bob_changes = bob_data.subscribe_changes().unwrap();

        let membership_id = bob.join(&invite_uri, "Bob", None).await.unwrap();
        assert_eq!(membership_id, "m_legacy_v1");

        while bob.joined(&membership_id).await.unwrap().unwrap().state != JoinedState::Revoked {
            bob_changes.changed().await.unwrap();
        }
        let row = bob.joined(&membership_id).await.unwrap().unwrap();
        assert_eq!(row.room_title, "Renamed Legacy Room");
        assert_eq!(row.state, JoinedState::Revoked);

        stop.cancel();
        let _ = server.await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn builtin_dual_listener_bearer_https_relay_mints_and_serves_room_invites() {
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_remote_pairing::{
        DeviceIdentity, RelayGrantScope, RelaySecret, room_invite::RoomInvite,
    };

    timeout(Duration::from_secs(90), async {
        let own_secret_str = "builtin-dual-listener-bearer-secret";
        let secret = RelaySecret::new(own_secret_str).unwrap();
        let server_dir = tempfile::tempdir().unwrap();
        let server_tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let server_cfg = MakaServerConfig {
            state_dir: server_dir.path().into(),
            relay_http: Some("127.0.0.1:0".parse().unwrap()),
            api_http: Some("127.0.0.1:0".parse().unwrap()),
            relay_https: Some("127.0.0.1:0".parse().unwrap()),
            api_https: Some("127.0.0.1:0".parse().unwrap()),
            quic: None,
            advertise_host: None,
            extra_advertise_hosts: vec![],
            credentials: Some(server_tls),
            publish_pin: true,
            relay_auth_token: Some(own_secret_str.into()),
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: vec![],
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Builtin,
            web_ui: None,
            allow_insecure_http: false,
        };
        let (maka_server, ready) = MakaServer::bind_with_control_relays(server_cfg, &[])
            .await
            .unwrap();
        let loopback_api_url = format!("http://{}/", ready.api_http_addr.unwrap());
        let loopback_client = MakaServerClient::new(&loopback_api_url, TlsTrust::System).unwrap();
        assert!(
            ready
                .relay_urls
                .iter()
                .all(|r| r.url.starts_with("https://")),
            "external shareable relay_urls must be HTTPS: {:?}",
            ready.relay_urls
        );

        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;

        let joined = maka_server
            .join_local_host(
                alice_host.device_identity(),
                alice_host.root_id().parse().unwrap(),
                "Alice Builtin".into(),
            )
            .await
            .unwrap();
        let local_relay_ep = joined.relay_urls[0].clone();
        assert!(
            local_relay_ep.url.starts_with("http://127.0.0.1:"),
            "local Built-in Host transport must connect via loopback HTTP: {}",
            local_relay_ep.url
        );
        let local_relay = Relay::new(
            &local_relay_ep,
            None,
            joined.directory.relay_auth_token.clone(),
        )
        .unwrap();

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "Builtin Dual Listener Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session("s_dual", "s_dual", &room_cfg, 1000)
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_dual".into()))
            .await
            .unwrap();

        let grants = RoomGrantSource::default();
        grants.set_joined_server(Some((loopback_client.clone(), joined.host_token.clone())));
        grants.set_server_relays(std::slice::from_ref(&local_relay));
        let local_loopback_url = format!("http://{}/", ready.relay_http_addr.unwrap());
        grants.set_server_room_relays(Some((local_loopback_url, ready.relay_urls.clone())), true);
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop = CancellationToken::new();
        let (send, _recv) = HostPeerTransport::ingress();
        let transport = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&local_relay), true)
                    .await
                    .unwrap()
                    .require_directory_grant(loopback_client.clone(), joined.host_token.clone())
                    .unwrap(),
            )
            .unwrap();
        let _ready_local = transport.wait_for_relay().await.unwrap();
        let serving = tokio::spawn(transport.serve(send, stop.clone(), |_, _| {}));

        let shareable_relays = home.effective_room_relays();
        assert_eq!(shareable_relays, ready.relay_urls);
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let expires_ms = now_ms + 60_000;
        let invite_routes = grants
            .mint_invite_routes(shareable_relays, vec![], expires_ms)
            .await
            .unwrap();
        let invite_uri = home
            .issue(
                "s_dual",
                "Alice Builtin",
                RoomMode::Collaborate,
                invite_routes,
                1,
                expires_ms,
            )
            .await
            .unwrap();
        assert!(!invite_uri.contains(own_secret_str));
        let parsed = RoomInvite::parse(&invite_uri, now_ms).unwrap();
        assert_eq!(
            parsed.routes.relays[0].endpoint.url,
            ready.relay_urls[0].url
        );
        let invite_grant = parsed.routes.relays[0].relay_grant.as_deref().expect(
            "dual-listener Built-in invite must include mrg1 grant for external HTTPS relay",
        );
        assert_eq!(
            secret
                .verify_grant(
                    invite_grant,
                    &DeviceIdentity::generate().unwrap().public_key(),
                    now_ms / 1000,
                )
                .unwrap()
                .scope,
            RelayGrantScope::RoomInvite
        );

        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data, bob_sb.root.clone());
        let membership_id = bob.join(&invite_uri, "Bob", None).await.unwrap();
        let posted = bob
            .connection(&membership_id)
            .await
            .unwrap()
            .request(
                &membership_id,
                RoomRequest::Post {
                    text: "guest over HTTPS reached builtin host on loopback HTTP".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            posted.items[0].text,
            "guest over HTTPS reached builtin host on loopback HTTP"
        );
        let bob_row = bob.joined(&membership_id).await.unwrap().unwrap();
        let bob_routes: RoomRoutes = serde_json::from_str(&bob_row.routes_json).unwrap();
        assert_eq!(bob_routes.relays[0].endpoint.url, ready.relay_urls[0].url);
        assert!(!bob_row.routes_json.contains(own_secret_str));

        stop.cancel();
        serving.await.unwrap().unwrap();
        maka_server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn builtin_with_unauthenticated_external_public_relay_keeps_external_relay_instead_of_own_https_relay()
 {
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_remote_pairing::room_invite::RoomInvite;

    timeout(Duration::from_secs(90), async {
        // External unauthenticated Public Relay A.
        let relay_a_srv = RelayServer::bind(
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let ep_a = RelayEndpoint {
            url: format!("http://{}/", relay_a_srv.http_addr().unwrap()),
            cert_sha256: None,
            quic_port: None,
        };
        let relay_a = Relay::new(&ep_a, None, None).unwrap();

        // Built-in Maka Server with its own dual listeners (loopback HTTP + Bearer HTTPS relay B)
        // PLUS external unauthenticated Public Relay A in control_relays.
        let server_dir = tempfile::tempdir().unwrap();
        let server_tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let server_cfg = MakaServerConfig {
            state_dir: server_dir.path().into(),
            relay_http: Some("127.0.0.1:0".parse().unwrap()),
            api_http: Some("127.0.0.1:0".parse().unwrap()),
            relay_https: Some("127.0.0.1:0".parse().unwrap()),
            api_https: Some("127.0.0.1:0".parse().unwrap()),
            quic: None,
            advertise_host: None,
            extra_advertise_hosts: vec![],
            credentials: Some(server_tls),
            publish_pin: true,
            relay_auth_token: Some("builtin-own-secret-B".into()),
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: vec![],
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Builtin,
            web_ui: None,
            allow_insecure_http: false,
        };
        let (maka_server, ready) =
            MakaServer::bind_with_control_relays(server_cfg, std::slice::from_ref(&relay_a))
                .await
                .unwrap();
        let loopback_api_url = format!("http://{}/", ready.api_http_addr.unwrap());
        let loopback_client = MakaServerClient::new(&loopback_api_url, TlsTrust::System).unwrap();

        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;

        // Local Built-in Host enrolls: because Relay A has no Bearer secret, server hands back
        // Relay A on ServerDefault (and ManualPublic is deduplicated to empty).
        let joined = maka_server
            .join_local_host(
                alice_host.device_identity(),
                alice_host.root_id().parse().unwrap(),
                "Alice Builtin External A".into(),
            )
            .await
            .unwrap();
        assert_eq!(joined.relay_urls, vec![ep_a.clone()]);

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "External Unauth Relay A Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session("s_ext_a", "s_ext_a", &room_cfg, 1000)
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_ext_a".into()))
            .await
            .unwrap();

        let grants = RoomGrantSource::default();
        grants.set_joined_server(Some((loopback_client.clone(), joined.host_token.clone())));
        grants.set_server_relays(std::slice::from_ref(&relay_a));
        let local_loopback_url = format!("http://{}/", ready.relay_http_addr.unwrap());
        grants.set_server_room_relays(Some((local_loopback_url, ready.relay_urls.clone())), true);
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop = CancellationToken::new();
        let (send, _recv) = HostPeerTransport::ingress();
        let transport = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_a), true)
                    .await
                    .unwrap()
                    .require_directory_grant(loopback_client.clone(), joined.host_token.clone())
                    .unwrap(),
            )
            .unwrap();
        let _ready_a = transport.wait_for_relay().await.unwrap();
        let serving = tokio::spawn(transport.serve(send, stop.clone(), |_, _| {}));

        // effective_room_relays MUST keep external Relay A and MUST NOT substitute Built-in's own HTTPS relay B.
        let effective = home.effective_room_relays();
        assert_eq!(
            effective,
            vec![ep_a.clone()],
            "external unauthenticated Public Relay A must not be overwritten with Built-in's own HTTPS relay B"
        );
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_routes = grants
            .mint_invite_routes(effective, vec![], now_ms + 60_000)
            .await
            .unwrap();
        let invite_uri = home
            .issue(
                "s_ext_a",
                "Alice Builtin External A",
                RoomMode::Collaborate,
                invite_routes,
                1,
                now_ms + 60_000,
            )
            .await
            .unwrap();
        let parsed = RoomInvite::parse(&invite_uri, now_ms).unwrap();
        assert_eq!(parsed.routes.relays[0].endpoint.url, ep_a.url);
        assert!(parsed.routes.relays[0].relay_grant.is_none());

        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data, bob_sb.root.clone());
        let membership_id = bob.join(&invite_uri, "Bob", None).await.unwrap();
        let posted = bob
            .connection(&membership_id)
            .await
            .unwrap()
            .request(
                &membership_id,
                RoomRequest::Post {
                    text: "joined via external unauthenticated relay A".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            posted.items[0].text,
            "joined via external unauthenticated relay A"
        );

        // Wait for Bob's v2 event stream to attach on Relay A, then clear Public Relay A:
        // pre-stop announcement must target Built-in's own external HTTPS relay B (not A).
        tokio::time::sleep(Duration::from_millis(200)).await;
        let fallback = grants
            .builtin_external_room_relays()
            .expect("Built-in Server must expose its own external HTTPS relay B as fallback");
        assert_eq!(fallback, ready.relay_urls);
        grants
            .announce_relays_before_stop(Some(&[]), None, fallback)
            .await;
        let mut migrated = false;
        for _ in 0..40 {
            let row = bob.joined(&membership_id).await.unwrap().unwrap();
            if let Ok(routes) = serde_json::from_str::<RoomRoutes>(&row.routes_json)
                && routes
                    .relays
                    .first()
                    .is_some_and(|r| r.endpoint.url == ready.relay_urls[0].url && r.relay_grant.is_some())
            {
                assert!(!row.routes_json.contains("builtin-own-secret-B"));
                migrated = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            migrated,
            "clearing external Public Relay A must announce Built-in's own external HTTPS relay B to online Guest Bob before stop"
        );

        stop.cancel();
        serving.await.unwrap().unwrap();
        maka_server.shutdown().await.unwrap();
        relay_a_srv.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn room_join_custom_agent_name_and_live_rename() {
    timeout(Duration::from_secs(60), async {
        let home_box = Sandbox::new().await.unwrap();
        let alice_box = Sandbox::new().await.unwrap();
        let bob_box = Sandbox::new().await.unwrap();
        let (home_host, home_store) = machine(&home_box).await;
        let (_alice_host, alice_store) = machine(&alice_box).await;
        let (_bob_host, bob_store) = machine(&bob_box).await;
        let stop = CancellationToken::new();

        let owner = RunOwner {
            deployment: home_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let home_data = home_store.data_writer().unwrap();
        let home_rooms = RoomStore::new(home_data.clone(), owner.clone());
        let home = RoomHome::new(home_host, home_data.clone(), owner);
        let (routes, serving) = home.bind_direct(stop.clone()).await.unwrap();

        home_store
            .create_session(
                "s_room",
                "s_room",
                &json!({"title": "Naming Room", "incognito": false, "kind": "room", "labels": [], "pinned": false}),
                1000,
            )
            .await
            .unwrap();
        home_data
            .write(home_rooms.create_statement("s_room".into()))
            .await
            .unwrap();

        for (guest_store, sid) in [(&alice_store, "s_alice_baka"), (&bob_store, "s_bob_baka")] {
            guest_store
                .create_session(
                    sid,
                    sid,
                    &json!({"title": "Baka", "incognito": false, "kind": "agent", "labels": [], "pinned": false}),
                    1000,
                )
                .await
                .unwrap();
        }

        let alice_guest = GuestRooms::new(
            alice_store.data_writer().unwrap(),
            alice_box.root.clone(),
        );
        let bob_guest = GuestRooms::new(
            bob_store.data_writer().unwrap(),
            bob_box.root.clone(),
        );

        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 120_000;
        let uri = home
            .issue("s_room", "Home", RoomMode::Collaborate, routes, 3, expires)
            .await
            .unwrap();

        // Custom agent display name without a bound session must be rejected explicitly.
        assert!(
            alice_guest
                .join_with_agent_name(&uri, "Alice", None, Some("Orphan Baka".into()))
                .await
                .is_err()
        );

        // Alice joins without custom agent name -> falls back to bound session title "Baka".
        let alice_id = alice_guest
            .join_with_agent_name(&uri, "Alice", Some("s_alice_baka".into()), None)
            .await
            .unwrap();
        // Bob joins with a custom agent display name (trimmed).
        let bob_id = bob_guest
            .join_with_agent_name(
                &uri,
                "Bob",
                Some("s_bob_baka".into()),
                Some("  Code Reviewer  ".into()),
            )
            .await
            .unwrap();

        let home_state = home_rooms.state("s_room").await.unwrap();
        let alice_agent = home_state
            .members
            .iter()
            .find(|m| m.session_id == format!("guest_agent_{alice_id}"))
            .unwrap();
        let bob_agent = home_state
            .members
            .iter()
            .find(|m| m.session_id == format!("guest_agent_{bob_id}"))
            .unwrap();
        assert_eq!(alice_agent.title, "Baka");
        assert_eq!(alice_agent.owner_name.as_deref(), Some("Alice"));
        assert_eq!(bob_agent.title, "Code Reviewer");
        assert_eq!(bob_agent.owner_name.as_deref(), Some("Bob"));

        // Subscribe Bob's live watermark before Alice renames herself.
        let alice_client = alice_guest.connection(&alice_id).await.unwrap();
        let bob_client = bob_guest.connection(&bob_id).await.unwrap();
        let mut bob_view = bob_client.subscribe(&bob_id).await.unwrap();
        let initial_wm = bob_view.next().await.unwrap();

        // Alice tries to rename Bob over the wire -> Home must reject.
        assert!(
            alice_client
                .request(
                    &alice_id,
                    RoomRequest::UpdateMemberName {
                        membership_id: Some(bob_id.clone()),
                        human_display_name: Some("Mallory".into()),
                        agent_title: None,
                    },
                )
                .await
                .is_err()
        );

        // Alice renames herself and her bound agent over the wire -> succeeds and notifies Bob.
        let renamed_view = alice_client
            .request(
                &alice_id,
                RoomRequest::UpdateMemberName {
                    membership_id: Some(alice_id.clone()),
                    human_display_name: Some("Alice Wu".into()),
                    agent_title: Some("Research Baka".into()),
                },
            )
            .await
            .unwrap();
        let alice_proj = renamed_view
            .members
            .iter()
            .find(|m| m.id == format!("guest_agent_{alice_id}"))
            .unwrap();
        assert_eq!(alice_proj.name, "Research Baka");
        assert_eq!(alice_proj.owner_name.as_deref(), Some("Alice Wu"));

        let next_wm = bob_view.next().await.unwrap();
        assert!(next_wm.revision > initial_wm.revision);
        let bob_seen = bob_client
            .request(&bob_id, RoomRequest::State)
            .await
            .unwrap();
        let alice_from_bob = bob_seen
            .members
            .iter()
            .find(|m| m.id == format!("guest_agent_{alice_id}"))
            .unwrap();
        assert_eq!(alice_from_bob.name, "Research Baka");
        assert_eq!(alice_from_bob.owner_name.as_deref(), Some("Alice Wu"));

        // Home adds a local Agent, renames both local Agent and owner ("human"), and pushes live updates to Bob.
        home_store
            .create_session(
                "s_home_baka",
                "s_home_baka",
                &json!({"title": "Baka", "incognito": false, "kind": "agent", "labels": [], "pinned": false}),
                1000,
            )
            .await
            .unwrap();
        home_data
            .write(home_rooms.add_members_statement(
                "s_room".into(),
                vec!["s_home_baka".into()],
                UnixMillis(1001),
            ))
            .await
            .unwrap();
        let wm_after_add = bob_view.next().await.unwrap();
        assert!(wm_after_add.revision > next_wm.revision);

        home_data
            .write(home_rooms.rename_member_statement(
                "s_room".into(),
                None,
                "s_home_baka".into(),
                "Host Architect".into(),
            ))
            .await
            .unwrap();
        let wm_after_local = bob_view.next().await.unwrap();
        assert!(wm_after_local.revision > wm_after_add.revision);
        let bob_seen_local = bob_client
            .request(&bob_id, RoomRequest::State)
            .await
            .unwrap();
        assert!(
            bob_seen_local
                .members
                .iter()
                .any(|m| m.name == "Host Architect"),
            "Bob must receive live local agent room alias"
        );
        assert_eq!(
            home_store
                .get_session::<serde_json::Value>("s_home_baka")
                .await
                .unwrap()
                .unwrap()
                .configuration["title"],
            json!("Baka")
        );

        home_data
            .write(home_rooms.rename_member_statement(
                "s_room".into(),
                None,
                "human".into(),
                "Captain Home".into(),
            ))
            .await
            .unwrap();
        let wm_after_owner = bob_view.next().await.unwrap();
        assert!(wm_after_owner.revision > wm_after_local.revision);
        let bob_seen_owner = bob_client
            .request(&bob_id, RoomRequest::State)
            .await
            .unwrap();
        assert_eq!(
            bob_seen_owner
                .members
                .iter()
                .find(|m| m.id == "human")
                .unwrap()
                .name,
            "Captain Home"
        );

        home_data
            .write(home_rooms.rename_member_statement(
                "s_room".into(),
                None,
                "human".into(),
                "".into(),
            ))
            .await
            .unwrap();
        let wm_after_clear = bob_view.next().await.unwrap();
        assert!(wm_after_clear.revision > wm_after_owner.revision);
        let bob_seen_cleared = bob_client
            .request(&bob_id, RoomRequest::State)
            .await
            .unwrap();
        assert_eq!(
            bob_seen_cleared
                .members
                .iter()
                .find(|m| m.id == "human")
                .unwrap()
                .name,
            "Human"
        );

        // Verify JoinRoom RPC deserialization with and without agentDisplayName.
        let without_custom: maka_agent_api::contract::JoinRoom =
            serde_json::from_value(json!({"uri": "maka://room/x", "name": "Alice"})).unwrap();
        assert_eq!(without_custom.agent_display_name, None);
        let with_custom: maka_agent_api::contract::JoinRoom = serde_json::from_value(json!({
            "uri": "maka://room/x",
            "name": "Alice",
            "sessionId": "s_1",
            "agentDisplayName": "Custom Baka"
        }))
        .unwrap();
        assert_eq!(
            with_custom.agent_display_name.as_deref(),
            Some("Custom Baka")
        );

        stop.cancel();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn foreground_watch_and_request_coalesce_with_background_follow_and_fail_in_bounded_time() {
    use futures_util::StreamExt as _;
    use maka_agent_native::RoomNetwork as _;

    let alice_sb = Sandbox::new().await.unwrap();
    let bob_sb = Sandbox::new().await.unwrap();
    let (alice_host, alice_store) = machine(&alice_sb).await;
    let (_bob_host, bob_store) = machine(&bob_sb).await;

    let owner = RunOwner {
        deployment: alice_host.source().deployment,
        namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
    };
    let alice_data = alice_store.data_writer().unwrap();
    let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
    let room_cfg = json!({
        "title": "Unreachable Home Room",
        "incognito": false,
        "kind": "room",
        "labels": [],
        "pinned": false
    });
    alice_store
        .create_session("s_unreachable", "s_unreachable", &room_cfg, 1000)
        .await
        .unwrap();
    alice_data
        .write(alice_rooms.create_statement("s_unreachable".into()))
        .await
        .unwrap();

    let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner);
    let stop = CancellationToken::new();
    let (routes, serving) = home.bind_direct(stop.clone()).await.unwrap();
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 60_000;
    let uri = home
        .issue(
            "s_unreachable",
            "Alice",
            RoomMode::Collaborate,
            routes,
            1,
            expires,
        )
        .await
        .unwrap();

    let bob_data = bob_store.data_writer().unwrap();
    let initial_guest = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
    let membership_id = initial_guest.join(&uri, "Bob", None).await.unwrap();
    drop(initial_guest);

    // Take Home offline so the persisted route is unreachable.
    stop.cancel();
    serving.await.unwrap().unwrap();

    // Cold-start GuestRooms so background follow() starts dialing the dead Home first.
    let guest = GuestRooms::new(bob_data, bob_sb.root.clone());
    guest.resume().await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    // Concurrent foreground watch() and request() must coalesce onto the in-flight dial and
    // surface the real timeout error within a single 15s dial budget (never 2x/3x serialized).
    let started = std::time::Instant::now();
    let (watch_first, request_result) = timeout(Duration::from_secs(22), async {
        let mut watch_stream = guest.watch(&membership_id);
        tokio::join!(
            watch_stream.next(),
            guest.request(&membership_id, RoomRequest::State),
        )
    })
    .await
    .expect("foreground watchRoom/request must not serialize behind background follow()");

    let watch_err = match watch_first.expect("watch stream must emit terminal error item") {
        Err(err) => err,
        Ok(_) => panic!("watch against offline Home must fail"),
    };
    let request_err = request_result.expect_err("request against offline Home must fail");
    assert!(
        watch_err.contains("timed out"),
        "expected timeout error on watch, got: {watch_err}"
    );
    assert!(
        request_err.contains("timed out"),
        "expected timeout error on request, got: {request_err}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(22),
        "expected single coalesced dial budget, took {:?}",
        started.elapsed()
    );
}

async fn agent_try(
    client: &maka_host_runtime::application::host::Client,
    method: &str,
    input: serde_json::Value,
) -> Result<serde_json::Value, String> {
    use maka_host_runtime::application::transport::Reply;
    use maka_plugin_core::operation::{
        OperationCleanup, OperationOutcome, OperationResult, Receipt,
    };

    let mut call = client
        .call("agent", method.into(), input, Default::default())
        .await?;
    if let Err(error) = call.start().await {
        call.close().await.unwrap();
        return Err(error);
    }
    let reply = match call.receive().await.unwrap() {
        Reply::Prepared { .. } => call
            .confirm(json!({"fixture":"room-avatars"}))
            .await
            .unwrap(),
        reply => reply,
    };
    call.close().await.unwrap();
    match reply {
        Reply::Finished { result, cleanup } => {
            cleanup.unwrap();
            result
        }
        Reply::Mutation { reply, cleanup } => {
            cleanup.unwrap();
            match reply.receipt {
                Receipt::Recorded {
                    outcome: OperationOutcome::Returned { result },
                    cleanup: OperationCleanup::Confirmed,
                } => match result {
                    OperationResult::Success { value } => Ok(value),
                    OperationResult::Failure { diagnostic } => Err(diagnostic),
                },
                unexpected => panic!("unsettled agent.{method} mutation: {unexpected:?}"),
            }
        }
        unexpected => panic!("unexpected agent.{method} reply: {unexpected:?}"),
    }
}

#[tokio::test]
async fn room_member_avatars_end_to_end_permissions_and_delivery() {
    use crate::host_support::Host as Process;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    let make_png_b64 = |w: u32, h: u32, r: u8, g: u8, b: u8, a: u8| -> String {
        let img = ImageBuffer::from_fn(w, h, |x, y| {
            Rgba([
                r.wrapping_add((x % 16) as u8),
                g.wrapping_add((y % 16) as u8),
                b,
                if a < 255 && y >= h / 2 { a } else { 255 },
            ])
        });
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        STANDARD.encode(buf)
    };

    async fn fetch_avatar_bytes(
        host: &maka_host_runtime::application::host::Client,
        session_id: String,
        avatar_id: String,
    ) -> Result<(String, Vec<u8>), String> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut offset = 0u64;
        let mut bytes = Vec::new();
        let mut mime = String::new();
        loop {
            let page = agent_try(
                host,
                "attachmentImage",
                json!({
                    "sessionId": session_id,
                    "source": { "kind": "room_avatar", "avatarId": avatar_id },
                    "offset": offset,
                }),
            )
            .await?;
            assert_eq!(page["kind"], "ready");
            if mime.is_empty() {
                mime = page["mimeType"].as_str().unwrap().to_owned();
            }
            let total = page["totalBytes"].as_u64().unwrap();
            let chunk = STANDARD.decode(page["data"].as_str().unwrap()).unwrap();
            bytes.extend_from_slice(&chunk);
            offset = bytes.len() as u64;
            if offset >= total {
                break;
            }
        }
        Ok((mime, bytes))
    }

    let home_box = Sandbox::new().await.unwrap();
    let alice_box = Sandbox::new().await.unwrap();
    let bob_box = Sandbox::new().await.unwrap();
    let mut home_proc = Process::spawn(&home_box).unwrap();
    let mut alice_proc = Process::spawn(&alice_box).unwrap();
    let mut bob_proc = Process::spawn(&bob_box).unwrap();
    let (mut home, _) = home_proc.ready().await.unwrap();
    let (mut alice, _) = alice_proc.ready().await.unwrap();
    let (mut bob, _) = bob_proc.ready().await.unwrap();

    let room_a = agent(
        &home,
        "create",
        json!({
            "kind": "room", "title": "Avatar Room A", "labels": [],
            "workspace": {"kind": "directory", "path": home_box.workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let room_b = agent(
        &home,
        "create",
        json!({
            "kind": "room", "title": "Avatar Room B", "labels": [],
            "workspace": {"kind": "directory", "path": home_box.workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let home_agent = agent(
        &home,
        "create",
        json!({
            "kind": "agent", "title": "Home Helper", "labels": [],
            "workspace": {"kind": "directory", "path": home_box.workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room_a,
            "action": { "kind": "add_members", "memberSessionIds": [home_agent] }
        }),
    )
    .await;

    let alice_agent = agent(
        &alice,
        "create",
        json!({
            "kind": "agent", "title": "Alice Baka", "labels": [],
            "workspace": {"kind": "directory", "path": alice_box.workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let bob_agent = agent(
        &bob,
        "create",
        json!({
            "kind": "agent", "title": "Bob Baka", "labels": [],
            "workspace": {"kind": "directory", "path": bob_box.workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let invite_a = agent(
        &home,
        "sessionManage",
        json!({
            "sessionId": room_a,
            "action": {"kind": "create_room_invite", "mode": "collaborate", "maxUses": 3, "expiresAtMs": expires}
        }),
    )
    .await["uri"]
        .as_str()
        .unwrap()
        .to_owned();
    let invite_b = agent(
        &home,
        "sessionManage",
        json!({
            "sessionId": room_b,
            "action": {"kind": "create_room_invite", "mode": "chat_only", "maxUses": 2, "expiresAtMs": expires}
        }),
    )
    .await["uri"]
        .as_str()
        .unwrap()
        .to_owned();

    let alice_joined = agent(
        &alice,
        "sessionManage",
        json!({
            "sessionId": alice_agent,
            "action": {"kind": "join_room", "uri": invite_a, "name": "Alice"}
        }),
    )
    .await;
    let alice_room_uri = alice_joined["sessionId"].as_str().unwrap().to_owned();
    let alice_membership = alice_joined["membershipId"].as_str().unwrap().to_owned();

    let bob_joined = agent(
        &bob,
        "sessionManage",
        json!({
            "sessionId": bob_agent,
            "action": {"kind": "join_room", "uri": invite_a, "name": "Bob"}
        }),
    )
    .await;
    let bob_room_uri = bob_joined["sessionId"].as_str().unwrap().to_owned();
    let bob_membership = bob_joined["membershipId"].as_str().unwrap().to_owned();

    let bob_joined_b = agent(
        &bob,
        "joinRoom",
        json!({ "uri": invite_b, "name": "Bob In B" }),
    )
    .await;
    let bob_room_b_uri = bob_joined_b["sessionId"].as_str().unwrap().to_owned();
    let bob_membership_b = bob_joined_b["membershipId"].as_str().unwrap().to_owned();

    // 1. Home sets Owner avatar (opaque -> 256x256 JPEG) and local Agent avatar (transparent -> 256x256 PNG).
    let owner_png = make_png_b64(320, 200, 220, 60, 40, 255);
    let agent_png = make_png_b64(200, 300, 40, 120, 220, 0);
    let owner_res = agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room_a,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "owner" },
                "dataBase64": owner_png
            }
        }),
    )
    .await;
    let owner_avatar_id = owner_res["avatarId"].as_str().unwrap().to_owned();
    assert!(maka_agent_facts::room::is_valid_room_avatar_id(
        &owner_avatar_id
    ));

    let agent_res = agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room_a,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "member", "sessionId": home_agent },
                "dataBase64": agent_png
            }
        }),
    )
    .await;
    let home_agent_avatar_id = agent_res["avatarId"].as_str().unwrap().to_owned();
    assert!(maka_agent_facts::room::is_valid_room_avatar_id(
        &home_agent_avatar_id
    ));

    // Verify Home roomState + Guest roomState projections both reflect Owner & Agent avatars.
    let home_state = agent(&home, "roomState", json!({ "sessionId": room_a })).await;
    assert_eq!(
        home_state["ownerAvatarId"].as_str(),
        Some(owner_avatar_id.as_str())
    );
    assert!(home_state["members"].as_array().unwrap().iter().any(|m| {
        m["sessionId"].as_str() == Some(home_agent.as_str())
            && m["avatarId"].as_str() == Some(home_agent_avatar_id.as_str())
    }));

    let alice_state = agent(&alice, "roomState", json!({ "sessionId": alice_room_uri })).await;
    assert_eq!(
        alice_state["ownerAvatarId"].as_str(),
        Some(owner_avatar_id.as_str())
    );
    assert!(alice_state["members"].as_array().unwrap().iter().any(|m| {
        m["sessionId"].as_str() == Some("human")
            && m["avatarId"].as_str() == Some(owner_avatar_id.as_str())
    }));
    assert!(
        alice_state["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| { m["avatarId"].as_str() == Some(home_agent_avatar_id.as_str()) })
    );

    // Verify both Home and Guest can fetch Owner (JPEG 256x256) and Agent (PNG 256x256) avatars.
    let (home_mime, home_bytes) =
        fetch_avatar_bytes(&home, room_a.clone(), owner_avatar_id.clone())
            .await
            .unwrap();
    assert_eq!(home_mime, "image/jpeg");
    assert_eq!(
        maka_agent_facts::room::room_avatar_id(&home_bytes),
        owner_avatar_id
    );
    let decoded = image::load_from_memory(&home_bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (256, 256));

    let (guest_mime, guest_bytes) =
        fetch_avatar_bytes(&alice, alice_room_uri.clone(), home_agent_avatar_id.clone())
            .await
            .unwrap();
    assert_eq!(guest_mime, "image/png");
    assert_eq!(
        maka_agent_facts::room::room_avatar_id(&guest_bytes),
        home_agent_avatar_id
    );
    let decoded_agent = image::load_from_memory(&guest_bytes).unwrap();
    assert_eq!((decoded_agent.width(), decoded_agent.height()), (256, 256));

    // 2. Home MUST be rejected when trying to modify or clear any Guest's avatar.
    assert!(
        agent_try(
            &home,
            "roomManage",
            json!({
                "sessionId": room_a,
                "action": {
                    "kind": "set_member_avatar",
                    "target": { "kind": "guest_human", "membershipId": alice_membership },
                    "dataBase64": owner_png
                }
            }),
        )
        .await
        .is_err()
    );
    assert!(
        agent_try(
            &home,
            "roomManage",
            json!({
                "sessionId": room_a,
                "action": {
                    "kind": "clear_member_avatar",
                    "target": { "kind": "guest_agent", "membershipId": alice_membership }
                }
            }),
        )
        .await
        .is_err()
    );

    // 3. Guest (Alice) sets her own human & bound agent avatars -> Home and Bob both see and fetch them.
    let alice_human_png = make_png_b64(180, 180, 30, 180, 90, 255);
    let alice_agent_png = make_png_b64(160, 240, 180, 40, 200, 128);
    let alice_human_avatar_id = agent(
        &alice,
        "roomManage",
        json!({
            "sessionId": alice_room_uri,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "guest_human", "membershipId": alice_membership },
                "dataBase64": alice_human_png
            }
        }),
    )
    .await["avatarId"]
        .as_str()
        .unwrap()
        .to_owned();
    let alice_agent_avatar_id = agent(
        &alice,
        "roomManage",
        json!({
            "sessionId": alice_room_uri,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "guest_agent", "membershipId": alice_membership },
                "dataBase64": alice_agent_png
            }
        }),
    )
    .await["avatarId"]
        .as_str()
        .unwrap()
        .to_owned();

    let bob_state = agent(&bob, "roomState", json!({ "sessionId": bob_room_uri })).await;
    assert!(bob_state["members"].as_array().unwrap().iter().any(|m| {
        m["sessionId"].as_str() == Some(format!("guest_human_{alice_membership}").as_str())
            && m["avatarId"].as_str() == Some(alice_human_avatar_id.as_str())
    }));
    assert!(bob_state["members"].as_array().unwrap().iter().any(|m| {
        m["sessionId"].as_str() == Some(format!("guest_agent_{alice_membership}").as_str())
            && m["avatarId"].as_str() == Some(alice_agent_avatar_id.as_str())
    }));
    let (_, bob_fetched_alice) =
        fetch_avatar_bytes(&bob, bob_room_uri.clone(), alice_human_avatar_id.clone())
            .await
            .unwrap();
    assert_eq!(
        maka_agent_facts::room::room_avatar_id(&bob_fetched_alice),
        alice_human_avatar_id
    );

    // 4. Guest (Alice) MUST be rejected when trying to modify Owner, Home Agent, or Bob.
    for forbidden_target in [
        json!({ "kind": "owner" }),
        json!({ "kind": "member", "sessionId": home_agent }),
        json!({ "kind": "guest_human", "membershipId": bob_membership }),
        json!({ "kind": "guest_agent", "membershipId": bob_membership }),
    ] {
        assert!(
            agent_try(
                &alice,
                "roomManage",
                json!({
                    "sessionId": alice_room_uri,
                    "action": {
                        "kind": "set_member_avatar",
                        "target": forbidden_target,
                        "dataBase64": alice_human_png
                    }
                }),
            )
            .await
            .is_err(),
            "Guest must not set avatar for {forbidden_target}"
        );
        assert!(
            agent_try(
                &alice,
                "roomManage",
                json!({
                    "sessionId": alice_room_uri,
                    "action": {
                        "kind": "clear_member_avatar",
                        "target": forbidden_target
                    }
                }),
            )
            .await
            .is_err(),
            "Guest must not clear avatar for {forbidden_target}"
        );
    }

    // Chat-only guest without bound agent cannot set guest_agent avatar.
    assert!(
        agent_try(
            &bob,
            "roomManage",
            json!({
                "sessionId": bob_room_b_uri,
                "action": {
                    "kind": "set_member_avatar",
                    "target": { "kind": "guest_agent", "membershipId": bob_membership_b },
                    "dataBase64": alice_human_png
                }
            }),
        )
        .await
        .is_err()
    );

    // 5. Illegal payloads (non-image text, SVG, > 5 MiB) are rejected on both Home and Guest.
    let bad_text_b64 = STANDARD.encode(b"definitely not an image");
    let bad_svg_b64 = STANDARD.encode(b"<svg xmlns='http://www.w3.org/2000/svg'/>");
    for bad in [&bad_text_b64, &bad_svg_b64] {
        assert!(
            agent_try(
                &home,
                "roomManage",
                json!({
                    "sessionId": room_a,
                    "action": {
                        "kind": "set_member_avatar",
                        "target": { "kind": "owner" },
                        "dataBase64": bad
                    }
                }),
            )
            .await
            .is_err()
        );
        assert!(
            agent_try(
                &alice,
                "roomManage",
                json!({
                    "sessionId": alice_room_uri,
                    "action": {
                        "kind": "set_member_avatar",
                        "target": { "kind": "guest_human", "membershipId": alice_membership },
                        "dataBase64": bad
                    }
                }),
            )
            .await
            .is_err()
        );
    }
    // Real PNG bytes padded past 5 MiB must fail specifically on the 5 MiB upload cap.
    let mut oversized_png = STANDARD.decode(&owner_png).unwrap();
    oversized_png.resize(5 * 1024 * 1024 + 1, 0);
    let oversized_b64 = STANDARD.encode(&oversized_png);
    let home_oversized_err = agent_try(
        &home,
        "roomManage",
        json!({
            "sessionId": room_a,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "owner" },
                "dataBase64": oversized_b64
            }
        }),
    )
    .await
    .unwrap_err();
    assert!(
        home_oversized_err.contains("5 MiB"),
        "expected Home 5 MiB size error, got: {home_oversized_err}"
    );
    let guest_oversized_err = agent_try(
        &alice,
        "roomManage",
        json!({
            "sessionId": alice_room_uri,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "guest_human", "membershipId": alice_membership },
                "dataBase64": oversized_b64
            }
        }),
    )
    .await
    .unwrap_err();
    assert!(
        guest_oversized_err.contains("5 MiB"),
        "expected Guest 5 MiB size error, got: {guest_oversized_err}"
    );

    // 6. Cross-room isolation: Bob in Room B MUST NOT fetch an avatar stored in Room A.
    assert!(
        fetch_avatar_bytes(&bob, bob_room_b_uri.clone(), owner_avatar_id.clone())
            .await
            .is_err()
    );

    // 7. Historical member: Alice updates to a fresh avatar (never cached by Bob), reacts to a Home
    // message (without authoring any message on this page), then leaves.
    // Bob must still receive Alice's historical participant + avatar in history and fetch the uncached
    // avatar bytes across hosts.
    let alice_fresh_png = make_png_b64(192, 192, 180, 90, 210, 255);
    let alice_fresh_avatar_id = agent(
        &alice,
        "roomManage",
        json!({
            "sessionId": alice_room_uri,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "guest_human", "membershipId": alice_membership },
                "dataBase64": alice_fresh_png
            }
        }),
    )
    .await["avatarId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(alice_fresh_avatar_id, alice_human_avatar_id);
    agent(
        &home,
        "send",
        json!({
            "sessionId": room_a,
            "message": "Mentioning Alice before she leaves!",
            "mentions": [format!("guest_human_{alice_membership}")]
        }),
    )
    .await;
    agent(&alice, "leaveRoom", json!({ "sessionId": alice_room_uri })).await;

    // Cold cross-host fetch of Alice's never-cached historical avatar after she left.
    let (_, still_readable) =
        fetch_avatar_bytes(&bob, bob_room_uri.clone(), alice_fresh_avatar_id.clone())
            .await
            .unwrap();
    assert_eq!(
        maka_agent_facts::room::room_avatar_id(&still_readable),
        alice_fresh_avatar_id
    );
    let bob_history = agent(
        &bob,
        "history",
        json!({ "sessionId": bob_room_uri, "position": { "kind": "tail" } }),
    )
    .await;
    assert!(
        bob_history["page"]["participants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| {
                m["sessionId"].as_str() == Some(format!("guest_human_{alice_membership}").as_str())
                    && m["avatarId"].as_str() == Some(alice_fresh_avatar_id.as_str())
            }),
        "non-author exited guest avatar must be projected to Guest history participants"
    );

    // 8. Clear avatar works for Guest (own human + own agent), Owner, and Home Agent.
    let bob_set_avatar = agent(
        &bob,
        "roomManage",
        json!({
            "sessionId": bob_room_uri,
            "action": {
                "kind": "set_member_avatar",
                "target": { "kind": "guest_human", "membershipId": bob_membership },
                "dataBase64": owner_png
            }
        }),
    )
    .await;
    assert_eq!(
        bob_set_avatar["avatarId"].as_str(),
        Some(owner_avatar_id.as_str())
    );
    let cleared_bob = agent(
        &bob,
        "roomManage",
        json!({
            "sessionId": bob_room_uri,
            "action": {
                "kind": "clear_member_avatar",
                "target": { "kind": "guest_human", "membershipId": bob_membership }
            }
        }),
    )
    .await;
    assert!(cleared_bob["avatarId"].is_null());
    let cleared_owner = agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room_a,
            "action": { "kind": "clear_member_avatar", "target": { "kind": "owner" } }
        }),
    )
    .await;
    assert!(cleared_owner["avatarId"].is_null());
    let cleared_agent = agent(
        &home,
        "roomManage",
        json!({
            "sessionId": room_a,
            "action": {
                "kind": "clear_member_avatar",
                "target": { "kind": "member", "sessionId": home_agent }
            }
        }),
    )
    .await;
    assert!(cleared_agent["avatarId"].is_null());

    let final_state = agent(&bob, "roomState", json!({ "sessionId": bob_room_uri })).await;
    assert!(final_state["ownerAvatarId"].is_null());
    assert!(
        final_state["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| { m["avatarId"].is_null() })
    );

    bob_proc.quit(&mut bob).await.unwrap();
    alice_proc.quit(&mut alice).await.unwrap();
    home_proc.quit(&mut home).await.unwrap();
}

async fn agent_reply(
    client: &maka_host_runtime::application::host::Client,
    method: &str,
    input: serde_json::Value,
) -> std::result::Result<serde_json::Value, String> {
    use maka_host_runtime::application::transport::Reply;
    use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
    let mut call = client
        .call("agent", method.into(), input, Default::default())
        .await
        .map_err(|e| format!("{e:?}"))?;
    call.start().await.map_err(|e| format!("{e:?}"))?;
    let mut reply = call.receive().await.map_err(|e| format!("{e:?}"))?;
    if let Reply::Prepared { .. } = reply {
        reply = call
            .confirm(json!({"purpose": "room-invite-test"}))
            .await
            .map_err(|e| format!("{e:?}"))?;
    }
    match reply {
        Reply::Finished { result, .. } => result.map_err(|e| format!("{e:?}")),
        Reply::Mutation { reply, .. } => match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(diagnostic),
            other => Err(format!("{other:?}")),
        },
        other => Err(format!("{other:?}")),
    }
}

#[tokio::test]
async fn guest_agent_is_room_scoped_until_leave_and_archives_only_on_request() {
    use crate::host_support::Host as Process;

    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let mut first = Process::spawn(&a).unwrap();
    let mut second = Process::spawn(&b).unwrap();
    let (home, _) = first.ready().await.unwrap();
    let (guest, _) = second.ready().await.unwrap();
    for archive in [false, true] {
        let room = agent(
            &home,
            "create",
            json!({
                "kind":"room", "title":"Planning", "labels":[],
                "workspace":{"kind":"directory","path":a.workspace}
            }),
        )
        .await;
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 120_000;
        let invite = agent(&home, "createRoomInvite", json!({
            "sessionId":room["session"]["id"], "mode":"collaborate","maxUses":1,"expiresAtMs":expires
        })).await;
        let created = agent(
            &guest,
            "create",
            json!({
                "title":"Local agent","labels":[], "guestAgent":true,
                "workspace":{"kind":"directory","path":b.workspace}
            }),
        )
        .await;
        let id = &created["session"]["id"];
        assert_eq!(
            created["session"]["permissions"]["access"],
            "danger_full_access"
        );
        let joined = agent(
            &guest,
            "joinRoom",
            json!({
                "uri":invite["uri"],"name":"Ada","sessionId":id,"newAgent":true
            }),
        )
        .await;
        let observed = agent(&guest, "observe", json!({"sessionId":id})).await;
        assert_eq!(
            observed["session"]["homeRoom"],
            json!({
                "kind":"joined","membershipId":joined["membershipId"]
            })
        );
        assert_eq!(
            observed["session"]["homeRoomSessionId"],
            joined["sessionId"]
        );
        let listed = async |filter: &str| {
            let page = agent(
                &guest,
                "list",
                json!({
                    "kind":"agent","filter":filter,"rootsOnly":true,"position":{"kind":"start"}
                }),
            )
            .await;
            page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == *id)
        };
        assert!(!listed("all").await);
        let status = async || agent(&guest, "joinedRooms", json!({})).await["rooms"][0].clone();
        assert_eq!(status().await["canArchiveAgent"], true);
        if archive {
            let local = agent(
                &guest,
                "create",
                json!({
                    "kind":"room","title":"Also here","labels":[],
                    "workspace":{"kind":"directory","path":b.workspace}
                }),
            )
            .await;
            let member = async |kind: &str| {
                agent(&guest, "roomManage", json!({
                "sessionId":local["session"]["id"],"action":{"kind":kind,"memberSessionIds":[id]}
            })).await
            };
            assert_eq!(member("add_members").await["added"], json!([id]));
            assert!(status().await.get("canArchiveAgent").is_none());
            let refused = agent_reply(
                &guest,
                "leaveRoom",
                json!({
                    "sessionId":joined["sessionId"], "archiveAgent":true
                }),
            )
            .await;
            assert!(refused.is_err(), "{refused:?}");
            assert_eq!(status().await["membershipId"], joined["membershipId"]);
            assert!(!listed("archived").await);
            assert_eq!(member("remove_members").await["removed"], json!([id]));
            assert_eq!(status().await["canArchiveAgent"], true);
        }
        let left = agent(
            &guest,
            "leaveRoom",
            json!({
                "sessionId":joined["sessionId"],"archiveAgent":archive
            }),
        )
        .await;
        assert_eq!(left, true);
        assert_eq!(listed("all").await, !archive);
        assert_eq!(listed("archived").await, archive);
    }
}

#[tokio::test]
async fn guest_post_join_bind_replace_unbind_and_custom_invite_uses_end_to_end() {
    use crate::{baka_watch::save_connection, host_support::Host as Process};
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest,
        NormalizedRole, TurnContext, TurnPlan, Usage,
    };
    timeout(Duration::from_secs(120), async {
        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let mut first = Process::spawn(&a).unwrap();
        let mut second = Process::spawn(&b).unwrap();
        let (home, _) = first.ready().await.unwrap();
        let (guest, _) = second.ready().await.unwrap();

        let server = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("gpt-4.1")],
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _: &TurnContext| {
                let plan = TurnPlan::new().with_usage(Usage::new(50, 10));
                let Some(wake) = req
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == NormalizedRole::User)
                    .map(|m| &m.text)
                    .filter(|t| t.contains("Scope: room-only"))
                else {
                    return plan.push_text("ok").finish(FinishReason::Stop);
                };
                let tag = if wake.contains("wake-for-alpha") {
                    "reply-from-alpha"
                } else if wake.contains("wake-for-beta") {
                    "reply-from-beta"
                } else {
                    return plan.push_text("ok").finish(FinishReason::Stop);
                };
                let last = req.messages.last().unwrap();
                match last.tool_call_id.as_deref() {
                    Some("reply") => plan.push_text("done").finish(FinishReason::Stop),
                    _ if req.tools.iter().any(|t| t.name == "SessionSend")
                        || last.tool_call_id.as_deref() == Some("discover") =>
                    {
                        let line = wake
                            .lines()
                            .find_map(|s| s.strip_prefix("Reply with SessionSend("))
                            .unwrap();
                        let mut reply: serde_json::Value =
                            serde_json::from_str(line.strip_suffix(')').unwrap()).unwrap();
                        reply["message"] = json!(tag);
                        plan.push_tool_call("reply", "SessionSend", reply)
                            .finish(FinishReason::ToolCalls)
                    }
                    _ => plan
                        .push_tool_call(
                            "discover",
                            "tool_search",
                            json!({"query": "SessionSend", "limit": 4}),
                        )
                        .finish(FinishReason::ToolCalls),
                }
            })
            .start()
            .await
            .unwrap();

        let connection = save_connection(&guest, &server.base_url()).await;
        let model = json!({
            "kind": "model",
            "connectionId": connection,
            "modelId": "gpt-4.1",
            "thinkingLevel": null
        });

        // Create home room + two guest local agent sessions + one guest local room (invalid bind target).
        let room = agent(
            &home,
            "create",
            json!({
                "kind": "room",
                "title": "Collab Room",
                "labels": [],
                "workspace": {"kind": "directory", "path": a.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let chat_only_room = agent(
            &home,
            "create",
            json!({
                "kind": "room",
                "title": "Chat Only Room",
                "labels": [],
                "workspace": {"kind": "directory", "path": a.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let session_a = agent(
            &guest,
            "create",
            json!({
                "title": "Alpha Agent",
                "labels": [],
                "backend": model,
                "workspace": {"kind": "directory", "path": b.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let session_b = agent(
            &guest,
            "create",
            json!({
                "title": "Beta Agent",
                "labels": [],
                "backend": model,
                "workspace": {"kind": "directory", "path": b.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let guest_local_room = agent(
            &guest,
            "create",
            json!({
                "kind": "room",
                "title": "Local Room",
                "labels": [],
                "workspace": {"kind": "directory", "path": b.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 120_000;

        // 5. createRoomInvite custom maxUses validation (valid custom values & invalid 0 / >1000).
        for bad in [0u32, 1001u32] {
            assert!(
                agent_reply(
                    &home,
                    "createRoomInvite",
                    json!({
                        "sessionId": room,
                        "mode": "collaborate",
                        "maxUses": bad,
                        "expiresAtMs": expires
                    }),
                )
                .await
                .is_err(),
                "expected createRoomInvite maxUses={bad} to fail"
            );
        }
        let custom_invite = agent(
            &home,
            "createRoomInvite",
            json!({
                "sessionId": room,
                "mode": "collaborate",
                "maxUses": 20,
                "expiresAtMs": expires
            }),
        )
        .await;
        let invites = agent(&home, "roomInvites", json!({"sessionId": room})).await;
        let list = invites["invites"].as_array().unwrap();
        assert!(
            list.iter()
                .any(|i| i["inviteId"] == custom_invite["inviteId"] && i["maxUses"] == 20)
        );

        // 4. chat_only room must reject set_guest_agent.
        let chat_only_invite = agent(
            &home,
            "createRoomInvite",
            json!({
                "sessionId": chat_only_room,
                "mode": "chat_only",
                "maxUses": 3,
                "expiresAtMs": expires
            }),
        )
        .await;
        let joined_chat_only = agent(
            &guest,
            "joinRoom",
            json!({"uri": chat_only_invite["uri"], "name": "Ada"}),
        )
        .await;
        assert!(
            agent_reply(
                &guest,
                "roomManage",
                json!({
                    "sessionId": joined_chat_only["sessionId"],
                    "action": {
                        "kind": "set_guest_agent",
                        "localSessionId": session_a,
                        "agentTitle": "Forbidden"
                    }
                }),
            )
            .await
            .is_err(),
            "chat_only joined room must reject set_guest_agent"
        );

        // 1. Join collaborate room WITHOUT agent -> post-join bind -> roster updates & @ wake works.
        let joined = agent(
            &guest,
            "joinRoom",
            json!({"uri": custom_invite["uri"], "name": "Ada"}),
        )
        .await;
        let joined_uri = joined["sessionId"].as_str().unwrap().to_owned();
        let member_id = joined["membershipId"].as_str().unwrap().to_owned();
        let target_agent = format!("guest_agent_{member_id}");

        let before_bind = agent(&home, "roomState", json!({"sessionId": room})).await;
        assert!(
            !before_bind["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["sessionId"] == target_agent)
        );

        // Reject invalid local session targets (a local Room or nonexistent session).
        assert!(
            agent_reply(
                &guest,
                "roomManage",
                json!({
                    "sessionId": joined_uri,
                    "action": {
                        "kind": "set_guest_agent",
                        "localSessionId": guest_local_room
                    }
                }),
            )
            .await
            .is_err()
        );
        assert!(
            agent_reply(
                &guest,
                "roomManage",
                json!({
                    "sessionId": joined_uri,
                    "action": {
                        "kind": "set_guest_agent",
                        "localSessionId": "s_missing_local"
                    }
                }),
            )
            .await
            .is_err()
        );

        let bound = agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_a,
                    "agentTitle": "Alpha Custom"
                }
            }),
        )
        .await;
        assert_eq!(bound["kind"], "guest_agent_updated");
        assert_eq!(bound["localSessionId"], session_a);
        assert_eq!(bound["agentTitle"], "Alpha Custom");

        let home_state = agent(&home, "roomState", json!({"sessionId": room})).await;
        let guest_state = agent(&guest, "roomState", json!({"sessionId": joined_uri})).await;
        for state in [&home_state, &guest_state] {
            let member = state["members"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["sessionId"] == target_agent)
                .expect("guest_agent must appear after post-join bind");
            assert_eq!(member["title"], "Alpha Custom");
        }

        let wake1 = agent(
            &home,
            "send",
            json!({
                "sessionId": room,
                "message": "wake-for-alpha",
                "mentions": [target_agent]
            }),
        )
        .await;
        assert_eq!(wake1["deliveries"][0]["kind"], "accepted", "{wake1}");
        let mut replied1 = false;
        for _ in 0..200 {
            let page = agent(&home, "sessionRead", json!({"sessionId": room})).await;
            let items = page["transcript"]["items"].as_array().unwrap();
            if items
                .iter()
                .any(|m| m["replyTo"] == wake1["messageId"] && m["text"] == "reply-from-alpha")
            {
                replied1 = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(replied1, "post-join bound session_a must wake and reply");
        let a_hist = agent(&guest, "sessionRead", json!({"sessionId": session_a})).await;
        assert!(a_hist.to_string().contains("wake-for-alpha"));

        // 2. Replace bound agent session_a -> session_b (no custom title -> defaults to "Beta Agent").
        let replaced = agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_b
                }
            }),
        )
        .await;
        assert_eq!(replaced["localSessionId"], session_b);
        assert_eq!(replaced["agentTitle"], "Beta Agent");

        let wake2 = agent(
            &home,
            "send",
            json!({
                "sessionId": room,
                "message": "wake-for-beta",
                "mentions": [target_agent]
            }),
        )
        .await;
        assert_eq!(wake2["deliveries"][0]["kind"], "accepted", "{wake2}");
        let mut replied2 = false;
        for _ in 0..200 {
            let page = agent(&home, "sessionRead", json!({"sessionId": room})).await;
            let items = page["transcript"]["items"].as_array().unwrap();
            if items
                .iter()
                .any(|m| m["replyTo"] == wake2["messageId"] && m["text"] == "reply-from-beta")
            {
                replied2 = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            replied2,
            "replaced session_b must receive new wake and reply"
        );
        let b_hist = agent(&guest, "sessionRead", json!({"sessionId": session_b})).await;
        assert!(b_hist.to_string().contains("wake-for-beta"));
        let a_hist_after = agent(&guest, "sessionRead", json!({"sessionId": session_a})).await;
        assert!(!a_hist_after.to_string().contains("wake-for-beta"));

        // 3. Unbind guest agent -> removed from roster, localSessionId cleared, history remains readable.
        let unbound = agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": null
                }
            }),
        )
        .await;
        assert_eq!(unbound["kind"], "guest_agent_updated");
        assert!(unbound.get("localSessionId").is_none());
        assert!(unbound.get("agentTitle").is_none());

        let home_after_unbind = agent(&home, "roomState", json!({"sessionId": room})).await;
        let guest_after_unbind = agent(&guest, "roomState", json!({"sessionId": joined_uri})).await;
        for state in [&home_after_unbind, &guest_after_unbind] {
            assert!(
                !state["members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["sessionId"] == target_agent),
                "guest_agent must disappear after unbind"
            );
        }
        let joined_after = agent(&guest, "joinedRooms", json!({})).await;
        let joined_entry = joined_after["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["membershipId"] == member_id)
            .unwrap();
        assert!(joined_entry.get("localSessionId").is_none());

        let history_after = agent(&guest, "sessionRead", json!({"sessionId": joined_uri})).await;
        let hist_items = history_after["transcript"]["items"].as_array().unwrap();
        let alpha_reply = hist_items
            .iter()
            .find(|m| m["text"] == "reply-from-alpha")
            .expect("historical guest agent message must remain readable after unbind");
        assert_eq!(alpha_reply["author"]["kind"], "guest_agent");
        assert!(
            alpha_reply["author"]["displayName"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
        );
    })
    .await
    .unwrap();
}

async fn setup_guest_agent_room_and_invite(
    home: &maka_host_runtime::application::host::Client,
    guest: &maka_host_runtime::application::host::Client,
    home_workspace: &std::path::Path,
    guest_workspace: &std::path::Path,
    model: &serde_json::Value,
    room_title: &str,
    max_uses: u32,
) -> (String, String, String, serde_json::Value) {
    let room = agent(
        home,
        "create",
        json!({
            "kind": "room",
            "title": room_title,
            "labels": [],
            "workspace": {"kind": "directory", "path": home_workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session_a = agent(
        guest,
        "create",
        json!({
            "title": "Alpha",
            "labels": [],
            "backend": model,
            "workspace": {"kind": "directory", "path": guest_workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session_b = agent(
        guest,
        "create",
        json!({
            "title": "Beta",
            "labels": [],
            "backend": model,
            "workspace": {"kind": "directory", "path": guest_workspace}
        }),
    )
    .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let invite = agent(
        home,
        "createRoomInvite",
        json!({
            "sessionId": room,
            "mode": "collaborate",
            "maxUses": max_uses,
            "expiresAtMs": expires
        }),
    )
    .await;
    (room, session_a, session_b, invite)
}

#[tokio::test]
async fn guest_agent_concurrent_updates_leave_rejection_and_inflight_switch_settlement() {
    use crate::{baka_watch::save_connection, host_support::Host as Process};
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest,
        NormalizedRole, TurnContext, TurnPlan, Usage,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    timeout(Duration::from_secs(120), async {
        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let mut first = Process::spawn(&a).unwrap();
        let mut second = Process::spawn(&b).unwrap();
        let (home, _) = first.ready().await.unwrap();
        let (guest, _) = second.ready().await.unwrap();

        let alpha_entered = Arc::new(AtomicBool::new(false));
        let alpha_entered_hook = alpha_entered.clone();
        let release_alpha = Arc::new(AtomicBool::new(false));
        let release_alpha_hook = release_alpha.clone();

        let server = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("gpt-4.1")],
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _: &TurnContext| {
                let plan = TurnPlan::new().with_usage(Usage::new(50, 10));
                let Some(wake) = req
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == NormalizedRole::User)
                    .map(|m| &m.text)
                    .filter(|t| t.contains("Scope: room-only"))
                else {
                    return plan.push_text("ok").finish(FinishReason::Stop);
                };
                if wake.contains("wake-inflight-a") {
                    alpha_entered_hook.store(true, Ordering::SeqCst);
                    for _ in 0..100 {
                        if release_alpha_hook.load(Ordering::SeqCst) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    return plan.push_text("silent-done-a").finish(FinishReason::Stop);
                }
                let tag = if wake.contains("wake-winner") {
                    "reply-winner"
                } else if wake.contains("wake-after-switch-b") {
                    "reply-after-switch-b"
                } else {
                    return plan.push_text("ok").finish(FinishReason::Stop);
                };
                let last = req.messages.last().unwrap();
                match last.tool_call_id.as_deref() {
                    Some("reply") => plan.push_text("done").finish(FinishReason::Stop),
                    _ if req.tools.iter().any(|t| t.name == "SessionSend")
                        || last.tool_call_id.as_deref() == Some("discover") =>
                    {
                        let line = wake
                            .lines()
                            .find_map(|s| s.strip_prefix("Reply with SessionSend("))
                            .unwrap();
                        let mut reply: serde_json::Value =
                            serde_json::from_str(line.strip_suffix(')').unwrap()).unwrap();
                        reply["message"] = json!(tag);
                        plan.push_tool_call("reply", "SessionSend", reply)
                            .finish(FinishReason::ToolCalls)
                    }
                    _ => plan
                        .push_tool_call(
                            "discover",
                            "tool_search",
                            json!({"query": "SessionSend", "limit": 4}),
                        )
                        .finish(FinishReason::ToolCalls),
                }
            })
            .start()
            .await
            .unwrap();

        let connection = save_connection(&guest, &server.base_url()).await;
        let model = json!({
            "kind": "model",
            "connectionId": connection,
            "modelId": "gpt-4.1",
            "thinkingLevel": null
        });

        let (room, session_a, session_b, invite) = setup_guest_agent_room_and_invite(
            &home,
            &guest,
            &a.workspace,
            &b.workspace,
            &model,
            "Concurrency Room",
            5,
        )
        .await;
        let joined = agent(
            &guest,
            "joinRoom",
            json!({"uri": invite["uri"], "name": "Ada"}),
        )
        .await;
        let joined_uri = joined["sessionId"].as_str().unwrap().to_owned();
        let member_id = joined["membershipId"].as_str().unwrap().to_owned();
        let target_agent = format!("guest_agent_{member_id}");

        // 1. Concurrent set_guest_agent updates on the same membership must serialize without
        // Home/Guest divergence.
        let updates = [
            (&session_a, "Alpha"),
            (&session_b, "Beta"),
            (&session_a, "Alpha"),
            (&session_b, "Beta"),
            (&session_a, "Alpha"),
            (&session_b, "Beta"),
        ];
        let results = futures_util::future::join_all(updates.iter().map(|(sid, title)| {
            let uri = joined_uri.clone();
            let sid = (*sid).clone();
            let title = (*title).to_owned();
            let client = &guest;
            async move {
                agent_reply(
                    client,
                    "roomManage",
                    json!({
                        "sessionId": uri,
                        "action": {
                            "kind": "set_guest_agent",
                            "localSessionId": sid,
                            "agentTitle": title
                        }
                    }),
                )
                .await
            }
        }))
        .await;
        for result in results {
            result.expect("serialized concurrent set_guest_agent should succeed");
        }
        let home_state = agent(&home, "roomState", json!({"sessionId": room})).await;
        let home_agent_title = home_state["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["sessionId"] == target_agent)
            .and_then(|m| m["title"].as_str())
            .expect("guest_agent present on Home");
        let joined_rooms = agent(&guest, "joinedRooms", json!({})).await;
        let guest_bound = joined_rooms["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["membershipId"] == member_id)
            .and_then(|r| r["localSessionId"].as_str())
            .expect("localSessionId present on Guest");
        let expected_session = if home_agent_title == "Alpha" {
            session_a.as_str()
        } else {
            session_b.as_str()
        };
        assert_eq!(
            guest_bound, expected_session,
            "Home ({home_agent_title}) and Guest ({guest_bound}) must converge to the exact same binding"
        );

        // 2. In-flight wake on session_a must still settle to Home after switching A -> B,
        // and new wakes after switching must route only to session_b.
        agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_a,
                    "agentTitle": "Alpha"
                }
            }),
        )
        .await;
        let wake_a = agent(
            &home,
            "send",
            json!({
                "sessionId": room,
                "message": "wake-inflight-a",
                "mentions": [target_agent]
            }),
        )
        .await;
        assert_eq!(wake_a["deliveries"][0]["kind"], "accepted", "{wake_a}");
        for _ in 0..100 {
            if alpha_entered.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            alpha_entered.load(Ordering::SeqCst),
            "session_a should have started processing wake-inflight-a"
        );

        // Switch A -> B while session_a's turn is still in flight.
        agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_b,
                    "agentTitle": "Beta"
                }
            }),
        )
        .await;

        // Release session_a and verify Home observes session_a's terminal completion (silent).
        release_alpha.store(true, Ordering::SeqCst);
        let mut a_settled = false;
        for _ in 0..200 {
            let page = agent(&home, "sessionRead", json!({"sessionId": room})).await;
            let items = page["transcript"]["items"].as_array().unwrap();
            if let Some(msg) = items.iter().find(|m| m["id"] == wake_a["messageId"])
                && msg["deliveryStates"][0]["kind"] == "silent"
            {
                a_settled = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            a_settled,
            "in-flight wake on old session_a must settle completion to Home after A -> B switch"
        );

        // New wake after switch routes only to session_b.
        let wake_b = agent(
            &home,
            "send",
            json!({
                "sessionId": room,
                "message": "wake-after-switch-b",
                "mentions": [target_agent]
            }),
        )
        .await;
        let mut b_replied = false;
        for _ in 0..200 {
            let page = agent(&home, "sessionRead", json!({"sessionId": room})).await;
            let items = page["transcript"]["items"].as_array().unwrap();
            if items
                .iter()
                .any(|m| m["replyTo"] == wake_b["messageId"] && m["text"] == "reply-after-switch-b")
            {
                b_replied = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(b_replied, "wake after switch must route to session_b");
        let a_hist = agent(&guest, "sessionRead", json!({"sessionId": session_a})).await;
        assert!(!a_hist.to_string().contains("wake-after-switch-b"));

        // 3. Leaving the room must cause subsequent set_guest_agent to fail explicitly.
        agent(&guest, "leaveRoom", json!({"sessionId": joined_uri})).await;
        assert!(
            agent_reply(
                &guest,
                "roomManage",
                json!({
                    "sessionId": joined_uri,
                    "action": {
                        "kind": "set_guest_agent",
                        "localSessionId": session_a
                    }
                }),
            )
            .await
            .is_err(),
            "set_guest_agent after leaveRoom must fail explicitly"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stale_reads_never_overwrite_guest_binding_and_immediate_post_join_bind_settles_wake() {
    use crate::{baka_watch::save_connection, host_support::Host as Process};
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest,
        NormalizedRole, TurnContext, TurnPlan, Usage,
    };

    timeout(Duration::from_secs(120), async {
        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let mut first = Process::spawn(&a).unwrap();
        let mut second = Process::spawn(&b).unwrap();
        let (home, _) = first.ready().await.unwrap();
        let (guest, _) = second.ready().await.unwrap();

        let server = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("gpt-4.1")],
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _: &TurnContext| {
                let plan = TurnPlan::new().with_usage(Usage::new(50, 10));
                let has_wake = req
                    .messages
                    .iter()
                    .any(|m| m.role == NormalizedRole::User && m.text.contains("Scope: room-only"));
                if has_wake {
                    plan.push_text("acknowledged-silently")
                        .finish(FinishReason::Stop)
                } else {
                    plan.push_text("ok").finish(FinishReason::Stop)
                }
            })
            .start()
            .await
            .unwrap();

        let connection = save_connection(&guest, &server.base_url()).await;
        let model = json!({
            "kind": "model",
            "connectionId": connection,
            "modelId": "gpt-4.1",
            "thinkingLevel": null
        });

        let (room, session_a, session_b, invite) = setup_guest_agent_room_and_invite(
            &home,
            &guest,
            &a.workspace,
            &b.workspace,
            &model,
            "Immediate Bind Room",
            3,
        )
        .await;

        // 1. Join without agent, immediately bind session_a (tests closed follow() subscribe-before-snapshot window),
        // and verify wake completion settles to silent on Home (never stuck in working).
        let joined = agent(
            &guest,
            "joinRoom",
            json!({"uri": invite["uri"], "name": "Ada"}),
        )
        .await;
        let joined_uri = joined["sessionId"].as_str().unwrap().to_owned();
        let member_id = joined["membershipId"].as_str().unwrap().to_owned();
        let target_agent = format!("guest_agent_{member_id}");

        agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_a,
                    "agentTitle": "Alpha"
                }
            }),
        )
        .await;

        let wake1 = agent(
            &home,
            "send",
            json!({
                "sessionId": room,
                "message": "immediate-wake-a",
                "mentions": [target_agent]
            }),
        )
        .await;
        assert_eq!(wake1["deliveries"][0]["kind"], "accepted", "{wake1}");
        let mut settled1 = false;
        for _ in 0..200 {
            let page = agent(&home, "sessionRead", json!({"sessionId": room})).await;
            let items = page["transcript"]["items"].as_array().unwrap();
            if let Some(msg) = items.iter().find(|m| m["id"] == wake1["messageId"])
                && msg["deliveryStates"][0]["kind"] == "silent"
            {
                settled1 = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            settled1,
            "immediate post-join bind must settle wake completion without missing follow() notification"
        );

        // 2. Concurrent Page/State reads racing with A -> B switch must never overwrite localSessionId back to A.
        let (r_page1, r_state1, r_switch, r_page2, r_state2) = tokio::join!(
            agent_reply(&guest, "sessionRead", json!({"sessionId": joined_uri})),
            agent_reply(&guest, "roomState", json!({"sessionId": joined_uri})),
            agent_reply(
                &guest,
                "roomManage",
                json!({
                    "sessionId": joined_uri,
                    "action": {
                        "kind": "set_guest_agent",
                        "localSessionId": session_b,
                        "agentTitle": "Beta"
                    }
                }),
            ),
            agent_reply(&guest, "sessionRead", json!({"sessionId": joined_uri})),
            agent_reply(&guest, "roomState", json!({"sessionId": joined_uri})),
        );
        r_page1.unwrap();
        r_state1.unwrap();
        r_switch.unwrap();
        r_page2.unwrap();
        r_state2.unwrap();

        let joined_rooms = agent(&guest, "joinedRooms", json!({})).await;
        let current_local = joined_rooms["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["membershipId"] == member_id)
            .and_then(|r| r["localSessionId"].as_str())
            .expect("localSessionId must remain bound");
        assert_eq!(
            current_local, session_b,
            "stale concurrent Page/State reads must never revert localSessionId to session_a"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn guest_agent_update_response_loss_and_restart_convergence_prevent_hol_livelock() {
    use crate::{baka_watch::save_connection, host_support::Host as Process};
    use maka_agent_facts::durable::Terminal;
    use maka_agent_state::room::invite::{AgentHint, Redemption};
    use maka_cli::room_protocol::{JoinResponse, RoomMemberEvent};
    use maka_event_log::connection::Query;
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest,
        NormalizedRole, TurnContext, TurnPlan, Usage,
    };
    use maka_remote_pairing::room_invite::RoomInvite;
    use maka_remote_transport::{PeerEndpoint, ROOM_ALPN_V2, room_recv_limited, room_send};
    use rusqlite::{Connection, OptionalExtension as _};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::{AsyncWriteExt as _, join};

    struct HomeMemberBinding(String);
    impl Query for HomeMemberBinding {
        type Output = (Option<String>, Option<String>);
        fn execute(self, db: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
            Ok(db
                .query_row(
                    "SELECT a.title, a.session_hint FROM agent_room_memberships m LEFT JOIN agent_room_actors a ON a.membership_id=m.membership_id AND a.is_default=1 WHERE m.membership_id=? AND m.status='active'",
                    [self.0],
                    |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
                )
                .optional()?
                .unwrap_or((None, None)))
        }
    }

    struct WakeCountByStatus(String);
    impl Query for WakeCountByStatus {
        type Output = Vec<(Option<String>, String, i64, Option<String>)>;
        fn execute(self, db: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
            let mut stmt = db.prepare(
                "SELECT payload, status, acknowledged, terminal FROM agent_room_membership_outbox
                 WHERE membership_id=? AND kind='wake' ORDER BY id ASC",
            )?;
            let rows = stmt
                .query_map([self.0], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }

    timeout(Duration::from_secs(120), async {
        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let (home_host, home_store) = machine(&a).await;
        let owner = RunOwner {
            deployment: home_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let home_data = home_store.data_writer().unwrap();
        let rooms = RoomStore::new(home_data.clone(), owner.clone());
        let home = RoomHome::new(home_host.clone(), home_data.clone(), owner.clone());

        let config =
            json!({"title":"Recovery Room","incognito":false,"kind":"room","labels":[],"pinned":false});
        home_store
            .create_session("s_recovery", "s_recovery", &config, 1000)
            .await
            .unwrap();
        home_data
            .write(rooms.create_statement("s_recovery".into()))
            .await
            .unwrap();

        let ep = PeerEndpoint::bind_direct(home_host.device_identity(), vec![ROOM_ALPN_V2.to_vec()])
            .await
            .unwrap();
        let routes = RoomRoutes {
            relays: vec![],
            direct_addrs: ep.addr().ip_addrs().copied().collect(),
        };
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 120_000;
        let invite_uri = home
            .issue(
                "s_recovery",
                "Home",
                RoomMode::Collaborate,
                routes,
                3,
                expires,
            )
            .await
            .unwrap();

        let drop_next_update_response = Arc::new(AtomicBool::new(false));
        let drop_next_update_stream_only = Arc::new(AtomicBool::new(false));
        let accepted_conns = Arc::new(AtomicUsize::new(0));
        let stop = CancellationToken::new();
        let server_stop = stop.clone();
        let server_rooms = rooms.clone();
        let server_data = home_data.clone();
        let server_drop = drop_next_update_response.clone();
        let server_drop_stream = drop_next_update_stream_only.clone();
        let server_conns = accepted_conns.clone();
        let guest_peer_cell = Arc::new(tokio::sync::Mutex::new(Option::<String>::None));
        let server_guest_peer = guest_peer_cell.clone();
        let server = tokio::spawn(async move {
            loop {
                let incoming = tokio::select! {
                    () = server_stop.cancelled() => break,
                    incoming = ep.accept() => match incoming {
                        Some(incoming) => incoming,
                        None => break,
                    },
                };
                let Ok(conn) = incoming.await else {
                    continue;
                };
                server_conns.fetch_add(1, Ordering::SeqCst);
                let peer = conn.remote_id().to_string();
                let rooms = server_rooms.clone();
                let data = server_data.clone();
                let drop_flag = server_drop.clone();
                let drop_stream_flag = server_drop_stream.clone();
                let guest_peer = server_guest_peer.clone();
                tokio::spawn(async move {
                    while let Ok((send, recv)) = conn.accept_bi().await {
                        let peer = peer.clone();
                        let rooms = rooms.clone();
                        let data = data.clone();
                        let drop_flag = drop_flag.clone();
                        let drop_stream_flag = drop_stream_flag.clone();
                        let conn_clone = conn.clone();
                        let guest_peer = guest_peer.clone();
                        tokio::spawn(async move {
                            let mut io = join(recv, send);
                            let req: serde_json::Value =
                                match room_recv_limited(&mut io, 4 * 1024 * 1024).await {
                                    Ok(v) => v,
                                    Err(_) => return,
                                };
                            match req.get("kind").and_then(|v| v.as_str()) {
                                Some("redeem") => {
                                    let uri = req["uri"].as_str().unwrap();
                                    let join_id = req["joinId"].as_str().unwrap().to_owned();
                                    let name = req["name"].as_str().unwrap().to_owned();
                                    let agent: Option<AgentHint> =
                                        serde_json::from_value(req["agent"].clone()).unwrap();
                                    let now = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .unwrap()
                                        .as_millis() as u64;
                                    let ticket = RoomInvite::parse(uri, now).unwrap();
                                    let secret_hash = ticket.secret_hash();
                                    let member_id = rooms
                                        .redeem(
                                            ticket.invite_id,
                                            secret_hash,
                                            Redemption {
                                                peer: peer.clone(),
                                                join_id,
                                                name,
                                                agent,
                                            },
                                        )
                                        .await
                                        .unwrap();
                                    *guest_peer.lock().await = Some(peer);
                                    let resp: Result<JoinResponse, ()> = Ok(JoinResponse {
                                        membership_id: member_id,
                                        routes: None,
                                    });
                                    let _ = room_send(&mut io, &resp).await;
                                    let _ = io.shutdown().await;
                                }
                                Some("request") => {
                                    let membership_id = req["membershipId"].as_str().unwrap();
                                    let request: RoomRequest =
                                        serde_json::from_value(req["request"].clone()).unwrap();
                                    let is_update =
                                        matches!(request, RoomRequest::UpdateAgentBinding { .. });
                                    match rooms.project(&peer, membership_id, request).await {
                                        Ok(page) => {
                                            if is_update
                                                && drop_flag.swap(false, Ordering::SeqCst)
                                            {
                                                conn_clone.close(
                                                    1u32.into(),
                                                    b"simulated response drop after commit",
                                                );
                                                return;
                                            }
                                            if is_update
                                                && drop_stream_flag.swap(false, Ordering::SeqCst)
                                            {
                                                let _ = io.shutdown().await;
                                                return;
                                            }
                                            let resp: Result<_, ()> = Ok(page);
                                            let _ = room_send(&mut io, &resp).await;
                                            let _ = io.shutdown().await;
                                        }
                                        Err(_) => {
                                            let resp: Result<serde_json::Value, ()> = Err(());
                                            let _ = room_send(&mut io, &resp).await;
                                            let _ = io.shutdown().await;
                                        }
                                    }
                                }
                                Some("events") => {
                                    let membership_id = req["membershipId"].as_str().unwrap();
                                    let Ok(member) = rooms.membership(&peer, membership_id).await
                                    else {
                                        return;
                                    };
                                    let Ok(mut changes) = data.subscribe_session(&member.room)
                                    else {
                                        return;
                                    };
                                    loop {
                                        match member.pending(&data).await {
                                            Ok(Some((outbox_id, event))) => {
                                                let wire = RoomMemberEvent::from(event);
                                                if room_send(&mut io, &wire).await.is_err() {
                                                    return;
                                                }
                                                if room_recv_limited::<_, ()>(&mut io, 16)
                                                    .await
                                                    .is_err()
                                                {
                                                    return;
                                                }
                                                if member.ack(&data, outbox_id).await.is_err() {
                                                    return;
                                                }
                                            }
                                            Ok(None) => {
                                                if changes.changed().await.is_err() {
                                                    return;
                                                }
                                            }
                                            Err(_) => return,
                                        }
                                    }
                                }
                                Some("complete") => {
                                    let membership_id = req["membershipId"].as_str().unwrap();
                                    let op_id: Uuid =
                                        serde_json::from_value(req["opId"].clone()).unwrap();
                                    let terminal: Terminal =
                                        serde_json::from_value(req["terminal"].clone()).unwrap();
                                    let Ok(member) = rooms.membership(&peer, membership_id).await
                                    else {
                                        return;
                                    };
                                    let res = member.complete(&data, op_id, terminal).await;
                                    let resp: Result<(), ()> = res.map_err(|_| ());
                                    let _ = room_send(&mut io, &resp).await;
                                    let _ = io.shutdown().await;
                                }
                                _ => {}
                            }
                        });
                    }
                });
            }
            ep.close().await;
        });

        let ai = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("gpt-4.1")],
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _: &TurnContext| {
                let plan = TurnPlan::new().with_usage(Usage::new(40, 8));
                let has_wake = req
                    .messages
                    .iter()
                    .any(|m| m.role == NormalizedRole::User && m.text.contains("Scope: room-only"));
                if has_wake {
                    plan.push_text("silent-ack").finish(FinishReason::Stop)
                } else {
                    plan.push_text("ok").finish(FinishReason::Stop)
                }
            })
            .start()
            .await
            .unwrap();

        const PRIVATE_ALPHA_TITLE: &str = "Private Local Alpha Notes";
        const PRIVATE_BETA_TITLE: &str = "Private Local Beta Secrets";
        let mut second = Process::spawn(&b).unwrap();
        let (mut guest, _) = second.ready().await.unwrap();
        let connection = save_connection(&guest, &ai.base_url()).await;
        let model = json!({
            "kind": "model",
            "connectionId": connection,
            "modelId": "gpt-4.1",
            "thinkingLevel": null
        });
        let session_a = agent(
            &guest,
            "create",
            json!({
                "title": PRIVATE_ALPHA_TITLE,
                "labels": [],
                "backend": model,
                "workspace": {"kind": "directory", "path": b.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let session_b = agent(
            &guest,
            "create",
            json!({
                "title": PRIVATE_BETA_TITLE,
                "labels": [],
                "backend": model,
                "workspace": {"kind": "directory", "path": b.workspace}
            }),
        )
        .await["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let joined = agent(
            &guest,
            "joinRoom",
            json!({
                "uri": invite_uri,
                "name": "Ada",
                "sessionId": session_a,
                "agentDisplayName": "Alpha Public"
            }),
        )
        .await;
        let joined_uri = joined["sessionId"].as_str().unwrap().to_owned();
        let member_id = joined["membershipId"].as_str().unwrap().to_owned();
        let target_agent = format!("guest_agent_{member_id}");

        // Phase 1: Home commits B, then drops the response before Guest receives it.
        drop_next_update_response.store(true, Ordering::SeqCst);
        let dropped_err = agent_reply(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_b,
                    "agentTitle": "Beta Public"
                }
            }),
        )
        .await
        .expect_err("simulated dropped response must fail set_guest_agent");
        assert!(!dropped_err.is_empty());
        assert_eq!(
            home_data
                .query(HomeMemberBinding(member_id.clone()))
                .await
                .unwrap()
                .1
                .as_deref(),
            Some(session_b.as_str()),
            "Home must have committed session_b before dropping the response"
        );

        // Immediately enqueue two wakes targeting B while Guest reconnects and recovers.
        for (idx, msg_id) in ["rm_drop_1", "rm_drop_2"].into_iter().enumerate() {
            home_data
                .write(rooms.post_statement(Post {
                    session: "s_recovery".into(),
                    id: msg_id.into(),
                    at: UnixMillis(2000 + idx as i64),
                    author: RoomAuthor::Human,
                    content: format!("after-drop-wake-{idx}").into(),
                    reply_to: None,
                    mentions: vec![target_agent.clone()],
                    deliveries: vec![],
                    published_evidence: vec![],
                }))
                .await
                .unwrap();
        }

        let mut phase1_settled = false;
        for _ in 0..200 {
            let rows = home_data
                .query(WakeCountByStatus(member_id.clone()))
                .await
                .unwrap();
            let done = ["rm_drop_1", "rm_drop_2"].into_iter().all(|msg_id| {
                rows.iter().any(|(payload, status, ack, term)| {
                    payload.as_deref() == Some(msg_id)
                        && status == "pending"
                        && *ack == 1
                        && term.as_deref() == Some(r#""completed""#)
                })
            });
            if done {
                phase1_settled = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            phase1_settled,
            "both post-drop wakes must converge via pending_intent and settle without HOL livelock: {:?}",
            home_data
                .query(WakeCountByStatus(member_id.clone()))
                .await
                .unwrap()
        );
        let joined_rooms = agent(&guest, "joinedRooms", json!({})).await;
        let current_local = joined_rooms["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["membershipId"] == member_id)
            .and_then(|r| r["localSessionId"].as_str())
            .unwrap();
        assert_eq!(
            current_local, session_b,
            "Guest must converge localSessionId to authorized pending_intent session_b"
        );

        // Phase 2: Guest restarts (pending_intents empty) while Home diverged to session_a
        // with an unacked wake for session_a; Guest disk (session_b) must stay authoritative
        // and push session_b back to Home, cancelling the stale wake and settling two new wakes.
        second.quit(&mut guest).await.unwrap();
        let guest_peer = guest_peer_cell.lock().await.clone().unwrap();
        rooms
            .project(
                &guest_peer,
                &member_id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: Some("Alpha Public".into()),
                    agent_session_hint: Some(session_a.clone()),
                },
            )
            .await
            .unwrap();
        home_data
            .write(rooms.post_statement(Post {
                session: "s_recovery".into(),
                id: "rm_stale_a".into(),
                at: UnixMillis(3000),
                author: RoomAuthor::Human,
                content: "stale-wake-for-a".into(),
                reply_to: None,
                mentions: vec![target_agent.clone()],
                deliveries: vec![],
                published_evidence: vec![],
            }))
            .await
            .unwrap();

        let mut second_restarted = Process::spawn(&b).unwrap();
        let (mut guest_restarted, _) = second_restarted.ready().await.unwrap();

        let mut home_aligned = false;
        for _ in 0..150 {
            if home_data
                .query(HomeMemberBinding(member_id.clone()))
                .await
                .unwrap()
                .1
                .as_deref()
                == Some(session_b.as_str())
            {
                home_aligned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            home_aligned,
            "Restarted Guest must push its authoritative localSessionId (session_b) back to Home"
        );
        let (aligned_title, _) = home_data
            .query(HomeMemberBinding(member_id.clone()))
            .await
            .unwrap();
        assert_eq!(
            aligned_title.as_deref(),
            Some("Alpha Public"),
            "Restart reverse sync must reuse Home's already-public title and never leak local session title"
        );
        let state_after_sync = rooms
            .project(&guest_peer, &member_id, RoomRequest::State)
            .await
            .unwrap();
        assert!(
            state_after_sync
                .members
                .iter()
                .all(|m| m.name != PRIVATE_BETA_TITLE && m.name != PRIVATE_ALPHA_TITLE),
            "Home roster must never expose private local session titles: {:?}",
            state_after_sync.members
        );

        for (idx, msg_id) in ["rm_restart_1", "rm_restart_2"].into_iter().enumerate() {
            home_data
                .write(rooms.post_statement(Post {
                    session: "s_recovery".into(),
                    id: msg_id.into(),
                    at: UnixMillis(4000 + idx as i64),
                    author: RoomAuthor::Human,
                    content: format!("after-restart-wake-{idx}").into(),
                    reply_to: None,
                    mentions: vec![target_agent.clone()],
                    deliveries: vec![],
                    published_evidence: vec![],
                }))
                .await
                .unwrap();
        }

        let mut phase2_settled = false;
        for _ in 0..200 {
            let rows = home_data
                .query(WakeCountByStatus(member_id.clone()))
                .await
                .unwrap();
            let stale_cancelled = rows
                .iter()
                .any(|(payload, status, _, _)| payload.is_none() && status == "cancelled");
            let both_done = ["rm_restart_1", "rm_restart_2"].into_iter().all(|msg_id| {
                rows.iter().any(|(payload, status, ack, term)| {
                    payload.as_deref() == Some(msg_id)
                        && status == "pending"
                        && *ack == 1
                        && term.as_deref() == Some(r#""completed""#)
                })
            });
            if stale_cancelled && both_done {
                phase2_settled = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            phase2_settled,
            "stale wake must be cancelled and both post-restart wakes must settle: {:?}",
            home_data
                .query(WakeCountByStatus(member_id.clone()))
                .await
                .unwrap()
        );
        let joined_after_restart = agent(&guest_restarted, "joinedRooms", json!({})).await;
        let local_after_restart = joined_after_restart["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["membershipId"] == member_id)
            .and_then(|r| r["localSessionId"].as_str())
            .unwrap();
        assert_eq!(
            local_after_restart, session_b,
            "Remote Home hint must never overwrite Guest localSessionId across restart"
        );

        // Phase 2b: Restart reverse sync when Home is unbound (no public title on Home)
        // must use the neutral "Agent" fallback and never leak PRIVATE_BETA_TITLE.
        second_restarted.quit(&mut guest_restarted).await.unwrap();
        rooms
            .project(
                &guest_peer,
                &member_id,
                RoomRequest::UpdateAgentBinding {
                    agent_title: None,
                    agent_session_hint: None,
                },
            )
            .await
            .unwrap();
        let mut third_restarted = Process::spawn(&b).unwrap();
        let (guest_third, _) = third_restarted.ready().await.unwrap();
        let mut neutral_aligned = false;
        for _ in 0..150 {
            let (title, hint) = home_data
                .query(HomeMemberBinding(member_id.clone()))
                .await
                .unwrap();
            if hint.as_deref() == Some(session_b.as_str()) {
                assert_eq!(
                    title.as_deref(),
                    Some("Agent"),
                    "Unbound Home reverse sync must use neutral fallback instead of private local title"
                );
                neutral_aligned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            neutral_aligned,
            "Restarted Guest must reverse-sync local session_b with neutral title when Home was unbound"
        );
        let state_after_neutral = rooms
            .project(&guest_peer, &member_id, RoomRequest::State)
            .await
            .unwrap();
        assert!(
            state_after_neutral
                .members
                .iter()
                .all(|m| m.name != PRIVATE_BETA_TITLE && m.name != PRIVATE_ALPHA_TITLE),
            "Home roster must never expose private local session titles after neutral fallback: {:?}",
            state_after_neutral.members
        );

        // Phase 3: Single request-stream response drop WITHOUT closing the QUIC connection
        // (both unbind and re-bind) must trigger follow() alignment on the existing connection
        // without reconnecting and clear pending_intent.
        let conns_before_stream_drops = accepted_conns.load(Ordering::SeqCst);
        drop_next_update_stream_only.store(true, Ordering::SeqCst);
        let unbind_stream_err = agent_reply(
            &guest_third,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": null
                }
            }),
        )
        .await
        .expect_err("single-stream EOF drop on unbind must fail set_guest_agent");
        assert!(!unbind_stream_err.is_empty());

        let mut unbound_on_existing_conn = false;
        for _ in 0..150 {
            let jr = agent(&guest_third, "joinedRooms", json!({})).await;
            let local = jr["rooms"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["membershipId"] == member_id)
                .and_then(|r| r["localSessionId"].as_str());
            if local.is_none() {
                unbound_on_existing_conn = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            unbound_on_existing_conn,
            "Unbind single-stream drop must converge localSessionId to None on existing connection"
        );
        assert_eq!(
            accepted_conns.load(Ordering::SeqCst),
            conns_before_stream_drops,
            "Unbind single-stream alignment must reuse the existing live QUIC connection"
        );

        // Now drop ONLY the single response stream on re-bind to session_b (connection stays open).
        drop_next_update_stream_only.store(true, Ordering::SeqCst);
        let rebind_stream_err = agent_reply(
            &guest_third,
            "roomManage",
            json!({
                "sessionId": joined_uri,
                "action": {
                    "kind": "set_guest_agent",
                    "localSessionId": session_b,
                    "agentTitle": "Beta Rebound"
                }
            }),
        )
        .await
        .expect_err("single-stream EOF drop on re-bind must fail set_guest_agent");
        assert!(!rebind_stream_err.is_empty());

        let mut rebound_on_existing_conn = false;
        for _ in 0..150 {
            let jr = agent(&guest_third, "joinedRooms", json!({})).await;
            let local = jr["rooms"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["membershipId"] == member_id)
                .and_then(|r| r["localSessionId"].as_str());
            if local == Some(session_b.as_str()) {
                rebound_on_existing_conn = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            rebound_on_existing_conn,
            "Re-bind single-stream drop must converge localSessionId to session_b on existing connection"
        );
        assert_eq!(
            accepted_conns.load(Ordering::SeqCst),
            conns_before_stream_drops,
            "Re-bind single-stream alignment must reuse the existing live QUIC connection"
        );

        home_data
            .write(rooms.post_statement(Post {
                session: "s_recovery".into(),
                id: "rm_stream_drop_wake".into(),
                at: UnixMillis(5000),
                author: RoomAuthor::Human,
                content: "wake-after-single-stream-recovery".into(),
                reply_to: None,
                mentions: vec![target_agent.clone()],
                deliveries: vec![],
                published_evidence: vec![],
            }))
            .await
            .unwrap();
        let mut wake_after_stream_drop_settled = false;
        for _ in 0..150 {
            let rows = home_data
                .query(WakeCountByStatus(member_id.clone()))
                .await
                .unwrap();
            if rows.iter().any(|(payload, status, ack, term)| {
                payload.as_deref() == Some("rm_stream_drop_wake")
                    && status == "pending"
                    && *ack == 1
                    && term.as_deref() == Some(r#""completed""#)
            }) {
                wake_after_stream_drop_settled = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            wake_after_stream_drop_settled,
            "Wake after single-stream alignment must settle cleanly"
        );

        stop.cancel();
        let _ = server.await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejoin_with_fresh_invite_supersedes_dead_route_leaving_and_cleans_up_old_membership() {
    use maka_agent_state::room::guest::JoinedState;
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_host_runtime::application::host::remote_access::PathSource;
    use maka_remote_pairing::DeviceIdentity;

    timeout(Duration::from_secs(90), async {
        let secret_a_str = "dead-leave-secret-A";
        let secret_b_str = "dead-leave-secret-B";
        let tls_a = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let tls_b = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_a_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_a),
            Some(secret_a_str),
        )
        .await
        .unwrap();
        let relay_b_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_b),
            Some(secret_b_str),
        )
        .await
        .unwrap();
        let ep_a = RelayEndpoint {
            url: format!("https://{}", relay_a_srv.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls_a.cert_sha256())),
            quic_port: None,
        };
        let ep_b = RelayEndpoint {
            url: format!("https://{}", relay_b_srv.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls_b.cert_sha256())),
            quic_port: None,
        };
        let relay_a = Relay::new(&ep_a, None, Some(secret_a_str.into())).unwrap();
        let relay_b = Relay::new(&ep_b, None, Some(secret_b_str.into())).unwrap();

        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "Dead Route Leave Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session("s_dead_leave", "s_dead_leave", &room_cfg, 1000)
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_dead_leave".into()))
            .await
            .unwrap();

        let grants = RoomGrantSource::default();
        grants.set_local_relays(std::slice::from_ref(&relay_a));
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop_a = CancellationToken::new();
        let (send_a, _recv_a) = HostPeerTransport::ingress();
        let transport_a = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_a), true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_a = transport_a.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ManualPublic, ready_a.clone())
            .unwrap();
        let serving_a = tokio::spawn(transport_a.serve(send_a, stop_a.clone(), |_, _| {}));

        let now_a = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_a_routes = grants
            .mint_invite_routes(ready_a, vec![], now_a + 60_000)
            .await
            .unwrap();
        let invite_a = home
            .issue(
                "s_dead_leave",
                "Alice",
                RoomMode::Collaborate,
                invite_a_routes,
                1,
                now_a + 60_000,
            )
            .await
            .unwrap();

        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
        let old_id = bob.join(&invite_a, "Bob", None).await.unwrap();
        let old_row = bob.joined(&old_id).await.unwrap().unwrap();
        assert_eq!(old_row.state, JoinedState::Active);
        let old_key_file = old_row.key_file.clone().unwrap();
        let old_key_path = bob_sb.root.join(&old_key_file);
        assert!(old_key_path.exists());
        let old_peer = DeviceIdentity::load(&old_key_path)
            .unwrap()
            .public_key()
            .to_string();
        alice_rooms
            .authorize_member(&old_peer, &old_id)
            .await
            .unwrap();

        bob.connection(&old_id)
            .await
            .unwrap()
            .request(
                &old_id,
                RoomRequest::Post {
                    text: "before relay A died".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();

        stop_a.cancel();
        serving_a.await.unwrap().unwrap();
        alice_host.stop_remote_path(PathSource::ManualPublic);
        relay_a_srv.shutdown().await.unwrap();

        assert!(
            bob.leave(&old_id).await.is_err(),
            "leave over dead Relay A must fail and leave membership in leaving state"
        );
        let stuck_row = bob.joined(&old_id).await.unwrap().unwrap();
        assert_eq!(stuck_row.state, JoinedState::Leaving);
        assert!(old_key_path.exists());

        grants.set_local_relays(std::slice::from_ref(&relay_b));
        let stop_b = CancellationToken::new();
        let (send_b, _recv_b) = HostPeerTransport::ingress();
        let transport_b = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_b), true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_b = transport_b.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ManualPublic, ready_b.clone())
            .unwrap();
        let serving_b = tokio::spawn(transport_b.serve(send_b, stop_b.clone(), |_, _| {}));

        let now_b = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_b_routes = grants
            .mint_invite_routes(ready_b.clone(), vec![], now_b + 60_000)
            .await
            .unwrap();
        let invite_b = home
            .issue(
                "s_dead_leave",
                "Alice",
                RoomMode::Collaborate,
                invite_b_routes,
                2,
                now_b + 60_000,
            )
            .await
            .unwrap();

        assert!(bob.join("not-a-valid-invite", "Bob", None).await.is_err());
        assert!(bob.join(&invite_b, "   ", None).await.is_err());
        assert!(
            bob.join(&invite_b, "Bob", Some("missing_session".into()))
                .await
                .is_err()
        );
        assert_eq!(
            bob.joined(&old_id).await.unwrap().unwrap().state,
            JoinedState::Leaving,
            "invalid join attempts must not disturb the existing leaving row"
        );
        assert!(old_key_path.exists());

        let new_id = bob.join(&invite_b, "Bob", None).await.unwrap();
        assert_ne!(new_id, old_id);

        let revoked_old = bob.joined(&old_id).await.unwrap().unwrap();
        assert_eq!(revoked_old.state, JoinedState::Revoked);
        assert!(
            !old_key_path.exists(),
            "old guest identity key file must be removed once the leaving row is superseded"
        );

        let new_row = bob.joined(&new_id).await.unwrap().unwrap();
        assert_eq!(new_row.state, JoinedState::Active);
        let new_key_file = new_row.key_file.clone().unwrap();
        assert_ne!(new_key_file, old_key_file);
        let new_peer = DeviceIdentity::load(&bob_sb.root.join(&new_key_file))
            .unwrap()
            .public_key()
            .to_string();

        assert!(
            alice_rooms
                .authorize_member(&old_peer, &old_id)
                .await
                .is_err(),
            "Home must have revoked the superseded leaving membership via the fresh routes"
        );
        alice_rooms
            .authorize_member(&new_peer, &new_id)
            .await
            .unwrap();

        let posted = bob
            .connection(&new_id)
            .await
            .unwrap()
            .request(
                &new_id,
                RoomRequest::Post {
                    text: "rejoined over relay B".into(),
                    mentions: vec![],
                    reply_to: None,
                },
            )
            .await
            .unwrap();
        assert!(
            posted
                .items
                .iter()
                .any(|item| item.text == "rejoined over relay B")
        );

        let bob_client = bob.connection(&new_id).await.unwrap();
        let mut bob_view = bob_client.subscribe(&new_id).await.unwrap();
        let before_wm = bob_view.next().await.unwrap();
        alice_data
            .write(alice_rooms.post_statement(Post {
                session: "s_dead_leave".into(),
                id: "rm_home_after_rejoin".into(),
                at: UnixMillis(2000),
                author: RoomAuthor::Human,
                content: "home reply over relay B".into(),
                reply_to: None,
                mentions: vec![],
                deliveries: vec![],
                published_evidence: vec![],
            }))
            .await
            .unwrap();
        loop {
            let wm = bob_view.next().await.unwrap();
            if wm.through > before_wm.through {
                break;
            }
        }
        let received = bob_client.request(&new_id, tail()).await.unwrap();
        assert!(
            received
                .items
                .iter()
                .any(|item| item.text == "home reply over relay B"),
            "rejoined Guest must receive new messages posted by Home"
        );
        drop(bob_view);

        let invite_b2_routes = grants
            .mint_invite_routes(ready_b, vec![], now_b + 60_000)
            .await
            .unwrap();
        let invite_b2 = home
            .issue(
                "s_dead_leave",
                "Alice",
                RoomMode::Collaborate,
                invite_b2_routes,
                1,
                now_b + 60_000,
            )
            .await
            .unwrap();
        let still_active_id = bob.join(&invite_b2, "Bob", None).await.unwrap();
        assert_eq!(
            still_active_id, new_id,
            "re-joining an active room must keep the active membership intact"
        );

        stop_b.cancel();
        serving_b.await.unwrap().unwrap();
        relay_b_srv.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn concurrent_rejoin_with_two_invites_supersedes_leaving_and_leaves_single_home_member() {
    use maka_agent_state::room::guest::JoinedState;
    use maka_cli::room_protocol::RoomGrantSource;
    use maka_event_log::connection::Query;
    use maka_host_runtime::application::host::remote_access::PathSource;
    use maka_remote_pairing::DeviceIdentity;
    use rusqlite::Connection;

    struct ActiveRoomMemberships(String);
    impl Query for ActiveRoomMemberships {
        type Output = Vec<String>;
        fn execute(self, db: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
            let mut stmt = db.prepare(
                "SELECT membership_id FROM agent_room_memberships
                 WHERE room=? AND status='active' ORDER BY membership_id",
            )?;
            let ids = stmt
                .query_map([self.0], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ids)
        }
    }

    timeout(Duration::from_secs(90), async {
        let secret_a_str = "concurrent-rejoin-secret-A";
        let secret_b_str = "concurrent-rejoin-secret-B";
        let tls_a = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let tls_b = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_a_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_a),
            Some(secret_a_str),
        )
        .await
        .unwrap();
        let relay_b_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_b),
            Some(secret_b_str),
        )
        .await
        .unwrap();
        let ep_a = RelayEndpoint {
            url: format!("https://{}", relay_a_srv.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls_a.cert_sha256())),
            quic_port: None,
        };
        let ep_b = RelayEndpoint {
            url: format!("https://{}", relay_b_srv.https_addr().unwrap()),
            cert_sha256: Some(hex::encode(tls_b.cert_sha256())),
            quic_port: None,
        };
        let relay_a = Relay::new(&ep_a, None, Some(secret_a_str.into())).unwrap();
        let relay_b = Relay::new(&ep_b, None, Some(secret_b_str.into())).unwrap();

        let alice_sb = Sandbox::new().await.unwrap();
        let bob_sb = Sandbox::new().await.unwrap();
        let (alice_host, alice_store) = machine(&alice_sb).await;
        let (_bob_host, bob_store) = machine(&bob_sb).await;

        let owner = RunOwner {
            deployment: alice_host.source().deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
        };
        let alice_data = alice_store.data_writer().unwrap();
        let alice_rooms = RoomStore::new(alice_data.clone(), owner.clone());
        let room_cfg = json!({
            "title": "Concurrent Rejoin Room",
            "incognito": false,
            "kind": "room",
            "labels": [],
            "pinned": false
        });
        alice_store
            .create_session(
                "s_concurrent_rejoin",
                "s_concurrent_rejoin",
                &room_cfg,
                1000,
            )
            .await
            .unwrap();
        alice_data
            .write(alice_rooms.create_statement("s_concurrent_rejoin".into()))
            .await
            .unwrap();

        let grants = RoomGrantSource::default();
        grants.set_local_relays(std::slice::from_ref(&relay_a));
        let home = RoomHome::new(alice_host.clone(), alice_data.clone(), owner.clone())
            .with_grants(grants.clone());
        let stop_a = CancellationToken::new();
        let (send_a, _recv_a) = HostPeerTransport::ingress();
        let transport_a = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_a), true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_a = transport_a.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ManualPublic, ready_a.clone())
            .unwrap();
        let serving_a = tokio::spawn(transport_a.serve(send_a, stop_a.clone(), |_, _| {}));

        let now_a = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let invite_a_routes = grants
            .mint_invite_routes(ready_a, vec![], now_a + 60_000)
            .await
            .unwrap();
        let invite_a = home
            .issue(
                "s_concurrent_rejoin",
                "Alice",
                RoomMode::Collaborate,
                invite_a_routes,
                1,
                now_a + 60_000,
            )
            .await
            .unwrap();

        let bob_data = bob_store.data_writer().unwrap();
        let bob = GuestRooms::new(bob_data.clone(), bob_sb.root.clone());
        let old_id = bob.join(&invite_a, "Bob", None).await.unwrap();
        let old_key_path = bob_sb.root.join(
            bob.joined(&old_id)
                .await
                .unwrap()
                .unwrap()
                .key_file
                .unwrap(),
        );
        let old_peer = DeviceIdentity::load(&old_key_path)
            .unwrap()
            .public_key()
            .to_string();

        stop_a.cancel();
        serving_a.await.unwrap().unwrap();
        alice_host.stop_remote_path(PathSource::ManualPublic);
        relay_a_srv.shutdown().await.unwrap();

        assert!(bob.leave(&old_id).await.is_err());
        assert_eq!(
            bob.joined(&old_id).await.unwrap().unwrap().state,
            JoinedState::Leaving
        );

        grants.set_local_relays(std::slice::from_ref(&relay_b));
        let stop_b = CancellationToken::new();
        let (send_b, _recv_b) = HostPeerTransport::ingress();
        let transport_b = home
            .attach(
                HostPeerTransport::bind(&alice_host, std::slice::from_ref(&relay_b), true)
                    .await
                    .unwrap(),
            )
            .unwrap();
        let ready_b = transport_b.wait_for_relay().await.unwrap();
        alice_host
            .set_native_relays(PathSource::ManualPublic, ready_b.clone())
            .unwrap();
        let serving_b = tokio::spawn(transport_b.serve(send_b, stop_b.clone(), |_, _| {}));

        let now_b = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let routes_b1 = grants
            .mint_invite_routes(ready_b.clone(), vec![], now_b + 60_000)
            .await
            .unwrap();
        let routes_b2 = grants
            .mint_invite_routes(ready_b, vec![], now_b + 60_000)
            .await
            .unwrap();
        let invite_b1 = home
            .issue(
                "s_concurrent_rejoin",
                "Alice",
                RoomMode::Collaborate,
                routes_b1,
                1,
                now_b + 60_000,
            )
            .await
            .unwrap();
        let invite_b2 = home
            .issue(
                "s_concurrent_rejoin",
                "Alice",
                RoomMode::Collaborate,
                routes_b2,
                1,
                now_b + 60_000,
            )
            .await
            .unwrap();

        let (res_1, res_2) = tokio::join!(
            bob.join(&invite_b1, "Bob", None),
            bob.join(&invite_b2, "Bob", None),
        );
        let new_id_1 = res_1.unwrap();
        let new_id_2 = res_2.unwrap();
        assert_eq!(
            new_id_1, new_id_2,
            "concurrent joins for the same room must converge on a single membership"
        );
        assert_ne!(new_id_1, old_id);
        assert_eq!(
            bob.joined(&old_id).await.unwrap().unwrap().state,
            JoinedState::Revoked
        );
        assert!(!old_key_path.exists());
        assert!(
            alice_rooms
                .authorize_member(&old_peer, &old_id)
                .await
                .is_err()
        );

        let active_home_members = alice_data
            .query(ActiveRoomMemberships("s_concurrent_rejoin".into()))
            .await
            .unwrap();
        assert_eq!(
            active_home_members,
            vec![new_id_1.clone()],
            "Home must have exactly one active membership after concurrent two-invite rejoin"
        );

        stop_b.cancel();
        serving_b.await.unwrap().unwrap();
        relay_b_srv.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn custom_room_core_roundtrips_two_guest_actors_across_hosts() {
    use crate::{
        baka_watch::{save_connection, wait_completed},
        host_support::Host as Process,
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest,
        NormalizedRole, TurnContext, TurnPlan, Usage,
    };
    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let mut first = Process::spawn(&a).unwrap();
    let mut second = Process::spawn(&b).unwrap();
    let (home, _) = first.ready().await.unwrap();
    let (guest, _) = second.ready().await.unwrap();
    let layout = json!({"primary":"board","spaces":[{"id":"board","package":"demo.board","entry":"main","config":{},"authority":"home"}],"bindings":[]});
    let created = agent(
        &home,
        "create",
        json!({
            "kind":"room","layout":layout,"title":"Board","labels":[],
            "workspace":{"kind":"directory","path":a.workspace}
        }),
    )
    .await;
    let room = &created["session"]["id"];
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let invite = agent(
        &home,
        "createRoomInvite",
        json!({"sessionId":room,"mode":"collaborate","maxUses":1,"expiresAtMs":expires}),
    )
    .await;
    let joined = agent(
        &guest,
        "joinRoom",
        json!({"uri":invite["uri"],"name":"Guest"}),
    )
    .await;
    let (results, mut responses) = tokio::sync::mpsc::unbounded_channel();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _: &TurnContext| {
            let plan = TurnPlan::new().with_usage(Usage::new(50, 10));
            let last = req.messages.last().unwrap();
            if last.tool_call_id.as_deref() == Some("room") {
                results.send(last.text.clone()).unwrap();
                return plan.push_text("done").finish(FinishReason::Stop);
            }
            let Some(command) = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == NormalizedRole::User)
                .and_then(|m| {
                    m.text
                        .lines()
                        .find_map(|line| line.strip_prefix("Room command: "))
                })
            else {
                return plan.push_text("done").finish(FinishReason::Stop);
            };
            let (tool, args) = command.split_once(' ').unwrap();
            if !req.tools.iter().any(|t| t.name == tool)
                && last.tool_call_id.as_deref() != Some("discover")
            {
                return plan
                    .push_tool_call("discover", "tool_search", json!({"query":tool,"limit":4}))
                    .finish(FinishReason::ToolCalls);
            }
            plan.push_tool_call("room", tool, serde_json::from_str(args).unwrap())
                .finish(FinishReason::ToolCalls)
        })
        .start()
        .await
        .unwrap();
    let connection = save_connection(&guest, &server.base_url()).await;
    let model =
        json!({"kind":"model","connectionId":connection,"modelId":"gpt-4.1","thinkingLevel":null});
    let mut sessions = Vec::new();
    for name in ["First", "Second"] {
        let session = agent(
            &guest,
            "create",
            json!({
                "title":name,"labels":[],"backend":model,"workspace":{"kind":"directory","path":b.workspace}
            }),
        )
        .await;
        sessions.push(session["session"]["id"].clone());
        agent(
            &guest,
            "roomManage",
            json!({
                "sessionId": joined["sessionId"],
                "action": {
                    "kind": "attach_guest_agent",
                    "localSessionId": session["session"]["id"],
                    "agentTitle": name
                }
            }),
        )
        .await;
    }
    let mut as_agent = async |index: usize, tool: &str, args: serde_json::Value| {
        let session = &sessions[index];
        let start = agent(
            &guest,
            "send",
            json!({
                "sessionId":session,"message":format!("Room command: {tool} {args}")
            }),
        )
        .await;
        wait_completed(&guest, session.as_str().unwrap(), &start["messageId"]).await;
        responses
            .try_recv()
            .expect("Agent must have received the tool result")
    };
    let read = |id: &serde_json::Value| json!({"sessionId":id,"action":{"kind":"read_core"}});
    let core = agent(&guest, "roomManage", read(&joined["sessionId"])).await;
    assert_eq!(core["core"]["layout"], layout);
    assert_eq!(agent(&home, "roomManage", read(room)).await, core);
    let actors = core["core"]["actors"].as_array().unwrap();
    let principal =
        |name: &str| &actors.iter().find(|actor| actor["name"] == name).unwrap()["principal"];
    assert_eq!(principal("Guest")["member"], principal("First")["member"]);
    assert_eq!(principal("First")["member"], principal("Second")["member"]);
    assert_ne!(principal("First")["actor"], principal("Second")["actor"]);
    for index in [0, 1] {
        let result = as_agent(
            index,
            "SessionManage",
            json!({
                "sessionId":joined["sessionId"],"action":{"kind":"room_read_core"}
            }),
        )
        .await;
        assert!(
            result.contains("demo.board")
                && result.contains(principal("First")["actor"].as_str().unwrap())
                && result.contains(principal("Second")["actor"].as_str().unwrap()),
            "{result}"
        );
    }
    let detach = |index: usize| {
        json!({
            "sessionId":joined["sessionId"],
            "action":{"kind":"room_detach_guest_agent","localSessionId":sessions[index]}
        })
    };
    let denied = as_agent(1, "SessionManage", detach(0)).await;
    assert!(
        denied.contains("Agents can only detach themselves"),
        "{denied}"
    );
    agent(
        &guest,
        "roomManage",
        json!({
            "sessionId": joined["sessionId"],
            "action": {"kind":"set_guest_agent","localSessionId":sessions[0],"agentTitle":"First"}
        }),
    )
    .await;
    assert_eq!(agent(&home, "roomManage", read(room)).await, core);
    let denied = as_agent(
        1,
        "SessionSend",
        json!({
            "sessionId":joined["sessionId"],"message":"wrong actor"
        }),
    )
    .await;
    assert!(denied.contains("Only the default Chat Agent"), "{denied}");
    let archived = agent(
        &guest,
        "sessionManage",
        json!({
            "sessionId":sessions[0],"action":{"kind":"archive"}
        }),
    )
    .await;
    assert_eq!(archived["session"]["archived"], true, "{archived}");
    let detached = agent(
        &guest,
        "roomManage",
        json!({
            "sessionId":joined["sessionId"],
            "action":{"kind":"detach_guest_agent","localSessionId":format!(" {} ",sessions[0].as_str().unwrap())}
        }),
    )
    .await;
    let remaining = detached["core"]["actors"].as_array().unwrap();
    assert_eq!(remaining.len(), 3);
    assert!(
        remaining
            .iter()
            .any(|p| &p["principal"] == principal("Second"))
    );
    let detached = as_agent(1, "SessionManage", detach(1)).await;
    assert!(detached.contains("demo.board"), "{detached}");
    let remaining = agent(&home, "roomManage", read(room)).await;
    assert_eq!(remaining["core"]["actors"].as_array().unwrap().len(), 2);
    let denied = as_agent(
        1,
        "SessionManage",
        json!({
            "sessionId":joined["sessionId"],"action":{"kind":"room_read_core"}
        }),
    )
    .await;
    assert!(
        denied.contains("Room is not bound to this Agent"),
        "{denied}"
    );
    agent(
        &guest,
        "leaveRoom",
        json!({"sessionId":joined["sessionId"]}),
    )
    .await;
    let remaining = agent(&home, "roomManage", read(room)).await;
    assert_eq!(remaining["core"]["actors"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_room_state_and_core_strip_space_config_across_hosts() {
    use crate::host_support::Host as Process;
    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let mut first = Process::spawn(&a).unwrap();
    let mut second = Process::spawn(&b).unwrap();
    let (home, _) = first.ready().await.unwrap();
    let (guest, _) = second.ready().await.unwrap();
    let layout = json!({
        "primary": "chat",
        "spaces": [
            {
                "id": "chat",
                "package": "maka.room.chat",
                "entry": "main",
                "config": { "internalChatSecret": "home-only-chat" },
                "authority": "home"
            },
            {
                "id": "board",
                "package": "demo.board",
                "entry": "main",
                "config": { "secretToken": "do-not-leak", "nested": { "key": 42 } },
                "authority": "home"
            }
        ],
        "bindings": []
    });
    let created = agent(
        &home,
        "create",
        json!({
            "kind": "room",
            "layout": layout,
            "title": "Secret Config Room",
            "labels": [],
            "workspace": { "kind": "directory", "path": a.workspace }
        }),
    )
    .await;
    let room = &created["session"]["id"];

    let home_state = agent(&home, "roomState", json!({ "sessionId": room })).await;
    assert_eq!(
        home_state["layout"]["spaces"][1]["config"]["secretToken"], "do-not-leak",
        "{home_state}"
    );

    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let invite = agent(
        &home,
        "createRoomInvite",
        json!({ "sessionId": room, "mode": "collaborate", "maxUses": 1, "expiresAtMs": expires }),
    )
    .await;
    let joined = agent(
        &guest,
        "joinRoom",
        json!({ "uri": invite["uri"], "name": "Guest" }),
    )
    .await;
    let guest_session = &joined["sessionId"];

    let guest_state = agent(&guest, "roomState", json!({ "sessionId": guest_session })).await;
    let state_spaces = guest_state["layout"]["spaces"]
        .as_array()
        .expect("guest roomState must carry layout");
    assert_eq!(state_spaces.len(), 2, "{guest_state}");
    for space in state_spaces {
        assert_eq!(
            space["config"],
            json!({}),
            "guest roomState.layout must strip space.config: {guest_state}"
        );
    }

    let guest_core = agent(&guest, "roomCore", json!({ "sessionId": guest_session })).await;
    let core_spaces = guest_core["layout"]["spaces"]
        .as_array()
        .expect("guest roomCore must carry layout");
    assert_eq!(core_spaces.len(), 2, "{guest_core}");
    for space in core_spaces {
        assert_eq!(
            space["config"],
            json!({}),
            "guest roomCore.layout must strip space.config: {guest_core}"
        );
    }

    let mut home = home;
    let mut guest = guest;
    first.quit(&mut home).await.unwrap();
    second.quit(&mut guest).await.unwrap();
}
