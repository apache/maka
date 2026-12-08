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

use futures_util::future::BoxFuture;
use maka_capabilities::call::Attachments;
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::{
    application::{
        Context, Handler, HandlerResult, HandlerValue, NativeActivation, NativeContext,
        NativeRegistry,
        host::{Client, Configuration, Host, LifecycleMode, Options},
        transport::{GATEWAY, Reply},
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_plugin_core::{
    composition::InstanceId,
    contract::{Contract, Interface, Method, MethodMode, ServiceTarget, Transport},
    runtime::Published,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PROVIDER_IMPL: &str = "test.width_subtyping.provider";
const CONSUMER_IMPL: &str = "test.width_subtyping.consumer";
const FAILING_PROVIDER_IMPL: &str = "test.width_subtyping.failing_provider";

fn query_method() -> Method {
    Method {
        input: json!({ "type": "object" }).into(),
        output: json!({
            "type": "object",
            "required": ["ok"],
            "properties": { "ok": { "type": "string" } }
        })
        .into(),
        progress: None,
        mode: MethodMode::Query,
        resources: Default::default(),
    }
}

fn provider_contract(methods: &[&str]) -> Contract {
    Contract {
        name: "test.WidthService".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: methods
                .iter()
                .map(|name| ((*name).into(), query_method()))
                .collect(),
        },
    }
}

fn consumer_contract() -> Contract {
    Contract {
        name: "test.WidthConsumer".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([(
                "probe".into(),
                Method {
                    input: json!({
                        "type": "object",
                        "required": ["method"],
                        "properties": { "method": { "type": "string" } }
                    })
                    .into(),
                    output: json!({
                        "type": "object",
                        "required": ["callOk", "selectMethodOk"],
                        "properties": {
                            "callOk": { "type": "boolean" },
                            "selectMethodOk": { "type": "boolean" },
                            "error": { "type": ["string", "null"] }
                        }
                    })
                    .into(),
                    progress: None,
                    mode: MethodMode::Query,
                    resources: Default::default(),
                },
            )]),
        },
    }
}

fn host_package(id: &str, host: Value) -> Package {
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": id,
            "application": { "host": host }
        }))
        .unwrap(),
    )]))
    .unwrap()
}

fn ui_package(id: &str, ui: Value) -> Package {
    Package::new(BTreeMap::from([
        (
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": id,
                "application": { "ui": ui }
            }))
            .unwrap(),
        ),
        ("ui.js".into(), b"export default {};".to_vec()),
    ]))
    .unwrap()
}

struct ProviderHandler;

impl Handler for ProviderHandler {
    fn call(
        &self,
        method: String,
        _input: Value,
        _context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        Box::pin(async move { Ok(HandlerValue::Json(json!({ "ok": method }))) })
    }
}

struct ConsumerHandler {
    services: maka_host_runtime::application::NativeServices,
}

impl Handler for ConsumerHandler {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let services = self.services.clone();
        Box::pin(async move {
            if method != "probe" {
                return Err(format!("unexpected method {method}").into());
            }
            let target_method = input["method"]
                .as_str()
                .ok_or_else(|| "missing method".to_string())?
                .to_owned();
            let select_method_ok = services
                .select_method(
                    &ServiceTarget::Import { name: "svc".into() },
                    &target_method,
                )
                .is_ok();
            let call_res =
                match context.call("svc", 0, target_method, json!({}), Attachments::default()) {
                    Ok(fut) => fut.await,
                    Err(error) => Err(error),
                };
            match call_res {
                Ok(_) => Ok(HandlerValue::Json(json!({
                    "callOk": true,
                    "selectMethodOk": select_method_ok,
                    "error": null
                }))),
                Err(error) => Ok(HandlerValue::Json(json!({
                    "callOk": false,
                    "selectMethodOk": select_method_ok,
                    "error": error
                }))),
            }
        })
    }
}

async fn call_query(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
) -> Result<Value, String> {
    let mut call = client
        .call(endpoint, method.into(), input, Attachments::default())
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

#[tokio::test]
async fn width_subtyping_enforces_declared_method_subset_across_native_ui_and_endpoint() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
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

        let full = provider_contract(&["ping", "secret"]);
        let subset = provider_contract(&["ping"]);
        let consumer_export = consumer_contract();

        let provider_pkg = host_package(
            "test.width.provider",
            json!({
                "implementation": { "kind": "native", "implementation": PROVIDER_IMPL },
                "configuration": { "type": "object" },
                "exports": {
                    "svc": { "contract": full, "availability": "required" }
                }
            }),
        );
        let consumer_pkg = host_package(
            "test.width.consumer",
            json!({
                "implementation": { "kind": "native", "implementation": CONSUMER_IMPL },
                "configuration": { "type": "object" },
                "imports": {
                    "svc": { "contract": subset, "cardinality": { "kind": "one" } }
                },
                "exports": {
                    "api": { "contract": consumer_export, "availability": "required" }
                }
            }),
        );
        let ui_pkg = ui_package(
            "test.width.ui",
            json!({
                "module": "ui.js",
                "configuration": { "type": "object" },
                "imports": {
                    "svc": { "contract": subset, "cardinality": { "kind": "one" } }
                },
                "contributions": {}
            }),
        );
        let gateway_pkg = host_package(
            "test.width.gateway",
            json!({
                "implementation": { "kind": "native", "implementation": GATEWAY },
                "configuration": { "type": "object" },
                "imports": {
                    "consumer": { "contract": consumer_export, "cardinality": { "kind": "one" } },
                    "svc": { "contract": subset, "cardinality": { "kind": "one" } }
                }
            }),
        );

        let provider_key = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let ui_key = Uuid::new_v4();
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
                        "ui": {
                            "key": ui_key,
                            "package": { "source": "pinned", "package": ui_pkg.application_ref() },
                            "usePackage": "ui",
                            "bindings": {
                                "svc": [{ "kind": "instance", "path": ["provider"], "export": "svc" }]
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "consumer": [{ "kind": "instance", "path": ["consumer"], "export": "api" }],
                                "svc": [{ "kind": "instance", "path": ["provider"], "export": "svc" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![
                    provider_pkg.clone(),
                    consumer_pkg.clone(),
                    ui_pkg.clone(),
                    gateway_pkg.clone(),
                ],
            )
            .await
            .unwrap();

        let make_native = || {
            let mut registry = NativeRegistry::default();
            registry
                .insert(
                    PROVIDER_IMPL.into(),
                    Arc::new(|_context: NativeContext, _config| {
                        let export = provider_contract(&["ping", "secret"]);
                        Box::pin(async move {
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    "svc".into(),
                                    Published {
                                        contract: export,
                                        value: Arc::new(ProviderHandler) as Arc<dyn Handler>,
                                    },
                                )])),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .unwrap();
            registry
                .insert(
                    CONSUMER_IMPL.into(),
                    Arc::new(|context: NativeContext, _config| {
                        let export = consumer_contract();
                        let services = context.services().clone();
                        Box::pin(async move {
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    "api".into(),
                                    Published {
                                        contract: export,
                                        value: Arc::new(ConsumerHandler { services })
                                            as Arc<dyn Handler>,
                                    },
                                )])),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .unwrap();
            registry
        };

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "consumer": {
                    "consumer": [gateway_key],
                    "import": "consumer",
                    "grant": { "methods": ["probe"], "recovery": false }
                },
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: ["svc".to_string()].into_iter().collect(),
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
            make_native(),
            None,
            configuration.clone(),
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        #[cfg(unix)]
        let socket = dir.path().join("host.sock");
        #[cfg(windows)]
        let socket =
            std::path::PathBuf::from(format!(r"\\.\pipe\maka-cws-test-{}", Uuid::new_v4()));
        let listener = LocalListener::bind(&socket).unwrap();
        let serving = host.clone();
        let serve_stop = CancellationToken::new();
        let stop_for_task = serve_stop.clone();
        let serve_task = tokio::spawn(async move {
            let _ = serving.serve_local(listener, stop_for_task).await;
        });

        let client = Client::connect(&socket, None).await.unwrap();

        // Native consumer: declared method succeeds; undeclared provider method is rejected.
        let allowed = call_query(&client, "consumer", "probe", json!({ "method": "ping" }))
            .await
            .unwrap();
        assert_eq!(allowed["callOk"], json!(true));
        assert_eq!(allowed["selectMethodOk"], json!(true));

        let denied = call_query(&client, "consumer", "probe", json!({ "method": "secret" }))
            .await
            .unwrap();
        assert_eq!(denied["callOk"], json!(false));
        assert_eq!(denied["selectMethodOk"], json!(false));
        assert!(
            denied["error"]
                .as_str()
                .unwrap_or_default()
                .contains("undeclared service method"),
            "unexpected error: {denied}"
        );

        // UI consumer: capture_ui grant only authorizes the declared subset.
        let ui_id: InstanceId = serde_json::from_value(json!([ui_key])).unwrap();
        let ui_client = client
            .bind_ui(client.source().clone(), ui_id)
            .await
            .unwrap();
        let ui_ok = call_query(&ui_client, "svc", "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(ui_ok, json!({ "ok": "ping" }));
        let ui_err = call_query(&ui_client, "svc", "secret", json!({}))
            .await
            .unwrap_err();
        assert!(
            ui_err.contains("not granted") || ui_err.contains("undeclared"),
            "unexpected UI error: {ui_err}"
        );

        // Provider is confirmed active above; Catalogue preserves the exact v1 Description wire
        // shape and full provider contract identity (keeping v1 clients & RecoveryContract intact),
        // while live configure() still enforces the consumer's narrowed import subset.
        let svc_desc = client.catalogue().describe("svc").unwrap();
        let svc_wire = serde_json::to_value(svc_desc).unwrap();
        assert_eq!(
            svc_wire
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from([
                "contract",
                "export",
                "provider",
                "registration_epoch",
            ]),
            "Description wire shape must stay strictly v1-compatible"
        );

        let overbroad_config = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "consumer": {
                    "consumer": [gateway_key],
                    "import": "consumer",
                    "grant": { "methods": ["probe"], "recovery": false }
                },
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping", "secret"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        // Re-configuring with product_methods: ["svc"] and the narrowed grant succeeds through
        // both Endpoints::capture and validate_product_methods without deadlocking.
        let narrowed_product_config = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "consumer": {
                    "consumer": [gateway_key],
                    "import": "consumer",
                    "grant": { "methods": ["probe"], "recovery": false }
                },
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: ["svc".to_string()].into_iter().collect(),
        };
        client
            .configure(
                client.source().clone(),
                configuration.clone(),
                narrowed_product_config.clone(),
            )
            .await
            .unwrap();

        let widen_err = client
            .configure(client.source().clone(), narrowed_product_config, overbroad_config)
            .await
            .unwrap_err();
        assert!(
            widen_err.contains("invalid Application endpoint grant"),
            "unexpected active widen error: {widen_err}"
        );

        drop(ui_client);
        drop(client);
        serve_stop.cancel();
        let _ = serve_task.await;
        host.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn capture_ui_surfaces_revision_adoption_failure_without_hanging() {
    tokio::time::timeout(Duration::from_secs(15), async {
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
        let pkg_v1 = ui_package(
            "test.ui.cap",
            json!({
                "module": "ui.js",
                "configuration": { "type": "object" },
                "imports": {},
                "contributions": {}
            }),
        );
        let pkg_v2_missing_native = host_package(
            "test.missing.native",
            json!({
                "implementation": { "kind": "native", "implementation": "test.unregistered.native" },
                "configuration": { "type": "object" }
            }),
        );
        let ui_key = Uuid::new_v4();
        let missing_key = Uuid::new_v4();
        let input_v1: maka_plugin_core::composition::Input = serde_json::from_value(json!({
            "instances": {
                "ui": {
                    "key": ui_key,
                    "package": { "source": "pinned", "package": pkg_v1.application_ref() },
                    "usePackage": "ui"
                }
            }
        }))
        .unwrap();
        let deployment = Uuid::new_v4();
        let rev1 = store
            .commit_application(deployment, 0, input_v1, vec![], vec![pkg_v1.clone()])
            .await
            .unwrap();
        let loaded = store.load_application(deployment).await.unwrap().unwrap();
        let policy = Arc::new(maka_host_runtime::application::transport::PeerPolicy::default());
        let app = maka_host_runtime::application::Application::start_loaded(
            store.clone(),
            loaded,
            NativeRegistry::default(),
            policy.issuer(),
            policy,
            None,
        )
        .unwrap();
        app.ready().await.unwrap();

        // Commit rev2 with an unregistered native implementation so adoption fails while desired stays at rev1.
        let input_v2: maka_plugin_core::composition::Input = serde_json::from_value(json!({
            "instances": {
                "ui": {
                    "key": ui_key,
                    "package": { "source": "pinned", "package": pkg_v1.application_ref() },
                    "usePackage": "ui"
                },
                "broken": {
                    "key": missing_key,
                    "package": { "source": "pinned", "package": pkg_v2_missing_native.application_ref() },
                    "usePackage": "host"
                }
            }
        }))
        .unwrap();
        let rev2 = store
            .commit_application(
                deployment,
                rev1.revision,
                input_v2,
                vec![],
                vec![pkg_v1, pkg_v2_missing_native],
            )
            .await
            .unwrap();
        let adopt_err = app.adopt_committed(rev2.clone()).await.unwrap_err();
        assert!(!adopt_err.is_empty());

        // capture_ui(rev2) MUST return rev2's adoption failure instead of hanging on desired.revision < 2.
        let ui_err = tokio::time::timeout(
            Duration::from_secs(3),
            app.client().capture_ui(rev2, InstanceId(vec![ui_key])),
        )
        .await
        .expect("capture_ui must not hang when rev2 adoption failed")
        .err()
        .expect("capture_ui must return rev2 adoption error");
        assert!(!ui_err.is_empty());

        app.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unavailable_import_rejects_endpoint_grant_outside_consumer_subset() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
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

        let full = provider_contract(&["ping", "secret"]);
        let subset = provider_contract(&["ping"]);

        let provider_pkg = host_package(
            "test.width.failing_provider",
            json!({
                "implementation": { "kind": "native", "implementation": FAILING_PROVIDER_IMPL },
                "configuration": { "type": "object" },
                "exports": {
                    "svc": { "contract": full, "availability": "required" }
                }
            }),
        );
        let gateway_pkg = host_package(
            "test.width.gateway_subset",
            json!({
                "implementation": { "kind": "native", "implementation": GATEWAY },
                "configuration": { "type": "object" },
                "imports": {
                    "svc": { "contract": subset, "cardinality": { "kind": "one" } }
                }
            }),
        );

        let provider_key = Uuid::new_v4();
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
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "svc": [{ "kind": "instance", "path": ["provider"], "export": "svc" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![provider_pkg.clone(), gateway_pkg.clone()],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "svc": {
                    "consumer": [gateway_key],
                    "import": "svc",
                    "grant": { "methods": ["ping", "secret"], "recovery": false }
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

        let mut registry = NativeRegistry::default();
        registry
            .insert(
                FAILING_PROVIDER_IMPL.into(),
                Arc::new(|_context: NativeContext, _config| {
                    Box::pin(async move {
                        NativeActivation {
                            exports: Err("intentional startup failure".into()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        // Provider fails startup so capture_import takes CapturedImport::Unavailable;
        // granting "secret" outside gateway's subset must still be rejected.
        let result = Host::open_with_options(
            store.clone(),
            deployment,
            registry,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await;
        let Err(error) = result else {
            panic!("expected Host::open_with_options to reject grant outside consumer subset");
        };
        assert!(
            error.contains("invalid Application endpoint grant"),
            "unexpected error: {error}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn binding_candidates_excludes_narrowed_forwarded_export_for_wide_consumer() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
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

        let full = provider_contract(&["ping", "secret"]);
        let subset = provider_contract(&["ping"]);
        let mgmt_contract = maka_host_runtime::application::management::native().exports["Management"].clone();

        let provider_pkg = host_package(
            "test.cand.provider",
            json!({
                "implementation": { "kind": "native", "implementation": PROVIDER_IMPL },
                "configuration": { "type": "object" },
                "exports": {
                    "svc": { "contract": full, "availability": "required" }
                }
            }),
        );
        let child_pkg = host_package(
            "test.cand.child",
            json!({
                "implementation": { "kind": "native", "implementation": CONSUMER_IMPL },
                "configuration": { "type": "object" },
                "imports": {
                    "svc": { "contract": subset, "cardinality": { "kind": "one" } }
                },
                "exports": {
                    "api": { "contract": consumer_contract(), "availability": "required" }
                }
            }),
        );
        let wrapper_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.cand.wrapper",
                "application": {
                    "composition": {
                        "parameters": {},
                        "imports": {
                            "svc": { "contract": subset, "cardinality": { "kind": "one" } }
                        },
                        "exports": {
                            "Forwarded": { "kind": "import", "name": "svc" }
                        },
                        "children": {
                            "inner": {
                                "key": Uuid::new_v4(),
                                "package": { "source": "pinned", "package": child_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "svc": [{ "kind": "import", "name": "svc" }]
                                }
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let wide_pkg = host_package(
            "test.cand.wide",
            json!({
                "implementation": { "kind": "native", "implementation": CONSUMER_IMPL },
                "configuration": { "type": "object" },
                "imports": {
                    "svc": { "contract": full, "cardinality": { "kind": "one" } }
                }
            }),
        );
        let mgmt_pkg = host_package(
            "test.cand.mgmt",
            json!({
                "implementation": {
                    "kind": "native",
                    "implementation": maka_host_runtime::application::management::DEPLOYMENT_MANAGER
                },
                "configuration": { "type": "object" },
                "exports": {
                    "Management": { "contract": mgmt_contract, "availability": "required" }
                }
            }),
        );
        let gateway_pkg = host_package(
            "test.cand.gateway",
            json!({
                "implementation": { "kind": "native", "implementation": GATEWAY },
                "configuration": { "type": "object" },
                "imports": {
                    "management": { "contract": mgmt_contract, "cardinality": { "kind": "one" } }
                }
            }),
        );

        let provider_key = Uuid::new_v4();
        let wrapper_key = Uuid::new_v4();
        let mgmt_key = Uuid::new_v4();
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
                        "wrapper": {
                            "key": wrapper_key,
                            "package": { "source": "pinned", "package": wrapper_pkg.application_ref() },
                            "usePackage": "composition",
                            "bindings": {
                                "svc": [{ "kind": "instance", "path": ["provider"], "export": "svc" }]
                            }
                        },
                        "management": {
                            "key": mgmt_key,
                            "package": { "source": "pinned", "package": mgmt_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "management": [{ "kind": "instance", "path": ["management"], "export": "Management" }]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![
                    provider_pkg.clone(),
                    child_pkg.clone(),
                    wrapper_pkg.clone(),
                    wide_pkg.clone(),
                    mgmt_pkg.clone(),
                    gateway_pkg.clone(),
                ],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "management": {
                    "consumer": [gateway_key],
                    "import": "management",
                    "grant": { "methods": ["bindingCandidates"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source.clone(),
                serde_json::to_value(&configuration).unwrap(),
            )
            .await
            .unwrap();

        let mut registry = NativeRegistry::default();
        registry
            .insert(
                PROVIDER_IMPL.into(),
                Arc::new(|_context: NativeContext, _config| {
                    let export = provider_contract(&["ping", "secret"]);
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "svc".into(),
                                Published {
                                    contract: export,
                                    value: Arc::new(ProviderHandler) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        registry
            .insert(
                CONSUMER_IMPL.into(),
                Arc::new(|context: NativeContext, _config| {
                    let export = consumer_contract();
                    let services = context.services().clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "api".into(),
                                Published {
                                    contract: export,
                                    value: Arc::new(ConsumerHandler { services })
                                        as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();


        let host = Host::open_with_options(
            store.clone(),
            deployment,
            registry,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        #[cfg(unix)]
        let socket = dir.path().join("host.sock");
        #[cfg(windows)]
        let socket =
            std::path::PathBuf::from(format!(r"\\.\pipe\maka-cws-test-{}", Uuid::new_v4()));
        let listener = LocalListener::bind(&socket).unwrap();
        let serving = host.clone();
        let serve_stop = CancellationToken::new();
        let stop_for_task = serve_stop.clone();
        let serve_task = tokio::spawn(async move {
            let _ = serving.serve_local(listener, stop_for_task).await;
        });

        let client = Client::connect(&socket, None).await.unwrap();

        // Wide consumer ({ping, secret}) must see provider/svc, NOT wrapper/Forwarded ({ping}).
        let wide_res = call_query(
            &client,
            "management",
            "bindingCandidates",
            json!({
                "source": source,
                "consumer": {
                    "kind": "package",
                    "package": wide_pkg.application_ref(),
                    "usePackage": "host"
                },
                "import": "svc",
                "includePackages": false
            }),
        )
        .await
        .unwrap();
        let wide_labels: Vec<&str> = wide_res["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["label"].as_str())
            .collect();
        assert!(wide_labels.contains(&"provider / svc"), "labels: {wide_labels:?}");
        assert!(
            !wide_labels.contains(&"wrapper / Forwarded"),
            "narrowed Forwarded export must not be offered to wide consumer: {wide_labels:?}"
        );

        // Narrow consumer ({ping}) still sees BOTH provider/svc and wrapper/Forwarded.
        let narrow_res = call_query(
            &client,
            "management",
            "bindingCandidates",
            json!({
                "source": source,
                "consumer": {
                    "kind": "package",
                    "package": child_pkg.application_ref(),
                    "usePackage": "host"
                },
                "import": "svc",
                "includePackages": false
            }),
        )
        .await
        .unwrap();
        let narrow_labels: Vec<&str> = narrow_res["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["label"].as_str())
            .collect();
        assert!(narrow_labels.contains(&"provider / svc"), "labels: {narrow_labels:?}");
        assert!(
            narrow_labels.contains(&"wrapper / Forwarded"),
            "narrowed Forwarded export must remain available to narrow consumer: {narrow_labels:?}"
        );

        drop(client);
        serve_stop.cancel();
        let _ = serve_task.await;
        host.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
