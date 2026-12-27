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

use maka_capabilities::call::{Attachments, Identity};
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::{
    application::{
        Handler, HandlerError, HandlerValue, NativeActivation, NativeRegistry,
        host::{Client, Configuration, Host, LifecycleMode, Options},
        transport::Reply,
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_plugin_core::{
    contract::{
        Availability, Cardinality, Contract, Export, Import, Interface, Method, MethodMode,
        ServiceTarget, Transport,
    },
    operation::{OperationOutcome, OperationResult, Receipt},
    package::{Declaration, EntryDeclaration, Implementation, Realm},
    runtime::Published,
};
use maka_sandbox::{Network, Sandbox, filesystem};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn method(mode: MethodMode) -> Method {
    Method {
        mode,
        progress: None,
        input: json!({}).into(),
        output: json!({}).into(),
        resources: BTreeMap::new(),
    }
}

fn channel_plugin_contract() -> Contract {
    Contract {
        name: "test.ChannelPlugin".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                ("listAccounts".into(), method(MethodMode::Query)),
                ("bgWriteSecret".into(), method(MethodMode::Query)),
                ("rpcWriteSecret".into(), method(MethodMode::Query)),
                ("readSecret".into(), method(MethodMode::Query)),
                ("reportStatus".into(), method(MethodMode::Query)),
                ("submitInbound".into(), method(MethodMode::Query)),
                ("pullOutbox".into(), method(MethodMode::Query)),
                ("ackOutbox".into(), method(MethodMode::Query)),
                ("ackFeedback".into(), method(MethodMode::Query)),
            ]),
        },
    }
}

fn gateway_contract() -> Contract {
    Contract {
        name: "test.ChannelGateway".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([("probeConstrained".into(), method(MethodMode::Query))]),
        },
    }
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

fn make_package(id: &str, declaration: Declaration, extra_files: Vec<(&str, &str)>) -> Package {
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "displayName": id,
        "description": "boundary test package",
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

struct GatewayHandler {
    services: maka_host_runtime::application::NativeServices,
}

impl Handler for GatewayHandler {
    fn call(
        &self,
        method: String,
        input: Value,
        _context: maka_host_runtime::application::Context,
    ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
    {
        let services = self.services.clone();
        Box::pin(async move {
            if method != "probeConstrained" {
                return Err(HandlerError::from("unknown_method"));
            }
            let target_import = input["import"].as_str().unwrap().to_string();
            let target_method = input["method"].as_str().unwrap().to_string();
            let is_mutation = input["mutation"].as_bool().unwrap_or(false);
            let payload = input["payload"].clone();
            let restricted = Sandbox::Managed {
                filesystem: filesystem::Policy::uniform(filesystem::Access::Deny),
                network: Network::Denied,
            };
            let target = ServiceTarget::Import {
                name: target_import,
            };
            let selected = services
                .select_method(&target, &target_method)
                .map_err(HandlerError::from)?;
            let req = selected
                .request(Identity::Native, CancellationToken::new())
                .and_then(|r| r.with_sandbox_floor(&restricted))
                .map_err(HandlerError::from)?;
            let outcome = if is_mutation {
                let completed = req
                    .begin_mutation_target(
                        &target,
                        target_method,
                        payload,
                        Uuid::new_v4(),
                        json!({}),
                        Attachments::new(),
                    )
                    .map_err(HandlerError::from)?
                    .await
                    .map_err(HandlerError::from)?
                    .completion()
                    .await;
                let _ = completed.cleanup;
                match completed.reply.receipt {
                    Receipt::Recorded {
                        outcome:
                            OperationOutcome::Returned {
                                result: OperationResult::Failure { diagnostic },
                            },
                        ..
                    } => Err(diagnostic),
                    other => Ok(serde_json::to_value(other).unwrap()),
                }
            } else {
                req.call_target(&target, target_method, payload, Attachments::new())
                    .map_err(HandlerError::from)?
                    .await
            };
            let _ = req.finish().await;
            match outcome {
                Ok(v) => Ok(HandlerValue::Json(json!({ "ok": v }))),
                Err(e) => Ok(HandlerValue::Json(json!({ "error": e }))),
            }
        })
    }
}

fn unwrap_receipt_value(reply: Value) -> Value {
    let receipt: Receipt = serde_json::from_value(reply["receipt"].clone()).unwrap();
    match receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            ..
        } => value,
        other => panic!("expected recorded success receipt, got {other:?}"),
    }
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
        other => Err(format!("unexpected reply: {other:?}")),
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
                other => Err(format!("unexpected receipt: {other:?}")),
            }
        }
        other => Err(format!("unexpected reply: {other:?}")),
    }
}

fn make_js_channel_plugin(package_id: &str) -> Package {
    let js_source = format!(
        r#"
        const CONTRACT = {contract};
        let hostRef = null;

        export async function activate(_config, host) {{
            hostRef = host;
            return {{
                plugin: {{ contract: CONTRACT, service: ['service'] }},
            }};
        }}

        export async function close() {{}}

        export const service = {{
            async listAccounts(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'call',
                    import: 'channelRuntime',
                    method: 'channelWorkerAccounts',
                    input: input || {{}},
                }});
            }},
            async bgWriteSecret(input) {{
                return await hostRef.invoke({{
                    operation: 'mutate',
                    import: 'channelRuntime',
                    method: 'channelCredentialWrite',
                    operationId: crypto.randomUUID(),
                    input: {{
                        id: input.id,
                        generation: input.generation,
                        clear: false,
                    }},
                    attachments: {{
                        secret: {{ text: input.secret }},
                    }},
                }});
            }},
            async rpcWriteSecret(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'mutate',
                    import: 'channelRuntime',
                    method: 'channelCredentialWrite',
                    operationId: crypto.randomUUID(),
                    input: {{
                        id: input.id,
                        generation: input.generation,
                        clear: false,
                    }},
                    attachments: {{
                        secret: {{ text: input.secret }},
                    }},
                }});
            }},
            async readSecret(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'call',
                    import: 'channelRuntime',
                    method: 'channelCredentialRead',
                    input,
                }});
            }},
            async reportStatus(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'mutate',
                    import: 'channelRuntime',
                    method: 'channelStatusReport',
                    operationId: crypto.randomUUID(),
                    input,
                }});
            }},
            async submitInbound(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'mutate',
                    import: 'channelRuntime',
                    method: 'channelInboundSubmit',
                    operationId: crypto.randomUUID(),
                    input,
                }});
            }},
            async pullOutbox(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'call',
                    import: 'channelRuntime',
                    method: 'channelOutboxPull',
                    input,
                }});
            }},
            async ackOutbox(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'mutate',
                    import: 'channelRuntime',
                    method: 'channelOutboxAck',
                    operationId: crypto.randomUUID(),
                    input,
                }});
            }},
            async ackFeedback(input, _obs, context) {{
                return await context.invoke({{
                    operation: 'mutate',
                    import: 'channelRuntime',
                    method: 'channelFeedbackAck',
                    operationId: crypto.randomUUID(),
                    input,
                }});
            }},
        }};
        "#,
        contract = serde_json::to_string(&channel_plugin_contract()).unwrap(),
    );

    make_package(
        package_id,
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::JavaScript {
                    module: "host.mjs".into(),
                    realm: Realm::Dedicated,
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([(
                    "channelRuntime".into(),
                    Import {
                        contract: maka_settings_native::contract::channel_runtime_contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::from([(
                    "plugin".into(),
                    Export {
                        contract: channel_plugin_contract(),
                        availability: Availability::Required,
                    },
                )]),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
        vec![("host.mjs", &js_source)],
    )
}

#[tokio::test]
async fn host_js_channel_runtime_isolation_inline_secret_sandbox_and_pairing_flow() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let settings_pkg = make_package(
            "maka.settings",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_settings_native::IMPLEMENTATION.into(),
                    },
                    configuration: json!({"type": "object"}).into(),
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
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_agent_api::IMPLEMENTATION.into(),
                    },
                    configuration: json!({
                        "type": "object",
                        "properties": { "baka": { "type": "boolean" } }
                    })
                    .into(),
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

        let alpha_pkg = make_js_channel_plugin("community.channel.alpha");
        let beta_pkg = make_js_channel_plugin("community.channel.beta");

        let probe_pkg = make_package(
            "test.probe",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.probe.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            "settings".into(),
                            Import {
                                contract: maka_settings_native::contract::contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "channelRuntime".into(),
                            Import {
                                contract: maka_settings_native::contract::channel_runtime_contract(
                                ),
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::from([(
                        "probe".into(),
                        Export {
                            contract: gateway_contract(),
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

        let gateway_pkg = make_package(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            "probe".into(),
                            Import {
                                contract: gateway_contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "settings".into(),
                            Import {
                                contract: maka_settings_native::contract::contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "alpha".into(),
                            Import {
                                contract: channel_plugin_contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "beta".into(),
                            Import {
                                contract: channel_plugin_contract(),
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
                "test.probe.native".into(),
                Arc::new(|host, _| {
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "probe".into(),
                                Published {
                                    contract: gateway_contract(),
                                    value: Arc::new(GatewayHandler {
                                        services: host.services(),
                                    }) as Arc<dyn Handler>,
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
                    Box::pin(async move {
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
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let baka_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();

        let settings_ref = settings_pkg.application_ref();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "settings": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": settings_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "bot": {
                            "key": baka_key,
                            "package": {"source": "pinned", "package": baka_pkg.application_ref()},
                            "usePackage": "host",
                            "configuration": { "values": { "baka": true } }
                        },
                        "alpha": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": alpha_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "channelRuntime": [{"kind": "instance", "path": ["settings"], "export": "ChannelRuntime"}]
                            }
                        },
                        "beta": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": beta_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "channelRuntime": [{"kind": "instance", "path": ["settings"], "export": "ChannelRuntime"}]
                            }
                        },
                        "probe": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": probe_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "settings": [{"kind": "instance", "path": ["settings"], "export": "Settings"}],
                                "channelRuntime": [{"kind": "instance", "path": ["settings"], "export": "ChannelRuntime"}]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "probe": [{"kind": "instance", "path": ["probe"], "export": "probe"}],
                                "settings": [{"kind": "instance", "path": ["settings"], "export": "Settings"}],
                                "alpha": [{"kind": "instance", "path": ["alpha"], "export": "plugin"}],
                                "beta": [{"kind": "instance", "path": ["beta"], "export": "plugin"}]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![
                    settings_pkg.clone(),
                    baka_pkg,
                    alpha_pkg,
                    beta_pkg,
                    probe_pkg,
                    gateway_pkg,
                ],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "gateway": {
                    "consumer": [gateway_key],
                    "import": "probe",
                    "grant": {
                        "methods": ["probeConstrained"],
                        "recovery": false
                    }
                },
                "settings": {
                    "consumer": [gateway_key],
                    "import": "settings",
                    "grant": {
                        "methods": ["channelQuery", "channelSave", "channelRemove", "channelPair", "channelBumpGeneration"],
                        "recovery": true
                    }
                },
                "alpha": {
                    "consumer": [gateway_key],
                    "import": "alpha",
                    "grant": {
                        "methods": ["listAccounts", "bgWriteSecret", "rpcWriteSecret", "readSecret", "reportStatus", "submitInbound", "pullOutbox", "ackOutbox", "ackFeedback"],
                        "recovery": false
                    }
                },
                "beta": {
                    "consumer": [gateway_key],
                    "import": "beta",
                    "grant": {
                        "methods": ["listAccounts", "bgWriteSecret", "rpcWriteSecret", "readSecret", "reportStatus", "submitInbound", "pullOutbox", "ackOutbox", "ackFeedback"],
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
        let alpha_id = Uuid::new_v4();
        let beta_id = Uuid::new_v4();

        // P0-1: Constrained sandbox callers are rejected on Settings channel methods & ChannelRuntime.
        for (import, method, mutation, payload) in [
            ("settings", "channelQuery", false, json!({})),
            (
                "settings",
                "channelPair",
                true,
                json!({
                    "id": alpha_id,
                    "expectedRevision": 1,
                    "conversationId": "c1",
                    "senderId": "s1",
                    "decision": "approved"
                }),
            ),
            ("channelRuntime", "channelWorkerAccounts", false, json!({})),
        ] {
            let probed = call_query(
                &client,
                "gateway",
                "probeConstrained",
                json!({
                    "import": import,
                    "method": method,
                    "mutation": mutation,
                    "payload": payload
                }),
            )
            .await
            .unwrap();
            let err = probed["error"].as_str().unwrap_or("");
            assert!(
                err.contains("IsolationUnavailable"),
                "expected IsolationUnavailable for {import}.{method}, got {probed:?}"
            );
        }

        // Create one channel account owned by alpha, one owned by beta.
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": alpha_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key],
                    "providerPackage": "community.channel.alpha",
                    "channelKind": "loopback.alpha",
                    "enabled": true,
                    "config": { "mode": "alpha" },
                    "credential": "keep"
                })
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 1, "generation": 1 })
        );
        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelSave",
                json!({
                    "id": beta_id,
                    "expectedRevision": 0,
                    "installationId": [baka_key],
                    "providerPackage": "community.channel.beta",
                    "channelKind": "loopback.beta",
                    "enabled": true,
                    "config": { "mode": "beta" },
                    "credential": "keep"
                })
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 1, "generation": 1 })
        );

        // P0-1: Each JS plugin only sees its own accounts.
        let alpha_list = call_query(&client, "alpha", "listAccounts", json!({}))
            .await
            .unwrap();
        assert_eq!(alpha_list["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(alpha_list["accounts"][0]["id"], json!(alpha_id));

        let beta_list = call_query(&client, "beta", "listAccounts", json!({}))
            .await
            .unwrap();
        assert_eq!(beta_list["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(beta_list["accounts"][0]["id"], json!(beta_id));

        // P0-2: host.invoke (instance background) writes secret via inline UTF-8 text attachment.
        let bg_secret = r#"{"botToken":"bg-secret-alpha-1"}"#;
        let bg_write = call_query(
            &client,
            "alpha",
            "bgWriteSecret",
            json!({ "id": alpha_id, "generation": 1, "secret": bg_secret }),
        )
        .await
        .unwrap();
        assert_eq!(unwrap_receipt_value(bg_write), json!({ "kind": "applied" }));
        assert_eq!(
            call_query(
                &client,
                "alpha",
                "readSecret",
                json!({ "id": alpha_id, "generation": 1 })
            )
            .await
            .unwrap(),
            json!({ "kind": "found", "secret": bg_secret, "generation": 1 })
        );

        // P0-2: context.invoke (RPC handler) writes secret via inline UTF-8 text attachment.
        let rpc_secret = r#"{"botToken":"rpc-secret-alpha-2"}"#;
        let rpc_write = call_query(
            &client,
            "alpha",
            "rpcWriteSecret",
            json!({ "id": alpha_id, "generation": 1, "secret": rpc_secret }),
        )
        .await
        .unwrap();
        assert_eq!(
            unwrap_receipt_value(rpc_write),
            json!({ "kind": "applied" })
        );
        assert_eq!(
            call_query(
                &client,
                "alpha",
                "readSecret",
                json!({ "id": alpha_id, "generation": 1 })
            )
            .await
            .unwrap(),
            json!({ "kind": "found", "secret": rpc_secret, "generation": 1 })
        );

        // P0-1: beta attempting ANY ChannelRuntime method against alpha's UUID is rejected with revoked.
        assert_eq!(
            call_query(
                &client,
                "beta",
                "readSecret",
                json!({ "id": alpha_id, "generation": 1 })
            )
            .await
            .unwrap(),
            json!({ "kind": "revoked" })
        );
        assert_eq!(
            unwrap_receipt_value(
                call_query(
                    &client,
                    "beta",
                    "rpcWriteSecret",
                    json!({ "id": alpha_id, "generation": 1, "secret": "hijacked" }),
                )
                .await
                .unwrap()
            ),
            json!({ "kind": "revoked" })
        );
        assert_eq!(
            unwrap_receipt_value(
                call_query(
                    &client,
                    "beta",
                    "reportStatus",
                    json!({ "id": alpha_id, "generation": 1, "status": "pwned" }),
                )
                .await
                .unwrap()
            ),
            json!({ "kind": "revoked" })
        );
        assert_eq!(
            unwrap_receipt_value(
                call_query(
                    &client,
                    "beta",
                    "submitInbound",
                    json!({
                        "id": alpha_id,
                        "generation": 1,
                        "conversationId": "c1",
                        "senderId": "s1",
                        "externalMessageId": "spoof-1",
                        "text": "spoof",
                        "replyTarget": {}
                    }),
                )
                .await
                .unwrap()
            ),
            json!({ "outcome": "revoked" })
        );
        assert_eq!(
            call_query(
                &client,
                "beta",
                "pullOutbox",
                json!({ "id": alpha_id, "generation": 1 })
            )
            .await
            .unwrap(),
            json!({ "kind": "revoked" })
        );
        assert_eq!(
            unwrap_receipt_value(
                call_query(
                    &client,
                    "beta",
                    "ackOutbox",
                    json!({
                        "id": alpha_id,
                        "generation": 1,
                        "outboxId": 1,
                        "outcome": "delivered"
                    }),
                )
                .await
                .unwrap()
            ),
            json!({ "kind": "revoked" })
        );
        assert_eq!(
            unwrap_receipt_value(
                call_query(
                    &client,
                    "beta",
                    "ackFeedback",
                    json!({
                        "id": alpha_id,
                        "generation": 1,
                        "throughSequence": 1
                    }),
                )
                .await
                .unwrap()
            ),
            json!({ "kind": "revoked" })
        );

        // P0-3 & P2-3: pairing approval increments revision without revoking generation 1.
        let pairing_req = unwrap_receipt_value(
            call_query(
                &client,
                "alpha",
                "submitInbound",
                json!({
                    "id": alpha_id,
                    "generation": 1,
                    "conversationId": "conv-1",
                    "senderId": "user-1",
                    "externalMessageId": "m-1",
                    "text": "hello",
                    "replyTarget": { "chat": "conv-1" }
                }),
            )
            .await
            .unwrap(),
        );
        assert_eq!(pairing_req, json!({ "outcome": "pairing_required" }));

        assert_eq!(
            call_mutation(
                &client,
                "settings",
                "channelPair",
                json!({
                    "id": alpha_id,
                    "expectedRevision": 1,
                    "conversationId": "conv-1",
                    "senderId": "user-1",
                    "decision": "approved"
                })
            )
            .await
            .unwrap(),
            json!({ "kind": "applied", "revision": 2, "generation": 1 })
        );

        let accepted = unwrap_receipt_value(
            call_query(
                &client,
                "alpha",
                "submitInbound",
                json!({
                    "id": alpha_id,
                    "generation": 1,
                    "conversationId": "conv-1",
                    "senderId": "user-1",
                    "externalMessageId": "m-2",
                    "text": "now approved",
                    "replyTarget": { "chat": "conv-1" }
                }),
            )
            .await
            .unwrap(),
        );
        assert_eq!(accepted["outcome"], json!("accepted"));
        assert_eq!(accepted["feedbackStage"], json!("accepted"));

        // Committing a newer deployment revision that omits alpha and bot must not disrupt
        // the live activation's cached DeploymentRef snapshot before restart.
        store
            .commit_application(
                deployment,
                1,
                serde_json::from_value(json!({
                    "instances": {
                        "settings": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": settings_ref },
                            "usePackage": "host"
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![settings_pkg],
            )
            .await
            .unwrap();
        let still_pinned = call_query(&client, "alpha", "listAccounts", json!({}))
            .await
            .unwrap();
        assert_eq!(still_pinned["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(still_pinned["accounts"][0]["id"], json!(alpha_id));
        let queried_after_stage = call_query(&client, "settings", "channelQuery", json!({}))
            .await
            .unwrap();
        assert_eq!(queried_after_stage["installations"].as_array().unwrap().len(), 1);

        drop(client);
        stop.cancel();
        let _ = server.await;
        drop(store);

        let event_db_path = dir
            .path()
            .join("root")
            .join(maka_event_log::root::ROOT_DATABASE);
        assert!(event_db_path.exists(), "expected root event database");
        let conn = rusqlite::Connection::open(&event_db_path).unwrap();
        let total_ops: i64 = conn
            .query_row("SELECT COUNT(*) FROM application_operations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(total_ops > 0, "expected recorded channel mutations");
        let leaked_ops: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM application_operations
                 WHERE COALESCE(request_json, '') LIKE '%secret-alpha%'
                    OR COALESCE(outcome_json, '') LIKE '%secret-alpha%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            leaked_ops, 0,
            "plaintext channel secret leaked into application_operations"
        );
        drop(conn);
        for suffix in ["", "-wal"] {
            let candidate = dir
                .path()
                .join("root")
                .join(format!("{}{}", maka_event_log::root::ROOT_DATABASE, suffix));
            if candidate.exists() {
                let raw = std::fs::read(&candidate).unwrap();
                assert!(
                    !raw.windows(b"secret-alpha".len())
                        .any(|w| w == b"secret-alpha"),
                    "plaintext channel secret leaked into {}",
                    candidate.display()
                );
            }
        }
    })
    .await
    .expect("host-js channel runtime boundary test timed out");
}
