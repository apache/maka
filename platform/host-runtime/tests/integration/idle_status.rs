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
        NativeOwner, NativeRegistry, NativeRetirement,
        host::{Client, Configuration, Host, LifecycleMode, Options},
        transport::{GATEWAY, Reply},
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use maka_plugin_core::runtime::Published;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const IDLE_TEST_IMPL: &str = "test.idle_status.service";

fn idle_contract() -> Contract {
    Contract {
        name: "test.IdleStatus".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                (
                    "watch".into(),
                    Method {
                        input: json!({"type": "object"}).into(),
                        output: json!({"type": "object"}).into(),
                        progress: None,
                        mode: MethodMode::Subscription,
                        resources: Default::default(),
                    },
                ),
                (
                    "hold".into(),
                    Method {
                        input: json!({"type": "object"}).into(),
                        output: json!({"type": "object"}).into(),
                        progress: None,
                        mode: MethodMode::Query,
                        resources: Default::default(),
                    },
                ),
            ]),
        },
    }
}

fn package(id: &str, host: Value) -> Package {
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({"schemaVersion": 1, "id": id, "application": {"host": host}}))
            .unwrap(),
    )]))
    .unwrap()
}

struct TestHandler {
    watch_ready: Arc<Notify>,
    hold_entered: Arc<Notify>,
    hold_release: Arc<Notify>,
}

impl Handler for TestHandler {
    fn call(
        &self,
        method: String,
        _input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let watch_ready = self.watch_ready.clone();
        let hold_entered = self.hold_entered.clone();
        let hold_release = self.hold_release.clone();
        Box::pin(async move {
            match method.as_str() {
                "watch" => {
                    context
                        .emit(json!({"event": "ready"}))
                        .await
                        .map_err(|e| e.to_string())?;
                    watch_ready.notify_one();
                    context.scope().cancellation.cancelled().await;
                    Ok(HandlerValue::Json(json!({})))
                }
                "hold" => {
                    hold_entered.notify_one();
                    hold_release.notified().await;
                    Ok(HandlerValue::Json(json!({"ok": true})))
                }
                other => Err(format!("unexpected method {other}").into()),
            }
        })
    }
}

struct ToggleOwner {
    busy: Arc<AtomicBool>,
}

impl NativeOwner for ToggleOwner {
    fn prepare_retirement(&self) -> Option<Box<dyn NativeRetirement>> {
        (!self.busy.load(Ordering::SeqCst)).then(|| Box::new(()) as _)
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_status_allows_passive_observations_and_blocks_active_work() {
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
    let contract = idle_contract();
    let service_pkg = package(
        "test.idle.service",
        json!({
            "implementation": {"kind": "native", "implementation": IDLE_TEST_IMPL},
            "configuration": {"type": "object"},
            "imports": {},
            "exports": {"Idle": {"contract": contract, "availability": "required"}}
        }),
    );
    let gateway_pkg = package(
        "test.idle.gateway",
        json!({
            "implementation": {"kind": "native", "implementation": GATEWAY},
            "configuration": {"type": "object"},
            "exports": {},
            "imports": {"idle": {"contract": contract, "cardinality": {"kind": "one"}}}
        }),
    );
    let service_key = Uuid::new_v4();
    let gateway_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let source = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "service": {
                        "key": service_key,
                        "package": {"source": "pinned", "package": service_pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {}}
                    },
                    "gateway": {
                        "key": gateway_key,
                        "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {"idle": [{"kind": "instance", "path": ["service"], "export": "Idle"}]}
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![service_pkg, gateway_pkg],
        )
        .await
        .unwrap();
    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "idle": {"consumer": [gateway_key], "import": "idle", "grant": {"methods": ["watch", "hold"], "recovery": false}}
        }))
        .unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();

    let native_busy = Arc::new(AtomicBool::new(false));
    let watch_ready = Arc::new(Notify::new());
    let hold_entered = Arc::new(Notify::new());
    let hold_release = Arc::new(Notify::new());

    let mut native = NativeRegistry::default();
    let busy_for_factory = native_busy.clone();
    let watch_ready_for_factory = watch_ready.clone();
    let hold_entered_for_factory = hold_entered.clone();
    let hold_release_for_factory = hold_release.clone();
    native
        .insert(
            IDLE_TEST_IMPL.into(),
            Arc::new(move |_context: NativeContext, _config: Value| {
                let busy = busy_for_factory.clone();
                let watch_ready = watch_ready_for_factory.clone();
                let hold_entered = hold_entered_for_factory.clone();
                let hold_release = hold_release_for_factory.clone();
                Box::pin(async move {
                    let handler: Arc<dyn Handler> = Arc::new(TestHandler {
                        watch_ready,
                        hold_entered,
                        hold_release,
                    });
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Idle".into(),
                            Published {
                                contract: idle_contract(),
                                value: handler,
                            },
                        )])),
                        owner: Arc::new(ToggleOwner { busy }),
                    }
                })
            }),
        )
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
    let endpoint = dir.path().join("host.sock");
    let listener = LocalListener::bind(&endpoint).unwrap();
    let cancel = CancellationToken::new();
    let serve_host = host.clone();
    let serve_cancel = cancel.clone();
    let serve_task = tokio::spawn(async move {
        let _ = serve_host.serve_local(listener, serve_cancel).await;
    });

    // Open a connected desktop-like client with a passive UI observation subscription.
    let client = Client::connect(&endpoint, Some(host.epoch()))
        .await
        .unwrap();
    let mut sub = client
        .call("idle", "watch".into(), json!({}), Attachments::default())
        .await
        .unwrap();
    sub.start().await.unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(5), sub.receive())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(ack, Reply::Subscribed),
        "expected Subscribed, got {ack:?}"
    );
    let first = tokio::time::timeout(Duration::from_secs(5), sub.pull())
        .await
        .unwrap()
        .unwrap();
    let Reply::Item { value } = first else {
        panic!("expected subscription item, got {first:?}");
    };
    assert_eq!(value["event"], "ready");
    let _ = watch_ready;

    // 1. With an open passive observation: strict idle is false, observation-tolerant idle is true.
    assert!(
        !Client::is_idle(&endpoint, host.epoch(), false)
            .await
            .unwrap()
    );
    assert!(
        Client::is_idle(&endpoint, host.epoch(), true)
            .await
            .unwrap()
    );
    // Read-only idle probe must not retire or disturb the Host.
    assert!(!host.status().closing);

    // 2. Active native background work (Agent run/worker/goal) blocks both idle probe and retire.
    native_busy.store(true, Ordering::SeqCst);
    assert!(
        !Client::is_idle(&endpoint, host.epoch(), true)
            .await
            .unwrap()
    );
    assert!(
        !Client::retire_if_idle_allowing_observations(&endpoint, host.epoch())
            .await
            .unwrap()
    );
    assert!(!host.status().closing);
    native_busy.store(false, Ordering::SeqCst);

    // 3. An in-flight non-observation call blocks idle even when native_busy is false.
    let mut hold_call = client
        .call("idle", "hold".into(), json!({}), Attachments::default())
        .await
        .unwrap();
    hold_call.start().await.unwrap();
    let hold_task = tokio::spawn(async move {
        let reply = hold_call.receive().await.unwrap();
        hold_call.close().await.unwrap();
        reply
    });
    tokio::time::timeout(Duration::from_secs(5), hold_entered.notified())
        .await
        .unwrap();
    assert!(
        !Client::is_idle(&endpoint, host.epoch(), true)
            .await
            .unwrap()
    );
    assert!(
        !Client::retire_if_idle_allowing_observations(&endpoint, host.epoch())
            .await
            .unwrap()
    );
    hold_release.notify_one();
    let Reply::Finished { result, cleanup } = hold_task.await.unwrap() else {
        panic!("expected finished reply from hold");
    };
    cleanup.unwrap();
    assert_eq!(result.unwrap()["ok"], true);

    // 4. Once active work settles, only the passive observation remains: idle is true and
    //    retire_if_idle_allowing_observations cleanly retires the Host without interruption.
    assert!(
        Client::is_idle(&endpoint, host.epoch(), true)
            .await
            .unwrap()
    );
    assert!(
        Client::retire_if_idle_allowing_observations(&endpoint, host.epoch())
            .await
            .unwrap()
    );
    assert!(host.status().closing);

    cancel.cancel();
    let _ = serve_task.await;
}

#[tokio::test]
async fn priority_endpoint_startup_does_not_wait_for_slow_background_plugin_and_records_timings() {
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

    let core_pkg = package(
        "test.startup.core",
        json!({
            "implementation": {"kind": "native", "implementation": "test.startup.core"},
            "configuration": {"type": "object"},
            "exports": {"svc": {"contract": idle_contract(), "availability": "required"}}
        }),
    );
    let bg_pkg = package(
        "test.startup.bg",
        json!({
            "implementation": {"kind": "native", "implementation": "test.startup.bg"},
            "configuration": {"type": "object"},
            "exports": {"bg": {"contract": idle_contract(), "availability": "required"}}
        }),
    );
    let gateway_pkg = package(
        "test.startup.gateway",
        json!({
            "implementation": {"kind": "native", "implementation": GATEWAY},
            "configuration": {"type": "object"},
            "imports": {"svc": {"contract": idle_contract(), "cardinality": {"kind": "one"}}}
        }),
    );

    let core_key = Uuid::new_v4();
    let bg_key = Uuid::new_v4();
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
                        "package": {"source": "pinned", "package": core_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "slow_bg": {
                        "key": bg_key,
                        "package": {"source": "pinned", "package": bg_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "gateway": {
                        "key": gateway_key,
                        "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {
                            "svc": [{"kind": "instance", "path": ["core"], "export": "svc"}]
                        }
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![core_pkg, bg_pkg, gateway_pkg],
        )
        .await
        .unwrap();

    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "svc": {
                "consumer": [gateway_key],
                "import": "svc",
                "grant": {"methods": ["hold"], "recovery": false}
            }
        }))
        .unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();

    struct NoopHandler;
    impl Handler for NoopHandler {
        fn call(
            &self,
            _method: String,
            _input: Value,
            _context: Context,
        ) -> BoxFuture<'static, HandlerResult> {
            Box::pin(async { Ok(HandlerValue::Json(json!({"ok": true}))) })
        }
    }

    let core_ready = Arc::new(AtomicBool::new(false));
    let bg_saw_core_ready = Arc::new(AtomicBool::new(false));
    let bg_entered = Arc::new(Notify::new());
    let bg_release = Arc::new(Notify::new());

    let mut native = NativeRegistry::default();
    let core_ready_for_core = core_ready.clone();
    native
        .insert(
            "test.startup.core".into(),
            Arc::new(move |_context, _input| {
                let core_ready = core_ready_for_core.clone();
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    core_ready.store(true, Ordering::SeqCst);
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "svc".into(),
                            Published {
                                contract: idle_contract(),
                                value: Arc::new(NoopHandler) as Arc<dyn Handler>,
                            },
                        )])),
                        owner: Arc::new(()),
                    }
                })
            }),
        )
        .unwrap();

    let core_ready_for_bg = core_ready.clone();
    let bg_saw_for_bg = bg_saw_core_ready.clone();
    let bg_entered_for_bg = bg_entered.clone();
    let bg_release_for_bg = bg_release.clone();
    native
        .insert(
            "test.startup.bg".into(),
            Arc::new(move |_context, _input| {
                let core_ready = core_ready_for_bg.clone();
                let bg_saw = bg_saw_for_bg.clone();
                let entered = bg_entered_for_bg.clone();
                let release = bg_release_for_bg.clone();
                Box::pin(async move {
                    bg_saw.store(core_ready.load(Ordering::SeqCst), Ordering::SeqCst);
                    entered.notify_one();
                    release.notified().await;
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "bg".into(),
                            Published {
                                contract: idle_contract(),
                                value: Arc::new(NoopHandler) as Arc<dyn Handler>,
                            },
                        )])),
                        owner: Arc::new(()),
                    }
                })
            }),
        )
        .unwrap();

    let host = tokio::time::timeout(
        Duration::from_secs(3),
        Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        ),
    )
    .await
    .expect("Host::open must not block on slow non-endpoint background plugin")
    .unwrap();

    assert!(
        host.startup_timings().slowest_plugin.is_some(),
        "startup timings must capture slowest initialized plugin"
    );

    tokio::time::timeout(Duration::from_secs(3), bg_entered.notified())
        .await
        .expect("background plugin must begin initializing after priority wave settles");
    assert!(
        bg_saw_core_ready.load(Ordering::SeqCst),
        "non-endpoint plugin must not contend with priority wave before endpoint deps finish"
    );

    bg_release.notify_one();
    host.shutdown().await.unwrap();
    store.drain().await;
}

#[tokio::test]
async fn failed_endpoints_start_preserves_prior_peer_pairing_invites() {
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

    let now_ms = 1_700_000_000_000_u64;
    let prior_grant = "previous-publication-grant".to_string();
    let invite_id = "prior-invite".to_string();
    {
        let config_store = maka_config::ConfigurationStore::for_root(root.clone())
            .await
            .unwrap();
        config_store
            .create_host_peer_pairing_invite(
                maka_config::access::NewHostPeerPairingInvite {
                    invite_id: invite_id.clone(),
                    secret_hash: [7_u8; 32],
                    host_grant: prior_grant.clone(),
                    label: None,
                    expires_at_ms: now_ms + 60_000,
                    created_at: "2026-01-01T00:00:00Z".into(),
                },
                now_ms,
            )
            .await
            .unwrap();
        assert_eq!(
            config_store
                .host_peer_pairing_invite_state(invite_id.clone(), prior_grant.clone(), now_ms)
                .await
                .unwrap(),
            maka_config::access::PairingInviteState::Pending
        );
    }

    let store = Arc::new(
        RootStore::open(root.clone(), ROOT_MIGRATIONS)
            .await
            .unwrap(),
    );
    let failing_pkg = package(
        "test.failing.core",
        json!({
            "implementation": {"kind": "native", "implementation": "test.failing.core"},
            "configuration": {"type": "object"},
            "exports": {"svc": {"contract": idle_contract(), "availability": "required"}}
        }),
    );
    let gateway_pkg = package(
        "test.failing.gateway",
        json!({
            "implementation": {"kind": "native", "implementation": GATEWAY},
            "configuration": {"type": "object"},
            "imports": {"svc": {"contract": idle_contract(), "cardinality": {"kind": "one"}}}
        }),
    );

    let failing_key = Uuid::new_v4();
    let gateway_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let source = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "core": {
                        "key": failing_key,
                        "package": {"source": "pinned", "package": failing_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "gateway": {
                        "key": gateway_key,
                        "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {
                            "svc": [{"kind": "instance", "path": ["core"], "export": "svc"}]
                        }
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![failing_pkg, gateway_pkg],
        )
        .await
        .unwrap();
    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "svc": {
                "consumer": [gateway_key],
                "import": "svc",
                "grant": {"methods": ["nonexistent_method"], "recovery": false}
            }
        }))
        .unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();

    let mut native = NativeRegistry::default();
    native
        .insert(
            "test.failing.core".into(),
            Arc::new(move |_ctx, _cfg| {
                Box::pin(async move {
                    NativeActivation {
                        exports: Ok(BTreeMap::new()),
                        owner: Arc::new(()),
                    }
                })
            }),
        )
        .unwrap();

    let err = Host::open_with_options(
        store.clone(),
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
    .err()
    .expect("Host::open must fail when Endpoints::start rejects invalid grant");
    assert!(!err.is_empty());

    let config_store = maka_config::ConfigurationStore::for_root(root)
        .await
        .unwrap();
    assert_eq!(
        config_store
            .host_peer_pairing_invite_state(invite_id, prior_grant, now_ms)
            .await
            .unwrap(),
        maka_config::access::PairingInviteState::Pending,
        "failed startup must not prune prior publication pairing invites"
    );
    store.drain().await;
}
