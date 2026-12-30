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

use crate::harness::{
    ChannelBoundaryHost, ChannelHostSpec, assert_secrets_not_leaked, call_mutation, call_query,
    secret_attachment, sha1, wait_until,
};
use base64::Engine as _;
use maka_config::ConfigurationStore;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn push_varint(buf: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        buf.push(((v as u8) & 0x7f) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

fn push_len_field(buf: &mut Vec<u8>, field: u64, data: &[u8]) {
    push_varint(buf, (field << 3) | 2);
    push_varint(buf, data.len() as u64);
    buf.extend_from_slice(data);
}

fn encode_pbbp2_event_frame(
    seq_id: u64,
    service: u64,
    message_id: &str,
    payload: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::new();
    push_varint(&mut buf, 1 << 3);
    push_varint(&mut buf, seq_id);
    push_varint(&mut buf, 2 << 3);
    push_varint(&mut buf, seq_id + 100);
    push_varint(&mut buf, 3 << 3);
    push_varint(&mut buf, service);
    push_varint(&mut buf, 4 << 3);
    push_varint(&mut buf, 1); // FRAME_METHOD_DATA
    for (k, v) in [
        ("type", "event"),
        ("message_id", message_id),
        ("sum", "1"),
        ("seq", "0"),
    ] {
        let mut h = Vec::new();
        push_len_field(&mut h, 1, k.as_bytes());
        push_len_field(&mut h, 2, v.as_bytes());
        push_len_field(&mut buf, 5, &h);
    }
    push_len_field(&mut buf, 8, payload);
    buf
}

fn decode_pbbp2_ack(bytes: &[u8]) -> Option<(u64, u64, Value)> {
    let mut pos = 0usize;
    let read_varint = |pos: &mut usize| -> Option<u64> {
        let mut res = 0u64;
        for i in 0..10 {
            let b = *bytes.get(*pos)?;
            *pos += 1;
            res |= ((b & 0x7f) as u64) << (i * 7);
            if (b & 0x80) == 0 {
                return Some(res);
            }
        }
        None
    };
    let mut seq_id = 0u64;
    let mut method = 0u64;
    let mut payload = Vec::new();
    while pos < bytes.len() {
        let tag = read_varint(&mut pos)?;
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            (1, 0) => seq_id = read_varint(&mut pos)?,
            (4, 0) => method = read_varint(&mut pos)?,
            (8, 2) => {
                let len = read_varint(&mut pos)? as usize;
                payload = bytes.get(pos..pos + len)?.to_vec();
                pos += len;
            }
            (_, 0) => {
                read_varint(&mut pos)?;
            }
            (_, 2) => {
                let len = read_varint(&mut pos)? as usize;
                pos = pos.checked_add(len)?;
            }
            _ => return None,
        }
    }
    let json = serde_json::from_slice(&payload).ok()?;
    Some((seq_id, method, json))
}

async fn write_ws_binary(stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(10 + payload.len());
    frame.push(0x82); // FIN + Binary
    if payload.len() < 126 {
        frame.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    stream.write_all(&frame).await?;
    stream.flush().await
}

async fn read_ws_frame(stream: &mut TcpStream) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut hdr = [0u8; 2];
    if stream.read_exact(&mut hdr).await.is_err() {
        return Ok(None);
    }
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await?;
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await?;
        len = u64::from_be_bytes(ext) as usize;
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).await?;
    }
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data).await?;
    if masked {
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Ok(Some((opcode, data)))
}

struct FeishuStubState {
    expected_secret: String,
    port: u16,
    release_second_msg: AtomicBool,
    release_notify: Notify,
    ws_acks: Mutex<Vec<(u64, u64, Value)>>,
    pairing_replies: Mutex<Vec<Value>>,
    sent_messages: Mutex<Vec<Value>>,
    auth_errors: Mutex<Vec<String>>,
}

async fn start_feishu_stub(expected_secret: String) -> (Arc<FeishuStubState>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(FeishuStubState {
        expected_secret,
        port,
        release_second_msg: AtomicBool::new(false),
        release_notify: Notify::new(),
        ws_acks: Mutex::new(Vec::new()),
        pairing_replies: Mutex::new(Vec::new()),
        sent_messages: Mutex::new(Vec::new()),
        auth_errors: Mutex::new(Vec::new()),
    });
    let stop = CancellationToken::new();
    let stop_task = stop.clone();
    let state_task = state.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_task.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let st = state_task.clone();
                    let ct = stop_task.clone();
                    tokio::spawn(async move {
                        let _ = handle_conn(stream, st, ct).await;
                    });
                }
            }
        }
    });
    (state, stop)
}

async fn handle_conn(
    mut stream: TcpStream,
    state: Arc<FeishuStubState>,
    stop: CancellationToken,
) -> std::io::Result<()> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    // Handle WebSocket upgrade on /ws
    if path.starts_with("/ws") {
        let Some(ws_key) = headers.get("sec-websocket-key") else {
            return Ok(());
        };
        let accept_input = format!("{ws_key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let accept =
            base64::engine::general_purpose::STANDARD.encode(sha1(accept_input.as_bytes()));
        let handshake = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(handshake.as_bytes()).await?;
        stream.flush().await?;

        // Push Event #1 (unpaired sender -> triggers pairing_required + pairing guidance reply)
        let ev1 = serde_json::to_vec(&json!({
            "schema": "2.0",
            "header": { "event_id": "evt_boundary_1", "event_type": "im.message.receive_v1" },
            "event": {
                "sender": { "sender_id": { "open_id": "ou_sender_1" }, "sender_type": "user" },
                "message": {
                    "message_id": "om_msg_1",
                    "chat_id": "oc_chat_1",
                    "chat_type": "p2p",
                    "message_type": "text",
                    "content": r#"{"text":"unpaired hello"}"#
                }
            }
        }))
        .unwrap();
        let frame1 = encode_pbbp2_event_frame(10, 449087, "om_msg_1", &ev1);
        write_ws_binary(&mut stream, &frame1).await?;

        // Read ACK for Event #1 (skipping any control ping frames)
        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                res = read_ws_frame(&mut stream) => {
                    let Some((opcode, data)) = res? else { return Ok(()) };
                    if opcode == 8 { return Ok(()); }
                    if opcode == 2
                        && let Some((seq_id, method, json)) = decode_pbbp2_ack(&data)
                        && method == 1
                    {
                        state.ws_acks.lock().unwrap().push((seq_id, method, json));
                        break;
                    }
                }
            }
        }

        // Wait until test approves pairing, then push Event #2
        while !state.release_second_msg.load(Ordering::SeqCst) {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                _ = state.release_notify.notified() => {}
            }
        }

        let ev2 = serde_json::to_vec(&json!({
            "schema": "2.0",
            "header": { "event_id": "evt_boundary_2", "event_type": "im.message.receive_v1" },
            "event": {
                "sender": { "sender_id": { "open_id": "ou_sender_1" }, "sender_type": "user" },
                "message": {
                    "message_id": "om_msg_2",
                    "chat_id": "oc_chat_1",
                    "chat_type": "p2p",
                    "message_type": "text",
                    "content": r#"{"text":"approved feishu inbound"}"#
                }
            }
        }))
        .unwrap();
        let frame2 = encode_pbbp2_event_frame(11, 449087, "om_msg_2", &ev2);
        write_ws_binary(&mut stream, &frame2).await?;

        // Read ACK for Event #2 and keep socket open until cancelled
        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                res = read_ws_frame(&mut stream) => {
                    let Some((opcode, data)) = res? else { return Ok(()) };
                    if opcode == 8 { return Ok(()); }
                    if opcode == 2
                        && let Some((seq_id, method, json)) = decode_pbbp2_ack(&data)
                        && method == 1
                    {
                        state.ws_acks.lock().unwrap().push((seq_id, method, json));
                    }
                }
            }
        }
    }

    // Read HTTP body
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while raw.len() < header_end + content_len {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let body_bytes = &raw[header_end..raw.len().min(header_end + content_len)];
    let body_json: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);

    let (status, resp_body) = if path == "/open-apis/auth/v3/tenant_access_token/internal" {
        if body_json["app_secret"] != json!(state.expected_secret) {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push("bad app_secret on token".into());
            (401, json!({ "code": 10014, "msg": "invalid app_secret" }))
        } else {
            (
                200,
                json!({
                    "code": 0,
                    "msg": "ok",
                    "tenant_access_token": "t-boundary-token",
                    "expire": 7200
                }),
            )
        }
    } else if path == "/open-apis/bot/v3/info" {
        if headers.get("authorization").map(String::as_str) != Some("Bearer t-boundary-token") {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push("bad auth on bot/info".into());
            (401, json!({ "code": 99991663, "msg": "unauthorized" }))
        } else {
            (
                200,
                json!({
                    "code": 0,
                    "bot": { "app_name": "Boundary Bot", "open_id": "ou_bot_boundary" }
                }),
            )
        }
    } else if path == "/callback/ws/endpoint" {
        if body_json["AppSecret"] != json!(state.expected_secret) {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push("bad AppSecret on ws/endpoint".into());
            (
                401,
                json!({ "code": 1000040343, "msg": "invalid credentials" }),
            )
        } else {
            (
                200,
                json!({
                    "code": 0,
                    "data": {
                        "URL": format!("ws://127.0.0.1:{}/ws?service_id=449087", state.port),
                        "ClientConfig": {
                            "PingInterval": 120,
                            "ReconnectInterval": 5,
                            "ReconnectNonce": 0,
                            "ReconnectCount": -1
                        }
                    }
                }),
            )
        }
    } else if path == "/open-apis/im/v1/messages/om_msg_1/reply" {
        state.pairing_replies.lock().unwrap().push(body_json);
        (
            200,
            json!({ "code": 0, "data": { "message_id": "om_pair_reply" } }),
        )
    } else if path.starts_with("/open-apis/im/v1/messages?receive_id_type=chat_id") {
        if headers.get("authorization").map(String::as_str) != Some("Bearer t-boundary-token") {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push("bad auth on im/messages".into());
            (401, json!({ "code": 99991663, "msg": "unauthorized" }))
        } else {
            state.sent_messages.lock().unwrap().push(body_json);
            (
                200,
                json!({ "code": 0, "data": { "message_id": "om_out_1" } }),
            )
        }
    } else {
        (404, json!({ "code": 404, "msg": "not found" }))
    };

    let body_str = serde_json::to_string(&resp_body).unwrap();
    let resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
        body_str.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

#[tokio::test]
async fn feishu_host_js_boundary_atomic_secret_ws_ack_pairing_and_outbox() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let secret_plaintext = "feishu-boundary-secret-never-in-wal";
        let (stub, stub_stop) = start_feishu_stub(secret_plaintext.to_owned()).await;
        let ChannelBoundaryHost {
            _dir,
            root,
            store: _store,
            baka_key,
            deployment,
            client,
            host_stop,
            server,
        } = ChannelBoundaryHost::start(ChannelHostSpec {
            channel: "feishu",
            contract_export: "FEISHU_CONTROL_CONTRACT",
            config_values: json!({ "allowLoopbackHttp": true }),
            grant_methods: &["testConnection", "reconcileNow", "accountProfiles"],
        })
        .await;

        // 1. Atomic channelSave with Vault secret attachment (never in request JSON!)
        let account_id = Uuid::new_v4();
        let vault_secret_json =
            serde_json::to_string(&json!({ "version": 1, "appSecret": secret_plaintext })).unwrap();
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key.to_string()],
                    "providerPackage": "maka.channel.feishu",
                    "channelKind": "feishu",
                    "enabled": true,
                    "config": {
                        "label": "Boundary Feishu",
                        "appId": "cli_boundary",
                        "domain": "custom",
                        "baseUrl": format!("http://127.0.0.1:{}", stub.port),
                        "chatScope": "p2p"
                    },
                    "credential": "replace",
                    "resetGeneration": false,
                    "resetPairings": false
                }),
                secret_attachment(&vault_secret_json),
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 1, "generation": 1 })
        );

        // 2. testConnection runs as a read-only QUERY (never writes application_operations)
        let probe = call_query(
            &client,
            "feishu",
            "testConnection",
            json!({ "accountId": account_id, "generation": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(probe["ok"], json!(true));
        assert_eq!(probe["botName"], json!("Boundary Bot"));
        assert_eq!(probe["botOpenId"], json!("ou_bot_boundary"));

        // 3. Reconcile and verify real Host-JS WebSocket binary connect -> 200 ACK -> pending pairing + guidance reply
        call_mutation(&client, "feishu", "reconcileNow", json!({}), Default::default())
            .await
            .unwrap();

        wait_until(Duration::from_secs(10), || async {
            let q = call_query(
                &client,
                "settings",
                "channelQuery",
                json!({ "channelKind": "feishu" }),
            )
            .await
            .unwrap();
            let ch = &q["channels"][0];
            ch["status"] == json!("connected")
                && ch["credentialConfigured"] == json!(true)
                && ch["pairings"].as_array().is_some_and(|p| {
                    p.iter()
                        .any(|r| r["senderId"] == json!("ou_sender_1") && r["decision"] == json!("pending"))
                })
                && !stub.pairing_replies.lock().unwrap().is_empty()
        })
        .await;

        assert!(
            stub.ws_acks
                .lock()
                .unwrap()
                .iter()
                .any(|(seq, method, body)| *seq == 10 && *method == 1 && body["code"] == json!(200)),
            "must send pbbp2 200 ACK binary frame over real Host-JS WebSocket"
        );

        // 4. Approve pairing and push Event #2 -> verify real channel_inbox admission
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": account_id,
                    "expectedRevision": 1,
                    "conversationId": "oc_chat_1",
                    "senderId": "ou_sender_1",
                    "decision": "approved"
                }),
                Default::default(),
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 2, "generation": 1 })
        );
        stub.release_second_msg.store(true, Ordering::SeqCst);
        stub.release_notify.notify_waiters();

        let config_store = ConfigurationStore::for_root(root.clone()).await.unwrap();
        wait_until(Duration::from_secs(8), || async {
            config_store
                .channel_pending_inbox(deployment, account_id, 1)
                .await
                .unwrap()
                .is_some()
        })
        .await;
        let inbox = config_store
            .channel_pending_inbox(deployment, account_id, 1)
            .await
            .unwrap()
            .expect("approved inbound in channel_inbox");
        assert_eq!(inbox.sender_id, "ou_sender_1");
        assert_eq!(inbox.text, "approved feishu inbound");
        assert_eq!(inbox.reply_target["chatId"], json!("oc_chat_1"));
        assert_eq!(inbox.reply_target["receiveIdType"], json!("chat_id"));
        assert_eq!(inbox.reply_target["messageId"], json!("om_msg_2"));

        // 5. Enqueue outbox item and verify delivery through real Feishu IM API + delivered status
        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    1,
                    "hello from maka boundary".into(),
                 Vec::new(),)
                .await
                .unwrap()
        );
        let settings_db_path = root.canonical_path().join("configuration-rust.sqlite");
        wait_until(Duration::from_secs(8), || async {
            let conn = rusqlite::Connection::open(&settings_db_path).unwrap();
            let status: Option<String> = conn
                .query_row(
                    "SELECT status FROM channel_outbox WHERE account_id = ? AND baka_outbox_sequence = 1",
                    [account_id.to_string()],
                    |r| r.get(0),
                )
                .ok();
            status.as_deref() == Some("delivered")
        })
        .await;

        {
            let sent = stub.sent_messages.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["receive_id"], json!("oc_chat_1"));
            assert_eq!(sent[0]["msg_type"], json!("text"));
            assert!(sent[0]["content"]
                .as_str()
                .unwrap()
                .contains("hello from maka boundary"));
        }
        assert!(stub.auth_errors.lock().unwrap().is_empty());

        // 6. Security assertion: ZERO plaintext appSecret in application_operations or its SQLite/WAL files!
        assert_secrets_not_leaked(&root, &[secret_plaintext], "appSecret");

        drop(config_store);
        drop(client);
        stub_stop.cancel();
        host_stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("host shutdown timed out")
            .expect("host serve task panicked")
            .expect("host serve returned error");
    })
    .await
    .expect("feishu boundary test timed out");
}
