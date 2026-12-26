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
    data: maka_event_log::root_store::DataWriter,
    source_root: PathBuf,
    workspace_dir: PathBuf,
    _temp: tempfile::TempDir,
}

impl ImportFixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let source_root = temp.path().join("sources");
        let codex_dir = source_root.join(".codex");
        let workspace_dir = temp.path().join("workspace");
        std::fs::create_dir_all(codex_dir.join("sessions/2026/12")).expect("codex dir");
        std::fs::create_dir_all(&workspace_dir).expect("workspace dir");

        let root = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create root"),
        );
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
        crate::provide(
            &mut native,
            Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            )),
            state,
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
                imports: BTreeMap::new(),
                exports: BTreeMap::from([(
                    crate::EXPORT.into(),
                    Export {
                        contract: crate::contract(),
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
                        "agent": {
                            "key": AGENT_KEY,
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
                                    "tools": []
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
                vec![agent_pkg, gateway_pkg],
            )
            .await
            .expect("commit application");

        let configuration = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [GATEWAY_KEY],
                    "import": "agent",
                    "grant": {
                        "methods": ["imports", "import", "importDirectories", "changeSession"],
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
