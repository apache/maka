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

use super::{Live, RELAY_TOKEN, RpcDriver, https_relay, logs_host, test_host};
use futures_util::{SinkExt, StreamExt};
use maka_host_runtime::{application::host::websocket::WebSocketListener, ipc::LocalListener};
use maka_ios_shell::{bridge::HostBridge, engine_config};
use maka_remote_client::TlsTrust;
use maka_remote_transport::websocket::WebSocketEndpoint;
use nsh_core::{
    Size,
    platform::{Environment, Os},
    prelude::px,
};
use nsh_engine::{App, Bundle, BundleCode, HostChannel};
use nsh_testing::Headless;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;

struct Remote {
    root: String,
    bearer: String,
    addr: SocketAddr,
    stop: CancellationToken,
    server: JoinHandle<Result<(), String>>,
    _dir: tempfile::TempDir,
}

impl Remote {
    async fn start() -> Self {
        Self::serve(logs_host().await).await
    }

    async fn serve((dir, host): (tempfile::TempDir, std::sync::Arc<super::Host>)) -> Self {
        #[cfg(unix)]
        let socket = dir.path().join("host.sock");
        #[cfg(windows)]
        let socket = std::path::PathBuf::from(format!(
            r"\\.\pipe\maka-ios-recovery-{}",
            uuid::Uuid::new_v4()
        ));
        let local = LocalListener::bind(&socket).unwrap();
        let listener = WebSocketListener::bind("127.0.0.1:0".parse().unwrap(), vec![])
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let access = host
            .prepare_access("ios-recovery-fixture".into())
            .await
            .unwrap();
        let stop = CancellationToken::new();
        let server = tokio::spawn({
            let stop = stop.clone();
            async move { host.serve(local, Some(listener), stop).await }
        });
        Self {
            root: access.root_id,
            bearer: access.credential,
            addr,
            stop,
            server,
            _dir: dir,
        }
    }

    async fn connect(&self, driver: &mut RpcDriver, addr: SocketAddr) -> Value {
        let snapshot = driver
            .call(
                "ios.connectWebSocket",
                json!({
                    "rootId": self.root,
                    "endpoint": format!("ws://{addr}/runtime-host"),
                    "bearer": self.bearer,
                }),
            )
            .await;
        snapshot["connections"][&self.root]["connection"].clone()
    }

    async fn web_snapshot(&self, driver: &mut RpcDriver) -> Value {
        driver
            .call(
                "ios.hostQuery",
                json!({
                    "rootId": self.root, "endpoint": "web", "method": "snapshot", "input": {}
                }),
            )
            .await["value"]
            .clone()
    }

    async fn close(mut self) {
        self.stop.cancel();
        (&mut self.server).await.unwrap().unwrap();
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.stop.cancel();
        self.server.abort();
    }
}

async fn launch(
    support: &Path,
    source: Option<&str>,
) -> (
    HostBridge,
    Headless,
    RpcDriver,
    mpsc::UnboundedReceiver<Value>,
) {
    let runtime = Handle::current();
    let channel = HostChannel::new();
    let bridge = HostBridge::attach(channel.clone(), support.into(), runtime.clone())
        .await
        .unwrap();
    let (reply, replies) = mpsc::unbounded_channel();
    let (recovery, recovered) = mpsc::unbounded_channel();
    for (name, sender) in [("test.reply", reply), ("test.recovery", recovery)] {
        channel.handle(name, move |mut call| {
            sender.send(call.take_data()).unwrap();
        });
    }
    let mut config = engine_config(channel.clone(), runtime);
    if let Some(source) = source {
        config.app = Bundle::source(source.to_owned())
            .with_capabilities_json(Some(r#"{"host":true}"#))
            .unwrap()
            .into();
    } else {
        let App::Js(bundle) = &mut config.app else {
            unreachable!()
        };
        let BundleCode::Source(source) = &mut bundle.code else {
            unreachable!()
        };
        source.insert_str(0, RPC_SOURCE);
        bundle
            .policy
            .declared
            .as_mut()
            .unwrap()
            .host
            .extend(["test.reply".into(), "test.recovery".into()]);
        config.viewport = Size::new(px(390.), px(844.));
        config.environment = Environment {
            os: Os::MacOs,
            reduce_motion: true,
            ..Environment::default()
        };
    }
    let engine = Headless::start(config).unwrap();
    (bridge, engine, RpcDriver { channel, replies }, recovered)
}

const RPC_SOURCE: &str = r#"
        import { host as rpcTestHost } from 'nsh';
        rpcTestHost.on('test.rpc', async ([[name, data]]) => {
          try { rpcTestHost.post('test.reply', [{ok: await rpcTestHost.call(name, data, {timeout: 0})}]); }
          catch (error) { rpcTestHost.post('test.reply', [{error: String(error)}]); }
        });
        rpcTestHost.on('ios.operationRecovery', data => rpcTestHost.post('test.recovery', data));
        "#;

async fn hold_mutation_reply(
    listener: TcpListener,
    upstream_addr: SocketAddr,
    bearer: String,
    target: (&'static str, &'static str),
    terminal: oneshot::Sender<Value>,
    release: oneshot::Receiver<()>,
    forward_retries: bool,
) {
    let endpoint = Arc::new(
        WebSocketEndpoint::new(
            &format!("ws://{upstream_addr}/runtime-host"),
            TlsTrust::System,
        )
        .unwrap(),
    );
    let fault = Arc::new(Mutex::new(Some((terminal, release))));
    let dropped = CancellationToken::new();
    let mut streams = JoinSet::new();
    loop {
        let socket = tokio::select! {
            accepted = listener.accept() => accepted.unwrap().0,
            () = dropped.cancelled(), if !forward_retries => break,
            result = streams.join_next(), if !streams.is_empty() => {
                result.unwrap().unwrap();
                continue;
            }
        };
        let (endpoint, bearer, fault, dropped) = (
            endpoint.clone(),
            bearer.clone(),
            fault.clone(),
            dropped.clone(),
        );
        streams.spawn(async move {
            let mut phone = accept_async(socket).await.unwrap();
            let mut host = endpoint.open(Some(&bearer)).await.unwrap();
            let mut matching_call = false;
            loop {
                tokio::select! {
                    message = phone.next() => {
                        let Some(Ok(message)) = message else { break };
                        if let Message::Binary(bytes) = &message
                            && let Ok(frame) = serde_json::from_slice::<Value>(bytes)
                            && frame["endpoint"] == target.0
                            && frame["method"] == target.1
                        {
                            matching_call = true;
                        }
                        if host.send(message).await.is_err() { break; }
                    }
                    message = host.next() => {
                        let Some(Ok(message)) = message else { break };
                        if matching_call
                            && let Message::Binary(bytes) = &message
                            && let Ok(frame) = serde_json::from_slice::<Value>(bytes)
                            && frame["kind"] == "mutation"
                        {
                            let fault = fault.lock().unwrap().take();
                            if let Some((terminal, release)) = fault {
                                terminal.send(frame).unwrap();
                                release.await.unwrap();
                                dropped.cancel();
                                break;
                            }
                        }
                        if phone.send(message).await.is_err() { break; }
                    }
                }
            }
        });
    }
    streams.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn interrupted_write_reopens_and_reconciles_only_on_its_original_host() {
    timeout(Duration::from_secs(30), async {
        let support = tempfile::tempdir().unwrap();
        let a = Remote::start().await;
        let b = Remote::start().await;
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        let (terminal, completed) = oneshot::channel();
        let (release, dropped) = oneshot::channel();
        let proxy = tokio::spawn(hold_mutation_reply(proxy, a.addr, a.bearer.clone(), ("web", "save"), terminal, dropped, false));

        let (bridge, engine, mut driver, _) = launch(support.path(), Some(RPC_SOURCE)).await;
        let admission = a.connect(&mut driver, proxy_addr).await;
        b.connect(&mut driver, b.addr).await;
        let untouched_b = b.web_snapshot(&mut driver).await;
        let missing = driver.batch(json!([
            ["ios.hostQuery", {"endpoint":"web","method":"snapshot","input":{}}]
        ])).await;
        assert!(missing[0]["error"].as_str().unwrap().contains("rootId"));
        let unknown = driver.batch(json!([
            ["ios.hostQuery", {"rootId":"unregistered","endpoint":"web","method":"snapshot","input":{}}]
        ])).await;
        assert!(unknown[0]["error"].as_str().unwrap().contains("unknown Root 'unregistered'"));

        driver.channel.send("test.rpc", json!([["ios.hostMutate", {
            "rootId": a.root, "generation": admission["generation"],
            "operationId": uuid::Uuid::new_v4(),
            "endpoint": "web", "method": "save",
            "input": {"revision":null,"settings":{"enabled":true,"source":"custom","backend":{"kind":"tavily"}}},
        }]])).unwrap();
        let finished = completed.await.unwrap();
        let committed = &finished["reply"]["receipt"]["outcome"]["result"]["value"];
        assert_eq!(committed["kind"], "updated", "{finished}");
        assert!(driver.replies.try_recv().is_err(), "the terminal reply reached iOS");

        drop(bridge);
        drop(engine);
        drop(driver);
        release.send(()).unwrap();
        proxy.await.unwrap();

        let (bridge, engine, mut driver, mut recovered) = launch(support.path(), Some(RPC_SOURCE)).await;
        b.connect(&mut driver, b.addr).await;
        assert_eq!(b.web_snapshot(&mut driver).await, untouched_b);
        let a_reopened = a.connect(&mut driver, a.addr).await;
        assert_ne!(a_reopened["session"], admission["session"]);
        assert_eq!(
            recovered.recv().await.unwrap(),
            json!({"rootId":a.root,"session":a_reopened["session"],"settled":1,"pending":0}),
        );
        assert_eq!(a.web_snapshot(&mut driver).await, committed["snapshot"]);
        assert_eq!(b.web_snapshot(&mut driver).await, untouched_b);

        drop(engine);
        bridge.close().await.unwrap();
        a.close().await;
        b.close().await;
    }).await.expect("timed out recovering the interrupted iOS write");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn retrying_a_room_submission_after_a_lost_reply_produces_one_post() {
    room_send_lost_reply(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_new_identical_room_submission_after_recovery_produces_a_second_post() {
    room_send_lost_reply(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn retrying_create_room_after_a_lost_receipt_opens_the_original_room() {
    timeout(Duration::from_secs(30), async {
        let support = tempfile::tempdir().unwrap();
        let (dir, host, _) = test_host(true).await;
        let remote = Remote::serve((dir, host)).await;
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = proxy.local_addr().unwrap();
        let (terminal, completed) = oneshot::channel();
        let (release, dropped) = oneshot::channel();
        let proxy = tokio::spawn(hold_mutation_reply(
            proxy,
            remote.addr,
            remote.bearer.clone(),
            ("agent", "create"),
            terminal,
            dropped,
            true,
        ));
        let (bridge, mut app, mut driver, _) = launch(support.path(), None).await;
        app.wait_for("label:Paste pairing link or connect manually")
            .unwrap();
        app.press("label:Paste pairing link or connect manually")
            .unwrap();
        app.press("label:Custom relay or WebSocket").unwrap();
        app.type_text(
            "label:WebSocket endpoint",
            &format!("ws://{address}/runtime-host"),
        )
        .unwrap();
        app.type_text("label:Root ID", &remote.root).unwrap();
        app.type_text("label:Bearer token", &remote.bearer).unwrap();
        app.scroll("id:advanced-connect-form", px(2_000.)).unwrap();
        app.press("label:Connect via WebSocket").unwrap();

        let workspace = remote._dir.path().canonicalize().unwrap().join("workspace");
        let workspace = format!("text: {}", workspace.display());
        let open_create = |app: &mut Headless| {
            // The header and empty-list button both open this form.
            let new_chat = "label:New Chat >> nth=0";
            app.wait_for(new_chat).unwrap();
            app.press(new_chat).unwrap();
            app.wait_for(&workspace).unwrap();
            app.press("label:Room").unwrap();
            app.wait_for_gone("text:Loading…", Duration::from_secs(3))
                .unwrap();
            app.press("label:Create Room").unwrap();
        };
        open_create(&mut app);
        let finished = completed.await.unwrap();
        let committed = &finished["reply"]["receipt"]["outcome"]["result"]["value"];
        assert_eq!(committed["kind"], "created", "{finished}");
        let first_id = committed["session"]["id"].as_str().unwrap();
        release.send(()).unwrap();
        app.wait_for("text:/Host mutation result was not acknowledged/")
            .unwrap();
        app.press("label:Create Room").unwrap();
        app.wait_for("label:Message composer").unwrap();

        let list = json!({
            "rootId":remote.root, "endpoint":"agent", "method":"list",
            "input":{"filter":"all","position":{"kind":"start"},"scope":{"kind":"all"}}
        });
        let first = driver.call("ios.hostQuery", list.clone()).await;
        let sessions = first["value"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{first}");
        assert_eq!(sessions[0]["id"], first_id);

        app.press("label:Chats").unwrap();
        open_create(&mut app);
        app.wait_for("label:Message composer").unwrap();
        let second = driver.call("ios.hostQuery", list).await;
        let sessions = second["value"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2, "{second}");
        assert!(
            sessions
                .iter()
                .all(|session| session["kind"] == "room" && session["title"] == "New Room"),
            "{second}"
        );
        assert_eq!(
            sessions
                .iter()
                .filter(|session| session["id"] == first_id)
                .count(),
            1
        );

        drop(app);
        bridge.close().await.unwrap();
        proxy.abort();
        let _ = proxy.await;
        remote.close().await;
    })
    .await
    .unwrap();
}

async fn room_posts(driver: &mut RpcDriver, root: &str, id: &str) -> Vec<Value> {
    let history = driver
        .call(
            "ios.hostQuery",
            json!({
                "rootId":root,"endpoint":"agent","method":"history",
                "input":{"sessionId":id, "position":{"kind":"tail"}, "view":"chat",
                  "through":null, "includeThinking":false}
            }),
        )
        .await;
    history["value"]["page"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

async fn room_send_lost_reply(reconcile: bool) {
    let (dir, host, _) = test_host(true).await;
    let remote = Remote::serve((dir, host)).await;
    timeout(Duration::from_secs(30), async {
        let support = tempfile::tempdir().unwrap();
        let source = include_str!(concat!(env!("OUT_DIR"), "/retry-send.js"));
        let (bridge, engine, mut driver, mut recovered) = launch(support.path(), Some(source)).await;
        let admission = remote.connect(&mut driver, remote.addr).await;
        let created = driver.call("ios.hostMutate", json!({
            "rootId": remote.root,
            "generation": admission["generation"],
            "endpoint": "agent",
            "method": "create",
            "operationId": uuid::Uuid::new_v4(),
            "input": {
                "title": "Lost reply",
                "kind": "room",
                "automaticTitle": false,
                "labels": [],
                "workspace": {"kind":"directory","path":remote._dir.path().join("workspace")},
            }
        })).await;
        let id = created["value"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(driver.call("test.openRoom", json!({
            "rootId":remote.root,"session":created["value"]["session"],
        })).await, true);

        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = proxy.local_addr().unwrap();
        let (terminal, completed) = oneshot::channel();
        let (release, dropped) = oneshot::channel();
        let proxy = tokio::spawn(hold_mutation_reply(
            proxy,
            remote.addr,
            remote.bearer.clone(),
            ("agent", "send"),
            terminal,
            dropped,
            true,
        ));
        remote.connect(&mut driver, address).await;
        driver.channel.send("test.rpc", json!([["test.send", {}]])).unwrap();
        let finished = tokio::select! {
            finished = completed => finished.unwrap(),
            reply = driver.replies.recv() => panic!("composer returned before Confirm: {reply:?}"),
        };
        let committed = &finished["reply"]["receipt"]["outcome"]["result"]["value"];
        assert_eq!(committed["sessionId"], id, "{finished}");
        assert!(
            driver.replies.try_recv().is_err(),
            "the terminal reply reached iOS"
        );
        release.send(()).unwrap();
        let failed = driver.replies.recv().await.unwrap();
        assert_eq!(failed, json!([{"ok":false}]));
        assert_eq!(driver.call("test.unconfirmed", json!({})).await, 1);

        if reconcile {
            let admission = remote.connect(&mut driver, remote.addr).await;
            assert_eq!(
                recovered.recv().await.unwrap(),
                json!({"rootId":remote.root,"session":admission["session"],"settled":1,"pending":0}),
            );
            assert_eq!(driver.call("test.unconfirmed", json!({})).await, 0);
            let posts = room_posts(&mut driver, &remote.root, &id).await;
            assert_eq!(posts.len(), 1);
            assert_eq!(posts[0]["id"], committed["messageId"]);
            assert_eq!(driver.call("test.send", json!({})).await, true);
        } else {
            assert_eq!(driver.call("test.retry", json!({})).await, true);
            assert_eq!(driver.call("test.unconfirmed", json!({})).await, 0);
        }
        let posts = room_posts(&mut driver, &remote.root, &id).await;
        assert_eq!(posts.len(), if reconcile { 2 } else { 1 }, "{posts:?}");
        assert!(posts.iter().any(|post| post["id"] == committed["messageId"]));
        assert!(posts.iter().all(|post| post["content"]["text"] == "ok"), "{posts:?}");
        if reconcile {
            assert_ne!(posts[0]["id"], posts[1]["id"]);
        }
        drop(engine);
        bridge.close().await.unwrap();
        proxy.abort();
        let _ = proxy.await;
    })
    .await
    .unwrap();
    remote.close().await;
}

async fn directory_server(
    listener: TcpListener,
    snapshot: std::sync::Arc<std::sync::Mutex<Value>>,
    relay: Value,
    root: String,
    offline: String,
) {
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept() => {
                let (stream, _) = result.unwrap();
                let snapshot = snapshot.clone();
                let relay = relay.clone();
                let root = root.clone();
                let offline = offline.clone();
                requests.spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let Some(target) = line.split_ascii_whitespace().nth(1).map(str::to_owned) else {
                        return;
                    };
                    let mut bearer = None;
                    loop {
                        line.clear();
                        if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                            break;
                        }
                        if let Some((key, value)) = line.split_once(':')
                            && key.eq_ignore_ascii_case("authorization")
                        {
                            bearer = Some(value.trim().to_owned());
                        }
                    }
                    let path = target.split('?').next().unwrap();
                    if path != "/api/v1/health" {
                        assert_eq!(bearer.as_deref(), Some(if path == "/api/v1/devices/join" {
                            "Bearer test-device-invite"
                        } else {
                            "Bearer test-device-member"
                        }));
                    }
                    let (status, body) = match path {
                        "/api/v1/health" => ("200 OK", json!({"relayUrls":[relay]})),
                        "/api/v1/devices/join" => ("200 OK", json!({"deviceToken":"test-device-member"})),
                        "/api/v1/directory" => ("200 OK", snapshot.lock().unwrap().clone()),
                        "/api/v1/mirror/projects" => ("200 OK", json!({
                            "projects":[{"repoIdentity":"fixture/maka","checkouts":[{
                                "rootId":root,"projectId":"project","name":"Fixture project"
                            }]}],
                            "coverage":[]
                        })),
                        "/api/v1/mirror/sessions" => ("200 OK", json!({
                            "sessions":[{"rootId":root,"sessionId":"room","kind":"room","title":"Mirrored Room"}],
                            "nextCursor":null,"coverage":[]
                        })),
                        "/api/v1/mirror/search" => {
                            assert!(target.contains("q=needle"));
                            ("200 OK", json!({"hits":[
                                {"rootId":root,"sessionId":"room","title":"Mirrored Room","snippet":"needle on first"},
                                {"rootId":offline,"sessionId":"chat","title":"Mirrored chat","snippet":"needle on second"}
                            ],"coverage":[]}))
                        }
                        _ if path.ends_with("/room") => {
                            if target.contains("obsolete") {
                                ("409 Conflict", Value::Null)
                            } else if target.contains("large") {
                                ("413 Payload Too Large", Value::Null)
                            } else {
                                let more = target.contains("cursor=");
                                ("200 OK", json!({"rootId":root,"sessionId":"room","kind":"room",
                                    "lastSyncedAtMs":123456,
                                    "messages":[{"bodyText": if more {"Second page"} else {"First page"}}],
                                    "nextCursor":if more {Value::Null} else {json!({"revision":"test","sequence":1})}
                                }))
                            }
                        }
                        _ => panic!("unexpected request {target}"),
                    };
                    let body = body.to_string();
                    let response = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    stream.write_all(response.as_bytes()).await.unwrap();
                });
            }
            result = requests.join_next(), if !requests.is_empty() => {
                result.unwrap().unwrap();
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn saved_directory_restores_live_access_but_respects_manual_disconnect_until_reconnect() {
    timeout(Duration::from_secs(45), async {
        let (relay, config, relay_url) = https_relay().await;
        let live = Live::start(&config, "Directory Host").await;
        let root = live.host.root_id().to_owned();
        let offline = "ab".repeat(32);
        let ticket = maka_remote_pairing::SignedPairingTicket::parse_and_verify_uri(
            &live.uri, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
        ).unwrap();
        let peer = &ticket.payload().host_peer_id;
        let route = json!({"url":relay_url,"quicPort":relay.quic_addr().unwrap().port(),
            "certSha256":relay.cert_sha256().map(hex::encode)});
        let entry = |root: &str, name, online, routes| json!({
            "rootId":root,"peerId":peer,"displayName":name,"relayUrls":routes,"capabilities":["agent"],
            "lastHeartbeatAtMs":100,"joinedAtMs":90,"revokedAtMs":null,"revision":1,"online":online,
        });
        let snapshot = std::sync::Arc::new(std::sync::Mutex::new(json!({
            "directoryRevision":1,"hosts":[
                entry(&root,"Directory Host",true,json!([{"url":"https://127.0.0.1:1/","quicPort":1,"certSha256":null}])),
                entry(&offline,"Offline Host",false,json!([])),
            ],
            "devices":[],"revokedPeers":[],"revokedHosts":[],"relayAuthToken":RELAY_TOKEN,
        })));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let api = tokio::spawn(directory_server(listener, snapshot.clone(), route.clone(), root.clone(), offline.clone()));
        let support = tempfile::tempdir().unwrap();
        let (bridge, engine, mut driver, _) = launch(support.path(), Some(RPC_SOURCE)).await;
        let info = driver.call("ios.bootstrap", json!({})).await;
        let peer_id = info["devicePeerId"].as_str().unwrap().to_owned();
        live.host.sync_peer_access(
            maka_host_runtime::application::host::PeerAccessSync::Snapshot,
            vec![maka_host_runtime::application::host::PeerId::new(peer_id).unwrap()],
            Default::default(),
            vec![],
        ).await.unwrap();
        driver.call("ios.enrollServer", json!({
            "serverUrl":origin,"inviteToken":"test-device-invite","deviceName":"iPhone"
        })).await;
        drop(engine);
        bridge.close().await.unwrap();

        let (bridge, engine, mut driver, _) = launch(support.path(), Some(RPC_SOURCE)).await;
        assert_eq!(driver.call("ios.bootstrap", json!({})).await["serverConfigured"], true);
        let fleet = driver.call("ios.refreshServer", json!({})).await;
        assert_eq!(fleet["connections"][&offline]["status"], "offline");
        assert_eq!(fleet["connections"][&root]["status"], "error");
        let projects = driver.call("ios.readMirror", json!({"kind":"projects"})).await;
        assert_eq!(projects["value"]["projects"][0]["checkouts"][0]["name"], "Fixture project");
        let sessions = driver.call("ios.readMirror", json!({"kind":"sessions","rootId":root})).await;
        assert_eq!(sessions["value"]["sessions"][0]["title"], "Mirrored Room");
        let transcript = json!({"kind":"transcript","rootId":root,"sessionId":"room"});
        let first = driver.call("ios.readMirror", transcript.clone()).await;
        assert_eq!(first["value"]["lastSyncedAtMs"], 123456);
        assert_eq!(first["value"]["messages"][0]["bodyText"], "First page");
        let mut next = transcript;
        next["cursor"] = first["value"]["nextCursor"].clone();
        let second = driver.call("ios.readMirror", next.clone()).await;
        assert_eq!(second["value"]["messages"][0]["bodyText"], "Second page");
        next["cursor"] = json!({"revision":"obsolete","sequence":1});
        assert_eq!(driver.call("ios.readMirror", next.clone()).await, json!({"kind":"changed"}));
        next["cursor"] = json!({"revision":"large","sequence":1});
        assert_eq!(driver.call("ios.readMirror", next).await, json!({"kind":"too_large"}));
        let search = driver.call("ios.readMirror", json!({"kind":"search","query":"needle"})).await;
        assert_eq!(search["value"]["hits"][0]["rootId"], root);
        assert_eq!(search["value"]["hits"][1]["rootId"], offline);

        snapshot.lock().unwrap()["hosts"][0]["relayUrls"] = json!([route]);
        let fleet = driver.call("ios.refreshServer", json!({})).await;
        assert_eq!(fleet["connections"][&root]["status"], "connected", "{fleet}");
        let result = driver.call("ios.hostMutate", json!({
            "rootId":root,"generation":fleet["connections"][&root]["connection"]["generation"],
            "operationId":uuid::Uuid::new_v4(),"endpoint":"web","method":"save",
            "input":{"revision":null,"settings":{"enabled":true,"source":"custom","backend":{"kind":"tavily"}}}
        })).await;
        assert_eq!(result["value"]["kind"], "updated");

        let disconnected = driver.call("ios.disconnectHost", json!({"rootId":root})).await;
        assert_eq!(disconnected["connections"][&root], json!({"status":"offline","autoReconnect":false}));
        let refreshed = driver.call("ios.refreshServer", json!({})).await;
        assert_eq!(refreshed["connections"][&root], disconnected["connections"][&root]);
        assert!(!support.path().join("hosts.json").exists(), "directory-only Host");

        drop(engine);
        bridge.close().await.unwrap();
        let (bridge, engine, mut driver, _) = launch(support.path(), Some(RPC_SOURCE)).await;
        let still_paused = driver.call("ios.refreshServer", json!({})).await;
        assert_eq!(still_paused["connections"][&root], disconnected["connections"][&root]);
        let connected = driver.call("ios.connectHost", json!({"rootId":root})).await;
        assert_eq!(connected["connections"][&root]["status"], "connected", "{connected}");

        snapshot.lock().unwrap()["revokedHosts"] = json!([{
            "rootId":root,"peerId":peer,"revokedAtMs":200,"revision":2
        }]);
        let revoked = driver.call("ios.refreshServer", json!({})).await;
        assert!(revoked["connections"].get(&root).is_none(), "{revoked}");

        drop(engine);
        bridge.close().await.unwrap();
        live.shutdown().await;
        relay.shutdown().await.unwrap();
        api.abort();
        let _ = api.await;
    }).await.unwrap();
}
