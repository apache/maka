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
use crate::bindings::Bindings;
use maka_app_client::{Client, Journal};
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::{
    application::{
        Context, Handler, HandlerResult, NativeActivation, NativeRegistry,
        host::{
            Client as HostClient, Configuration, Host, LifecycleMode, Options,
            websocket::WebSocketListener,
        },
        operations,
        transport::GATEWAY,
    },
    ipc::LocalListener,
};
use maka_packages::Package;
use maka_plugin_core::{contract::Contract, runtime::Published};
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::Future, net::SocketAddr, pin::Pin};
use tokio::{runtime::Handle, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const CATALOG: &str = "test.workbench.session_catalog";

struct Sessions(String);

impl Handler for Sessions {
    fn call(
        &self,
        method: String,
        input: Value,
        _context: Context,
    ) -> Pin<Box<dyn Future<Output = HandlerResult> + Send + 'static>> {
        assert_eq!(method, "observe");
        let kind = match input["sessionId"].as_str() {
            Some("shared-chat") => "agent",
            Some("shared-room") => "room",
            _ => panic!("unexpected session selector {input}"),
        };
        let observed = json!({"session":{
            "id":input["sessionId"],"kind":kind,"title":format!("{} {kind}", self.0),
        }});
        Box::pin(async move { Ok(observed.into()) })
    }
}

fn package(id: &str, host: Value) -> Package {
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        json!({"schemaVersion":1,"id":id,"application":{"host":host}})
            .to_string()
            .into_bytes(),
    )]))
    .unwrap()
}

struct Running {
    _dir: tempfile::TempDir,
    root: String,
    address: SocketAddr,
    bearer: String,
    client: Client,
    stop: CancellationToken,
    task: JoinHandle<Result<(), String>>,
}

impl Running {
    async fn start(label: &'static str) -> Self {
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
        let root_id = root.root_id().to_owned();
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let catalog: Contract = serde_json::from_value(json!({
            "name":"maka.test.WorkbenchSessions", "version":1, "transport":"remote",
            "interface":{"kind":"service","methods":{
                "observe":{"mode":"query","input":{"type":"object"},"output":{"type":"object"},"resources":{}}
            }}
        })).unwrap();
        let probe = package(
            CATALOG,
            json!({
                "implementation":{"kind":"native","implementation":CATALOG},
                "configuration":{"type":"object"},"imports":{},
                "exports":{"Sessions":{"contract":catalog,"availability":"required"}}
            }),
        );
        let reader = operations::native();
        let receipt_contract = &reader.exports["Receipts"];
        let receipts = package(
            "test.workbench.receipts",
            json!({
                "implementation":{"kind":"native","implementation":reader.implementation},
                "configuration":reader.configuration,"imports":{},
                "exports":{"Receipts":{"contract":receipt_contract,"availability":"required"}}
            }),
        );
        let gateway = package(
            "test.workbench.gateway",
            json!({
                "implementation":{"kind":"native","implementation":GATEWAY},
                "configuration":{"type":"object"},"exports":{},
                "imports":{
                    "agent":{"contract":catalog,"cardinality":{"kind":"one"}},
                    "receipts":{"contract":receipt_contract,"cardinality":{"kind":"one"}}
                }
            }),
        );
        let mut native = NativeRegistry::default();
        native
            .insert(
                CATALOG.into(),
                Arc::new(move |_, _| {
                    let contract = catalog.clone();
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "Sessions".into(),
                                Published {
                                    contract,
                                    value: Arc::new(Sessions(label.into())) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let consumer = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let source = store.commit_application(
            deployment, 0,
            serde_json::from_value(json!({"instances":{
                "catalog":{"key":Uuid::new_v4(),"package":{"source":"pinned","package":probe.application_ref()},"usePackage":"host"},
                "receipts":{"key":Uuid::new_v4(),"package":{"source":"pinned","package":receipts.application_ref()},"usePackage":"host"},
                "gateway":{"key":consumer,"package":{"source":"pinned","package":gateway.application_ref()},"usePackage":"host",
                    "bindings":{
                        "agent":[{"kind":"instance","path":["catalog"],"export":"Sessions"}],
                        "receipts":[{"kind":"instance","path":["receipts"],"export":"Receipts"}]
                    }}
            }})).unwrap(),
            vec![], vec![probe, receipts, gateway],
        ).await.unwrap();
        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent":{"consumer":[consumer],"import":"agent","grant":{"methods":["observe"],"recovery":false}},
                "receipts":{"consumer":[consumer],"import":"receipts","grant":{"methods":["read"],"recovery":true}}
            })).unwrap(),
            native: Default::default(),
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
        let access = host
            .prepare_access("workbench-root-fixture".into())
            .await
            .unwrap();
        #[cfg(unix)]
        let socket = dir.path().join("host.sock");
        #[cfg(windows)]
        let socket =
            std::path::PathBuf::from(format!(r"\\.\pipe\maka-workbench-{}", Uuid::new_v4()));
        let local = LocalListener::bind(&socket).unwrap();
        let listener = WebSocketListener::bind("127.0.0.1:0".parse().unwrap(), vec![])
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let task = tokio::spawn({
            let stop = stop.clone();
            async move { host.serve(local, Some(listener), stop).await }
        });
        let ipc = HostClient::connect(&socket, None).await.unwrap();
        let client = Client::new(
            ipc,
            Journal::open(&dir.path().join("client.sqlite"))
                .await
                .unwrap(),
            "receipts".into(),
        )
        .unwrap();
        Self {
            _dir: dir,
            root: root_id,
            address,
            bearer: access.credential,
            client,
            stop,
            task,
        }
    }

    async fn close(mut self) {
        self.client.close().await.unwrap();
        self.stop.cancel();
        (&mut self.task).await.unwrap().unwrap();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn workbench_application_scope_opens_remote_conversation_and_room_with_shared_ids() {
    let local = Running::start("Local").await;
    let remote = Running::start("Remote").await;
    let bindings = Bindings::new(local.client.clone(), Handle::current());
    let shell = Instance::new(ApplicationHost {
        owner: bindings.owner.clone(),
        client: ApplicationClient::Root,
        initial_session: None,
    });
    ApplicationHost::connect_root(
        shell.clone(),
        ConnectRoot {
            root_id: remote.root.clone(),
            endpoint: format!("ws://{}/runtime-host", remote.address),
            bearer: remote.bearer.clone(),
            name: Some("Remote".into()),
            client_instance: None,
        },
    )
    .await
    .unwrap();
    let scoped = ApplicationHost::scope_root(shell.clone(), remote.root.clone())
        .await
        .unwrap();
    for (id, kind) in [("shared-chat", "agent"), ("shared-room", "room")] {
        assert_eq!(
            ApplicationHost::query(
                scoped.clone(),
                "agent".into(),
                "observe".into(),
                json!({"sessionId":id})
            )
            .await
            .unwrap(),
            json!({"session":{"id":id,"kind":kind,"title":format!("Remote {kind}")}}),
        );
        assert_eq!(
            ApplicationHost::query(
                shell.clone(),
                "agent".into(),
                "observe".into(),
                json!({"sessionId":id})
            )
            .await
            .unwrap(),
            json!({"session":{"id":id,"kind":kind,"title":format!("Local {kind}")}}),
        );
    }
    drop(scoped);
    bindings.close().await.unwrap();
    remote.close().await;
    local.close().await;
}
