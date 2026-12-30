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
    secret_attachment, wait_until, ws_accept_key,
};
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
    let mut header = vec![0x81u8];
    if bytes.len() < 126 {
        header.push(bytes.len() as u8);
    } else if bytes.len() <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    }
    stream.write_all(&header).await?;
    stream.write_all(bytes).await?;
    stream.flush().await
}

async fn read_ws_frame(stream: &mut TcpStream) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match stream.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let opcode = head[0] & 0x0f;
    let masked = (head[1] & 0x80) != 0;
    let len_byte = head[1] & 0x7f;
    let payload_len: usize = match len_byte {
        0..=125 => len_byte as usize,
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await?;
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await?;
            u64::from_be_bytes(ext) as usize
        }
        _ => unreachable!(),
    };
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).await?;
        Some(m)
    } else {
        None
    };
    let mut data = vec![0u8; payload_len];
    stream.read_exact(&mut data).await?;
    if let Some(m) = mask {
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok(Some((opcode, data)))
}

struct DingTalkStubState {
    port: u16,
    expected_client_id: String,
    expected_secret: String,
    expected_token: String,
    expected_ticket: String,
    ws_connected: AtomicBool,
    ws_acks: Mutex<Vec<Value>>,
    webhook_messages: Mutex<Vec<Value>>,
    openapi_messages: Mutex<Vec<Value>>,
    auth_errors: Mutex<Vec<String>>,
    release_second_msg: AtomicBool,
    release_notify: Notify,
}

async fn start_dingtalk_stub(
    expected_client_id: String,
    expected_secret: String,
    expected_token: String,
    expected_ticket: String,
) -> (Arc<DingTalkStubState>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(DingTalkStubState {
        port,
        expected_client_id,
        expected_secret,
        expected_token,
        expected_ticket,
        ws_connected: AtomicBool::new(false),
        ws_acks: Mutex::new(Vec::new()),
        webhook_messages: Mutex::new(Vec::new()),
        openapi_messages: Mutex::new(Vec::new()),
        auth_errors: Mutex::new(Vec::new()),
        release_second_msg: AtomicBool::new(false),
        release_notify: Notify::new(),
    });
    let stop = CancellationToken::new();
    let accept_stop = stop.clone();
    let accept_state = state.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = accept_stop.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let st = accept_state.clone();
                    let conn_stop = accept_stop.clone();
                    tokio::spawn(async move {
                        let _ = handle_stub_connection(stream, st, conn_stop).await;
                    });
                }
            }
        }
    });

    (state, stop)
}

async fn handle_stub_connection(
    mut stream: TcpStream,
    state: Arc<DingTalkStubState>,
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
    let (path, headers) = {
        let head_str = String::from_utf8_lossy(&raw[..header_end]);
        let mut lines = head_str.lines();
        let request_line = lines.next().unwrap_or("");
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_owned();
        let mut headers = BTreeMap::<String, String>::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        (path, headers)
    };

    if headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        if !path.contains(&format!("ticket={}", state.expected_ticket)) {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push(format!("missing/bad ticket on WS path: {path}"));
            return Ok(());
        }
        let sec_key = headers
            .get("sec-websocket-key")
            .cloned()
            .unwrap_or_default();
        let accept = ws_accept_key(&sec_key);
        let upgrade_resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(upgrade_resp.as_bytes()).await?;
        stream.flush().await?;
        state.ws_connected.store(true, Ordering::SeqCst);

        let ping_frame = json!({
            "specVersion": "1.0",
            "type": "SYSTEM",
            "headers": { "topic": "ping", "messageId": "ping-boundary-1" },
            "data": r#"{"opaque":"boundary-opaque-1"}"#
        });
        write_ws_text(&mut stream, &ping_frame.to_string()).await?;

        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                res = read_ws_frame(&mut stream) => {
                    let Some((opcode, data)) = res? else { return Ok(()) };
                    if opcode == 8 { return Ok(()); }
                    if opcode == 1
                        && let Ok(val) = serde_json::from_slice::<Value>(&data)
                    {
                        state.ws_acks.lock().unwrap().push(val);
                        break;
                    }
                }
            }
        }

        let webhook_url = format!("http://127.0.0.1:{}/session-webhook/valid", state.port);
        let msg1_data = json!({
            "msgId": "dt_msg_1",
            "conversationType": "1",
            "conversationId": "cid_boundary_1",
            "senderStaffId": "staff_boundary_1",
            "senderId": "raw_boundary_1",
            "senderNick": "Boundary User",
            "robotCode": state.expected_client_id,
            "sessionWebhook": webhook_url,
            "sessionWebhookExpiredTime": 4_102_444_800_000i64,
            "msgtype": "text",
            "text": { "content": "hello unpaired dingtalk" }
        })
        .to_string();
        let cb1 = json!({
            "specVersion": "1.0",
            "type": "CALLBACK",
            "headers": {
                "topic": "/v1.0/im/bot/messages/get",
                "messageId": "cb-boundary-1"
            },
            "data": msg1_data
        });
        write_ws_text(&mut stream, &cb1.to_string()).await?;

        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                res = read_ws_frame(&mut stream) => {
                    let Some((opcode, data)) = res? else { return Ok(()) };
                    if opcode == 8 { return Ok(()); }
                    if opcode == 1
                        && let Ok(val) = serde_json::from_slice::<Value>(&data)
                    {
                        state.ws_acks.lock().unwrap().push(val);
                        break;
                    }
                }
            }
        }

        while !state.release_second_msg.load(Ordering::SeqCst) {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                _ = state.release_notify.notified() => {}
            }
        }

        let msg2_data = json!({
            "msgId": "dt_msg_2",
            "conversationType": "2",
            "conversationId": "cid_boundary_1",
            "senderStaffId": "staff_boundary_1",
            "senderNick": "Boundary User",
            "robotCode": state.expected_client_id,
            "sessionWebhook": webhook_url,
            "sessionWebhookExpiredTime": 1_000i64,
            "isInAtList": true,
            "msgtype": "text",
            "text": { "content": "  @reviewer approved dingtalk group inbound  " }
        })
        .to_string();
        let cb2 = json!({
            "specVersion": "1.0",
            "type": "CALLBACK",
            "headers": {
                "topic": "/v1.0/im/bot/messages/get",
                "messageId": "cb-boundary-2"
            },
            "data": msg2_data
        });
        write_ws_text(&mut stream, &cb2.to_string()).await?;

        loop {
            tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                res = read_ws_frame(&mut stream) => {
                    let Some((opcode, data)) = res? else { return Ok(()) };
                    if opcode == 8 { return Ok(()); }
                    if opcode == 1
                        && let Ok(val) = serde_json::from_slice::<Value>(&data)
                    {
                        state.ws_acks.lock().unwrap().push(val);
                    }
                }
            }
        }
    }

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

    let (status, resp_body) = if path == "/v1.0/oauth2/accessToken" {
        if body_json["appKey"] != json!(state.expected_client_id)
            || body_json["appSecret"] != json!(state.expected_secret)
        {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push("bad credentials on oauth2/accessToken".into());
            (
                401,
                json!({ "code": "invalidParameter.appSecret.invalid", "message": "invalid secret" }),
            )
        } else {
            (
                200,
                json!({
                    "accessToken": state.expected_token,
                    "expireIn": 7200
                }),
            )
        }
    } else if path == "/v1.0/gateway/connections/open" {
        if body_json["clientId"] != json!(state.expected_client_id)
            || body_json["clientSecret"] != json!(state.expected_secret)
        {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push("bad credentials on gateway/connections/open".into());
            (
                401,
                json!({ "code": "InvalidClientIdOrSecret", "message": "invalid credentials" }),
            )
        } else {
            (
                200,
                json!({
                    "endpoint": format!("ws://127.0.0.1:{}/stream", state.port),
                    "ticket": state.expected_ticket
                }),
            )
        }
    } else if path == "/session-webhook/valid" {
        state.webhook_messages.lock().unwrap().push(body_json);
        (200, json!({ "errcode": 0, "errmsg": "ok" }))
    } else if path == "/v1.0/robot/groupMessages/send"
        || path == "/v1.0/robot/oToMessages/batchSend"
    {
        if headers
            .get("x-acs-dingtalk-access-token")
            .map(String::as_str)
            != Some(state.expected_token.as_str())
        {
            state
                .auth_errors
                .lock()
                .unwrap()
                .push(format!("bad access token on {path}"));
            (
                401,
                json!({ "code": "InvalidAuthentication", "message": "unauthorized" }),
            )
        } else {
            state.openapi_messages.lock().unwrap().push(json!({
                "path": path,
                "body": body_json
            }));
            (200, json!({ "processQueryKey": "dt_query_1" }))
        }
    } else {
        (404, json!({ "code": "NotFound", "message": "not found" }))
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
async fn dingtalk_host_js_boundary_vault_stream_pairing_outbox_and_bounded_shutdown() {
    tokio::time::timeout(Duration::from_secs(30), async {
        // Runtime-assembled synthetic test fixtures (avoid static secret scanner false positives).
        let client_id = ["ding", "boundary", "client", "01"].join("_");
        let secret_plaintext = ["dingtalk", "boundary", "vault", "never", "in", "wal"].join("-");
        let access_token = ["dt", "boundary", "token", "9001"].join("_");
        let stream_ticket = ["dt", "boundary", "ticket", "7007"].join("_");

        let (stub, stub_stop) = start_dingtalk_stub(
            client_id.clone(),
            secret_plaintext.clone(),
            access_token,
            stream_ticket,
        )
        .await;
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
            channel: "dingtalk",
            contract_export: "DINGTALK_CONTROL_CONTRACT",
            config_values: json!({ "allowLoopbackHttp": true }),
            grant_methods: &["testConnection", "reconcileNow"],
        })
        .await;

        let account_id = Uuid::new_v4();
        let vault_secret_json =
            serde_json::to_string(&json!({ "clientSecret": secret_plaintext })).unwrap();
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key.to_string()],
                    "providerPackage": "maka.channel.dingtalk",
                    "channelKind": "dingtalk",
                    "enabled": true,
                    "config": {
                        "label": "Boundary DingTalk",
                        "clientId": client_id,
                        "apiBaseUrl": format!("http://127.0.0.1:{}", stub.port),
                        "chatScope": "p2p_and_group_mentions"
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

        let probe = call_query(
            &client,
            "dingtalk",
            "testConnection",
            json!({ "accountId": account_id, "generation": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(probe["ok"], json!(true), "probe failed: {probe:?}");
        assert_eq!(probe["streamReady"], json!(true));

        call_mutation(&client, "dingtalk", "reconcileNow", json!({}), Default::default())
            .await
            .unwrap();

        wait_until(Duration::from_secs(10), || async {
            let q = call_query(
                &client,
                "settings",
                "channelQuery",
                json!({ "channelKind": "dingtalk" }),
            )
            .await
            .unwrap();
            let ch = &q["channels"][0];
            ch["status"] == json!("connected")
                && ch["credentialConfigured"] == json!(true)
                && ch["pairings"].as_array().is_some_and(|p| {
                    p.iter().any(|r| {
                        r["senderId"] == json!("staff_boundary_1")
                            && r["decision"] == json!("pending")
                    })
                })
                && !stub.webhook_messages.lock().unwrap().is_empty()
        })
        .await;

        {
            let acks = stub.ws_acks.lock().unwrap();
            assert!(
                acks.iter().any(|a| {
                    a["code"] == json!(200)
                        && a["headers"]["messageId"] == json!("ping-boundary-1")
                        && a["data"] == json!(r#"{"opaque":"boundary-opaque-1"}"#)
                }),
                "must echo ping opaque payload verbatim in Stream ACK"
            );
            assert!(
                acks.iter().any(|a| {
                    a["code"] == json!(200)
                        && a["headers"]["messageId"] == json!("cb-boundary-1")
                }),
                "must send 200 callback ACK over Stream WebSocket"
            );
        }

        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": account_id,
                    "expectedRevision": 1,
                    "conversationId": "cid_boundary_1",
                    "senderId": "staff_boundary_1",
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
        assert_eq!(inbox.sender_id, "staff_boundary_1");
        assert_eq!(inbox.text, "@reviewer approved dingtalk group inbound");
        assert_eq!(inbox.reply_target["chatType"], json!("group"));

        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    1,
                    "hello from maka dingtalk boundary".into(),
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
            let sent = stub.openapi_messages.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["path"], json!("/v1.0/robot/groupMessages/send"));
            assert_eq!(sent[0]["body"]["openConversationId"], json!("cid_boundary_1"));
            assert_eq!(sent[0]["body"]["msgKey"], json!("sampleText"));
            assert!(
                sent[0]["body"]["msgParam"]
                    .as_str()
                    .unwrap()
                    .contains("hello from maka dingtalk boundary")
            );
        }
        assert!(stub.auth_errors.lock().unwrap().is_empty());

        assert_secrets_not_leaked(&root, &[&secret_plaintext], "clientSecret");

        assert!(stub.ws_connected.load(Ordering::SeqCst));
        drop(config_store);
        drop(client);
        host_stop.cancel();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("host shutdown timed out while Stream WS was still alive")
            .expect("host serve task panicked")
            .expect("host serve returned error");
        stub_stop.cancel();
    })
    .await
    .expect("dingtalk boundary test timed out");
}
