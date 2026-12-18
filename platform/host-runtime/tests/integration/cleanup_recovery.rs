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
        NativeOwner, NativeRegistry,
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
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const TEST_SERVICE_IMPL: &str = "test.cleanup_recovery.service";

fn test_contract() -> Contract {
    Contract {
        name: "test.CleanupRecovery".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([(
                "ping".into(),
                Method {
                    input: json!({"type": "object"}).into(),
                    output: json!({
                        "type": "object",
                        "required": ["generation"],
                        "properties": {"generation": {"type": "string"}}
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

fn package(id: &str, host: Value) -> Package {
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({"schemaVersion": 1, "id": id, "application": {"host": host}}))
            .unwrap(),
    )]))
    .unwrap()
}

struct PingHandler {
    generation: String,
}

impl Handler for PingHandler {
    fn call(
        &self,
        method: String,
        _input: Value,
        _context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let generation = self.generation.clone();
        Box::pin(async move {
            if method != "ping" {
                return Err(format!("unexpected method {method}").into());
            }
            Ok(HandlerValue::Json(json!({ "generation": generation })))
        })
    }
}

enum CloseBehavior {
    Recoverable {
        error: String,
        closed: Arc<Notify>,
        recovery: Mutex<Option<oneshot::Receiver<Result<(), String>>>>,
    },
    Unrecoverable {
        error: String,
        closed: Arc<Notify>,
    },
    PanickingWithFakeRecovery {
        closed: Arc<Notify>,
        recovery_called: Arc<std::sync::atomic::AtomicBool>,
    },
    ImmediateOk,
}

struct ControlledOwner {
    behavior: CloseBehavior,
}

impl NativeOwner for ControlledOwner {
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        match &self.behavior {
            CloseBehavior::Recoverable { error, closed, .. }
            | CloseBehavior::Unrecoverable { error, closed } => {
                let error = error.clone();
                let closed = closed.clone();
                Box::pin(async move {
                    closed.notify_waiters();
                    Err(error)
                })
            }
            CloseBehavior::PanickingWithFakeRecovery { closed, .. } => {
                let closed = closed.clone();
                Box::pin(async move {
                    closed.notify_waiters();
                    panic!("boom during close");
                })
            }
            CloseBehavior::ImmediateOk => Box::pin(async { Ok(()) }),
        }
    }

    fn cleanup_recovery(&self) -> Option<BoxFuture<'static, Result<(), String>>> {
        match &self.behavior {
            CloseBehavior::Recoverable { recovery, .. } => {
                let rx = recovery.lock().unwrap().take()?;
                Some(Box::pin(async move {
                    rx.await
                        .unwrap_or_else(|_| Err("recovery channel dropped".into()))
                }))
            }
            CloseBehavior::PanickingWithFakeRecovery {
                recovery_called, ..
            } => {
                recovery_called.store(true, Ordering::SeqCst);
                Some(Box::pin(async { Ok(()) }))
            }
            CloseBehavior::Unrecoverable { .. } | CloseBehavior::ImmediateOk => None,
        }
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    host: Arc<Host>,
    store: Arc<RootStore>,
    deployment: Uuid,
    service_key: Uuid,
    gateway_key: Uuid,
    service_pkg: Package,
    gateway_pkg: Package,
    endpoint: std::path::PathBuf,
    serve_task: tokio::task::JoinHandle<()>,
    starts: Arc<AtomicUsize>,
}

impl Harness {
    async fn start(first_close: CloseBehavior) -> Self {
        Self::start_with_options(
            first_close,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
    }

    async fn start_with_options(first_close: CloseBehavior, options: Options) -> Self {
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
        let contract = test_contract();
        let service_pkg = package(
            "test.cleanup.service",
            json!({
                "implementation": {"kind": "native", "implementation": TEST_SERVICE_IMPL},
                "configuration": {"type": "object", "required": ["generation"], "properties": {"generation": {"type": "string"}}},
                "imports": {},
                "exports": {"Ping": {"contract": contract, "availability": "required"}}
            }),
        );
        let gateway_pkg = package(
            "test.cleanup.gateway",
            json!({
                "implementation": {"kind": "native", "implementation": GATEWAY},
                "configuration": {"type": "object"},
                "exports": {},
                "imports": {"ping": {"contract": contract, "cardinality": {"kind": "one"}}}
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
                            "configuration": {"values": {"generation": "v1"}}
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {"ping": [{"kind": "instance", "path": ["service"], "export": "Ping"}]}
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![service_pkg.clone(), gateway_pkg.clone()],
            )
            .await
            .unwrap();
        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "ping": {"consumer": [gateway_key], "import": "ping", "grant": {"methods": ["ping"], "recovery": false}}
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

        let starts = Arc::new(AtomicUsize::new(0));
        let first_close = Arc::new(Mutex::new(Some(first_close)));
        let mut native = NativeRegistry::default();
        let starts_for_factory = starts.clone();
        native
            .insert(
                TEST_SERVICE_IMPL.into(),
                Arc::new(move |_context: NativeContext, config: Value| {
                    let starts = starts_for_factory.clone();
                    let first_close = first_close.clone();
                    Box::pin(async move {
                        starts.fetch_add(1, Ordering::SeqCst);
                        let generation = config["generation"].as_str().unwrap().to_string();
                        let behavior = first_close
                            .lock()
                            .unwrap()
                            .take()
                            .unwrap_or(CloseBehavior::ImmediateOk);
                        let handler: Arc<dyn Handler> = Arc::new(PingHandler { generation });
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "Ping".into(),
                                Published {
                                    contract: test_contract(),
                                    value: handler,
                                },
                            )])),
                            owner: Arc::new(ControlledOwner { behavior }),
                        }
                    })
                }),
            )
            .unwrap();

        let host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            configuration,
            options,
        )
        .await
        .unwrap();

        let endpoint = dir.path().join("host.sock");
        let listener = LocalListener::bind(&endpoint).unwrap();
        let serving = host.clone();
        let serve_stop = CancellationToken::new();
        let serve_task = tokio::spawn(async move {
            let _ = serving.serve_local(listener, serve_stop).await;
        });

        Self {
            _dir: dir,
            host,
            store,
            deployment,
            service_key,
            gateway_key,
            service_pkg,
            gateway_pkg,
            endpoint,
            serve_task,
            starts,
        }
    }

    async fn commit_generation(&self, expected_revision: u64, generation: &str) {
        self.store
            .commit_application(
                self.deployment,
                expected_revision,
                serde_json::from_value(json!({
                    "instances": {
                        "service": {
                            "key": self.service_key,
                            "package": {"source": "pinned", "package": self.service_pkg.application_ref()},
                            "usePackage": "host",
                            "configuration": {"values": {"generation": generation}}
                        },
                        "gateway": {
                            "key": self.gateway_key,
                            "package": {"source": "pinned", "package": self.gateway_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {"ping": [{"kind": "instance", "path": ["service"], "export": "Ping"}]}
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![self.service_pkg.clone(), self.gateway_pkg.clone()],
            )
            .await
            .unwrap();
    }

    async fn connect(&self) -> Client {
        Client::connect(&self.endpoint, Some(self.host.epoch()))
            .await
            .unwrap()
    }
}

async fn ping(client: &Client) -> String {
    let mut call = client
        .call("ping", "ping".into(), json!({}), Attachments::default())
        .await
        .unwrap();
    call.start().await.unwrap();
    let generation = match call.receive().await.unwrap() {
        Reply::Finished { result, cleanup } => {
            cleanup.unwrap();
            result.unwrap()["generation"].as_str().unwrap().to_string()
        }
        other => panic!("unexpected reply: {other:?}"),
    };
    call.close().await.unwrap();
    generation
}

#[tokio::test]
async fn recoverable_cleanup_unconfirmed_fences_replacement_then_recovers_on_event() {
    let closed = Arc::new(Notify::new());
    let (release_tx, release_rx) = oneshot::channel();
    let harness = Harness::start(CloseBehavior::Recoverable {
        error: "agent_cleanup_unconfirmed".into(),
        closed: closed.clone(),
        recovery: Mutex::new(Some(release_rx)),
    })
    .await;

    let mut client = harness.connect().await;
    assert_eq!(ping(&client).await, "v1");
    assert_eq!(harness.starts.load(Ordering::SeqCst), 1);

    let closed_wait = closed.notified();
    harness.commit_generation(1, "v2").await;
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("old activation close must run");

    // Replacement must remain fenced until cleanup_recovery confirms.
    tokio::task::yield_now().await;
    assert_eq!(harness.starts.load(Ordering::SeqCst), 1);
    assert!(harness.host.status().cleanup_error.is_none());

    // Start refresh while recovery is still in flight; it must complete once recovery confirms.
    let mut refresh_task = tokio::spawn(async move {
        let res = client.refresh().await;
        (client, res)
    });
    tokio::task::yield_now().await;
    assert!(!refresh_task.is_finished());

    release_tx.send(Ok(())).unwrap();
    let (mut client, refresh_result) =
        tokio::time::timeout(Duration::from_secs(5), &mut refresh_task)
            .await
            .expect("refresh must finish after recovery confirmation")
            .unwrap();
    refresh_result.expect("refresh must succeed after recovery");

    assert_eq!(harness.starts.load(Ordering::SeqCst), 2);
    assert!(harness.host.status().cleanup_error.is_none());
    assert_eq!(ping(&client).await, "v2");

    client.close().await.unwrap();
    harness.host.shutdown().await.unwrap();
    harness.serve_task.abort();
}

#[tokio::test]
async fn host_shutdown_during_cleanup_recovery_cancels_wait_without_confirming() {
    let closed = Arc::new(Notify::new());
    let (_release_tx, release_rx) = oneshot::channel();
    let harness = Harness::start(CloseBehavior::Recoverable {
        error: "agent_cleanup_unconfirmed".into(),
        closed: closed.clone(),
        recovery: Mutex::new(Some(release_rx)),
    })
    .await;

    let mut client = harness.connect().await;
    assert_eq!(ping(&client).await, "v1");

    let closed_wait = closed.notified();
    harness.commit_generation(1, "v2").await;
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("old activation close must run");

    let refresh_task = tokio::spawn(async move { client.refresh().await });
    tokio::task::yield_now().await;

    let shutdown = tokio::time::timeout(Duration::from_secs(5), harness.host.shutdown())
        .await
        .expect("host shutdown must not hang on pending cleanup recovery");
    let error = shutdown.expect_err("cancelled recovery must not confirm cleanup");
    assert!(
        error.contains("agent_cleanup_unconfirmed"),
        "unexpected shutdown error: {error}"
    );

    let refresh_error = tokio::time::timeout(Duration::from_secs(5), refresh_task)
        .await
        .expect("in-flight refresh must unblock on host shutdown")
        .unwrap()
        .expect_err("refresh must fail when host closes");
    assert!(
        !refresh_error.is_empty(),
        "refresh must surface closing diagnostic"
    );
    harness.serve_task.abort();
}

#[tokio::test]
async fn unrecoverable_cleanup_unconfirmed_fails_refresh_fast_without_wedging() {
    let closed = Arc::new(Notify::new());
    let harness = Harness::start(CloseBehavior::Unrecoverable {
        error: "fatal_cleanup_failure".into(),
        closed: closed.clone(),
    })
    .await;

    let mut client = harness.connect().await;
    assert_eq!(ping(&client).await, "v1");

    let closed_wait = closed.notified();
    harness.commit_generation(1, "v2").await;
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("old activation close must run");

    // Refresh must converge promptly rather than hanging forever on a wedged activation.
    tokio::time::timeout(Duration::from_secs(5), client.refresh())
        .await
        .expect("refresh must not hang when cleanup is unrecoverable")
        .expect("refresh should finish with degraded catalogue");
    assert_eq!(
        harness.host.status().cleanup_error.as_deref(),
        Some("fatal_cleanup_failure")
    );
    assert_eq!(harness.starts.load(Ordering::SeqCst), 1);
    let Err(call_error) = client
        .call("ping", "ping".into(), json!({}), Attachments::default())
        .await
    else {
        panic!("calling wedged service after refresh must fail");
    };
    assert!(!call_error.is_empty());

    client.close().await.unwrap();
    let shutdown = tokio::time::timeout(Duration::from_secs(5), harness.host.shutdown())
        .await
        .expect("host shutdown must not hang");
    assert!(shutdown.is_err());
    harness.serve_task.abort();
}

#[tokio::test]
async fn close_panic_never_enters_recovery_and_stays_fenced() {
    let closed = Arc::new(Notify::new());
    let recovery_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let harness = Harness::start(CloseBehavior::PanickingWithFakeRecovery {
        closed: closed.clone(),
        recovery_called: recovery_called.clone(),
    })
    .await;

    let mut client = harness.connect().await;
    assert_eq!(ping(&client).await, "v1");

    let closed_wait = closed.notified();
    harness.commit_generation(1, "v2").await;
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("old activation close must run");

    tokio::time::timeout(Duration::from_secs(5), client.refresh())
        .await
        .expect("refresh must converge promptly after close panic")
        .expect("refresh should finish with degraded catalogue");

    assert!(
        !recovery_called.load(Ordering::SeqCst),
        "panicked close must never invoke cleanup_recovery"
    );
    assert_eq!(
        harness.starts.load(Ordering::SeqCst),
        1,
        "replacement must stay fenced after close panic"
    );
    let cleanup_error = harness
        .host
        .status()
        .cleanup_error
        .expect("panicked close must record cleanup_error");
    assert!(
        cleanup_error.contains("panicked"),
        "unexpected cleanup_error: {cleanup_error}"
    );

    client.close().await.unwrap();
    let shutdown = tokio::time::timeout(Duration::from_secs(5), harness.host.shutdown())
        .await
        .expect("host shutdown must not hang");
    assert!(shutdown.is_err());
    harness.serve_task.abort();
}

#[tokio::test]
async fn second_adoption_during_recovery_starts_latest_revision() {
    use maka_host_runtime::application::{Application, transport::PeerPolicy};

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
    let contract = test_contract();
    let pkg = package(
        "test.cleanup.service",
        json!({
            "implementation": {"kind": "native", "implementation": TEST_SERVICE_IMPL},
            "configuration": {"type": "object", "required": ["generation"], "properties": {"generation": {"type": "string"}}},
            "imports": {},
            "exports": {"Ping": {"contract": contract, "availability": "required"}}
        }),
    );
    let service_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let commit = |expected: u64, generation: &str| {
        let store = store.clone();
        let pkg = pkg.clone();
        let generation = generation.to_string();
        async move {
            store
                .commit_application(
                    deployment,
                    expected,
                    serde_json::from_value(json!({
                        "instances": {
                            "service": {
                                "key": service_key,
                                "package": {"source": "pinned", "package": pkg.application_ref()},
                                "usePackage": "host",
                                "configuration": {"values": {"generation": generation}}
                            }
                        }
                    }))
                    .unwrap(),
                    vec![],
                    vec![pkg],
                )
                .await
                .unwrap()
        }
    };
    let _rev1 = commit(0, "v1").await;

    let closed = Arc::new(Notify::new());
    let (release_tx, release_rx) = oneshot::channel();
    let started_generations = Arc::new(Mutex::new(Vec::<String>::new()));
    let first_close = Arc::new(Mutex::new(Some(CloseBehavior::Recoverable {
        error: "agent_cleanup_unconfirmed".into(),
        closed: closed.clone(),
        recovery: Mutex::new(Some(release_rx)),
    })));
    let started_for_factory = started_generations.clone();
    let mut native = NativeRegistry::default();
    native
        .insert(
            TEST_SERVICE_IMPL.into(),
            Arc::new(move |_context: NativeContext, config: Value| {
                let first_close = first_close.clone();
                let started = started_for_factory.clone();
                Box::pin(async move {
                    let generation = config["generation"].as_str().unwrap().to_string();
                    started.lock().unwrap().push(generation.clone());
                    let behavior = first_close
                        .lock()
                        .unwrap()
                        .take()
                        .unwrap_or(CloseBehavior::ImmediateOk);
                    let handler: Arc<dyn Handler> = Arc::new(PingHandler { generation });
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Ping".into(),
                            Published {
                                contract: test_contract(),
                                value: handler,
                            },
                        )])),
                        owner: Arc::new(ControlledOwner { behavior }),
                    }
                })
            }),
        )
        .unwrap();

    let loaded = store.load_application(deployment).await.unwrap().unwrap();
    let policy = Arc::new(PeerPolicy::default());
    let application =
        Application::start_loaded(store.clone(), loaded, native, policy.issuer(), policy, None)
            .unwrap();
    application.ready().await.unwrap();
    assert_eq!(*started_generations.lock().unwrap(), vec!["v1"]);

    let closed_wait = closed.notified();
    let rev2 = commit(1, "v2").await;
    application.adopt_committed(rev2).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("v1 close must run");

    // Synchronously adopt rev3 while v1 is still Recovering.
    let rev3 = commit(2, "v3").await;
    application.adopt_committed(rev3).await.unwrap();
    assert_eq!(*started_generations.lock().unwrap(), vec!["v1"]);

    release_tx.send(Ok(())).unwrap();
    tokio::time::timeout(Duration::from_secs(5), application.ready())
        .await
        .expect("ready() must complete after recovery")
        .expect("ready() must succeed");

    assert_eq!(*started_generations.lock().unwrap(), vec!["v1", "v3"]);
    assert!(application.client().snapshot().cleanup_error.is_none());
    application.shutdown().await.unwrap();
}

#[tokio::test]
async fn client_close_unblocks_in_flight_refresh_without_stopping_host_or_peer() {
    let closed = Arc::new(Notify::new());
    let (release_tx, release_rx) = oneshot::channel();
    let harness = Harness::start(CloseBehavior::Recoverable {
        error: "agent_cleanup_unconfirmed".into(),
        closed: closed.clone(),
        recovery: Mutex::new(Some(release_rx)),
    })
    .await;

    let mut client_a = harness.connect().await;
    let mut client_b = harness.connect().await;
    assert_eq!(ping(&client_a).await, "v1");
    assert_eq!(ping(&client_b).await, "v1");

    let closed_wait = closed.notified();
    harness.commit_generation(1, "v2").await;
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("old activation close must run");

    // Start client_a.refresh() against the real Host while v1 is held in Recovering,
    // then cancel it (leaving client_a in Phase::Lost) and close client_a.
    let cancelled = tokio::time::timeout(Duration::from_millis(50), client_a.refresh()).await;
    assert!(
        cancelled.is_err(),
        "refresh must remain blocked while recovery is pending"
    );

    tokio::time::timeout(Duration::from_secs(5), client_a.close())
        .await
        .expect("client_a.close() must not deadlock on in-flight refresh")
        .expect("client_a.close() must receive real Closed acknowledgement");

    let status = harness.host.status();
    assert!(!status.closing && !status.closed, "Host must remain alive");

    // Releasing recovery lets client_b refresh and reach v2 on the still-live Host.
    release_tx.send(Ok(())).unwrap();
    tokio::time::timeout(Duration::from_secs(5), client_b.refresh())
        .await
        .expect("client_b.refresh() must complete after recovery")
        .expect("client_b.refresh() must succeed");
    assert_eq!(ping(&client_b).await, "v2");

    client_b.close().await.unwrap();
    harness.host.shutdown().await.unwrap();
    harness.serve_task.abort();
}

#[tokio::test]
async fn removing_instance_with_unrecoverable_cleanup_fails_global_ready_but_keeps_healthy_active()
{
    use maka_host_runtime::application::{Application, transport::PeerPolicy};
    use maka_plugin_core::composition::InstanceId;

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
    let contract = test_contract();
    let pkg = package(
        "test.cleanup.service",
        json!({
            "implementation": {"kind": "native", "implementation": TEST_SERVICE_IMPL},
            "configuration": {"type": "object", "required": ["generation"], "properties": {"generation": {"type": "string"}}},
            "imports": {},
            "exports": {"Ping": {"contract": contract, "availability": "required"}}
        }),
    );
    let removable_key = Uuid::new_v4();
    let healthy_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let _rev1 = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "removable": {
                        "key": removable_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "removable"}}
                    },
                    "healthy": {
                        "key": healthy_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "healthy"}}
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![pkg.clone()],
        )
        .await
        .unwrap();

    let closed = Arc::new(Notify::new());
    let closed_for_factory = closed.clone();
    let mut native = NativeRegistry::default();
    native
        .insert(
            TEST_SERVICE_IMPL.into(),
            Arc::new(move |_context: NativeContext, config: Value| {
                let closed = closed_for_factory.clone();
                Box::pin(async move {
                    let generation = config["generation"].as_str().unwrap().to_string();
                    let behavior = if generation == "removable" {
                        CloseBehavior::Unrecoverable {
                            error: "fatal_remove_cleanup".into(),
                            closed,
                        }
                    } else {
                        CloseBehavior::ImmediateOk
                    };
                    let handler: Arc<dyn Handler> = Arc::new(PingHandler { generation });
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Ping".into(),
                            Published {
                                contract: test_contract(),
                                value: handler,
                            },
                        )])),
                        owner: Arc::new(ControlledOwner { behavior }),
                    }
                })
            }),
        )
        .unwrap();

    let loaded = store.load_application(deployment).await.unwrap().unwrap();
    let policy = Arc::new(PeerPolicy::default());
    let application =
        Application::start_loaded(store.clone(), loaded, native, policy.issuer(), policy, None)
            .unwrap();
    application.ready().await.unwrap();

    // Commit rev 2 removing "removable"; pending is empty, healthy stays active.
    let closed_wait = closed.notified();
    let rev2 = store
        .commit_application(
            deployment,
            1,
            serde_json::from_value(json!({
                "instances": {
                    "healthy": {
                        "key": healthy_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "healthy"}}
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![pkg.clone()],
        )
        .await
        .unwrap();
    application.adopt_committed(rev2).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("removed instance close must run");

    let ready_err = tokio::time::timeout(Duration::from_secs(5), application.ready())
        .await
        .expect("global ready() must settle")
        .expect_err("global ready() must not return Ok when removed instance cleanup failed");
    assert!(
        ready_err.contains("fatal_remove_cleanup"),
        "unexpected ready() error: {ready_err}"
    );

    let healthy_id: InstanceId = serde_json::from_value(json!([healthy_key])).unwrap();
    application
        .client()
        .ready_instance(&healthy_id)
        .await
        .expect("healthy active instance must remain readable");

    let shutdown = tokio::time::timeout(Duration::from_secs(5), application.shutdown())
        .await
        .expect("application shutdown must not hang");
    assert!(shutdown.is_err());
}

#[tokio::test]
async fn stalled_instance_fails_fast_even_while_unrelated_instance_is_recovering() {
    use maka_host_runtime::application::{Application, transport::PeerPolicy};
    use maka_plugin_core::composition::InstanceId;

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
    let contract = test_contract();
    let pkg = package(
        "test.cleanup.service",
        json!({
            "implementation": {"kind": "native", "implementation": TEST_SERVICE_IMPL},
            "configuration": {"type": "object", "required": ["generation"], "properties": {"generation": {"type": "string"}}},
            "imports": {},
            "exports": {"Ping": {"contract": contract, "availability": "required"}}
        }),
    );
    let stalled_key = Uuid::new_v4();
    let recovering_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let _rev1 = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "stalled": {
                        "key": stalled_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "stalled-v1"}}
                    },
                    "recovering": {
                        "key": recovering_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "recovering-v1"}}
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![pkg.clone()],
        )
        .await
        .unwrap();

    let stalled_closed = Arc::new(Notify::new());
    let recovering_closed = Arc::new(Notify::new());
    let (release_tx, release_rx) = oneshot::channel();
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));
    let stalled_closed_f = stalled_closed.clone();
    let recovering_closed_f = recovering_closed.clone();
    let mut native = NativeRegistry::default();
    native
        .insert(
            TEST_SERVICE_IMPL.into(),
            Arc::new(move |_context: NativeContext, config: Value| {
                let stalled_closed = stalled_closed_f.clone();
                let recovering_closed = recovering_closed_f.clone();
                let release_rx = release_rx.clone();
                Box::pin(async move {
                    let generation = config["generation"].as_str().unwrap().to_string();
                    let behavior = if generation == "stalled-v1" {
                        CloseBehavior::Unrecoverable {
                            error: "stalled_instance_error".into(),
                            closed: stalled_closed,
                        }
                    } else if generation == "recovering-v1" {
                        CloseBehavior::Recoverable {
                            error: "recovering_instance_pending".into(),
                            closed: recovering_closed,
                            recovery: Mutex::new(release_rx.lock().unwrap().take()),
                        }
                    } else {
                        CloseBehavior::ImmediateOk
                    };
                    let handler: Arc<dyn Handler> = Arc::new(PingHandler { generation });
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Ping".into(),
                            Published {
                                contract: test_contract(),
                                value: handler,
                            },
                        )])),
                        owner: Arc::new(ControlledOwner { behavior }),
                    }
                })
            }),
        )
        .unwrap();

    let loaded = store.load_application(deployment).await.unwrap().unwrap();
    let policy = Arc::new(PeerPolicy::default());
    let application =
        Application::start_loaded(store.clone(), loaded, native, policy.issuer(), policy, None)
            .unwrap();
    application.ready().await.unwrap();

    let stalled_wait = stalled_closed.notified();
    let recovering_wait = recovering_closed.notified();
    let rev2 = store
        .commit_application(
            deployment,
            1,
            serde_json::from_value(json!({
                "instances": {
                    "stalled": {
                        "key": stalled_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "stalled-v2"}}
                    },
                    "recovering": {
                        "key": recovering_key,
                        "package": {"source": "pinned", "package": pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "recovering-v2"}}
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![pkg.clone()],
        )
        .await
        .unwrap();
    application.adopt_committed(rev2).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), stalled_wait)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), recovering_wait)
        .await
        .unwrap();

    // Even while recovering-v1 has NOT released yet, ready_instance(stalled) must fail fast!
    let stalled_id: InstanceId = serde_json::from_value(json!([stalled_key])).unwrap();
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        application.client().ready_instance(&stalled_id),
    )
    .await
    .expect("stalled instance must fail fast without waiting on unrelated recovery")
    .expect_err("stalled instance must fail");
    assert!(err.contains("stalled_instance_error"), "unexpected: {err}");

    // Now release recovering-v1 and verify recovering-v2 still activates cleanly!
    release_tx.send(Ok(())).unwrap();
    let recovering_id: InstanceId = serde_json::from_value(json!([recovering_key])).unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        application.client().ready_instance(&recovering_id),
    )
    .await
    .expect("recovering instance must activate after recovery confirms")
    .expect("recovering instance must become active");

    let shutdown = tokio::time::timeout(Duration::from_secs(5), application.shutdown())
        .await
        .expect("shutdown must not hang");
    assert!(shutdown.is_err());
}

#[tokio::test]
async fn authenticated_peer_half_close_during_refresh_receives_closed_ack() {
    use maka_host_runtime::application::host::{
        AuthenticatedPeerStream, Channel, OpenChannel, PeerId,
    };
    use tokio::sync::mpsc;

    let closed = Arc::new(Notify::new());
    let (release_tx, release_rx) = oneshot::channel();
    let harness = Harness::start(CloseBehavior::Recoverable {
        error: "agent_cleanup_unconfirmed".into(),
        closed: closed.clone(),
        recovery: Mutex::new(Some(release_rx)),
    })
    .await;

    let peer = PeerId::new("half-close-peer".into()).unwrap();
    harness.host.grant_peer_access(peer.clone()).await.unwrap();
    let (ingress_tx, ingress_rx) = mpsc::channel(4);
    let peer_stop = CancellationToken::new();
    let peer_server = tokio::spawn({
        let host = harness.host.clone();
        let stop = peer_stop.clone();
        async move { host.serve_peer_streams(ingress_rx, stop).await }
    });

    let open: OpenChannel = Arc::new({
        let ingress_tx = ingress_tx.clone();
        let peer = peer.clone();
        move || {
            let ingress_tx = ingress_tx.clone();
            let peer = peer.clone();
            Box::pin(async move {
                let (client_end, host_end) = tokio::io::duplex(64 * 1024);
                ingress_tx
                    .send(AuthenticatedPeerStream {
                        peer_id: peer,
                        stream: Box::new(host_end),
                    })
                    .await
                    .map_err(|_| std::io::Error::other("peer ingress closed"))?;
                Ok(Box::new(client_end) as Channel)
            })
        }
    });

    let mut peer_client =
        Client::connect_authenticated_peer(open.clone(), Some(harness.host.epoch()))
            .await
            .unwrap();
    assert_eq!(ping(&peer_client).await, "v1");

    let closed_wait = closed.notified();
    harness.commit_generation(1, "v2").await;
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("old activation close must run");

    // Cancel in-flight refresh on the authenticated peer so it enters Phase::Lost,
    // then close(): it half-closes the duplex write side and must receive Closed ACK.
    let cancelled = tokio::time::timeout(Duration::from_millis(50), peer_client.refresh()).await;
    assert!(
        cancelled.is_err(),
        "refresh must remain blocked while recovery is pending"
    );

    tokio::time::timeout(Duration::from_secs(5), peer_client.close())
        .await
        .expect("authenticated peer close() must not hang on in-flight refresh")
        .expect("authenticated peer close() must receive real Closed ACK");

    let status = harness.host.status();
    assert!(!status.closing && !status.closed, "Host must stay alive");

    // Also verify the second ordering: Host has already written Refreshed and returned
    // to its outer control loop when a peer half-closes its anchor write half.
    release_tx.send(Ok(())).unwrap();
    let mut peer_client_2 = Client::connect_authenticated_peer(open, Some(harness.host.epoch()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), peer_client_2.refresh())
        .await
        .expect("refresh after recovery must finish")
        .expect("refresh after recovery must succeed");
    assert_eq!(ping(&peer_client_2).await, "v2");

    // Simulate a Phase::Lost half-close while Host sits in its outer control loop.
    let (mut raw_anchor, host_end) = tokio::io::duplex(64 * 1024);
    ingress_tx
        .send(AuthenticatedPeerStream {
            peer_id: peer,
            stream: Box::new(host_end),
        })
        .await
        .unwrap();
    use maka_host_runtime::application::{
        host::{
            VERSION,
            protocol::{Opening, Request, Response},
        },
        transport::wire,
    };
    use tokio::io::AsyncWriteExt;
    wire::write(
        &mut raw_anchor,
        &Opening {
            version: VERSION,
            epoch: Some(harness.host.epoch()),
            client_instance: None,
            request: Request::Connect,
        },
    )
    .await
    .unwrap();
    let mut raw_reader = wire::Reader::new(raw_anchor);
    assert!(matches!(
        raw_reader.read::<Response>().await.unwrap(),
        Response::Connected(_)
    ));
    raw_reader.inner.get_mut().shutdown().await.unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(5), raw_reader.read::<Response>())
        .await
        .expect("outer-loop peer half-close must receive Closed ACK")
        .expect("outer-loop peer half-close must decode Closed");
    assert!(matches!(ack, Response::Closed));

    peer_client_2.close().await.unwrap();
    peer_stop.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), peer_server).await;
    harness.host.shutdown().await.unwrap();
    harness.serve_task.abort();
}

#[tokio::test]
async fn host_shutdown_bounded_grace_fails_truly_stuck_recoverable_activation() {
    let closed = Arc::new(Notify::new());
    let (_release_tx, release_rx) = oneshot::channel();
    let harness = Harness::start_with_options(
        CloseBehavior::Recoverable {
            error: "agent_cleanup_unconfirmed".into(),
            closed: closed.clone(),
            recovery: Mutex::new(Some(release_rx)),
        },
        Options {
            lifecycle_mode: LifecycleMode::Ephemeral,
            shutdown_recovery_grace: Duration::from_millis(200),
            ..Default::default()
        },
    )
    .await;

    let shutdown = tokio::time::timeout(Duration::from_secs(3), harness.host.shutdown())
        .await
        .expect("host shutdown must not hang on a truly stuck recoverable activation");
    let error = shutdown.expect_err("stuck recovery must report unconfirmed cleanup after grace");
    assert!(
        error.contains("agent_cleanup_unconfirmed"),
        "unexpected shutdown error: {error}"
    );
    harness.serve_task.abort();
}

#[tokio::test]
async fn host_shutdown_allows_recoverable_activation_to_confirm_while_sibling_drains_and_within_grace()
 {
    struct DelayedCallHandler {
        entered: Arc<Notify>,
        release: Mutex<Option<oneshot::Receiver<()>>>,
    }

    impl Handler for DelayedCallHandler {
        fn call(
            &self,
            _method: String,
            _input: Value,
            _context: Context,
        ) -> BoxFuture<'static, HandlerResult> {
            let entered = self.entered.clone();
            let release = self.release.lock().unwrap().take();
            Box::pin(async move {
                entered.notify_waiters();
                if let Some(rx) = release {
                    let _ = rx.await;
                }
                Ok(HandlerValue::Json(json!({"generation": "sibling-done"})))
            })
        }
    }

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
    let contract = test_contract();
    let sibling_pkg = package(
        "test.cleanup.sibling",
        json!({
            "implementation": {"kind": "native", "implementation": TEST_SERVICE_IMPL},
            "configuration": {"type": "object", "required": ["generation"], "properties": {"generation": {"type": "string"}}},
            "imports": {},
            "exports": {"Ping": {"contract": contract, "availability": "required"}}
        }),
    );
    const CALLER_IMPL: &str = "test.cleanup.shutdown-caller";
    let caller_pkg = package(
        "test.cleanup.caller",
        json!({
            "implementation": {"kind": "native", "implementation": CALLER_IMPL},
            "configuration": {"type": "object"},
            "imports": {"sibling": {"contract": contract, "cardinality": {"kind": "one"}}},
            "exports": {}
        }),
    );
    let caller_key = Uuid::new_v4();
    let sibling_key = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let source = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "sibling": {
                        "key": sibling_key,
                        "package": {"source": "pinned", "package": sibling_pkg.application_ref()},
                        "usePackage": "host",
                        "configuration": {"values": {"generation": "sibling-v1"}}
                    },
                    "caller": {
                        "key": caller_key,
                        "package": {"source": "pinned", "package": caller_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {
                            "sibling": [{"kind": "instance", "path": ["sibling"], "export": "Ping"}]
                        }
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![sibling_pkg, caller_pkg],
        )
        .await
        .unwrap();

    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "sibling": {
                "consumer": [caller_key],
                "import": "sibling",
                "grant": {"methods": ["ping"], "recovery": false}
            }
        }))
        .unwrap(),
        product_methods: Default::default(),
    };
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();

    let recovering_closed = Arc::new(Notify::new());
    let (recovery_tx, recovery_rx) = oneshot::channel();
    let recovery_rx = Arc::new(Mutex::new(Some(recovery_rx)));
    let sibling_entered = Arc::new(Notify::new());
    let (sibling_release_tx, sibling_release_rx) = oneshot::channel();
    let sibling_release_rx = Arc::new(Mutex::new(Some(sibling_release_rx)));
    let (services_tx, services_rx) = oneshot::channel();
    let services_tx = Arc::new(Mutex::new(Some(services_tx)));

    let recovering_closed_f = recovering_closed.clone();
    let sibling_entered_f = sibling_entered.clone();
    let mut native = NativeRegistry::default();
    native
        .insert(
            CALLER_IMPL.into(),
            Arc::new(move |context: NativeContext, _config: Value| {
                let recovering_closed = recovering_closed_f.clone();
                let recovery_rx = recovery_rx.clone();
                let services_tx = services_tx.clone();
                Box::pin(async move {
                    if let Some(tx) = services_tx.lock().unwrap().take() {
                        let _ = tx.send(context.services());
                    }
                    let behavior = CloseBehavior::Recoverable {
                        error: "agent_cleanup_unconfirmed".into(),
                        closed: recovering_closed,
                        recovery: Mutex::new(recovery_rx.lock().unwrap().take()),
                    };
                    NativeActivation {
                        exports: Ok(BTreeMap::new()),
                        owner: Arc::new(ControlledOwner { behavior }),
                    }
                })
            }),
        )
        .unwrap();
    native
        .insert(
            TEST_SERVICE_IMPL.into(),
            Arc::new(move |_context: NativeContext, _config: Value| {
                let sibling_entered = sibling_entered_f.clone();
                let sibling_release_rx = sibling_release_rx.clone();
                Box::pin(async move {
                    let handler: Arc<dyn Handler> = Arc::new(DelayedCallHandler {
                        entered: sibling_entered,
                        release: Mutex::new(sibling_release_rx.lock().unwrap().take()),
                    });
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Ping".into(),
                            Published {
                                contract: test_contract(),
                                value: handler,
                            },
                        )])),
                        owner: Arc::new(ControlledOwner {
                            behavior: CloseBehavior::ImmediateOk,
                        }),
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
            shutdown_recovery_grace: Duration::from_millis(200),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // Mirror production: caller activation (like agent) holds an outbound native call
    // to sibling activation (like processes/Shell), so sibling has pending_calls == 1
    // while caller has inbound pending_calls == 0.
    let services = services_rx.await.unwrap();
    let entered = sibling_entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();
    let call_task = tokio::spawn(async move {
        let req = services
            .request(
                maka_capabilities::call::Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .unwrap();
        let res = req
            .call(
                "sibling",
                0,
                "ping".into(),
                json!({}),
                Attachments::default(),
            )
            .unwrap()
            .await;
        let _ = req.finish().await;
        res
    });
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .expect("sibling call must be in flight before shutdown");

    let closed_wait = recovering_closed.notified();
    tokio::pin!(closed_wait);
    closed_wait.as_mut().enable();
    let shutdown_host = host.clone();
    let shutdown_task = tokio::spawn(async move { shutdown_host.shutdown().await });
    tokio::time::timeout(Duration::from_secs(5), closed_wait)
        .await
        .expect("recovering activation must run close immediately while sibling still drains");

    // Hold sibling's pending call longer than the 200ms post-drain grace window to prove
    // the grace countdown only begins after sibling drains its pending calls and closes.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        !shutdown_task.is_finished(),
        "shutdown must wait for sibling pending call without prematurely failing recovering activation"
    );

    sibling_release_tx.send(()).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), call_task)
        .await
        .expect("sibling call must complete");

    // Simulate post-Shell teardown latency (e.g. V8 unwind + Interrupted write) within the grace window.
    tokio::time::sleep(Duration::from_millis(40)).await;
    recovery_tx.send(Ok(())).unwrap();

    tokio::time::timeout(Duration::from_secs(5), shutdown_task)
        .await
        .expect("host shutdown must finish promptly once recovery confirms")
        .unwrap()
        .expect("host shutdown must confirm cleanup cleanly without agent_cleanup_unconfirmed");
    assert!(host.status().cleanup_error.is_none());
}
