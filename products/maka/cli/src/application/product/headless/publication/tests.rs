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

use super::*;
use maka_host_runtime::application::transport::Grant;
use maka_plugin_core::composition::InstanceId;
use serde_json::json;
use uuid::Uuid;

fn endpoint(consumer: u128, import: &str, methods: &[&str], recovery: bool) -> HostEndpoint {
    HostEndpoint {
        consumer: InstanceId(vec![Uuid::from_u128(consumer)]),
        import: import.into(),
        grant: Grant {
            methods: methods.iter().map(|name| (*name).into()).collect(),
            recovery,
        },
    }
}

#[test]
fn rebase_updates_default_routes_without_restoring_or_expanding_grants() {
    let previous = BTreeMap::from([
        (
            "service".into(),
            endpoint(1, "old", &["read", "write"], true),
        ),
        ("retired".into(), endpoint(1, "retired", &["read"], true)),
        ("opted-out".into(), endpoint(1, "optional", &["read"], true)),
        ("redirected".into(), endpoint(1, "default", &["read"], true)),
    ]);
    let target = BTreeMap::from([
        (
            "service".into(),
            endpoint(2, "current", &["read", "write", "erase"], true),
        ),
        ("replacement".into(), endpoint(2, "new", &["read"], true)),
        ("opted-out".into(), endpoint(1, "optional", &["read"], true)),
        ("redirected".into(), endpoint(2, "default", &["read"], true)),
    ]);
    let mut selection: Selection = serde_json::from_value(json!({
        "kind":"public_host",
        "endpoints":{
            "service":endpoint(1, "old", &["read"], false),
            "retired":endpoint(1, "retired", &["read"], false),
            "redirected":endpoint(3, "private", &["read"], false),
            "user-api":endpoint(4, "custom", &["write"], false)
        },
        "productMethods":["retired"]
    }))
    .unwrap();

    assert_eq!(
        rebase_endpoints(&mut selection, &previous, &target),
        [
            "/publication/endpoints/retired: remove obsolete product endpoint",
            "/publication/endpoints/service: follow current product binding",
        ]
    );
    selection.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&selection).unwrap(),
        json!({
            "kind":"public_host",
            "endpoints":{
                "service":{
                    "consumer":["00000000-0000-0000-0000-000000000002"],
                    "import":"current","grant":{"methods":["read"],"recovery":false}
                },
                "redirected":{
                    "consumer":["00000000-0000-0000-0000-000000000003"],
                    "import":"private","grant":{"methods":["read"],"recovery":false}
                },
                "user-api":{
                    "consumer":["00000000-0000-0000-0000-000000000004"],
                    "import":"custom","grant":{"methods":["write"],"recovery":false}
                }
            }
        })
    );
}

#[test]
fn a_redirected_endpoint_keeps_its_route_and_reports_its_unavailable_binding() {
    let previous = BTreeMap::from([("external".into(), endpoint(1, "default", &["read"], true))]);
    let mut selection = Selection::PublicHost {
        endpoints: BTreeMap::from([(
            "external".into(),
            endpoint(3, "private-export", &["read"], false),
        )]),
        product_methods: Default::default(),
    };
    rebase_endpoints(&mut selection, &previous, &BTreeMap::new());
    let plan = Plan::prepare(
        &Input {
            base: None,
            instances: BTreeMap::new(),
            ui: None,
        },
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let error = refresh_from_plan(&mut selection, &plan)
        .unwrap_err()
        .to_string();
    assert!(error.contains("endpoint \"external\""), "{error}");
    assert!(error.contains("import \"private-export\""), "{error}");
    assert!(
        error.contains("00000000-0000-0000-0000-000000000003"),
        "{error}"
    );
}

#[test]
fn rebase_admits_new_first_party_product_endpoints_without_overriding_opt_out_or_generic_hosts() {
    let notes = endpoint(2, "notes", &["list", "read", "create"], true);
    let previous = BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]);
    let target = BTreeMap::from([
        ("agent".into(), endpoint(1, "agent", &["list"], true)),
        ("notes".into(), notes.clone()),
    ]);

    // 1. Product-managed Host upgrading from pre-notes baseline admits "notes".
    let mut managed = Selection::PublicHost {
        endpoints: BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]),
        product_methods: ["agent".into()].into_iter().collect(),
    };
    assert_eq!(
        rebase_endpoints(&mut managed, &previous, &target),
        ["/publication/endpoints/notes: publish new product endpoint"]
    );
    let Selection::PublicHost {
        endpoints,
        product_methods,
        ..
    } = &managed;
    assert_eq!(
        serde_json::to_value(endpoints.get("notes")).unwrap(),
        serde_json::to_value(&notes).unwrap()
    );
    assert!(product_methods.contains("notes"));

    // 2. Previously present endpoint opted out by the user stays absent.
    let mut opted_out = Selection::PublicHost {
        endpoints: BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]),
        product_methods: ["agent".into()].into_iter().collect(),
    };
    assert!(rebase_endpoints(&mut opted_out, &target, &target).is_empty());
    let Selection::PublicHost { endpoints, .. } = &opted_out;
    assert!(!endpoints.contains_key("notes"));

    // 3. Explicit generic Host (empty product_methods) never auto-admits new endpoints.
    let mut generic = Selection::PublicHost {
        endpoints: BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]),
        product_methods: Default::default(),
    };
    assert!(rebase_endpoints(&mut generic, &previous, &target).is_empty());
    let Selection::PublicHost { endpoints, .. } = &generic;
    assert!(!endpoints.contains_key("notes"));
}

#[tokio::test]
async fn prepare_live_publication_keeps_narrowed_product_endpoint_current() {
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner, private_directory},
    };
    use maka_host_runtime::application::{
        Handler, HandlerResult, HandlerValue, NativeActivation, NativeRegistry,
        host::{Host, LifecycleMode, Options},
        transport::Reply,
    };
    use maka_plugin_core::{
        contract::{Contract, Method, MethodMode},
        runtime::Published,
    };
    use std::sync::Arc;

    let query_method = || Method {
        mode: MethodMode::Query,
        input: json!({ "type": "object" }).into(),
        output: json!({ "type": "object" }).into(),
        progress: None,
        resources: BTreeMap::new(),
    };
    let full_contract = Contract {
        name: "test.LiveRefresh".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                ("ping".into(), query_method()),
                ("secret".into(), query_method()),
            ]),
        },
    };
    let narrowed_contract = Contract {
        name: "test.LiveRefresh".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([("ping".into(), query_method())]),
        },
    };

    let provider_pkg = Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": "test.refresh.provider",
            "displayName": "Refresh Provider",
            "application": {
                "host": {
                    "implementation": { "kind": "native", "implementation": "test.refresh.provider" },
                    "configuration": { "type": "object" },
                    "exports": {
                        "svc": { "contract": full_contract, "availability": "required" }
                    }
                }
            }
        }))
        .unwrap(),
    )]))
    .unwrap();

    let consumer_pkg = Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": "test.refresh.consumer",
            "displayName": "Refresh Consumer",
            "application": {
                "host": {
                    "implementation": { "kind": "native", "implementation": "test.refresh.consumer" },
                    "configuration": { "type": "object" },
                    "imports": {
                        "svc": { "contract": narrowed_contract, "cardinality": { "kind": "one" } }
                    }
                }
            }
        }))
        .unwrap(),
    )]))
    .unwrap();

    struct SvcHandler;
    impl Handler for SvcHandler {
        fn call(
            &self,
            method: String,
            _: serde_json::Value,
            _: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async move { Ok(HandlerValue::Json(json!({ "method": method }))) })
        }
    }

    let mut native = NativeRegistry::default();
    let full_for_provider = full_contract.clone();
    native
        .insert(
            "test.refresh.provider".into(),
            Arc::new(move |_, _| {
                let full_for_provider = full_for_provider.clone();
                Box::pin(async move {
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "svc".into(),
                            Published {
                                contract: full_for_provider,
                                value: Arc::new(SvcHandler) as Arc<dyn Handler>,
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
            "test.refresh.consumer".into(),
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
    let deployment = Uuid::new_v4();
    let consumer_key = Uuid::new_v4();
    let source = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "provider": {
                        "key": Uuid::new_v4(),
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
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![provider_pkg, consumer_pkg],
        )
        .await
        .unwrap();

    let configuration = Selection::PublicHost {
        endpoints: serde_json::from_value(json!({
            "svc": {
                "consumer": [consumer_key],
                "import": "svc",
                "grant": { "methods": ["ping"], "recovery": false }
            }
        }))
        .unwrap(),
        product_methods: BTreeSet::from(["svc".into()]),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();

    let host = Host::open_with_options(
        store,
        deployment,
        native,
        None,
        configuration,
        Options {
            lifecycle_mode: LifecycleMode::Ephemeral,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let socket_dir = dir.path().join("sock");
    std::fs::create_dir(&socket_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let socket = socket_dir.join("host.sock");
    let listener = maka_host_runtime::ipc::LocalListener::bind(&socket).unwrap();
    let serve_stop = tokio_util::sync::CancellationToken::new();
    let serving = host.clone();
    let stop_for_task = serve_stop.clone();
    let serve_task = tokio::spawn(async move {
        let _ = serving.serve_local(listener, stop_for_task).await;
    });
    let client = Client::connect(&socket, None).await.unwrap();

    // Live publication refresh must stay Current instead of trying to widen grant to "secret".
    assert!(matches!(
        prepare_live_publication(&client).await.unwrap(),
        LivePublication::Current
    ));

    // "ping" stays callable and "secret" stays rejected.
    let mut ok_call = client
        .call("svc", "ping".to_string(), json!({}), Default::default())
        .await
        .unwrap();
    ok_call.start().await.unwrap();
    let ok_reply = ok_call.receive().await.unwrap();
    assert!(matches!(
        ok_reply,
        Reply::Finished { result: Ok(ref v), .. } if v == &json!({ "method": "ping" })
    ));

    let mut secret_call = client
        .call("svc", "secret".to_string(), json!({}), Default::default())
        .await
        .unwrap();
    let secret_err = secret_call
        .start()
        .await
        .expect_err("secret must be rejected");
    assert!(
        secret_err.contains("not granted") || secret_err.contains("undeclared"),
        "unexpected error: {secret_err}"
    );

    drop(client);
    serve_stop.cancel();
    let _ = serve_task.await;
    host.shutdown().await.unwrap();
}
