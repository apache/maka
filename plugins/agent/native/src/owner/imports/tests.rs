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

use maka_agent_state::Store as AgentStore;
use maka_capabilities::call::Identity;
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_host_runtime::application::{
    Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices,
    host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
};
use maka_packages::Package;
use maka_plugin_core::{
    contract::{Availability, Cardinality, Export, Import},
    operation::{OperationOutcome, OperationResult, Receipt},
    package::{Declaration, EntryDeclaration, Implementation},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const AGENT_KEY: Uuid = Uuid::from_u128(0x1A01);
const GATEWAY_KEY: Uuid = Uuid::from_u128(0x1A02);

fn package(id: &str, entry: EntryDeclaration) -> Package {
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "displayName": id,
        "description": "test",
        "application": Declaration {
            host: Some(entry),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
    });
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&manifest).expect("manifest json"),
    )]))
    .expect("test package")
}

fn returned(reply: &maka_plugin_core::operation::OperationReply) -> Value {
    match &reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            ..
        } => value.clone(),
        other => panic!("unexpected operation receipt: {other:?}"),
    }
}

struct ImportFixture {
    services: NativeServices,
    host: Arc<Host>,
    state: AgentStore,
    data: maka_event_log::root_store::DataWriter,
    source_root: PathBuf,
    workspace_dir: PathBuf,
    _temp: tempfile::TempDir,
}

impl ImportFixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = RootOwner::create(
            &temp.path().join("root"),
            &RootNamespaces {
                ownership: temp.path().join("ownership"),
                control: temp.path().join("control"),
            },
        )
        .unwrap();
        Self::start(temp, root).await
    }

    async fn start(temp: tempfile::TempDir, root: RootOwner) -> Self {
        let source_root = temp.path().join("sources");
        let codex_dir = source_root.join(".codex");
        let workspace_dir = temp.path().join("workspace");
        std::fs::create_dir_all(codex_dir.join("sessions/2026/12")).expect("codex dir");
        std::fs::create_dir_all(&workspace_dir).expect("workspace dir");

        let root = Arc::new(root);
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = Arc::new(
            RootStore::open(root, &migrations)
                .await
                .expect("open root store"),
        );
        let data = store.data_writer().expect("data writer");
        let state = AgentStore::new(
            data.clone(),
            maka_agent_state::DriverDomain::new(data.clone()).expect("driver domain"),
        )
        .expect("agent state");

        let (tx, rx) = oneshot::channel::<NativeServices>();
        let tx = Arc::new(AsyncMutex::new(Some(tx)));
        let mut native = NativeRegistry::default();
        maka_files_native::provide(&mut native).unwrap();
        crate::provide(
            &mut native,
            Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            )),
            state.clone(),
            std::env::current_exe().expect("current exe"),
        )
        .expect("provide agent");
        native
            .insert(
                "test.gateway".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(ctx.services());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .expect("insert gateway");

        let agent_pkg = package(
            "test.agent",
            EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: crate::IMPLEMENTATION.into(),
                },
                configuration: crate::configuration_schema().into(),
                imports: BTreeMap::from([(
                    "files".into(),
                    Import {
                        contract: maka_workspace_api::files::contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::from([(
                    crate::EXPORT.into(),
                    Export {
                        contract: crate::contract(),
                        availability: Availability::Required,
                    },
                )]),
            },
        );
        let files_pkg = package(
            "test.files",
            EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: maka_workspace_api::files::IMPLEMENTATION.into(),
                },
                configuration: json!({"type":"object"}).into(),
                imports: BTreeMap::new(),
                exports: BTreeMap::from([(
                    maka_workspace_api::files::EXPORT.into(),
                    Export {
                        contract: maka_workspace_api::files::contract(),
                        availability: Availability::Required,
                    },
                )]),
            },
        );
        let gateway_pkg = package(
            "test.gateway",
            EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: "test.gateway".into(),
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([(
                    "agent".into(),
                    Import {
                        contract: crate::contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::new(),
            },
        );

        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "files": {
                            "key":Uuid::from_u128(0x1A03),
                            "package":{"source":"pinned","package":files_pkg.application_ref()},
                            "usePackage":"host"
                        },
                        "agent": {
                            "key": AGENT_KEY,
                            "bindings":{"files":[{"kind":"instance","path":["files"],"export":maka_workspace_api::files::EXPORT}]},
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "importRoots": [
                                        { "label": "Sources", "path": source_root.to_string_lossy() }
                                    ],
                                    "permissions": {
                                        "access": "workspace_write",
                                        "requestPermissions": false
                                    },
                                    "tools": [{"name":"Read","nestable":true,"description":"Read a file or image",
                                        "target":{"kind":"import","name":"files"},"method":"read",
                                        "result":"image","confirmation":"preapproved"}]
                                }
                            }
                        },
                        "gateway": {
                            "key": GATEWAY_KEY,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "agent": [{ "kind": "instance", "path": ["agent"], "export": crate::EXPORT }]
                            }
                        }
                    }
                }))
                .expect("application spec"),
                vec![],
                vec![files_pkg, agent_pkg, gateway_pkg],
            )
            .await
            .expect("commit application");

        let configuration = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [GATEWAY_KEY],
                    "import": "agent",
                    "grant": {
                        "methods": ["imports", "import", "importDirectories", "changeSession", "fork","send","work","workReadiness","observe"],
                        "recovery": true
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).expect("host config"),
            )
            .await
            .expect("select launch");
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
        .expect("open host");
        let services = rx.await.expect("gateway services");

        Self {
            services,
            host,
            state,
            data,
            source_root,
            workspace_dir,
            _temp: temp,
        }
    }

    fn request(&self) -> NativeRequest {
        self.services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("user request")
    }

    fn write_codex_rollout(&self, filename: &str, id: &str, cwd: &str, prompt: &str) {
        let path = self
            .source_root
            .join(".codex/sessions/2026/12")
            .join(filename);
        let lines = [
            json!({
                "timestamp": "2026-12-20T10:00:00Z",
                "type": "session_meta",
                "payload": { "id": id, "cwd": cwd, "source": "cli" }
            }),
            json!({
                "timestamp": "2026-12-20T10:00:01Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": prompt }]
                }
            }),
            json!({
                "timestamp": "2026-12-20T10:00:02Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "Done." }]
                }
            }),
        ];
        let body = lines
            .into_iter()
            .map(|line| serde_json::to_string(&line).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(path, body).expect("write rollout");
    }

    async fn query(&self, input: Value) -> Value {
        self.request()
            .call("agent", 0, "imports".into(), input, Attachments::new())
            .expect("call")
            .await
            .expect("imports query")
    }

    async fn mutate(&self, method: &str, input: Value) -> Value {
        let reply = self
            .request()
            .mutate(
                "agent",
                0,
                method.into(),
                input,
                Uuid::new_v4(),
                json!({}),
                Attachments::new(),
            )
            .expect("mutate")
            .await
            .expect("agent mutate");
        returned(&reply)
    }

    async fn register_codex_source(&self) -> (String, u64) {
        let codex_path = self.source_root.join(".codex");
        let saved = self
            .mutate(
                "import",
                json!({
                    "kind": "save_source",
                    "revision": 0,
                    "id": null,
                    "name": "Codex",
                    "location": { "kind": "codex", "path": codex_path.to_string_lossy() }
                }),
            )
            .await;
        assert_eq!(saved["kind"], "sources");
        let revision = saved["revision"].as_u64().unwrap();
        let id = saved["sources"][0]["id"].as_str().unwrap().to_owned();
        (id, revision)
    }

    async fn copy_entry(
        &self,
        source_id: &str,
        revision: u64,
        entry_id: &str,
        entry_path: &str,
        title: &str,
    ) -> (String, u64) {
        let preview = self
            .query(json!({
                "kind": "preview",
                "source": { "id": source_id, "revision": revision },
                "entry": { "sessionId": entry_id, "path": entry_path },
                "digest": null,
                "after": 0
            }))
            .await;
        assert_eq!(preview["kind"], "preview");
        let selection = preview["preview"]["selection"].clone();
        let copied = self
            .mutate(
                "import",
                json!({
                    "kind": "copy",
                    "selection": selection,
                    "path": self.workspace_dir.to_string_lossy(),
                    "title": title
                }),
            )
            .await;
        assert_eq!(copied["kind"], "imported");
        let session = &copied["session"];
        (
            session["id"].as_str().unwrap().to_owned(),
            session["revision"].as_u64().unwrap(),
        )
    }

    async fn shutdown(self) {
        self.host.shutdown().await.expect("shutdown host");
    }
}

fn entry_by_id<'a>(page: &'a Value, id: &str) -> &'a Value {
    page["entries"]
        .as_array()
        .expect("entries array")
        .iter()
        .find(|entry| entry["id"] == id)
        .expect("matching entry")
}

#[tokio::test]
async fn catalog_query_passes_cwd_and_keeps_backward_compatibility() {
    let fixture = ImportFixture::open().await;
    fixture.write_codex_rollout(
        "rollout-ext-alpha.jsonl",
        "ext-alpha",
        "/work/alpha",
        "Alpha task",
    );
    fixture.write_codex_rollout(
        "rollout-ext-beta.jsonl",
        "ext-beta",
        "/work/beta",
        "Beta task",
    );
    let (source_id, revision) = fixture.register_codex_source().await;

    let all = fixture
        .query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "includeArchived": false,
                "cursor": null
            }
        }))
        .await;
    assert_eq!(all["kind"], "catalog");
    assert_eq!(all["entries"].as_array().unwrap().len(), 2);

    let filtered = fixture
        .query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": "/work/alpha/",
                "includeArchived": false,
                "cursor": null
            }
        }))
        .await;
    assert_eq!(filtered["kind"], "catalog");
    let entries = filtered["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], "ext-alpha");

    let empty = fixture
        .query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": "/work/other",
                "includeArchived": false,
                "cursor": null
            }
        }))
        .await;
    assert_eq!(empty["kind"], "catalog");
    assert!(empty["entries"].as_array().unwrap().is_empty());

    let invalid = fixture
        .query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": "",
                "includeArchived": false,
                "cursor": null
            }
        }))
        .await;
    assert_eq!(invalid["kind"], "invalid");

    fixture.shutdown().await;
}

#[tokio::test]
async fn catalog_entry_tracks_latest_surviving_imported_session() {
    let fixture = ImportFixture::open().await;
    fixture.write_codex_rollout(
        "rollout-ext-one.jsonl",
        "ext-one",
        "/work/alpha",
        "First chat",
    );
    fixture.write_codex_rollout(
        "rollout-ext-two.jsonl",
        "ext-two",
        "/work/alpha",
        "Second chat",
    );
    let (source_id, revision) = fixture.register_codex_source().await;

    let read_catalog = || {
        fixture.query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": null,
                "includeArchived": false,
                "cursor": null
            }
        }))
    };

    let initial = read_catalog().await;
    assert!(entry_by_id(&initial, "ext-one")["importedSessionId"].is_null());
    assert!(entry_by_id(&initial, "ext-two")["importedSessionId"].is_null());
    let path_one = entry_by_id(&initial, "ext-one")["path"]
        .as_str()
        .unwrap()
        .to_owned();

    let (first_id, first_rev) = fixture
        .copy_entry(&source_id, revision, "ext-one", &path_one, "First import")
        .await;
    let after_first = read_catalog().await;
    assert_eq!(
        entry_by_id(&after_first, "ext-one")["importedSessionId"],
        first_id
    );
    assert!(entry_by_id(&after_first, "ext-two")["importedSessionId"].is_null());

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (second_id, second_rev) = fixture
        .copy_entry(&source_id, revision, "ext-one", &path_one, "Second import")
        .await;
    assert_ne!(first_id, second_id);
    let after_second = read_catalog().await;
    assert_eq!(
        entry_by_id(&after_second, "ext-one")["importedSessionId"],
        second_id
    );

    let archived_second = fixture
        .mutate(
            "changeSession",
            json!({
                "sessionId": second_id,
                "expectedRevision": second_rev,
                "action": "archive"
            }),
        )
        .await;
    assert_eq!(archived_second["kind"], "changed");
    let second_rev = archived_second["session"]["revision"].as_u64().unwrap();
    let after_archive = read_catalog().await;
    assert_eq!(
        entry_by_id(&after_archive, "ext-one")["importedSessionId"],
        first_id
    );

    let removed_first = fixture
        .mutate(
            "changeSession",
            json!({
                "sessionId": first_id,
                "expectedRevision": first_rev,
                "action": "remove"
            }),
        )
        .await;
    assert_eq!(removed_first["kind"], "removed");
    let after_remove_first = read_catalog().await;
    assert_eq!(
        entry_by_id(&after_remove_first, "ext-one")["importedSessionId"],
        second_id
    );

    let removed_second = fixture
        .mutate(
            "changeSession",
            json!({
                "sessionId": second_id,
                "expectedRevision": second_rev,
                "action": "remove"
            }),
        )
        .await;
    assert_eq!(removed_second["kind"], "removed");
    let after_remove_all = read_catalog().await;
    assert!(entry_by_id(&after_remove_all, "ext-one")["importedSessionId"].is_null());

    fixture.shutdown().await;
}

struct ColdArchiveState(String);
impl maka_event_log::connection::Query for ColdArchiveState {
    type Output = (i64, i64);
    fn execute(self, c: &rusqlite::Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        let hot_adoptions: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_history_snapshot_adoptions a JOIN agent_run_specs r ON r.run=a.run WHERE r.session=?1",
            [&self.0],
            |row| row.get(0),
        )?;
        let archives: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_session_archives WHERE session=?1",
            [&self.0],
            |row| row.get(0),
        )?;
        Ok((hot_adoptions, archives))
    }
}

#[tokio::test]
async fn catalog_entry_preserves_imported_session_id_after_cold_archive() {
    let fixture = ImportFixture::open().await;
    fixture.write_codex_rollout(
        "rollout-ext-cold.jsonl",
        "ext-cold",
        "/work/cold",
        "Cold archive task",
    );
    let (source_id, revision) = fixture.register_codex_source().await;

    let read_catalog = || {
        fixture.query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": null,
                "includeArchived": false,
                "cursor": null
            }
        }))
    };

    let initial = read_catalog().await;
    let entry_path = entry_by_id(&initial, "ext-cold")["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let (session_id, _rev) = fixture
        .copy_entry(&source_id, revision, "ext-cold", &entry_path, "Cold import")
        .await;

    let before_freeze = read_catalog().await;
    assert_eq!(
        entry_by_id(&before_freeze, "ext-cold")["importedSessionId"],
        session_id
    );
    let (hot_before, archives_before) = fixture
        .data
        .query(ColdArchiveState(session_id.clone()))
        .await
        .expect("query pre-freeze state");
    assert_eq!(hot_before, 1);
    assert_eq!(archives_before, 0);

    let future_now_ms = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("unix epoch")
            .as_millis(),
    )
    .expect("now ms")
        + 30 * 86_400_000;
    let report = maka_agent_state::cold_archive::apply_storage_lifecycle(
        &fixture.data,
        maka_agent_facts::configuration::policy::StorageLifecyclePolicy {
            cold_archive_after_days: Some(14),
            archive_explicitly_archived: false,
            prune_stale_traces_after_days: None,
        },
        future_now_ms,
        false,
        None,
    )
    .await
    .expect("apply cold archive lifecycle");
    assert_eq!(report.frozen_sessions, 1);

    let (hot_after, archives_after) = fixture
        .data
        .query(ColdArchiveState(session_id.clone()))
        .await
        .expect("query post-freeze state");
    assert_eq!(
        hot_after, 0,
        "cold archive should evict hot snapshot adoption rows"
    );
    assert_eq!(archives_after, 1);

    let after_freeze = read_catalog().await;
    assert_eq!(
        entry_by_id(&after_freeze, "ext-cold")["importedSessionId"],
        session_id
    );

    // Reading the import catalog must not thaw the cold-archived session.
    let (hot_after_read, archives_after_read) = fixture
        .data
        .query(ColdArchiveState(session_id.clone()))
        .await
        .expect("query state after catalog read");
    assert_eq!(hot_after_read, 0);
    assert_eq!(archives_after_read, 1);

    fixture.shutdown().await;
}

#[tokio::test]
async fn antigravity_source_catalog_preview_and_copy_imports_media_end_to_end() {
    let fixture = ImportFixture::open().await;
    let anti_dir = fixture.source_root.join(".gemini").join("antigravity");
    let conv_id = "1ef7fd32-b97d-4601-b3ec-9491774ee8d6";
    let conv_dir = anti_dir.join("brain").join(conv_id);
    let logs_dir = conv_dir.join(".system_generated").join("logs");
    let upload_dir = conv_dir.join(".user_uploaded");
    std::fs::create_dir_all(&logs_dir).expect("logs dir");
    std::fs::create_dir_all(&upload_dir).expect("upload dir");

    let shot = upload_dir.join("shot.png");
    std::fs::write(&shot, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("write png");
    let shot_abs = shot.canonicalize().expect("canonical png");
    let transcript = [
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:43Z",
            "content": "<USER_REQUEST>\nAudit Antigravity import\n</USER_REQUEST>",
            "media": [{"mime_type": "image/png", "uri": shot_abs.to_string_lossy()}]
        }),
        json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:44Z",
            "content": "Looks good."
        }),
    ]
    .into_iter()
    .map(|line| serde_json::to_string(&line).unwrap())
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";
    std::fs::write(logs_dir.join("transcript_full.jsonl"), transcript).expect("write transcript");

    let saved = fixture
        .mutate(
            "import",
            json!({
                "kind": "save_source",
                "revision": 0,
                "id": null,
                "name": "Antigravity",
                "location": { "kind": "antigravity", "path": anti_dir.to_string_lossy() }
            }),
        )
        .await;
    assert_eq!(saved["kind"], "sources");
    let revision = saved["revision"].as_u64().unwrap();
    let source_id = saved["sources"][0]["id"].as_str().unwrap().to_owned();

    let catalog = fixture
        .query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": null,
                "includeArchived": false,
                "cursor": null
            }
        }))
        .await;
    let entry = entry_by_id(&catalog, conv_id);
    assert_eq!(entry["title"], "Audit Antigravity import");
    let entry_path = entry["path"].as_str().unwrap().to_owned();

    let (session_id, _) = fixture
        .copy_entry(
            &source_id,
            revision,
            conv_id,
            &entry_path,
            "Imported Antigravity",
        )
        .await;
    let after_copy = fixture
        .query(json!({
            "kind": "catalog",
            "source": { "id": source_id, "revision": revision },
            "query": {
                "text": "",
                "cwd": null,
                "includeArchived": false,
                "cursor": null
            }
        }))
        .await;
    assert_eq!(
        entry_by_id(&after_copy, conv_id)["importedSessionId"],
        session_id
    );

    fixture.shutdown().await;
}

#[tokio::test]
async fn preview_surfaces_safe_detail_for_invalid_source() {
    let fixture = ImportFixture::open().await;
    let codex_dir = fixture.source_root.join(".codex-invalid");
    let session_dir = codex_dir.join("sessions/2026/08");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let session_id = "bad-codex-session";
    let rollout_path = session_dir.join(format!("rollout-2026-08-19-{session_id}.jsonl"));
    let sensitive_payload_type = "/Users/secret/private/notes.txt";
    let body = format!(
        "{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":session_id,"cwd":"/work/repo"}}),
        json!({"type":"response_item","payload":{"type":sensitive_payload_type}}),
    );
    std::fs::write(&rollout_path, body).expect("write rollout");

    let saved = fixture
        .mutate(
            "import",
            json!({
                "kind": "save_source",
                "revision": 0,
                "id": null,
                "name": "Codex invalid",
                "location": { "kind": "codex", "path": codex_dir.to_string_lossy() }
            }),
        )
        .await;
    assert_eq!(saved["kind"], "sources");
    let revision = saved["revision"].as_u64().unwrap();
    let source_id = saved["sources"][0]["id"].as_str().unwrap().to_owned();

    let preview = fixture
        .query(json!({
            "kind": "preview",
            "source": { "id": source_id, "revision": revision },
            "entry": {
                "sessionId": session_id,
                "path": format!("sessions/2026/08/rollout-2026-08-19-{session_id}.jsonl")
            },
            "digest": null,
            "after": 0
        }))
        .await;
    assert_eq!(preview["kind"], "invalid");
    let detail = preview["detail"].as_str().expect("safe diagnostic detail");
    assert_eq!(detail, "Unsupported source record or content block");
    assert!(
        !detail.contains(sensitive_payload_type),
        "detail must not echo untrusted JSON values: {detail}"
    );
    assert!(
        !detail.contains(&codex_dir.to_string_lossy().to_string()),
        "detail must not leak host paths: {detail}"
    );

    fixture.shutdown().await;
}

struct AdoptedImport(String);
impl maka_event_log::connection::Query for AdoptedImport {
    type Output = (
        maka_agent_facts::durable::RunOwner,
        maka_agent_state::session_history::snapshot::ImportedCaptureRequest,
    );
    fn execute(self, c: &rusqlite::Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        let (owner,request):(String,String) = c.query_row(
            "SELECT s.owner, s.request_json FROM agent_history_snapshots s JOIN agent_history_snapshot_adoptions a ON a.snapshot=s.snapshot WHERE s.session=?1",
            [self.0], |row| Ok((row.get(0)?,row.get(1)?)))?;
        Ok((
            serde_json::from_str(&owner)?,
            serde_json::from_str(&request)?,
        ))
    }
}

struct SharedImportSources;
impl maka_event_log::connection::Query for SharedImportSources {
    type Output = Value;

    fn execute(self, c: &rusqlite::Connection) -> Result<Value, maka_event_log::StoreError> {
        let sources: String = c.query_row(
            "SELECT value_json FROM plugin_data WHERE package_id = ?1 AND key GLOB '*import_sources'",
            [crate::IMPLEMENTATION],
            |row| row.get(0),
        )?;
        Ok(serde_json::from_str(&sources)?)
    }
}

#[tokio::test]
async fn harness_registration_keeps_existing_sources_readable_by_older_hosts() {
    let fixture = ImportFixture::open().await;
    let (_, revision) = fixture.register_codex_source().await;
    let original = fixture.query(json!({"kind":"sources"})).await;
    let root = fixture.source_root.join(".dsh");
    std::fs::create_dir_all(&root).unwrap();
    let save = json!({
        "kind": "save_source", "revision": revision, "id": null, "name": "DeepSeek Harness",
        "location": {"kind": "deepseek_harness", "path": root.to_string_lossy()}
    });
    let added = fixture.mutate("import", save.clone()).await;
    assert_eq!(added["sources"].as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.data.query(SharedImportSources).await.unwrap(),
        original["sources"]
    );
    assert_eq!(fixture.query(json!({"kind":"sources"})).await, added);
    assert_eq!(fixture.mutate("import", save).await["kind"], "changed");
    let removed = fixture
        .mutate(
            "import",
            json!({
                "kind":"remove_source", "revision":added["revision"], "id":added["sources"][1]["id"]
            }),
        )
        .await;
    assert_eq!(removed["sources"], original["sources"]);
    assert_eq!(fixture.query(json!({"kind":"sources"})).await, removed);
    fixture.shutdown().await;
}

#[tokio::test]
async fn deepseek_harness_previews_and_copies_the_visible_conversation() {
    let fixture = ImportFixture::open().await;
    let root = fixture.source_root.join(".dsh");
    let session = root.join("sessions/project/example");
    std::fs::create_dir_all(&session).unwrap();
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let files = root.join("attachments/v1/file-objects/ba");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join(digest), b"abc").unwrap();
    let mut content = vec![json!({"type":"text","text":"Read file"})];
    content.extend((1..=32).map(|i| {
        json!({"type":"file","attachment":{
            "attachmentId":format!("sha256:{digest}"),"name":format!("input{i}.txt"),"bytes":3
        }})
    }));
    let log = [
        json!({"type": "session", "version": 4, "id": "example", "cwd": "/repo", "delegationDepth": 0}),
        json!({"type": "turn/start", "data": {"turn": 1}}),
        json!({"type": "user/message", "data": {
            "source": {"kind": "skill-catalog"},
            "content": [{"type": "text", "text": "hidden"}]
        }}),
        json!({"type": "user/message", "data": {
            "source": {"kind": "user"},
            "content": content
        }}),
        json!({"type": "assistant/message", "data": {"message": {
            "content": [
                {"type":"text","text":"Checking"},
                {"type": "tool-call", "name": "Read", "id": "c", "arguments": "{}"},
                {"type": "tool-call", "name": "List", "id": "d", "arguments": "{}"}
            ]
        }}}),
        json!({"type": "tool/result", "data": {"message": {
            "toolCallId": "c", "content": [{"type": "text", "text": "abc"}]
        }}}),
        json!({"type":"tool/result","data":{"message":{"toolCallId":"d","content":[{"type":"text","text":"files"}]}}}),
        json!({"type":"tool/result","surfaceOp":{"op":"replace","startSeq":4,"endSeq":4},"data":{"message":{"toolCallId":"c","content":[{"type":"text","text":"pruned"}]}}}),
        json!({"type": "assistant/message", "data": {"message": {
            "content": [{"type": "text", "text": "Done."}]
        }}}),
        json!({"type":"turn/end","data":{"turn":1}}),
        json!({"type":"turn/start","data":{"turn":2}}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"Check again"}]}}),
        json!({"type":"assistant/message","data":{"message":{"content":[{"type":"tool-call","name":"Read","id":"c","arguments":"{}"}]}}}),
        json!({"type":"tool/call","data":{"callId":"c"}}),
    ]
    .into_iter()
    .map(|v| format!("{v}\n"))
    .collect::<String>();
    std::fs::write(session.join("session.v4.jsonl"), log).unwrap();
    let saved = fixture
        .mutate(
            "import",
            json!({
                "kind": "save_source", "revision": 0, "id": null, "name": "DeepSeek Harness",
                "location": {"kind": "deepseek_harness", "path": root.to_string_lossy()}
            }),
        )
        .await;
    assert_eq!(saved["kind"], "sources");
    let revision = saved["revision"].as_u64().unwrap();
    let id = saved["sources"][0]["id"].as_str().unwrap();
    let source = json!({"id": id, "revision": revision});
    let query = json!({
        "kind": "catalog", "source": source,
        "query": {"text": "", "cwd": null, "includeArchived": false, "cursor": null}
    });
    let catalog = fixture.query(query.clone()).await;
    let entry = entry_by_id(&catalog, "example");
    assert_eq!(entry["title"], "Read file");
    let storage = root.join("storages");
    std::fs::create_dir_all(&storage).unwrap();
    let registry = storage.join("workspace.json");
    std::fs::write(&registry, b"{").unwrap();
    let unknown = fixture.query(query.clone()).await;
    assert_eq!(unknown["archiveStatusUnknown"], true);
    assert_eq!(unknown["entries"], json!([]));
    let mut include_all = query.clone();
    include_all["query"]["includeArchived"] = json!(true);
    assert_eq!(
        entry_by_id(&fixture.query(include_all).await, "example")["title"],
        "Read file"
    );
    std::fs::write(registry, br#"{"global":{"archivedSessionIds":[]}}"#).unwrap();
    let path = entry["path"].as_str().unwrap();
    let request = json!({
        "kind": "preview", "source": source, "entry": {"sessionId": "example", "path": path},
        "digest": null, "after": 0
    });
    let preview = fixture.query(request.clone()).await;
    assert_ne!(preview["preview"]["attachmentsUnavailable"], true);
    let items = preview["preview"]["items"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|v| v["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "user",
            "assistant",
            "tool_call",
            "tool_call",
            "tool_result",
            "tool_result",
            "assistant",
            "user"
        ]
    );
    assert!(
        items[0]["text"]
            .as_str()
            .unwrap()
            .contains("input32.txt; application/octet-stream")
    );
    assert_eq!(items[6]["text"], "Done.");
    let mut next = request.clone();
    next["after"] = preview["preview"]["next"].clone();
    next["digest"] = preview["preview"]["selection"]["digest"].clone();
    std::fs::write(files.join(digest), b"xyz").unwrap();
    let tail = fixture.query(next).await;
    assert_ne!(tail["preview"]["attachmentsUnavailable"], true);
    let tail_items = &tail["preview"]["items"];
    assert_eq!(tail_items[0]["kind"], "tool_call");
    assert_eq!(tail_items[1]["kind"], "tool_result");
    assert!(
        tail_items[1]["text"]
            .as_str()
            .unwrap()
            .contains("TOOL_OUTCOME_UNKNOWN")
    );
    let copy = json!({
        "kind":"copy","selection":preview["preview"]["selection"],
        "path":fixture.workspace_dir.to_string_lossy(),"title":"Changed DSH"
    });
    assert_eq!(
        fixture.mutate("import", copy.clone()).await["kind"],
        "changed"
    );
    let corrupt = fixture.query(request.clone()).await;
    assert_eq!(corrupt["preview"]["attachmentsUnavailable"], true);
    assert_eq!(corrupt["preview"]["items"], preview["preview"]["items"]);
    std::fs::remove_file(files.join(digest)).unwrap();
    assert_eq!(fixture.mutate("import", copy).await["kind"], "changed");
    let missing = fixture.query(request.clone()).await;
    assert_eq!(missing["preview"]["attachmentsUnavailable"], true);
    assert_eq!(missing["preview"]["items"], preview["preview"]["items"]);
    assert!(
        entry_by_id(&fixture.query(query.clone()).await, "example")["importedSessionId"].is_null()
    );
    std::fs::write(files.join(digest), b"abc").unwrap();
    assert_eq!(fixture.query(request).await, preview);
    let (copied, _) = fixture
        .copy_entry(id, revision, "example", path, "Imported DSH")
        .await;
    assert_eq!(
        entry_by_id(&fixture.query(query).await, "example")["importedSessionId"],
        copied
    );
    let (owner, request) = fixture
        .data
        .query(AdoptedImport(copied.clone()))
        .await
        .unwrap();
    let (_, snapshot) = fixture
        .state
        .session_history(owner, copied)
        .captured_imported(request.id, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let model = snapshot.model_messages(None, 20).await.unwrap();
    assert_eq!(model.items.len(), 8);
    assert_eq!(model.items[0].1.media.len(), 32);
    assert_eq!(model.items[1].1.parts.len(), 3);
    assert_eq!(
        model.items.iter().map(|(_, m)| m.role).collect::<Vec<_>>(),
        {
            use maka_agent_facts::history_snapshot::HistoricalRole::*;
            [
                User, Assistant, Tool, Tool, Assistant, User, Assistant, Tool,
            ]
        }
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn claude_code_files_that_a_tool_returned_are_copied() {
    use crate::owner::driver_model::tests::{query, setup_connection, wait_run};
    use maka_agent_facts::{history_snapshot::ImportedPart, tool_output::ProjectionPart};
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest, TurnPlan,
    };
    let image_id = Arc::new(std::sync::OnceLock::<String>::new());
    let wanted = image_id.clone();
    let mock = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _| {
            if req.tools.iter().any(|tool| tool.name == "exec")
                && !req.raw_body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["tool_call_id"] == "emit-imported-image")
            {
                let code = format!(
                    "image(await tools.Read({{path:'maka://runtime/attachments/{}'}}));",
                    wanted.get().unwrap()
                );
                return TurnPlan::new()
                    .push_tool_call(
                        "emit-imported-image",
                        "exec",
                        json!({"code":code,"yield_time_ms":15000,"max_output_tokens":1000}),
                    )
                    .finish(FinishReason::ToolCalls);
            }
            TurnPlan::text("continued")
        })
        .start()
        .await
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let connection = setup_connection(temp.path(), &mock.base_url(), 128000, true).await;
    let root = RootOwner::open(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("ownership"),
            control: temp.path().join("control"),
        },
    )
    .unwrap();
    let fixture = ImportFixture::start(temp, root).await;
    let source = fixture.source_root.join(".claude");
    std::fs::create_dir_all(source.join("projects/demo")).unwrap();
    use base64::{Engine, engine::general_purpose::STANDARD};
    use maka_agent_facts::read::ReadInput;
    use maka_agent_state::artifacts::{CopyArtifact, SessionScope};
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC").unwrap();
    let wav = STANDARD
        .decode("UklGRjQAAABXQVZFZm10IBAAAAABAAEAQB8AAEAfAAABAAgAZGF0YRAAAACAgYB/gIGAf4CBgH+AgYB/")
        .unwrap();
    let pdf = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1 1] /Resources << >> >>\nendobj\nxref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n0000000115 00000 n \ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n199\n%%EOF\n";
    let file = |kind: &str, mime: &str, bytes: &[u8]| json!({"type": kind, "source": {"type": "base64", "media_type": mime, "data": STANDARD.encode(bytes)}});
    let mut parent = Value::Null;
    let mut chat = String::new();
    for (id, role, content) in [
        ("ask", "user", json!([{"type": "text", "text": "Read it"}])),
        (
            "call",
            "assistant",
            json!([{"type": "tool_use", "id": "read", "name": "Read", "input": {}}]),
        ),
        (
            "result",
            "user",
            json!([{"type": "tool_result", "tool_use_id": "read", "content": [
                file("document", "application/pdf", pdf),
                file("image", "image/svg+xml", b"bytes"),
                file("image", "image/PNG", &png),
                file("audio", "audio/wav", &wav),
                file("file", "text/plain", format!("{}second", "x".repeat(8000)).as_bytes()),
                file("file", "video/mp4", b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom"),
            ]}]),
        ),
        ("later", "user", json!([file("image", "image/png", &png)])),
    ] {
        let row = json!({
            "type": role, "uuid": id, "parentUuid": parent, "sessionId": "files", "cwd": "/work",
            "timestamp": "2026-12-27T00:00:00.000Z",
            "message": {"id": id, "role": role, "content": content},
        });
        parent = json!(id);
        chat.push_str(&format!("{row}\n"));
    }
    std::fs::write(source.join("projects/demo/files.jsonl"), chat).unwrap();
    let saved = fixture
        .mutate(
            "import",
            json!({
                "kind": "save_source",
                "revision": 0,
                "id": null,
                "name": "Claude Code",
                "location": { "kind": "claude_code", "path": source.to_string_lossy() }
            }),
        )
        .await;
    let (copied, revision) = fixture
        .copy_entry(
            saved["sources"][0]["id"].as_str().unwrap(),
            saved["revision"].as_u64().unwrap(),
            "files",
            "projects/demo/files.jsonl",
            "Files",
        )
        .await;

    let (owner, request) = fixture
        .data
        .query(AdoptedImport(copied.clone()))
        .await
        .unwrap();
    let (_, snapshot) = fixture
        .state
        .session_history(owner.clone(), copied.clone())
        .captured_imported(request.id, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let model = snapshot.model_messages(None, 20).await.unwrap();
    let (ordinal, message) = &model.items[2];
    let late_id = model.items[3].1.media[0].clone();
    let part: ImportedPart = snapshot
        .with_imported_content(*ordinal, &message.parts[0], |reader| {
            Ok(serde_json::from_reader(reader))
        })
        .await
        .unwrap()
        .unwrap();
    let ImportedPart::ToolReturn { result, .. } = part else {
        panic!("not a tool result: {part:?}");
    };
    assert_eq!(result.artifacts.len(), 6);
    result.body.projection.validate(&copied).unwrap();
    let maka_agent_facts::tool_output::DurableToolProjection::Content { parts } =
        result.body.projection
    else {
        panic!("no content");
    };
    let shown: Vec<String> = parts
        .into_iter()
        .map(|part| match part {
            ProjectionPart::Text { text } => text
                .split_once(" Reference: maka://runtime/attachments/")
                .expect("a reference")
                .0
                .to_owned(),
            other => other.media().unwrap().1.to_owned(),
        })
        .collect();
    assert_eq!(
        shown,
        [
            "The tool returned a file (application/pdf, 342 bytes).",
            "The tool returned a file (image/svg+xml, 5 bytes).",
            "image/png",
            "audio/wav",
            "The tool returned a file (text/plain, 8006 bytes).",
            "video/mp4",
        ]
    );
    let store = fixture.state.artifacts();
    let scope = |session: &str| SessionScope {
        owner: owner.clone(),
        session: session.into(),
    };
    let history = fixture.state.session_history(owner.clone(), copied.clone());
    let tree = maka_agent_state::session_history::source_tree::SourceTree::live(
        &history,
        &history.capture().await.unwrap(),
    )
    .await
    .unwrap();
    let position = maka_agent_facts::history::HistoryRowAddress::Imported {
        path: tree.sources().next().unwrap().0.to_vec(),
        snapshot: snapshot.id(),
        message_ordinal: *ordinal,
        part_ordinal: 0,
    };
    let fork = async |session: &str, revision: u64, position: Value| {
        let reply = fixture.mutate("fork", json!({
            "sessionId":session, "expectedRevision": revision, "position": position, "title":"Branch", "labels":[],
        })).await;
        assert_eq!(reply["kind"], "forked", "{reply}");
        reply["session"]["id"].as_str().unwrap().to_owned()
    };
    let empty = fork(&copied, revision, json!({"kind":"start"})).await;
    let branch = fork(
        &copied,
        revision,
        json!({"kind":"through_source_turn", "position":position}),
    )
    .await;
    image_id
        .set(result.artifacts[2].artifact.id.clone())
        .unwrap();
    let sent = fixture
        .mutate(
            "send",
            json!({"sessionId":branch,"message":"Show the imported image",
        "backend":{"kind":"model","connectionId":connection,"modelId":"fixture-default"}}),
        )
        .await;
    let message_id = sent["messageId"].as_str().expect("queued continuation");
    wait_run(&fixture.services, &branch, message_id).await;
    let work = query(
        &fixture.services,
        "work",
        json!({"sessionId":branch, "target":{"kind":"message","messageId":message_id}}),
    )
    .await;
    let run = serde_json::from_value(work["execution"]["runId"].clone()).unwrap();
    let facts = fixture.state.history(run, 0, 128).await.unwrap();
    let (cell_revision, observation) = facts
        .iter()
        .find_map(|fact| match &fact.fact {
            maka_agent_facts::durable::Fact::Cell {
                event: maka_agent_facts::cells::CellEvent::Completed { result, .. },
            } => Some((fact.revision, result)),
            _ => None,
        })
        .expect("completed image cell");
    let live = fixture.state.session_history(owner.clone(), branch.clone());
    let observed: Value = live
        .with_content(&live.capture().await.unwrap(), run, observation, |reader| {
            Ok(serde_json::from_reader(reader)?)
        })
        .await
        .unwrap();
    assert_eq!(
        observed["content"][0]["image"]["ref"]["relativePath"], result.artifacts[2].artifact.id,
        "{observed}"
    );
    let binding = store
        .chunk(
            maka_agent_state::artifacts::ArtifactScope {
                owner: owner.clone(),
                session: branch.clone(),
                run,
                through: cell_revision,
            },
            result.artifacts[2].artifact.id.clone(),
            0,
            1024,
        )
        .await
        .unwrap()
        .expect("Cell image binding");
    assert_eq!(binding.bytes, png);
    let observed = query(&fixture.services, "observe", json!({"sessionId":branch})).await;
    let nested = fork(
        &branch,
        observed["session"]["revision"].as_u64().unwrap(),
        json!({"kind":"end"}),
    )
    .await;
    let id = |i: usize| result.artifacts[i].artifact.id.clone();
    assert!(
        store
            .resolve(scope(&copied), late_id.clone())
            .await
            .unwrap()
            .is_some()
    );
    for session in [&branch, &nested] {
        assert!(
            store
                .reference_descriptor(scope(session), late_id.clone())
                .await
                .unwrap()
                .is_none()
        );
    }
    for session in [&copied, &branch, &nested] {
        for (index, bytes) in [
            (0, pdf.as_slice()),
            (2, png.as_slice()),
            (3, wav.as_slice()),
        ] {
            let record = store
                .resolve(scope(session), id(index)[..16].into())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(record.id, id(index));
            assert_eq!(&record.session_id, session);
            let chunk = store
                .reference_chunk(scope(session), record.id, 1, 1024)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(chunk.bytes, &bytes[1..]);
        }
    }
    assert!(store.resolve(scope(&empty), id(2)).await.unwrap().is_none());
    assert!(
        store
            .reference_copy_source(scope(&empty), id(2))
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.get(scope(&nested), id(2)).await.unwrap().is_none());
    let removed = fixture
        .mutate(
            "changeSession",
            json!({
                "sessionId":copied, "expectedRevision":revision, "action":"remove"
            }),
        )
        .await;
    assert_eq!(removed["kind"], "removed");
    let (descriptor, bytes) = store
        .with_reference_published_content(scope(&nested), id(0), |record, reader| {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            (record.artifact.clone(), bytes)
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(descriptor.session_id, nested);
    assert_eq!(bytes, pdf);
    let source = store
        .reference_copy_source(scope(&nested), id(2))
        .await
        .unwrap()
        .unwrap();
    let copy = store
        .copy(CopyArtifact::new(source, scope(&empty), "send".into(), 1))
        .await
        .unwrap();
    assert_eq!(
        store
            .chunk(scope(&empty), copy.artifact.id, 0, 1024)
            .await
            .unwrap()
            .unwrap()
            .bytes,
        png
    );
    let read = async |index: usize, input: ReadInput, direct| {
        maka_files_native::resource::read_attachment(
            fixture.data.clone(),
            owner.clone(),
            nested.clone(),
            id(index),
            input.resolve().unwrap(),
            direct,
            &CancellationToken::new(),
        )
        .await
    };
    let input = |i| ReadInput {
        path: format!("maka://runtime/attachments/{}", id(i)),
        offset: None,
        limit: None,
    };
    assert!(
        matches!(read(0,input(0),true).await, Err(error) if error.to_string().contains("PDF attachments cannot be decoded"))
    );
    assert!(
        matches!(read(2,input(2),true).await.unwrap(),maka_files_native::Output::MediaRef{reference,..} if reference.resource_ref() == Some(input(2).path))
    );
    assert!(
        matches!(read(3,input(3),false).await.unwrap(),maka_files_native::Output::Audio{bytes,..} if bytes == wav)
    );
    assert!(
        matches!(read(5, input(5), false).await, Err(error) if error.to_string().contains("Cross-session video attachments cannot be read"))
    );
    let page = input(4);
    let maka_files_native::Output::Json(first) = read(4, page, false).await.unwrap() else {
        panic!("expected text")
    };
    let next = serde_json::from_value(first["next"].clone()).unwrap();
    let maka_files_native::Output::Json(second) = read(4, next, false).await.unwrap() else {
        panic!("expected continuation")
    };
    assert!(second["content"].as_str().unwrap().contains("second"));
    fixture.shutdown().await;
}
