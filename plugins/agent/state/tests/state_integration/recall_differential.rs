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
    accounting::Outcome,
    composition::CompositionSurface,
    durable::{
        ExternalTaskId, Fact, FactId, ModelAttemptId, RunId, SCHEMA_VERSION, StepId, Terminal,
        UnixMillis,
    },
    executor::Output,
    history::HistoryRowAddress,
    history_snapshot::{HistoryCut, SnapshotId},
    model::{ModelPart, ModelUsage, TextKind},
    session::ForkPosition,
};
use maka_agent_state::{
    Change, ContentBlob, DriverClaim, Head,
    cold_archive::{FreezeOutcome, freeze_session, is_archived_sync},
    recall::{Batch, ContextWindow, ExcludedTail, Find, RecallStore, SearchQuery},
    session_history::{
        SessionHistory, navigation::SourceFind, snapshot::CaptureRequest, source_tree::SourceTree,
    },
};
use maka_event_log::{
    StoreError,
    connection::Query,
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::operation::OperationCleanup;
use rusqlite::{Connection, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::recall_corpus;
use recall_corpus::{
    Corpus, Fixture, PendingProbe, ProbeSpec, ToolIdentity, Turn, blob, model_turn, step_spec, wire,
};

const PREFIX: &str = "ma_";

impl Fixture {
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

    async fn admit_user_turn(
        &self,
        session: &str,
        turn_id: &str,
        prompt: &str,
        at_ms: u64,
    ) -> (RunId, Head, DriverClaim) {
        self.admit_turn(session, turn_id, prompt, at_ms, None).await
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
    struct SupersedeLaterTools;
    impl Statement for SupersedeLaterTools {
        type Value = ();
        type Output = ();

        fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
            c.execute(
                "INSERT INTO agent_recall_tool_stages(id,namespace_id,sequence,superseded_from_sequence)
                 SELECT id,namespace_id,sequence,sequence FROM agent_recall_messages
                 WHERE ordinal>1 AND message LIKE 'log-%'",
                [],
            )?;
            Ok(Prepared {
                changed: true,
                value: (),
                notification: Notification::NONE,
            })
        }

        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }
    data.write(SupersedeLaterTools).await.unwrap();
    page.tool_before = None;
    let visible = run_search(&recall, page).await;
    assert_no_gaps(&visible);
    assert_eq!(hit_fingerprint(&visible), hit_fingerprint(&full));
    assert_eq!(visible.next_tool_before, None);
    drop(recall);
    drop(data);
    fx.finish().await;
}

async fn upgrade_mixed_blocks(blocks_per_run: usize) -> (Fixture, Connection) {
    let mut fx = Fixture::open_through(105).await;
    let db = fx
        .root
        .owned_root()
        .unwrap()
        .canonical_path()
        .join(maka_event_log::root::ROOT_DATABASE);
    Connection::open(&db)
        .unwrap()
        .execute_batch("ALTER TABLE agent_runs ADD COLUMN realtime INTEGER NOT NULL DEFAULT 0")
        .unwrap();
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
        crate::restore_legacy_run_schema(&c).unwrap();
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
    (fx.root, fx.store) = Fixture::start(root, i64::MAX).await;
    let c = Connection::open(db).unwrap();
    // The v106 backfill fixture synthesizes blocks without matching facts for v107 to replay.
    c.execute("DELETE FROM agent_recall_stage_backfill", [])
        .unwrap();
    (fx, c)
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

async fn executor_turn(
    fx: &Fixture,
    session: &str,
    turn: &str,
    at: u64,
    seed: u64,
) -> (RunId, DriverClaim, Head, ExternalTaskId, Vec<PendingProbe>) {
    use maka_agent_facts::{external_effects::*, tool_call::ToolSettlement, tools::ToolDefinition};

    let activation = Uuid::new_v4().to_string();
    let descriptor = blob(&json!({
        "protocol":"maka.native-executor-task",
        "source":{"executor_id":"external","package_id":"maka.agent.agent","entry_id":"external","activation":activation},
        "payload":{}
    }));
    let backend = serde_json::from_value(json!({
        "kind":"executor", "selection":{"executor":"external","settings":{}}, "descriptor":fx.empty.reference()
    })).unwrap();
    let (run, head, claim) = fx
        .admit_turn(session, turn, "executor-user-probe", at, Some(backend))
        .await;
    let task = ExternalTaskId::new();
    let operation = Uuid::new_v4();
    let key = ExternalEffectKey { task, operation };
    let definition: ToolDefinition = wire(json!({
        "name": "external-probe", "description": "fixture", "inputSchema": {"type": "object"}
    }));
    let def = blob(&definition);
    let effect: StoredExternalEffectDescriptor = wire(json!({
        "schemaVersion": SCHEMA_VERSION, "protocol": "maka.external-host-effect",
        "execution": {"sessionId": session, "turnId": turn, "runId": run},
        "key": key, "origin": {"kind": "external", "task": task, "operation": operation,
            "package_id": "maka.agent.agent", "entry_id": "external", "activation": activation},
        "operationId": format!("external:{task}:{operation}"), "name": definition.name,
        "input": {}, "definitionRef": def.reference(), "catalogDigest": fx.empty.reference().digest,
        "resources": []
    }));
    let effect = blob(&effect);
    let external_term = format!("external-return-probe-{seed}");
    let returned = match seed % 3 {
        0 => blob(&StoredExternalReturn::Failure {
            settlement: ToolSettlement::Failed,
            diagnostic: external_term.clone(),
        }),
        1 => {
            let reply: maka_plugin_core::operation::OperationReply = wire(json!({
                "reference": {
                    "source": {"stateDomain":"a".repeat(64),"deployment":Uuid::from_u128(1),"revision":1},
                    "namespace": [Uuid::from_u128(2)], "export":"tools", "method":"run",
                    "operation": operation, "fingerprint": fx.empty.reference().digest,
                    "recovery":"journal_v1",
                    "contract":{"name":"fixture","version":1,"transport":"local","digest":fx.empty.reference().digest}
                },
                "receipt": {"kind":"recorded", "cleanup":{"kind":"confirmed"},
                    "outcome":{"kind":"returned", "result":{"kind":"failure", "diagnostic":external_term}}}
            }));
            let envelope = serde_json::to_value(&reply).unwrap();
            assert!(envelope.to_string().contains("stateDomain"));
            blob(&StoredExternalReturn::from_output(
                &maka_agent_facts::tool_output::ToolOutput::Operation(Box::new(reply)),
                true,
                &maka_agent_facts::tool_output::DurableToolProjection::Json { value: envelope },
                vec![],
                None,
            ))
        }
        _ => {
            let projection: maka_agent_facts::tool_output::DurableToolProjection = wire(json!({
                "kind":"content",
                "parts":[
                    {"kind":"text","text":external_term},
                    {"kind":"video","video":{"mimeType":"video/mp4","ref":{"kind":"workspace_file","relativePath":"clip.mp4"}}},
                    {"kind":"text","text":"external-video-tail"}
                ]
            }));
            blob(&StoredExternalReturn::from_output(
                &maka_agent_facts::tool_output::ToolOutput::Text("unused".into()),
                false,
                &projection,
                vec![],
                None,
            ))
        }
    };
    let mut corpus = Turn::new(at);
    corpus.push(Fact::ExternalTaskPrepared {
        task,
        descriptor: descriptor.reference().clone(),
        live_workspace: true,
    });
    corpus.push(Fact::ExternalTaskAdmitted { task });
    for event in [
        ExternalEffectEvent::Prepared {
            key,
            descriptor: effect.reference().clone(),
        },
        ExternalEffectEvent::Admitted {
            key,
            approval: None,
        },
        ExternalEffectEvent::CleanupObserved {
            key,
            cleanup: OperationCleanup::Confirmed,
        },
    ] {
        corpus.push(Fact::ExternalEffect { event });
    }
    corpus.observe(
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned {
                key,
                output: returned.reference().clone(),
                finish_turn: false,
            },
        },
        ProbeSpec::new(&external_term),
    );

    let mut index = 0;
    let mut observed = |output| {
        let fact = Fact::ExternalTaskObserved {
            task,
            index,
            output,
            model_time_ms: None,
        };
        index += 1;
        fact
    };
    let start = |tool: &str| Output::ToolStart {
        tool_call_id: tool.into(),
        name: "fixture".into(),
        input: json!({}),
    };
    for tool in ["reused", "stable"] {
        corpus.push(observed(start(tool)));
    }
    let reused = ToolIdentity::Executor(run, task, "reused".into());
    let mut collision = None;
    for i in 0..6 {
        if i == 2 + seed % 3 {
            collision = Some(corpus.push(observed(start("reused"))));
        }
        for tool in ["reused", "stable"] {
            let text = format!("executor-{tool}-result-{i}");
            let probe = ProbeSpec::stage(
                text.clone(),
                ToolIdentity::Executor(run, task, tool.into()),
                2,
            );
            corpus.observe(
                observed(Output::ToolResult {
                    tool_call_id: tool.into(),
                    text,
                    is_error: false,
                    details: None,
                }),
                probe,
            );
        }
    }
    for probe in &mut corpus.probes {
        if probe
            .spec
            .stage
            .as_ref()
            .is_some_and(|(tool, _)| *tool == reused)
        {
            probe.spec.collision_at = Some(collision.unwrap());
        }
    }
    for internal in [true, false] {
        for i in 0..2 {
            let message_id = format!("stream-{internal}");
            let term = format!("stream-{internal}-{i}-probe");
            let text = format!("{term} ");
            let output = if internal {
                Output::ThinkingDelta { message_id, text }
            } else {
                Output::OutputDelta { message_id, text }
            };
            corpus.observe(
                observed(output),
                ProbeSpec {
                    internal,
                    ..ProbeSpec::new(term)
                },
            );
        }
    }
    let mut changes = corpus.changes;
    let effect_changes = changes.split_off(2);
    let head = fx
        .store
        .append(&claim, head, changes, vec![descriptor])
        .await
        .unwrap()
        .head;
    let head = fx
        .store
        .append(&claim, head, effect_changes, vec![def, effect, returned])
        .await
        .unwrap()
        .head;
    (run, claim, head, task, corpus.probes)
}

async fn external_window_run(
    fx: &Fixture,
    session: &str,
    turn: &str,
    at: u64,
) -> (DriverClaim, Head, ExternalTaskId) {
    let activation = Uuid::new_v4().to_string();
    let descriptor = blob(&json!({
        "protocol":"maka.native-executor-task",
        "source":{"executor_id":"external","package_id":"maka.agent.agent","entry_id":"external","activation":activation},
        "payload":{}
    }));
    let backend = serde_json::from_value(json!({
        "kind":"executor", "selection":{"executor":"external","settings":{}}, "descriptor":fx.empty.reference()
    }))
    .unwrap();
    let (_, head, claim) = fx
        .admit_turn(session, turn, "external-window-user", at, Some(backend))
        .await;
    let task = ExternalTaskId::new();
    let head = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: descriptor.reference().clone(),
                        live_workspace: true,
                    },
                    UnixMillis((at + 1) as i64),
                ),
                Change::new(
                    Fact::ExternalTaskAdmitted { task },
                    UnixMillis((at + 2) as i64),
                ),
            ],
            vec![descriptor],
        )
        .await
        .unwrap()
        .head;
    (claim, head, task)
}

async fn append_sealed_external_tail(
    fx: &Fixture,
    claim: &DriverClaim,
    head: Head,
    task: ExternalTaskId,
    message_id: &str,
    base: u64,
) -> (Head, Vec<(u64, String)>) {
    let observed = |index, output, at| {
        Change::new(
            Fact::ExternalTaskObserved {
                task,
                index,
                output,
                model_time_ms: None,
            },
            UnixMillis(at as i64),
        )
    };
    // The first delta is indexed as its own row; the sealed continuation starts at the second.
    let mut changes = vec![observed(
        0,
        Output::OutputDelta {
            message_id: message_id.into(),
            text: "prefixdelta ".into(),
        },
        base,
    )];
    let mut tail = Vec::new();
    for (index, offset, text) in [
        (1, 100, "oracleprobe firsttailtoken "),
        (3, 200, "oracleprobe middletailtoken "),
        (6, 300, "oracleprobe finaltailtoken "),
    ] {
        let at = base + offset;
        let text = text.to_owned();
        changes.push(observed(
            index,
            Output::OutputDelta {
                message_id: message_id.into(),
                text: text.clone(),
            },
            at,
        ));
        tail.push((at, text));
        match index {
            1 => changes.push(observed(
                2,
                Output::ThinkingDelta {
                    message_id: message_id.into(),
                    text: "thinkingleak ".into(),
                },
                at + 50,
            )),
            3 => changes.push(observed(
                4,
                Output::OutputDelta {
                    message_id: format!("{message_id}-other"),
                    text: "messageleak ".into(),
                },
                at + 50,
            )),
            _ => {}
        }
        if index == 3 {
            changes.push(observed(
                5,
                Output::ThinkingDelta {
                    message_id: message_id.into(),
                    text: "thinkingleak2 ".into(),
                },
                at + 75,
            ));
        }
    }
    changes.push(observed(
        7,
        Output::MessageEnd {
            message_id: message_id.into(),
        },
        base + 400,
    ));
    let head = fx
        .store
        .append(claim, head, changes, vec![])
        .await
        .unwrap()
        .head;
    (head, tail)
}

fn window_query(session: &str, term: &str, since: Option<u64>, until: Option<u64>) -> SearchQuery {
    SearchQuery {
        session_id: Some(session.into()),
        since,
        until,
        ..query_for(term)
    }
}

fn expected_sealed_tail(
    tail: &[(u64, String)],
    since: Option<u64>,
    until: Option<u64>,
) -> Option<(String, u64)> {
    let mut body = String::new();
    let mut timestamp = None;
    for (at, text) in tail {
        if since.is_none_or(|since| *at >= since) && until.is_none_or(|until| *at <= until) {
            body.push_str(text);
            timestamp = Some(*at);
        }
    }
    timestamp.map(|timestamp| (body, timestamp))
}

fn assert_sealed_tail(
    fx: &Fixture,
    session: &str,
    task: ExternalTaskId,
    message_id: &str,
    packed: bool,
    expected_bounds: (u64, u64),
) {
    let db = fx
        ._temp
        .path()
        .join("root")
        .join(maka_event_log::root::ROOT_DATABASE);
    let c = Connection::open(db).unwrap();
    let owner = serde_json::to_string(&fx.owner).unwrap();
    let (count, start_at, end_at): (i64, i64, i64) = c
        .query_row(
            "SELECT COUNT(*), COALESCE(MAX(seg.tail_start_at), 0),
                    COALESCE(MAX(seg.tail_end_at), 0)
             FROM agent_recall_external_segments seg
             JOIN agent_namespaces ns ON ns.id = seg.namespace_id
             WHERE ns.owner = ?1 AND ns.session = ?2
               AND seg.task = ?3 AND seg.message_id = ?4 AND seg.is_thinking = 0
               AND seg.sealed = 1
               AND seg.tail_start_sequence IS NOT NULL
               AND seg.tail_end_sequence IS NOT NULL
               AND seg.s0_sequence < seg.tail_start_sequence
               AND seg.tail_start_sequence < seg.tail_end_sequence",
            params![owner, session, task.to_string(), message_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(count, 1, "expected one sealed external tail");
    assert_eq!(
        (start_at, end_at),
        (
            i64::try_from(expected_bounds.0).unwrap(),
            i64::try_from(expected_bounds.1).unwrap()
        ),
        "sealed tail timestamp bounds mismatch"
    );
    let packed_rows: i64 = c
        .query_row(
            "SELECT COUNT(*)
                 FROM agent_recall_messages d
                 JOIN agent_namespaces ns ON ns.id = d.namespace_id
                 JOIN agent_recall_external_segments seg
                   ON seg.namespace_id = d.namespace_id
                  AND seg.run = d.run AND seg.tail_end_sequence = d.sequence
                 WHERE ns.owner = ?1 AND ns.session = ?2
                   AND seg.task = ?3 AND seg.message_id = ?4
                   AND seg.is_thinking = 0 AND seg.sealed = 1
                   AND d.ordinal = 0 AND d.block_id IS NOT NULL
                   AND d.block_slot IS NOT NULL",
            params![owner, session, task.to_string(), message_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        packed_rows,
        i64::from(packed),
        "sealed tail packing mismatch"
    );
}

async fn assert_sealed_window(
    recall: &RecallStore,
    session: &str,
    term: &str,
    since: Option<u64>,
    until: Option<u64>,
    expected: Option<(&str, u64)>,
) -> Vec<HitPrint> {
    let batch = run_search(recall, window_query(session, term, since, until)).await;
    assert_no_gaps(&batch);
    assert_eq!(
        batch.hits.len(),
        usize::from(expected.is_some()),
        "unexpected result for {term:?} in {since:?}..{until:?}"
    );
    if let Some((body, timestamp)) = expected {
        assert_eq!(batch.hits[0].anchor.body, body);
        assert_eq!(batch.hits[0].anchor.timestamp, timestamp);
    }
    hit_fingerprint(&batch)
}

async fn assert_sealed_windows(
    recall: &RecallStore,
    session: &str,
    probe: &str,
    first_only: &str,
    middle_only: &str,
    tail: &[(u64, String)],
) -> Vec<Vec<HitPrint>> {
    assert_eq!(tail.len(), 3);
    let t1 = tail[0].0;
    let t2 = tail[1].0;
    let t3 = tail[2].0;
    let mut fingerprints = Vec::new();
    for (since, until) in [
        (None, None),
        (None, Some(t3)),
        (None, Some(t2)),
        (Some(t1), None),
        (Some(t1), Some(t2)),
        (Some(t1 + 60), Some(t2 - 20)),
        (Some(t1 + 50), Some(t3)),
        (Some(t1 + 50), None),
        (Some(t2), Some(t2)),
        (Some(t3), Some(t3)),
        (Some(t3 + 50), None),
        (None, Some(t1 - 50)),
    ] {
        let expected = expected_sealed_tail(tail, since, until);
        let expected = expected
            .as_ref()
            .map(|(body, timestamp)| (body.as_str(), *timestamp));
        fingerprints
            .push(assert_sealed_window(recall, session, probe, since, until, expected).await);
    }

    fingerprints.push(
        assert_sealed_window(
            recall,
            session,
            first_only,
            Some(t1),
            Some(t1),
            Some((&tail[0].1, t1)),
        )
        .await,
    );
    fingerprints
        .push(assert_sealed_window(recall, session, first_only, Some(t2), Some(t3), None).await);

    fingerprints.push(
        assert_sealed_window(
            recall,
            session,
            middle_only,
            Some(t2),
            Some(t2),
            Some((&tail[1].1, t2)),
        )
        .await,
    );
    fingerprints
        .push(assert_sealed_window(recall, session, middle_only, Some(t1), Some(t1), None).await);

    let t0 = t1 - 100;
    fingerprints.push(
        assert_sealed_window(
            recall,
            session,
            "prefixdelta",
            Some(t0),
            Some(t0),
            Some(("prefixdelta ", t0)),
        )
        .await,
    );
    fingerprints
        .push(assert_sealed_window(recall, session, "prefixdelta", Some(t1), Some(t3), None).await);
    fingerprints
}

#[tokio::test]
async fn sealed_external_segment_windows_preserve_tail_slices() {
    const SESSION: &str = "ma_sealed_external";
    const PROBE: &str = "oracleprobe";
    const MESSAGE_ID: &str = "sealed-window-output";

    let fx = Fixture::open().await;
    fx.create_session(SESSION, 1_000).await;
    let (claim, head, task) =
        external_window_run(&fx, SESSION, "sealed-external-turn", 2_000).await;
    let (head, tail) =
        append_sealed_external_tail(&fx, &claim, head, task, MESSAGE_ID, 3_000).await;
    let recall = fx.recall(PREFIX);

    let batch = run_search(&recall, window_query(SESSION, PROBE, None, None)).await;
    assert_no_gaps(&batch);
    let bounds = (tail[0].0, tail[2].0);
    assert_sealed_tail(&fx, SESSION, task, MESSAGE_ID, false, bounds);
    assert_eq!(fx.representation(PREFIX).await.block_rows, 0);
    let live_fingerprints = assert_sealed_windows(
        &recall,
        SESSION,
        PROBE,
        "firsttailtoken",
        "middletailtoken",
        &tail,
    )
    .await;

    let head = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis(3_500),
                ),
                Change::new(
                    Fact::ExternalTaskClosed {
                        task,
                        outcome: Terminal::Completed,
                        diagnostic: None,
                        final_message: None,
                    },
                    UnixMillis(3_501),
                ),
            ],
            vec![],
        )
        .await
        .unwrap()
        .head;
    fx.terminate(&claim, head, 4_000).await;
    let batch = run_search(&recall, window_query(SESSION, PROBE, None, None)).await;
    assert_no_gaps(&batch);
    assert_sealed_tail(&fx, SESSION, task, MESSAGE_ID, true, bounds);
    let packed = fx.representation(PREFIX).await;
    assert!(packed.block_rows > 0, "terminated run must pack the tail");
    assert!(packed.blocks > 0, "terminated run must create a block");
    let packed_fingerprints = assert_sealed_windows(
        &recall,
        SESSION,
        PROBE,
        "firsttailtoken",
        "middletailtoken",
        &tail,
    )
    .await;
    assert_eq!(
        packed_fingerprints, live_fingerprints,
        "packing changed sealed window hits"
    );

    let data = fx.root.data_writer().unwrap();
    data.write(DropFtsPostings {
        owner: serde_json::to_string(&fx.owner).unwrap(),
        session: SESSION.into(),
    })
    .await
    .unwrap();
    drop(data);
    let batch = run_search(&recall, window_query(SESSION, PROBE, None, None)).await;
    assert_no_gaps(&batch);
    assert!(
        batch.hits.is_empty(),
        "dropped FTS postings must be observable before rebuild"
    );

    recall.rebuild(SESSION.into()).await.unwrap();
    let batch = run_search(&recall, window_query(SESSION, PROBE, None, None)).await;
    assert_no_gaps(&batch);
    assert_sealed_tail(&fx, SESSION, task, MESSAGE_ID, true, bounds);
    let rebuilt_fingerprints = assert_sealed_windows(
        &recall,
        SESSION,
        PROBE,
        "firsttailtoken",
        "middletailtoken",
        &tail,
    )
    .await;
    assert_eq!(
        rebuilt_fingerprints, live_fingerprints,
        "rebuild changed sealed window hits"
    );
    let rebuilt = fx.representation(PREFIX).await;
    assert!(rebuilt.block_rows > 0, "rebuild must preserve packed rows");
    assert!(rebuilt.blocks > 0, "rebuild must preserve packed blocks");
    drop(recall);
    fx.finish().await;
}

#[derive(Debug)]
struct Probe {
    id: FactId,
    seq: u64,
    at: u64,
    turn: String,
    spec: ProbeSpec,
    covered_by: Option<u64>,
    collision_at: Option<u64>,
}

impl Probe {
    fn matches(&self, term: &str, include_internal: bool) -> bool {
        self.spec.term == term
            || include_internal && self.spec.receipt_term.as_deref() == Some(term)
    }

    fn has_unique_stage_marker(&self) -> bool {
        self.spec.term.starts_with("executor-reused-result-")
            || self.spec.term.starts_with("executor-stable-result-")
            || matches!(
                self.spec.term.as_str(),
                "cell-completed-probe" | "host-view-0" | "operation-view-2" | "business-view-2"
            )
    }

    fn matches_snapshot(&self, term: &str, cut: u64, include_internal: bool) -> bool {
        self.seq <= cut && (!self.spec.internal || include_internal) && self.spec.term == term
    }

    fn visible(
        &self,
        probes: &[Self],
        cut: u64,
        query: &SearchQuery,
        include_internal: bool,
    ) -> bool {
        let cut = query
            .exclude
            .as_ref()
            .filter(|tail| tail.turn_id == self.turn)
            .map_or(cut, |tail| cut.min(tail.covered_through));
        self.seq <= cut
            && self.covered_by.is_none_or(|seq| cut < seq)
            && query.since.is_none_or(|since| self.at >= since)
            && query.until.is_none_or(|until| self.at <= until)
            && (!self.spec.internal || include_internal)
            && (!query.transcript_only || self.spec.transcript)
            && (self.collision_at.is_some_and(|seq| seq <= cut)
                || self.spec.stage.as_ref().is_none_or(|(tool, rank)| {
                    !probes.iter().any(|other| {
                        other.seq <= cut
                            && other
                                .spec
                                .stage
                                .as_ref()
                                .is_some_and(|(other_tool, other_rank)| {
                                    other_tool == tool && (other_rank, other.seq) > (rank, self.seq)
                                })
                    })
                }))
    }
}

async fn locate_probes(
    history: &SessionHistory,
    cut: &HistoryCut,
    run: RunId,
    turn: &str,
    pending: Vec<PendingProbe>,
) -> Vec<Probe> {
    let sequence = |id| async move { history.fact_sequence(cut, run, id).await.unwrap().unwrap() };
    let mut probes = Vec::with_capacity(pending.len());
    for PendingProbe { id, at, spec } in pending {
        let covered_by = match spec.covered_by {
            Some(id) => Some(sequence(id).await),
            None => None,
        };
        let collision_at = match spec.collision_at {
            Some(id) => Some(sequence(id).await),
            None => None,
        };
        probes.push(Probe {
            id,
            seq: sequence(id).await,
            at,
            turn: turn.into(),
            spec,
            covered_by,
            collision_at,
        });
    }
    probes
}

fn expected_probes<'a>(
    probes: &'a [Probe],
    cut: &HistoryCut,
    query: &SearchQuery,
    include_internal: bool,
) -> Vec<&'a Probe> {
    probes
        .iter()
        .filter(|p| {
            p.matches(&query.terms[0], include_internal)
                && p.visible(probes, cut.through_sequence, query, include_internal)
        })
        .collect()
}

async fn assert_corpus_search(recall: &RecallStore, head: &HistoryCut, probes: &[Probe]) {
    for term in ["stateDomain", "vm_bound"] {
        let batch = run_search(recall, query_for(term)).await;
        assert_no_gaps(&batch);
        assert!(batch.hits.is_empty(), "{term}");
    }
    for probe in probes {
        let tail = ExcludedTail {
            session_id: head.session.clone(),
            turn_id: probe.turn.clone(),
            covered_through: probe.seq,
        };
        for exclude in [None, Some(tail)] {
            for transcript_only in [false, true] {
                let timed = probe.spec.term.starts_with("stream-")
                    || probe.spec.internal && !probe.spec.transcript;
                let since = timed.then_some(probe.at);
                let until = since;
                let query = SearchQuery {
                    session_id: Some(head.session.clone()),
                    since,
                    until,
                    exclude: exclude.clone(),
                    tool_before: None,
                    transcript_only,
                    ..query_for(&probe.spec.term)
                };
                let matching = expected_probes(probes, head, &query, false);
                let batch = recall
                    .search(query, 1, 1, CancellationToken::new())
                    .await
                    .unwrap();
                assert_no_gaps(&batch);
                let turns: BTreeSet<_> = batch
                    .hits
                    .iter()
                    .map(|hit| hit.anchor.turn_id.as_str())
                    .collect();
                assert_eq!(
                    turns,
                    matching.iter().map(|p| p.turn.as_str()).collect(),
                    "{probe:?}, exclude={}, transcript={transcript_only}",
                    exclude.is_some()
                );
                if probe.has_unique_stage_marker() {
                    let actual: BTreeSet<_> =
                        batch.hits.iter().map(|hit| hit.anchor.fact).collect();
                    assert_eq!(actual, matching.iter().map(|p| p.id).collect(), "{probe:?}");
                }
                for message in batch
                    .hits
                    .iter()
                    .flat_map(|hit| std::iter::once(&hit.anchor).chain(&hit.messages))
                {
                    assert!(
                        !message.body.contains("stateDomain") && !message.body.contains("vm_bound"),
                        "{message:?}"
                    );
                }
            }
        }
    }
}

fn source_find(term: &str, case_sensitive: bool, include_internal: bool) -> SourceFind {
    SourceFind {
        after: None,
        query: term.into(),
        case_sensitive,
        whole_word: false,
        include_internal,
        fields: None,
        transcript_filter: Default::default(),
    }
}

async fn assert_corpus_navigation(
    recall: &RecallStore,
    cut: &HistoryCut,
    probe: &Probe,
    probes: &[Probe],
    snapshot: Option<&SourceTree>,
) {
    let stop = CancellationToken::new();
    for internal in [false, true] {
        let query = query_for(&probe.spec.term);
        let matching = expected_probes(probes, cut, &query, internal);
        let page = recall
            .find_page(
                cut.clone(),
                Find {
                    after: None,
                    query: probe.spec.term.clone(),
                    case_sensitive: true,
                    whole_word: false,
                    include_internal: internal,
                    fields: None,
                    transcript_filter: Default::default(),
                },
                stop.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            !page.matches.is_empty(),
            !matching.is_empty(),
            "find {probe:?}, cut={}, internal={internal}",
            cut.through_sequence
        );
        if probe.has_unique_stage_marker() {
            let actual: BTreeSet<_> = page
                .matches
                .iter()
                .map(|found| {
                    let sequence = found.position.source_sequence;
                    probes
                        .iter()
                        .find(|p| p.seq == sequence)
                        .unwrap_or_else(|| panic!("unexpected find position {sequence}"))
                        .id
                })
                .collect();
            assert_eq!(actual, matching.iter().map(|p| p.id).collect(), "{probe:?}");
        }
        if let Some(tree) = snapshot {
            let page = tree
                .find_page(source_find(&probe.spec.term, true, internal), stop.clone())
                .await
                .unwrap();
            let raw: BTreeSet<_> = probes
                .iter()
                .filter(|p| p.matches_snapshot(&probe.spec.term, cut.through_sequence, internal))
                .map(|p| p.id)
                .collect();
            if probe.spec.term.starts_with("stream-") {
                assert_eq!(
                    !page.matches.is_empty(),
                    !raw.is_empty(),
                    "snapshot {probe:?}"
                );
            } else {
                let actual: BTreeSet<_> = page
                    .matches
                    .iter()
                    .map(|found| {
                        let HistoryRowAddress::Snapshot { fact, .. } = &found.position else {
                            panic!("expected canonical snapshot position: {:?}", found.position);
                        };
                        *fact
                    })
                    .collect();
                assert_eq!(actual, raw, "snapshot {probe:?}, internal={internal}");
            }
            if !internal {
                assert!(page.matches.iter().all(|found| found.field
                    != maka_agent_state::recall::Field::Receipt
                    && !found.preview.contains("stateDomain")
                    && !found.preview.contains("vm_bound")));
            }
        }
    }
    if !probe.spec.term.starts_with("stream-") && !probe.spec.term.starts_with("user-prose-") {
        let context = recall
            .context(
                cut.session.clone(),
                probe.id.to_string(),
                ContextWindow {
                    before: 1,
                    after: 1,
                },
                Some(cut.clone()),
                None,
                stop,
            )
            .await;
        if probe.visible(
            probes,
            cut.through_sequence,
            &query_for(&probe.spec.term),
            false,
        ) {
            let context = context.unwrap_or_else(|e| panic!("context {probe:?}: {e}"));
            assert_eq!(context.anchor.fact, probe.id);
            assert!(context.anchor.body.contains(&probe.spec.term), "{probe:?}");
            assert!(context.messages.iter().all(|m| !m.body.is_empty()
                && !m.body.contains("stateDomain")
                && !m.body.contains("vm_bound")));
            if probe.spec.term.starts_with("model-prose-") && cut.through_sequence > probe.seq + 2 {
                assert_eq!(
                    context.messages.len(),
                    3,
                    "public neighbors around {probe:?}"
                );
                assert_eq!(
                    context.messages[2].role,
                    maka_agent_state::recall::Role::ToolCall
                );
            }
        } else {
            assert!(
                context
                    .err()
                    .is_some_and(|e| e.to_string().contains("Recall anchor not visible")),
                "{probe:?}"
            );
        }
    }
}

async fn assert_search_cut(
    recall: &RecallStore,
    cut: &HistoryCut,
    turn: &str,
    term: &str,
    expected: Option<FactId>,
) {
    let query = SearchQuery {
        session_id: Some(cut.session.clone()),
        exclude: Some(ExcludedTail {
            session_id: cut.session.clone(),
            turn_id: turn.into(),
            covered_through: cut.through_sequence,
        }),
        ..query_for(term)
    };
    let batch = run_search(recall, query).await;
    assert_no_gaps(&batch);
    let actual: Vec<_> = batch.hits.iter().map(|hit| hit.anchor.fact).collect();
    assert_eq!(
        actual.as_slice(),
        expected.as_slice(),
        "{term} at {}",
        cut.through_sequence
    );
}

#[tokio::test]
async fn generated_facts_define_recall_visibility_at_each_storage_boundary() {
    let fx = Fixture::open().await;
    let session = "ma_generated";
    let at = 1_700_000_000_000;
    let data = fx.root.data_writer().unwrap();
    let owner = serde_json::to_string(&fx.owner).unwrap();
    let db_path = fx
        ._temp
        .path()
        .join("root")
        .join(maka_event_log::root::ROOT_DATABASE);
    let recall = fx.recall(PREFIX);
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let stop = CancellationToken::new();
    let mut probes = Vec::new();
    let mut legacy_vm = None;
    let mut completed_probe = None;
    fx.create_session(session, at).await;
    for (i, seed) in [0, 2, 1].into_iter().enumerate() {
        let at = at + i as u64 * 100;
        let turn = format!("model-{seed}");
        let user = format!("user-prose-{seed}");
        let (run, head, claim) = fx.admit_user_turn(session, &turn, &user, at).await;
        let admission = history.capture().await.unwrap();
        let seq = admission.through_sequence;
        let id = history
            .item(&admission, seq)
            .await
            .unwrap()
            .unwrap()
            .recorded
            .id;
        probes.push(Probe {
            id,
            spec: ProbeSpec::new(user),
            seq,
            at,
            turn: turn.clone(),
            covered_by: None,
            collision_at: None,
        });
        let Corpus {
            turn: fixture,
            contents,
            receipt,
            evidenced,
            host_return,
            completed,
        } = model_turn(run, at, seed, fx.empty.reference());
        completed_probe = completed.or(completed_probe);
        assert!(receipt.to_string().contains("stateDomain"));
        let c = Connection::open(&db_path).unwrap();
        for id in evidenced {
            c.execute(
                "INSERT INTO agent_recall_legacy_evidenced(fact_id) VALUES(?)",
                [id.to_string()],
            )
            .unwrap();
        }
        drop(c);
        let head = fx
            .store
            .append(&claim, head, fixture.changes, contents)
            .await
            .unwrap()
            .head;
        let live = history.capture().await.unwrap();
        let mut turn_probes = locate_probes(&history, &live, run, &turn, fixture.probes).await;
        if let Some(index) = turn_probes.iter().position(|p| p.spec.term == "vm_bound") {
            legacy_vm = Some(turn_probes.remove(index));
        }
        let observed = turn_probes
            .iter()
            .find(|p| p.spec.stage.as_ref().is_some_and(|(_, rank)| *rank == 1))
            .unwrap();
        let historical = history.capture_at(observed.seq).await.unwrap();
        assert_corpus_navigation(&recall, &historical, observed, &turn_probes, None).await;
        assert_corpus_navigation(&recall, &live, observed, &turn_probes, None).await;
        if seed == 2 {
            let host = turn_probes.iter().find(|p| p.id == host_return).unwrap();
            let intermediate = history.capture_at(host.seq).await.unwrap();
            for (probe, expected) in [(observed, None), (host, Some(host.id))] {
                assert_search_cut(&recall, &intermediate, &turn, &probe.spec.term, expected).await;
                assert_corpus_navigation(&recall, &intermediate, probe, &turn_probes, None).await;
            }
        }
        probes.extend(turn_probes);
        fx.store
            .append(
                &claim,
                head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic: None,
                    },
                    UnixMillis((at + 90) as i64),
                )],
                vec![],
            )
            .await
            .unwrap();
    }

    let (run, claim, head, task, pending) =
        executor_turn(&fx, session, "executor", at + 300, 104).await;
    let live = history.capture().await.unwrap();
    probes.extend(locate_probes(&history, &live, run, "executor", pending).await);
    let at_marker = |term| probes.iter().find(|p| p.spec.term == term).unwrap();
    let stable = at_marker("executor-stable-result-1");
    let intermediate = history.capture_at(stable.seq).await.unwrap();
    for (term, expected) in [
        ("executor-reused-result-0", None),
        (
            "executor-reused-result-1",
            Some(at_marker("executor-reused-result-1").id),
        ),
        ("executor-stable-result-1", Some(stable.id)),
    ] {
        assert_search_cut(&recall, &intermediate, "executor", term, expected).await;
        assert_corpus_navigation(&recall, &intermediate, at_marker(term), &probes, None).await;
    }
    assert_corpus_search(&recall, &live, &probes).await;
    fx.store
        .append(
            &claim,
            head,
            [
                Fact::ExternalTaskCleanupObserved {
                    task,
                    cleanup: OperationCleanup::Confirmed,
                },
                Fact::ExternalTaskClosed {
                    task,
                    outcome: Terminal::Failed,
                    diagnostic: None,
                    final_message: None,
                },
                Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    diagnostic: None,
                },
            ]
            .into_iter()
            .zip(387..)
            .map(|(fact, offset)| Change::new(fact, UnixMillis((at + offset) as i64)))
            .collect(),
            vec![],
        )
        .await
        .unwrap();
    let head = history.capture().await.unwrap();
    assert!(fx.representation(PREFIX).await.block_rows > 0);
    for rebuild in [false, true] {
        if rebuild {
            recall.rebuild(session.into()).await.unwrap();
            probes.push(legacy_vm.take().unwrap());
        }
        assert_corpus_search(&recall, &head, &probes).await;
        for probe in &probes {
            let cut = history.capture_at(probe.seq).await.unwrap();
            for cut in [&cut, &head] {
                assert_corpus_navigation(&recall, cut, probe, &probes, None).await;
            }
        }
    }
    assert!(matches!(
        freeze_session(&data, owner.clone(), session.into(), at + 40 * 86_400_000)
            .await
            .unwrap(),
        FreezeOutcome::Frozen { .. }
    ));
    assert_corpus_search(&recall, &head, &probes).await;
    {
        let c = Connection::open(&db_path).unwrap();
        assert!(is_archived_sync(&c, &owner, session).unwrap());
        assert!(
            !c.query_row(
                "SELECT recall_slimmed FROM agent_session_archives WHERE session=?",
                [session],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
    }
    let guard = fx
        .root
        .session(session)
        .await
        .unwrap()
        .revision_guard(&data, 1)
        .unwrap();
    let fork = history
        .capture_fork_snapshot(SnapshotId::new(), ForkPosition::End, guard, stop.clone())
        .await
        .unwrap();
    let tree = SourceTree::snapshot(fork.snapshot()).await.unwrap();
    for probe in &probes {
        assert_corpus_navigation(&recall, &head, probe, &probes, Some(&tree)).await;
    }
    for query in ["stateDomain", "vm_bound"] {
        let page = tree
            .find_page(source_find(query, false, false), stop.clone())
            .await
            .unwrap();
        assert!(page.matches.is_empty(), "{query}");
    }
    let completed = probes
        .iter()
        .find(|p| Some(p.id) == completed_probe)
        .unwrap();
    let cut = history.capture_at(completed.seq).await.unwrap();
    let historical = history
        .capture_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: cut.clone(),
            },
            stop,
        )
        .await
        .unwrap();
    let tree = SourceTree::snapshot(&historical).await.unwrap();
    assert_corpus_navigation(&recall, &cut, completed, &probes, Some(&tree)).await;
    fx.finish().await;
}

async fn append_heavy_tool_run(
    fx: &Fixture,
    session: &str,
    turn_id: &str,
    run_idx: usize,
    tool_pairs: usize,
    payload_bytes: usize,
    at_ms: u64,
) -> (RunId, String) {
    use maka_agent_facts::{
        artifact::ToolReturn,
        durable::{AcceptedResult, ToolKey},
        tool_call::ToolSettlement,
        tool_output::{
            AcceptedToolResult, DurableToolProjection, ReturnedToolResult, StoredToolResult,
            ToolOutput,
        },
    };

    let (run, head, claim) = fx
        .admit_user_turn(session, turn_id, &format!("heavy-user-{run_idx}"), at_ms)
        .await;
    let step = StepId::new();
    let surface = blob(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    });
    let request = blob(&step_spec(
        step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
    ));
    let attempt = ModelAttemptId::new();
    let thinking_marker = format!("heavy-thinking-run-{run_idx}");
    let mut changes = vec![
        Change::new(
            Fact::StepPrepared {
                step,
                request: request.reference().clone(),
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
                    text_kind: TextKind::Thinking,
                    text: format!("{thinking_marker} internal reasoning").into(),
                    provider_options: None,
                },
            },
            UnixMillis((at_ms + 4) as i64),
        ),
    ];
    let mut blobs = vec![surface, request];
    let mut next_ts = at_ms + 5;
    let mut obs_index = 1u64;
    let pad = "payload_word ".repeat((payload_bytes / 13).max(1));
    let mut tool_calls = Vec::with_capacity(tool_pairs);
    for i in 0..tool_pairs {
        let call_id = format!("call-{run_idx}-{i}");
        let marker = format!("heavy_tool_{run_idx}_{i}");
        let arg_text = format!("{marker} {pad}");
        let part: ModelPart = wire(json!({
            "kind": "tool_call",
            "call": {
                "id": call_id,
                "name": "shell",
                "input": { "kind": "json", "data": { "cmd": arg_text } },
                "provider_executed": false
            }
        }));
        changes.push(Change::new(
            Fact::ModelObserved {
                attempt,
                index: obs_index,
                continuation: None,
                part,
            },
            UnixMillis(next_ts as i64),
        ));
        obs_index += 1;
        next_ts += 1;
        tool_calls.push((call_id, marker));
    }
    changes.push(Change::new(
        Fact::ModelObserved {
            attempt,
            index: obs_index,
            continuation: None,
            part: ModelPart::Text {
                text_kind: TextKind::Text,
                text: format!("heavy-assistant-answer-{run_idx}").into(),
                provider_options: None,
            },
        },
        UnixMillis(next_ts as i64),
    ));
    next_ts += 1;
    changes.push(Change::new(
        Fact::ModelClosed {
            attempt,
            outcome: Outcome::Success,
            diagnostic: None,
            usage: ModelUsage::default(),
            protocol: json!({}),
        },
        UnixMillis(next_ts as i64),
    ));
    next_ts += 1;
    changes.push(Change::new(
        Fact::ModelCleanupObserved {
            attempt,
            cleanup: OperationCleanup::Confirmed,
        },
        UnixMillis(next_ts as i64),
    ));
    next_ts += 1;
    for (call_id, marker) in tool_calls {
        let tool_key = ToolKey {
            attempt,
            call: call_id,
        };
        changes.push(Change::new(
            wire(json!({
                "kind": "tool_decided",
                "tool": tool_key,
                "decision": {
                    "kind": "approved",
                    "input": fx.empty.reference(),
                    "resources": [],
                    "display": {},
                    "semantics": "parallel"
                }
            })),
            UnixMillis(next_ts as i64),
        ));
        next_ts += 1;
        changes.push(Change::new(
            Fact::ToolAdmitted {
                tool: tool_key.clone(),
            },
            UnixMillis(next_ts as i64),
        ));
        next_ts += 1;
        let result_body = format!("result_{marker} {pad}");
        let returned = blob(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: Vec::new(),
            body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
                output: ToolOutput::Json(json!({ "text": result_body })),
                projection: DurableToolProjection::Text {
                    text: result_body.clone(),
                },
                is_error: false,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            })),
        });
        let accepted = blob(&AcceptedToolResult::Local {
            result: returned.reference().clone(),
        });
        changes.push(Change::new(
            Fact::LocalToolReturned {
                tool: tool_key.clone(),
                result: returned.reference().clone(),
                is_error: false,
                settlement: ToolSettlement::Returned,
                cell_observation: None,
            },
            UnixMillis(next_ts as i64),
        ));
        next_ts += 1;
        changes.push(Change::new(
            Fact::ToolResultAccepted {
                tool: tool_key,
                result: accepted.reference().clone(),
                outcome: AcceptedResult::Succeeded,
            },
            UnixMillis(next_ts as i64),
        ));
        next_ts += 1;
        blobs.push(returned);
        blobs.push(accepted);
    }
    let head = fx
        .store
        .append(&claim, head, changes, blobs)
        .await
        .unwrap()
        .head;
    fx.terminate(&claim, head, next_ts).await;
    (run, thinking_marker)
}

#[tokio::test]
async fn stage_backfill_repacks_internal_thinking_without_zombie_blocks() {
    let fx = Fixture::open().await;
    let session = "ma_thinking_stage_backfill";
    fx.create_session(session, 1_000).await;

    let mut thinking_markers = Vec::new();
    for run_idx in 0..3usize {
        let (_, marker) = append_heavy_tool_run(
            &fx,
            session,
            &format!("turn-{run_idx}"),
            run_idx,
            12,
            256,
            2_000 + (run_idx as u64) * 500,
        )
        .await;
        thinking_markers.push(marker);
    }

    let warmup = fx.recall("ma_thinking_");
    let _ = run_search(&warmup, query_for("heavy-assistant-answer-0")).await;
    drop(warmup);

    let db_path = fx._temp.path().join("root").join("runtime-rust.sqlite");
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let data = fx.root.data_writer().unwrap();

    for clear_head in [false, true] {
        let (old_dialog_blocks, old_tool_blocks, ns_id) = {
            let c = Connection::open(&db_path).unwrap();
            let ns_id: i64 = c
                .query_row(
                    "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                    params![owner_json, session],
                    |r| r.get(0),
                )
                .unwrap();
            let dialog_blocks: BTreeSet<i64> = c
                .prepare(
                    r#"SELECT DISTINCT block_id FROM agent_recall_messages
                       WHERE namespace_id=?1 AND block_id IS NOT NULL
                         AND internal=0 AND role IN ('"user"','"assistant"','"failure"')"#,
                )
                .unwrap()
                .query_map([ns_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let tool_blocks: BTreeSet<i64> = c
                .prepare(
                    r#"SELECT DISTINCT block_id FROM agent_recall_messages
                       WHERE namespace_id=?1 AND block_id IS NOT NULL
                         AND NOT (internal=0 AND role IN ('"user"','"assistant"','"failure"'))"#,
                )
                .unwrap()
                .query_map([ns_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(!dialog_blocks.is_empty());
            assert!(!tool_blocks.is_empty());
            assert!(
                dialog_blocks.is_disjoint(&tool_blocks),
                "dialog and non-dialog rows must not share blocks"
            );
            if clear_head {
                c.execute(
                    "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
                    params![owner_json, session],
                )
                .unwrap();
            }
            c.execute("DELETE FROM agent_recall_stage_backfill", [])
                .unwrap();
            c.execute(
                "INSERT INTO agent_recall_stage_backfill VALUES (0, ?1)",
                [ns_id],
            )
            .unwrap();
            (dialog_blocks, tool_blocks, ns_id)
        };

        while maka_agent_state::recall::backfill_step(&data)
            .await
            .unwrap()
        {}

        {
            let c = Connection::open(&db_path).unwrap();
            let remaining_blocks: BTreeSet<i64> = c
                .prepare("SELECT id FROM agent_recall_blocks WHERE namespace_id=?1")
                .unwrap()
                .query_map([ns_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            for old_tool in &old_tool_blocks {
                assert!(
                    !remaining_blocks.contains(old_tool),
                    "zombie old tool block {old_tool} survived stage backfill (clear_head={clear_head})"
                );
            }
            for old_dialog in &old_dialog_blocks {
                assert!(
                    remaining_blocks.contains(old_dialog),
                    "existing dialog block {old_dialog} must be preserved (clear_head={clear_head})"
                );
            }
            let loose_rows: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM agent_recall_messages WHERE namespace_id=?1 AND block_id IS NULL",
                    [ns_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(loose_rows, 0);
            let sparse_blocks: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM (
                         SELECT block_id, COUNT(*) AS cnt, MAX(block_slot) AS max_slot
                         FROM agent_recall_messages
                         WHERE namespace_id=?1 AND block_id IS NOT NULL
                         GROUP BY block_id
                     ) WHERE max_slot + 1 <> cnt",
                    [ns_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(sparse_blocks, 0);
            let fk_errors: i64 = c
                .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(fk_errors, 0);
        }

        let recall = fx.recall("ma_thinking_");
        let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
        let cut = history.capture().await.unwrap();
        let stop = CancellationToken::new();
        for (run_idx, marker) in thinking_markers.iter().enumerate() {
            let found = recall
                .find_page(
                    cut.clone(),
                    Find {
                        after: None,
                        query: marker.clone(),
                        case_sensitive: true,
                        whole_word: false,
                        include_internal: true,
                        fields: None,
                        transcript_filter: Default::default(),
                    },
                    stop.clone(),
                )
                .await
                .unwrap();
            assert!(
                !found.matches.is_empty(),
                "internal thinking row {marker} must stay readable after stage backfill (clear_head={clear_head})"
            );
            let hidden = recall
                .find_page(
                    cut.clone(),
                    Find {
                        after: None,
                        query: marker.clone(),
                        case_sensitive: true,
                        whole_word: false,
                        include_internal: false,
                        fields: None,
                        transcript_filter: Default::default(),
                    },
                    stop.clone(),
                )
                .await
                .unwrap();
            assert!(hidden.matches.is_empty());

            let batch = run_search(
                &recall,
                query_for(&format!("heavy-assistant-answer-{run_idx}")),
            )
            .await;
            assert_no_gaps(&batch);
            assert_eq!(batch.hits.len(), 1);

            let tool_batch = run_search(
                &recall,
                query_for(&format!("result_heavy_tool_{run_idx}_0")),
            )
            .await;
            assert_no_gaps(&tool_batch);
            assert_eq!(tool_batch.hits.len(), 1);
        }
        drop(recall);
    }

    drop(data);
    fx.finish().await;
}

#[tokio::test]
async fn stage_backfill_avoids_message_btree_page_bloat_on_dbstat() {
    let fx = Fixture::open().await;
    let session = "ma_dbstat_bloat_check";
    fx.create_session(session, 1_000).await;

    for run_idx in 0..8usize {
        append_heavy_tool_run(
            &fx,
            session,
            &format!("turn-{run_idx}"),
            run_idx,
            60,
            3_072,
            2_000 + (run_idx as u64) * 1_000,
        )
        .await;
    }

    let warmup = fx.recall("ma_dbstat_");
    let _ = run_search(&warmup, query_for("heavy-assistant-answer-0")).await;
    drop(warmup);

    let db_path = fx._temp.path().join("root").join("runtime-rust.sqlite");
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let data = fx.root.data_writer().unwrap();

    let (pages_before, pgsize_before, unused_before, ns_id) = {
        let c = Connection::open(&db_path).unwrap();
        c.execute_batch("VACUUM;").unwrap();
        let ns_id: i64 = c
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![owner_json, session],
                |r| r.get(0),
            )
            .unwrap();
        let (pages, pgsize, unused): (i64, i64, i64) = c
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(pgsize), 0), COALESCE(SUM(unused), 0)
                 FROM dbstat WHERE name='agent_recall_messages'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let row_count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM agent_recall_messages WHERE namespace_id=?1",
                [ns_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(row_count >= 1_400, "expected >= 1400 rows, got {row_count}");
        assert!(pages >= 10, "expected multi-page table, got {pages} pages");
        c.execute("DELETE FROM agent_recall_stage_backfill", [])
            .unwrap();
        c.execute(
            "INSERT INTO agent_recall_stage_backfill VALUES (0, ?1)",
            [ns_id],
        )
        .unwrap();
        (pages, pgsize, unused, ns_id)
    };

    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {}

    {
        let c = Connection::open(&db_path).unwrap();
        let (pages_after, pgsize_after, unused_after): (i64, i64, i64) = c
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(pgsize), 0), COALESCE(SUM(unused), 0)
                 FROM dbstat WHERE name='agent_recall_messages'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert!(
            pages_after <= pages_before + 4,
            "stage_backfill must not split agent_recall_messages B-tree pages: before=({pages_before} pages, {pgsize_before}B, {unused_before}B unused), after=({pages_after} pages, {pgsize_after}B, {unused_after}B unused)"
        );
        assert!(
            unused_after * 5 < pgsize_after,
            "agent_recall_messages unused slack must stay below 20%: before=({pages_before} pages, {unused_before}B), after=({pages_after} pages, {pgsize_after}B, {unused_after}B unused)"
        );
        let loose_rows: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM agent_recall_messages WHERE namespace_id=?1 AND block_id IS NULL",
                [ns_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(loose_rows, 0);
    }

    let recall = fx.recall("ma_dbstat_");
    let batch = run_search(&recall, query_for("result_heavy_tool_7_59")).await;
    assert_no_gaps(&batch);
    assert_eq!(batch.hits.len(), 1);
    drop(recall);
    drop(data);
    fx.finish().await;
}

#[tokio::test]
async fn v108_repack_reclaims_zombie_blocks_from_legacy_v107_databases() {
    let fx = Fixture::open().await;
    let session = "ma_v108_zombie_repack";
    fx.create_session(session, 1_000).await;

    let mut thinking_markers = Vec::new();
    for run_idx in 0..4usize {
        let (_, marker) = append_heavy_tool_run(
            &fx,
            session,
            &format!("turn-{run_idx}"),
            run_idx,
            25,
            2_048,
            2_000 + (run_idx as u64) * 1_000,
        )
        .await;
        thinking_markers.push(marker);
    }

    let warmup = fx.recall("ma_v108_");
    let _ = run_search(&warmup, query_for("heavy-assistant-answer-0")).await;
    drop(warmup);

    let db_path = fx._temp.path().join("root").join("runtime-rust.sqlite");
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let data = fx.root.data_writer().unwrap();

    let (zombie_ids, orphan_id, healthy_dialog_ids, healthy_new_tool_ids, bytes_before) = {
        let c = Connection::open(&db_path).unwrap();
        let ns_id: i64 = c
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![owner_json, session],
                |r| r.get(0),
            )
            .unwrap();
        let dialog_ids: BTreeSet<i64> = c
            .prepare(
                r#"SELECT DISTINCT block_id FROM agent_recall_messages
                   WHERE namespace_id=?1 AND block_id IS NOT NULL
                     AND internal=0 AND role IN ('"user"','"assistant"','"failure"')"#,
            )
            .unwrap()
            .query_map([ns_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        type ZombieCandidateRow = (i64, String, i64, i64, Option<i64>, Vec<u8>);
        let zombie_candidates: Vec<ZombieCandidateRow> = c
            .prepare(
                r#"SELECT b.id, b.run, b.tag, b.encoding, b.logical_bytes, b.payload
                   FROM agent_recall_blocks b
                   WHERE b.namespace_id=?1
                     AND EXISTS (
                         SELECT 1 FROM agent_recall_messages m
                         WHERE m.block_id=b.id AND m.internal=1 AND m.role='"assistant"'
                     )
                     AND EXISTS (
                         SELECT 1 FROM agent_recall_messages m
                         WHERE m.block_id=b.id AND m.role IN ('"tool_call"','"tool_result"')
                     )"#,
            )
            .unwrap()
            .query_map([ns_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            zombie_candidates.len() >= 4,
            "expected >= 4 mixed tool+thinking blocks, got {}",
            zombie_candidates.len()
        );

        let insert_raw_block = |c: &Connection, ns_id: i64, run: &str, bodies: &[String]| -> i64 {
            let mut raw = Vec::new();
            raw.extend_from_slice(&(bodies.len() as u32).to_le_bytes());
            for body in bodies {
                for field in [body.as_str(), "[]", "[]"] {
                    let bytes = field.as_bytes();
                    raw.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                    raw.extend_from_slice(bytes);
                }
            }
            let digest = Sha256::digest(&raw);
            let tag = i64::from(u32::from_le_bytes([
                digest[0], digest[1], digest[2], digest[3],
            ]));
            c.execute(
                "INSERT INTO agent_recall_blocks(namespace_id, run, tag, encoding, logical_bytes, payload)
                 VALUES(?1, ?2, ?3, 0, NULL, ?4)",
                params![ns_id, run, tag, raw],
            )
            .unwrap();
            c.last_insert_rowid()
        };

        let mut zombie_ids = BTreeSet::new();
        let mut new_tool_ids = BTreeSet::new();
        let first_run = zombie_candidates[0].1.clone();
        for (old_id, run, _tag, _enc, _logical, _payload) in zombie_candidates {
            zombie_ids.insert(old_id);
            let tool_rows: Vec<(i64, i64)> = c
                .prepare(
                    r#"SELECT id, body_bytes FROM agent_recall_messages
                       WHERE block_id=?1 AND NOT (internal=1 AND role='"assistant"')
                       ORDER BY block_slot"#,
                )
                .unwrap()
                .query_map([old_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let bodies: Vec<String> = tool_rows
                .iter()
                .map(|&(id, body_bytes)| {
                    format!(
                        "repacked-tool-{id}-{}",
                        "t".repeat(body_bytes.clamp(0, 64) as usize)
                    )
                })
                .collect();
            let new_id = insert_raw_block(&c, ns_id, &run, &bodies);
            new_tool_ids.insert(new_id);
            for (slot_idx, &(row_id, _)) in tool_rows.iter().enumerate() {
                c.execute(
                    "UPDATE agent_recall_messages SET block_id=?1, block_slot=?2 WHERE id=?3",
                    params![new_id, slot_idx as i64, row_id],
                )
                .unwrap();
            }
        }
        let orphan_id = insert_raw_block(&c, ns_id, &first_run, &["orphan".repeat(1024)]);

        let bytes_before: i64 = c
            .query_row(
                "SELECT COALESCE(SUM(length(payload)), 0) FROM agent_recall_blocks WHERE namespace_id=?1",
                [ns_id],
                |r| r.get(0),
            )
            .unwrap();

        c.execute_batch(
            "DROP TABLE agent_recall_block_repack;
             DELETE FROM _sqlx_migrations WHERE version=108;",
        )
        .unwrap();
        c.execute_batch(include_str!(
            "../../migrations/0108_recall_repack_zombie_blocks.sql"
        ))
        .unwrap();

        let still_present: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM agent_recall_blocks WHERE id=?1",
                [orphan_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still_present, 1);
        assert!(
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_block_repack)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        );
        (
            zombie_ids,
            orphan_id,
            dialog_ids,
            new_tool_ids,
            bytes_before,
        )
    };

    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {}

    {
        let c = Connection::open(&db_path).unwrap();
        let ns_id: i64 = c
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![owner_json, session],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_block_repack)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        );
        let remaining: BTreeSet<i64> = c
            .prepare("SELECT id FROM agent_recall_blocks WHERE namespace_id=?1")
            .unwrap()
            .query_map([ns_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(!remaining.contains(&orphan_id));
        for z in &zombie_ids {
            assert!(
                !remaining.contains(z),
                "v108 repack must retire zombie block {z}"
            );
        }
        for d in &healthy_dialog_ids {
            assert!(
                remaining.contains(d),
                "v108 repack must leave healthy dialog block {d} untouched"
            );
        }
        for t in &healthy_new_tool_ids {
            assert!(
                remaining.contains(t),
                "v108 repack must leave healthy full tool block {t} untouched"
            );
        }
        let bytes_after: i64 = c
            .query_row(
                "SELECT COALESCE(SUM(length(payload)), 0) FROM agent_recall_blocks WHERE namespace_id=?1",
                [ns_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            bytes_after * 10 < bytes_before * 7,
            "v108 repack must reclaim zombie block payload bytes: before={bytes_before}, after={bytes_after}"
        );
        let fk_errors: i64 = c
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fk_errors, 0);
    }

    let recall = fx.recall("ma_v108_");
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let stop = CancellationToken::new();
    for (run_idx, marker) in thinking_markers.iter().enumerate() {
        let mut after = None;
        let mut matched = false;
        loop {
            let page = recall
                .find_page(
                    cut.clone(),
                    Find {
                        after,
                        query: marker.clone(),
                        case_sensitive: true,
                        whole_word: false,
                        include_internal: true,
                        fields: None,
                        transcript_filter: Default::default(),
                    },
                    stop.clone(),
                )
                .await
                .unwrap();
            if !page.matches.is_empty() {
                matched = true;
                break;
            }
            let Some(next) = page.next_after else {
                break;
            };
            after = Some(next);
        }
        assert!(
            matched,
            "migrated internal thinking row {marker} must stay readable after v108 repack"
        );
        let batch = run_search(
            &recall,
            query_for(&format!("heavy-assistant-answer-{run_idx}")),
        )
        .await;
        assert_no_gaps(&batch);
        assert_eq!(batch.hits.len(), 1);
    }
    drop(recall);
    drop(data);
    fx.finish().await;
}

#[tokio::test]
async fn full_replay_queued_run_admitted_packs_without_duplicate_dead_slots() {
    use maka_agent_facts::{
        input::{DeliveredMessage, MessageInput, RunInput},
        message::{
            MessageDisposition, MessageOrigin, Placement as SubmittedPlacement, RootSourceMessage,
        },
    };
    use maka_agent_state::{
        Admission,
        queue::{
            Consume, Placement as QueuePlacement, PreparedRequest, QueueCommand, QueueEdit,
            RequestId,
        },
    };

    let fx = Fixture::open().await;
    let session = "ma_queued_full_replay";
    fx.create_session(session, 1_000).await;

    let origin = MessageOrigin::Session {
        execution: maka_agent_facts::durable::ExecutionIdentity {
            session_id: "ma_caller_session".into(),
            turn_id: "turn-caller".into(),
            run_id: RunId::new(),
        },
        hop_count: Some(1),
    };
    let prompt_text = "queued-opening-needle-9417";
    let input_text = MessageInput::from(prompt_text.to_string());
    let msg_id = format!("m-queued-{}", Uuid::new_v4());
    let source_msg = RootSourceMessage {
        message: DeliveredMessage {
            message_id: msg_id.clone(),
            submitted_content_digest: input_text.content_digest().unwrap(),
            content: input_text.clone(),
            origin: Some(origin.clone()),
        },
        unprepared_content: input_text.clone(),
        submitted_placement: SubmittedPlacement::NextTurn,
        disposition: MessageDisposition::Followup,
        submitted_intent: None,
        from_channel: false,
    };
    let source_blob = ContentBlob::json(&source_msg).unwrap();
    let expected_source_ref = source_blob.reference().clone();
    let run_input = ContentBlob::json(&RunInput::Message {
        content: input_text,
        request_fingerprint: None,
        source_messages: vec![source_msg],
    })
    .unwrap();
    assert_ne!(
        expected_source_ref.digest,
        run_input.reference().digest,
        "queue source digest must differ from RunInput digest to verify canonical source projection"
    );

    let mut spec = fx.spec(session, "turn-queued-0", run_input.reference().clone());
    spec.trigger = maka_agent_facts::durable::Trigger::Message {
        message_id: msg_id.clone(),
    };
    let queue = fx.store.queue();
    let rev = queue.revision(session.into()).await.unwrap();
    let req_id = RequestId(msg_id.clone());
    queue
        .execute(
            session.into(),
            QueueCommand {
                id: FactId::new(),
                at: UnixMillis(1_500),
                expected_revision: rev,
                edit: QueueEdit::Enqueue {
                    placement: QueuePlacement::Followup,
                    request: Box::new(PreparedRequest {
                        id: req_id.clone(),
                        message_id: msg_id.clone(),
                        enqueue_memory_epoch: None,
                        source: expected_source_ref.clone(),
                        resources: run_input.reference().clone(),
                        spec: spec.clone(),
                        required_tools: Default::default(),
                    }),
                },
            },
            vec![run_input.clone(), source_blob.clone(), fx.empty.clone()],
        )
        .await
        .unwrap();

    let run = RunId::new();
    let consumed_rev = queue.revision(session.into()).await.unwrap();
    let head = fx
        .store
        .admit(
            Admission::with_identity(
                run,
                spec,
                UnixMillis(2_000),
                vec![run_input, fx.empty.clone()],
            )
            .with_queue(Consume {
                session: session.into(),
                expected_revision: consumed_rev,
                requests: vec![req_id],
            }),
        )
        .await
        .unwrap()
        .head;
    let claim = fx.store.claim(run).await.unwrap();
    let head = fx
        .append_assistant_text(&claim, head, "queued-assistant-reply-9417", 2_100)
        .await;
    fx.terminate(&claim, head, 2_200).await;

    let recall = fx.recall("ma_queued_");
    let _ = run_search(&recall, query_for("queued-assistant-reply-9417")).await;
    recall.rebuild(session.into()).await.unwrap();

    let db_path = fx._temp.path().join("root").join("runtime-rust.sqlite");
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    {
        let c = Connection::open(&db_path).unwrap();
        let ns_id: i64 = c
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![owner_json, session],
                |r| r.get(0),
            )
            .unwrap();
        let blocks: Vec<(i64, i64, Option<i64>, Vec<u8>)> = c
            .prepare(
                "SELECT id, encoding, logical_bytes, payload
                 FROM agent_recall_blocks WHERE namespace_id=?1",
            )
            .unwrap()
            .query_map([ns_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(!blocks.is_empty());
        let mut opening_refs_json = None;
        for (block_id, encoding, logical_bytes, payload) in blocks {
            let raw = maka_event_log::content::decode(payload, encoding, logical_bytes).unwrap();
            let slot_count = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as i64;
            let live_count: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM agent_recall_messages WHERE block_id=?1 AND block_id IS NOT NULL",
                    [block_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                slot_count, live_count,
                "block {block_id} has dead duplicate slots after full replay: slot_count={slot_count}, live_count={live_count}"
            );

            let mut cursor = 4usize;
            for slot_idx in 0..slot_count {
                let mut take = || {
                    let len =
                        u32::from_le_bytes(raw[cursor..cursor + 4].try_into().unwrap()) as usize;
                    cursor += 4;
                    let s = std::str::from_utf8(&raw[cursor..cursor + len])
                        .unwrap()
                        .to_owned();
                    cursor += len;
                    s
                };
                let body = take();
                let _fields = take();
                let refs = take();
                if body.contains(prompt_text) {
                    assert_eq!(slot_idx, 0);
                    opening_refs_json = Some(refs);
                }
            }
        }
        let refs_json =
            opening_refs_json.expect("queued opening message must be packed in a block");
        assert!(
            refs_json.contains(&expected_source_ref.digest),
            "queued opening message must preserve queue source ContentRef, got: {refs_json}"
        );
        let origin_json: Option<String> = c
            .query_row(
                r#"SELECT origin_json FROM agent_recall_messages
                   WHERE namespace_id=?1 AND role='"user"' AND ordinal=0"#,
                [ns_id],
                |r| r.get(0),
            )
            .unwrap();
        let stored_origin: MessageOrigin =
            serde_json::from_str(&origin_json.expect("origin_json preserved")).unwrap();
        assert_eq!(stored_origin, origin);
    }

    let hit = run_search(&recall, query_for(prompt_text)).await;
    assert_no_gaps(&hit);
    assert_eq!(hit.hits.len(), 1);
    drop(recall);
    fx.finish().await;
}

#[tokio::test]
async fn source_find_fields_filter_skips_tool_fields_and_preserves_thinking() {
    use maka_agent_state::recall::Field;
    let fx = Fixture::open().await;
    let session = "ma_find_fields_filter";
    fx.create_session(session, 1_000).await;
    let (_, thinking_marker) =
        append_heavy_tool_run(&fx, session, "turn-0", 0, 20, 64, 2_000).await;
    let recall = fx.recall("ma_find_fields_");
    let _ = run_search(&recall, query_for("heavy-assistant-answer-0")).await;
    let history = SessionHistory::new(
        fx.root.data_writer().unwrap(),
        fx.owner.clone(),
        session.into(),
    );
    let cut = history.capture().await.unwrap();
    let tree = SourceTree::live(&history, &cut, None).await.unwrap();
    let stop = CancellationToken::new();
    let displayable = vec![Field::Body, Field::Thinking, Field::FailureMessage];

    // Tool result text is excluded when backend fields filter restricts to displayable fields.
    let mut after = None;
    let mut tool_hits = Vec::new();
    loop {
        let page = tree
            .find_page(
                SourceFind {
                    after,
                    query: "result_".into(),
                    case_sensitive: false,
                    whole_word: false,
                    include_internal: true,
                    fields: Some(displayable.clone()),
                    transcript_filter: Default::default(),
                },
                stop.clone(),
            )
            .await
            .unwrap();
        tool_hits.extend(page.matches);
        if page.next_after.is_none() {
            break;
        }
        after = page.next_after;
    }
    assert!(
        tool_hits.is_empty(),
        "tool result fields must be filtered out on backend"
    );

    // Thinking and assistant body hits are both returned when include_internal=true + displayable fields.
    let thinking_page = tree
        .find_page(
            SourceFind {
                after: None,
                query: thinking_marker,
                case_sensitive: false,
                whole_word: false,
                include_internal: true,
                fields: Some(displayable.clone()),
                transcript_filter: Default::default(),
            },
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(thinking_page.matches.len(), 1);
    assert_eq!(thinking_page.matches[0].field, Field::Thinking);

    let body_page = tree
        .find_page(
            SourceFind {
                after: None,
                query: "heavy-assistant-answer-0".into(),
                case_sensitive: false,
                whole_word: false,
                include_internal: true,
                fields: Some(displayable),
                transcript_filter: Default::default(),
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!(body_page.matches.len(), 1);
    assert_eq!(body_page.matches[0].field, Field::Body);
    drop(recall);
    fx.finish().await;
}
