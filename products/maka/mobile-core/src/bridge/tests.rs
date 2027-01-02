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
    operation::{PROGRESS_ACK_STALL_TIMEOUT, PROGRESS_WINDOW},
    *,
};
use futures_util::{SinkExt, StreamExt};
use maka_remote_client::DeviceIdentity;
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};
use uuid::Uuid;

#[test]
fn not_executed_is_a_terminal_rejection() {
    assert!(matches!(
        MutationFailure::from(RemoteClientError::MutationNotExecuted),
        MutationFailure::Rejected(_)
    ));
}

fn message(error: MutationFailure) -> String {
    match error {
        MutationFailure::NotSubmitted(detail)
        | MutationFailure::Rejected(detail)
        | MutationFailure::Unconfirmed(detail) => detail,
    }
}

async fn open_anchor(
    listener: &TcpListener,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let (socket, _) = listener.accept().await.unwrap();
    let mut finalizing = accept_async(socket).await.unwrap();
    let finalize = read_frame(&mut finalizing).await;
    assert_eq!(finalize["request"]["kind"], "finalize_access_for_root");
    send_frame(
        &mut finalizing,
        json!({"kind":"finalized","value":{"Ok":null}}),
    )
    .await;

    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    let open = read_frame(&mut ws).await;
    assert_eq!(open["request"]["kind"], "connect");
    assert_eq!(open["client_instance"], finalize["client_instance"]);
    ws
}

fn input(listener: &TcpListener) -> Value {
    json!({"endpoint": format!("ws://{}/runtime-host", listener.local_addr().unwrap()),
           "bearer":"fixture", "rootId":"root", "clientInstance":"test"})
}

async fn directory_fixture(
    bridge: &Arc<Bridge>,
    listener: &TcpListener,
    method: &str,
    input: Value,
    status: u16,
    directory: &Value,
) -> Value {
    with_directory(
        listener,
        status,
        directory,
        200,
        // Keep the large dispatch future out of nested fixture and join! frames.
        Box::pin(bridge.dispatch(method, input)),
        async {},
    )
    .await
    .unwrap()
}

async fn with_directory<T>(
    listener: &TcpListener,
    status: u16,
    directory: &Value,
    health_status: u16,
    call: impl Future<Output = T>,
    before_reply: impl Future<Output = ()>,
) -> T {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let serve = async {
        let mut hook = Some(before_reply);
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut request = String::new();
            if socket.read_line(&mut request).await.unwrap() == 0 {
                continue;
            }
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            socket.read_exact(&mut vec![0; length]).await.unwrap();
            let (code, body) = match request.split_whitespace().nth(1).unwrap() {
                "/api/v1/devices/join" => (200, json!({"deviceToken": "device-secret"})),
                "/api/v1/health" => (health_status, json!({"ok": true, "relayUrls": []})),
                "/api/v1/directory" => {
                    if let Some(hook) = hook.take() {
                        hook.await;
                    }
                    (status, directory.clone())
                }
                path => panic!("unexpected request: {path}"),
            };
            let body = body.to_string();
            let reply = format!(
                "HTTP/1.1 {code} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    };
    tokio::select! {
        result = call => result,
        _ = serve => unreachable!(),
    }
}

fn roster(bridge: &Bridge, root: &str, peer: &str, online: bool) -> Value {
    json!({
        "directoryRevision": 1,
        "hosts": [{"rootId": root, "peerId": peer, "displayName": "Desktop",
            "online": online, "relayUrls": [], "capabilities": [], "joinedAtMs": 1, "revision": 1}],
        "devices": [{"peerId": bridge.peer_id, "role": "device", "displayName": "Phone",
            "joinedAtMs": 1, "revision": 1}],
        "revokedPeers": [], "revokedHosts": []
    })
}

#[tokio::test]
async fn snapshot_reports_pairing_only_for_the_directory_peer() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = "a".repeat(64);
    let other_root = "b".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let other_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let mut directory = roster(bridge, &root, &peer, false);
    directory["hosts"][0]["authorizationId"] = json!(Uuid::new_v4());
    let join = json!({"serverUrl": format!("http://{}", listener.local_addr().unwrap()),
        "inviteToken": "one-time", "deviceName": "Phone"});
    let joined =
        directory_fixture(bridge, &listener, "ios.enrollServer", join, 200, &directory).await;
    let refresh = || async {
        directory_fixture(
            bridge,
            &listener,
            "ios.refreshServer",
            json!({"generation": joined["server"]["generation"]}),
            200,
            &directory,
        )
        .await
    };
    let initial = refresh().await;
    assert_eq!(initial["hosts"].as_array().unwrap().len(), 1);
    assert_eq!(initial["hosts"][0]["paired"], false);

    for (saved_root, saved_peer) in [(&other_root, &peer), (&root, &other_peer), (&root, &peer)] {
        if saved_root == &root && saved_peer == &peer {
            bridge
                .dispatch("ios.removeHost", json!({"rootId": root}))
                .await
                .unwrap();
        }
        let profile: HostProfile = serde_json::from_value(json!({
            "rootId": saved_root, "hostName": "Paired Host", "hostPeerId": saved_peer,
            "relays": [], "directEndpoints": []
        }))
        .unwrap();
        let pairing = profile.pairing_id();
        bridge.persist_profile(&profile).await.unwrap();
        bridge
            .state
            .lock()
            .await
            .profiles
            .insert(saved_root.clone(), profile);
        let snapshot = refresh().await;
        let entry = snapshot["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|host| host["rootId"].as_str() == Some(root.as_str()))
            .unwrap();
        let same_host = saved_root == &root && saved_peer == &peer;
        assert_eq!(entry["paired"], same_host);
        assert_eq!(entry["pairingId"], json!(same_host.then_some(pairing)));
    }

    let host = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let session = Uuid::new_v4();
    let mut args = input(&host);
    args["rootId"] = json!(root);
    let (connected, _anchor) = tokio::join!(
        bridge.dispatch("ios.connectWebSocket", args),
        admit_anchor(&host, &root, session)
    );
    let connected = connected.unwrap();
    let entry = connected["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|host| host["rootId"].as_str() == Some(root.as_str()))
        .unwrap();
    assert_eq!(entry["paired"], true);
    assert_eq!(entry["mirrored"], true);
    assert!(entry["serverBinding"].is_null());
    assert_eq!(
        connected["connections"][&root]["connection"]["transport"],
        "websocket"
    );

    let removed = bridge
        .dispatch("ios.removeHost", json!({"rootId": root}))
        .await
        .unwrap();
    let entry = removed["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|host| host["rootId"].as_str() == Some(root.as_str()))
        .unwrap();
    assert_eq!(entry["paired"], false);
    assert_eq!(entry["mirrored"], true);
    assert_eq!(removed["connections"][&root]["status"], "offline");

    let paired: HostProfile = serde_json::from_value(json!({
        "rootId": root, "hostName": "Paired Host", "hostPeerId": peer,
        "relays": [], "directEndpoints": ["settings"]
    }))
    .unwrap();
    bridge.persist_profile(&paired).await.unwrap();
    bridge
        .state
        .lock()
        .await
        .profiles
        .insert(root.clone(), paired);
    let (generation, _, _server) = dictation_anchor(bridge, &root, Authority::Server).await;
    let removed = bridge
        .dispatch("ios.removeHost", json!({"rootId": root}))
        .await
        .unwrap();
    assert_eq!(
        removed["connections"][&root]["connection"]["generation"],
        generation
    );
    assert_eq!(
        removed["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["rootId"] == root)
            .count(),
        1
    );
    attached.close().await.unwrap();
}

#[tokio::test]
async fn room_invite_is_delivered_once_at_launch_without_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let host = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let uri = "maka://room-invite/v1?payload=test";
    host.queue_launch_uri(uri.into());
    let initial = host
        .bridge
        .dispatch("ios.bootstrap", json!({}))
        .await
        .unwrap();
    assert_eq!(initial["pendingUri"], uri);
    assert_eq!(initial["hosts"], json!([]));
    let next = host
        .bridge
        .dispatch("ios.bootstrap", json!({}))
        .await
        .unwrap();
    assert!(next.get("pendingUri").is_none());
    host.close().await.unwrap();
}

#[tokio::test]
async fn directory_membership_survives_failed_sync_and_replacement_retires_old_access() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let root = "a".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let join = json!({"serverUrl": origin, "inviteToken": "one-time", "deviceName": "Phone"});
    let mut directory = roster(bridge, &root, &peer, false);
    directory["hosts"][0]["authorizationId"] = json!(Uuid::new_v4());
    let joined = directory_fixture(
        bridge,
        &listener,
        "ios.enrollServer",
        join.clone(),
        200,
        &directory,
    )
    .await;
    let generation = &joined["server"]["generation"];
    assert!(generation.is_number());
    assert_eq!(
        joined["server"],
        json!({"origin":origin,"generation":generation,"sync":"loading"})
    );

    // Restart before the first directory read. The original roster still names the enrolled device.
    attached.close().await.unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let restored = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
    assert_eq!(restored["server"]["origin"], origin);
    assert_eq!(restored["server"]["sync"], "loading");
    let call = async |method: &str, input: Value, status: u16| {
        directory_fixture(bridge, &listener, method, input, status, &directory).await
    };
    let refresh = async |code| {
        let snapshot = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
        call(
            "ios.refreshServer",
            json!({"generation": snapshot["server"]["generation"]}),
            code,
        )
        .await
    };
    assert_eq!(refresh(503).await["server"]["sync"], "unavailable");
    for code in [401, 403] {
        let synced = refresh(200).await;
        assert_eq!(synced["server"]["sync"], "ready");
        assert_eq!(synced["hosts"][0]["rootId"], root);
        let denied = refresh(code).await;
        assert_eq!(denied["server"]["sync"], "accessDenied");
        assert_eq!(denied["hosts"], json!([]));
    }
    let previous = refresh(200).await;
    let generation = &previous["server"]["generation"];
    let old_read = json!({"generation": generation, "request": {"kind": "projects"}});
    let replace = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut lines = BufReader::new(&mut socket).lines();
        assert!(
            lines
                .next_line()
                .await
                .unwrap()
                .unwrap()
                .starts_with("GET /api/v1/mirror/projects ")
        );
        while !lines.next_line().await.unwrap().unwrap().is_empty() {}
        let replacement = call("ios.enrollServer", join, 200).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")
            .await
            .unwrap();
        replacement
    };
    let (result, replacement) = tokio::join!(bridge.dispatch("ios.readMirror", old_read), replace);
    assert!(result.is_err());
    assert_eq!(replacement["hosts"], json!([]));
    assert_eq!(replacement["connections"], json!({}));
    assert_ne!(
        replacement["server"]["generation"],
        previous["server"]["generation"]
    );
    tokio::select! {
        result = bridge.dispatch("ios.refreshServer", json!({"generation": generation})) => assert!(result.is_err()),
        _ = listener.accept() => panic!("stale refresh reached the replacement server"),
    }
    let bootstrap = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
    assert_eq!(bootstrap["server"], replacement["server"]);
    let next = refresh(200).await;
    let binding = &next["hosts"][0]["serverBinding"];
    assert!(binding.is_string());
    assert_ne!(*binding, previous["hosts"][0]["serverBinding"]);
    assert_eq!(*binding, refresh(200).await["hosts"][0]["serverBinding"]);
    let mut rotated = directory.clone();
    for authorization in [json!(Uuid::new_v4()), Value::Null] {
        rotated["hosts"][0]["authorizationId"] = authorization.clone();
        let refreshed = directory_fixture(
            bridge,
            &listener,
            "ios.refreshServer",
            json!({"generation":next["server"]["generation"]}),
            200,
            &rotated,
        )
        .await;
        let current = &refreshed["hosts"][0]["serverBinding"];
        assert_ne!(current, binding);
        assert_eq!(current.is_string(), authorization.is_string());
    }
}

#[tokio::test]
async fn directory_replacement_does_not_wait_for_or_apply_a_stalled_refresh() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let join = json!({"serverUrl": origin, "inviteToken": "first", "deviceName": "Phone"});
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let directory = roster(bridge, &"a".repeat(64), &peer, false);
    let call = async |method: &str, input: Value| {
        directory_fixture(bridge, &listener, method, input, 200, &directory).await
    };
    let first = call("ios.enrollServer", join).await;
    let refresh = bridge.dispatch(
        "ios.refreshServer",
        json!({"generation": first["server"]["generation"]}),
    );
    let replace = async {
        let mut stalled = loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut lines = (&mut socket).lines();
            let request = lines.next_line().await.unwrap().unwrap();
            while !lines.next_line().await.unwrap().unwrap().is_empty() {}
            if request.starts_with("GET /api/v1/directory ") {
                break socket;
            }
            assert!(request.starts_with("GET /api/v1/health "));
            let health = r#"{"ok":true,"relayUrls":[]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{health}",
                health.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        };
        let next = call(
            "ios.enrollServer",
            json!({"serverUrl": origin, "inviteToken": "second", "deviceName": "Phone"}),
        )
        .await;
        let ready = call(
            "ios.refreshServer",
            json!({"generation": next["server"]["generation"]}),
        )
        .await;
        assert_eq!(ready["server"]["sync"], "ready");
        stalled
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        ready
    };
    let (stale, ready) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(refresh, replace)
    })
    .await
    .unwrap();
    assert!(stale.is_err());
    let snapshot = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
    assert_eq!(snapshot["server"], ready["server"]);
    assert_eq!(snapshot["hosts"], ready["hosts"]);
}

#[tokio::test]
async fn directory_reconnect_distinguishes_missing_routes_denial_and_manual_pause() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    ServerConnection::save_membership(
        &dir.path().join("maka-server.json"),
        &format!("http://{}", listener.local_addr().unwrap()),
        vec![],
        None,
        "fixture".into(),
        true,
        None,
    )
    .await
    .unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let root = "a".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let directory_call = async |call: &str, revoked: bool| {
        let mut directory = roster(bridge, &root, &peer, true);
        if revoked {
            directory["revokedPeers"] = json!([bridge.peer_id]);
        }
        let input = if call == "ios.refreshServer" {
            let bootstrap = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
            json!({"generation": bootstrap["server"]["generation"]})
        } else {
            json!({"rootId": root})
        };
        directory_fixture(bridge, &listener, call, input, 200, &directory).await["connections"]
            [&root]
            .take()
    };

    let transient = directory_call("ios.refreshServer", false).await;
    assert_eq!(transient["status"], "error");
    assert_eq!(transient["autoReconnect"], true);
    let denied = directory_call("ios.refreshServer", true).await;
    assert_eq!(denied["serverConnectFailure"], "serverRevoked");
    assert_eq!(denied["autoReconnect"], false);
    let restored = directory_call("ios.refreshServer", false).await;
    assert_eq!(restored["autoReconnect"], true);
    bridge
        .dispatch("ios.disconnectHost", json!({"rootId": root}))
        .await
        .unwrap();
    let paused = directory_call("ios.refreshServer", false).await;
    assert_eq!(paused, json!({"status": "offline", "autoReconnect": false}));
    let resumed = directory_call("ios.connectHost", false).await;
    assert_eq!(resumed["autoReconnect"], true);
}

#[tokio::test]
async fn directory_denial_fences_server_calls_and_mirror_even_across_recovery() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = "a".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let allowed = roster(bridge, &root, &peer, true);
    let join = json!({"serverUrl": format!("http://{}", listener.local_addr().unwrap()),
        "inviteToken":"one-time", "deviceName":"Phone"});
    directory_fixture(bridge, &listener, "ios.enrollServer", join, 200, &allowed).await;
    let refresh = async |directory: &Value, status| {
        let current = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
        directory_fixture(
            bridge,
            &listener,
            "ios.refreshServer",
            json!({"generation": current["server"]["generation"]}),
            status,
            directory,
        )
        .await
    };
    let mirror = |snapshot: &Value| {
        json!({
            "generation":snapshot["server"]["generation"], "request":{"kind":"projects"}
        })
    };

    for (status, missing, reason) in [
        (200, false, "serverRevoked"),
        (200, true, "serverNotAuthorized"),
        (401, false, ""),
        (403, false, ""),
    ] {
        let ready = refresh(&allowed, 200).await;
        assert_eq!(ready["server"]["sync"], "ready");
        // Substitute only the transport: install a live loopback anchor under a directory admission.
        let generation = bridge.state.lock().await.start_admission(
            &root,
            CancellationToken::new(),
            Authority::Server,
        );
        let session = Uuid::new_v4();
        let endpoint = format!("ws://{}/runtime-host", host.local_addr().unwrap());
        let (connection, mut anchor) = tokio::join!(
            RemoteHostConnection::connect_websocket(
                &endpoint,
                TlsTrust::System,
                "fixture".into(),
                &root,
                "test".into()
            ),
            admit_anchor(&host, &root, session)
        );
        let connected = bridge
            .install_observed(
                bridge.trace("host", ""),
                generation,
                connection.unwrap(),
                "quic",
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            connected["connections"][&root]["connection"]["session"],
            session.to_string()
        );
        let rpc = json!({"rootId":root, "generation":generation, "anchorSession":session,
            "endpoint":"agent", "method":"send", "input":{}, "operationId":Uuid::new_v4()});
        let revoke = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            assert!(
                lines
                    .next_line()
                    .await
                    .unwrap()
                    .unwrap()
                    .starts_with("GET /api/v1/mirror/projects ")
            );
            while !lines.next_line().await.unwrap().unwrap().is_empty() {}
            let mut denied = allowed.clone();
            if missing {
                denied["devices"] = json!([]);
            } else {
                denied["revokedPeers"] = json!([bridge.peer_id]);
            }
            let snapshot = refresh(&denied, status).await;
            assert_eq!(snapshot["server"]["sync"], "accessDenied");
            assert_eq!(snapshot["hosts"], json!([]));
            if status == 200 {
                assert_eq!(
                    snapshot["connections"][&root]["serverConnectFailure"],
                    reason
                );
            }
            tokio::select! {
                result = bridge.mutate(rpc.clone(), None) => assert_eq!(message(result.unwrap_err()), format!("unknown Root '{root}'")),
                _ = host.accept() => panic!("retired session sent a mutation"),
            }
            tokio::select! {
                result = bridge.dispatch("ios.readMirror", mirror(&snapshot)) => assert_eq!(result.unwrap_err(), "Maka Server access changed"),
                _ = listener.accept() => panic!("denied mirror read reached Server"),
            }
            let close = tokio::time::timeout(Duration::from_secs(3), read_frame(&mut anchor))
                .await
                .unwrap();
            assert_eq!(close["kind"], "close");
            send_frame(&mut anchor, json!({"kind":"closed"})).await;
            assert_eq!(refresh(&allowed, 200).await["server"]["sync"], "ready");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(bridge.dispatch("ios.readMirror", mirror(&ready)), revoke);
        assert_eq!(result.unwrap_err(), "Maka Server access changed");
    }
}

#[tokio::test]
async fn directory_auth_failure_preserves_revoked_roots_and_independent_pairings() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let revoked = "b".repeat(64);
    let independent = "a".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let other = DeviceIdentity::generate().unwrap().public_key().to_string();
    for (root, host_peer) in [(&revoked, &other), (&independent, &peer)] {
        let profile = serde_json::from_value(json!({
            "rootId":root, "hostName":"Paired Host", "hostPeerId":host_peer, "relays":[], "directEndpoints":[]
        })).unwrap();
        bridge
            .state
            .lock()
            .await
            .profiles
            .insert(root.clone(), profile);
    }
    let mut directory = roster(bridge, &independent, &peer, true);
    directory["revokedHosts"] =
        json!([{"rootId":revoked, "peerId":other, "revokedAtMs":2, "revision":2}]);
    let join = json!({"serverUrl":format!("http://{}", listener.local_addr().unwrap()),
        "inviteToken":"one-time","deviceName":"Phone"});
    let mut snapshot =
        directory_fixture(bridge, &listener, "ios.enrollServer", join, 200, &directory).await;
    let host = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let session = Uuid::new_v4();
    let mut args = input(&host);
    args["rootId"] = json!(independent);
    let (connected, _anchor) = tokio::join!(
        bridge.dispatch("ios.connectWebSocket", args),
        admit_anchor(&host, &independent, session)
    );
    connected.unwrap();
    let mut denied = directory.clone();
    denied["revokedHosts"] = json!([]);
    denied["devices"] = json!([]);
    for (status, body) in [
        (200, &directory),
        (401, &denied),
        (403, &denied),
        (503, &denied),
        (200, &denied),
    ] {
        snapshot = directory_fixture(
            bridge,
            &listener,
            "ios.refreshServer",
            json!({"generation":snapshot["server"]["generation"]}),
            status,
            body,
        )
        .await;
        assert_eq!(snapshot["hosts"].as_array().unwrap().len(), 1);
        if body["devices"].as_array().unwrap().is_empty() {
            assert_eq!(snapshot["server"]["sync"], "accessDenied");
            assert!(snapshot["hosts"][0].get("mirrored").is_none());
        }
        assert_eq!(snapshot["hosts"][0]["rootId"], independent);
        assert_eq!(
            snapshot["connections"][&independent]["connection"]["session"],
            session.to_string()
        );
        for automatic in [false, true] {
            let result = bridge
                .dispatch(
                    "ios.connectHost",
                    json!({"rootId":revoked,"automatic":automatic}),
                )
                .await;
            assert_eq!(result.unwrap_err(), "Host membership was revoked");
        }
    }
    let query = json!({"rootId":independent,"anchorSession":session,"endpoint":"agent","method":"read","input":{}});
    let (result, ()) = tokio::join!(bridge.dispatch("ios.hostQuery", query), async {
        let (method, mut rpc) = open_rpc(&host, session).await;
        assert_eq!(method, "read");
        send_frame(
            &mut rpc,
            json!({"kind":"finished","result":{"Ok":"paired"},"cleanup":{"Ok":null}}),
        )
        .await;
    });
    assert_eq!(result.unwrap()["value"], "paired");
}

#[tokio::test]
async fn reserved_secret_fields_and_non_object_credential_inputs_fail_before_host_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    for input in [
        json!({"nested":{"secret":"not-on-wire"}}),
        json!({"nested":[{"secret":null}]}),
    ] {
        for call in ["ios.hostQuery", "ios.subscribe", "ios.hostMutate"] {
            let args = json!({"rootId":"root","endpoint":"web","method":"saveKey","input":input});
            let error = if call == "ios.subscribe" {
                bridge
                    .open_subscription(args, HostSender::default())
                    .await
                    .unwrap_err()
            } else if call == "ios.hostMutate" {
                message(bridge.mutate(args, None).await.unwrap_err())
            } else {
                bridge.dispatch(call, args).await.unwrap_err()
            };
            assert!(error.contains("secret"), "{error}");
        }
    }
    for (endpoint, method) in [
        ("web", "saveKey"),
        ("settings", "saveCredential"),
        ("settings", "saveUsageCredential"),
        ("settings", "updateNetwork"),
        ("settings", "channelSave"),
    ] {
        let error = bridge
            .mutate(
                json!({
                    "rootId":"root", "endpoint":endpoint, "method":method, "input":[], "secret":"attachment"
                }),
                None,
            )
            .await
            .unwrap_err();
        let error = message(error);
        assert!(error.contains("must be a JSON object"), "{error}");
    }
}

#[tokio::test]
async fn a_redeemed_profile_waiting_to_save_survives_disconnect_but_not_remove() {
    for unpair in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
            .await
            .unwrap();
        let bridge = &attached.bridge;
        let profile: HostProfile = serde_json::from_value(json!({
            "rootId":"root", "hostName":"Paired Host", "hostPeerId":bridge.peer_id,
            "relays":[], "directEndpoints":[],
        }))
        .unwrap();
        let cancel = CancellationToken::new();
        let id = {
            let mut state = bridge.state.lock().await;
            let id = state.start_admission("root", cancel.clone(), Authority::Independent);
            state.redeeming.insert(
                id,
                Redeeming {
                    root: "root".into(),
                    pause_on_save: false,
                },
            );
            id
        };
        let edit = bridge.profile_edits.lock().await;
        let action = bridge.dispatch(
            if unpair {
                "ios.removeHost"
            } else {
                "ios.disconnectHost"
            },
            json!({"rootId":"root"}),
        );
        tokio::pin!(action);
        assert!(futures_util::poll!(&mut action).is_pending());
        // This is the post-redeem path: the invite is spent and a profile is ready.
        let save = bridge.save_redeemed(id, profile, None);
        tokio::pin!(save);
        assert!(futures_util::poll!(&mut save).is_pending());
        drop(edit);
        action.await.unwrap();
        if unpair {
            assert!(save.await.unwrap_err().contains("removed"));
        } else {
            save.await.unwrap();
        }
        assert!(cancel.is_cancelled());
        let stored = SavedHosts::load(&bridge.profile_path).unwrap();
        assert_eq!(
            stored.get("root").map(HostProfile::reconnect_paused),
            (!unpair).then_some(true)
        );
        let snapshot = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
        assert_ne!(snapshot["connections"]["root"]["status"], "connected");
        assert_eq!(
            snapshot["hosts"].as_array().unwrap().len(),
            usize::from(!unpair)
        );
    }
}

#[tokio::test]
async fn cancelled_websocket_anchor_drops_the_connection_before_admission() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = attached.bridge.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let args = input(&listener);
    let connecting =
        tokio::spawn(async move { bridge.dispatch("ios.connectWebSocket", args).await });
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut ws = open_anchor(&listener).await;
        attached
            .bridge
            .dispatch("ios.cancelPairing", json!({"rootId":"root"}))
            .await
            .unwrap();
        assert_eq!(
            connecting.await.unwrap().unwrap_err(),
            "connection cancelled"
        );
        assert!(matches!(ws.next().await, None | Some(Err(_))));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stale_ui_anchor_cannot_put_query_mutation_or_subscription_on_the_new_host() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = attached.bridge.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let args = input(&listener);
    let connecting =
        tokio::spawn(async move { bridge.dispatch("ios.connectWebSocket", args).await });
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut ws = open_anchor(&listener).await;
        let session = Uuid::new_v4();
        let connected = json!({"kind":"connected", "value":{
            "version":1,"epoch":Uuid::new_v4(),"session":session,
            "source":{"stateDomain":"root","deployment":Uuid::new_v4(),"revision":1},
            "consumers":{"agent":[Uuid::new_v4()]},
            "catalogue":{"endpoints":{"agent":{"registration_epoch":Uuid::new_v4()}}},
        }});
        let bytes = serde_json::to_vec(&connected).unwrap();
        let mut frame = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
        frame.extend_from_slice(&bytes);
        ws.send(Message::Binary(frame.into())).await.unwrap();
        let state = connecting.await.unwrap().unwrap();
        assert_eq!(state["connections"]["root"]["connection"]["session"], session.to_string());
        let stale = json!({"rootId":"root","generation": state["connections"]["root"]["connection"]["generation"],"anchorSession":Uuid::new_v4(),"endpoint":"agent","method":"openBaka",
                           "input":{},"subscriptionId":"watch", "operationId":Uuid::new_v4()});
        let (query, mutation) = tokio::join!(
            attached.bridge.dispatch("ios.hostQuery", stale.clone()),
            attached.bridge.mutate(stale.clone(), None),
        );
        assert_eq!(
            query.unwrap_err(),
            "remote Host anchor no longer matches UI"
        );
        assert_eq!(
            message(mutation.unwrap_err()),
            "remote Host anchor no longer matches UI"
        );
        assert!(
            matches!(attached.bridge.open_subscription(stale, HostSender::default()).await,
            Err(reason) if reason == "remote Host anchor no longer matches UI")
        );
    })
    .await
    .unwrap();
}

async fn send_frame(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    value: Value,
) {
    let bytes = serde_json::to_vec(&value).unwrap();
    let mut frame = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
    frame.extend_from_slice(&bytes);
    ws.send(Message::Binary(frame.into())).await.unwrap();
}

async fn read_frame(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Value {
    let _prefix = ws.next().await.unwrap().unwrap();
    serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap()
}

#[tokio::test]
async fn another_host_can_disconnect_while_a_query_and_a_mutation_are_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        let session_a = Uuid::new_v4();
        let session_b = Uuid::new_v4();
        let connect = |listener: &TcpListener, root: &str| {
            let mut args = input(listener);
            args["rootId"] = json!(root);
            bridge.dispatch("ios.connectWebSocket", args)
        };
        let (a_state, b_state, anchor_a, _anchor_b) = tokio::join!(
            connect(&a, "a"),
            connect(&b, "b"),
            admit_anchor(&a, "a", session_a),
            admit_anchor(&b, "b", session_b),
        );
        a_state.unwrap();
        let b_generation = b_state.unwrap()["connections"]["b"]["connection"]["generation"].clone();
        let args = |method| {
            json!({
                "rootId": "b", "generation": b_generation, "operationId": Uuid::new_v4(), "endpoint": "agent", "method": method, "input": {}
            })
        };
        let (query, mutation, ()) =
            tokio::join!(
                bridge.dispatch("ios.hostQuery", args("read")),
                bridge.mutate(args("write"), None),
                async {
                    let (method, first) = open_rpc(&b, session_b).await;
                    let (other, second) = open_rpc(&b, session_b).await;
                    assert_ne!(method, other);
                    let (mut query, mut mutation) = if method == "read" {
                        (first, second)
                    } else {
                        (second, first)
                    };
                    let reference = json!({"operation": Uuid::new_v4()});
                    send_frame(
                        &mut mutation,
                        json!({"kind":"prepared","reference":reference}),
                    )
                    .await;
                    assert_eq!(read_frame(&mut mutation).await["kind"], "confirm");

                    drop(anchor_a);
                    loop {
                        let state = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
                        if state["connections"]["a"]["status"] != "connected" {
                            assert_eq!(
                                state["connections"]["b"]["connection"]["session"],
                                session_b.to_string()
                            );
                            break;
                        }
                        tokio::task::yield_now().await;
                    }

                    send_frame(&mut query, json!({
                    "kind":"finished","result":{"Ok":"read result"},"cleanup":{"Ok":null}
                })).await;
                    send_frame(
                        &mut mutation,
                        json!({
                            "kind":"mutation","cleanup":{"Ok":null},
                            "reply":{"reference":reference,"receipt":{
                                "kind":"recorded","outcome":{"kind":"returned",
                                    "result":{"kind":"success","value":"write result"}}
                            }}
                        }),
                    )
                    .await;
                },
            );
        assert_eq!(query.unwrap()["value"], "read result");
        assert_eq!(mutation.unwrap()["value"], "write result");
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progress_backpressure_is_lossless_and_isolated_to_the_call() {
    let (_dir, host, app, mut events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (a_generation, a_session, _anchor_a) = progress_host(bridge, &a, "a").await;
        let (b_generation, b_session, _anchor_b) = progress_host(bridge, &b, "b").await;
        let (mut a_call, a_ref) = start_progress(bridge, &a, "a", a_generation, a_session).await;
        for step in 0..PROGRESS_WINDOW * 2 {
            send_frame(&mut a_call, json!({"kind":"progress","value":step})).await;
        }
        finish_mutation(&mut a_call, a_ref).await;

        let mut last = Value::Null;
        for step in 0..PROGRESS_WINDOW {
            last = events.recv().await.unwrap();
            assert_progress(&last, "a", a_generation, json!(step));
        }

        // B's only prompt and its terminal error arrive while A is still unacked.
        let (mut b_call, _) = start_progress(bridge, &b, "b", b_generation, b_session).await;
        let prompt = json!({"url":"https://login.example.test/device","user_code":"SINGLE"});
        send_frame(&mut b_call, json!({"kind":"progress","value":prompt})).await;
        send_frame(
            &mut b_call,
            json!({"kind":"aborted","reason":"login failed"}),
        )
        .await;
        assert_progress(&events.recv().await.unwrap(), "b", b_generation, prompt);
        let terminal = events.recv().await.unwrap();
        assert_eq!(terminal["rootId"], "b");
        assert!(terminal["error"].as_str().unwrap().contains("login failed"));
        assert!(events.try_recv().is_err(), "unacked A exceeded its window");

        // Returning only one credit must deliver exactly the next frame.
        ack_progress(bridge, &last, 1);
        assert_progress(
            &events.recv().await.unwrap(),
            "a",
            a_generation,
            json!(PROGRESS_WINDOW),
        );
        ack_progress(bridge, &last, PROGRESS_WINDOW);
        for step in PROGRESS_WINDOW + 1..PROGRESS_WINDOW * 2 {
            assert_progress(
                &events.recv().await.unwrap(),
                "a",
                a_generation,
                json!(step),
            );
        }
        // The terminal reply does not require ACKs for the last window.
        assert_eq!(
            events.recv().await.unwrap(),
            json!({"rootId":"a","reply":{"value":"done"}}),
        );
    })
    .await
    .unwrap();
    drop(app);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retiring_the_host_wakes_unacked_progress_without_masking_the_error() {
    let (_dir, host, app, mut events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (old, session, _anchor) = progress_host(bridge, &listener, "root").await;
        let (mut blocked, _) = start_progress(bridge, &listener, "root", old, session).await;
        fill_progress_window(&mut blocked, &mut events, old).await;
        send_frame(
            &mut blocked,
            json!({"kind":"aborted","reason":"original error"}),
        )
        .await;

        let (new, session, _anchor) = progress_host(bridge, &listener, "root").await;
        assert_ne!(old, new);
        let terminal = events.recv().await.unwrap();
        assert_eq!(terminal["rootId"], "root");
        assert!(
            terminal["error"]
                .as_str()
                .unwrap()
                .contains("original error")
        );

        let (mut call, reference) = start_progress(bridge, &listener, "root", new, session).await;
        send_frame(&mut call, json!({"kind":"progress","value":"fresh"})).await;
        finish_mutation(&mut call, reference).await;
        assert_progress(&events.recv().await.unwrap(), "root", new, json!("fresh"));
        assert_eq!(
            events.recv().await.unwrap(),
            json!({"rootId":"root","reply":{"value":"done"}}),
        );
    })
    .await
    .unwrap();
    drop(app);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detaching_the_app_or_dropping_the_bridge_wakes_unacked_progress() {
    for detach_app in [true, false] {
        let (_dir, host, app, mut events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
        let bridge = host.bridge.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (generation, session, _anchor) = progress_host(&bridge, &listener, "root").await;
            let (mut call, _) =
                start_progress(&bridge, &listener, "root", generation, session).await;
            fill_progress_window(&mut call, &mut events, generation).await;
            send_frame(&mut call, json!({"kind":"aborted","reason":"last error"})).await;
            if detach_app {
                drop(app);
                assert!(matches!(call.next().await, None | Some(Err(_))));
            } else {
                drop(host);
                let terminal = events.recv().await.unwrap();
                assert!(terminal["error"].as_str().unwrap().contains("last error"));
                drop(app);
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_progress_leaves_the_terminal_host_error_visible() {
    let stall_timeout = Duration::from_millis(50);
    let (_dir, host, _app, mut events) = progress_fixture(stall_timeout).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        let (mut call, _) = start_progress(bridge, &listener, "root", generation, session).await;
        for step in 0..PROGRESS_WINDOW {
            send_frame(&mut call, json!({"kind":"progress","value":step})).await;
            assert_progress(
                &events.recv().await.unwrap(),
                "root",
                generation,
                json!(step),
            );
        }

        let start = tokio::time::Instant::now();
        for step in PROGRESS_WINDOW..2 * PROGRESS_WINDOW {
            send_frame(&mut call, json!({"kind":"progress","value":step})).await;
        }
        send_frame(
            &mut call,
            json!({"kind":"aborted","reason":"Host aborted the mutation"}),
        )
        .await;

        let reply = events.recv().await.unwrap();
        assert_eq!(reply["rootId"], "root");
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("Host aborted the mutation")
        );
        assert!(start.elapsed() >= stall_timeout);
        assert!(
            events.try_recv().is_err(),
            "stalled call exceeded the progress window"
        );
    })
    .await
    .expect("stalled progress blocked the terminal Host error");
}

async fn progress_fixture(
    stall_timeout: Duration,
) -> (
    tempfile::TempDir,
    HostBridge,
    nsh_testing::Headless,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
) {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let host = HostBridge::attach_with_timeouts(
        channel.clone(),
        dir.path().into(),
        Handle::current(),
        stall_timeout,
        CHAT_MUTATION_TIMEOUT,
    )
    .await
    .unwrap();
    let bundle = nsh_engine::Bundle::source(
        r#"
        import { host } from 'nsh';
        host.on('ios.connectionDiagnostic', event => { if(event.source==='background'&&event.outcome!=='observed')host.post('test.event', event); });
        host.on('ios.mutationProgress', event => host.post('test.event', event));
        host.on('test.ack', ack => host.post('ios.ackMutationProgress', ack));
        import { randomUUID } from 'crypto';
        host.on('test.mutate', async (data) => {
            const {rootId} = data;
            try {
                const reply = await host.call('ios.hostMutate', { ...data, operationId: randomUUID() }, {timeout: 0});
                host.post('test.event', reply.rejected ? {rootId, error: reply.rejected} : {rootId, reply});
            } catch (error) {
                host.post('test.event', {rootId, error: String(error)});
            }
        });
    "#
        .to_owned(),
    )
    .with_capabilities_json(Some(r#"{"host":true}"#))
    .unwrap();
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.event", move |mut call| {
        events.send(call.take_data()).unwrap();
    });
    let mut engine = nsh_engine::EngineConfig::new(bundle);
    engine.host = channel;
    engine.runtime = Some(Handle::current());
    (
        dir,
        host,
        nsh_testing::Headless::start(engine).unwrap(),
        received,
    )
}

async fn progress_host(
    bridge: &Arc<Bridge>,
    listener: &TcpListener,
    root: &str,
) -> (
    u64,
    Uuid,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let session = Uuid::new_v4();
    let mut args = input(listener);
    args["rootId"] = json!(root);
    let (snap, anchor) = tokio::join!(
        bridge.dispatch("ios.connectWebSocket", args),
        admit_anchor(listener, root, session),
    );
    (
        snap.unwrap()["connections"][root]["connection"]["generation"]
            .as_u64()
            .unwrap(),
        session,
        anchor,
    )
}

async fn start_progress(
    bridge: &Bridge,
    listener: &TcpListener,
    root: &str,
    generation: u64,
    session: Uuid,
) -> (
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    Value,
) {
    bridge
        .channel
        .send(
            "test.mutate",
            json!({
                "rootId":root, "generation":generation, "endpoint":"agent",
                "method":"write", "input":{}, "progressId":"shared",
            }),
        )
        .unwrap();
    let (_, mut call) = open_rpc(listener, session).await;
    let reference = prepare_mutation(&mut call).await;
    (call, reference)
}

async fn fill_progress_window(
    call: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
    generation: u64,
) {
    for step in 0..=PROGRESS_WINDOW {
        send_frame(call, json!({"kind":"progress","value":step})).await;
    }
    for step in 0..PROGRESS_WINDOW {
        assert_progress(
            &events.recv().await.unwrap(),
            "root",
            generation,
            json!(step),
        );
    }
}

fn assert_progress(event: &Value, root: &str, generation: u64, value: Value) {
    assert_eq!(event["rootId"], root, "{event}");
    assert_eq!(event["generation"], generation, "{event}");
    assert_eq!(event["progressId"], "shared", "{event}");
    assert_eq!(event["value"], value, "{event}");
}

fn ack_progress(bridge: &Bridge, event: &Value, sequence: u64) {
    bridge
        .channel
        .send(
            "test.ack",
            json!({
                "deliveryId":event["deliveryId"], "sequence":sequence,
            }),
        )
        .unwrap();
}

async fn prepare_mutation(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> Value {
    let reference = json!({"operation":Uuid::new_v4()});
    send_frame(ws, json!({"kind":"prepared","reference":reference})).await;
    assert_eq!(read_frame(ws).await["kind"], "confirm");
    reference
}

async fn finish_mutation(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    reference: Value,
) {
    send_frame(
        ws,
        json!({
            "kind":"mutation","cleanup":{"Ok":null},
            "reply":{"reference":reference,"receipt":{"kind":"recorded","outcome":{
                "kind":"returned","result":{"kind":"success","value":"done"},
            }}},
        }),
    )
    .await;
}

async fn admit_anchor(
    listener: &TcpListener,
    root: &str,
    session: Uuid,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let mut ws = open_anchor(listener).await;
    send_connected(&mut ws, root, session).await;
    ws
}

async fn send_connected(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    root: &str,
    session: Uuid,
) {
    send_frame(
        ws,
        json!({"kind":"connected", "value":{
            "version":1,"epoch":Uuid::new_v4(),"session":session,
            "source":{"stateDomain":root,"deployment":Uuid::new_v4(),"revision":1},
            "consumers":{"agent":[Uuid::new_v4()]},
            "catalogue":{"endpoints":{"agent":{"registration_epoch":Uuid::new_v4()}}},
        }}),
    )
    .await;
}

async fn open_rpc(
    listener: &TcpListener,
    session: Uuid,
) -> (
    String,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    assert_eq!(
        read_frame(&mut ws).await["request"]["session"],
        session.to_string()
    );
    send_frame(&mut ws, json!({"kind":"accepted"})).await;
    let call = read_frame(&mut ws).await;
    assert_eq!(read_frame(&mut ws).await, json!({}));
    send_frame(&mut ws, json!({"kind":"ready"})).await;
    (call["method"].as_str().unwrap().to_owned(), ws)
}

async fn dictation_anchor(
    bridge: &Arc<Bridge>,
    root: &str,
    authority: Authority,
) -> (
    u64,
    Value,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let host = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/runtime-host", host.local_addr().unwrap());
    let generation =
        bridge
            .state
            .lock()
            .await
            .start_admission(root, CancellationToken::new(), authority);
    let (connection, anchor) = tokio::join!(
        RemoteHostConnection::connect_websocket(
            &endpoint,
            TlsTrust::System,
            "fixture".into(),
            root,
            "test".into()
        ),
        admit_anchor(&host, root, Uuid::new_v4())
    );
    let snapshot = bridge
        .install_observed(
            bridge.trace("host", ""),
            generation,
            connection.unwrap(),
            "quic",
            None,
        )
        .await
        .unwrap();
    let choice = snapshot["connections"][root]["connection"]
        .get("dictation")
        .unwrap()
        .clone();
    (generation, choice, anchor)
}

#[tokio::test]
async fn dictation_survives_reconnect_but_not_same_peer_redemption_or_cold_opt_out() {
    let dir = tempfile::tempdir().unwrap();
    let open = async || {
        HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
            .await
            .unwrap()
    };
    let attached = open().await;
    let bridge = &attached.bridge;
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let redeem = async || {
        let profile = serde_json::from_value(json!({
            "rootId":"root", "hostName":"Paired Host", "hostPeerId":peer,
            "pairingId":Uuid::new_v4(), "relays":[], "directEndpoints":[],
        }))
        .unwrap();
        let id = {
            let mut state = bridge.state.lock().await;
            let id = state.next_generation();
            state.redeeming.insert(
                id,
                Redeeming {
                    root: "root".into(),
                    pause_on_save: false,
                },
            );
            id
        };
        bridge.save_redeemed(id, profile, None).await.unwrap();
        bridge.state.lock().await.redeeming.remove(&id);
    };
    let cloud = json!({"connectionId":"deepseek","revision":7});
    let enable = |generation| json!({"rootId":"root","generation":generation,"basis":cloud});
    redeem().await;
    let (first, choice, anchor) = dictation_anchor(bridge, "root", Authority::Independent).await;
    assert_eq!(choice, Value::Null);
    let saved = bridge
        .dispatch("ios.setDictation", enable(first))
        .await
        .unwrap();
    assert_eq!(
        saved["connections"]["root"]["connection"]["dictation"],
        cloud
    );
    bridge
        .dispatch(
            "ios.renameHost",
            json!({"rootId":"root","hostName":"Studio"}),
        )
        .await
        .unwrap();
    bridge
        .dispatch("ios.disconnectHost", json!({"rootId":"root"}))
        .await
        .unwrap();
    drop(anchor);
    let (second, choice, anchor) = dictation_anchor(bridge, "root", Authority::Independent).await;
    assert_eq!(choice, cloud);
    bridge
        .verify_dictation("root", second, "deepseek", 7)
        .await
        .unwrap();
    assert!(
        bridge
            .verify_dictation("root", second, "deepseek", 8)
            .await
            .is_err()
    );

    redeem().await;
    drop(anchor);
    assert!(
        bridge
            .dispatch("ios.setDictation", enable(second))
            .await
            .is_err()
    );
    let (third, choice, anchor) = dictation_anchor(bridge, "root", Authority::Independent).await;
    assert_eq!(choice, Value::Null);
    assert!(
        bridge
            .verify_dictation("root", third, "deepseek", 7)
            .await
            .is_err()
    );
    bridge
        .dispatch("ios.setDictation", enable(third))
        .await
        .unwrap();
    drop(anchor);
    attached.close().await.unwrap();

    let attached = open().await;
    let bridge = &attached.bridge;
    let (generation, choice, anchor) =
        dictation_anchor(bridge, "root", Authority::Independent).await;
    assert_eq!(choice, cloud);
    let local = json!({"rootId":"root","generation":generation,"basis":null});
    let path = dir.path().join("dictation.json");
    let backup = dir.path().join("backup");
    let (path, backup) = tokio::task::spawn_blocking(move || {
        std::fs::rename(&path, &backup).unwrap();
        std::fs::create_dir(&path).unwrap();
        (path, backup)
    })
    .await
    .unwrap();
    assert!(
        bridge
            .dispatch("ios.setDictation", local.clone())
            .await
            .is_err()
    );
    let unchanged = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
    assert_eq!(
        unchanged["connections"]["root"]["connection"]["dictation"],
        cloud
    );
    bridge
        .verify_dictation("root", generation, "deepseek", 7)
        .await
        .unwrap();
    tokio::task::spawn_blocking(move || {
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(backup, path).unwrap();
    })
    .await
    .unwrap();
    let saved = bridge.dispatch("ios.setDictation", local).await.unwrap();
    assert_eq!(
        saved["connections"]["root"]["connection"]["dictation"],
        Value::Null
    );
    drop(anchor);
    attached.close().await.unwrap();

    let attached = open().await;
    let bridge = &attached.bridge;
    let (generation, choice, _anchor) =
        dictation_anchor(bridge, "root", Authority::Independent).await;
    assert_eq!(choice, Value::Null);
    assert!(
        bridge
            .verify_dictation("root", generation, "deepseek", 7)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn dictation_checks_live_directory_grants_even_when_health_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = "a".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let mut allowed = roster(bridge, &root, &peer, false);
    allowed["hosts"][0]["authorizationId"] = json!(Uuid::new_v4());
    let join = json!({"serverUrl":format!("http://{}", listener.local_addr().unwrap()),
        "inviteToken":"one-time","deviceName":"Phone"});
    let joined =
        directory_fixture(bridge, &listener, "ios.enrollServer", join, 200, &allowed).await;
    directory_fixture(
        bridge,
        &listener,
        "ios.refreshServer",
        json!({"generation":joined["server"]["generation"]}),
        200,
        &allowed,
    )
    .await;
    let (generation, _, anchor) = dictation_anchor(bridge, &root, Authority::Server).await;
    let cloud = json!({"connectionId":"deepseek","revision":7});
    bridge
        .dispatch(
            "ios.setDictation",
            json!({"rootId":root, "generation":generation, "basis":cloud}),
        )
        .await
        .unwrap();

    let check = async |directory: &Value, status| {
        with_directory(
            &listener,
            status,
            directory,
            500,
            bridge.verify_dictation(&root, generation, "deepseek", 7),
            async {},
        )
        .await
    };
    check(&allowed, 200).await.unwrap();
    assert_eq!(check(&allowed, 503).await, Err("unavailable"));
    for (key, value) in [
        ("devices", json!([])),
        ("revokedPeers", json!([bridge.peer_id])),
        ("hosts", json!([])),
        (
            "revokedHosts",
            json!([{"rootId":root,"peerId":peer,"revokedAtMs":2,"revision":2}]),
        ),
    ] {
        let mut denied = allowed.clone();
        denied[key] = value;
        assert_eq!(check(&denied, 200).await, Err("unavailable"), "{key}");
    }
    for key in ["devices", "hosts"] {
        let mut denied = allowed.clone();
        denied[key][0]["revokedAtMs"] = json!(2);
        assert_eq!(check(&denied, 200).await, Err("unavailable"), "{key}");
    }
    let mut rotated = allowed.clone();
    rotated["hosts"][0]["authorizationId"] = json!(Uuid::new_v4());
    assert_eq!(check(&rotated, 200).await, Err("unavailable"));
    check(&allowed, 200).await.unwrap();
    drop(anchor);
    attached.close().await.unwrap();
}

#[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
#[tokio::test]
async fn dictation_rejects_a_directory_rejoin_even_if_the_phone_missed_revocation() {
    use maka_remote_transport::maka_server::{
        HeartbeatRequest, InviteRequest, InviteRole, MakaServer, MakaServerClient,
        MakaServerConfig, RegisteredRootId,
    };
    let dir = tempfile::tempdir().unwrap();
    let addr = Some(([127, 0, 0, 1], 0).into());
    let (server, ready) = MakaServer::bind(MakaServerConfig {
        state_dir: dir.path().join("server"),
        relay_http: addr,
        api_http: addr,
        relay_https: None,
        api_https: None,
        quic: None,
        advertise_host: None,
        extra_advertise_hosts: vec![],
        credentials: None,
        publish_pin: false,
        relay_auth_token: None,
        admin_token: None,
        notify_webhook: None,
        limits: Default::default(),
        web_origins: vec![],
        web_limits: Default::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: false,
    })
    .await
    .unwrap();
    let root: RegisteredRootId = "a".repeat(64).parse().unwrap();
    let host = DeviceIdentity::generate().unwrap();
    let join = async || {
        server
            .join_local_host(&host, root.clone(), "Desktop".into())
            .await
            .unwrap()
    };
    let joined = join().await;
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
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
    let open = async || {
        HostBridge::attach(
            HostChannel::new(),
            dir.path().join("phone"),
            Handle::current(),
        )
        .await
        .unwrap()
    };
    let attached = open().await;
    let bridge = &attached.bridge;
    let membership = bridge
        .dispatch(
            "ios.enrollServer",
            json!({
                "serverUrl":ready.server_url,"inviteToken":invite.token,"deviceName":"Phone"
            }),
        )
        .await
        .unwrap();
    let refresh = json!({"generation":membership["server"]["generation"]});
    bridge
        .dispatch("ios.refreshServer", refresh.clone())
        .await
        .unwrap();
    let (generation, _, anchor) = dictation_anchor(bridge, root.as_str(), Authority::Server).await;
    let cloud = json!({"connectionId":"deepseek","revision":7});
    bridge
        .dispatch(
            "ios.setDictation",
            json!({"rootId":root, "generation":generation, "basis":cloud}),
        )
        .await
        .unwrap();
    client
        .heartbeat(
            &joined.host_token,
            &HeartbeatRequest {
                relay_urls: joined.relay_urls,
                capabilities: vec!["native-peer".into()],
                since_revision: None,
            },
        )
        .await
        .unwrap();
    let live = bridge.dispatch("ios.refreshServer", refresh).await.unwrap();
    assert_eq!(
        live["connections"][root.as_str()]["connection"]["dictation"],
        cloud
    );
    bridge
        .verify_dictation(root.as_str(), generation, "deepseek", 7)
        .await
        .unwrap();

    assert!(
        client
            .revoke_host(ready.admin_token.as_deref().unwrap(), root.clone())
            .await
            .unwrap()
            .revoked
    );
    join().await;
    assert!(
        bridge
            .verify_dictation(root.as_str(), generation, "deepseek", 7)
            .await
            .is_err()
    );
    drop(anchor);
    attached.close().await.unwrap();
    let attached = open().await;
    let bridge = &attached.bridge;
    let snapshot = bridge.dispatch("ios.bootstrap", json!({})).await.unwrap();
    bridge
        .dispatch(
            "ios.refreshServer",
            json!({"generation":snapshot["server"]["generation"]}),
        )
        .await
        .unwrap();
    let (next, choice, anchor) = dictation_anchor(bridge, root.as_str(), Authority::Server).await;
    assert_eq!(choice, Value::Null);
    assert!(
        bridge
            .verify_dictation(root.as_str(), next, "deepseek", 7)
            .await
            .is_err()
    );
    drop(anchor);
    attached.close().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn background_refresh_hands_off_one_paired_head_and_respects_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let cancel = CancellationToken::new();
    assert!(!bridge.refresh_all(&cancel).await);
    let profile: HostProfile = serde_json::from_value(json!({
        "rootId":"root", "hostName":"Fixture", "hostPeerId":bridge.peer_id,
        "relays":[], "directEndpoints":[], "pairingId":Uuid::new_v4()
    }))
    .unwrap();
    bridge.persist_profile(&profile).await.unwrap();
    let generation = {
        let mut state = bridge.state.lock().await;
        state.profiles.insert("root".into(), profile);
        state.start_admission("root", CancellationToken::new(), Authority::Independent)
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let session = Uuid::new_v4();
    let endpoint = format!("ws://{}/runtime-host", listener.local_addr().unwrap());
    let (connection, _anchor) = tokio::join!(
        RemoteHostConnection::connect_websocket(
            &endpoint,
            TlsTrust::System,
            "fixture".into(),
            "root",
            "test".into()
        ),
        admit_anchor(&listener, "root", session)
    );
    bridge
        .install_observed(
            bridge.trace("host", ""),
            generation,
            connection.unwrap(),
            "quic",
            None,
        )
        .await
        .unwrap();
    let page = json!({"revision":"digest","sessions":[{"id":"fresh"}],"after":null});
    let refresh = |token: CancellationToken| {
        let listener = &listener;
        let page = &page;
        async move {
            let (result, ()) = tokio::join!(bridge.refresh_all(&token), async {
                let (method, mut query) = open_rpc(listener, session).await;
                assert_eq!(method, "list");
                send_frame(
                    &mut query,
                    json!({"kind":"finished","result":{"Ok":page},"cleanup":{"Ok":null}}),
                )
                .await;
            });
            assert!(result);
        }
    };
    let take = || bridge.dispatch("ios.takeSessionHead", json!({}));
    tokio::time::timeout(Duration::from_secs(5), async {
        let expired = CancellationToken::new();
        refresh(expired.clone()).await;
        expired.cancel();
        assert_eq!(take().await.unwrap()[0]["page"], page);
        refresh(cancel.clone()).await;
        let head = take().await.unwrap();
        assert_eq!(head[0]["page"], page);
        assert_eq!(head[0]["generation"], generation);
        assert_eq!(take().await.unwrap(), json!([]));
        refresh(cancel.clone()).await;
        bridge
            .dispatch("ios.disconnectHost", json!({"rootId":"root"}))
            .await
            .unwrap();
        assert_eq!(take().await.unwrap(), json!([]));
        assert!(!bridge.refresh_all(&cancel).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn background_refresh_keeps_fast_host_when_another_stalls_and_foreground_cancels() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let mut fixtures = Vec::new();
    for root in ["offline", "online"] {
        let profile: HostProfile = serde_json::from_value(json!({
            "rootId":root, "hostName":root, "hostPeerId":bridge.peer_id,
            "relays":[], "directEndpoints":[], "pairingId":Uuid::new_v4()
        }))
        .unwrap();
        let generation = {
            let mut state = bridge.state.lock().await;
            state.profiles.insert(root.into(), profile);
            state.start_admission(root, CancellationToken::new(), Authority::Independent)
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let session = Uuid::new_v4();
        let endpoint = format!("ws://{}/runtime-host", listener.local_addr().unwrap());
        let (connection, anchor) = tokio::join!(
            RemoteHostConnection::connect_websocket(
                &endpoint,
                TlsTrust::System,
                "fixture".into(),
                root,
                "test".into()
            ),
            admit_anchor(&listener, root, session)
        );
        bridge
            .install_observed(
                bridge.trace("host", ""),
                generation,
                connection.unwrap(),
                "quic",
                None,
            )
            .await
            .unwrap();
        fixtures.push((listener, session, anchor));
    }
    let cancel = CancellationToken::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        let (_, slow) = tokio::join!(bridge.refresh_all(&cancel), async {
            let ((_, slow), (method, mut fast)) = tokio::join!(
                open_rpc(&fixtures[0].0, fixtures[0].1),
                open_rpc(&fixtures[1].0, fixtures[1].1)
            );
            assert_eq!(method, "list");
            send_frame(
                &mut fast,
                json!({"kind":"finished", "result":{"Ok":{
                "revision":"live", "sessions":[{"id":"fast", "activity":"working"}], "after":null
            }}, "cleanup":{"Ok":null}}),
            )
            .await;
            // Observe the fast result before the stalled query is cancelled.
            loop {
                if !bridge.state.lock().await.refreshed.is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            cancel.cancel();
            slow
        });
        drop(slow);
        let heads = bridge
            .dispatch("ios.takeSessionHead", json!({}))
            .await
            .unwrap();
        assert_eq!(heads.as_array().unwrap().len(), 1);
        assert_eq!(heads[0]["rootId"], "online");
        assert_eq!(heads[0]["page"]["sessions"][0]["activity"], "working");
    })
    .await
    .unwrap();
}

#[test]
fn background_refresh_rotates_through_large_fleets() {
    let mut state = State::default();
    for n in 0..17 {
        let root = format!("host-{n:02}");
        let profile: HostProfile = serde_json::from_value(json!({
            "rootId":root, "hostName":"fixture", "hostPeerId":"fixture",
            "relays":[{"url":"https://relay.example", "quicPort":null, "certSha256":null}],
            "directEndpoints":[], "pairingId":Uuid::new_v4()
        }))
        .unwrap();
        state.profiles.insert(root, profile);
    }
    let first = state.refresh_targets();
    let second = state.refresh_targets();
    assert_eq!(first.len(), 12);
    assert_eq!(second.len(), 12);
    let visited: BTreeSet<_> = first.into_iter().chain(second).map(|b| b.root).collect();
    assert_eq!(visited.len(), 17);
}

#[tokio::test]
async fn ios_enroll_server_accepts_private_relay_profile_upgrades_grant_and_clears_on_revoke() {
    use maka_remote_pairing::{RelayEndpoint, RelayGrantScope, RelaySecret};
    use maka_remote_transport::{
        Relay, ServerProfile,
        maka_server::{InviteRequest, InviteRole, MakaServer, MakaServerConfig, ServerUpdates},
        server::{RelayServer, RelayTls},
    };

    tokio::time::timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir().unwrap();
        let root_secret = "ios-private-relay-root-secret-never-leaked";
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
        let loopback = "127.0.0.1:0".parse().unwrap();
        let server_tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let (server, ready) = MakaServer::bind_with_control_relays(
            MakaServerConfig {
                state_dir: dir.path().join("server"),
                relay_http: None,
                relay_https: Some(loopback),
                quic: Some(loopback),
                api_http: Some(loopback),
                api_https: None,
                advertise_host: None,
                extra_advertise_hosts: Vec::new(),
                credentials: Some(server_tls),
                publish_pin: true,
                relay_auth_token: None,
                admin_token: None,
                notify_webhook: None,
                limits: Default::default(),
                web_origins: Vec::new(),
                web_limits: Default::default(),
                version: env!("CARGO_PKG_VERSION").into(),
                updates: ServerUpdates::Development,
                web_ui: None,
                allow_insecure_http: false,
            },
            &[configured],
        )
        .await
        .unwrap();

        let invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: Some("iPhone".into()),
                ttl_secs: 300,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let profile = invite.profile.expect("private relay profile");
        let http_url = format!("http://{}/", ready.api_http_addr.unwrap());

        let support_dir = dir.path().join("ios-support");
        let attached =
            HostBridge::attach(HostChannel::new(), support_dir.clone(), Handle::current())
                .await
                .unwrap();
        let ios_identity = crate::platform::load_file_identity(&support_dir).unwrap();

        // Payload matches parseServerInviteLink output from ScanScreen / deep link / ServerEnrollmentForm.
        let enrolled = attached
            .bridge
            .dispatch(
                "ios.enrollServer",
                json!({
                    "serverUrl": profile.locator().unwrap(),
                    "serverUrls": [http_url],
                    "inviteToken": invite.token,
                    "deviceName": "iPhone 18 Pro",
                }),
            )
            .await
            .unwrap();
        let generation = enrolled["server"]["generation"].as_u64().unwrap();

        let saved_text = std::fs::read_to_string(support_dir.join("maka-server.json")).unwrap();
        assert!(!saved_text.contains(root_secret));
        let saved_json: Value = serde_json::from_str(&saved_text).unwrap();
        let saved_profile: ServerProfile =
            serde_json::from_value(saved_json["serverProfile"].clone()).unwrap();
        let fleet_grant = &saved_profile.relay_grants[&route.url];
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let verified = secret
            .verify_grant(fleet_grant, &ios_identity.public_key(), now_secs)
            .expect("iOS Fleet grant must verify against iOS DeviceIdentity");
        assert_eq!(verified.scope, RelayGrantScope::Fleet);
        assert_eq!(verified.sub, Some(ios_identity.public_key()));

        let synced = attached
            .bridge
            .dispatch("ios.refreshServer", json!({ "generation": generation }))
            .await
            .unwrap();
        assert_eq!(synced["server"]["sync"], "ready");

        // Cold restart iOS HostBridge and verify load_with_identity works over the private relay.
        attached.close().await.unwrap();
        let restarted =
            HostBridge::attach(HostChannel::new(), support_dir.clone(), Handle::current())
                .await
                .unwrap();
        let snap = restarted
            .bridge
            .dispatch("ios.bootstrap", json!({}))
            .await
            .unwrap();
        let gen2 = snap["server"]["generation"].as_u64().unwrap();
        let synced2 = restarted
            .bridge
            .dispatch("ios.refreshServer", json!({ "generation": gen2 }))
            .await
            .unwrap();
        assert_eq!(synced2["server"]["sync"], "ready");

        // Revoke iOS device and confirm deny_server clears persisted relayGrants on disk.
        let admin_client = maka_remote_transport::maka_server::MakaServerClient::new(
            &format!("http://{}/", ready.api_http_addr.unwrap()),
            maka_remote_transport::TlsTrust::System,
        )
        .unwrap();
        assert!(
            admin_client
                .revoke(
                    ready.admin_token.as_deref().unwrap(),
                    ios_identity.public_key().to_string().try_into().unwrap(),
                )
                .await
                .unwrap()
                .revoked
        );
        let denied = restarted
            .bridge
            .dispatch("ios.refreshServer", json!({ "generation": gen2 }))
            .await
            .unwrap();
        assert_eq!(denied["server"]["sync"], "accessDenied");

        let cleared_json: Value = serde_json::from_str(
            &std::fs::read_to_string(support_dir.join("maka-server.json")).unwrap(),
        )
        .unwrap();
        assert!(
            cleared_json["serverProfile"]
                .get("relayGrants")
                .is_none_or(|v| v.as_object().is_some_and(|m| m.is_empty())),
            "revocation must clear persisted relayGrants: {cleared_json}"
        );

        restarted.close().await.unwrap();
        server.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("iOS private relay enrollServer test timed out");
}

#[tokio::test]
async fn ensure_intent_connected_timeout_does_not_abort_in_flight_admission_or_refresh() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let root = "a".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let mut empty_directory = roster(bridge, &root, &peer, false);
    empty_directory["hosts"] = json!([]);
    let populated_directory = roster(bridge, &root, &peer, true);

    // Enroll server with an empty directory, then verify P2: empty ready directory
    // reports has_configured_hosts == false.
    let enrolled = directory_fixture(
        bridge,
        &listener,
        "ios.enrollServer",
        json!({"serverUrl": origin, "inviteToken": "intent-test", "deviceName": "Phone"}),
        200,
        &empty_directory,
    )
    .await;
    let generation = enrolled["server"]["generation"].as_u64().unwrap();
    let synced_empty = directory_fixture(
        bridge,
        &listener,
        "ios.refreshServer",
        json!({"generation": generation}),
        200,
        &empty_directory,
    )
    .await;
    assert_eq!(synced_empty["server"]["sync"], "ready");
    assert!(
        !bridge.intent_hosts_snapshot().await.has_configured_hosts,
        "ready server directory with zero hosts must not claim configured hosts"
    );

    // Simulate cold-start Pending directory sync, then call ensure_intent_connected with a
    // short deadline while the server directory response is stalled.
    bridge.state.lock().await.server.as_mut().unwrap().sync = DirectorySync::Loading;
    assert!(
        bridge.intent_hosts_snapshot().await.has_configured_hosts,
        "pending server sync retains configured-host status until directory resolves"
    );

    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let dir_body = serde_json::to_string(&populated_directory).unwrap();
    let server_task = tokio::spawn(async move {
        let mut release_rx = Some(release_rx);
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let mut socket = BufReader::new(socket);
            let mut lines = (&mut socket).lines();
            let Some(request) = lines.next_line().await.ok().flatten() else {
                continue;
            };
            while let Ok(Some(line)) = lines.next_line().await {
                if line.is_empty() {
                    break;
                }
            }
            if request.starts_with("GET /api/v1/directory ") {
                if let Some(rx) = release_rx.take() {
                    let _ = rx.await;
                }
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{dir_body}",
                    dir_body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.flush().await;
            } else if request.starts_with("GET /api/v1/health ") {
                let health = r#"{"ok":true,"relayUrls":[]}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{health}",
                    health.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.flush().await;
            }
        }
    });

    let started = tokio::time::Instant::now();
    bridge
        .ensure_intent_connected(None, started + Duration::from_millis(80))
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "ensure_intent_connected must return promptly at its deadline"
    );

    // Release the stalled directory response AFTER ensure_intent_connected returned.
    // Because refresh_directory was spawned onto Bridge::tasks (not a dropped local JoinSet),
    // it must still complete, install the directory host, attempt dial, and settle its admission.
    let _ = release_tx.send(());

    // Wait for the detached refresh + dial to settle; admission must not remain stuck in Connecting.
    let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let settled = {
            let state = bridge.state.lock().await;
            let directory_ready = state.directory_host(&root).is_some();
            let not_connecting =
                !matches!(state.admissions.get(&root), Some(Admission::Connecting(..)));
            directory_ready && not_connecting
        };
        if settled {
            break;
        }
        assert!(
            tokio::time::Instant::now() < settle_deadline,
            "detached refresh_directory/admission never settled after ensure_intent_connected timeout"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let snap = bridge.intent_hosts_snapshot().await;
    assert!(snap.has_configured_hosts);
    assert!(snap.hosts.iter().any(|h| h.root_id == root));

    // P2: denied server must report has_configured_hosts == false.
    bridge.state.lock().await.server.as_mut().unwrap().sync = DirectorySync::AccessDenied;
    assert!(
        !bridge.intent_hosts_snapshot().await.has_configured_hosts,
        "denied server must not claim configured hosts"
    );

    server_task.abort();
    attached.close().await.unwrap();
}

#[tokio::test]
async fn background_refresh_reports_waiting_for_connected_on_deadline() {
    let (_dir, host, _app, mut events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    host.bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/runtime-host", listener.local_addr().unwrap());
    let dial = host.bridge.background_dial(
        host.bridge.trace("background", "root"),
        tokio::time::Instant::now() + Duration::from_secs(1),
        RemoteHostConnection::connect_websocket(
            &endpoint,
            TlsTrust::System,
            "fixture".into(),
            "root",
            "test".into(),
        ),
    );
    let (result, _anchor) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(dial, open_anchor(&listener))
    })
    .await
    .unwrap();
    assert!(result.is_err());
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event["stage"], "waitConnected");
    assert_eq!(event["outcome"], "timedOut");
    let log = host
        .bridge
        .diagnostic_request(json!({"kind":"preview"}))
        .await
        .unwrap();
    let failure = &log[0];
    assert!(failure["errorChain"].to_string().contains("TimedOut"));
    assert_eq!(
        failure["stageMs"],
        failure["timings"].as_array().unwrap().last().unwrap()[1]
    );
    assert!(
        failure["budgets"]["waitConnected"]["sharedRemainingAtEntryMs"]
            .as_u64()
            .unwrap()
            <= 1000
    );
    assert!(failure["budgets"]["waitConnected"]["ownMs"].is_null());
    assert!(event["at"].as_u64().is_some());
}

#[tokio::test]
async fn diagnostics_require_opt_in_and_reject_payloads_before_writing() {
    let (dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let input = json!({"uri":"maka://invalid/fixture-secret"});
    assert!(
        bridge
            .dispatch("ios.beginPairing", input.clone())
            .await
            .is_err()
    );
    let list = bridge
        .diagnostic_request(json!({"kind":"list"}))
        .await
        .unwrap();
    assert_eq!(list["epoch"], 0);
    assert!(!dir.path().join("Diagnostics").exists());
    let enabled = bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    let raw = json!({"kind":"record","step":{"stage":"qr","outcome":"invalid","epoch":enabled["epoch"],"ms":12,"uri":"fixture-secret"}});
    assert!(bridge.diagnostic_request(raw).await.is_err());
    assert!(bridge.dispatch("ios.beginPairing", input).await.is_err());
    let index = bridge
        .diagnostic_request(json!({"kind":"list"}))
        .await
        .unwrap();
    let file = index["volumes"][0]["id"].as_str().unwrap();
    let data = std::fs::read_to_string(dir.path().join("Diagnostics").join(file)).unwrap();
    assert!(data.contains("ticket"));
    assert!(!data.contains("fixture-secret"));
}

#[tokio::test]
async fn diagnostics_keep_connection_identity_through_delivery_loss_and_retry() {
    let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let policy = bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (generation, _, anchor) = progress_host(bridge, &listener, "root").await;
    let delivery = json!({"kind":"record","step":{"epoch":policy["epoch"],"stage":"firstWatchDelivery","outcome":"ok","root":"root","ms":17,"generation":generation}});
    bridge.diagnostic_request(delivery.clone()).await.unwrap();
    drop(anchor);
    tokio::time::timeout(Duration::from_secs(3), async {
        while bridge.state.lock().await.connections.contains_key("root") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (_, _, _new) = progress_host(bridge, &listener, "root").await;
    bridge.diagnostic_request(delivery).await.unwrap();
    let stale_probe = json!({"kind":"record","step":{
        "epoch":policy["epoch"],"stage":"probe","outcome":"failed",
        "root":"root","ms":18,"generation":generation
    }});
    bridge.diagnostic_request(stale_probe).await.unwrap();
    let list = bridge
        .diagnostic_request(json!({"kind":"list"}))
        .await
        .unwrap();
    let log = bridge
        .diagnostic_request(json!({"kind":"read","id":list["volumes"][0]["id"]}))
        .await
        .unwrap();
    let rows = log.as_array().unwrap();
    let stages: Vec<_> = rows
        .iter()
        .rev()
        .map(|e| e["stage"].as_str().unwrap())
        .collect();
    assert_eq!(
        stages,
        [
            "validate",
            "install",
            "firstWatchDelivery",
            "lost",
            "validate",
            "install"
        ]
    );
    let id = rows[2]["attempt"].as_u64().unwrap();
    assert!(rows[2..].iter().all(|row| row["attempt"] == id));
    assert_ne!(rows[0]["attempt"], id);
    assert_eq!(rows[0]["attempt"], rows[1]["attempt"]);
    assert!(rows.iter().all(|e| e["root"] == "root"
        && e["address"] == listener.local_addr().unwrap().to_string()
        && e["launch"].is_string()));
    assert!(!log.to_string().contains("fixture"));
}

#[tokio::test]
async fn diagnostics_separate_health_failure_and_first_directory_recovery_without_admissions() {
    let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut directory = roster(
        bridge,
        &"a".repeat(64),
        &DeviceIdentity::generate().unwrap().public_key().to_string(),
        false,
    );
    directory["hosts"] = json!([]);
    let join = json!({"serverUrl":format!("http://{}",listener.local_addr().unwrap()),"inviteToken":"one-time","deviceName":"Phone"});
    let joined =
        directory_fixture(bridge, &listener, "ios.enrollServer", join, 200, &directory).await;
    bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    for status in [503, 503, 200, 200] {
        with_directory(
            &listener,
            200,
            &directory,
            status,
            bridge.dispatch(
                "ios.refreshServer",
                json!({"generation":joined["server"]["generation"]}),
            ),
            async {},
        )
        .await
        .unwrap();
    }
    let list = bridge
        .diagnostic_request(json!({"kind":"list"}))
        .await
        .unwrap();
    let log = bridge
        .diagnostic_request(json!({"kind":"read","id":list["volumes"][0]["id"]}))
        .await
        .unwrap();
    let rows = log.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["context"]["recovered"], true);
    for row in &rows[1..] {
        assert_eq!(row["stage"], "directory");
        assert!(
            row["context"]["requests"]
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |req| req["stage"] == "health" && req["errorChain"].to_string().contains("503")
                )
        );
    }
    assert!(!log.to_string().contains("device-secret"));
}

#[tokio::test]
async fn diagnostics_disable_forgets_live_connections_and_exports_only_history() {
    let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let recorder = bridge.logs.as_ref().unwrap();
    let configure = async |enabled: bool| {
        bridge
            .diagnostic_request(
                json!({"kind":"configure","policy":{"enabled":enabled,"hours":24,"mb":5}}),
            )
            .await
            .unwrap()["epoch"]
            .as_u64()
            .unwrap()
    };
    let export = async || {
        let dir = recorder.export(None).await.unwrap();
        std::fs::read_to_string(dir.path().join(crate::attachments::DIAGNOSTICS_FILE)).unwrap()
    };
    let first = configure(true).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (one, _, _anchor) = progress_host(bridge, &listener, "one").await;
    let (two, _, _other) = progress_host(bridge, &listener, "two").await;
    let old = recorder.active(one).unwrap().attempt.unwrap();
    assert!(recorder.active(two).is_some());
    let history = export().await;
    assert_eq!(configure(false).await, 0);
    assert!(recorder.active(one).is_none() && recorder.active(two).is_none());
    let (hidden, _, _off) = progress_host(bridge, &listener, "not-recorded").await;
    assert!(recorder.active(hidden).is_none());
    let disabled = export().await;
    assert_eq!(
        disabled.split_once("--- Raw JSONL").unwrap().1,
        history.split_once("--- Raw JSONL").unwrap().1
    );
    assert!(!disabled.contains("not-recorded"));
    assert!(!disabled.contains("Export environment"));
    assert_ne!(configure(true).await, first);
    let (new, _, _new) = progress_host(bridge, &listener, "one").await;
    assert_ne!(recorder.active(new).unwrap().attempt, Some(old));
    let resumed = recorder.active(two).unwrap();
    assert_eq!(resumed.epoch, recorder.epoch());
    assert_eq!(resumed.context["alreadyConnected"], true);
    let after = export().await;
    let raw = after.split_once("--- Raw JSONL").unwrap().1;
    let fresh = raw
        .strip_prefix(history.split_once("--- Raw JSONL").unwrap().1)
        .unwrap();
    assert!(!fresh.contains(&old.to_string()));
    assert!(!fresh.contains("not-recorded"));
    bridge
        .diagnostic_request(json!({"kind":"clear"}))
        .await
        .unwrap();
    let cleared = recorder.active(new).unwrap();
    assert_eq!(cleared.epoch, recorder.epoch());
    assert_ne!(cleared.epoch, resumed.epoch);
    assert_eq!(cleared.context["alreadyConnected"], true);
}

#[tokio::test]
async fn diagnostics_observe_loss_after_enabling_or_clearing_while_connected() {
    for clear in [false, true] {
        let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (id, _, anchor) = progress_host(bridge, &listener, "live").await;
        let logs = bridge.logs.as_ref().unwrap();
        assert!(logs.active(id).is_none());
        bridge
            .diagnostic_request(
                json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}),
            )
            .await
            .unwrap();
        let first = logs.active(id).unwrap().attempt.unwrap();
        if clear {
            bridge
                .diagnostic_request(json!({"kind":"clear"}))
                .await
                .unwrap();
        }
        let observed = logs.active(id).unwrap().attempt.unwrap();
        assert_eq!(observed != first, clear);
        drop(anchor);
        tokio::time::timeout(Duration::from_secs(3), async {
            while bridge.state.lock().await.connections.contains_key("live") {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let rows = bridge
            .diagnostic_request(json!({"kind":"preview"}))
            .await
            .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["stage"], "lost");
        assert_eq!(rows[0]["root"], "live");
        assert_eq!(rows[0]["attempt"], observed);
        assert_eq!(rows[0]["route"], "websocket");
        assert_eq!(rows[0]["context"]["alreadyConnected"], true);
    }
}

#[tokio::test]
async fn diagnostics_relay_gap_restores_same_address_and_loss_has_only_last_known_rtt() {
    let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    let relay = |ms| {
        Some(maka_remote_client::PathSummary {
            direct: false,
            rtt: Duration::from_millis(ms),
            remote_addr: serde_json::from_value(json!({"Relay":"https://relay.example:3340/"}))
                .unwrap(),
        })
    };
    let mut trace = bridge.trace("server", "root").with_path(relay(12));
    assert!(trace.update_path(relay(27)).is_none());
    let gap = json!(trace.update_path(None).unwrap());
    assert_eq!(gap["pathState"], "unknown");
    assert!(gap["route"].is_null() && gap["address"].is_null() && gap["rttMs"].is_null());
    assert_eq!(
        gap["lastKnownPath"],
        json!({"route":"relay","address":"relay.example:3340","rttMs":27})
    );
    assert!(trace.update_path(None).is_none());
    let back = json!(trace.update_path(relay(19)).unwrap());
    assert_eq!(back["context"]["fromRoute"], "unknown");
    assert_eq!(back["route"], "relay");
    assert_eq!(back["rttMs"], 19);
    assert!(back["lastKnownPath"].is_null());
    trace.update_path(None);
    bridge.record_step(trace, "lost", Instant::now(), "transport");
    let rows = bridge
        .diagnostic_request(json!({"kind":"preview"}))
        .await
        .unwrap();
    assert_eq!(rows[0]["lastKnownPath"]["rttMs"], 19);
    assert!(rows[0]["route"].is_null() && rows[0]["address"].is_null());
}

#[tokio::test]
async fn diagnostics_keepalive_counts_change_only_when_enabled() {
    let (dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let recorder = bridge.logs.as_ref().unwrap();
    let mut stats = ConnectionStats::default();
    stats.frame_tx.ping = 5;
    stats.frame_rx.ping = 4;
    stats.udp_tx.datagrams = 20;
    stats.udp_rx.datagrams = 19;

    // Default-off: zero in-memory retention, zero stats() calls, zero files written.
    let mut disabled = bridge.trace("automatic", "root");
    assert_eq!(disabled.epoch, 0);
    assert!(
        disabled
            .update_keepalive(&stats, Instant::now(), false)
            .is_none()
    );
    assert!(disabled.context["keepalive"].is_null());
    recorder.track(42, disabled);
    assert!(recorder.active(42).is_none());
    assert!(
        recorder
            .observe_keepalive(42, &stats, Instant::now(), false)
            .is_none()
    );
    assert!(!dir.path().join("Diagnostics").exists());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_id, _token, _anchor) = progress_host(bridge, &listener, "disabled-keepalive").await;
    let mut stats_called = false;
    {
        let mut state = bridge.state.lock().await;
        let active = state.connections.get_mut("disabled-keepalive").unwrap();
        active.info["transport"] = json!("quic");
        bridge.sample_path(
            active,
            None,
            || {
                stats_called = true;
                Some(stats.clone())
            },
            false,
        );
    }
    assert!(!stats_called);
    assert!(!dir.path().join("Diagnostics").exists());

    bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    let mut trace = bridge.trace("automatic", "root");
    let mut zero = ConnectionStats::default();
    let now = Instant::now();
    assert!(trace.update_keepalive(&zero, now, false).is_some());
    assert!(trace.update_keepalive(&zero, now, false).is_none());

    zero.frame_tx.ping = 5;
    zero.frame_rx.ping = 4;
    zero.udp_tx.datagrams = 20;
    zero.udp_rx.datagrams = 19;
    assert!(trace.update_keepalive(&zero, now, false).is_none());
    let change = trace
        .update_keepalive(&zero, now + Duration::from_secs(15), false)
        .unwrap();
    assert_eq!(
        change.context["keepalive"],
        json!({"pingTx":5,"pingRx":4,"udpTx":20,"udpRx":19})
    );
    recorder.track(42, trace);
    assert!(
        recorder
            .observe_keepalive(42, &zero, now + Duration::from_secs(15), false)
            .is_none()
    );
    zero.frame_tx.ping = 6;
    zero.frame_rx.ping = 5;
    let change = recorder
        .observe_keepalive(42, &zero, now + Duration::from_secs(16), true)
        .unwrap();
    bridge.record_step(change.trace, "path", change.started, "ok");
    let rows = bridge
        .diagnostic_request(json!({"kind":"preview"}))
        .await
        .unwrap();
    assert!(rows.as_array().unwrap().iter().any(|row| {
        row["context"]["keepalive"] == json!({"pingTx":6,"pingRx":5,"udpTx":20,"udpRx":19})
    }));
    // Enabled QUIC sampling calls stats() once.
    let mut enabled_calls = 0;
    {
        let state = bridge.state.lock().await;
        let active = state.connections.get("disabled-keepalive").unwrap();
        bridge.sample_path(
            active,
            None,
            || {
                enabled_calls += 1;
                Some(zero.clone())
            },
            false,
        );
    }
    assert_eq!(enabled_calls, 1);
}

#[tokio::test]
async fn diagnostics_record_distinct_targets_and_route_entry_even_without_channel() {
    let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    bridge
        .diagnostic_request(json!({"kind":"configure","policy":{"enabled":true,"hours":24,"mb":5}}))
        .await
        .unwrap();
    let root = "b".repeat(64);
    let paired = DeviceIdentity::generate().unwrap().public_key().to_string();
    let server = DeviceIdentity::generate().unwrap().public_key().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile: HostProfile = serde_json::from_value(json!({
        "rootId":root, "hostPeerId":paired, "hostName":"Paired",
        "relays":[{"url":format!("https://{}",listener.local_addr().unwrap())}], "directEndpoints":[]
    })).unwrap();
    bridge
        .state
        .lock()
        .await
        .profiles
        .insert(root.clone(), profile);
    let attempt = bridge.dispatch("ios.connectHost", json!({"rootId":root,"automatic":true}));
    assert!(
        tokio::time::timeout(Duration::from_secs(1), attempt)
            .await
            .is_err()
    );
    bridge
        .dispatch("ios.disconnectHost", json!({"rootId":root}))
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let directory = roster(bridge, &root, &server, true);
    let input = json!({"serverUrl":format!("http://{}",listener.local_addr().unwrap()),"inviteToken":"invite","deviceName":"Phone"});
    let joined = directory_fixture(
        bridge,
        &listener,
        "ios.enrollServer",
        input,
        200,
        &directory,
    )
    .await;
    directory_fixture(
        bridge,
        &listener,
        "ios.refreshServer",
        json!({"generation":joined["server"]["generation"]}),
        200,
        &directory,
    )
    .await;
    let dir = bridge.logs.as_ref().unwrap().export(None).await.unwrap();
    let text =
        std::fs::read_to_string(dir.path().join(crate::attachments::DIAGNOSTICS_FILE)).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let route = rows
        .iter()
        .find(|e| e["source"] == "automatic" && e["stage"] == "route")
        .unwrap();
    assert_eq!(route["peerId"], paired);
    assert!(matches!(
        route["iroh"]["report"].as_str(),
        Some("available" | "unavailable")
    ));
    assert!(route["iroh"]["endpointIps"].is_array());
    assert!(
        rows.iter()
            .any(|e| e["source"] == "server" && e["root"] == root && e["peerId"] == server)
    );
}

#[tokio::test]
async fn diagnostics_switch_during_handshake_drops_only_the_observer() {
    let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
    let bridge = &host.bridge;
    let configure = async |enabled: bool| {
        bridge
            .diagnostic_request(
                json!({"kind":"configure","policy":{"enabled":enabled,"hours":24,"mb":5}}),
            )
            .await
            .unwrap();
    };
    configure(true).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dial = bridge.dispatch("ios.connectWebSocket", input(&listener));
    let during = async {
        let mut ws = open_anchor(&listener).await;
        configure(false).await;
        configure(true).await;
        send_connected(&mut ws, "root", Uuid::new_v4()).await;
        ws
    };
    let (result, _anchor) =
        tokio::time::timeout(Duration::from_secs(4), async { tokio::join!(dial, during) })
            .await
            .unwrap();
    let id = result.unwrap()["connections"]["root"]["connection"]["generation"]
        .as_u64()
        .unwrap();
    assert!(bridge.logs.as_ref().unwrap().active(id).is_none());
    let rows = bridge
        .diagnostic_request(json!({"kind":"preview"}))
        .await
        .unwrap();
    assert_eq!(rows[0]["stage"], "waitConnected");
    assert_eq!(rows[0]["outcome"], "observed");
}

#[tokio::test]
async fn diagnostics_directory_reset_keeps_request_but_severs_old_dial_parent() {
    for reset in ["clear", "toggle", "same"] {
        let (_dir, host, _app, _events) = progress_fixture(PROGRESS_ACK_STALL_TIMEOUT).await;
        let bridge = &host.bridge;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = "b".repeat(64);
        let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let directory = roster(bridge, &root, &peer, true);
        let join = json!({"serverUrl":format!("http://{}",listener.local_addr().unwrap()),"inviteToken":"invite","deviceName":"Phone"});
        let joined =
            directory_fixture(bridge, &listener, "ios.enrollServer", join, 200, &directory).await;
        let configure = async |enabled: bool| {
            bridge
                .diagnostic_request(
                    json!({"kind":"configure","policy":{"enabled":enabled,"hours":24,"mb":5}}),
                )
                .await
                .unwrap();
        };
        configure(true).await;
        let refresh = bridge.dispatch(
            "ios.refreshServer",
            json!({"generation":joined["server"]["generation"]}),
        );
        let switch = async {
            let rows = bridge
                .diagnostic_request(json!({"kind":"preview"}))
                .await
                .unwrap();
            assert_eq!(rows[0]["stage"], "directory");
            assert_eq!(rows[0]["outcome"], "observed");
            match reset {
                "clear" => {
                    bridge
                        .diagnostic_request(json!({"kind":"clear"}))
                        .await
                        .unwrap();
                }
                "toggle" => {
                    configure(false).await;
                    configure(true).await;
                }
                _ => {}
            }
        };
        let ready = with_directory(&listener, 200, &directory, 200, refresh, switch)
            .await
            .unwrap();
        assert_eq!(ready["server"]["sync"], "ready");
        let rows = bridge
            .diagnostic_request(json!({"kind":"preview"}))
            .await
            .unwrap();
        let rows = rows.as_array().unwrap();
        let dial = rows.iter().find(|e| e["peerId"] == peer).unwrap();
        if reset == "same" {
            let parent = rows.iter().find(|e| e["stage"] == "directory").unwrap();
            assert!(parent["attempt"].is_number());
            assert_eq!(dial["context"]["directoryAttempt"], parent["attempt"]);
        } else {
            assert!(dial["context"].get("directoryAttempt").is_none());
            assert!(
                !rows
                    .iter()
                    .any(|e| e["stage"] == "directory" && e["outcome"] != "observed")
            );
        }
    }
}

#[tokio::test]
async fn mobile_directory_keeps_healthy_connection_on_heartbeat_flap_skips_empty_relays_and_refreshes_server_on_network_change()
 {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = "b".repeat(64);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let auth_id = Uuid::new_v4();
    let mut initial_dir = roster(bridge, &root, &peer, false);
    initial_dir["hosts"][0]["authorizationId"] = json!(auth_id);
    let join = json!({
        "serverUrl": format!("http://{}", listener.local_addr().unwrap()),
        "inviteToken": "one-time",
        "deviceName": "Phone"
    });
    let joined = directory_fixture(
        bridge,
        &listener,
        "ios.enrollServer",
        join,
        200,
        &initial_dir,
    )
    .await;
    let generation = joined["server"]["generation"].as_u64().unwrap();
    directory_fixture(
        bridge,
        &listener,
        "ios.refreshServer",
        json!({"generation": generation}),
        200,
        &initial_dir,
    )
    .await;

    // Establish an active server-backed connection, then receive a directory snapshot where
    // online flipped false (90s control-plane heartbeat jitter): connection must stay intact.
    let (_conn_gen, _, anchor) = dictation_anchor(bridge, &root, Authority::Server).await;
    let mut offline_dir = roster(bridge, &root, &peer, false);
    offline_dir["hosts"][0]["authorizationId"] = json!(auth_id);
    let after_flap = directory_fixture(
        bridge,
        &listener,
        "ios.refreshServer",
        json!({"generation": generation}),
        200,
        &offline_dir,
    )
    .await;
    assert_eq!(
        after_flap["connections"][&root]["status"], "connected",
        "mobile bridge must not tear down a healthy connection on !host.online"
    );

    // Disconnect the host and resume via connectHost against a ControlOnly snapshot
    // (online=true with empty relayUrls): bridge must surface noNativeRoute directly
    // without starting a futile dial admission.
    bridge
        .dispatch("ios.disconnectHost", json!({"rootId": root}))
        .await
        .unwrap();
    drop(anchor);
    let mut control_only = roster(bridge, &root, &peer, true);
    control_only["hosts"][0]["authorizationId"] = json!(auth_id);
    control_only["hosts"][0]["relayUrls"] = json!([]);
    let after_control_only = directory_fixture(
        bridge,
        &listener,
        "ios.connectHost",
        json!({"rootId": root}),
        200,
        &control_only,
    )
    .await;
    assert_eq!(after_control_only["connections"][&root]["status"], "error");
    assert_eq!(
        after_control_only["connections"][&root]["serverConnectFailure"],
        "noNativeRoute"
    );

    // With 0 connected hosts, ios.networkChange must still succeed and refresh server endpoints.
    let net_reply = bridge
        .dispatch("ios.networkChange", json!({}))
        .await
        .unwrap();
    assert_eq!(net_reply, Value::Null);

    attached.close().await.unwrap();
}
