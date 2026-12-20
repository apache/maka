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
            RoomRoutes {
                relays,
                direct_addrs: vec![],
            },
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
    for (session, private) in [("s_bot", false), ("s_secret", true)] {
        guest_store
            .create_session(
                session,
                session,
                &json!({"title":"Ada’s bot","incognito":private}),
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
        .join(&second, "Ada", Some("s_bot".into()))
        .await
        .unwrap();
    let live = guest.connection(&other).await.unwrap();
    assert_eq!(peer.0.stable_id(), live.0.stable_id());
    let projection = live.request(&other, tail()).await.unwrap();
    assert!(
        projection
            .members
            .iter()
            .any(|m| m.name == "Ada’s bot" && m.id == format!("guest_agent_{other}"))
    );
    assert!(
        !serde_json::to_string(&projection)
            .unwrap()
            .contains("s_bot")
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
                text: format!("[@bot](maka://session/guest_agent_{other})"),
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
        (Ok(id), Err(_)) => (0, id),
        (Err(_), Ok(id)) => (1, id),
        _ => panic!("single-use invite must admit exactly one join"),
    };
    assert_eq!(redeem(index).await.unwrap(), winner);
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
        use maka_cli::room_protocol::{AgentHint, MemberEvent};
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
            .unwrap();
        let mut events = live.events(&member).await.unwrap();
        assert_eq!(
            events.next().await.unwrap(),
            MemberEvent::Title("Renamed".into())
        );
        events.ack().await.unwrap();
        let mention = |member: &str, id: &str| {
            let mut msg = post("s_room", id, id);
            msg.mentions.push(format!("guest_agent_{member}"));
            rooms.post_statement(msg)
        };
        data.write(mention(&member, "rm_pending")).await.unwrap();
        let wake = events.next().await.unwrap();
        assert!(matches!(&wake,MemberEvent::Wake{message_id,..} if message_id=="rm_pending"));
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
            matches!(stream.next().await.unwrap(),MemberEvent::Wake{message_id,..} if message_id=="rm_new")
        );
        drop(stream);
        live.leave(&member).await.unwrap();
        let ticket = issue("s_room").await.unwrap();
        let fresh = live.redeem(&ticket, "fresh", "Ada", hint()).await.unwrap();
        assert_ne!(member, fresh);
        let mut stream = live.events(&fresh).await.unwrap();
        assert_eq!(
            stream.next().await.unwrap(),
            MemberEvent::Title("Renamed".into())
        );
        stream.ack().await.unwrap();
        data.write(mention(&fresh, "rm_fresh")).await.unwrap();
        assert!(
            matches!(stream.next().await.unwrap(),MemberEvent::Wake{message_id,..} if message_id=="rm_fresh")
        );
        stream.ack().await.unwrap();
        assert_eq!(
            live.events(&member).await.unwrap().next().await.unwrap(),
            MemberEvent::Revoked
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
    crate::bot_watch::call(client, "agent", method, input, Default::default()).await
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
        &["join", uri, "--bot"],
    ] {
        let rejected = room_output(&b, args).await;
        assert_eq!(rejected.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("chat_only"));
    }
    assert_eq!(
        agent(&guest, "sessionList", json!({})).await["sessions"],
        json!([])
    );
    assert!(agent(&guest, "botOutbox", json!({"limit":0})).await["sessionId"].is_null());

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
    let bound = visit(uri, &["--bot"], "membershipId").await;
    let bot = agent(&guest, "botOutbox", json!({"limit":0})).await;
    assert_eq!(bound["localSessionId"].as_str().unwrap(), bot["sessionId"]);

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
async fn bound_agent_and_bot_reply_from_real_hosts() {
    use crate::{
        bot_watch::{save_connection, upload_bytes, wait_completed},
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
    for bot in [true, false] {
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
        let local = if bot {
            let opened = agent(&guest, "openBot", json!({"title":"Room Bot"})).await;
            let bot = opened["sessionId"].as_str().unwrap();
            let start = agent(
                &guest,
                "send",
                json!({"sessionId":bot,"message":"start","backend":model}),
            )
            .await;
            wait_completed(&guest, bot, &start["messageId"]).await;
            bot.to_owned()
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
        if bot {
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
