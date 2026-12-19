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
        assert_eq!(http_dir.hosts[0].relay_urls, [route.clone()]);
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
                    [(peer.clone(), "Traveler".into())].into(),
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
                    [(peer.clone(), "Traveler".into())].into(),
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
