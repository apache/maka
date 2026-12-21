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

use super::{
    DeviceIdentity, InviteRole, MakaServerClient, Sandbox, TlsTrust, command_for_in,
    invite_request, output, spawn_ready, stop,
};
use futures_util::{SinkExt, StreamExt};
use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_host_runtime::application::{
    host::{
        Client, VERSION,
        protocol::{Opening, Request, Response},
    },
    transport::{Reply, wire},
};
use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
use maka_remote_transport::maka_server::{HostJoined, RegisteredRootId, WebStreamOffer};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::client::generate_key,
        protocol::{CloseFrame, Role, frame::coding::CloseCode},
    },
};

const ORIGIN: &str = "https://maka.example.test";

struct Server {
    child: Child,
    control: MakaServerClient,
    http: reqwest::Client,
    admin: String,
    pin: String,
}

fn command(sandbox: &Sandbox, process: &str) -> Command {
    let tmp = sandbox.directory.path().join(process);
    std::fs::create_dir_all(&tmp).unwrap();
    command_for_in(
        &crate::maka_executable(),
        &sandbox.home,
        &sandbox.workspace,
        &tmp,
    )
}

#[tokio::test]
async fn invite_cli_prints_an_enrollable_link_and_preserves_the_receipt() {
    let sandbox = Sandbox::new().await.unwrap();
    let server = Server::start(&sandbox, None).await;
    let mut invite = command(&sandbox, "invite");
    invite.args([
        "server",
        "invite",
        "--server",
        &server.control.server_url(),
        "--admin-token",
        &server.admin,
        "--role",
        "device",
        "--max-uses",
        "2",
        "--cert-sha256",
        &server.pin,
    ]);
    let result = invite.output().await.unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = std::str::from_utf8(&result.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    let receipt: Value = serde_json::from_str(stdout).unwrap();
    let existing: super::Invite = serde_json::from_value(receipt.clone()).unwrap();
    assert_eq!(existing.server_url, server.control.server_url());
    assert_eq!(existing.cert_sha256.as_deref(), Some(server.pin.as_str()));
    assert_eq!(existing.max_uses, 2);
    assert!(matches!(existing.role, InviteRole::Device));
    let printed = receipt["inviteLink"].as_str().unwrap();
    assert!(printed.starts_with("maka://server/v1?url=https%3A%2F%2F"));
    let link = reqwest::Url::parse(printed).unwrap();
    assert_eq!(
        link.query_pairs().into_owned().collect::<Vec<_>>(),
        [
            ("url".into(), existing.server_url),
            ("invite".into(), existing.token),
            ("pin".into(), server.pin),
        ],
    );
    stop(server.child).await;
}

#[tokio::test]
async fn cold_invite_joins_host_and_reopens_device_through_public_relay() {
    use maka_remote_client::{MirrorRequest, ServerConnection, ServerEnrollment};
    use maka_remote_transport::{
        maka_server::{PublishConfig, SharedConfig},
        server::RelayServer,
    };
    timeout(Duration::from_secs(75), async {
        let sandbox = Sandbox::new().await.unwrap();
        let relay = RelayServer::bind(Some("127.0.0.1:0".parse().unwrap()), None, None, None, None)
            .await
            .unwrap();
        let url = format!("http://{}/", relay.http_addr().unwrap());
        let mut up = command(&sandbox, "server");
        up.args([
            "server",
            "up",
            "--http",
            "127.0.0.1:0",
            "--api-http",
            "127.0.0.1:0",
            "--advertise-host",
            "private.invalid",
            "--allow-insecure-http",
            "--relay",
            &url,
            "--state-dir",
        ])
        .arg(sandbox.directory.path().join("state"));
        let (server, ready) = spawn_ready(up, Stdio::inherit()).await;
        let local = format!("http://{}/", ready["apiHttpAddr"].as_str().unwrap());
        let admin = ready["adminToken"].as_str().unwrap();
        let api = MakaServerClient::new(&local, TlsTrust::System).unwrap();
        api.publish_config(
            admin,
            &PublishConfig {
                expected_revision: 0,
                config: SharedConfig::default(),
            },
        )
        .await
        .unwrap();
        let invite = |role: &str| {
            let mut cmd = command(&sandbox, "invite");
            cmd.args([
                "server",
                "invite",
                "--server",
                &local,
                "--admin-token",
                admin,
                "--role",
                role,
            ]);
            if role == "device" {
                cmd.arg("--control");
            }
            cmd
        };
        let host_link = output(invite("host")).await;
        let link = host_link["inviteLink"].as_str().unwrap();
        assert!(link.contains("private.invalid"));
        assert_eq!(host_link["controlPeerId"], ready["controlPeerId"]);
        let mut join = command(&sandbox, "join");
        join.args(["host", "join", "--invite-link", link, "--root"])
            .arg(&sandbox.root);
        let joined = output(join).await;
        let (host, _, mut local_host) = start_host(&sandbox).await;
        let device_link = output(invite("device")).await;
        let enrollment = ServerEnrollment::from_invite(
            device_link["inviteLink"].as_str().unwrap(),
            "mobile".into(),
        )
        .unwrap();
        let file = sandbox.directory.path().join("device.json");
        let device = DeviceIdentity::generate().unwrap();
        let connection = ServerConnection::enroll(&file, &device, enrollment, None)
            .await
            .unwrap();
        let id = connection.enrollment_id();
        drop(connection);
        let device = ServerConnection::load(&file).await.unwrap().unwrap();
        assert_eq!(device.enrollment_id(), id);
        loop {
            let snapshot = device.snapshot().await.unwrap();
            if snapshot.hosts[0].online
                && !snapshot.hosts[0].relay_urls.is_empty()
                && sandbox.root.join("shared-config.json").exists()
            {
                assert_eq!(snapshot.hosts[0].relay_urls[0].url, url);
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let adopted: Value = serde_json::from_slice(
            &tokio::fs::read(sandbox.root.join("shared-config.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(adopted["adopted"]["revision"], 1);
        let projects = device.mirror(MirrorRequest::Projects).await.unwrap();
        assert_eq!(projects["value"]["coverage"][0]["rootId"], joined["rootId"]);
        assert!(
            device
                .revoke_host(joined["rootId"].as_str().unwrap(), false)
                .await
                .unwrap()
        );
        assert_eq!(device.snapshot().await.unwrap().revoked_hosts.len(), 1);
        local_host.close().await.unwrap();
        stop(host).await;
        stop(server).await;
        relay.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn private_ca_invite_cli_pins_the_leaf_for_device_enrollment() {
    let sandbox = Sandbox::new().await.unwrap();
    let state = sandbox.directory.path().join("private-ca");
    tokio::fs::create_dir(&state).await.unwrap();
    let ca_der = state.join("ca.der");
    let cert_pem = state.join("leaf.pem");
    let key_pem = state.join("leaf.key");
    let mut ca_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Maka test CA");
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".into(), "localhost".into()])
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();
    tokio::fs::write(&ca_der, ca.der()).await.unwrap();
    tokio::fs::write(&cert_pem, leaf.pem()).await.unwrap();
    tokio::fs::write(&key_pem, leaf_key.serialize_pem())
        .await
        .unwrap();

    let mut server = command(&sandbox, "s");
    server
        .args([
            "server",
            "up",
            "--http",
            "127.0.0.1:0",
            "--api-https",
            "127.0.0.1:0",
            "--advertise-host",
            "localhost",
            "--state-dir",
        ])
        .arg(&state)
        .arg("--tls-cert")
        .arg(&cert_pem)
        .arg("--tls-key")
        .arg(&key_pem);
    let (child, ready) = spawn_ready(server, Stdio::inherit()).await;
    let mut admin_url = reqwest::Url::parse(ready["serverUrl"].as_str().unwrap()).unwrap();
    admin_url.set_host(Some("127.0.0.1")).unwrap();
    let admin_token = ready["adminToken"].as_str().unwrap();
    let admin =
        MakaServerClient::new(admin_url.as_str(), TlsTrust::CaDer(ca.der().to_vec())).unwrap();
    let api_invite = admin
        .invite(admin_token, &invite_request(InviteRole::Device))
        .await
        .unwrap();
    assert_eq!(api_invite.cert_sha256, None);

    let result = command(&sandbox, "invite")
        .args([
            "server",
            "invite",
            "--server",
            admin_url.as_str(),
            "--admin-token",
            admin_token,
            "--role",
            "device",
            "--ca-der",
        ])
        .arg(&ca_der)
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
    let link = reqwest::Url::parse(receipt["inviteLink"].as_str().unwrap()).unwrap();
    let query: std::collections::HashMap<_, _> = link.query_pairs().collect();
    assert_eq!(query["url"], ready["serverUrl"].as_str().unwrap());
    assert_eq!(query["pin"], hex::encode(Sha256::digest(leaf.der())));
    assert_eq!(receipt["certSha256"], query["pin"].as_ref());

    let pin = hex::decode(query["pin"].as_bytes())
        .unwrap()
        .try_into()
        .unwrap();
    let phone = MakaServerClient::new(&query["url"], TlsTrust::LeafSha256(pin)).unwrap();
    let identity = DeviceIdentity::generate().unwrap();
    let joined = phone
        .join_device(&query["invite"], &identity, "Fixture iPhone".into())
        .await
        .unwrap();
    let directory = phone.directory(&joined.device_token).await.unwrap();
    assert_eq!(directory.devices.len(), 1);
    assert_eq!(directory.devices[0].display_name, "Fixture iPhone");
    assert_eq!(
        directory.devices[0].peer_id.as_str(),
        identity.public_key().to_string()
    );
    stop(child).await;
}

impl Server {
    async fn start(sandbox: &Sandbox, web: Option<&[&str]>) -> Self {
        let state = sandbox.directory.path().join("server");
        let mut server = command(sandbox, "s");
        server
            .args([
                "server",
                "up",
                "--http",
                "127.0.0.1:0",
                "--api-https",
                "127.0.0.1:0",
                "--self-signed",
                "--tls-san",
                "127.0.0.1",
                "--state-dir",
            ])
            .arg(&state);
        if let Some(limits) = web {
            server.args([
                "--web-origin",
                ORIGIN,
                "--web-origin",
                "http://localhost:3000",
            ]);
            server.args(limits);
        }
        let (child, ready) = spawn_ready(server, Stdio::inherit()).await;
        let pin = ready["certSha256"].as_str().unwrap().to_owned();
        let control = MakaServerClient::new(
            ready["serverUrl"].as_str().unwrap(),
            TlsTrust::LeafSha256(hex::decode(&pin).unwrap().try_into().unwrap()),
        )
        .unwrap();
        let cert: Value = serde_json::from_slice(
            &tokio::fs::read(state.join("server-tls.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        let certificate = reqwest::Certificate::from_der(
            &hex::decode(cert["certDer"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .add_root_certificate(certificate)
            .build()
            .unwrap();
        Self {
            child,
            control,
            http,
            pin,
            admin: ready["adminToken"].as_str().unwrap().to_owned(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}{}",
            self.control.server_url(),
            path.trim_start_matches('/')
        )
    }

    async fn join(&self, sandbox: &Sandbox, opt_out: bool) -> Value {
        let invite = self
            .control
            .invite(&self.admin, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        output(self.join_command(sandbox, &invite.token, opt_out)).await
    }

    fn join_command(&self, sandbox: &Sandbox, token: &str, opt_out: bool) -> Command {
        let mut join = command(sandbox, "j");
        join.args([
            "host",
            "join",
            &self.control.server_url(),
            "--cert-sha256",
            &self.pin,
            "--token",
            token,
            "--no-mirror",
            "--root",
        ])
        .arg(&sandbox.root);
        if opt_out {
            join.arg("--no-config-sync");
        }
        join
    }

    async fn ticket_response(&self, token: &str, root: &str) -> reqwest::Response {
        self.http
            .post(self.url("api/v1/web/ticket"))
            .bearer_auth(token)
            .header(header::ORIGIN, ORIGIN)
            .json(&json!({"rootId":root}))
            .send()
            .await
            .unwrap()
    }

    async fn ticket(&self, token: &str, root: &str) -> Value {
        let response = self.ticket_response(token, root).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            ORIGIN
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        response.json().await.unwrap()
    }

    async fn ready_ticket(&self, token: &str, root: &str) -> String {
        loop {
            let ticket = self.ticket(token, root).await;
            match ticket["status"].as_str() {
                Some("ready") => {
                    assert_eq!(ticket["expiresInSecs"], 60);
                    let path = ticket["websocketPath"].as_str().unwrap();
                    assert_eq!(
                        path,
                        format!(
                            "/api/v1/web/ws?ticket={}",
                            ticket["ticket"].as_str().unwrap()
                        )
                    );
                    return path.into();
                }
                Some("host_offline") => sleep(Duration::from_millis(25)).await,
                _ => panic!("unexpected ticket response: {ticket}"),
            }
        }
    }

    async fn enroll(&self, root: RegisteredRootId) -> HostJoined {
        let invite = self
            .control
            .invite(&self.admin, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        self.control
            .join_host(
                &invite.token,
                &DeviceIdentity::generate().unwrap(),
                root,
                "Web fixture".into(),
            )
            .await
            .unwrap()
    }

    async fn websocket(&self, path: &str, origin: &str) -> reqwest::Response {
        self.http
            .get(self.url(path))
            .header(header::ORIGIN, origin)
            .header(header::UPGRADE, "websocket")
            .header(header::CONNECTION, "Upgrade")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, generate_key())
            .send()
            .await
            .unwrap_or_else(|error| panic!("{}", error.without_url()))
    }
}

async fn start_host(sandbox: &Sandbox) -> (Child, Value, Client) {
    let mut host = command(sandbox, "h");
    host.args(["host", "serve", "--root"]).arg(&sandbox.root);
    let (child, ready) = spawn_ready(host, Stdio::inherit()).await;
    let mut client = Client::connect(Path::new(ready["socketPath"].as_str().unwrap()), None)
        .await
        .unwrap();
    while client
        .catalogue()
        .describe("settings")
        .unwrap()
        .registration_epoch
        .is_none()
    {
        client.refresh().await.unwrap();
        tokio::task::yield_now().await;
    }
    (child, ready, client)
}

async fn cleanup_root(root: &Path) {
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let namespaces = RootNamespaces::for_current_account().unwrap();
        let owner = RootOwner::open_existing(&root, &namespaces).unwrap();
        let control = owner.control_directory().to_owned();
        let lock = owner.lock_path().to_owned();
        drop(owner);
        std::fs::remove_dir_all(control).unwrap();
        std::fs::remove_file(lock).unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn https_web_ticket_routes_host_rpc_once() {
    timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let server = Server::start(&sandbox, Some(&[])).await;
        let preflight = server
            .http
            .request(reqwest::Method::OPTIONS, server.url("api/v1/web/ticket"))
            .header(header::ORIGIN, ORIGIN)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "authorization,content-type",
            )
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            preflight.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            ORIGIN
        );
        let join = server.join(&sandbox, false).await;
        let root = join["rootId"].as_str().unwrap();
        let invite = server
            .control
            .invite(&server.admin, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        let device = DeviceIdentity::generate().unwrap();
        let joined = server
            .control
            .join_device(&invite.token, &device, "Browser".into())
            .await
            .unwrap();
        let (host, ready, mut local) = start_host(&sandbox).await;

        let unknown_preflight = server
            .http
            .request(reqwest::Method::OPTIONS, server.url("/api/v1/web/ticket"))
            .header(header::ORIGIN, "https://unknown.example.test")
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "authorization, content-type",
            )
            .send()
            .await
            .unwrap();
        assert!(
            unknown_preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
        assert_eq!(
            server
                .websocket(
                    &format!("/api/v1/web/ws?ticket={}", "0".repeat(64)),
                    "https://unknown.example.test"
                )
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let ticket = server.ready_ticket(&joined.device_token, root).await;
        let response = server.websocket(&ticket, ORIGIN).await;
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        assert_eq!(
            server.websocket(&ticket, ORIGIN).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let mut websocket =
            WebSocketStream::from_raw_socket(response.upgrade().await.unwrap(), Role::Client, None)
                .await;
        let mut opening = Vec::new();
        wire::write(
            &mut opening,
            &Opening {
                version: VERSION,
                epoch: None,
                client_instance: None,
                request: Request::Status,
            },
        )
        .await
        .unwrap();
        websocket
            .send(Message::Binary(opening.into()))
            .await
            .unwrap();
        let mut data = Vec::new();
        loop {
            let Message::Binary(frame) = websocket.next().await.unwrap().unwrap() else {
                panic!("missing Host RPC reply")
            };
            data.extend_from_slice(&frame);
            if data.len() >= 4
                && data.len() - 4 >= u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize
            {
                break;
            }
        }
        let Response::Status(status) = wire::Reader::new(data.as_slice()).read().await.unwrap()
        else {
            panic!("expected Host status RPC response");
        };
        assert_eq!(status.root_id, root);
        assert_eq!(
            status.epoch.to_string(),
            ready["hostEpoch"].as_str().unwrap()
        );
        assert_eq!(status.pid.get(), host.id().unwrap());
        drop(websocket);

        // Use an idle tunnel so the browser initiates the closing handshake.
        let ticket = server.ready_ticket(&joined.device_token, root).await;
        let response = server.websocket(&ticket, ORIGIN).await;
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        let mut websocket =
            WebSocketStream::from_raw_socket(response.upgrade().await.unwrap(), Role::Client, None)
                .await;
        let close = CloseFrame {
            code: CloseCode::Normal,
            reason: "done".into(),
        };
        websocket
            .send(Message::Close(Some(close.clone())))
            .await
            .unwrap();
        let reply = timeout(Duration::from_secs(3), websocket.next())
            .await
            .unwrap();
        assert_eq!(reply.unwrap().unwrap(), Message::Close(Some(close)));
        drop(websocket);

        local.close().await.unwrap();
        stop(host).await;
        stop(server.child).await;
        cleanup_root(&sandbox.root).await;
    })
    .await
    .expect("Web gateway scenario timed out");
}

#[tokio::test]
async fn browser_reads_offline_mirror_and_revocation_with_configured_gateway_limits() {
    timeout(Duration::from_secs(30), async {
        let sandbox = Sandbox::new().await.unwrap();
        let server = Server::start(
            &sandbox,
            Some(&[
                "--web-handshakes",
                "2",
                "--web-bridges",
                "1",
                "--web-tickets",
                "3",
                "--web-host-offers",
                "1",
            ]),
        )
        .await;
        let first: RegisteredRootId = "a".repeat(64).parse().unwrap();
        let second: RegisteredRootId = "b".repeat(64).parse().unwrap();
        let first_token = server.enroll(first.clone()).await.host_token;
        let second_token = server.enroll(second.clone()).await.host_token;
        super::mirror::publish_history(
            &server.control,
            &second_token,
            None,
            "cached-session",
            vec![super::mirror::part(
                "msg",
                1,
                0,
                "Read me after the Host disconnects.",
            )],
        )
        .await;
        let offline = |root: &RegisteredRootId| {
            json!({
                "status": "host_offline",
                "mirrorPath": format!("/api/v1/mirror/sessions?root_id={root}"),
            })
        };
        assert_eq!(
            server.ticket(&server.admin, second.as_str()).await,
            offline(&second)
        );

        let mut first_control =
            BufReader::new(server.control.web_host_control(&first_token).await.unwrap());
        let mut second_control = BufReader::new(
            server
                .control
                .web_host_control(&second_token)
                .await
                .unwrap(),
        );
        let first_path = server.ready_ticket(&server.admin, first.as_str()).await;
        let second_path = server.ready_ticket(&server.admin, second.as_str()).await;
        let same_host = server.ready_ticket(&server.admin, first.as_str()).await;
        let over = server.ticket_response(&server.admin, first.as_str()).await;
        assert_eq!(over.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            over.json::<Value>().await.unwrap()["error"],
            "Web ticket capacity reached"
        );

        let mut first_ws = Box::pin(server.websocket(&first_path, ORIGIN));
        let first_offer = {
            let first_attach = async {
                let offer = next_offer(&mut first_control).await;
                let over = server.websocket(&same_host, ORIGIN).await;
                assert_eq!(over.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(
                    over.json::<Value>().await.unwrap()["error"],
                    "Host Web stream capacity reached"
                );
                offer
            };
            tokio::pin!(first_attach);
            tokio::select! {
                offer = &mut first_attach => offer,
                _ = &mut first_ws => panic!("first handshake completed before attach"),
            }
        };
        let revoke_path = server.ready_ticket(&server.admin, first.as_str()).await;
        let mut second_ws = Box::pin(server.websocket(&second_path, ORIGIN));
        let second_offer = {
            let second_attach = next_offer(&mut second_control);
            tokio::pin!(second_attach);
            tokio::select! {
                offer = &mut second_attach => offer,
                _ = &mut second_ws => panic!("second handshake completed before attach"),
            }
        };
        let over = server.websocket(&revoke_path, ORIGIN).await;
        assert_eq!(over.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            over.json::<Value>().await.unwrap()["error"],
            "WebSocket handshake capacity reached"
        );

        let (response, first_tunnel) = tokio::join!(
            first_ws,
            server.control.web_host_stream(&first_token, first_offer.id),
        );
        let first_tunnel = first_tunnel.unwrap();
        let mut live = browser(response).await;
        let (response, second_tunnel) = tokio::join!(
            second_ws,
            server
                .control
                .web_host_stream(&second_token, second_offer.id),
        );
        drop(second_tunnel.unwrap());
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"],
            "WebSocket capacity reached"
        );

        assert!(
            server
                .control
                .revoke_host(&server.admin, first.clone())
                .await
                .unwrap()
                .revoked
        );
        let first_mirror = format!("/api/v1/mirror/sessions?root_id={first}");
        assert_eq!(
            host_unavailable_frame(&mut live, "host_revoked").await,
            first_mirror
        );
        drop(first_tunnel);
        for path in [
            "/api/v1/web/hosts/control".to_owned(),
            format!("/api/v1/web/hosts/stream/{}", first_offer.id),
        ] {
            let rejected = server
                .http
                .get(server.url(&path))
                .bearer_auth(&first_token)
                .header(header::CONNECTION, "upgrade")
                .header(header::UPGRADE, "maka-host-stream")
                .send()
                .await
                .unwrap();
            assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
        }
        let mut revoked = browser(server.websocket(&revoke_path, ORIGIN).await).await;
        assert_eq!(
            host_unavailable_frame(&mut revoked, "host_revoked").await,
            first_mirror
        );
        assert_eq!(
            server.ticket(&server.admin, first.as_str()).await,
            offline(&first)
        );

        let race = server.ready_ticket(&server.admin, second.as_str()).await;
        drop(second_control);
        let ticket = loop {
            let ticket = server.ticket(&server.admin, second.as_str()).await;
            if ticket["status"] == "host_offline" {
                break ticket;
            }
            // Consume the racing ticket if the control EOF has not been processed yet.
            let mut ws = browser(
                server
                    .websocket(ticket["websocketPath"].as_str().unwrap(), ORIGIN)
                    .await,
            )
            .await;
            assert_eq!(
                host_unavailable_frame(&mut ws, "host_offline").await,
                offline(&second)["mirrorPath"]
            );
        };
        assert_eq!(ticket, offline(&second));
        let mut ws = browser(server.websocket(&race, ORIGIN).await).await;
        let mirror_path = host_unavailable_frame(&mut ws, "host_offline").await;
        assert_eq!(mirror_path, ticket["mirrorPath"]);
        let mirror = server
            .http
            .get(server.url(&mirror_path))
            .bearer_auth(&server.admin)
            .header(header::ORIGIN, ORIGIN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(
            mirror.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            ORIGIN
        );
        let sessions: Value = mirror.json().await.unwrap();
        assert_eq!(sessions["sessions"][0]["sessionId"], "cached-session");
        assert_eq!(sessions["sessions"][0]["rootId"], second.as_str());
        assert_eq!(sessions["coverage"][0]["online"], false);
        let transcript = server
            .control
            .mirror_transcript(&server.admin, &second, "cached-session", None, None)
            .await
            .unwrap();
        assert!(transcript.read_only_mirror);
        assert!(!transcript.source_online);
        assert_eq!(
            transcript.messages[0].body_text,
            "Read me after the Host disconnects."
        );
        stop(server.child).await;
    })
    .await
    .expect("gateway capacity and revocation scenario timed out");
}

#[tokio::test]
async fn browser_receives_host_shutdown_reason_after_data_eof() {
    timeout(Duration::from_secs(30), async {
        let sandbox = Sandbox::new().await.unwrap();
        let server = Server::start(&sandbox, Some(&[])).await;
        for (root_char, code) in [
            ('a', "host_offline"),
            ('b', "host_revoked"),
            ('c', "stream_closed"),
        ] {
            let root: RegisteredRootId = root_char.to_string().repeat(64).parse().unwrap();
            let token = server.enroll(root.clone()).await.host_token;
            let mut control =
                BufReader::new(server.control.web_host_control(&token).await.unwrap());
            let path = server.ready_ticket(&server.admin, root.as_str()).await;
            let (response, data) = tokio::join!(server.websocket(&path, ORIGIN), async {
                let offer = next_offer(&mut control).await;
                server
                    .control
                    .web_host_stream(&token, offer.id)
                    .await
                    .unwrap()
            });
            let mut browser = browser(response).await;
            let mut data = data;
            data.shutdown().await.unwrap();
            // The gateway drops its data stream after observing EOF. Keep the
            // control connection open until that happens to force the ordering.
            match data.read(&mut [0]).await {
                Ok(bytes) => assert_eq!(bytes, 0),
                Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof),
            }
            match code {
                "host_revoked" => {
                    assert!(
                        server
                            .control
                            .revoke_host(&server.admin, root.clone())
                            .await
                            .unwrap()
                            .revoked
                    );
                }
                "host_offline" => drop(control),
                _ => {
                    // The control connection outlives the browser close handshake.
                    let frame = browser_close_control(&mut browser).await;
                    assert_eq!(
                        frame,
                        json!({
                            "code": "stream_closed",
                            "mirrorPath": format!("/api/v1/mirror/sessions?root_id={root}"),
                            "ticketPath": "/api/v1/web/ticket",
                        })
                    );
                    drop(control);
                    continue;
                }
            }
            let mirror = format!("/api/v1/mirror/sessions?root_id={root}");
            assert_eq!(host_unavailable_frame(&mut browser, code).await, mirror);
        }
        stop(server.child).await;
    })
    .await
    .expect("data-first Host shutdown scenario timed out");
}

async fn browser(response: reqwest::Response) -> WebSocketStream<reqwest::Upgraded> {
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    WebSocketStream::from_raw_socket(response.upgrade().await.unwrap(), Role::Client, None).await
}

async fn host_unavailable_frame(
    browser: &mut WebSocketStream<reqwest::Upgraded>,
    code: &str,
) -> String {
    let value = browser_close_control(browser).await;
    assert_eq!(value["code"], code);
    value["mirrorPath"].as_str().unwrap().to_owned()
}

async fn browser_close_control(browser: &mut WebSocketStream<reqwest::Upgraded>) -> Value {
    let Message::Text(frame) = browser.next().await.unwrap().unwrap() else {
        panic!("expected browser-readable Text control frame")
    };
    let Message::Close(Some(close)) = browser.next().await.unwrap().unwrap() else {
        panic!("expected clean WebSocket close")
    };
    assert_eq!(close.code, CloseCode::Away);
    browser.flush().await.unwrap();
    serde_json::from_str(&frame).unwrap()
}

async fn next_offer(stream: &mut BufReader<reqwest::Upgraded>) -> WebStreamOffer {
    let mut line = String::new();
    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
    serde_json::from_str(&line).unwrap()
}

async fn call(client: &Client, endpoint: &str, method: &str, input: Value) -> Value {
    let mut call = client
        .call(endpoint, method.into(), input, Default::default())
        .await
        .unwrap_or_else(|error| panic!("{endpoint}.{method}: {error}"));
    call.start().await.unwrap();
    let reply = match call.receive().await.unwrap() {
        Reply::Prepared { .. } => call.confirm(Value::Null).await.unwrap(),
        reply => reply,
    };
    reply.cleanup().unwrap().as_ref().unwrap();
    match reply {
        Reply::Finished { result, .. } => {
            result.unwrap_or_else(|error| panic!("{endpoint}.{method}: {error}"))
        }
        Reply::Mutation { reply, .. } => match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => value,
            reply => panic!("unexpected Settings receipt: {reply:?}"),
        },
        reply => panic!("unexpected Settings reply: {reply:?}"),
    }
}

#[tokio::test]
async fn shared_config_adopts_on_joined_host_and_survives_server_shutdown() {
    timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let server = Server::start(&sandbox, None).await;
        assert_eq!(
            server.join(&sandbox, true).await["configSyncEnabled"],
            false
        );
        let file = sandbox.root.join("maka-server.json");
        let before = tokio::fs::read(&file).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&before).unwrap()["noConfigSync"],
            true
        );
        let rejected = server
            .join_command(&sandbox, "maka_invalid_invite", false)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(!rejected.status.success());
        assert_eq!(tokio::fs::read(&file).await.unwrap(), before);
        assert_eq!(
            server.join(&sandbox, false).await["configSyncEnabled"],
            true
        );
        let (host, _, mut local) = start_host(&sandbox).await;

        let prefs = call(&local, "settings", "assistantPreferences", json!({})).await;
        let shell = sandbox.directory.path().join("local-shell");
        let sandbox_mode = "read-only";
        let shell_config = json!({"preference":"auto","executable":shell,"titles":false});
        let changed = call(
            &local,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation": {"kind":"shell","value":shell_config},
            }),
        )
        .await;
        assert_eq!(changed["kind"], "committed");
        let changed = call(
            &local,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": changed["revision"],
                "mutation": {"kind":"default_sandbox","mode":sandbox_mode},
            }),
        )
        .await;
        assert_eq!(changed["kind"], "committed");

        const SKILL: &str = "---\nname: portable-review\ndescription: Review portable changes.\n---\nCheck the behavior through the public interface.\n";
        let predictions = json!({
            "enabled": false,
            "ordinarySessionsOnly": true,
            "liveSamplePercent": 20.0,
            "catchUpSamplePercent": 10.0,
            "prompt": "Predict the next action."
        });
        let search_skills = || json!({
            "workspace": null, "query": "portable-review", "cursor": null,
        });
        let before = call(&local, "skills", "list", search_skills()).await;
        assert_eq!(before["entries"], json!([]));
        assert_eq!(call(&local, "agent", "roles", json!({})).await["roles"], json!([]));
        let bundle = json!({
            "settings":{
                "displayName":"Shared Operator", "language":"ja",
                "predictions": predictions, "compactionPrompt": "Keep decisions and constraints."
            },
            "skills":[{"name":"portable-review", "sha256":hex::encode(Sha256::digest(SKILL)), "markdown":SKILL}],
            "modelAliases":{"review-model":{"connectionSlug":"portable-api","modelId":"gpt-4.1"}},
            "connectionTemplates":[{
                "slug":"portable-api", "name":"Portable API",
                "provider":{
                    "packageId":"maka.providers", "entryId":"maka.providers",
                    "scope":"profile", "name":"openai-compatible"
                },
                "baseUrl":"https://models.example.test/v1",
                "enabledModelIds":["gpt-4.1"],
                "modelOverrides":{"gpt-4.1":{"apiProtocol":"openai-chat-completions"}}
            }],
            "presets":[{
                "name":"Shared Review", "description":"Review a change",
                "instruction":"Check observable behavior.", "modelAlias":"review-model", "enabled":false
            }],
            "encryptedCredentials":{"format":"fixture-envelope","ciphertext":"ciphertext-fixture"},
        });
        let path = sandbox.directory.path().join("bundle.json");
        tokio::fs::write(&path, serde_json::to_vec(&bundle).unwrap())
            .await
            .unwrap();
        let mut publish = command(&sandbox, "p");
        publish
            .args([
                "server",
                "config",
                "publish",
                "--server",
                &server.control.server_url(),
                "--token",
                &server.admin,
                "--cert-sha256",
                &server.pin,
                "--expected-revision",
                "0",
                "--file",
            ])
            .arg(path);
        assert_eq!(output(publish).await["revision"], 1);
        let mut show = command(&sandbox, "v");
        show.args([
            "server",
            "config",
            "show",
            "--server",
            &server.control.server_url(),
            "--token",
            &server.admin,
            "--cert-sha256",
            &server.pin,
            "--since-revision",
            "1",
        ]);
        assert_eq!(output(show).await, Value::Null);
        let conflict = server
            .http
            .post(server.url("api/v1/config/publish"))
            .bearer_auth(&server.admin)
            .json(&json!({"expectedRevision":0,"config":{}}))
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        assert_eq!(conflict.json::<Value>().await.unwrap()["actualRevision"], 1);

        let adopted_path = sandbox.root.join("shared-config.json");
        let adopted = wait_for_adoption(&adopted_path, |state| state["adopted"]["revision"] == 1).await;
        assert_eq!(
            adopted["adopted"]["config"]["encryptedCredentials"],
            bundle["encryptedCredentials"]
        );
        let assert_settings = |preferences: &Value, name: &str| {
            assert_eq!(preferences["displayName"], name);
            assert_eq!(preferences["language"], "ja");
            assert_eq!(preferences["predictions"], predictions);
            assert_eq!(preferences["compactionPrompt"], "Keep decisions and constraints.");
            assert_eq!(preferences["shell"], shell_config);
            assert_eq!(preferences["defaultSandboxMode"], sandbox_mode);
        };
        let preferences = call(&local, "settings", "assistantPreferences", json!({})).await;
        assert_settings(&preferences, "Shared Operator");

        let roles = call(&local, "agent", "roles", json!({})).await;
        let [role] = roles["roles"].as_array().unwrap().as_slice() else {
            panic!("expected the shared role in the live Agent catalog");
        };
        assert_eq!(role["name"], "Shared Review");
        let get_role = || json!({"slug": role["slug"], "location": role["location"]});
        let detail = call(&local, "agent", "role", get_role()).await;
        assert_eq!(detail["summary"]["name"], "Shared Review");
        assert_eq!(detail["summary"]["description"], "Review a change");
        assert_eq!(detail["instruction"], "Check observable behavior.");
        assert_eq!(detail["summary"]["enabled"], false);
        assert_eq!(detail["summary"]["backend"]["modelId"], "gpt-4.1");

        let connection_slug = detail["summary"]["backend"]["connection"].as_str().unwrap();
        assert_eq!(connection_slug, "portable-api");
        let catalog = call(&local, "settings", "connections", json!({"kind":"start"})).await;
        let row = catalog["connections"].as_array().unwrap().iter()
            .find(|row| row["slug"] == connection_slug)
            .expect("shared connection listed in the live catalog");
        let connection_id = row["basis"]["connectionId"].as_str().unwrap();
        assert_eq!(detail["summary"]["backendDisplay"]["backend"]["connectionId"], connection_id);
        let connection = call(
            &local, "settings", "connection",
            json!({"connectionId":connection_id,"includeEditingFacts":true}),
        ).await;
        assert_eq!(connection["name"], "Portable API");
        assert_eq!(connection["target"]["configuration"], json!({"baseUrl":"https://models.example.test/v1"}));
        assert_eq!(connection["editing"]["enabledModelIds"], json!(["gpt-4.1"]));
        assert!(!connection.to_string().contains("ciphertext-fixture"));
        assert!(!catalog.to_string().contains("ciphertext-fixture"));

        let skills = call(&local, "skills", "list", search_skills()).await;
        let [skill] = skills["entries"].as_array().unwrap().as_slice() else {
            panic!("expected the adopted skill in the live Skill catalog");
        };
        assert_eq!(skill["reference"], "shared:portable-review");
        assert_eq!(skill["description"], "Review portable changes.");
        let load_skill = || json!({
            "workspace":null, "reference":skill["reference"], "revision":skills["revision"], "offset":0,
        });
        let loaded = call(&local, "skills", "read", load_skill()).await;
        assert_eq!(loaded["kind"], "page");
        assert_eq!(loaded["text"].as_str().unwrap().trim(), "Check the behavior through the public interface.");

        let mut invalid = bundle.clone();
        invalid["settings"]["displayName"] = "Recovered Operator".into();
        invalid["presets"][0]["instruction"] = "Review the recovered revision.".into();
        let mut new_connection = bundle["connectionTemplates"][0].clone();
        new_connection["slug"] = "new-api".into();
        new_connection["name"] = "New API".into();
        // The existing alias still resolves against the local connection catalog.
        invalid["connectionTemplates"] = json!([new_connection]);
        invalid["modelAliases"]["new-model"] = json!({"connectionSlug":"missing-api","modelId":"gpt-4.1"});
        invalid["presets"].as_array_mut().unwrap().push(json!({
            "name":"New Review", "description":"Review with the new connection",
            "modelAlias":"new-model", "enabled":false
        }));
        assert_eq!(publish_config(&server, 1, &invalid).await, 2);
        let stale = wait_for_adoption(&adopted_path, |state| state["lastFailure"]["targetRevision"] == 2).await;
        assert_eq!(stale["adopted"], adopted["adopted"]);
        assert_eq!(call(&local, "settings", "assistantPreferences", json!({})).await, preferences);
        assert_eq!(call(&local, "settings", "connections", json!({"kind":"start"})).await, catalog);
        assert_eq!(call(&local, "agent", "roles", json!({})).await["roles"], roles["roles"]);
        assert_eq!(call(&local, "agent", "role", get_role()).await, detail);
        assert_eq!(call(&local, "skills", "read", load_skill()).await, loaded);
        assert_eq!(
            stale["lastFailure"]["reason"],
            "shared model alias new-model refers to unavailable local connection missing-api"
        );

        invalid["modelAliases"]["new-model"]["connectionSlug"] = "new-api".into();
        assert_eq!(publish_config(&server, 2, &invalid).await, 3);
        let recovered = wait_for_adoption(&adopted_path, |state| state["adopted"]["revision"] == 3).await;
        assert_eq!(recovered.get("lastFailure"), None);
        assert_eq!(call(&local, "agent", "role", get_role()).await["instruction"], "Review the recovered revision.");
        let catalog = call(&local, "settings", "connections", json!({"kind":"start"})).await;
        let new_connection = catalog["connections"].as_array().unwrap().iter()
            .find(|row| row["slug"] == "new-api").expect("recovered connection in the live catalog");
        assert_eq!(new_connection["name"], "New API");
        let roles = call(&local, "agent", "roles", json!({})).await;
        let new_role = roles["roles"].as_array().unwrap().iter()
            .find(|role| role["name"] == "New Review").expect("recovered role in the live catalog");
        assert_eq!(new_role["backend"]["connection"], "new-api");
        assert_eq!(new_role["backendDisplay"]["backend"]["connectionId"], new_connection["basis"]["connectionId"]);
        assert_eq!(new_role["backend"]["modelId"], "gpt-4.1");

        // Inject the competing local save at the connection commit, after sync has
        // read the policy revision and before it attempts the policy CAS.
        let database = sandbox.root.join("configuration-rust.sqlite");
        tokio::task::spawn_blocking(move || {
            rusqlite::Connection::open(database)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER save_local_preferences AFTER INSERT ON connections
                     WHEN NEW.slug = 'racing-api' AND
                          (SELECT json_extract(document, '$.policy.personalization.displayName')
                           FROM runtime_policy) = 'Recovered Operator'
                     BEGIN
                         UPDATE runtime_policy SET document = json_set(document,
                             '$.revision', json_extract(document, '$.revision') + 1,
                             '$.policy.personalization.displayName', 'Local Operator');
                     END;",
                )
                .unwrap();
        })
        .await
        .unwrap();
        let mut racing = invalid;
        racing["settings"]["language"] = "fr".into();
        racing["settings"].as_object_mut().unwrap().remove("displayName");
        racing["connectionTemplates"][0]["slug"] = "racing-api".into();
        racing["modelAliases"]["racing-model"] = json!({
            "connectionSlug": "racing-api", "modelId": "gpt-4.1"
        });
        racing["presets"][0]["modelAlias"] = "racing-model".into();
        racing["presets"][0]["instruction"] = "Review the retried revision.".into();
        racing["presets"].as_array_mut().unwrap().push(json!({
            "name": "Racing Review", "description": "Review with the retried connection",
            "modelAlias": "racing-model", "enabled": false
        }));
        assert_eq!(publish_config(&server, 3, &racing).await, 4);
        let failed = wait_for_adoption(&adopted_path, |state| state["lastFailure"]["targetRevision"] == 4).await;
        assert_eq!(failed["adopted"], recovered["adopted"]);
        assert_eq!(failed["lastFailure"]["reason"], "local Settings changed during adoption");
        assert_settings(&call(&local, "settings", "assistantPreferences", json!({})).await, "Local Operator");
        let failed_catalog = call(&local, "settings", "connections", json!({"kind":"start"})).await;
        assert_eq!(failed_catalog["connections"], catalog["connections"]);
        let failed_roles = call(&local, "agent", "roles", json!({})).await;
        assert_eq!(failed_roles["roles"].as_array().unwrap().len(), 2);
        let restored = call(&local, "agent", "role", get_role()).await;
        assert_eq!(restored["instruction"], "Review the recovered revision.");
        assert_eq!(restored["summary"]["backend"], detail["summary"]["backend"]);

        let retried = wait_for_adoption(&adopted_path, |state| state["adopted"]["revision"] == 4).await;
        assert_eq!(retried.get("lastFailure"), None);
        let retried_preferences = call(&local, "settings", "assistantPreferences", json!({})).await;
        assert_eq!(retried_preferences["language"], "fr");
        assert_eq!(retried_preferences["displayName"], "Local Operator");
        let retried_catalog = call(&local, "settings", "connections", json!({"kind":"start"})).await;
        let racing_connection = retried_catalog["connections"].as_array().unwrap().iter()
            .find(|row| row["slug"] == "racing-api").expect("retried connection in the live catalog");
        let retried_roles = call(&local, "agent", "roles", json!({})).await;
        let racing_role = retried_roles["roles"].as_array().unwrap().iter()
            .find(|role| role["name"] == "Racing Review").expect("retried role in the live catalog");
        assert_eq!(racing_role["backend"]["connection"], "racing-api");
        assert_eq!(racing_role["backendDisplay"]["backend"]["connectionId"], racing_connection["basis"]["connectionId"]);
        let updated = call(&local, "agent", "role", get_role()).await;
        assert_eq!(updated["instruction"], "Review the retried revision.");
        assert_eq!(updated["summary"]["backend"], racing_role["backend"]);

        stop(server.child).await;
        assert!(server.control.health().await.is_err());
        assert_eq!(call(&local, "settings", "assistantPreferences", json!({})).await, retried_preferences);
        local.close().await.unwrap();
        stop(host).await;
        let (offline, _, mut local) = start_host(&sandbox).await;
        assert_eq!(call(&local, "settings", "assistantPreferences", json!({})).await, retried_preferences);
        local.close().await.unwrap();
        stop(offline).await;
        cleanup_root(&sandbox.root).await;
    })
    .await
    .expect("Shared config scenario timed out");
}

async fn wait_for_adoption(path: &Path, matches: impl Fn(&Value) -> bool) -> Value {
    loop {
        match tokio::fs::read(path).await {
            Ok(data) => {
                let state = serde_json::from_slice(&data).unwrap();
                if matches(&state) {
                    return state;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("read shared config status: {error}"),
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn publish_config(server: &Server, expected_revision: u64, config: &Value) -> u64 {
    let response: Value = server
        .http
        .post(server.url("api/v1/config/publish"))
        .bearer_auth(&server.admin)
        .json(&json!({"expectedRevision":expected_revision,"config":config}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    response["revision"].as_u64().unwrap()
}

#[tokio::test]
async fn web_flag_serves_embedded_ui_with_csp_spa_fallback_and_whoami() {
    timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();

        // Without --web, root path stays closed (404) and ready JSON omits webUrl.
        let mut plain_cmd = command(&sandbox, "server-no-web");
        plain_cmd
            .args([
                "server",
                "up",
                "--http",
                "127.0.0.1:0",
                "--api-http",
                "127.0.0.1:0",
                "--state-dir",
            ])
            .arg(sandbox.directory.path().join("plain-server"));
        let (plain_child, plain_ready) = spawn_ready(plain_cmd, Stdio::inherit()).await;
        assert!(plain_ready.get("webUrl").is_none());
        let http = reqwest::Client::new();
        let plain_url = plain_ready["serverUrl"].as_str().unwrap();
        assert_eq!(
            http.get(format!("{plain_url}/"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        stop(plain_child).await;

        // With --web, embedded assets, SPA fallback, strict headers, and /api/v1/whoami work.
        let mut web_cmd = command(&sandbox, "server-web");
        web_cmd
            .args([
                "server",
                "up",
                "--http",
                "127.0.0.1:0",
                "--api-http",
                "127.0.0.1:0",
                "--web",
                "--state-dir",
            ])
            .arg(sandbox.directory.path().join("web-server"));
        let (web_child, web_ready) = spawn_ready(web_cmd, Stdio::inherit()).await;
        let web_url = web_ready["webUrl"]
            .as_str()
            .expect("webUrl emitted when --web is enabled");
        let server_url = web_ready["serverUrl"]
            .as_str()
            .unwrap()
            .trim_end_matches('/');
        let admin_token = web_ready["adminToken"].as_str().unwrap();
        assert_eq!(web_url, format!("{server_url}/"));

        let root_resp = http.get(web_url).send().await.unwrap();
        assert_eq!(root_resp.status(), StatusCode::OK);
        assert!(
            root_resp
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        assert_eq!(
            root_resp
                .headers()
                .get("x-content-type-options")
                .unwrap()
                .to_str()
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            root_resp
                .headers()
                .get("referrer-policy")
                .unwrap()
                .to_str()
                .unwrap(),
            "no-referrer"
        );
        assert_eq!(
            root_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap(),
            "no-cache"
        );
        assert!(
            root_resp
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("default-src 'self'")
        );
        let html = root_resp.text().await.unwrap();
        assert!(html.contains("<div id=\"app\">"));

        // Hashed bundle asset is served with immutable cache headers.
        let asset_marker = "href=\"./";
        let asset_start = html
            .find(asset_marker)
            .expect("index.html references a hashed bundle asset")
            + asset_marker.len();
        let asset_rest = &html[asset_start..];
        let asset_end = asset_rest.find('"').expect("closing quote for asset URL");
        let asset_path = format!("/{}", &asset_rest[..asset_end]);
        let asset_resp = http
            .get(format!("{server_url}{asset_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(asset_resp.status(), StatusCode::OK);
        assert_eq!(
            asset_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap(),
            "public, max-age=31536000, immutable"
        );

        // SPA fallback serves HTML for client routes, never for /api/*.
        let spa_resp = http
            .get(format!("{server_url}/fleet"))
            .send()
            .await
            .unwrap();
        assert_eq!(spa_resp.status(), StatusCode::OK);
        assert_eq!(spa_resp.text().await.unwrap(), html);
        assert_eq!(
            http.get(format!("{server_url}/api/v1/does-not-exist"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );

        // /api/v1/whoami distinguishes admin, device, host (403), and invalid (401) tokens.
        let admin_whoami: Value = http
            .get(format!("{server_url}/api/v1/whoami"))
            .header(header::ORIGIN, server_url)
            .bearer_auth(admin_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(admin_whoami["role"], "admin");

        assert_eq!(
            http.get(format!("{server_url}/api/v1/whoami"))
                .bearer_auth("not-a-valid-token")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let control = MakaServerClient::new(server_url, TlsTrust::System).unwrap();
        let dev_invite = control
            .invite(admin_token, &invite_request(InviteRole::Device))
            .await
            .unwrap();
        let dev_id = DeviceIdentity::generate().unwrap();
        let dev_joined = control
            .join_device(&dev_invite.token, &dev_id, "Browser Client".into())
            .await
            .unwrap();
        let dev_whoami: Value = http
            .get(format!("{server_url}/api/v1/whoami"))
            .bearer_auth(&dev_joined.device_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(dev_whoami["role"], "device");
        assert_eq!(dev_whoami["displayName"], "Browser Client");

        let host_invite = control
            .invite(admin_token, &invite_request(InviteRole::Host))
            .await
            .unwrap();
        let host_id = DeviceIdentity::generate().unwrap();
        let host_joined = control
            .join_host(
                &host_invite.token,
                &host_id,
                "e".repeat(64).parse::<RegisteredRootId>().unwrap(),
                "Host Box".into(),
            )
            .await
            .unwrap();
        assert_eq!(
            http.get(format!("{server_url}/api/v1/whoami"))
                .bearer_auth(&host_joined.host_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Embedded --web accepts direct/proxied Bearer ticket calls without --web-origin while
        // withholding Access-Control-Allow-Origin from unlisted origins and requiring a valid
        // single-use ticket on WebSocket upgrades.
        let parsed_server = reqwest::Url::parse(server_url).unwrap();
        let localhost_origin = format!("http://localhost:{}", parsed_server.port().unwrap());
        let ticket_url = format!("{server_url}/api/v1/web/ticket");
        let ticket_body = serde_json::json!({ "rootId": "e".repeat(64) });
        let localhost_resp = http
            .post(&ticket_url)
            .header("origin", &localhost_origin)
            .bearer_auth(admin_token)
            .json(&ticket_body)
            .send()
            .await
            .unwrap();
        assert_eq!(
            localhost_resp.status(),
            StatusCode::OK,
            "loopback --web must accept same-port localhost origin"
        );
        assert!(
            localhost_resp
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
        let evil_preflight = http
            .request(reqwest::Method::OPTIONS, &ticket_url)
            .header("origin", "http://evil.example")
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "authorization, content-type",
            )
            .send()
            .await
            .unwrap();
        assert!(
            evil_preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "unlisted origin must not receive CORS permission"
        );
        let evil_ws = http
            .get(format!(
                "{server_url}/api/v1/web/ws?ticket={}",
                "0".repeat(64)
            ))
            .header("origin", "http://evil.example")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .send()
            .await
            .unwrap();
        assert_eq!(evil_ws.status(), StatusCode::UNAUTHORIZED);

        stop(web_child).await;

        // Non-loopback HTTP API is rejected by default and permitted only with --allow-insecure-http.
        let rejected = command(&sandbox, "server-non-loopback-rejected")
            .args([
                "server",
                "up",
                "--http",
                "0.0.0.0:0",
                "--api-http",
                "0.0.0.0:0",
                "--advertise-host",
                "127.0.0.1",
                "--web",
                "--state-dir",
            ])
            .arg(sandbox.directory.path().join("rejected-http"))
            .output()
            .await
            .unwrap();
        assert!(!rejected.status.success());

        let mut opt_in_cmd = command(&sandbox, "server-non-loopback-opt-in");
        opt_in_cmd
            .args([
                "server",
                "up",
                "--http",
                "0.0.0.0:0",
                "--api-http",
                "0.0.0.0:0",
                "--advertise-host",
                "127.0.0.1",
                "--allow-insecure-http",
                "--web",
                "--state-dir",
            ])
            .arg(sandbox.directory.path().join("opt-in-http"));
        let (opt_in_child, opt_in_ready) = spawn_ready(opt_in_cmd, Stdio::inherit()).await;
        let opt_in_web = opt_in_ready["webUrl"].as_str().unwrap();
        assert_eq!(
            http.get(opt_in_web).send().await.unwrap().status(),
            StatusCode::OK
        );
        stop(opt_in_child).await;
    })
    .await
    .expect("web_flag_serves_embedded_ui_with_csp_spa_fallback_and_whoami timed out");
}

#[tokio::test]
async fn builtin_server_enables_web_ui_enrolls_local_host_persists_across_restart_and_stops() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerState,
    };

    tokio::time::timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready, client) = start_host(&sandbox).await;
        let socket = Path::new(ready["socketPath"].as_str().unwrap());
        let epoch = client.epoch();

        // Pick two free ephemeral loopback ports.
        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        let initial = Client::builtin_server_status(socket, epoch).await.unwrap();
        assert_eq!(initial.state, BuiltinServerState::Stopped);
        assert_eq!(initial.config.bind_mode, BuiltinServerBindMode::Network);

        let enabled = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::LocalOnly,
                advertise_host: None,
                allow_insecure_http: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(enabled.state, BuiltinServerState::Running);
        let web_url = enabled.web_url.clone().expect("web_url when running");
        let server_url = enabled.server_url.clone().expect("server_url when running");
        let admin_token = enabled.admin_token.clone().expect("admin_token when running");

        let http = reqwest::Client::new();
        let html = http.get(&web_url).send().await.unwrap();
        assert_eq!(html.status(), StatusCode::OK);
        assert!(html.text().await.unwrap().contains(r#"<div id="app">"#));

        // Local Host must automatically enroll and appear online in its own directory.
        let dir_url = format!("{}/api/v1/directory", server_url.trim_end_matches('/'));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let dir: Value = http
                .get(&dir_url)
                .bearer_auth(&admin_token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let online = dir["hosts"]
                .as_array()
                .is_some_and(|hosts| hosts.iter().any(|h| h["online"] == true));
            if online {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "local Host did not come online in built-in Maka Server directory: {dir}"
            );
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        // Restart Host -> built-in server must auto-start with the same admin token and re-enroll.
        drop(client);
        stop(host_child).await;

        let (host_child_2, ready_2, client_2) = start_host(&sandbox).await;
        let socket_2 = Path::new(ready_2["socketPath"].as_str().unwrap());
        let epoch_2 = client_2.epoch();
        let restored = Client::builtin_server_status(socket_2, epoch_2).await.unwrap();
        assert_eq!(restored.state, BuiltinServerState::Running);
        assert_eq!(restored.admin_token.as_deref(), Some(admin_token.as_str()));
        assert_eq!(restored.web_url.as_deref(), Some(web_url.as_str()));
        assert_eq!(
            http.get(&web_url).send().await.unwrap().status(),
            StatusCode::OK
        );

        // Switching to a busy port fails cleanly and restores the previously running server.
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        let busy_err = Client::update_builtin_server(
            socket_2,
            epoch_2,
            BuiltinServerConfig {
                api_port: busy_port,
                ..restored.config.clone()
            },
        )
        .await;
        assert!(busy_err.is_err(), "binding an occupied port must fail");
        drop(occupied);
        let after_rollback = Client::builtin_server_status(socket_2, epoch_2).await.unwrap();
        assert_eq!(after_rollback.state, BuiltinServerState::Running);
        assert_eq!(
            http.get(&web_url).send().await.unwrap().status(),
            StatusCode::OK
        );

        // Network HTTPS mode persists TLS pin A; a failed update that also changes SANs must keep pin A usable.
        let net1 = Client::update_builtin_server(
            socket_2,
            epoch_2,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                advertise_host: Some("127.0.0.1".into()),
                allow_insecure_http: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(net1.state, BuiltinServerState::Running);
        let pin_a_hex = net1.cert_sha256.clone().expect("pin A");
        let net1_server_url = net1.server_url.clone().expect("net1 server_url");

        let occupied_tls = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let busy_tls_port = occupied_tls.local_addr().unwrap().port();
        // Use an advertise_host outside the default SAN list ("127.0.0.1", "localhost") so
        // candidate cert rotation is genuinely triggered, then fail bind on an occupied port.
        let failed_san_update = Client::update_builtin_server(
            socket_2,
            epoch_2,
            BuiltinServerConfig {
                api_port: busy_tls_port,
                advertise_host: Some("maka-rotated.local".into()),
                ..net1.config.clone()
            },
        )
        .await;
        assert!(
            failed_san_update.is_err(),
            "SAN change onto an occupied port must fail"
        );
        drop(occupied_tls);

        let after_san_rollback = Client::builtin_server_status(socket_2, epoch_2).await.unwrap();
        assert_eq!(after_san_rollback.state, BuiltinServerState::Running);
        assert_eq!(
            after_san_rollback.cert_sha256.as_deref(),
            Some(pin_a_hex.as_str()),
            "failed SAN update must preserve previous TLS pin A"
        );
        let mut pin_a = [0u8; 32];
        hex::decode_to_slice(&pin_a_hex, &mut pin_a).unwrap();
        let pin_a_client =
            MakaServerClient::new(&net1_server_url, TlsTrust::LeafSha256(pin_a)).unwrap();
        if let Err(err) = pin_a_client.directory(&admin_token).await {
            panic!("paired clients holding old pin A must still connect after failed SAN update: {err}");
        }

        // Successful Network HTTPS SAN rotation to a new non-default SAN commits a new cert pin.
        let net2 = Client::update_builtin_server(
            socket_2,
            epoch_2,
            BuiltinServerConfig {
                advertise_host: Some("maka-rotated.local".into()),
                ..net1.config.clone()
            },
        )
        .await
        .unwrap();
        assert_eq!(net2.state, BuiltinServerState::Running);
        let pin_b_hex = net2.cert_sha256.clone().expect("rotated pin B");
        assert_ne!(
            pin_b_hex, pin_a_hex,
            "switching to a non-default SAN must genuinely rotate the self-signed certificate"
        );

        // Disabling stops the built-in server cleanly and releases the port.
        let stopped = Client::update_builtin_server(
            socket_2,
            epoch_2,
            BuiltinServerConfig {
                enabled: false,
                ..net2.config
            },
        )
        .await
        .unwrap();
        assert_eq!(stopped.state, BuiltinServerState::Stopped);
        assert!(http.get(&web_url).send().await.is_err());

        drop(client_2);
        stop(host_child_2).await;

        // Disarmed config (enabled: false) paired with a persisted candidate TLS file on disk must
        // stay Stopped across a cold Host restart and never publish Running.
        assert!(sandbox.root.join("maka-server/server-tls.json").is_file());
        let (host_child_3, ready_3, client_3) = start_host(&sandbox).await;
        let socket_3 = Path::new(ready_3["socketPath"].as_str().unwrap());
        let epoch_3 = client_3.epoch();
        let after_disarmed_restart = Client::builtin_server_status(socket_3, epoch_3)
            .await
            .unwrap();
        assert_eq!(after_disarmed_restart.state, BuiltinServerState::Stopped);
        assert!(after_disarmed_restart.cert_sha256.is_none());

        // Desktop settings >= CLI parity: validation rejects invalid combos and supports custom IP + headless/no-mirror.
        assert!(
            Client::update_builtin_server(
                socket_3,
                epoch_3,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::LocalOnly,
                    quic_port: Some(relay_port),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "QUIC port must be rejected without HTTPS"
        );
        assert!(
            Client::update_builtin_server(
                socket_3,
                epoch_3,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::Network,
                    tls_cert_path: Some("/nonexistent/cert.pem".into()),
                    tls_key_path: None,
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "custom TLS cert without key must be rejected"
        );
        let custom_headless = Client::update_builtin_server(
            socket_3,
            epoch_3,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Custom,
                bind_ip: Some("127.0.0.1".into()),
                web_enabled: false,
                mirror_enabled: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(custom_headless.state, BuiltinServerState::Running);
        assert!(custom_headless.web_url.is_none(), "web_enabled=false must omit web_url");
        assert!(custom_headless.server_url.is_some());

        use maka_host_runtime::application::host::{
            PeerPairingOptions,
            remote_access::{DirectoryRole, PathSource, RelayAuthUpdate, RemoteAccessUpdate, RemoteRelayUpdate},
        };
        let relay = maka_remote_transport::server::RelayServer::bind(
            Some("127.0.0.1:0".parse().unwrap()), None, None, None, None,
        ).await.unwrap();
        let update = |addr| RemoteAccessUpdate {
            enabled: true,
            relay_only: true,
            relays: vec![RemoteRelayUpdate {
                endpoint: maka_remote_pairing::RelayEndpoint {
                    url: format!("http://{addr}/"),
                    quic_port: None,
                    cert_sha256: None,
                },
                ca_der_path: None,
                auth: RelayAuthUpdate::Keep,
            }],
        };
        let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        Client::update_remote_access(socket_3, epoch_3, update(unused)).await.unwrap();
        loop {
            let status = Client::remote_access_status(socket_3, epoch_3, None).await.unwrap();
            assert_eq!(status.builtin_status.state, BuiltinServerState::Running);
            if status.paths.iter().any(|p| p.source == PathSource::ServerDefault && p.error.is_some()) {
                assert!(status.pairing_paths.is_empty());
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let valid = update(relay.http_addr().unwrap());
        let endpoint = valid.relays[0].endpoint.clone();
        Client::update_remote_access(socket_3, epoch_3, valid).await.unwrap();
        loop {
            let status = Client::remote_access_status(socket_3, epoch_3, None).await.unwrap();
            assert_eq!(status.directory_role, DirectoryRole::Builtin);
            if status.server_devices.is_some() && !status.pairing_paths.is_empty() {
                assert_eq!(status.pairing_paths, [PathSource::ServerDefault]);
                assert_eq!(status.connected_relays, [endpoint.url.as_str()]);
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let pairing = Client::prepare_peer_pairing(socket_3, epoch_3, PeerPairingOptions {
            host_name: "Desktop".into(), label: None, ttl_secs: None,
        }).await.unwrap();
        assert_eq!(pairing.relays, [endpoint]);

        drop(client_3);
        stop(host_child_3).await;

        // Cold restart while the saved built-in server port is occupied must immediately report
        // Error (not stale default Stopped) on the first status query after Host ready.
        let occupied = std::net::TcpListener::bind(("127.0.0.1", api_port)).unwrap();
        let (host_child_4, ready_4, client_4) = start_host(&sandbox).await;
        let socket_4 = Path::new(ready_4["socketPath"].as_str().unwrap());
        let epoch_4 = client_4.epoch();
        let failed_on_launch = Client::builtin_server_status(socket_4, epoch_4)
            .await
            .unwrap();
        assert_eq!(failed_on_launch.state, BuiltinServerState::Error);
        assert!(
            failed_on_launch.error.is_some(),
            "port conflict on cold launch must report an error message"
        );
        drop(occupied);
        drop(client_4);
        stop(host_child_4).await;
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("builtin_server_enables_web_ui_enrolls_local_host_persists_across_restart_and_stops timed out");
}

#[tokio::test]
async fn storage_management_enforces_retention_pause_exclusions_orphans_and_compact() {
    use maka_remote_transport::maka_server::{
        ExcludeSessionRequest, HostMirrorPauseRequest, InviteRequest, MakaServer, MakaServerConfig,
        MirrorActivity, MirrorDelta, MirrorHistory, MirrorMessage, MirrorMessagePart, MirrorPush,
        MirrorPushed, MirrorSession, MirrorSessionKind, PruneOrphansRequest, RestoreSessionRequest,
        StorageHostStatus, StoragePolicyPreviewRequest, StoragePolicyUpdateRequest,
    };

    tokio::time::timeout(Duration::from_secs(45), async {
        let state = tempfile::tempdir().unwrap();
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            state_dir: state.path().to_owned(),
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
            admin_token: Some("maka_adm_storage_test_token_0000000001".into()),
            notify_webhook: None,
            limits: Default::default(),
            web_origins: Vec::new(),
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: maka_remote_transport::maka_server::ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        })
        .await
        .unwrap();

        let admin = "maka_adm_storage_test_token_0000000001";
        let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();

        let enroll_host = |name: &str| {
            let client = client.clone();
            let name = name.to_owned();
            async move {
                let invite = client
                    .invite(
                        admin,
                        &InviteRequest {
                            role: InviteRole::Host,
                            label: Some(name.clone()),
                            ttl_secs: 60,
                            max_uses: 1,
                            control: false,
                        },
                    )
                    .await
                    .unwrap();
                let id = DeviceIdentity::generate().unwrap();
                let root_id: RegisteredRootId = format!(
                    "{}{}",
                    uuid::Uuid::new_v4().simple(),
                    uuid::Uuid::new_v4().simple()
                )
                .parse()
                .unwrap();
                let joined = client
                    .join_host(&invite.token, &id, root_id.clone(), name)
                    .await
                    .unwrap();
                (root_id, joined.host_token)
            }
        };

        let (root_a, token_a) = enroll_host("Workstation A").await;
        let (root_b, token_b) = enroll_host("Retired Laptop B").await;
        let (root_c, token_c) = enroll_host("Temp Host C").await;

        // Non-admin host token must be rejected from /api/v1/storage (403 Forbidden).
        assert!(client.storage_overview(&token_a).await.is_err());

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let day_ms: u64 = 86_400_000;

        let push_session =
            |token: &str, prev: Option<uuid::Uuid>, session: MirrorSession, body: String| {
                let client = client.clone();
                let token = token.to_owned();
                async move {
                    let c1 = uuid::Uuid::new_v4();
                    let sid = session.session_id.clone();
                    let r1 = client
                        .mirror_push(
                            &token,
                            &MirrorPush::Update {
                                previous_cursor: prev,
                                cursor: c1,
                                delta: Box::new(MirrorDelta {
                                    sessions: vec![session],
                                    history: Some(MirrorHistory {
                                        session_id: sid,
                                        messages: vec![MirrorMessagePart {
                                            message: MirrorMessage {
                                                message_id: "m-1".into(),
                                                sequence: 0,
                                                role: "assistant".into(),
                                                body_text: body,
                                                created_at_ms: Some(now_ms),
                                            },
                                            offset: 0,
                                        }],
                                        truncate_after: Some(0),
                                        source_digest: None,
                                    }),
                                    ..Default::default()
                                }),
                            },
                        )
                        .await
                        .unwrap();
                    assert!(matches!(r1, MirrorPushed::Applied { cursor } if cursor == c1));
                    c1
                }
            };

        let mk_sess =
            |id: &str, title: &str, activity: MirrorActivity, archived: bool, updated: u64| {
                MirrorSession {
                    session_id: id.into(),
                    project_id: None,
                    title: title.into(),
                    kind: MirrorSessionKind::Agent,
                    activity,
                    archived,
                    pending_approvals_count: 0,
                    updated_at_ms: updated,
                }
            };

        // Host A: 4 sessions (giant recent, 60d old idle, recent archived idle, 60d old ACTIVE).
        let mut cur_a = None;
        cur_a = Some(
            push_session(
                &token_a,
                cur_a,
                mk_sess(
                    "s-giant",
                    "Giant Debug Log",
                    MirrorActivity::Idle,
                    false,
                    now_ms,
                ),
                "x".repeat(64 * 1024),
            )
            .await,
        );
        cur_a = Some(
            push_session(
                &token_a,
                cur_a,
                mk_sess(
                    "s-old-idle",
                    "Old Idle Chat",
                    MirrorActivity::Idle,
                    false,
                    now_ms - 60 * day_ms,
                ),
                "old idle body".repeat(100),
            )
            .await,
        );
        cur_a = Some(
            push_session(
                &token_a,
                cur_a,
                mk_sess(
                    "s-archived",
                    "Archived Thread",
                    MirrorActivity::Idle,
                    true,
                    now_ms,
                ),
                "archived body".repeat(100),
            )
            .await,
        );
        cur_a = Some(
            push_session(
                &token_a,
                cur_a,
                mk_sess(
                    "s-old-active",
                    "Running Long Task",
                    MirrorActivity::Working,
                    false,
                    now_ms - 60 * day_ms,
                ),
                "running body".repeat(100),
            )
            .await,
        );

        // Host B: 1 session with a 2-part logical message (must count as 1 logical message, not 2).
        let cur_b = uuid::Uuid::new_v4();
        assert!(matches!(
            client
                .mirror_push(
                    &token_b,
                    &MirrorPush::Update {
                        previous_cursor: None,
                        cursor: cur_b,
                        delta: Box::new(MirrorDelta {
                            sessions: vec![mk_sess(
                                "s-b1",
                                "Laptop B Notes",
                                MirrorActivity::Idle,
                                false,
                                now_ms,
                            )],
                            history: Some(MirrorHistory {
                                session_id: "s-b1".into(),
                                messages: vec![
                                    MirrorMessagePart {
                                        message: MirrorMessage {
                                            message_id: "m-multi".into(),
                                            sequence: 0,
                                            role: "assistant".into(),
                                            body_text: "b".repeat(4096),
                                            created_at_ms: Some(now_ms),
                                        },
                                        offset: 0,
                                    },
                                    MirrorMessagePart {
                                        message: MirrorMessage {
                                            message_id: "m-multi".into(),
                                            sequence: 1,
                                            role: "assistant".into(),
                                            body_text: "b".repeat(4096),
                                            created_at_ms: Some(now_ms),
                                        },
                                        offset: 4096,
                                    },
                                ],
                                truncate_after: Some(1),
                                    source_digest: None,
                            }),
                            ..Default::default()
                        }),
                    },
                )
                .await
                .unwrap(),
            MirrorPushed::Applied { cursor } if cursor == cur_b
        ));
        let cur_c = push_session(
            &token_c,
            None,
            mk_sess("s-c1", "Temp C Notes", MirrorActivity::Idle, false, now_ms),
            "c".repeat(4096),
        )
        .await;

        // 1. Overview reflects all 3 hosts, logical message count (6), and ranks Giant Debug Log #1.
        let ov1 = client.storage_overview(admin).await.unwrap();
        assert_eq!(ov1.total_sessions, 6);
        assert_eq!(ov1.total_messages, 6);
        assert_eq!(ov1.archived_sessions, 1);
        assert_eq!(ov1.orphan_host_count, 0);
        assert_eq!(ov1.largest_sessions[0].session_id, "s-giant");
        assert_eq!(ov1.largest_sessions[0].host_display_name, "Workstation A");

        // 2. Dry-run preview matches old idle + archived (2), protects old active (1), deletes nothing.
        let preview = client
            .storage_policy_preview(
                admin,
                &StoragePolicyPreviewRequest {
                    retention_days: Some(30),
                    preserve_retention: false,
                    exclude_archived: Some(true),
                },
            )
            .await
            .unwrap();
        assert_eq!(preview.matching_sessions, 2);
        assert_eq!(preview.protected_active_sessions, 1);
        assert_eq!(
            client.storage_overview(admin).await.unwrap().total_sessions,
            6
        );

        // 3. Apply policy: prunes the 2 sessions, keeps active old session, and blocks legacy re-upload!
        let pol_res = client
            .storage_update_policy(
                admin,
                &StoragePolicyUpdateRequest {
                    retention_days: Some(30),
                    preserve_retention: false,
                    exclude_archived: Some(true),
                    compact: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(pol_res.removed_sessions, 2);
        assert_eq!(
            client.storage_overview(admin).await.unwrap().total_sessions,
            4
        );

        // Policy update must rotate synced_cursor so online Hosts reconcile cleanly.
        let sync_after_policy = client.mirror_sync(&token_a, cur_a).await.unwrap();
        assert!(
            sync_after_policy.inventory.is_some(),
            "policy update must rotate synced_cursor to trigger inventory reconciliation"
        );
        assert_ne!(sync_after_policy.cursor, cur_a);
        cur_a = sync_after_policy.cursor;

        // Even if an older Host pushes an expired/archived session, Server filters it silently while advancing cursor!
        cur_a = Some(
            push_session(
                &token_a,
                cur_a,
                mk_sess(
                    "s-old-reupload",
                    "Should Be Filtered",
                    MirrorActivity::Idle,
                    false,
                    now_ms - 90 * day_ms,
                ),
                "ignored".into(),
            )
            .await,
        );
        assert_eq!(
            client.storage_overview(admin).await.unwrap().total_sessions,
            4
        );

        // 4. Exclude giant session -> rotates cursor, records title, blocks re-upload -> then restore rotates cursor!
        let ex_res = client
            .storage_exclude_session(
                admin,
                &ExcludeSessionRequest {
                    root_id: root_a.clone(),
                    session_id: "s-giant".into(),
                    compact: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(ex_res.removed_sessions, 1);
        let sync_after_ex = client.mirror_sync(&token_a, cur_a).await.unwrap();
        assert!(
            sync_after_ex.inventory.is_some(),
            "exclude must rotate synced_cursor"
        );
        cur_a = sync_after_ex.cursor;

        let ov_ex = client.storage_overview(admin).await.unwrap();
        assert_eq!(ov_ex.total_sessions, 3);
        assert_eq!(ov_ex.excluded_sessions.len(), 1);
        assert_eq!(ov_ex.excluded_sessions[0].title, "Giant Debug Log");

        cur_a = Some(
            push_session(
                &token_a,
                cur_a,
                mk_sess(
                    "s-giant",
                    "Giant Debug Log",
                    MirrorActivity::Idle,
                    false,
                    now_ms,
                ),
                "reupload attempt".into(),
            )
            .await,
        );
        assert_eq!(
            client.storage_overview(admin).await.unwrap().total_sessions,
            3,
            "excluded session must not re-enter mirror on push"
        );

        let restored = client
            .storage_restore_session(
                admin,
                &RestoreSessionRequest {
                    root_id: root_a.clone(),
                    session_id: "s-giant".into(),
                },
            )
            .await
            .unwrap();
        assert!(restored.restored);
        let sync_after_restore = client.mirror_sync(&token_a, cur_a).await.unwrap();
        assert!(
            sync_after_restore.inventory.is_some(),
            "restore must rotate synced_cursor so online Host re-uploads full transcript"
        );
        cur_a = sync_after_restore.cursor;
        let _ = cur_a;

        // 5. Pause with keep_existing blocks additive writes while STILL honoring Host privacy retractions!
        client
            .storage_set_host_pause(
                admin,
                &root_c,
                &HostMirrorPauseRequest {
                    paused: true,
                    purge_existing: false,
                    compact: false,
                },
            )
            .await
            .unwrap();
        let c_paused = client.mirror_sync(&token_c, Some(cur_c)).await.unwrap();
        assert!(c_paused.policy.as_ref().is_some_and(|p| p.paused));
        // Additive push while paused is dropped, but removed_session_ids retraction succeeds!
        let c_next = uuid::Uuid::new_v4();
        let retracted = client
            .mirror_push(
                &token_c,
                &MirrorPush::Update {
                    previous_cursor: c_paused.cursor,
                    cursor: c_next,
                    delta: Box::new(MirrorDelta {
                        removed_session_ids: vec!["s-c1".into()],
                        sessions: vec![mk_sess(
                            "s-c2-blocked",
                            "Blocked Additive",
                            MirrorActivity::Idle,
                            false,
                            now_ms,
                        )],
                        ..Default::default()
                    }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(retracted, MirrorPushed::Applied { cursor } if cursor == c_next));
        let ov_c_retracted = client.storage_overview(admin).await.unwrap();
        let host_c_summary = ov_c_retracted
            .hosts
            .iter()
            .find(|h| h.root_id == root_c.as_str())
            .unwrap();
        assert_eq!(
            host_c_summary.session_count, 0,
            "privacy retraction must delete existing session while paused and drop additive writes"
        );
        // Resume Host C and confirm synced_cursor rotates so Host C reconciles cleanly.
        client
            .storage_set_host_pause(
                admin,
                &root_c,
                &HostMirrorPauseRequest {
                    paused: false,
                    purge_existing: false,
                    compact: false,
                },
            )
            .await
            .unwrap();
        let c_resumed = client.mirror_sync(&token_c, Some(c_next)).await.unwrap();
        assert!(
            c_resumed.inventory.is_some(),
            "resume must rotate synced_cursor"
        );
        let _ = push_session(
            &token_c,
            c_resumed.cursor,
            mk_sess("s-c1", "Temp C Notes", MirrorActivity::Idle, false, now_ms),
            "c".repeat(4096),
        )
        .await;

        // 6. Guard: deleting active unpaused Host A fails with 409; pausing & clearing succeeds and blocks pushes!
        assert!(
            client
                .storage_delete_host(admin, &root_a, true)
                .await
                .is_err()
        );
        let pause_res = client
            .storage_set_host_pause(
                admin,
                &root_a,
                &HostMirrorPauseRequest {
                    paused: true,
                    purge_existing: true,
                    compact: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(pause_res.removed_roots, 1);
        let sync_paused = client.mirror_sync(&token_a, None).await.unwrap();
        assert!(sync_paused.policy.as_ref().is_some_and(|p| p.paused));

        // Legacy push while paused must store zero sessions!
        let _ = push_session(
            &token_a,
            sync_paused.cursor,
            mk_sess(
                "s-while-paused",
                "Blocked",
                MirrorActivity::Idle,
                false,
                now_ms,
            ),
            "blocked".into(),
        )
        .await;
        let ov_paused = client.storage_overview(admin).await.unwrap();
        let host_a_summary = ov_paused
            .hosts
            .iter()
            .find(|h| h.root_id == root_a.as_str())
            .unwrap();
        assert!(host_a_summary.mirror_paused);
        assert_eq!(host_a_summary.session_count, 0);

        // Resume Host A.
        client
            .storage_set_host_pause(
                admin,
                &root_a,
                &HostMirrorPauseRequest {
                    paused: false,
                    purge_existing: false,
                    compact: false,
                },
            )
            .await
            .unwrap();
        let sync_resumed = client.mirror_sync(&token_a, None).await.unwrap();
        assert!(sync_resumed.policy.as_ref().is_some_and(|p| !p.paused));

        // 7. Revoke Host B without purge -> shows as orphan -> prune-orphans clears it!
        client.revoke_host(admin, root_b.clone()).await.unwrap();
        let ov_orphan = client.storage_overview(admin).await.unwrap();
        assert_eq!(ov_orphan.orphan_host_count, 1);
        let host_b = ov_orphan
            .hosts
            .iter()
            .find(|h| h.root_id == root_b.as_str())
            .unwrap();
        assert_eq!(host_b.status, StorageHostStatus::Revoked);

        let prune_res = client
            .storage_prune_orphans(admin, &PruneOrphansRequest { compact: true })
            .await
            .unwrap();
        assert_eq!(prune_res.removed_roots, 1);
        assert_eq!(
            client
                .storage_overview(admin)
                .await
                .unwrap()
                .orphan_host_count,
            0
        );

        // 8. Control device MUST be rejected (403) before revoking when purge_mirror=true!
        let ctrl_invite = client
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Device,
                    label: Some("Control Tablet".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: true,
                },
            )
            .await
            .unwrap();
        let ctrl_joined = client
            .join_device(
                &ctrl_invite.token,
                &DeviceIdentity::generate().unwrap(),
                "Control Tablet".into(),
            )
            .await
            .unwrap();
        assert!(
            client
                .revoke_host_with_options(&ctrl_joined.device_token, root_c.clone(), true)
                .await
                .is_err(),
            "Control device must not be allowed to revoke_host with purge_mirror=true"
        );
        let dir_after_denied = client.directory(admin).await.unwrap();
        assert!(
            dir_after_denied.hosts.iter().any(|h| h.root_id == root_c),
            "failed purge_mirror authorization must NOT revoke the host as a side effect"
        );

        // 9. Admin revoke Host C WITH purge_mirror=true -> immediately clears Host C's mirror!
        client
            .revoke_host_with_options(admin, root_c.clone(), true)
            .await
            .unwrap();
        let ov_final = client.storage_overview(admin).await.unwrap();
        assert_eq!(ov_final.orphan_host_count, 0);
        assert_eq!(ov_final.total_sessions, 0);

        // 10. Explicit compact endpoint works cleanly.
        let compact_res = client.storage_compact(admin).await.unwrap();
        assert!(compact_res.bytes_after <= compact_res.bytes_before);

        server.shutdown().await.unwrap();
    })
    .await
    .expect("storage_management_enforces_retention_pause_exclusions_orphans_and_compact timed out");
}

#[cfg(unix)]
#[tokio::test]
async fn builtin_server_custom_pem_dns_state_dir_guards_and_relay_token_redaction() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerState,
    };

    tokio::time::timeout(Duration::from_secs(45), async {
        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready, client) = start_host(&sandbox).await;
        let socket = Path::new(ready["socketPath"].as_str().unwrap());
        let epoch = client.epoch();

        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        // 1. Relative state_dir must be rejected.
        assert!(
            Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    state_dir: Some("relative/server-state".into()),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "relative custom state_dir must be rejected"
        );

        // 2. Existing CLI server state_dir containing server.sqlite without builtin-admin.token must be rejected.
        let cli_dir = tempfile::tempdir().unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(cli_dir.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        std::fs::write(cli_dir.path().join("server.sqlite"), b"existing-cli-db").unwrap();
        assert!(
            Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    state_dir: Some(cli_dir.path().display().to_string()),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "built-in server must refuse to take over a standalone CLI server.sqlite directory"
        );
        assert!(
            !cli_dir.path().join("builtin-admin.token").exists(),
            "refused takeover must not create builtin-admin.token"
        );

        // 3. Domain-only custom PEM cert (no 127.0.0.1 SAN) + relay_auth_token redaction & keep/clear!
        let pem_dir = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["maka.example.com".to_owned()]).unwrap();
        let cert_path = pem_dir.path().join("cert.pem");
        let key_path = pem_dir.path().join("key.pem");
        std::fs::write(&cert_path, cert.cert.pem()).unwrap();
        std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();

        let started = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Custom,
                bind_ip: Some("127.0.0.1".into()),
                advertise_host: Some("maka.example.com".into()),
                tls_cert_path: Some(cert_path.display().to_string()),
                tls_key_path: Some(key_path.display().to_string()),
                relay_auth_token: Some("secret-relay-bearer-1234".into()),
                ..Default::default()
            },
        )
        .await
        .expect("custom domain PEM cert must enroll local Host cleanly via local_override");
        assert_eq!(started.state, BuiltinServerState::Running);
        assert!(started.has_relay_auth_token);
        assert!(
            started.config.relay_auth_token.is_none(),
            "relay_auth_token must be redacted over IPC"
        );

        // Updating an unrelated field without resending token must preserve has_relay_auth_token.
        let kept = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                mirror_enabled: false,
                ..started.config.clone()
            },
        )
        .await
        .unwrap();
        assert_eq!(kept.state, BuiltinServerState::Running);
        assert!(kept.has_relay_auth_token);
        assert!(kept.config.relay_auth_token.is_none());

        // Explicit clear removes the relay auth token.
        let cleared = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                relay_auth_token_clear: true,
                ..kept.config.clone()
            },
        )
        .await
        .unwrap();
        assert_eq!(cleared.state, BuiltinServerState::Running);
        assert!(!cleared.has_relay_auth_token);

        drop(client);
        stop(host_child).await;
    })
    .await
    .expect("builtin_server_custom_pem_dns_state_dir_guards_and_relay_token_redaction timed out");
}

#[tokio::test]
async fn storage_archive_unarchive_outbox_replay_and_atomic_partial_policy() {
    use maka_remote_transport::maka_server::{
        InviteRequest, MakaServer, MakaServerConfig, MirrorActivity, MirrorDelta, MirrorHistory,
        MirrorMessage, MirrorMessagePart, MirrorPush, MirrorPushed, MirrorSession,
        MirrorSessionKind, StoragePolicyUpdateRequest,
    };

    tokio::time::timeout(Duration::from_secs(45), async {
        let state = tempfile::tempdir().unwrap();
        let admin = "maka_adm_round3_storage_test_token_001";
        let bind_server = |dir: &Path| {
            let dir = dir.to_owned();
            async move {
                MakaServer::bind(MakaServerConfig {
                    state_dir: dir,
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
                    admin_token: Some(admin.into()),
                    notify_webhook: None,
                    limits: Default::default(),
                    web_origins: Vec::new(),
                    web_limits: Default::default(),
                    version: env!("CARGO_PKG_VERSION").into(),
                    updates: maka_remote_transport::maka_server::ServerUpdates::Development,
                    web_ui: None,
                    allow_insecure_http: false,
                })
                .await
                .unwrap()
            }
        };

        let (server, ready) = bind_server(state.path()).await;
        let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();

        let invite = client
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Host,
                    label: Some("Archive Host".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                },
            )
            .await
            .unwrap();
        let root_id: RegisteredRootId = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        )
        .parse()
        .unwrap();
        let host_identity = DeviceIdentity::generate().unwrap();
        let host_token = client
            .join_host(
                &invite.token,
                &host_identity,
                root_id.clone(),
                "Archive Host".into(),
            )
            .await
            .unwrap()
            .host_token;

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        // 1. Atomic partial policy merge: set retention=30, then patch exclude_archived=true with preserve_retention=true.
        client
            .storage_update_policy(
                admin,
                &StoragePolicyUpdateRequest {
                    retention_days: Some(30),
                    preserve_retention: false,
                    exclude_archived: Some(false),
                    compact: false,
                },
            )
            .await
            .unwrap();
        client
            .storage_update_policy(
                admin,
                &StoragePolicyUpdateRequest {
                    retention_days: None,
                    preserve_retention: true,
                    exclude_archived: Some(true),
                    compact: false,
                },
            )
            .await
            .unwrap();
        let ov_pol = client.storage_overview(admin).await.unwrap();
        assert_eq!(ov_pol.policy.retention_days, Some(30));
        assert!(ov_pol.policy.exclude_archived);

        // 1b. Normal 2-step push (metadata-only followed immediately by history) of multiple new
        //     sessions under an active retention/archive policy MUST NOT rotate synced_cursor or
        //     cause CursorMismatch!
        let mut norm_cursor = client.mirror_sync(&host_token, None).await.unwrap().cursor;
        for sid in ["s-norm-1", "s-norm-2"] {
            let c_meta = uuid::Uuid::new_v4();
            assert!(matches!(
                client
                    .mirror_push(
                        &host_token,
                        &MirrorPush::Update {
                            previous_cursor: norm_cursor,
                            cursor: c_meta,
                            delta: Box::new(MirrorDelta {
                                sessions: vec![MirrorSession {
                                    session_id: sid.into(),
                                    project_id: None,
                                    title: sid.into(),
                                    kind: MirrorSessionKind::Agent,
                                    activity: MirrorActivity::Idle,
                                    archived: false,
                                    pending_approvals_count: 0,
                                    updated_at_ms: now_ms,
                                }],
                                history: None,
                                ..Default::default()
                            }),
                        },
                    )
                    .await
                    .unwrap(),
                MirrorPushed::Applied { cursor } if cursor == c_meta
            ));
            let c_hist = uuid::Uuid::new_v4();
            assert!(
                matches!(
                    client
                        .mirror_push(
                            &host_token,
                            &MirrorPush::Update {
                                previous_cursor: Some(c_meta),
                                cursor: c_hist,
                                delta: Box::new(MirrorDelta {
                                    history: Some(MirrorHistory {
                                        session_id: sid.into(),
                                        messages: vec![MirrorMessagePart {
                                            message: MirrorMessage {
                                                message_id: format!("m-{sid}"),
                                                sequence: 0,
                                                role: "assistant".into(),
                                                body_text: format!("hello from {sid}"),
                                                created_at_ms: Some(now_ms),
                                            },
                                            offset: 0,
                                        }],
                                        truncate_after: Some(0),
                                    source_digest: None,
                                    }),
                                    ..Default::default()
                                }),
                            },
                        )
                        .await
                        .unwrap(),
                    MirrorPushed::Applied { cursor } if cursor == c_hist
                ),
                "normal 2-step metadata->history push must NOT trigger CursorMismatch under active policy"
            );
            norm_cursor = Some(c_hist);
        }
        assert!(
            client
                .mirror_sync(&host_token, norm_cursor)
                .await
                .unwrap()
                .inventory
                .is_none(),
            "normal 2-step pushes must keep synced_cursor stable"
        );

        // 2. Upload normal session with transcript -> archive it -> verify server deletes it AND rotates cursor ->
        //    reconcile drops it from inventory -> unarchive re-uploads full transcript!
        let sync0 = client.mirror_sync(&host_token, None).await.unwrap();
        let c1 = uuid::Uuid::new_v4();
        let original_body = "Important historical transcript prefix.";
        assert!(matches!(
            client
                .mirror_push(
                    &host_token,
                    &MirrorPush::Update {
                        previous_cursor: sync0.cursor,
                        cursor: c1,
                        delta: Box::new(MirrorDelta {
                            sessions: vec![MirrorSession {
                                session_id: "s-arch".into(),
                                project_id: None,
                                title: "Archive Cycle".into(),
                                kind: MirrorSessionKind::Agent,
                                activity: MirrorActivity::Idle,
                                archived: false,
                                pending_approvals_count: 0,
                                updated_at_ms: now_ms,
                            }],
                            history: Some(MirrorHistory {
                                session_id: "s-arch".into(),
                                messages: vec![MirrorMessagePart {
                                    message: MirrorMessage {
                                        message_id: "m-arch-1".into(),
                                        sequence: 0,
                                        role: "assistant".into(),
                                        body_text: original_body.into(),
                                        created_at_ms: Some(now_ms),
                                    },
                                    offset: 0,
                                }],
                                truncate_after: Some(0),
                                    source_digest: None,
                            }),
                            ..Default::default()
                        }),
                    },
                )
                .await
                .unwrap(),
            MirrorPushed::Applied { cursor } if cursor == c1
        ));

        // Host sends metadata transition archived=true under exclude_archived=true.
        let c2 = uuid::Uuid::new_v4();
        assert!(matches!(
            client
                .mirror_push(
                    &host_token,
                    &MirrorPush::Update {
                        previous_cursor: Some(c1),
                        cursor: c2,
                        delta: Box::new(MirrorDelta {
                            sessions: vec![MirrorSession {
                                session_id: "s-arch".into(),
                                project_id: None,
                                title: "Archive Cycle".into(),
                                kind: MirrorSessionKind::Agent,
                                activity: MirrorActivity::Idle,
                                archived: true,
                                pending_approvals_count: 0,
                                updated_at_ms: now_ms + 1,
                            }],
                            ..Default::default()
                        }),
                    },
                )
                .await
                .unwrap(),
            MirrorPushed::Applied { cursor } if cursor == c2
        ));
        // Transcript must be gone immediately, and synced_cursor must have rotated away from c2!
        assert!(
            client
                .mirror_transcript(admin, &root_id, "s-arch", None, None)
                .await
                .is_err(),
            "archived session must be removed from mirror immediately"
        );
        let sync_after_arch = client.mirror_sync(&host_token, Some(c2)).await.unwrap();
        let inv = sync_after_arch
            .inventory
            .expect("deleting an existing session by policy must rotate synced_cursor");
        assert!(
            !inv.session_ids.iter().any(|id| id == "s-arch"),
            "archived session must be absent from reconciled inventory"
        );

        // 2b. Legacy Host full cycle: WHILE STILL ARCHIVED, a legacy Host (unaware of server_policy)
        //     pushes s-arch(archived=true) + history again and caches HistoryState. Server must drop both
        //     and NOT spin synced_cursor while archived.
        let c_still_arch = uuid::Uuid::new_v4();
        assert!(matches!(
            client
                .mirror_push(
                    &host_token,
                    &MirrorPush::Update {
                        previous_cursor: sync_after_arch.cursor,
                        cursor: c_still_arch,
                        delta: Box::new(MirrorDelta {
                            sessions: vec![MirrorSession {
                                session_id: "s-arch".into(),
                                project_id: None,
                                title: "Archive Cycle".into(),
                                kind: MirrorSessionKind::Agent,
                                activity: MirrorActivity::Idle,
                                archived: true,
                                pending_approvals_count: 0,
                                updated_at_ms: now_ms + 1,
                            }],
                            history: Some(MirrorHistory {
                                session_id: "s-arch".into(),
                                messages: vec![MirrorMessagePart {
                                    message: MirrorMessage {
                                        message_id: "m-arch-1".into(),
                                        sequence: 0,
                                        role: "assistant".into(),
                                        body_text: original_body.into(),
                                        created_at_ms: Some(now_ms),
                                    },
                                    offset: 0,
                                }],
                                truncate_after: Some(0),
                                    source_digest: None,
                            }),
                            ..Default::default()
                        }),
                    },
                )
                .await
                .unwrap(),
            MirrorPushed::Applied { cursor } if cursor == c_still_arch
        ));
        let sync_still_arch = client
            .mirror_sync(&host_token, Some(c_still_arch))
            .await
            .unwrap();
        assert!(
            sync_still_arch.inventory.is_none(),
            "repeating an archived push must not spin synced_cursor while still archived"
        );

        // 2c. Now user unarchives s-arch without modifying messages: legacy Host sends metadata ONLY
        //     (history: None, because its cached HistoryState reported Unchanged).
        //     Server inserts s-arch and MUST rotate synced_cursor so legacy Host resets KnownSession = None!
        let c_unarch_meta = uuid::Uuid::new_v4();
        assert!(matches!(
            client
                .mirror_push(
                    &host_token,
                    &MirrorPush::Update {
                        previous_cursor: Some(c_still_arch),
                        cursor: c_unarch_meta,
                        delta: Box::new(MirrorDelta {
                            sessions: vec![MirrorSession {
                                session_id: "s-arch".into(),
                                project_id: None,
                                title: "Archive Cycle".into(),
                                kind: MirrorSessionKind::Agent,
                                activity: MirrorActivity::Idle,
                                archived: false,
                                pending_approvals_count: 0,
                                updated_at_ms: now_ms + 2,
                            }],
                            history: None,
                            ..Default::default()
                        }),
                    },
                )
                .await
                .unwrap(),
            MirrorPushed::Applied { cursor } if cursor == c_unarch_meta
        ));
        let sync_after_unarch = client
            .mirror_sync(&host_token, Some(c_unarch_meta))
            .await
            .unwrap();
        let inv_unarch = sync_after_unarch
            .inventory
            .expect("re-admitting a previously dropped session without history must rotate synced_cursor");
        assert!(inv_unarch.session_ids.iter().any(|id| id == "s-arch"));

        // Legacy Host now sees inventory with s-arch -> resets KnownSession=None -> uploads full transcript!
        let c_full = uuid::Uuid::new_v4();
        assert!(matches!(
            client
                .mirror_push(
                    &host_token,
                    &MirrorPush::Update {
                        previous_cursor: sync_after_unarch.cursor,
                        cursor: c_full,
                        delta: Box::new(MirrorDelta {
                            sessions: vec![MirrorSession {
                                session_id: "s-arch".into(),
                                project_id: None,
                                title: "Archive Cycle".into(),
                                kind: MirrorSessionKind::Agent,
                                activity: MirrorActivity::Idle,
                                archived: false,
                                pending_approvals_count: 0,
                                updated_at_ms: now_ms + 2,
                            }],
                            history: Some(MirrorHistory {
                                session_id: "s-arch".into(),
                                messages: vec![MirrorMessagePart {
                                    message: MirrorMessage {
                                        message_id: "m-arch-1".into(),
                                        sequence: 0,
                                        role: "assistant".into(),
                                        body_text: original_body.into(),
                                        created_at_ms: Some(now_ms),
                                    },
                                    offset: 0,
                                }],
                                truncate_after: Some(0),
                                    source_digest: None,
                            }),
                            ..Default::default()
                        }),
                    },
                )
                .await
                .unwrap(),
            MirrorPushed::Applied { cursor } if cursor == c_full
        ));
        assert!(
            client
                .mirror_sync(&host_token, Some(c_full))
                .await
                .unwrap()
                .inventory
                .is_none(),
            "once full history is uploaded, cursor must converge with no extra rotation"
        );
        let restored_transcript = client
            .mirror_transcript(admin, &root_id, "s-arch", None, None)
            .await
            .unwrap();
        assert_eq!(restored_transcript.messages.len(), 1);
        assert_eq!(restored_transcript.messages[0].body_text, original_body);

        // 2b. Batch recovery after relaxing policy: multiple dropped sessions must NOT cause
        //     per-session CursorMismatch storms once policy change rotates the root cursor.
        let mut drop_cursor = c_full;
        for sid in ["s-batch-a", "s-batch-b", "s-batch-c"] {
            let next = uuid::Uuid::new_v4();
            assert!(matches!(
                client
                    .mirror_push(
                        &host_token,
                        &MirrorPush::Update {
                            previous_cursor: Some(drop_cursor),
                            cursor: next,
                            delta: Box::new(MirrorDelta {
                                sessions: vec![MirrorSession {
                                    session_id: sid.into(),
                                    project_id: None,
                                    title: format!("Batch {sid}"),
                                    kind: MirrorSessionKind::Agent,
                                    activity: MirrorActivity::Idle,
                                    archived: true,
                                    pending_approvals_count: 0,
                                    updated_at_ms: now_ms + 3,
                                }],
                                ..Default::default()
                            }),
                        },
                    )
                    .await
                    .unwrap(),
                MirrorPushed::Applied { cursor } if cursor == next
            ));
            drop_cursor = next;
        }
        // Admin relaxes exclude_archived -> false; rotate_all_cursors must clear stale dropped
        // markers in the same transaction so one inventory lets the Host upload all 3 sequentially.
        client
            .storage_update_policy(
                admin,
                &StoragePolicyUpdateRequest {
                    retention_days: Some(30),
                    preserve_retention: false,
                    exclude_archived: Some(false),
                    compact: false,
                },
            )
            .await
            .unwrap();
        let sync_relaxed = client
            .mirror_sync(&host_token, Some(drop_cursor))
            .await
            .unwrap();
        assert!(
            sync_relaxed.inventory.is_some(),
            "relaxing policy must issue one inventory reconciliation"
        );
        let mut batch_cursor = sync_relaxed.cursor;
        for (idx, sid) in ["s-batch-a", "s-batch-b", "s-batch-c"].iter().enumerate() {
            let meta_c = uuid::Uuid::new_v4();
            assert!(matches!(
                client
                    .mirror_push(
                        &host_token,
                        &MirrorPush::Update {
                            previous_cursor: batch_cursor,
                            cursor: meta_c,
                            delta: Box::new(MirrorDelta {
                                sessions: vec![MirrorSession {
                                    session_id: (*sid).into(),
                                    project_id: None,
                                    title: format!("Batch {sid}"),
                                    kind: MirrorSessionKind::Agent,
                                    activity: MirrorActivity::Idle,
                                    archived: true,
                                    pending_approvals_count: 0,
                                    updated_at_ms: now_ms + 4 + idx as u64,
                                }],
                                ..Default::default()
                            }),
                        },
                    )
                    .await
                    .unwrap(),
                MirrorPushed::Applied { cursor } if cursor == meta_c
            ));
            let hist_c = uuid::Uuid::new_v4();
            assert!(matches!(
                client
                    .mirror_push(
                        &host_token,
                        &MirrorPush::Update {
                            previous_cursor: Some(meta_c),
                            cursor: hist_c,
                            delta: Box::new(MirrorDelta {
                                history: Some(MirrorHistory {
                                    session_id: (*sid).into(),
                                    messages: vec![MirrorMessagePart {
                                        message: MirrorMessage {
                                            message_id: format!("m-{sid}"),
                                            sequence: 0,
                                            role: "assistant".into(),
                                            body_text: format!("restored body for {sid}"),
                                            created_at_ms: Some(now_ms + 4),
                                        },
                                        offset: 0,
                                    }],
                                    truncate_after: Some(0),
                                    source_digest: None,
                                }),
                                ..Default::default()
                            }),
                        },
                    )
                    .await
                    .unwrap(),
                MirrorPushed::Applied { cursor } if cursor == hist_c
            ));
            batch_cursor = Some(hist_c);
        }
        assert!(
            client
                .mirror_sync(&host_token, batch_cursor)
                .await
                .unwrap()
                .inventory
                .is_none(),
            "batch recovery after policy relaxation must complete in one pass with zero CursorMismatch"
        );
        for sid in ["s-batch-a", "s-batch-b", "s-batch-c"] {
            let tr = client
                .mirror_transcript(admin, &root_id, sid, None, None)
                .await
                .unwrap();
            assert_eq!(tr.messages.len(), 1);
            assert_eq!(tr.messages[0].body_text, format!("restored body for {sid}"));
        }

        // 3. Outbox strictly-once (watermark GC) + paused re-enroll preservation + crash recovery:
        //    (a) Even while the Host IS paused (so active_unpaused guard would allow purge) AND
        //        a real subsequent outbox mutation claims op_id > 2000 via the live API path,
        //        an already-applied pending op_id=1 in mirror_applied_ops MUST survive watermark
        //        GC and prevent re-deleting the paused root on restart!
        {
            let dir_db = rusqlite::Connection::open(state.path().join("server.sqlite")).unwrap();
            let mir_db = rusqlite::Connection::open(state.path().join("mirror.sqlite")).unwrap();
            dir_db
                .execute(
                    "INSERT OR REPLACE INTO mirror_host_policy (root_id, mirror_paused, updated_at_ms)
                     VALUES (?1, 1, ?2)",
                    rusqlite::params![root_id.as_str(), now_ms],
                )
                .unwrap();
            dir_db
                .execute(
                    "INSERT INTO mirror_pending_ops (id, kind, root_id, session_id, created_at_ms)
                     VALUES (1, 'delete_root', ?1, NULL, ?2)",
                    rusqlite::params![root_id.as_str(), now_ms],
                )
                .unwrap();
            dir_db
                .execute(
                    "UPDATE sqlite_sequence SET seq = 2000 WHERE name = 'mirror_pending_ops'",
                    [],
                )
                .unwrap();
            mir_db
                .execute("INSERT INTO mirror_applied_ops (op_id) VALUES (1)", [])
                .unwrap();
        }
        // Trigger a real high-ID (> 2000) outbox claim + watermark GC through the live API.
        client
            .storage_update_policy(
                admin,
                &StoragePolicyUpdateRequest {
                    retention_days: Some(30),
                    preserve_retention: false,
                    exclude_archived: Some(false),
                    compact: false,
                },
            )
            .await
            .unwrap();
        server.shutdown().await.unwrap();

        let (reopened_1, ready_1) = bind_server(state.path()).await;
        let client_1 = MakaServerClient::new(&ready_1.server_url, TlsTrust::System).unwrap();
        assert_eq!(
            client_1.storage_overview(admin).await.unwrap().total_sessions,
            6,
            "mirror_applied_ops(1) must survive live high-ID outbox claim/GC and prevent re-deleting paused root"
        );
        //    (b) Re-enrolling a still-paused Host MUST NOT cancel an unapplied pending DeleteRoot!
        let rejoin_invite = client_1
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Host,
                    label: Some("Archive Host Re-enroll".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                },
            )
            .await
            .unwrap();
        {
            let dir_db = rusqlite::Connection::open(state.path().join("server.sqlite")).unwrap();
            dir_db
                .execute(
                    "INSERT INTO mirror_pending_ops (id, kind, root_id, session_id, created_at_ms)
                     VALUES (2005, 'delete_root', ?1, NULL, ?2)",
                    rusqlite::params![root_id.as_str(), now_ms],
                )
                .unwrap();
        }
        client_1
            .join_host(
                &rejoin_invite.token,
                &host_identity,
                root_id.clone(),
                "Archive Host Re-enrolled".into(),
            )
            .await
            .unwrap();
        reopened_1.shutdown().await.unwrap();

        let (reopened_2, ready_2) = bind_server(state.path()).await;
        let client_2 = MakaServerClient::new(&ready_2.server_url, TlsTrust::System).unwrap();
        assert_eq!(
            client_2.storage_overview(admin).await.unwrap().total_sessions,
            0,
            "re-enrolling a still-paused Host must preserve its pending DeleteRoot purge across restart"
        );
        {
            let dir_db = rusqlite::Connection::open(state.path().join("server.sqlite")).unwrap();
            let remaining: i64 = dir_db
                .query_row("SELECT COUNT(*) FROM mirror_pending_ops", [], |r| r.get(0))
                .unwrap();
            assert_eq!(remaining, 0, "replayed pending ops must be cleared");
        }
        reopened_2.shutdown().await.unwrap();
    })
    .await
    .expect("storage_archive_unarchive_outbox_replay_and_atomic_partial_policy timed out");
}

#[tokio::test]
async fn builtin_server_preserves_ipv4_pin_supports_ipv4_pem_and_clears_stale_shared_skills() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerState,
    };

    tokio::time::timeout(Duration::from_secs(60), async {
        let sandbox = Sandbox::new().await.unwrap();

        let (host_child, ready, client) = start_host(&sandbox).await;

        // 1. Pre-create baseline IPv4 self-signed cert (exact SAN list from pre-PR main: 127.0.0.1 + localhost).
        let default_state_dir = sandbox.root.join("maka-server");
        std::fs::create_dir_all(&default_state_dir).unwrap();
        let baseline_tls = maka_remote_transport::server::RelayTls::persistent_self_signed(
            default_state_dir.clone(),
            vec!["127.0.0.1".into(), "localhost".into()],
        )
        .await
        .unwrap();
        let baseline_pin = hex::encode(baseline_tls.cert_sha256());
        let socket = Path::new(ready["socketPath"].as_str().unwrap());
        let epoch = client.epoch();

        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        let started = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                advertise_host: Some("127.0.0.1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(started.state, BuiltinServerState::Running);
        assert_eq!(
            started.cert_sha256.as_deref(),
            Some(baseline_pin.as_str()),
            "upgrading an existing IPv4 self-signed built-in server must NOT rotate its TLS cert pin"
        );

        // 2. Publish a real shared skill on Built-in Server A, wait for the Host to adopt and
        //    discover it on disk, then switch to a fresh private custom state_dir B (empty server)
        //    and verify Server A's stale shared skill is cleared on disk!
        let admin_a = started.admin_token.clone().unwrap();
        let url_a = started.server_url.clone().unwrap();
        let mut pin_a = [0u8; 32];
        hex::decode_to_slice(&baseline_pin, &mut pin_a).unwrap();
        let api_a = MakaServerClient::new(&url_a, TlsTrust::LeafSha256(pin_a)).unwrap();
        api_a
            .publish_config(
                &admin_a,
                &maka_remote_transport::maka_server::PublishConfig {
                    expected_revision: 0,
                    config: maka_remote_transport::maka_server::SharedConfig {
                        skills: {
                            use sha2::Digest as _;
                            let md = "---
name: server-a-skill
description: from server A
---
body";
                            vec![maka_remote_transport::maka_server::SharedSkill {
                                name: "server-a-skill".into(),
                                markdown: md.into(),
                                sha256: hex::encode(sha2::Sha256::digest(md.as_bytes())),
                            }]
                        },
                        ..Default::default()
                    },
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let mut snap = maka_skills::DiscoverySnapshot::default();
                if snap.include_shared_skills(&sandbox.root, 0).is_ok()
                    && snap.inventory.iter().any(|s| s.location.id == "server-a-skill")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("Host did not adopt Server A's shared skill");
        let fresh_state_parent = tempfile::tempdir().unwrap();
        let fresh_state_dir = fresh_state_parent.path().join("server-b");
        let switched = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::LocalOnly,
                state_dir: Some(fresh_state_dir.display().to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(switched.state, BuiltinServerState::Running);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let mut snap = maka_skills::DiscoverySnapshot::default();
                if snap.include_shared_skills(&sandbox.root, 0).is_ok()
                    && snap.inventory.is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("switching built-in state_dir to an empty server must clear stale shared skills on disk");

        // 3. Custom PEM with a non-127.0.0.1 local IPv4-only SAN on 0.0.0.0 must pass local health probe
        //    (proves local Host validates against the advertised IP SAN rather than falling back to 127.0.0.1).
        #[cfg(unix)]
        {
            let non_default_ip = std::net::UdpSocket::bind("0.0.0.0:0")
                .ok()
                .and_then(|sock| {
                    sock.connect("8.8.8.8:80").ok()?;
                    match sock.local_addr().ok()?.ip() {
                        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
                            Some(ip.to_string())
                        }
                        _ => None,
                    }
                })
                .or_else(|| {
                    std::net::TcpListener::bind("127.0.0.2:0")
                        .ok()
                        .map(|_| "127.0.0.2".to_owned())
                })
                .unwrap_or_else(|| "127.0.0.1".to_owned());

            let pem_dir = tempfile::tempdir().unwrap();
            let cert = rcgen::generate_simple_self_signed(vec![non_default_ip.clone()]).unwrap();
            let cert_path = pem_dir.path().join("ip-cert.pem");
            let key_path = pem_dir.path().join("ip-key.pem");
            std::fs::write(&cert_path, cert.cert.pem()).unwrap();
            std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();

            let ipv4_pem = Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::Network,
                    advertise_host: Some(non_default_ip),
                    tls_cert_path: Some(cert_path.display().to_string()),
                    tls_key_path: Some(key_path.display().to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("custom PEM with non-127.0.0.1 IPv4-only SAN on 0.0.0.0 must pass local health probe");
            assert_eq!(ipv4_pem.state, BuiltinServerState::Running);
        }

        drop(client);
        stop(host_child).await;
    })
    .await
    .expect("builtin_server_preserves_ipv4_pin_supports_ipv4_pem_and_clears_stale_shared_skills timed out");
}

#[tokio::test]
async fn unified_companion_enrollment_cascade_revoke_builtin_invite_and_leave() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerBlockedReason, BuiltinServerConfig,
        BuiltinServerInviteRequest, BuiltinServerInviteRole, BuiltinServerState,
        CompanionDeviceJoin, JoinServer, ServerTrust,
    };
    use maka_remote_transport::maka_server::{
        InviteRequest, InviteRole, MakaServer, MakaServerClient, MakaServerConfig,
        RegisteredRootId, ServerDeviceRole, device_join_request,
    };

    tokio::time::timeout(Duration::from_secs(60), async {
        // 1. Atomic Host + Companion Device enrollment, distinct-key enforcement, idempotent retry,
        //    and cascade revocation on Host revoke.
        let state = tempfile::tempdir().unwrap();
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            state_dir: state.path().to_owned(),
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
            admin_token: Some("unified-admin-token".into()),
            notify_webhook: None,
            limits: Default::default(),
            web_origins: Vec::new(),
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: maka_remote_transport::maka_server::ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        })
        .await
        .unwrap();
        let admin = "unified-admin-token";
        let api = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();

        let host_id = DeviceIdentity::generate().unwrap();
        let dev_id = DeviceIdentity::generate().unwrap();
        let standalone_id = DeviceIdentity::generate().unwrap();
        let root_id: RegisteredRootId = "c".repeat(64).parse().unwrap();

        // Mint a single-use Host invite with control=true (authorizing companion Desktop client).
        let invite = api
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Host,
                    label: Some("MacBook".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: true,
                },
            )
            .await
            .unwrap();

        // Using the SAME key for Host and companion device must be rejected BEFORE consuming invite.
        let same_key_dev = device_join_request(&invite.token, &host_id, "Same Key".into()).unwrap();
        assert!(
            api.join_host_with_device(
                &invite.token,
                &host_id,
                root_id.clone(),
                "MacBook".into(),
                Some(same_key_dev),
            )
            .await
            .is_err(),
            "companion device sharing the Host Ed25519 key must be rejected"
        );

        // Distinct companion device key succeeds and consumes the single-use invite once.
        let comp_req =
            device_join_request(&invite.token, &dev_id, "MacBook Desktop".into()).unwrap();
        let joined = api
            .join_host_with_device(
                &invite.token,
                &host_id,
                root_id.clone(),
                "MacBook".into(),
                Some(comp_req.clone()),
            )
            .await
            .unwrap();
        let comp_token = joined
            .device
            .as_ref()
            .expect("atomic join must return companion DeviceJoined")
            .device_token
            .clone();
        let comp_entry = joined
            .directory
            .devices
            .iter()
            .find(|d| d.peer_id.as_str() == dev_id.public_key().to_string())
            .expect("companion device must appear in directory");
        assert_eq!(comp_entry.role, ServerDeviceRole::Control);
        assert_eq!(
            comp_entry.host_root_id.as_ref().map(|r| r.as_str()),
            Some(root_id.as_str())
        );

        // Idempotent retry with identical invite & proofs must succeed without consuming a 2nd use.
        let retried = api
            .join_host_with_device(
                &invite.token,
                &host_id,
                root_id.clone(),
                "MacBook".into(),
                Some(comp_req),
            )
            .await
            .unwrap();
        assert_eq!(
            retried.device.unwrap().device_token,
            comp_token,
            "idempotent retry must return the exact same companion device token"
        );

        // Enroll an unrelated standalone device.
        let dev_invite = api
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Device,
                    label: Some("iPhone".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                },
            )
            .await
            .unwrap();
        let standalone = api
            .join_device(&dev_invite.token, &standalone_id, "iPhone".into())
            .await
            .unwrap();

        // Revoking the Host must cascade-revoke its linked companion device, while standalone stays valid.
        assert!(
            api.revoke_host(admin, root_id.clone())
                .await
                .unwrap()
                .revoked
        );
        assert!(
            api.directory(&comp_token).await.is_err(),
            "revoking Host must cascade-revoke its companion device token"
        );
        let after_revoke = api.directory(&standalone.device_token).await.unwrap();
        assert!(
            after_revoke
                .revoked_peers
                .iter()
                .any(|p| p.as_str() == dev_id.public_key().to_string()),
            "cascade-revoked companion device must appear in revoked_peers"
        );

        // 2. Host IPC Join (with companion device) -> LeaveServer unblocks Built-in Server ->
        //    Built-in Server exposes loopback local_web_url + in-place BuiltinServerInvite!
        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready_host, host_client) = start_host(&sandbox).await;
        let socket = Path::new(ready_host["socketPath"].as_str().unwrap());
        let epoch = host_client.epoch();
        let host_invite = api
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Host,
                    label: Some("Live Desktop".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: true,
                },
            )
            .await
            .unwrap();
        let live_dev = DeviceIdentity::generate().unwrap();
        let live_comp =
            device_join_request(&host_invite.token, &live_dev, "Live Desktop Client".into())
                .unwrap();
        let joined_live = Client::join_server(
            socket,
            epoch,
            JoinServer {
                server_url: ready.server_url.clone(),
                server_urls: Vec::new(),
                invite: host_invite.token.clone(),
                name: Some("Live Desktop".into()),
                trust: ServerTrust::System,
                no_mirror: false,
                no_config_sync: false,
                allow_insecure_http: false,
                companion_device: Some(CompanionDeviceJoin {
                    peer_id: live_comp.peer_id,
                    display_name: live_comp.display_name,
                    proof: live_comp.proof,
                }),
            },
        )
        .await
        .unwrap();
        assert!(
            joined_live.device_token.is_some(),
            "Host IPC JoinServer with companion_device must return companion device_token"
        );
        let status_joined = Client::remote_access_status(socket, epoch, None)
            .await
            .unwrap();
        assert_eq!(
            status_joined
                .external_server
                .as_ref()
                .map(|s| s.server_url.as_str()),
            Some(ready.server_url.as_str())
        );
        let live_peer = live_dev.public_key().to_string();
        let standalone_peer = standalone_id.public_key().to_string();
        loop {
            let status = Client::remote_access_status(socket, epoch, None).await.unwrap();
            if let Some(roster) = status.server_devices
                && roster.devices.iter().any(|device| device.peer_id == standalone_peer)
            {
                assert!(roster.devices.iter().all(|device| device.peer_id != live_peer));
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let blocked = Client::builtin_server_status(socket, epoch).await.unwrap();
        assert_eq!(
            blocked.blocked_reason,
            Some(BuiltinServerBlockedReason::ExternalServer)
        );

        // Publish a shared skill on the external server and wait for the joined Host to adopt it,
        // then verify LeaveServer removes both membership AND Server-owned shared-config.json!
        {
            use sha2::Digest as _;
            let md = "---
name: external-leave-skill
description: cleared on leave
---
body";
            api.publish_config(
                admin,
                &maka_remote_transport::maka_server::PublishConfig {
                    expected_revision: 0,
                    config: maka_remote_transport::maka_server::SharedConfig {
                        skills: vec![maka_remote_transport::maka_server::SharedSkill {
                            name: "external-leave-skill".into(),
                            markdown: md.into(),
                            sha256: hex::encode(sha2::Sha256::digest(md.as_bytes())),
                        }],
                        ..Default::default()
                    },
                },
            )
            .await
            .unwrap();
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let mut snap = maka_skills::DiscoverySnapshot::default();
                    if snap.include_shared_skills(&sandbox.root, 0).is_ok()
                        && snap
                            .inventory
                            .iter()
                            .any(|s| s.location.id == "external-leave-skill")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("joined Host did not adopt external shared skill before leave");
        }

        // LeaveServer removes external membership, clears adopted shared skills, and unblocks Built-in Server.
        Client::leave_server(socket, epoch).await.unwrap();
        let status_left = Client::remote_access_status(socket, epoch, None)
            .await
            .unwrap();
        assert!(status_left.external_server.is_none());
        let unblocked = Client::builtin_server_status(socket, epoch).await.unwrap();
        assert!(unblocked.blocked_reason.is_none());
        {
            let mut snap = maka_skills::DiscoverySnapshot::default();
            snap.include_shared_skills(&sandbox.root, 0).unwrap();
            assert!(
                snap.inventory.is_empty(),
                "LeaveServer must clear Server-owned shared-config.json so external shared skills disappear"
            );
        }

        // Start Built-in Server in LAN HTTPS mode: must expose BOTH HTTPS web_url AND loopback local_web_url,
        // and mint in-place Host + Device invites via BuiltinServerInvite IPC!
        let api_port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let relay_port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let builtin = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                advertise_host: Some("127.0.0.1".into()),
                allow_insecure_http: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(builtin.state, BuiltinServerState::Running);
        assert!(
            builtin
                .web_url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
        );
        let local_web = builtin
            .local_web_url
            .clone()
            .expect("LAN HTTPS built-in server must expose loopback local_web_url");
        assert!(local_web.starts_with("http://127.0.0.1:"));
        // Verify loopback HTTP listener serves /api/v1/health cleanly with zero TLS errors
        // and Built-in Server publishes a runtime instance_id.
        let local_client = MakaServerClient::new(&local_web, TlsTrust::System).unwrap();
        assert!(local_client.health().await.unwrap().ok);
        let builtin_instance_id = builtin
            .instance_id
            .clone()
            .expect("running Built-in Server must publish an instance_id");

        // Passing a mismatched expected_instance_id must be rejected before minting an invite.
        assert!(
            Client::builtin_server_invite(
                socket,
                epoch,
                BuiltinServerInviteRequest {
                    role: BuiltinServerInviteRole::Device,
                    label: Some("Wrong Instance".into()),
                    ttl_secs: 60,
                    max_uses: 1,
                    control: true,
                    expected_instance_id: Some("wrong-instance-id".into()),
                },
            )
            .await
            .is_err(),
            "mismatched expected_instance_id must refuse to mint an invite"
        );

        let inv_host = Client::builtin_server_invite(
            socket,
            epoch,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Host,
                label: Some("Second Mac".into()),
                ttl_secs: 3600,
                max_uses: 1,
                control: true,
                expected_instance_id: None,
            },
        )
        .await
        .unwrap();
        assert!(inv_host.invite_uri.starts_with("maka://server/v1?"));
        assert!(inv_host.invite_uri.contains("role=host"));
        let cli_cmd = inv_host
            .cli_command
            .as_deref()
            .expect("host invite must include a headless CLI command");
        // Execute the exact generated CLI arguments against the real maka binary (substituting
        // only the placeholder ~/.maka/root directory) to prove clap parsing + TLS pin + join work!
        let second_root = tempfile::tempdir().unwrap();
        let cli_args: Vec<String> = cli_cmd
            .split_whitespace()
            .skip(1) // drop leading "maka"
            .map(|arg| {
                let unquoted = arg.trim_matches('\'');
                if unquoted == "~/.maka/root" {
                    second_root.path().display().to_string()
                } else {
                    unquoted.to_owned()
                }
            })
            .collect();
        let join_output = Command::new(env!("CARGO_BIN_EXE_maka"))
            .args(&cli_args)
            .output()
            .await
            .unwrap();
        assert!(
            join_output.status.success(),
            "generated CLI command must execute cleanly via real maka binary: cmd={cli_cmd} stderr={}",
            String::from_utf8_lossy(&join_output.stderr)
        );

        let inv_dev = Client::builtin_server_invite(
            socket,
            epoch,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Device,
                label: Some("Phone".into()),
                ttl_secs: 3600,
                max_uses: 1,
                control: false,
                expected_instance_id: None,
            },
        )
        .await
        .unwrap();
        assert!(inv_dev.invite_uri.contains("role=device"));
        assert!(inv_dev.cli_command.is_none());
        assert_eq!(inv_dev.instance_id, builtin_instance_id);
        assert_eq!(inv_dev.local_web_url.as_deref(), builtin.local_web_url.as_deref());
        // Ephemeral-like device join over loopback local_api_url must succeed cleanly.
        let phone = DeviceIdentity::generate().unwrap();
        let phone_joined = local_client
            .join_device(&inv_dev.token, &phone, "Phone".into())
            .await
            .unwrap();
        assert!(!phone_joined.device_token.is_empty());

        use maka_host_runtime::application::host::remote_access::{RemoteAccessUpdate,RemoteRelayUpdate,RelayAuthUpdate};
        let public = maka_remote_transport::server::RelayServer::bind(Some("127.0.0.1:0".parse().unwrap()),None,None,None,None).await.unwrap();
        let url = format!("http://{}/",public.http_addr().unwrap());
        Client::update_remote_access(socket,epoch,RemoteAccessUpdate{
            enabled:true, relay_only:true, relays:vec![RemoteRelayUpdate{
                endpoint:maka_remote_pairing::RelayEndpoint{url:url.clone(),cert_sha256:None,quic_port:None},
                ca_der_path:None,auth:RelayAuthUpdate::Keep
            }]
        }).await.unwrap();
        let device=Client::builtin_server_invite(socket,epoch,BuiltinServerInviteRequest{
            role:BuiltinServerInviteRole::Device,label:None,ttl_secs:60,max_uses:1,control:false,expected_instance_id:None
        }).await.unwrap();
        let profile=maka_remote_client::ServerProfile::from_url(&device.invite_uri).unwrap().unwrap();
        assert_eq!(profile.control_relays[0].url,url);
        let api=MakaServerClient::via_relay(profile.target().unwrap()).await.unwrap();
        assert_eq!(api.health().await.unwrap().relay_urls,profile.control_relays);
        drop(api);
        drop(host_client);
        stop(host_child).await;
        public.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("unified companion enrollment test timed out");
}

#[tokio::test]
async fn multi_channel_relay_projection_and_unspecified_host_rejection() {
    use maka_remote_pairing::RelayEndpoint;
    use maka_remote_transport::maka_server::{
        HeartbeatRequest, InviteRequest, InviteRole, MakaServer, MakaServerConfig,
        MakaServerLimits, WebGatewayLimits,
    };
    use maka_remote_transport::server::RelayTls;

    // 1. Boundary validation: unspecified wildcard IPs must be rejected everywhere.
    assert!(
        RelayEndpoint {
            url: "http://0.0.0.0:3340/".into(),
            quic_port: None,
            cert_sha256: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        RelayEndpoint {
            url: "http://[::]:3340/".into(),
            quic_port: None,
            cert_sha256: None,
        }
        .validate()
        .is_err()
    );

    let dir = tempfile::TempDir::new().unwrap();
    let bad = MakaServer::bind(MakaServerConfig {
        state_dir: dir.path().join("bad-server"),
        relay_http: Some(([0, 0, 0, 0], 0).into()),
        relay_https: None,
        quic: None,
        api_http: Some(([0, 0, 0, 0], 0).into()),
        api_https: None,
        advertise_host: Some("0.0.0.0".into()),
        extra_advertise_hosts: Vec::new(),
        credentials: None,
        publish_pin: false,
        relay_auth_token: None,
        admin_token: None,
        notify_webhook: None,
        limits: MakaServerLimits::default(),
        web_origins: Vec::new(),
        web_limits: WebGatewayLimits::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: true,
    })
    .await;
    assert!(bad.is_err(), "0.0.0.0 advertise_host must be rejected");

    // 2. Dual-listener HTTPS + loopback HTTP server with multiple advertised channels.
    let tls = RelayTls::self_signed(vec![
        "127.0.0.1".into(),
        "localhost".into(),
        "vpn.maka.test".into(),
        "lan.maka.test".into(),
    ])
    .unwrap();
    let (server, ready) = MakaServer::bind(MakaServerConfig {
        state_dir: dir.path().join("multi-server"),
        relay_http: Some(([127, 0, 0, 1], 0).into()),
        relay_https: Some(([127, 0, 0, 1], 0).into()),
        quic: None,
        api_http: Some(([127, 0, 0, 1], 0).into()),
        api_https: Some(([127, 0, 0, 1], 0).into()),
        advertise_host: Some("lan.maka.test".into()),
        extra_advertise_hosts: vec!["vpn.maka.test".into()],
        credentials: Some(tls),
        publish_pin: true,
        relay_auth_token: Some("secret-token-multi-channel".into()),
        admin_token: None,
        notify_webhook: None,
        limits: MakaServerLimits::default(),
        web_origins: Vec::new(),
        web_limits: WebGatewayLimits::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: false,
    })
    .await
    .unwrap();

    let api_http_addr = ready.api_http_addr.expect("loopback HTTP API");
    let api_https_addr = ready.api_https_addr.expect("HTTPS API");
    let relay_http_addr = ready.relay_http_addr.expect("loopback HTTP relay");
    let relay_https_addr = ready.relay_https_addr.expect("HTTPS relay");
    let expected_local_relay = format!("http://{relay_http_addr}/");
    let expected_vpn_relay = format!("https://vpn.maka.test:{}/", relay_https_addr.port());
    let expected_lan_relay = format!("https://lan.maka.test:{}/", relay_https_addr.port());

    assert_eq!(ready.server_urls.len(), 2);
    assert!(
        ready
            .server_urls
            .iter()
            .any(|u| u.contains("lan.maka.test"))
    );
    assert!(
        ready
            .server_urls
            .iter()
            .any(|u| u.contains("vpn.maka.test"))
    );

    // 3. Local loopback caller gets loopback HTTP relay + full server_urls list.
    let local_client =
        MakaServerClient::new(&format!("http://{api_http_addr}/"), TlsTrust::System).unwrap();
    let local_health = local_client.health().await.unwrap();
    assert_eq!(local_health.relay_urls.len(), 1);
    assert_eq!(local_health.relay_urls[0].url, expected_local_relay);
    assert_eq!(local_health.server_urls, ready.server_urls);

    // 4. Local Host joins via in-process loopback and heartbeats using loopback relay;
    //    server normalizes loopback relay to canonical public relay in DB.
    let host_identity = DeviceIdentity::generate().unwrap();
    let root_id: maka_remote_transport::maka_server::RegisteredRootId =
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .parse()
            .unwrap();
    let joined_local = server
        .join_local_host(&host_identity, root_id.clone(), "Mac".into())
        .await
        .unwrap();
    assert_eq!(joined_local.relay_urls[0].url, expected_local_relay);
    let hb = local_client
        .heartbeat(
            &joined_local.host_token,
            &HeartbeatRequest {
                relay_urls: joined_local.relay_urls.clone(),
                capabilities: vec!["native-peer".into()],
                since_revision: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(hb.relay_urls[0].url, expected_local_relay);
    assert_eq!(hb.server_urls, ready.server_urls);

    // 5. External callers reaching the same server via Tailscale vs LAN Host headers
    //    receive their own projected relay URLs on /health and /directory (never 127.0.0.1!).
    let mut pin = [0u8; 32];
    hex::decode_to_slice(ready.cert_sha256.as_deref().unwrap(), &mut pin).unwrap();
    let vpn_client = MakaServerClient::new_with_local_override(
        &format!("https://vpn.maka.test:{}/", api_https_addr.port()),
        TlsTrust::LeafSha256(pin),
        false,
        Some(api_https_addr),
    )
    .unwrap();
    let lan_client = MakaServerClient::new_with_local_override(
        &format!("https://lan.maka.test:{}/", api_https_addr.port()),
        TlsTrust::LeafSha256(pin),
        false,
        Some(api_https_addr),
    )
    .unwrap();

    let vpn_health = vpn_client.health().await.unwrap();
    assert_eq!(vpn_health.relay_urls[0].url, expected_vpn_relay);
    assert_eq!(vpn_health.relay_urls[0].cert_sha256, ready.cert_sha256);

    let lan_health = lan_client.health().await.unwrap();
    assert_eq!(lan_health.relay_urls[0].url, expected_lan_relay);

    let inv = server
        .inviter()
        .create_invite(InviteRequest {
            role: InviteRole::Device,
            label: Some("Win".into()),
            ttl_secs: 300,
            max_uses: 1,
            control: false,
        })
        .await
        .unwrap();
    assert_eq!(inv.server_urls, ready.server_urls);
    let dev_id = DeviceIdentity::generate().unwrap();
    let dev_joined = vpn_client
        .join_device(&inv.token, &dev_id, "Win".into())
        .await
        .unwrap();

    // Directory seen by Tailscale caller projects Mac Host to Tailscale relay.
    let vpn_dir = vpn_client
        .directory(&dev_joined.device_token)
        .await
        .unwrap();
    assert_eq!(vpn_dir.hosts.len(), 1);
    assert_eq!(vpn_dir.hosts[0].relay_urls[0].url, expected_vpn_relay);

    // Directory seen by LAN caller projects Mac Host to LAN relay.
    let lan_dir = lan_client
        .directory(&dev_joined.device_token)
        .await
        .unwrap();
    assert_eq!(lan_dir.hosts.len(), 1);
    assert_eq!(lan_dir.hosts[0].relay_urls[0].url, expected_lan_relay);

    // Directory seen by local loopback caller projects Mac Host to loopback HTTP relay.
    let local_dir = local_client
        .directory(&dev_joined.device_token)
        .await
        .unwrap();
    assert_eq!(local_dir.hosts.len(), 1);
    assert_eq!(local_dir.hosts[0].relay_urls[0].url, expected_local_relay);

    server.shutdown().await.unwrap();

    // 6. Dual-stack IPv6 companion listener: binding 0.0.0.0:0 also accepts IPv6 connections
    //    on the exact same port (when IPv6 loopback is enabled on the host OS).
    let (v6_server, v6_ready) = MakaServer::bind(MakaServerConfig {
        state_dir: dir.path().join("dual-stack-server"),
        relay_http: Some(([0, 0, 0, 0], 0).into()),
        relay_https: None,
        quic: None,
        api_http: Some(([0, 0, 0, 0], 0).into()),
        api_https: None,
        advertise_host: Some("192.168.124.8".into()),
        extra_advertise_hosts: vec!["fd7a:115c:a1e0::42".into()],
        credentials: None,
        publish_pin: false,
        relay_auth_token: None,
        admin_token: None,
        notify_webhook: None,
        limits: MakaServerLimits::default(),
        web_origins: Vec::new(),
        web_limits: WebGatewayLimits::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: true,
    })
    .await
    .unwrap();
    let v6_api_port = v6_ready.api_http_addr.unwrap().port();
    let v6_relay_port = v6_ready.relay_http_addr.unwrap().port();
    assert!(
        v6_ready
            .server_urls
            .iter()
            .any(|u| u.contains("[fd7a:115c:a1e0::42]")),
        "HTTP multi-channel server_urls must advertise bracketed IPv6 origins: {:?}",
        v6_ready.server_urls
    );
    if std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).is_ok() {
        let v6_client =
            MakaServerClient::new(&format!("http://[::1]:{v6_api_port}/"), TlsTrust::System)
                .unwrap();
        let v6_health = v6_client.health().await.unwrap();
        assert!(v6_health.ok);
        assert_eq!(
            v6_health.relay_urls[0].url,
            format!("http://127.0.0.1:{v6_relay_port}/")
        );
        // Verify IPv6 companion relay listener is also accepting connections on the same port.
        assert!(
            tokio::net::TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, v6_relay_port))
                .await
                .is_ok(),
            "companion IPv6 relay listener must accept connections on [::1]:{v6_relay_port}"
        );
    }
    v6_server.shutdown().await.unwrap();
}

#[tokio::test]
async fn multi_endpoint_enrollment_happy_eyeballs_and_roaming_failover() {
    use maka_remote_client::{ServerConnection, ServerEnrollment};
    use maka_remote_transport::maka_server::{
        InviteRequest, InviteRole, MakaServer, MakaServerConfig, MakaServerLimits, WebGatewayLimits,
    };

    let dir = tempfile::TempDir::new().unwrap();
    let (server, ready) = MakaServer::bind(MakaServerConfig {
        state_dir: dir.path().join("roam-server"),
        relay_http: Some(([127, 0, 0, 1], 0).into()),
        relay_https: None,
        quic: None,
        api_http: Some(([127, 0, 0, 1], 0).into()),
        api_https: None,
        advertise_host: None,
        extra_advertise_hosts: Vec::new(),
        credentials: None,
        publish_pin: false,
        relay_auth_token: None,
        admin_token: None,
        notify_webhook: None,
        limits: MakaServerLimits::default(),
        web_origins: Vec::new(),
        web_limits: WebGatewayLimits::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: false,
    })
    .await
    .unwrap();
    let live_addr = ready.api_http_addr.unwrap();
    let live_url = format!("http://{live_addr}/");

    // 1. Happy-Eyeballs enrollment: primary URL is unreachable, fallback URL is live.
    let dead_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_url = format!("http://{}/", dead_listener.local_addr().unwrap());
    drop(dead_listener);

    let inv1 = server
        .inviter()
        .create_invite(InviteRequest {
            role: InviteRole::Device,
            label: Some("Roamer1".into()),
            ttl_secs: 300,
            max_uses: 1,
            control: false,
        })
        .await
        .unwrap();
    let id1 = DeviceIdentity::generate().unwrap();
    let conn1 = ServerConnection::enroll(
        &dir.path().join("server1.json"),
        &id1,
        ServerEnrollment {
            server_url: dead_url.clone(),
            server_urls: vec![dead_url.clone(), live_url.clone()],
            invite_token: inv1.token,
            cert_sha256: None,
            device_name: "Roamer1".into(),
            allow_insecure_http: false,
        },
        None,
    )
    .await
    .expect("Happy-Eyeballs enrollment must select the reachable fallback URL");
    assert_eq!(conn1.server_url(), live_url);
    assert!(conn1.directory().await.is_ok());

    // 2. Live roaming failover: start a TCP proxy on port B forwarding to live_addr,
    //    enroll via port B with fallback live_url, then tear down port B and verify
    //    directory() seamlessly fails over to live_url and persists the new active URL.
    let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}/", proxy_listener.local_addr().unwrap());
    let proxy_stop = tokio_util::sync::CancellationToken::new();
    let proxy_cancel = proxy_stop.clone();
    let proxy_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = proxy_cancel.cancelled() => break,
                accepted = proxy_listener.accept() => {
                    let Ok((mut inbound, _)) = accepted else { break };
                    tokio::spawn(async move {
                        if let Ok(mut outbound) = tokio::net::TcpStream::connect(live_addr).await {
                            let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                        }
                    });
                }
            }
        }
    });

    let inv2 = server
        .inviter()
        .create_invite(InviteRequest {
            role: InviteRole::Device,
            label: Some("Roamer2".into()),
            ttl_secs: 300,
            max_uses: 1,
            control: false,
        })
        .await
        .unwrap();
    let id2 = DeviceIdentity::generate().unwrap();
    let membership_path = dir.path().join("server2.json");
    let conn2_token = MakaServerClient::new(&proxy_url, TlsTrust::System)
        .unwrap()
        .join_device(&inv2.token, &id2, "Roamer2".into())
        .await
        .unwrap()
        .device_token;
    let conn2 = ServerConnection::save_membership(
        &membership_path,
        &proxy_url,
        vec![proxy_url.clone(), live_url.clone()],
        None,
        conn2_token.clone(),
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(conn2.server_url(), proxy_url);
    assert!(conn2.directory().await.is_ok());

    // Drop channel B (simulating LAN disconnecting while Tailscale stays reachable).
    proxy_stop.cancel();
    let _ = proxy_task.await;

    assert!(
        conn2.directory().await.is_ok(),
        "directory() must seamlessly roam to live_url after primary channel drops"
    );
    assert_eq!(conn2.server_url(), live_url);

    // Reload from disk and verify the roamed URL was persisted forward in place.
    let reloaded = ServerConnection::load(&membership_path)
        .await
        .unwrap()
        .expect("persisted membership");
    assert_eq!(reloaded.server_url(), live_url);

    // 3. Concurrent server switch race: an in-flight reprobe on old connection A
    //    finishing AFTER connection B commits to the same path must never overwrite B.
    let dir_b = tempfile::tempdir().unwrap();
    let (server_b, ready_b) = MakaServer::bind(MakaServerConfig {
        state_dir: dir_b.path().to_path_buf(),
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
    })
    .await
    .unwrap();
    let server_b_url = ready_b.server_url.clone();

    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_proxy_url = format!("http://{}/", slow_listener.local_addr().unwrap());
    let accepted = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let accepted_tx = accepted.clone();
    let release_rx = release.clone();
    let slow_proxy_task = tokio::spawn(async move {
        let mut released = false;
        while let Ok((mut inbound, _)) = slow_listener.accept().await {
            if !released {
                accepted_tx.notify_one();
                release_rx.notified().await;
                released = true;
            }
            tokio::spawn(async move {
                if let Ok(mut outbound) = tokio::net::TcpStream::connect(live_addr).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });

    let switch_dir = tempfile::tempdir().unwrap();
    let switch_path = switch_dir.path().join("maka-server.json");
    let conn_a = ServerConnection::save_membership(
        &switch_path,
        &dead_url,
        vec![dead_url.clone(), slow_proxy_url.clone()],
        None,
        conn2_token,
        false,
        None,
    )
    .await
    .unwrap();

    // Start a stale read on A (e.g. ios.readMirror or Desktop reprobe) whose primary
    // fails immediately and enters reprobe_fastest() against slow_proxy_url.
    let stale_a = conn_a.clone();
    let stale_task = tokio::spawn(async move { stale_a.directory().await });
    tokio::time::timeout(Duration::from_secs(5), accepted.notified())
        .await
        .expect("stale reprobe must reach slow_proxy_url");

    // While A's reprobe is mid-flight, enroll on server B replacing A on the same file.
    let inv_b = server_b
        .inviter()
        .create_invite(InviteRequest {
            role: InviteRole::Device,
            label: Some("SwitchedB".into()),
            ttl_secs: 300,
            max_uses: 1,
            control: false,
        })
        .await
        .unwrap();
    let id_b = DeviceIdentity::generate().unwrap();
    let conn_b = ServerConnection::enroll(
        &switch_path,
        &id_b,
        ServerEnrollment {
            server_url: server_b_url.clone(),
            server_urls: vec![server_b_url.clone()],
            invite_token: inv_b.token,
            cert_sha256: None,
            device_name: "SwitchedB".into(),
            allow_insecure_http: false,
        },
        Some(&conn_a),
    )
    .await
    .unwrap();

    // Let A's reprobe finish AFTER B has committed.
    release.notify_one();
    assert!(
        stale_task.await.unwrap().is_ok(),
        "stale A read should still complete over slow_proxy_url"
    );
    slow_proxy_task.abort();

    // Disk must still hold B, never reverted to A.
    let reloaded_b = ServerConnection::load(&switch_path)
        .await
        .unwrap()
        .expect("server B membership must persist");
    assert_eq!(reloaded_b.server_url(), server_b_url);
    assert!(reloaded_b.directory().await.is_ok());

    // 4. Failed remove must not retire the live writer; subsequent remove succeeds cleanly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let orig_mode = std::fs::metadata(switch_dir.path())
            .unwrap()
            .permissions()
            .mode();
        std::fs::set_permissions(switch_dir.path(), std::fs::Permissions::from_mode(0o500))
            .unwrap();
        let failed_remove = ServerConnection::remove(&switch_path, Some(&conn_b)).await;
        std::fs::set_permissions(
            switch_dir.path(),
            std::fs::Permissions::from_mode(orig_mode),
        )
        .unwrap();
        if failed_remove.is_err() {
            assert!(
                switch_path.exists(),
                "failed remove must leave maka-server.json untouched"
            );
        }
    }
    ServerConnection::remove(&switch_path, Some(&conn_b))
        .await
        .unwrap();
    assert!(!switch_path.exists());
    ServerConnection::remove(&membership_path, Some(&conn2))
        .await
        .unwrap();
    assert!(!membership_path.exists());

    server_b.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn builtin_server_rejects_unspecified_hosts_and_bundles_multi_channel_invite() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerInviteRequest,
        BuiltinServerInviteRole, BuiltinServerState,
    };

    tokio::time::timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready, client) = start_host(&sandbox).await;
        let socket = Path::new(ready["socketPath"].as_str().unwrap());
        let epoch = client.epoch();

        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        // 0.0.0.0 / :: must be rejected on UpdateBuiltinServer.
        assert!(
            Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::Network,
                    advertise_host: Some("0.0.0.0".into()),
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );
        assert!(
            Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::Network,
                    extra_hosts: vec!["::".into()],
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );

        // Multi-channel built-in server with an extra userspace VPN IP alongside detected LAN.
        let started = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                extra_hosts: vec!["100.72.168.38".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(started.state, BuiltinServerState::Running);
        assert!(
            started
                .reachable_addresses
                .iter()
                .any(|addr| addr.host == "100.72.168.38"),
            "reachable_addresses must include configured extra_hosts: {:?}",
            started.reachable_addresses
        );

        let inv = Client::builtin_server_invite(
            socket,
            epoch,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Host,
                label: Some("Windows".into()),
                ttl_secs: 3600,
                max_uses: 1,
                control: false,
                expected_instance_id: started.instance_id.clone(),
            },
        )
        .await
        .unwrap();
        assert!(
            inv.server_urls.iter().any(|u| u.contains("100.72.168.38")),
            "invite must include extra host URL: {:?}",
            inv.server_urls
        );
        if inv.server_urls.len() > 1 {
            assert!(
                inv.invite_uri.contains("&alt=") || inv.invite_uri.contains("?alt="),
                "multi-channel invite URI must bundle alt= parameters: {}",
                inv.invite_uri
            );
        }

        // Custom loopback (127.0.0.1 behind a reverse proxy) + Custom PEM with extra_hosts
        // (matching Workbench save shape where advertise_host is cleared and moved into extra_hosts):
        // must validate PEM SAN coverage and advertise the proxy domain instead of 127.0.0.1.
        let pem_dir = tempfile::tempdir().unwrap();
        let wrong_cert =
            rcgen::generate_simple_self_signed(vec!["other.maka.test".to_owned()]).unwrap();
        let wrong_cert_path = pem_dir.path().join("wrong-cert.pem");
        let wrong_key_path = pem_dir.path().join("wrong-key.pem");
        std::fs::write(&wrong_cert_path, wrong_cert.cert.pem()).unwrap();
        std::fs::write(&wrong_key_path, wrong_cert.signing_key.serialize_pem()).unwrap();
        assert!(
            Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::Custom,
                    bind_ip: Some("127.0.0.1".into()),
                    advertise_host: None,
                    extra_hosts: vec!["proxy.maka.test".into()],
                    tls_cert_path: Some(wrong_cert_path.display().to_string()),
                    tls_key_path: Some(wrong_key_path.display().to_string()),
                    ..Default::default()
                },
            )
            .await
            .is_err(),
            "Custom loopback with mismatched PEM SAN must fail instead of falling back to 127.0.0.1"
        );

        let proxy_cert =
            rcgen::generate_simple_self_signed(vec!["proxy.maka.test".to_owned()]).unwrap();
        let proxy_cert_path = pem_dir.path().join("proxy-cert.pem");
        let proxy_key_path = pem_dir.path().join("proxy-key.pem");
        std::fs::write(&proxy_cert_path, proxy_cert.cert.pem()).unwrap();
        std::fs::write(&proxy_key_path, proxy_cert.signing_key.serialize_pem()).unwrap();
        let proxy_started = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Custom,
                bind_ip: Some("127.0.0.1".into()),
                advertise_host: None,
                extra_hosts: vec!["proxy.maka.test".into()],
                tls_cert_path: Some(proxy_cert_path.display().to_string()),
                tls_key_path: Some(proxy_key_path.display().to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(proxy_started.state, BuiltinServerState::Running);
        let expected_proxy_url = format!("https://proxy.maka.test:{api_port}/");
        assert_eq!(
            proxy_started.server_url.as_deref(),
            Some(expected_proxy_url.as_str())
        );
        assert!(
            proxy_started
                .local_api_url
                .as_deref()
                .is_some_and(|u| u.starts_with("http://127.0.0.1:")),
            "Custom loopback PEM must keep private loopback HTTP API for local host/client"
        );
        let proxy_inv = Client::builtin_server_invite(
            socket,
            epoch,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Host,
                label: Some("ProxyPeer".into()),
                ttl_secs: 3600,
                max_uses: 1,
                control: false,
                expected_instance_id: proxy_started.instance_id.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(proxy_inv.server_url, expected_proxy_url);
        assert_eq!(proxy_inv.server_urls, vec![expected_proxy_url]);

        // Plaintext HTTP with Custom non-loopback bind IP + explicit VPN host must NOT
        // auto-append the LAN bind IP into invites or reachable addresses.
        if let Some(lan_ip) = maka_remote_transport::network::detect_reachable_addresses()
            .into_iter()
            .find_map(|addr| {
                addr.host
                    .parse::<std::net::IpAddr>()
                    .ok()
                    .filter(|ip| ip.is_ipv4() && !ip.is_loopback() && !ip.is_unspecified())
                    .map(|ip| ip.to_string())
            })
        {
            let plain_vpn = Client::update_builtin_server(
                socket,
                epoch,
                BuiltinServerConfig {
                    enabled: true,
                    api_port,
                    relay_port,
                    bind_mode: BuiltinServerBindMode::Custom,
                    bind_ip: Some(lan_ip.clone()),
                    allow_insecure_http: true,
                    advertise_host: None,
                    extra_hosts: vec!["vpn.maka.internal".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(plain_vpn.state, BuiltinServerState::Running);
            let expected_vpn_url = format!("http://vpn.maka.internal:{api_port}/");
            assert_eq!(
                plain_vpn.server_url.as_deref(),
                Some(expected_vpn_url.as_str())
            );
            let vpn_inv = Client::builtin_server_invite(
                socket,
                epoch,
                BuiltinServerInviteRequest {
                    role: BuiltinServerInviteRole::Host,
                    label: Some("VpnPeer".into()),
                    ttl_secs: 3600,
                    max_uses: 1,
                    control: false,
                    expected_instance_id: plain_vpn.instance_id.clone(),
                },
            )
            .await
            .unwrap();
            assert_eq!(vpn_inv.server_urls, vec![expected_vpn_url]);
            assert!(
                !vpn_inv.server_urls.iter().any(|u| u.contains(&lan_ip)),
                "plaintext Custom bind must not leak LAN bind IP {lan_ip} alongside explicit VPN host: {:?}",
                vpn_inv.server_urls
            );
        }

        drop(client);
        stop(host_child).await;
    })
    .await
    .expect("builtin_server_rejects_unspecified_hosts_and_bundles_multi_channel_invite timed out");
}

#[tokio::test]
async fn legacy_wildcard_relay_url_in_membership_heals_on_restart() {
    use maka_remote_pairing::DeviceIdentity;
    use maka_remote_transport::{
        TlsTrust,
        maka_server::{InviteRequest, InviteRole, MakaServer, MakaServerClient, MakaServerConfig},
    };

    tokio::time::timeout(Duration::from_secs(60), async {
        let server_dir = tempfile::tempdir().unwrap();
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            state_dir: server_dir.path().to_path_buf(),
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
        })
        .await
        .unwrap();
        let server_url = ready.server_url.clone();
        let expected_relay = ready.relay_urls[0].url.clone();

        let host_inv = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Host,
                label: Some("LegacyHost".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let dev_inv = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: Some("Observer".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let dev_id = DeviceIdentity::generate().unwrap();
        let api_client = MakaServerClient::new(&server_url, TlsTrust::System).unwrap();
        let dev_token = api_client
            .join_device(&dev_inv.token, &dev_id, "Observer".into())
            .await
            .unwrap()
            .device_token;

        // Join a real Host, stop it, then inject a legacy 0.0.0.0 relay URL into maka-server.json
        // matching pre-PR #7809 persisted state.
        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready_host, client) = start_host(&sandbox).await;
        let socket = Path::new(ready_host["socketPath"].as_str().unwrap());
        let epoch = client.epoch();
        Client::join_server(
            socket,
            epoch,
            maka_host_runtime::application::host::remote_access::JoinServer {
                server_url: server_url.clone(),
                server_urls: Vec::new(),
                invite: host_inv.token,
                name: Some("LegacyHost".into()),
                trust: maka_host_runtime::application::host::remote_access::ServerTrust::System,
                no_mirror: true,
                no_config_sync: true,
                allow_insecure_http: false,
                companion_device: None,
            },
        )
        .await
        .unwrap();
        drop(client);
        stop(host_child).await;

        let membership_path = sandbox.root.join("maka-server.json");
        let mut persisted: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&membership_path).unwrap()).unwrap();
        persisted.as_object_mut().unwrap().remove("serverProfile");
        persisted["relayUrls"] = serde_json::json!([
            { "url": "http://0.0.0.0:3340/", "quicPort": null, "certSha256": null }
        ]);
        std::fs::write(
            &membership_path,
            serde_json::to_vec_pretty(&persisted).unwrap(),
        )
        .unwrap();

        // Restart the Host: Membership::load must strip 0.0.0.0 so the first heartbeat succeeds
        // and repopulates the server's canonical relay URL.
        let (host_child2, _ready2, client2) = start_host(&sandbox).await;
        let mut healed = false;
        for _ in 0..40 {
            let disk_healed = std::fs::read(&membership_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|doc| doc.get("serverProfile") == Some(&Value::Null) && doc["relayUrls"][0]["url"] == expected_relay);
            let dir = api_client.directory(&dev_token).await.unwrap();
            let dir_healed = dir
                .hosts
                .iter()
                .any(|h| h.online && h.relay_urls.iter().any(|r| r.url == expected_relay));
            if disk_healed && dir_healed {
                healed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(
            healed,
            "Host with legacy 0.0.0.0 relay URL must self-heal on disk and in directory after restart"
        );

        drop(client2);
        stop(host_child2).await;
        server.shutdown().await.unwrap();
    })
    .await
    .expect("legacy_wildcard_relay_url_in_membership_heals_on_restart timed out");
}

#[tokio::test]
async fn builtin_server_ignores_stale_self_relay_and_rejects_self_relay_update() {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerInviteRequest,
        BuiltinServerInviteRole, BuiltinServerState, PathSource, RelayAuthUpdate,
        RemoteAccessUpdate, RemoteRelayUpdate,
    };
    use maka_remote_pairing::RelayEndpoint;
    use maka_remote_transport::{
        TlsTrust,
        maka_server::{HeartbeatRequest, MakaServerClient},
    };

    timeout(Duration::from_secs(90), async {
        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready, client) = start_host(&sandbox).await;
        let socket = Path::new(ready["socketPath"].as_str().unwrap());
        let epoch = client.epoch();

        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        // Pre-seed a stale Public Relay entry pointing at the built-in server's own loopback relay port.
        let stale_self_relay = format!("http://127.0.0.1:{relay_port}/");
        Client::update_remote_access(
            socket,
            epoch,
            RemoteAccessUpdate {
                enabled: true,
                relay_only: false,
                relays: vec![RemoteRelayUpdate {
                    endpoint: RelayEndpoint {
                        url: stale_self_relay.clone(),
                        quic_port: None,
                        cert_sha256: None,
                    },
                    ca_der_path: None,
                    auth: RelayAuthUpdate::Keep,
                }],
            },
        )
        .await
        .unwrap();

        let started = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                extra_hosts: vec!["vpn.maka.test".into()],
                allow_insecure_http: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(started.state, BuiltinServerState::Running);

        // Host must stay on ServerDefault rather than activating ManualPublic against its own relay.
        let mut server_connected = false;
        for _ in 0..80 {
            let status = Client::remote_access_status(socket, epoch, None)
                .await
                .unwrap();
            if status.paths.iter().any(|p| {
                p.source == PathSource::ServerDefault
                    && matches!(
                        p.status,
                        maka_host_runtime::application::host::remote_access::ConnectionStatus::Connected
                    )
            }) {
                assert!(
                    status
                        .paths
                        .iter()
                        .all(|p| p.source != PathSource::ManualPublic),
                    "stale self-relay must not activate ManualPublic"
                );
                server_connected = true;
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        assert!(
            server_connected,
            "ServerDefault must reach Connected even when stale self-relay is present"
        );

        // A remote peer reaching the built-in server via Tailscale/LAN Host header must receive the
        // projected Tailscale relay URL on /health, /heartbeat, and /directory (never 127.0.0.1).
        let invite = Client::builtin_server_invite(
            socket,
            epoch,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Host,
                label: Some("Windows".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
                expected_instance_id: None,
            },
        )
        .await
        .unwrap();
        assert!(
            maka_remote_client::ServerProfile::from_url(&invite.invite_uri)
                .unwrap()
                .is_none(),
            "stale self-relay must not be published as a ServerProfile control relay"
        );

        let api_addr: std::net::SocketAddr = format!("127.0.0.1:{api_port}").parse().unwrap();
        let expected_vpn_relay = format!("http://vpn.maka.test:{relay_port}/");
        let remote_client = MakaServerClient::new_with_local_override(
            &format!("http://vpn.maka.test:{api_port}/"),
            TlsTrust::System,
            true,
            Some(api_addr),
        )
        .unwrap();
        let health = remote_client.health().await.unwrap();
        assert_eq!(
            health
                .relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![expected_vpn_relay.as_str()]
        );

        let win_id = DeviceIdentity::generate().unwrap();
        let win_root: maka_remote_transport::maka_server::RegisteredRootId =
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                .parse()
                .unwrap();
        let win_joined = remote_client
            .join_host(&invite.token, &win_id, win_root, "Windows".into())
            .await
            .unwrap();
        assert_eq!(
            win_joined
                .relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![expected_vpn_relay.as_str()]
        );
        let hb = remote_client
            .heartbeat(
                &win_joined.host_token,
                &HeartbeatRequest {
                    relay_urls: win_joined.relay_urls.clone(),
                    capabilities: vec!["native-peer".into()],
                    since_revision: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            hb.relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![expected_vpn_relay.as_str()]
        );

        // Directory must project the Mac Host's own loopback relay to the remote caller's channel.
        let mut projected_ok = false;
        for _ in 0..80 {
            let dir = remote_client
                .directory(&win_joined.host_token)
                .await
                .unwrap();
            if dir.hosts.iter().any(|h| {
                h.root_id.as_str() != "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                    && h.relay_urls.iter().any(|r| r.url == expected_vpn_relay)
            }) {
                assert!(
                    dir.hosts
                        .iter()
                        .all(|h| h.relay_urls.iter().all(|r| !r.url.contains("127.0.0.1"))),
                    "projected directory must not retain loopback relay URLs: {:?}",
                    dir.hosts
                );
                projected_ok = true;
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        assert!(
            projected_ok,
            "remote caller must see the Mac Host projected onto its reachable channel, never 127.0.0.1"
        );

        // Interactively saving the built-in server's own loopback or advertised relay into Public Relay must be rejected.
        for bad_url in [stale_self_relay, expected_vpn_relay] {
            let err = match Client::update_remote_access(
                socket,
                epoch,
                RemoteAccessUpdate {
                    enabled: true,
                    relay_only: false,
                    relays: vec![RemoteRelayUpdate {
                        endpoint: RelayEndpoint {
                            url: bad_url.clone(),
                            quic_port: None,
                            cert_sha256: None,
                        },
                        ca_der_path: None,
                        auth: RelayAuthUpdate::Keep,
                    }],
                },
            )
            .await
            {
                Ok(_) => panic!("saving own built-in relay {bad_url} must fail"),
                Err(error) => error,
            };
            assert!(
                err.contains("built-in Maka Server's own relay"),
                "unexpected error for {bad_url}: {err}"
            );
        }
        assert_eq!(
            Client::builtin_server_status(socket, epoch)
                .await
                .unwrap()
                .state,
            BuiltinServerState::Running
        );

        drop(client);
        stop(host_child).await;
    })
    .await
    .expect("builtin_server_ignores_stale_self_relay_and_rejects_self_relay_update timed out");
}

#[tokio::test]
async fn loopback_control_relay_is_never_handed_to_non_loopback_callers() {
    use maka_remote_pairing::RelayEndpoint;
    use maka_remote_transport::{
        Relay, TlsTrust,
        maka_server::{
            HeartbeatRequest, InviteRequest, InviteRole, MakaServer, MakaServerClient,
            MakaServerConfig, MakaServerLimits, WebGatewayLimits,
        },
        server::RelayServer,
    };

    timeout(Duration::from_secs(60), async {
        let dir = tempfile::TempDir::new().unwrap();
        let control_relay =
            RelayServer::bind(Some("127.0.0.1:0".parse().unwrap()), None, None, None, None)
                .await
                .unwrap();
        let control_url = format!("http://{}/", control_relay.http_addr().unwrap());
        let control_ep = RelayEndpoint {
            url: control_url.clone(),
            quic_port: None,
            cert_sha256: None,
        };
        let control = Relay::new(&control_ep, None, None).unwrap();

        let tls = maka_remote_transport::server::RelayTls::self_signed(vec![
            "127.0.0.1".into(),
            "localhost".into(),
            "vpn.maka.test".into(),
        ])
        .unwrap();
        let pin = tls.cert_sha256();
        let (server, ready) = MakaServer::bind_with_control_relays(
            MakaServerConfig {
                state_dir: dir.path().join("server"),
                relay_http: Some(([127, 0, 0, 1], 0).into()),
                relay_https: Some(([127, 0, 0, 1], 0).into()),
                quic: None,
                api_http: Some(([127, 0, 0, 1], 0).into()),
                api_https: Some(([127, 0, 0, 1], 0).into()),
                advertise_host: Some("vpn.maka.test".into()),
                extra_advertise_hosts: Vec::new(),
                credentials: Some(tls),
                publish_pin: true,
                relay_auth_token: Some("co-located-secret".into()),
                admin_token: None,
                notify_webhook: None,
                limits: MakaServerLimits::default(),
                web_origins: Vec::new(),
                web_limits: WebGatewayLimits::default(),
                version: env!("CARGO_PKG_VERSION").into(),
                updates: maka_remote_transport::maka_server::ServerUpdates::Development,
                web_ui: None,
                allow_insecure_http: false,
            },
            &[control],
        )
        .await
        .unwrap();

        let api_http_addr = ready.api_http_addr.unwrap();
        let api_https_addr = ready.api_https_addr.unwrap();
        let relay_https_port = ready.relay_https_addr.unwrap().port();
        let expected_remote_relay = format!("https://vpn.maka.test:{relay_https_port}/");

        // Loopback caller still receives the local loopback control relay and NO co-located auth token.
        let local_client =
            MakaServerClient::new(&format!("http://{api_http_addr}/"), TlsTrust::System).unwrap();
        let local_health = local_client.health().await.unwrap();
        assert_eq!(
            local_health
                .relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![control_url.as_str()]
        );
        let local_inv = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Host,
                label: Some("LocalHost".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let local_id = DeviceIdentity::generate().unwrap();
        let local_root: maka_remote_transport::maka_server::RegisteredRootId =
            "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                .parse()
                .unwrap();
        let local_joined = local_client
            .join_host(&local_inv.token, &local_id, local_root.clone(), "LocalHost".into())
            .await
            .unwrap();
        assert_eq!(local_joined.directory.relay_auth_token, None);

        // Non-loopback caller must never be told to dial 127.0.0.1; it falls back to the co-located
        // HTTPS relay AND receives the co-located relay_auth_token on join, heartbeat, and directory.
        let remote_client = MakaServerClient::new_with_local_override(
            &format!("https://vpn.maka.test:{}/", api_https_addr.port()),
            TlsTrust::LeafSha256(pin),
            false,
            Some(api_https_addr),
        )
        .unwrap();
        let remote_health = remote_client.health().await.unwrap();
        assert_eq!(
            remote_health
                .relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![expected_remote_relay.as_str()]
        );

        let inv = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Host,
                label: Some("Windows".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let win_id = DeviceIdentity::generate().unwrap();
        let win_root: maka_remote_transport::maka_server::RegisteredRootId =
            "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                .parse()
                .unwrap();
        let joined = remote_client
            .join_host(&inv.token, &win_id, win_root.clone(), "Windows".into())
            .await
            .unwrap();
        assert_eq!(
            joined
                .relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![expected_remote_relay.as_str()]
        );
        assert_eq!(
            joined.directory.relay_auth_token.as_deref(),
            Some("co-located-secret")
        );
        let check_remote_hosts = |dir: &maka_remote_transport::maka_server::ServerDirectorySnapshot| {
            let hosts = &dir.hosts;
            assert!(
                hosts
                    .iter()
                    .all(|h| h.relay_urls.iter().all(|r| !r.url.contains("127.0.0.1"))),
                "non-loopback directory must never contain 127.0.0.1 control relay: {hosts:?}"
            );
            let local_entry = hosts
                .iter()
                .find(|h| h.root_id.as_str() == local_root.as_str())
                .expect("LocalHost in directory");
            assert!(
                local_entry.relay_urls.is_empty(),
                "host registered only on standalone loopback control relay must not get a fabricated co-located relay: {:?}",
                local_entry.relay_urls
            );
            let win_entry = hosts
                .iter()
                .find(|h| h.root_id.as_str() == win_root.as_str())
                .expect("Windows host in directory");
            assert_eq!(
                win_entry
                    .relay_urls
                    .iter()
                    .map(|r| r.url.as_str())
                    .collect::<Vec<_>>(),
                vec![expected_remote_relay.as_str()]
            );
        };
        check_remote_hosts(&joined.directory);

        let hb = remote_client
            .heartbeat(
                &joined.host_token,
                &HeartbeatRequest {
                    relay_urls: joined.relay_urls.clone(),
                    capabilities: vec!["native-peer".into()],
                    since_revision: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            hb.relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec![expected_remote_relay.as_str()]
        );
        assert_eq!(hb.relay_auth_token.as_deref(), Some("co-located-secret"));

        let snapshot = remote_client.directory(&joined.host_token).await.unwrap();
        assert_eq!(
            snapshot.relay_auth_token.as_deref(),
            Some("co-located-secret")
        );
        check_remote_hosts(&snapshot);

        // If LocalHost also advertises an external relay alongside the loopback control relay,
        // non-loopback directory readers strip 127.0.0.1 while preserving the external relay.
        let external_relay = RelayEndpoint {
            url: "https://relay.example.com/".into(),
            quic_port: None,
            cert_sha256: None,
        };
        local_client
            .heartbeat(
                &local_joined.host_token,
                &HeartbeatRequest {
                    relay_urls: vec![control_ep.clone(), external_relay.clone()],
                    capabilities: vec!["native-peer".into()],
                    since_revision: None,
                },
            )
            .await
            .unwrap();
        let dir_after = remote_client.directory(&joined.host_token).await.unwrap();
        let local_after = dir_after
            .hosts
            .iter()
            .find(|h| h.root_id.as_str() == local_root.as_str())
            .expect("LocalHost in directory");
        assert_eq!(
            local_after
                .relay_urls
                .iter()
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://relay.example.com/"]
        );

        server.shutdown().await.unwrap();
        control_relay.shutdown().await.unwrap();
    })
    .await
    .expect("loopback_control_relay_is_never_handed_to_non_loopback_callers timed out");
}

#[tokio::test]
async fn builtin_server_with_bearer_public_relay_keeps_server_default_for_unauthenticated_desktop()
{
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerInviteRequest,
        BuiltinServerInviteRole, BuiltinServerState, ConnectionStatus, PathSource, RelayAuthUpdate,
        RemoteAccessUpdate, RemoteRelayUpdate,
    };
    use maka_remote_client::{DeviceIdentity, ServerConnection, ServerEnrollment};
    use maka_remote_pairing::RelayEndpoint;
    use maka_remote_transport::server::{RelayServer, RelayTls};

    timeout(Duration::from_secs(90), async {
        // External private HTTPS relay requiring a Bearer token (mirrors maka.noloong.com).
        let private_token = "private-relay-bearer-secret-token-for-builtin-test";
        let private_tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
        let private_relay = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&private_tls),
            Some(private_token),
        )
        .await
        .unwrap();
        let private_relay_url = format!(
            "https://localhost:{}/",
            private_relay.https_addr().unwrap().port()
        );
        let private_cert_sha256 = private_relay.cert_sha256().map(hex::encode);

        let sandbox = Sandbox::new().await.unwrap();
        let (host_child, ready, client) = start_host(&sandbox).await;
        let socket = Path::new(ready["socketPath"].as_str().unwrap());
        let epoch = client.epoch();

        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        Client::update_remote_access(
            socket,
            epoch,
            RemoteAccessUpdate {
                enabled: true,
                relay_only: false,
                relays: vec![RemoteRelayUpdate {
                    endpoint: RelayEndpoint {
                        url: private_relay_url.clone(),
                        quic_port: None,
                        cert_sha256: private_cert_sha256.clone(),
                    },
                    ca_der_path: None,
                    auth: RelayAuthUpdate::Replace(private_token.into()),
                }],
            },
        )
        .await
        .unwrap();

        let started = Client::update_builtin_server(
            socket,
            epoch,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                extra_hosts: vec!["127.0.0.1".into()],
                allow_insecure_http: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(started.state, BuiltinServerState::Running);

        let mut both_connected = false;
        for _ in 0..100 {
            let status = Client::remote_access_status(socket, epoch, None)
                .await
                .unwrap();
            let has_server_default = status.paths.iter().any(|p| {
                p.source == PathSource::ServerDefault
                    && matches!(p.status, ConnectionStatus::Connected)
            });
            let has_manual_public = status.paths.iter().any(|p| {
                p.source == PathSource::ManualPublic
                    && matches!(p.status, ConnectionStatus::Connected)
            });
            if has_server_default && has_manual_public {
                both_connected = true;
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        assert!(
            both_connected,
            "Built-in Host must maintain both ServerDefault and ManualPublic when Public Relay requires Bearer auth"
        );

        let invite = Client::builtin_server_invite(
            socket,
            epoch,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Device,
                label: Some("WindowsDesktop".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
                expected_instance_id: None,
            },
        )
        .await
        .unwrap();
        let desktop_identity = DeviceIdentity::generate().unwrap();
        let api_url = format!("http://127.0.0.1:{api_port}/");
        let server_conn = ServerConnection::enroll(
            &sandbox.directory.path().join("desktop.server.json"),
            &desktop_identity,
            ServerEnrollment {
                server_url: api_url.clone(),
                server_urls: vec![api_url],
                invite_token: invite.token,
                cert_sha256: None,
                device_name: "WindowsDesktop".into(),
                allow_insecure_http: true,
            },
            None,
        )
        .await
        .unwrap();

        let builtin_relay_url = format!("http://127.0.0.1:{relay_port}/");
        let mut target_host = None;
        let mut directory = None;
        for _ in 0..80 {
            let dir = server_conn.directory().await.unwrap();
            if let Some(entry) = dir.hosts.iter().find(|h| {
                h.relay_urls.iter().any(|r| r.url == builtin_relay_url)
                    && h.relay_urls.iter().any(|r| r.url == private_relay_url)
            }) {
                target_host = Some(entry.clone());
                directory = Some(dir);
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let target_host = target_host
            .expect("Built-in Host directory entry must advertise both co-located relay and private relay");
        let directory = directory.unwrap();
        let mut builtin_target = target_host.clone();
        builtin_target
            .relay_urls
            .retain(|r| r.url == builtin_relay_url);
        assert_eq!(builtin_target.relay_urls.len(), 1);

        let mut remote = None;
        for _ in 0..80 {
            match directory.connect(&desktop_identity, &builtin_target).await {
                Ok(conn) => {
                    remote = Some(conn);
                    break;
                }
                Err(maka_remote_client::RemoteClientError::PeerAccessRevoked) => {
                    sleep(Duration::from_millis(100)).await;
                }
                Err(other) => panic!(
                    "unauthenticated Desktop must connect to Built-in Host via co-located relay, got: {other:?}"
                ),
            }
        }
        let remote = remote.expect("Built-in Host did not adopt enrolled Desktop grant in time");
        assert_eq!(remote.root_id(), target_host.root_id.as_str());
        assert!(!remote.endpoint_names().is_empty());
        remote.close().await.unwrap();

        drop(client);
        stop(host_child).await;
        private_relay.shutdown().await.unwrap();
        sandbox.directory.close().unwrap();
    })
    .await
    .expect("builtin server + bearer public relay test timed out");
}

#[tokio::test]
async fn builtin_server_with_private_bearer_relay_auto_grants_joined_host_and_desktop_without_root_secret()
 {
    use maka_host_runtime::application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerInviteRequest,
        BuiltinServerInviteRole, BuiltinServerState, ConnectionStatus, PathSource, RelayAuthUpdate,
        RemoteAccessUpdate, RemoteRelayUpdate,
    };
    use maka_remote_client::{DeviceIdentity, ServerConnection, ServerEnrollment};
    use maka_remote_pairing::{
        DevicePublicKey, FLEET_GRANT_BUCKET_SECS, FLEET_GRANT_MIN_TTL_SECS, RelayEndpoint,
        RelayGrantScope, RelaySecret,
    };
    use maka_remote_transport::{
        ServerInvitation,
        server::{RelayServer, RelayTls},
    };

    timeout(Duration::from_secs(120), async {
        let root_secret = "pr3-private-relay-root-secret-never-leaked";
        let private_tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
        let private_relay = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&private_tls),
            Some(root_secret),
        )
        .await
        .unwrap();
        let private_relay_url = format!(
            "https://localhost:{}/",
            private_relay.https_addr().unwrap().port()
        );
        let private_cert_sha256 = private_relay.cert_sha256().map(hex::encode);

        // Host A: Built-in Server + private Bearer relay (forced relay-only to simulate public NAT).
        let sandbox_a = Sandbox::new().await.unwrap();
        let (host_a_child, ready_a, client_a) = start_host(&sandbox_a).await;
        let socket_a = Path::new(ready_a["socketPath"].as_str().unwrap());
        let epoch_a = client_a.epoch();
        let root_a_id = ready_a["rootId"].as_str().unwrap().to_owned();

        let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_port = api_listener.local_addr().unwrap().port();
        let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        drop(api_listener);
        drop(relay_listener);

        Client::update_remote_access(
            socket_a,
            epoch_a,
            RemoteAccessUpdate {
                enabled: true,
                relay_only: true,
                relays: vec![RemoteRelayUpdate {
                    endpoint: RelayEndpoint {
                        url: private_relay_url.clone(),
                        quic_port: None,
                        cert_sha256: private_cert_sha256.clone(),
                    },
                    ca_der_path: None,
                    auth: RelayAuthUpdate::Replace(root_secret.into()),
                }],
            },
        )
        .await
        .unwrap();

        let started = Client::update_builtin_server(
            socket_a,
            epoch_a,
            BuiltinServerConfig {
                enabled: true,
                api_port,
                relay_port,
                bind_mode: BuiltinServerBindMode::Network,
                extra_hosts: vec!["127.0.0.1".into()],
                allow_insecure_http: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(started.state, BuiltinServerState::Running);

        let mut host_a_ready = false;
        for _ in 0..100 {
            let status = Client::remote_access_status(socket_a, epoch_a, None)
                .await
                .unwrap();
            let has_default = status.paths.iter().any(|p| {
                p.source == PathSource::ServerDefault
                    && matches!(p.status, ConnectionStatus::Connected)
            });
            let has_manual = status.paths.iter().any(|p| {
                p.source == PathSource::ManualPublic
                    && matches!(p.status, ConnectionStatus::Connected)
            });
            if has_default && has_manual {
                host_a_ready = true;
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        assert!(
            host_a_ready,
            "Host A did not connect both ServerDefault and ManualPublic"
        );

        // Issue Host and Device invites over the private relay (must contain ServerJoin mrg1 grant, never K).
        let host_invite = Client::builtin_server_invite(
            socket_a,
            epoch_a,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Host,
                label: Some("RemoteHostB".into()),
                ttl_secs: 600,
                max_uses: 1,
                control: false,
                expected_instance_id: None,
            },
        )
        .await
        .unwrap();
        let device_invite = Client::builtin_server_invite(
            socket_a,
            epoch_a,
            BuiltinServerInviteRequest {
                role: BuiltinServerInviteRole::Device,
                label: Some("RemoteDesktop".into()),
                ttl_secs: 600,
                max_uses: 1,
                control: true,
                expected_instance_id: None,
            },
        )
        .await
        .unwrap();

        assert!(
            host_invite.invite_uri.contains("relayGrants"),
            "Host invite must include ServerJoin relayGrants: {}",
            host_invite.invite_uri
        );
        assert!(
            device_invite.invite_uri.contains("relayGrants"),
            "Device invite must include ServerJoin relayGrants: {}",
            device_invite.invite_uri
        );
        assert!(!host_invite.invite_uri.contains(root_secret));
        assert!(!device_invite.invite_uri.contains(root_secret));

        let parsed_host_invite = ServerInvitation::parse(&host_invite.invite_uri).unwrap();
        let parsed_device_invite = ServerInvitation::parse(&device_invite.invite_uri).unwrap();
        let host_join_grant =
            maka_remote_transport::ServerProfile::from_url(&parsed_host_invite.server_url)
                .unwrap()
                .unwrap()
                .relay_grants
                .get(&private_relay_url)
                .cloned()
                .expect("host invite ServerJoin grant");
        let device_join_grant =
            maka_remote_transport::ServerProfile::from_url(&parsed_device_invite.server_url)
                .unwrap()
                .unwrap()
                .relay_grants
                .get(&private_relay_url)
                .cloned()
                .expect("device invite ServerJoin grant");
        let secret = RelaySecret::new(root_secret).unwrap();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let any_peer = DeviceIdentity::generate().unwrap().public_key();
        let host_join_claims = secret
            .verify_grant(&host_join_grant, &any_peer, now_secs)
            .expect("host invite ServerJoin grant must verify");
        assert_eq!(host_join_claims.scope, RelayGrantScope::ServerJoin);
        assert_eq!(host_join_claims.sub, None);
        let device_join_claims = secret
            .verify_grant(&device_join_grant, &any_peer, now_secs)
            .expect("device invite ServerJoin grant must verify");
        assert_eq!(device_join_claims.scope, RelayGrantScope::ServerJoin);
        assert_eq!(device_join_claims.sub, None);

        // Host B: zero relay configuration, joins purely via the invite link through the private Bearer relay.
        let sandbox_b = Sandbox::new().await.unwrap();
        let mut join_cmd = command(&sandbox_b, "join-host-b");
        join_cmd
            .args([
                "host",
                "join",
                "--invite-link",
                &host_invite.invite_uri,
                "--root",
            ])
            .arg(&sandbox_b.root);
        let joined_b = output(join_cmd).await;
        let root_b_id = joined_b["rootId"].as_str().unwrap().to_owned();
        assert_ne!(root_a_id, root_b_id);

        let host_b_membership_text =
            tokio::fs::read_to_string(sandbox_b.root.join("maka-server.json"))
                .await
                .unwrap();
        assert!(
            !host_b_membership_text.contains(root_secret),
            "Host B maka-server.json must never persist root relay secret"
        );
        assert!(
            host_b_membership_text.contains("mrg1.")
                && !host_b_membership_text.contains(&host_join_grant),
            "Host B maka-server.json must upgrade ServerJoin grant to peer-bound Fleet grant"
        );

        let (host_b_child, _ready_b, _client_b) = start_host(&sandbox_b).await;

        // Zero-config Desktop device enrolls via the private Bearer relay using only device_invite.
        let desktop_identity = DeviceIdentity::generate().unwrap();
        let desktop_path = sandbox_b.directory.path().join("desktop.server.json");
        let enrollment =
            ServerEnrollment::from_invite(&device_invite.invite_uri, "RemoteDesktop".into())
                .unwrap();
        let desktop_conn =
            ServerConnection::enroll(&desktop_path, &desktop_identity, enrollment, None)
                .await
                .unwrap();

        let desktop_file_text = tokio::fs::read_to_string(&desktop_path).await.unwrap();
        assert!(
            !desktop_file_text.contains(root_secret),
            "Desktop server.json must never persist root relay secret"
        );
        assert!(
            desktop_file_text.contains("mrg1.") && !desktop_file_text.contains(&device_join_grant),
            "Desktop server.json must upgrade ServerJoin grant to peer-bound Fleet grant"
        );
        let desktop_json: Value = serde_json::from_str(&desktop_file_text).unwrap();
        let desktop_fleet_grant = desktop_json["serverProfile"]["relayGrants"][&private_relay_url]
            .as_str()
            .expect("Desktop persisted Fleet grant");
        let desktop_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let desktop_claims = secret
            .verify_grant(
                desktop_fleet_grant,
                &desktop_identity.public_key(),
                desktop_now,
            )
            .expect("Desktop Fleet grant must cryptographically verify against desktop key");
        assert_eq!(desktop_claims.scope, RelayGrantScope::Fleet);
        assert_eq!(desktop_claims.sub, Some(desktop_identity.public_key()));
        let desktop_ttl = desktop_claims.exp_unix_secs.saturating_sub(desktop_now);
        assert!(
            (FLEET_GRANT_MIN_TTL_SECS.saturating_sub(60)
                ..=FLEET_GRANT_MIN_TTL_SECS + FLEET_GRANT_BUCKET_SECS)
                .contains(&desktop_ttl),
            "unexpected Desktop Fleet grant TTL: {desktop_ttl}s"
        );

        let snapshot = desktop_conn.snapshot().await.unwrap();
        let snapshot_json = serde_json::to_string(&snapshot).unwrap();
        assert!(snapshot_json.contains("mrg1."));
        assert!(!snapshot_json.contains(root_secret));

        // Wait until both Built-in Host A and Joined Host B are online over the private relay.
        let (directory, host_a_entry, host_b_entry) = loop {
            let dir = desktop_conn.directory().await.unwrap();
            let a = dir
                .hosts
                .iter()
                .find(|h| {
                    h.root_id.as_str() == root_a_id
                        && h.online
                        && h.relay_urls.iter().any(|r| r.url == private_relay_url)
                })
                .cloned();
            let b = dir
                .hosts
                .iter()
                .find(|h| {
                    h.root_id.as_str() == root_b_id
                        && h.online
                        && h.relay_urls.iter().any(|r| r.url == private_relay_url)
                })
                .cloned();
            if let (Some(a), Some(b)) = (a, b) {
                break (dir, a, b);
            }
            sleep(Duration::from_millis(100)).await;
        };

        // Connect Desktop -> Host A strictly through the private Bearer relay.
        let mut host_a_private = host_a_entry.clone();
        host_a_private
            .relay_urls
            .retain(|r| r.url == private_relay_url);
        assert_eq!(host_a_private.relay_urls.len(), 1);

        let conn_a = loop {
            match directory.connect(&desktop_identity, &host_a_private).await {
                Ok(conn) => break conn,
                Err(maka_remote_client::RemoteClientError::PeerAccessRevoked) => {
                    sleep(Duration::from_millis(100)).await;
                }
                Err(other) => panic!("Desktop -> Host A over private relay failed: {other:?}"),
            }
        };
        assert_eq!(conn_a.root_id(), root_a_id);
        assert!(!conn_a.endpoint_names().is_empty());

        // Cryptographically verify Host B persisted a 29-30d Fleet grant bound to Host B's key.
        let host_b_json: Value = serde_json::from_str(&host_b_membership_text).unwrap();
        let host_b_fleet_grant = host_b_json["serverProfile"]["relayGrants"][&private_relay_url]
            .as_str()
            .expect("Host B persisted Fleet grant");
        let host_b_pub_bytes: [u8; 32] = hex::decode(host_b_entry.peer_id.as_str())
            .unwrap()
            .try_into()
            .unwrap();
        let host_b_pub = DevicePublicKey::from_bytes(&host_b_pub_bytes)
            .expect("Host B peer_id decodes as DevicePublicKey");
        let host_b_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let host_b_claims = secret
            .verify_grant(host_b_fleet_grant, &host_b_pub, host_b_now)
            .expect("Host B Fleet grant must cryptographically verify against Host B key");
        assert_eq!(host_b_claims.scope, RelayGrantScope::Fleet);
        assert_eq!(host_b_claims.sub, Some(host_b_pub));
        let host_b_ttl = host_b_claims.exp_unix_secs.saturating_sub(host_b_now);
        assert!(
            (FLEET_GRANT_MIN_TTL_SECS.saturating_sub(60)
                ..=FLEET_GRANT_MIN_TTL_SECS + FLEET_GRANT_BUCKET_SECS)
                .contains(&host_b_ttl),
            "unexpected Host B Fleet grant TTL: {host_b_ttl}s"
        );

        // Connect Desktop -> Host B (relay-only) concurrently on the same private Bearer relay.
        let conn_b = loop {
            match directory.connect(&desktop_identity, &host_b_entry).await {
                Ok(conn) => break conn,
                Err(maka_remote_client::RemoteClientError::PeerAccessRevoked) => {
                    sleep(Duration::from_millis(100)).await;
                }
                Err(other) => panic!("Desktop -> Host B over private relay failed: {other:?}"),
            }
        };
        assert_eq!(conn_b.root_id(), root_b_id);
        assert!(!conn_b.endpoint_names().is_empty());
        conn_a.close().await.unwrap();
        conn_b.close().await.unwrap();
        drop(directory);
        drop(desktop_conn);

        // Cold reload Desktop from disk using only the persisted 24h Fleet grant.
        let reloaded = ServerConnection::load_with_identity(&desktop_path, Some(&desktop_identity))
            .await
            .unwrap()
            .expect("persisted desktop membership");
        let reloaded_dir = reloaded.directory().await.unwrap();
        let reloaded_b = reloaded_dir
            .hosts
            .iter()
            .find(|h| h.root_id.as_str() == root_b_id)
            .cloned()
            .expect("Host B in reloaded directory");
        let conn_b2 = reloaded_dir
            .connect(&desktop_identity, &reloaded_b)
            .await
            .unwrap();
        assert_eq!(conn_b2.root_id(), root_b_id);
        conn_b2.close().await.unwrap();

        // Revoke Desktop device and verify immediate directory & Host B denial.
        assert!(
            reloaded
                .revoke_device(&desktop_identity.public_key().to_string())
                .await
                .unwrap()
        );
        let dir_err = reloaded
            .directory()
            .await
            .err()
            .expect("revoked device must fail directory");
        assert!(
            dir_err.is_unauthorized(),
            "expected 401 after revoke, got: {dir_err:?}"
        );

        let mut revoked_at_host_b = false;
        for _ in 0..80 {
            match reloaded_dir.connect(&desktop_identity, &reloaded_b).await {
                Err(maka_remote_client::RemoteClientError::PeerAccessRevoked) => {
                    revoked_at_host_b = true;
                    break;
                }
                Ok(conn) => {
                    let _ = conn.close().await;
                    sleep(Duration::from_millis(100)).await;
                }
                Err(_) => {
                    sleep(Duration::from_millis(100)).await;
                }
            }
        }
        assert!(revoked_at_host_b, "Host B must enforce Desktop revocation");

        // The 401 returned by reloaded.directory() above must have automatically cleared
        // persisted relayGrants on disk without any manual clear_relay_grants() call.
        let cleared_desktop: Value =
            serde_json::from_str(&tokio::fs::read_to_string(&desktop_path).await.unwrap()).unwrap();
        assert!(
            cleared_desktop["serverProfile"]
                .get("relayGrants")
                .is_none_or(|v| v.as_object().is_some_and(|m| m.is_empty())),
            "401 revocation handler must wipe persisted relayGrants on disk: {cleared_desktop}"
        );

        drop(client_a);
        stop(host_b_child).await;
        stop(host_a_child).await;
        private_relay.shutdown().await.unwrap();
        sandbox_b.directory.close().unwrap();
        sandbox_a.directory.close().unwrap();
    })
    .await
    .expect("private bearer relay auto-grant end-to-end test timed out");
}
