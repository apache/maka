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
    composition::CompositionSurface,
    configuration::policy::StorageLifecyclePolicy,
    durable::{Fact, RunId, SCHEMA_VERSION, StepId, Terminal, UnixMillis},
};
use maka_agent_state::{
    Change, ContentBlob, DriverClaim, Head,
    cold_archive::{apply_storage_lifecycle, is_archived_sync},
    session_history::SessionHistory,
};
use maka_event_log::{connection::Query, root::RootOwner};
use rusqlite::Connection;
use serde_json::json;
use uuid::Uuid;

#[allow(
    dead_code,
    reason = "the shared corpus emits differential probes as well as archive fixtures"
)]
use crate::recall_corpus;
use recall_corpus::{Fixture, open_root, root_namespaces, step_spec};

const MS_PER_DAY: u64 = 86_400_000;

impl Fixture {
    async fn admit_at(&self, session: &str, at_ms: u64) -> (RunId, Head, DriverClaim) {
        let turn = Uuid::new_v4().to_string();
        let prompt = format!("hello-{session}-{at_ms}");
        self.admit_turn(session, &turn, &prompt, at_ms, None).await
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
            "SELECT COALESCE(MAX(recall_slimmed), 0) FROM agent_session_archives WHERE owner=?1 AND session=?2",
            rusqlite::params![self.0, self.1],
            |r| r.get(0),
        )?;
        Ok((facts, hist, archived, pruned))
    }
}

struct ArchiveState;
impl Query for ArchiveState {
    type Output = (i64, Vec<u8>);
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT archive_generation,payload FROM agent_session_archives WHERE format_version=2",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
}

struct CanonicalRows;
impl Query for CanonicalRows {
    type Output = Vec<(String, Vec<u8>)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        let mut stmt=c.prepare("SELECT p.run || b.content_sha256,maka_content_bytes(b.payload,b.encoding) FROM agent_run_content p JOIN contents b ON b.id=p.content_id UNION ALL SELECT 'prefix:' || sequence,prefix_digest FROM agent_session_history ORDER BY 1")?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

#[tokio::test]
async fn tier1_lossless_cold_reads_thaw_and_live_continuation() {
    let fx = Fixture::open().await;
    let session = "sess-cold-tier1";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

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

    let raw = data.query(CanonicalRows).await.unwrap();
    let view = fx.store.find_run(run).await.unwrap();
    let latest = history.latest(&cut_before).await.unwrap();
    let prev = history.previous_page(&cut_before, None, 2).await.unwrap();
    let first = page_before.items[0].sequence;
    let prefix = history.capture_at(first).await.unwrap();
    let plan = history.sync_plan(Some(&prefix), &cut_before).await.unwrap();
    assert_eq!(plan.earliest, Some(first));
    assert_eq!(plan.latest_run, Some(first));

    let now_ms = t0 + 20 * MS_PER_DAY;
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(14),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(90),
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

    let frozen = data.query(ArchiveState).await.unwrap();
    let writes = fx.root.write_generation();
    for budget in [0, 1, 96 << 20] {
        maka_agent_state::cold_archive::set_frame_cache_budget(budget);
        assert_eq!(history.capture().await.unwrap(), cut_before);
        assert_eq!(history.capture_at(first).await.unwrap(), prefix);
        assert_eq!(
            history.page(&cut_before, 0, 100).await.unwrap(),
            page_before
        );
        assert_eq!(
            history.previous_page(&cut_before, None, 2).await.unwrap(),
            prev
        );
        assert_eq!(history.latest(&cut_before).await.unwrap(), latest);
        assert_eq!(fx.store.find_run(run).await.unwrap(), view);
        let seq = page_before.items.iter().map(|item| item.sequence).collect();
        let items = history.items(&cut_before, seq).await.unwrap();
        for row in &page_before.items {
            assert_eq!(items.get(&row.sequence), Some(row));
            assert_eq!(
                fx.store.fact(run, row.recorded.id).await.unwrap().as_ref(),
                Some(&row.recorded)
            );
            assert_eq!(
                history
                    .fact_sequence(&cut_before, run, row.recorded.id)
                    .await
                    .unwrap(),
                Some(row.sequence)
            );
        }
        assert_eq!(
            history.sync_plan(Some(&prefix), &cut_before).await.unwrap(),
            plan
        );
        let mut stale = prefix.clone();
        stale.digest = cut_before.digest.clone();
        for prior in [None, Some(&stale), Some(&cut_before)] {
            let full = history.sync_plan(prior, &cut_before).await.unwrap();
            assert_eq!(full.earliest, None);
            assert_eq!(full.latest_run, Some(first));
        }
        assert_eq!(fx.root.write_generation(), writes);
        assert_eq!(data.query(ArchiveState).await.unwrap(), frozen);
        assert_eq!(
            data.query(SessionTableCounts(owner_json.clone(), session.into()))
                .await
                .unwrap(),
            (0, 0, true, 0)
        );
    }
    assert!(
        maka_agent_state::cold_archive::ensure_thawed(&data, &fx.owner, session)
            .await
            .unwrap()
    );
    assert_eq!(data.query(CanonicalRows).await.unwrap(), raw);
    assert_eq!(
        history.page(&cut_before, 0, 100).await.unwrap(),
        page_before
    );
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
    assert!(cut_continued.through_sequence > cut_before.through_sequence);
}

async fn append_completed_attempt_with_first_token(
    fx: &Fixture,
    claim: &DriverClaim,
    head: Head,
    t0: u64,
    tokens: u64,
) -> Head {
    let step = StepId::new();
    let attempt = maka_agent_facts::durable::ModelAttemptId::new();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req = ContentBlob::json(&step_spec(
        step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
    ))
    .unwrap();
    fx.store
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
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ModelFirstTokenObserved { attempt },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(Fact::BudgetCharged { tokens }, UnixMillis((t0 + 9) as i64)),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 11) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 20) as i64),
                ),
            ],
            vec![fx.empty.clone(), surface, req],
        )
        .await
        .unwrap()
        .head
}

#[tokio::test]
async fn tier2_preserves_canonical_facts_and_diagnostics_bootstrap_across_freeze_and_thaw() {
    let fx = Fixture::open().await;
    let session = "sess-stale-tier2";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;
    let head = append_completed_attempt_with_first_token(&fx, &claim, head, t0, 321).await;
    assert_eq!(head.revision, 9);

    let data = fx.root.data_writer().unwrap();
    let diag_before = maka_agent_state::diagnostics::DiagnosticsStore::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    )
    .unwrap();
    let diag_head_before = diag_before.head().await.unwrap();
    assert!(diag_head_before.through > 0);

    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_before = history.capture().await.unwrap();
    let view_before = history.view_at(&cut_before, run).await.unwrap();
    assert_eq!(view_before.tokens, 321);

    let now_ms = t0 + 100 * MS_PER_DAY;
    let policy = StorageLifecyclePolicy {
        cold_archive_after_days: Some(14),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(90),
    };

    // Session has no prunable Recall rows: freezes cleanly, marks recall_slimmed=1, and does not
    // delete canonical facts or re-queue itself on subsequent sweeps.
    let sweep = apply_storage_lifecycle(&data, policy, now_ms, false, None)
        .await
        .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.pruned_sessions, 0);

    let second = apply_storage_lifecycle(&data, policy, now_ms, true, None)
        .await
        .unwrap();
    assert_eq!(second.eligible_to_prune, 0);

    // Owner startup diagnostics bootstrap must succeed without thawing cold-archived sessions.
    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let (facts, hist, archived, recall_slimmed) = data
        .query(SessionTableCounts(owner_json.clone(), session.into()))
        .await
        .unwrap();
    assert_eq!(facts, 0);
    assert_eq!(hist, 0);
    assert!(archived);
    assert_eq!(recall_slimmed, 1);

    // Thaw restores all 9 canonical facts/revisions, diagnostic_coverage, tokens, and attempts.
    let cut = history.capture().await.unwrap();
    let page = history.page(&cut, 0, 100).await.unwrap();
    assert_eq!(page.items.len(), 9);
    for (idx, item) in page.items.iter().enumerate() {
        assert_eq!(item.recorded.revision, (idx + 1) as u64);
    }
    let view_after = history.view_at(&cut, run).await.unwrap();
    assert_eq!(view_after.tokens, 321);
    assert_eq!(view_after.terminal, Some(Terminal::Completed));
    let loaded = fx.store.find_run(run).await.unwrap().unwrap();
    assert_eq!(loaded.tokens, 321);
    assert_eq!(loaded.attempts.len(), 1);
    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    let diag_head_after = diag_before.head().await.unwrap();
    assert_eq!(diag_head_after.through, diag_head_before.through);

    // Admitting a new run on a previously archived & thawed session works seamlessly.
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
    assert_eq!(page2.items.len(), 11);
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

    let _ = append_completed_attempt_with_first_token(&fx, &claim, head, t0, 42).await;

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let run_str = run.to_string();

    // Seed agent_recall_messages with conversation rows + heavy tool_result/tool_call/internal rows
    // and pack them into agent_recall_blocks.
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
            let (sequence, digest): (i64, String) = c.query_row(
                "SELECT sequence, prefix_digest FROM agent_session_history
                 WHERE namespace_id=? ORDER BY sequence DESC LIMIT 1",
                [ns_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        maka_agent_state::session_history::decode_prefix_digest(r.get_ref(1)?)?,
                    ))
                },
            )?;
            c.execute(
                "INSERT INTO agent_recall_heads(owner,session,sequence,digest) VALUES(?,?,?,?)",
                rusqlite::params![self.owner_json, self.session, sequence, digest],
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
                if role == r#""tool_call""# || role == r#""tool_result""# {
                    let id = c.last_insert_rowid();
                    c.execute("INSERT INTO agent_recall_meta(id,ns_id,turn_seq,at,flags) VALUES(?,?,1,?,?)",
                        rusqlite::params![id,ns_id,self.t0,if role==r#""tool_call""# {1}else{2}])?;
                    c.execute(
                        "INSERT INTO agent_recall_word_terms(rowid,words) VALUES(?,?)",
                        rusqlite::params![id, body],
                    )?;
                }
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

            for table in ["agent_recall_word_terms", "agent_recall_conv_grams"] {
                let keys: Vec<i64> = c
                    .prepare(&format!("SELECT rowid FROM {table} ORDER BY rowid"))?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let survivors: Vec<i64> = c
                    .prepare(
                        "SELECT id FROM agent_recall_messages WHERE namespace_id=? ORDER BY id",
                    )?
                    .query_map([self.0], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                assert_eq!(keys, survivors);
            }
            Ok(())
        }
    }
    data.query(VerifySlimRecall(ns_id, owner_json, session.into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn tier2_preserves_tool_return_json_updates_accepted_envelope_and_keeps_external_deltas() {
    let fx = Fixture::open().await;
    let session = "ma_test_cold_tool_return_contract";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

    // Seed a real ToolReturn JSON blob (>= 4 KiB stdout) referenced by BOTH LocalToolReturned
    // and a ToolResultAccepted envelope, plus an ExternalTaskObserved OutputDelta (assistant text).
    let huge_stdout = "line-of-compiler-output\n".repeat(400);
    let tool_return_json = serde_json::to_vec(&json!({
        "schemaVersion": SCHEMA_VERSION,
        "artifacts": [],
        "body": {
            "kind": "completed",
            "is_error": false,
            "value": {
                "output": {
                    "stdout": huge_stdout,
                    "stderr": ""
                }
            }
        }
    }))
    .unwrap();
    let tool_return_blob = ContentBlob::new(tool_return_json);
    let tool_return_ref = tool_return_blob.reference().clone();

    let accepted_env_json = serde_json::to_vec(&json!({
        "kind": "local",
        "result": {
            "digest": tool_return_ref.digest,
            "bytes": tool_return_ref.bytes,
        }
    }))
    .unwrap();
    let accepted_env_blob = ContentBlob::new(accepted_env_json);
    let accepted_env_ref = accepted_env_blob.reference().clone();

    let step = StepId::new();
    let attempt_0 = maka_agent_facts::durable::ModelAttemptId::new();
    let attempt = maka_agent_facts::durable::ModelAttemptId::new();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req_spec = step_spec(
        step,
        surface_blob.reference().clone(),
        fx.empty.reference().clone(),
    );
    let req_blob = ContentBlob::json(&req_spec).unwrap();
    let req_ref = req_blob.reference().clone();

    let tool = maka_agent_facts::durable::ToolKey {
        attempt,
        call: "call-1".into(),
    };
    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_ref,
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                // First attempt fails and charges a retry so find_run exercises retry projection loading.
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt_0,
                        step,
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt_0,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt: attempt_0,
                        outcome: maka_agent_facts::accounting::Outcome::Error,
                        diagnostic: Some("transient_429".into()),
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::AttemptRecoveryRecorded {
                        attempt: attempt_0,
                        recovery: maka_agent_facts::durable::AttemptRecovery::FrozenRetrySafe {
                            not_before: None,
                        },
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt: attempt_0,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::RetryCharged {
                        attempt: attempt_0,
                        phase:
                            maka_agent_facts::model::retry_transport::RetryTransportPhase::Primary,
                        due_at: UnixMillis((t0 + 3) as i64),
                        diagnostic: "transient_429".into(),
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 3) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 4) as i64),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: maka_agent_facts::model::ModelPart::ToolCall {
                            call: maka_agent_facts::model::ModelToolCall {
                                id: "call-1".into(),
                                name: "Shell".into(),
                                input: maka_agent_facts::model::ToolInput::Json(
                                    json!({"command": "echo hi"}),
                                ),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: maka_agent_facts::durable::ToolDecision::Approved {
                            input: fx.empty.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: maka_agent_facts::durable::ToolDisplay {
                                title: None,
                                presentation: None,
                            },
                            semantics: maka_agent_facts::tools::ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(
                    Fact::ToolAdmitted { tool: tool.clone() },
                    UnixMillis((t0 + 9) as i64),
                ),
                Change::new(
                    Fact::LocalToolReturned {
                        tool: tool.clone(),
                        settlement: maka_agent_facts::tool_call::ToolSettlement::Returned,
                        result: tool_return_ref.clone(),
                        is_error: false,
                        cell_observation: None,
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool,
                        result: accepted_env_ref.clone(),
                        outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    },
                    UnixMillis((t0 + 15) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 25) as i64),
                ),
            ],
            vec![
                fx.empty.clone(),
                surface_blob,
                req_blob,
                tool_return_blob,
                accepted_env_blob,
            ],
        )
        .await
        .unwrap();

    // Also attach a pin-only blob (e.g. Computer capture stored in agent_content_pins without
    // a history content ref) to verify Tier 1+2 preserves every content pin losslessly.
    let data = fx.root.data_writer().unwrap();
    let capture_bytes = b"computer-capture-payload-lossless".to_vec();
    let capture_blob = ContentBlob::new(capture_bytes.clone());
    let capture_ref = capture_blob.reference().clone();
    struct InsertPinOnlyBlob(String, String, Vec<u8>);
    impl maka_event_log::writeback::Statement for InsertPinOnlyBlob {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            let cid = maka_event_log::content::put(c, &self.1, &self.2)?;
            c.execute(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES(?1, ?2)",
                rusqlite::params![self.0, cid],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    data.write(InsertPinOnlyBlob(
        run.to_string(),
        capture_ref.digest.clone(),
        capture_bytes.clone(),
    ))
    .await
    .unwrap();

    // Turn B: issues a model request that persists Turn A's exact HistoryCut inside RequestSource.
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_a = history.capture().await.unwrap();
    let (run_b, head_b, claim_b) = fx.admit_at(session, t0 + 100).await;
    let step_b = StepId::new();
    let surface_b = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let source_capture_b = ContentBlob::json(&maka_agent_facts::history_snapshot::RequestSource {
        cut: cut_a.clone(),
        current: cut_a.clone(),
        current_revision: head_b.revision,
    })
    .unwrap();
    let mut req_spec_b = step_spec(
        step_b,
        surface_b.reference().clone(),
        fx.empty.reference().clone(),
    );
    req_spec_b.source_capture = source_capture_b.reference().clone();
    req_spec_b
        .request_contents
        .push(source_capture_b.reference().clone());
    let req_blob_b = ContentBlob::json(&req_spec_b).unwrap();
    let tail_b = fx
        .store
        .append(
            &claim_b,
            head_b,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: step_b,
                        request: req_blob_b.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 102) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 110) as i64),
                ),
            ],
            vec![fx.empty.clone(), surface_b, source_capture_b, req_blob_b],
        )
        .await
        .unwrap()
        .head;
    let cut_b = history.capture().await.unwrap();

    let locator = history
        .page(&cut_a, 0, 100)
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|row| matches!(row.recorded.fact, Fact::ToolResultAccepted { .. }))
        .unwrap()
        .recorded
        .id
        .to_string();
    let tool = history
        .resolve_tool_result(&cut_a, &locator)
        .await
        .unwrap()
        .unwrap();
    let metadata = history
        .tool_result_metadata(&cut_a, tool.item.sequence)
        .await
        .unwrap();
    let run_view = fx.store.find_run(run).await.unwrap().unwrap();
    let plan = history.sync_plan(Some(&cut_a), &cut_b).await.unwrap();
    assert_eq!(plan.earliest, plan.latest_run);
    assert!(plan.earliest.unwrap() > cut_a.through_sequence);
    // Freeze (Tier 1) + stale Recall check (Tier 2): canonical archive stays 100% lossless.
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

    let frozen = data.query(ArchiveState).await.unwrap();
    let writes = fx.root.write_generation();
    for budget in [0, 96 << 20] {
        maka_agent_state::cold_archive::set_frame_cache_budget(budget);
        assert_eq!(
            history
                .resolve_tool_result(&cut_a, &locator)
                .await
                .unwrap()
                .unwrap(),
            tool
        );
        assert_eq!(
            history
                .resolve_tool_result(&cut_a, &locator[..16])
                .await
                .unwrap()
                .unwrap(),
            tool
        );
        assert_eq!(
            history
                .tool_result_metadata(&cut_a, tool.item.sequence)
                .await
                .unwrap(),
            metadata
        );
        assert_eq!(history.sync_plan(Some(&cut_a), &cut_b).await.unwrap(), plan);
        assert_eq!(fx.store.find_run(run).await.unwrap().unwrap(), run_view);
        assert_eq!(data.query(ArchiveState).await.unwrap(), frozen);
        assert_eq!(fx.root.write_generation(), writes);
    }
    // A mismatched-session scoped lookup MUST return None WITHOUT thawing the cold session.
    assert!(
        fx.store
            .find_run_in_session(&fx.owner, "ma_other_session", run)
            .await
            .unwrap()
            .is_none()
    );
    let owner_json_chk = serde_json::to_string(&fx.owner).unwrap();
    let (_, _, still_archived, _) = data
        .query(SessionTableCounts(owner_json_chk, session.into()))
        .await
        .unwrap();
    assert!(
        still_archived,
        "mismatched find_run_in_session must not thaw another session"
    );

    let loaded_from_cold = fx
        .store
        .find_run_in_session(&fx.owner, session, run)
        .await
        .unwrap()
        .expect("matching archived run");
    assert_eq!(loaded_from_cold.terminal, Some(Terminal::Completed));
    assert_eq!(loaded_from_cold.retries, 1);
    assert_eq!(data.query(ArchiveState).await.unwrap(), frozen);
    assert!(
        maka_agent_state::cold_archive::ensure_thawed(&data, &fx.owner, session)
            .await
            .unwrap()
    );

    // Re-freeze and verify SessionHistory::successor auto-thaws directly from frozen state.
    struct InsertSuccessor(String, String, String);
    impl maka_event_log::writeback::Statement for InsertSuccessor {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO agent_continuation_successors(source_run, run, admission) VALUES(?1, ?2, ?3)",
                rusqlite::params![self.0, self.1, self.2],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let run_b_admit_fact: String = data
        .query(ReadFirstFactId(run_b.to_string()))
        .await
        .unwrap();
    data.write(InsertSuccessor(
        run.to_string(),
        run_b.to_string(),
        run_b_admit_fact,
    ))
    .await
    .unwrap();
    let refreeze = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms + MS_PER_DAY,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(refreeze.frozen_sessions, 1);

    // Calling successor directly on a frozen session must auto-thaw and return Some(run_b).
    assert_eq!(history.successor(run).await.unwrap(), Some(run_b));

    // Re-freeze once more and call continuation_source directly from frozen state.
    let refreeze2 = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        now_ms + 2 * MS_PER_DAY,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(refreeze2.frozen_sessions, 1);
    let cont = history
        .continuation_source(run_b, tail_b.revision)
        .await
        .unwrap();
    assert_eq!(cont.base, cut_a);

    // Verify canonical ToolReturn, ToolResultAccepted, agent_tools projection, and pin-only
    // computer capture blob survived byte-for-byte intact.
    let cut = history.capture().await.unwrap();
    assert_eq!(cut, cut_b);
    struct ReadFirstFactId(String);
    impl Query for ReadFirstFactId {
        type Output = String;
        fn execute(self, c: &Connection) -> Result<String, maka_event_log::StoreError> {
            Ok(c.query_row(
                "SELECT id FROM agent_facts WHERE run=?1 ORDER BY revision ASC LIMIT 1",
                [&self.0],
                |r| r.get(0),
            )?)
        }
    }
    struct VerifyLosslessArchive {
        run: String,
        tool_digest: String,
        env_digest: String,
        capture_digest: String,
        expected_stdout: String,
        expected_capture: Vec<u8>,
    }
    impl Query for VerifyLosslessArchive {
        type Output = maka_agent_state::fold::Tool;
        fn execute(
            self,
            c: &Connection,
        ) -> Result<maka_agent_state::fold::Tool, maka_event_log::StoreError> {
            let tr_bytes = maka_event_log::content::read(c, &self.tool_digest)?
                .expect("original ToolReturn blob preserved losslessly");
            let tr_doc: serde_json::Value = serde_json::from_slice(&tr_bytes).unwrap();
            assert_eq!(
                tr_doc["body"]["value"]["output"]["stdout"].as_str(),
                Some(self.expected_stdout.as_str())
            );
            let env_bytes = maka_event_log::content::read(c, &self.env_digest)?
                .expect("original ToolResultAccepted envelope preserved losslessly");
            let env_doc: serde_json::Value = serde_json::from_slice(&env_bytes).unwrap();
            assert_eq!(
                env_doc["result"]["digest"].as_str(),
                Some(self.tool_digest.as_str())
            );
            let cap = maka_event_log::content::read(c, &self.capture_digest)?
                .expect("pin-only capture blob preserved losslessly");
            assert_eq!(cap, self.expected_capture);
            let tool_body: String = c.query_row(
                "SELECT maka_content_text(body, body_encoding) FROM agent_tools WHERE run = ?1 LIMIT 1",
                [&self.run],
                |r| r.get(0),
            )?;
            Ok(serde_json::from_str(&tool_body).unwrap())
        }
    }
    let projected_tool = data
        .query(VerifyLosslessArchive {
            run: run.to_string(),
            tool_digest: tool_return_ref.digest.clone(),
            env_digest: accepted_env_ref.digest.clone(),
            capture_digest: capture_ref.digest.clone(),
            expected_stdout: huge_stdout,
            expected_capture: capture_bytes,
        })
        .await
        .unwrap();
    let loaded = fx.store.find_run(run).await.unwrap().expect("replayed run");
    assert_eq!(loaded.terminal, Some(Terminal::Completed));
    let view_after = history.view_at(&cut, run).await.unwrap();
    assert_eq!(view_after.tools.len(), 1);
    assert_eq!(&projected_tool, view_after.tools.values().next().unwrap());
}

#[tokio::test]
async fn cold_archived_session_recall_search_works_without_thaw_and_removal_cleans_fk() {
    let fx = Fixture::open().await;
    let session = "ma_test_cold_recall_search_and_remove";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;

    let _ = append_completed_attempt_with_first_token(&fx, &claim, head, t0, 15).await;

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();

    // Register visible session route + Recall index + catalog message so real RecallStore::search
    // and Store::release_removed_session exercise production paths.
    struct SeedRouteAndRecall {
        owner_json: String,
        session: String,
        run: String,
        t0: i64,
    }
    impl maka_event_log::writeback::Statement for SeedRouteAndRecall {
        type Value = i64;
        type Output = i64;
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<i64>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                 VALUES(?1, 'fp-1', 1, ?2, ?2, 0, '{}')",
                rusqlite::params![self.session, self.t0],
            )?;
            c.execute(
                "INSERT INTO session_creations(session_id, creation_id, fingerprint, command, ready, failure, visible)
                 VALUES(?1, 'c-1', 'fp-1', NULL, 1, NULL, 1)",
                rusqlite::params![self.session],
            )?;
            let ns_id: i64 = c.query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                rusqlite::params![self.owner_json, self.session],
                |r| r.get(0),
            )?;
            let (tail_seq, tail_digest): (i64, String) = c.query_row(
                "SELECT sequence, prefix_digest FROM agent_session_history
                 WHERE namespace_id=?1 ORDER BY sequence DESC LIMIT 1",
                [ns_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        maka_agent_state::session_history::decode_prefix_digest(r.get_ref(1)?)?,
                    ))
                },
            )?;
            let first_seq: i64 = c.query_row(
                "SELECT MIN(sequence) FROM agent_session_history WHERE namespace_id=?1",
                [ns_id],
                |r| r.get(0),
            )?;
            c.execute(
                "INSERT INTO agent_recall_heads(owner, session, sequence, digest)
                 VALUES(?1, ?2, ?3, ?4)",
                rusqlite::params![self.owner_json, self.session, tail_seq, tail_digest],
            )?;
            let body = "unique_quantum_banana_recall_needle";
            let fields = format!(
                r#"[{{"field":"body","start":0,"end":{},"internal":false}}]"#,
                body.len()
            );
            c.execute(
                r#"INSERT INTO agent_recall_messages(
                     namespace_id, sequence, ordinal, run, turn, message, at, role,
                     body, body_encoding, body_bytes,
                     fields_json, fields_encoding, origin_json, internal,
                     attachments, references_json, references_encoding
                 ) VALUES(?1,?2,0,?3,'t1','m-user',?4,'"user"',?5,0,?6,?7,0,NULL,0,'[]','[]',0)"#,
                rusqlite::params![
                    ns_id,
                    first_seq,
                    self.run,
                    self.t0,
                    body.as_bytes(),
                    body.len() as i64,
                    fields.as_bytes(),
                ],
            )?;
            c.execute(
                r#"INSERT INTO agent_recall_messages(
                     namespace_id, sequence, ordinal, run, turn, message, at, role,
                     body, body_encoding, body_bytes,
                     fields_json, fields_encoding, origin_json, internal,
                     attachments, references_json, references_encoding
                 ) VALUES(?1,?2,1,?3,'t1','m-tool',?4,'"tool_result"',?5,0,?6,?7,0,NULL,0,'[]','[]',0)"#,
                rusqlite::params![
                    ns_id,
                    first_seq,
                    self.run,
                    self.t0,
                    b"pruned_tool_noise_zebra".as_slice(),
                    23i64,
                    br#"[{"field":"body","start":0,"end":23,"internal":false}]"#.as_slice(),
                ],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO agent_catalog_messages(owner, session, sequence, message, at, preview)
                 VALUES(?1, ?2, ?3, 'm-user', ?4, 'preview')",
                rusqlite::params![self.owner_json, self.session, first_seq, self.t0],
            )?;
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
        .write(SeedRouteAndRecall {
            owner_json: owner_json.clone(),
            session: session.into(),
            run: run.to_string(),
            t0: t0 as i64,
        })
        .await
        .unwrap();

    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut_before_freeze = history.capture().await.unwrap();

    // Freeze + Tier 2 prune (slims Recall into packed blocks and snapshots fact_id).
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

    // Real RecallStore::search MUST find the archived session WITHOUT thawing it!
    let recall =
        maka_agent_state::recall::RecallStore::new(data.clone(), fx.owner.clone(), "ma_".into())
            .unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let batch = recall
        .search(
            maka_agent_state::recall::SearchQuery {
                terms: vec!["unique_quantum_banana_recall_needle".into()],
                session_id: None,
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                tool_before: None,
                transcript_only: true,
            },
            0,
            0,
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        batch.hits.len(),
        1,
        "archived session must be returned by RecallStore::search; gaps={:?} hits={:?}",
        batch.gaps,
        batch.hits.len()
    );
    assert_eq!(batch.hits[0].session.metadata.id, session);

    // Confirm session is STILL frozen after RecallStore::search (never thawed!).
    struct AssertStillArchived(String, String);
    impl Query for AssertStillArchived {
        type Output = bool;
        fn execute(self, c: &Connection) -> Result<bool, maka_event_log::StoreError> {
            is_archived_sync(c, &self.0, &self.1)
        }
    }
    assert!(
        data.query(AssertStillArchived(owner_json.clone(), session.into()))
            .await
            .unwrap(),
        "RecallStore::search must not thaw cold-archived sessions"
    );

    // SessionHistory::capture() (used by mirror_sync) MUST return the exact HistoryCut WITHOUT thawing.
    let cut_while_cold = history.capture().await.unwrap();
    assert_eq!(cut_while_cold, cut_before_freeze);
    assert!(
        data.query(AssertStillArchived(owner_json.clone(), session.into()))
            .await
            .unwrap(),
        "SessionHistory::capture() must not thaw cold-archived sessions"
    );

    // Mark the session retired (just as SessionControl does before release_removed_session),
    // then delete the still-frozen session: MUST succeed without FK errors and clean up Recall + catalog rows!
    struct MarkRetired(String);
    impl maka_event_log::writeback::Statement for MarkRetired {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed) VALUES(?1, 1, 0)",
                [&self.0],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    data.write(MarkRetired(session.into())).await.unwrap();
    fx.store
        .release_removed_session(fx.owner.clone(), session.into())
        .await
        .unwrap();

    struct AssertCleaned(i64, String, String);
    impl Query for AssertCleaned {
        type Output = ();
        fn execute(self, c: &Connection) -> Result<(), maka_event_log::StoreError> {
            let recall_msgs: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_messages WHERE namespace_id=?1",
                [self.0],
                |r| r.get(0),
            )?;
            let recall_blks: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_recall_blocks WHERE namespace_id=?1",
                [self.0],
                |r| r.get(0),
            )?;
            let catalog_msgs: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_catalog_messages WHERE owner=?1 AND session=?2",
                rusqlite::params![self.1, self.2],
                |r| r.get(0),
            )?;
            assert_eq!(recall_msgs, 0);
            assert_eq!(recall_blks, 0);
            assert_eq!(catalog_msgs, 0);
            Ok(())
        }
    }
    data.query(AssertCleaned(ns_id, owner_json, session.into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn cold_archive_auto_thaws_artifacts_history_views_and_inspection() {
    use maka_agent_facts::artifact::{Artifact, ArtifactKind, ArtifactSource, ToolReturn};
    use maka_agent_facts::durable::{ModelAttemptId, ToolKey};
    use maka_agent_state::artifacts::{ArtifactScope, ArtifactStore, SessionScope};

    let fx = Fixture::open().await;
    let session = "s-cold-reads-and-artifacts";
    let t0 = 1_700_000_000_000u64;
    let (run, head, claim) = fx.admit_at(session, t0).await;
    let turn_id = fx.store.find_run(run).await.unwrap().unwrap().spec.turn_id;

    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req_blob = ContentBlob::json(&step_spec(
        step,
        surface_blob.reference().clone(),
        fx.empty.reference().clone(),
    ))
    .unwrap();

    let data = fx.root.data_writer().unwrap();
    let artifacts = ArtifactStore::new(data.clone());
    let session_scope = SessionScope {
        owner: fx.owner.clone(),
        session: session.into(),
    };
    let artifact_bytes = b"cold-archive-artifact-payload-bytes-0123456789".to_vec();
    let uploaded = artifacts
        .upload(maka_agent_state::artifacts::Upload::new(
            session_scope.clone(),
            "op-upload-cold-1".into(),
            "logical-cold-1".into(),
            Artifact {
                id: maka_agent_facts::artifact::upload_artifact_id(session, "logical-cold-1"),
                session_id: session.into(),
                turn_id,
                created_at: t0 + 10,
                name: "note.txt".into(),
                kind: ArtifactKind::File,
                size_bytes: artifact_bytes.len() as u64,
                mime_type: Some("text/plain".into()),
                summary: Some(maka_agent_facts::artifact::content_digest(&artifact_bytes)),
                source: ArtifactSource::UserUpload,
            },
            artifact_bytes.clone(),
        ))
        .await
        .unwrap();
    let artifact_id = uploaded.artifact.id.clone();
    let published = uploaded.clone();
    let tool = ToolKey {
        attempt,
        call: "call-art-1".into(),
    };
    let tool_return = ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: vec![published.clone()],
        body: json!({
            "kind": "completed",
            "is_error": false,
            "value": "created artifact"
        }),
    };
    let tool_return_blob = ContentBlob::json(&tool_return).unwrap();
    let accepted_env = ContentBlob::json(&json!({
        "kind": "local",
        "result": tool_return_blob.reference(),
    }))
    .unwrap();

    let admitted_tool = fx
        .store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 3) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 4) as i64),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: maka_agent_facts::model::ModelPart::ToolCall {
                            call: maka_agent_facts::model::ModelToolCall {
                                id: "call-art-1".into(),
                                name: "Shell".into(),
                                input: maka_agent_facts::model::ToolInput::Json(
                                    json!({"command": "echo hi"}),
                                ),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: maka_agent_facts::durable::ToolDecision::Approved {
                            input: fx.empty.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: maka_agent_facts::durable::ToolDisplay {
                                title: None,
                                presentation: None,
                            },
                            semantics: maka_agent_facts::tools::ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(
                    Fact::ToolAdmitted { tool: tool.clone() },
                    UnixMillis((t0 + 9) as i64),
                ),
            ],
            vec![fx.empty.clone(), surface_blob, req_blob],
        )
        .await
        .unwrap()
        .head;
    let tail = fx
        .store
        .append(
            &claim,
            admitted_tool,
            vec![
                Change::new(
                    Fact::LocalToolReturned {
                        tool: tool.clone(),
                        settlement: maka_agent_facts::tool_call::ToolSettlement::Returned,
                        result: tool_return_blob.reference().clone(),
                        is_error: false,
                        cell_observation: None,
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool,
                        result: accepted_env.reference().clone(),
                        outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    },
                    UnixMillis((t0 + 15) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 20) as i64),
                ),
            ],
            vec![tool_return_blob, accepted_env],
        )
        .await
        .unwrap()
        .head;

    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let now_ms = t0 + 100 * MS_PER_DAY;

    let refreeze = || {
        let data = data.clone();
        let owner_json = owner_json.clone();
        async move {
            let out = maka_agent_state::cold_archive::freeze_session(
                &data,
                owner_json,
                session.into(),
                now_ms,
            )
            .await
            .unwrap();
            assert!(
                matches!(
                    out,
                    maka_agent_state::cold_archive::FreezeOutcome::Frozen { .. }
                ),
                "got {out:?}"
            );
        }
    };

    // 1. ArtifactStore::get (run-scoped) auto-thaws
    refreeze().await;
    let run_scope = ArtifactScope {
        owner: fx.owner.clone(),
        session: session.into(),
        run,
        through: tail.revision,
    };
    let got = artifacts
        .get(run_scope.clone(), artifact_id.clone())
        .await
        .unwrap()
        .expect("run-scoped artifact must be readable after cold archive");
    assert_eq!(got.payload, published.payload);

    // 2. ArtifactStore::resolve (session-scoped) auto-thaws
    refreeze().await;
    let resolved = artifacts
        .resolve(session_scope, artifact_id.clone())
        .await
        .unwrap()
        .expect("session-scoped artifact resolve must auto-thaw");
    assert_eq!(resolved.id, artifact_id);

    // 3. ArtifactStore::with_content (FnOnce streaming) auto-thaws
    refreeze().await;
    let streamed = artifacts
        .with_content(run_scope, artifact_id, |_art, reader| {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).unwrap();
            buf
        })
        .await
        .unwrap()
        .expect("with_content must auto-thaw and stream artifact bytes");
    assert_eq!(streamed, artifact_bytes);

    refreeze().await;
    let view = history.view_at(&cut, run).await.unwrap();
    assert_eq!(view.terminal, Some(Terminal::Completed));

    let expected_first = history.first_message(&cut).await.unwrap().map(|s| s.run);
    refreeze().await;
    let first = history.first_message(&cut).await.unwrap();
    assert_eq!(first.map(|s| s.run), expected_first);

    let latest = history.latest(&cut).await.unwrap();
    assert_eq!(latest.map(|s| s.run), Some(run));

    assert!(
        data.query(SessionTableCounts(owner_json.clone(), session.into()))
            .await
            .unwrap()
            .2
    );
    let _plan = history.project_base_plan(&cut).await.unwrap();

    // 5. session_history::inspection::read auto-thaws across all owners
    refreeze().await;
    let inspected = maka_agent_state::session_history::inspection::read(&data, session)
        .await
        .unwrap();
    assert!(!inspected.facts.is_empty());
}

#[tokio::test]
async fn unknown_tool_outcomes_search_consistently_across_live_and_snapshot() {
    use maka_agent_facts::tool_output::AcceptedToolResult;
    use maka_agent_state::session_history::navigation::SourceFind;
    use maka_agent_state::session_history::snapshot::CaptureRequest;
    use maka_agent_state::session_history::source_tree::SourceTree;

    let fx = Fixture::open().await;
    let data = fx.root.data_writer().unwrap();
    let session = "ma_test_unknown_tool_outcome_search";
    let t0 = 1_700_000_000_000u64;
    fx.root
        .create_session(
            session,
            "fp-unknown",
            &json!({"title":"Unknown","labels":[],"pinned":false}),
            t0,
        )
        .await
        .unwrap();
    let (run, head, claim) = fx.admit_at(session, t0).await;

    let step = StepId::new();
    let attempt = maka_agent_facts::durable::ModelAttemptId::new();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let req_spec = step_spec(
        step,
        surface_blob.reference().clone(),
        fx.empty.reference().clone(),
    );
    let req_blob = ContentBlob::json(&req_spec).unwrap();
    let provider_unknown_blob =
        ContentBlob::json(&AcceptedToolResult::ProviderOutcomeUnknown).unwrap();
    let outcome_unknown_blob = ContentBlob::json(&AcceptedToolResult::OutcomeUnknown {
        diagnostic: format!(
            "tool-timeout-8027 content_packs parseXMLReader #8316 性能优化 {}",
            "hello ".repeat(10240)
        ),
    })
    .unwrap();
    let local_unknown_blob = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: maka_agent_facts::tool_output::StoredToolResult::Inline(Box::new(
            maka_agent_facts::tool_output::ReturnedToolResult {
                output: maka_agent_facts::tool_output::ToolOutput::Text(
                    "local-return-unknown".into(),
                ),
                projection: maka_agent_facts::tool_output::DurableToolProjection::Failure,
                is_error: true,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            },
        )),
    })
    .unwrap();

    let tool_provider = maka_agent_facts::durable::ToolKey {
        attempt,
        call: "call-provider-unknown".into(),
    };
    let tool_outcome = maka_agent_facts::durable::ToolKey {
        attempt,
        call: "call-outcome-unknown".into(),
    };

    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 1) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis((t0 + 2) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 3) as i64),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: maka_agent_facts::model::ModelPart::ToolCall {
                            call: maka_agent_facts::model::ModelToolCall {
                                id: "call-provider-unknown".into(),
                                name: "web_search".into(),
                                input: maka_agent_facts::model::ToolInput::Json(json!({})),
                                provider_options: None,
                                provider_executed: true,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis((t0 + 4) as i64),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 1,
                        part: maka_agent_facts::model::ModelPart::ToolCall {
                            call: maka_agent_facts::model::ModelToolCall {
                                id: "call-outcome-unknown".into(),
                                name: "Shell".into(),
                                input: maka_agent_facts::model::ToolInput::Json(json!({})),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis((t0 + 5) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: maka_agent_facts::model::ModelUsage::default(),
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 6) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 7) as i64),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool_outcome.clone(),
                        decision: maka_agent_facts::durable::ToolDecision::Approved {
                            input: fx.empty.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: maka_agent_facts::durable::ToolDisplay {
                                title: None,
                                presentation: None,
                            },
                            semantics: maka_agent_facts::tools::ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis((t0 + 8) as i64),
                ),
                Change::new(
                    Fact::ToolAdmitted {
                        tool: tool_outcome.clone(),
                    },
                    UnixMillis((t0 + 9) as i64),
                ),
                Change::new(
                    Fact::LocalToolReturned {
                        tool: tool_outcome.clone(),
                        settlement: maka_agent_facts::tool_call::ToolSettlement::Unknown,
                        result: local_unknown_blob.reference().clone(),
                        is_error: true,
                        cell_observation: None,
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool: tool_provider,
                        result: provider_unknown_blob.reference().clone(),
                        outcome: maka_agent_facts::durable::AcceptedResult::ProviderOutcomeUnknown,
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool: tool_outcome,
                        result: outcome_unknown_blob.reference().clone(),
                        outcome: maka_agent_facts::durable::AcceptedResult::OutcomeUnknown,
                    },
                    UnixMillis((t0 + 11) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 12) as i64),
                ),
            ],
            vec![
                fx.empty.clone(),
                surface_blob,
                req_blob,
                provider_unknown_blob,
                outcome_unknown_blob,
                local_unknown_blob,
            ],
        )
        .await
        .unwrap();

    let recall =
        maka_agent_state::recall::RecallStore::new(data.clone(), fx.owner.clone(), "ma_".into())
            .unwrap();
    for term in [
        "content_packs",
        "packs",
        "parse",
        "XML",
        "reader",
        "#8316",
        "8316",
        "能优",
        "hello",
        "nt_pa",
        "优",
    ] {
        let batch = recall
            .search(
                maka_agent_state::recall::SearchQuery {
                    terms: vec![term.into()],
                    session_id: None,
                    since: None,
                    until: None,
                    exclude: None,
                    limit: Some(1),
                    transcript_only: false,
                    tool_before: None,
                },
                0,
                0,
                Default::default(),
            )
            .await
            .unwrap();
        assert!(batch.gaps.is_empty(), "{:?}", batch.gaps);
        if matches!(term, "nt_pa" | "优") {
            assert!(batch.hits.is_empty(), "{term}");
        } else {
            assert_eq!(batch.hits.len(), 1, "{term}");
            let hit = &batch.hits[0];
            if term == "hello" {
                assert_eq!(hit.anchor.role, maka_agent_state::recall::Role::User);
            } else {
                assert_eq!(hit.anchor.role, maka_agent_state::recall::Role::ToolResult);
                assert!(hit.score > 0.0 && hit.score < 0.55);
            }
        }
    }
    let history = SessionHistory::new(data, fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let snapshot = history
        .capture_snapshot(
            CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: cut.clone(),
            },
            stop.clone(),
        )
        .await
        .unwrap();

    let live_tree = SourceTree::live(&history, &cut, None).await.unwrap();
    let snapshot_tree = SourceTree::snapshot(&snapshot).await.unwrap();

    for query in ["Provider tool outcome unknown", "tool-timeout-8027"] {
        let req = SourceFind {
            after: None,
            query: query.into(),
            case_sensitive: false,
            whole_word: false,
            include_internal: true,
            fields: None,
            transcript_filter: Default::default(),
        };
        let live_hits = live_tree
            .find_page(req.clone(), stop.clone())
            .await
            .unwrap();
        let snap_hits = snapshot_tree.find_page(req, stop.clone()).await.unwrap();
        assert!(
            !live_hits.matches.is_empty(),
            "live search must find {query:?}"
        );
        assert!(
            !snap_hits.matches.is_empty(),
            "snapshot search must find {query:?}"
        );
        assert_eq!(live_hits.matches[0].field, snap_hits.matches[0].field);
    }
    let _ = run;
}

#[tokio::test]
async fn v107_repairs_hot_and_frozen_recall_without_reviving_slimmed_traces() {
    use maka_agent_state::{
        cold_archive::{FreezeOutcome, PruneOutcome, freeze_session, prune_archive_traces},
        recall::{ContextWindow, ExcludedTail, Hit, RecallStore, SearchQuery, backfill_step},
    };
    use recall_corpus::{Corpus, model_turn};
    use rusqlite::params;
    use tokio_util::sync::CancellationToken;

    async fn hits(recall: &RecallStore, term: &str, exclude: Option<ExcludedTail>) -> Vec<Hit> {
        let query = SearchQuery {
            terms: vec![term.into()],
            session_id: None,
            since: None,
            until: None,
            exclude,
            limit: None,
            transcript_only: false,
            tool_before: None,
        };
        let batch = recall
            .search(query, 1, 1, CancellationToken::new())
            .await
            .unwrap();
        assert!(batch.gaps.is_empty(), "{term}: {:?}", batch.gaps);
        batch.hits
    }

    let fx = Fixture::open().await;
    let data = fx.root.data_writer().unwrap();
    let owner = serde_json::to_string(&fx.owner).unwrap();
    let at = 1_700_000_000_000;
    let [hot, frozen, lagging, slimmed, chat] = [
        "v107-hot",
        "v107-frozen",
        "v107-lagging",
        "v107-slimmed",
        "v107-thinking",
    ];
    let db = fx
        ._temp
        .path()
        .join("root")
        .join(maka_event_log::root::ROOT_DATABASE);
    let fixture_recall = RecallStore::new(data.clone(), fx.owner.clone(), "v107-".into()).unwrap();
    let mut dirty = Vec::new();
    let mut frozen_probe = None;
    let mut lagging_completed = None;
    for (seed, session) in [3, 6, 0, 2, 1]
        .into_iter()
        .zip([frozen, lagging, hot, slimmed, chat])
    {
        fx.root
            .create_session(
                session,
                session,
                &json!({"title":session,"labels":[],"pinned":false}),
                at,
            )
            .await
            .unwrap();
        let (run, head, claim) = fx.admit_at(session, at).await;
        let Corpus {
            turn,
            contents,
            receipt,
            evidenced,
            host_return,
            completed,
        } = model_turn(run, at, seed, fx.empty.reference());
        if session == lagging {
            lagging_completed = completed;
        }
        let mut changes = turn.changes;
        if session == chat {
            use maka_agent_facts::model::ModelPart;
            changes.retain(|c| {
                matches!(
                    c.fact,
                    Fact::StepPrepared { .. }
                        | Fact::ModelAttemptPrepared { .. }
                        | Fact::ModelAttemptAdmitted { .. }
                        | Fact::ModelClosed { .. }
                        | Fact::ModelCleanupObserved { .. }
                        | Fact::ModelObserved {
                            part: ModelPart::Text { .. },
                            ..
                        }
                )
            });
        }
        changes.push(Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: None,
            },
            UnixMillis((at + 90) as i64),
        ));
        fx.store
            .append(&claim, head, changes, contents)
            .await
            .unwrap();
        if session == hot || session == slimmed {
            for i in 0..12 {
                let turn_at = at + 100 + i;
                let (_, head, claim) = fx.admit_at(session, turn_at).await;
                fx.store
                    .append(
                        &claim,
                        head,
                        vec![Change::new(
                            Fact::RunTerminated {
                                terminal: Terminal::Completed,
                                diagnostic: None,
                            },
                            UnixMillis((turn_at + 1) as i64),
                        )],
                        vec![],
                    )
                    .await
                    .unwrap();
            }
        }
        if session == frozen {
            let history = SessionHistory::new(data.clone(), fx.owner.clone(), session.into());
            let cut = history.capture().await.unwrap();
            let sequence = history
                .fact_sequence(&cut, run, host_return)
                .await
                .unwrap()
                .unwrap();
            frozen_probe = Some((sequence, completed.unwrap()));
        }
        if session == chat {
            let c = Connection::open(&db).unwrap();
            let lagging: bool = c.query_row(
                "SELECT COALESCE((SELECT sequence FROM agent_recall_heads WHERE owner=?1 AND session=?2),0)
                    < (SELECT MAX(h.sequence) FROM agent_session_history h JOIN agent_namespaces n
                       ON n.id=h.namespace_id WHERE n.owner=?1 AND n.session=?2)",
                params![owner, chat], |r| r.get(0),
            ).unwrap();
            assert!(
                lagging,
                "thinking-only fixture must freeze before its first Recall read"
            );
            drop(c);
            assert!(matches!(
                freeze_session(&data, owner.clone(), chat.into(), at + 40 * MS_PER_DAY)
                    .await
                    .unwrap(),
                FreezeOutcome::Frozen { .. }
            ));
            assert!(
                hits(&fixture_recall, "model-thought-1", None)
                    .await
                    .is_empty()
            );
            assert!(is_archived_sync(&Connection::open(&db).unwrap(), &owner, chat).unwrap());
            continue;
        }
        let term = if seed == 2 {
            "business-view-2".into()
        } else {
            format!("operation-view-{seed}")
        };
        assert_eq!(
            hits(&fixture_recall, &term, None).await.len(),
            1,
            "{session}"
        );
        if session != hot {
            assert!(matches!(
                freeze_session(&data, owner.clone(), session.into(), at + 40 * MS_PER_DAY)
                    .await
                    .unwrap(),
                FreezeOutcome::Frozen { .. }
            ));
        }
        if session != slimmed && session != lagging {
            dirty.push((session, receipt, evidenced));
        }
    }
    assert!(matches!(
        prune_archive_traces(&data, owner.clone(), slimmed.into())
            .await
            .unwrap(),
        PruneOutcome::Pruned { .. }
    ));
    let recent = "v107-recent";
    fx.root
        .create_session(
            recent,
            recent,
            &json!({"title":recent,"labels":[],"pinned":false}),
            at + 200,
        )
        .await
        .unwrap();
    let exec_desc = recall_corpus::blob(&json!({
        "protocol":"maka.native-executor-task",
        "source":{"executor_id":"external","package_id":"maka.agent.agent","entry_id":"external","activation":"recent"},
        "payload":{}
    }));
    let exec_backend = serde_json::from_value(json!({
        "kind":"executor", "selection":{"executor":"external","settings":{}}, "descriptor":fx.empty.reference()
    }))
    .unwrap();
    let (_, recent_head, recent_claim) = fx
        .admit_turn(
            recent,
            "recent-turn",
            "recent-prompt",
            at + 200,
            Some(exec_backend),
        )
        .await;
    let recent_task = maka_agent_facts::durable::ExternalTaskId::new();
    let recent_head = fx
        .store
        .append(
            &recent_claim,
            recent_head,
            vec![
                Change::new(
                    Fact::ExternalTaskPrepared {
                        task: recent_task,
                        descriptor: exec_desc.reference().clone(),
                        live_workspace: true,
                    },
                    UnixMillis((at + 201) as i64),
                ),
                Change::new(
                    Fact::ExternalTaskAdmitted { task: recent_task },
                    UnixMillis((at + 202) as i64),
                ),
            ],
            vec![exec_desc],
        )
        .await
        .unwrap()
        .head;
    let recent_tools: Vec<_> = (0..2_060_u64)
        .map(|i| {
            Change::new(
                Fact::ExternalTaskObserved {
                    task: recent_task,
                    index: i,
                    output: maka_agent_facts::executor::Output::ToolResult {
                        tool_call_id: format!("recent-tool-{i}"),
                        text: "operation-view-recent".into(),
                        is_error: false,
                        details: None,
                    },
                    model_time_ms: None,
                },
                UnixMillis((at + 203 + i) as i64),
            )
        })
        .collect();
    fx.store
        .append(&recent_claim, recent_head, recent_tools, vec![])
        .await
        .unwrap();
    assert_eq!(
        hits(&fixture_recall, "operation-view-recent", None)
            .await
            .len(),
        1
    );
    let (earlier, active_evidence) = frozen_probe.unwrap();
    drop(fixture_recall);
    drop(data);
    let Fixture {
        _temp,
        root,
        store,
        owner: run_owner,
        ..
    } = fx;
    drop(store);
    root.shutdown().await.unwrap();
    drop(root);
    let base = _temp.path();
    let path = base.join("root");
    let archive = |c: &Connection, session| -> (Vec<u8>, i64, i64, bool) {
        c.query_row("SELECT payload,archived_at_ms,last_activity_ms,recall_slimmed FROM agent_session_archives WHERE session=?",
            [session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap()
    };
    let unreferenced = |c: &Connection| -> i64 {
        c.query_row("SELECT count(*) FROM contents c WHERE NOT EXISTS (SELECT 1 FROM content_references r WHERE r.content_id=c.id)", [], |r| r.get(0)).unwrap()
    };
    let trace_count = |c: &Connection| -> i64 {
        c.query_row(r#"SELECT count(*) FROM agent_recall_messages d JOIN agent_namespaces n ON n.id=d.namespace_id
            WHERE n.session=? AND (d.internal=1 OR d.role IN ('"tool_result"','"tool_call"'))"#, [slimmed], |r| r.get(0)).unwrap()
    };
    let thinking_block = |c: &Connection| -> i64 {
        c.query_row(
            r#"SELECT d.block_id FROM agent_recall_messages d JOIN agent_namespaces n ON n.id=d.namespace_id
                WHERE n.session=? AND d.role='"assistant"' AND d.internal=1"#,
            [chat], |r| r.get(0),
        ).unwrap()
    };
    let (old_frozen, old_lagging, old_slimmed, old_unreferenced) = {
        let c = Connection::open(&db).unwrap();
        maka_event_log::content::register_sql_functions(&c).unwrap();
        for configure in maka_agent_state::MIGRATIONS
            .iter()
            .filter_map(|m| m.configure)
        {
            configure(&c).unwrap();
        }
        c.execute("DELETE FROM pending_content_releases", [])
            .unwrap();
        for (session, receipt, evidenced) in dirty {
            let winner = evidenced.last().unwrap().to_string();
            let raw = receipt.to_string();
            let fields =
                json!([{"field":"result","start":0,"end":raw.len(),"internal":false}]).to_string();
            let row: i64 = c.query_row(
                "UPDATE agent_recall_messages SET block_id=NULL,block_slot=NULL,body=?2,body_encoding=0,
                  body_bytes=?3,fields_json=?4,fields_encoding=0,internal=0 WHERE message=?1 RETURNING id",
                params![winner, raw.as_bytes(), raw.len(), fields.as_bytes()], |r| r.get(0)).unwrap();
            c.execute("DELETE FROM agent_recall_word_terms WHERE rowid=?", [row])
                .unwrap();
            c.execute("INSERT INTO agent_recall_word_terms(rowid,words) VALUES(?, 'state domain statedomain')", [row]).unwrap();
            if session == hot {
                for fact in evidenced {
                    c.execute(
                        "INSERT INTO agent_recall_legacy_evidenced(fact_id) VALUES(?)",
                        [fact.to_string()],
                    )
                    .unwrap();
                }
            } else {
                c.execute(
                    "INSERT INTO agent_recall_legacy_evidenced(fact_id) VALUES(?)",
                    [active_evidence.to_string()],
                )
                .unwrap();
            }
        }
        c.execute_batch(
            "DELETE FROM agent_recall_messages WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE session='v107-lagging');
            DELETE FROM agent_recall_blocks WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE session='v107-lagging');
            DELETE FROM agent_recall_heads WHERE session='v107-lagging';
            DELETE FROM pending_content_releases;
            CREATE VIRTUAL TABLE agent_recall_terms USING fts5(grams,tokenize='ascii',detail=none,content='',contentless_delete=1);
            INSERT INTO agent_recall_backfill SELECT 0,MAX(id),0,(SELECT MAX(id) FROM agent_recall_messages) FROM agent_recall_blocks;
            UPDATE agent_recall_meta SET flags=flags & ~48;
            DROP TRIGGER agent_recall_meta_stage;
            DROP TABLE agent_recall_tool_stages;
            DROP TABLE agent_recall_stage_backfill;
            DROP TABLE agent_recall_block_repack;
            DROP INDEX agent_recall_user_origin;
            DELETE FROM _sqlx_migrations WHERE version IN (107, 108, 112);",
        )
        .unwrap();
        assert_eq!(trace_count(&c), 0);
        (
            archive(&c, frozen),
            archive(&c, lagging),
            archive(&c, slimmed),
            unreferenced(&c),
        )
    };
    assert!(old_frozen.0.starts_with(b"MKSA") && !old_frozen.3 && old_slimmed.3);

    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TEMP TRIGGER reject_frozen_recall BEFORE DELETE ON agent_recall_messages
             WHEN OLD.namespace_id=(SELECT id FROM agent_namespaces WHERE session='v107-frozen')
             BEGIN SELECT RAISE(ABORT, 'fixture rejects frozen Recall rebuild'); END;",
        )
        .unwrap();
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let before: i64 = c
            .query_row("SELECT COUNT(*) FROM agent_recall_word_terms WHERE agent_recall_word_terms MATCH 'statedomain'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, 2);
        maka_event_log::migration::run(&c, &catalog).unwrap();
        let latest_version = catalog.iter().map(|m| m.version).max().unwrap();
        assert_eq!(
            c.query_row("SELECT MAX(version) FROM _sqlx_migrations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            latest_version
        );
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM _sqlx_migrations WHERE version IN (107,108,112) AND success",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            3
        );
        assert!(
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_stage_backfill)",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert!(
            !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_tool_stages)",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert_eq!(
            c.query_row("SELECT COUNT(*) FROM agent_recall_word_terms WHERE agent_recall_word_terms MATCH 'statedomain'", [], |r| r.get::<_, i64>(0)).unwrap(),
            before
        );
        assert_eq!(archive(&c, frozen), old_frozen);
    }

    let root_owner = RootOwner::open_existing(&path, &root_namespaces(base)).unwrap();
    let root = open_root(root_owner.into(), i64::MAX).await;
    let data = root.data_writer().unwrap();
    let c = Connection::open(&db).unwrap();
    let dialog_rows = |session| -> Vec<(i64, i64)> {
        c.prepare(r#"SELECT d.id,d.block_id FROM agent_recall_messages d JOIN agent_namespaces n ON n.id=d.namespace_id
                   WHERE n.session=? AND d.internal=0 AND d.role IN ('"user"','"assistant"','"failure"')
                   ORDER BY d.id"#).unwrap()
            .query_map([session], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap()
    };
    let tool_rows = |session| -> std::collections::BTreeMap<(i64, i64), i64> {
        c.prepare(r#"SELECT d.sequence,d.ordinal,d.id FROM agent_recall_messages d JOIN agent_namespaces n ON n.id=d.namespace_id
                   WHERE n.session=? AND d.role IN ('"tool_call"','"tool_result"') ORDER BY d.id"#).unwrap()
            .query_map([session], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?))).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap()
    };
    let blocks = |rows: &[(i64, i64)]| {
        rows.iter()
            .map(|&(_, block)| block)
            .collect::<std::collections::BTreeSet<_>>()
    };
    while c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_recall_backfill)",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    {
        assert!(backfill_step(&data).await.unwrap());
    }
    let old_thinking_block = thinking_block(&c);
    let compact_hot = dialog_rows(hot);
    let (hot_tools, frozen_tools) = (tool_rows(hot), tool_rows(frozen));
    assert!(compact_hot.len() >= 12);
    assert_eq!(
        blocks(&compact_hot).len(),
        1,
        "0106 packs short dialog runs together"
    );
    while backfill_step(&data).await.unwrap() {}
    assert_eq!(dialog_rows(hot), compact_hot);
    for (session, before) in [(hot, &hot_tools), (frozen, &frozen_tools)] {
        assert!(!before.is_empty());
        for (position, id) in tool_rows(session) {
            if let Some(old_id) = before.get(&position) {
                assert_eq!(*old_id, id, "tool row moved in {session} at {position:?}");
            }
        }
    }
    assert!(
        tool_rows(frozen).values().max() < tool_rows(hot).values().min(),
        "older Tier-1 frozen tool rowids must remain below newer hot tool rowids"
    );
    let recall = RecallStore::new(data, run_owner, "v107-".into()).unwrap();
    let winners = hits(&recall, "operation-view", None).await;
    let sessions = winners
        .iter()
        .map(|hit| hit.cut.session.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        sessions,
        [hot, recent, frozen, lagging].into_iter().collect()
    );
    let frozen_hit = winners
        .iter()
        .find(|hit| hit.cut.session == frozen)
        .unwrap();
    let excluded = ExcludedTail {
        session_id: frozen.into(),
        turn_id: frozen_hit.anchor.turn_id.clone(),
        covered_through: earlier,
    };
    for (term, tail, count) in [
        ("host-view-3", Some(excluded), 1),
        ("host-view-3", None, 0),
        ("child-rejected-probe", None, 3),
        ("stateDomain", None, 0),
        ("vm_bound", None, 0),
        ("business-view-2", None, 0),
    ] {
        assert_eq!(hits(&recall, term, tail).await.len(), count, "{term}");
    }
    {
        let c = Connection::open(&db).unwrap();
        assert_eq!(
            thinking_block(&c),
            old_thinking_block,
            "v107 rebuilt a thinking-only archive"
        );
        assert_eq!(archive(&c, frozen), old_frozen);
        assert_eq!(archive(&c, lagging), old_lagging);
        assert_eq!(archive(&c, slimmed), old_slimmed);
        assert_eq!(unreferenced(&c), old_unreferenced);
        assert_eq!(trace_count(&c), 0);
        let (reference, bytes): (Option<i64>, usize) = c
            .query_row(
                "SELECT body_ref_sequence, body_bytes FROM agent_recall_messages WHERE fact_id=?",
                [active_evidence.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(reference, None);
        assert!(bytes >= "cell-completed-probe".len(), "bytes={bytes}");
        let pruned_cell: bool = c
            .query_row(
                "SELECT d.body_bytes=0 AND st.superseded_from_sequence<=d.body_ref_sequence
                 AND st.superseded_until_sequence IS NULL
             FROM agent_recall_messages d JOIN agent_recall_tool_stages st ON st.id=d.id
             WHERE d.fact_id=?",
                [lagging_completed.unwrap().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(pruned_cell);
    }
    let mut query = SearchQuery {
        terms: vec!["operation-view".into()],
        session_id: None,
        since: None,
        until: None,
        exclude: None,
        limit: Some(16),
        transcript_only: false,
        tool_before: None,
    };
    let first = recall
        .search(query.clone(), 0, 0, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        first.hits.iter().any(|hit| hit.cut.session == recent),
        "{:?}",
        first.hits
    );
    assert!(first.hits.iter().all(|hit| hit.cut.session != frozen));
    let mut next_before = first.next_tool_before;
    assert!(
        next_before.is_some(),
        "older tools must exceed the first-page budget"
    );
    let mut found_frozen = false;
    while let Some(before) = next_before {
        query.tool_before = Some(before);
        let older = recall
            .search(query.clone(), 0, 0, CancellationToken::new())
            .await
            .unwrap();
        if older.hits.iter().any(|hit| hit.cut.session == frozen) {
            found_frozen = true;
            break;
        }
        next_before = older.next_tool_before;
    }
    assert!(
        found_frozen,
        "frozen archive must remain reachable via tool_before pagination"
    );
    assert!(is_archived_sync(&c, &owner, frozen).unwrap());
    let retained = recall
        .context(
            frozen.into(),
            active_evidence.to_string(),
            ContextWindow {
                before: 0,
                after: 0,
            },
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(retained.anchor.fact, active_evidence);
    assert_eq!(retained.anchor.body.trim(), "cell-completed-probe");
    let slimmed_dialog = dialog_rows(slimmed);
    recall.rebuild(hot.into()).await.unwrap();
    assert_eq!(blocks(&dialog_rows(hot)).len(), 1);
    assert_eq!(
        dialog_rows(hot)
            .iter()
            .map(|&(id, _)| id)
            .collect::<Vec<_>>(),
        compact_hot.iter().map(|&(id, _)| id).collect::<Vec<_>>()
    );
    recall.rebuild(slimmed.into()).await.unwrap();
    assert!(!is_archived_sync(&Connection::open(&db).unwrap(), &owner, slimmed).unwrap());
    let thawed_dialog = dialog_rows(slimmed);
    assert_eq!(blocks(&thawed_dialog).len(), 1);
    assert_eq!(
        thawed_dialog.iter().map(|&(id, _)| id).collect::<Vec<_>>(),
        slimmed_dialog.iter().map(|&(id, _)| id).collect::<Vec<_>>()
    );
    let restored = hits(&recall, "business-view-2", None).await;
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].cut.session, slimmed);
    assert!(hits(&recall, "stateDomain", None).await.is_empty());
    root.shutdown().await.unwrap();
}

#[tokio::test]
async fn large_content_survives_gc_range_reads_and_portable_snapshot() {
    use maka_agent_state::session_history::snapshot::CaptureRequest;
    use maka_event_log::{
        StoreError, content,
        writeback::{Prepared, Statement},
    };
    use sha2::{Digest, Sha256};
    use tokio_util::sync::CancellationToken;
    struct Attach(RunId, Vec<u8>);
    impl Statement for Attach {
        type Value = ();
        type Output = ();
        fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
            let sha = maka_agent_facts::artifact::content_digest(&self.1);
            let cid = content::put(c, &sha, &self.1)?;
            c.execute(
                "INSERT INTO agent_content_pins(run,content_id) VALUES(?,?)",
                rusqlite::params![self.0.to_string(), cid],
            )?;
            c.execute("INSERT INTO agent_history_content_refs(run,content_id,first_sequence) SELECT run,?,admission_sequence FROM agent_runs WHERE run=?",rusqlite::params![cid,self.0.to_string()])?;
            Ok(Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }
    struct Pins;
    impl Query for Pins {
        type Output = Vec<String>;
        fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
            Ok(c.prepare("SELECT content_sha256 FROM contents c JOIN agent_archive_content_pins a ON c.id=a.content_id")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
        }
    }
    let fx = Fixture::open().await;
    let session = "portable-archive";
    let (run, head, claim) = fx.admit_at(session, 1000).await;
    fx.store
        .append(
            &claim,
            head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(2000),
            )],
            vec![],
        )
        .await
        .unwrap();
    let data = fx.root.data_writer().unwrap();
    let history = fx.store.session_history(fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let media: Vec<u8> = (0u32..5000)
        .flat_map(|i| Sha256::digest(i.to_le_bytes()))
        .collect();
    let text = b"archive boundary\n".repeat(12_000);
    let sources = [media, text];
    for bytes in &sources {
        data.write(Attach(run, bytes.clone())).await.unwrap();
    }
    let owner = fx.owner.clone();
    let outcome = maka_agent_state::cold_archive::freeze_session(
        &data,
        serde_json::to_string(&owner).unwrap(),
        session.into(),
        3000,
    )
    .await
    .unwrap();
    assert!(matches!(
        outcome,
        maka_agent_state::cold_archive::FreezeOutcome::Frozen { .. }
    ));
    fx.root.compact_storage().await.unwrap();
    assert_eq!(
        data.query(Pins).await.unwrap(),
        vec![maka_agent_facts::artifact::content_digest(&sources[0])]
    );
    for bytes in &sources {
        let blob = ContentBlob::new(bytes.clone());
        assert_eq!(
            &history.content(run, blob.reference()).await.unwrap(),
            bytes
        );
        assert_eq!(
            history
                .chunk(&cut, run, blob.reference(), 65530, 80)
                .await
                .unwrap(),
            bytes[65530..65610]
        );
    }
    let (generation, payload) = data.query(ArchiveState).await.unwrap();
    assert_eq!(generation, 1);
    let summary = maka_agent_state::storage::inspect(&data).await.unwrap();
    assert!(summary.total_session_unique_bytes >= (sources[0].len() + payload.len()) as u64);
    let stop = CancellationToken::new();
    let snapshot = history
        .capture_snapshot(
            CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut,
            },
            stop.clone(),
        )
        .await
        .unwrap();
    let archive = snapshot
        .export(tempfile::tempfile().unwrap())
        .await
        .unwrap();
    drop((snapshot, history, data, claim));
    fx.root.shutdown().await.unwrap();
    drop(fx);
    let dst = Fixture::open().await;
    let imported = dst
        .store
        .session_history(owner, "destination".into())
        .import_snapshot(Uuid::new_v4(), archive.history, archive.file, stop)
        .await
        .unwrap();
    for bytes in sources {
        let blob = ContentBlob::new(bytes.clone());
        assert_eq!(
            imported.chunk(blob.reference(), 0, u32::MAX).await.unwrap(),
            bytes
        );
    }
}

#[tokio::test]
async fn cold_zero_thaw_reads_filter_realtime_latest_compaction_live_observation_and_paging() {
    use maka_agent_facts::{
        accounting::Outcome,
        context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
            ModelClosureProtocol, ModelPurpose, SummaryResult, TextSummary,
        },
        durable::{BackendSpec, Budget, ModelAttemptId, RunOrigin, RunSpec, Trigger},
        execution::CollaborationMode,
        input::RunInput,
        language::Language,
        model::{ModelFinishReason, ModelUsage},
    };
    use maka_plugin_core::operation::OperationCleanup;

    let fx = Fixture::open().await;
    let session = "sess-cold-zero-thaw-main-align";
    let t0 = 1_700_000_000_000u64;
    let (msg_run, head, claim) = fx.admit_at(session, t0).await;

    // Emit two model attempts plus a ContextCompacted fact on the normal message run so
    // cold paging exercises attempt_steps_for() and latest_compaction_id() has a target.
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let step1 = StepId::new();
    let attempt1 = ModelAttemptId::new();
    let req1 = ContentBlob::json(&step_spec(
        step1,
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
                        step: step1,
                        request: req1.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt1,
                        step: step1,
                    },
                    UnixMillis((t0 + 20) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt1,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 30) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt: attempt1,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: ModelUsage {
                            input_tokens: Some(40),
                            output_tokens: Some(10),
                            cache_read_tokens: None,
                            cache_write_tokens: None,
                            reasoning_tokens: None,
                        },
                        protocol: json!({}),
                    },
                    UnixMillis((t0 + 40) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt: attempt1,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 50) as i64),
                ),
            ],
            vec![surface.clone(), req1],
        )
        .await
        .unwrap()
        .head;

    let history = fx.store.session_history(fx.owner.clone(), session.into());
    let cut_before_compact = history.capture().await.unwrap();
    let summary_step = StepId::new();
    let summary_attempt = ModelAttemptId::new();
    let source_capture = ContentBlob::json(&maka_agent_facts::history_snapshot::RequestSource {
        cut: cut_before_compact.clone(),
        current: cut_before_compact.clone(),
        current_revision: head.revision,
    })
    .unwrap();
    let provenance = ContentBlob::json(&json!({
        "resumeModel": null,
        "compactionRequest": null,
        "codexPreflight": null,
        "routeIdentity": null,
        "requestCompression": null,
        "estimatedInputTokens": 100,
        "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
        "modelContext": null,
        "previousCheckpointId": null,
    }))
    .unwrap();
    let mut summary_spec = step_spec(
        summary_step,
        surface.reference().clone(),
        fx.empty.reference().clone(),
    );
    summary_spec.source_capture = source_capture.reference().clone();
    summary_spec.provenance = provenance.reference().clone();
    summary_spec.accounting.purpose = ModelPurpose::Summary;
    let summary_req = ContentBlob::json(&summary_spec).unwrap();
    let summary_text = "compacted-summary".to_string();
    let closure = serde_json::to_value(&ModelClosureProtocol {
        model_time_ms: Some(10),
        finish_reason: ModelFinishReason::Stop,
        provider_options: None,
        cache_read_reported: None,
        response_id: None,
        model: Some("fixture".into()),
        timestamp: None,
        compaction: None,
        summary: Some(SummaryResult::Text {
            summary: TextSummary {
                text: summary_text.clone(),
            },
        }),
    })
    .unwrap();
    let baseline = ContentBlob::json(&CompactedContext {
        source_capture: source_capture.reference().clone(),
        checkpoint: ContextCheckpoint {
            mode: CheckpointMode::Standalone,
            covered_through: cut_before_compact.through_sequence,
            source_digest: fx.empty.reference().digest.clone(),
            previous_checkpoint_id: None,
            summary: CheckpointContent::Text(summary_text),
            summary_step_id: summary_step,
        },
        native: None,
        summary_origin: None,
        memory_projection: None,
        work_facts_delta: None,
    })
    .unwrap();
    let compact_change = Change::new(
        Fact::ContextCompacted {
            baseline: baseline.reference().clone(),
        },
        UnixMillis((t0 + 100) as i64),
    );
    let expected_compaction_id = compact_change.id;
    fx.store
        .append(
            &claim,
            head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: summary_step,
                        request: summary_req.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis((t0 + 60) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: summary_attempt,
                        step: summary_step,
                    },
                    UnixMillis((t0 + 70) as i64),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: summary_attempt,
                        upstream: json!({}),
                    },
                    UnixMillis((t0 + 80) as i64),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt: summary_attempt,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: ModelUsage {
                            input_tokens: Some(80),
                            output_tokens: Some(15),
                            cache_read_tokens: None,
                            cache_write_tokens: None,
                            reasoning_tokens: None,
                        },
                        protocol: closure,
                    },
                    UnixMillis((t0 + 90) as i64),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt: summary_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 95) as i64),
                ),
                compact_change,
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((t0 + 110) as i64),
                ),
            ],
            vec![source_capture, provenance, summary_req, baseline],
        )
        .await
        .unwrap();

    // Admit a newer realtime=1 voice run after the normal message run and terminate it.
    let rt_input = ContentBlob::json(&RunInput::Realtime {
        provider: "voice".into(),
        model: "live".into(),
    })
    .unwrap();
    let rt_spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.into(),
        owner: fx.owner.clone(),
        turn_id: Uuid::new_v4().to_string(),
        origin: RunOrigin::Local,
        trigger: Trigger::Realtime,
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
        backend: BackendSpec::Realtime {
            provider: "voice".into(),
            model: "live".into(),
        },
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        memory_projection: None,
        work_facts_delta: None,
        memory_admission: Default::default(),
        automatic_memory_epoch: None,
        system_prompt: fx.empty.reference().clone(),
        tool_selection: fx.empty.reference().clone(),
        input: rt_input.reference().clone(),
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    let rt_run = RunId::new();
    let rt_head = fx
        .store
        .admit(maka_agent_state::Admission::with_identity(
            rt_run,
            rt_spec,
            UnixMillis((t0 + 200) as i64),
            vec![fx.empty.clone(), rt_input],
        ))
        .await
        .unwrap()
        .head;
    let rt_claim = fx.store.claim(rt_run).await.unwrap();
    fx.store
        .append(
            &rt_claim,
            rt_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis((t0 + 210) as i64),
            )],
            vec![],
        )
        .await
        .unwrap();

    // Capture hot baseline paging order before freezing.
    let hot_cut = history.capture().await.unwrap();
    let hot_all = history.page(&hot_cut, 0, 100).await.unwrap().items;
    let hot_seqs: Vec<u64> = hot_all.iter().map(|i| i.sequence).collect();
    assert!(hot_seqs.len() >= 10);

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let frozen = maka_agent_state::cold_archive::freeze_session(
        &data,
        owner_json.clone(),
        session.into(),
        t0 + 100 * MS_PER_DAY,
    )
    .await
    .unwrap();
    assert!(matches!(
        frozen,
        maka_agent_state::cold_archive::FreezeOutcome::Frozen { .. }
    ));

    // Zero-thaw checks:
    // 1. latest() must skip the newer realtime=1 voice run and return msg_run.
    let cold_cut = history.capture().await.unwrap();
    assert_eq!(cold_cut, hot_cut);
    let latest = history.latest(&cold_cut).await.unwrap().unwrap();
    assert_eq!(latest.run, msg_run);

    // 2. latest_compaction_id() must return the compaction fact without thawing.
    assert_eq!(
        history.latest_compaction_id().await.unwrap(),
        Some(expected_compaction_id)
    );

    // 3. live_observation() must resolve latest terminal RunView + remembered_backend descriptor without thawing.
    let obs = history.live_observation().await.unwrap();
    let obs_latest = obs.latest.expect("latest run observation");
    assert_eq!(obs_latest.source.run, msg_run);
    assert_eq!(obs_latest.view.terminal, Some(Terminal::Completed));
    let remembered = obs.remembered_backend.expect("remembered backend");
    assert_eq!(remembered.run, msg_run);
    assert!(remembered.descriptor.is_some());

    // 4. Forward page() and backward previous_page() across small page sizes match hot sequences.
    let mut fwd = Vec::new();
    let mut cursor = 0u64;
    loop {
        let p = history.page(&cold_cut, cursor, 3).await.unwrap();
        fwd.extend(p.items.iter().map(|i| i.sequence));
        match p.next {
            Some(next) => cursor = next,
            None => break,
        }
    }
    assert_eq!(fwd, hot_seqs);

    let mut rev_pages = Vec::new();
    let mut before = None;
    loop {
        let p = history.previous_page(&cold_cut, before, 3).await.unwrap();
        rev_pages.push(p.items.iter().map(|i| i.sequence).collect::<Vec<_>>());
        match p.next {
            Some(next) => before = Some(next),
            None => break,
        }
    }
    rev_pages.reverse();
    let bwd: Vec<u64> = rev_pages.into_iter().flatten().collect();
    assert_eq!(bwd, hot_seqs);

    // Verify zero-thaw invariant held across every read above.
    let (facts, hist, archived, _) = data
        .query(SessionTableCounts(owner_json, session.into()))
        .await
        .unwrap();
    assert!(archived, "session must remain cold-archived");
    assert_eq!((facts, hist), (0, 0));
}

#[tokio::test]
async fn cold_archived_external_effect_resolves_descriptor_and_binding_without_thaw() {
    use maka_agent_facts::{
        durable::{
            BackendSpec, Budget, ExecutionIdentity, ExternalTaskId, RunOrigin, RunSpec, Trigger,
        },
        execution::CollaborationMode,
        executor::{Selection as ExecutorSelection, Settings as ExecutorSettings},
        external_effects::{
            ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey,
            StoredExternalEffectDescriptor, StoredExternalReturn,
        },
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, Placement, RootSourceMessage},
        tool_call::ToolOrigin,
        tool_output::{DurableToolProjection, ToolOutput},
        tools::ToolDefinition,
    };
    use maka_plugin_core::operation::OperationCleanup;

    let fx = Fixture::open().await;
    let session = "sess-cold-external-effect";
    let t0 = 1_700_000_000_000u64;
    let turn_id = Uuid::new_v4().to_string();
    let run = RunId::new();

    let input_text = MessageInput::from("run external tool");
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
    let run_input = ContentBlob::json(&RunInput::Message {
        content: msg.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![msg],
    })
    .unwrap();
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.into(),
        owner: fx.owner.clone(),
        turn_id: turn_id.clone(),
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
        backend: BackendSpec::Executor {
            selection: ExecutorSelection {
                host_root_id: None,
                executor: "external".into(),
                settings: ExecutorSettings::default(),
            },
            descriptor: fx.empty.reference().clone(),
        },
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        memory_projection: None,
        work_facts_delta: None,
        memory_admission: Default::default(),
        automatic_memory_epoch: None,
        system_prompt: fx.empty.reference().clone(),
        tool_selection: fx.empty.reference().clone(),
        input: run_input.reference().clone(),
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    let head = fx
        .store
        .admit(maka_agent_state::Admission::with_identity(
            run,
            spec,
            UnixMillis(t0 as i64),
            vec![fx.empty.clone(), run_input],
        ))
        .await
        .unwrap()
        .head;
    let claim = fx.store.claim(run).await.unwrap();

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
        "payload": {"stage": "prepared"}
    }))
    .unwrap();
    let task_binding = ContentBlob::json(&json!({
        "protocol": "maka.native-executor-task",
        "source": {
            "executor_id": "external",
            "package_id": "maka.agent.agent",
            "entry_id": "external",
            "activation": activation
        },
        "payload": {"stage": "bound"}
    }))
    .unwrap();
    let tool_def = ToolDefinition {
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
        input: json!({"command": "echo cold"}),
        definition: tool_def,
        catalog_digest: fx.empty.reference().digest.clone(),
        resources: vec![],
    };
    let stored_descriptor = StoredExternalEffectDescriptor::with_definition_ref(
        &effect_descriptor,
        def_blob.reference().clone(),
    );
    let descriptor_blob = ContentBlob::json(&stored_descriptor).unwrap();
    let returned_blob = ContentBlob::json(&StoredExternalReturn::from_output(
        &ToolOutput::Text("cold-ok".into()),
        false,
        &DurableToolProjection::Text {
            text: "cold-ok".into(),
        },
        vec![],
        None,
    ))
    .unwrap();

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
                    UnixMillis((t0 + 10) as i64),
                ),
                Change::new(
                    Fact::ExternalTaskAdmitted { task },
                    UnixMillis((t0 + 20) as i64),
                ),
                Change::new(
                    Fact::ExternalTaskBound {
                        task,
                        descriptor: task_binding.reference().clone(),
                    },
                    UnixMillis((t0 + 25) as i64),
                ),
            ],
            vec![task_descriptor, task_binding],
        )
        .await
        .unwrap()
        .head;
    let returned_change = Change::new(
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned {
                key,
                output: returned_blob.reference().clone(),
                finish_turn: false,
            },
        },
        UnixMillis((t0 + 45) as i64),
    );
    let returned_fact_id = returned_change.id.to_string();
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
                    UnixMillis((t0 + 30) as i64),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Admitted {
                            key,
                            approval: None,
                        },
                    },
                    UnixMillis((t0 + 35) as i64),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::CleanupObserved {
                            key,
                            cleanup: OperationCleanup::Confirmed,
                        },
                    },
                    UnixMillis((t0 + 40) as i64),
                ),
                returned_change,
                Change::new(
                    Fact::ExternalTaskCleanupObserved {
                        task,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis((t0 + 48) as i64),
                ),
                Change::new(
                    Fact::ExternalTaskClosed {
                        task,
                        outcome: Terminal::Failed,
                        diagnostic: Some("finished".into()),
                        final_message: None,
                    },
                    UnixMillis((t0 + 50) as i64),
                ),
                Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Failed,
                        diagnostic: Some("finished".into()),
                    },
                    UnixMillis((t0 + 60) as i64),
                ),
            ],
            vec![def_blob, descriptor_blob, returned_blob],
        )
        .await
        .unwrap();

    let data = fx.root.data_writer().unwrap();
    let owner_json = serde_json::to_string(&fx.owner).unwrap();
    let frozen = maka_agent_state::cold_archive::freeze_session(
        &data,
        owner_json.clone(),
        session.into(),
        t0 + 100 * MS_PER_DAY,
    )
    .await
    .unwrap();
    assert!(matches!(
        frozen,
        maka_agent_state::cold_archive::FreezeOutcome::Frozen { .. }
    ));

    let history = fx.store.session_history(fx.owner.clone(), session.into());
    let cut = history.capture().await.unwrap();
    let locator = returned_fact_id;
    // Zero-thaw resolve_tool_result invokes external_effects::read_descriptor -> read_task_source,
    // exercising both task.descriptor and task.binding reads from the cold archive.
    let resolved = history
        .resolve_tool_result(&cut, &locator)
        .await
        .unwrap()
        .expect("resolved external effect tool result");
    assert_eq!(resolved.tool_name, "Shell");

    let (facts, hist, archived, _) = data
        .query(SessionTableCounts(owner_json, session.into()))
        .await
        .unwrap();
    assert!(archived, "session must remain cold-archived");
    assert_eq!((facts, hist), (0, 0));
}
