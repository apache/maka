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
    recall::{
        ContextWindow, ExcludedTail, Field, FieldSpan, Message, RecallStore, Role, SearchQuery,
    },
    turso_amax::{
        AmaxEnvConfig, AmaxJournalMode, AmaxRecallRecord, AmaxRecallStore, AmaxStoreConfig,
        AmaxTierMode, EXPERIMENTAL_TURSO_AMAX_ENV, EXPERIMENTAL_TURSO_AMAX_JOURNAL_ENV,
        EXPERIMENTAL_TURSO_AMAX_MODE_ENV, EXPERIMENTAL_TURSO_AMAX_PATH_ENV, HybridRecallStore,
        RecallRoute,
    },
};
use maka_event_log::{StoreError, connection::Query};
use maka_plugin_core::operation::OperationCleanup;
use rusqlite::Connection as SqliteConnection;
use serde_json::json;
use std::sync::Arc;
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

    // 5. Session-scoped `search()` pushes BOTH `.inv` recall AND `.flt` BlockedBloom
    //    `session_id` pruning into a single `Insn::AmaxFilter` query (no N+1 point fetches).
    AmaxRecallStore::take_stats();
    let scoped_hits = store
        .search(&SearchQuery {
            terms: vec!["padding_json_field_content".into()],
            limit: Some(50),
            session_id: Some("ma_prune_s7".into()),
            since: None,
            until: None,
            exclude: None,
            transcript_only: false,
            tool_before: None,
        })
        .unwrap();
    let scoped_stats = AmaxRecallStore::take_stats();
    assert_eq!(scoped_hits.len(), 30);
    assert!(
        scoped_hits.iter().all(|h| h.session_id == "ma_prune_s7"),
        "all hits must belong to ma_prune_s7"
    );
    assert!(
        scoped_stats.leaves_pruned_by_flt > 0,
        "expected BlockedBloom leaf pruning during session-scoped search: {scoped_stats:?}"
    );
}

async fn count_sqlite_recall_rows(fixture: &Fixture, session: &str) -> i64 {
    struct CountRows {
        owner: String,
        session: String,
    }
    impl Query for CountRows {
        type Output = i64;
        fn execute(self, c: &SqliteConnection) -> Result<Self::Output, StoreError> {
            let count: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_messages m
                 JOIN agent_namespaces ns ON ns.id = m.namespace_id
                 WHERE ns.owner = ?1 AND ns.session = ?2",
                rusqlite::params![self.owner, self.session],
                |row| row.get(0),
            )?;
            Ok(count)
        }
    }
    fixture
        .root
        .data_writer()
        .unwrap()
        .query(CountRows {
            owner: serde_json::to_string(&fixture.owner).unwrap(),
            session: session.to_owned(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn hybrid_recall_routes_legacy_sqlite_and_new_amax_sessions_compatibly() {
    let fixture = Fixture::open().await;

    // 1. Old session lives exclusively in stock SQLite RecallStore.
    seed_session_turn(
        &fixture,
        "ma_legacy_1",
        "turn_old",
        "Legacy session discussing 兼容路由 and hybrid_storage_engine",
        "Old SQLite reply referencing 兼容路由.",
        1_000,
    )
    .await;

    // 2. New session exists in session_control (RootStore) for canonical metadata,
    //    but its Recall rows are written exclusively to Turso AMAX (zero SQLite recall rows).
    fixture
        .root
        .create_session(
            "ma_amax_new_1",
            "fp-ma_amax_new_1",
            &json!({ "title": "New AMAX Session", "labels": [], "pinned": false }),
            2_000,
        )
        .await
        .unwrap();

    let legacy = RecallStore::new(
        fixture.root.data_writer().unwrap(),
        fixture.owner.clone(),
        PREFIX.into(),
    )
    .unwrap();
    let amax_dir = tempfile::tempdir().unwrap();
    let amax = Arc::new(
        AmaxRecallStore::open(
            amax_dir.path().join("hybrid.db"),
            AmaxStoreConfig {
                tier: AmaxTierMode::Warm,
                journal: AmaxJournalMode::Mvcc,
                hot_bytes: 256 * 1024,
                leaf_bytes: 32 * 1024,
                spill_bytes: 4096,
                compact_runs: 4,
                bg_flush: false,
            },
        )
        .unwrap(),
    );
    let hybrid = HybridRecallStore::new(legacy, amax).unwrap();

    let new_records = vec![
        synthetic_record(
            "ma_amax_new_1",
            1,
            2_100,
            Role::User,
            "Opening context message before target".into(),
            None,
        ),
        synthetic_record(
            "ma_amax_new_1",
            2,
            2_200,
            Role::Assistant,
            "New session stored in Turso AMAX discussing 兼容路由 and hybrid_storage_engine".into(),
            Some("high"),
        ),
        synthetic_record(
            "ma_amax_new_1",
            3,
            2_300,
            Role::User,
            "Follow-up context message after target".into(),
            None,
        ),
    ];
    let target_msg_id = new_records[1].message_id.clone();
    hybrid
        .ingest_session_messages("ma_amax_new_1", &new_records, 2_300)
        .unwrap();

    // Verify per-session routing and zero SQLite bloat for the new AMAX session.
    assert_eq!(
        hybrid.route_for("ma_legacy_1").unwrap(),
        RecallRoute::LegacySqlite
    );
    assert_eq!(
        hybrid.route_for("ma_amax_new_1").unwrap(),
        RecallRoute::TursoAmax
    );
    assert_eq!(count_sqlite_recall_rows(&fixture, "ma_amax_new_1").await, 0);

    let stop = CancellationToken::new();

    // Single-session read: legacy goes to SQLite, new goes to Turso AMAX with context window.
    let legacy_only = hybrid
        .search(
            SearchQuery {
                terms: vec!["兼容路由".into()],
                session_id: Some("ma_legacy_1".into()),
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: false,
                tool_before: None,
            },
            1,
            1,
            stop.clone(),
        )
        .await
        .unwrap();
    assert!(!legacy_only.hits.is_empty());
    assert!(
        legacy_only
            .hits
            .iter()
            .all(|h| h.session.metadata.id == "ma_legacy_1")
    );

    let amax_only = hybrid
        .search(
            SearchQuery {
                terms: vec!["兼容路由".into()],
                session_id: Some("ma_amax_new_1".into()),
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: false,
                tool_before: None,
            },
            1,
            1,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(amax_only.hits.len(), 1);
    assert_eq!(amax_only.hits[0].session.metadata.id, "ma_amax_new_1");
    assert_eq!(
        amax_only.hits[0].session.metadata.configuration["title"],
        "New AMAX Session"
    );
    assert_eq!(amax_only.hits[0].messages.len(), 3);
    assert!(!amax_only.hits[0].has_more_before);
    assert!(!amax_only.hits[0].has_more_after);

    // Cross-session compatible read transparently merges BOTH old SQLite and new AMAX hits.
    let combined = hybrid
        .search(
            SearchQuery {
                terms: vec!["hybrid_storage_engine".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(20),
                transcript_only: false,
                tool_before: None,
            },
            1,
            1,
            stop.clone(),
        )
        .await
        .unwrap();
    let sessions: BTreeSet<_> = combined
        .hits
        .iter()
        .map(|h| h.session.metadata.id.clone())
        .collect();
    assert!(
        sessions.contains("ma_legacy_1"),
        "missing legacy SQLite hit"
    );
    assert!(sessions.contains("ma_amax_new_1"), "missing new AMAX hit");

    // Context read routes cleanly to both engines.
    let amax_ctx = hybrid
        .context(
            "ma_amax_new_1".into(),
            target_msg_id,
            ContextWindow {
                before: 1,
                after: 1,
            },
            None,
            None,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(amax_ctx.messages.len(), 3);
    assert_eq!(
        amax_ctx.session.metadata.configuration["title"],
        "New AMAX Session"
    );

    let legacy_anchor = legacy_only.hits[0].anchor.message_id.clone();
    let legacy_ctx = hybrid
        .context(
            "ma_legacy_1".into(),
            legacy_anchor,
            ContextWindow {
                before: 1,
                after: 1,
            },
            None,
            None,
            stop,
        )
        .await
        .unwrap();
    assert_eq!(legacy_ctx.session.metadata.id, "ma_legacy_1");

    fixture.root.shutdown().await.unwrap();
}

#[tokio::test]
async fn hybrid_recall_gradual_session_migration_and_lossless_rollback() {
    let fixture = Fixture::open().await;
    seed_session_turn(
        &fixture,
        "ma_migrate_1",
        "turn_m1",
        "渐进迁移测试 progressive_migration_token",
        "Answer verifying lossless rollback from AMAX back to SQLite.",
        3_000,
    )
    .await;

    let legacy = RecallStore::new(
        fixture.root.data_writer().unwrap(),
        fixture.owner.clone(),
        PREFIX.into(),
    )
    .unwrap();
    let amax_dir = tempfile::tempdir().unwrap();
    let amax = Arc::new(
        AmaxRecallStore::open(
            amax_dir.path().join("migrate.db"),
            AmaxStoreConfig {
                tier: AmaxTierMode::Cold,
                journal: AmaxJournalMode::WalTier0,
                hot_bytes: 256 * 1024,
                leaf_bytes: 32 * 1024,
                spill_bytes: 4096,
                compact_runs: 4,
                bg_flush: false,
            },
        )
        .unwrap(),
    );
    let hybrid = HybridRecallStore::new(legacy, amax).unwrap();
    let stop = CancellationToken::new();

    // Migrate the legacy session into Cold AMAX and reclaim heavy SQLite recall rows.
    let migrated = hybrid
        .migrate_legacy_session("ma_migrate_1", 4_000, true, stop.clone())
        .await
        .unwrap();
    assert!(migrated >= 2);
    assert_eq!(
        hybrid.route_for("ma_migrate_1").unwrap(),
        RecallRoute::TursoAmax
    );
    assert_eq!(
        count_sqlite_recall_rows(&fixture, "ma_migrate_1").await,
        0,
        "migrated session's derived SQLite recall rows should be reclaimed"
    );

    // Cross-session search still returns the migrated session from AMAX AND does not
    // trigger spurious SQLite re-hydration.
    let after_migrate = hybrid
        .search(
            SearchQuery {
                terms: vec!["progressive_migration_token".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: false,
                tool_before: None,
            },
            0,
            1,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(after_migrate.hits.len(), 1);
    assert_eq!(after_migrate.hits[0].session.metadata.id, "ma_migrate_1");
    assert_eq!(
        count_sqlite_recall_rows(&fixture, "ma_migrate_1").await,
        0,
        "watermark should prevent legacy search from re-indexing migrated session"
    );

    // Lossless rollback restores derived SQLite recall directly from authoritative agent_facts.
    hybrid
        .rollback_session_to_legacy("ma_migrate_1")
        .await
        .unwrap();
    assert_eq!(
        hybrid.route_for("ma_migrate_1").unwrap(),
        RecallRoute::LegacySqlite
    );
    assert!(count_sqlite_recall_rows(&fixture, "ma_migrate_1").await >= 2);

    let after_rollback = hybrid
        .search(
            SearchQuery {
                terms: vec!["progressive_migration_token".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: false,
                tool_before: None,
            },
            0,
            1,
            stop,
        )
        .await
        .unwrap();
    assert_eq!(after_rollback.hits.len(), 1);
    assert_eq!(after_rollback.hits[0].session.metadata.id, "ma_migrate_1");

    fixture.root.shutdown().await.unwrap();
}

#[tokio::test]
async fn hybrid_recall_experimental_env_gate_defaults_off_and_respects_overrides() {
    let fixture = Fixture::open().await;
    seed_session_turn(
        &fixture,
        "ma_env_legacy",
        "turn_env",
        "Experimental feature gate verification env_gate_token",
        "Default path stays 100% on SQLite.",
        5_000,
    )
    .await;

    let dir = tempfile::tempdir().unwrap();
    let default_amax_path = dir.path().join("should_not_exist.db");

    // 1. Unset env var: defaults OFF, never creates sidecar DB, legacy reads still work,
    //    and AMAX write/migration calls fail closed.
    let disabled_cfg = AmaxEnvConfig::from_lookup(|_| None).unwrap();
    assert!(!disabled_cfg.enabled);
    let legacy = RecallStore::new(
        fixture.root.data_writer().unwrap(),
        fixture.owner.clone(),
        PREFIX.into(),
    )
    .unwrap();
    let disabled_store =
        HybridRecallStore::from_env_config(legacy.clone(), &default_amax_path, disabled_cfg)
            .unwrap();
    assert!(!disabled_store.is_amax_enabled());
    assert!(disabled_store.amax().is_none());
    assert!(
        !default_amax_path.exists(),
        "disabled experimental backend must not create sidecar files"
    );
    assert_eq!(
        disabled_store.route_for("ma_env_legacy").unwrap(),
        RecallRoute::LegacySqlite
    );
    assert!(
        disabled_store
            .enable_session_on_amax("ma_env_new", 5_100)
            .is_err(),
        "enabling a session on AMAX must fail closed when env gate is off"
    );

    let stop = CancellationToken::new();
    let legacy_hits = disabled_store
        .search(
            SearchQuery {
                terms: vec!["env_gate_token".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: false,
                tool_before: None,
            },
            0,
            0,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(legacy_hits.hits.len(), 1);

    // 2. Explicit falsey values stay off; invalid values fail closed.
    for off_val in ["0", "false", "OFF", "no", ""] {
        let cfg = AmaxEnvConfig::from_lookup(|k| {
            (k == EXPERIMENTAL_TURSO_AMAX_ENV).then(|| off_val.to_owned())
        })
        .unwrap();
        assert!(
            !cfg.enabled,
            "expected {off_val:?} to keep backend disabled"
        );
    }
    assert!(
        AmaxEnvConfig::from_lookup(|k| {
            (k == EXPERIMENTAL_TURSO_AMAX_ENV).then(|| "maybe".to_owned())
        })
        .is_err()
    );
    assert!(
        AmaxEnvConfig::from_lookup(|k| match k {
            EXPERIMENTAL_TURSO_AMAX_ENV => Some("1".into()),
            EXPERIMENTAL_TURSO_AMAX_MODE_ENV => Some("unknown_tier".into()),
            _ => None,
        })
        .is_err()
    );
    assert!(
        AmaxEnvConfig::from_lookup(|k| match k {
            EXPERIMENTAL_TURSO_AMAX_ENV => Some("1".into()),
            EXPERIMENTAL_TURSO_AMAX_JOURNAL_ENV => Some("unknown_journal".into()),
            _ => None,
        })
        .is_err()
    );

    // 3. Explicit opt-in (`MAKA_EXPERIMENTAL_TURSO_AMAX=1`) honors tier, journal, and path overrides.
    let custom_path = dir.path().join("custom/experimental_amax.db");
    let custom_path_str = custom_path.to_str().unwrap().to_owned();
    let enabled_cfg = AmaxEnvConfig::from_lookup(|k| match k {
        EXPERIMENTAL_TURSO_AMAX_ENV => Some("1".into()),
        EXPERIMENTAL_TURSO_AMAX_MODE_ENV => Some("cold".into()),
        EXPERIMENTAL_TURSO_AMAX_JOURNAL_ENV => Some("wal".into()),
        EXPERIMENTAL_TURSO_AMAX_PATH_ENV => Some(custom_path_str.clone()),
        _ => None,
    })
    .unwrap();
    assert!(enabled_cfg.enabled);
    assert_eq!(enabled_cfg.store.tier, AmaxTierMode::Cold);
    assert_eq!(enabled_cfg.store.journal, AmaxJournalMode::WalTier0);

    let enabled_store =
        HybridRecallStore::from_env_config(legacy, &default_amax_path, enabled_cfg).unwrap();
    assert!(enabled_store.is_amax_enabled());
    assert!(custom_path.exists());
    assert!(!default_amax_path.exists());
    assert_eq!(
        enabled_store.amax().unwrap().config().tier,
        AmaxTierMode::Cold
    );
    assert_eq!(
        enabled_store.amax().unwrap().config().journal,
        AmaxJournalMode::WalTier0
    );

    fixture.root.shutdown().await.unwrap();
}

#[tokio::test]
async fn hybrid_recall_sync_all_sessions_handles_incremental_turns_and_idempotent_noop() {
    let fixture = Fixture::open().await;
    seed_session_turn(
        &fixture,
        "ma_sync_1",
        "turn_s1",
        "增量同步测试 incremental_sync_alpha",
        "First turn response indexed into Turso AMAX.",
        5_000,
    )
    .await;

    let legacy = RecallStore::new(
        fixture.root.data_writer().unwrap(),
        fixture.owner.clone(),
        PREFIX.into(),
    )
    .unwrap();
    let amax_dir = tempfile::tempdir().unwrap();
    let amax = Arc::new(
        AmaxRecallStore::open(
            amax_dir.path().join("sync.db"),
            AmaxStoreConfig {
                tier: AmaxTierMode::Warm,
                journal: AmaxJournalMode::Mvcc,
                hot_bytes: 256 * 1024,
                leaf_bytes: 32 * 1024,
                spill_bytes: 4096,
                compact_runs: 4,
                bg_flush: false,
            },
        )
        .unwrap(),
    );
    let hybrid = HybridRecallStore::new(legacy, amax).unwrap();
    let stop = CancellationToken::new();

    // 1. First sync migrates ma_sync_1 and reclaims SQLite derived recall rows.
    let (sessions_1, records_1) = hybrid
        .sync_all_sessions(5_500, true, stop.clone())
        .await
        .unwrap();
    assert_eq!(sessions_1, 1);
    assert!(records_1 >= 2);
    assert_eq!(count_sqlite_recall_rows(&fixture, "ma_sync_1").await, 0);

    // 2. Immediate second sync is an O(1) watermark no-op.
    let (sessions_noop, records_noop) = hybrid
        .sync_all_sessions(5_600, true, stop.clone())
        .await
        .unwrap();
    assert_eq!((sessions_noop, records_noop), (0, 0));

    // 3. Append a second turn to ma_sync_1 AND create a new session ma_sync_2.
    seed_session_turn(
        &fixture,
        "ma_sync_1",
        "turn_s2",
        "后续增量回合 incremental_sync_beta",
        "Second turn response appended after pruning turn 1.",
        6_000,
    )
    .await;
    seed_session_turn(
        &fixture,
        "ma_sync_2",
        "turn_s3",
        "第二会话 incremental_sync_gamma",
        "Brand-new session created while AMAX is active.",
        6_500,
    )
    .await;

    let (sessions_2, records_2) = hybrid
        .sync_all_sessions(7_000, true, stop.clone())
        .await
        .unwrap();
    assert_eq!(sessions_2, 2);
    assert!(records_2 >= 4);
    assert_eq!(count_sqlite_recall_rows(&fixture, "ma_sync_1").await, 0);
    assert_eq!(count_sqlite_recall_rows(&fixture, "ma_sync_2").await, 0);

    // 4. All three turns (turn 1 + turn 2 in ma_sync_1, turn 1 in ma_sync_2) are searchable
    //    directly from Turso AMAX even with zero rows in SQLite `agent_recall_messages`.
    for (term, expected_session) in [
        ("incremental_sync_alpha", "ma_sync_1"),
        ("incremental_sync_beta", "ma_sync_1"),
        ("incremental_sync_gamma", "ma_sync_2"),
    ] {
        let batch = hybrid
            .search(
                SearchQuery {
                    terms: vec![term.into()],
                    limit: Some(10),
                    session_id: None,
                    since: None,
                    until: None,
                    exclude: None,
                    transcript_only: false,
                    tool_before: None,
                },
                1,
                1,
                stop.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            batch.hits.len(),
            1,
            "expected exactly 1 hit for {term} from AMAX"
        );
        assert_eq!(batch.hits[0].session.metadata.id, expected_session);
    }

    fixture.root.shutdown().await.unwrap();
}
