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
        "description": "slack boundary test package",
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

fn bundle_slack_host_and_contract() -> (String, Contract) {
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
const pluginDir = path.join(repo, 'plugins', 'application', 'channel-slack');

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
    contract: mod.exports.SLACK_CONTROL_CONTRACT,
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
        .expect("run node esbuild for channel-slack");
    assert!(
        output.status.success(),
        "esbuild bundle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse bundle json");
    let host_js = parsed["hostJs"].as_str().expect("hostJs").to_owned();
    let contract: Contract =
        serde_json::from_value(parsed["contract"].clone()).expect("slack contract");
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
            "timed out waiting for Slack boundary condition"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// Minimal SHA-1 (RFC 3174) for RFC 6455 Sec-WebSocket-Accept handshake.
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
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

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

        let (slack_host_js, slack_contract) = bundle_slack_host_and_contract();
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
                            "Settings".into(),
                            Export {
                                contract: maka_settings_native::contract::contract(),
                                availability: Availability::Required,
                            },
                        ),
                        (
                            "ChannelRuntime".into(),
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

        let slack_pkg = make_package(
            "maka.channel.slack",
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
                        "slack".into(),
                        Export {
                            contract: slack_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &slack_host_js)],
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
                            "slack".into(),
                            Import {
                                contract: slack_contract,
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
                        "channel-slack": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": slack_pkg.application_ref() },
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
                                "slack": [{ "kind": "instance", "path": ["channel-slack"], "export": "slack" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg, bot_pkg, slack_pkg, gateway_pkg],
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
                "slack": {
                    "consumer": [gateway_key],
                    "import": "slack",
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
                    "installationId": [bot_key.to_string()],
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
            assert_eq!(sent[0]["channel"], json!("D_BOUNDARY_1"));
            assert_eq!(sent[0]["text"], json!("hello from maka slack boundary"));
            assert!(sent[0].get("thread_ts").is_none());
        }
        assert!(stub.auth_errors.lock().unwrap().is_empty());

        let mut checked_ops_db = false;
        let mut checked_config_db = false;
        for entry in std::fs::read_dir(root.canonical_path()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("sqlite") {
                continue;
            }
            let is_config_db =
                path.file_name().and_then(|s| s.to_str()) == Some("configuration-rust.sqlite");
            let conn = rusqlite::Connection::open(&path).unwrap();
            if is_config_db {
                // configuration-rust.sqlite owns the Vault plugin_credentials table; assert zero
                // plaintext tokens leak into any non-Vault channel table.
                checked_config_db = true;
                for (table, sql) in [
                    (
                        "channel_accounts",
                        "SELECT CAST(config AS BLOB), CAST(status_detail AS BLOB) FROM channel_accounts",
                    ),
                    (
                        "channel_inbox",
                        "SELECT CAST(text AS BLOB), CAST(reply_target AS BLOB) FROM channel_inbox",
                    ),
                    (
                        "channel_outbox",
                        "SELECT CAST(text AS BLOB), CAST(reply_target AS BLOB) FROM channel_outbox",
                    ),
                    (
                        "channel_outbox.last_error",
                        "SELECT CAST(last_error AS BLOB), CAST(conversation_id AS BLOB) FROM channel_outbox",
                    ),
                    (
                        "channel_pairings",
                        "SELECT CAST(conversation_id AS BLOB), CAST(sender_id AS BLOB) FROM channel_pairings",
                    ),
                ] {
                    let mut stmt = conn.prepare(sql).unwrap();
                    let mut rows = stmt.query([]).unwrap();
                    while let Some(row) = rows.next().unwrap() {
                        let c0: Option<Vec<u8>> = row.get(0).unwrap_or(None);
                        let c1: Option<Vec<u8>> = row.get(1).unwrap_or(None);
                        for col in [c0, c1].into_iter().flatten() {
                            for secret in [&bot_token, &app_token] {
                                assert!(
                                    !col.windows(secret.len()).any(|w| w == secret.as_bytes()),
                                    "plaintext Slack token leaked into configuration-rust.sqlite:{table}"
                                );
                            }
                        }
                    }
                }
                drop(conn);
                continue;
            }

            let has_ops: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='application_operations')",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if has_ops {
                checked_ops_db = true;
                let mut stmt = conn
                    .prepare("SELECT CAST(request_json AS BLOB), CAST(outcome_json AS BLOB) FROM application_operations")
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let req_bytes: Vec<u8> = row.get(0).unwrap_or_default();
                    let out_bytes: Option<Vec<u8>> = row.get(1).unwrap_or(None);
                    for secret in [&bot_token, &app_token] {
                        assert!(
                            !req_bytes
                                .windows(secret.len())
                                .any(|w| w == secret.as_bytes()),
                            "plaintext Slack token leaked into application_operations.request_json"
                        );
                        if let Some(ref ob) = out_bytes {
                            assert!(
                                !ob.windows(secret.len()).any(|w| w == secret.as_bytes()),
                                "plaintext Slack token leaked into application_operations.outcome_json"
                            );
                        }
                    }
                }
                drop(rows);
                drop(stmt);
            }
            drop(conn);

            for candidate in [
                path.clone(),
                Path::new(&format!("{}-wal", path.display())).to_path_buf(),
            ] {
                if candidate.exists() {
                    let raw = std::fs::read(&candidate).unwrap();
                    for secret in [&bot_token, &app_token] {
                        assert!(
                            !raw.windows(secret.len()).any(|w| w == secret.as_bytes()),
                            "plaintext Slack token leaked into {}",
                            candidate.display()
                        );
                    }
                }
            }
        }
        assert!(
            checked_ops_db,
            "must locate and inspect application_operations sqlite database"
        );
        assert!(
            checked_config_db,
            "must locate and inspect configuration-rust.sqlite non-Vault channel tables"
        );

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
