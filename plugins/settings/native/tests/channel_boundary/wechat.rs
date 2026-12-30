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
    ChannelBoundaryHost, ChannelHostSpec, assert_secrets_not_leaked,
    call_mutation_no_attachments as call_mutation, call_query, wait_until,
};
use maka_config::ConfigurationStore;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Default)]
struct StubState {
    base_url: Mutex<String>,
    active_getupdates: AtomicUsize,
    max_concurrent_getupdates: AtomicUsize,
    getupdates_cursors: Mutex<Vec<String>>,
    release_second_msg: std::sync::atomic::AtomicBool,
    sent_messages: Mutex<Vec<Value>>,
    auth_errors: Mutex<Vec<String>>,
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

async fn spawn_ilink_stub(stop: CancellationToken) -> (String, Arc<StubState>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let state = Arc::new(StubState::default());
    *state.base_url.lock().unwrap() = base_url.clone();

    let server_state = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let st = Arc::clone(&server_state);
                    tokio::spawn(async move {
                        let Some(req) = read_http_request(&mut stream).await else { return; };
                        let path = req.target.split('?').next().unwrap_or("");
                        match (req.method.as_str(), path) {
                            ("GET", "/ilink/bot/get_bot_qrcode") => {
                                let body = json!({
                                    "ret": 0,
                                    "qrcode": "qr-tok-boundary-secret",
                                    "qrcode_img_content": "https://login.weixin.qq.com/l/boundary-qr",
                                })
                                .to_string();
                                write_http_response(&mut stream, 200, "OK", &body).await;
                            }
                            ("GET", "/ilink/bot/get_qrcode_status") => {
                                let base = st.base_url.lock().unwrap().clone();
                                let body = json!({
                                    "ret": 0,
                                    "status": "confirmed",
                                    "bot_token": "bot-secret-token-boundary",
                                    "ilink_bot_id": "bot-real-42",
                                    "ilink_user_id": "wx-owner-42",
                                    "baseurl": base,
                                })
                                .to_string();
                                write_http_response(&mut stream, 200, "OK", &body).await;
                            }
                            ("POST", "/ilink/bot/getupdates") => {
                                let auth = req.headers.get("authorization").cloned().unwrap_or_default();
                                let auth_type = req.headers.get("authorizationtype").cloned().unwrap_or_default();
                                if auth != "Bearer bot-secret-token-boundary" || auth_type != "ilink_bot_token" {
                                    st.auth_errors.lock().unwrap().push(format!("{auth}|{auth_type}"));
                                }
                                let active = st.active_getupdates.fetch_add(1, Ordering::SeqCst) + 1;
                                st.max_concurrent_getupdates.fetch_max(active, Ordering::SeqCst);

                                let parsed: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
                                let cursor = parsed["get_updates_buf"].as_str().unwrap_or("").to_owned();
                                st.getupdates_cursors.lock().unwrap().push(cursor.clone());

                                // Hold slightly so any duplicate concurrent worker would overlap here.
                                tokio::time::sleep(Duration::from_millis(80)).await;
                                st.active_getupdates.fetch_sub(1, Ordering::SeqCst);

                                let resp = if cursor.is_empty() {
                                    // Batch 1 mixes a poison-pill entry with a valid user message.
                                    json!({
                                        "ret": 0,
                                        "get_updates_buf": "cur-1",
                                        "msgs": [
                                            {
                                                "message_type": 1,
                                                "message_id": "poison-missing-context",
                                                "from_user_id": "wx-sender-1",
                                                "item_list": [{ "type": 1, "text_item": { "text": "malformed" } }]
                                            },
                                            {
                                                "message_type": 1,
                                                "message_id": "msg-1",
                                                "from_user_id": "wx-sender-1",
                                                "context_token": "ctx-1",
                                                "item_list": [{ "type": 1, "text_item": { "text": "hello pairing" } }]
                                            }
                                        ]
                                    })
                                } else if cursor == "cur-1" && st.release_second_msg.load(Ordering::SeqCst) {
                                    json!({
                                        "ret": 0,
                                        "get_updates_buf": "cur-2",
                                        "msgs": [
                                            {
                                                "message_type": 1,
                                                "message_id": 7441535359615655688_u64,
                                                "from_user_id": "wx-sender-1",
                                                "context_token": "ctx-2",
                                                "item_list": [{ "type": 1, "text_item": { "text": "approved inbound" } }]
                                            }
                                        ]
                                    })
                                } else {
                                    json!({
                                        "ret": 0,
                                        "get_updates_buf": cursor,
                                        "msgs": []
                                    })
                                };
                                write_http_response(&mut stream, 200, "OK", &resp.to_string()).await;
                            }
                            ("POST", "/ilink/bot/sendmessage") => {
                                let parsed: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
                                st.sent_messages.lock().unwrap().push(parsed.clone());
                                let text = parsed["msg"]["item_list"][0]["text_item"]["text"]
                                    .as_str()
                                    .unwrap_or("");
                                if text.contains("force-terminal") {
                                    write_http_response(
                                        &mut stream,
                                        400,
                                        "Bad Request",
                                        r#"{"ret":400,"errmsg":"invalid recipient"}"#,
                                    )
                                    .await;
                                } else {
                                    write_http_response(&mut stream, 200, "OK", r#"{"ret":0}"#).await;
                                }
                            }
                            _ => {
                                write_http_response(&mut stream, 404, "Not Found", r#"{"ret":404}"#)
                                    .await;
                            }
                        }
                    });
                }
            }
        }
    });

    (base_url, state)
}

#[tokio::test]
async fn channel_wechat_real_host_js_qr_inbound_pairing_and_outbox_boundary() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let stub_stop = CancellationToken::new();
        let (stub_base_url, stub) = spawn_ilink_stub(stub_stop.clone()).await;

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
            channel: "wechat",
            contract_export: "WECHAT_CONTROL_CONTRACT",
            config_values: json!({
                "allowLoopbackHttp": true,
                "reconcileIntervalMs": 200,
                "longPollTimeoutMs": 5000,
                "sendMessageTimeoutMs": 5000,
                "outboxIdlePollMs": 50,
                "outboxBusyPollMs": 25,
                "backoffBaseMs": 50,
                "backoffMaxMs": 200
            }),
            grant_methods: &["startQrLogin", "pollQrLogin", "cancelQrLogin", "reconcileNow", "accountProfiles"],
        })
        .await;
        let account_id = Uuid::new_v4();

        // 1. Create a WeChat account with clean config (no post-confirm config mutation).
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key],
                    "providerPackage": "maka.channel.wechat",
                    "channelKind": "wechat.ilink",
                    "enabled": true,
                    "config": { "label": "Boundary WeChat" },
                    "credential": "keep"
                })
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 1, "generation": 1 })
        );

        // 2. Start & confirm QR login against the real JS Host module.
        let started = call_mutation(
            &client,
            "wechat",
            "startQrLogin",
            json!({
                "accountId": account_id,
                "generation": 1,
                "baseUrl": stub_base_url,
            }),
        )
        .await
        .unwrap();
        let login_id = started["loginId"].as_str().unwrap().to_owned();
        assert_eq!(
            started["qrContent"],
            json!("https://login.weixin.qq.com/l/boundary-qr")
        );
        assert!(!started.to_string().contains("qr-tok-boundary-secret"));

        let confirmed = call_mutation(
            &client,
            "wechat",
            "pollQrLogin",
            json!({ "loginId": login_id }),
        )
        .await
        .unwrap();
        assert_eq!(confirmed["status"], json!("confirmed"));
        assert_eq!(confirmed["generation"], json!(1));
        assert_eq!(confirmed["botId"], json!("bot-real-42"));
        assert!(!confirmed.to_string().contains("bot-secret-token-boundary"));

        // 3. Read-only accountProfiles exposes non-secret botId without mutating config/generation.
        let profiles = call_query(&client, "wechat", "accountProfiles", json!({}))
            .await
            .unwrap();
        assert_eq!(
            profiles,
            json!({ "profiles": [{ "accountId": account_id, "botId": "bot-real-42" }] })
        );

        // 4. Wait for real worker to connect, skip poison-pill entry, and record pending pairing.
        wait_until(Duration::from_secs(6), || async {
            let q = call_query(
                &client,
                "settings",
                "channelQuery",
                json!({ "channelKind": "wechat.ilink" }),
            )
            .await
            .unwrap();
            let ch = &q["channels"][0];
            ch["status"] == json!("connected")
                && ch["credentialConfigured"] == json!(true)
                && ch["generation"] == json!(1)
                && stub.getupdates_cursors.lock().unwrap().iter().any(|c| c == "cur-1")
                && ch["pairings"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|row| row["senderId"] == json!("wx-sender-1") && row["decision"] == json!("pending")))
        })
        .await;

        assert!(stub.auth_errors.lock().unwrap().is_empty());
        assert_eq!(
            stub.max_concurrent_getupdates.load(Ordering::SeqCst),
            1,
            "single generation must never spawn concurrent duplicate getupdates long-polls"
        );

        // 5. Approve sender pairing (keeps generation = 1) and release approved 64-bit integer message.
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": account_id,
                    "expectedRevision": 1,
                    "conversationId": "wx-sender-1",
                    "senderId": "wx-sender-1",
                    "decision": "approved"
                })
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 2, "generation": 1 })
        );
        stub.release_second_msg.store(true, Ordering::SeqCst);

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
        assert_eq!(inbox.sender_id, "wx-sender-1");
        assert_eq!(inbox.text, "approved inbound");

        // 6. Enqueue two outbox items: one delivered, one hitting HTTP 400 -> failed_terminal.
        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    1,
                    "deliver-ok reply".into(),
                 Vec::new(),)
                .await
                .unwrap()
        );
        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    2,
                    "force-terminal reply".into(),
                 Vec::new(),)
                .await
                .unwrap()
        );

        let settings_db_path = root.canonical_path().join("configuration-rust.sqlite");
        wait_until(Duration::from_secs(6), || async {
            let conn = rusqlite::Connection::open(&settings_db_path).unwrap();
            let mut stmt = conn
                .prepare("SELECT baka_outbox_sequence, status FROM channel_outbox WHERE account_id = ? ORDER BY baka_outbox_sequence ASC")
                .unwrap();
            let rows: Vec<(i64, String)> = stmt
                .query_map([account_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows == vec![
                (1, "delivered".to_owned()),
                (2, "failed_terminal".to_owned()),
            ]
        })
        .await;

        {
            let sent = stub.sent_messages.lock().unwrap();
            assert_eq!(sent.len(), 2);
            assert_eq!(sent[0]["msg"]["to_user_id"], json!("wx-sender-1"));
            assert_eq!(sent[0]["msg"]["context_token"], json!("ctx-2"));
            assert_eq!(
                sent[0]["msg"]["item_list"][0]["text_item"]["text"],
                json!("deliver-ok reply")
            );
            assert_eq!(
                sent[1]["msg"]["item_list"][0]["text_item"]["text"],
                json!("force-terminal reply")
            );
        }

        // Still single generation, single concurrent long-poll across the whole flow.
        assert_eq!(
            stub.max_concurrent_getupdates.load(Ordering::SeqCst),
            1,
            "getupdates concurrency must remain 1 throughout full lifecycle"
        );

        drop(config_store);
        drop(client);
        stub_stop.cancel();
        stop.cancel();
        let _ = server.await;
        drop(store);

        // Verify neither bot_token nor qrToken leaked into application_operations.
        assert_secrets_not_leaked(
            &root,
            &["bot-secret-token-boundary", "qr-tok-boundary-secret"],
            "wechat secret",
        );
    })
    .await
    .expect("channel-wechat real host-js boundary test timed out");
}
