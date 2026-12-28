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
    secret_attachment as secret_attachments, wait_until, ws_accept_key,
};
use maka_capabilities::call::Attachments;
use maka_config::ConfigurationStore;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn discord_bot_secret() -> String {
    [
        "MTAxMjM0NTY3ODkwMTIzNDU2Nw",
        "GhIjKl",
        "boundary_secret_token_987654",
    ]
    .join(".")
}

async fn ws_send_text(stream: &mut TcpStream, payload: &str) -> std::io::Result<()> {
    let bytes = payload.as_bytes();
    let mut frame = Vec::with_capacity(bytes.len() + 10);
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
    stream.write_all(&frame).await
}

async fn ws_read_text(stream: &mut TcpStream) -> Option<String> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await.ok()?;
    let opcode = head[0] & 0x0f;
    let masked = (head[1] & 0x80) != 0;
    let mut len = (head[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await.ok()?;
        len = u64::from_be_bytes(ext) as usize;
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).await.ok()?;
    }
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data).await.ok()?;
    if masked {
        for (i, byte) in data.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
    }
    if opcode == 0x8 {
        return None;
    }
    String::from_utf8(data).ok()
}

#[derive(Default)]
struct DiscordStubState {
    ws_url: Mutex<String>,
    identify_payloads: Mutex<Vec<Value>>,
    release_approved_msg: AtomicBool,
    sent_messages: Mutex<Vec<Value>>,
    rate_limit_hits: AtomicUsize,
}

struct ParsedHttpRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<ParsedHttpRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 128 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..header_end + content_length]).into_owned();
    Some(ParsedHttpRequest {
        method,
        target,
        headers,
        body,
    })
}

async fn write_http_response(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn spawn_discord_stub(stop: CancellationToken) -> (String, Arc<DiscordStubState>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api_base = format!("http://127.0.0.1:{port}/api/v10");
    let state = Arc::new(DiscordStubState::default());
    *state.ws_url.lock().unwrap() = format!("ws://127.0.0.1:{port}/gw");

    let server_state = Arc::clone(&state);
    tokio::spawn(async move {
        let expected_auth = format!("Bot {}", discord_bot_secret());
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let st = Arc::clone(&server_state);
                    let expected = expected_auth.clone();
                    let conn_stop = stop.clone();
                    tokio::spawn(async move {
                        let Some(req) = read_http_request(&mut stream).await else { return; };
                        let path = req.target.split('?').next().unwrap_or("");

                        if req.method == "GET" && path == "/gw" {
                            let Some(ws_key) = req.headers.get("sec-websocket-key") else {
                                write_http_response(&mut stream, 400, "Bad Request", "{}").await;
                                return;
                            };
                            let accept = ws_accept_key(ws_key);
                            let upgrade = format!(
                                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                            );
                            if stream.write_all(upgrade.as_bytes()).await.is_err() {
                                return;
                            }
                            let hello = json!({
                                "op": 10,
                                "d": { "heartbeat_interval": 60_000 },
                                "s": null,
                                "t": null
                            });
                            if ws_send_text(&mut stream, &hello.to_string()).await.is_err() {
                                return;
                            }
                            let Some(identify_raw) = ws_read_text(&mut stream).await else { return; };
                            if let Ok(identify) = serde_json::from_str::<Value>(&identify_raw) {
                                st.identify_payloads.lock().unwrap().push(identify);
                            }
                            let ready = json!({
                                "op": 0,
                                "s": 1,
                                "t": "READY",
                                "d": {
                                    "user": { "id": "bot-888", "username": "BoundaryDiscordBot" },
                                    "session_id": "sess-boundary-1",
                                    "resume_gateway_url": st.ws_url.lock().unwrap().clone(),
                                }
                            });
                            if ws_send_text(&mut stream, &ready.to_string()).await.is_err() {
                                return;
                            }
                            let msg1 = json!({
                                "op": 0,
                                "s": 2,
                                "t": "MESSAGE_CREATE",
                                "d": {
                                    "id": "dc-msg-1",
                                    "channel_id": "dm-channel-1",
                                    "content": "hello before pairing",
                                    "author": { "id": "dc-user-1", "bot": false }
                                }
                            });
                            let _ = ws_send_text(&mut stream, &msg1.to_string()).await;

                            let mut sent_second = false;
                            loop {
                                tokio::select! {
                                    _ = conn_stop.cancelled() => break,
                                    _ = tokio::time::sleep(Duration::from_millis(20)) => {
                                        if !sent_second && st.release_approved_msg.load(Ordering::SeqCst) {
                                            sent_second = true;
                                            let msg2 = json!({
                                                "op": 0,
                                                "s": 3,
                                                "t": "MESSAGE_CREATE",
                                                "d": {
                                                    "id": "dc-msg-2",
                                                    "channel_id": "dm-channel-1",
                                                    "content": "approved discord dm",
                                                    "author": { "id": "dc-user-1", "bot": false }
                                                }
                                            });
                                            let _ = ws_send_text(&mut stream, &msg2.to_string()).await;
                                        }
                                    }
                                }
                            }
                            return;
                        }

                        if req.headers.get("authorization").map(String::as_str) != Some(expected.as_str()) {
                            write_http_response(&mut stream, 401, "Unauthorized", r#"{"message":"401: Unauthorized"}"#).await;
                            return;
                        }

                        match (req.method.as_str(), path) {
                            ("GET", "/api/v10/users/@me") => {
                                let body = json!({
                                    "id": "bot-888",
                                    "username": "BoundaryDiscordBot",
                                    "global_name": "Boundary Bot",
                                    "discriminator": "0"
                                })
                                .to_string();
                                write_http_response(&mut stream, 200, "OK", &body).await;
                            }
                            ("GET", "/api/v10/gateway/bot") => {
                                let url = st.ws_url.lock().unwrap().clone();
                                let body = json!({ "url": url }).to_string();
                                write_http_response(&mut stream, 200, "OK", &body).await;
                            }
                            ("POST", "/api/v10/channels/dm-channel-1/messages") => {
                                let parsed: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
                                if parsed["content"].as_str() == Some("discord outbox reply")
                                    && st
                                        .rate_limit_hits
                                        .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                                        .is_ok()
                                {
                                    write_http_response(
                                        &mut stream,
                                        429,
                                        "Too Many Requests",
                                        r#"{"retry_after":0.02}"#,
                                    )
                                    .await;
                                    return;
                                }
                                st.sent_messages.lock().unwrap().push(parsed);
                                write_http_response(&mut stream, 200, "OK", r#"{"id":"sent-1"}"#).await;
                            }
                            _ => {
                                write_http_response(&mut stream, 404, "Not Found", "{}").await;
                            }
                        }
                    });
                }
            }
        }
    });
    (api_base, state)
}

#[tokio::test]
async fn channel_discord_real_host_js_boundary_roundtrip_and_zero_secret_leak() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let stub_stop = CancellationToken::new();
        let (api_base, stub) = spawn_discord_stub(stub_stop.clone()).await;

        let ChannelBoundaryHost {
            _dir,
            root,
            store,
            baka_key,
            deployment,
            client,
            host_stop: stop,
            server,
        } = ChannelBoundaryHost::start(ChannelHostSpec {
            channel: "discord",
            contract_export: "DISCORD_CONTROL_CONTRACT",
            config_values: json!({
                "allowLoopbackHttp": true,
                "reconcileIntervalMs": 150,
                "restTimeoutMs": 5000,
                "outboxIdlePollMs": 50,
                "outboxBusyPollMs": 25,
                "backoffBaseMs": 50,
                "backoffMaxMs": 200
            }),
            grant_methods: &["testConnection", "reconcileNow", "accountProfiles"],
        })
        .await;
        let account_id = Uuid::new_v4();

        // 1. Atomically save Discord config + Bot Token via secret attachment (never in JSON input).
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key],
                    "providerPackage": "maka.channel.discord",
                    "channelKind": "discord",
                    "enabled": true,
                    "config": {
                        "label": "Boundary Discord",
                        "apiBaseUrl": api_base,
                        "chatScope": "dm"
                    },
                    "credential": "replace"
                }),
                secret_attachments(&discord_bot_secret()),
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 1, "generation": 1 })
        );

        let _ = call_mutation(&client, "discord", "reconcileNow", json!({}), Attachments::new())
            .await
            .unwrap();

        wait_until(Duration::from_secs(8), || async {
            let snap = call_query(
                &client,
                "settings",
                "channelQuery",
                json!({ "channelKind": "discord" }),
            )
            .await
            .unwrap();
            let ch = &snap["channels"][0];
            ch["status"] == json!("connected")
                && ch["pairings"].as_array().is_some_and(|p| p.len() == 1)
        })
        .await;

        {
            let identifies = stub.identify_payloads.lock().unwrap();
            assert_eq!(identifies.len(), 1);
            assert_eq!(identifies[0]["op"], json!(2));
            assert_eq!(identifies[0]["d"]["token"], json!(discord_bot_secret()));
            assert_eq!(identifies[0]["d"]["intents"], json!(1 << 12));
        }

        let test_ok = call_query(
            &client,
            "discord",
            "testConnection",
            json!({ "accountId": account_id, "generation": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(test_ok["ok"], json!(true));
        assert_eq!(test_ok["username"], json!("BoundaryDiscordBot"));

        let test_blocked = call_query(
            &client,
            "discord",
            "testConnection",
            json!({
                "accountId": account_id,
                "generation": 1,
                "apiBaseUrl": "https://attacker.example.com/api/v10"
            }),
        )
        .await
        .unwrap();
        assert_eq!(test_blocked["ok"], json!(false));
        assert_eq!(
            test_blocked["errorCode"],
            json!("endpoint_changed_requires_token")
        );

        wait_until(Duration::from_secs(6), || async {
            !stub.sent_messages.lock().unwrap().is_empty()
        })
        .await;

        // 2. Approve pairing and release MESSAGE_CREATE #2 -> admitted to real channel_inbox.
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": account_id,
                    "expectedRevision": 1,
                    "conversationId": "dm-channel-1",
                    "senderId": "dc-user-1",
                    "decision": "approved"
                }),
                Attachments::new(),
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 2, "generation": 1 })
        );
        stub.release_approved_msg.store(true, Ordering::SeqCst);

        let config_store = ConfigurationStore::for_root(root.clone()).await.unwrap();
        wait_until(Duration::from_secs(6), || async {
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
            .expect("approved inbound message in real channel_inbox");
        assert_eq!(inbox.sender_id, "dc-user-1");
        assert_eq!(inbox.text, "approved discord dm");

        // 3. Enqueue outbox reply -> triggers one HTTP 429 retry_after -> delivered!
        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    1,
                    "discord outbox reply".into(),
                 Vec::new(),)
                .await
                .unwrap()
        );

        let settings_db_path = root.canonical_path().join("configuration-rust.sqlite");
        wait_until(Duration::from_secs(6), || async {
            let conn = rusqlite::Connection::open(&settings_db_path).unwrap();
            let status: String = conn
                .query_row(
                    "SELECT status FROM channel_outbox WHERE account_id = ? AND baka_outbox_sequence = 1",
                    [account_id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            status == "delivered"
        })
        .await;

        assert_eq!(stub.rate_limit_hits.load(Ordering::SeqCst), 1);
        {
            let sent = stub.sent_messages.lock().unwrap();
            assert!(
                sent.iter()
                    .any(|m| m["content"].as_str() == Some("discord outbox reply")),
                "expected delivered outbox message in stub: {sent:?}"
            );
        }

        drop(config_store);
        drop(client);
        // Cancel the host while the mock Gateway WS is still open to verify close() never hits Host-JS's 5s timeout.
        stop.cancel();
        let serve_res = tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("host shutdown timed out while Gateway WS was still open")
            .unwrap();
        assert!(
            serve_res.is_ok(),
            "host shutdown returned close() hook error: {serve_res:?}"
        );
        stub_stop.cancel();
        drop(store);

        // 4. Security assertion: 0 occurrences of plaintext Bot Token in application_operations AND raw DB/WAL bytes.
        let secret = discord_bot_secret();
        assert_secrets_not_leaked(&root, &[secret.as_str()], "botToken");
    })
    .await
    .expect("channel-discord real host-js boundary test timed out");
}
