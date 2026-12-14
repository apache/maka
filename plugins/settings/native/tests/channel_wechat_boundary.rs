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
    contract::{Availability, Cardinality, Contract, Export, Import, Interface, Transport},
    operation::{OperationOutcome, OperationResult, Receipt},
    package::{Declaration, EntryDeclaration, Implementation, Realm},
    runtime::Published,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    process::Command,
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
        "description": "wechat boundary test package",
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

fn bundle_wechat_host_and_contract() -> (String, Contract) {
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
const pluginDir = path.join(repo, 'plugins', 'application', 'channel-wechat');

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
    contract: mod.exports.WECHAT_CONTROL_CONTRACT,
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
        .expect("bundle channel-wechat host.ts via node + esbuild");
    assert!(
        output.status.success(),
        "failed to bundle channel-wechat: {}",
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
) -> Result<Value, String> {
    let mut call = client
        .call(endpoint, method.into(), input, Default::default())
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

async fn wait_until<F, Fut>(timeout: Duration, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for boundary condition"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[tokio::test]
async fn channel_wechat_real_host_js_qr_inbound_pairing_and_outbox_boundary() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (wechat_host_js, wechat_contract) = bundle_wechat_host_and_contract();
        let stub_stop = CancellationToken::new();
        let (stub_base_url, stub) = spawn_ilink_stub(stub_stop.clone()).await;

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

        let wechat_pkg = make_package(
            "maka.channel.wechat",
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
                        "wechat".into(),
                        Export {
                            contract: wechat_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &wechat_host_js)],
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
                            "wechat".into(),
                            Import {
                                contract: wechat_contract,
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
                        "channel-wechat": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": wechat_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "allowLoopbackHttp": true,
                                    "reconcileIntervalMs": 200,
                                    "longPollTimeoutMs": 5000,
                                    "sendMessageTimeoutMs": 5000,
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
                                "wechat": [{ "kind": "instance", "path": ["channel-wechat"], "export": "wechat" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg, bot_pkg, wechat_pkg, gateway_pkg],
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
                "wechat": {
                    "consumer": [gateway_key],
                    "import": "wechat",
                    "grant": {
                        "methods": ["startQrLogin", "pollQrLogin", "cancelQrLogin", "reconcileNow", "accountProfiles"],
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

        // 1. Create a WeChat account with clean config (no post-confirm config mutation).
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [bot_key],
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
        assert!(
            stub.getupdates_cursors
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "cur-1"),
            "cursor must advance to cur-1 after skipping malformed poison-pill entry"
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
                .prepare("SELECT bot_outbox_sequence, status FROM channel_outbox WHERE account_id = ? ORDER BY bot_outbox_sequence ASC")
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
        let event_db_path = dir
            .path()
            .join("root")
            .join(maka_event_log::root::ROOT_DATABASE);
        let conn = rusqlite::Connection::open(&event_db_path).unwrap();
        let leaked: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM application_operations
                 WHERE COALESCE(request_json, '') LIKE '%bot-secret-token-boundary%'
                    OR COALESCE(outcome_json, '') LIKE '%bot-secret-token-boundary%'
                    OR COALESCE(request_json, '') LIKE '%qr-tok-boundary-secret%'
                    OR COALESCE(outcome_json, '') LIKE '%qr-tok-boundary-secret%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leaked, 0, "plaintext secret leaked into application_operations");
    })
    .await
    .expect("channel-wechat real host-js boundary test timed out");
}
