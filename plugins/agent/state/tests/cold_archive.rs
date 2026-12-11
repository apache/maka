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
    accounting::ModelEvidence,
    composition::{CompositionSurface, RequestComposition},
    configuration::policy::StorageLifecyclePolicy,
    context::ModelPurpose,
    durable::{
        BackendSpec, Budget, ContentRef, Fact, RequestSpec, RunId, RunOrigin, RunOwner, RunSpec,
        SCHEMA_VERSION, StepId, Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    cold_archive::{apply_storage_lifecycle, is_archived_sync},
    session_history::SessionHistory,
};
use maka_event_log::{
    RootStore,
    connection::Query,
    root::{RootNamespaces, RootOwner},
};
use rusqlite::Connection;
use serde_json::json;
use std::sync::Arc;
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

    fn spec(&self, session: &str, input: ContentRef) -> RunSpec {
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
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: binding(),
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
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    async fn admit_at(&self, session: &str, at_ms: u64) -> (RunId, Head, DriverClaim) {
        let input_text = MessageInput::from(format!("hello-{session}-{at_ms}"));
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
        let spec = self.spec(session, input.reference().clone());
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
}

fn binding() -> ModelBinding {
    ModelBinding {
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

fn step_spec(step: StepId, surface: ContentRef, blob: ContentRef) -> RequestSpec {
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
        provenance: blob.clone(),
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
            binding: binding(),
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    }
}

struct SessionTableCounts(String, String);
impl Query for SessionTableCounts {
    type Output = (i64, i64, bool, i64);
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        let facts: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_facts f JOIN agent_run_specs s ON s.run=f.run WHERE s.owner=?1 AND s.session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        let hist: i64 = c.query_row(
            "SELECT COUNT(*) FROM agent_session_history h JOIN agent_namespaces ns ON ns.id=h.namespace_id WHERE ns.owner=?1 AND ns.session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        let archived = is_archived_sync(c, &self.0, &self.1)?;
        let pruned: i64 = c.query_row(
            "SELECT COALESCE(MAX(pruned_trace_facts), 0) FROM agent_session_archives WHERE owner=?1 AND session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        Ok((facts, hist, archived, pruned))
    }
}

#[tokio::test]
async fn tier1_lossless_freeze_auto_thaw_and_live_continuation() {
    let fx = Fixture::open().await;
    let session = "sess-cold-tier1";
    let t0 = 1_700_000_000_000u64;
    let (_run, head, claim) = fx.admit_at(session, t0).await;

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
        fx.empty.reference().clone(),
    ))
    .unwrap();
    let head = fx
        .store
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
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::BudgetCharged { tokens: 123 },
                    UnixMillis((t0 + 20) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 30) as i64),
                ),
            ],
            vec![surface, req],
        )
        .await
        .unwrap()
        .head;
    assert_eq!(head.revision, 4);

    let data = fx.root.data_writer().unwrap();
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_before = history.capture().await.unwrap();
    let page_before = history.page(&cut_before, 0, 100).await.unwrap();
    assert_eq!(page_before.items.len(), 4);

    let now_ms = t0 + 20 * MS_PER_DAY;
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(14),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(90),
        prune_min_blob_bytes: 4096,
    };

    // Dry-run reports eligibility without mutating.
    let preview = apply_storage_lifecycle(&data, policy, now_ms, true, None)
        .await
        .unwrap();
    assert!(preview.dry_run);
    assert_eq!(preview.eligible_to_freeze, 1);
    assert_eq!(preview.frozen_sessions, 0);

    // Real Tier 1 freeze moves all hot facts into one compressed archive blob.
    let sweep = apply_storage_lifecycle(&data, policy, now_ms, false, None)
        .await
        .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 0);
    assert!(sweep.archived_compressed_bytes < sweep.archived_uncompressed_bytes);

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let (facts, hist, archived, pruned) = data
        .query(SessionTableCounts(owner_json.clone(), session.into()))
        .await
        .unwrap();
    assert_eq!(facts, 0);
    assert_eq!(hist, 0);
    assert!(archived);
    assert_eq!(pruned, 0);

    // Opening history transparently thaws and restores bit-for-bit identical cut & items.
    let cut_after = history.capture().await.unwrap();
    assert_eq!(cut_after, cut_before);
    let page_after = history.page(&cut_after, 0, 100).await.unwrap();
    assert_eq!(page_after.items.len(), page_before.items.len());
    for (a, b) in page_after.items.iter().zip(page_before.items.iter()) {
        assert_eq!(a.sequence, b.sequence);
        assert_eq!(a.recorded, b.recorded);
    }

    let (facts_post, hist_post, archived_post, _) = data
        .query(SessionTableCounts(owner_json, session.into()))
        .await
        .unwrap();
    assert_eq!(facts_post, 4);
    assert_eq!(hist_post, 4);
    assert!(!archived_post);

    // Live continuation on thawed session succeeds cleanly.
    let (_run2, head2, claim2) = fx.admit_at(session, now_ms + 1000).await;
    fx.store
        .append(
            &claim2,
            head2,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((now_ms + 2000) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();
    let cut_continued = history.capture().await.unwrap();
    assert!(cut_continued.through_sequence > cut_after.through_sequence);
}

#[tokio::test]
async fn tier2_stale_trace_pruning_rechains_prefix_digest_and_thaws_validly() {
    let fx = Fixture::open().await;
    let session = "sess-stale-tier2";
    let t0 = 1_700_000_000_000u64;
    let (_run, head, claim) = fx.admit_at(session, t0).await;

    let mut changes = Vec::new();
    for i in 0..10u64 {
        changes.push(Change::new(
            Fact::BudgetCharged { tokens: 100 + i },
            UnixMillis((t0 + (i + 1) * 10) as i64),
        ));
    }
    changes.push(Change::new(
        Fact::RunTerminated {
            terminal: Terminal::Completed,
            diagnostic: None,
        },
        UnixMillis((t0 + 200) as i64),
    ));
    let head = fx
        .store
        .append(&claim, head, changes, vec![])
        .await
        .unwrap()
        .head;
    assert_eq!(head.revision, 12);

    let data = fx.root.data_writer().unwrap();
    let now_ms = t0 + 100 * MS_PER_DAY;
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(14),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(90),
        prune_min_blob_bytes: 4096,
    };

    let sweep = apply_storage_lifecycle(&data, policy, now_ms, false, None)
        .await
        .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 1);
    assert_eq!(sweep.pruned_trace_facts, 10);

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let (facts, hist, archived, pruned) = data
        .query(SessionTableCounts(owner_json.clone(), session.into()))
        .await
        .unwrap();
    assert_eq!(facts, 0);
    assert_eq!(hist, 0);
    assert!(archived);
    assert_eq!(pruned, 10);

    // Thaw verifies re-chained prefix_digest and contiguous revisions (1..=2).
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let page = history.page(&cut, 0, 100).await.unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].recorded.revision, 1);
    assert_eq!(page.items[1].recorded.revision, 2);
    assert_eq!(page.items[0].recorded.fact.kind(), "run_admitted");
    assert_eq!(page.items[1].recorded.fact.kind(), "run_terminated");

    // Admitting a new run on a previously pruned & thawed session works seamlessly.
    let (_run2, head2, claim2) = fx.admit_at(session, now_ms + 1000).await;
    fx.store
        .append(
            &claim2,
            head2,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((now_ms + 2000) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();
    let cut2 = history.capture().await.unwrap();
    let page2 = history.page(&cut2, 0, 100).await.unwrap();
    assert_eq!(page2.items.len(), 4);
}

#[tokio::test]
async fn safety_guards_skip_active_and_recent_sessions() {
    let fx = Fixture::open().await;
    let t0 = 1_700_000_000_000u64;
    let now_ms = t0 + 30 * MS_PER_DAY;

    // 1. Old but still active (unterminated) session must NEVER be frozen.
    let (_active_run, _head, _claim) = fx.admit_at("sess-active", t0).await;

    // 2. Recent terminated session (only 3 days old vs 14d threshold) must NEVER be frozen.
    let (_recent_run, recent_head, recent_claim) =
        fx.admit_at("sess-recent", now_ms - 3 * MS_PER_DAY).await;
    fx.store
        .append(
            &recent_claim,
            recent_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((now_ms - 3 * MS_PER_DAY + 10) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(sweep.eligible_to_freeze, 0);
    assert_eq!(sweep.frozen_sessions, 0);
    assert_eq!(sweep.pruned_sessions, 0);
}

#[tokio::test]
async fn tier2_stale_trace_pruning_slims_recall_blocks_and_keeps_conversation_searchable() {
    let fx = Fixture::open().await;
    let session = "sess-recall-slim";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::BudgetCharged { tokens: 42 },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 20) as i64),
                ),
            ],
            vec![],
        )
        .await
        .unwrap();

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let run_str = run.to_string();

    // Seed agent_recall_messages with conversation rows + heavy tool_result/tool_call/internal rows
    // and pack them into agent_recall_blocks + agent_recall_terms.
    struct SeedRecall {
        owner_json: String,
        session: String,
        run: String,
        t0: i64,
    }
    impl maka_event_log::writeback::Statement for SeedRecall {
        type Value = i64;
        type Output = i64;
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<i64>, maka_event_log::StoreError> {
            let ns_id: i64 = c.query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                rusqlite::params![self.owner_json, self.session],
                |r| r.get(0),
            )?;
            let rows = [
                (1i64, 0i64, r#""user""#, 0i64, "needle_user_question_alpha"),
                (1, 1, r#""assistant""#, 1, "needle_internal_thought_beta"),
                (1, 2, r#""tool_call""#, 0, "needle_tool_call_gamma"),
                (1, 3, r#""tool_result""#, 0, "needle_tool_stdout_delta"),
                (2, 0, r#""assistant""#, 0, "needle_assistant_answer_omega"),
            ];
            for (seq, ord, role, internal, body) in rows {
                c.execute(
                    "INSERT INTO agent_recall_messages(
                         namespace_id, sequence, ordinal, run, turn, message, at, role,
                         body, body_encoding, body_bytes,
                         fields_json, fields_encoding, origin_json, internal,
                         attachments, references_json, references_encoding
                     ) VALUES(?1,?2,?3,?4,'t1',?5,?6,?7,?8,0,?9,'[]',0,NULL,?10,'[]','[]',0)",
                    rusqlite::params![
                        ns_id,
                        seq,
                        ord,
                        self.run,
                        format!("m-{seq}-{ord}"),
                        self.t0,
                        role,
                        body.as_bytes(),
                        body.len() as i64,
                        internal,
                    ],
                )?;
                let id = c.last_insert_rowid();
                c.execute(
                    "INSERT INTO agent_recall_terms(rowid, grams) VALUES(?1, ?2)",
                    rusqlite::params![-id, body],
                )?;
            }
            Ok(maka_event_log::writeback::Prepared {
                value: ns_id,
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(value: i64) -> i64 {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let ns_id = data
        .write(SeedRecall {
            owner_json: owner_json.clone(),
            session: session.into(),
            run: run_str,
            t0: t0 as i64,
        })
        .await
        .unwrap();

    // Run Tier 1 + Tier 2 lifecycle sweep (100 days old).
    let now_ms = t0 + 100 * MS_PER_DAY;
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 1);

    // Verify Recall dropped tool_result/tool_call/internal=1, kept user+assistant visible,
    // repacked into compact block(s), and stayed searchable via FTS5 without thawing!
    struct VerifySlimRecall(i64, String, String);
    impl Query for VerifySlimRecall {
        type Output = ();
        fn execute(self, c: &Connection) -> Result<(), maka_event_log::StoreError> {
            assert!(is_archived_sync(c, &self.1, &self.2)?);
            let kept_roles: Vec<(String, i64, Option<i64>)> = c
                .prepare("SELECT role, internal, block_id FROM agent_recall_messages WHERE namespace_id=?1 ORDER BY id")?
                .query_map([self.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            assert_eq!(kept_roles.len(), 2);
            assert_eq!(kept_roles[0].0, r#""user""#);
            assert_eq!(kept_roles[0].1, 0);
            assert!(kept_roles[0].2.is_some());
            assert_eq!(kept_roles[1].0, r#""assistant""#);
            assert_eq!(kept_roles[1].1, 0);
            assert!(kept_roles[1].2.is_some());

            let block_count: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_blocks WHERE namespace_id=?1",
                [self.0],
                |r| r.get(0),
            )?;
            assert_eq!(block_count, 1);

            // Check FTS5: surviving conversation block must have postings, old loose negative rowids must be gone.
            let loose_fts: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_terms WHERE rowid < 0",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(loose_fts, 0);
            let block_fts: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_terms WHERE rowid > 0",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(block_fts, 1);
            Ok(())
        }
    }
    data.query(VerifySlimRecall(ns_id, owner_json, session.into()))
        .await
        .unwrap();
}
