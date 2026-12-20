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

//! Differential oracle for session Recall search: `RecallStore::search` is compared
//! against a full scan of `agent_recall_messages`. The projection only exposes unsealed
//! rows, so packed blocks are covered by pre/post-packing comparisons, and the scan's
//! `to_lowercase` oracle assumes an NFC-stable fixture corpus.

use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    composition::{CompositionSurface, RequestComposition},
    context::ModelPurpose,
    durable::{
        BackendSpec, Budget, ContentRef, Fact, ModelAttemptId, RequestSpec, RunId, RunOrigin,
        RunOwner, RunSpec, SCHEMA_VERSION, StepId, Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
    model::{ModelPart, ModelUsage, TextKind},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    recall::{Batch, ExcludedTail, RecallStore, SearchQuery},
};
use maka_event_log::{
    RootStore, StoreError,
    connection::Query,
    root::{RootNamespaces, RootOwner},
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::operation::OperationCleanup;
use rusqlite::{Connection, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::Arc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PREFIX: &str = "ma_";

fn binding() -> ModelBinding {
    ModelBinding {
        host_root_id: None,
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

struct Fixture {
    root: Arc<RootStore>,
    store: Store,
    owner: RunOwner,
    empty: ContentBlob,
    _temp: tempfile::TempDir,
}

impl Fixture {
    async fn open() -> Self {
        Self::open_through(i64::MAX).await
    }

    async fn open_through(version: i64) -> Self {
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
        let (root, store) = Self::start(Arc::new(root_owner), version).await;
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

    async fn start(root_owner: Arc<RootOwner>, version: i64) -> (Arc<RootStore>, Store) {
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .filter(|m| m.version <= version)
            .copied()
            .collect();
        let root = Arc::new(RootStore::open(root_owner, &catalog).await.unwrap());
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        (root, store)
    }

    async fn finish(self) {
        self.root.shutdown().await.unwrap();
    }

    async fn create_session(&self, id: &str, at_ms: u64) {
        self.root
            .create_session(
                id,
                &format!("fp-{id}"),
                &json!({ "title": id, "labels": [], "pinned": false }),
                at_ms,
            )
            .await
            .unwrap();
    }

    fn recall(&self, prefix: &str) -> RecallStore {
        RecallStore::new(
            self.root.data_writer().unwrap(),
            self.owner.clone(),
            prefix.into(),
        )
        .unwrap()
    }

    fn spec(&self, session: &str, turn_id: &str, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference().clone();
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: self.owner.clone(),
            turn_id: turn_id.into(),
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
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    async fn admit_user_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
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
        let run = RunId::new();
        let spec = self.spec(session, turn_id, input.reference().clone());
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

    async fn terminate(&self, claim: &DriverClaim, head: Head, at_ms: u64) -> Head {
        self.store
            .append(
                claim,
                head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis(at_ms as i64),
                )],
                Vec::new(),
            )
            .await
            .unwrap()
            .head
    }

    async fn append_assistant_text(
        &self,
        claim: &DriverClaim,
        head: Head,
        text: &str,
        at_ms: u64,
    ) -> Head {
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
        ))
        .unwrap();
        let attempt = ModelAttemptId::new();
        self.store
            .append(
                claim,
                head,
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step,
                            request: req.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis((at_ms + 1) as i64),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared { attempt, step },
                        UnixMillis((at_ms + 2) as i64),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt,
                            upstream: json!({}),
                        },
                        UnixMillis((at_ms + 3) as i64),
                    ),
                    Change::new(
                        Fact::ModelObserved {
                            attempt,
                            index: 0,
                            continuation: None,
                            part: ModelPart::Text {
                                text_kind: TextKind::Text,
                                text: text.into(),
                                provider_options: None,
                            },
                        },
                        UnixMillis((at_ms + 4) as i64),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage::default(),
                            protocol: json!({}),
                        },
                        UnixMillis((at_ms + 5) as i64),
                    ),
                    Change::new(
                        Fact::ModelCleanupObserved {
                            attempt,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis((at_ms + 6) as i64),
                    ),
                ],
                vec![surface, req],
            )
            .await
            .unwrap()
            .head
    }

    async fn projected(&self, prefix: &str) -> Vec<ProjectedRow> {
        let data = self.root.data_writer().unwrap();
        data.query(ScanProjection {
            owner: serde_json::to_string(&self.owner).unwrap(),
            prefix: prefix.into(),
        })
        .await
        .unwrap()
    }

    async fn representation(&self, prefix: &str) -> Representation {
        let data = self.root.data_writer().unwrap();
        data.query(ReadRepresentation {
            owner: serde_json::to_string(&self.owner).unwrap(),
            prefix: prefix.into(),
        })
        .await
        .unwrap()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectedRow {
    session: String,
    turn: String,
    sequence: u64,
    role: String,
    body: String,
}

struct ScanProjection {
    owner: String,
    prefix: String,
}

impl Query for ScanProjection {
    type Output = Vec<ProjectedRow>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let upper = format!("{}\u{10ffff}", self.prefix);
        let mut stmt = c.prepare(
            r#"SELECT ns.session, d.turn, d.sequence, d.role,
                      maka_content_text(d.body, d.body_encoding)
               FROM agent_recall_messages d
               JOIN agent_namespaces ns ON ns.id = d.namespace_id
               JOIN session_control s ON s.id = ns.session
               JOIN session_creations route
                 ON route.session_id = s.id AND route.ready = 1 AND route.visible = 1
               WHERE ns.owner = ?1
                 AND ns.session >= ?2 AND ns.session < ?3
                 AND substr(ns.session, 1, length(?4)) = ?5
                 AND d.role <> '"compaction"'
                 AND d.internal = 0
                 AND d.block_id IS NULL
                 AND d.body_ref_sequence IS NULL
                 AND NOT EXISTS (
                   SELECT 1 FROM session_retirements r
                   WHERE r.session_id = s.id AND r.remove_session = 1
                 )
               ORDER BY ns.session, d.turn, d.sequence, d.ordinal"#,
        )?;
        let rows = stmt
            .query_map(
                rusqlite::params![
                    &self.owner,
                    &self.prefix,
                    &upper,
                    &self.prefix,
                    &self.prefix
                ],
                |r| {
                    let sequence: i64 = r.get(2)?;
                    Ok(ProjectedRow {
                        session: r.get(0)?,
                        turn: r.get(1)?,
                        sequence: u64::try_from(sequence)
                            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(2, sequence))?,
                        role: r.get(3)?,
                        body: r.get(4)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

struct Representation {
    total_rows: u64,
    block_rows: u64,
    blocks: u64,
}

struct ReadRepresentation {
    owner: String,
    prefix: String,
}

impl Query for ReadRepresentation {
    type Output = Representation;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let row = c.query_row(
            r#"SELECT
                 (SELECT COUNT(*) FROM agent_recall_messages d
                    JOIN agent_namespaces ns ON ns.id = d.namespace_id
                   WHERE ns.owner = ?1 AND substr(ns.session, 1, length(?2)) = ?2),
                 (SELECT COUNT(*) FROM agent_recall_messages d
                    JOIN agent_namespaces ns ON ns.id = d.namespace_id
                   WHERE ns.owner = ?1 AND substr(ns.session, 1, length(?2)) = ?2
                     AND d.block_id IS NOT NULL),
                 (SELECT COUNT(*) FROM agent_recall_blocks b
                    JOIN agent_namespaces ns ON ns.id = b.namespace_id
                   WHERE ns.owner = ?1 AND substr(ns.session, 1, length(?2)) = ?2)"#,
            rusqlite::params![self.owner, self.prefix],
            |r| {
                Ok(Representation {
                    total_rows: u64::try_from(r.get::<_, i64>(0)?).unwrap(),
                    block_rows: u64::try_from(r.get::<_, i64>(1)?).unwrap(),
                    blocks: u64::try_from(r.get::<_, i64>(2)?).unwrap(),
                })
            },
        )?;
        Ok(row)
    }
}

fn query_for(term: &str) -> SearchQuery {
    SearchQuery {
        terms: vec![term.to_string()],
        session_id: None,
        since: None,
        until: None,
        exclude: None,
        limit: None,
        tool_before: None,
        transcript_only: false,
    }
}

async fn run_search(recall: &RecallStore, query: SearchQuery) -> Batch {
    recall
        .search(query, 0, 0, CancellationToken::new())
        .await
        .unwrap()
}

async fn run_excluded(
    recall: &RecallStore,
    term: &str,
    session: &str,
    turn: &str,
    covered_through: u64,
) -> Batch {
    let mut query = query_for(term);
    query.exclude = Some(ExcludedTail {
        session_id: session.into(),
        turn_id: turn.into(),
        covered_through,
    });
    let batch = recall
        .search(query, 0, 0, CancellationToken::new())
        .await
        .unwrap();
    assert_no_gaps(&batch);
    batch
}

fn assert_no_gaps(batch: &Batch) {
    assert!(
        batch.gaps.is_empty(),
        "unexpected Recall gaps: {:?}",
        batch.gaps
    );
}

fn hit_keys(batch: &Batch) -> BTreeSet<(String, String)> {
    batch
        .hits
        .iter()
        .map(|hit| (hit.session.metadata.id.clone(), hit.anchor.turn_id.clone()))
        .collect()
}

#[derive(Debug, PartialEq)]
struct HitPrint {
    session: String,
    turn: String,
    message: String,
    source_sequence: u64,
    item_index: u64,
    body: String,
    matched_terms: Vec<String>,
    score_bits: u64,
}

fn hit_fingerprint(batch: &Batch) -> Vec<HitPrint> {
    batch
        .hits
        .iter()
        .map(|hit| HitPrint {
            session: hit.session.metadata.id.clone(),
            turn: hit.anchor.turn_id.clone(),
            message: hit.anchor.message_id.clone(),
            source_sequence: hit.anchor.position.source_sequence,
            item_index: hit.anchor.position.item_index,
            body: hit.anchor.body.clone(),
            matched_terms: hit.matched_terms.clone(),
            score_bits: hit.score.to_bits(),
        })
        .collect()
}

fn expected_turns(
    rows: &[ProjectedRow],
    term: &str,
    session: Option<&str>,
) -> BTreeSet<(String, String)> {
    let folded = term.trim().to_lowercase();
    rows.iter()
        .filter(|row| session.is_none_or(|session| row.session == session))
        .filter(|row| row.body.to_lowercase().contains(&folded))
        .map(|row| (row.session.clone(), row.turn.clone()))
        .collect()
}

async fn assert_oracle(
    fx: &Fixture,
    recall: &RecallStore,
    prefix: &str,
    term: &str,
) -> (Batch, Vec<ProjectedRow>) {
    let batch = run_search(recall, query_for(term)).await;
    assert_no_gaps(&batch);
    assert!(batch.titles.is_empty(), "titles must not fake hits");
    let rows = fx.projected(prefix).await;
    assert!(
        !rows.is_empty(),
        "projection must contain rows for {term:?}"
    );
    let expected = expected_turns(&rows, term, None);
    assert!(
        !expected.is_empty(),
        "oracle expected set must not be empty for {term:?}"
    );
    assert_eq!(
        hit_keys(&batch),
        expected,
        "differential mismatch for {term:?}"
    );
    assert_eq!(
        batch.hits.len(),
        expected.len(),
        "duplicate hit rows for {term:?}"
    );
    (batch, rows)
}

struct DropFtsPostings {
    owner: String,
    session: String,
}

impl Statement for DropFtsPostings {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        for table in ["agent_recall_word_terms", "agent_recall_conv_grams"] {
            c.execute(
                &format!(
                    "DELETE FROM {table} WHERE rowid IN (
                    SELECT d.id FROM agent_recall_messages d
                    JOIN agent_namespaces ns ON ns.id=d.namespace_id
                    WHERE ns.owner=?1 AND ns.session=?2)"
                ),
                rusqlite::params![self.owner, self.session],
            )?;
        }
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

#[tokio::test]
async fn oracle_matches_full_table_scan_for_simple_corpus() {
    let fx = Fixture::open().await;
    fx.create_session("ma_alpha", 1_000).await;
    fx.create_session("ma_beta", 1_100).await;
    fx.create_session("ma_gamma", 1_200).await;

    let turns = [
        ("ma_alpha", "t-1", "orchestra j note"),
        ("ma_alpha", "t-2", "silver q7 badge"),
        ("ma_alpha", "t-3", "plain meeting notes"),
        ("ma_alpha", "t-4", "morning walk report"),
        ("ma_beta", "t-1", "xylophone rehearsal morning"),
        ("ma_beta", "t-2", "plain text only"),
        ("ma_beta", "t-3", "shared_marker alpha"),
        ("ma_beta", "t-4", "final summary"),
        ("ma_gamma", "t-1", "garden bench story"),
        ("ma_gamma", "t-2", "evening reading list"),
        ("ma_gamma", "t-3", "breeze lake sketch"),
        ("ma_gamma", "t-4", "shared_marker beta"),
    ];
    for (index, (session, turn, prompt)) in turns.into_iter().enumerate() {
        fx.admit_user_turn(session, turn, prompt, 2_000 + index as u64 * 10)
            .await;
    }

    let recall = fx.recall(PREFIX);
    let (_, rows) = assert_oracle(&fx, &recall, PREFIX, "j").await;
    assert_eq!(rows.len(), turns.len());
    assert!(rows.iter().all(|row| {
        let role: String = serde_json::from_str(&row.role).unwrap();
        role == "user"
    }));

    for (term, expected_len) in [("j", 1), ("q7", 1), ("xylophone", 1), ("shared_marker", 2)] {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert!(batch.titles.is_empty(), "titles must not fake hits");
        let expected = expected_turns(&rows, term, None);
        assert_eq!(
            expected.len(),
            expected_len,
            "fixture expectation for {term:?}"
        );
        assert_eq!(
            hit_keys(&batch),
            expected,
            "differential mismatch for {term:?}"
        );
    }
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn packing_preserves_search_results() {
    let fx = Fixture::open().await;
    fx.create_session("ma_pack", 1_000).await;
    let (_, head, claim) = fx
        .admit_user_turn("ma_pack", "t-pack", "user_slot_needle alpha", 2_000)
        .await;
    let head = fx
        .append_assistant_text(&claim, head, "assistant_slot_needle beta", 2_100)
        .await;

    let recall = fx.recall(PREFIX);
    let mut before = Vec::new();
    for term in ["user_slot_needle", "assistant_slot_needle"] {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert_eq!(
            hit_keys(&batch),
            BTreeSet::from([("ma_pack".to_string(), "t-pack".to_string())])
        );
        assert!(
            batch.hits[0].anchor.body.contains(term),
            "pre-packing hit must expose the matching body"
        );
        before.push(hit_fingerprint(&batch));
    }
    let before_rep = fx.representation(PREFIX).await;
    assert_eq!(
        (
            before_rep.total_rows,
            before_rep.block_rows,
            before_rep.blocks
        ),
        (2, 0, 0)
    );

    fx.terminate(&claim, head, 3_000).await;
    for (term, expected) in ["user_slot_needle", "assistant_slot_needle"]
        .into_iter()
        .zip(before)
    {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert_eq!(
            hit_fingerprint(&batch),
            expected,
            "packing changed Recall search results for {term:?}"
        );
        assert!(
            batch.hits[0].anchor.body.contains(term),
            "packed hit must hydrate the matching body"
        );
    }
    let after_rep = fx.representation(PREFIX).await;
    assert_eq!(after_rep.total_rows, 2);
    assert_eq!(
        after_rep.block_rows, 2,
        "both rows must be packed into a block"
    );
    assert_eq!(after_rep.blocks, 1, "one terminated run packs one block");
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn rebuild_matches_incremental_index() {
    let fx = Fixture::open().await;
    fx.create_session("ma_rebuild", 1_000).await;
    let prompts = [
        ("t-1", "rebuild_needle first"),
        ("t-2", "rebuild_needle second"),
        ("t-3", "unrelated text"),
    ];
    for (index, (turn, prompt)) in prompts.into_iter().enumerate() {
        let (_, head, claim) = fx
            .admit_user_turn("ma_rebuild", turn, prompt, 2_000 + index as u64 * 10)
            .await;
        fx.terminate(&claim, head, 2_005 + index as u64 * 10).await;
    }

    let recall = fx.recall(PREFIX);
    let incremental = run_search(&recall, query_for("rebuild_needle")).await;
    assert_no_gaps(&incremental);
    assert_eq!(
        hit_keys(&incremental),
        BTreeSet::from([
            ("ma_rebuild".to_string(), "t-1".to_string()),
            ("ma_rebuild".to_string(), "t-2".to_string()),
        ])
    );
    let expected = hit_fingerprint(&incremental);
    let packed = fx.representation(PREFIX).await;
    assert_eq!((packed.total_rows, packed.block_rows), (3, 3));
    assert!(packed.blocks > 0);

    let data = fx.root.data_writer().unwrap();
    data.write(DropFtsPostings {
        owner: serde_json::to_string(&fx.owner).unwrap(),
        session: "ma_rebuild".into(),
    })
    .await
    .unwrap();
    drop(data);
    let corrupted = run_search(&recall, query_for("rebuild_needle")).await;
    assert_no_gaps(&corrupted);
    assert!(
        corrupted.hits.is_empty(),
        "corrupted FTS must be observable before rebuild"
    );

    recall.rebuild("ma_rebuild".into()).await.unwrap();
    let rebuilt = run_search(&recall, query_for("rebuild_needle")).await;
    assert_no_gaps(&rebuilt);
    assert_eq!(
        hit_fingerprint(&rebuilt),
        expected,
        "rebuild changed Recall search results"
    );
    let rebuilt_rep = fx.representation(PREFIX).await;
    assert_eq!(rebuilt_rep.total_rows, 3);
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn fixed_point_case_fold_and_unicode() {
    let fx = Fixture::open().await;
    fx.create_session("ma_fold", 1_000).await;
    fx.admit_user_turn("ma_fold", "t-upper", "UPPER NEEDLE", 2_000)
        .await;
    fx.admit_user_turn("ma_fold", "t-unicode", "CAFÉ_RECALL sample", 2_010)
        .await;

    let recall = fx.recall(PREFIX);
    for (term, turn) in [("upper needle", "t-upper"), ("CAFÉ_RECALL", "t-unicode")] {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert_eq!(
            hit_keys(&batch),
            BTreeSet::from([("ma_fold".to_string(), turn.to_string())])
        );
        assert_eq!(batch.hits[0].matched_terms, vec![term.to_lowercase()]);
    }
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn substring_coverage_and_saturation_survive_packing() {
    let fx = Fixture::open().await;
    fx.create_session("ma_rank", 1000).await;
    for (i, (turn, text)) in [
        ("short", "maka".to_owned()),
        ("repeat", "maka ".repeat(12_288)),
        (
            "both",
            "优化 content_packs => #8316 maka Cafe\u{301}".to_owned(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let at = 2000 + i as u64 * 10;
        let (_, head, claim) = fx.admit_user_turn("ma_rank", turn, &text, at).await;
        fx.terminate(&claim, head, at + 5).await;
    }
    let recall = fx.recall(PREFIX);
    for term in ["优", "nt_pa", "=>", "#8316", "CAFÉ"] {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert_eq!(
            hit_keys(&batch),
            BTreeSet::from([("ma_rank".into(), "both".into())])
        );
    }
    let batch = run_search(&recall, query_for("maka")).await;
    assert_no_gaps(&batch);
    assert_eq!(batch.hits.len(), 3);
    assert_eq!(batch.hits[0].anchor.turn_id, "repeat");
    assert!((batch.hits[0].score - 2.19009).abs() < 0.0001);
    assert_eq!(batch.hits[1].anchor.turn_id, "short");
    assert!((batch.hits[1].score - 1.687634).abs() < 0.00001);
    let mut query = query_for("maka");
    query.terms.push("8316".into());
    query.limit = Some(1);
    let first = run_search(&recall, query.clone()).await;
    assert_eq!(first.hits[0].anchor.turn_id, "both");
    assert_eq!(first.hits[0].matched_terms, ["maka", "8316"]);
    query.limit = Some(2);
    let second = run_search(&recall, query).await;
    assert_eq!(
        second
            .hits
            .iter()
            .map(|h| h.anchor.turn_id.as_str())
            .collect::<Vec<_>>(),
        ["both", "repeat"]
    );
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn fixed_point_same_turn_deduplicates_rows() {
    let fx = Fixture::open().await;
    fx.create_session("ma_dedup", 1_000).await;
    let (_, head, claim) = fx
        .admit_user_turn("ma_dedup", "t-dedup", "dedup_needle user line", 2_000)
        .await;
    fx.append_assistant_text(
        &claim,
        head,
        "dedup_needle assistant_only_needle line",
        2_100,
    )
    .await;

    let recall = fx.recall(PREFIX);
    let (_batch, rows) = assert_oracle(&fx, &recall, PREFIX, "dedup_needle").await;
    assert_eq!(
        rows.iter()
            .filter(|row| row.body.contains("dedup_needle"))
            .count(),
        2
    );
    let batch = run_search(&recall, query_for("dedup_needle")).await;
    assert_no_gaps(&batch);
    assert_eq!(batch.hits.len(), 1);
    assert_eq!(batch.hits[0].anchor.turn_id, "t-dedup");
    assert!(batch.hits[0].has_more_after);
    assert_eq!(batch.hits[0].messages.len(), 1);
    assert_eq!(
        batch.hits[0].messages[0].message_id,
        batch.hits[0].anchor.message_id
    );
    assert_eq!(
        batch.hits[0].anchor.body, "dedup_needle user line",
        "same-turn dedup must keep the higher-ranked row"
    );

    let (assistant_only, _) = assert_oracle(&fx, &recall, PREFIX, "assistant_only_needle").await;
    assert_eq!(assistant_only.hits.len(), 1);
    assert_eq!(assistant_only.hits[0].anchor.turn_id, "t-dedup");
    assert!(
        assistant_only.hits[0]
            .anchor
            .body
            .contains("assistant_only_needle"),
        "assistant message bodies must be indexed and searchable"
    );

    let mut query = query_for("dedup_needle");
    query.transcript_only = true;
    let transcript = run_search(&recall, query).await;
    assert_no_gaps(&transcript);
    assert!(transcript.hits[0].messages.is_empty());
    assert_eq!(
        hit_keys(&transcript),
        BTreeSet::from([("ma_dedup".to_string(), "t-dedup".to_string())])
    );

    let mut query = query_for("assistant_only_needle");
    query.transcript_only = true;
    let transcript_assistant = run_search(&recall, query).await;
    assert_no_gaps(&transcript_assistant);
    assert_eq!(
        hit_keys(&transcript_assistant),
        BTreeSet::from([("ma_dedup".to_string(), "t-dedup".to_string())])
    );
    assert_eq!(transcript_assistant.hits.len(), 1);
    assert!(
        transcript_assistant.hits[0]
            .anchor
            .body
            .contains("assistant_only_needle"),
        "transcript_only must not hide assistant rows"
    );
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn fixed_point_limit_returns_ranked_prefix() {
    let fx = Fixture::open().await;
    fx.create_session("ma_l1", 1_000).await;
    fx.create_session("ma_l2", 1_100).await;
    fx.admit_user_turn("ma_l1", "t-1", "limit_marker a", 2_000)
        .await;
    fx.admit_user_turn("ma_l1", "t-2", "limit_marker longer text aaa", 2_010)
        .await;
    fx.admit_user_turn("ma_l2", "t-1", "limit_marker b", 2_020)
        .await;

    let recall = fx.recall(PREFIX);
    let (full, _) = assert_oracle(&fx, &recall, PREFIX, "limit_marker").await;
    assert_eq!(full.hits.len(), 3);
    let keys: Vec<(String, String, String)> = full
        .hits
        .iter()
        .map(|hit| {
            (
                hit.session.metadata.id.clone(),
                hit.anchor.turn_id.clone(),
                hit.anchor.message_id.clone(),
            )
        })
        .collect();
    for limit in [1usize, 2] {
        let mut query = query_for("limit_marker");
        query.limit = Some(limit);
        let batch = run_search(&recall, query).await;
        assert_no_gaps(&batch);
        assert_eq!(batch.hits.len(), limit);
        let truncated: Vec<(String, String, String)> = batch
            .hits
            .iter()
            .map(|hit| {
                (
                    hit.session.metadata.id.clone(),
                    hit.anchor.turn_id.clone(),
                    hit.anchor.message_id.clone(),
                )
            })
            .collect();
        assert_eq!(truncated, keys[..limit], "limit must truncate ranked hits");
    }
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn fixed_point_session_scope_and_prefix_isolation() {
    let fx = Fixture::open().await;
    fx.create_session("ma_scope", 1_000).await;
    fx.create_session("ma_other", 1_100).await;
    fx.create_session("mb_foreign", 1_200).await;
    fx.admit_user_turn("ma_scope", "t-1", "scope_marker one", 2_000)
        .await;
    fx.admit_user_turn("ma_scope", "t-2", "scope_marker two", 2_010)
        .await;
    fx.admit_user_turn("ma_other", "t-1", "scope_marker three", 2_020)
        .await;
    fx.admit_user_turn("mb_foreign", "t-1", "scope_marker foreign", 2_030)
        .await;

    let mb_recall = fx.recall("mb_");
    let foreign = run_search(&mb_recall, query_for("scope_marker")).await;
    assert_no_gaps(&foreign);
    assert_eq!(
        hit_keys(&foreign),
        BTreeSet::from([("mb_foreign".to_string(), "t-1".to_string())]),
        "foreign prefix session must be indexed and searchable through its own store"
    );

    let recall = fx.recall(PREFIX);
    let (unscoped, rows) = assert_oracle(&fx, &recall, PREFIX, "scope_marker").await;
    let all_expected = BTreeSet::from([
        ("ma_scope".to_string(), "t-1".to_string()),
        ("ma_scope".to_string(), "t-2".to_string()),
        ("ma_other".to_string(), "t-1".to_string()),
    ]);
    assert_eq!(hit_keys(&unscoped), all_expected);
    assert!(
        unscoped
            .hits
            .iter()
            .all(|hit| hit.session.metadata.id.starts_with(PREFIX))
    );

    let mut scoped_query = query_for("scope_marker");
    scoped_query.session_id = Some("ma_scope".into());
    let scoped = run_search(&recall, scoped_query).await;
    assert_no_gaps(&scoped);
    assert_eq!(
        hit_keys(&scoped),
        expected_turns(&rows, "scope_marker", Some("ma_scope"))
    );
    assert_eq!(
        hit_keys(&scoped),
        BTreeSet::from([
            ("ma_scope".to_string(), "t-1".to_string()),
            ("ma_scope".to_string(), "t-2".to_string()),
        ])
    );

    let mut foreign_query = query_for("scope_marker");
    foreign_query.session_id = Some("mb_foreign".into());
    let error = match recall
        .search(foreign_query, 0, 0, CancellationToken::new())
        .await
    {
        Ok(_) => panic!("foreign session query must fail"),
        Err(error) => error,
    };
    assert!(
        matches!(error, StoreError::SessionNotFound),
        "unexpected error: {error:?}"
    );
    drop(mb_recall);
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn fixed_point_exclude_tail_hides_only_uncovered_turn_rows() {
    let fx = Fixture::open().await;
    fx.create_session("ma_excl", 1_000).await;
    fx.create_session("ma_othercut", 1_100).await;
    fx.admit_user_turn("ma_excl", "t-keep", "exclude_needle keep me", 2_000)
        .await;
    let (_, head, claim) = fx
        .admit_user_turn("ma_excl", "t-cut", "exclude_cut_first user line", 2_010)
        .await;
    fx.append_assistant_text(&claim, head, "exclude_cut_second assistant line", 2_100)
        .await;
    fx.admit_user_turn("ma_excl", "t-later", "exclude_later_third later", 2_200)
        .await;
    fx.admit_user_turn(
        "ma_othercut",
        "t-cut",
        "exclude_cut_second other line",
        2_210,
    )
    .await;

    let recall = fx.recall(PREFIX);
    let (base_first, rows) = assert_oracle(&fx, &recall, PREFIX, "exclude_cut_first").await;
    assert_eq!(
        hit_keys(&base_first),
        BTreeSet::from([("ma_excl".to_string(), "t-cut".to_string())])
    );
    let base_second = run_search(&recall, query_for("exclude_cut_second")).await;
    assert_no_gaps(&base_second);
    assert_eq!(
        hit_keys(&base_second),
        BTreeSet::from([
            ("ma_excl".to_string(), "t-cut".to_string()),
            ("ma_othercut".to_string(), "t-cut".to_string()),
        ])
    );
    let base_later = run_search(&recall, query_for("exclude_later_third")).await;
    assert_no_gaps(&base_later);
    assert_eq!(
        hit_keys(&base_later),
        BTreeSet::from([("ma_excl".to_string(), "t-later".to_string())])
    );

    let first_sequence = rows
        .iter()
        .find(|row| {
            row.session == "ma_excl"
                && row.turn == "t-cut"
                && row.body.contains("exclude_cut_first")
        })
        .expect("cut user row is projected")
        .sequence;
    let second_sequence = rows
        .iter()
        .find(|row| {
            row.session == "ma_excl"
                && row.turn == "t-cut"
                && row.body.contains("exclude_cut_second")
        })
        .expect("cut assistant row is projected")
        .sequence;
    let later_sequence = rows
        .iter()
        .find(|row| row.turn == "t-later" && row.body.contains("exclude_later_third"))
        .expect("later turn row is projected")
        .sequence;
    assert!(first_sequence < second_sequence);
    assert!(second_sequence < later_sequence);

    let boundary = first_sequence.saturating_sub(1);
    let hidden = run_excluded(&recall, "exclude_cut_first", "ma_excl", "t-cut", boundary).await;
    assert!(
        hidden.hits.is_empty(),
        "rows after the coverage boundary must be hidden"
    );
    let scoped = run_excluded(&recall, "exclude_cut_second", "ma_excl", "t-cut", boundary).await;
    assert_eq!(
        hit_keys(&scoped),
        BTreeSet::from([("ma_othercut".to_string(), "t-cut".to_string())]),
        "exclude must not affect another session with the same turn id"
    );
    let later = run_excluded(&recall, "exclude_later_third", "ma_excl", "t-cut", boundary).await;
    assert_eq!(
        hit_keys(&later),
        BTreeSet::from([("ma_excl".to_string(), "t-later".to_string())]),
        "exclude must not hide later turns"
    );

    let covered_first = run_excluded(
        &recall,
        "exclude_cut_first",
        "ma_excl",
        "t-cut",
        first_sequence,
    )
    .await;
    assert_eq!(
        hit_keys(&covered_first),
        BTreeSet::from([("ma_excl".to_string(), "t-cut".to_string())]),
        "row at the coverage boundary must stay visible"
    );
    let partial = run_excluded(
        &recall,
        "exclude_cut_second",
        "ma_excl",
        "t-cut",
        first_sequence,
    )
    .await;
    assert_eq!(
        hit_keys(&partial),
        BTreeSet::from([("ma_othercut".to_string(), "t-cut".to_string())]),
        "uncovered row in the same turn must still be hidden"
    );
    let covered_second = run_excluded(
        &recall,
        "exclude_cut_second",
        "ma_excl",
        "t-cut",
        second_sequence,
    )
    .await;
    assert_eq!(
        hit_keys(&covered_second),
        BTreeSet::from([
            ("ma_excl".to_string(), "t-cut".to_string()),
            ("ma_othercut".to_string(), "t-cut".to_string()),
        ])
    );
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn older_tool_matches_remain_reachable_across_backfill_and_budgeted_pages() {
    struct OldTools;
    impl Statement for OldTools {
        type Value = ();
        type Output = ();
        fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
            c.execute_batch(r#"
                WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2049)
                INSERT INTO agent_recall_messages(namespace_id,sequence,ordinal,run,turn,message,at,role,
                    body,body_bytes,fields_json,internal,attachments,references_json)
                SELECT namespace_id,sequence,i,run,turn,'log-'||i,at+i,'"tool_result"',
                       CAST(CASE i WHEN 1 THEN 'needle needle' ELSE 'needle' END AS BLOB),
                       CASE i WHEN 1 THEN 13 ELSE 6 END,'[]',0,'[]','[]'
                FROM agent_recall_messages CROSS JOIN n WHERE role='"user"';
                CREATE VIRTUAL TABLE agent_recall_terms USING fts5(grams,tokenize='ascii',detail=none,content='',contentless_delete=1);
                INSERT INTO agent_recall_terms(rowid,grams)
                    SELECT -id,'nee eed edl dle' FROM agent_recall_messages WHERE role='"tool_result"';
                INSERT INTO agent_recall_backfill SELECT 0,0,0,MAX(id) FROM agent_recall_messages;
            "#)?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::NONE,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }

    let fx = Fixture::open().await;
    fx.create_session("ma_logs", 1000).await;
    fx.admit_user_turn("ma_logs", "log", "build", 2000).await;
    let recall = fx.recall(PREFIX);
    let ready = run_search(&recall, query_for("build")).await;
    assert_eq!(ready.hits[0].anchor.body, "build");
    let data = fx.root.data_writer().unwrap();
    data.write(OldTools).await.unwrap();
    let query = query_for("needle");
    let before = run_search(&recall, query.clone()).await;
    assert_no_gaps(&before);
    assert_eq!(before.hits[0].anchor.message_id, "log-1");
    assert!(
        maka_agent_state::recall::backfill_step(&data)
            .await
            .unwrap()
    );
    assert_eq!(
        hit_fingerprint(&run_search(&recall, query.clone()).await),
        hit_fingerprint(&before)
    );
    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {}
    let full = run_search(&recall, query.clone()).await;
    assert_eq!(hit_fingerprint(&full), hit_fingerprint(&before));
    assert_eq!(full.next_tool_before, None);
    let mut page = query;
    page.limit = Some(1);
    let first = run_search(&recall, page.clone()).await;
    assert_eq!(first.hits[0].anchor.message_id, "log-2049");
    let mut cursor = first.next_tool_before.expect("older tools");
    loop {
        page.tool_before = Some(cursor);
        let next = run_search(&recall, page.clone()).await;
        assert_no_gaps(&next);
        if let Some(older) = next.next_tool_before {
            assert!(older < cursor);
            cursor = older;
        } else {
            assert_eq!(hit_fingerprint(&next), hit_fingerprint(&full));
            break;
        }
    }
    drop(recall);
    drop(data);
    fx.finish().await;
}

async fn upgrade_mixed_blocks(blocks_per_run: usize) -> (Fixture, Connection) {
    let mut fx = Fixture::open_through(105).await;
    fx.create_session("ma_mixed", 1000).await;
    let turns = [("alpha", "dialog alpha"), ("bravo", "dialog bravo")];
    for (i, (turn, prompt)) in turns.into_iter().enumerate() {
        let at = 2000 + i as u64 * 10000;
        let (_, head, claim) = fx.admit_user_turn("ma_mixed", turn, prompt, at).await;
        fx.terminate(&claim, head, at + 3000).await;
    }
    let root = fx.root.owned_root().unwrap();
    fx.root.shutdown().await.unwrap();
    let db = root
        .canonical_path()
        .join(maka_event_log::root::ROOT_DATABASE);
    {
        let mut conn = Connection::open(&db).unwrap();
        let c = conn.transaction().unwrap();
        c.execute_batch("INSERT INTO agent_recall_heads(owner,session,sequence,digest)
            SELECT ns.owner,ns.session,h.sequence,
                   CASE typeof(h.prefix_digest) WHEN 'blob' THEN 'sha256:'||lower(hex(h.prefix_digest)) ELSE h.prefix_digest END
            FROM agent_session_history h JOIN agent_namespaces ns ON ns.id=h.namespace_id
            ORDER BY h.sequence DESC LIMIT 1").unwrap();
        let runs: Vec<(i64, String, i64)> = c
            .prepare(
                "SELECT namespace_id,run,MIN(sequence) FROM agent_session_history
             GROUP BY namespace_id,run ORDER BY MIN(sequence)",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(runs.len(), 2);
        for block in 0..blocks_per_run {
            for (i, (ns, run, seq)) in runs.iter().enumerate() {
                let (turn, prompt) = turns[i];
                let log = format!("needle timeout => 优 content_packs parseXMLReader {turn}");
                let mut bodies = vec![log.as_str(); 21];
                if block == 0 {
                    bodies.insert(0, prompt);
                }
                let mut raw = (bodies.len() as u32).to_le_bytes().to_vec();
                for &body in &bodies {
                    for value in [body, "[]", "[]"] {
                        raw.extend_from_slice(&(value.len() as u32).to_le_bytes());
                        raw.extend_from_slice(value.as_bytes());
                    }
                }
                let tag = u32::from_le_bytes(Sha256::digest(&raw)[..4].try_into().unwrap());
                c.execute(
                    "INSERT INTO agent_recall_blocks(namespace_id,run,tag,payload) VALUES(?,?,?,?)",
                    params![ns, run, tag, raw],
                )
                .unwrap();
                let id = c.last_insert_rowid();
                for (slot, body) in bodies.into_iter().enumerate() {
                    let ordinal = block * 21 + slot + usize::from(block != 0);
                    let role = if ordinal == 0 {
                        r#""user""#
                    } else {
                        r#""tool_result""#
                    };
                    c.execute(
                        "INSERT INTO agent_recall_messages(
                            namespace_id,sequence,ordinal,run,turn,message,at,role,
                            body,body_bytes,fields_json,internal,attachments,references_json,block_id,block_slot)
                         VALUES(?,?,?,?,?,?,?,?,X'',?,'[]',0,'[]','[]',?,?)",
                        params![ns, seq, ordinal, run, turn, format!("log-{i}-{ordinal}"),
                            2000+i*10000+ordinal, role, body.len(), id, slot],
                    ).unwrap();
                }
                let grams = if block == 0 {
                    "dia ial alo log nee eed edl dle"
                } else {
                    "nee eed edl dle"
                };
                c.execute(
                    "INSERT INTO agent_recall_terms(rowid,grams) VALUES(?,?)",
                    params![id, grams],
                )
                .unwrap();
            }
        }
        c.commit().unwrap();
    }
    (fx.root, fx.store) = Fixture::start(root, 106).await;
    (fx, Connection::open(db).unwrap())
}

#[tokio::test]
async fn mixed_blocks_split_and_merge_before_retirement() {
    let (fx, c) = upgrade_mixed_blocks(1).await;
    let recall = fx.recall(PREFIX);
    let data = fx.root.data_writer().unwrap();
    let state = || -> (bool, bool, i64, i64, i64) {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_recall_backfill),
                EXISTS(SELECT 1 FROM sqlite_schema WHERE name='agent_recall_terms'),
                COUNT(DISTINCT block_id), COUNT(DISTINCT CASE WHEN ordinal=0 THEN block_id END),
                COUNT(DISTINCT CASE WHEN ordinal>0 THEN block_id END) FROM agent_recall_messages",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap()
    };
    assert_eq!(state(), (true, true, 2, 2, 2));
    let mut before = vec![];
    for term in ["dialog", "needle"] {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert_eq!(batch.hits.len(), 2);
        assert!(batch.hits.iter().all(|h| h.anchor.body.contains(term)));
        before.push(hit_fingerprint(&batch));
    }
    assert!(
        maka_agent_state::recall::backfill_step(&data)
            .await
            .unwrap()
    );
    assert_eq!(state(), (true, true, 3, 1, 2));
    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {}
    assert_eq!(state(), (false, false, 3, 1, 2));
    for (term, expected) in ["dialog", "needle"].into_iter().zip(before) {
        let batch = run_search(&recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert_eq!(hit_fingerprint(&batch), expected);
    }
    let rev = fx
        .root
        .get_session::<serde_json::Value>("ma_mixed")
        .await
        .unwrap()
        .unwrap()
        .revision;
    fx.root
        .remove_session_family("ma_mixed", rev)
        .await
        .unwrap();
    fx.store
        .release_removed_session(fx.owner.clone(), "ma_mixed".into())
        .await
        .unwrap();
    for table in [
        "agent_recall_messages",
        "agent_recall_blocks",
        "agent_recall_meta",
        "agent_recall_word_terms",
        "agent_recall_conv_grams",
        "pragma_foreign_key_check",
    ] {
        let count: i64 = c
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    drop(recall);
    drop(data);
    drop(c);
    fx.finish().await;
}

#[tokio::test]
async fn scoped_and_window_tool_scans_spend_each_block_once() {
    let (fx, c) = upgrade_mixed_blocks(100).await;
    drop(c);
    let data = fx.root.data_writer().unwrap();
    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {}
    let recall = fx.recall(PREFIX);
    let mut q = query_for("nt_pa");
    q.terms.push("absent".into());
    q.limit = Some(3);
    q.since = Some(2000);
    q.until = Some(5000);
    let window = run_search(&recall, q.clone()).await;
    assert_no_gaps(&window);
    assert_eq!(window.hits.len(), 1);
    assert_eq!(window.hits[0].anchor.message_id, "log-0-2100");
    assert_eq!(window.next_tool_before, None);
    q.since = None;
    q.until = None;
    q.session_id = Some("ma_mixed".into());
    let first = run_search(&recall, q.clone()).await;
    assert_no_gaps(&first);
    assert_eq!(first.hits.len(), 2);
    assert_eq!(first.hits[0].anchor.message_id, "log-1-2100");
    q.tool_before = Some(first.next_tool_before.expect("20 older blocks"));
    let second = run_search(&recall, q).await;
    assert_no_gaps(&second);
    assert_eq!(second.hits.len(), 2);
    assert_eq!(second.hits[0].anchor.message_id, "log-1-210");
    assert_eq!(second.next_tool_before, None);
    drop(recall);
    drop(data);
    fx.finish().await;
}

#[tokio::test]
async fn tools_keep_literal_terms_but_reject_other_word_fragments() {
    let (fx, c) = upgrade_mixed_blocks(1).await;
    drop(c);
    let data = fx.root.data_writer().unwrap();
    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {}
    let recall = fx.recall(PREFIX);
    for (other, expected) in [
        ("优", vec!["timeout", "优"]),
        ("=>", vec!["timeout", "=>"]),
        ("xml", vec!["timeout", "xml"]),
        ("packs", vec!["timeout", "packs"]),
        ("ime", vec!["timeout"]),
        ("nt_pa", vec!["timeout"]),
    ] {
        let mut q = query_for("timeout");
        q.terms.push(other.into());
        for limit in [Some(1), None] {
            q.limit = limit;
            let batch = run_search(&recall, q.clone()).await;
            assert_no_gaps(&batch);
            assert_eq!(batch.hits.len(), limit.unwrap_or(2));
            for hit in batch.hits {
                assert_eq!(hit.matched_terms, expected);
            }
        }
    }
    drop(recall);
    drop(data);
    fx.finish().await;
}
