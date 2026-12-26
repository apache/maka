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

use maka_remote_client::{
    DeviceIdentity, MakaServerReadClient, MirrorReadFilter, RegisteredRootId, RootId,
    ServerDeviceRole, ServerReadError,
};
use maka_remote_transport::TlsTrust;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

const TOKEN: &str = "fixture_member_token";

fn server_options(
    state: &tempfile::TempDir,
) -> maka_remote_transport::maka_server::MakaServerConfig {
    use maka_remote_transport::{maka_server::MakaServerConfig, server::RelayTls};
    let loopback = "127.0.0.1:0".parse().unwrap();
    let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
    MakaServerConfig {
        state_dir: state.path().join("server"),
        relay_http: None,
        relay_https: Some(loopback),
        quic: Some(loopback),
        api_http: Some(loopback),
        api_https: None,
        advertise_host: None,
        extra_advertise_hosts: Vec::new(),
        credentials: Some(tls),
        publish_pin: true,
        relay_auth_token: None,
        admin_token: None,
        notify_webhook: None,
        limits: Default::default(),
        web_origins: Vec::new(),
        web_limits: Default::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: false,
    }
}

#[tokio::test]
async fn cold_directory_from_only_a_control_peer_and_relay() {
    use maka_remote_client::{RelayEndpoint, ServerConnection, ServerRelayTarget};
    use maka_remote_transport::{
        Relay,
        maka_server::{HeartbeatRequest, InviteRequest, InviteRole, MakaServer, MakaServerClient},
        server::RelayServer,
    };
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let state = tempfile::tempdir().unwrap();
        let relay = RelayServer::bind(Some("127.0.0.1:0".parse().unwrap()), None, None, None, None)
            .await
            .unwrap();
        let route = RelayEndpoint {
            url: format!("http://{}/", relay.http_addr().unwrap()),
            quic_port: None,
            cert_sha256: None,
        };
        let configured = || Relay::new(&route, None, None).unwrap();
        let (server, ready) =
            MakaServer::bind_with_control_relays(server_options(&state), &[configured()])
                .await
                .unwrap();
        let target = || ServerRelayTarget {
            server_peer_id: ready.control_peer_id.clone().unwrap(),
            relays: vec![configured()],
            relay_only: true,
        };
        let host_invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Host,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let host = DeviceIdentity::generate().unwrap();
        let host_client = MakaServerClient::via_relay(target()).await.unwrap();
        let joined = host_client
            .join_host(
                &host_invite.token,
                &host,
                "b".repeat(64).parse().unwrap(),
                "Workstation".into(),
            )
            .await
            .unwrap();
        host_client
            .heartbeat(
                &joined.host_token,
                &HeartbeatRequest {
                    relay_urls: vec![route.clone()],
                    capabilities: vec![],
                    since_revision: None,
                },
            )
            .await
            .unwrap();
        drop(host_client);
        let invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let member = DeviceIdentity::generate().unwrap();
        let enrollment = MakaServerReadClient::connect(
            &["http://127.0.0.1:0/".into()],
            None,
            false,
            Some(target()),
        )
        .await
        .unwrap();
        let token = enrollment
            .enroll(&member, &invite.token, "Phone")
            .await
            .unwrap();
        drop(enrollment);
        let http_origin = format!("http://{}/", ready.api_http_addr.unwrap());
        let http_reader = MakaServerReadClient::connect(
            &[http_origin],
            None,
            true,
            Some(ServerRelayTarget {
                server_peer_id: "invalid-peer-id".into(),
                relays: vec![],
                relay_only: true,
            }),
        )
        .await
        .unwrap();
        let http_dir = ServerConnection::ephemeral(http_reader, token.clone())
            .directory()
            .await
            .unwrap();
        assert_eq!(http_dir.hosts[0].relay_urls, std::slice::from_ref(&route));
        let reader = MakaServerReadClient::via_relay(target()).await.unwrap();
        let connection = ServerConnection::ephemeral(reader, token);
        let directory = connection.directory().await.unwrap();
        assert_eq!(directory.device_denial(&member), None);
        assert_eq!(directory.hosts.len(), 1);
        assert_eq!(directory.hosts[0].display_name, "Workstation");
        assert_eq!(directory.hosts[0].relay_urls, [route]);
        server.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn server_dial_reports_local_block_only_for_a_current_member() {
    use maka_host_runtime::{
        application::host::{
            Client, PeerAccessSync, PeerId,
            protocol::{Request, Response},
        },
        ipc::LocalListener,
    };
    use maka_remote_client::{RemoteClientError, ServerConnection, ServerDeviceDenial};
    use maka_remote_transport::{
        Relay,
        host::HostPeerTransport,
        maka_server::{
            CheckHostDeviceRequest, HeartbeatRequest, InviteRequest, InviteRole, MakaServer,
            MakaServerClient,
        },
    };
    use tokio_util::sync::CancellationToken;

    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let state = tempfile::tempdir().unwrap();
        let (server, ready) = MakaServer::bind(server_options(&state)).await.unwrap();
        let server_client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
        let admin = ready.admin_token.as_deref().unwrap();
        let invite = |role| InviteRequest {
            role,
            label: None,
            ttl_secs: 60,
            max_uses: 1,
            control: false,
        };
        let member = DeviceIdentity::generate().unwrap();
        let peer = PeerId::new(member.public_key().to_string()).unwrap();
        let device_invite = server_client
            .invite(admin, &invite(InviteRole::Device))
            .await
            .unwrap();
        let member_token = server_client
            .join_device(&device_invite.token, &member, "Traveler".into())
            .await
            .unwrap()
            .device_token;
        let connection = ServerConnection::save_membership(
            &state.path().join("member.json"),
            &ready.server_url,
            Vec::new(),
            None,
            member_token.clone(),
            false,
            None,
        )
        .await
        .unwrap();
        let cancel = CancellationToken::new();
        let mut fixtures = Vec::new();
        for name in ["Alpha", "Beta"] {
            let (dir, host) = super::logs_host().await;
            let host_invite = server_client
                .invite(admin, &invite(InviteRole::Host))
                .await
                .unwrap();
            let enrolled = server_client
                .join_host(
                    &host_invite.token,
                    host.device_identity(),
                    host.root_id().parse().unwrap(),
                    name.into(),
                )
                .await
                .unwrap();
            let relay = Relay::new(&ready.relay_urls[0], None, None).unwrap();
            let transport = HostPeerTransport::bind(&host, &[relay], true)
                .await
                .unwrap()
                .require_directory_grant(server_client.clone(), enrolled.host_token.clone())
                .unwrap();
            let routes = transport.wait_for_relay().await.unwrap();
            server_client
                .heartbeat(
                    &enrolled.host_token,
                    &HeartbeatRequest {
                        relay_urls: routes,
                        capabilities: vec!["native-peer".into()],
                        since_revision: None,
                    },
                )
                .await
                .unwrap();
            let (sender, ingress) = HostPeerTransport::ingress();
            let peer_task = tokio::spawn(transport.serve(sender, cancel.clone(), |_, _| {}));
            #[cfg(unix)]
            let socket = dir.path().join("owner.sock");
            #[cfg(windows)]
            let socket =
                std::path::PathBuf::from(format!(r"\\.\pipe\maka-block-{}", uuid::Uuid::new_v4()));
            let listener = LocalListener::bind(&socket).unwrap();
            let host_task = tokio::spawn({
                let host = host.clone();
                let cancel = cancel.clone();
                async move {
                    host.serve_with_peers(listener, None, Some(ingress), cancel)
                        .await
                }
            });
            let roster_id = uuid::Uuid::new_v4();
            assert!(
                host.apply_server_directory(
                    roster_id,
                    host.server_directory_generation(),
                    [(peer.clone(), ("Traveler".into(), ServerDeviceRole::Device))].into(),
                    None,
                    BTreeMap::new(),
                    Vec::new(),
                )
                .await
                .unwrap()
            );
            fixtures.push((
                dir,
                host,
                socket,
                roster_id,
                peer_task,
                host_task,
                enrolled.host_token,
            ));
        }
        let outsider = DeviceIdentity::generate().unwrap();
        let directory = connection.directory().await.unwrap();
        assert_eq!(directory.device_denial(&member), None);
        assert_eq!(
            directory.device_denial(&outsider),
            Some(ServerDeviceDenial::NotAuthorized)
        );
        let alpha = directory
            .hosts
            .iter()
            .find(|host| host.display_name == "Alpha")
            .unwrap();
        let beta = directory
            .hosts
            .iter()
            .find(|host| host.display_name == "Beta")
            .unwrap();
        let (_, host, socket, roster_id, _, _, host_token) = &fixtures[0];
        let owner = Client::connect(socket, Some(host.epoch())).await.unwrap();
        let set = |allowed| {
            owner.local_owner_control(Request::SetServerDeviceAccess {
                roster_id: *roster_id,
                peer_id: peer.as_str().into(),
                allowed,
            })
        };
        let policy = async || {
            let roster = Client::remote_access_status(socket, host.epoch(), None)
                .await
                .unwrap()
                .server_devices
                .unwrap();
            assert_eq!(roster.devices.len(), 1);
            assert_eq!(roster.devices[0].name, "Traveler");
            roster.devices[0].policy
        };
        let initial = policy().await;
        assert!(initial.allowed_on_host && initial.grant_applied);
        let mut target = CheckHostDeviceRequest {
            root_id: alpha.root_id.clone(),
            host_peer_id: alpha.peer_id.clone(),
            device_peer_id: peer.as_str().to_owned().try_into().unwrap(),
        };
        assert!(
            server_client
                .check_host_device(&member_token, &target)
                .await
                .is_err()
        );
        target.host_peer_id = beta.peer_id.clone();
        assert!(
            server_client
                .check_host_device(host_token, &target)
                .await
                .is_err()
        );

        assert!(matches!(
            set(false).await.unwrap(),
            Response::ServerDeviceAccessSet(Ok(()))
        ));
        let blocked = policy().await;
        assert!(!blocked.allowed_on_host && !blocked.grant_applied);
        assert!(matches!(
            directory.connect(&member, alpha).await,
            Err(RemoteClientError::LocalAccessBlocked)
        ));
        drop(directory.connect(&member, beta).await.unwrap());
        let old_generation = host.server_directory_generation();
        assert!(matches!(
            set(true).await.unwrap(),
            Response::ServerDeviceAccessSet(Ok(()))
        ));
        let pending = policy().await;
        assert!(pending.allowed_on_host && !pending.grant_applied);
        assert!(matches!(
            set(false).await.unwrap(),
            Response::ServerDeviceAccessSet(Ok(()))
        ));
        let blocked_without_grant = policy().await;
        assert!(!blocked_without_grant.allowed_on_host && !blocked_without_grant.grant_applied);
        assert!(matches!(
            set(true).await.unwrap(),
            Response::ServerDeviceAccessSet(Ok(()))
        ));
        assert!(
            !host
                .apply_server_directory(
                    *roster_id,
                    old_generation,
                    [(peer.clone(), ("Traveler".into(), ServerDeviceRole::Device))].into(),
                    None,
                    BTreeMap::new(),
                    Vec::new(),
                )
                .await
                .unwrap()
        );
        assert!(matches!(
            directory.connect(&member, alpha).await,
            Err(RemoteClientError::PeerAccessRevoked)
        ));
        host.sync_peer_access(
            PeerAccessSync::Snapshot,
            vec![peer.clone()],
            BTreeMap::new(),
            Vec::new(),
        )
        .await
        .unwrap();
        drop(directory.connect(&member, alpha).await.unwrap());

        assert!(matches!(
            set(false).await.unwrap(),
            Response::ServerDeviceAccessSet(Ok(()))
        ));
        server_client
            .revoke(admin, target.device_peer_id)
            .await
            .unwrap();
        assert!(matches!(
            directory.connect(&member, alpha).await,
            Err(RemoteClientError::PeerAccessRevoked)
        ));
        assert!(matches!(
            set(true).await.unwrap(),
            Response::ServerDeviceAccessSet(Ok(()))
        ));
        let current = server_client.directory(host_token).await.unwrap();
        assert!(current.devices.is_empty());
        host.sync_peer_access(
            PeerAccessSync::Delta,
            Vec::new(),
            BTreeMap::new(),
            vec![peer.clone()],
        )
        .await
        .unwrap();
        let roster = Client::remote_access_status(socket, host.epoch(), None)
            .await
            .unwrap()
            .server_devices
            .unwrap();
        assert!(roster.devices.is_empty());
        assert!(matches!(
            set(true).await.unwrap(),
            Response::ServerDeviceAccessSet(Err(_))
        ));
        assert!(matches!(
            directory.connect(&member, alpha).await,
            Err(RemoteClientError::PeerAccessRevoked)
        ));

        assert!(matches!(connection.directory().await, Err(error) if error.is_unauthorized()));
        let outsider_peer = PeerId::new(outsider.public_key().to_string()).unwrap();
        host.grant_peer_access(outsider_peer.clone()).await.unwrap();
        host.revoke_peer_access(outsider_peer).await.unwrap();
        let Err(denial) = directory.connect(&outsider, alpha).await else {
            panic!("unknown peer was admitted");
        };
        assert_eq!(denial.server_connect_failure().code(), "accessDenied");

        let second_invite = server_client
            .invite(admin, &invite(InviteRole::Device))
            .await
            .unwrap();
        let second_token = server_client
            .join_device(&second_invite.token, &outsider, "Second device".into())
            .await
            .unwrap()
            .device_token;
        let second = ServerConnection::save_membership(
            &state.path().join("second.json"),
            &ready.server_url,
            Vec::new(),
            None,
            second_token,
            false,
            None,
        )
        .await
        .unwrap();
        let fresh_directory = second.directory().await.unwrap();
        assert_eq!(
            fresh_directory.device_denial(&member),
            Some(ServerDeviceDenial::Revoked)
        );
        assert_eq!(fresh_directory.device_denial(&outsider), None);
        cancel.cancel();
        for (_, _, _, _, peer_task, host_task, _) in fixtures {
            peer_task.await.unwrap().unwrap();
            host_task.await.unwrap().unwrap();
        }
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reads_the_directory_and_mirror_over_authenticated_https() {
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let root: RegisteredRootId = "ab".repeat(32).parse().unwrap();
    let revoked_root = "cd".repeat(32);
    let directory = json!({
        "directoryRevision": 7,
        "hosts": [{
            "rootId": root, "peerId": peer, "displayName": "Fleet Host",
            "relayUrls": [{"url": "https://relay.example/", "quicPort": 8443, "certSha256": null}],
            "capabilities": ["agent"], "lastHeartbeatAtMs": null, "joinedAtMs": 123,
            "revokedAtMs": null, "revision": 2, "online": false,
        }],
        "devices": [{
            "peerId": peer, "displayName": "Operator", "role": "control", "joinedAtMs": 456,
            "revokedAtMs": null, "revision": 5,
        }],
        "revokedPeers": [peer],
        "revokedHosts": [{"rootId": revoked_root, "peerId": peer, "revokedAtMs": 789, "revision": 7}],
        "relayAuthToken": "fixture-relay-token",
    });
    let mut invalid_directory = directory.clone();
    invalid_directory["hosts"][0]["rootId"] = json!("A".repeat(64));
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let pin = Sha256::digest(cert.cert.der()).into();
    let config = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let client = MakaServerReadClient::new(&origin, TlsTrust::LeafSha256(pin)).unwrap();
    let cursor = json!({"revision": "a+b", "sessionId": "session/42"});
    let transcript_cursor = json!({"revision": "a+b", "sequence": 42});
    let requests = [
        (
            "/api/v1/directory".into(),
            vec![],
            "200 OK",
            directory.clone(),
        ),
        (
            "/api/v1/directory".into(),
            vec![],
            "200 OK",
            invalid_directory,
        ),
        (
            "/api/v1/mirror/sessions".into(),
            vec![
                ("repo_identity", "org/repo + staging".to_owned()),
                ("root_id", root.to_string()),
                ("cursor", cursor.to_string()),
                ("limit", "10".to_owned()),
            ],
            "200 OK",
            json!({"sessions": [], "nextCursor": null, "coverage": []}),
        ),
        (
            format!("/api/v1/mirror/sessions/{root}/session%2F42%3F"),
            vec![
                ("cursor", transcript_cursor.to_string()),
                ("limit", "2".into()),
            ],
            "200 OK",
            json!({"readOnlyMirror": true, "nextCursor": null}),
        ),
        (
            "/api/v1/mirror/search".into(),
            vec![("q", "one & two".to_owned())],
            "401 Unauthorized",
            Value::Null,
        ),
        (
            "/api/v1/mirror/projects".into(),
            vec![],
            "302 Found",
            Value::Null,
        ),
    ];
    let server = tokio::spawn(async move {
        for (path, query, status, response) in requests {
            let (stream, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(acceptor.accept(stream).await.unwrap());
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            let target = line
                .strip_prefix("GET ")
                .and_then(|line| line.strip_suffix(" HTTP/1.1\r\n"))
                .expect("authenticated GET");
            let url = reqwest::Url::parse(&format!("{origin}{target}")).unwrap();
            assert_eq!(url.path(), path);
            assert_eq!(
                url.query_pairs().into_owned().collect::<BTreeMap<_, _>>(),
                query
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value))
                    .collect()
            );
            let mut authorization = None;
            loop {
                line.clear();
                assert_ne!(io.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("authorization")
                {
                    authorization = Some(value.trim().to_owned());
                }
            }
            assert_eq!(authorization.unwrap(), format!("Bearer {TOKEN}"));
            let body = response.to_string();
            let response = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nLocation: /api/v1/directory\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            io.write_all(response.as_bytes()).await.unwrap();
        }
    });

    let snapshot = client.directory(TOKEN).await.unwrap();
    assert_eq!(snapshot.hosts[0].root_id, root);
    assert_eq!(snapshot.devices[0].role, ServerDeviceRole::Control);
    assert_eq!(snapshot.revoked_hosts[0].root_id.as_str(), revoked_root);
    assert_eq!(serde_json::to_value(snapshot).unwrap(), directory);
    assert!(matches!(
        client.directory(TOKEN).await,
        Err(ServerReadError::Json(_))
    ));

    let sessions = client
        .mirror_sessions(
            TOKEN,
            MirrorReadFilter {
                repo_identity: Some("org/repo + staging"),
                root_id: Some(&root),
                cursor: Some(&cursor),
                limit: Some(10),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        sessions,
        json!({"sessions": [], "nextCursor": null, "coverage": []})
    );
    assert_eq!(
        client
            .mirror_transcript(
                TOKEN,
                &root,
                "session/42?",
                Some(&transcript_cursor),
                Some(2)
            )
            .await
            .unwrap(),
        json!({"readOnlyMirror": true, "nextCursor": null})
    );
    assert!(matches!(
        client.mirror_search(TOKEN, "one & two", None).await,
        Err(ServerReadError::Status(reqwest::StatusCode::UNAUTHORIZED))
    ));
    assert!(matches!(
        client.mirror_projects(TOKEN).await,
        Err(ServerReadError::Status(reqwest::StatusCode::FOUND))
    ));
    server.await.unwrap();
}

#[test]
fn registered_root_ids_convert_to_uri_root_ids_with_explicit_validation() {
    let canonical = "0123456789abcdef".repeat(4);
    let registered: RegisteredRootId = canonical.parse().unwrap();
    let address = RootId::from(registered.clone());
    assert_eq!(address.as_str(), canonical);
    assert_eq!(RegisteredRootId::try_from(address).unwrap(), registered);

    for value in ["dev_Root-1".to_owned(), "a".repeat(63), "A".repeat(64)] {
        let address: RootId = value.parse().unwrap();
        assert!(RegisteredRootId::try_from(address).is_err());
    }
}

#[tokio::test]
async fn server_connection_rebinds_away_from_short_ttl_server_join_and_reconnects_after_relay_restart()
 {
    use maka_remote_client::{RelayEndpoint, ServerConnection, ServerEnrollment};
    use maka_remote_pairing::{
        FLEET_GRANT_BUCKET_SECS, FLEET_GRANT_MIN_TTL_SECS, RelayGrantError, RelayGrantScope,
        RelaySecret,
    };
    use maka_remote_transport::{
        Relay, ServerProfile,
        maka_server::{InviteRequest, InviteRole, MakaServer},
        server::{RelayServer, RelayTls},
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let state = tempfile::tempdir().unwrap();
        let root_secret = "b1-rebind-private-relay-root-secret";
        let secret = RelaySecret::new(root_secret).unwrap();
        let tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
        let relay = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(root_secret),
        )
        .await
        .unwrap();
        let relay_addr = relay.https_addr().unwrap();
        let route = RelayEndpoint {
            url: format!("https://localhost:{}/", relay_addr.port()),
            quic_port: None,
            cert_sha256: relay.cert_sha256().map(hex::encode),
        };
        let configured = Relay::new(&route, None, Some(root_secret.into())).unwrap();
        let (server, _ready) =
            MakaServer::bind_with_control_relays(server_options(&state), &[configured])
                .await
                .unwrap();

        // Issue a device invite and replace its ServerJoin grant with a 2-second grant signed by
        // the same relay root secret (since invite ttl_secs has a 60s server minimum) so the
        // initial ServerJoin grant genuinely expires before the relay restarts.
        let invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: Some("short-ttl-device".into()),
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let mut profile = invite.profile.expect("control relay profile");
        let now_issue = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let join_grant = secret
            .mint_grant(RelayGrantScope::ServerJoin, None, now_issue + 2)
            .unwrap();
        profile
            .relay_grants
            .insert(route.url.clone(), join_grant.clone());

        let device = DeviceIdentity::generate().unwrap();
        let file = state.path().join("device.server.json");
        let connection = ServerConnection::enroll(
            &file,
            &device,
            ServerEnrollment {
                server_url: profile.locator().unwrap(),
                server_urls: Vec::new(),
                invite_token: invite.token,
                cert_sha256: None,
                device_name: "ShortTtlDesktop".into(),
                allow_insecure_http: false,
            },
            None,
        )
        .await
        .unwrap();

        // Persisted profile must already be upgraded to a 29-30d peer-bound Fleet grant.
        let saved: Value = serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
        let saved_profile: ServerProfile =
            serde_json::from_value(saved["serverProfile"].clone()).unwrap();
        let fleet_grant = &saved_profile.relay_grants[&route.url];
        assert_ne!(fleet_grant, &join_grant);
        let now_before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let verified = secret
            .verify_grant(fleet_grant, &device.public_key(), now_before)
            .expect("valid Fleet grant");
        assert_eq!(verified.scope, RelayGrantScope::Fleet);
        assert_eq!(verified.sub, Some(device.public_key()));
        let ttl = verified.exp_unix_secs.saturating_sub(now_before);
        assert!(
            (FLEET_GRANT_MIN_TTL_SECS..=FLEET_GRANT_MIN_TTL_SECS + FLEET_GRANT_BUCKET_SECS)
                .contains(&ttl),
            "unexpected Fleet grant TTL: {ttl}s"
        );

        // Wait until the original ServerJoin grant has definitely expired.
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let now_expired = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(
            secret.verify_grant(&join_grant, &device.public_key(), now_expired),
            Err(RelayGrantError::Expired)
        );

        // Restart the relay on the exact same socket/TLS/secret to sever live WebSocket connections
        // and force the live ServerConnection's ActiveRelayActor to redial.
        relay.shutdown().await.unwrap();
        let restarted_relay =
            RelayServer::bind(None, Some(relay_addr), None, Some(&tls), Some(root_secret))
                .await
                .unwrap();

        // The SAME live ServerConnection (no reload) must reconnect using the 30-day Fleet grant.
        let mut recovered = false;
        for _ in 0..80 {
            if connection.directory().await.is_ok() {
                recovered = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        assert!(
            recovered,
            "live ServerConnection failed to reconnect with Fleet grant after ServerJoin expiry and relay restart"
        );

        drop(connection);
        server.shutdown().await.unwrap();
        restarted_relay.shutdown().await.unwrap();
    })
    .await
    .expect("B1 short TTL ServerJoin rebind and relay restart test timed out");
}

#[tokio::test]
async fn expired_fleet_grant_recovers_via_pinned_https_and_rejects_unauthenticated_http() {
    use maka_remote_client::{RelayEndpoint, ServerConnection, ServerEnrollment};
    use maka_remote_pairing::{RelayGrantScope, RelaySecret};
    use maka_remote_transport::{
        Relay, ServerProfile,
        maka_server::{InviteRequest, InviteRole, MakaServer},
        server::{RelayServer, RelayTls},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    tokio::time::timeout(std::time::Duration::from_secs(25), async {
        let state = tempfile::tempdir().unwrap();
        let root_secret = "b2-expired-fleet-failover-root-secret";
        let secret = RelaySecret::new(root_secret).unwrap();
        let tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
        let relay = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(root_secret),
        )
        .await
        .unwrap();
        let route = RelayEndpoint {
            url: format!("https://localhost:{}/", relay.https_addr().unwrap().port()),
            quic_port: None,
            cert_sha256: relay.cert_sha256().map(hex::encode),
        };
        let configured = Relay::new(&route, None, Some(root_secret.into())).unwrap();

        // Bind Server A with a real pinned HTTPS API.
        let mut opts = server_options(&state);
        opts.api_https = Some("127.0.0.1:0".parse().unwrap());
        opts.api_http = None;
        let (server, ready) = MakaServer::bind_with_control_relays(opts, &[configured])
            .await
            .unwrap();
        let https_api_url = format!("https://{}/", ready.api_https_addr.unwrap());
        let server_pin = ready.cert_sha256.clone().expect("Server A leaf TLS pin");

        // Spin up a rogue local plaintext HTTP Server B on 127.0.0.1 that returns 401 on any call
        // to simulate another local Maka Server trying to steal credentials or trigger false 401.
        let rogue_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rogue_http_url = format!("http://{}/", rogue_listener.local_addr().unwrap());
        let rogue_hits = Arc::new(AtomicUsize::new(0));
        let rogue_hits_bg = rogue_hits.clone();
        let rogue_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = rogue_listener.accept().await else {
                    break;
                };
                rogue_hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = stream
                    .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });

        let invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: Some("failover-device".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let profile = invite.profile.expect("control relay profile");
        let device = DeviceIdentity::generate().unwrap();
        let file = state.path().join("failover.server.json");

        // 1. Supply rogue plaintext HTTP + pinned HTTPS; plaintext HTTP must be filtered out while
        // pinned HTTPS is retained for authenticated recovery.
        let enrolled = ServerConnection::enroll(
            &file,
            &device,
            ServerEnrollment {
                server_url: profile.locator().unwrap(),
                server_urls: vec![rogue_http_url.clone(), https_api_url.clone()],
                invite_token: invite.token,
                cert_sha256: Some(server_pin.clone()),
                device_name: "FailoverDevice".into(),
                allow_insecure_http: true,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(enrolled.candidate_urls(), vec![https_api_url.clone()]);
        drop(enrolled);

        // Simulate a device offline >30 days by overwriting its persisted Fleet grant with an expired one.
        let expired_grant = secret
            .mint_grant(RelayGrantScope::Fleet, Some(device.public_key()), 1)
            .unwrap();
        let mut disk: Value =
            serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
        disk["serverProfile"]["relayGrants"][&route.url] = json!(expired_grant);

        // 2. Inject rogue plaintext HTTP and unpinned loopback HTTPS directly onto disk without a pin:
        // neither may be contacted; Server A's grant must not be wiped by rogue Server B.
        let mut rogue_only = disk.clone();
        rogue_only["certSha256"] = Value::Null;
        rogue_only["serverUrls"] = json!([rogue_http_url, https_api_url]);
        tokio::fs::write(&file, serde_json::to_vec(&rogue_only).unwrap())
            .await
            .unwrap();
        let rogue_loaded = ServerConnection::load_with_identity(&file, Some(&device))
            .await
            .unwrap()
            .unwrap();
        assert!(rogue_loaded.candidate_urls().is_empty());
        let rogue_err = rogue_loaded
            .directory()
            .await
            .err()
            .expect("unauthenticated HTTP/unpinned loopback HTTPS must not be used");
        assert!(
            matches!(rogue_err, ServerReadError::RelayGrantExpired),
            "expected RelayGrantExpired without authenticated HTTPS fallback, got: {rogue_err:?}"
        );
        assert_eq!(
            rogue_hits.load(Ordering::SeqCst),
            0,
            "rogue local plaintext HTTP server must never be probed or sent credentials"
        );
        drop(rogue_loaded);

        // 3. Restore Server A's TLS leaf pin: directory() must fail over to pinned HTTPS,
        // obtain a fresh 29-30d Fleet grant, and persist it so subsequent relay-only loads succeed.
        tokio::fs::write(&file, serde_json::to_vec(&disk).unwrap())
            .await
            .unwrap();
        let loaded = ServerConnection::load_with_identity(&file, Some(&device))
            .await
            .unwrap()
            .unwrap();
        let _dir = loaded
            .directory()
            .await
            .expect("pinned HTTPS failover must recover expired Fleet grant");
        drop(loaded);

        let healed: Value = serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
        let healed_profile: ServerProfile =
            serde_json::from_value(healed["serverProfile"].clone()).unwrap();
        let healed_grant = &healed_profile.relay_grants[&route.url];
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(
            secret
                .verify_grant(healed_grant, &device.public_key(), now_secs)
                .unwrap()
                .scope,
            RelayGrantScope::Fleet
        );

        // Strip HTTPS candidates so the next load strictly uses the healed 30-day Fleet grant over relay.
        let mut relay_only_disk = healed.clone();
        relay_only_disk["serverUrls"] = json!([]);
        tokio::fs::write(&file, serde_json::to_vec(&relay_only_disk).unwrap())
            .await
            .unwrap();
        let relay_reloaded = ServerConnection::load_with_identity(&file, Some(&device))
            .await
            .unwrap()
            .unwrap();
        relay_reloaded
            .directory()
            .await
            .expect("healed Fleet grant must work over relay without HTTPS candidates");
        drop(relay_reloaded);

        // 4. Legacy server.json with serverProfile but no relayGrants key still deserializes cleanly.
        let mut legacy = relay_only_disk;
        legacy["serverProfile"]
            .as_object_mut()
            .unwrap()
            .remove("relayGrants");
        tokio::fs::write(&file, serde_json::to_vec(&legacy).unwrap())
            .await
            .unwrap();
        assert!(
            ServerConnection::load_with_identity(&file, Some(&device))
                .await
                .unwrap()
                .is_some()
        );

        rogue_task.abort();
        server.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("B2 expired Fleet grant failover test timed out");
}

#[tokio::test]
async fn https_to_relay_handoff_reuses_healthy_g0_endpoint_after_g1_rotation_without_preempting_active_link()
 {
    use maka_remote_client::{RelayEndpoint, ServerConnection, ServerEnrollment};
    use maka_remote_pairing::{FLEET_GRANT_MIN_TTL_SECS, RelayGrantScope, RelaySecret};
    use maka_remote_transport::{
        HOST_ALPN, PeerEndpoint, Relay, ServerProfile,
        maka_server::{InviteRequest, InviteRole, MakaServer},
        server::{RelayServer, RelayTls},
    };
    tokio::time::timeout(std::time::Duration::from_secs(25), async {
        let state = tempfile::tempdir().unwrap();
        let root_secret = "r4-https-to-relay-reuse-secret";
        let secret = RelaySecret::new(root_secret).unwrap();
        let tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
        let relay = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(root_secret),
        )
        .await
        .unwrap();
        let route = RelayEndpoint {
            url: format!("https://localhost:{}/", relay.https_addr().unwrap().port()),
            quic_port: None,
            cert_sha256: relay.cert_sha256().map(hex::encode),
        };
        let configured = Relay::new(&route, None, Some(root_secret.into())).unwrap();

        let mut opts = server_options(&state);
        opts.api_https = Some("127.0.0.1:0".parse().unwrap());
        opts.api_http = None;
        // Advertise an unresolvable LAN hostname in /health so shutting down proxy_listener
        // cuts all HTTPS reachability while keeping MakaServer alive on the control relay.
        opts.advertise_host = Some("lan.invalid".into());
        opts.credentials =
            Some(RelayTls::self_signed(vec!["127.0.0.1".into(), "lan.invalid".into()]).unwrap());
        let (server, ready) =
            MakaServer::bind_with_control_relays(opts, &[configured])
                .await
                .unwrap();
        let upstream_https = ready.api_https_addr.unwrap();
        let server_pin = ready.cert_sha256.clone().expect("Server leaf TLS pin");

        // Transparent TCP forwarder in front of Server's pinned HTTPS listener so we can simulate
        // leaving the LAN (shutting down HTTPS reachability) while Server stays alive on the relay.
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_https_url = format!("https://{}/", proxy_listener.local_addr().unwrap());
        let proxy_cancel = tokio_util::sync::CancellationToken::new();
        let proxy_stop = proxy_cancel.clone();
        let proxy_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = proxy_stop.cancelled() => break,
                    accepted = proxy_listener.accept() => {
                        let Ok((mut inbound, _)) = accepted else { break; };
                        let conn_stop = proxy_stop.clone();
                        tokio::spawn(async move {
                            if let Ok(mut outbound) = tokio::net::TcpStream::connect(upstream_https).await {
                                tokio::select! {
                                    () = conn_stop.cancelled() => {}
                                    _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                                }
                            }
                        });
                    }
                }
            }
        });

        let invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: Some("roaming-desktop".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let profile = invite.profile.expect("control relay profile");
        let device = DeviceIdentity::generate().unwrap();
        let file = state.path().join("roaming.server.json");
        let enrolled = ServerConnection::enroll(
            &file,
            &device,
            ServerEnrollment {
                server_url: profile.locator().unwrap(),
                server_urls: vec![proxy_https_url.clone()],
                invite_token: invite.token,
                cert_sha256: Some(server_pin),
                device_name: "RoamingDesktop".into(),
                allow_insecure_http: false,
            },
            None,
        )
        .await
        .unwrap();
        drop(enrolled);

        // Seed disk with a healthy G0 (28 days left, well outside the 7d rotation window) that
        // differs from the Server's current 29-30d G1 bucket, then load Desktop on relay.
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let g0 = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(device.public_key()),
                now_secs + FLEET_GRANT_MIN_TTL_SECS - 24 * 3600,
            )
            .unwrap();
        let mut disk: Value =
            serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
        disk["serverProfile"]["relayGrants"][&route.url] = json!(g0);
        tokio::fs::write(&file, serde_json::to_vec(&disk).unwrap())
            .await
            .unwrap();

        let conn = ServerConnection::load_with_identity(&file, Some(&device))
            .await
            .unwrap()
            .unwrap();
        let ep_g0 = conn.relay_endpoint().expect("bound G0 endpoint");

        // Open a real active relay-only QUIC data link on ep_g0 to a peer Host on the same relay.
        let host_id = DeviceIdentity::generate().unwrap();
        let host_grant = secret
            .mint_grant(
                RelayGrantScope::Fleet,
                Some(host_id.public_key()),
                now_secs + FLEET_GRANT_MIN_TTL_SECS,
            )
            .unwrap();
        let host_relay = Relay::new(&route, None, Some(host_grant)).unwrap();
        let host_ep = Arc::new(PeerEndpoint::bind_alpn(&host_id, &[host_relay], true, vec![HOST_ALPN.to_vec()]).await.unwrap());
        let host_accept = tokio::spawn({
            let host_ep = host_ep.clone();
            async move {
                let incoming = host_ep.accept().await.expect("incoming peer conn");
                let peer_conn = incoming.await.expect("handshake");
                // Echo two independent bidirectional streams: one before roam, one after HTTPS->relay handoff.
                for _ in 0..2 {
                    let (mut send, mut recv) = peer_conn.accept_bi().await.expect("accept bi");
                    let msg = recv.read_to_end(64).await.expect("read bi");
                    send.write_all(&msg).await.expect("write bi");
                    send.finish().expect("finish bi");
                    let _ = send.stopped().await;
                }
            }
        });
        let active_link = ep_g0
            .connect_route(&host_id.public_key(), &route)
            .await
            .expect("open active data link over G0 endpoint");
        {
            use tokio::io::AsyncReadExt;
            let mut stream = active_link.open_bi().await.unwrap();
            stream.write_all(b"before-roam").await.unwrap();
            stream.shutdown().await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            assert_eq!(buf, b"before-roam");
        }

        // 1. Enter LAN -> switch control plane to pinned HTTPS, keeping ep_g0 alive for active_link.
        assert!(conn.reprobe_fastest().await);
        assert!(conn.relay_endpoint().is_none());
        assert!(!ep_g0.is_closed(), "switching control to HTTPS must not close shared active ep_g0");

        // 2. Fetch directory over pinned HTTPS -> Server rotates grant to newer G1 (G1 != G0).
        conn.directory().await.expect("directory over pinned HTTPS");
        let after_g1: Value = serde_json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
        let saved_profile: ServerProfile =
            serde_json::from_value(after_g1["serverProfile"].clone()).unwrap();
        assert_ne!(
            saved_profile.relay_grants[&route.url], g0,
            "directory over HTTPS must persist rotated G1 grant"
        );

        // 3. Leave LAN -> shut down pinned HTTPS proxy so next directory() must fail over back to relay.
        proxy_cancel.cancel();
        let _ = proxy_task.await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        conn.directory()
            .await
            .expect("HTTPS -> relay failover must succeed");
        let ep_after = conn
            .relay_endpoint()
            .expect("relay endpoint after handoff");
        assert!(
            Arc::ptr_eq(&ep_g0, &ep_after),
            "HTTPS -> relay handoff must reuse healthy G0 endpoint instead of self-preempting after G1 rotation"
        );

        // 4. Prove active_link over ep_g0 is still alive and passes traffic (zero relay preemption).
        {
            use tokio::io::AsyncReadExt;
            let mut stream = active_link.open_bi().await.unwrap();
            stream.write_all(b"after-handoff").await.unwrap();
            stream.shutdown().await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            assert_eq!(buf, b"after-handoff");
        }
        host_accept.await.unwrap();

        drop(active_link);
        host_ep.close().await;
        drop(conn);
        ep_g0.close().await;
        server.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("R4 HTTPS -> relay reuse test timed out");
}
