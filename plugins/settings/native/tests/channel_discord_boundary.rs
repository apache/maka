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

struct TextSecret(String);
impl ReadResource for TextSecret {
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
            .ok_or_else(|| "out of bounds".into())
    }
}

fn secret_attachments(secret: &str) -> Attachments {
    Attachments::from([(
        "secret".into(),
        Arc::new(TextSecret(secret.to_owned())) as Arc<dyn ReadResource>,
    )])
}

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
        "description": "discord boundary test package",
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

fn bundle_discord_host_and_contract() -> (String, Contract) {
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
const pluginDir = path.join(repo, 'plugins', 'application', 'channel-discord');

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
    contract: mod.exports.DISCORD_CONTROL_CONTRACT,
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
        .expect("bundle channel-discord host.ts via node + esbuild");
    assert!(
        output.status.success(),
        "failed to bundle channel-discord: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse bundle json");
    let host_js = parsed["hostJs"].as_str().unwrap().to_owned();
    let contract: Contract = serde_json::from_value(parsed["contract"].clone()).unwrap();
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

/// Minimal RFC 3174 SHA-1 for RFC 6455 Sec-WebSocket-Accept without adding Cargo dependencies.
fn sha1_digest(input: &[u8]) -> [u8; 20] {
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
        for (i, &word) in w.iter().enumerate() {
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
                .wrapping_add(word);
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

fn ws_accept_key(client_key: &str) -> String {
    let combined = format!("{client_key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha1_digest(combined.as_bytes()))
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

async fn wait_until<F, Fut>(timeout: Duration, mut pred: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if pred().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for boundary condition"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn file_contains_bytes(path: &Path, needle: &[u8]) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn channel_discord_real_host_js_boundary_roundtrip_and_zero_secret_leak() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (discord_host_js, discord_contract) = bundle_discord_host_and_contract();

        let stub_stop = CancellationToken::new();
        let (api_base, stub) = spawn_discord_stub(stub_stop.clone()).await;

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

        let settings_pkg = make_package(
            "maka.agent.settings",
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
            "test.bot",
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

        let discord_pkg = make_package(
            "maka.channel.discord",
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
                        "discord".into(),
                        Export {
                            contract: discord_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &discord_host_js)],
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
                            "discord".into(),
                            Import {
                                contract: discord_contract,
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

        let deployment = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let bot_key = Uuid::new_v4();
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
                        "channel-discord": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": discord_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "allowLoopbackHttp": true,
                                    "reconcileIntervalMs": 150,
                                    "restTimeoutMs": 5000,
                                    "outboxIdlePollMs": 50,
                                    "outboxBusyPollMs": 25,
                                    "backoffBaseMs": 50,
                                    "backoffMaxMs": 200
                                }
                            },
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
                                "discord": [{ "kind": "instance", "path": ["channel-discord"], "export": "discord" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg, bot_pkg, discord_pkg, gateway_pkg],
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
                "discord": {
                    "consumer": [gateway_key],
                    "import": "discord",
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
        let stop = CancellationToken::new();
        let server = tokio::spawn({
            let stop = stop.clone();
            async move { host.serve(local, None, stop).await }
        });

        let client = Client::connect(&address, None).await.unwrap();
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
                    "installationId": [bot_key],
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
                    "SELECT status FROM channel_outbox WHERE account_id = ? AND bot_outbox_sequence = 1",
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
        let event_db_path = dir
            .path()
            .join("root")
            .join(maka_event_log::root::ROOT_DATABASE);
        let conn = rusqlite::Connection::open(&event_db_path).unwrap();
        let leaked_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM application_operations
                 WHERE COALESCE(request_json, '') LIKE ?1
                    OR COALESCE(outcome_json, '') LIKE ?1",
                [format!("%{}%", discord_bot_secret())],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            leaked_rows, 0,
            "plaintext botToken leaked into application_operations"
        );
        drop(conn);

        let secret = discord_bot_secret();
        let needle = secret.as_bytes();
        assert!(
            !file_contains_bytes(&event_db_path, needle),
            "plaintext botToken leaked into root SQLite file"
        );
        let wal_path = event_db_path.with_file_name(format!(
            "{}-wal",
            event_db_path.file_name().unwrap().to_string_lossy()
        ));
        assert!(
            !file_contains_bytes(&wal_path, needle),
            "plaintext botToken leaked into root SQLite -wal file"
        );
    })
    .await
    .expect("channel-discord real host-js boundary test timed out");
}
