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
fn only_the_previous_product_management_default_gains_room_spaces() {
    let old = endpoint(1, "management", &["read", "watch"], false);
    let new = endpoint(1, "management", &["read", "watch", "roomSpaces"], false);
    let previous = BTreeMap::from([("management".into(), old.clone())]);
    let broader = endpoint(
        1,
        "management",
        &["read", "watch", "roomSpaces", "write"],
        false,
    );
    let rebound = endpoint(2, "management", &["read", "watch", "roomSpaces"], false);

    for (current, after, managed, migrate) in [
        (old.clone(), &new, true, true),
        (old.clone(), &new, false, false),
        (old.clone(), &broader, true, false),
        (old, &rebound, true, false),
        (
            endpoint(1, "management", &["read"], false),
            &new,
            true,
            false,
        ),
        (
            endpoint(2, "management", &["read", "watch"], false),
            &new,
            true,
            false,
        ),
        (
            endpoint(1, "management", &["read", "watch"], true),
            &new,
            true,
            false,
        ),
    ] {
        let target = BTreeMap::from([("management".into(), after.clone())]);
        let mut selection = Selection::PublicHost {
            endpoints: BTreeMap::from([
                ("agent".into(), endpoint(3, "agent", &["list"], false)),
                ("management".into(), current.clone()),
            ]),
            product_methods: managed.then(|| "agent".to_owned()).into_iter().collect(),
        };
        let changes = rebase_endpoints(&mut selection, &previous, &target);
        if migrate {
            assert!(!changes.is_empty());
        }
        let Selection::PublicHost {
            endpoints,
            product_methods,
        } = &selection;
        let expected = if migrate { &new } else { &current };
        assert_eq!(
            endpoints["management"].grant.methods,
            expected.grant.methods
        );
        assert!(!product_methods.contains("management"));
    }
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

#[test]
fn rebase_promotes_unmodified_product_endpoint_for_method_refresh_without_widening_custom_grants() {
    let old_decisions = endpoint(
        2,
        "decisions_api",
        &["credential", "evaluate", "save", "snapshot"],
        true,
    );
    let new_decisions = endpoint(
        2,
        "decisions_api",
        &["credential", "evaluate", "save", "snapshot", "status"],
        true,
    );
    let previous = BTreeMap::from([
        ("agent".into(), endpoint(1, "agent", &["list"], true)),
        ("decisions_api".into(), old_decisions.clone()),
    ]);
    let target = BTreeMap::from([
        ("agent".into(), endpoint(1, "agent", &["list"], true)),
        ("decisions_api".into(), new_decisions),
    ]);

    // 1. Product-managed Host with unmodified decisions_api grant joins product_methods.
    let mut managed = Selection::PublicHost {
        endpoints: BTreeMap::from([
            ("agent".into(), endpoint(1, "agent", &["list"], true)),
            ("decisions_api".into(), old_decisions.clone()),
        ]),
        product_methods: ["agent".into()].into_iter().collect(),
    };
    rebase_endpoints(&mut managed, &previous, &target);
    let Selection::PublicHost {
        product_methods, ..
    } = &managed;
    assert!(product_methods.contains("decisions_api"));

    // 2. Product-managed Host whose decisions_api grant was narrowed by the user is preserved.
    let mut narrowed = Selection::PublicHost {
        endpoints: BTreeMap::from([
            ("agent".into(), endpoint(1, "agent", &["list"], true)),
            (
                "decisions_api".into(),
                endpoint(2, "decisions_api", &["snapshot"], true),
            ),
        ]),
        product_methods: ["agent".into()].into_iter().collect(),
    };
    rebase_endpoints(&mut narrowed, &previous, &target);
    let Selection::PublicHost {
        product_methods, ..
    } = &narrowed;
    assert!(!product_methods.contains("decisions_api"));

    // 3. Explicit generic Host never auto-enrolls decisions_api into product_methods.
    let mut generic = Selection::PublicHost {
        endpoints: BTreeMap::from([
            ("agent".into(), endpoint(1, "agent", &["list"], true)),
            ("decisions_api".into(), old_decisions),
        ]),
        product_methods: Default::default(),
    };
    rebase_endpoints(&mut generic, &previous, &target);
    let Selection::PublicHost {
        product_methods, ..
    } = &generic;
    assert!(!product_methods.contains("decisions_api"));

    // 4. Another product endpoint explicitly removed from product_methods (even with identical
    //    methods) is never silently re-enrolled during upgrade.
    let mut pinned_agent = Selection::PublicHost {
        endpoints: BTreeMap::from([
            ("agent".into(), endpoint(1, "agent", &["list"], true)),
            ("settings".into(), endpoint(3, "settings", &["read"], true)),
        ]),
        product_methods: ["settings".into()].into_iter().collect(),
    };
    let prev_with_settings = BTreeMap::from([
        ("agent".into(), endpoint(1, "agent", &["list"], true)),
        ("settings".into(), endpoint(3, "settings", &["read"], true)),
    ]);
    let target_with_settings = BTreeMap::from([
        (
            "agent".into(),
            endpoint(1, "agent", &["list", "new_method"], true),
        ),
        ("settings".into(), endpoint(3, "settings", &["read"], true)),
    ]);
    rebase_endpoints(
        &mut pinned_agent,
        &prev_with_settings,
        &target_with_settings,
    );
    let Selection::PublicHost {
        product_methods, ..
    } = &pinned_agent;
    assert!(!product_methods.contains("agent"));
    assert!(product_methods.contains("settings"));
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
    #[cfg(unix)]
    let socket = {
        use std::os::unix::fs::PermissionsExt as _;
        let socket_dir = dir.path().join("sock");
        std::fs::create_dir(&socket_dir).unwrap();
        std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        socket_dir.join("host.sock")
    };
    #[cfg(windows)]
    let socket =
        std::path::PathBuf::from(format!(r"\\.\pipe\maka-pub-test-{}", uuid::Uuid::new_v4()));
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

    // Old launcher -> new Host: an older launcher sends Request::Publication without
    // include_authorized_methods, sees full provider methods in catalogue, and calls Configure
    // with {ping, secret} on the product_methods-owned endpoint. Host must omit
    // authorized_methods for legacy Publication requests, clamp product_methods back to
    // consumer-authorized {ping} without persisting "secret", and keep rejecting explicit grants.
    let legacy_stream = maka_host_runtime::ipc::connect(&socket).await.unwrap();
    let (legacy_read, mut legacy_write) = tokio::io::split(legacy_stream);
    let legacy_opening = json!({
        "version": maka_host_runtime::application::host::VERSION,
        "epoch": host.epoch(),
        "request": { "kind": "publication" }
    });
    maka_host_runtime::application::transport::wire::write(&mut legacy_write, &legacy_opening)
        .await
        .unwrap();
    let mut legacy_reader =
        maka_host_runtime::application::transport::wire::Reader::new(legacy_read);
    let legacy_resp: serde_json::Value = legacy_reader.read().await.unwrap();
    assert_eq!(legacy_resp["kind"], json!("publication"));
    assert!(
        !legacy_resp["value"]["Ok"]
            .as_object()
            .unwrap()
            .contains_key("authorized_methods"),
        "legacy Publication response must omit authorized_methods: {legacy_resp}"
    );

    let live_pub = client.publication().await.unwrap();
    let mut old_launcher_desired = live_pub.configuration.clone();
    {
        let Selection::PublicHost { endpoints, .. } = &mut old_launcher_desired;
        endpoints
            .get_mut("svc")
            .unwrap()
            .grant
            .methods
            .insert("secret".into());
    }
    client
        .configure(
            live_pub.source.clone(),
            live_pub.configuration.clone(),
            old_launcher_desired,
        )
        .await
        .expect("old launcher product_methods refresh must succeed without widening grant");

    // "secret" must NEVER be written to persisted/live configuration and remains uncallable.
    let after_pub = client.publication().await.unwrap();
    let Selection::PublicHost { endpoints, .. } = &after_pub.configuration;
    assert_eq!(
        endpoints["svc"].grant.methods,
        BTreeSet::from(["ping".to_string()])
    );
    let mut secret_after = client
        .call("svc", "secret".to_string(), json!({}), Default::default())
        .await
        .unwrap();
    assert!(
        secret_after.start().await.is_err(),
        "secret must remain rejected after legacy product_methods refresh"
    );

    // Explicit (non-product_methods) grant requesting "secret" MUST still be strictly rejected.
    let mut explicit_widening = after_pub.configuration.clone();
    {
        let Selection::PublicHost {
            endpoints,
            product_methods,
        } = &mut explicit_widening;
        product_methods.clear();
        endpoints
            .get_mut("svc")
            .unwrap()
            .grant
            .methods
            .insert("secret".into());
    }
    assert!(
        client
            .configure(
                after_pub.source.clone(),
                after_pub.configuration.clone(),
                explicit_widening,
            )
            .await
            .is_err(),
        "explicit grant outside consumer subset must be rejected"
    );

    // New launcher -> old Host wire compat: opt-in Publication request is accepted by v1 unit
    // variant Request::Publication, and v1 Publication response (without authorized_methods)
    // falls back cleanly to catalogue contract methods.
    #[derive(serde::Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    enum V1Request {
        Publication,
    }
    let opt_in_json = serde_json::to_value(
        maka_host_runtime::application::host::protocol::Request::Publication {
            include_authorized_methods: true,
        },
    )
    .unwrap();
    assert!(matches!(
        serde_json::from_value::<V1Request>(opt_in_json).unwrap(),
        V1Request::Publication
    ));
    let v1_pub: maka_host_runtime::application::host::Publication =
        serde_json::from_value(legacy_resp["value"]["Ok"].clone()).unwrap();
    assert!(v1_pub.authorized_methods.is_none());

    drop(client);
    serve_stop.cancel();
    let _ = serve_task.await;
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn bundled_initial_selection_matches_service_contracts_and_rejects_drift() {
    let (packages, authoring) = super::super::super::load_product().unwrap();
    let release = super::super::super::bundle_fingerprint().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root_path = dunce::canonicalize(workspace.path()).unwrap();
    let (sources, baseline) = super::super::super::baseline::generate(
        super::super::super::baseline::Environment {
            workspace: root_path,
            home: None,
            helper: super::super::super::baseline::helper().unwrap(),
            locale: "en".into(),
        },
        Uuid::new_v4(),
        BTreeMap::new(),
        &packages,
        &authoring,
        &release,
    )
    .await
    .unwrap();
    let prepared = PreparedApplication::new(
        sources.host.clone(),
        vec![],
        packages.into_values().chain([baseline]).collect(),
    )
    .unwrap();

    let mut selection = super::super::initial_selection(sources.endpoints.clone(), prepared.plan())
        .expect("bundled product endpoints must already match their consumer service contracts");
    assert!(
        refresh_from_plan(&mut selection, prepared.plan())
            .unwrap()
            .is_empty(),
        "reopening a fresh product Host must not widen any endpoint grant"
    );

    let mut drifted = sources.endpoints;
    let notes = drifted.get_mut("notes").expect("bundled notes endpoint");
    assert!(notes.grant.methods.remove("applyPatch"));
    let error = super::super::initial_selection(drifted, prepared.plan())
        .err()
        .expect(
            "drifted product endpoint must fail initial_selection instead of widening on restart",
        )
        .to_string();
    assert!(
        error.contains("/publication/endpoints/notes/grant/methods"),
        "{error}"
    );
}
