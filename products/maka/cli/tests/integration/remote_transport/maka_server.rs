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

mod baka_work;
mod gateway_config;
mod mirror;

use super::{output, read_logs, spawn_ready, stop};
use crate::{
    candidate::CandidateFixture,
    host_support::{Host, Sandbox, command_for_in},
};
use http_body_util::{BodyExt as _, Empty};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use maka_host_runtime::application::host::{Client, LocalCall};
use maka_remote_pairing::{DeviceIdentity, parse_peer_id};
use maka_remote_transport::{
    PeerAccessRevoked, PeerConnection, PeerEndpoint, Relay, TlsTrust,
    maka_server::{
        Invite, InviteRequest, InviteRole, MakaServer, MakaServerClient, MakaServerConfig,
        MakaServerLimits, Notification, ServerDeviceRole,
    },
    server::RelayTls,
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    io::BufRead as _,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::oneshot,
    task::JoinSet,
    time::{sleep, timeout},
};

async fn agent_call(client: &Client, method: &str, input: Value) -> Result<Value, String> {
    plugin_call(client, "agent", method, input).await
}

async fn plugin_call(
    client: &Client,
    plugin: &str,
    method: &str,
    input: Value,
) -> Result<Value, String> {
    use maka_host_runtime::application::transport::Reply;
    use maka_plugin_core::operation::{
        OperationCleanup, OperationOutcome, OperationResult, Receipt,
    };

    let mut call = client
        .call(plugin, method.into(), input, Default::default())
        .await?;
    if let Err(error) = call.start().await {
        call.close().await.unwrap();
        return Err(error);
    }
    let reply = match call.receive().await.unwrap() {
        Reply::Prepared { .. } => call
            .confirm(json!({"fixture":"enrolled-root"}))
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
                unexpected => panic!("unsettled {plugin}.{method} mutation: {unexpected:?}"),
            }
        }
        unexpected => panic!("unexpected {plugin}.{method} reply: {unexpected:?}"),
    }
}

#[tokio::test]
async fn directory_enrolls_two_real_hosts_revokes_live_peers_and_survives_restart() {
    timeout(Duration::from_secs(180), async {
        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let server_sandbox = Sandbox::new().await.unwrap();
        let mut alpha = CandidateFixture::new(a.root.clone());
        let mut beta = CandidateFixture::new(b.root.clone());
        let executable = crate::maka_executable();
        let command = || command_for_in(&executable, &a.home, &a.workspace, a.directory.path());
        let command_b = || command_for_in(&executable, &b.home, &b.workspace, b.directory.path());
        let server_command = |relay: &str, api: &str, token: &str| {
            let mut command = command_for_in(
                &executable, &server_sandbox.home, &server_sandbox.workspace, server_sandbox.directory.path(),
            );
            command
                .args([
                    "server",
                    "up",
                    "--https",
                    relay,
                    "--api-https",
                    api,
                    "--quic",
                    "127.0.0.1:0",
                    "--self-signed",
                    "--tls-san",
                    "127.0.0.1",
                    "--relay-auth-token",
                    token,
                    "--state-dir",
                ])
                .arg(server_sandbox.directory.path().join("server"));
            command
        };
        let (server, ready) = spawn_ready(
            server_command("127.0.0.1:0", "127.0.0.1:0", "fixture-relay"),
            Stdio::inherit(),
        )
        .await;
        let key_file = server_sandbox.directory.path().join("server/server-tls.json");
        assert_eq!(
            std::fs::metadata(key_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let origin = ready["serverUrl"].as_str().unwrap();
        let pin = ready["certSha256"].as_str().unwrap();
        let admin = ready["adminToken"].as_str().unwrap();
        let client = MakaServerClient::new(
            origin,
            TlsTrust::LeafSha256(hex::decode(pin).unwrap().try_into().unwrap()),
        )
        .unwrap();
        let health = client.health().await.unwrap();
        assert_eq!(health.directory_revision, 0);
        assert_eq!(
            health.relay_urls[0].quic_port,
            Some(
                ready["quicAddr"]
                    .as_str()
                    .unwrap()
                    .parse::<std::net::SocketAddr>()
                    .unwrap()
                    .port()
            )
        );

        let mut invite = command();
        invite.args([
            "server",
            "invite",
            "--server",
            origin,
            "--admin-token",
            admin,
            "--cert-sha256",
            pin,
            "--role",
            "host",
            "--max-uses",
            "2",
        ]);
        let invite: Invite = serde_json::from_value(output(invite).await).unwrap();
        assert_eq!(invite.server_url, origin);
        assert_eq!(invite.cert_sha256.as_deref(), Some(pin));

        let mut join_a = command();
        join_a
            .args([
                "host",
                "join",
                origin,
                "--token",
                &invite.token,
                "--cert-sha256",
                pin,
                "--name",
                "Alpha",
                "--root",
            ])
            .arg(&a.root);
        let mut join_b = command_b();
        join_b
            .args([
                "host",
                "join",
                origin,
                "--token",
                &invite.token,
                "--cert-sha256",
                pin,
                "--name",
                "Beta",
                "--root",
            ])
            .arg(&b.root);
        let (joined_a, joined_b) = tokio::join!(output(join_a), output(join_b));

        let mut first = Host::spawn_command(command(), &a.root).unwrap();
        let mut second = Host::spawn_command(command_b(), &b.root).unwrap();
        let (local_a, local_b) = tokio::join!(first.ready(), second.ready());
        let (mut local_a, socket_a) = local_a.unwrap();
        let (mut local_b, socket_b) = local_b.unwrap();

        loop {
            let directory = client.directory(admin).await.unwrap();
            if directory.hosts.iter().all(|host| host.online && !host.relay_urls.is_empty()) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let device_invite = client
            .invite(admin, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        let identity = DeviceIdentity::generate().unwrap();
        let unused_identity = DeviceIdentity::generate().unwrap();
        let joined = client
            .join_device(&device_invite.token, &identity, "Traveler".into())
            .await
            .unwrap();
        assert!(
            rejection(
                client
                    .join_device(&device_invite.token, &unused_identity, "Other".into())
                    .await
            )
            .contains("401")
        );
        let directory = joined.directory;
        let mut names: Vec<_> = directory
            .hosts
            .iter()
            .map(|host| host.display_name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["Alpha", "Beta"]);
        let expected_capabilities = [
                "native-peer".to_owned(),
                format!("maka-version:{}", maka_updater::BuildInfo::current().version),
                format!("agent-contract:{}", *maka_agent_api::CONTRACT_DIGEST),
            ];
        for host in &directory.hosts {
            assert!(host.online);
            assert_eq!(host.capabilities, expected_capabilities);
        }
        for join in [joined_a, joined_b] {
            assert!(
                directory
                    .hosts
                    .iter()
                    .any(
                        |host| Some(host.root_id.as_str()) == join["rootId"].as_str()
                            && Some(host.peer_id.as_str()) == join["peerId"].as_str()
                    )
            );
        }
        let relays = directory.hosts.iter().map(|host| &host.relay_urls[0]);
        assert!(
            relays
                .clone()
                .all(|route| route.url == health.relay_urls[0].url)
        );
        let relay = Relay::new(
            &directory.hosts[0].relay_urls[0],
            None,
            directory.relay_auth_token.clone(),
        )
        .unwrap();
        let peers = PeerEndpoint::bind(&identity, &[relay], true).await.unwrap();
        let route_to = |name| {
            directory
                .hosts
                .iter()
                .find(|host| host.display_name == name)
                .unwrap()
                .peer_id
                .as_str()
        };
        let peer_a = route_to("Alpha");
        let peer_b = route_to("Beta");
        let (connection_a, connection_b) =
            tokio::join!(connect(&peers, peer_a), connect(&peers, peer_b));

        use maka_agent_api::contract::cross_root::{Action, DELIVER, DeliveryRequest, Operation, READ};
        let root_a = local_a.source().state_domain.clone();
        let root_b = local_b.source().state_domain.clone();
        let created = agent_call(&local_a, "sessionCreate", json!({
            "title":"Created through the enrolled Host", "kind":"room", "targetRoot":root_b,
            "workspace":{"kind":"directory","path":b.workspace},
        })).await.unwrap();
        assert_eq!(created["kind"], "created", "{created}");
        assert_eq!(created["session"]["dataSource"]["stateDomain"], root_b);
        let public_session = created["session"]["id"].as_str().unwrap();
        let posted = agent_call(&local_a, "sessionSend", json!({
            "rootId":root_b, "sessionId":public_session, "message":"Room message from Alpha",
        })).await.unwrap();
        assert_eq!(posted["kind"], "posted", "{posted}");
        let public_history = agent_call(&local_b, "history", json!({
            "sessionId":public_session, "position":{"kind":"tail"},
        })).await.unwrap();
        assert!(public_history["page"]["items"].as_array().unwrap().iter().any(|message|
            message["id"] == posted["messageId"] && message["content"]["text"] == "Room message from Alpha"
        ), "{public_history}");


        let private = agent_call(&local_b, "create", json!({
            "title":"Private Room", "kind":"room", "incognito":true, "labels":[],
            "workspace":{"kind":"directory","path":b.workspace},
        })).await.unwrap();
        assert_eq!(private["kind"], "created", "{private}");
        let private_session = private["session"]["id"].as_str().unwrap();
        let history = json!({"sessionId":private_session,"position":{"kind":"tail"}});
        let read = |session| json!({"path":format!("maka://root/{root_b}/session/{session}")});
        let delivery = |source_root: &str| {
            let operation = Operation {
                op_id: uuid::Uuid::new_v4(), source_root: source_root.into(), target_root: root_b.clone(),
                hop_count: 0,
                action: Action::Create { manager_session_id: None, input: serde_json::from_value(json!({
                    "title":"Invalid source claim", "kind":"room",
                    "workspace":{"kind":"directory","path":b.workspace},
                })).unwrap() },
            };
            let request_digest = maka_agent_facts::artifact::content_digest(&serde_json::to_vec(&operation).unwrap());
            serde_json::to_value(DeliveryRequest { operation, request_digest }).unwrap()
        };

        let peer_id = identity.public_key().to_string();
        use maka_host_runtime::application::host::protocol::{Request, Response};
        let roster = Client::remote_access_status(&socket_a, local_a.epoch(), None)
            .await.unwrap().server_devices.unwrap();
        let device = roster.devices.iter().find(|device| device.peer_id == peer_id).unwrap();
        assert_eq!(device.name, "Traveler");
        assert!(device.policy.allowed_on_host && device.policy.grant_applied);
        assert!(matches!(local_a.local_owner_control(Request::SetServerDeviceAccess {
            roster_id: roster.roster_id, peer_id: peer_id.clone(), allowed: false,
        }).await.unwrap(), Response::ServerDeviceAccessSet(Ok(()))));
        timeout(Duration::from_secs(20), connection_a.closed())
            .await
            .unwrap();
        assert!(connection_a.access_revoked());

        // Re-enrollment changes the revoked peer's directory row. A later new
        // peer is a witness that Alpha has applied that delta.
        let rejoin = client
            .invite(admin, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        let rejoined = client
            .join_device(&rejoin.token, &identity, "Traveler".into())
            .await
            .unwrap();
        let witness = client
            .invite(admin, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        client
            .join_device(&witness.token, &unused_identity, "Witness".into())
            .await
            .unwrap();
        let witness_peer = unused_identity.public_key().to_string();
        let listed = wait_for_grant(&socket_a, local_a.epoch(), &witness_peer).await;
        assert!(listed.iter().all(|peer| peer.peer_id != peer_id));
        wait_for_grant(&socket_b, local_b.epoch(), &witness_peer).await;
        let server_connection = maka_remote_client::ServerConnection::save_membership(
            &server_sandbox.directory.path().join("device-membership.json"),
            origin, Vec::new(), Some(pin.to_owned()), rejoined.device_token.clone(), false, None,
        ).await.unwrap();
        let update = server_connection.server_update(json!({"kind":"status"})).await.unwrap();
        assert_eq!(update["version"], maka_updater::BuildInfo::current().version);
        assert_eq!(update["canInstall"], false);
        assert_eq!(update["phase"], "idle");
        assert!(matches!(
            server_connection.server_update(json!({
                "kind":"apply", "instanceId":update["instanceId"], "version":"1.0.0"
            })).await,
            Err(maka_remote_client::ServerReadError::Status(status)) if status.as_u16() == 403
        ));
        let member_directory = server_connection.directory().await.unwrap();
        let alpha_entry = member_directory.hosts.iter().find(|host| host.peer_id.as_str() == peer_a).unwrap();
        let beta_entry = member_directory.hosts.iter().find(|host| host.peer_id.as_str() == peer_b).unwrap();
        assert!(matches!(member_directory.connect(&identity, alpha_entry).await,
            Err(maka_remote_client::RemoteClientError::LocalAccessBlocked)));
        drop(member_directory.connect(&identity, beta_entry).await.unwrap());
        let mut still_connected = connection_b.connect_client().await.unwrap();
        read_logs(&mut still_connected).await;
        let device_history = agent_call(&still_connected, "history", history.clone()).await.unwrap();
        assert!(device_history["page"]["items"].is_array(), "{device_history}");
        for (method, request) in [(READ, read(public_session)), (DELIVER, delivery(&root_a))] {
            let denied = agent_call(&still_connected, method, request).await.unwrap_err();
            assert!(denied.contains("cross_root_source_unbound"), "{denied}");
        }
        still_connected.close().await.unwrap();

        first.quit(&mut local_a).await.unwrap();
        let identity_file = a.root.join(maka_remote_pairing::HOST_IDENTITY_FILE);
        let alpha_identity = tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&identity_file))
            .await.unwrap().unwrap();
        let relay = Relay::new(&directory.hosts[0].relay_urls[0], None, directory.relay_auth_token).unwrap();
        let alpha_dialer = PeerEndpoint::bind(&alpha_identity, &[relay], true).await.unwrap();
        let alpha_connection = alpha_dialer.connect(&parse_peer_id(peer_b).unwrap()).await.unwrap();
        let mut authenticated_alpha = alpha_connection.connect_client().await.unwrap();
        authenticated_alpha.refresh().await.unwrap();
        assert!(authenticated_alpha.catalogue().describe("hostLogs").is_err());
        let denied = agent_call(&authenticated_alpha, "history", history).await.unwrap_err();
        assert!(denied.contains("method is not granted"), "{denied}");
        let denied = agent_call(&authenticated_alpha, "sessionManage", json!({
            "sessionId": format!("maka://root/{root_a}/session/{public_session}"),
            "action": {"kind":"room_detach_guest_agent","localSessionId":"guest-agent"}
        })).await.unwrap_err();
        assert!(denied.contains("method is not granted"), "{denied}");
        let public = agent_call(&authenticated_alpha, READ, read(public_session)).await.unwrap();
        assert_eq!(public["kind"], "page", "{public}");
        let denied = agent_call(&authenticated_alpha, READ, read(private_session)).await.unwrap_err();
        assert!(denied.contains("Private Sessions cannot be read across Roots"), "{denied}");
        let denied = agent_call(&authenticated_alpha, DELIVER, delivery("different-root")).await.unwrap_err();
        assert!(denied.contains("cross_root_source_peer_mismatch"), "{denied}");
        authenticated_alpha.close().await.unwrap();
        alpha_connection.close();
        alpha_dialer.close().await;

        let mut candidate = command().into_std();
        candidate
            .args(["host", "candidate", "--root"])
            .arg(&a.root)
            .args([
                "--expected-root-id",
                &alpha.root_id,
                "--startup-attempt-id",
                &uuid::Uuid::new_v4().to_string(),
                "--idle-grace-ms",
                "120000",
                "--initial-connection-timeout-ms",
                "30000",
            ]);
        alpha.child = Some(
            candidate
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let registration = alpha.wait_for_registration();
        let epoch = serde_json::from_value(registration["hostEpoch"].clone()).unwrap();
        let socket = Path::new(registration["endpoint"].as_str().unwrap());
        let mut local_a = Client::connect(socket, Some(epoch)).await.unwrap();
        read_logs(&mut local_a).await;
        assert!(matches!(member_directory.connect(&identity, alpha_entry).await,
            Err(maka_remote_client::RemoteClientError::LocalAccessBlocked)));
        let blocked = Client::remote_access_status(socket, epoch, None).await.unwrap().server_devices.unwrap();
        let device = blocked.devices.iter().find(|device| device.peer_id == peer_id).unwrap();
        assert!(!device.policy.allowed_on_host && !device.policy.grant_applied);
        let cleared = local_a.local_owner_control(Request::SetServerDeviceAccess {
            roster_id: blocked.roster_id, peer_id: peer_id.clone(), allowed: true,
        }).await.unwrap();
        assert!(matches!(cleared, Response::ServerDeviceAccessSet(Ok(()))));
        wait_for_grant(socket, epoch, &peer_id).await;
        drop(member_directory.connect(&identity, alpha_entry).await.unwrap());
        let restored = connect(&peers, peer_a).await;

        let database = server_sandbox.directory.path().join("server/server.sqlite");
        let (release, writer) = hold_directory_writer(database.clone()).await;
        let stderr = alpha.child.as_mut().unwrap().stderr.take().unwrap();
        let heartbeat_failed = tokio::task::spawn_blocking(move || {
            let mut lines = std::io::BufReader::new(stderr).lines();
            assert!(lines.any(|line| {
                line.unwrap().contains("Maka Server heartbeat or directory sync failed")
            }));
            lines
        });
        let candidate_log = timeout(Duration::from_secs(20), heartbeat_failed)
            .await.unwrap().unwrap();
        let relay = Relay::new(&health.relay_urls[0], None, Some("fixture-relay".into())).unwrap();
        let witness_endpoint = PeerEndpoint::bind(&unused_identity, &[relay], false).await.unwrap();
        let key = parse_peer_id(peer_a).unwrap();
        timeout(Duration::from_secs(10), async {
            let connection = witness_endpoint.connect(&key).await.unwrap();
            let mut remote = connection.connect_client().await.unwrap();
            read_logs(&mut remote).await;
            remote.close().await.unwrap();
            connection.close();
        }).await.expect("a synchronized Host should still admit an authorized peer while its API is unavailable");
        witness_endpoint.close().await;
        release.send(()).unwrap();
        writer.await.unwrap();


        let denied = client
            .revoke(&rejoined.device_token, peer_id.clone().try_into().unwrap())
            .await;
        assert!(rejection(denied).contains("403"));
        let mut revoke = command();
        revoke.args([
            "server",
            "devices",
            "revoke",
            "--server",
            origin,
            "--token",
            admin,
            "--cert-sha256",
            pin,
            "--peer-id",
            &peer_id,
        ]);
        let revoked = output(revoke).await;
        assert_eq!(revoked["revoked"], true);
        let revision = revoked["directoryRevision"].as_u64().unwrap();
        assert!(revision > directory.directory_revision);
        timeout(Duration::from_secs(20), connection_b.closed())
            .await
            .unwrap();
        assert!(connection_b.access_revoked());
        timeout(Duration::from_secs(20), restored.closed()).await.unwrap();
        assert!(restored.access_revoked());
        assert_revoked(&peers, peer_b).await;
        assert!(matches!(member_directory.connect(&identity, alpha_entry).await,
            Err(maka_remote_client::RemoteClientError::PeerAccessRevoked)));
        assert!(rejection(client.directory(&rejoined.device_token).await).contains("401"));
        peers.close().await;

        second.quit(&mut local_b).await.unwrap();
        let witness_revocation = client
            .revoke(admin, witness_peer.clone().try_into().unwrap())
            .await
            .unwrap();
        assert!(witness_revocation.revoked);
        let (release, writer) = hold_directory_writer(database).await;

        let mut second = Host::spawn_command(command_b(), &b.root).unwrap();
        let (mut local_b, socket_b) = second.ready().await.unwrap();
        read_logs(&mut local_b).await;
        let stale_route =
            [Relay::new(&health.relay_urls[0], None, Some("fixture-relay".into())).unwrap()];
        let stale = PeerEndpoint::bind(&unused_identity, &stale_route, true)
            .await
            .unwrap();
        let key = parse_peer_id(peer_b).unwrap();
        let attempt = timeout(Duration::from_secs(2), async {
            stale.connect(&key).await?.connect_client().await
        })
        .await;
        assert!(
            !matches!(attempt, Ok(Ok(_))),
            "stale grant allowed access before the first heartbeat"
        );
        assert!(
            Client::remote_access_status(&socket_b, local_b.epoch(), None)
                .await
                .unwrap()
                .connected_relays
                .is_empty()
        );
        release.send(()).unwrap();
        writer.await.unwrap();
        stale.close().await;

        let next_relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let next_addr = next_relay.local_addr().unwrap();
        stop(server).await;
        assert!(client.health().await.is_err());
        timeout(Duration::from_secs(3), read_logs(&mut local_a))
            .await
            .unwrap();
        timeout(Duration::from_secs(3), read_logs(&mut local_b))
            .await
            .unwrap();

        drop(next_relay);
        let (server, restarted) = spawn_ready(
            server_command(
                &next_addr.to_string(),
                ready["apiHttpsAddr"].as_str().unwrap(),
                "rotated-relay",
            ),
            Stdio::inherit(),
        )
        .await;
        assert!(restarted.get("adminToken").is_none());
        assert_eq!(restarted["certSha256"], ready["certSha256"]);
        assert_ne!(restarted["relayHttpsAddr"], ready["relayHttpsAddr"]);
        let mut hosts = command();
        hosts.args([
            "server",
            "hosts",
            "--server",
            origin,
            "--token",
            admin,
            "--cert-sha256",
            pin,
        ]);
        let restored = output(hosts).await;
        for expected in &directory.hosts {
            assert!(
                restored["hosts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|host| host["rootId"] == expected.root_id.as_str()
                        && host["peerId"] == expected.peer_id.as_str())
            );
        }
        let mut devices = command();
        devices.args([
            "server",
            "devices",
            "list",
            "--server",
            origin,
            "--token",
            admin,
            "--cert-sha256",
            pin,
        ]);
        let listed = output(devices).await;
        assert_eq!(listed["authorizedDevices"], json!([]));
        assert!(
            listed["revokedPeers"]
                .as_array()
                .unwrap()
                .contains(&json!(peer_id))
        );
        assert!(
            listed["revokedPeers"]
                .as_array()
                .unwrap()
                .contains(&json!(witness_peer))
        );
        assert!(
            listed["directoryRevision"].as_u64().unwrap() >= witness_revocation.directory_revision
        );

        let invite = client
            .invite(admin, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        let newcomer = DeviceIdentity::generate().unwrap();
        let enrolled = client
            .join_device(&invite.token, &newcomer, "New device".into())
            .await
            .unwrap();
        let relay = client.health().await.unwrap().relay_urls.remove(0);
        let auth = enrolled.directory.relay_auth_token;
        assert_eq!(auth.as_deref(), Some("rotated-relay"));
        let routes = [Relay::new(&relay, None, auth).unwrap()];
        let newcomer = PeerEndpoint::bind(&newcomer, &routes, true).await.unwrap();
        let (a_connection, b_connection) =
            tokio::join!(connect(&newcomer, peer_a), connect(&newcomer, peer_b));
        a_connection.close();
        b_connection.close();
        newcomer.close().await;
        let revoked = PeerEndpoint::bind(&unused_identity, &routes, true)
            .await
            .unwrap();
        assert_revoked(&revoked, peer_b).await;
        revoked.close().await;
        for root in [&a.root, &b.root] {
            let membership: Value = serde_json::from_slice(
                &tokio::fs::read(root.join("maka-server.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(membership["relayAuthToken"], "rotated-relay");
            assert_eq!(membership["relayUrls"][0]["url"], relay.url);
        }

        local_a.quit().await.unwrap();
        assert!(alpha.wait_for_exit().success());
        drop(candidate_log);
        second.quit(&mut local_b).await.unwrap();
        assert!(alpha.cleanup());
        assert!(beta.cleanup());
        stop(server).await;
    })
    .await
    .expect("Maka Server end-to-end test timed out");
}

async fn hold_directory_writer(
    database: PathBuf,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, held) = oneshot::channel();
    let (locked, acquired) = oneshot::channel();
    let writer = tokio::task::spawn_blocking(move || {
        let mut db = rusqlite::Connection::open(database).unwrap();
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        locked.send(()).unwrap();
        let _ = held.blocking_recv();
        tx.rollback().unwrap();
    });
    acquired.await.unwrap();
    (release, writer)
}

async fn wait_for_grant(
    path: &Path,
    epoch: uuid::Uuid,
    peer_id: &str,
) -> Vec<maka_host_runtime::application::host::HostPeerAccess> {
    timeout(Duration::from_secs(20), async {
        loop {
            let listed = Client::list_peer_access(path, epoch).await.unwrap();
            if listed.iter().any(|peer| peer.peer_id == peer_id) {
                return listed;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap()
}

async fn assert_revoked(peers: &PeerEndpoint, peer_id: &str) {
    timeout(Duration::from_secs(20), async {
        match peers.connect(&parse_peer_id(peer_id).unwrap()).await {
            Ok(connection) => {
                assert!(connection.connect_client().await.is_err());
                connection.closed().await;
                assert!(connection.access_revoked());
            }
            Err(error) => assert!(error.is::<PeerAccessRevoked>(), "{error}"),
        }
    })
    .await
    .unwrap();
}

async fn connect(peers: &PeerEndpoint, peer_id: &str) -> PeerConnection {
    let key = parse_peer_id(peer_id).unwrap();
    timeout(Duration::from_secs(25), async {
        loop {
            match peers.connect(&key).await {
                Ok(connection) => match connection.connect_client().await {
                    Ok(mut client) => {
                        assert!(!connection.path_summary().unwrap().direct);
                        read_logs(&mut client).await;
                        client.close().await.unwrap();
                        return connection;
                    }
                    Err(error) => {
                        connection.closed().await;
                        assert!(connection.access_revoked(), "{error}");
                    }
                },
                Err(error) => assert!(error.is::<PeerAccessRevoked>(), "{error}"),
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Host did not authorize the enrolled device through Relay")
}

fn invite_request(role: InviteRole) -> InviteRequest {
    InviteRequest {
        role,
        label: None,
        ttl_secs: 60,
        max_uses: 1,
        control: false,
    }
}

fn rejection<T>(result: maka_remote_transport::Result<T>) -> String {
    match result {
        Ok(_) => panic!("expected the server to reject the request"),
        Err(error) => error.to_string(),
    }
}

fn local_options(path: &Path) -> MakaServerConfig {
    MakaServerConfig {
        state_dir: path.to_owned(),
        relay_http: Some("127.0.0.1:0".parse().unwrap()),
        relay_https: None,
        quic: None,
        api_http: Some("127.0.0.1:0".parse().unwrap()),
        api_https: None,
        advertise_host: None,
        extra_advertise_hosts: Vec::new(),
        credentials: None,
        publish_pin: false,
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
async fn running_host_joins_and_disconnects_a_revoked_host() {
    timeout(Duration::from_secs(75), async {
        use maka_remote_transport::maka_server::{HeartbeatRequest, RegisteredRootId};
        use tokio::io::AsyncWriteExt;

        let sandbox = Sandbox::new().await.unwrap();
        let mut fixture = CandidateFixture::new(sandbox.root.clone());
        let temp = tempfile::tempdir().unwrap();
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let pin = tls.cert_sha256();
        let addr = "127.0.0.1:0".parse().unwrap();
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            relay_http: None,
            relay_https: Some(addr),
            api_http: None,
            api_https: Some(addr),
            credentials: Some(tls),
            publish_pin: true,
            relay_auth_token: Some("only-on-a".into()),
            ..local_options(temp.path())
        })
        .await
        .unwrap();
        let origin = &ready.server_url;
        let admin = ready.admin_token.as_deref().unwrap();
        let client = MakaServerClient::new(origin, TlsTrust::LeafSha256(pin)).unwrap();
        let pin = hex::encode(pin);
        let executable = crate::maka_executable();
        let command = || {
            command_for_in(
                &executable,
                &sandbox.home,
                &sandbox.workspace,
                sandbox.directory.path(),
            )
        };
        let mut host = Host::spawn_command(command(), &sandbox.root).unwrap();
        let (mut local, socket) = host.ready().await.unwrap();
        let before = Client::status(&socket, Some(local.epoch())).await.unwrap();
        assert!(client.directory(admin).await.unwrap().hosts.is_empty());

        let invite = client
            .invite(admin, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        let unreachable = "https://127.0.0.1:1/";
        let mut join = command();
        join.args([
            "host",
            "join",
            unreachable,
            "--alt-url",
            origin,
            "--token-stdin",
            "--cert-sha256",
            &pin,
            "--name",
            "Live",
            "--root",
        ])
        .arg(&sandbox.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        let mut child = join.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(format!("{}\r\n", invite.token).as_bytes())
            .await
            .unwrap();
        drop(stdin);
        let result = child.wait_with_output().await.unwrap();
        assert!(!String::from_utf8_lossy(&result.stdout).contains(&invite.token));
        assert!(!String::from_utf8_lossy(&result.stderr).contains(&invite.token));
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let joined: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(joined["rootId"], before.root_id);
        let after = Client::status(&socket, Some(before.epoch)).await.unwrap();
        assert_eq!((after.pid, after.epoch), (before.pid, before.epoch));
        let live_peer = joined["peerId"].as_str().unwrap();

        let remote_root = Sandbox::new().await.unwrap();
        let target = super::super::peer_access::open_host(&remote_root).await;
        let retired = target.device_identity();
        let retired_root: RegisteredRootId = target.root_id().parse().unwrap();
        let retired_peer = retired.public_key().to_string();
        let invite = client
            .invite(admin, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        let retired_membership = client
            .join_host(
                &invite.token,
                retired,
                retired_root.clone(),
                "Retired".into(),
            )
            .await
            .unwrap();
        let heartbeat = HeartbeatRequest {
            relay_urls: ready.relay_urls.clone(),
            capabilities: vec!["native-peer".into()],
            since_revision: None,
        };
        client
            .heartbeat(&retired_membership.host_token, &heartbeat)
            .await
            .unwrap();

        let invite = client
            .invite(admin, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        let device = DeviceIdentity::generate().unwrap();
        let ordinary = client
            .join_device(&invite.token, &device, "Device".into())
            .await
            .unwrap();
        assert!(
            rejection(
                client
                    .revoke_host(&ordinary.device_token, retired_root.clone())
                    .await
            )
            .contains("403")
        );
        let invite = client
            .invite(
                admin,
                &InviteRequest {
                    control: true,
                    ..invite_request(InviteRole::Device)
                },
            )
            .await
            .unwrap();
        let control = client
            .join_device(
                &invite.token,
                &DeviceIdentity::generate().unwrap(),
                "Control".into(),
            )
            .await
            .unwrap();

        let route = Relay::new(&ready.relay_urls[0], None, Some("only-on-a".into())).unwrap();
        let retired_endpoint = PeerEndpoint::bind(retired, std::slice::from_ref(&route), true)
            .await
            .unwrap();
        let device_endpoint = PeerEndpoint::bind(&device, &[route], true).await.unwrap();
        wait_for_grant(&socket, local.epoch(), &retired_peer).await;
        wait_for_grant(&socket, local.epoch(), &device.public_key().to_string()).await;
        let device_connection = connect(&device_endpoint, live_peer).await;

        use iroh_relay::server::{Access,AccessControl,ClientRequest,RelayConfig,Server,ServerConfig};
        use maka_host_runtime::application::host::remote_access::{RemoteAccessUpdate,RemoteRelayUpdate,RelayAuthUpdate,DirectoryRole,PathSource};
        use maka_remote_transport::host::HostPeerTransport;
        #[derive(Debug)]
        struct Anonymous;
        impl AccessControl for Anonymous {
            async fn on_connect(&self,request:&ClientRequest)->Access{
                if request.auth_token().is_some() { Access::Deny{reason:Some("unexpected token".into())} } else {Access::Allow}
            }
        }
        let mut relay = RelayConfig::new(([127,0,0,1],0));
        relay.access = std::sync::Arc::new(Anonymous);
        let mut config = ServerConfig::default();
        config.relay = Some(relay);
        let public=Server::spawn(config).await.unwrap();
        let b=maka_remote_pairing::RelayEndpoint{url:format!("http://{}/",public.http_addr().unwrap()),cert_sha256:None,quic_port:None};
        let update = |enabled|RemoteAccessUpdate{enabled,relay_only:true,relays:vec![RemoteRelayUpdate{endpoint:b.clone(),ca_der_path:None,auth:RelayAuthUpdate::Keep}]};
        Client::update_remote_access(&socket,local.epoch(),update(true)).await.unwrap();
        loop {
            let directory = client.directory(admin).await.unwrap();
            let entry=directory.hosts.iter().find(|h|h.peer_id.as_str()==live_peer).unwrap();
            if entry.relay_urls.contains(&b) {
                assert_eq!(entry.relay_urls,[ready.relay_urls[0].clone(),b.clone()]);
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let status=Client::remote_access_status(&socket,local.epoch(),None).await.unwrap();
        assert_eq!(status.directory_role,DirectoryRole::Joined);
        assert!(!status.cli_overrides.relays);
        assert_eq!(status.pairing_paths,[PathSource::ManualPublic]);
        let route_b = [Relay::new(&b,None,None).unwrap()];
        let transport=HostPeerTransport::bind(&target,&route_b,true).await.unwrap();
        transport.wait_for_relay().await.unwrap();
        let (send,mut incoming)=HostPeerTransport::ingress();
        let cancel=tokio_util::sync::CancellationToken::new();
        let serving=tokio::spawn(transport.serve(send,cancel.clone(),|_,_|{}));
        client.heartbeat(&retired_membership.host_token,&HeartbeatRequest{relay_urls:vec![b.clone()],capabilities:heartbeat.capabilities.clone(),since_revision:None}).await.unwrap();
        let mobile_id = DeviceIdentity::generate().unwrap();
        let invitation = client.invite(admin,&invite_request(InviteRole::Device)).await.unwrap();
        client.join_device(&invitation.token,&mobile_id,"mobile".into()).await.unwrap();
        wait_for_grant(&socket,local.epoch(),&mobile_id.public_key().to_string()).await;
        let mobile=PeerEndpoint::bind(&mobile_id,&route_b,true).await.unwrap();
        let mobile_connection=connect(&mobile,live_peer).await;
        tokio::select! {
            stream = incoming.recv() => assert_eq!(stream.unwrap().peer_id.as_str(),live_peer),
            result = agent_call(&local,"sessionCreate",json!({"kind":"room","title":"via B","targetRoot":retired_root,"workspace":{"kind":"directory","path":sandbox.workspace}})) => panic!("B-only Host did not receive the call: {result:?}"),
        }
        cancel.cancel();
        serving.await.unwrap().unwrap();
        client.revoke(admin,mobile_id.public_key().to_string().try_into().unwrap()).await.unwrap();
        mobile_connection.closed().await;
        assert!(mobile_connection.access_revoked());
        let denied=mobile.connect(&parse_peer_id(live_peer).unwrap()).await.unwrap();
        assert!(denied.connect_client().await.is_err());
        mobile.close().await;
        public.shutdown().await.unwrap();
        // When Joined reuses the Server's own relay in PublicRelay, personal pairing must work on that shared transport.
        let shared_route = ready.relay_urls[0].clone();
        Client::update_remote_access(
            &socket,
            local.epoch(),
            RemoteAccessUpdate {
                enabled: true,
                relay_only: false,
                relays: vec![RemoteRelayUpdate {
                    endpoint: shared_route.clone(),
                    ca_der_path: None,
                    auth: RelayAuthUpdate::Keep,
                }],
            },
        )
        .await
        .unwrap();
        for _ in 0..80 {
            let st = Client::remote_access_status(&socket, local.epoch(), None)
                .await
                .unwrap();
            if st.pairing_paths == [PathSource::ServerDefault] {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        let shared_status = Client::remote_access_status(&socket, local.epoch(), None)
            .await
            .unwrap();
        assert_eq!(shared_status.pairing_paths, [PathSource::ServerDefault]);
        let pair_invite = Client::prepare_peer_pairing(
            &socket,
            local.epoch(),
            maka_host_runtime::application::host::PeerPairingOptions {
                host_name: "Joined Shared".into(),
                label: Some("Personal Phone".into()),
                ttl_secs: Some(60),
            },
        )
        .await
        .unwrap();
        assert_eq!(pair_invite.relays, std::slice::from_ref(&shared_route));
        let pair_ticket =
            maka_remote_pairing::SignedPairingTicket::parse_and_verify_uri(&pair_invite.uri, 0)
                .unwrap();
        let personal_id = DeviceIdentity::generate().unwrap();
        let shared_relay = [Relay::new(&shared_route, None, Some("only-on-a".into())).unwrap()];
        let personal_ep = PeerEndpoint::bind(&personal_id, &shared_relay, true)
            .await
            .unwrap();
        let personal_conn = personal_ep.connect_ticket(&pair_ticket).await.unwrap();
        let expected_sas = personal_conn.export_sas().unwrap();
        let mut observed_sas = None;
        for _ in 0..80 {
            let st = Client::remote_access_status(&socket, local.epoch(), None)
                .await
                .unwrap();
            if let Some(notice) = st.sas {
                observed_sas = Some(notice);
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        let notice = observed_sas.expect("shared-relay pairing must publish Host SAS notice");
        assert_eq!(notice.peer_id, personal_id.public_key().to_string());
        assert_eq!(notice.sas, expected_sas);
        personal_conn
            .redeem_pairing(&pair_ticket, Some("Personal Phone".into()))
            .await
            .unwrap();
        let after_redeem = Client::remote_access_status(&socket, local.epoch(), None)
            .await
            .unwrap();
        assert!(
            after_redeem.sas.is_none(),
            "SAS notice must clear after shared-relay pairing redemption"
        );
        personal_ep.close().await;
        Client::update_remote_access(&socket,local.epoch(),update(false)).await.unwrap();

        let local_membership: Value = serde_json::from_slice(
            &tokio::fs::read(sandbox.root.join("maka-server.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(local_membership["peerId"], live_peer);
        assert_eq!(local_membership["serverUrl"], origin.as_str());
        assert!(
            local_membership["serverUrls"]
                .as_array()
                .unwrap()
                .contains(&json!(unreachable))
        );
        let live_token = local_membership["hostToken"].as_str().unwrap();

        let retired_connection = retired_endpoint
            .connect(&parse_peer_id(live_peer).unwrap())
            .await
            .unwrap();
        use maka_agent_api::contract::cross_root::{
            Action, DELIVER, DeliveryRequest, Operation, READ,
        };
        let live_root = local.source().state_domain.clone();
        let mut retired_client = retired_connection.connect_client().await.unwrap();
        let operation = Operation {
            op_id: uuid::Uuid::new_v4(),
            source_root: retired_root.to_string(),
            target_root: live_root.clone(),
            hop_count: 0,
            action: Action::Create {
                manager_session_id: None,
                input: serde_json::from_value(json!({
                    "kind":"room", "title":"Shared with Retired",
                    "workspace":{"kind":"directory","path":sandbox.workspace},
                }))
                .unwrap(),
            },
        };
        let request_digest =
            maka_agent_facts::artifact::content_digest(&serde_json::to_vec(&operation).unwrap());
        let created = agent_call(
            &retired_client,
            DELIVER,
            serde_json::to_value(DeliveryRequest {
                operation,
                request_digest,
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(created["kind"], "created", "{created}");
        let shared_room = created["session"]["id"].as_str().unwrap();
        let read = agent_call(
            &retired_client,
            READ,
            json!({
                "path":format!("maka://root/{live_root}/session/{shared_room}"),
            }),
        )
        .await
        .unwrap();
        assert_eq!(read["kind"], "page", "{read}");

        let before = client.directory(&ordinary.device_token).await.unwrap();
        assert!(
            before
                .hosts
                .iter()
                .any(|host| host.display_name == "Live" && host.online)
        );
        assert!(
            before
                .hosts
                .iter()
                .any(|host| host.root_id == retired_root && host.online)
        );

        let mut revoke = command();
        revoke.args([
            "server",
            "hosts",
            "revoke",
            "--server",
            origin,
            "--token",
            &control.device_token,
            "--cert-sha256",
            &pin,
            "--root-id",
            retired_root.as_str(),
        ]);
        let receipt = output(revoke).await;
        assert_eq!(receipt["revoked"], true);
        let revision = receipt["directoryRevision"].as_u64().unwrap();
        let repeat = client
            .revoke_host(admin, retired_root.clone())
            .await
            .unwrap();
        assert!(!repeat.revoked);
        assert_eq!(repeat.directory_revision, revision);
        let retired_token = &retired_membership.host_token;
        assert!(rejection(client.heartbeat(retired_token, &heartbeat).await).contains("401"));
        assert!(rejection(client.directory(retired_token).await).contains("401"));
        assert!(
            rejection(
                client
                    .notify(
                        retired_token,
                        &Notification {
                            title: "Revoked".into(),
                            message: "Rejected".into()
                        }
                    )
                    .await
            )
            .contains("401")
        );

        let directory = client.directory(&ordinary.device_token).await.unwrap();
        assert_eq!(directory.hosts.len(), 1);
        assert_eq!(directory.hosts[0].peer_id.as_str(), live_peer);
        let [tombstone] = &directory.revoked_hosts[..] else {
            panic!("expected one revoked Host");
        };
        assert_eq!(tombstone.root_id, retired_root);
        assert_eq!(tombstone.peer_id.as_str(), retired_peer);
        assert_eq!(tombstone.revision, revision);
        let update = client
            .heartbeat(
                live_token,
                &HeartbeatRequest {
                    since_revision: Some(before.directory_revision),
                    ..heartbeat
                },
            )
            .await
            .unwrap();
        assert_eq!(update.revoked_hosts, std::slice::from_ref(tombstone));

        timeout(Duration::from_secs(15), retired_connection.closed())
            .await
            .unwrap();
        assert!(retired_connection.access_revoked());
        assert_revoked(&retired_endpoint, live_peer).await;
        assert!(
            retired_client.refresh().await.is_err(),
            "revoked session still accepts requests"
        );
        let denied = agent_call(
            &local,
            "sessionSend",
            json!({
                "rootId":retired_root, "sessionId":"remote-room", "message":"After revocation",
            }),
        )
        .await
        .unwrap_err();
        assert!(
            denied.contains("absent from the enrolled directory"),
            "{denied}"
        );

        let mut remote = device_connection.connect_client().await.unwrap();
        read_logs(&mut remote).await;
        remote.close().await.unwrap();
        assert_eq!(
            Client::status(&socket, Some(local.epoch()))
                .await
                .unwrap()
                .root_id,
            directory.hosts[0].root_id.as_str()
        );

        let revoked = client
            .revoke_host(admin, directory.hosts[0].root_id.clone())
            .await
            .unwrap();
        assert!(revoked.revoked);
        timeout(Duration::from_secs(15), device_connection.closed())
            .await
            .unwrap();
        loop {
            let status = Client::remote_access_status(&socket, local.epoch(), None)
                .await
                .unwrap();
            if status.error.is_some() {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let mut set_after_revoke = command();
        set_after_revoke
            .args([
                "host",
                "relay",
                "set",
                "https://relay.example.com/",
                "--root",
            ])
            .arg(&sandbox.root);
        let set_after_revoke_out = output(set_after_revoke).await;
        assert_eq!(set_after_revoke_out["hostRunning"], true);
        assert_eq!(set_after_revoke_out["appliedLive"], false);
        assert_eq!(set_after_revoke_out["enabled"], true);
        assert_eq!(
            set_after_revoke_out["relays"][0]["endpoint"]["url"],
            "https://relay.example.com/"
        );
        let mut show_after_revoke = command();
        show_after_revoke
            .args(["host", "relay", "show", "--root"])
            .arg(&sandbox.root);
        let show_after_revoke_out = output(show_after_revoke).await;
        assert_eq!(show_after_revoke_out["enabled"], true);
        assert_eq!(
            show_after_revoke_out["relays"][0]["endpoint"]["url"],
            "https://relay.example.com/"
        );
        host.quit(&mut local).await.unwrap();
        assert!(!socket.exists());
        device_endpoint.close().await;
        retired_endpoint.close().await;
        server.shutdown().await.unwrap();
        assert!(fixture.cleanup());
        sandbox.directory.close().unwrap();
        temp.close().unwrap();
    })
    .await
    .expect("hot enrollment or Host revocation timed out");
}

#[tokio::test]
async fn device_revoke_authority_comes_from_the_invite() {
    let temp = tempfile::tempdir().unwrap();
    let (server, ready) = MakaServer::bind(local_options(temp.path())).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let admin = ready.admin_token.unwrap();
    let invite = client
        .invite(&admin, &invite_request(InviteRole::Device))
        .await
        .unwrap();
    let device = DeviceIdentity::generate().unwrap();
    let peer_id = device.public_key().to_string();
    let proof = device.sign_enrollment(format!("device\n{}", invite.token).as_bytes());
    let forged = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap()
        .post(format!("{}api/v1/devices/join", ready.server_url))
        .bearer_auth(&invite.token)
        .json(&json!({"peerId": peer_id, "displayName": "Traveler", "proof": hex::encode(proof), "role": "control"}))
        .send().await.unwrap();
    assert_eq!(forged.status(), reqwest::StatusCode::UNPROCESSABLE_ENTITY);
    let ordinary = client
        .join_device(&invite.token, &device, "Traveler".into())
        .await
        .unwrap();
    let target: maka_remote_transport::maka_server::ServerPeerId = peer_id.try_into().unwrap();
    assert!(rejection(client.revoke(&ordinary.device_token, target.clone()).await).contains("403"));

    let invite = client
        .invite(
            &admin,
            &InviteRequest {
                control: true,
                ..invite_request(InviteRole::Device)
            },
        )
        .await
        .unwrap();
    let controller = DeviceIdentity::generate().unwrap();
    let control = client
        .join_device(&invite.token, &controller, "Owner".into())
        .await
        .unwrap();
    assert!(
        control
            .directory
            .devices
            .iter()
            .any(
                |entry| entry.peer_id.as_str() == controller.public_key().to_string()
                    && matches!(entry.role, ServerDeviceRole::Control)
            )
    );
    assert!(
        client
            .revoke(&control.device_token, target)
            .await
            .unwrap()
            .revoked
    );
    assert!(rejection(client.directory(&ordinary.device_token).await).contains("401"));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn api_releases_slow_bodies_and_bounds_open_connections() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let temp = tempfile::tempdir().unwrap();
    let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
    let trust = TlsTrust::LeafSha256(tls.cert_sha256());
    let limits = MakaServerLimits {
        api_connections: 3.try_into().unwrap(),
        ..Default::default()
    };
    let (server, ready) = MakaServer::bind(MakaServerConfig {
        limits,
        api_https: Some("127.0.0.1:0".parse().unwrap()),
        credentials: Some(tls),
        ..local_options(temp.path())
    })
    .await
    .unwrap();
    let addr = ready.api_http_addr.unwrap();

    let mut short = tokio::net::TcpStream::connect(addr).await.unwrap();
    short
        .write_all(
            b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = String::new();
    timeout(Duration::from_secs(2), short.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");

    let mut slow = tokio::net::TcpStream::connect(addr).await.unwrap();
    slow.write_all(b"POST /api/v1/devices/join HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 32\r\n\r\n{").await.unwrap();
    let mut response = String::new();
    timeout(Duration::from_secs(7), slow.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 408 "), "{response}");
    let mut occupied = Vec::new();
    for _ in 0..limits.api_connections.get() {
        let mut connection = tokio::net::TcpStream::connect(addr).await.unwrap();
        connection
            .write_all(b"GET /api/v1/health HTTP/1.1\r\n")
            .await
            .unwrap();
        occupied.push(connection);
    }
    let mut excess = tokio::net::TcpStream::connect(addr).await.unwrap();
    let closed = timeout(Duration::from_secs(2), excess.read(&mut [0]))
        .await
        .unwrap();
    assert!(matches!(closed, Ok(0)) || closed.is_err());
    let tls_client = MakaServerClient::new(&ready.server_url, trust).unwrap();
    assert!(tls_client.health().await.unwrap().ok);
    drop(occupied);
    let client = MakaServerClient::new(&format!("http://{addr}"), TlsTrust::System).unwrap();
    assert!(client.health().await.unwrap().ok);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn webhook_delivery_does_not_wait_on_a_stalled_or_unavailable_destination() {
    timeout(Duration::from_secs(20), async {
        let temp = tempfile::tempdir().unwrap();
        let mock = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let webhook = format!("http://{}/notify", mock.local_addr().unwrap())
            .parse()
            .unwrap();
        let (sent, received) = oneshot::channel();
        let (acknowledge, acknowledged) = oneshot::channel();
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let (stream, _) = mock.accept().await.unwrap();
            let exchange = std::sync::Mutex::new(Some((sent, acknowledged)));
            let service = service_fn(|request: Request<Incoming>| {
                let (sent, acknowledged) =
                    exchange.lock().unwrap().take().expect("one notification");
                async move {
                    assert_eq!(request.method(), "POST");
                    assert_eq!(request.uri().path(), "/notify");
                    let body = request.into_body().collect().await.unwrap().to_bytes();
                    sent.send(serde_json::from_slice::<Value>(&body).unwrap())
                        .unwrap();
                    acknowledged.await.unwrap();
                    Ok::<_, Infallible>(
                        Response::builder()
                            .status(204)
                            .header("connection", "close")
                            .body(Empty::<Bytes>::new())
                            .unwrap(),
                    )
                }
            });
            http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await
                .unwrap();
        });
        let limits = MakaServerLimits {
            webhook_queue: 2.try_into().unwrap(),
            ..Default::default()
        };
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            limits,
            notify_webhook: Some(webhook),
            ..local_options(temp.path())
        })
        .await
        .unwrap();
        let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
        let token = ready.admin_token.unwrap();
        let invite = client
            .invite(&token, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        let enrolled = client
            .join_host(
                &invite.token,
                &DeviceIdentity::generate().unwrap(),
                "12".repeat(32).try_into().unwrap(),
                "Publisher".into(),
            )
            .await
            .unwrap();
        let notification = Notification {
            title: "Build finished".into(),
            message: "Preview ready".into(),
        };
        assert!(rejection(client.notify(&token, &notification).await).contains("401"));
        timeout(
            Duration::from_secs(1),
            client.notify(&enrolled.host_token, &notification),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            received.await.unwrap(),
            json!({"title": "Build finished", "message": "Preview ready"})
        );
        for _ in 0..limits.webhook_queue.get() {
            client
                .notify(&enrolled.host_token, &notification)
                .await
                .unwrap();
        }
        assert!(
            rejection(client.notify(&enrolled.host_token, &notification).await).contains("503")
        );
        acknowledge.send(()).unwrap();
        tasks.join_next().await.unwrap().unwrap();
        timeout(Duration::from_secs(1), async {
            loop {
                match client.notify(&enrolled.host_token, &notification).await {
                    Ok(()) => break,
                    Err(error) if error.to_string().contains("503") => {
                        sleep(Duration::from_millis(10)).await
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        })
        .await
        .unwrap();
        assert!(client.health().await.unwrap().ok);
        server.shutdown().await.unwrap();
    })
    .await
    .expect("webhook test timed out");
}

#[tokio::test]
async fn server_up_can_enroll_and_serve_a_colocated_host() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    timeout(Duration::from_secs(60), async {
        let sandbox = Sandbox::new().await.unwrap();
        let mut fixture = CandidateFixture::new(sandbox.root.clone());
        let mut child = command_for_in(
            &crate::maka_executable(),
            &sandbox.home,
            &sandbox.workspace,
            sandbox.directory.path(),
        )
        .args([
            "server",
            "up",
            "--http",
            "127.0.0.1:0",
            "--with-host",
            "--root",
        ])
        .arg(&sandbox.root)
        .arg("--state-dir")
        .arg(sandbox.directory.path().join("server"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let host: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_ne!(ready["apiHttpAddr"], ready["relayHttpAddr"]);
        let origin = ready["serverUrl"].as_str().unwrap();
        let admin = ready["adminToken"].as_str().unwrap();
        let api = MakaServerClient::new(origin, TlsTrust::System).unwrap();
        let directory = api.directory(admin).await.unwrap();
        assert_eq!(directory.hosts.len(), 1);
        assert_eq!(
            Some(directory.hosts[0].root_id.as_str()),
            host["rootId"].as_str()
        );
        assert_eq!(
            Some(directory.hosts[0].peer_id.as_str()),
            host["peerId"].as_str()
        );
        let epoch = serde_json::from_value(host["hostEpoch"].clone()).unwrap();
        let socket = std::path::Path::new(host["socketPath"].as_str().unwrap());
        let mut client = Client::connect(socket, Some(epoch)).await.unwrap();
        read_logs(&mut client).await;
        client.close().await.unwrap();
        stop(child).await;
        assert!(fixture.cleanup());
    })
    .await
    .expect("co-located Host test timed out");
}

#[tokio::test]
async fn live_host_join_shares_the_same_cli_relay() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    timeout(Duration::from_secs(60), async {
        let sandbox = Sandbox::new().await.unwrap();
        let mut fixture = CandidateFixture::new(sandbox.root.clone());
        let temp = tempfile::tempdir().unwrap();
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let pin = tls.cert_sha256();
        let addr = "127.0.0.1:0".parse().unwrap();
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            relay_http: None,
            relay_https: Some(addr),
            api_http: None,
            api_https: Some(addr),
            credentials: Some(tls),
            publish_pin: true,
            ..local_options(temp.path())
        })
        .await
        .unwrap();
        let origin = &ready.server_url;
        let relay_url = &ready.relay_urls[0].url;
        let admin = ready.admin_token.as_deref().unwrap();
        let client = MakaServerClient::new(origin, TlsTrust::LeafSha256(pin)).unwrap();
        let pin_hex = hex::encode(pin);
        let executable = crate::maka_executable();
        let command = || {
            command_for_in(
                &executable,
                &sandbox.home,
                &sandbox.workspace,
                sandbox.directory.path(),
            )
        };

        let mut serve = command();
        serve
            .args(["host", "serve", "--root"])
            .arg(&sandbox.root)
            .args([
                "--relay",
                relay_url,
                "--relay-cert-sha256",
                &pin_hex,
                "--relay-only",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        let mut child = serve.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let started: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(started["socketPath"].is_string(), "{started}");

        let invite = client
            .invite(admin, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        let mut join = command();
        join.args([
            "host",
            "join",
            origin,
            "--token",
            &invite.token,
            "--cert-sha256",
            &pin_hex,
            "--root",
        ])
        .arg(&sandbox.root);
        let joined = output(join).await;
        let socket = Path::new(started["socketPath"].as_str().unwrap());
        let epoch = started["hostEpoch"].as_str().unwrap().parse().unwrap();
        loop {
            let status = Client::remote_access_status(socket, epoch, None)
                .await
                .unwrap();
            if status.server_devices.is_some() && !status.connected_relays.is_empty() {
                assert_eq!(status.connected_relays, [relay_url.as_str()]);
                assert!(status.cli_overrides.relays);
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            client.directory(admin).await.unwrap().hosts[0]
                .peer_id
                .as_str(),
            joined["peerId"]
        );
        stop(child).await;
        server.shutdown().await.unwrap();
        assert!(fixture.cleanup());
        sandbox.directory.close().unwrap();
        temp.close().unwrap();
    })
    .await
    .expect("live join with --relay timed out");
}

#[tokio::test]
async fn co_located_local_peer_supports_bidirectional_cross_root_without_server() {
    timeout(Duration::from_secs(90), async {
        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let executable = crate::maka_executable();
        let command_a = || command_for_in(&executable, &a.home, &a.workspace, a.directory.path());
        let command_b = || command_for_in(&executable, &b.home, &b.workspace, b.directory.path());

        let mut first = Host::spawn_command(command_a(), &a.root).unwrap();
        let mut second = Host::spawn_command(command_b(), &b.root).unwrap();
        let (local_a, local_b) = tokio::join!(first.ready(), second.ready());
        let (mut local_a, socket_a) = local_a.unwrap();
        let (mut local_b, socket_b) = local_b.unwrap();

        let root_a = local_a.source().state_domain.clone();
        let root_b = local_b.source().state_domain.clone();

        // Bind both Hosts as co-located peers over local IPC without any Maka Server or pairing.
        let ipc_a = maka_host_runtime::ipc::connect(&socket_a).await.unwrap();
        let ipc_b = maka_host_runtime::ipc::connect(&socket_b).await.unwrap();
        let (peer_a, peer_b) = tokio::try_join!(
            Client::attach_local_peer(
                ipc_a,
                Some(local_a.epoch()),
                root_b.clone(),
                "Ubuntu".into(),
                true,
            ),
            Client::attach_local_peer(
                ipc_b,
                Some(local_b.epoch()),
                root_a.clone(),
                "Windows".into(),
                false,
            ),
        )
        .unwrap();
        let hold_b_to_a = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b_reply_held = std::sync::Arc::new(tokio::sync::Notify::new());
        let hold_flag = hold_b_to_a.clone();
        let held_notify = b_reply_held.clone();
        let pump = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut a_rd, mut a_wr) = tokio::io::split(peer_a);
            let (mut b_rd, mut b_wr) = tokio::io::split(peer_b);
            let a_to_b = async {
                let mut buf = [0u8; 8192];
                while let Ok(n) = a_rd.read(&mut buf).await {
                    if n == 0 || b_wr.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            };
            let b_to_a = async {
                let mut buf = [0u8; 8192];
                while let Ok(n) = b_rd.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if hold_flag.load(std::sync::atomic::Ordering::Acquire) {
                        held_notify.notify_one();
                        std::future::pending::<()>().await;
                    }
                    if a_wr.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            };
            tokio::select! {
                _ = a_to_b => {}
                _ = b_to_a => {}
            }
        });

        // Both sides immediately discover each other via SessionList peers.
        let list_a = agent_call(&local_a, "sessionList", json!({}))
            .await
            .unwrap();
        assert!(
            list_a["peers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["rootId"] == root_b && p["name"] == "Ubuntu" && p["online"] == true),
            "{list_a}"
        );
        let list_b = agent_call(&local_b, "sessionList", json!({}))
            .await
            .unwrap();
        assert!(
            list_b["peers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["rootId"] == root_a && p["name"] == "Windows" && p["online"] == true),
            "{list_b}"
        );

        // Windows -> WSL: create, send, list, and read across the co-located peer link.
        let created_on_b = agent_call(
            &local_a,
            "sessionCreate",
            json!({
                "title": "WSL Room from Windows",
                "kind": "room",
                "targetRoot": root_b,
                "workspace": { "kind": "directory", "path": b.workspace },
            }),
        )
        .await
        .unwrap();
        assert_eq!(created_on_b["kind"], "created", "{created_on_b}");
        let session_b = created_on_b["session"]["id"].as_str().unwrap();
        let sent_to_b = agent_call(
            &local_a,
            "sessionSend",
            json!({
                "rootId": root_b,
                "sessionId": session_b,
                "message": "Hello WSL from Windows",
            }),
        )
        .await
        .unwrap();
        assert_eq!(sent_to_b["kind"], "posted", "{sent_to_b}");

        let remote_list = agent_call(
            &local_a,
            "sessionList",
            json!({ "rootId": root_b, "kind": "room" }),
        )
        .await
        .unwrap();
        assert!(
            remote_list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == session_b),
            "{remote_list}"
        );

        // WSL -> Windows (reverse direction): create and send back to Windows Host.
        let created_on_a = agent_call(
            &local_b,
            "sessionCreate",
            json!({
                "title": "Windows Room from WSL",
                "kind": "room",
                "targetRoot": root_a,
                "workspace": { "kind": "directory", "path": a.workspace },
            }),
        )
        .await
        .unwrap();
        assert_eq!(created_on_a["kind"], "created", "{created_on_a}");
        let session_a = created_on_a["session"]["id"].as_str().unwrap();
        let sent_to_a = agent_call(
            &local_b,
            "sessionSend",
            json!({
                "rootId": root_a,
                "sessionId": session_a,
                "message": "Hello Windows from WSL",
            }),
        )
        .await
        .unwrap();
        assert_eq!(sent_to_a["kind"], "posted", "{sent_to_a}");

        let history_a = agent_call(
            &local_a,
            "history",
            json!({ "sessionId": session_a, "position": { "kind": "tail" } }),
        )
        .await
        .unwrap();
        assert!(
            history_a["page"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == sent_to_a["messageId"]
                    && m["content"]["text"] == "Hello Windows from WSL"),
            "{history_a}"
        );

        // Hold generation 1's B->A reply path so an outbound call from A is proven in-flight
        // and stalled waiting on generation 1's yamux reader before replacing the link.
        let pump2 = {
            hold_b_to_a.store(true, std::sync::atomic::Ordering::Release);
            let stalled_call = agent_call(
                &local_a,
                "sessionList",
                json!({ "rootId": root_b, "kind": "room" }),
            );
            tokio::pin!(stalled_call);

            // Drive stalled_call until B's response bytes actually hit the held bridge.
            let held_wait = b_reply_held.notified();
            tokio::pin!(held_wait);
            let mut early_result = None;
            tokio::select! {
                res = &mut stalled_call => { early_result = Some(res); }
                _ = &mut held_wait => {}
            }
            assert!(
                early_result.is_none(),
                "stalled call must still be waiting while B->A is held"
            );

            // Replace generation 1 with generation 2 while the first link is still held open;
            // dropping active generation 1 mux must wake stalled_call promptly, and generation 2
            // must immediately serve new cross-root calls.
            let ipc_a2 = maka_host_runtime::ipc::connect(&socket_a).await.unwrap();
            let ipc_b2 = maka_host_runtime::ipc::connect(&socket_b).await.unwrap();
            let (mut peer_a2, mut peer_b2) = tokio::try_join!(
                Client::attach_local_peer(
                    ipc_a2,
                    Some(local_a.epoch()),
                    root_b.clone(),
                    "Ubuntu".into(),
                    true,
                ),
                Client::attach_local_peer(
                    ipc_b2,
                    Some(local_b.epoch()),
                    root_a.clone(),
                    "Windows".into(),
                    false,
                ),
            )
            .unwrap();
            let pump2 = tokio::spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut peer_a2, &mut peer_b2).await;
            });

            let stalled_outcome = timeout(Duration::from_secs(5), &mut stalled_call)
                .await
                .expect("replacing live peer link must promptly wake stalled generation-1 reader");
            assert!(
                stalled_outcome.is_err(),
                "stalled generation-1 call should fail after link replacement: {stalled_outcome:?}"
            );
            pump2
        };

        let replaced_list = agent_call(
            &local_a,
            "sessionList",
            json!({ "rootId": root_b, "kind": "room" }),
        )
        .await
        .unwrap();
        assert!(
            replaced_list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == session_b),
            "{replaced_list}"
        );
        inline_mention_protects_remote_agent(
            &local_a,
            &a.workspace,
            session_a,
            &local_b,
            session_b,
        )
        .await;
        pump.abort();
        let _ = pump.await;
        pump2.abort();
        let _ = pump2.await;
        timeout(Duration::from_secs(10), async {
            loop {
                let peers_a = agent_call(&local_a, "sessionList", json!({}))
                    .await
                    .unwrap();
                let peers_b = agent_call(&local_b, "sessionList", json!({}))
                    .await
                    .unwrap();
                let a_empty = peers_a["peers"].as_array().is_none_or(|a| a.is_empty());
                let b_empty = peers_b["peers"].as_array().is_none_or(|b| b.is_empty());
                if a_empty && b_empty {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("co-located peers should clear promptly after bridge disconnect");

        first.quit(&mut local_a).await.unwrap();
        second.quit(&mut local_b).await.unwrap();
        a.directory.close().unwrap();
        b.directory.close().unwrap();
    })
    .await
    .expect("co-located local peer test timed out");
}

async fn inline_mention_protects_remote_agent(
    a: &Client,
    workspace: &Path,
    home: &str,
    b: &Client,
    room: &str,
) {
    use maka_mock_ai::{ControlPlaneConfig, MockAiBuilder, ModelEntry, TurnPlan};
    let delivered = std::sync::Arc::new(tokio::sync::Notify::new());
    let wake = delivered.clone();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request, _| {
            if request
                .messages
                .iter()
                .any(|m| m.text.contains("check this draft"))
            {
                wake.notify_one();
            }
            TurnPlan::text("Reviewed")
        })
        .start()
        .await
        .unwrap();
    let connection = crate::baka_watch::save_connection(a, &server.base_url()).await;
    let created = agent_call(
        a,
        "create",
        json!({
            "title":"Reviewer","labels":[],
            "workspace":{"kind":"directory","path":workspace},
            "backend":{"kind":"model","connectionId":connection,"modelId":"gpt-4.1"},
            "homeRoom":{"kind":"local","roomSessionId":home}
        }),
    )
    .await
    .unwrap();
    let id = created["session"]["id"].as_str().unwrap();
    let manage = async |action: Value| {
        agent_call(a, "roomManage", json!({"sessionId":home, "action":action}))
            .await
            .unwrap()
    };
    manage(json!({"kind":"add_members","memberSessionIds":[id]})).await;
    let preview = async || manage(json!({"kind":"preview_removal"})).await;
    let before = preview().await;
    assert_eq!(before["exclusiveSessionIds"], json!([id]));
    let root = &a.source().state_domain;
    let post = agent_call(
        b,
        "send",
        json!({
            "sessionId":room,
            "message":format!("[@Reviewer](maka://root/{root}/session/{id}) check this draft")
        }),
    )
    .await
    .unwrap();
    assert_eq!(post["deliveries"][0]["kind"], "remote_pending", "{post}");
    let state = agent_call(b, "roomState", json!({"sessionId":room}))
        .await
        .unwrap();
    assert!(
        state["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["rootId"] == *root && m["sessionId"] == id),
        "{state}"
    );
    timeout(Duration::from_secs(15), delivered.notified())
        .await
        .expect("remote Agent wake");
    assert_eq!(preview().await["exclusiveSessionIds"], json!([]));
    let current = agent_call(a, "observe", json!({"sessionId":home}))
        .await
        .unwrap();
    let removed = agent_call(
        a,
        "changeSession",
        json!({
            "sessionId":home,"expectedRevision":current["session"]["revision"],
            "action":"remove","confirmedMemberIds":before["exclusiveSessionIds"]
        }),
    )
    .await
    .unwrap();
    assert_eq!(removed["kind"], "removed", "{removed}");
    let survivor = agent_call(a, "observe", json!({"sessionId":id}))
        .await
        .unwrap();
    assert_eq!(survivor["session"]["archived"], false);
    assert!(survivor["session"]["homeRoom"].is_null());
    server.shutdown().await;
}

async fn watch_models(client: &Client, query: &str) -> LocalCall {
    use maka_host_runtime::application::transport::Reply;
    let mut watch = client
        .call(
            "agent",
            "watchModels".into(),
            json!({ "query": query }),
            Default::default(),
        )
        .await
        .unwrap();
    watch.start().await.unwrap();
    let reply = watch.receive().await.unwrap();
    assert!(
        matches!(reply, Reply::Subscribed),
        "unexpected watchModels reply: {reply:?}"
    );
    watch
}

async fn models_when(watch: &mut LocalCall, matches: impl Fn(&[Value]) -> bool) -> Value {
    use maka_host_runtime::application::transport::Reply;
    loop {
        let reply = watch.pull().await.unwrap();
        let Reply::Item { value } = reply else {
            panic!("watchModels ended unexpectedly: {reply:?}");
        };
        assert_eq!(value["kind"], "ready", "{value}");
        if value["refreshing"] == false && matches(value["choices"].as_array().unwrap()) {
            return value;
        }
    }
}

async fn revoke_sharing(client: &Client, value: Value) {
    let prefs = plugin_call(client, "settings", "assistantPreferences", json!({}))
        .await
        .unwrap();
    plugin_call(
        client,
        "settings",
        "updateAssistantPreferences",
        json!({
            "expectedRevision": prefs["revision"].as_u64().unwrap(),
            "mutation": { "kind": "remote_model_sharing", "value": value }
        }),
    )
    .await
    .unwrap();
}

async fn assert_model_revoked(client: &Client, watch: &mut LocalCall, choice: &Value) {
    models_when(watch, |choices| {
        !choices
            .iter()
            .any(|c| c["hostRootId"] == choice["hostRootId"])
    })
    .await;
    watch.close().await.unwrap();
    let model = agent_call(client, "model", json!({"backend": choice["selection"]}))
        .await
        .unwrap();
    assert_eq!(model["kind"], "unavailable", "{model}");
    assert_ne!(model["temporary"], true, "{model}");
}

#[tokio::test]
async fn remote_native_model_serves_local_workspace_tools() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    timeout(Duration::from_secs(120), async {
        // 1. Start a mock OpenAI Chat Completions SSE server representing Host B's model endpoint.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}/v1");
        let observed_auths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let auths_clone = observed_auths.clone();
        let mock_server = tokio::spawn(async move {
            let mut turn = 0usize;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&raw[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                                if k.eq_ignore_ascii_case("authorization") {
                                    auths_clone.lock().unwrap().push(v.trim().to_owned());
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_len
                    {
                        break;
                    }
                }
                turn += 1;
                let sse = if turn == 1 {
                    let args = serde_json::to_string(&json!({
                        "code": "await tools.Write({ path: 'from_remote_model.txt', content: 'written-on-host-a' }); text('wrote-ok');"
                    })).unwrap();
                    let chunk1 = json!({
                        "id": "chatcmpl-1",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "call_remote_1",
                                    "type": "function",
                                    "function": { "name": "exec", "arguments": args }
                                }]
                            },
                            "finish_reason": null
                        }]
                    });
                    let chunk2 = json!({
                        "id": "chatcmpl-1",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": {},
                            "finish_reason": "tool_calls"
                        }],
                        "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 }
                    });
                    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
                } else {
                    let chunk1 = json!({
                        "id": "chatcmpl-2",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": { "role": "assistant", "content": "Done via Host B!" },
                            "finish_reason": null
                        }]
                    });
                    let chunk2 = json!({
                        "id": "chatcmpl-2",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": {},
                            "finish_reason": "stop"
                        }],
                        "usage": { "prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25 }
                    });
                    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let executable = crate::maka_executable();

        // 2. Initialize Host B with the private API key and mock model endpoint. Host A has NONE.
        let settings_b = serde_json::to_vec(&json!({
            "connections": [{
                "slug": "host-b-local",
                "name": "Host B Local Gateway",
                "provider": "openai-compatible",
                "configuration": { "baseUrl": base_url },
                "apiKey": "sk-host-b-secret-only",
                "enabled": true,
                "enabledModelIds": ["host-b-model"],
                "models": [{ "id": "host-b-model" }],
                "modelsFetchedAt": 1_700_000_000
            }]
        })).unwrap();
        let mut init_b = std::process::Command::new(&executable);
        init_b
            .args(["host", "init", "--root"])
            .arg(&b.root)
            .arg("--settings-stdin")
            .env("HOME", &b.home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = init_b.spawn().unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), &settings_b).unwrap();
        drop(child.stdin.take());
        let init_out = child.wait_with_output().unwrap();
        assert!(init_out.status.success(), "init_b failed: {}", String::from_utf8_lossy(&init_out.stderr));

        let command_a = || command_for_in(&executable, &a.home, &a.workspace, a.directory.path());
        let command_b = || command_for_in(&executable, &b.home, &b.workspace, b.directory.path());
        let mut first = Host::spawn_command(command_a(), &a.root).unwrap();
        let mut second = Host::spawn_command(command_b(), &b.root).unwrap();
        let (local_a, local_b) = tokio::join!(first.ready(), second.ready());
        let (mut local_a, socket_a) = local_a.unwrap();
        let (mut local_b, socket_b) = local_b.unwrap();
        let root_a = local_a.source().state_domain.clone();
        let root_b = local_b.source().state_domain.clone();

        // 3. Connect Host A and Host B via co-located peer link (allow_co_located defaults to true).
        let ipc_a = maka_host_runtime::ipc::connect(&socket_a).await.unwrap();
        let ipc_b = maka_host_runtime::ipc::connect(&socket_b).await.unwrap();
        let (mut peer_a, mut peer_b) = tokio::try_join!(
            Client::attach_local_peer(ipc_a, Some(local_a.epoch()), root_b.clone(), "Host B".into(), true),
            Client::attach_local_peer(ipc_b, Some(local_b.epoch()), root_a.clone(), "Host A".into(), false),
        ).unwrap();
        let pump = tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut peer_a, &mut peer_b).await;
        });

        // 4. Host A discovers Host B's model without any local connection or secret.
        let mut watch = watch_models(&local_a, "").await;
        let models_a = models_when(&mut watch, |_| true).await;
        let remote_choice = models_a["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["hostRootId"] == root_b && c["selection"]["modelId"] == "host-b-model")
            .cloned()
            .unwrap_or_else(|| panic!("expected Host B model in Host A catalog: {models_a}"));
        assert_eq!(remote_choice["hostName"], "Host B");
        assert!(!models_a.to_string().contains("sk-host-b-secret-only"));

        // 5. Create session on Host A's workspace, bound to Host B's model, and run a turn with a tool call!
        let created = agent_call(&local_a, "create", json!({
            "title": "Remote Model Local Work",
            "kind": "agent",
            "labels": [],
            "workspace": { "kind": "directory", "path": a.workspace },
            "backend": remote_choice["selection"]
        })).await.unwrap();
        assert_eq!(created["kind"], "created", "{created}");
        let session_id = created["session"]["id"].as_str().unwrap().to_owned();
        let sent = agent_call(&local_a, "send", json!({
            "sessionId": session_id,
            "message": "Write a file on Host A"
        })).await.unwrap();
        assert_eq!(sent["kind"], "queued", "{sent}");

        // 6. Wait for the turn to settle on Host A and verify workspace file + Host B auth!
        let mut last_hist = Value::Null;
        let waited = timeout(Duration::from_secs(15), async {
            loop {
                let hist = agent_call(&local_a, "history", json!({
                    "sessionId": session_id,
                    "position": { "kind": "tail" }
                })).await.unwrap();
                let text_blob = hist.to_string();
                last_hist = hist;
                if text_blob.contains("Done via Host B!") {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        }).await;
        assert!(
            waited.is_ok(),
            "remote model turn timed out; auths={:?}; last_hist={}",
            observed_auths.lock().unwrap(),
            last_hist
        );

        // File was written on Host A's workspace, NOT Host B's!
        let written_a = std::fs::read_to_string(a.workspace.join("from_remote_model.txt"))
            .expect("tool should write file on Host A workspace");
        assert_eq!(written_a, "written-on-host-a");
        assert!(!b.workspace.join("from_remote_model.txt").exists());

        // Host B initiated BOTH LLM HTTP requests with Host B's secret key!
        let auths = observed_auths.lock().unwrap().clone();
        assert!(auths.len() >= 2, "expected at least 2 LLM turns on Host B, got {auths:?}");
        assert!(auths.iter().all(|h| h == "Bearer sk-host-b-secret-only"), "{auths:?}");

        revoke_sharing(&local_b, json!({
            "enabled": false, "allowCoLocated": false, "shareExternalAgents": true
        })).await;
        assert_model_revoked(&local_a, &mut watch, &remote_choice).await;
        let models_after = agent_call(&local_a, "models", json!({ "kind": "start", "query": "" })).await.unwrap();
        assert!(
            !models_after["choices"].as_array().unwrap().iter().any(|c| c["hostRootId"] == root_b),
            "Host B models should be hidden when sharing is disabled: {models_after}"
        );

        pump.abort();
        mock_server.abort();
        first.quit(&mut local_a).await.unwrap();
        second.quit(&mut local_b).await.unwrap();
        a.directory.close().unwrap();
        b.directory.close().unwrap();
    })
    .await
    .expect("remote native model E2E test timed out");
}

#[tokio::test]
async fn agent_role_uses_remote_shared_model_and_reacts_to_revocation() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    timeout(Duration::from_secs(120), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}/v1");
        let mock_server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&raw[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_len
                    {
                        break;
                    }
                }
                let chunk1 = json!({
                    "id": "chatcmpl-role-1",
                    "object": "chat.completion.chunk",
                    "choices": [{
                        "index": 0,
                        "delta": { "role": "assistant", "content": "Role reply from Host B!" },
                        "finish_reason": null
                    }]
                });
                let chunk2 = json!({
                    "id": "chatcmpl-role-1",
                    "object": "chat.completion.chunk",
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": "stop"
                    }],
                    "usage": { "prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18 }
                });
                let sse = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let executable = crate::maka_executable();

        let settings_b = serde_json::to_vec(&json!({
            "connections": [{
                "slug": "host-b-local",
                "name": "Host B Gateway",
                "provider": "openai-compatible",
                "configuration": { "baseUrl": base_url },
                "apiKey": "sk-host-b-role-secret",
                "enabled": true,
                "enabledModelIds": ["host-b-role-model"],
                "models": [{ "id": "host-b-role-model" }],
                "modelsFetchedAt": 1_700_000_000
            }]
        }))
        .unwrap();
        let mut init_b = std::process::Command::new(&executable);
        init_b
            .args(["host", "init", "--root"])
            .arg(&b.root)
            .arg("--settings-stdin")
            .env("HOME", &b.home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = init_b.spawn().unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), &settings_b).unwrap();
        drop(child.stdin.take());
        let init_out = child.wait_with_output().unwrap();
        assert!(init_out.status.success(), "init_b failed: {}", String::from_utf8_lossy(&init_out.stderr));

        let command_a = || command_for_in(&executable, &a.home, &a.workspace, a.directory.path());
        let command_b = || command_for_in(&executable, &b.home, &b.workspace, b.directory.path());
        let mut first = Host::spawn_command(command_a(), &a.root).unwrap();
        let mut second = Host::spawn_command(command_b(), &b.root).unwrap();
        let (local_a, local_b) = tokio::join!(first.ready(), second.ready());
        let (mut local_a, socket_a) = local_a.unwrap();
        let (mut local_b, socket_b) = local_b.unwrap();
        let root_a = local_a.source().state_domain.clone();
        let root_b = local_b.source().state_domain.clone();

        let ipc_a = maka_host_runtime::ipc::connect(&socket_a).await.unwrap();
        let ipc_b = maka_host_runtime::ipc::connect(&socket_b).await.unwrap();
        let (mut peer_a, mut peer_b) = tokio::try_join!(
            Client::attach_local_peer(ipc_a, Some(local_a.epoch()), root_b.clone(), "Host B".into(), true),
            Client::attach_local_peer(ipc_b, Some(local_b.epoch()), root_a.clone(), "Host A".into(), false),
        )
        .unwrap();
        let pump = tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut peer_a, &mut peer_b).await;
        });

        // Fetch Host B's own connection ID directly so Host A's remote catalog starts COLD
        // (no prior watchModels warmup) when saveRole runs.
        let models_b = agent_call(&local_b, "models", json!({ "kind": "start", "query": "" }))
            .await
            .unwrap();
        let remote_conn_id = models_b["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["selection"]["modelId"] == "host-b-role-model")
            .and_then(|c| c["selection"]["connectionId"].as_str())
            .expect("Host B local model choice")
            .to_owned();

        // 1) Cold-cache save on Host A (without pre-warming watchModels) must wait for
        //    Host B's catalog and succeed.
        let saved = agent_call(&local_a, "saveRole", json!({
            "slug": "remote-worker",
            "location": "user:maka",
            "name": "Remote Worker",
            "description": "Runs on Host B shared model",
            "instruction": "Reply concisely.",
            "backend": {
                "kind": "model",
                "hostRootId": root_b,
                "connection": remote_conn_id,
                "modelId": "host-b-role-model"
            },
            "permissions": "inherit",
            "workspaceMode": "same",
            "skills": [],
            "enabled": true
        }))
        .await
        .unwrap();
        let mut model_watch = watch_models(&local_a, "").await;
        let models_a = models_when(&mut model_watch, |choices| {
            choices
                .iter()
                .any(|c| c["hostRootId"] == root_b && c["selection"]["modelId"] == "host-b-role-model")
        })
        .await;
        let remote_choice = models_a["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["hostRootId"] == root_b && c["selection"]["modelId"] == "host-b-role-model")
            .cloned()
            .unwrap();

        // 2) Shared project role edited on Host B (self-targeting hostRootId == root_b)
        //    must preserve host_root_id and connection ID so Host A keeps resolving it.
        let shared_project = tempfile::tempdir().unwrap();
        let saved_proj = agent_call(&local_a, "saveRole", json!({
            "slug": "shared-proj",
            "location": "project:maka",
            "workspace": { "kind": "directory", "path": shared_project.path() },
            "name": "Shared Project Role",
            "description": "Created on Host A",
            "instruction": "Shared instructions.",
            "backend": {
                "kind": "model",
                "hostRootId": root_b,
                "connection": remote_conn_id,
                "modelId": "host-b-role-model"
            },
            "permissions": "inherit",
            "workspaceMode": "same",
            "skills": [],
            "enabled": true
        }))
        .await
        .unwrap();
        assert_eq!(saved_proj["kind"], "saved", "{saved_proj}");
        let proj_on_b = agent_call(&local_b, "role", json!({
            "slug": "shared-proj",
            "location": "project:maka",
            "workspace": { "kind": "directory", "path": shared_project.path() }
        }))
        .await
        .unwrap();
        assert_eq!(proj_on_b["summary"]["availability"]["kind"], "available", "{proj_on_b}");
        assert_eq!(proj_on_b["summary"]["backend"]["hostRootId"], root_b, "{proj_on_b}");
        assert_eq!(proj_on_b["summary"]["backendDisplay"]["backend"]["hostRootId"], Value::Null, "{proj_on_b}");
        let edited_on_b = agent_call(&local_b, "saveRole", json!({
            "slug": "shared-proj",
            "location": "project:maka",
            "workspace": { "kind": "directory", "path": shared_project.path() },
            "expectedDigest": proj_on_b["digest"],
            "name": "Shared Project Role",
            "description": "Edited on Host B",
            "instruction": "Shared instructions.",
            "backend": proj_on_b["summary"]["backend"],
            "permissions": "inherit",
            "workspaceMode": "same",
            "skills": [],
            "enabled": true
        }))
        .await
        .unwrap();
        assert_eq!(edited_on_b["kind"], "saved", "{edited_on_b}");
        assert_eq!(edited_on_b["role"]["summary"]["backend"]["hostRootId"], root_b, "{edited_on_b}");
        assert_eq!(edited_on_b["role"]["summary"]["backend"]["connection"], remote_conn_id, "{edited_on_b}");
        let reread_on_a = agent_call(&local_a, "role", json!({
            "slug": "shared-proj",
            "location": "project:maka",
            "workspace": { "kind": "directory", "path": shared_project.path() }
        }))
        .await
        .unwrap();
        assert_eq!(reread_on_a["summary"]["availability"]["kind"], "available", "{reread_on_a}");
        assert_eq!(reread_on_a["summary"]["description"], "Edited on Host B", "{reread_on_a}");
        assert_eq!(reread_on_a["summary"]["backendDisplay"]["hostName"], "Host B", "{reread_on_a}");
        assert_eq!(saved["kind"], "saved", "{saved}");
        let summary = &saved["role"]["summary"];
        assert_eq!(summary["availability"]["kind"], "available", "{summary}");
        assert_eq!(summary["backendDisplay"]["hostName"], "Host B", "{summary}");
        assert_eq!(summary["backendDisplay"]["sourceName"], "Host B Gateway", "{summary}");
        assert_eq!(summary["backendDisplay"]["backend"]["hostRootId"], root_b, "{summary}");

        // Watch roles and verify initial view contains the available remote role.
        let mut role_watch = local_a
            .call("agent", "watchRoles".into(), json!({}), Default::default())
            .await
            .unwrap();
        role_watch.start().await.unwrap();
        assert!(matches!(
            role_watch.receive().await.unwrap(),
            maka_host_runtime::application::transport::Reply::Subscribed
        ));
        let maka_host_runtime::application::transport::Reply::Item {
            value: initial_roles,
        } = role_watch.pull().await.unwrap()
        else {
            panic!("watchRoles ended unexpectedly");
        };
        let watched = initial_roles["roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["slug"] == "remote-worker")
            .unwrap();
        assert_eq!(watched["availability"]["kind"], "available", "{watched}");
        assert_eq!(watched["backendDisplay"]["hostName"], "Host B", "{watched}");

        // Create a session using ONLY the role (no explicit backend) and execute a turn via Host B.
        let created = agent_call(&local_a, "create", json!({
            "title": "Role Remote Model Session",
            "kind": "agent",
            "labels": [],
            "workspace": { "kind": "directory", "path": a.workspace },
            "role": "remote-worker"
        }))
        .await
        .unwrap();
        assert_eq!(created["kind"], "created", "{created}");
        let session_id = created["session"]["id"].as_str().unwrap().to_owned();
        let sent = agent_call(&local_a, "send", json!({
            "sessionId": session_id,
            "message": "Say hi"
        }))
        .await
        .unwrap();
        assert_eq!(sent["kind"], "queued", "{sent}");

        let waited = timeout(Duration::from_secs(15), async {
            loop {
                let hist = agent_call(&local_a, "history", json!({
                    "sessionId": session_id,
                    "position": { "kind": "tail" }
                }))
                .await
                .unwrap();
                if hist.to_string().contains("Role reply from Host B!") {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(waited.is_ok(), "role turn on remote shared model timed out");

        // Revoke sharing on Host B: watchRoles must live-flip remote-worker to backendUnavailable.
        revoke_sharing(&local_b, json!({
            "enabled": false, "allowCoLocated": false, "shareExternalAgents": true
        }))
        .await;
        assert_model_revoked(&local_a, &mut model_watch, &remote_choice).await;

        timeout(Duration::from_secs(10), async {
            loop {
                let maka_host_runtime::application::transport::Reply::Item { value: view } =
                    role_watch.pull().await.unwrap()
                else {
                    panic!("watchRoles closed before revocation update");
                };
                if let Some(role) = view["roles"]
                    .as_array()
                    .and_then(|arr| arr.iter().find(|r| r["slug"] == "remote-worker"))
                    && role["availability"]["kind"] == "backendUnavailable"
                {
                    assert_eq!(role["backendDisplay"]["hostName"], "Host B", "{role}");
                    break;
                }
            }
        })
        .await
        .expect("watchRoles did not report backendUnavailable after sharing revocation");
        role_watch.close().await.unwrap();

        let rejected = agent_call(&local_a, "create", json!({
            "title": "Should Fail After Revocation",
            "kind": "agent",
            "labels": [],
            "workspace": { "kind": "directory", "path": a.workspace },
            "role": "remote-worker"
        }))
        .await
        .unwrap();
        assert_eq!(rejected["kind"], "rejected", "{rejected}");
        assert_eq!(rejected["reason"], "role_backend_unavailable", "{rejected}");

        pump.abort();
        mock_server.abort();
        first.quit(&mut local_a).await.unwrap();
        second.quit(&mut local_b).await.unwrap();
        a.directory.close().unwrap();
        b.directory.close().unwrap();
    })
    .await
    .expect("remote role E2E test timed out");
}

#[tokio::test]
async fn remote_external_agent_uses_local_maka_mcp_server() {
    timeout(Duration::from_secs(90), async {
        let node = String::from_utf8(
            std::process::Command::new("which")
                .arg("node")
                .output()
                .expect("which node")
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        assert!(!node.is_empty(), "node binary required for mock ACP test");

        let a = Sandbox::new().await.unwrap();
        let b = Sandbox::new().await.unwrap();
        let executable = crate::maka_executable();

        // Mock custom ACP agent installed ONLY on Host B.
        // On session/new it captures the HTTP MCP server URL + Bearer token passed by Host B;
        // on session/prompt it calls Maka's HTTP MCP tools/call(exec -> Write) which must reverse-proxy
        // back to Host A and write into Host A's workspace.
        let acp_script = b.home.join("remote-acp-mock.cjs");
        std::fs::write(
            &acp_script,
            r#"
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const keepAlive = setInterval(() => {}, 60000);
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
let mcpUrl = null;
let mcpAuth = null;
let sessionCwd = null;

async function mcpPost(url, auth, sessionId, body) {
  const headers = {
    'Content-Type': 'application/json',
    'Accept': 'application/json, text/event-stream',
  };
  if (auth) headers['Authorization'] = auth;
  if (sessionId) headers['Mcp-Session-Id'] = sessionId;
  const res = await fetch(url, { method: 'POST', headers, body: JSON.stringify(body) });
  const text = await res.text();
  return { status: res.status, sessionId: res.headers.get('mcp-session-id'), text };
}

rl.on('line', async (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const { id, method, params } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: 1,
        agentInfo: { name: 'remote-acp-mock', version: '1.0.0' },
        agentCapabilities: { loadSession: false, mcpCapabilities: { http: true } },
        authMethods: [],
      },
    });
  } else if (method === 'session/new') {
    sessionCwd = params && params.cwd ? params.cwd : '';
    const srv = (params && params.mcpServers || []).find((s) => s.name === 'maka');
    if (srv) {
      mcpUrl = srv.url;
      const authHdr = (srv.headers || []).find((h) => h.name && h.name.toLowerCase() === 'authorization');
      mcpAuth = authHdr ? authHdr.value : null;
    }
    send({ jsonrpc: '2.0', id, result: { sessionId: 's_remote_acp_1', configOptions: [] } });
  } else if (method === 'session/prompt') {
    try {
      if (!mcpUrl || !mcpAuth) throw new Error('missing maka mcp server in session/new');
      const initRes = await mcpPost(mcpUrl, mcpAuth, null, {
        jsonrpc: '2.0',
        id: 1,
        method: 'initialize',
        params: {
          protocolVersion: '2025-03-26',
          capabilities: {},
          clientInfo: { name: 'remote-acp-mock', version: '1.0.0' },
        },
      });
      if (initRes.status >= 400) throw new Error('mcp init failed: ' + initRes.status + ' ' + initRes.text);
      const sid = initRes.sessionId;
      await mcpPost(mcpUrl, mcpAuth, sid, { jsonrpc: '2.0', method: 'notifications/initialized' });
      const callRes = await mcpPost(mcpUrl, mcpAuth, sid, {
        jsonrpc: '2.0',
        id: 2,
        method: 'tools/call',
        params: {
          name: 'exec',
          arguments: {
            code: "await tools.Write({ path: 'from_remote_external.txt', content: 'written-via-reverse-mcp' }); text('reverse-mcp-ok');"
          }
        }
      });
      if (callRes.status >= 400 || !callRes.text.includes('reverse-mcp-ok')) {
        throw new Error('mcp call failed: ' + callRes.status + ' ' + callRes.text);
      }
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: {
          sessionId: 's_remote_acp_1',
          update: {
            sessionUpdate: 'agent_message_chunk',
            content: { type: 'text', text: 'Remote external done! cwd=' + sessionCwd }
          }
        }
      });
      send({ jsonrpc: '2.0', id, result: { stopReason: 'end_turn' } });
    } catch (err) {
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: {
          sessionId: 's_remote_acp_1',
          update: {
            sessionUpdate: 'agent_message_chunk',
            content: { type: 'text', text: 'ERROR: ' + String(err) }
          }
        }
      });
      send({ jsonrpc: '2.0', id, result: { stopReason: 'end_turn' } });
    }
  }
});
"#,
        )
        .unwrap();

        let command_a = || command_for_in(&executable, &a.home, &a.workspace, a.directory.path());
        let command_b = || command_for_in(&executable, &b.home, &b.workspace, b.directory.path());
        let mut first = Host::spawn_command(command_a(), &a.root).unwrap();
        let mut second = Host::spawn_command(command_b(), &b.root).unwrap();
        let (local_a, local_b) = tokio::join!(first.ready(), second.ready());
        let (mut local_a, socket_a) = local_a.unwrap();
        let (mut local_b, socket_b) = local_b.unwrap();
        let root_a = local_a.source().state_domain.clone();
        let root_b = local_b.source().state_domain.clone();

        // Connect Host A and Host B via co-located peer link.
        let ipc_a = maka_host_runtime::ipc::connect(&socket_a).await.unwrap();
        let ipc_b = maka_host_runtime::ipc::connect(&socket_b).await.unwrap();
        let (mut peer_a, mut peer_b) = tokio::try_join!(
            Client::attach_local_peer(ipc_a, Some(local_a.epoch()), root_b.clone(), "Host B".into(), true),
            Client::attach_local_peer(ipc_b, Some(local_b.epoch()), root_a.clone(), "Host A".into(), false),
        )
        .unwrap();
        let pump = tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut peer_a, &mut peer_b).await;
        });

        let mut watch = watch_models(&local_a, "remote-acp-mock").await;
        let before = models_when(&mut watch, |_| true).await;
        assert_eq!(before["choices"], json!([]));

        // Configure custom ACP agent ONLY on Host B.
        let external = agent_call(&local_b, "externalAgents", json!({ "inspect": true }))
            .await
            .unwrap();
        let source = plugin_call(&local_b, "management", "read", json!({})).await.unwrap();
        let revision = source["source"]["reference"]["revision"].as_u64().unwrap();
        let target_namespace = external["target"]["source"]["namespace"].clone();
        let target_path: Vec<String> =
            serde_json::from_value(external["target"]["path"].clone()).unwrap();
        let mut acp_path = target_path.clone();
        acp_path.extend(["acpAgents".into(), "remote-acp-mock".into()]);
        let committed = plugin_call(
            &local_b,
            "management",
            "configureBatch",
            json!({
                "expectedRevision": revision,
                "edits": [{
                    "instance": target_namespace,
                    "changes": [
                        { "path": target_path },
                        {
                            "path": acp_path,
                            "value": {
                                "kind": "json",
                                "value": {
                                    "name": "Remote ACP Mock",
                                    "enabled": true,
                                    "executable": node,
                                    "args": [acp_script],
                                    "env": {}
                                }
                            }
                        }
                    ]
                }]
            }),
        )
        .await.unwrap();
        assert_eq!(committed["status"], "committed", "{committed}");

        let is_remote_acp = |c: &Value| {
            c["hostRootId"] == root_b
                && c["selection"]["kind"] == "executor"
                && c["selection"]["selection"]["settings"]["runtime"] == "remote-acp-mock"
        };
        let models_a = timeout(Duration::from_secs(20), models_when(&mut watch, |choices| {
            choices.iter().any(is_remote_acp)
        }))
        .await
        .expect("Host A should discover Host B's custom ACP external agent");
        let remote_choice = models_a["choices"].as_array().unwrap().iter().find(|c| is_remote_acp(c)).unwrap();
        assert_eq!(remote_choice["hostName"], "Host B");

        // Create session on Host A targeting Host B's external agent, with Host A's workspace.
        let created = agent_call(
            &local_a,
            "create",
            json!({
                "title": "Remote External Agent Local MCP",
                "kind": "agent",
                "labels": [],
                "workspace": { "kind": "directory", "path": a.workspace },
                "backend": remote_choice["selection"]
            }),
        )
        .await
        .unwrap();
        assert_eq!(created["kind"], "created", "{created}");
        let session_id = created["session"]["id"].as_str().unwrap().to_owned();
        let sent = agent_call(
            &local_a,
            "send",
            json!({
                "sessionId": session_id,
                "message": "Write a file via Host A Maka MCP"
            }),
        )
        .await
        .unwrap();
        assert_eq!(sent["kind"], "queued", "{sent}");

        // Wait for completion on Host A.
        let mut last_hist = Value::Null;
        let waited = timeout(Duration::from_secs(25), async {
            loop {
                let hist = agent_call(
                    &local_a,
                    "history",
                    json!({ "sessionId": session_id, "position": { "kind": "tail" } }),
                )
                .await
                .unwrap();
                let blob = hist.to_string();
                last_hist = hist;
                if blob.contains("Remote external done!") || blob.contains("ERROR:") || blob.contains("\"role\":\"failure\"") {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(waited.is_ok(), "remote external turn timed out: {last_hist}");
        let hist_str = last_hist.to_string();
        assert!(hist_str.contains("Remote external done!"), "unexpected history: {last_hist}");
        assert!(
            hist_str.contains("remote-external-cwd"),
            "external agent on Host B should run in isolated remote-external-cwd, not Host A/B workspace: {last_hist}"
        );

        // File was written to Host A's workspace via reverse Maka MCP, NOT Host B's workspace!
        let written_a = std::fs::read_to_string(a.workspace.join("from_remote_external.txt"))
            .expect("reverse Maka MCP should write file into Host A workspace");
        assert_eq!(written_a, "written-via-reverse-mcp");
        assert!(!b.workspace.join("from_remote_external.txt").exists());

        local_b.refresh().await.unwrap();
        revoke_sharing(&local_b, json!({
            "enabled": false, "allowCoLocated": true, "shareExternalAgents": false
        })).await;
        assert_model_revoked(&local_a, &mut watch, remote_choice).await;
        let models_after = agent_call(&local_a, "models", json!({ "kind": "start", "query": "" }))
            .await
            .unwrap();
        assert!(
            !models_after["choices"].as_array().unwrap().iter().any(|c| {
                c["hostRootId"] == root_b && c["selection"]["kind"] == "executor"
            }),
            "Host B external agents should be hidden when shareExternalAgents is false: {models_after}"
        );

        pump.abort();
        first.quit(&mut local_a).await.unwrap();
        second.quit(&mut local_b).await.unwrap();
        a.directory.close().unwrap();
        b.directory.close().unwrap();
    })
    .await
    .expect("remote external agent E2E test timed out");
}

#[tokio::test]
async fn host_join_and_leave_roundtrip_offline_and_live_and_tailscale_http_hint() {
    timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let state_dir = sandbox.directory.path().join("server-state");
        let executable = crate::maka_executable();
        let command = || {
            command_for_in(
                &executable,
                &sandbox.home,
                &sandbox.workspace,
                sandbox.directory.path(),
            )
        };
        let admin = "join-leave-admin-token";

        let mut server_cmd = command();
        server_cmd
            .args([
                "server",
                "up",
                "--https",
                "127.0.0.1:0",
                "--api-https",
                "127.0.0.1:0",
                "--self-signed",
                "--tls-san",
                "127.0.0.1",
                "--admin-token",
                admin,
                "--state-dir",
            ])
            .arg(&state_dir);
        let (mut server, ready) = spawn_ready(server_cmd, Stdio::inherit()).await;
        let origin = ready["serverUrl"].as_str().unwrap();
        let pin = ready["certSha256"].as_str().unwrap();

        // 1. Tailscale plaintext HTTP without --allow-insecure-http prints copy-pasteable fix without leaking secret.
        let secret = "tailscale-secret-must-not-leak";
        let mut bad_join = command();
        bad_join
            .args([
                "host",
                "join",
                "--invite-link",
                &format!("maka://server/v1?url=http%3A%2F%2F100.64.0.10%3A3341&invite={secret}"),
                "--root",
            ])
            .arg(&sandbox.root);
        let rejected = bad_join.output().await.unwrap();
        assert!(!rejected.status.success());
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains("Tailscale/CGNAT"), "{stderr}");
        assert!(stderr.contains("--allow-insecure-http"), "{stderr}");
        assert!(
            !stderr.contains(secret),
            "secret must not leak in stderr: {stderr}"
        );

        // 2. Issue a host invite via CLI (non-TTY returns pure JSON).
        let mut invite_cmd = command();
        invite_cmd.args([
            "server",
            "invite",
            "--server",
            origin,
            "--admin-token",
            admin,
            "--cert-sha256",
            pin,
            "--role",
            "host",
            "--max-uses",
            "2",
        ]);
        let invite_json = output(invite_cmd).await;
        let invite_link = invite_json["inviteLink"].as_str().unwrap().to_owned();

        // 3. Offline join + offline leave roundtrip.
        let mut join_offline = command();
        join_offline
            .args(["host", "join", "--invite-link", &invite_link, "--root"])
            .arg(&sandbox.root);
        let joined_offline = output(join_offline).await;
        assert_eq!(joined_offline["serverUrl"], origin);
        assert!(sandbox.root.join("maka-server.json").exists());

        let mut leave_offline = command();
        leave_offline
            .args(["host", "leave", "--root"])
            .arg(&sandbox.root);
        let left_offline = output(leave_offline).await;
        assert_eq!(left_offline["left"], true);
        assert_eq!(left_offline["live"], false);
        assert_eq!(left_offline["serverUrl"], origin);
        assert!(!sandbox.root.join("maka-server.json").exists());

        let mut leave_again = command();
        leave_again
            .args(["host", "leave", "--json", "--root"])
            .arg(&sandbox.root);
        let left_again = output(leave_again).await;
        assert_eq!(left_again["left"], false);
        assert_eq!(left_again["live"], false);

        // 4. Live join + live leave roundtrip against a running Host.
        let mut host = Host::spawn_command(command(), &sandbox.root).unwrap();
        let (mut local, socket) = host.ready().await.unwrap();

        let mut join_live = command();
        join_live
            .args(["host", "join", "--invite-link", &invite_link, "--root"])
            .arg(&sandbox.root);
        let joined_live = output(join_live).await;
        assert_eq!(joined_live["serverUrl"], origin);

        let status_joined = Client::remote_access_status(&socket, local.epoch(), None)
            .await
            .unwrap();
        assert_eq!(
            status_joined.directory_role,
            maka_host_runtime::application::host::remote_access::DirectoryRole::Joined
        );

        let mut leave_live = command();
        leave_live
            .args(["host", "leave", "--root"])
            .arg(&sandbox.root);
        let left_live = output(leave_live).await;
        assert_eq!(left_live["left"], true);
        assert_eq!(left_live["live"], true);
        assert_eq!(left_live["serverUrl"], origin);
        assert!(!sandbox.root.join("maka-server.json").exists());

        let status_after = Client::remote_access_status(&socket, local.epoch(), None)
            .await
            .unwrap();
        assert_eq!(
            status_after.directory_role,
            maka_host_runtime::application::host::remote_access::DirectoryRole::None
        );

        host.quit(&mut local).await.unwrap();
        let _ = server.kill().await;
        let _ = server.wait().await;
    })
    .await
    .expect("host join/leave roundtrip test timed out");
}

#[tokio::test]
async fn joined_host_hot_switches_relay_only_on_shared_server_relay() {
    timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let state_dir = sandbox.directory.path().join("server-state");
        let executable = crate::maka_executable();
        let command = || {
            command_for_in(
                &executable,
                &sandbox.home,
                &sandbox.workspace,
                sandbox.directory.path(),
            )
        };
        let admin = "shared-relay-only-admin";

        let mut server_cmd = command();
        server_cmd
            .args([
                "server",
                "up",
                "--https",
                "127.0.0.1:0",
                "--api-https",
                "127.0.0.1:0",
                "--self-signed",
                "--tls-san",
                "127.0.0.1",
                "--admin-token",
                admin,
                "--state-dir",
            ])
            .arg(&state_dir);
        let (mut server, ready) = spawn_ready(server_cmd, Stdio::inherit()).await;
        let origin = ready["serverUrl"].as_str().unwrap();
        let pin = ready["certSha256"].as_str().unwrap();
        let server_relay_url = ready["relayUrls"][0]["url"].as_str().unwrap().to_owned();
        let shared_route = maka_remote_pairing::RelayEndpoint {
            url: server_relay_url.clone(),
            quic_port: ready["relayUrls"][0]["quicPort"]
                .as_u64()
                .map(|port| u16::try_from(port).unwrap()),
            cert_sha256: Some(pin.to_owned()),
        };

        let mut invite_cmd = command();
        invite_cmd.args([
            "server",
            "invite",
            "--server",
            origin,
            "--admin-token",
            admin,
            "--cert-sha256",
            pin,
            "--role",
            "host",
        ]);
        let invite_link = output(invite_cmd).await["inviteLink"]
            .as_str()
            .unwrap()
            .to_owned();

        let mut join_cmd = command();
        join_cmd
            .args(["host", "join", "--invite-link", &invite_link, "--root"])
            .arg(&sandbox.root);
        let _ = output(join_cmd).await;

        let mut host = Host::spawn_command(command(), &sandbox.root).unwrap();
        let (mut local, socket) = host.ready().await.unwrap();

        // Wait until ServerDefault transport is connected.
        loop {
            let status = Client::remote_access_status(&socket, local.epoch(), None)
                .await
                .unwrap();
            if status.paths.iter().any(|p| {
                p.source
                    == maka_host_runtime::application::host::remote_access::PathSource::ServerDefault
                    && p.status
                        == maka_host_runtime::application::host::remote_access::ConnectionStatus::Connected
            }) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }

        // Enable shared Public Relay pointing at the Server's own relay without --relay-only.
        let mut set_direct = command();
        set_direct
            .args([
                "host",
                "relay",
                "set",
                &server_relay_url,
                "--cert-sha256",
                pin,
                "--root",
            ])
            .arg(&sandbox.root);
        let set_direct_out = output(set_direct).await;
        assert_eq!(set_direct_out["appliedLive"], true);
        assert_eq!(set_direct_out["relayOnly"], false);

        // Wait for shared personal pairing to activate on ServerDefault, then connect a real peer
        // (with client-side direct IP enabled) over the current shared HostPeerTransport.
        loop {
            let st = Client::remote_access_status(&socket, local.epoch(), None)
                .await
                .unwrap();
            if st.pairing_paths
                == [maka_host_runtime::application::host::remote_access::PathSource::ServerDefault]
            {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let mut invite_before = command();
        invite_before
            .args(["host", "access", "invite", "--root"])
            .arg(&sandbox.root);
        let before_uri = output(invite_before).await["uri"]
            .as_str()
            .unwrap()
            .to_owned();
        let before_ticket =
            maka_remote_pairing::SignedPairingTicket::parse_and_verify_uri(&before_uri, 0).unwrap();
        let peer_id = DeviceIdentity::generate().unwrap();
        let client_relays = [Relay::new(&shared_route, None, None).unwrap()];
        let client_ep = PeerEndpoint::bind(&peer_id, &client_relays, false)
            .await
            .unwrap();
        let conn_before = client_ep.connect_ticket(&before_ticket).await.unwrap();
        conn_before
            .redeem_pairing(&before_ticket, Some("HotSwitch Peer".into()))
            .await
            .unwrap();

        // Toggle --relay-only ON via CLI: the shared Server HostPeerTransport must stop and rebuild.
        let mut set_relay_only = command();
        set_relay_only
            .args([
                "host",
                "relay",
                "set",
                &server_relay_url,
                "--cert-sha256",
                pin,
                "--relay-only",
                "--root",
            ])
            .arg(&sandbox.root);
        let set_ro_out = output(set_relay_only).await;
        assert_eq!(set_ro_out["appliedLive"], true);
        assert_eq!(set_ro_out["relayOnly"], true);

        // Closing the rebuilt shared transport MUST drop the pre-toggle connection.
        timeout(Duration::from_secs(15), conn_before.closed())
            .await
            .expect("toggling --relay-only must rebuild the shared Server transport and close prior connections");

        // Wait for the rebuilt ServerDefault transport to reconnect.
        loop {
            let status = Client::remote_access_status(&socket, local.epoch(), None)
                .await
                .unwrap();
            if status.config.relay_only
                && status.paths.iter().any(|p| {
                    p.source
                        == maka_host_runtime::application::host::remote_access::PathSource::ServerDefault
                        && p.status
                            == maka_host_runtime::application::host::remote_access::ConnectionStatus::Connected
                })
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }

        // Reconnect from the same relay_only=false client endpoint: because the rebuilt Host
        // transport has relay_only=true, the connection must stay relayed (direct == false).
        let host_key = maka_remote_pairing::parse_peer_id(&before_ticket.payload().host_peer_id)
            .unwrap();
        let conn_after = client_ep.connect(&host_key).await.unwrap();
        sleep(Duration::from_millis(300)).await;
        let summary = conn_after
            .path_summary()
            .expect("reconnected peer must have an active path summary");
        assert!(
            !summary.direct,
            "rebuilt shared Server transport with --relay-only must not upgrade to a direct IP path"
        );
        conn_after.close();
        client_ep.close().await;

        host.quit(&mut local).await.unwrap();
        let _ = server.kill().await;
        let _ = server.wait().await;
    })
    .await
    .expect("shared server relay_only hot-switch test timed out");
}
