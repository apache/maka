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

use maka_agent_facts::memory::{
    ACTIVE_MEMORIES_HEADER, ActiveMemory, MAX_NON_PINNED_HOT_MEMORIES, MAX_PINNED_MEMORIES,
    MAX_TEMP_HOT_MEMORIES, MemoryProjection, MemorySource, short_memory_id,
};
use maka_agent_state::{
    MIGRATIONS,
    memory::{
        CreateMemory, DeleteMemory, GetMemory, ListMemories, LoadHotMemorySnapshot, MemoryFilter,
        ReadMemoryMeta, RebuildMemoryTerms, SearchRecallFacts, UpdateMemory,
    },
};
use maka_event_log::{
    RootStore, StoreError,
    connection::Query,
    root::{RootNamespaces, RootOwner},
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, params};
use std::sync::Arc;
use tempfile::tempdir;

async fn open_store() -> (tempfile::TempDir, RootStore) {
    let dir = tempdir().unwrap();
    let root_dir = dir.path().join("root");
    let namespaces = RootNamespaces {
        ownership: dir.path().join("owners"),
        control: dir.path().join("control"),
    };
    let owner = Arc::new(RootOwner::create(&root_dir, &namespaces).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(MIGRATIONS)
        .copied()
        .collect();
    let store = RootStore::open(owner, &catalog).await.unwrap();
    (dir, store)
}

#[tokio::test]
async fn migration_0114_drops_all_legacy_memory_objects_and_creates_baka_tables() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();

    struct InspectSchema;
    impl Query for InspectSchema {
        type Output = (Vec<String>, Vec<String>);
        fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
            let legacy = c
                .prepare("SELECT name FROM sqlite_schema WHERE name LIKE 'agent_memor%'")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let baka = c
                .prepare(
                    "SELECT name FROM sqlite_schema
                     WHERE type='table' AND name IN ('baka_memories','baka_memory_meta','baka_memory_terms')
                     ORDER BY name",
                )?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok((legacy, baka))
        }
    }

    let (legacy, baka) = writer.query(InspectSchema).await.unwrap();
    assert!(legacy.is_empty(), "legacy objects survived: {legacy:?}");
    assert_eq!(
        baka,
        vec!["baka_memories", "baka_memory_meta", "baka_memory_terms"]
    );
}

#[tokio::test]
async fn cjk_substring_english_substring_and_bm25_ranking_work() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let now = 1_766_000_000_000u64;

    let (cn, _) = writer
        .write(CreateMemory {
            content: "用户偏好中文回答，技术术语保留英文原文".into(),
            pinned: false,
            source: MemorySource::User,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now,
            bump_force_refresh: true,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("create cn");

    let (pg, _) = writer
        .write(CreateMemory {
            content: "Primary analytics database uses PostgreSQL 17 with pgvector".into(),
            pinned: false,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now + 1,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("create pg");

    let cn_hits = writer
        .query(SearchRecallFacts {
            terms: vec!["中文".into()],
            since: None,
            until: None,
            now_ms: now + 10,
            after: 0,
            limit: 16,
        })
        .await
        .expect("search cn");
    assert_eq!(cn_hits.facts.len(), 1);
    assert_eq!(cn_hits.facts[0].id, cn.id);

    let pg_hits = writer
        .query(ListMemories {
            filter: MemoryFilter::All,
            query: Some("gre".into()),
            include_expired: false,
            now_ms: now + 10,
            offset: 0,
            limit: 10,
        })
        .await
        .expect("search gre");
    assert_eq!(pg_hits.total, 1);
    assert_eq!(pg_hits.entries[0].id, pg.id);

    for i in 0..16u64 {
        writer
            .write(CreateMemory {
                content: format!("General Rust coding note number {i} without database info"),
                pinned: false,
                source: MemorySource::Baka,
                source_session_id: None,
                source_message_id: None,
                expires_at: None,
                now_ms: now + 20 + i,
                bump_force_refresh: false,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("filler");
    }
    let (best, _) = writer
        .write(CreateMemory {
            content: "Use Rust with DuckDB for local Parquet analytics pipelines".into(),
            pinned: false,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now + 100,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("best");

    let ranked = writer
        .query(SearchRecallFacts {
            terms: vec!["Rust".into(), "DuckDB".into()],
            since: None,
            until: None,
            now_ms: now + 200,
            after: 0,
            limit: 5,
        })
        .await
        .expect("ranked");
    assert!(!ranked.facts.is_empty());
    assert_eq!(ranked.facts[0].id, best.id);

    let rebuilt = writer.write(RebuildMemoryTerms).await.expect("rebuild");
    assert_eq!(rebuilt, 19);
    let after_rebuild = writer
        .query(SearchRecallFacts {
            terms: vec!["中文".into()],
            since: None,
            until: None,
            now_ms: now + 200,
            after: 0,
            limit: 10,
        })
        .await
        .expect("after rebuild");
    assert_eq!(after_rebuild.facts.len(), 1);
    assert_eq!(after_rebuild.facts[0].id, cn.id);
}

#[tokio::test]
async fn pinned_filter_is_pushed_down_before_ranking_with_over_256_matches() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let now = 1_766_000_100_000u64;

    let (pinned, _) = writer
        .write(CreateMemory {
            content: "rust core rule: prefer zero-copy parsing in hot paths".into(),
            pinned: true,
            source: MemorySource::User,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now,
            bump_force_refresh: true,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("pinned");

    for i in 0..260u64 {
        writer
            .write(CreateMemory {
                content: format!("rust rust item {i}"),
                pinned: false,
                source: MemorySource::Baka,
                source_session_id: None,
                source_message_id: None,
                expires_at: None,
                now_ms: now + 1 + i,
                bump_force_refresh: false,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("ordinary");
    }

    let page = writer
        .query(ListMemories {
            filter: MemoryFilter::Pinned,
            query: Some("rust".into()),
            include_expired: false,
            now_ms: now + 500,
            offset: 0,
            limit: 20,
        })
        .await
        .expect("pinned filter");
    assert_eq!(page.total, 1);
    assert_eq!(page.pinned_count, 1);
    assert_eq!(page.max_pinned, MAX_PINNED_MEMORIES as u64);
    assert_eq!(page.entries[0].id, pinned.id);
}

#[tokio::test]
async fn hot_tier_enforces_20_pinned_40_active_15_temp_caps_and_stable_order() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let base = 1_766_000_200_000u64;

    let mut pinned_ids = Vec::new();
    for i in 0..MAX_PINNED_MEMORIES {
        let (rec, counts) = writer
            .write(CreateMemory {
                content: format!("Pinned rule #{i:02}"),
                pinned: true,
                source: MemorySource::User,
                source_session_id: None,
                source_message_id: None,
                expires_at: None,
                now_ms: base + i as u64 * 10,
                bump_force_refresh: true,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("pinned within cap");
        assert_eq!(counts.pinned, (i + 1) as u64);
        assert_eq!(counts.max_pinned, MAX_PINNED_MEMORIES as u64);
        pinned_ids.push(rec.id);
    }
    let err = writer
        .write(CreateMemory {
            content: "21st pinned rule must be rejected".into(),
            pinned: true,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: base + 1_000,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect_err("21st pinned must fail");
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("max 20") && err_msg.contains(&short_memory_id(&pinned_ids[0])),
        "expected cap error listing existing pinned IDs, got: {err_msg}"
    );

    let mut perm_ids = Vec::new();
    for i in 0..30u64 {
        let (rec, _) = writer
            .write(CreateMemory {
                content: format!("Permanent fact #{i:02}"),
                pinned: false,
                source: MemorySource::Baka,
                source_session_id: None,
                source_message_id: None,
                expires_at: None,
                now_ms: base + 2_000 + i * 10,
                bump_force_refresh: false,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("permanent");
        perm_ids.push(rec.id);
    }
    for i in 0..20u64 {
        writer
            .write(CreateMemory {
                content: format!("Temporary trip note #{i:02}"),
                pinned: false,
                source: MemorySource::Baka,
                source_session_id: None,
                source_message_id: None,
                expires_at: Some(base + 86_400_000 * 7 + i * 1_000),
                now_ms: base + 5_000 + i * 10,
                bump_force_refresh: false,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("temp");
    }

    let snapshot = writer
        .query(LoadHotMemorySnapshot {
            now_ms: base + 10_000,
        })
        .await
        .expect("hot snapshot");

    let hot_pinned: Vec<_> = snapshot.records.iter().filter(|r| r.pinned).collect();
    let hot_non_pinned: Vec<_> = snapshot.records.iter().filter(|r| !r.pinned).collect();
    let hot_temp: Vec<_> = hot_non_pinned
        .iter()
        .filter(|r| r.expires_at.is_some())
        .collect();
    let hot_perm: Vec<_> = hot_non_pinned
        .iter()
        .filter(|r| r.expires_at.is_none())
        .collect();

    assert_eq!(hot_pinned.len(), MAX_PINNED_MEMORIES);
    assert_eq!(hot_non_pinned.len(), MAX_NON_PINNED_HOT_MEMORIES);
    assert_eq!(hot_temp.len(), MAX_TEMP_HOT_MEMORIES);
    assert_eq!(
        hot_perm.len(),
        MAX_NON_PINNED_HOT_MEMORIES - MAX_TEMP_HOT_MEMORIES
    );
    assert_eq!(
        snapshot.records.len(),
        MAX_PINNED_MEMORIES + MAX_NON_PINNED_HOT_MEMORIES
    );

    for pair in snapshot.records.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        let ord = b
            .pinned
            .cmp(&a.pinned)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id));
        assert!(
            ord.is_le(),
            "hot tier not sorted by (pinned DESC, created_at ASC, id ASC)"
        );
    }

    let projection = MemoryProjection {
        note_index: vec![],
        note_index_incomplete: false,
        entries: vec![
            ActiveMemory {
                id: pinned_ids[0].clone(),
                content: "Pinned rule #00".into(),
                pinned: true,
                created_at: 1_766_188_800_000,
                expires_at: None,
                created_date: Some("2026-12-20".into()),
                expires_date: None,
            },
            ActiveMemory {
                id: perm_ids[0].clone(),
                content: "Trip to Tokyo".into(),
                pinned: false,
                created_at: 1_766_620_800_000,
                expires_at: Some(1_767_398_400_000),
                created_date: Some("2026-12-25".into()),
                expires_date: Some("2027-01-03".into()),
            },
        ],
        ..Default::default()
    };
    let rendered = projection.active_memories_block().expect("non-empty block");
    let lines: Vec<_> = rendered.lines().collect();
    assert_eq!(lines[0], ACTIVE_MEMORIES_HEADER);
    assert_eq!(
        lines[1],
        format!(
            "[{} | 2026-12-20 | pinned] Pinned rule #00",
            short_memory_id(&pinned_ids[0])
        )
    );
    assert_eq!(
        lines[2],
        format!(
            "[{} | 2026-12-25 | exp:2027-01-03] Trip to Tokyo",
            short_memory_id(&perm_ids[0])
        )
    );
}

#[tokio::test]
async fn short_id_prefix_resolution_ambiguity_source_promotion_and_expiry_pruning() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let now = 1_766_000_300_000u64;

    let meta0 = writer.query(ReadMemoryMeta).await.expect("meta0");
    assert_eq!(meta0.data_version, 0);
    assert_eq!(meta0.force_refresh_epoch, 0);

    let (baka_mem, _) = writer
        .write(CreateMemory {
            content: "Prefers concise Slack-style replies".into(),
            pinned: false,
            source: MemorySource::Baka,
            source_session_id: Some("s_baka".into()),
            source_message_id: None,
            expires_at: None,
            now_ms: now,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("baka add");
    assert_eq!(baka_mem.source, MemorySource::Baka);
    let meta1 = writer.query(ReadMemoryMeta).await.expect("meta1");
    assert_eq!(meta1.data_version, 1);
    assert_eq!(meta1.force_refresh_epoch, 0);

    let short = short_memory_id(&baka_mem.id);
    let fetched = writer
        .query(GetMemory { id: short.clone() })
        .await
        .expect("get by short id")
        .expect("found");
    assert_eq!(fetched.id, baka_mem.id);

    // UI edit promotes 'baka' -> 'user' and bumps force_refresh_epoch
    let (promoted, _) = writer
        .write(UpdateMemory {
            id: short.clone(),
            content: Some("Prefers concise engineer replies".into()),
            pinned: Some(true),
            expires_at: None,
            source: MemorySource::User,
            now_ms: now + 100,
            force_refresh: Some(true),
            include_pinned_list_in_error: true,
        })
        .await
        .expect("ui update")
        .expect("updated");
    assert_eq!(promoted.source, MemorySource::User);
    assert!(promoted.pinned);
    let meta2 = writer.query(ReadMemoryMeta).await.expect("meta2");
    assert_eq!(meta2.data_version, 2);
    assert_eq!(meta2.force_refresh_epoch, 1);

    // Expired unpinned memory is hidden from hot tier and pruned on the next write
    let (expiring, _) = writer
        .write(CreateMemory {
            content: "Temporary lunch plan today".into(),
            pinned: false,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: Some(now + 500),
            now_ms: now + 200,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("expiring");

    let hot_after_expiry = writer
        .query(LoadHotMemorySnapshot { now_ms: now + 600 })
        .await
        .expect("hot after expiry");
    assert!(!hot_after_expiry.records.iter().any(|r| r.id == expiring.id));

    let _ = writer
        .write(CreateMemory {
            content: "Fresh permanent fact".into(),
            pinned: false,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now + 700,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("fresh");
    assert!(
        writer
            .query(GetMemory {
                id: expiring.id.clone()
            })
            .await
            .expect("get pruned")
            .is_none()
    );

    // 500-char hard cap enforced
    let too_long = "a".repeat(501);
    let len_err = writer
        .write(CreateMemory {
            content: too_long,
            pinned: false,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now + 800,
            bump_force_refresh: false,
            include_pinned_list_in_error: true,
        })
        .await
        .expect_err("501 chars must fail");
    assert!(matches!(len_err, StoreError::InvalidTransition(_)));
}

#[tokio::test]
async fn ambiguous_short_prefix_fails_explicitly() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let now = 1_766_000_400_000i64;

    struct SeedCollision(i64);
    impl Statement for SeedCollision {
        type Value = ();
        type Output = ();
        fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
            c.execute(
                "INSERT INTO baka_memories(id, content, pinned, source, expires_at, created_at, updated_at)
                 VALUES (?1, 'First collision', 0, 'baka', NULL, ?2, ?2),
                        (?3, 'Second collision', 0, 'baka', NULL, ?2, ?2)",
                params![
                    "m_deadbeef111111111111111111111111",
                    self.0,
                    "m_deadbeef222222222222222222222222"
                ],
            )?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::NONE,
            })
        }
        fn committed(v: ()) {
            v
        }
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }

    writer.write(SeedCollision(now)).await.expect("seed");
    let err = writer
        .write(DeleteMemory {
            id: "m_deadbeef".into(),
            now_ms: now as u64 + 10,
        })
        .await
        .expect_err("ambiguous prefix must error");
    assert!(
        err.to_string().contains("ambiguous"),
        "expected ambiguity error, got: {err}"
    );

    // Wildcard LIKE characters (_ and %) must be rejected rather than matching arbitrary IDs.
    for bad in ["m_________", "________", "m_deadbeef%", "m_dead_eef"] {
        let err = writer
            .write(DeleteMemory {
                id: bad.into(),
                now_ms: now as u64 + 20,
            })
            .await
            .expect_err(&format!("wildcard prefix '{bad}' must fail"));
        assert!(
            matches!(err, StoreError::InvalidTransition(_)),
            "expected InvalidTransition for '{bad}', got: {err}"
        );
    }
}

#[tokio::test]
async fn fts5_supports_cjk_partial_bigrams_and_unicode_case_folding() {
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let now = 1_766_000_500_000u64;

    let (zh, _) = writer
        .write(CreateMemory {
            content: "用户偏好中文回答，代码注释用英文".into(),
            pinned: false,
            source: MemorySource::User,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now,
            bump_force_refresh: true,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("create zh");

    let (ru, _) = writer
        .write(CreateMemory {
            content: "Проект использует Кириллицу для логов İSTANBUL ΟΣΛΟ ΦΩΣ e\u{301}cole".into(),
            pinned: false,
            source: MemorySource::User,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now + 10,
            bump_force_refresh: true,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("create ru");

    // Partial CJK overlap ("中文回复" shares bigrams "中文" and "文回" with "中文回答")
    // cannot be matched by literal instr(), so hitting proves real Unicode FTS5 MATCH works.
    let zh_hits = writer
        .query(ListMemories {
            filter: MemoryFilter::All,
            query: Some("中文回复".into()),
            include_expired: false,
            now_ms: now + 100,
            offset: 0,
            limit: 10,
        })
        .await
        .expect("list zh");
    assert_eq!(zh_hits.entries.len(), 1);
    assert_eq!(zh_hits.entries[0].id, zh.id);

    // Non-ASCII case-insensitive search (SQLite lower() is ASCII-only, so FTS5 handles it).
    for q in [
        "кириллицу",
        "КИРИЛЛИЦУ",
        "кирил",
        "КИРИЛ",
        "éco",
        "İSTANBUL",
        "İST",
        "İSTA",
        "ΟΣ",
        "ΟΣΛ",
        "ΟΣΛΟ",
        "φωσ",
        "E\u{301}CO",
    ] {
        let ru_hits = writer
            .query(ListMemories {
                filter: MemoryFilter::All,
                query: Some(q.into()),
                include_expired: false,
                now_ms: now + 100,
                offset: 0,
                limit: 10,
            })
            .await
            .expect("list ru");
        assert_eq!(
            ru_hits.entries.len(),
            1,
            "query '{q}' must hit multilingual record"
        );
        assert_eq!(ru_hits.entries[0].id, ru.id);
        let recall = writer
            .query(SearchRecallFacts {
                terms: vec![q.into()],
                since: None,
                until: None,
                now_ms: now + 100,
                after: 0,
                limit: 10,
            })
            .await
            .unwrap();
        assert_eq!(recall.facts.len(), 1, "recall {q}");
        assert_eq!(recall.facts[0].id, ru.id);
    }
}

#[tokio::test]
async fn update_expired_unpinned_record_does_not_self_prune_and_redacts_pinned_cap_when_requested()
{
    let (_dir, store) = open_store().await;
    let writer = store.data_writer().unwrap();
    let now = 1_766_000_600_000u64;

    // 1. Editing an already-expired unpinned record without changing its expiry must keep it saved.
    let (expired_rec, _) = writer
        .write(CreateMemory {
            content: "Expired draft note".into(),
            pinned: false,
            source: MemorySource::User,
            source_session_id: None,
            source_message_id: None,
            expires_at: Some(now + 100),
            now_ms: now,
            bump_force_refresh: true,
            include_pinned_list_in_error: true,
        })
        .await
        .expect("create expired");

    let updated = writer
        .write(UpdateMemory {
            id: expired_rec.id.clone(),
            content: Some("Updated expired draft note".into()),
            pinned: None,
            expires_at: None,
            source: MemorySource::User,
            now_ms: now + 500, // already past expires_at!
            force_refresh: Some(true),
            include_pinned_list_in_error: true,
        })
        .await
        .expect("update expired")
        .expect("record must be returned as Saved");
    assert_eq!(updated.0.content, "Updated expired draft note");

    let fetched = writer
        .query(GetMemory {
            id: expired_rec.id.clone(),
        })
        .await
        .expect("get after update");
    assert!(
        fetched.is_some(),
        "UpdateMemory must not prune the record it just saved"
    );

    // 2. When include_pinned_list_in_error is false, hitting the 20-pinned cap must not leak pinned contents.
    for i in 0..MAX_PINNED_MEMORIES {
        writer
            .write(CreateMemory {
                content: format!("SECRET_PINNED_VALUE_{i}"),
                pinned: true,
                source: MemorySource::User,
                source_session_id: None,
                source_message_id: None,
                expires_at: None,
                now_ms: now + 1000 + i as u64,
                bump_force_refresh: false,
                include_pinned_list_in_error: true,
            })
            .await
            .expect("create pinned");
    }

    let redacted_err = writer
        .write(CreateMemory {
            content: "21st pinned entry".into(),
            pinned: true,
            source: MemorySource::Baka,
            source_session_id: None,
            source_message_id: None,
            expires_at: None,
            now_ms: now + 2000,
            bump_force_refresh: false,
            include_pinned_list_in_error: false,
        })
        .await
        .expect_err("21st pinned must fail");
    let msg = redacted_err.to_string();
    assert!(msg.contains("pinned memory limit reached"), "got: {msg}");
    assert!(
        !msg.contains("SECRET_PINNED_VALUE_") && !msg.contains("Current pinned:"),
        "pinned cap error must not leak existing pinned content when read is disabled: {msg}"
    );
}
