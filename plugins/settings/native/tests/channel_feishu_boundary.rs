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
        "description": "feishu boundary test package",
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

fn bundle_feishu_host_and_contract() -> (String, Contract) {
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
const pluginDir = path.join(repo, 'plugins', 'application', 'channel-feishu');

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
    contract: mod.exports.FEISHU_CONTROL_CONTRACT,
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
        .expect("run node esbuild for channel-feishu");
    assert!(
        output.status.success(),
        "esbuild bundle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse bundle json");
    let host_js = parsed["hostJs"].as_str().expect("hostJs").to_owned();
    let contract: Contract =
        serde_json::from_value(parsed["contract"].clone()).expect("feishu contract");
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
            "timed out waiting for Feishu boundary condition"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// --- Minimal SHA-1 (RFC 3174) for RFC 6455 Sec-WebSocket-Accept ---
fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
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
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

// --- Minimal pbbp2 Protobuf encoder/decoder for boundary test ---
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
    push_varint(&mut buf, (1 << 3) | 0);
    push_varint(&mut buf, seq_id);
    push_varint(&mut buf, (2 << 3) | 0);
    push_varint(&mut buf, seq_id + 100);
    push_varint(&mut buf, (3 << 3) | 0);
    push_varint(&mut buf, service);
    push_varint(&mut buf, (4 << 3) | 0);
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
                    if opcode == 2 {
                        if let Some((seq_id, method, json)) = decode_pbbp2_ack(&data) {
                            if method == 1 {
                                state.ws_acks.lock().unwrap().push((seq_id, method, json));
                                break;
                            }
                        }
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
                    if opcode == 2 {
                        if let Some((seq_id, method, json)) = decode_pbbp2_ack(&data) {
                            if method == 1 {
                                state.ws_acks.lock().unwrap().push((seq_id, method, json));
                            }
                        }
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
        let (feishu_host_js, feishu_contract) = bundle_feishu_host_and_contract();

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

        let feishu_pkg = make_package(
            "maka.channel.feishu",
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
                        "feishu".into(),
                        Export {
                            contract: feishu_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &feishu_host_js)],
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
                            "feishu".into(),
                            Import {
                                contract: feishu_contract,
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
                        "channel-feishu": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": feishu_pkg.application_ref() },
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
                                "feishu": [{ "kind": "instance", "path": ["channel-feishu"], "export": "feishu" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg, bot_pkg, feishu_pkg, gateway_pkg],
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
                "feishu": {
                    "consumer": [gateway_key],
                    "import": "feishu",
                    "grant": {
                        "methods": ["testConnection", "reconcileNow", "accountProfiles"],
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
                    "installationId": [bot_key.to_string()],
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
                    "SELECT status FROM channel_outbox WHERE account_id = ? AND bot_outbox_sequence = 1",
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
                    "plaintext appSecret leaked into application_operations.request_json"
                );
                if let Some(ob) = out_bytes {
                    assert!(
                        !ob.windows(secret_plaintext.len())
                            .any(|w| w == secret_plaintext.as_bytes()),
                        "plaintext appSecret leaked into application_operations.outcome_json"
                    );
                }
            }
            drop(rows);
            drop(stmt);
            drop(conn);

            for candidate in [path.clone(), Path::new(&format!("{}-wal", path.display())).to_path_buf()] {
                if candidate.exists() {
                    let raw = std::fs::read(&candidate).unwrap();
                    assert!(
                        !raw.windows(secret_plaintext.len())
                            .any(|w| w == secret_plaintext.as_bytes()),
                        "plaintext appSecret leaked into {}",
                        candidate.display()
                    );
                }
            }
        }
        assert!(checked_ops_db, "must locate and inspect application_operations sqlite database");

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
