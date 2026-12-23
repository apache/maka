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

use crate::host_support::Sandbox;
use maka_agent_facts::configuration::policy::{
    ExternalAgentShareScope, ModelShareScope, ScopedModelRef, ShareScope,
};
use maka_capabilities::call::{Attachments as CallAttachments, ReadResource, ResourceEncoding};
use maka_cli::{
    direct_listener::DirectAlpnListener,
    model_share::{ModelShareService, TransportExecutionGate},
    room_protocol::GuestRooms,
};
use maka_config::{
    ConfigurationStore,
    model_shares::{BeginConnectModelShareSource, ModelShareSourceState, RedeemOutcome},
};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_host_runtime::{
    application::{
        Attachments, NativeActivation, NativeRegistry, PeerRootSummary, RootCallError, RootRouter,
        RootStream, RootStreamPeer, ShareTarget,
        host::{Client, Configuration, Host, Options, open_root_stream, remote_access::PathSource},
        transport::{GATEWAY, Reply},
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_plugin_core::{
    contract::{Contract, Interface, Method, MethodMode, ResourceType, Transport},
    operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt},
    runtime::Published,
};
use maka_remote_pairing::{
    DeviceIdentity, RelayEndpoint, RelayGrantScope, RelaySecret,
    model_share::ModelShareInvite,
    room_invite::{RoomRelayRoute, RoomRoutes},
};
use maka_remote_transport::{
    HOST_ALPN, MODEL_SHARE_ALPN_V1, PeerEndpoint, Relay,
    host::HostPeerTransport,
    server::{RelayServer, RelayTls},
};
use maka_settings_native::model_shares::{
    ConnectionStatus, CreateModelShareInput, ModelShareNetwork, ReissueModelShareInput,
    SourceStatus, UpdateModelShareInput,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const MODEL_CHANNEL: &str = "agent.remote_model";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct TestNode {
    sandbox: Sandbox,
    host: Arc<Host>,
    store: Arc<RootStore>,
    config: Arc<ConfigurationStore>,
    rooms: Arc<GuestRooms>,
    direct: Arc<DirectAlpnListener>,
    shares: Arc<ModelShareService>,
    _stream_regs: Mutex<Vec<maka_host_runtime::application::RootStreamRegistration>>,
}

impl TestNode {
    async fn shutdown(self) {
        self.shares.shutdown().await;
        self.direct.shutdown().await;
        let _ = self.host.shutdown().await;
        self.store.drain().await;
    }
}

type StreamHandlerFn = Arc<
    dyn Fn(
            RootStreamPeer,
            RootStream,
            CancellationToken,
        ) -> futures_util::future::BoxFuture<'static, ()>
        + Send
        + Sync,
>;

async fn build_node(
    handler: Option<StreamHandlerFn>,
    directory: Option<Arc<dyn RootRouter>>,
) -> TestNode {
    let sandbox = Sandbox::new().await.unwrap();
    let path = sandbox.root.clone();
    let root_owner = tokio::task::spawn_blocking(move || {
        let ns = RootNamespaces {
            ownership: path.with_file_name("owners"),
            control: path.with_file_name("control"),
        };
        RootOwner::create(&path, &ns).unwrap()
    })
    .await
    .unwrap();
    let root_owner = Arc::new(root_owner);
    let migrations: Vec<_> = ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let store = Arc::new(
        RootStore::open(root_owner.clone(), &migrations)
            .await
            .unwrap(),
    );
    let config = Arc::new(
        ConfigurationStore::for_root(root_owner.clone())
            .await
            .unwrap(),
    );
    let direct = DirectAlpnListener::new();
    let rooms = Arc::new(GuestRooms::new(
        store.data_writer().unwrap(),
        root_owner.canonical_path().into(),
    ));
    rooms.set_direct_listener(&direct);
    let shares = ModelShareService::new(
        config.clone(),
        root_owner.canonical_path().into(),
        rooms.grants(),
    );
    shares.set_direct_listener(&direct);
    if let Some(dir) = directory {
        shares.set_directory_router(dir);
    }

    let regs_holder = Arc::new(Mutex::new(Vec::new()));
    let mut native = NativeRegistry::default();
    let catalog = maka_product_native::catalog::RuntimeCatalog::open(
        ConfigurationStore::for_root(root_owner.clone())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    maka_settings_native::provide_with_resources(
        &mut native,
        catalog.catalog(),
        None,
        Some(shares.clone() as Arc<dyn ModelShareNetwork>),
    )
    .unwrap();

    let stub_contract = Contract {
        name: "test.stub".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([(
                "ping".into(),
                Method {
                    mode: MethodMode::Query,
                    input: json!({"type": "object"}).into(),
                    output: json!({"type": "object"}).into(),
                    progress: None,
                    resources: BTreeMap::new(),
                },
            )]),
        },
    };
    let stub_contract_for_reg = stub_contract.clone();
    let holder_clone = regs_holder.clone();
    native
        .insert(
            "test.model_share_stub".into(),
            Arc::new(move |context, _| {
                let handler = handler.clone();
                let holder = holder_clone.clone();
                let contract = stub_contract_for_reg.clone();
                Box::pin(async move {
                    if let Some(h) = handler
                        && let Some(reg) = context.register_root_stream(MODEL_CHANNEL, h)
                    {
                        holder.lock().unwrap().push(reg);
                    }
                    struct StubOwner;
                    impl maka_host_runtime::application::NativeOwner for StubOwner {
                        fn close(
                            &self,
                        ) -> futures_util::future::BoxFuture<'static, Result<(), String>>
                        {
                            Box::pin(async { Ok(()) })
                        }
                    }
                    struct StubHandler;
                    impl maka_host_runtime::application::Handler for StubHandler {
                        fn call(
                            &self,
                            _method: String,
                            _input: Value,
                            _context: maka_host_runtime::application::Context,
                        ) -> futures_util::future::BoxFuture<
                            'static,
                            maka_host_runtime::application::HandlerResult,
                        > {
                            Box::pin(async {
                                Ok(maka_host_runtime::application::HandlerValue::Json(
                                    json!({}),
                                ))
                            })
                        }
                    }
                    NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            "Stub".into(),
                            Published {
                                contract,
                                value: Arc::new(StubHandler)
                                    as Arc<dyn maka_host_runtime::application::Handler>,
                            },
                        )])),
                        owner: Arc::new(StubOwner),
                    }
                })
            }),
        )
        .unwrap();

    let make_pkg = |id: &str, host_spec: Value| {
        Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(
                &json!({"schemaVersion": 1, "id": id, "application": {"host": host_spec}}),
            )
            .unwrap(),
        )]))
        .unwrap()
    };
    let stub_pkg = make_pkg(
        "test.stub_pkg",
        json!({
            "implementation": {"kind": "native", "implementation": "test.model_share_stub"},
            "configuration": {"type": "object"},
            "imports": {},
            "exports": {"Stub": {"contract": stub_contract, "availability": "required"}}
        }),
    );
    let settings_contract = maka_settings_native::contract::contract();
    let settings_pkg = make_pkg(
        "test.settings_pkg",
        json!({
            "implementation": {"kind": "native", "implementation": maka_settings_native::IMPLEMENTATION},
            "configuration": {"type": "object"},
            "imports": {},
            "exports": {
                (maka_settings_native::EXPORT): {
                    "contract": settings_contract,
                    "availability": "required"
                },
                (maka_settings_native::CHANNEL_RUNTIME_EXPORT): {
                    "contract": maka_settings_native::contract::channel_runtime_contract(),
                    "availability": "required"
                }
            }
        }),
    );
    let gateway_pkg = make_pkg(
        "test.gateway_pkg",
        json!({
            "implementation": {"kind": "native", "implementation": GATEWAY},
            "configuration": {"type": "object"},
            "exports": {},
            "imports": {
                "stub": {"contract": stub_contract, "cardinality": {"kind": "one"}},
                "settings": {"contract": settings_contract, "cardinality": {"kind": "one"}}
            }
        }),
    );
    let deployment_id = uuid::Uuid::new_v4();
    let stub_instance = uuid::Uuid::new_v4();
    let settings_instance = uuid::Uuid::new_v4();
    let gateway_instance = uuid::Uuid::new_v4();
    let source = store
        .commit_application(
            deployment_id,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "stub": {
                        "key": stub_instance,
                        "package": {"source": "pinned", "package": stub_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "settings": {
                        "key": settings_instance,
                        "package": {"source": "pinned", "package": settings_pkg.application_ref()},
                        "usePackage": "host"
                    },
                    "gateway": {
                        "key": gateway_instance,
                        "package": {"source": "pinned", "package": gateway_pkg.application_ref()},
                        "usePackage": "host",
                        "bindings": {
                            "stub": [{"kind": "instance", "path": ["stub"], "export": "Stub"}],
                            "settings": [{"kind": "instance", "path": ["settings"], "export": maka_settings_native::EXPORT}]
                        }
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![stub_pkg, settings_pkg, gateway_pkg],
        )
        .await
        .unwrap();

    let configuration = Configuration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "stub": {
                "consumer": [gateway_instance],
                "import": "stub",
                "grant": {"methods": ["ping"], "recovery": false}
            },
            "settings": {
                "consumer": [gateway_instance],
                "import": "settings",
                "grant": {
                    "methods": [
                        "listModelShares",
                        "watchModelShares",
                        "previewModelShare",
                        "createModelShareInvite",
                        "reissueModelShareInvite",
                        "updateModelShare",
                        "revokeModelShare",
                        "connectModelShare",
                        "removeModelShareSource"
                    ],
                    "recovery": true
                }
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

    let host = Host::open_with_options(
        store.clone(),
        source.deployment,
        native,
        None,
        configuration,
        Options::default(),
    )
    .await
    .unwrap();
    rooms.set_host(&host);
    shares.set_host(&host);
    let _ = catalog;

    let regs = std::mem::take(&mut *regs_holder.lock().unwrap());
    TestNode {
        sandbox,
        host,
        store,
        config,
        rooms,
        direct,
        shares,
        _stream_regs: Mutex::new(regs),
    }
}

async fn wait_source_status(
    shares: &ModelShareService,
    source_id: &str,
    expected: ConnectionStatus,
) -> maka_settings_native::model_shares::ModelShareSourceSummary {
    let mut rx = shares.subscribe();
    timeout(Duration::from_secs(15), async {
        loop {
            rx.borrow_and_update();
            let snap = shares.list().await.unwrap();
            if let Some(src) = snap.sources.into_iter().find(|s| s.source_id == source_id)
                && src.connection_status == expected
            {
                return src;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("timed out waiting for source connection status")
}

#[tokio::test]
async fn direct_only_model_share_eof_cancel_and_shared_direct_listener() {
    timeout(Duration::from_secs(30), async {
        let eof_seen = Arc::new(Notify::new());
        let eof_seen_handler = eof_seen.clone();
        let handler: StreamHandlerFn = Arc::new(move |peer, mut stream, cancel| {
            let eof_seen = eof_seen_handler.clone();
            Box::pin(async move {
                let RootStreamPeer::ModelShare { lease, .. } = peer else {
                    panic!("expected ModelShare peer");
                };
                let guard = lease
                    .register_execution(
                        ShareTarget::Model {
                            connection_id: "c1".into(),
                            model_id: "m1".into(),
                        },
                        cancel,
                    )
                    .expect("c1/m1 should be authorized");
                let mut buf = [0u8; 4];
                stream.read_exact(&mut buf).await.unwrap();
                assert_eq!(&buf, b"ping");
                let catalog = lease.subscribe_changes();
                lease.record_tokens(4).await.unwrap();
                assert!(!catalog.has_changed().unwrap());
                stream.write_all(b"used").await.unwrap();
                stream.flush().await.unwrap();
                stream.read_exact(&mut buf).await.unwrap();
                assert_eq!(&buf, b"next");
                lease.record_tokens(8).await.unwrap();
                assert!(catalog.has_changed().unwrap());
                let denied = lease.register_execution(
                    ShareTarget::Model {
                        connection_id: "c1".into(),
                        model_id: "m1".into(),
                    },
                    tokio_util::sync::CancellationToken::new(),
                );
                assert!(matches!(denied, Err(reason) if reason.contains("token budget exhausted")));
                assert!(!guard.token().is_cancelled());
                stream.write_all(b"pong").await.unwrap();
                stream.flush().await.unwrap();
                let n = stream.read(&mut buf).await.unwrap();
                assert_eq!(n, 0);
                eof_seen.notify_one();
                drop(guard);
            })
        });

        let provider = build_node(Some(handler), None).await;
        let consumer = build_node(None, None).await;

        let scope = ShareScope {
            models: ModelShareScope::Selected {
                connection_ids: vec!["c1".into()],
                models: vec![],
            },
            external_agents: ExternalAgentShareScope::None,
        };
        let (summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope,
                note: Some("LAN share".into()),
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: Some(10),
            })
            .await
            .unwrap();
        assert!(delivery.direct_only, "no relay configured -> direct_only");
        let direct_routes = provider.direct.routes().expect("direct listener bound");
        assert!(!direct_routes.direct_addrs.is_empty());

        let preview = consumer.shares.preview(delivery.uri.clone()).await.unwrap();
        assert_eq!(preview.share_id, summary.share_id);
        assert_eq!(preview.note.as_deref(), Some("LAN share"));
        assert_eq!((preview.token_limit, preview.tokens_used), (Some(10), 0));
        assert!(!preview.expired);
        assert!(!preview.is_self);

        let mut online_rx = consumer.shares.subscribe_online().unwrap();
        let connected = consumer
            .shares
            .connect(delivery.uri.clone(), None)
            .await
            .unwrap();
        let expected_route = format!("share:{}", connected.source_id);

        let woke = timeout(Duration::from_secs(10), online_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(woke, expected_route);
        wait_source_status(
            &consumer.shares,
            &connected.source_id,
            ConnectionStatus::Online,
        )
        .await;

        let mut stream = consumer
            .shares
            .open_stream(&expected_route, MODEL_CHANNEL)
            .await
            .unwrap();
        stream.write_all(b"ping").await.unwrap();
        stream.flush().await.unwrap();
        let mut reply = [0u8; 4];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"used");
        let mut changes = consumer.shares.subscribe();
        loop {
            changes.borrow_and_update();
            let source = consumer.shares.list().await.unwrap().sources.remove(0);
            if source.tokens_used == 4 {
                assert_eq!(source.state, SourceStatus::Active);
                break;
            }
            changes.changed().await.unwrap();
        }
        stream.write_all(b"next").await.unwrap();
        stream.flush().await.unwrap();
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"pong");
        stream.shutdown().await.unwrap();
        timeout(Duration::from_secs(5), eof_seen.notified())
            .await
            .expect("provider should observe client request-side EOF");

        let mut changes = consumer.shares.subscribe();
        loop {
            changes.borrow_and_update();
            let source = consumer.shares.list().await.unwrap().sources.remove(0);
            if source.state == SourceStatus::Exhausted {
                assert_eq!((source.tokens_used, source.token_limit), (12, Some(10)));
                break;
            }
            changes.changed().await.unwrap();
        }
        assert!(
            matches!(consumer.shares.open_stream(&expected_route, MODEL_CHANNEL).await,
            Err(RootCallError::Rejected(message)) if message.contains("token budget exhausted"))
        );
        let mut update = UpdateModelShareInput {
            share_id: summary.share_id,
            scope: None,
            note: None,
            grant_expires_at_ms: None,
            token_limit: Some(Some(0)),
        };
        assert_eq!(
            provider
                .shares
                .update_share(update.clone())
                .await
                .unwrap_err(),
            "tokenLimit must be positive"
        );
        update.token_limit = Some(Some(20));
        let restored = provider.shares.update_share(update).await.unwrap();
        assert_eq!((restored.tokens_used, restored.token_limit), (12, Some(20)));
        assert_eq!(online_rx.recv().await.unwrap(), expected_route);
        let source = consumer.shares.list().await.unwrap().sources.remove(0);
        assert_eq!(
            (source.state, source.tokens_used, source.token_limit),
            (SourceStatus::Active, 12, Some(20))
        );

        let rpc_err = consumer
            .shares
            .call(
                &expected_route,
                "agent",
                "list",
                json!({}),
                Attachments::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(rpc_err, RootCallError::Rejected(_)));

        consumer.shares.stop();
        provider.shares.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn settings_rpc_keeps_share_uri_out_of_application_operations_and_blocks_resharing() {
    timeout(Duration::from_secs(45), async {
        let provider = build_node(None, None).await;
        let consumer = build_node(None, None).await;

        let p_sock = provider.sandbox.root.join("p.sock");
        let c_sock = consumer.sandbox.root.join("c.sock");
        let p_listener = LocalListener::bind(&p_sock).unwrap();
        let c_listener = LocalListener::bind(&c_sock).unwrap();
        let stop = CancellationToken::new();
        let p_serve = tokio::spawn({
            let host = provider.host.clone();
            let stop = stop.clone();
            async move { host.serve_with_peers(p_listener, None, None, stop).await }
        });
        let c_serve = tokio::spawn({
            let host = consumer.host.clone();
            let stop = stop.clone();
            async move { host.serve_with_peers(c_listener, None, None, stop).await }
        });

        async fn run_mutation(
            client: &Client,
            method: &str,
            input: Value,
            resources: CallAttachments,
        ) -> (Vec<Value>, Receipt) {
            let mut call = client
                .call("settings", method.into(), input, resources)
                .await
                .unwrap();
            call.start().await.unwrap();
            let reply = call.receive().await.unwrap();
            let mut reply = match reply {
                Reply::Prepared { .. } => call
                    .confirm(json!({"purpose": "model-share-test"}))
                    .await
                    .unwrap(),
                other => panic!("expected Prepared for {method}, got {other:?}"),
            };
            let mut progress = Vec::new();
            while let Reply::Progress { value } = reply {
                progress.push(value);
                reply = call.receive().await.unwrap();
            }
            reply
                .cleanup()
                .expect("terminal physical reply")
                .as_ref()
                .expect("call cleanup confirmed");
            match reply {
                Reply::Mutation { reply, .. } => (progress, reply.receipt),
                other => panic!("unexpected terminal reply for {method}: {other:?}"),
            }
        }

        let mut p_client = Client::connect(&p_sock, None).await.unwrap();
        let mut c_client = Client::connect(&c_sock, None).await.unwrap();

        // 1. Reject non-local / remote connection IDs (blocks second-hop resharing).
        let (_bad_progress, bad_receipt) = run_mutation(
            &p_client,
            "createModelShareInvite",
            json!({
                "scope": {
                    "models": {
                        "mode": "selected",
                        "connectionIds": ["share:foreign-source"],
                        "models": []
                    },
                    "externalAgents": { "mode": "none" }
                }
            }),
            CallAttachments::new(),
        )
        .await;
        let bad_json = serde_json::to_string(&bad_receipt).unwrap();
        assert!(
            bad_json.contains("not a local native connection"),
            "expected non-local connection rejection, got: {bad_json}"
        );

        // 2. Create share invite: URI arrives via non-persistent progress, NOT in durable outcome or DB.
        let (create_progress, create_receipt) = run_mutation(
            &p_client,
            "createModelShareInvite",
            json!({
                "scope": {
                    "models": { "mode": "all" },
                    "externalAgents": { "mode": "none" }
                },
                "note": "rpc-secret-check",
                "tokenLimit": 500000000
            }),
            CallAttachments::new(),
        )
        .await;
        let uri = create_progress
            .iter()
            .find_map(|val| val.get("uri").and_then(Value::as_str).map(str::to_owned))
            .expect("URI must be delivered over non-persistent progress");
        assert!(uri.starts_with("maka://model/v1?payload="));
        let invite = ModelShareInvite::parse(&uri, now_ms()).unwrap();
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value: create_value },
                },
            cleanup,
            ..
        } = create_receipt
        else {
            panic!("unexpected createModelShareInvite receipt: {create_receipt:?}");
        };
        assert_eq!(cleanup, OperationCleanup::Confirmed);
        assert_eq!(create_value["tokenLimit"], 500_000_000);
        assert_eq!(create_value["tokensUsed"], 0);
        assert_eq!(invite.token_limit, Some(500_000_000));
        let outcome_str = serde_json::to_string(&create_value).unwrap();
        assert!(
            !outcome_str.contains("maka://model/") && !outcome_str.contains(&invite.redeem_secret),
            "durable createModelShareInvite outcome must never contain URI or secret: {outcome_str}"
        );

        // 3. Connect via transient "ticket" resource attachment (never in durable JSON input).
        struct MemResource(Vec<u8>);
        impl ReadResource for MemResource {
            fn encoding(&self) -> ResourceEncoding {
                ResourceEncoding::Utf8
            }
            fn resource_type(&self) -> ResourceType {
                ResourceType {
                    name: "maka.text.utf8".into(),
                    version: 1,
                }
            }
            fn bytes(&self) -> usize {
                self.0.len()
            }
            fn metadata(&self) -> Value {
                json!({})
            }
            fn read(&self, range: std::ops::Range<usize>) -> Result<Vec<u8>, String> {
                self.0
                    .get(range)
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| "invalid ticket range".into())
            }
        }
        let mut attachments = CallAttachments::new();
        attachments.insert(
            "ticket".into(),
            Arc::new(MemResource(uri.as_bytes().to_vec())),
        );
        let (_connect_progress, connect_receipt) =
            run_mutation(&c_client, "connectModelShare", json!({}), attachments).await;
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value: connect_value },
                },
            cleanup,
            ..
        } = connect_receipt
        else {
            panic!("unexpected connectModelShare receipt: {connect_receipt:?}");
        };
        assert_eq!(cleanup, OperationCleanup::Confirmed);
        let connect_str = serde_json::to_string(&connect_value).unwrap();
        assert!(
            !connect_str.contains("maka://model/") && !connect_str.contains(&invite.redeem_secret),
            "connectModelShare reply must never contain URI or secret: {connect_str}"
        );

        // 3b. Reissue invite over RPC: new URI arrives via progress, durable outcome stays clean,
        // and the old ticket secret is invalidated.
        let (reissue_progress, reissue_receipt) = run_mutation(
            &p_client,
            "reissueModelShareInvite",
            json!({ "shareId": invite.share_id }),
            CallAttachments::new(),
        )
        .await;
        let reissued_uri = reissue_progress
            .iter()
            .find_map(|val| val.get("uri").and_then(Value::as_str).map(str::to_owned))
            .expect("reissueModelShareInvite must deliver URI over progress");
        let reissued_invite = ModelShareInvite::parse(&reissued_uri, now_ms()).unwrap();
        assert_ne!(reissued_invite.redeem_secret, invite.redeem_secret);
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value: reissue_value },
                },
            cleanup,
            ..
        } = reissue_receipt
        else {
            panic!("unexpected reissueModelShareInvite receipt: {reissue_receipt:?}");
        };
        assert_eq!(cleanup, OperationCleanup::Confirmed);
        let reissue_outcome_str = serde_json::to_string(&reissue_value).unwrap();
        assert!(
            !reissue_outcome_str.contains("maka://model/")
                && !reissue_outcome_str.contains(&reissued_invite.redeem_secret),
            "durable reissueModelShareInvite outcome leaked URI or secret: {reissue_outcome_str}"
        );

        // 4. Inspect both Hosts' persisted event-log SQLite application_operations using real
        // content decoding (handling raw and zstd/dictionary encodings) to prove zero leakage.
        let secrets = [
            "maka://model/",
            invite.redeem_secret.as_str(),
            reissued_invite.redeem_secret.as_str(),
        ];
        for (label, root_dir, expected_methods) in [
            (
                "provider",
                &provider.sandbox.root,
                vec!["createModelShareInvite", "reissueModelShareInvite"],
            ),
            ("consumer", &consumer.sandbox.root, vec!["connectModelShare"]),
        ] {
            let db_path = root_dir.join("runtime-rust.sqlite");
            assert!(db_path.exists(), "{label} runtime-rust.sqlite must exist");
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            maka_event_log::content::register_sql_functions(&conn).unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT o.request_json, o.request_encoding, o.outcome_json, o.cleanup_json,                             CASE WHEN c.id IS NOT NULL THEN maka_content_bytes(c.payload, c.encoding) ELSE NULL END                      FROM application_operations o LEFT JOIN contents c ON c.id = o.outcome_content_id",
                )
                .unwrap();
            let mut rows = stmt.query([]).unwrap();
            let mut seen_methods = Vec::new();
            while let Some(row) = rows.next().unwrap() {
                let req_encoding: i64 = row.get(1).unwrap();
                let req_text =
                    maka_event_log::content::decode_inline_text(row.get_ref(0).unwrap(), req_encoding)
                        .unwrap();
                let req_val: Value = serde_json::from_str(&req_text).unwrap();
                if let Some(method) = req_val.get("method").and_then(Value::as_str) {
                    seen_methods.push(method.to_owned());
                }
                let mut texts = vec![req_text];
                for idx in [2usize, 3] {
                    if let Some(t) = row.get::<_, Option<String>>(idx).unwrap() {
                        texts.push(t);
                    }
                }
                if let Some(bytes) = row.get::<_, Option<Vec<u8>>>(4).unwrap() {
                    texts.push(String::from_utf8(bytes).expect("decoded outcome UTF-8"));
                }
                for decoded in &texts {
                    for secret in secrets {
                        assert!(
                            !decoded.contains(secret),
                            "{label} decoded application_operations leaked secret ({secret}): {decoded}"
                        );
                    }
                }
            }
            for expected in expected_methods {
                assert!(
                    seen_methods.iter().any(|m| m == expected),
                    "{label} application_operations missing decoded method {expected}; saw {seen_methods:?}"
                );
            }
        }

        let _ = p_client.close().await;
        let _ = c_client.close().await;
        stop.cancel();
        let _ = p_serve.await;
        let _ = c_serve.await;
        consumer.shares.stop();
        provider.shares.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn private_authenticated_relay_single_redeem_and_alpn_isolation() {
    timeout(Duration::from_secs(45), async {
        let secret_str = "private-relay-root-secret-0123456789";
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_srv = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint = RelayEndpoint {
            url: format!("https://{}", relay_srv.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls.cert_sha256())),
        };
        let host_relay = Relay::new(&endpoint, None, Some(secret_str.to_owned())).unwrap();

        let provider = build_node(None, None).await;
        let consumer_a = build_node(None, None).await;
        let consumer_b = build_node(None, None).await;

        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay));
        let transport =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay), true)
                .await
                .unwrap();
        let transport = provider.shares.attach(transport).unwrap();
        transport.wait_for_relay().await.unwrap();
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint.clone()])
            .unwrap();
        let (ingress_tx, ingress_rx) = HostPeerTransport::ingress();
        let transport_stop = CancellationToken::new();
        let transport_task = tokio::spawn({
            let cancel = transport_stop.clone();
            async move { transport.serve(ingress_tx, cancel, |_, _| {}).await }
        });
        let sock = provider.sandbox.root.join("provider-host.sock");
        let listener = LocalListener::bind(&sock).unwrap();
        let host_serve = tokio::spawn({
            let host = provider.host.clone();
            let cancel = transport_stop.clone();
            async move {
                host.serve_with_peers(listener, None, Some(ingress_rx), cancel)
                    .await
            }
        });

        let (_summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: None,
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        assert!(!delivery.direct_only);

        let src_a = consumer_a
            .shares
            .connect(delivery.uri.clone(), None)
            .await
            .unwrap();
        wait_source_status(
            &consumer_a.shares,
            &src_a.source_id,
            ConnectionStatus::Online,
        )
        .await;

        let replay_err = consumer_b
            .shares
            .connect(delivery.uri.clone(), None)
            .await
            .unwrap_err();
        assert!(
            replay_err.contains("already redeemed"),
            "unexpected replay error: {replay_err}"
        );

        let record_a = consumer_a
            .config
            .get_model_share_source(src_a.source_id.clone())
            .await
            .unwrap()
            .unwrap();
        assert!(record_a.routes.has_grants());
        let key_path = consumer_a.sandbox.root.join(&record_a.key_file);
        let id_a = DeviceIdentity::load_or_create(&key_path).unwrap();
        let host_peers = provider.host.list_peer_access().await.unwrap();
        let consumer_pub = id_a.public_key().to_string();
        assert!(
            !host_peers.iter().any(|p| p.peer_id == consumer_pub),
            "model share consumer must never appear in host_peer_access"
        );
        let probe_ep = PeerEndpoint::bind_room(&id_a, &record_a.routes)
            .await
            .unwrap();
        let host_alpn_rejected = match probe_ep
            .connect_routes_alpn(&record_a.provider_peer_id, &record_a.routes, HOST_ALPN)
            .await
        {
            Err(_) => true,
            Ok(conn) => {
                let rejected = match conn.open_bi().await {
                    Err(_) => true,
                    Ok((send, recv)) => open_root_stream(
                        Box::new(tokio::io::join(recv, send)),
                        provider.host.root_id(),
                        MODEL_CHANNEL,
                    )
                    .await
                    .is_err(),
                };
                conn.close(0u32.into(), b"done");
                rejected
            }
        };
        assert!(
            host_alpn_rejected,
            "HOST_ALPN must reject model-share-only peer at handshake or OpenRootStream"
        );
        // Confirm the exact same probe endpoint and relay routes succeed on MODEL_SHARE_ALPN_V1,
        // proving the HOST_ALPN failure above was protocol/authorization isolation, not network failure.
        let share_conn = probe_ep
            .connect_routes_alpn(
                &record_a.provider_peer_id,
                &record_a.routes,
                MODEL_SHARE_ALPN_V1,
            )
            .await
            .expect(
                "MODEL_SHARE_ALPN_V1 must succeed over the same probe endpoint and relay routes",
            );
        share_conn.close(0u32.into(), b"done");
        probe_ep.close().await;

        consumer_a.shares.stop();
        consumer_b.shares.stop();
        provider.shares.stop();
        transport_stop.cancel();
        let _ = transport_task.await;
        let _ = host_serve.await;
        relay_srv.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn idempotent_retry_after_restart_and_offline_revocation_convergence() {
    timeout(Duration::from_secs(30), async {
        let provider = build_node(None, None).await;
        let consumer = build_node(None, None).await;

        let (summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: Some("retry-test".into()),
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        let invite = ModelShareInvite::parse(&delivery.uri, now_ms()).unwrap();

        let pending = consumer
            .config
            .begin_connect_model_share_source(BeginConnectModelShareSource {
                provider_peer_id: invite.provider_peer_id.clone(),
                share_id: invite.share_id.clone(),
                provider_root_id: invite.provider_root_id.clone(),
                provider_name: invite.provider_name.clone(),
                note: "retry-test".into(),
                routes: invite.routes.clone(),
                scope_summary: invite.scope_summary.clone(),
                expires_at_ms: invite.grant_expires_at_ms,
                token_limit: invite.token_limit,
                tokens_used: invite.tokens_used,
                now_ms: now_ms(),
            })
            .await
            .unwrap();
        assert_eq!(pending.state, ModelShareSourceState::Pending);
        let key_path = consumer.sandbox.root.join(&pending.key_file);
        let consumer_id = DeviceIdentity::load_or_create(&key_path).unwrap();
        let first_redeem = provider
            .config
            .redeem_model_share(
                invite.share_id.clone(),
                invite.secret_hash(),
                consumer_id.public_key().to_string(),
                "Consumer".into(),
                now_ms(),
            )
            .await
            .unwrap();
        assert!(matches!(first_redeem, RedeemOutcome::Redeemed(_)));

        let retried = consumer
            .shares
            .connect(delivery.uri.clone(), None)
            .await
            .unwrap();
        assert_eq!(retried.source_id, pending.source_id);
        assert_eq!(retried.state, SourceStatus::Active);
        wait_source_status(
            &consumer.shares,
            &retried.source_id,
            ConnectionStatus::Online,
        )
        .await;

        consumer.shares.stop();
        assert!(
            provider
                .shares
                .revoke_share(summary.share_id.clone())
                .await
                .unwrap()
        );

        let consumer_restarted = ModelShareService::new(
            consumer.config.clone(),
            consumer.sandbox.root.clone(),
            consumer.rooms.grants(),
        );
        consumer_restarted.set_host(&consumer.host);

        let final_src = wait_source_status(
            &consumer_restarted,
            &retried.source_id,
            ConnectionStatus::Revoked,
        )
        .await;
        assert_eq!(final_src.state, SourceStatus::Revoked);
        let persisted = consumer
            .config
            .get_model_share_source(retried.source_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(persisted.state, ModelShareSourceState::Revoked);

        consumer_restarted.stop();
        provider.shares.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn scope_narrowing_cancels_backpressured_execution_without_affecting_allowed_model() {
    timeout(Duration::from_secs(30), async {
        let m1_started = Arc::new(Notify::new());
        let m1_cleaned = Arc::new(Notify::new());
        let m2_started = Arc::new(Notify::new());
        let m2_finish = Arc::new(Notify::new());

        let s1 = m1_started.clone();
        let c1 = m1_cleaned.clone();
        let s2 = m2_started.clone();
        let f2 = m2_finish.clone();

        let handler: StreamHandlerFn = Arc::new(move |peer, mut stream, cancel| {
            let s1 = s1.clone();
            let c1 = c1.clone();
            let s2 = s2.clone();
            let f2 = f2.clone();
            Box::pin(async move {
                let RootStreamPeer::ModelShare { lease, .. } = peer else {
                    return;
                };
                let mut tag = [0u8; 2];
                stream.read_exact(&mut tag).await.unwrap();
                let model_id = std::str::from_utf8(&tag).unwrap().to_owned();
                let guard = lease
                    .register_execution(
                        ShareTarget::Model {
                            connection_id: "c1".into(),
                            model_id: model_id.clone(),
                        },
                        cancel,
                    )
                    .expect("model admitted");
                let exec_cancel = guard.token().clone();
                if model_id == "m1" {
                    s1.notify_one();
                    let chunk = vec![0xABu8; 64 * 1024];
                    loop {
                        tokio::select! {
                            biased;
                            () = exec_cancel.cancelled() => break,
                            res = stream.write_all(&chunk) => {
                                if res.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    drop(guard);
                    c1.notify_one();
                } else {
                    s2.notify_one();
                    tokio::select! {
                        () = exec_cancel.cancelled() => return,
                        () = f2.notified() => {
                            let _ = stream.write_all(b"ok").await;
                            let _ = stream.flush().await;
                        }
                    }
                    drop(guard);
                }
            })
        });

        let provider = build_node(Some(handler), None).await;
        let consumer = build_node(None, None).await;

        let initial_scope = ShareScope {
            models: ModelShareScope::Selected {
                connection_ids: vec![],
                models: vec![
                    ScopedModelRef {
                        connection_id: "c1".into(),
                        model_id: "m1".into(),
                    },
                    ScopedModelRef {
                        connection_id: "c1".into(),
                        model_id: "m2".into(),
                    },
                ],
            },
            external_agents: ExternalAgentShareScope::None,
        };
        let (summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: initial_scope.clone(),
                note: None,
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        let src = consumer.shares.connect(delivery.uri, None).await.unwrap();
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;
        let route = format!("share:{}", src.source_id);

        let mut s_m1 = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        s_m1.write_all(b"m1").await.unwrap();
        s_m1.flush().await.unwrap();
        let mut s_m2 = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        s_m2.write_all(b"m2").await.unwrap();
        s_m2.flush().await.unwrap();

        timeout(Duration::from_secs(5), m1_started.notified())
            .await
            .unwrap();
        timeout(Duration::from_secs(5), m2_started.notified())
            .await
            .unwrap();

        let narrowed = ShareScope {
            models: ModelShareScope::Selected {
                connection_ids: vec![],
                models: vec![ScopedModelRef {
                    connection_id: "c1".into(),
                    model_id: "m2".into(),
                }],
            },
            external_agents: ExternalAgentShareScope::None,
        };
        provider
            .shares
            .update_share(UpdateModelShareInput {
                share_id: summary.share_id.clone(),
                scope: Some(narrowed),
                note: None,
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        provider
            .shares
            .update_share(UpdateModelShareInput {
                share_id: summary.share_id.clone(),
                scope: Some(initial_scope),
                note: None,
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();

        timeout(Duration::from_secs(5), m1_cleaned.notified())
            .await
            .expect("backpressured m1 execution should be cancelled promptly on scope narrowing");

        m2_finish.notify_one();
        let mut ok_buf = [0u8; 2];
        timeout(Duration::from_secs(5), s_m2.read_exact(&mut ok_buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&ok_buf, b"ok");

        drop(s_m1);
        drop(s_m2);
        consumer.shares.stop();
        provider.shares.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn planned_grant_rotation_does_not_interrupt_in_flight_stream() {
    timeout(Duration::from_secs(45), async {
        let stream_started = Arc::new(Notify::new());
        let allow_finish = Arc::new(Notify::new());
        let ss = stream_started.clone();
        let af = allow_finish.clone();

        let handler: StreamHandlerFn = Arc::new(move |peer, mut stream, cancel| {
            let ss = ss.clone();
            let af = af.clone();
            Box::pin(async move {
                let mut kind = [0u8; 4];
                if stream.read_exact(&mut kind).await.is_err() {
                    return;
                }
                if &kind == b"ping" {
                    let _ = stream.write_all(b"pong").await;
                    let _ = stream.flush().await;
                    return;
                }
                let _guard = match peer {
                    RootStreamPeer::ModelShare { lease, .. } => lease
                        .register_execution(
                            ShareTarget::Model {
                                connection_id: "c1".into(),
                                model_id: "m1".into(),
                            },
                            cancel.clone(),
                        )
                        .ok(),
                    _ => None,
                };
                let _ = stream.write_all(b"part1").await;
                let _ = stream.flush().await;
                ss.notify_one();
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = af.notified() => {}
                }
                let _ = stream.write_all(b"part2").await;
                let _ = stream.flush().await;
            })
        });

        let secret_str = "rotate-relay-secret-0123456789abcdef";
        let tls_1 = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_1 = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_1),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint_1 = RelayEndpoint {
            url: format!("https://{}", relay_1.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls_1.cert_sha256())),
        };
        let host_relay_1 = Relay::new(&endpoint_1, None, Some(secret_str.to_owned())).unwrap();

        let tls_2 = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_2 = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_2),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint_2 = RelayEndpoint {
            url: format!("https://{}", relay_2.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls_2.cert_sha256())),
        };
        let host_relay_2 = Relay::new(&endpoint_2, None, Some(secret_str.to_owned())).unwrap();

        let provider = build_node(Some(handler), None).await;
        let consumer = build_node(None, None).await;
        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay_1));
        let gate_1 = Arc::new(TransportExecutionGate::new());
        let transport_1 =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay_1), true)
                .await
                .unwrap();
        let transport_1 = provider
            .shares
            .attach_with_gate(transport_1, gate_1.clone())
            .unwrap();
        transport_1.wait_for_relay().await.unwrap();
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint_1.clone()])
            .unwrap();
        let (ingress_tx_1, _ingress_rx_1) = HostPeerTransport::ingress();
        let transport_stop_1 = CancellationToken::new();
        let transport_task_1 = tokio::spawn({
            let cancel = transport_stop_1.clone();
            async move { transport_1.serve(ingress_tx_1, cancel, |_, _| {}).await }
        });

        let (_summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: None,
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        let src = consumer.shares.connect(delivery.uri, None).await.unwrap();
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;
        let route = format!("share:{}", src.source_id);
        let gen_before = consumer
            .shares
            .consumer_link_generation(&src.source_id)
            .expect("active consumer link generation");

        // Start a long-lived inference stream on relay_1.
        let mut long_stream = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        long_stream.write_all(b"long").await.unwrap();
        long_stream.flush().await.unwrap();
        let mut part1 = [0u8; 5];
        timeout(Duration::from_secs(5), long_stream.read_exact(&mut part1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&part1, b"part1");
        timeout(Duration::from_secs(5), stream_started.notified())
            .await
            .unwrap();
        assert!(
            gate_1.try_begin_planned_stop().is_none(),
            "Provider transport gate must defer planned stop while execution is active"
        );

        // Bring up relay_2 and announce the new relay endpoint while long_stream is active.
        let transport_2 =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay_2), true)
                .await
                .unwrap();
        let transport_2 = provider.shares.attach(transport_2).unwrap();
        transport_2.wait_for_relay().await.unwrap();
        let (ingress_tx_2, _ingress_rx_2) = HostPeerTransport::ingress();
        let transport_stop_2 = CancellationToken::new();
        let transport_task_2 = tokio::spawn({
            let cancel = transport_stop_2.clone();
            async move { transport_2.serve(ingress_tx_2, cancel, |_, _| {}).await }
        });
        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay_2));
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint_2.clone()])
            .unwrap();
        provider
            .rooms
            .announce_relays_before_stop(
                Some(std::slice::from_ref(&host_relay_2)),
                None,
                vec![endpoint_2.clone()],
            )
            .await;

        // While long_stream is active, consumer must defer endpoint swap AND remain available.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            consumer.shares.consumer_link_generation(&src.source_id),
            Some(gen_before),
            "consumer rotated before in-flight stream drained"
        );
        let mut probe = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .expect("source must remain available while planned rotation drains");
        probe.write_all(b"ping").await.unwrap();
        probe.flush().await.unwrap();
        let mut pong = [0u8; 4];
        timeout(Duration::from_secs(5), probe.read_exact(&mut pong))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&pong, b"pong");
        drop(probe);

        // Allow long_stream to finish cleanly on the original relay_1 link.
        allow_finish.notify_one();
        let mut part2 = [0u8; 5];
        timeout(Duration::from_secs(5), long_stream.read_exact(&mut part2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&part2, b"part2");
        drop(long_stream);

        // Once idle, consumer must actually swap to a new PeerEndpoint on relay_2.
        timeout(Duration::from_secs(10), async {
            loop {
                if let Some(gen_now) = consumer.shares.consumer_link_generation(&src.source_id)
                    && gen_now > gen_before
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("consumer never rotated to replacement endpoint after drain");
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;

        let drain_guard = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(guard) = gate_1.try_begin_planned_stop() {
                    break guard;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Provider transport gate must allow planned stop once stream drains");
        assert!(
            gate_1.enter_execution().is_none(),
            "Provider transport gate must reject new executions during planned stop"
        );
        // Shut down relay_1 completely to prove post-rotation requests run on relay_2.
        transport_stop_1.cancel();
        drop(drain_guard);
        let _ = transport_task_1.await;
        relay_1.shutdown().await.unwrap();

        let mut after_rotate = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .expect("post-rotation stream must succeed over relay_2");
        after_rotate.write_all(b"ping").await.unwrap();
        after_rotate.flush().await.unwrap();
        let mut pong2 = [0u8; 4];
        timeout(Duration::from_secs(5), after_rotate.read_exact(&mut pong2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&pong2, b"pong");
        drop(after_rotate);

        consumer.shutdown().await;
        provider.shutdown().await;
        transport_stop_2.cancel();
        let _ = transport_task_2.await;
        relay_2.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn directory_coexistence_preserves_share_route_and_long_offline_route_expired_recovery() {
    timeout(Duration::from_secs(30), async {
        let handler: StreamHandlerFn = Arc::new(move |_peer, mut stream, _cancel| {
            Box::pin(async move {
                let _ = stream.write_all(b"hi").await;
                let _ = stream.flush().await;
            })
        });
        let provider = build_node(Some(handler), None).await;
        let provider_root_id = provider.host.root_id().to_owned();

        struct MockDirectory(String);
        impl RootRouter for MockDirectory {
            fn peers(&self) -> Vec<PeerRootSummary> {
                vec![PeerRootSummary {
                    root_id: self.0.clone(),
                    name: "SameServerProvider".into(),
                    online: true,
                    underlying_root_id: None,
                }]
            }
            fn call<'a>(
                &'a self,
                _root: &'a str,
                _endpoint: &'a str,
                _method: &'a str,
                _input: Value,
                _attachments: Attachments,
                _mutation: Option<uuid::Uuid>,
            ) -> futures_util::future::BoxFuture<'a, Result<Value, RootCallError>> {
                Box::pin(async { Ok(json!({})) })
            }
        }
        let dir: Arc<dyn RootRouter> = Arc::new(MockDirectory(provider_root_id.clone()));
        let consumer = build_node(None, Some(dir)).await;

        let (summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: None,
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();

        let preview = consumer.shares.preview(delivery.uri.clone()).await.unwrap();
        assert!(preview.also_in_same_server);

        let src = consumer.shares.connect(delivery.uri, None).await.unwrap();
        assert!(src.also_in_same_server);
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;

        let route = format!("share:{}", src.source_id);
        let mut s = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        let mut buf = [0u8; 2];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hi");
        drop(s);

        consumer.shares.stop();
        let expired_secret = RelaySecret::new("expired-relay-secret-0123456789").unwrap();
        let key_path = consumer.sandbox.root.join(
            consumer
                .config
                .get_model_share_source(src.source_id.clone())
                .await
                .unwrap()
                .unwrap()
                .key_file,
        );
        let consumer_id = DeviceIdentity::load_or_create(&key_path).unwrap();
        let expired_grant = expired_secret
            .mint_grant(
                RelayGrantScope::RoomMember,
                Some(consumer_id.public_key()),
                1,
            )
            .unwrap();
        let expired_routes = RoomRoutes {
            relays: vec![RoomRelayRoute {
                endpoint: RelayEndpoint {
                    url: "https://relay.example.invalid".into(),
                    quic_port: None,
                    cert_sha256: None,
                },
                relay_grant: Some(expired_grant),
            }],
            direct_addrs: vec![],
        };
        consumer
            .config
            .update_model_share_source_routes(src.source_id.clone(), expired_routes, now_ms())
            .await
            .unwrap();

        let consumer_restarted = ModelShareService::new(
            consumer.config.clone(),
            consumer.sandbox.root.clone(),
            consumer.rooms.grants(),
        );
        consumer_restarted.set_host(&consumer.host);
        let expired_status = wait_source_status(
            &consumer_restarted,
            &src.source_id,
            ConnectionStatus::RouteExpired,
        )
        .await;
        assert!(expired_status.needs_reconnect_ticket);

        let (_reissued, recovery_delivery) = provider
            .shares
            .reissue_invite(ReissueModelShareInput {
                share_id: summary.share_id,
                invite_ttl_secs: Some(600),
            })
            .await
            .unwrap();
        let recovered = consumer_restarted
            .connect(recovery_delivery.uri, None)
            .await
            .unwrap();
        assert_eq!(recovered.source_id, src.source_id);
        wait_source_status(
            &consumer_restarted,
            &src.source_id,
            ConnectionStatus::Online,
        )
        .await;

        consumer_restarted.stop();
        provider.shares.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_breaks_listener_cycles_and_reopens_same_root_in_process() {
    timeout(Duration::from_secs(30), async {
        let node = build_node(None, None).await;
        let root_path = node.sandbox.root.clone();

        // Bind the shared DirectAlpnListener so both GuestRooms and ModelShareService handlers are active.
        let (_summary, delivery) = node
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: Some("cycle-check".into()),
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        assert!(delivery.direct_only);
        assert!(node.direct.routes().is_some());

        // Shut down all services and drop every handle. Keep sandbox TempDir alive across reopen.
        let sandbox = node.sandbox;
        node.shares.shutdown().await;
        node.direct.shutdown().await;
        drop(node._stream_regs);
        node.host.shutdown().await.unwrap();
        drop(node.rooms);
        drop(node.shares);
        drop(node.direct);
        drop(node.host);
        let config = Arc::try_unwrap(node.config)
            .ok()
            .expect("ModelShareService or listener leaked Arc<ConfigurationStore>");
        config.close().await.unwrap();
        node.store.drain().await;
        drop(node.store);

        // Re-opening the exact same Root in the same process fails if any strong reference cycle
        // leaked a ConfigurationStore / RootOwner lease.
        let reopen_path = root_path.clone();
        let reopened = tokio::task::spawn_blocking(move || {
            let ns = RootNamespaces {
                ownership: reopen_path.with_file_name("owners"),
                control: reopen_path.with_file_name("control"),
            };
            RootOwner::open(&reopen_path, &ns)
        })
        .await
        .unwrap()
        .expect("RootOwner::open must succeed after clean shutdown with zero leaked leases");
        drop(reopened);
        drop(sandbox);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn offline_grant_extension_recovers_and_failed_reimport_preserves_active_metadata() {
    timeout(Duration::from_secs(30), async {
        let provider = build_node(None, None).await;
        let consumer = build_node(None, None).await;

        let short_exp = now_ms() + 1_500;
        let (summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: Some("confirmed-note".into()),
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: Some(short_exp),
                token_limit: None,
            })
            .await
            .unwrap();
        let src = consumer
            .shares
            .connect(delivery.uri.clone(), None)
            .await
            .unwrap();
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;

        // Update confirmed note to a distinct value so the stale invite URI carries a DIFFERENT
        // note ("confirmed-note") than the currently confirmed Active record ("live-confirmed-note").
        provider
            .shares
            .update_share(UpdateModelShareInput {
                share_id: summary.share_id.clone(),
                scope: None,
                note: Some("live-confirmed-note".into()),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        timeout(Duration::from_secs(5), async {
            loop {
                let rec = consumer
                    .config
                    .get_model_share_source(src.source_id.clone())
                    .await
                    .unwrap()
                    .unwrap();
                if rec.note == "live-confirmed-note" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("consumer never received updated confirmed note");

        // B6: A failing re-import (invalidated old invite secret after reissue, carrying the old
        // note "confirmed-note") must NOT clobber confirmed Active metadata ("live-confirmed-note").
        let (_reissued, _reissued_delivery) = provider
            .shares
            .reissue_invite(ReissueModelShareInput {
                share_id: summary.share_id.clone(),
                invite_ttl_secs: Some(600),
            })
            .await
            .unwrap();
        let bad_reimport = consumer.shares.connect(delivery.uri, None).await;
        assert!(bad_reimport.is_err(), "stale secret re-import must fail");
        let after_bad = consumer
            .config
            .get_model_share_source(src.source_id.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after_bad.state, ModelShareSourceState::Active);
        assert_eq!(after_bad.note, "live-confirmed-note");

        // Take consumer offline, let cached expiry elapse, extend grant on Provider, then restart consumer.
        consumer.shares.shutdown().await;
        tokio::time::sleep(Duration::from_millis(1_700)).await;
        let extended_exp = now_ms() + 300_000;
        provider
            .shares
            .update_share(UpdateModelShareInput {
                share_id: summary.share_id.clone(),
                scope: None,
                note: Some("extended-note".into()),
                grant_expires_at_ms: Some(Some(extended_exp)),
                token_limit: None,
            })
            .await
            .unwrap();

        let consumer_restarted = ModelShareService::new(
            consumer.config.clone(),
            consumer.sandbox.root.clone(),
            consumer.rooms.grants(),
        );
        consumer_restarted.set_host(&consumer.host);
        let recovered = wait_source_status(
            &consumer_restarted,
            &src.source_id,
            ConnectionStatus::Online,
        )
        .await;
        assert_eq!(recovered.note, "extended-note");
        assert_eq!(recovered.expires_at_ms, Some(extended_exp));

        consumer_restarted.shutdown().await;
        provider.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn planned_rotation_dual_streams_with_concurrent_events_frame_does_not_desync() {
    timeout(Duration::from_secs(45), async {
        let allow_a = Arc::new(Notify::new());
        let allow_b = Arc::new(Notify::new());
        let aa = allow_a.clone();
        let ab = allow_b.clone();

        let handler: StreamHandlerFn = Arc::new(move |_peer, mut stream, cancel| {
            let aa = aa.clone();
            let ab = ab.clone();
            Box::pin(async move {
                let mut kind = [0u8; 4];
                if stream.read_exact(&mut kind).await.is_err() {
                    return;
                }
                if &kind == b"ping" {
                    let _ = stream.write_all(b"pong").await;
                    let _ = stream.flush().await;
                    return;
                }
                let _ = stream.write_all(b"part1").await;
                let _ = stream.flush().await;
                let gate = if &kind == b"strA" { aa } else { ab };
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = gate.notified() => {}
                }
                let _ = stream.write_all(b"part2").await;
                let _ = stream.flush().await;
            })
        });

        let secret_str = "dual-stream-rotate-secret-0123456789";
        let tls_1 = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_1 = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_1),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint_1 = RelayEndpoint {
            url: format!("https://{}", relay_1.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls_1.cert_sha256())),
        };
        let host_relay_1 = Relay::new(&endpoint_1, None, Some(secret_str.to_owned())).unwrap();

        let tls_2 = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_2 = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_2),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint_2 = RelayEndpoint {
            url: format!("https://{}", relay_2.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls_2.cert_sha256())),
        };
        let host_relay_2 = Relay::new(&endpoint_2, None, Some(secret_str.to_owned())).unwrap();

        let provider = build_node(Some(handler), None).await;
        let consumer = build_node(None, None).await;
        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay_1));
        let transport_1 =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay_1), true)
                .await
                .unwrap();
        let transport_1 = provider.shares.attach(transport_1).unwrap();
        transport_1.wait_for_relay().await.unwrap();
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint_1.clone()])
            .unwrap();
        let (ingress_tx_1, _ingress_rx_1) = HostPeerTransport::ingress();
        let transport_stop_1 = CancellationToken::new();
        let transport_task_1 = tokio::spawn({
            let cancel = transport_stop_1.clone();
            async move { transport_1.serve(ingress_tx_1, cancel, |_, _| {}).await }
        });

        let (summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: Some("initial-note".into()),
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        let src = consumer.shares.connect(delivery.uri, None).await.unwrap();
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;
        let route = format!("share:{}", src.source_id);
        let gen_before = consumer
            .shares
            .consumer_link_generation(&src.source_id)
            .expect("active link generation");

        let mut stream_a = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        stream_a.write_all(b"strA").await.unwrap();
        stream_a.flush().await.unwrap();
        let mut p1 = [0u8; 5];
        timeout(Duration::from_secs(5), stream_a.read_exact(&mut p1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&p1, b"part1");

        let mut stream_b = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        stream_b.write_all(b"strB").await.unwrap();
        stream_b.flush().await.unwrap();
        timeout(Duration::from_secs(5), stream_b.read_exact(&mut p1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&p1, b"part1");

        let transport_2 =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay_2), true)
                .await
                .unwrap();
        let transport_2 = provider.shares.attach(transport_2).unwrap();
        transport_2.wait_for_relay().await.unwrap();
        let (ingress_tx_2, _ingress_rx_2) = HostPeerTransport::ingress();
        let transport_stop_2 = CancellationToken::new();
        let transport_task_2 = tokio::spawn({
            let cancel = transport_stop_2.clone();
            async move { transport_2.serve(ingress_tx_2, cancel, |_, _| {}).await }
        });
        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay_2));
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint_2.clone()])
            .unwrap();
        provider
            .rooms
            .announce_relays_before_stop(
                Some(std::slice::from_ref(&host_relay_2)),
                None,
                vec![endpoint_2.clone()],
            )
            .await;

        allow_a.notify_one();
        let mut p2 = [0u8; 5];
        timeout(Duration::from_secs(5), stream_a.read_exact(&mut p2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&p2, b"part2");
        drop(stream_a);

        for note in ["during-drain-1", "during-drain-2"] {
            provider
                .shares
                .update_share(UpdateModelShareInput {
                    share_id: summary.share_id.clone(),
                    scope: None,
                    note: Some(note.into()),
                    grant_expires_at_ms: None,
                    token_limit: None,
                })
                .await
                .unwrap();
        }

        timeout(Duration::from_secs(5), async {
            loop {
                let rec = consumer
                    .config
                    .get_model_share_source(src.source_id.clone())
                    .await
                    .unwrap()
                    .unwrap();
                if rec.note == "during-drain-2" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Events stream desynced across in_flight_drained wakeup");
        assert_eq!(
            consumer.shares.consumer_link_generation(&src.source_id),
            Some(gen_before),
            "consumer must not rotate while stream_b is still active"
        );

        allow_b.notify_one();
        timeout(Duration::from_secs(5), stream_b.read_exact(&mut p2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&p2, b"part2");
        drop(stream_b);

        timeout(Duration::from_secs(10), async {
            loop {
                if let Some(gen_now) = consumer.shares.consumer_link_generation(&src.source_id)
                    && gen_now > gen_before
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("consumer never rotated after second stream drained");

        transport_stop_1.cancel();
        let _ = transport_task_1.await;
        relay_1.shutdown().await.unwrap();

        let mut after = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .expect("post-rotation stream must run on relay_2");
        after.write_all(b"ping").await.unwrap();
        after.flush().await.unwrap();
        let mut pong = [0u8; 4];
        timeout(Duration::from_secs(5), after.read_exact(&mut pong))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&pong, b"pong");
        drop(after);

        consumer.shutdown().await;
        provider.shutdown().await;
        transport_stop_2.cancel();
        let _ = transport_task_2.await;
        relay_2.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn planned_rotation_back_to_back_stream_race_preserves_new_execution() {
    timeout(Duration::from_secs(45), async {
        let allow_finish = Arc::new(Notify::new());
        let af = allow_finish.clone();

        let handler: StreamHandlerFn = Arc::new(move |_peer, mut stream, cancel| {
            let af = af.clone();
            Box::pin(async move {
                let mut kind = [0u8; 4];
                if stream.read_exact(&mut kind).await.is_err() {
                    return;
                }
                if &kind == b"ping" {
                    let _ = stream.write_all(b"pong").await;
                    let _ = stream.flush().await;
                    return;
                }
                let _ = stream.write_all(b"part1").await;
                let _ = stream.flush().await;
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = af.notified() => {}
                }
                let _ = stream.write_all(b"part2").await;
                let _ = stream.flush().await;
            })
        });

        let secret_str = "back-to-back-rotate-secret-01234567";
        let tls_1 = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_1 = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_1),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint_1 = RelayEndpoint {
            url: format!("https://{}", relay_1.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls_1.cert_sha256())),
        };
        let host_relay_1 = Relay::new(&endpoint_1, None, Some(secret_str.to_owned())).unwrap();

        let tls_2 = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let relay_2 = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls_2),
            Some(secret_str),
        )
        .await
        .unwrap();
        let endpoint_2 = RelayEndpoint {
            url: format!("https://{}", relay_2.https_addr().unwrap()),
            quic_port: None,
            cert_sha256: Some(hex::encode(tls_2.cert_sha256())),
        };
        let host_relay_2 = Relay::new(&endpoint_2, None, Some(secret_str.to_owned())).unwrap();

        let provider = build_node(Some(handler), None).await;
        let consumer = build_node(None, None).await;
        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay_1));
        let transport_1 =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay_1), true)
                .await
                .unwrap();
        let transport_1 = provider.shares.attach(transport_1).unwrap();
        transport_1.wait_for_relay().await.unwrap();
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint_1.clone()])
            .unwrap();
        let (ingress_tx_1, _ingress_rx_1) = HostPeerTransport::ingress();
        let transport_stop_1 = CancellationToken::new();
        let transport_task_1 = tokio::spawn({
            let cancel = transport_stop_1.clone();
            async move { transport_1.serve(ingress_tx_1, cancel, |_, _| {}).await }
        });

        let (_summary, delivery) = provider
            .shares
            .create_invite(CreateModelShareInput {
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: None,
                invite_ttl_secs: Some(600),
                grant_expires_at_ms: None,
                token_limit: None,
            })
            .await
            .unwrap();
        let src = consumer.shares.connect(delivery.uri, None).await.unwrap();
        wait_source_status(&consumer.shares, &src.source_id, ConnectionStatus::Online).await;
        let route = format!("share:{}", src.source_id);
        let gen_before = consumer
            .shares
            .consumer_link_generation(&src.source_id)
            .expect("active link generation");

        let mut current = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .unwrap();
        current.write_all(b"long").await.unwrap();
        current.flush().await.unwrap();
        let mut buf = [0u8; 5];
        timeout(Duration::from_secs(5), current.read_exact(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf, b"part1");

        let transport_2 =
            HostPeerTransport::bind(&provider.host, std::slice::from_ref(&host_relay_2), true)
                .await
                .unwrap();
        let transport_2 = provider.shares.attach(transport_2).unwrap();
        transport_2.wait_for_relay().await.unwrap();
        let (ingress_tx_2, _ingress_rx_2) = HostPeerTransport::ingress();
        let transport_stop_2 = CancellationToken::new();
        let transport_task_2 = tokio::spawn({
            let cancel = transport_stop_2.clone();
            async move { transport_2.serve(ingress_tx_2, cancel, |_, _| {}).await }
        });
        provider
            .rooms
            .set_local_relay_secrets(std::slice::from_ref(&host_relay_2));
        provider
            .host
            .set_native_relays(PathSource::ManualPublic, vec![endpoint_2.clone()])
            .unwrap();
        provider
            .rooms
            .announce_relays_before_stop(
                Some(std::slice::from_ref(&host_relay_2)),
                None,
                vec![endpoint_2.clone()],
            )
            .await;

        for _ in 0..3 {
            allow_finish.notify_one();
            let mut p2 = [0u8; 5];
            timeout(Duration::from_secs(5), current.read_exact(&mut p2))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&p2, b"part2");
            let next_fut = consumer.shares.open_stream(&route, MODEL_CHANNEL);
            drop(current);
            let mut next = timeout(Duration::from_secs(10), next_fut)
                .await
                .unwrap()
                .expect("back-to-back stream must open cleanly across pending rotation");
            next.write_all(b"long").await.unwrap();
            next.flush().await.unwrap();
            timeout(Duration::from_secs(5), next.read_exact(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&buf, b"part1");
            current = next;
        }

        allow_finish.notify_one();
        let mut p2 = [0u8; 5];
        timeout(Duration::from_secs(5), current.read_exact(&mut p2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&p2, b"part2");
        drop(current);

        timeout(Duration::from_secs(10), async {
            loop {
                if let Some(gen_now) = consumer.shares.consumer_link_generation(&src.source_id)
                    && gen_now > gen_before
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("consumer never completed planned rotation after back-to-back streams drained");

        transport_stop_1.cancel();
        let _ = transport_task_1.await;
        relay_1.shutdown().await.unwrap();

        let mut after = consumer
            .shares
            .open_stream(&route, MODEL_CHANNEL)
            .await
            .expect("post-rotation stream must succeed on relay_2");
        after.write_all(b"ping").await.unwrap();
        after.flush().await.unwrap();
        let mut pong = [0u8; 4];
        timeout(Duration::from_secs(5), after.read_exact(&mut pong))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&pong, b"pong");
        drop(after);

        consumer.shutdown().await;
        provider.shutdown().await;
        transport_stop_2.cancel();
        let _ = transport_task_2.await;
        relay_2.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
