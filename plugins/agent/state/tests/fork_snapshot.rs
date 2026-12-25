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

use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    artifact::ToolReturn,
    cells::{
        CELL_NOTIFICATION_SCHEMA_VERSION, CellChild, CellEvent, CellInterruption, CellNotification,
        CellNotificationBody, CellOwner, CellReturnedResult, StoredCellReturn,
    },
    composition::{CompositionSurface, RequestComposition},
    configuration::policy::StorageLifecyclePolicy,
    context::{ModelPurpose, PreparedContextBreakdown},
    durable::{
        AcceptedResult, AgentStepLink, BackendSpec, BlockerId, BlockerKind, Budget, ContentRef,
        ExecutionIdentity, ExternalTaskId, Fact, FactId, ModelAttemptId, RequestSpec, RunId,
        RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, StepId, StopRequester, Terminal,
        ToolDecision, ToolDisplay, ToolKey, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    external_effects::{
        ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey,
        StoredExternalEffectDescriptor,
    },
    history_snapshot::SnapshotId,
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
    model::{ModelPart, ModelToolCall, ModelUsage, TextKind, ToolInput},
    session::{BranchOrigin, ForkPosition, Lineage},
    tool_call::{ToolOrigin, ToolSettlement},
    tool_output::{
        AcceptedToolResult, DurableToolProjection, ReturnedToolResult, StoredToolResult, ToolOutput,
    },
    tools::ToolSemantics,
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, SessionObligation,
    SessionQuiescence, Store,
    cold_archive::{apply_storage_lifecycle, is_archived_sync},
    session_catalog::{
        ControlCommand, ControlEdit, Filter, Position, SessionCatalog, SideQuestions,
    },
    session_history::{
        SessionHistory,
        navigation::SourceFind,
        snapshot::{CaptureRequest, ContinuationCapture, ForkSnapshotSource, Snapshot},
        source_tree::SourceTree,
    },
};
use maka_event_log::{
    RootStore, StoreError,
    connection::Query,
    root::{RootNamespaces, RootOwner},
    root_store::SessionRevisionGuard,
    sessions::{CatalogFilter, CatalogScope},
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::operation::OperationCleanup;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MS_PER_DAY: u64 = 86_400_000;

struct Fixture {
    _temp: tempfile::TempDir,
    root: Arc<RootStore>,
    store: Store,
    owner: RunOwner,
    empty: ContentBlob,
}

impl Fixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root_owner = RootOwner::create(
            &base.join("root"),
            &RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            },
        )
        .unwrap();
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        Self {
            _temp: temp,
            root,
            store,
            owner,
            empty: ContentBlob::json(&json!({})).unwrap(),
        }
    }

    async fn create_session(&self, id: &str, title: &str, at_ms: u64) -> u64 {
        let cfg = json!({
            "title": title,
            "labels": [],
            "pinned": false
        });
        self.root
            .create_session(id, &format!("fp-{id}"), &cfg, at_ms)
            .await
            .unwrap();
        1
    }

    async fn revision_guard(&self, session: &str, revision: u64) -> SessionRevisionGuard {
        let writer = self.root.data_writer().unwrap();
        self.root
            .session(session)
            .await
            .unwrap()
            .revision_guard(&writer, revision)
            .unwrap()
    }

    fn history(&self, session: &str) -> SessionHistory {
        SessionHistory::new(
            self.root.data_writer().unwrap(),
            self.owner.clone(),
            session.into(),
        )
    }

    fn catalog(&self) -> SessionCatalog {
        SessionCatalog::new(
            self.root.data_writer().unwrap(),
            self.owner.clone(),
            "s_".into(),
        )
        .unwrap()
    }

    fn run_spec(&self, session: &str, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference().clone();
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: self.owner.clone(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: format!("m-{}", Uuid::new_v4()),
            },
            workspace: "/tmp".into(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: test_binding(),
                descriptor: blob.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: blob.clone(),
            tool_selection: blob,
            input,
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    fn adopt_spec(
        &self,
        target_session: &str,
        source_run: RunId,
        snapshot: &Snapshot,
    ) -> (RunSpec, Vec<ContentBlob>) {
        let input = ContentBlob::json(&RunInput::HistorySource {
            source: snapshot.reference().clone(),
            resume_discovery: false,
        })
        .unwrap();
        let mut spec = self.run_spec(target_session, input.reference().clone());
        spec.origin = RunOrigin::Forked {
            source_run,
            source: snapshot.reference().clone(),
        };
        spec.trigger = Trigger::HistorySource;
        spec.backend = BackendSpec::Historical {};
        spec.budget.retries = 0;
        (spec, vec![self.empty.clone(), input])
    }

    async fn admit_message(
        &self,
        session: &str,
        prompt: &str,
        at_ms: u64,
    ) -> (RunId, Head, DriverClaim) {
        self.admit_message_with_mcp(session, prompt, None, at_ms)
            .await
    }

    async fn admit_message_with_mcp(
        &self,
        session: &str,
        prompt: &str,
        mcp_revision: Option<String>,
        at_ms: u64,
    ) -> (RunId, Head, DriverClaim) {
        let input_text = MessageInput::from(prompt.to_string());
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let mut spec = self.run_spec(session, input.reference().clone());
        spec.mcp_revision = mcp_revision;
        let run = RunId::new();
        let head = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(at_ms as i64),
                vec![input, self.empty.clone()],
            ))
            .await
            .unwrap()
            .head;
        let claim = self.store.claim(run).await.unwrap();
        (run, head, claim)
    }

    async fn append_completed_turn(
        &self,
        session: &str,
        prompt: &str,
        reply: &str,
        at_ms: u64,
    ) -> RunId {
        let (run, head, claim) = self.admit_message(session, prompt, at_ms).await;
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: None,
            tools: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
        let step = StepId::new();
        let provenance = ContentBlob::json(&json!({
            "estimatedInputTokens": 120,
            "breakdown": PreparedContextBreakdown::default(),
        }))
        .unwrap();
        let req = ContentBlob::json(&step_spec(
            step,
            surface.reference().clone(),
            provenance.reference().clone(),
            self.empty.reference().clone(),
        ))
        .unwrap();
        let attempt = ModelAttemptId::new();
        self.store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step,
                            request: req.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis((at_ms + 10) as i64),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared { attempt, step },
                        UnixMillis((at_ms + 20) as i64),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt,
                            upstream: json!({}),
                        },
                        UnixMillis((at_ms + 30) as i64),
                    ),
                    Change::new(
                        Fact::ModelFirstTokenObserved { attempt },
                        UnixMillis((at_ms + 40) as i64),
                    ),
                    Change::new(
                        Fact::ModelObserved {
                            attempt,
                            index: 0,
                            continuation: None,
                            part: ModelPart::Text {
                                text_kind: TextKind::Text,
                                text: reply.into(),
                                provider_options: None,
                            },
                        },
                        UnixMillis((at_ms + 50) as i64),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage {
                                input_tokens: Some(120),
                                output_tokens: Some(45),
                                ..Default::default()
                            },
                            protocol: json!({}),
                        },
                        UnixMillis((at_ms + 60) as i64),
                    ),
                    Change::new(
                        Fact::ModelCleanupObserved {
                            attempt,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis((at_ms + 65) as i64),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis((at_ms + 70) as i64),
                    ),
                ],
                vec![surface, provenance, req],
            )
            .await
            .unwrap();
        run
    }

    async fn adopt_fork(
        &self,
        source_session: &str,
        source_rev: u64,
        target_session: &str,
        captured: &maka_agent_state::session_history::snapshot::ForkSnapshot,
        at_ms: u64,
    ) {
        let ForkSnapshotSource::Canonical { run: source_run } = captured.source() else {
            panic!(
                "expected canonical fork source, got {:?}",
                captured.source()
            );
        };
        let source_history = self.history(source_session);
        let target_history = self.history(target_session);
        let (spec, contents) = self.adopt_spec(target_session, source_run, captured.snapshot());
        let adoption = captured
            .snapshot()
            .adopt(
                &target_history,
                Uuid::new_v4(),
                spec,
                UnixMillis(at_ms as i64),
                contents,
            )
            .unwrap();
        let guard = self.revision_guard(source_session, source_rev).await;
        let guarded = captured.guard(&source_history, guard, adoption).unwrap();
        self.root
            .data_writer()
            .unwrap()
            .write(guarded)
            .await
            .unwrap();
    }
}

fn test_binding() -> ModelBinding {
    ModelBinding {
        host_root_id: None,
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

fn step_spec(
    step: StepId,
    surface: ContentRef,
    provenance: ContentRef,
    blob: ContentRef,
) -> RequestSpec {
    RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface,
            dynamic_context: Vec::new(),
            tool_catalog_digest: blob.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        source_capture: blob.clone(),
        source_digest: blob.digest.clone(),
        effective_source_digest: blob.digest.clone(),
        provenance,
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: blob.clone(),
        protocol: "maka.agent.native.model/v1".into(),
        protocol_version: 1,
        recovery_contract: blob.clone(),
        request_contents: vec![blob],
        accounting: ModelEvidence {
            binding: test_binding(),
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    }
}

struct IsArchived(String, String);
impl Query for IsArchived {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        is_archived_sync(c, &self.0, &self.1)
    }
}

struct NavIndexState(SnapshotId);
impl Query for NavIndexState {
    type Output = (Option<i64>, i64, Option<String>);
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let id = self.0.to_string();
        let version: Option<i64> = c
            .query_row(
                "SELECT version FROM agent_history_snapshot_nav_heads WHERE snapshot=?",
                [&id],
                |r| r.get(0),
            )
            .optional()?;
        let docs: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_history_snapshot_nav_documents WHERE snapshot=?",
            [&id],
            |r| r.get(0),
        )?;
        let catalog_summary: Option<String> = c
            .query_row(
                "SELECT summary_json FROM agent_history_snapshot_catalog WHERE snapshot=?",
                [&id],
                |r| r.get(0),
            )
            .optional()?;
        Ok((version, docs, catalog_summary))
    }
}

struct SeedPartialNavDocument(SnapshotId);
impl Statement for SeedPartialNavDocument {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let snapshot = self.0.to_string();
        let (kind, major, minor): (String, i64, i64) = c.query_row(
            "SELECT kind, major, minor FROM agent_history_snapshot_positions WHERE snapshot=? ORDER BY major, minor LIMIT 1",
            [&snapshot],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let doc_id: i64 = c.query_row(
            "INSERT INTO agent_history_snapshot_nav_documents(snapshot,kind,major,minor,turn,turn_ordinal,role,label,complete,origin_json)
             VALUES(?,?,?,?,'partial-turn',NULL,?,'',0,NULL) RETURNING id",
            rusqlite::params![snapshot, kind, major, minor, r#""assistant""#],
            |r| r.get(0),
        )?;
        c.execute(
            "INSERT INTO agent_history_snapshot_nav_fields(document,ordinal,field,internal,bytes)
             VALUES(?,0,?,0,64)",
            rusqlite::params![doc_id, r#""message""#],
        )?;
        let body = "defer_reply_marker_0 partial_cancelled_nav_ghost_8053";
        let chunk_id: i64 = c.query_row(
            "INSERT INTO agent_history_snapshot_nav_chunks(document,field_ordinal,ordinal,start,body)
             VALUES(?,0,0,0,?) RETURNING id",
            rusqlite::params![doc_id, body],
            |r| r.get(0),
        )?;
        c.execute(
            "INSERT INTO agent_history_snapshot_nav_terms(rowid,grams) VALUES(?,?)",
            rusqlite::params![chunk_id, body],
        )?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(_value: ()) {}
    fn isolated_rejection(_error: &StoreError) -> bool {
        false
    }
}

fn find_request(query: &str) -> SourceFind {
    SourceFind {
        after: None,
        query: query.into(),
        case_sensitive: false,
        whole_word: false,
        include_internal: false,
    }
}

fn root_filter() -> Filter {
    Filter {
        base: CatalogFilter {
            roots_only: true,
            archived_only: false,
            include_archived: false,
        },
        activity: maka_agent_state::session_catalog::ActivityFilter::All,
        room: None,
        side: SideQuestions::Hidden,
        exclude_incognito: false,
        grouped_only: false,
    }
}

#[tokio::test]
async fn cold_archived_session_end_fork_thaws_and_preserves_history() {
    let fx = Fixture::open().await;
    let source = "s_cold_end_source";
    let target = "s_cold_end_target";
    let t0 = 1_700_000_000_000u64;
    let source_rev = fx.create_session(source, "Cold Source", t0).await;
    let _target_rev = fx.create_session(target, "Cold Target", t0 + 1_000).await;

    let run = fx
        .append_completed_turn(
            source,
            "Explain quantum cold archive fork behavior",
            "Inherited answer cold_archive_end_fork_needle_8053",
            t0 + 100,
        )
        .await;

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(30),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: None,
    };
    let report = apply_storage_lifecycle(&data, policy, t0 + 40 * MS_PER_DAY, false, None)
        .await
        .unwrap();
    assert_eq!(report.frozen_sessions, 1);
    assert!(
        data.query(IsArchived(owner_json.clone(), source.into()))
            .await
            .unwrap(),
        "source session must be cold-archived before ForkPosition::End"
    );

    let source_history = fx.history(source);
    let guard = fx.revision_guard(source, source_rev).await;
    let stop = CancellationToken::new();
    let captured = source_history
        .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
        .await
        .unwrap();

    assert_eq!(
        captured.source(),
        ForkSnapshotSource::Canonical { run },
        "cold-archived non-empty session End fork must not be misclassified as Empty"
    );
    assert!(
        !data
            .query(IsArchived(owner_json, source.into()))
            .await
            .unwrap(),
        "CaptureFork must thaw cold-archived source session inside the capture transaction"
    );

    fx.adopt_fork(
        source,
        source_rev,
        target,
        &captured,
        t0 + 40 * MS_PER_DAY + 1,
    )
    .await;

    let target_history = fx.history(target);
    let target_cut = target_history.capture().await.unwrap();
    let tree = SourceTree::live(&target_history, &target_cut)
        .await
        .unwrap();
    let hits = tree
        .find_page(
            find_request("cold_archive_end_fork_needle_8053"),
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        hits.matches.len(),
        1,
        "target session forked from cold-archived source must inherit full searchable history"
    );
    let metrics = target_history
        .metrics(&target_cut, Some(&stop))
        .await
        .unwrap()
        .expect("target session must inherit source model metrics");
    assert_eq!(metrics.usage.input_tokens, Some(120));
    assert_eq!(metrics.usage.output_tokens, Some(45));
}

#[tokio::test]
async fn rebuilding_cells_preserves_only_certified_and_admitted_discoveries() {
    let fx = Fixture::open().await;
    let revision = fx.create_session("s_source", "source", 1).await;
    fx.create_session("s_target", "target", 2).await;
    for (at, names) in [(10, vec!["Write"]), (210, vec!["Edit", "Read"])] {
        let (run, head, claim) = fx.admit_message("s_source", "find tools", at).await;
        let (_, tool, mut changes, mut contents) = fx.prepare_tool(run, "files", "tool_search", at);
        let value = json!({"activated":names});
        let names = names
            .into_iter()
            .map(String::from)
            .collect::<std::collections::BTreeSet<_>>();
        let returned = ContentBlob::json(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: ReturnedToolResult {
                output: ToolOutput::Json(value.clone()),
                projection: DurableToolProjection::Json { value },
                is_error: false,
                loaded_tools: names.clone(),
                display_budget_chars: None,
            },
        })
        .unwrap();
        let accepted = ContentBlob::json(&AcceptedToolResult::Local {
            result: returned.reference().clone(),
        })
        .unwrap();
        let stamp = UnixMillis(at as i64 + 80);
        changes.push(Change::new(
            Fact::LocalToolReturned {
                tool: tool.clone(),
                settlement: ToolSettlement::Returned,
                result: returned.reference().clone(),
                is_error: false,
                cell_observation: None,
            },
            stamp,
        ));
        contents.push(returned);
        let commit = fx
            .store
            .append(&claim, head, changes, contents)
            .await
            .unwrap();
        let changes = vec![
            Change::new(
                Fact::ToolResultAccepted {
                    tool: tool.clone(),
                    result: accepted.reference().clone(),
                    outcome: AcceptedResult::Succeeded,
                },
                stamp,
            ),
            Change::new(Fact::ToolsLoaded { tool, names }, stamp),
            Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                stamp,
            ),
        ];
        fx.store
            .append(&claim, commit.head, changes, vec![accepted])
            .await
            .unwrap();
    }
    let history = fx.history("s_source");
    let cut = history.capture().await.unwrap();
    let ordinary = history
        .capture_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: cut.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let certified = history
        .capture_checkpoint_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut,
            },
            fx.revision_guard("s_source", revision).await,
            Some(ContinuationCapture::Eligible(
                fx.store
                    .quiescence_guard(fx.owner.clone(), "s_source".into())
                    .unwrap(),
            )),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        certified.manifest().await.unwrap().loaded_tools,
        ["Write", "Edit", "Read"]
    );
    let adopt = |snapshot: &Snapshot, operation, resume_discovery, tools: &[&str]| {
        let input = ContentBlob::json(&RunInput::HistorySource {
            source: snapshot.reference().clone(),
            resume_discovery,
        })
        .unwrap();
        let mut spec = fx.run_spec("s_target", input.reference().clone());
        spec.origin = RunOrigin::Imported {
            source: snapshot.reference().clone(),
        };
        spec.trigger = Trigger::HistorySource;
        spec.backend = BackendSpec::Historical {};
        spec.allowed_tools = Some(tools.iter().map(|name| (*name).to_owned()).collect());
        spec.budget.retries = 0;
        snapshot
            .adopt(
                &fx.history("s_target"),
                operation,
                spec,
                UnixMillis(500),
                vec![fx.empty.clone(), input],
            )
            .unwrap()
    };
    let data = fx.root.data_writer().unwrap();
    let cells = fx.store.cells();
    let tools = &["Read", "Shell", "Write"];
    assert!(matches!(
        data.write(adopt(&ordinary, Uuid::new_v4(), true, tools))
            .await,
        Err(StoreError::InvalidTransition(_))
    ));
    let copy = Uuid::new_v4();
    data.write(adopt(&certified, copy, false, tools))
        .await
        .unwrap();
    assert!(cells.loaded("s_target").await.unwrap().is_empty());
    let operation = Uuid::new_v4();
    data.write(adopt(&certified, operation, true, tools))
        .await
        .unwrap();
    assert_eq!(cells.loaded("s_target").await.unwrap(), ["Write", "Read"]);
    data.write(adopt(&certified, operation, true, tools))
        .await
        .unwrap();
    for changed in [
        adopt(&certified, copy, true, tools),
        adopt(&certified, operation, true, &["Read"]),
    ] {
        assert!(matches!(
            data.write(changed).await,
            Err(StoreError::EventConflict)
        ));
    }
    cells.rebuild_session("s_target").await.unwrap();
    assert_eq!(cells.loaded("s_target").await.unwrap(), ["Write", "Read"]);
}

#[tokio::test]
async fn live_fork_defers_navigation_index_until_search_and_handles_cancellation_cleanly() {
    let fx = Fixture::open().await;
    let source = "s_defer_source";
    let target = "s_defer_target";
    let t0 = 1_700_000_000_000u64;
    let source_rev = fx.create_session(source, "Defer Source", t0).await;
    let _target_rev = fx.create_session(target, "Defer Target", t0 + 1_000).await;

    let filler = "alpha_beta_gamma_delta_中文分词载荷_".repeat(1200);
    for i in 0..10u64 {
        fx.append_completed_turn(
            source,
            &format!("Turn {i} prompt defer_prompt_marker_{i}"),
            &format!("Turn {i} reply defer_reply_marker_{i} {filler}"),
            t0 + (i + 1) * 1_000,
        )
        .await;
    }

    let source_history = fx.history(source);
    let stop = CancellationToken::new();
    let live_cut = source_history.capture().await.unwrap();
    let full_snapshot = source_history
        .capture_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: live_cut.clone(),
            },
            stop.clone(),
        )
        .await
        .unwrap();

    let guard = fx.revision_guard(source, source_rev).await;
    let captured = source_history
        .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
        .await
        .unwrap();

    let data = fx.root.data_writer().unwrap();
    let (full_version, full_docs, full_catalog_raw) =
        data.query(NavIndexState(full_snapshot.id())).await.unwrap();
    let full_version = full_version.expect("full snapshot must publish full navigation version");
    assert!(full_docs > 0);
    let full_catalog_json: serde_json::Value =
        serde_json::from_str(&full_catalog_raw.expect("full catalog must exist")).unwrap();

    let (meta_version, docs_before, meta_catalog_raw) = data
        .query(NavIndexState(captured.snapshot().id()))
        .await
        .unwrap();
    let meta_version = meta_version.expect("live fork must publish metadata-only version");
    assert_ne!(
        meta_version, full_version,
        "live fork must stay on METADATA_ONLY_VERSION until navigation is requested"
    );
    assert_eq!(
        docs_before, 0,
        "live fork must not eagerly materialize navigation documents"
    );
    let meta_catalog_json: serde_json::Value =
        serde_json::from_str(&meta_catalog_raw.expect("live fork catalog must be ready")).unwrap();
    assert_eq!(
        meta_catalog_json["summary"], full_catalog_json["summary"],
        "metadata-only catalog summary must match full navigation build"
    );

    let ForkSnapshotSource::Canonical { run: latest_run } = captured.source() else {
        panic!("expected canonical source");
    };
    let catalog = fx.catalog();
    let target_history = fx.history(target);
    let (plan_spec, plan_contents) = fx.adopt_spec(target, latest_run, captured.snapshot());
    let adoption_for_plan = captured
        .snapshot()
        .adopt(
            &target_history,
            Uuid::new_v4(),
            plan_spec,
            UnixMillis((t0 + 20_000) as i64),
            plan_contents,
        )
        .unwrap();
    let _planned = catalog.planned_adoption(&adoption_for_plan).await.unwrap();

    fx.adopt_fork(source, source_rev, target, &captured, t0 + 20_000)
        .await;
    let target_cut = target_history.capture().await.unwrap();
    let metrics = target_history
        .metrics(&target_cut, Some(&stop))
        .await
        .unwrap()
        .expect("metrics_metadata must be immediately readable after live fork");
    assert_eq!(metrics.usage.input_tokens, Some(120));
    assert_eq!(metrics.usage.output_tokens, Some(45));
    let (version_after_meta_reads, docs_after_meta_reads, _) = data
        .query(NavIndexState(captured.snapshot().id()))
        .await
        .unwrap();
    assert_eq!(version_after_meta_reads, Some(meta_version));
    assert_eq!(
        docs_after_meta_reads, 0,
        "reading catalog/metrics must not trigger navigation indexing"
    );

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert!(
        captured
            .snapshot()
            .ensure_navigation(pre_cancelled)
            .await
            .is_err()
    );
    let (version_after_cancel, docs_after_cancel, _) = data
        .query(NavIndexState(captured.snapshot().id()))
        .await
        .unwrap();
    assert_eq!(
        version_after_cancel,
        Some(meta_version),
        "cancelling navigation rebuild must preserve METADATA_ONLY_VERSION"
    );
    assert_eq!(docs_after_cancel, 0);

    data.write(SeedPartialNavDocument(captured.snapshot().id()))
        .await
        .unwrap();
    let (version_with_partial, docs_with_partial, _) = data
        .query(NavIndexState(captured.snapshot().id()))
        .await
        .unwrap();
    assert_eq!(version_with_partial, Some(meta_version));
    assert_eq!(docs_with_partial, 1);
    let _planned_with_partial = catalog.planned_adoption(&adoption_for_plan).await.unwrap();
    let metrics_with_partial = target_history
        .metrics(&target_cut, Some(&stop))
        .await
        .unwrap()
        .expect("metrics must remain readable with incomplete navigation residue");
    assert_eq!(metrics_with_partial.usage.input_tokens, Some(120));

    let snap_tree = SourceTree::snapshot(captured.snapshot()).await.unwrap();
    let all_reply_hits = snap_tree
        .find_page(find_request("defer_reply_marker_"), stop.clone())
        .await
        .unwrap();
    assert_eq!(
        all_reply_hits.matches.len(),
        10,
        "cold upgrade must reset incomplete residue and match all 10 replies without duplicates"
    );
    let ghost_hits = snap_tree
        .find_page(
            find_request("partial_cancelled_nav_ghost_8053"),
            stop.clone(),
        )
        .await
        .unwrap();
    assert!(
        ghost_hits.matches.is_empty(),
        "Edit::Reset during cold upgrade must purge incomplete navigation chunks and FTS terms"
    );

    let upgraded_landmarks = snap_tree.landmarks(32, &[], stop.clone()).await.unwrap();
    let full_tree = SourceTree::snapshot(&full_snapshot).await.unwrap();
    let full_landmarks = full_tree.landmarks(32, &[], stop.clone()).await.unwrap();
    assert_eq!(upgraded_landmarks.len(), full_landmarks.len());
    assert!(!upgraded_landmarks.is_empty());

    let (upgraded_version, upgraded_docs, upgraded_catalog_raw) = data
        .query(NavIndexState(captured.snapshot().id()))
        .await
        .unwrap();
    assert_eq!(upgraded_version, Some(full_version));
    assert_eq!(upgraded_docs, full_docs);
    let upgraded_catalog_json: serde_json::Value =
        serde_json::from_str(&upgraded_catalog_raw.unwrap()).unwrap();
    assert_eq!(
        upgraded_catalog_json["summary"], full_catalog_json["summary"],
        "catalog summary after cold upgrade must match full build"
    );

    let listed = catalog
        .page(
            CatalogScope::Profile,
            None,
            Position::Start,
            root_filter(),
            50,
        )
        .await
        .unwrap();
    assert!(
        listed
            .sessions
            .iter()
            .any(|item| item.metadata.id == target),
        "adopted session must appear in SessionCatalog"
    );
}

impl Fixture {
    fn prepare_tool(
        &self,
        run: RunId,
        call: &str,
        name: &str,
        at_ms: u64,
    ) -> (AgentStepLink, ToolKey, Vec<Change>, Vec<ContentBlob>) {
        let (link, mut tools, changes, blobs) =
            self.prepare_calls(run, &[(call, name, false, true)], at_ms);
        (link, tools.remove(0), changes, blobs)
    }

    fn prepare_calls(
        &self,
        run: RunId,
        calls: &[(&str, &str, bool, bool)],
        at_ms: u64,
    ) -> (AgentStepLink, Vec<ToolKey>, Vec<Change>, Vec<ContentBlob>) {
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: None,
            tools: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
        let step = StepId::new();
        let req = ContentBlob::json(&step_spec(
            step,
            surface.reference().clone(),
            self.empty.reference().clone(),
            self.empty.reference().clone(),
        ))
        .unwrap();
        let attempt = ModelAttemptId::new();
        let mut facts = vec![
            Fact::StepPrepared {
                step,
                request: req.reference().clone(),
                adjudications: vec![],
            },
            Fact::ModelAttemptPrepared { attempt, step },
            Fact::ModelAttemptAdmitted {
                attempt,
                upstream: json!({}),
            },
        ];
        let keys: Vec<_> = calls
            .iter()
            .enumerate()
            .map(|(i, &(call, name, provider_executed, _))| {
                facts.push(Fact::ModelObserved {
                    attempt,
                    index: i as u64,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: call.into(),
                            name: name.into(),
                            input: ToolInput::Json(if name == "tool_search" {
                                json!({"query":call})
                            } else {
                                json!({"code":"1 + 1"})
                            }),
                            provider_options: None,
                            provider_executed,
                        },
                    },
                });
                ToolKey {
                    attempt,
                    call: call.to_string(),
                }
            })
            .collect();
        facts.extend([
            Fact::ModelClosed {
                attempt,
                outcome: Outcome::Success,
                diagnostic: None,
                usage: ModelUsage::default(),
                protocol: json!({}),
            },
            Fact::ModelCleanupObserved {
                attempt,
                cleanup: OperationCleanup::Confirmed,
            },
        ]);
        for (tool, &(_, _, _, admit)) in keys.iter().zip(calls) {
            if admit {
                facts.extend([
                    Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: ToolDecision::Approved {
                            input: self.empty.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: ToolDisplay::default(),
                            semantics: ToolSemantics::Parallel,
                        },
                    },
                    Fact::ToolAdmitted { tool: tool.clone() },
                ]);
            }
        }
        let changes = facts
            .into_iter()
            .enumerate()
            .map(|(i, fact)| Change::new(fact, UnixMillis((at_ms + 10 + (i as u64) * 5) as i64)))
            .collect();
        (
            AgentStepLink { run, step, attempt },
            keys,
            changes,
            vec![surface, req],
        )
    }

    async fn append_interrupted_cell_run(
        &self,
        session: &str,
        prompt: &str,
        call: &str,
        terminal: Terminal,
        settlement: Option<ToolSettlement>,
        queue_final_notice: bool,
        at_ms: u64,
    ) -> RunId {
        let (run, head, claim) = self.admit_message(session, prompt, at_ms).await;
        let (link, tool, mut changes, mut contents) = self.prepare_tool(run, call, "exec", at_ms);
        let owner = CellOwner::Agent {
            link,
            call: call.to_string(),
        };
        let cell = owner.cell_id().unwrap();
        let child_op = Uuid::new_v4();
        let evidence = ContentBlob::json(&json!({"status": "ok"})).unwrap();
        let mut children = std::collections::BTreeMap::new();
        children.insert(
            child_op,
            CellChild {
                name: "Read".into(),
                display: None,
                semantics: ToolSemantics::Parallel,
                input: evidence.reference().clone(),
                resources: Vec::new(),
                reference: None,
                reply: None,
                local_result: None,
                provider_result: None,
                approvals: std::collections::BTreeMap::new(),
                admitted: true,
                rejected: None,
            },
        );
        let report = ContentBlob::json(&CellInterruption {
            cell,
            diagnostic: format!("cell interrupted ({call})"),
            children,
            prior_output: None,
        })
        .unwrap();
        let tool_return = ContentBlob::json(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: Vec::new(),
            body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
                output: ToolOutput::Text(format!("result-{call}")),
                projection: DurableToolProjection::Text {
                    text: format!("result-{call}"),
                },
                is_error: false,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            })),
        })
        .unwrap();
        let tool_accepted = ContentBlob::json(&AcceptedToolResult::Local {
            result: tool_return.reference().clone(),
        })
        .unwrap();
        let child_return = ContentBlob::json(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: Vec::new(),
            body: StoredCellReturn::Inline(CellReturnedResult {
                output: ToolOutput::Text(format!("child-result-{call}")),
                projection: Some(DurableToolProjection::Text {
                    text: format!("child-result-{call}"),
                }),
                is_error: false,
            }),
        })
        .unwrap();

        changes.extend([
            Change {
                id: cell.started_fact_id(),
                at: UnixMillis((at_ms + 80) as i64),
                fact: Fact::Cell {
                    event: CellEvent::Started {
                        cell,
                        owner,
                        source: evidence.reference().clone(),
                    },
                },
            },
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildPrepared {
                        cell,
                        operation: child_op,
                        name: "Read".into(),
                        semantics: ToolSemantics::Parallel,
                        input: evidence.reference().clone(),
                        resources: Vec::new(),
                    },
                },
                UnixMillis((at_ms + 90) as i64),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildAdmitted {
                        cell,
                        operation: child_op,
                    },
                },
                UnixMillis((at_ms + 100) as i64),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::Interrupted {
                        cell,
                        report: report.reference().clone(),
                    },
                },
                UnixMillis((at_ms + 110) as i64),
            ),
        ]);
        contents.extend([
            evidence.clone(),
            report.clone(),
            tool_return.clone(),
            tool_accepted.clone(),
            child_return.clone(),
        ]);
        if let Some(settlement) = settlement {
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::LocalChildReturned {
                        cell,
                        operation: child_op,
                        result: child_return.reference().clone(),
                        is_error: false,
                        settlement,
                    },
                },
                UnixMillis((at_ms + 115) as i64),
            ));
        }
        if queue_final_notice {
            let final_notice = ContentBlob::json(&CellNotification {
                schema_version: CELL_NOTIFICATION_SCHEMA_VERSION,
                body: CellNotificationBody::Interrupted {
                    report: report.reference().clone(),
                },
            })
            .unwrap();
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::FinalNotificationQueued {
                        cell,
                        notification: FactId::new(),
                        content: final_notice.reference().clone(),
                    },
                },
                UnixMillis((at_ms + 118) as i64),
            ));
            contents.push(final_notice);
        }
        changes.push(Change::new(
            Fact::LocalToolReturned {
                tool: tool.clone(),
                settlement: ToolSettlement::Returned,
                result: tool_return.reference().clone(),
                is_error: false,
                cell_observation: None,
            },
            UnixMillis((at_ms + 120) as i64),
        ));
        changes.push(Change::new(
            Fact::ToolResultAccepted {
                tool,
                result: tool_accepted.reference().clone(),
                outcome: AcceptedResult::Succeeded,
            },
            UnixMillis((at_ms + 125) as i64),
        ));
        changes.push(Change::new(
            Fact::RunTerminated {
                terminal,
                diagnostic: Some(format!("interrupted ({call})")),
            },
            UnixMillis((at_ms + 130) as i64),
        ));

        self.store
            .append(&claim, head, changes, contents)
            .await
            .unwrap();
        run
    }
}

#[tokio::test]
async fn interrupted_cell_fork_allows_settled_cancelled_or_failed_runs_and_blocks_unsettled() {
    for terminal in [Terminal::Cancelled, Terminal::Failed] {
        let fx = Fixture::open().await;
        let suffix = match terminal {
            Terminal::Cancelled => "cancelled",
            Terminal::Failed => "failed",
            Terminal::Completed => unreachable!(),
        };
        let t0 = 1_700_000_000_000u64;
        let stop = CancellationToken::new();

        let settled_src = format!("s_cell_{suffix}_settled_src");
        let settled_dst = format!("s_cell_{suffix}_settled_dst");
        let settled_rev = fx.create_session(&settled_src, "Settled Source", t0).await;
        let _dst_rev = fx
            .create_session(&settled_dst, "Settled Target", t0 + 1_000)
            .await;
        let prompt = format!("Settled interrupted cell ({suffix})");
        let run = fx
            .append_interrupted_cell_run(
                &settled_src,
                &prompt,
                &format!("call-settled-{suffix}"),
                terminal.clone(),
                Some(ToolSettlement::Returned),
                true,
                t0 + 100,
            )
            .await;

        let settled_history = fx.history(&settled_src);
        let guard = fx.revision_guard(&settled_src, settled_rev).await;
        let captured = settled_history
            .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
            .await
            .unwrap();
        assert_eq!(captured.source(), ForkSnapshotSource::Canonical { run });

        fx.adopt_fork(&settled_src, settled_rev, &settled_dst, &captured, t0 + 500)
            .await;

        let target_history = fx.history(&settled_dst);
        let target_cut = target_history.capture().await.unwrap();
        let tree = SourceTree::live(&target_history, &target_cut)
            .await
            .unwrap();
        let hits = tree
            .find_page(find_request(&prompt), stop.clone())
            .await
            .unwrap();
        assert_eq!(
            hits.matches.len(),
            1,
            "target session forked from settled {suffix} run must inherit source history"
        );

        for (label, settlement) in [
            ("unreturned", None),
            ("unknown", Some(ToolSettlement::Unknown)),
        ] {
            let blocked_src = format!("s_cell_{suffix}_{label}_src");
            let blocked_rev = fx
                .create_session(&blocked_src, "Blocked Source", t0 + 2_000)
                .await;
            fx.append_interrupted_cell_run(
                &blocked_src,
                &format!("Unsettled cell ({suffix}, {label})"),
                &format!("call-{label}-{suffix}"),
                terminal.clone(),
                settlement,
                false,
                t0 + 2_100,
            )
            .await;

            let blocked_history = fx.history(&blocked_src);
            let guard = fx.revision_guard(&blocked_src, blocked_rev).await;
            let result = blocked_history
                .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
                .await;
            assert!(
                matches!(result, Err(StoreError::InvalidTransition(_))),
                "capture_fork_snapshot must reject unsettled ({suffix}, {label}) cell"
            );
            assert!(
                matches!(
                    blocked_history.fork_cut(ForkPosition::End).await,
                    Err(StoreError::InvalidTransition(_))
                ),
                "fork_cut must reject unsettled ({suffix}, {label}) cell"
            );
        }
    }
}

struct ReadPendingExternalEffect(RunId, ExternalEffectKey);
impl Query for ReadPendingExternalEffect {
    type Output = Option<(bool, bool)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let row: Option<(i64, String)> = c
            .query_row(
                "SELECT pending, body FROM agent_external_effects WHERE run=?1 AND operation=?2 AND task=?3",
                rusqlite::params![
                    self.0.to_string(),
                    self.1.operation.to_string(),
                    self.1.task.to_string()
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(pending, body)| {
            let effect: maka_agent_state::external_effects::ExternalEffect =
                serde_json::from_str(&body)?;
            Ok((pending != 0, effect.admitted))
        })
        .transpose()
    }
}

impl Fixture {
    async fn admit_external_run(
        &self,
        session: &str,
        prompt: &str,
        at_ms: u64,
    ) -> (RunId, String, Head, DriverClaim) {
        self.admit_external_run_with_mcp(session, prompt, None, at_ms)
            .await
    }

    async fn admit_external_run_with_mcp(
        &self,
        session: &str,
        prompt: &str,
        mcp_revision: Option<String>,
        at_ms: u64,
    ) -> (RunId, String, Head, DriverClaim) {
        let input_text = MessageInput::from(prompt.to_string());
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let mut spec = self.run_spec(session, input.reference().clone());
        spec.mcp_revision = mcp_revision;
        spec.backend = serde_json::from_value(json!({
            "kind": "executor",
            "selection": {
                "executor": "external",
                "settings": { "runtime": "antigravity" }
            },
            "descriptor": self.empty.reference()
        }))
        .unwrap();
        let turn_id = spec.turn_id.clone();
        let run = RunId::new();
        let head = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(at_ms as i64),
                vec![input, self.empty.clone()],
            ))
            .await
            .unwrap()
            .head;
        let claim = self.store.claim(run).await.unwrap();
        (run, turn_id, head, claim)
    }

    async fn append_external_effect_run(
        &self,
        session: &str,
        prompt: &str,
        admitted: bool,
        terminal: Terminal,
        with_unknown_blocker: bool,
        close_task: bool,
        at_ms: u64,
    ) -> (RunId, ExternalEffectKey) {
        let (run, turn_id, head, claim) = self.admit_external_run(session, prompt, at_ms).await;
        let task = ExternalTaskId::new();
        let operation = Uuid::new_v4();
        let activation = Uuid::new_v4().to_string();
        let key = ExternalEffectKey { task, operation };
        let task_descriptor = ContentBlob::json(&json!({
            "protocol": "maka.native-executor-task",
            "source": {
                "executor_id": "external",
                "package_id": "maka.agent.agent",
                "entry_id": "external",
                "activation": activation
            },
            "payload": {}
        }))
        .unwrap();
        let tool_def = maka_agent_facts::tools::ToolDefinition {
            name: "Shell".into(),
            description: "Run shell command".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let def_blob = ContentBlob::json(&tool_def).unwrap();
        let effect_descriptor = ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "maka.external-host-effect".into(),
            execution: ExecutionIdentity {
                session_id: session.into(),
                turn_id,
                run_id: run,
            },
            key,
            origin: ToolOrigin::External {
                task,
                operation,
                package_id: "maka.agent.agent".into(),
                entry_id: "external".into(),
                activation,
            },
            operation_id: format!("external:{task}:{operation}"),
            name: tool_def.name.clone(),
            input: json!({"command": "echo hi"}),
            definition: tool_def,
            catalog_digest: self.empty.reference().digest.clone(),
            resources: vec![],
        };
        let stored_descriptor = StoredExternalEffectDescriptor::with_definition_ref(
            &effect_descriptor,
            def_blob.reference().clone(),
        );
        let descriptor_blob = ContentBlob::json(&stored_descriptor).unwrap();

        let head = self
            .store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_descriptor.reference().clone(),
                            live_workspace: true,
                        },
                        UnixMillis((at_ms + 10) as i64),
                    ),
                    Change::new(
                        Fact::ExternalTaskAdmitted { task },
                        UnixMillis((at_ms + 20) as i64),
                    ),
                ],
                vec![task_descriptor],
            )
            .await
            .unwrap()
            .head;
        let mut changes = vec![Change::new(
            Fact::ExternalEffect {
                event: ExternalEffectEvent::Prepared {
                    key,
                    descriptor: descriptor_blob.reference().clone(),
                },
            },
            UnixMillis((at_ms + 30) as i64),
        )];
        if admitted {
            changes.push(Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Admitted {
                        key,
                        approval: None,
                    },
                },
                UnixMillis((at_ms + 35) as i64),
            ));
        }
        if with_unknown_blocker {
            changes.push(Change::new(
                Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: BlockerKind::ExternalEffectUnknown { task, operation },
                },
                UnixMillis((at_ms + 38) as i64),
            ));
        }
        if terminal == Terminal::Cancelled {
            changes.push(Change::new(
                Fact::StopRequested {
                    diagnostic: "native_interrupted".into(),
                    requester: StopRequester::User,
                },
                UnixMillis((at_ms + 40) as i64),
            ));
        }
        changes.push(Change::new(
            Fact::ExternalTaskCleanupObserved {
                task,
                cleanup: OperationCleanup::Confirmed,
            },
            UnixMillis((at_ms + 50) as i64),
        ));
        if close_task {
            changes.push(Change::new(
                Fact::ExternalTaskClosed {
                    task,
                    outcome: terminal.clone(),
                    diagnostic: Some("native_interrupted".into()),
                    final_message: None,
                },
                UnixMillis((at_ms + 60) as i64),
            ));
        }
        changes.push(Change::new(
            Fact::RunTerminated {
                terminal,
                diagnostic: Some("native_interrupted".into()),
            },
            UnixMillis((at_ms + 70) as i64),
        ));
        self.store
            .append(&claim, head, changes, vec![def_blob, descriptor_blob])
            .await
            .unwrap();
        (run, key)
    }
}
#[tokio::test]
async fn unadmitted_prepared_external_effect_allows_quiescence_and_side_fork_while_admitted_blocks()
{
    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let stop = CancellationToken::new();

    let src = "s_ext_unadmitted_src";
    let side = "s_ext_unadmitted_side";
    let src_rev = fx
        .create_session(src, "Interrupted External Source", t0)
        .await;
    let _side_rev = fx.create_session(side, "Side Question", t0 + 1_000).await;

    let (interrupted_run, unadmitted_key) = fx
        .append_external_effect_run(
            src,
            "Interrupted turn",
            false,
            Terminal::Cancelled,
            false,
            true,
            t0 + 100,
        )
        .await;
    let row = fx
        .root
        .data_writer()
        .unwrap()
        .query_barrier(ReadPendingExternalEffect(interrupted_run, unadmitted_key))
        .await
        .unwrap();
    assert_eq!(row, Some((true, false)));

    let completed_run = fx
        .append_completed_turn(src, "Follow-up prompt", "Follow-up reply", t0 + 2_000)
        .await;

    assert_eq!(
        fx.store
            .session_quiescence(fx.owner.clone(), src.into())
            .await
            .unwrap(),
        SessionQuiescence::Quiescent
    );

    let history = fx.history(src);
    let cut = history.fork_cut(ForkPosition::End).await.unwrap();
    let guard = fx.revision_guard(src, src_rev).await;
    let captured = history
        .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
        .await
        .unwrap();
    assert_eq!(
        captured.source(),
        ForkSnapshotSource::Canonical { run: completed_run }
    );

    fx.adopt_fork(src, src_rev, side, &captured, t0 + 3_000)
        .await;
    fx.catalog()
        .apply(
            side.into(),
            ControlCommand {
                id: FactId::new(),
                at: UnixMillis((t0 + 3_000) as i64),
                expected_revision: 0,
                edit: ControlEdit::EstablishLineage {
                    lineage: Lineage::Branch {
                        origin: BranchOrigin {
                            parent_session_id: src.into(),
                            position: ForkPosition::End,
                            side: true,
                        },
                    },
                    source: cut,
                },
            },
        )
        .await
        .unwrap();

    let side_history = fx.history(side);
    let side_cut = side_history.capture().await.unwrap();
    let tree = SourceTree::live(&side_history, &side_cut).await.unwrap();
    let hits = tree
        .find_page(find_request("Follow-up reply"), stop.clone())
        .await
        .unwrap();
    assert_eq!(hits.matches.len(), 1);

    let blocked = "s_ext_admitted_blocked";
    let blocked_rev = fx
        .create_session(blocked, "Admitted Unsettled Source", t0 + 4_000)
        .await;
    let (blocked_run, admitted_key) = fx
        .append_external_effect_run(
            blocked,
            "Admitted unsettled turn",
            true,
            Terminal::Cancelled,
            false,
            true,
            t0 + 4_100,
        )
        .await;
    let blocked_row = fx
        .root
        .data_writer()
        .unwrap()
        .query_barrier(ReadPendingExternalEffect(blocked_run, admitted_key))
        .await
        .unwrap();
    assert_eq!(blocked_row, Some((true, true)));

    assert_eq!(
        fx.store
            .session_quiescence(fx.owner.clone(), blocked.into())
            .await
            .unwrap(),
        SessionQuiescence::Busy(SessionObligation::ExternalEffect)
    );

    let blocked_history = fx.history(blocked);
    let blocked_guard = fx.revision_guard(blocked, blocked_rev).await;
    assert!(matches!(
        blocked_history
            .capture_fork_snapshot(
                SnapshotId::new(),
                ForkPosition::End,
                blocked_guard,
                stop.clone(),
            )
            .await,
        Err(StoreError::InvalidTransition(_))
    ));
    assert!(matches!(
        blocked_history.fork_cut(ForkPosition::End).await,
        Err(StoreError::InvalidTransition(_))
    ));

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(30),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: None,
    };
    apply_storage_lifecycle(&data, policy, t0 + 40 * MS_PER_DAY, false, None)
        .await
        .unwrap();
    assert!(
        data.query(IsArchived(owner_json.clone(), src.into()))
            .await
            .unwrap(),
        "session with unadmitted pending=1 Prepared effect must be cold-archivable"
    );
    assert!(
        !data
            .query(IsArchived(owner_json, blocked.into()))
            .await
            .unwrap(),
        "session with admitted pending=1 effect must not be cold-archived"
    );
}

#[tokio::test]
async fn unadmitted_external_task_allows_quiescence_and_fork() {
    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let stop = CancellationToken::new();

    let src = "s_ext_unadmitted_task_src";
    let src_rev = fx
        .create_session(src, "Unadmitted External Task Source", t0)
        .await;

    let (_, _, head, claim) = fx
        .admit_external_run(src, "cancelled before task admission", t0 + 100)
        .await;
    let task = ExternalTaskId::new();
    let task_descriptor = ContentBlob::json(&json!({
        "protocol": "maka.native-executor-task",
        "source": {
            "executor_id": "external",
            "package_id": "maka.agent.agent",
            "entry_id": "external",
            "activation": Uuid::new_v4().to_string()
        },
        "payload": {}
    }))
    .unwrap();
    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: task_descriptor.reference().clone(),
                        live_workspace: true,
                    },
                    UnixMillis((t0 + 110) as i64),
                ),
                Change::new(
                    Fact::StopRequested {
                        diagnostic: "cancelled before task admission".into(),
                        requester: StopRequester::User,
                    },
                    UnixMillis((t0 + 120) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Cancelled,
                        diagnostic: Some("cancelled before task admission".into()),
                    },
                    UnixMillis((t0 + 130) as i64),
                ),
            ],
            vec![task_descriptor],
        )
        .await
        .unwrap();

    let completed_run = fx
        .append_completed_turn(
            src,
            "Follow-up after unadmitted task",
            "Recovered",
            t0 + 1_000,
        )
        .await;

    assert_eq!(
        fx.store
            .session_quiescence(fx.owner.clone(), src.into())
            .await
            .unwrap(),
        SessionQuiescence::Quiescent
    );

    let history = fx.history(src);
    history.fork_cut(ForkPosition::End).await.unwrap();
    let guard = fx.revision_guard(src, src_rev).await;
    let captured = history
        .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop)
        .await
        .unwrap();
    assert_eq!(
        captured.source(),
        ForkSnapshotSource::Canonical { run: completed_run }
    );
}

#[tokio::test]
async fn historical_external_effect_unknown_blocker_unblocks_unadmitted_and_blocks_admitted() {
    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;

    let unadmitted_session = "s_hist_blocker_unadmitted";
    fx.create_session(unadmitted_session, "Historical Unadmitted Blocker", t0)
        .await;
    let (unadmitted_run, _) = fx
        .append_external_effect_run(
            unadmitted_session,
            "failed with blocker",
            false,
            Terminal::Failed,
            true,
            true,
            t0 + 100,
        )
        .await;
    let unadmitted_view = fx.store.frontier(unadmitted_run).await.unwrap();
    assert!(!unadmitted_view.blocks_followup());
    assert!(!unadmitted_view.blocks_continuation());
    fx.append_completed_turn(
        unadmitted_session,
        "Follow-up after historical unadmitted blocker",
        "Unblocked",
        t0 + 1_000,
    )
    .await;

    let admitted_session = "s_hist_blocker_admitted";
    fx.create_session(admitted_session, "Historical Admitted Blocker", t0 + 2_000)
        .await;
    let (admitted_run, _) = fx
        .append_external_effect_run(
            admitted_session,
            "failed with blocker",
            true,
            Terminal::Failed,
            true,
            true,
            t0 + 2_100,
        )
        .await;
    let admitted_view = fx.store.frontier(admitted_run).await.unwrap();
    assert!(admitted_view.blocks_followup());
    assert!(admitted_view.blocks_continuation());

    let followup_text = MessageInput::from("must be blocked".to_string());
    let followup_msg = RootSourceMessage {
        message: DeliveredMessage {
            message_id: format!("m-{}", Uuid::new_v4()),
            submitted_content_digest: followup_text.content_digest().unwrap(),
            content: followup_text.clone(),
            origin: None,
        },
        unprepared_content: followup_text,
        submitted_placement: Placement::CurrentTurn,
        disposition: MessageDisposition::Steering,
        submitted_intent: None,
        from_channel: false,
    };
    let followup_input = ContentBlob::json(&RunInput::Message {
        content: followup_msg.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![followup_msg],
    })
    .unwrap();
    let followup_spec = fx.run_spec(admitted_session, followup_input.reference().clone());
    let blocked_admission = fx
        .store
        .admit(Admission::with_identity(
            RunId::new(),
            followup_spec,
            UnixMillis((t0 + 3_000) as i64),
            vec![followup_input, fx.empty.clone()],
        ))
        .await;
    assert!(matches!(
        blocked_admission,
        Err(StoreError::InvalidTransition(_))
    ));

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(30),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: None,
    };
    apply_storage_lifecycle(&data, policy, t0 + 40 * MS_PER_DAY, false, None)
        .await
        .unwrap();
    assert!(
        data.query(IsArchived(owner_json.clone(), unadmitted_session.into()))
            .await
            .unwrap(),
        "historical unadmitted ExternalEffectUnknown blocker must not prevent cold archiving"
    );
    assert!(
        !data
            .query(IsArchived(owner_json, admitted_session.into()))
            .await
            .unwrap(),
        "historical admitted ExternalEffectUnknown blocker must still block cold archiving"
    );
}

#[tokio::test]
async fn historical_unclosed_failed_run_with_unadmitted_blocker_replays_reads_and_forks() {
    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let stop = CancellationToken::new();

    let src = "s_hist_unclosed_unadmitted";
    let dst = "s_hist_unclosed_forked";
    let src_rev = fx
        .create_session(src, "Historical Unclosed Failed Source", t0)
        .await;
    let _dst_rev = fx.create_session(dst, "Forked Target", t0 + 500).await;

    let (failed_run, _) = fx
        .append_external_effect_run(
            src,
            "legacy_unclosed_unadmitted_prompt",
            false,
            Terminal::Failed,
            true,
            false,
            t0 + 100,
        )
        .await;

    let frontier = fx.store.frontier(failed_run).await.unwrap();
    assert_eq!(frontier.terminal, Some(Terminal::Failed));
    assert!(frontier.external.as_ref().unwrap().closed.is_none());
    assert!(!frontier.blocks_followup());
    assert!(!frontier.blocks_continuation());

    let facts = fx.store.history(failed_run, 0, 100).await.unwrap();
    let mut replayed =
        maka_agent_state::fold::RunView::admitted(failed_run, frontier.spec.clone()).unwrap();
    for fact in &facts {
        replayed.apply(fact).unwrap();
    }
    assert_eq!(replayed.terminal, Some(Terminal::Failed));

    let completed_run = fx
        .append_completed_turn(
            src,
            "Follow-up after unclosed legacy failed run",
            "legacy_unclosed_followup_reply",
            t0 + 1_000,
        )
        .await;

    let history = fx.history(src);
    let cut = history.capture().await.unwrap();
    let live_tree = SourceTree::live(&history, &cut).await.unwrap();
    let live_hits = live_tree
        .find_page(find_request("legacy_unclosed_followup_reply"), stop.clone())
        .await
        .unwrap();
    assert_eq!(live_hits.matches.len(), 1);

    let guard = fx.revision_guard(src, src_rev).await;
    let captured = history
        .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
        .await
        .unwrap();
    assert_eq!(
        captured.source(),
        ForkSnapshotSource::Canonical { run: completed_run }
    );
    fx.adopt_fork(src, src_rev, dst, &captured, t0 + 2_000)
        .await;

    let snap_tree = SourceTree::snapshot(captured.snapshot()).await.unwrap();
    let snap_hits = snap_tree
        .find_page(find_request("legacy_unclosed_followup_reply"), stop.clone())
        .await
        .unwrap();
    assert_eq!(snap_hits.matches.len(), 1);

    let blocked = "s_hist_unclosed_admitted";
    let blocked_rev = fx
        .create_session(blocked, "Historical Unclosed Admitted Source", t0 + 3_000)
        .await;
    let (blocked_run, _) = fx
        .append_external_effect_run(
            blocked,
            "legacy_unclosed_admitted_prompt",
            true,
            Terminal::Failed,
            true,
            false,
            t0 + 3_100,
        )
        .await;
    let blocked_frontier = fx.store.frontier(blocked_run).await.unwrap();
    assert_eq!(blocked_frontier.terminal, Some(Terminal::Failed));
    assert!(blocked_frontier.blocks_followup());
    assert!(blocked_frontier.blocks_continuation());

    let blocked_facts = fx.store.history(blocked_run, 0, 100).await.unwrap();
    let mut blocked_replayed =
        maka_agent_state::fold::RunView::admitted(blocked_run, blocked_frontier.spec.clone())
            .unwrap();
    for fact in &blocked_facts {
        blocked_replayed.apply(fact).unwrap();
    }
    assert_eq!(blocked_replayed.terminal, Some(Terminal::Failed));

    let blocked_history = fx.history(blocked);
    let blocked_guard = fx.revision_guard(blocked, blocked_rev).await;
    assert!(matches!(
        blocked_history
            .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, blocked_guard, stop,)
            .await,
        Err(StoreError::InvalidTransition(_))
    ));
}

#[tokio::test]
async fn snapshot_search_unwraps_operation_replies_without_leaking_envelope_fields() {
    use maka_agent_facts::{
        operation::{RecordedOperationReply, RecordedOperationResult},
        tool_call::RejectionKind,
    };
    use maka_agent_state::recall::Field;
    use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt, RecoveryRef};

    let fx = Fixture::open().await;
    let stop = CancellationToken::new();
    let (session, at) = ("s_op_reply_search", 1_700_000_000_000);
    fx.create_session(session, "OpReply Search", at).await;
    let (run, head, claim) = fx.admit_message(session, "run", at + 10).await;
    let (link, tool, mut changes, mut contents) = fx.prepare_tool(run, "c1", "exec", at + 10);
    let digest = format!("sha256-{}", "a".repeat(64));
    let reference: RecoveryRef = serde_json::from_value(json!({
        "source": {"stateDomain":"a".repeat(64),"deployment":Uuid::new_v4(),"revision":1},
        "namespace":[Uuid::new_v4()], "export":"t", "method":"m",
        "operation":Uuid::new_v4(), "fingerprint":digest, "recovery":"journal_v1",
        "contract":{"name":"c","version":1,"transport":"local","digest":digest}
    }))
    .unwrap();
    let stamp = |offset| UnixMillis((at + offset) as i64);
    changes.push(Change::new(
        Fact::ToolOriginalBound {
            tool: tool.clone(),
            reference: reference.clone(),
        },
        stamp(100),
    ));
    let value = ContentBlob::json(&OperationResult::Success {
        value: json!("observed-secret-val"),
    })
    .unwrap();
    changes.push(Change::new(
        Fact::OperationObserved {
            tool,
            reply: RecordedOperationReply {
                reference,
                receipt: Receipt::Recorded {
                    outcome: OperationOutcome::Returned {
                        result: RecordedOperationResult::Referenced {
                            content: value.reference().clone(),
                            is_error: false,
                        },
                    },
                    cleanup: OperationCleanup::Confirmed,
                },
            },
        },
        stamp(110),
    ));
    contents.push(value);
    let owner = CellOwner::Agent {
        link,
        call: "c1".into(),
    };
    let cell = owner.cell_id().unwrap();
    let child_op = Uuid::new_v4();
    let cell_src = ContentBlob::json(&json!({"code":"tools.Read()"})).unwrap();
    changes.push(Change {
        id: cell.started_fact_id(),
        at: stamp(120),
        fact: Fact::Cell {
            event: CellEvent::Started {
                cell,
                owner,
                source: cell_src.reference().clone(),
            },
        },
    });
    let prepared = CellEvent::ChildPrepared {
        cell,
        operation: child_op,
        name: "Read".into(),
        semantics: ToolSemantics::Parallel,
        input: cell_src.reference().clone(),
        resources: vec![],
    };
    let rejected = CellEvent::ChildRejected {
        cell,
        operation: child_op,
        reason: RejectionKind::PolicyDenied,
        diagnostic: "child-rejected-unique-diagnostic".into(),
    };
    changes.extend(
        [(130, prepared), (140, rejected)]
            .map(|(offset, event)| Change::new(Fact::Cell { event }, stamp(offset))),
    );
    contents.push(cell_src);
    fx.store
        .append(&claim, head, changes, contents)
        .await
        .unwrap();
    let history = fx.history(session);
    let snap = history
        .capture_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: history.capture().await.unwrap(),
            },
            stop.clone(),
        )
        .await
        .unwrap();
    let tree = SourceTree::snapshot(&snap).await.unwrap();
    for (needle, include_internal, field) in [
        ("observed-secret-val", false, Some(Field::Result)),
        (
            "child-rejected-unique-diagnostic",
            false,
            Some(Field::Result),
        ),
        ("journal_v1", false, None),
        ("stateDomain", false, None),
        ("cleanup", false, None),
        ("deployment", false, None),
        ("journal_v1", true, Some(Field::Receipt)),
    ] {
        let mut request = find_request(needle);
        request.include_internal = include_internal;
        let page = tree.find_page(request, stop.clone()).await.unwrap();
        match field {
            Some(field) => assert!(page.matches.iter().any(|m| m.field == field), "{needle}"),
            None => assert!(page.matches.is_empty(), "{needle}"),
        }
    }
}

#[tokio::test]
async fn settled_lost_bridge_return_unavailable_allows_quiescence_fork_and_cold_archive() {
    use maka_agent_facts::{
        cells::{CellId, CellInterruption},
        operation::RecordedOperationReply,
        tool_call::ToolOrigin,
    };
    use maka_plugin_core::operation::{OperationOutcome, Receipt, RecoveryRef};

    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let stop = CancellationToken::new();

    #[derive(Clone, Copy)]
    enum ChildState {
        AdmissionGap,
        BoundCleanupConfirmedUnknown,
        BoundCleanupUnconfirmed,
    }

    struct Case {
        session: &'static str,
        child: ChildState,
        interrupt_cell: bool,
        record_return_unavailable: bool,
        confirm_task_cleanup: bool,
        expect_quiescent: bool,
        expected_busy: Option<SessionObligation>,
    }

    let cases = [
        Case {
            session: "s_lost_bridge_settled",
            child: ChildState::AdmissionGap,
            interrupt_cell: true,
            record_return_unavailable: true,
            confirm_task_cleanup: true,
            expect_quiescent: true,
            expected_busy: None,
        },
        Case {
            session: "s_lost_bridge_confirmed_unknown_child",
            child: ChildState::BoundCleanupConfirmedUnknown,
            interrupt_cell: true,
            record_return_unavailable: true,
            confirm_task_cleanup: true,
            expect_quiescent: true,
            expected_busy: None,
        },
        Case {
            session: "s_lost_bridge_bound_unconfirmed_child",
            child: ChildState::BoundCleanupUnconfirmed,
            interrupt_cell: true,
            record_return_unavailable: true,
            confirm_task_cleanup: true,
            expect_quiescent: false,
            expected_busy: Some(SessionObligation::ExternalEffect),
        },
        Case {
            session: "s_lost_bridge_no_return_unavailable",
            child: ChildState::AdmissionGap,
            interrupt_cell: true,
            record_return_unavailable: false,
            confirm_task_cleanup: true,
            expect_quiescent: false,
            expected_busy: Some(SessionObligation::ExternalEffect),
        },
        Case {
            session: "s_lost_bridge_running_cell",
            child: ChildState::AdmissionGap,
            interrupt_cell: false,
            record_return_unavailable: true,
            confirm_task_cleanup: true,
            expect_quiescent: false,
            expected_busy: Some(SessionObligation::ExternalEffect),
        },
        Case {
            session: "s_lost_bridge_unconfirmed_task",
            child: ChildState::AdmissionGap,
            interrupt_cell: true,
            record_return_unavailable: true,
            confirm_task_cleanup: false,
            expect_quiescent: false,
            expected_busy: Some(SessionObligation::ExternalTask),
        },
    ];

    let mut settled_runs: Vec<(&'static str, RunId)> = Vec::new();
    for (idx, case) in cases.iter().enumerate() {
        let base = t0 + (idx as u64) * 10_000;
        let rev = fx.create_session(case.session, case.session, base).await;
        let mcp_rev = format!("mcp-rev-{}", case.session);
        let (run, turn_id, head, claim) = fx
            .admit_external_run_with_mcp(
                case.session,
                "Run exec across Host crash",
                Some(mcp_rev),
                base + 100,
            )
            .await;
        let task = ExternalTaskId::new();
        let operation = Uuid::new_v4();
        let key = ExternalEffectKey { task, operation };
        let activation = Uuid::new_v4().to_string();
        let task_descriptor = ContentBlob::json(&json!({
            "protocol": "maka.native-executor-task",
            "source": {
                "executor_id": "external",
                "package_id": "maka.agent.agent",
                "entry_id": "external",
                "activation": activation.clone()
            },
            "payload": {}
        }))
        .unwrap();
        let tool_def = maka_agent_facts::tools::ToolDefinition {
            name: "exec".into(),
            description: "run script".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let def_blob = ContentBlob::json(&tool_def).unwrap();
        let effect_descriptor = ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "maka.external-host-effect".into(),
            execution: ExecutionIdentity {
                session_id: case.session.into(),
                turn_id,
                run_id: run,
            },
            key,
            origin: ToolOrigin::External {
                task,
                operation,
                package_id: "maka.agent.agent".into(),
                entry_id: "external".into(),
                activation,
            },
            operation_id: format!("external:{task}:{operation}"),
            name: tool_def.name.clone(),
            input: json!({"code": "await tools.Shell({ command: 'echo hi' })"}),
            definition: tool_def,
            catalog_digest: fx.empty.reference().digest.clone(),
            resources: vec![],
        };
        let stored_descriptor = StoredExternalEffectDescriptor::with_definition_ref(
            &effect_descriptor,
            def_blob.reference().clone(),
        );
        let descriptor_blob = ContentBlob::json(&stored_descriptor).unwrap();
        let cell = CellId::for_external(run, key);
        let cell_src = ContentBlob::json(&json!({"code": "await tools.Shell({})"})).unwrap();
        let child_op = Uuid::new_v4();
        let child_input = ContentBlob::json(&json!({"command": "echo hi"})).unwrap();
        let digest = format!("sha256-{}", "b".repeat(64));
        let child_ref: RecoveryRef = serde_json::from_value(json!({
            "source": {"stateDomain": "b".repeat(64), "deployment": Uuid::new_v4(), "revision": 1},
            "namespace": [Uuid::new_v4()],
            "export": "processes",
            "method": "execute",
            "operation": Uuid::new_v4(),
            "fingerprint": digest,
            "recovery": "journal_v1",
            "contract": {"name": "maka.workspace.Processes", "version": 1, "transport": "remote", "digest": digest}
        }))
        .unwrap();
        let stamp = |offset| UnixMillis((base + 100 + offset) as i64);
        let head = fx
            .store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_descriptor.reference().clone(),
                            live_workspace: true,
                        },
                        stamp(10),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task }, stamp(20)),
                ],
                vec![task_descriptor],
            )
            .await
            .unwrap()
            .head;
        let changes = vec![
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Prepared {
                        key,
                        descriptor: descriptor_blob.reference().clone(),
                    },
                },
                stamp(30),
            ),
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Admitted {
                        key,
                        approval: None,
                    },
                },
                stamp(35),
            ),
            Change {
                id: cell.started_fact_id(),
                at: stamp(40),
                fact: Fact::Cell {
                    event: CellEvent::Started {
                        cell,
                        owner: CellOwner::External { run, key },
                        source: cell_src.reference().clone(),
                    },
                },
            },
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildPrepared {
                        cell,
                        operation: child_op,
                        name: "Shell".into(),
                        semantics: ToolSemantics::ExclusiveStep,
                        input: child_input.reference().clone(),
                        resources: vec![],
                    },
                },
                stamp(42),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildAdmitted {
                        cell,
                        operation: child_op,
                    },
                },
                stamp(44),
            ),
        ];
        let mut changes = changes;
        match case.child {
            ChildState::AdmissionGap => {}
            ChildState::BoundCleanupConfirmedUnknown => {
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildBound {
                            cell,
                            operation: child_op,
                            reference: child_ref.clone(),
                        },
                    },
                    stamp(46),
                ));
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildObserved {
                            cell,
                            operation: child_op,
                            reply: RecordedOperationReply {
                                reference: child_ref,
                                receipt: Receipt::Recorded {
                                    outcome: OperationOutcome::Unknown {
                                        diagnostic: "host process ended; outcome unknown".into(),
                                    },
                                    cleanup: OperationCleanup::Confirmed,
                                },
                            },
                        },
                    },
                    stamp(48),
                ));
            }
            ChildState::BoundCleanupUnconfirmed => {
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildBound {
                            cell,
                            operation: child_op,
                            reference: child_ref.clone(),
                        },
                    },
                    stamp(46),
                ));
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildObserved {
                            cell,
                            operation: child_op,
                            reply: RecordedOperationReply {
                                reference: child_ref,
                                receipt: Receipt::Recorded {
                                    outcome: OperationOutcome::Unresolved,
                                    cleanup: OperationCleanup::Unconfirmed,
                                },
                            },
                        },
                    },
                    stamp(48),
                ));
            }
        }
        let head = fx
            .store
            .append(
                &claim,
                head,
                changes,
                vec![def_blob, descriptor_blob, cell_src, child_input],
            )
            .await
            .unwrap()
            .head;
        let view_before_interrupt = fx.store.frontier(run).await.unwrap();
        let report_blob = ContentBlob::json(&CellInterruption {
            cell,
            diagnostic: "Original VM process is confirmed gone".into(),
            children: view_before_interrupt.cells[&cell].children.clone(),
            prior_output: None,
        })
        .unwrap();
        let mut tail_changes = Vec::new();
        let mut tail_contents = Vec::new();
        if case.confirm_task_cleanup {
            tail_changes.push(Change::new(
                Fact::ExternalTaskCleanupObserved {
                    task,
                    cleanup: OperationCleanup::Confirmed,
                },
                stamp(50),
            ));
        }
        if case.interrupt_cell {
            tail_changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::Interrupted {
                        cell,
                        report: report_blob.reference().clone(),
                    },
                },
                stamp(55),
            ));
            tail_contents.push(report_blob);
        }
        if case.record_return_unavailable {
            tail_changes.push(Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::ReturnUnavailable { key, cell },
                },
                stamp(60),
            ));
        }
        tail_changes.push(Change::new(
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::ExternalEffectUnknown { task, operation },
            },
            stamp(65),
        ));
        tail_changes.push(Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("The original tool result could not be recovered.".into()),
            },
            stamp(70),
        ));
        fx.store
            .append(&claim, head, tail_changes, tail_contents)
            .await
            .unwrap();

        let observed = fx
            .store
            .session_quiescence(fx.owner.clone(), case.session.into())
            .await
            .unwrap();
        let history = fx.history(case.session);
        let guard = fx.revision_guard(case.session, rev).await;
        if case.expect_quiescent {
            fx.append_completed_turn(
                case.session,
                "Follow-up after lost bridge",
                "Recovered reply",
                base + 1_000,
            )
            .await;
            assert_eq!(observed, SessionQuiescence::Quiescent, "{}", case.session);
            history.fork_cut(ForkPosition::End).await.unwrap();
            let captured = history
                .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
                .await
                .unwrap();
            let forked = format!("{}_fork", case.session);
            fx.create_session(&forked, &forked, base + 2_000).await;
            fx.adopt_fork(case.session, rev, &forked, &captured, base + 2_100)
                .await;
            let forked_history = fx.history(&forked);
            let forked_cut = forked_history.capture().await.unwrap();
            let tree = SourceTree::live(&forked_history, &forked_cut)
                .await
                .unwrap();
            let hits = tree
                .find_page(find_request("Recovered reply"), stop.clone())
                .await
                .unwrap();
            assert_eq!(hits.matches.len(), 1);
            settled_runs.push((case.session, run));
        } else {
            assert_eq!(
                observed,
                SessionQuiescence::Busy(case.expected_busy.unwrap()),
                "{}",
                case.session
            );
            assert!(
                matches!(
                    history.fork_cut(ForkPosition::End).await,
                    Err(StoreError::InvalidTransition(_))
                ),
                "{}",
                case.session
            );
            assert!(
                matches!(
                    history
                        .capture_fork_snapshot(
                            SnapshotId::new(),
                            ForkPosition::End,
                            guard,
                            stop.clone(),
                        )
                        .await,
                    Err(StoreError::InvalidTransition(_))
                ),
                "{}",
                case.session
            );
        }
    }

    let retained_mcp = fx
        .store
        .referenced_mcp_revisions(fx.owner.clone())
        .await
        .unwrap();
    for case in &cases {
        let mcp_rev = format!("mcp-rev-{}", case.session);
        assert_eq!(
            retained_mcp.contains(&mcp_rev),
            !case.expect_quiescent,
            "{}",
            case.session
        );
    }

    let mut pre_freeze = Vec::new();
    for &(session, run) in &settled_runs {
        let history = fx.history(session);
        let cut_before = history.capture().await.unwrap();
        let page_before = history.page(&cut_before, 0, 100).await.unwrap();
        let frontier_before = fx.store.frontier(run).await.unwrap();
        pre_freeze.push((session, run, cut_before, page_before, frontier_before));
    }

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(30),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: None,
    };
    apply_storage_lifecycle(&data, policy, t0 + 40 * MS_PER_DAY, false, None)
        .await
        .unwrap();
    for case in &cases {
        assert_eq!(
            data.query(IsArchived(owner_json.clone(), case.session.into()))
                .await
                .unwrap(),
            case.expect_quiescent,
            "{}",
            case.session
        );
    }

    // Verify cold-archive unarchive (thaw) round-trip integrity for settled lost-bridge sessions.
    for (session, run, cut_before, page_before, frontier_before) in pre_freeze {
        let history = fx.history(session);
        let cut_after = history.capture().await.unwrap();
        assert_eq!(cut_after, cut_before, "{session}");
        let page_after = history.page(&cut_after, 0, 100).await.unwrap();
        assert_eq!(page_after.items.len(), page_before.items.len(), "{session}");
        for (a, b) in page_after.items.iter().zip(page_before.items.iter()) {
            assert_eq!(a.sequence, b.sequence, "{session}");
            assert_eq!(a.recorded, b.recorded, "{session}");
        }
        assert!(
            !data
                .query(IsArchived(owner_json.clone(), session.into()))
                .await
                .unwrap(),
            "{session} must be thawed after history capture"
        );
        let frontier_after = fx.store.frontier(run).await.unwrap();
        assert_eq!(
            frontier_after.external, frontier_before.external,
            "{session}"
        );
        assert_eq!(frontier_after.cells, frontier_before.cells, "{session}");
        assert_eq!(
            frontier_after.terminal, frontier_before.terminal,
            "{session}"
        );
        assert_eq!(
            fx.store
                .session_quiescence(fx.owner.clone(), session.into())
                .await
                .unwrap(),
            SessionQuiescence::Quiescent,
            "{session} must remain quiescent after thaw"
        );
    }
}

#[tokio::test]
async fn abandoned_host_interaction_and_ended_unknown_retire_and_missing_returns_expire_after_completion()
 {
    use maka_agent_facts::{
        cells::{CellId, CellInterruption},
        interaction::{InteractionQuestion, InteractionRecord, InteractionRequest, QuestionOption},
        tool_call::ToolOrigin,
    };
    use maka_plugin_core::operation::{OperationOutcome, OperationReply, Receipt, RecoveryRef};

    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let stop = CancellationToken::new();

    let build_effect = |session: &str,
                        turn_id: String,
                        run: RunId,
                        task: ExternalTaskId,
                        operation: Uuid,
                        activation: String,
                        tool_name: &str| {
        let key = ExternalEffectKey { task, operation };
        let tool_def = maka_agent_facts::tools::ToolDefinition {
            name: tool_name.into(),
            description: "external tool".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let def_blob = ContentBlob::json(&tool_def).unwrap();
        let effect_descriptor = ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "maka.external-host-effect".into(),
            execution: ExecutionIdentity {
                session_id: session.into(),
                turn_id,
                run_id: run,
            },
            key,
            origin: ToolOrigin::External {
                task,
                operation,
                package_id: "maka.agent.agent".into(),
                entry_id: "external".into(),
                activation,
            },
            operation_id: format!("external:{task}:{operation}"),
            name: tool_def.name.clone(),
            input: json!({}),
            definition: tool_def,
            catalog_digest: fx.empty.reference().digest.clone(),
            resources: vec![],
        };
        let stored_descriptor = StoredExternalEffectDescriptor::with_definition_ref(
            &effect_descriptor,
            def_blob.reference().clone(),
        );
        let descriptor_blob = ContentBlob::json(&stored_descriptor).unwrap();
        (key, def_blob, descriptor_blob)
    };

    let make_ref = |contract: &str, export: &str, method: &str| -> RecoveryRef {
        let digest = format!("sha256-{}", "c".repeat(64));
        serde_json::from_value(json!({
            "source": {"stateDomain": "c".repeat(64), "deployment": Uuid::new_v4(), "revision": 1},
            "namespace": [Uuid::new_v4()],
            "export": export,
            "method": method,
            "operation": Uuid::new_v4(),
            "fingerprint": digest,
            "recovery": "journal_v1",
            "contract": {"name": contract, "version": 1, "transport": "remote", "digest": digest}
        }))
        .unwrap()
    };

    // 1. Abandoned Questions@1/ask on a closed external run (with dangling pending interaction row)
    //    vs. negative guard when external task cleanup is unconfirmed.
    let mut abandoned_confirmed_run = None;
    for (idx, (session, confirm_cleanup)) in [
        ("s_ext_abandoned_question", true),
        ("s_ext_abandoned_question_unconfirmed", false),
    ]
    .into_iter()
    .enumerate()
    {
        let base = t0 + (idx as u64) * 10_000;
        let rev = fx.create_session(session, session, base).await;
        let mcp_rev = format!("mcp-{session}");
        let (run, turn_id, head, claim) = fx
            .admit_external_run_with_mcp(session, "Ask user question", Some(mcp_rev), base + 100)
            .await;
        if confirm_cleanup {
            abandoned_confirmed_run = Some(run);
        }
        let task = ExternalTaskId::new();
        let operation = Uuid::new_v4();
        let activation = Uuid::new_v4().to_string();
        let task_descriptor = ContentBlob::json(&json!({
            "protocol": "maka.native-executor-task",
            "source": {
                "executor_id": "external",
                "package_id": "maka.agent.agent",
                "entry_id": "external",
                "activation": activation.clone()
            },
            "payload": {}
        }))
        .unwrap();
        let (key, def_blob, descriptor_blob) = build_effect(
            session,
            turn_id.clone(),
            run,
            task,
            operation,
            activation,
            "AskUserQuestion",
        );
        let stamp = |offset| UnixMillis((base + 100 + offset) as i64);
        let head = fx
            .store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_descriptor.reference().clone(),
                            live_workspace: true,
                        },
                        stamp(10),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task }, stamp(20)),
                ],
                vec![task_descriptor],
            )
            .await
            .unwrap()
            .head;
        let question_ref = make_ref("maka.interactions.Questions", "questions", "ask");
        let changes = vec![
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Prepared {
                        key,
                        descriptor: descriptor_blob.reference().clone(),
                    },
                },
                stamp(30),
            ),
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Admitted {
                        key,
                        approval: None,
                    },
                },
                stamp(35),
            ),
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Bound {
                        key,
                        reference: question_ref,
                    },
                },
                stamp(40),
            ),
        ];
        let head = fx
            .store
            .append(&claim, head, changes, vec![def_blob, descriptor_blob])
            .await
            .unwrap()
            .head;
        fx.store
            .interactions()
            .establish(
                &claim,
                head,
                InteractionRecord {
                    execution: ExecutionIdentity {
                        session_id: session.into(),
                        turn_id,
                        run_id: run,
                    },
                    request_id: format!("question_{session}"),
                    created_at: base + 145,
                    request: InteractionRequest::Question {
                        tool_use_id: "tu_q".into(),
                        questions: vec![InteractionQuestion {
                            question: "Proceed?".into(),
                            options: vec![
                                QuestionOption {
                                    label: "Yes".into(),
                                    description: None,
                                },
                                QuestionOption {
                                    label: "No".into(),
                                    description: None,
                                },
                            ],
                        }],
                    },
                    outcome: None,
                },
                None,
                vec![],
            )
            .await
            .unwrap();
        let mut close_changes = vec![Change::new(
            Fact::ExternalTaskClosed {
                task,
                outcome: Terminal::Cancelled,
                diagnostic: Some("External agent exited before finishing".into()),
                final_message: None,
            },
            stamp(50),
        )];
        if confirm_cleanup {
            close_changes.push(Change::new(
                Fact::ExternalTaskCleanupObserved {
                    task,
                    cleanup: OperationCleanup::Confirmed,
                },
                stamp(55),
            ));
        }
        close_changes.push(Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Cancelled,
                diagnostic: Some("External agent exited before finishing".into()),
            },
            stamp(60),
        ));
        fx.store
            .append(&claim, head, close_changes, vec![])
            .await
            .unwrap();

        let observed = fx
            .store
            .session_quiescence(fx.owner.clone(), session.into())
            .await
            .unwrap();
        let history = fx.history(session);
        let guard = fx.revision_guard(session, rev).await;
        if confirm_cleanup {
            assert_eq!(observed, SessionQuiescence::Quiescent, "{session}");
            history.fork_cut(ForkPosition::End).await.unwrap();
            history
                .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
                .await
                .unwrap();
        } else {
            assert_eq!(
                observed,
                SessionQuiescence::Busy(SessionObligation::ExternalTask),
                "{session}"
            );
            assert!(matches!(
                history.fork_cut(ForkPosition::End).await,
                Err(StoreError::InvalidTransition(_))
            ));
        }
    }

    // 2. Completed run with ended_unknown external effect must be cold-archivable.
    let ended_session = "s_ext_ended_unknown_cold_archive";
    let ended_base = t0 + 30_000;
    fx.create_session(ended_session, ended_session, ended_base)
        .await;
    let (run, turn_id, head, claim) = fx
        .admit_external_run_with_mcp(
            ended_session,
            "Computer evaluate ended unknown",
            Some(format!("mcp-{ended_session}")),
            ended_base + 100,
        )
        .await;
    let task = ExternalTaskId::new();
    let operation = Uuid::new_v4();
    let activation = Uuid::new_v4().to_string();
    let task_descriptor = ContentBlob::json(&json!({
        "protocol": "maka.native-executor-task",
        "source": {
            "executor_id": "external",
            "package_id": "maka.agent.agent",
            "entry_id": "external",
            "activation": activation.clone()
        },
        "payload": {}
    }))
    .unwrap();
    let (key, def_blob, descriptor_blob) = build_effect(
        ended_session,
        turn_id,
        run,
        task,
        operation,
        activation,
        "Desktop",
    );
    let stamp = |offset| UnixMillis((ended_base + 100 + offset) as i64);
    let head = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: task_descriptor.reference().clone(),
                        live_workspace: true,
                    },
                    stamp(10),
                ),
                Change::new(Fact::ExternalTaskAdmitted { task }, stamp(20)),
            ],
            vec![task_descriptor],
        )
        .await
        .unwrap()
        .head;
    let eval_ref = make_ref("maka.workspace.Computer", "computer", "evaluate");
    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Prepared {
                            key,
                            descriptor: descriptor_blob.reference().clone(),
                        },
                    },
                    stamp(30),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Admitted {
                            key,
                            approval: None,
                        },
                    },
                    stamp(35),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Bound {
                            key,
                            reference: eval_ref.clone(),
                        },
                    },
                    stamp(40),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Observed {
                            key,
                            observation: OperationReply {
                                reference: eval_ref,
                                receipt: Receipt::Recorded {
                                    outcome: OperationOutcome::Unknown {
                                        diagnostic: "tool effect outcome unknown: cursor lost"
                                            .into(),
                                    },
                                    cleanup: OperationCleanup::Confirmed,
                                },
                            },
                        },
                    },
                    stamp(45),
                ),
                Change::new(
                    Fact::ExternalTaskClosed {
                        task,
                        outcome: Terminal::Completed,
                        diagnostic: None,
                        final_message: None,
                    },
                    stamp(50),
                ),
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    stamp(55),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    stamp(60),
                ),
            ],
            vec![def_blob, descriptor_blob],
        )
        .await
        .unwrap();

    // Verify MCP retention, cold archive eligibility, and unarchive round-trip across all 3 sessions.
    let retained_mcp = fx
        .store
        .referenced_mcp_revisions(fx.owner.clone())
        .await
        .unwrap();
    assert!(!retained_mcp.contains("mcp-s_ext_abandoned_question"));
    assert!(retained_mcp.contains("mcp-s_ext_abandoned_question_unconfirmed"));
    assert!(!retained_mcp.contains(&format!("mcp-{ended_session}")));

    let thaw_targets = [
        (
            "s_ext_abandoned_question",
            abandoned_confirmed_run.expect("abandoned run"),
        ),
        (ended_session, run),
    ];
    let mut pre_freeze = Vec::new();
    for (session, target_run) in thaw_targets {
        let history = fx.history(session);
        let cut_before = history.capture().await.unwrap();
        let page_before = history.page(&cut_before, 0, 100).await.unwrap();
        let frontier_before = fx.store.frontier(target_run).await.unwrap();
        pre_freeze.push((
            session,
            target_run,
            cut_before,
            page_before,
            frontier_before,
        ));
    }

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(30),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: None,
    };
    apply_storage_lifecycle(&data, policy, t0 + 40 * MS_PER_DAY, false, None)
        .await
        .unwrap();
    assert!(
        data.query(IsArchived(
            owner_json.clone(),
            "s_ext_abandoned_question".into()
        ))
        .await
        .unwrap()
    );
    assert!(
        !data
            .query(IsArchived(
                owner_json.clone(),
                "s_ext_abandoned_question_unconfirmed".into()
            ))
            .await
            .unwrap()
    );
    assert!(
        data.query(IsArchived(owner_json.clone(), ended_session.into()))
            .await
            .unwrap()
    );

    for (session, target_run, cut_before, page_before, frontier_before) in pre_freeze {
        let history = fx.history(session);
        let cut_after = history.capture().await.unwrap();
        assert_eq!(cut_after, cut_before, "{session}");
        let page_after = history.page(&cut_after, 0, 100).await.unwrap();
        assert_eq!(page_after.items.len(), page_before.items.len(), "{session}");
        for (a, b) in page_after.items.iter().zip(page_before.items.iter()) {
            assert_eq!(a.sequence, b.sequence, "{session}");
            assert_eq!(a.recorded, b.recorded, "{session}");
        }
        assert!(
            !data
                .query(IsArchived(owner_json.clone(), session.into()))
                .await
                .unwrap(),
            "{session} must be thawed"
        );
        let frontier_after = fx.store.frontier(target_run).await.unwrap();
        assert_eq!(
            frontier_after.external, frontier_before.external,
            "{session}"
        );
        assert_eq!(
            frontier_after.terminal, frontier_before.terminal,
            "{session}"
        );
        assert_eq!(
            fx.store
                .session_quiescence(fx.owner.clone(), session.into())
                .await
                .unwrap(),
            SessionQuiescence::Quiescent,
            "{session} must remain quiescent after thaw"
        );
    }

    // 3. MissingReturns must remain visible across consecutive failed runs,
    //    then expire once a subsequent turn completes.
    let scope_session = "s_missing_returns_cutoff";
    let scope_base = t0 + 50_000;
    fx.create_session(scope_session, scope_session, scope_base)
        .await;
    let (run1, turn1, head1, claim1) = fx
        .admit_external_run(scope_session, "Run 1 crashed", scope_base + 100)
        .await;
    let task1 = ExternalTaskId::new();
    let op1 = Uuid::new_v4();
    let act1 = Uuid::new_v4().to_string();
    let task1_desc = ContentBlob::json(&json!({
        "protocol": "maka.native-executor-task",
        "source": {
            "executor_id": "external",
            "package_id": "maka.agent.agent",
            "entry_id": "external",
            "activation": act1.clone()
        },
        "payload": {}
    }))
    .unwrap();
    let (key1, def1, desc1) = build_effect(scope_session, turn1, run1, task1, op1, act1, "exec");
    let cell1 = CellId::for_external(run1, key1);
    let cell1_src = ContentBlob::json(&json!({"code": "await tools.Shell({})"})).unwrap();
    let report1 = ContentBlob::json(&CellInterruption {
        cell: cell1,
        diagnostic: "VM gone".into(),
        children: Default::default(),
        prior_output: None,
    })
    .unwrap();
    let s1 = |offset| UnixMillis((scope_base + 100 + offset) as i64);
    let head1 = fx
        .store
        .append(
            &claim1,
            head1,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task: task1,
                        descriptor: task1_desc.reference().clone(),
                        live_workspace: true,
                    },
                    s1(10),
                ),
                Change::new(Fact::ExternalTaskAdmitted { task: task1 }, s1(20)),
            ],
            vec![task1_desc],
        )
        .await
        .unwrap()
        .head;
    fx.store
        .append(
            &claim1,
            head1,
            vec![
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Prepared {
                            key: key1,
                            descriptor: desc1.reference().clone(),
                        },
                    },
                    s1(30),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Admitted {
                            key: key1,
                            approval: None,
                        },
                    },
                    s1(35),
                ),
                Change {
                    id: cell1.started_fact_id(),
                    at: s1(40),
                    fact: Fact::Cell {
                        event: CellEvent::Started {
                            cell: cell1,
                            owner: CellOwner::External {
                                run: run1,
                                key: key1,
                            },
                            source: cell1_src.reference().clone(),
                        },
                    },
                },
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task: task1,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    s1(50),
                ),
                Change::new(
                    Fact::Cell {
                        event: CellEvent::Interrupted {
                            cell: cell1,
                            report: report1.reference().clone(),
                        },
                    },
                    s1(55),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::ReturnUnavailable {
                            key: key1,
                            cell: cell1,
                        },
                    },
                    s1(60),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic: Some("lost bridge".into()),
                    },
                    s1(70),
                ),
            ],
            vec![def1, desc1, cell1_src, report1],
        )
        .await
        .unwrap();

    use maka_agent_state::external_effects::MissingReturnScope;
    let shared_binding_spec = fx.store.frontier(run1).await.unwrap().spec;

    // Run 2 (failed follow-up): must still observe Run 1's missing return in both scopes.
    let (run2, _, head2, claim2) = fx
        .admit_external_run(scope_session, "Run 2 failed retry", scope_base + 500)
        .await;
    let missing_at_run2 = fx
        .store
        .missing_external_returns(
            &shared_binding_spec,
            MissingReturnScope::SinceLastCompleted { before_run: run2 },
        )
        .await
        .unwrap();
    assert_eq!(missing_at_run2.len(), 1);
    assert_eq!(missing_at_run2[0].run, run1);
    assert_eq!(missing_at_run2[0].cell, cell1);
    fx.store
        .append(
            &claim2,
            head2,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    diagnostic: Some("failed before completing".into()),
                },
                UnixMillis((scope_base + 550) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();

    // Run 3 (after Run 2 failed, no completed turn yet): must STILL observe Run 1's missing return.
    let (run3, _, head3, claim3) = fx
        .admit_external_run(scope_session, "Run 3 completes", scope_base + 1_000)
        .await;
    let missing_at_run3 = fx
        .store
        .missing_external_returns(
            &shared_binding_spec,
            MissingReturnScope::SinceLastCompleted { before_run: run3 },
        )
        .await
        .unwrap();
    assert_eq!(missing_at_run3.len(), 1);
    assert_eq!(missing_at_run3[0].run, run1);
    fx.store
        .append(
            &claim3,
            head3,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((scope_base + 1_050) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();

    // Run 4 (after Run 3 completed): recovery prompt notice expires, while
    // AllPending execution protection retains Run 1 until settlement evidence.
    let (run4, _, _, _) = fx
        .admit_external_run(scope_session, "Run 4 normal turn", scope_base + 2_000)
        .await;
    let prompt_at_run4 = fx
        .store
        .missing_external_returns(
            &shared_binding_spec,
            MissingReturnScope::SinceLastCompleted { before_run: run4 },
        )
        .await
        .unwrap();
    assert_eq!(prompt_at_run4.len(), 0);
    let protection_at_run4 = fx
        .store
        .missing_external_returns(&shared_binding_spec, MissingReturnScope::AllPending)
        .await
        .unwrap();
    assert_eq!(protection_at_run4.len(), 1);
    assert_eq!(protection_at_run4[0].run, run1);
    assert_eq!(protection_at_run4[0].cell, cell1);
}

#[tokio::test]
async fn terminal_failed_and_cancelled_tool_retirement() {
    use maka_agent_facts::{
        durable::{RiskActionScope, RiskDecision},
        operation::{RecordedOperationReply, RecordedOperationResult},
    };
    use maka_plugin_core::operation::{OperationOutcome, OperationReply, Receipt, RecoveryRef};

    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let stop = CancellationToken::new();
    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let empty = fx.empty.reference().clone();
    let quiescence = |s: &str| fx.store.session_quiescence(fx.owner.clone(), s.into());
    let at = |base: u64, off: u64| UnixMillis((base + 100 + off) as i64);
    let make_ref = |export: &str, method: &str| -> RecoveryRef {
        let d = format!("sha256-{}", "d".repeat(64));
        serde_json::from_value(json!({
            "source": {"stateDomain": "d".repeat(64), "deployment": Uuid::new_v4(), "revision": 1},
            "namespace": [Uuid::new_v4()], "export": export, "method": method,
            "operation": Uuid::new_v4(), "fingerprint": d, "recovery": "journal_v1",
            "contract": {"name": "maka.workspace.Computer", "version": 1, "transport": "remote", "digest": d}
        }))
        .unwrap()
    };
    let host_unknown = |tool: &ToolKey, op_ref: &RecoveryRef, cleanup, blocker, base, off| {
        let receipt = Receipt::Recorded {
            outcome: OperationOutcome::Unknown {
                diagnostic: "unknown".into(),
            },
            cleanup,
        };
        [
            Fact::ToolOriginalBound {
                tool: tool.clone(),
                reference: op_ref.clone(),
            },
            Fact::OperationObserved {
                tool: tool.clone(),
                reply: OperationReply {
                    reference: op_ref.clone(),
                    receipt,
                },
            },
            Fact::Blocked {
                blocker,
                reason: BlockerKind::OperationUnknown {
                    tool: tool.clone(),
                    reference: op_ref.clone(),
                },
            },
        ]
        .into_iter()
        .enumerate()
        .map(move |(i, f)| Change::new(f, at(base, off + (i as u64) * 5)))
    };

    struct CatalogUnknown(RunId);
    impl Query for CatalogUnknown {
        type Output = bool;
        fn execute(self, c: &Connection) -> Result<bool, StoreError> {
            c.query_row(
                "SELECT unknown_effects FROM agent_catalog_runs WHERE run=?1",
                [self.0.to_string()],
                |r| r.get(0),
            )
            .map_err(Into::into)
        }
    }

    let ended = "s_ended_unknown";
    let ended_dst = "s_ended_unknown_fork";
    let ended_rev = fx.create_session(ended, ended, t0).await;
    fx.create_session(ended_dst, ended_dst, t0 + 500).await;
    let prompt = "ended_unknown_with_unadmitted_sibling";
    let (ended_run, head, claim) = fx
        .admit_message_with_mcp(ended, prompt, Some("mcp-ended".into()), t0 + 100)
        .await;
    let (_, tools, mut changes, blobs) = fx.prepare_calls(
        ended_run,
        &[
            ("call_a", "cua_repl", false, true),
            ("call_b", "cua_repl", false, false),
        ],
        t0 + 100,
    );
    changes.extend(host_unknown(
        &tools[0],
        &make_ref("computer", "eval"),
        OperationCleanup::Confirmed,
        BlockerId::new(),
        t0,
        80,
    ));
    changes.extend([
        Change::new(
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::ResourcesUnavailable {
                    tool: tools[1].clone(),
                },
            },
            at(t0, 95),
        ),
        Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("unknown".into()),
            },
            at(t0, 100),
        ),
    ]);
    fx.store.append(&claim, head, changes, blobs).await.unwrap();

    let ended_frontier = fx.store.frontier(ended_run).await.unwrap();
    assert!(ended_frontier.blocks_continuation() && !ended_frontier.blocks_followup());
    assert!(data.query(CatalogUnknown(ended_run)).await.unwrap());
    assert_eq!(
        quiescence(ended).await.unwrap(),
        SessionQuiescence::Quiescent
    );
    let ended_history = fx.history(ended);
    let captured = ended_history
        .capture_fork_snapshot(
            SnapshotId::new(),
            ForkPosition::End,
            fx.revision_guard(ended, ended_rev).await,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        captured.source(),
        ForkSnapshotSource::Canonical { run: ended_run }
    );
    fx.adopt_fork(ended, ended_rev, ended_dst, &captured, t0 + 600)
        .await;
    let dst_history = fx.history(ended_dst);
    let dst_cut = dst_history.capture().await.unwrap();
    assert_eq!(
        SourceTree::live(&dst_history, &dst_cut)
            .await
            .unwrap()
            .find_page(find_request(prompt), stop)
            .await
            .unwrap()
            .matches
            .len(),
        1
    );

    let mixed = "s_mixed_unconfirmed";
    let mb = t0 + 10_000;
    fx.create_session(mixed, mixed, mb).await;
    let (mixed_run, head, claim) = fx
        .admit_message_with_mcp(mixed, "Mixed", Some("mcp-mixed".into()), mb + 100)
        .await;
    let (_, tools, mut changes, blobs) = fx.prepare_calls(
        mixed_run,
        &[
            ("ok", "cua_repl", false, true),
            ("bad", "cua_repl", false, true),
        ],
        mb + 100,
    );
    changes.extend(host_unknown(
        &tools[0],
        &make_ref("computer", "ok"),
        OperationCleanup::Confirmed,
        BlockerId::new(),
        mb,
        80,
    ));
    changes.extend(host_unknown(
        &tools[1],
        &make_ref("computer", "bad"),
        OperationCleanup::Unconfirmed,
        BlockerId::new(),
        mb,
        100,
    ));
    changes.push(Change::new(
        Fact::RunTerminated {
            terminal: Terminal::Failed,
            diagnostic: Some("mixed".into()),
        },
        at(mb, 120),
    ));
    fx.store.append(&claim, head, changes, blobs).await.unwrap();
    let mf = fx.store.frontier(mixed_run).await.unwrap();
    assert!(
        mf.blocks_continuation()
            && mf.blocks_followup()
            && data.query(CatalogUnknown(mixed_run)).await.unwrap()
    );
    assert_eq!(
        quiescence(mixed).await.unwrap(),
        SessionQuiescence::Busy(SessionObligation::Tool)
    );
    assert!(matches!(
        fx.history(mixed).fork_cut(ForkPosition::End).await,
        Err(StoreError::InvalidTransition(_))
    ));

    let provider = "s_provider_unknown";
    let pb = t0 + 20_000;
    fx.create_session(provider, provider, pb).await;
    let (provider_run, head, claim) = fx
        .admit_message_with_mcp(provider, "Provider", Some("mcp-provider".into()), pb + 100)
        .await;
    let (link, _, mut changes, blobs) = fx.prepare_calls(
        provider_run,
        &[("call_web", "web_search", true, false)],
        pb + 100,
    );
    changes.extend([
        Change::new(
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::ProviderEffectUnknown {
                    attempt: link.attempt,
                    call: "call_web".into(),
                },
            },
            at(pb, 80),
        ),
        Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("provider".into()),
            },
            at(pb, 90),
        ),
    ]);
    fx.store.append(&claim, head, changes, blobs).await.unwrap();
    assert!(data.query(CatalogUnknown(provider_run)).await.unwrap());
    assert_eq!(
        quiescence(provider).await.unwrap(),
        SessionQuiescence::Quiescent
    );
    fx.history(provider)
        .fork_cut(ForkPosition::End)
        .await
        .unwrap();

    let cancelled = "s_risk_cancelled";
    let cb = t0 + 30_000;
    fx.create_session(cancelled, cancelled, cb).await;
    let (cancelled_run, head, claim) = fx
        .admit_message_with_mcp(cancelled, "Cancel", Some("mcp-cancelled".into()), cb + 100)
        .await;
    let (_, tool, mut changes, blobs) =
        fx.prepare_tool(cancelled_run, "call_c", "cua_repl", cb + 100);
    let blocker = BlockerId::new();
    changes.extend(host_unknown(
        &tool,
        &make_ref("computer", "eval"),
        OperationCleanup::Confirmed,
        blocker,
        cb,
        80,
    ));
    changes.extend([
        Change::new(
            Fact::RiskAdjudicated {
                blocker,
                decision: RiskDecision::CancelBlockedRun {
                    diagnostic: "cancel".into(),
                },
                scope: RiskActionScope::RunCancellation,
            },
            at(cb, 100),
        ),
        Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Cancelled,
                diagnostic: Some("cancel".into()),
            },
            at(cb, 110),
        ),
    ]);
    fx.store.append(&claim, head, changes, blobs).await.unwrap();
    assert!(data.query(CatalogUnknown(cancelled_run)).await.unwrap());
    assert_eq!(
        quiescence(cancelled).await.unwrap(),
        SessionQuiescence::Quiescent
    );
    fx.history(cancelled)
        .fork_cut(ForkPosition::End)
        .await
        .unwrap();

    let mut cell_failed_run = None;
    for (idx, (session, mcp, cleanup, expect_retired)) in [
        (
            "s_cell_failed",
            "mcp-cell-failed",
            OperationCleanup::Failed {
                diagnostic: "fail".into(),
            },
            true,
        ),
        (
            "s_cell_unconfirmed",
            "mcp-cell-unconfirmed",
            OperationCleanup::Unconfirmed,
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let base = t0 + 40_000 + (idx as u64) * 10_000;
        fx.create_session(session, session, base).await;
        let (run, head, claim) = fx
            .admit_message_with_mcp(session, "Exec", Some(mcp.into()), base + 100)
            .await;
        let (link, _, mut changes, mut blobs) =
            fx.prepare_tool(run, "call_exec", "exec", base + 100);
        let owner = CellOwner::Agent {
            link,
            call: "call_exec".into(),
        };
        let cell = owner.cell_id().unwrap();
        let op = Uuid::new_v4();
        let cref = make_ref("processes", "execute");
        let child = CellChild {
            name: "Shell".into(),
            display: None,
            semantics: ToolSemantics::ExclusiveStep,
            input: empty.clone(),
            resources: vec![],
            reference: Some(cref.clone()),
            reply: None,
            local_result: None,
            provider_result: None,
            approvals: Default::default(),
            admitted: true,
            rejected: None,
        };
        let report = ContentBlob::json(&CellInterruption {
            cell,
            diagnostic: "int".into(),
            children: [(op, child)].into(),
            prior_output: None,
        })
        .unwrap();
        let result = RecordedOperationResult::Referenced {
            content: empty.clone(),
            is_error: false,
        };
        let reply = RecordedOperationReply {
            reference: cref.clone(),
            receipt: Receipt::Recorded {
                outcome: OperationOutcome::Returned { result },
                cleanup,
            },
        };
        changes.push(Change {
            id: cell.started_fact_id(),
            at: at(base, 80),
            fact: Fact::Cell {
                event: CellEvent::Started {
                    cell,
                    owner,
                    source: empty.clone(),
                },
            },
        });
        let events = [
            CellEvent::ChildPrepared {
                cell,
                operation: op,
                name: "Shell".into(),
                semantics: ToolSemantics::ExclusiveStep,
                input: empty.clone(),
                resources: vec![],
            },
            CellEvent::ChildAdmitted {
                cell,
                operation: op,
            },
            CellEvent::ChildBound {
                cell,
                operation: op,
                reference: cref,
            },
            CellEvent::ChildObserved {
                cell,
                operation: op,
                reply,
            },
            CellEvent::Interrupted {
                cell,
                report: report.reference().clone(),
            },
        ];
        changes.extend(
            events
                .into_iter()
                .enumerate()
                .map(|(i, event)| Change::new(Fact::Cell { event }, at(base, 85 + (i as u64) * 5))),
        );
        changes.extend([
            Change::new(
                Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: BlockerKind::CodeCellRecoveryUnavailable {
                        cell: cell.to_string(),
                    },
                },
                at(base, 115),
            ),
            Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    diagnostic: Some("cell".into()),
                },
                at(base, 120),
            ),
        ]);
        blobs.push(report);
        fx.store.append(&claim, head, changes, blobs).await.unwrap();
        let expected = if expect_retired {
            cell_failed_run = Some(run);
            SessionQuiescence::Quiescent
        } else {
            SessionQuiescence::Busy(SessionObligation::Tool)
        };
        assert_eq!(quiescence(session).await.unwrap(), expected, "{session}");
        assert!(matches!(
            fx.history(session).fork_cut(ForkPosition::End).await,
            Err(StoreError::InvalidTransition(_))
        ));
    }

    let retained_mcp = fx
        .store
        .referenced_mcp_revisions(fx.owner.clone())
        .await
        .unwrap();
    for s in [
        "mcp-ended",
        "mcp-provider",
        "mcp-cancelled",
        "mcp-cell-failed",
    ] {
        assert!(!retained_mcp.contains(s), "{s}");
    }
    for s in ["mcp-mixed", "mcp-cell-unconfirmed"] {
        assert!(retained_mcp.contains(s), "{s}");
    }

    let cut_before = ended_history.capture().await.unwrap();
    let page_before = ended_history.page(&cut_before, 0, 100).await.unwrap();
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(30),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: None,
    };
    apply_storage_lifecycle(&data, policy, t0 + 40 * MS_PER_DAY, false, None)
        .await
        .unwrap();
    for (session, archived) in [
        (ended, true),
        (mixed, false),
        (provider, true),
        (cancelled, true),
        ("s_cell_failed", true),
        ("s_cell_unconfirmed", false),
    ] {
        assert_eq!(
            data.query(IsArchived(owner_json.clone(), session.into()))
                .await
                .unwrap(),
            archived,
            "{session}"
        );
    }
    for (session, run) in [
        (cancelled, cancelled_run),
        ("s_cell_failed", cell_failed_run.unwrap()),
    ] {
        assert_eq!(
            quiescence(session).await.unwrap(),
            SessionQuiescence::Quiescent,
            "{session} frozen"
        );
        let _ = fx.store.frontier(run).await.unwrap();
        assert_eq!(
            quiescence(session).await.unwrap(),
            SessionQuiescence::Quiescent,
            "{session} thawed"
        );
    }

    let cut_after = ended_history.capture().await.unwrap();
    assert_eq!(cut_after, cut_before);
    let page_after = ended_history.page(&cut_after, 0, 100).await.unwrap();
    assert_eq!(page_after.items.len(), page_before.items.len());
    for (a, b) in page_after.items.iter().zip(&page_before.items) {
        assert_eq!((a.sequence, &a.recorded), (b.sequence, &b.recorded));
    }
    let ended_after = fx.store.frontier(ended_run).await.unwrap();
    assert_eq!(
        (ended_after.tools, ended_after.terminal),
        (ended_frontier.tools, ended_frontier.terminal)
    );
    assert_eq!(
        quiescence(ended).await.unwrap(),
        SessionQuiescence::Quiescent
    );

    fx.append_completed_turn(ended, "Follow-up", "Recovered", t0 + 2_000)
        .await;
    fx.history(ended).fork_cut(ForkPosition::End).await.unwrap();
    fx.root
        .remove_session_family(ended, ended_rev)
        .await
        .unwrap();
    fx.store
        .release_removed_session(fx.owner.clone(), ended.into())
        .await
        .unwrap();
}
