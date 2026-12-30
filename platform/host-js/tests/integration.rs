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

use futures_util::{SinkExt, StreamExt};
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
        Availability, Cardinality, Contract, Export, Import, Interface, Method, MethodMode,
        Transport,
    },
    package::{Declaration, EntryDeclaration, Implementation, Realm},
    runtime::Published,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_tungstenite::tungstenite::Message;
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

fn backend_contract() -> Contract {
    Contract {
        name: "test.Backend".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                ("ping".into(), method(MethodMode::Query)),
                ("stream".into(), method(MethodMode::Subscription)),
            ]),
        },
    }
}

fn plugin_contract() -> Contract {
    Contract {
        name: "test.Plugin".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                ("callBackend".into(), method(MethodMode::Query)),
                ("streamBackend".into(), method(MethodMode::Query)),
                ("stats".into(), method(MethodMode::Query)),
                ("roundtripIo".into(), method(MethodMode::Query)),
                ("secret".into(), method(MethodMode::Query)),
            ]),
        },
    }
}

fn gateway_contract() -> Contract {
    Contract {
        name: "test.Gateway".into(),
        version: 1,
        transport: Transport::Remote,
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
        "description": "test package",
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

struct BackendHandler {
    pings: Arc<AtomicUsize>,
}
impl Handler for BackendHandler {
    fn call(
        &self,
        method: String,
        input: Value,
        context: maka_host_runtime::application::Context,
    ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
    {
        let pings = self.pings.clone();
        Box::pin(async move {
            match method.as_str() {
                "ping" => {
                    let count = pings.fetch_add(1, Ordering::SeqCst) + 1;
                    Ok(HandlerValue::Json(json!({ "echo": input, "count": count })))
                }
                "stream" => {
                    for i in 1..=3 {
                        context
                            .emit(json!({ "seq": i }))
                            .await
                            .map_err(|diagnostic| {
                                maka_host_runtime::application::HandlerError::Returned {
                                    diagnostic,
                                }
                            })?;
                    }
                    Ok(HandlerValue::Json(Value::Null))
                }
                other => Err(maka_host_runtime::application::HandlerError::Returned {
                    diagnostic: format!("unknown method: {other}"),
                }),
            }
        })
    }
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

#[tokio::test]
async fn js_host_plugin_composition_admission_background_lifecycle_streaming_and_io() {
    tokio::time::timeout(Duration::from_secs(25), async {
        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let close_http_seen = Arc::new(AtomicUsize::new(0));
        let close_http_seen_task = close_http_seen.clone();
        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = http_listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /goodbye") {
                    close_http_seen_task.fetch_add(1, Ordering::SeqCst);
                }
                let body = r#"{"ok":true,"from":"http"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((stream, _)) = ws_listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let _ = ws.send(Message::Text(format!("ws:{text}").into())).await;
                }
                let _ = ws.close(None).await;
            }
        });

        let backend_pkg = make_package(
            "test.backend",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.backend.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "backend".into(),
                        Export {
                            contract: backend_contract(),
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

        let js_source = format!(
            r#"
            const CONTRACT = {contract};
            let bgPings = 0;
            let hostRef = null;
            let timer = null;
            let closed = false;

            export async function activate(config, host) {{
                hostRef = host;
                console.info('plugin activating', config);
                const init = await host.invoke({{
                    operation: 'call',
                    import: 'backend',
                    method: 'ping',
                    input: {{ phase: 'activate' }},
                }});
                bgPings = init.count;
                await host.invoke({{
                    operation: 'stateWrite',
                    mutations: [{{
                        key: 'boot',
                        expectedRevision: null,
                        data: {{ kind: 'present', value: {{ count: bgPings }} }},
                    }}],
                }});
                timer = setTimeout(async () => {{
                    try {{
                        const res = await hostRef.invoke({{
                            operation: 'call',
                            import: 'backend',
                            method: 'ping',
                            input: {{ phase: 'timer' }},
                        }});
                        bgPings = res.count;
                    }} catch (e) {{
                        console.error('bg timer failed', e);
                    }}
                }}, 25);
                return {{
                    plugin: {{ contract: CONTRACT, service: ['service'] }},
                }};
            }}

            export async function close() {{
                closed = true;
                if (timer !== null) clearTimeout(timer);
                if (hostRef !== null) {{
                    await hostRef.invoke({{
                        operation: 'fetch',
                        url: '{close_url}',
                    }});
                }}
            }}

            export const service = {{
                async callBackend(input, _obs, context) {{
                    return await context.invoke({{
                        operation: 'call',
                        import: 'backend',
                        method: 'ping',
                        input,
                    }});
                }},
                async streamBackend(_input, _obs, context) {{
                    const {{ subscriptionId }} = await context.invoke({{
                        operation: 'subscribe',
                        import: 'backend',
                        method: 'stream',
                        input: null,
                    }});
                    const items = [];
                    while (true) {{
                        const step = await context.invoke({{
                            operation: 'subscriptionNext',
                            subscriptionId,
                        }});
                        if (step.done) break;
                        items.push(step.value.seq);
                    }}
                    return items;
                }},
                async stats(_input, _obs, context) {{
                    const saved = await context.invoke({{
                        operation: 'stateRead',
                        key: 'boot',
                    }});
                    return {{
                        bgPings,
                        closed,
                        uuidLen: crypto.randomUUID().length,
                        savedBoot: saved && saved.data ? saved.data.value : null,
                    }};
                }},
                async roundtripIo(input, _obs, context) {{
                    const http = await context.invoke({{
                        operation: 'fetch',
                        url: input.httpUrl,
                    }});
                    const {{ socketId }} = await context.invoke({{
                        operation: 'webSocketConnect',
                        url: input.wsUrl,
                    }});
                    await context.invoke({{
                        operation: 'webSocketSend',
                        socketId,
                        data: 'hello',
                    }});
                    const wsMsg = await context.invoke({{
                        operation: 'webSocketRecv',
                        socketId,
                    }});
                    await context.invoke({{ operation: 'webSocketClose', socketId }});
                    const {{ processId }} = await context.invoke({{
                        operation: 'processSpawn',
                        command: input.procCmd,
                        args: input.procArgs,
                    }});
                    await context.invoke({{
                        operation: 'processWrite',
                        processId,
                        data: 'ping-stdio\n',
                        close: true,
                    }});
                    let out = '';
                    let exitCode = null;
                    while (true) {{
                        const ev = await context.invoke({{
                            operation: 'processRead',
                            processId,
                        }});
                        if (ev.kind === 'stdout') out += ev.data;
                        else if (ev.kind === 'exit') {{
                            exitCode = ev.code;
                            break;
                        }}
                    }}
                    return {{
                        httpStatus: http.status,
                        httpBody: JSON.parse(http.body),
                        wsData: wsMsg.data,
                        procOut: out.trim(),
                        exitCode,
                    }};
                }},
                async secret() {{
                    return 'top-secret';
                }},
            }};
            "#,
            contract = serde_json::to_string(&plugin_contract()).unwrap(),
            close_url = format_args!("http://{http_addr}/goodbye"),
        );

        let plugin_pkg = make_package(
            "test.plugin",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::JavaScript {
                        module: "host.mjs".into(),
                        realm: Realm::Dedicated,
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "backend".into(),
                        Import {
                            contract: backend_contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "plugin".into(),
                        Export {
                            contract: plugin_contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.mjs", &js_source)],
        );

        let gateway_pkg = make_package(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "plugin".into(),
                        Import {
                            contract: plugin_contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "gateway".into(),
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

        let pings = Arc::new(AtomicUsize::new(0));
        let mut native = NativeRegistry::default();
        let pings_for_native = pings.clone();
        native
            .insert(
                "test.backend.native".into(),
                Arc::new(move |_, _| {
                    let pings = pings_for_native.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "backend".into(),
                                Published {
                                    contract: backend_contract(),
                                    value: Arc::new(BackendHandler { pings }) as Arc<dyn Handler>,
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
                            exports: Ok(BTreeMap::from([(
                                "gateway".into(),
                                Published {
                                    contract: gateway_contract(),
                                    value: Arc::new(EmptyHandler) as Arc<dyn Handler>,
                                },
                            )])),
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
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "backend": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": backend_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "plugin": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": plugin_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "backend": [{"kind": "instance", "path": ["backend"], "export": "backend"}]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "plugin": [{"kind": "instance", "path": ["plugin"], "export": "plugin"}]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![backend_pkg, plugin_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        // Only external endpoint grant on gateway -> plugin (excluding secret).
        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "plugin": {
                    "consumer": [gateway_key],
                    "import": "plugin",
                    "grant": {
                        "methods": ["callBackend", "streamBackend", "stats", "roundtripIo"],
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

        async fn call_query(client: &Client, endpoint: &str, method: &str, input: Value) -> Result<Value, String> {
            let mut call = client.call(endpoint, method.into(), input, Default::default()).await?;
            call.start().await?;
            match call.receive().await? {
                Reply::Finished { result, cleanup } => {
                    cleanup?;
                    result
                }
                other => Err(format!("unexpected reply: {other:?}")),
            }
        }

        let denied = call_query(&client, "plugin", "secret", Value::Null).await;
        assert!(denied.is_err(), "external client must not invoke ungranted method");
        assert!(
            denied.unwrap_err().contains("not granted"),
            "external peer must be rejected by endpoint grant, not missing endpoint"
        );

        while pings.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let stats = call_query(&client, "plugin", "stats", Value::Null).await.unwrap();
        assert!(stats["bgPings"].as_u64().unwrap() >= 2);
        assert_eq!(stats["uuidLen"], json!(36));
        assert_eq!(stats["savedBoot"], json!({"count": 1}));

        // C. Request into JS Host plugin -> bound internal service import works with zero NativeGrants.
        let call_res = call_query(&client, "plugin", "callBackend", json!({"from": "client"}))
            .await
            .unwrap();
        assert_eq!(call_res["echo"], json!({"from": "client"}));

        // D. Streaming Subscribe from JS Host plugin into bound backend.stream.
        let stream_res = call_query(&client, "plugin", "streamBackend", Value::Null)
            .await
            .unwrap();
        assert_eq!(stream_res, json!([1, 2, 3]));

        // E. Host-managed HTTP Fetch, WebSocket, and bidirectional stdio Process.
        #[cfg(unix)]
        let (proc_cmd, proc_args): (&str, Vec<&str>) = ("cat", vec![]);
        #[cfg(windows)]
        let (proc_cmd, proc_args) = ("cmd", vec!["/C", "findstr", ".*"]);
        let io_res = call_query(
            &client,
            "plugin",
            "roundtripIo",
            json!({
                "httpUrl": format!("http://{http_addr}/ping"),
                "wsUrl": format!("ws://{ws_addr}/ws"),
                "procCmd": proc_cmd,
                "procArgs": proc_args,
            }),
        )
        .await
        .unwrap();
        assert_eq!(io_res["httpStatus"], json!(200));
        assert_eq!(io_res["httpBody"], json!({"ok": true, "from": "http"}));
        assert_eq!(io_res["wsData"], json!("ws:hello"));
        assert_eq!(io_res["procOut"], json!("ping-stdio"));
        assert_eq!(io_res["exitCode"], json!(0));

        drop(client);
        stop.cancel();
        server.await.unwrap().unwrap();
        assert_eq!(
            close_http_seen.load(Ordering::SeqCst),
            1,
            "JS close() hook must still be able to use host.invoke I/O before forced teardown"
        );
        store.drain().await;
    })
    .await
    .unwrap();
}

fn tool_provider_contract() -> Contract {
    Contract {
        name: "maka.agent.ToolProvider".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                ("listTools".into(), method(MethodMode::Query)),
                ("callTool".into(), method(MethodMode::Mutation)),
            ]),
        },
    }
}

fn community_service_contract() -> Contract {
    Contract {
        name: "test.Community".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([("hello".into(), method(MethodMode::Query))]),
        },
    }
}

fn agent_probe_contract() -> Contract {
    Contract {
        name: "test.AgentProbe".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([("runProviderTool".into(), method(MethodMode::Query))]),
        },
    }
}

struct AgentProbeHandler;
impl Handler for AgentProbeHandler {
    fn call(
        &self,
        method: String,
        input: Value,
        context: maka_host_runtime::application::Context,
    ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
    {
        Box::pin(async move {
            if method != "runProviderTool" {
                return Err(maka_host_runtime::application::HandlerError::Returned {
                    diagnostic: format!("unknown probe method: {method}"),
                });
            }
            let listed =
                context
                    .call(
                        "toolProviders",
                        0,
                        "listTools".into(),
                        json!({}),
                        Default::default(),
                    )
                    .map_err(
                        |diagnostic| maka_host_runtime::application::HandlerError::Returned {
                            diagnostic,
                        },
                    )?
                    .await
                    .map_err(|diagnostic| {
                        maka_host_runtime::application::HandlerError::Returned { diagnostic }
                    })?;
            let reply =
                context
                    .mutate(
                        "toolProviders",
                        0,
                        "callTool".into(),
                        json!({
                            "name": input["name"],
                            "arguments": input["arguments"],
                            "sessionId": "sess-1",
                            "workspacePath": "/tmp/ws"
                        }),
                        Uuid::new_v4(),
                        Value::Null,
                        maka_host_runtime::application::Attachments::default(),
                    )
                    .map_err(
                        |diagnostic| maka_host_runtime::application::HandlerError::Returned {
                            diagnostic,
                        },
                    )?
                    .await
                    .map_err(|diagnostic| {
                        maka_host_runtime::application::HandlerError::Returned { diagnostic }
                    })?;
            let called = match reply.receipt {
                maka_plugin_core::operation::Receipt::Recorded {
                    outcome:
                        maka_plugin_core::operation::OperationOutcome::Returned {
                            result: maka_plugin_core::operation::OperationResult::Success { value },
                        },
                    ..
                } => value,
                other => {
                    return Err(maka_host_runtime::application::HandlerError::Returned {
                        diagnostic: format!("unexpected tool receipt: {other:?}"),
                    });
                }
            };
            Ok(HandlerValue::Json(
                json!({ "listed": listed, "called": called }),
            ))
        })
    }
}

#[tokio::test]
async fn management_install_and_auto_wire_host_ui_and_tool_provider_entries() {
    tokio::time::timeout(Duration::from_secs(25), async {
        let backend_pkg = make_package(
            "test.backend",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {                        implementation: "test.backend.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "backend".into(),
                        Export {
                            contract: backend_contract(),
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

        let mgmt_pkg = make_package(
            "test.management",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_host_runtime::application::management::DEPLOYMENT_MANAGER
                            .into(),
                    },
                    configuration: json!({"type": "object", "properties": {}, "additionalProperties": false}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "Management".into(),
                        Export {
                            contract: maka_plugin_core::deployment::management::deployment_manager_contract(),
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

        let agent_pkg = make_package(
            "test.agent",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.agent.probe".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "toolProviders".into(),
                        Import {
                            contract: tool_provider_contract(),
                            cardinality: Cardinality::Many { min: 0, max: 32 },
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "agent".into(),
                        Export {
                            contract: agent_probe_contract(),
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
                            "management".into(),
                            Import {
                                contract: maka_plugin_core::deployment::management::deployment_manager_contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "agent".into(),
                            Import {
                                contract: agent_probe_contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::from([(
                        "gateway".into(),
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

        let pings = Arc::new(AtomicUsize::new(0));
        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.backend.native".into(),
                Arc::new(move |_, _| {
                    let pings = pings.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "backend".into(),
                                Published {
                                    contract: backend_contract(),
                                    value: Arc::new(BackendHandler { pings }) as Arc<dyn Handler>,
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
                "test.agent.probe".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "agent".into(),
                                Published {
                                    contract: agent_probe_contract(),
                                    value: Arc::new(AgentProbeHandler) as Arc<dyn Handler>,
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
                            exports: Ok(BTreeMap::from([(
                                "gateway".into(),
                                Published {
                                    contract: gateway_contract(),
                                    value: Arc::new(EmptyHandler) as Arc<dyn Handler>,
                                },
                            )])),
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
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "backend": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": backend_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "management": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": mgmt_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "agent": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": agent_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "management": [{"kind": "instance", "path": ["management"], "export": "Management"}],
                                "agent": [{"kind": "instance", "path": ["agent"], "export": "agent"}]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![backend_pkg, mgmt_pkg, agent_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "management": {
                    "consumer": [gateway_key],
                    "import": "management",
                    "grant": {
                        "methods": ["read", "instances", "installSource", "packageSettings", "bindingCandidates", "editComposition", "setEnabled"],
                        "recovery": false
                    }
                },
                "agent": {
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": ["runProviderTool"],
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

        let mut client = Client::connect(&address, None).await.unwrap();

        async fn call_query(client: &Client, endpoint: &str, method: &str, input: Value) -> Value {
            let mut call = client
                .call(endpoint, method.into(), input, Default::default())
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Finished { result, cleanup } => {
                    cleanup.unwrap();
                    result.unwrap()
                }
                other => panic!("unexpected query reply: {other:?}"),
            }
        }

        async fn call_mutation(client: &Client, endpoint: &str, method: &str, input: Value) -> Value {
            let mut call = client
                .call(endpoint, method.into(), input, Default::default())
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Prepared { .. } => {}
                other => panic!("expected Prepared reply, got {other:?}"),
            }
            match call.confirm(Value::Null).await.unwrap() {
                Reply::Mutation { reply, cleanup } => {
                    cleanup.unwrap();
                    match reply.receipt {
                        maka_plugin_core::operation::Receipt::Recorded {
                            outcome:
                                maka_plugin_core::operation::OperationOutcome::Returned {
                                    result:
                                        maka_plugin_core::operation::OperationResult::Success {
                                            value,
                                        },
                                },
                            ..
                        } => value,
                        other => panic!("unexpected mutation receipt: {other:?}"),
                    }
                }
                other => panic!("unexpected mutation reply: {other:?}"),
            }
        }

        let initial = call_query(&client, "management", "read", json!({})).await;
        let rev0 = initial["source"]["reference"]["revision"].as_u64().unwrap();

        let community_decl = Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::JavaScript {
                    module: "host.mjs".into(),
                    realm: Realm::Dedicated,
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([(
                    "backend".into(),
                    Import {
                        contract: backend_contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::from([
                    (
                        "service".into(),
                        Export {
                            contract: community_service_contract(),
                            availability: Availability::Required,
                        },
                    ),
                    (
                        "tools".into(),
                        Export {
                            contract: tool_provider_contract(),
                            availability: Availability::Required,
                        },
                    ),
                ]),
            }),
            hosts: BTreeMap::new(),
            ui: Some(maka_plugin_core::package::UiEntry {
                module: "ui.js".into(),
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([
                    (
                        "own".into(),
                        Import {
                            contract: community_service_contract(),
                            cardinality: Cardinality::One,
                        },
                    ),
                    (
                        "backend".into(),
                        Import {
                            contract: backend_contract(),
                            cardinality: Cardinality::One,
                        },
                    ),
                ]),
                contributions: BTreeMap::new(),
                desktop_capabilities: Vec::new(),
            }),
            composition: None,
        };
        let community_manifest = json!({
            "schemaVersion": 1,
            "id": "community.open-artifacts-demo",
            "displayName": "Open Artifacts Demo",
            "description": "Host + UI + ToolProvider test package",
            "application": community_decl,
        });
        let community_host_js = format!(
            r#"
            const SVC = {svc};
            const TOOLS = {tools};
            export async function activate() {{
                return {{
                    service: {{ contract: SVC, service: ['service'] }},
                    tools: {{ contract: TOOLS, service: ['tools'] }},
                }};
            }}
            export const service = {{
                async hello(input) {{
                    return {{ greeted: input }};
                }},
            }};
            export const tools = {{
                async listTools() {{
                    return {{
                        tools: [{{
                            name: 'DemoArtifact',
                            description: 'Create demo artifact',
                            inputSchema: {{ type: 'object' }},
                        }}],
                    }};
                }},
                async callTool(input, _obs, context) {{
                    const ping = await context.invoke({{
                        operation: 'call',
                        import: 'backend',
                        method: 'ping',
                        input: {{ tool: input.name, session: input.sessionId }},
                    }});
                    return {{ content: {{ ping, args: input.arguments }}, isError: false }};
                }},
            }};
            "#,
            svc = serde_json::to_string(&community_service_contract()).unwrap(),
            tools = serde_json::to_string(&tool_provider_contract()).unwrap(),
        );

        let installed = call_mutation(
            &client,
            "management",
            "installSource",
            json!({
                "expectedRevision": rev0,
                "files": {
                    "maka.extension.json": serde_json::to_string(&community_manifest).unwrap(),
                    "host.mjs": community_host_js,
                    "ui.js": "export default {};"
                }
            }),
        )
        .await;
        assert_eq!(installed["status"], json!("committed"));
        assert_eq!(
            installed["value"]["entries"],
            json!({"host": true, "ui": true, "composition": false})
        );
        let source_after_install = installed["value"]["source"].clone();
        let pkg_ref = installed["value"]["package"].clone();

        // Host packageSettings returns both imports and exports (including ToolProvider).
        let host_settings = call_query(
            &client,
            "management",
            "packageSettings",
            json!({
                "source": source_after_install,
                "package": pkg_ref,
                "usePackage": "host",
                "path": [],
                "changes": []
            }),
        )
        .await;
        assert_eq!(host_settings["imports"].as_array().unwrap().len(), 1);
        let host_exports = host_settings["exports"].as_array().unwrap();
        assert!(host_exports.iter().any(|e| e["name"] == "tools" && e["contract"] == "maka.agent.ToolProvider" && e["version"] == 1));
        assert!(host_exports.iter().any(|e| e["name"] == "service" && e["contract"] == "test.Community" && e["version"] == 1));

        // UI packageSettings returns UI entry imports (previously omitted).
        let ui_settings = call_query(
            &client,
            "management",
            "packageSettings",
            json!({
                "source": source_after_install,
                "package": pkg_ref,
                "usePackage": "ui",
                "path": [],
                "changes": []
            }),
        )
        .await;
        let ui_imports = ui_settings["imports"].as_array().unwrap();
        assert!(ui_imports.iter().any(|i| i["name"] == "own" && i["contract"] == "test.Community" && i["version"] == 1));
        assert!(ui_imports.iter().any(|i| i["name"] == "backend" && i["contract"] == "test.Backend" && i["version"] == 1));

        // bindingCandidates supports PackageUse::Ui.
        let ui_backend_candidates = call_query(
            &client,
            "management",
            "bindingCandidates",
            json!({
                "source": source_after_install,
                "consumer": { "kind": "package", "package": pkg_ref, "usePackage": "ui" },
                "import": "backend",
                "includePackages": false
            }),
        )
        .await;
        let candidates = ui_backend_candidates["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0]["target"],
            json!({"kind": "instance", "path": ["backend"], "export": "backend"})
        );

        // Atomically insert host + ui (wired to host + backend) and append ToolProvider into agent.
        let rev1 = source_after_install["revision"].as_u64().unwrap();
        let edited = call_mutation(
            &client,
            "management",
            "editComposition",
            json!({
                "expectedRevision": rev1,
                "edits": [
                    {
                        "kind": "insert",
                        "name": "community-demo",
                        "package": pkg_ref,
                        "usePackage": "host",
                        "settings": [],
                        "bindings": {
                            "backend": [{"kind": "instance", "path": ["backend"], "export": "backend"}]
                        }
                    },
                    {
                        "kind": "insert",
                        "name": "community-demo-ui",
                        "package": pkg_ref,
                        "usePackage": "ui",
                        "settings": [],
                        "bindings": {
                            "own": [{"kind": "instance", "path": ["community-demo"], "export": "service"}],
                            "backend": [{"kind": "instance", "path": ["backend"], "export": "backend"}]
                        }
                    },
                    {
                        "kind": "update",
                        "name": "agent",
                        "configuration": {},
                        "bindings": {
                            "toolProviders": [{"kind": "instance", "path": ["community-demo"], "export": "tools"}]
                        }
                    }
                ]
            }),
        )
        .await;
        assert_eq!(edited["status"], json!("committed"));

        let probe_res = loop {
            client.refresh().await.unwrap();
            let mut call = client
                .call(
                    "agent",
                    "runProviderTool".into(),
                    json!({"name": "DemoArtifact", "arguments": {"title": "chart"}}),
                    Default::default(),
                )
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Finished {
                    result: Ok(val),
                    cleanup,
                } => {
                    cleanup.unwrap();
                    if val["listed"]["tools"].as_array().is_some_and(|t| !t.is_empty()) {
                        break val;
                    }
                }
                Reply::Finished {
                    result: Err(err),
                    cleanup,
                } if err == "unknown request import provider"
                    || err == "Host request was revoked" =>
                {
                    cleanup.unwrap();
                }
                Reply::BindingRetired { cleanup, .. } => {
                    cleanup.unwrap();
                }
                other => panic!("unexpected query reply: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(probe_res["listed"]["tools"][0]["name"], json!("DemoArtifact"));
        assert_eq!(
            probe_res["called"]["content"]["args"],
            json!({"title": "chart"})
        );
        assert_eq!(
            probe_res["called"]["content"]["ping"]["echo"],
            json!({"tool": "DemoArtifact", "session": "sess-1"})
        );

        // Disabling community-demo-ui then community-demo must succeed even while
        // agent.toolProviders keeps its wiring to community-demo, and re-enabling restores it.
        let mut all_instances = Vec::new();
        let first_page = call_query(&client, "management", "instances", json!({"kind": "start"})).await;
        let inst_source = first_page["source"].clone();
        all_instances.extend(first_page["instances"].as_array().unwrap().iter().cloned());
        let mut after = first_page["next"].clone();
        while !after.is_null() {
            let next_page = call_query(
                &client,
                "management",
                "instances",
                json!({"kind": "continue", "source": inst_source, "after": after}),
            )
            .await;
            all_instances.extend(next_page["instances"].as_array().unwrap().iter().cloned());
            after = next_page["next"].clone();
        }
        let ui_id = all_instances
            .iter()
            .find(|i| i["path"] == json!(["community-demo-ui"]))
            .unwrap()["instance"]
            .clone();
        let host_id = all_instances
            .iter()
            .find(|i| i["path"] == json!(["community-demo"]))
            .unwrap()["instance"]
            .clone();
        // Atomically disable Host + paired UI in one revision while agent.toolProviders keeps its wiring.
        let rev2 = edited["value"]["revision"].as_u64().unwrap();
        let disabled_pair = call_mutation(
            &client,
            "management",
            "setEnabled",
            json!({
                "expectedRevision": rev2,
                "instance": host_id,
                "enabled": false,
                "related": [ui_id]
            }),
        )
        .await;
        assert_eq!(disabled_pair["status"], json!("committed"));
        let rev3 = disabled_pair["value"]["revision"].as_u64().unwrap();
        let reenabled_pair = call_mutation(
            &client,
            "management",
            "setEnabled",
            json!({
                "expectedRevision": rev3,
                "instance": host_id,
                "enabled": true,
                "related": [ui_id]
            }),
        )
        .await;
        assert_eq!(reenabled_pair["status"], json!("committed"));

        // Re-enabled agent activation reconciles asynchronously; retry across BindingRetired.
        let restored = loop {
            client.refresh().await.unwrap();
            let mut call = client
                .call(
                    "agent",
                    "runProviderTool".into(),
                    json!({"name": "DemoArtifact", "arguments": {"title": "after-reenable"}}),
                    Default::default(),
                )
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Finished {
                    result: Ok(val),
                    cleanup,
                } => {
                    cleanup.unwrap();
                    if val["listed"]["tools"].as_array().is_some_and(|t| !t.is_empty()) {
                        break val;
                    }
                }
                Reply::Finished {
                    result: Err(err),
                    cleanup,
                } if err == "unknown request import provider"
                    || err == "Host request was revoked" =>
                {
                    cleanup.unwrap();
                }
                Reply::BindingRetired { cleanup, .. } => {
                    cleanup.unwrap();
                }
                other => panic!("unexpected query reply: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(
            restored["called"]["content"]["args"],
            json!({"title": "after-reenable"})
        );

        drop(client);
        stop.cancel();
        server.await.unwrap().unwrap();
        store.drain().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn js_host_hardening_noisy_process_kill_concurrent_subscription_close_and_receipt_recovery_grant()
 {
    tokio::time::timeout(Duration::from_secs(20), async {
        let slow_contract = Contract {
            name: "test.SlowBackend".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    ("stalledStream".into(), method(MethodMode::Subscription)),
                    ("mutateOnce".into(), method(MethodMode::Mutation)),
                    ("slowMutate".into(), method(MethodMode::Mutation)),
                ]),
            },
        };
        let plugin_contract = Contract {
            name: "test.HardeningPlugin".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    ("killNoisyProcess".into(), method(MethodMode::Query)),
                    ("slowReadNormalExit".into(), method(MethodMode::Query)),
                    ("closeBlockedStream".into(), method(MethodMode::Query)),
                    ("cancelProgresslessMutation".into(), method(MethodMode::Query)),
                    ("leakRequestStream".into(), method(MethodMode::Query)),
                ]),
            },
        };
        let receipts_contract = maka_plugin_core::operation::receipt_reader_contract();

        let slow_pkg = make_package(
            "test.slow",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.slow.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "slow".into(),
                        Export {
                            contract: slow_contract.clone(),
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

        let receipts_pkg = make_package(
            "test.receipts",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_host_runtime::application::operations::RECEIPT_READER.into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "Receipts".into(),
                        Export {
                            contract: receipts_contract.clone(),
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

        let js_source = format!(
            r#"
            const CONTRACT = {contract};
            export async function activate() {{
                return {{ plugin: {{ contract: CONTRACT, service: ['service'] }} }};
            }}
            export const service = {{
                async killNoisyProcess(input, _obs, context) {{
                    const {{ processId }} = await context.invoke({{
                        operation: 'processSpawn',
                        command: input.cmd,
                        args: input.args,
                    }});
                    // Give the child time to fill stdout beyond the bounded 64-item channel.
                    await new Promise((r) => setTimeout(r, 80));
                    await context.invoke({{ operation: 'processKill', processId }});
                    return {{ killed: true }};
                }},
                async slowReadNormalExit(input, _obs, context) {{
                    const {{ processId }} = await context.invoke({{
                        operation: 'processSpawn',
                        command: input.cmd,
                        args: input.args,
                    }});
                    // Let the short-lived child fill stdout and exit before JS starts draining.
                    await new Promise((r) => setTimeout(r, 120));
                    let out = '';
                    let exitEvent = null;
                    while (true) {{
                        const ev = await context.invoke({{
                            operation: 'processRead',
                            processId,
                        }});
                        if (ev.kind === 'stdout') out += ev.data;
                        else if (ev.kind === 'exit') {{
                            exitEvent = ev;
                            break;
                        }}
                    }}
                    const lines = out.trim().split(/\r?\n/).filter(Boolean);
                    return {{ lineCount: lines.length, exit: exitEvent }};
                }},
                async closeBlockedStream(_input, _obs, context) {{
                    const {{ subscriptionId }} = await context.invoke({{
                        operation: 'subscribe',
                        import: 'slow',
                        method: 'stalledStream',
                        input: null,
                    }});
                    const nextPromise = context.invoke({{
                        operation: 'subscriptionNext',                        subscriptionId,
                    }});
                    await new Promise((r) => setTimeout(r, 40));
                    await context.invoke({{
                        operation: 'subscriptionClose',
                        subscriptionId,
                    }});
                    const step = await nextPromise;
                    return {{ done: step.done }};
                }},
                async cancelProgresslessMutation(_input, _obs, context) {{
                    const {{ mutationId }} = await context.invoke({{
                        operation: 'beginMutation',
                        import: 'slow',
                        method: 'slowMutate',
                        input: null,
                        operationId: crypto.randomUUID(),
                        recovery: null,
                    }});
                    const nextPromise = context.invoke({{
                        operation: 'mutationNext',
                        mutationId,
                    }});
                    await new Promise((r) => setTimeout(r, 40));
                    await context.invoke({{
                        operation: 'mutationCancel',
                        mutationId,
                    }});
                    const settled = await nextPromise;
                    return {{ kind: settled.kind }};
                }},
                async leakRequestStream(_input, _obs, context) {{
                    // Fire without awaiting to exercise the open-vs-return cleanup race.
                    void context.invoke({{
                        operation: 'subscribe',
                        import: 'slow',
                        method: 'stalledStream',
                        input: null,
                    }}).catch(() => {{}});
                    return {{ leaked: true }};
                }},
            }};
            "#,
            contract = serde_json::to_string(&plugin_contract).unwrap()
        );
        let plugin_pkg = make_package(
            "test.hardening.plugin",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::JavaScript {
                        module: "host.mjs".into(),
                        realm: Realm::Dedicated,
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "slow".into(),
                        Import {
                            contract: slow_contract.clone(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "plugin".into(),
                        Export {
                            contract: plugin_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("host.mjs", &js_source)],
        );

        let gateway_pkg = make_package(
            "test.hardening.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway.native".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            "plugin".into(),
                            Import {
                                contract: plugin_contract.clone(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "slow".into(),
                            Import {
                                contract: slow_contract.clone(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "receipts".into(),
                            Import {
                                contract: receipts_contract,
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::from([(
                        "gateway".into(),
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

        struct SlowHandler;
        impl Handler for SlowHandler {
            fn call(
                &self,
                method: String,
                _input: Value,
                context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
            {
                Box::pin(async move {
                    match method.as_str() {
                        "stalledStream" => {
                            context.scope().cancellation.cancelled().await;
                            Err(maka_host_runtime::application::HandlerError::Returned {
                                diagnostic: "Host request was revoked".into(),
                            })
                        }
                        "mutateOnce" => Ok(HandlerValue::Json(json!({"mutated": true}))),
                        "slowMutate" => {
                            context.scope().cancellation.cancelled().await;
                            Ok(HandlerValue::Json(json!({"cancelled": true})))
                        }
                        other => Err(maka_host_runtime::application::HandlerError::Returned {
                            diagnostic: format!("unexpected method: {other}"),
                        }),
                    }
                })
            }
        }

        let mut native = NativeRegistry::default();
        let slow_contract_clone = slow_contract.clone();
        native
            .insert(
                "test.slow.native".into(),
                Arc::new(move |_, _| {
                    let slow_contract_clone = slow_contract_clone.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "slow".into(),
                                Published {
                                    contract: slow_contract_clone,
                                    value: Arc::new(SlowHandler) as Arc<dyn Handler>,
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
                            exports: Ok(BTreeMap::from([(
                                "gateway".into(),
                                Published {
                                    contract: gateway_contract(),
                                    value: Arc::new(EmptyHandler) as Arc<dyn Handler>,
                                },
                            )])),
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
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "slow": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": slow_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "receipts": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": receipts_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "plugin": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": plugin_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "slow": [{"kind": "instance", "path": ["slow"], "export": "slow"}]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "plugin": [{"kind": "instance", "path": ["plugin"], "export": "plugin"}],
                                "slow": [{"kind": "instance", "path": ["slow"], "export": "slow"}],
                                "receipts": [{"kind": "instance", "path": ["receipts"], "export": "Receipts"}]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![slow_pkg, receipts_pkg, plugin_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "plugin": {
                    "consumer": [gateway_key],
                    "import": "plugin",
                    "grant": {
                        "methods": ["killNoisyProcess", "slowReadNormalExit", "closeBlockedStream", "cancelProgresslessMutation", "leakRequestStream"],
                        "recovery": false
                    }
                },
                "slow": {
                    "consumer": [gateway_key],
                    "import": "slow",
                    "grant": {
                        "methods": ["mutateOnce"],
                        "recovery": false
                    }
                },
                "receipts_denied": {
                    "consumer": [gateway_key],
                    "import": "receipts",
                    "grant": {
                        "methods": ["read"],
                        "recovery": false
                    }
                },
                "receipts_allowed": {
                    "consumer": [gateway_key],
                    "import": "receipts",
                    "grant": {
                        "methods": ["read"],
                        "recovery": true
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

        async fn call_query(client: &Client, endpoint: &str, method: &str, input: Value) -> Value {
            let mut call = client
                .call(endpoint, method.into(), input, Default::default())
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Finished { result, cleanup } => {
                    cleanup.unwrap();
                    result.unwrap()
                }
                other => panic!("unexpected query reply: {other:?}"),
            }
        }

        // 1. B1: ReceiptReader must honor endpoint recovery grant (denied when false, recorded when true).
        let mut mutation_call = client
            .call("slow", "mutateOnce".into(), Value::Null, Default::default())
            .await
            .unwrap();
        mutation_call.start().await.unwrap();
        assert!(matches!(
            mutation_call.receive().await.unwrap(),
            Reply::Prepared { .. }
        ));
        let recovery_ref = match mutation_call.confirm(Value::Null).await.unwrap() {
            Reply::Mutation { reply, cleanup } => {
                cleanup.unwrap();
                reply.reference
            }
            other => panic!("unexpected mutation reply: {other:?}"),
        };
        let denied_receipt = call_query(
            &client,
            "receipts_denied",
            "read",
            serde_json::to_value(&recovery_ref).unwrap(),
        )
        .await;
        assert_eq!(denied_receipt["receipt"]["kind"], json!("unavailable"));
        assert!(
            denied_receipt["receipt"]["diagnostic"]
                .as_str()
                .unwrap_or("")
                .contains("not granted"),
            "ReceiptReader with recovery:false must reject peer recovery: {denied_receipt}"
        );
        let allowed_receipt = call_query(
            &client,
            "receipts_allowed",
            "read",
            serde_json::to_value(&recovery_ref).unwrap(),
        )
        .await;
        assert_eq!(allowed_receipt["receipt"]["kind"], json!("recorded"));

        // 2. B3: Killing a noisy child whose stdout exceeds the 64-chunk buffer must not deadlock.
        #[cfg(unix)]
        let (noisy_cmd, noisy_args) = (
            "sh",
            vec![
                "-c",
                "i=0; while [ $i -lt 200 ]; do echo line-$i; i=$((i+1)); done; sleep 30",
            ],
        );
        #[cfg(windows)]
        let (noisy_cmd, noisy_args) = (
            "cmd",
            vec!["/C", "for /L %i in (1,1,200) do @echo line-%i && ping -n 30 127.0.0.1 >nul"],
        );
        let kill_res = call_query(
            &client,
            "plugin",
            "killNoisyProcess",
            json!({ "cmd": noisy_cmd, "args": noisy_args }),
        )
        .await;
        assert_eq!(kill_res["killed"], json!(true));

        // 2b. Normal child exit writing >600 KiB (>64 x 8 KiB chunks) must deliver all
        // output and exit code 0 intact without truncation or lost Exit status.
        #[cfg(unix)]
        let (exit_cmd, exit_args) = (
            "sh",
            vec![
                "-c",
                r#"pad=$(printf '%0512d' 0); i=0; while [ $i -lt 1300 ]; do printf 'row-%d-%s
' $i "$pad"; i=$((i+1)); done"#,
            ],
        );
        #[cfg(windows)]
        let (exit_cmd, exit_args) = (
            "cmd",
            vec!["/C", "for /L %i in (1,1,1300) do @echo row-%i"],
        );
        let exit_res = call_query(
            &client,
            "plugin",
            "slowReadNormalExit",
            json!({ "cmd": exit_cmd, "args": exit_args }),
        )
        .await;
        assert_eq!(exit_res["lineCount"], json!(1300));
        assert_eq!(exit_res["exit"]["code"], json!(0));
        assert_eq!(exit_res["exit"]["success"], json!(true));

        // 3. Concurrent subscriptionClose unblocks subscriptionNext and ignores upstream revoke error.
        let close_res = call_query(&client, "plugin", "closeBlockedStream", Value::Null).await;
        assert_eq!(close_res["done"], json!(true));

        // 3b. Concurrent mutationCancel cancels a progress-less mutation while mutationNext awaits settlement.
        let mut_res =
            call_query(&client, "plugin", "cancelProgresslessMutation", Value::Null).await;
        assert_eq!(mut_res["kind"], json!("finished"));

        // 4. Un-awaited subscribe racing with handler return must not hang host shutdown.
        let leak_res = call_query(&client, "plugin", "leakRequestStream", Value::Null).await;
        assert_eq!(leak_res["leaked"], json!(true));

        drop(client);
        stop.cancel();
        server.await.unwrap().unwrap();
        store.drain().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn multi_host_package_install_wires_acyclic_dag_and_toggles_atomically() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let store_contract = || Contract {
            name: "test.ArtifactsStore".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([("save".into(), method(MethodMode::Query))]),
            },
        };
        let bridge_contract = || Contract {
            name: "test.ArtifactsBridge".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([("generate".into(), method(MethodMode::Query))]),
            },
        };
        let agent_contract = || Contract {
            name: "test.Agent".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    ("runProviderTool".into(), method(MethodMode::Query)),
                    (
                        "sample".into(),
                        Method {
                            progress: Some(json!({"type": "object"}).into()),
                            ..method(MethodMode::Mutation)
                        },
                    ),
                ]),
            },
        };
        let tool_provider_contract = || Contract {
            name: "maka.agent.ToolProvider".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    ("listTools".into(), method(MethodMode::Query)),
                    ("callTool".into(), method(MethodMode::Mutation)),
                ]),
            },
        };

        let mgmt_pkg = make_package(
            "test.management",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: maka_host_runtime::application::management::DEPLOYMENT_MANAGER
                            .into(),
                    },
                    configuration: json!({"type": "object", "properties": {}, "additionalProperties": false}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "Management".into(),
                        Export {
                            contract: maka_plugin_core::deployment::management::deployment_manager_contract(),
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

        let agent_js = format!(
            r#"
            const CONTRACT = {contract};
            export async function activate() {{
                return {{ agent: {{ contract: CONTRACT, service: ['agent'] }} }};
            }}
            export const agent = {{
                async runProviderTool(input, _obs, context) {{
                    const listed = await context.invoke({{
                        operation: 'call',
                        import: 'toolProviders',
                        method: 'listTools',
                        input: {{}},
                    }});
                    const called = await context.invoke({{
                        operation: 'mutate',
                        import: 'toolProviders',
                        method: 'callTool',
                        operationId: '00000000-0000-4000-8000-' + String(Math.floor(Math.random() * 1e12)).padStart(12, '0'),
                        input: {{
                            name: input.name,
                            arguments: input.arguments,
                            sessionId: 'sess-multi',
                            workspace: null,
                        }},
                    }});
                    const value = called.receipt.outcome.result.value;
                    return {{ listed, called: value }};
                }},
                async sample(input, _obs, context) {{
                    await context.invoke({{ operation: 'emit', value: {{ text: 'hello ' }} }});
                    await context.invoke({{ operation: 'emit', value: {{ text: input.topic }} }});
                    return {{ text: 'hello ' + input.topic }};
                }},
            }};
            "#,
            contract = serde_json::to_string(&agent_contract()).unwrap(),
        );
        let agent_pkg = make_package(
            "test.agent",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::JavaScript {
                        module: "agent.mjs".into(),
                        realm: Realm::Dedicated,
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "toolProviders".into(),
                        Import {
                            contract: tool_provider_contract(),
                            cardinality: Cardinality::Many { min: 0, max: 32 },
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "agent".into(),
                        Export {
                            contract: agent_contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![("agent.mjs", agent_js.as_str())],
        );

        let probe_contract = || Contract {
            name: "test.BridgeProbe".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([("generate".into(), method(MethodMode::Query))]),
            },
        };
        let gateway_pkg = make_package(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            "management".into(),
                            Import {
                                contract: maka_plugin_core::deployment::management::deployment_manager_contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "agent".into(),
                            Import {
                                contract: agent_contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                        (
                            "bridge".into(),
                            Import {
                                contract: bridge_contract(),
                                cardinality: Cardinality::Many { min: 0, max: 32 },
                            },
                        ),
                        (
                            "probe".into(),
                            Import {
                                contract: probe_contract(),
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
        let probe_pkg = make_package(
            "test.probe",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::JavaScript {
                        module: "probe.mjs".into(),
                        realm: Realm::Dedicated,
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "bridge".into(),
                        Import {
                            contract: bridge_contract(),
                            cardinality: Cardinality::Many { min: 0, max: 32 },
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "probe".into(),
                        Export {
                            contract: probe_contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
            vec![(
                "probe.mjs",
                &format!(
                    r#"
                    const PROBE = {probe};
                    export async function activate() {{
                        return {{ probe: {{ contract: PROBE, service: ['probe'] }} }};
                    }}
                    export const probe = {{
                        async generate(input, _obs, context) {{
                            return await context.invoke({{
                                operation: 'call',
                                import: 'bridge',
                                method: 'generate',
                                input,
                            }});
                        }},
                    }};
                    "#,
                    probe = serde_json::to_string(&probe_contract()).unwrap(),
                ),
            )],
        );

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
        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.gateway".into(),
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
        let gateway_key = Uuid::from_u128(10);
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "management": {
                            "key": Uuid::from_u128(11),
                            "package": { "source": "pinned", "package": mgmt_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "agent": {
                            "key": Uuid::from_u128(12),
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "probe": {
                            "key": Uuid::from_u128(13),
                            "package": { "source": "pinned", "package": probe_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "management": [{"kind": "instance", "path": ["management"], "export": "Management"}],
                                "agent": [{"kind": "instance", "path": ["agent"], "export": "agent"}],
                                "probe": [{"kind": "instance", "path": ["probe"], "export": "probe"}]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![mgmt_pkg, agent_pkg, probe_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "management": {
                    "consumer": [gateway_key],
                    "import": "management",
                    "grant": {
                        "methods": ["read", "instances", "installSource", "packageSettings", "bindingCandidates", "editComposition", "setEnabled"],
                        "recovery": false
                    }
                },
                "agent": {
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": ["runProviderTool", "sample"],
                        "recovery": false
                    }
                },
                "bridge": {
                    "consumer": [gateway_key],
                    "import": "probe",
                    "grant": {
                        "methods": ["generate"],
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

        let mut client = Client::connect(&address, None).await.unwrap();

        async fn call_query(client: &Client, endpoint: &str, method: &str, input: Value) -> Value {
            let mut call = client
                .call(endpoint, method.into(), input, Default::default())
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Finished { result, cleanup } => {
                    cleanup.unwrap();
                    result.unwrap()
                }
                other => panic!("unexpected query reply: {other:?}"),
            }
        }

        async fn call_mutation(client: &Client, endpoint: &str, method: &str, input: Value) -> Value {
            let mut call = client
                .call(endpoint, method.into(), input, Default::default())
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Prepared { .. } => {}
                other => panic!("expected Prepared reply, got {other:?}"),
            }
            match call.confirm(Value::Null).await.unwrap() {
                Reply::Mutation { reply, cleanup } => {
                    cleanup.unwrap();
                    match reply.receipt {
                        maka_plugin_core::operation::Receipt::Recorded {
                            outcome:
                                maka_plugin_core::operation::OperationOutcome::Returned {
                                    result:
                                        maka_plugin_core::operation::OperationResult::Success {
                                            value,
                                        },
                                },
                            ..
                        } => value,
                        other => panic!("unexpected mutation receipt: {other:?}"),
                    }
                }
                other => panic!("unexpected mutation reply: {other:?}"),
            }
        }

        let initial = call_query(&client, "management", "read", json!({})).await;
        let rev0 = initial["source"]["reference"]["revision"].as_u64().unwrap();

        let multi_decl = Declaration {
            host: None,
            hosts: BTreeMap::from([
                (
                    "tools".into(),
                    EntryDeclaration {
                        implementation: Implementation::JavaScript {
                            module: "tools.mjs".into(),
                            realm: Realm::Dedicated,
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([
                            (
                                "tools".into(),
                                Export {
                                    contract: tool_provider_contract(),
                                    availability: Availability::Required,
                                },
                            ),
                            (
                                "store".into(),
                                Export {
                                    contract: store_contract(),
                                    availability: Availability::Required,
                                },
                            ),
                        ]),
                    },
                ),
                (
                    "bridge".into(),
                    EntryDeclaration {
                        implementation: Implementation::JavaScript {
                            module: "bridge.mjs".into(),
                            realm: Realm::Dedicated,
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([
                            (
                                "agent".into(),
                                Import {
                                    contract: agent_contract(),
                                    cardinality: Cardinality::One,
                                },
                            ),
                            (
                                "store".into(),
                                Import {
                                    contract: store_contract(),
                                    cardinality: Cardinality::One,
                                },
                            ),
                        ]),
                        exports: BTreeMap::from([(
                            "bridge".into(),
                            Export {
                                contract: bridge_contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    },
                ),
            ]),
            ui: Some(maka_plugin_core::package::UiEntry {
                module: "ui.js".into(),
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([
                    (
                        "bridge".into(),
                        Import {
                            contract: bridge_contract(),
                            cardinality: Cardinality::One,
                        },
                    ),
                    (
                        "store".into(),
                        Import {
                            contract: store_contract(),
                            cardinality: Cardinality::One,
                        },
                    ),
                ]),
                contributions: BTreeMap::new(),
                desktop_capabilities: Vec::new(),
            }),
            composition: None,
        };
        let multi_manifest = json!({
            "schemaVersion": 1,
            "id": "community.open-artifacts",
            "displayName": "Open Artifacts",
            "description": "Multi-host acyclic DAG test package",
            "application": multi_decl,
        });
        let tools_js = format!(
            r#"
            const TOOLS = {tools};
            const STORE = {store};
            export async function activate() {{
                return {{
                    tools: {{ contract: TOOLS, service: ['tools'] }},
                    store: {{ contract: STORE, service: ['store'] }},
                }};
            }}
            export const tools = {{
                async listTools() {{
                    return {{
                        tools: [{{
                            name: 'CreateArtifact',
                            description: 'Create artifact',
                            inputSchema: {{ type: 'object' }},
                        }}],
                    }};
                }},
                async callTool(input) {{
                    return {{ content: {{ created: input.arguments.title }}, isError: false }};
                }},
            }};
            export const store = {{
                async save(input) {{
                    return {{ saved: input.text }};
                }},
            }};
            "#,
            tools = serde_json::to_string(&tool_provider_contract()).unwrap(),
            store = serde_json::to_string(&store_contract()).unwrap(),
        );
        let bridge_js = format!(
            r#"
            const BRIDGE = {bridge};
            export async function activate() {{
                return {{
                    bridge: {{ contract: BRIDGE, service: ['bridge'] }},
                }};
            }}
            export const bridge = {{
                async generate(input, _obs, context) {{
                    const {{ mutationId }} = await context.invoke({{
                        operation: 'beginMutation',
                        import: 'agent',
                        method: 'sample',
                        operationId: '00000000-0000-4000-8000-' + String(Math.floor(Math.random() * 1e12)).padStart(12, '0'),
                        input: {{ topic: input.topic }},
                    }});
                    const chunks = [];
                    let finalText = '';
                    for (;;) {{
                        const step = await context.invoke({{
                            operation: 'mutationNext',
                            mutationId,
                        }});
                        if (step.kind === 'progress') chunks.push(step.value.text);
                        if (step.kind === 'finished') {{
                            finalText = step.reply.receipt.outcome.result.value.text;
                            break;
                        }}
                    }}
                    const stored = await context.invoke({{
                        operation: 'call',
                        import: 'store',
                        method: 'save',
                        input: {{ text: finalText }},
                    }});
                    return {{ chunks, stored }};
                }},
            }};
            "#,
            bridge = serde_json::to_string(&bridge_contract()).unwrap(),
        );

        let installed = call_mutation(
            &client,
            "management",
            "installSource",
            json!({
                "expectedRevision": rev0,
                "files": {
                    "maka.extension.json": serde_json::to_string(&multi_manifest).unwrap(),
                    "tools.mjs": tools_js,
                    "bridge.mjs": bridge_js,
                    "ui.js": "export default {};"
                }
            }),
        )
        .await;
        assert_eq!(installed["status"], json!("committed"));
        assert_eq!(
            installed["value"]["entries"],
            json!({"host": false, "hosts": ["bridge", "tools"], "ui": true, "composition": false})
        );
        let source_after_install = installed["value"]["source"].clone();
        let pkg_ref = installed["value"]["package"].clone();

        // bindingCandidates(includePackages: true) exposes distinct hostEntry targets.
        let tp_candidates = call_query(
            &client,
            "management",
            "bindingCandidates",
            json!({
                "source": source_after_install,
                "consumer": { "kind": "root", "name": "agent" },
                "import": "toolProviders",
                "includePackages": true
            }),
        )
        .await;
        assert!(tp_candidates["candidates"].as_array().unwrap().iter().any(|c| {
            c["kind"] == "package"
                && c["package"] == pkg_ref
                && c["hostEntry"] == "tools"
                && c["export"] == "tools"
        }));

        let bridge_store_candidates = call_query(
            &client,
            "management",
            "bindingCandidates",
            json!({
                "source": source_after_install,
                "consumer": {
                    "kind": "package",
                    "package": pkg_ref,
                    "usePackage": { "hostEntry": "bridge" }
                },
                "import": "store",
                "includePackages": true
            }),
        )
        .await;
        assert!(bridge_store_candidates["candidates"].as_array().unwrap().iter().any(|c| {
            c["kind"] == "package"
                && c["package"] == pkg_ref
                && c["hostEntry"] == "tools"
                && c["export"] == "store"
        }));

        // Atomically insert tools + bridge + ui and wire agent.toolProviders + gateway.bridge.
        let rev1 = source_after_install["revision"].as_u64().unwrap();
        let edited = call_mutation(
            &client,
            "management",
            "editComposition",
            json!({
                "expectedRevision": rev1,
                "edits": [
                    {
                        "kind": "insert",
                        "name": "community-oa-tools",
                        "package": pkg_ref,
                        "usePackage": { "hostEntry": "tools" },
                        "settings": [],
                        "bindings": {}
                    },
                    {
                        "kind": "insert",
                        "name": "community-oa-bridge",
                        "package": pkg_ref,
                        "usePackage": { "hostEntry": "bridge" },
                        "settings": [],
                        "bindings": {
                            "agent": [{"kind": "instance", "path": ["agent"], "export": "agent"}],
                            "store": [{"kind": "instance", "path": ["community-oa-tools"], "export": "store"}]
                        }
                    },
                    {
                        "kind": "insert",
                        "name": "community-oa-ui",
                        "package": pkg_ref,
                        "usePackage": "ui",
                        "settings": [],
                        "bindings": {
                            "bridge": [{"kind": "instance", "path": ["community-oa-bridge"], "export": "bridge"}],
                            "store": [{"kind": "instance", "path": ["community-oa-tools"], "export": "store"}]
                        }
                    },
                    {
                        "kind": "update",
                        "name": "agent",
                        "configuration": {},
                        "bindings": {
                            "toolProviders": [{"kind": "instance", "path": ["community-oa-tools"], "export": "tools"}]
                        }
                    },
                    {
                        "kind": "update",
                        "name": "probe",
                        "configuration": {},
                        "bindings": {
                            "bridge": [{"kind": "instance", "path": ["community-oa-bridge"], "export": "bridge"}]
                        }
                    }
                ]
            }),
        )
        .await;
        assert_eq!(edited["status"], json!("committed"));
        let rev2 = edited["value"]["revision"].as_u64().unwrap();

        async fn call_query_ready(
            client: &mut Client,
            endpoint: &str,
            method: &str,
            input: Value,
        ) -> Value {
            loop {
                client.refresh().await.unwrap();
                let mut call = client
                    .call(endpoint, method.into(), input.clone(), Default::default())
                    .await
                    .unwrap();
                call.start().await.unwrap();
                match call.receive().await.unwrap() {
                    Reply::Finished {
                        result: Ok(val),
                        cleanup,
                    } => {
                        cleanup.unwrap();
                        return val;
                    }
                    Reply::Finished {
                        result: Err(_),
                        cleanup,
                    }
                    | Reply::BindingRetired { cleanup, .. } => {
                        cleanup.unwrap();
                    }
                    other => panic!("unexpected query reply: {other:?}"),
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        // Both directions across the DAG work live:
        // 1. agent -> tools (ToolProvider)
        let tool_res = call_query_ready(
            &mut client,
            "agent",
            "runProviderTool",
            json!({"name": "CreateArtifact", "arguments": {"title": "dashboard"}}),
        )
        .await;
        assert_eq!(tool_res["called"]["content"]["created"], json!("dashboard"));

        // 2. bridge -> agent.sample (streaming subscription) + bridge -> tools.store
        let gen_res =
            call_query_ready(&mut client, "bridge", "generate", json!({"topic": "artifacts"}))
                .await;
        assert_eq!(gen_res["chunks"], json!(["hello ", "artifacts"]));
        assert_eq!(gen_res["stored"]["saved"], json!("hello artifacts"));

        // Atomic multi-instance disable + re-enable via related.
        let mut all_instances = Vec::new();
        let first_page = call_query(&client, "management", "instances", json!({"kind": "start"})).await;
        let inst_source = first_page["source"].clone();
        all_instances.extend(first_page["instances"].as_array().unwrap().iter().cloned());
        let mut after = first_page["next"].clone();
        while !after.is_null() {
            let next_page = call_query(
                &client,
                "management",
                "instances",
                json!({"kind": "continue", "source": inst_source, "after": after}),
            )
            .await;
            all_instances.extend(next_page["instances"].as_array().unwrap().iter().cloned());
            after = next_page["next"].clone();
        }
        let find_id = |name: &str| {
            all_instances
                .iter()
                .find(|item| item["path"] == json!([name]))
                .unwrap()["instance"]
                .clone()
        };
        let find_use_package = |name: &str| {
            all_instances
                .iter()
                .find(|item| item["path"] == json!([name]))
                .unwrap()["usePackage"]
                .clone()
        };
        assert_eq!(
            find_use_package("community-oa-tools"),
            json!({"hostEntry": "tools"})
        );
        assert_eq!(
            find_use_package("community-oa-bridge"),
            json!({"hostEntry": "bridge"})
        );
        assert_eq!(find_use_package("community-oa-ui"), json!("ui"));
        let tools_id = find_id("community-oa-tools");
        let bridge_id = find_id("community-oa-bridge");
        let ui_id = find_id("community-oa-ui");

        let disabled = call_mutation(
            &client,
            "management",
            "setEnabled",
            json!({
                "expectedRevision": rev2,
                "instance": tools_id,
                "enabled": false,
                "related": [bridge_id, ui_id]
            }),
        )
        .await;
        assert_eq!(disabled["status"], json!("committed"));
        let rev3 = disabled["value"]["revision"].as_u64().unwrap();

        let reenabled = call_mutation(
            &client,
            "management",
            "setEnabled",
            json!({
                "expectedRevision": rev3,
                "instance": tools_id,
                "enabled": true,
                "related": [bridge_id, ui_id]
            }),
        )
        .await;
        assert_eq!(reenabled["status"], json!("committed"));

        // After re-enable, wait across asynchronous BindingRetired reconciliation.
        let restored = loop {
            client.refresh().await.unwrap();
            let mut call = client
                .call(
                    "bridge",
                    "generate".into(),
                    json!({"topic": "reborn"}),
                    Default::default(),
                )
                .await
                .unwrap();
            call.start().await.unwrap();
            match call.receive().await.unwrap() {
                Reply::Finished {
                    result: Ok(val),
                    cleanup,
                } => {
                    cleanup.unwrap();
                    break val;
                }
                Reply::Finished {
                    result: Err(_),
                    cleanup,
                }
                | Reply::BindingRetired { cleanup, .. } => {
                    cleanup.unwrap();
                }
                other => panic!("unexpected query reply: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(restored["stored"]["saved"], json!("hello reborn"));

        drop(client);
        stop.cancel();
        server.await.unwrap().unwrap();
        store.drain().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn js_width_subtyping_allows_declared_subset_and_rejects_undeclared_method() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("root");
        private_directory(&root_dir).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &root_dir,
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());

        let query_method = || Method {
            mode: MethodMode::Query,
            input: json!({ "type": "object" }).into(),
            output: json!({
                "type": "object",
                "required": ["ok"],
                "properties": { "ok": { "type": "string" } }
            })
            .into(),
            progress: None,
            resources: BTreeMap::new(),
        };
        let full_provider = Contract {
            name: "test.JsWidthProvider".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    ("ping".into(), query_method()),
                    ("secret".into(), query_method()),
                ]),
            },
        };
        let subset_provider = Contract {
            name: "test.JsWidthProvider".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([("ping".into(), query_method())]),
            },
        };
        let consumer_export = Contract {
            name: "test.JsWidthConsumer".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "callTarget".into(),
                    Method {
                        mode: MethodMode::Query,
                        input: json!({
                            "type": "object",
                            "required": ["method"],
                            "properties": { "method": { "type": "string" } }
                        })
                        .into(),
                        output: json!({
                            "type": "object",
                            "required": ["ok"],
                            "properties": {
                                "ok": { "type": "boolean" },
                                "value": {},
                                "error": { "type": ["string", "null"] }
                            }
                        })
                        .into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        };

        let provider_pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "test.js.width.provider",
                    "application": {
                        "host": {
                            "implementation": { "kind": "javascript", "module": "provider.mjs", "realm": "dedicated" },
                            "configuration": { "type": "object" },
                            "exports": {
                                "svc": { "contract": full_provider, "availability": "required" }
                            }
                        }
                    }
                }))
                .unwrap(),
            ),
            (
                "provider.mjs".into(),
                format!(
                    r#"
                    const CONTRACT = {full};
                    export async function activate() {{
                        return {{ svc: {{ contract: CONTRACT, service: ['svc'] }} }};
                    }}
                    export const svc = {{
                        async ping() {{ return {{ ok: 'pong' }}; }},
                        async secret() {{ return {{ ok: 'leaked' }}; }},
                    }};
                    "#,
                    full = serde_json::to_string(&full_provider).unwrap(),
                )
                .into_bytes(),
            ),
        ]))
        .unwrap();

        let consumer_pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "test.js.width.consumer",
                    "application": {
                        "host": {
                            "implementation": { "kind": "javascript", "module": "consumer.mjs", "realm": "dedicated" },
                            "configuration": { "type": "object" },
                            "imports": {
                                "svc": { "contract": subset_provider, "cardinality": { "kind": "one" } }
                            },
                            "exports": {
                                "api": { "contract": consumer_export, "availability": "required" }
                            }
                        }
                    }
                }))
                .unwrap(),
            ),
            (
                "consumer.mjs".into(),
                format!(
                    r#"
                    const CONTRACT = {exp};
                    export async function activate() {{
                        return {{ api: {{ contract: CONTRACT, service: ['api'] }} }};
                    }}
                    export const api = {{
                        async callTarget(input, _obs, context) {{
                            try {{
                                const value = await context.invoke({{
                                    operation: 'call',
                                    import: 'svc',
                                    method: input.method,
                                    input: {{}},
                                }});
                                return {{ ok: true, value, error: null }};
                            }} catch (err) {{
                                return {{ ok: false, value: null, error: String(err?.message ?? err) }};
                            }}
                        }},
                    }};
                    "#,
                    exp = serde_json::to_string(&consumer_export).unwrap(),
                )
                .into_bytes(),
            ),
        ]))
        .unwrap();

        let gateway_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.js.width.gateway",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": maka_host_runtime::application::transport::GATEWAY },
                        "configuration": { "type": "object" },
                        "imports": {
                            "consumer": { "contract": consumer_export, "cardinality": { "kind": "one" } }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let provider_key = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "provider": {
                            "key": provider_key,
                            "package": { "source": "pinned", "package": provider_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "consumer": {
                            "key": consumer_key,
                            "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "svc": [{ "kind": "instance", "path": ["provider"], "export": "svc" }]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "consumer": [{ "kind": "instance", "path": ["consumer"], "export": "api" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![provider_pkg, consumer_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "consumer": {
                    "consumer": [gateway_key],
                    "import": "consumer",
                    "grant": { "methods": ["callTarget"], "recovery": false }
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
            NativeRegistry::default(),
            Some(maka_host_js::factory(Default::default())),
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        #[cfg(unix)]
        let address = {
            let sock_dir = dir.path().join("sock");
            private_directory(&sock_dir).unwrap();
            sock_dir.join("host.sock")
        };
        #[cfg(windows)]
        let address =
            std::path::PathBuf::from(format!(r"\\.\pipe\maka-js-cws-test-{}", Uuid::new_v4()));
        let local = LocalListener::bind(&address).unwrap();
        let stop = CancellationToken::new();
        let server = tokio::spawn({
            let stop = stop.clone();
            async move { host.serve(local, None, stop).await }
        });

        let client = Client::connect(&address, None).await.unwrap();
        let call_target = |method: &'static str| {
            let client = &client;
            async move {
                let mut call = client
                    .call("consumer", "callTarget".into(), json!({ "method": method }), Default::default())
                    .await
                    .unwrap();
                call.start().await.unwrap();
                match call.receive().await.unwrap() {
                    Reply::Finished { result, cleanup } => {
                        cleanup.unwrap();
                        result.unwrap()
                    }
                    other => panic!("unexpected query reply: {other:?}"),
                }
            }
        };

        let ok = call_target("ping").await;
        assert_eq!(ok["ok"], json!(true));
        assert_eq!(ok["value"], json!({ "ok": "pong" }));

        let denied = call_target("secret").await;
        assert_eq!(denied["ok"], json!(false));
        assert!(
            denied["error"]
                .as_str()
                .unwrap_or_default()
                .contains("undeclared service method"),
            "unexpected JS error: {denied}"
        );

        drop(client);
        stop.cancel();
        server.await.unwrap().unwrap();
        store.drain().await;
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn slow_background_js_plugin_does_not_block_host_open_and_shutdown_kills_child_process() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("root");
        private_directory(&root_dir).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &root_dir,
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());

        let ping_contract = Contract {
            name: "test.StartupJsPing".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "ping".into(),
                    Method {
                        mode: MethodMode::Query,
                        input: json!({ "type": "object" }).into(),
                        output: json!({ "type": "object" }).into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        };

        let core_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.js.startup.core",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": "test.js.startup.core" },
                        "configuration": { "type": "object" },
                        "exports": {
                            "svc": { "contract": ping_contract, "availability": "required" }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let pid_file = dir.path().join("child.pid");
        let slow_js = format!(
            r#"
            const PING = {ping};
            const PID_FILE = {pid_file};
            export async function activate(_config, host) {{
                const {{ processId }} = await host.invoke({{
                    operation: 'processSpawn',
                    command: '/bin/sh',
                    args: ['-c', 'echo $$ > "$1"; exec sleep 60', '_', PID_FILE],
                }});
                await host.invoke({{ operation: 'processRead', processId }});
                return {{ svc: {{ contract: PING, service: ['svc'] }} }};
            }}
            export const svc = {{
                async ping() {{ return {{ ok: true }}; }}
            }};
            "#,
            ping = serde_json::to_string(&ping_contract).unwrap(),
            pid_file = serde_json::to_string(&pid_file.to_string_lossy()).unwrap(),
        );

        let slow_pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "test.js.startup.slow",
                    "application": {
                        "host": {
                            "implementation": { "kind": "javascript", "module": "slow.mjs", "realm": "dedicated" },
                            "configuration": { "type": "object" },
                            "exports": {
                                "svc": { "contract": ping_contract, "availability": "required" }
                            }
                        }
                    }
                }))
                .unwrap(),
            ),
            ("slow.mjs".into(), slow_js.into_bytes()),
        ]))
        .unwrap();

        let gateway_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.js.startup.gateway",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": maka_host_runtime::application::transport::GATEWAY },
                        "configuration": { "type": "object" },
                        "imports": {
                            "svc": { "contract": ping_contract, "cardinality": { "kind": "one" } }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let core_key = Uuid::new_v4();
        let slow_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "core": {
                            "key": core_key,
                            "package": { "source": "pinned", "package": core_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "slow_bg": {
                            "key": slow_key,
                            "package": { "source": "pinned", "package": slow_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "svc": [{ "kind": "instance", "path": ["core"], "export": "svc" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![core_pkg, slow_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping"], "recovery": false }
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

        struct FastCore;
        impl Handler for FastCore {
            fn call(
                &self,
                _method: String,
                _input: Value,
                _context: maka_host_runtime::application::Context,
            ) -> futures_util::future::BoxFuture<
                'static,
                maka_host_runtime::application::HandlerResult,
            > {
                Box::pin(async { Ok(HandlerValue::Json(json!({ "ok": true }))) })
            }
        }
        let mut native = NativeRegistry::default();
        let ping_for_core = ping_contract.clone();
        native
            .insert(
                "test.js.startup.core".into(),
                Arc::new(move |_ctx, _cfg| {
                    let contract = ping_for_core.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "svc".into(),
                                Published {
                                    contract,
                                    value: Arc::new(FastCore) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let opened_at = tokio::time::Instant::now();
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
        assert!(
            opened_at.elapsed() < Duration::from_secs(3),
            "Host::open must return without waiting for slow background JS activate()"
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let child_pid: i32 = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "background JS plugin did not spawn child process in time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        let shutdown_started = tokio::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(4), host.shutdown())
            .await
            .expect("shutdown during background JS activate() must complete within bounded time")
            .unwrap();
        assert!(
            shutdown_started.elapsed() < Duration::from_secs(4),
            "shutdown took too long: {:?}",
            shutdown_started.elapsed()
        );

        let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let alive = std::process::Command::new("kill")
                .args(["-0", &child_pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                break;
            }
            assert!(
                tokio::time::Instant::now() < kill_deadline,
                "spawned child process {child_pid} leaked after Host shutdown"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        store.drain().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shared_realm_shutdown_isolates_stuck_activate_from_active_sibling_close() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("root");
        private_directory(&root_dir).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &root_dir,
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stuck_entered = Arc::new(tokio::sync::Notify::new());
        let sibling_closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stuck_entered_srv = stuck_entered.clone();
        let sibling_closed_srv = sibling_closed.clone();
        let server_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.contains("/stuck-entered") {
                    stuck_entered_srv.notify_one();
                } else if req.contains("/sibling-closed") {
                    sibling_closed_srv.store(true, Ordering::SeqCst);
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK
Content-Length: 2
Connection: close

ok")
                    .await;
            }
        });

        let ping_contract = Contract {
            name: "test.SharedRealmPing".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "ping".into(),
                    Method {
                        mode: MethodMode::Query,
                        input: json!({ "type": "object" }).into(),
                        output: json!({ "type": "object" }).into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        };

        let active_js = format!(
            r#"
            const PING = {ping};
            let hostRef;
            export async function activate(_config, host) {{
                hostRef = host;
                return {{ svc: {{ contract: PING, service: ['svc'] }} }};
            }}
            export async function close() {{
                await new Promise((resolve) => setTimeout(resolve, 650));
                await hostRef.invoke({{ operation: 'fetch', url: {close_url}, method: 'POST' }});
            }}
            export const svc = {{
                async ping() {{ return {{ ok: true }}; }}
            }};
            "#,
            ping = serde_json::to_string(&ping_contract).unwrap(),
            close_url = serde_json::to_string(&format!("http://{addr}/sibling-closed")).unwrap(),
        );
        let stuck_js = format!(
            r#"
            const PING = {ping};
            export async function activate(_config, host) {{
                await host.invoke({{ operation: 'fetch', url: {entered_url}, method: 'POST' }});
                await new Promise(() => {{}});
                return {{ svc: {{ contract: PING, service: ['svc'] }} }};
            }}
            export const svc = {{
                async ping() {{ return {{ ok: true }}; }}
            }};
            "#,
            ping = serde_json::to_string(&ping_contract).unwrap(),
            entered_url = serde_json::to_string(&format!("http://{addr}/stuck-entered")).unwrap(),
        );

        let active_pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "test.js.shared.active",
                    "application": {
                        "host": {
                            "implementation": { "kind": "javascript", "module": "active.mjs", "realm": "shared" },
                            "configuration": { "type": "object" },
                            "exports": {
                                "svc": { "contract": ping_contract, "availability": "required" }
                            }
                        }
                    }
                }))
                .unwrap(),
            ),
            ("active.mjs".into(), active_js.into_bytes()),
        ]))
        .unwrap();
        let stuck_pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "test.js.shared.stuck",
                    "application": {
                        "host": {
                            "implementation": { "kind": "javascript", "module": "stuck.mjs", "realm": "shared" },
                            "configuration": { "type": "object" },
                            "exports": {
                                "svc": { "contract": ping_contract, "availability": "required" }
                            }
                        }
                    }
                }))
                .unwrap(),
            ),
            ("stuck.mjs".into(), stuck_js.into_bytes()),
        ]))
        .unwrap();
        let gateway_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.js.shared.gateway",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": maka_host_runtime::application::transport::GATEWAY },
                        "configuration": { "type": "object" },
                        "imports": {
                            "svc": { "contract": ping_contract, "cardinality": { "kind": "one" } }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let active_key = Uuid::new_v4();
        let stuck_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let deployment = Uuid::new_v4();

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "active_shared": {
                            "key": active_key,
                            "package": { "source": "pinned", "package": active_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "stuck_shared": {
                            "key": stuck_key,
                            "package": { "source": "pinned", "package": stuck_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "svc": [{ "kind": "instance", "path": ["active_shared"], "export": "svc" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![active_pkg, stuck_pkg, gateway_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping"], "recovery": false }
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
            NativeRegistry::default(),
            Some(maka_host_js::factory(Default::default())),
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        tokio::time::timeout(Duration::from_secs(5), stuck_entered.notified())
            .await
            .expect("background stuck shared plugin must enter activate()");

        tokio::time::timeout(Duration::from_secs(4), host.shutdown())
            .await
            .expect("shutdown must cancel stuck shared activate within bounded time")
            .unwrap();
        assert!(
            sibling_closed.load(Ordering::SeqCst),
            "cancelling stuck shared activate() must not terminate sibling plugin's close() hook"
        );

        server_task.abort();
        store.drain().await;
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn adopt_cancels_in_flight_background_js_activate_and_activates_replacement() {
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

    let ping_contract = Contract {
        name: "test.AdoptCancelPing".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([(
                "ping".into(),
                Method {
                    mode: MethodMode::Query,
                    input: json!({ "type": "object" }).into(),
                    output: json!({ "type": "object" }).into(),
                    progress: None,
                    resources: BTreeMap::new(),
                },
            )]),
        },
    };

    let pid_file = dir.path().join("adopt-child.pid");
    let slow_js = format!(
        r#"
        const PING = {ping};
        const PID_FILE = {pid_file};
        export async function activate(_config, host) {{
            const {{ processId }} = await host.invoke({{
                operation: 'processSpawn',
                command: '/bin/sh',
                args: ['-c', 'echo $$ > "$1"; exec sleep 60', '_', PID_FILE],
            }});
            await host.invoke({{ operation: 'processRead', processId }});
            return {{ svc: {{ contract: PING, service: ['svc'] }} }};
        }}
        export const svc = {{
            async ping() {{ return {{ ok: true, gen: 'v1' }}; }}
        }};
        "#,
        ping = serde_json::to_string(&ping_contract).unwrap(),
        pid_file = serde_json::to_string(&pid_file.to_string_lossy()).unwrap(),
    );
    let fast_js = format!(
        r#"
        const PING = {ping};
        export async function activate(_config, _host) {{
            return {{ svc: {{ contract: PING, service: ['svc'] }} }};
        }}
        export const svc = {{
            async ping() {{ return {{ ok: true, gen: 'v2' }}; }}
        }};
        "#,
        ping = serde_json::to_string(&ping_contract).unwrap(),
    );

    let slow_pkg = Package::new(BTreeMap::from([
        (
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.js.adopt.slow",
                "application": {
                    "host": {
                        "implementation": { "kind": "javascript", "module": "slow.mjs", "realm": "dedicated" },
                        "configuration": { "type": "object" },
                        "exports": {
                            "svc": { "contract": ping_contract, "availability": "required" }
                        }
                    }
                }
            }))
            .unwrap(),
        ),
        ("slow.mjs".into(), slow_js.into_bytes()),
    ]))
    .unwrap();
    let fast_pkg = Package::new(BTreeMap::from([
        (
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.js.adopt.fast",
                "application": {
                    "host": {
                        "implementation": { "kind": "javascript", "module": "fast.mjs", "realm": "dedicated" },
                        "configuration": { "type": "object" },
                        "exports": {
                            "svc": { "contract": ping_contract, "availability": "required" }
                        }
                    }
                }
            }))
            .unwrap(),
        ),
        ("fast.mjs".into(), fast_js.into_bytes()),
    ]))
    .unwrap();

    let bg_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "bg": {
                        "key": bg_key,
                        "package": { "source": "pinned", "package": slow_pkg.application_ref() },
                        "usePackage": "host"
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![slow_pkg],
        )
        .await
        .unwrap();

    let loaded = store.load_application(deployment).await.unwrap().unwrap();
    let policy = Arc::new(maka_host_runtime::application::transport::PeerPolicy::default());
    let application = maka_host_runtime::application::Application::start_loaded(
        store.clone(),
        loaded,
        NativeRegistry::default(),
        policy.issuer(),
        policy,
        Some(maka_host_js::factory(Default::default())),
    )
    .unwrap();

    let pid_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let child_pid: i32 = loop {
        if let Ok(raw) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = raw.trim().parse::<i32>()
        {
            break pid;
        }
        assert!(
            tokio::time::Instant::now() < pid_deadline,
            "slow JS plugin must spawn child process during activate()"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let rev2 = store
        .commit_application(
            deployment,
            1,
            serde_json::from_value(json!({
                "instances": {
                    "bg": {
                        "key": bg_key,
                        "package": { "source": "pinned", "package": fast_pkg.application_ref() },
                        "usePackage": "host"
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![fast_pkg],
        )
        .await
        .unwrap();

    application.adopt_committed(rev2).await.unwrap();
    tokio::time::timeout(Duration::from_secs(4), application.ready())
        .await
        .expect("adopt must cancel slow JS activate and let replacement become ready")
        .expect("replacement activation must succeed");

    let exit_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let alive = std::process::Command::new("kill")
            .args(["-0", &child_pid.to_string()])
            .status()
            .is_ok_and(|status| status.success());
        if !alive {
            break;
        }
        assert!(
            tokio::time::Instant::now() < exit_deadline,
            "child process {child_pid} must be terminated when adopt cancels slow activate()"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(application.client().snapshot().cleanup_error.is_none());
    application.shutdown().await.unwrap();
    store.drain().await;
}

#[tokio::test]
async fn stage_browser_bundled_host_activates_and_serves_tools_and_control() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("resolve repo root");
    let script = r#"
const { createRequire } = require('node:module');
const path = require('node:path');
const repo = process.argv[1];
const depRoot = process.env.MAKA_JS_DEPS || repo;
const req = createRequire(path.join(depRoot, 'package.json'));
const esbuild = req('esbuild');
const pluginDir = path.join(repo, 'plugins', 'application', 'stage-browser');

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
  const pkgBuild = await esbuild.build({
    absWorkingDir: repo,
    entryPoints: [path.join(pluginDir, 'package.ts')],
    bundle: true,
    write: false,
    format: 'cjs',
    platform: 'node',
    target: 'es2022',
    nodePaths: [path.join(depRoot, 'node_modules')],
  });
  const mod = { exports: {} };
  const fn = new Function('exports', 'require', 'module', pkgBuild.outputFiles[0].text);
  fn(mod.exports, req, mod);
  const manifest = mod.exports.default;
  process.stdout.write(JSON.stringify({
    hostJs: hostBuild.outputFiles[0].text,
    manifest: {
      schemaVersion: manifest.schemaVersion,
      id: manifest.id,
      application: {
        host: manifest.application.host,
      },
    },
  }));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"#;
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(repo_root)
        .output()
        .expect("bundle stage-browser host.ts and package.ts via node + esbuild");
    assert!(
        output.status.success(),
        "esbuild bundle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse bundle json");
    let host_js = parsed["hostJs"].as_str().expect("hostJs").to_owned();
    let manifest_bytes = serde_json::to_vec(&parsed["manifest"]).expect("serialize manifest");

    let stage_browser_pkg = Package::new(BTreeMap::from([
        ("maka.extension.json".into(), manifest_bytes),
        ("host.js".into(), host_js.into_bytes()),
    ]))
    .unwrap();

    let tools_contract: Contract = serde_json::from_value(
        parsed["manifest"]["application"]["host"]["exports"]["tools"]["contract"].clone(),
    )
    .expect("tools contract");
    let control_contract: Contract = serde_json::from_value(
        parsed["manifest"]["application"]["host"]["exports"]["control"]["contract"].clone(),
    )
    .expect("control contract");

    let mgmt_pkg = make_package(
        "test.stage_browser.management",
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: maka_host_runtime::application::management::DEPLOYMENT_MANAGER
                        .into(),
                },
                configuration:
                    json!({"type": "object", "properties": {}, "additionalProperties": false})
                        .into(),
                imports: BTreeMap::new(),
                exports: BTreeMap::from([(
                    "Management".into(),
                    Export {
                        contract:
                            maka_plugin_core::deployment::management::deployment_manager_contract(),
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
    let mgmt_gateway_pkg = make_package(
        "test.stage_browser.mgmt_gateway",
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: "test.stage_browser.gateway.native".into(),
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([(
                    "management".into(),
                    Import {
                        contract:
                            maka_plugin_core::deployment::management::deployment_manager_contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::new(),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
        vec![],
    );
    let gateway_pkg = make_package(
        "test.stage_browser.gateway",
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: "test.stage_browser.gateway.native".into(),
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([
                    (
                        "tools".into(),
                        Import {
                            contract: tools_contract,
                            cardinality: Cardinality::Optional,
                        },
                    ),
                    (
                        "control".into(),
                        Import {
                            contract: control_contract,
                            cardinality: Cardinality::Optional,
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
    native
        .insert(
            "test.stage_browser.gateway.native".into(),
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
    let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
    let stage_browser_key = Uuid::new_v4();
    let mgmt_key = Uuid::new_v4();
    let mgmt_gateway_key = Uuid::new_v4();
    let gateway_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let source = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "management": {
                        "key": mgmt_key,
                        "package": {"source": "pinned", "package": mgmt_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "mgmt-gateway": {
                        "key": mgmt_gateway_key,
                        "package": {"source": "pinned", "package": mgmt_gateway_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {
                            "management": [{"kind": "instance", "path": ["management"], "export": "Management"}]
                        }
                    },
                    "stage-browser": {
                        "key": stage_browser_key,
                        "package": {"source": "pinned", "package": stage_browser_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "gateway": {
                        "key": gateway_key,
                        "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {
                            "tools": [{"kind": "instance", "path": ["stage-browser"], "export": "tools"}],
                            "control": [{"kind": "instance", "path": ["stage-browser"], "export": "control"}]
                        }
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![mgmt_pkg, mgmt_gateway_pkg, stage_browser_pkg, gateway_pkg],
        )
        .await
        .unwrap();

    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "management": {
                "consumer": [mgmt_gateway_key],
                "import": "management",
                "grant": {
                    "methods": ["instances", "setEnabled"],
                    "recovery": false
                }
            },
            "tools": {
                "consumer": [gateway_key],
                "import": "tools",
                "grant": {
                    "methods": ["listTools", "callTool"],
                    "recovery": false
                }
            },
            "control": {
                "consumer": [gateway_key],
                "import": "control",
                "grant": {
                    "methods": ["snapshot", "watchOpenRequests"],
                    "recovery": false
                }
            }
        }))
        .unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();

    let host = Host::open_with_options(
        store.clone(),
        deployment,
        native,
        Some(maka_host_js::factory(Default::default())),
        configuration.clone(),
        Options {
            lifecycle_mode: LifecycleMode::Ephemeral,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    #[cfg(unix)]
    let address = {
        let sock_dir = dir.path().join("sock");
        private_directory(&sock_dir).unwrap();
        sock_dir.join("host.sock")
    };
    #[cfg(windows)]
    let address = std::path::PathBuf::from(format!(
        r"\\.\pipe\maka-js-stage-browser-test-{}",
        Uuid::new_v4()
    ));
    let local = LocalListener::bind(&address).unwrap();
    let stop = CancellationToken::new();
    let server = tokio::spawn({
        let stop = stop.clone();
        async move { host.serve(local, None, stop).await }
    });

    let mut client = Client::connect(&address, None).await.unwrap();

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
            Reply::Prepared { .. } => call.confirm(Value::Null).await?,
            other => other,
        };
        match reply {
            Reply::Mutation { reply, cleanup } => {
                cleanup?;
                match reply.receipt {
                    maka_plugin_core::operation::Receipt::Recorded {
                        outcome:
                            maka_plugin_core::operation::OperationOutcome::Returned {
                                result:
                                    maka_plugin_core::operation::OperationResult::Success { value },
                            },
                        ..
                    } => Ok(value),
                    other => Err(format!("unexpected mutation receipt: {other:?}")),
                }
            }
            Reply::Finished { result, cleanup } => {
                cleanup?;
                result
            }
            other => Err(format!("unexpected mutation reply: {other:?}")),
        }
    }

    let listed = call_query(&client, "tools", "listTools", json!({}))
        .await
        .unwrap();
    let tools = listed["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], json!("BrowserOpen"));

    let initial_snap = call_query(&client, "control", "snapshot", json!({}))
        .await
        .unwrap();
    let boot_id = initial_snap["bootId"].as_str().expect("bootId");
    assert!(!boot_id.is_empty());
    assert_eq!(initial_snap["seq"], json!(0));
    assert_eq!(initial_snap["requests"], json!([]));

    let opened = call_mutation(
        &client,
        "tools",
        "callTool",
        json!({
            "name": "BrowserOpen",
            "arguments": {
                "url": "https://example.com/stage-browser-abi",
                "title": "ABI Check",
                "newTab": true
            },
            "sessionId": "sess-abi"
        }),
    )
    .await
    .unwrap();
    assert_eq!(opened["isError"], json!(false));
    assert_eq!(opened["content"]["ok"], json!(false));
    assert_eq!(opened["content"]["openedInStage"], json!(false));
    assert_eq!(opened["content"]["queued"], json!(true));
    assert_eq!(opened["content"]["reason"], json!("no_active_stage_ui"));
    assert_eq!(
        opened["content"]["url"],
        json!("https://example.com/stage-browser-abi")
    );

    let mut sub = client
        .call(
            "control",
            "watchOpenRequests".into(),
            json!({
                "afterSeq": 0,
                "bootId": boot_id,
            }),
            Default::default(),
        )
        .await
        .unwrap();
    sub.start().await.unwrap();
    assert!(matches!(sub.receive().await.unwrap(), Reply::Subscribed));
    let initial_event = match sub.pull().await.unwrap() {
        Reply::Item { value } => value,
        other => panic!("expected initial subscription item, got {other:?}"),
    };
    let requests = initial_event["requests"]
        .as_array()
        .expect("requests array");
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["url"],
        json!("https://example.com/stage-browser-abi")
    );
    assert_eq!(requests[0]["title"], json!("ABI Check"));
    assert_eq!(requests[0]["newTab"], json!(true));
    assert_eq!(requests[0]["sessionId"], json!("sess-abi"));

    // An active watchOpenRequests subscription is a passive observation: idle checks
    // allowing observations (used by desktop auto-updater) must still report idle.
    let epoch = client.epoch();
    assert!(
        Client::is_idle(&address, epoch, true).await.unwrap(),
        "active stage-browser subscription must not block passive-observation idle checks"
    );
    assert!(
        !Client::is_idle(&address, epoch, false).await.unwrap(),
        "strict idle check without allow_observations must still observe the active stream"
    );

    // While subscribed, BrowserOpen delivers immediately and reports ok: true.
    let live_opened = call_mutation(
        &client,
        "tools",
        "callTool",
        json!({
            "name": "BrowserOpen",
            "arguments": {
                "url": "https://example.com/stage-browser-live",
                "title": "Live Delivery",
                "newTab": false
            },
            "sessionId": "sess-abi"
        }),
    )
    .await
    .unwrap();
    assert_eq!(live_opened["isError"], json!(false));
    assert_eq!(live_opened["content"]["ok"], json!(true));
    assert_eq!(live_opened["content"]["openedInStage"], json!(true));

    let live_event = match sub.pull().await.unwrap() {
        Reply::Item { value } => value,
        other => panic!("expected live subscription item, got {other:?}"),
    };
    assert_eq!(
        live_event["requests"][0]["url"],
        json!("https://example.com/stage-browser-live")
    );

    // Cancelling the subscription must immediately deregister the subscriber (no ghost waiter).
    let cancel_reply = tokio::time::timeout(Duration::from_secs(3), sub.cancel())
        .await
        .expect("subscription cancel must not wait for a timeout")
        .unwrap();
    assert!(matches!(cancel_reply, Reply::Finished { .. }));

    let after_disconnect = call_mutation(
        &client,
        "tools",
        "callTool",
        json!({
            "name": "BrowserOpen",
            "arguments": { "url": "https://example.com/after-disconnect" },
            "sessionId": "sess-abi"
        }),
    )
    .await
    .unwrap();
    assert_eq!(after_disconnect["isError"], json!(false));
    assert_eq!(after_disconnect["content"]["ok"], json!(false));
    assert_eq!(after_disconnect["content"]["openedInStage"], json!(false));
    assert_eq!(after_disconnect["content"]["queued"], json!(true));
    assert_eq!(
        after_disconnect["content"]["reason"],
        json!("no_active_stage_ui")
    );

    let blocked = call_mutation(
        &client,
        "tools",
        "callTool",
        json!({
            "name": "BrowserOpen",
            "arguments": { "url": "javascript:alert(1)" },
            "sessionId": "sess-abi"
        }),
    )
    .await
    .unwrap();
    assert_eq!(blocked["isError"], json!(true));
    assert_eq!(blocked["content"]["reason"], json!("unsupported_scheme"));

    // Re-open an active subscription, then disable and re-enable stage-browser while
    // the subscription is active: disable must complete promptly without stalling and
    // re-enable must resume delivering live BrowserOpen requests on a fresh bootId.
    let mut sub2 = client
        .call(
            "control",
            "watchOpenRequests".into(),
            json!({
                "afterSeq": 3,
                "bootId": boot_id,
            }),
            Default::default(),
        )
        .await
        .unwrap();
    sub2.start().await.unwrap();
    assert!(matches!(sub2.receive().await.unwrap(), Reply::Subscribed));
    assert!(matches!(sub2.pull().await.unwrap(), Reply::Item { .. }));

    let instances_resp = call_query(&client, "management", "instances", json!({"kind": "start"}))
        .await
        .unwrap();
    let stage_instance_id = instances_resp["instances"]
        .as_array()
        .expect("instances array")
        .iter()
        .find(|entry| entry["path"] == json!(["stage-browser"]))
        .expect("stage-browser instance")["instance"]
        .clone();

    let rev0 = instances_resp["source"]["revision"].as_u64().unwrap();
    let disabled_resp = tokio::time::timeout(
        Duration::from_secs(3),
        call_mutation(
            &client,
            "management",
            "setEnabled",
            json!({
                "expectedRevision": rev0,
                "instance": stage_instance_id,
                "enabled": false
            }),
        ),
    )
    .await
    .expect("disabling stage-browser with active subscription must not stall")
    .unwrap();
    assert_eq!(disabled_resp["status"], json!("committed"));
    let closed_reply = tokio::time::timeout(Duration::from_secs(3), sub2.pull())
        .await
        .expect("active subscription must close promptly when plugin is disabled")
        .unwrap();
    assert!(matches!(
        closed_reply,
        Reply::Finished { .. } | Reply::Aborted { .. } | Reply::BindingRetired { .. }
    ));
    drop(sub2);

    let rev1 = disabled_resp["value"]["revision"].as_u64().unwrap();
    let reenabled_resp = tokio::time::timeout(
        Duration::from_secs(3),
        call_mutation(
            &client,
            "management",
            "setEnabled",
            json!({
                "expectedRevision": rev1,
                "instance": stage_instance_id,
                "enabled": true
            }),
        ),
    )
    .await
    .expect("re-enabling stage-browser must complete promptly")
    .unwrap();
    assert_eq!(reenabled_resp["status"], json!("committed"));

    // Re-enabled stage-browser reconciles asynchronously; wait until watchOpenRequests
    // attaches to the replacement activation and yields a fresh bootId.
    let (mut sub3, reenabled_initial) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if client.refresh().await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let mut sub = match client
                .call(
                    "control",
                    "watchOpenRequests".into(),
                    json!({
                        "afterSeq": 3,
                        "bootId": boot_id,
                    }),
                    Default::default(),
                )
                .await
            {
                Ok(sub) => sub,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
            };
            if sub.start().await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            match sub.receive().await {
                Ok(Reply::Subscribed) => {
                    if let Ok(Reply::Item { value }) = sub.pull().await {
                        break (sub, value);
                    }
                }
                Ok(Reply::BindingRetired { cleanup, .. }) => {
                    cleanup.unwrap();
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("re-enabled stage-browser must accept watchOpenRequests promptly");
    assert_ne!(
        reenabled_initial["bootId"].as_str().unwrap(),
        boot_id,
        "re-enabled stage-browser must establish a fresh bootId"
    );

    let reopened = call_mutation(
        &client,
        "tools",
        "callTool",
        json!({
            "name": "BrowserOpen",
            "arguments": { "url": "https://example.com/after-reenable" },
            "sessionId": "sess-abi"
        }),
    )
    .await
    .unwrap();
    assert_eq!(reopened["isError"], json!(false));
    assert_eq!(reopened["content"]["ok"], json!(true));
    assert_eq!(reopened["content"]["openedInStage"], json!(true));
    let reopened_event = match sub3.pull().await.unwrap() {
        Reply::Item { value } => value,
        other => panic!("expected live item after re-enable, got {other:?}"),
    };
    assert_eq!(
        reopened_event["requests"][0]["url"],
        json!("https://example.com/after-reenable")
    );

    // Passive-observation idle retirement tears down the plugin and host immediately.
    let retired = tokio::time::timeout(
        Duration::from_secs(3),
        Client::retire_if_idle_allowing_observations(&address, epoch),
    )
    .await
    .expect("idle retirement with active stage-browser subscription must not stall")
    .unwrap();
    assert!(retired);
    drop(sub3);
    drop(client);
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("host server must shut down promptly after idle retirement")
        .unwrap()
        .unwrap();
    store.drain().await;
}
