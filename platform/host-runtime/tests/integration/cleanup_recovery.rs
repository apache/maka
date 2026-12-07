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
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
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
