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

fn boundary_bot_token() -> String {
    ["987654321", "AAH_TelegramBoundarySecretToken_987654321"].join(":")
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
            .map(|text| text.as_bytes().to_vec())
            .ok_or_else(|| "text resource range is not on UTF-8 boundaries".into())
    }
}

fn secret_attachment(secret: &str) -> Attachments {
    Attachments::from([(
        "secret".into(),
        Arc::new(TextSecret(secret.to_owned())) as Arc<dyn ReadResource>,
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
        "description": "telegram boundary test package",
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

fn bundle_telegram_host_and_contract() -> (String, Contract) {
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
const pluginDir = path.join(repo, 'plugins', 'application', 'channel-telegram');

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
    contract: mod.exports.TELEGRAM_CONTROL_CONTRACT,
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
        .expect("bundle channel-telegram host.ts via node + esbuild");
    assert!(
        output.status.success(),
        "failed to bundle channel-telegram: {}",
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

async fn call_mutation_with_attachments(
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

async fn call_mutation(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
) -> Result<Value, String> {
    call_mutation_with_attachments(client, endpoint, method, input, Attachments::new()).await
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
            "condition did not become true within {timeout:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct StubState {
    release_second_msg: AtomicBool,
    third_poll_in_flight: AtomicBool,
    poll_count: AtomicUsize,
    getupdates_offsets: Mutex<Vec<Option<i64>>>,
    sent_messages: Mutex<Vec<Value>>,
    chat_actions: Mutex<Vec<Value>>,
    auth_errors: Mutex<Vec<String>>,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Some((method, path, body))
}

async fn write_json_response(stream: &mut TcpStream, status: u16, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap();
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.write_all(&bytes).await;
    let _ = stream.shutdown().await;
}

async fn spawn_telegram_stub(stop: CancellationToken) -> (String, Arc<StubState>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(StubState {
        release_second_msg: AtomicBool::new(false),
        third_poll_in_flight: AtomicBool::new(false),
        poll_count: AtomicUsize::new(0),
        getupdates_offsets: Mutex::new(Vec::new()),
        sent_messages: Mutex::new(Vec::new()),
        chat_actions: Mutex::new(Vec::new()),
        auth_errors: Mutex::new(Vec::new()),
    });
    let expected_prefix = format!("/bot{}/", boundary_bot_token());
    let state_loop = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    let state = state_loop.clone();
                    let expected_prefix = expected_prefix.clone();
                    let stop_req = stop.clone();
                    tokio::spawn(async move {
                        let Some((_method, path, body)) = read_http_request(&mut stream).await else {
                            return;
                        };
                        let Some(api_method) = path.strip_prefix(&expected_prefix) else {
                            state.auth_errors.lock().unwrap().push(path);
                            write_json_response(
                                &mut stream,
                                401,
                                &json!({ "ok": false, "error_code": 401, "description": "Unauthorized" }),
                            ).await;
                            return;
                        };
                        let req_json: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                        match api_method {
                            "getMe" => {
                                write_json_response(
                                    &mut stream,
                                    200,
                                    &json!({
                                        "ok": true,
                                        "result": {
                                            "id": 987654,
                                            "is_bot": true,
                                            "username": "maka_boundary_bot",
                                            "first_name": "Maka Boundary"
                                        }
                                    }),
                                ).await;
                            }
                            "getUpdates" => {
                                let offset = req_json.get("offset").and_then(Value::as_i64);
                                state.getupdates_offsets.lock().unwrap().push(offset);
                                let poll = state.poll_count.fetch_add(1, Ordering::SeqCst);
                                if poll == 0 {
                                    write_json_response(
                                        &mut stream,
                                        200,
                                        &json!({
                                            "ok": true,
                                            "result": [
                                                {
                                                    "update_id": 100,
                                                    "message": {
                                                        "message_id": 10,
                                                        "from": { "id": 1001, "is_bot": false, "first_name": "Alice" },
                                                        "chat": { "id": 1001, "type": "private" },
                                                        "text": "hello unapproved"
                                                    }
                                                },
                                                {
                                                    "update_id": 101,
                                                    "message": {
                                                        "message_id": 11,
                                                        "from": { "id": 1002, "is_bot": false },
                                                        "chat": { "id": -100555, "type": "supergroup" },
                                                        "text": "ignored group message"
                                                    }
                                                }
                                            ]
                                        }),
                                    ).await;
                                    return;
                                }
                                if poll == 1 {
                                    // Wait until pairing has been approved before emitting second message.
                                    while !state.release_second_msg.load(Ordering::SeqCst) {
                                        tokio::select! {
                                            _ = stop_req.cancelled() => return,
                                            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                                        }
                                    }
                                    write_json_response(
                                        &mut stream,
                                        200,
                                        &json!({
                                            "ok": true,
                                            "result": [
                                                {
                                                    "update_id": 102,
                                                    "message": {
                                                        "message_id": 12,
                                                        "from": { "id": 1001, "is_bot": false, "first_name": "Alice" },
                                                        "chat": { "id": 1001, "type": "private" },
                                                        "text": "approved inbound"
                                                    }
                                                }
                                            ]
                                        }),
                                    ).await;
                                    return;
                                }
                                // Hold poll 3+ open like a real 25s Telegram long poll until stub stops,
                                // so Host shutdown genuinely tests that JS close() never blocks on in-flight fetch.
                                state.third_poll_in_flight.store(true, Ordering::SeqCst);
                                stop_req.cancelled().await;
                            }
                            "sendMessage" => {
                                state.sent_messages.lock().unwrap().push(req_json.clone());
                                let text = req_json.get("text").and_then(Value::as_str).unwrap_or("");
                                if text.contains("force-terminal") {
                                    write_json_response(
                                        &mut stream,
                                        403,
                                        &json!({
                                            "ok": false,
                                            "error_code": 403,
                                            "description": "Forbidden: bot was blocked by the user"
                                        }),
                                    ).await;
                                } else {
                                    write_json_response(
                                        &mut stream,
                                        200,
                                        &json!({ "ok": true, "result": { "message_id": 500 } }),
                                    ).await;
                                }
                            }
                            "sendChatAction" => {
                                state.chat_actions.lock().unwrap().push(req_json);
                                write_json_response(&mut stream, 200, &json!({ "ok": true, "result": true })).await;
                            }
                            _ => {
                                write_json_response(
                                    &mut stream,
                                    404,
                                    &json!({ "ok": false, "error_code": 404, "description": "Not Found" }),
                                ).await;
                            }
                        }
                    });
                }
            }
        }
    });
    (format!("http://{addr}"), state)
}

fn assert_bytes_exclude_secret(path: &Path, secret: &[u8]) {
    if !path.exists() {
        return;
    }
    let data = std::fs::read(path).unwrap();
    assert!(
        !data.windows(secret.len()).any(|w| w == secret),
        "plaintext bot token leaked into {}",
        path.display()
    );
}

#[tokio::test]
async fn channel_telegram_real_host_js_secret_attachment_and_polling_boundary() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (telegram_host_js, telegram_contract) = bundle_telegram_host_and_contract();
        let stub_stop = CancellationToken::new();
        let (stub_base_url, stub) = spawn_telegram_stub(stub_stop.clone()).await;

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

        let telegram_pkg = make_package(
            "maka.channel.telegram",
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
                        "telegram".into(),
                        Export {
                            contract: telegram_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &telegram_host_js)],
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
                            "telegram".into(),
                            Import {
                                contract: telegram_contract,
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
                        "channel-telegram": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": telegram_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "allowLoopbackHttp": true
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
                                "telegram": [{ "kind": "instance", "path": ["channel-telegram"], "export": "telegram" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg, bot_pkg, telegram_pkg, gateway_pkg],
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
                "telegram": {
                    "consumer": [gateway_key],
                    "import": "telegram",
                    "grant": {
                        "methods": ["testConnection", "verifyAccount", "reconcileNow", "accountProfiles"],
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
        let bot_token = boundary_bot_token();

        // 1. Read-only query testConnection probes getMe without recording a mutation.
        let probed = call_query(
            &client,
            "telegram",
            "testConnection",
            json!({
                "botToken": bot_token,
                "apiBaseUrl": stub_base_url,
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            probed,
            json!({
                "ok": true,
                "botId": "987654",
                "username": "maka_boundary_bot",
                "firstName": "Maka Boundary"
            })
        );

        // 2. Atomically create Telegram bot + write Vault secret via settings.channelSave(secret).
        let vault_secret = json!({ "v": 1, "token": bot_token }).to_string();
        assert_eq!(
            call_mutation_with_attachments(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": account_id,
                    "expectedRevision": 0,
                    "installationId": [bot_key],
                    "providerPackage": "maka.channel.telegram",
                    "channelKind": "telegram",
                    "enabled": true,
                    "config": {
                        "label": "Boundary Telegram",
                        "apiBaseUrl": stub_base_url,
                        "chatScope": "private"
                    },
                    "credential": "replace"
                }),
                secret_attachment(&vault_secret),
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 1, "generation": 1 })
        );

        // Trigger immediate reconcile so the V8 worker starts right away.
        let reconciled = call_mutation(&client, "telegram", "reconcileNow", json!({}))
            .await
            .unwrap();
        assert_eq!(reconciled, json!({ "activeAccounts": 1 }));

        // 3. Read-only verifyAccount probes getMe strictly against the persisted apiBaseUrl
        //    using Vault secret without UI passing token or overriding host.
        let verified = call_query(
            &client,
            "telegram",
            "verifyAccount",
            json!({
                "accountId": account_id,
                "generation": 1,
            }),
        )
        .await
        .unwrap();
        assert_eq!(verified["ok"], json!(true));
        assert_eq!(verified["username"], json!("maka_boundary_bot"));

        // Passing an arbitrary apiBaseUrl override to verifyAccount must be rejected by contract schema.
        assert!(
            call_query(
                &client,
                "telegram",
                "verifyAccount",
                json!({
                    "accountId": account_id,
                    "generation": 1,
                    "apiBaseUrl": "https://attacker.example.com",
                }),
            )
            .await
            .is_err()
        );

        // 4. Wait for real V8 worker to connect, filter out group message, record pending pairing,
        //    and send pairing_required guidance message.
        wait_until(Duration::from_secs(8), || async {
            let q = call_query(
                &client,
                "settings",
                "channelQuery",
                json!({ "channelKind": "telegram" }),
            )
            .await
            .unwrap();
            let ch = &q["channels"][0];
            let has_pairing = ch["pairings"].as_array().is_some_and(|p| {
                p.iter()
                    .any(|row| row["senderId"] == json!("1001") && row["decision"] == json!("pending"))
            });
            let sent_notice = !stub.sent_messages.lock().unwrap().is_empty();
            ch["status"] == json!("connected")
                && ch["credentialConfigured"] == json!(true)
                && has_pairing
                && sent_notice
        })
        .await;

        assert!(stub.auth_errors.lock().unwrap().is_empty());
        let profiles = call_query(&client, "telegram", "accountProfiles", json!({}))
            .await
            .unwrap();
        assert_eq!(
            profiles,
            json!({
                "profiles": [{
                    "accountId": account_id,
                    "botId": "987654",
                    "username": "maka_boundary_bot",
                    "firstName": "Maka Boundary"
                }]
            })
        );

        // 5. Approve sender pairing and release second inbound message.
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": account_id,
                    "expectedRevision": 1,
                    "conversationId": "1001",
                    "senderId": "1001",
                    "decision": "approved"
                })
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 2, "generation": 1 })
        );
        stub.release_second_msg.store(true, Ordering::SeqCst);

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
            .expect("approved inbound message in real channel_inbox");
        assert_eq!(inbox.sender_id, "1001");
        assert_eq!(inbox.text, "approved inbound");
        assert_eq!(inbox.reply_target["chatId"], json!("1001"));

        // 6. Enqueue two outbox items: one delivered, one hitting HTTP 403 -> failed_terminal.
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
        wait_until(Duration::from_secs(8), || async {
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

        assert!(
            stub.getupdates_offsets
                .lock()
                .unwrap()
                .contains(&Some(102)),
            "offset must advance to 102 after update_id 100 & 101"
        );

        // Wait until poll 3 is actively hanging in-flight, then cancel Host BEFORE stub_stop
        // to prove JS close() returns immediately without hitting Host-JS's 5s close timeout.
        wait_until(Duration::from_secs(5), || async {
            stub.third_poll_in_flight.load(Ordering::SeqCst)
        })
        .await;

        drop(config_store);
        drop(client);
        stop.cancel();
        let serve_res = tokio::time::timeout(Duration::from_secs(4), server)
            .await
            .expect("host shutdown must not block on hanging getUpdates long poll")
            .expect("host server task panicked");
        assert!(
            serve_res.is_ok(),
            "host shutdown returned close() hook error: {serve_res:?}"
        );
        stub_stop.cancel();
        drop(store);

        // 7. Hard security audit: ZERO plaintext botToken in application_operations, DB file, WAL, or channel config.
        let event_db_path = dir
            .path()
            .join("root")
            .join(maka_event_log::root::ROOT_DATABASE);
        let conn = rusqlite::Connection::open(&event_db_path).unwrap();
        let leaked_ops: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM application_operations
                 WHERE COALESCE(request_json, '') LIKE ?1
                    OR COALESCE(outcome_json, '') LIKE ?1",
                [format!("%{bot_token}%")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            leaked_ops, 0,
            "plaintext bot token leaked into application_operations"
        );
        drop(conn);

        let secret_bytes = bot_token.as_bytes();
        assert_bytes_exclude_secret(&event_db_path, secret_bytes);
        assert_bytes_exclude_secret(
            &Path::new(&format!("{}-wal", event_db_path.display())),
            secret_bytes,
        );
        assert_bytes_exclude_secret(
            &Path::new(&format!("{}-shm", event_db_path.display())),
            secret_bytes,
        );

        let settings_conn = rusqlite::Connection::open(&settings_db_path).unwrap();
        let leaked_cfg: i64 = settings_conn
            .query_row(
                "SELECT COUNT(*) FROM channel_accounts
                 WHERE COALESCE(config, '') LIKE ?1
                    OR COALESCE(status_detail, '') LIKE ?1",
                [format!("%{bot_token}%")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            leaked_cfg, 0,
            "plaintext bot token leaked into channel_accounts.config or status_detail"
        );
    })
    .await
    .expect("channel-telegram real host-js boundary test timed out");
}
