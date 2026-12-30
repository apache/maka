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
    collections::BTreeMap, ops::Range, path::Path, process::Command, sync::Arc, time::Duration,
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

pub fn secret_attachment(secret: &str) -> Attachments {
    Attachments::from([(
        "secret".into(),
        Arc::new(InlineText(secret.to_owned())) as Arc<dyn ReadResource>,
    )])
}

fn baka_stub_contract() -> Contract {
    Contract {
        name: "test.BakaStub".into(),
        version: 1,
        transport: Transport::Local,
        interface: Interface::Service {
            methods: BTreeMap::new(),
        },
    }
}

fn make_package(
    id: &str,
    description: &str,
    declaration: Declaration,
    extra_files: Vec<(&str, &str)>,
) -> Package {
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "displayName": id,
        "description": description,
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

fn bundle_channel_host_and_contract(channel: &str, contract_export: &str) -> (String, Contract) {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("resolve repo root");
    let script = r#"
const { createRequire } = require('node:module');
const path = require('node:path');
const repo = process.argv[1];
const pluginName = process.argv[2];
const contractExport = process.argv[3];
const depRoot = process.env.MAKA_JS_DEPS || repo;
const req = createRequire(path.join(depRoot, 'package.json'));
const esbuild = req('esbuild');
const pluginDir = path.join(repo, 'plugins', 'application', pluginName);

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
    contract: mod.exports[contractExport],
  }));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"#;
    let plugin_name = format!("channel-{channel}");
    let output = Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(repo_root)
        .arg(&plugin_name)
        .arg(contract_export)
        .output()
        .unwrap_or_else(|e| panic!("run node esbuild for {plugin_name}: {e}"));
    assert!(
        output.status.success(),
        "esbuild bundle failed for {plugin_name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse bundle json");
    let host_js = parsed["hostJs"].as_str().expect("hostJs").to_owned();
    let contract: Contract = serde_json::from_value(parsed["contract"].clone())
        .unwrap_or_else(|e| panic!("{channel} contract parse failed: {e}"));
    (host_js, contract)
}

pub struct ChannelHostSpec<'a> {
    pub channel: &'a str,
    pub contract_export: &'a str,
    pub config_values: Value,
    pub grant_methods: &'a [&'a str],
}

pub struct ChannelBoundaryHost {
    pub _dir: tempfile::TempDir,
    pub root: Arc<RootOwner>,
    pub store: Arc<RootStore>,
    pub baka_key: Uuid,
    pub deployment: Uuid,
    pub client: Client,
    pub host_stop: CancellationToken,
    pub server: tokio::task::JoinHandle<Result<(), String>>,
}

impl ChannelBoundaryHost {
    pub async fn start(spec: ChannelHostSpec<'_>) -> Self {
        let (host_js, channel_contract) =
            bundle_channel_host_and_contract(spec.channel, spec.contract_export);
        let desc = format!("{} boundary test package", spec.channel);

        let settings_pkg = make_package(
            "maka.settings",
            &desc,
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
                                contract: maka_settings_native::contract::channel_runtime_contract(
                                ),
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

        let baka_pkg = make_package(
            "maka.agent",
            &desc,
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_agent_api::IMPLEMENTATION.into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "baka".into(),
                        Export {
                            contract: baka_stub_contract(),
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

        let channel_pkg_id = format!("maka.channel.{}", spec.channel);
        let channel_pkg = make_package(
            &channel_pkg_id,
            &desc,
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
                        spec.channel.into(),
                        Export {
                            contract: channel_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.js", &host_js)],
        );

        let gateway_pkg = make_package(
            "test.gateway",
            &desc,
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
                            spec.channel.into(),
                            Import {
                                contract: channel_contract,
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
                                "baka".into(),
                                Published {
                                    contract: baka_stub_contract(),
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
        let store = Arc::new(
            RootStore::open(root.clone(), ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let baka_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let channel_instance = format!("channel-{}", spec.channel);

        let mut instances = serde_json::Map::new();
        instances.insert(
            "settings".into(),
            json!({
                "key": Uuid::new_v4(),
                "package": { "source": "pinned", "package": settings_pkg.application_ref() },
                "usePackage": "host"
            }),
        );
        instances.insert(
            "baka".into(),
            json!({
                "key": baka_key,
                "package": { "source": "pinned", "package": baka_pkg.application_ref() },
                "usePackage": "host",
                "configuration": { "values": { "baka": true } }
            }),
        );
        instances.insert(
            channel_instance.clone(),
            json!({
                "key": Uuid::new_v4(),
                "package": { "source": "pinned", "package": channel_pkg.application_ref() },
                "usePackage": "host",
                "configuration": { "values": spec.config_values },
                "bindings": {
                    "channelRuntime": [{ "kind": "instance", "path": ["settings"], "export": "ChannelRuntime" }]
                }
            }),
        );
        let mut gateway_bindings = serde_json::Map::new();
        gateway_bindings.insert(
            "settings".into(),
            json!([{ "kind": "instance", "path": ["settings"], "export": "Settings" }]),
        );
        gateway_bindings.insert(
            spec.channel.into(),
            json!([{ "kind": "instance", "path": [channel_instance], "export": spec.channel }]),
        );
        instances.insert(
            "gateway".into(),
            json!({
                "key": gateway_key,
                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                "usePackage": "host",
                "bindings": Value::Object(gateway_bindings)
            }),
        );

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({ "instances": instances })).unwrap(),
                vec![],
                vec![settings_pkg, baka_pkg, channel_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let mut endpoints = serde_json::Map::new();
        endpoints.insert(
            "settings".into(),
            json!({
                "consumer": [gateway_key],
                "import": "settings",
                "grant": {
                    "methods": ["channelQuery", "channelSave", "channelRemove", "channelPair", "channelBumpGeneration"],
                    "recovery": true
                }
            }),
        );
        endpoints.insert(
            spec.channel.into(),
            json!({
                "consumer": [gateway_key],
                "import": spec.channel,
                "grant": {
                    "methods": spec.grant_methods,
                    "recovery": false
                }
            }),
        );

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(Value::Object(endpoints)).unwrap(),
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
            async move {
                host.serve(local, None, host_stop)
                    .await
                    .map_err(|e| format!("{e:?}"))
            }
        });

        let client = Client::connect(&address, None).await.unwrap();

        Self {
            _dir: dir,
            root,
            store,
            baka_key,
            deployment,
            client,
            host_stop,
            server,
        }
    }
}

pub async fn call_query(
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

pub async fn call_mutation(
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

pub async fn call_mutation_no_attachments(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
) -> Result<Value, String> {
    call_mutation(client, endpoint, method, input, Attachments::new()).await
}

pub async fn wait_until<F, Fut>(timeout: Duration, mut predicate: F)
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
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub fn sha1(input: &[u8]) -> [u8; 20] {
    let mut msg = input.to_vec();
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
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

pub fn ws_accept_key(sec_key: &str) -> String {
    let mut input = sec_key.trim().as_bytes().to_vec();
    input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha1(&input))
}

pub fn assert_secrets_not_leaked(root: &RootOwner, secrets: &[&str], label: &str) {
    assert!(
        !secrets.is_empty(),
        "must provide at least one {label} secret"
    );
    for secret in secrets {
        assert!(!secret.is_empty(), "{label} secret must be non-empty");
    }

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
            checked_config_db = true;
            for secret in secrets {
                let leaked_cfg: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM channel_accounts
                         WHERE COALESCE(config, '') LIKE ?1
                            OR COALESCE(status_detail, '') LIKE ?1",
                        [format!("%{secret}%")],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    leaked_cfg, 0,
                    "plaintext {label} leaked into channel_accounts.config or status_detail"
                );
            }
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
                    let c0: Option<Vec<u8>> = row.get(0).unwrap();
                    let c1: Option<Vec<u8>> = row.get(1).unwrap();
                    for col in [c0, c1].into_iter().flatten() {
                        for secret in secrets {
                            assert!(
                                !col.windows(secret.len()).any(|w| w == secret.as_bytes()),
                                "plaintext {label} leaked into configuration-rust.sqlite:{table}"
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
            .unwrap();
        if has_ops {
            checked_ops_db = true;
            for secret in secrets {
                let leaked_ops: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM application_operations
                         WHERE COALESCE(request_json, '') LIKE ?1
                            OR COALESCE(outcome_json, '') LIKE ?1",
                        [format!("%{secret}%")],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    leaked_ops, 0,
                    "plaintext {label} leaked into application_operations"
                );
            }
            let mut stmt = conn
                .prepare("SELECT CAST(request_json AS BLOB), CAST(outcome_json AS BLOB) FROM application_operations")
                .unwrap();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let req_bytes: Option<Vec<u8>> = row.get(0).unwrap();
                let out_bytes: Option<Vec<u8>> = row.get(1).unwrap();
                for secret in secrets {
                    if let Some(ref rb) = req_bytes {
                        assert!(
                            !rb.windows(secret.len()).any(|w| w == secret.as_bytes()),
                            "plaintext {label} leaked into application_operations.request_json"
                        );
                    }
                    if let Some(ref ob) = out_bytes {
                        assert!(
                            !ob.windows(secret.len()).any(|w| w == secret.as_bytes()),
                            "plaintext {label} leaked into application_operations.outcome_json"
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
            Path::new(&format!("{}-shm", path.display())).to_path_buf(),
        ] {
            if candidate.exists() {
                let raw = std::fs::read(&candidate).unwrap();
                for secret in secrets {
                    assert!(
                        !raw.windows(secret.len()).any(|w| w == secret.as_bytes()),
                        "plaintext {label} leaked into {}",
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
}
