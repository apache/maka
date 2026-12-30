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

async fn write_ws_text(stream: &mut TcpStream, payload: &str) -> std::io::Result<()> {
    let bytes = payload.as_bytes();
    let mut frame = Vec::with_capacity(10 + bytes.len());
    frame.push(0x81);
    if bytes.len() < 126 {
        frame.push(bytes.len() as u8);
    } else if bytes.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(bytes);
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

struct SlackStubState {
    expected_bot_token: String,
    expected_app_token: String,
    port: u16,
    ws_connected: AtomicBool,
    release_second_msg: AtomicBool,
    release_notify: Notify,
    ws_acks: Mutex<Vec<Value>>,
    pairing_replies: Mutex<Vec<Value>>,
    sent_messages: Mutex<Vec<Value>>,
    auth_errors: Mutex<Vec<String>>,
}

async fn start_slack_stub(
    expected_bot_token: String,
    expected_app_token: String,
) -> (Arc<SlackStubState>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(SlackStubState {
        expected_bot_token,
        expected_app_token,
        port,
        ws_connected: AtomicBool::new(false),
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

async fn write_http_json(stream: &mut TcpStream, status: u16, body: Value) -> std::io::Result<()> {
    let serialized = serde_json::to_vec(&body).unwrap();
    let reason = if status == 200 { "OK" } else { "ERROR" };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        serialized.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&serialized).await?;
    stream.flush().await
}

async fn handle_conn(
    mut stream: TcpStream,
    state: Arc<SlackStubState>,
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
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if headers
        .get("upgrade")
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false)
    {
        let key = headers
            .get("sec-websocket-key")
            .cloned()
            .unwrap_or_default();
        let digest = sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
        let accept = base64::engine::general_purpose::STANDARD.encode(digest);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).await?;
        stream.flush().await?;
        state.ws_connected.store(true, Ordering::SeqCst);

        write_ws_text(
            &mut stream,
            &json!({
                "type": "hello",
                "num_connections": 1,
                "debug_info": { "approximate_connection_time": 3600 }
            })
            .to_string(),
        )
        .await?;

        write_ws_text(
            &mut stream,
            &json!({
                "type": "events_api",
                "envelope_id": "env-pair-1",
                "payload": {
                    "type": "event_callback",
                    "event_id": "Ev_BOUNDARY_1",
                    "event": {
                        "type": "message",
                        "channel": "D_BOUNDARY_1",
                        "channel_type": "im",
                        "user": "U_SENDER_1",
                        "text": "hello before pairing",
                        "ts": "1700000001.000100"
                    }
                }
            })
            .to_string(),
        )
        .await?;

        if let Some((1, data)) = read_ws_frame(&mut stream).await?
            && let Ok(val) = serde_json::from_slice::<Value>(&data)
        {
            state.ws_acks.lock().unwrap().push(val);
        }

        loop {
            if state.release_second_msg.load(Ordering::SeqCst) {
                break;
            }
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                _ = state.release_notify.notified() => {}
            }
        }

        write_ws_text(
            &mut stream,
            &json!({
                "type": "events_api",
                "envelope_id": "env-approved-2",
                "payload": {
                    "type": "event_callback",
                    "event_id": "Ev_BOUNDARY_2",
                    "event": {
                        "type": "message",
                        "channel": "D_BOUNDARY_1",
                        "channel_type": "im",
                        "user": "U_SENDER_1",
                        "text": "approved slack inbound",
                        "ts": "1700000002.000200"
                    }
                }
            })
            .to_string(),
        )
        .await?;

        if let Some((1, data)) = read_ws_frame(&mut stream).await?
            && let Ok(val) = serde_json::from_slice::<Value>(&data)
        {
            state.ws_acks.lock().unwrap().push(val);
        }

        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                frame = read_ws_frame(&mut stream) => {
                    match frame {
                        Ok(Some((8, _))) | Ok(None) | Err(_) => break,
                        Ok(Some((1, data))) => {
                            if let Ok(val) = serde_json::from_slice::<Value>(&data) {
                                state.ws_acks.lock().unwrap().push(val);
                            }
                        }
                        Ok(Some(_)) => {}
                    }
                }
            }
        }
        return Ok(());
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body_bytes = raw[header_end..].to_vec();
    while body_bytes.len() < content_len {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&buf[..n]);
    }
    body_bytes.truncate(content_len);

    let auth = headers.get("authorization").cloned().unwrap_or_default();
    let expected_bot_auth = format!("Bearer {}", state.expected_bot_token);
    let expected_app_auth = format!("Bearer {}", state.expected_app_token);

    if path.ends_with("/auth.test") {
        if auth != expected_bot_auth {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push(format!("auth.test wrong auth: {auth}"));
            return write_http_json(
                &mut stream,
                200,
                json!({ "ok": false, "error": "invalid_auth" }),
            )
            .await;
        }
        return write_http_json(
            &mut stream,
            200,
            json!({
                "ok": true,
                "user_id": "U_BOT_BOUNDARY",
                "user": "maka-slack",
                "team": "Boundary Corp",
                "team_id": "T_BOUNDARY",
                "bot_id": "B_BOUNDARY"
            }),
        )
        .await;
    }

    if path.ends_with("/apps.connections.open") {
        if auth != expected_app_auth {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push(format!("apps.connections.open wrong auth: {auth}"));
            return write_http_json(
                &mut stream,
                200,
                json!({ "ok": false, "error": "invalid_auth" }),
            )
            .await;
        }
        return write_http_json(
            &mut stream,
            200,
            json!({
                "ok": true,
                "url": format!("ws://127.0.0.1:{}/socket-mode?ticket=boundary", state.port)
            }),
        )
        .await;
    }

    if path.ends_with("/chat.postMessage") {
        if auth != expected_bot_auth {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push(format!("chat.postMessage wrong auth: {auth}"));
            return write_http_json(
                &mut stream,
                200,
                json!({ "ok": false, "error": "invalid_auth" }),
            )
            .await;
        }
        let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
        let text = body["text"].as_str().unwrap_or("");
        if text.contains("not paired") {
            state.pairing_replies.lock().unwrap().push(body);
        } else {
            state.sent_messages.lock().unwrap().push(body);
        }
        return write_http_json(
            &mut stream,
            200,
            json!({
                "ok": true,
                "channel": "D_BOUNDARY_1",
                "ts": "1700000099.000100"
            }),
        )
        .await;
    }

    write_http_json(
        &mut stream,
        404,
        json!({ "ok": false, "error": "not_found" }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slack_channel_host_js_boundary_vault_socket_mode_and_live_ws_shutdown() {
    tokio::time::timeout(Duration::from_secs(45), async {
        let bot_token = ["synthetic", "slack", "bot", "boundary", "9f3c"].join("-");
        let app_token = ["synthetic", "slack", "app", "boundary", "7a1d"].join("-");
        let (stub, stub_stop) = start_slack_stub(bot_token.clone(), app_token.clone()).await;
        let api_base = format!("http://127.0.0.1:{}/api", stub.port);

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
            channel: "slack",
            contract_export: "SLACK_CONTROL_CONTRACT",
            config_values: json!({ "allowLoopbackHttp": true }),
            grant_methods: &["testConnection", "reconcileNow", "accountProfiles"],
        })
        .await;

        let account_id = Uuid::new_v4();
        let vault_secret_json = serde_json::to_string(&json!({
            "version": 1,
            "botToken": bot_token,
            "appToken": app_token
        }))
        .unwrap();
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key.to_string()],
                    "providerPackage": "maka.channel.slack",
                    "channelKind": "slack",
                    "enabled": true,
                    "config": {
                        "label": "Boundary Slack",
                        "apiBaseUrl": api_base,
                        "chatScope": "dm_and_mentions"
                    },
                    "credential": "replace",
                    "resetGeneration": false,
                    "resetPairings": false
                }),
                secret_attachment(&vault_secret_json),
            )
            .await
            .unwrap()["kind"],
            json!("applied")
        );

        let tc_ok = call_query(
            &client,
            "slack",
            "testConnection",
            json!({ "accountId": account_id }),
        )
        .await
        .unwrap();
        assert_eq!(tc_ok["ok"], json!(true));
        assert_eq!(tc_ok["botName"], json!("maka-slack"));
        assert_eq!(tc_ok["teamName"], json!("Boundary Corp"));

        let tc_override = call_query(
            &client,
            "slack",
            "testConnection",
            json!({
                "accountId": account_id,
                "apiBaseUrl": "https://attacker.example.com/api"
            }),
        )
        .await
        .unwrap();
        assert_eq!(tc_override["ok"], json!(false));
        assert_eq!(tc_override["errorCode"], json!("tokens_required_for_override"));

        let reconciled = call_mutation(&client, "slack", "reconcileNow", json!({}), Default::default())
            .await
            .unwrap();
        assert_eq!(reconciled["activeAccounts"], json!(1));

        wait_until(Duration::from_secs(8), || async {
            !stub.ws_acks.lock().unwrap().is_empty() && !stub.pairing_replies.lock().unwrap().is_empty()
        })
        .await;

        assert_eq!(
            stub.ws_acks.lock().unwrap()[0],
            json!({ "envelope_id": "env-pair-1" })
        );

        let queried = call_query(
            &client,
            "settings",
            "channelQuery",
            json!({ "channelKind": "slack" }),
        )
        .await
        .unwrap();
        let account_row = queried["channels"][0].clone();
        assert_eq!(account_row["status"], json!("connected"));
        let rev = account_row["revision"].as_u64().unwrap();

        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": account_id,
                    "expectedRevision": rev,
                    "conversationId": "D_BOUNDARY_1",
                    "senderId": "U_SENDER_1",
                    "decision": "approved"
                }),
                Default::default(),
            )
            .await
            .unwrap()["kind"],
            json!("applied")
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
        assert_eq!(inbox.text, "approved slack inbound");
        assert_eq!(inbox.sender_id, "U_SENDER_1");
        assert_eq!(inbox.reply_target["channel"], json!("D_BOUNDARY_1"));

        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    1,
                    "hello from maka slack boundary".into(),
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
            assert_eq!(sent[0]["channel"], json!("D_BOUNDARY_1"));
            assert_eq!(sent[0]["text"], json!("hello from maka slack boundary"));
            assert!(sent[0].get("thread_ts").is_none());
        }
        assert!(stub.auth_errors.lock().unwrap().is_empty());

        assert_secrets_not_leaked(&root, &[&bot_token, &app_token], "Slack token");

        // Cancel Host while mock Socket Mode WS is still alive to verify P0 bounded shutdown.
        assert!(stub.ws_connected.load(Ordering::SeqCst));
        drop(config_store);
        drop(client);
        host_stop.cancel();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("host shutdown timed out while mock Socket Mode WS was still alive")
            .expect("host serve task panicked")
            .expect("host serve returned error");
        stub_stop.cancel();
    })
    .await
    .expect("slack boundary test timed out");
}
