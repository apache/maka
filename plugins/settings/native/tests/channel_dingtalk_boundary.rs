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

use base64::Engine as _;
use maka_capabilities::call::{Attachments, ReadResource, ResourceEncoding};
use maka_config::ConfigurationStore;
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::{
    application::{
        Handler, HandlerValue, NativeActivation, NativeRegistry,
        host::{Client, Configuration, Host, LifecycleMode, Options},
        transport::Reply,
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_plugin_core::{
    contract::{
        Availability, Cardinality, Contract, Export, Import, Interface, ResourceType, Transport,
        text_resource_type,
    },
    operation::{OperationOutcome, OperationResult, Receipt},
    package::{Declaration, EntryDeclaration, Implementation, Realm},
    runtime::Published,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ops::Range,
    path::Path,
    process::Command,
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

struct EmptyHandler;
impl Handler for EmptyHandler {
    fn call(
        &self,
        _: String,
        _: Value,
        _: maka_host_runtime::application::Context,
    ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
    {
        Box::pin(async { Ok(HandlerValue::Json(Value::Null)) })
    }
}

struct InlineText(String);
impl ReadResource for InlineText {
    fn encoding(&self) -> ResourceEncoding {
        ResourceEncoding::Utf8
    }
    fn resource_type(&self) -> ResourceType {
        text_resource_type()
    }
    fn bytes(&self) -> usize {
        self.0.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        self.0
            .get(range)
            .map(|s| s.as_bytes().to_vec())
            .ok_or_else(|| "invalid range".into())
    }
}

fn secret_attachment(secret: &str) -> Attachments {
    Attachments::from([(
        "secret".into(),
        Arc::new(InlineText(secret.to_owned())) as Arc<dyn ReadResource>,
    )])
}

fn bot_stub_contract() -> Contract {
    Contract {
        name: "test.BotStub".into(),
        version: 1,
        transport: Transport::Local,
        interface: Interface::Service {
            methods: BTreeMap::new(),
        },
    }
}

fn make_package(id: &str, declaration: Declaration, extra_files: Vec<(&str, &str)>) -> Package {
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "displayName": id,
        "description": "dingtalk boundary test package",
        "application": declaration,
    });
    let mut files = BTreeMap::new();
    files.insert(
        "maka.extension.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    for (name, content) in extra_files {
        files.insert(name.into(), content.as_bytes().to_vec());
    }
    Package::new(files).unwrap()
}

fn bundle_dingtalk_host_and_contract() -> (String, Contract) {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("resolve repo root");
    let script = r#"
const { createRequire } = require('node:module');
const path = require('node:path');
const repo = process.argv[1];
const depRoot = process.env.MAKA_JS_DEPS || repo;
const req = createRequire(path.join(depRoot, 'package.json'));
const esbuild = req('esbuild');
const pluginDir = path.join(repo, 'plugins', 'application', 'channel-dingtalk');

(async () => {
  const hostBuild = await esbuild.build({
    absWorkingDir: repo,
    entryPoints: [path.join(pluginDir, 'host.ts')],
    bundle: true,
    write: false,
    format: 'esm',
    platform: 'neutral',
    target: 'es2022',
    nodePaths: [path.join(depRoot, 'node_modules')],
  });
  const contractBuild = await esbuild.build({
    absWorkingDir: repo,
    entryPoints: [path.join(pluginDir, 'contract.ts')],
    bundle: true,
    write: false,
    format: 'cjs',
    platform: 'node',
    target: 'es2022',
    nodePaths: [path.join(depRoot, 'node_modules')],
  });
  const mod = { exports: {} };
  const fn = new Function('exports', 'require', 'module', contractBuild.outputFiles[0].text);
  fn(mod.exports, req, mod);
  process.stdout.write(JSON.stringify({
    hostJs: hostBuild.outputFiles[0].text,
    contract: mod.exports.DINGTALK_CONTROL_CONTRACT,
  }));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"#;
    let output = Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(repo_root)
        .output()
        .expect("run node esbuild for channel-dingtalk");
    assert!(
        output.status.success(),
        "esbuild bundle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse bundle json");
    let host_js = parsed["hostJs"].as_str().expect("hostJs").to_owned();
    let contract: Contract =
        serde_json::from_value(parsed["contract"].clone()).expect("dingtalk contract");
    (host_js, contract)
}

async fn call_query(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
) -> Result<Value, String> {
    let mut call = client
        .call(endpoint, method.into(), input, Default::default())
        .await?;
    call.start().await?;
    match call.receive().await? {
        Reply::Finished { result, cleanup } => {
            cleanup?;
            result
        }
        other => Err(format!("unexpected query reply: {other:?}")),
    }
}

async fn call_mutation(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    attachments: Attachments,
) -> Result<Value, String> {
    let mut call = client
        .call(endpoint, method.into(), input, attachments)
        .await?;
    call.start().await?;
    let reply = match call.receive().await? {
        Reply::Prepared { .. } => call.confirm(json!({})).await?,
        other => other,
    };
    match reply {
        Reply::Mutation { reply, cleanup } => {
            cleanup?;
            match reply.receipt {
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                    ..
                } => Ok(value),
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Failure { diagnostic },
                        },
                    ..
                } => Err(diagnostic),
                other => Err(format!("unexpected mutation receipt: {other:?}")),
            }
        }
        other => Err(format!("unexpected mutation reply: {other:?}")),
    }
}

async fn wait_until<F, Fut>(timeout: Duration, mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if predicate().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for DingTalk boundary condition"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn ws_accept_key(sec_key: &str) -> String {
    let mut input = sec_key.trim().as_bytes().to_vec();
    input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha1(&input))
}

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

        // 1. Send SYSTEM ping with opaque payload and assert echoed ACK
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

        // 2. Push Callback #1 (unpaired p2p sender -> triggers pairing_required + sessionWebhook guidance)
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

        // Wait until pairing is approved, then push Callback #2 (with expired webhook so OpenAPI fallback is exercised!)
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
            "msgtype": "text",
            "text": { "content": "  @MakaBot approved dingtalk group inbound  " }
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

        // Keep mock Stream WS alive until stub_stop is cancelled (so we test Host shutdown while WS is alive!)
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
        let (dingtalk_host_js, dingtalk_contract) = bundle_dingtalk_host_and_contract();

        let settings_pkg = make_package(
            "maka.settings",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_settings_native::IMPLEMENTATION.into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([
                        (
                            maka_settings_native::EXPORT.into(),
                            Export {
                                contract: maka_settings_native::contract::contract(),
                                availability: Availability::Required,
                            },
                        ),
                        (
                            maka_settings_native::CHANNEL_RUNTIME_EXPORT.into(),
                            Export {
                                contract: maka_settings_native::contract::channel_runtime_contract(),
                                availability: Availability::Required,
                            },
                        ),
                    ]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![],
        );

        let bot_pkg = make_package(
            "maka.agent",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_agent_api::IMPLEMENTATION.into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "bot".into(),
                        Export {
                            contract: bot_stub_contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![],
        );

        let dingtalk_pkg = make_package(
            "maka.channel.dingtalk",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::JavaScript {
                        module: "host.js".into(),
                        realm: Realm::Dedicated,
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "channelRuntime".into(),
                        Import {
                            contract: maka_settings_native::contract::channel_runtime_contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "dingtalk".into(),
                        Export {
                            contract: dingtalk_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &dingtalk_host_js)],
        );

        let gateway_pkg = make_package(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway.native".into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([
                        (
                            "settings".into(),
                            Import {
                                contract: maka_settings_native::contract::contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "dingtalk".into(),
                            Import {
                                contract: dingtalk_contract,
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![],
        );

        let mut native = NativeRegistry::default();
        let catalog = Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled().unwrap(),
        ));
        maka_settings_native::provide(&mut native, catalog).unwrap();
        native
            .insert(
                maka_agent_api::IMPLEMENTATION.into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "bot".into(),
                                Published {
                                    contract: bot_stub_contract(),
                                    value: Arc::new(EmptyHandler) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.gateway.native".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root.clone(), ROOT_MIGRATIONS).await.unwrap());
        let bot_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "settings": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": settings_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "bot": {
                            "key": bot_key,
                            "package": { "source": "pinned", "package": bot_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": { "values": { "bot": true } }
                        },
                        "channel-dingtalk": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": dingtalk_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": { "values": { "allowLoopbackHttp": true } },
                            "bindings": {
                                "channelRuntime": [{ "kind": "instance", "path": ["settings"], "export": "ChannelRuntime" }]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "settings": [{ "kind": "instance", "path": ["settings"], "export": "Settings" }],
                                "dingtalk": [{ "kind": "instance", "path": ["channel-dingtalk"], "export": "dingtalk" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg, bot_pkg, dingtalk_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "settings": {
                    "consumer": [gateway_key],
                    "import": "settings",
                    "grant": {
                        "methods": ["channelQuery", "channelSave", "channelRemove", "channelPair", "channelBumpGeneration"],
                        "recovery": true
                    }
                },
                "dingtalk": {
                    "consumer": [gateway_key],
                    "import": "dingtalk",
                    "grant": {
                        "methods": ["testConnection", "reconcileNow"],
                        "recovery": false
                    }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).unwrap(),
            )
            .await
            .unwrap();

        let host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            Some(maka_host_js::factory(Default::default())),
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let sock_dir = dir.path().join("sock");
        private_directory(&sock_dir).unwrap();
        let address = sock_dir.join("host.sock");
        let local = LocalListener::bind(&address).unwrap();
        let host_stop = CancellationToken::new();
        let server = tokio::spawn({
            let host_stop = host_stop.clone();
            async move { host.serve(local, None, host_stop).await }
        });

        let client = Client::connect(&address, None).await.unwrap();

        // 1. Atomic channelSave with Vault secret attachment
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
                    "installationId": [bot_key.to_string()],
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

        // 2. testConnection verifies OAuth + Stream registration as a read-only query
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

        // 3. Reconcile and verify Stream Mode ping opaque ACK, callback ACK, pending pairing, and webhook guidance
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

        // 4. Approve pairing and push group Callback #2 with @Bot prefix -> verify inbox admission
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
        assert_eq!(inbox.text, "approved dingtalk group inbound");
        assert_eq!(inbox.reply_target["chatType"], json!("group"));

        // 5. Enqueue outbox item -> expired sessionWebhook falls back cleanly to DingTalk OpenAPI groupMessages/send
        assert!(
            config_store
                .channel_outbox_enqueue(
                    deployment,
                    account_id,
                    1,
                    inbox.sequence,
                    1,
                    "hello from maka dingtalk boundary".into(),
                )
                .await
                .unwrap()
        );
        let settings_db_path = root.canonical_path().join("configuration-rust.sqlite");
        wait_until(Duration::from_secs(8), || async {
            let conn = rusqlite::Connection::open(&settings_db_path).unwrap();
            let status: Option<String> = conn
                .query_row(
                    "SELECT status FROM channel_outbox WHERE account_id = ? AND bot_outbox_sequence = 1",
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

        // 6. Security assertion: zero plaintext clientSecret in SQLite/WAL files
        let mut checked_ops_db = false;
        for entry in std::fs::read_dir(root.canonical_path()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("sqlite") {
                continue;
            }
            let conn = rusqlite::Connection::open(&path).unwrap();
            let has_ops: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='application_operations')",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if !has_ops {
                continue;
            }
            checked_ops_db = true;
            let mut stmt = conn
                .prepare("SELECT CAST(request_json AS BLOB), CAST(outcome_json AS BLOB) FROM application_operations")
                .unwrap();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let req_bytes: Vec<u8> = row.get(0).unwrap_or_default();
                let out_bytes: Option<Vec<u8>> = row.get(1).unwrap_or(None);
                assert!(
                    !req_bytes
                        .windows(secret_plaintext.len())
                        .any(|w| w == secret_plaintext.as_bytes()),
                    "plaintext clientSecret leaked into application_operations.request_json"
                );
                if let Some(ob) = out_bytes {
                    assert!(
                        !ob.windows(secret_plaintext.len())
                            .any(|w| w == secret_plaintext.as_bytes()),
                        "plaintext clientSecret leaked into application_operations.outcome_json"
                    );
                }
            }
            drop(rows);
            drop(stmt);
            drop(conn);

            for candidate in [
                path.clone(),
                Path::new(&format!("{}-wal", path.display())).to_path_buf(),
            ] {
                if candidate.exists() {
                    let raw = std::fs::read(&candidate).unwrap();
                    assert!(
                        !raw.windows(secret_plaintext.len())
                            .any(|w| w == secret_plaintext.as_bytes()),
                        "plaintext clientSecret leaked into {}",
                        candidate.display()
                    );
                }
            }
        }
        assert!(checked_ops_db, "must locate application_operations sqlite database");

        // 7. P0 shutdown invariant: cancel Host FIRST while mock Stream WS is STILL ALIVE, assert clean exit within 3s!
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
