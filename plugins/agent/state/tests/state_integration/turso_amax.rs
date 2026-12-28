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

//! End-to-end integration tests for the opt-in `turso-amax` Recall backend.

use std::collections::BTreeSet;

use maka_agent_facts::{
    accounting::Outcome,
    composition::CompositionSurface,
    durable::{Fact, FactId, ModelAttemptId, RunId, StepId, Terminal, UnixMillis},
    history::RowPosition,
    model::{ModelPart, ModelUsage, TextKind},
};
use maka_agent_state::{
    Change, ContentBlob, Head,
    recall::{ExcludedTail, Field, FieldSpan, Message, RecallStore, Role, SearchQuery},
    turso_amax::{
        AmaxJournalMode, AmaxRecallRecord, AmaxRecallStore, AmaxStoreConfig, AmaxTierMode,
    },
};
use maka_plugin_core::operation::OperationCleanup;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::recall_corpus::{Fixture, step_spec};

const PREFIX: &str = "ma_";

async fn seed_session_turn(
    fixture: &Fixture,
    session: &str,
    turn_id: &str,
    user_text: &str,
    assistant_text: &str,
    at_ms: u64,
) {
    fixture
        .root
        .create_session(
            session,
            &format!("fp-{session}"),
            &json!({ "title": session, "labels": [], "pinned": false }),
            at_ms,
        )
        .await
        .unwrap();
    let (_run, head, claim) = fixture
        .admit_turn(session, turn_id, user_text, at_ms, None)
        .await;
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
        fixture.empty.reference().clone(),
    ))
    .unwrap();
    let attempt = ModelAttemptId::new();
    let head: Head = fixture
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
                            text: assistant_text.into(),
                            provider_options: None,
                        },
                    },
                    UnixMillis((at_ms + 4) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: Outcome::Success,
                        usage: ModelUsage::default(),
                        protocol: json!({"model": "mock-model"}),
                        diagnostic: None,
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
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((at_ms + 7) as i64),
                ),
            ],
            vec![surface, req],
        )
        .await
        .unwrap()
        .head;
    assert!(head.revision > 0);
}

#[tokio::test]
async fn amax_recall_mirrors_live_maka_sqlite_root_and_matches_search() {
    let fixture = Fixture::open().await;
    let large_output = "repeat_tool_payload_segment_0123456789 ".repeat(220);

    seed_session_turn(
        &fixture,
        "ma_s1",
        "turn_1",
        "排查 wal_checkpoint 写放大和压缩率问题",
        &format!("Fixed camelCaseToken and snake_case_symbol in storage layer. {large_output}"),
        1_000,
    )
    .await;
    seed_session_turn(
        &fixture,
        "ma_s2",
        "turn_2",
        "Check sqlite_recall_index latency and 索引剪枝性能",
        &format!("Verified BloomFilterPruning and 压缩率 improvement. {large_output}"),
        5_000,
    )
    .await;

    let recall = RecallStore::new(
        fixture.root.data_writer().unwrap(),
        fixture.owner.clone(),
        PREFIX.into(),
    )
    .unwrap();
    let stop = CancellationToken::new();

    // Ensure SQLite recall index is caught up on both sessions before mirroring.
    let baseline = recall
        .search(
            SearchQuery {
                terms: vec!["压缩率".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(20),
                transcript_only: false,
                tool_before: None,
            },
            0,
            0,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(baseline.hits.len(), 2);

    let amax_dir = tempfile::tempdir().unwrap();
    let amax = AmaxRecallStore::open(
        amax_dir.path().join("maka_recall.db"),
        AmaxStoreConfig {
            tier: AmaxTierMode::Cold,
            journal: AmaxJournalMode::WalTier0,
            hot_bytes: 1024 * 1024,
            leaf_bytes: 32 * 1024,
            spill_bytes: 4096,
            compact_runs: 4,
            bg_flush: false,
        },
    )
    .unwrap();

    let mirrored = amax
        .mirror_from_data_writer(&fixture.root.data_writer().unwrap())
        .await
        .unwrap();
    assert!(mirrored >= 4, "expected at least 4 mirrored messages");
    amax.checkpoint_truncate().unwrap();

    // Verify search parity across CJK, snake_case, camelCase, session filter, and time window.
    let queries = vec![
        SearchQuery {
            terms: vec!["压缩率".into()],
            session_id: None,
            since: None,
            until: None,
            exclude: None,
            limit: Some(20),
            transcript_only: false,
            tool_before: None,
        },
        SearchQuery {
            terms: vec!["snake_case_symbol".into()],
            session_id: None,
            since: None,
            until: None,
            exclude: None,
            limit: Some(20),
            transcript_only: false,
            tool_before: None,
        },
        SearchQuery {
            terms: vec!["BloomFilterPruning".into()],
            session_id: Some("ma_s2".into()),
            since: Some(4_000),
            until: Some(6_000),
            exclude: None,
            limit: Some(20),
            transcript_only: false,
            tool_before: None,
        },
        SearchQuery {
            terms: vec!["压缩率".into()],
            session_id: Some("ma_s1".into()),
            since: None,
            until: None,
            exclude: Some(ExcludedTail {
                session_id: "ma_s1".into(),
                turn_id: "turn_1".into(),
                covered_through: 0,
            }),
            limit: Some(20),
            transcript_only: false,
            tool_before: None,
        },
    ];

    for q in queries {
        let sqlite_batch = recall.search(q.clone(), 0, 0, stop.clone()).await.unwrap();
        let amax_hits = amax.search(&q).unwrap();
        let sqlite_ids: BTreeSet<_> = sqlite_batch
            .hits
            .iter()
            .map(|h| h.anchor.message_id.clone())
            .collect();
        let amax_ids: BTreeSet<_> = amax_hits
            .iter()
            .map(|h| h.message.message_id.clone())
            .collect();
        assert_eq!(
            amax_ids, sqlite_ids,
            "search parity mismatch for {:?}",
            q.terms
        );
    }

    // Verify hybrid `amax_match + GROUP BY` role aggregation.
    let roles = amax.role_counts(Some("压缩率")).unwrap();
    assert_eq!(roles.values().sum::<u64>(), 2);

    // Verify CAS sidecar captured the repeated >4 KiB tool payload.
    let fp = amax.footprint().unwrap();
    assert!(fp.amax_bytes > 0);
    assert!(fp.cas_bytes > 0, "expected >4 KiB payload spill into CAS");
    assert!(fp.inv_bytes > 0, "expected 3-tier inverted index sidecar");
    assert!(fp.flt_bytes > 0, "expected leaf filter sidecar");

    fixture.root.shutdown().await.unwrap();
}

fn synthetic_record(
    session_id: &str,
    sequence: u64,
    timestamp: u64,
    role: Role,
    body: String,
    effort: Option<&str>,
) -> AmaxRecallRecord {
    let message = Message {
        fact: FactId::new(),
        message_id: format!("msg_{session_id}_{sequence}"),
        position: RowPosition {
            source_sequence: sequence,
            item_index: 0,
        },
        run: RunId::new(),
        turn_id: format!("turn_{sequence}"),
        timestamp,
        role,
        body,
        attachments: Vec::new(),
        references: Vec::new(),
        fields: vec![FieldSpan {
            field: Field::Body,
            start: 0,
            end: 4,
            internal: false,
        }],
        origin: None,
    };
    let mut rec = AmaxRecallRecord::from_message("owner_a", session_id, false, true, &message);
    if let Some(level) = effort {
        rec.extra = Some(json!({ "effort": level }));
    }
    rec
}

#[test]
fn amax_recall_wal_tier0_and_mvcc_reopen_persistence_and_compaction() {
    for (journal, tier) in [
        (AmaxJournalMode::WalTier0, AmaxTierMode::Warm),
        (AmaxJournalMode::WalTier0, AmaxTierMode::Cold),
        (AmaxJournalMode::Mvcc, AmaxTierMode::Warm),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("recall.db");
        let cfg = AmaxStoreConfig {
            tier,
            journal,
            hot_bytes: 256 * 1024,
            leaf_bytes: 32 * 1024,
            spill_bytes: 1024,
            compact_runs: 3,
            bg_flush: false,
        };

        let store = AmaxRecallStore::open(&db_path, cfg.clone()).unwrap();
        let repeated_big = "duplicated_tool_stdout_chunk ".repeat(120);
        for i in 1..=6u64 {
            let rec = synthetic_record(
                &format!("ma_sess_{}", i % 2),
                i,
                10_000 + i * 100,
                if i % 2 == 0 {
                    Role::Assistant
                } else {
                    Role::User
                },
                format!("Turn {i} 缓存命中率 camelToken{i} {repeated_big}"),
                (i == 4).then_some("high"),
            );
            store.upsert_records(&[rec]).unwrap();
        }
        // Reopen BEFORE explicit flush to verify Tier-0 WAL / MVCC crash-safe persistence.
        drop(store);

        let reopened = AmaxRecallStore::open(&db_path, cfg.clone()).unwrap();
        let hits = reopened
            .search(&SearchQuery {
                terms: vec!["缓存命中率".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(20),
                transcript_only: true,
                tool_before: None,
            })
            .unwrap();
        assert_eq!(hits.len(), 6, "journal={journal:?} tier={tier:?}");

        reopened.flush().unwrap();
        let deleted = reopened.delete_session("owner_a", "ma_sess_0").unwrap();
        assert_eq!(deleted, 3);
        reopened.compact().unwrap();
        reopened.checkpoint_truncate().unwrap();
        drop(reopened);

        let final_store = AmaxRecallStore::open(&db_path, cfg).unwrap();
        let remaining = final_store
            .search(&SearchQuery {
                terms: vec!["缓存命中率".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(20),
                transcript_only: true,
                tool_before: None,
            })
            .unwrap();
        assert_eq!(remaining.len(), 3);
        assert!(remaining.iter().all(|h| h.session_id == "ma_sess_1"));
    }
}

#[test]
fn amax_recall_bloom_snarf_pruning_and_unindexed_json_path() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("pruning.db");
    let store = AmaxRecallStore::open(
        &db_path,
        AmaxStoreConfig {
            tier: AmaxTierMode::Warm,
            journal: AmaxJournalMode::WalTier0,
            hot_bytes: 0,
            leaf_bytes: 8 * 1024,
            spill_bytes: 4096,
            compact_runs: 8,
            bg_flush: false,
        },
    )
    .unwrap();

    // Generate enough records across 8 sessions to span multiple leaves.
    let mut batch = Vec::new();
    for s in 0..8u64 {
        for seq in 1..=30u64 {
            let ts = (s + 1) * 100_000 + seq * 10;
            let payload = "padding_json_field_content ".repeat(10);
            let effort = (s == 5 && seq == 17).then_some("xhigh");
            batch.push(synthetic_record(
                &format!("ma_prune_s{s}"),
                seq,
                ts,
                Role::Assistant,
                format!("session {s} seq {seq} rare_error_code_{s}_{seq} {payload}"),
                effort,
            ));
        }
    }
    store.upsert_records(&batch).unwrap();
    store.checkpoint_truncate().unwrap();

    // 1. BlockedBloom point miss must prune every leaf.
    AmaxRecallStore::take_stats();
    let miss = store.find_by_session("ma_nonexistent_session").unwrap();
    let miss_stats = AmaxRecallStore::take_stats();
    assert!(miss.is_empty());
    assert!(miss_stats.leaves_probed > 1, "expected multi-leaf table");
    assert_eq!(
        miss_stats.leaves_pruned_by_flt, miss_stats.leaves_probed,
        "BlockedBloom should prune 100% of leaves on miss"
    );

    // 2. BlockedBloom point hit must prune non-matching leaves.
    AmaxRecallStore::take_stats();
    let hit = store.find_by_session("ma_prune_s3").unwrap();
    let hit_stats = AmaxRecallStore::take_stats();
    assert_eq!(hit.len(), 30);
    assert!(hit_stats.leaves_pruned_by_flt > 0);

    // 3. SNARF integer range query must prune leaves outside the timestamp window.
    AmaxRecallStore::take_stats();
    let range = store.find_in_time_range(600_050, 600_120).unwrap();
    let range_stats = AmaxRecallStore::take_stats();
    assert_eq!(range.len(), 8);
    assert!(range_stats.leaves_pruned_by_flt > 0);

    // 4. Unindexed sparse JSON path query works with zero schema migration.
    let sparse = store
        .query_unindexed_json_path("$.extra.effort", "xhigh")
        .unwrap();
    assert_eq!(sparse.len(), 1);
    assert_eq!(sparse[0].session_id, "ma_prune_s5");
    assert_eq!(sparse[0].sequence, 17);
}
