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
    configuration::policy::StorageLifecyclePolicy,
    durable::{Fact, Terminal, UnixMillis},
};
use maka_agent_state::{
    Change,
    cold_archive::{FreezeOutcome, apply_storage_lifecycle, freeze_session_sync, is_archived_sync},
    recall::RecallStore,
};
use maka_event_log::{
    connection::Query,
    writeback::{Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[allow(dead_code)]
use crate::recall_corpus;
use recall_corpus::Fixture;

type RecallHeadFixture = Fixture;

trait RecallHeadFixtureExt {
    async fn create_session(&self, id: &str, at_ms: u64);
    async fn append_turn(&self, session: &str, turn_id: &str, prompt: &str, at_ms: u64);
    fn recall(&self, prefix: &str) -> RecallStore;
    fn owner_json(&self) -> String;
}

impl RecallHeadFixtureExt for Fixture {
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

    async fn append_turn(&self, session: &str, turn_id: &str, prompt: &str, at_ms: u64) {
        let (_run, head, claim) = self.admit_turn(session, turn_id, prompt, at_ms, None).await;
        self.store
            .append(
                &claim,
                head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis((at_ms + 50) as i64),
                )],
                Vec::new(),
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

    fn owner_json(&self) -> String {
        serde_json::to_string(&self.owner).unwrap()
    }
}

async fn search(recall: &RecallStore, term: &str) -> maka_agent_state::recall::Batch {
    recall
        .search(
            maka_agent_state::recall::SearchQuery {
                terms: vec![term.into()],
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
            CancellationToken::new(),
        )
        .await
        .unwrap()
}

struct ExecSessionSql(String, String, String);

impl Statement for ExecSessionSql {
    type Value = usize;
    type Output = usize;
    fn execute(&self, c: &Connection) -> Result<Prepared<usize>, maka_event_log::StoreError> {
        let changed = c.execute(&self.0, params![self.1, self.2])?;
        Ok(Prepared {
            value: changed,
            changed: changed > 0,
            notification: Default::default(),
        })
    }
    fn committed(value: usize) -> usize {
        value
    }
    fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
        false
    }
}

struct ReadRecallHead(String, String);

impl Query for ReadRecallHead {
    type Output = Option<(i64, String)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT sequence, digest FROM agent_recall_heads WHERE owner=?1 AND session=?2",
            params![self.0, self.1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
    }
}

struct ReadLatestHistoryHead(String, String);

impl Query for ReadLatestHistoryHead {
    type Output = Option<(i64, String)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT h.sequence, h.prefix_digest
             FROM agent_session_history h
             JOIN agent_namespaces ns ON ns.id=h.namespace_id
             WHERE ns.owner=?1 AND ns.session=?2
             ORDER BY h.sequence DESC LIMIT 1",
            params![self.0, self.1],
            |r| {
                Ok((
                    r.get(0)?,
                    maka_agent_state::session_history::decode_prefix_digest(r.get_ref(1)?)?,
                ))
            },
        )
        .optional()?)
    }
}

async fn head(fx: &RecallHeadFixture, session: &str) -> Option<(i64, String)> {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadRecallHead(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn latest_history_head(fx: &RecallHeadFixture, session: &str) -> Option<(i64, String)> {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadLatestHistoryHead(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

struct ReadArchived(String, String);

impl Query for ReadArchived {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        is_archived_sync(c, &self.0, &self.1)
    }
}

async fn archived(fx: &RecallHeadFixture, session: &str) -> bool {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadArchived(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

struct ReadHasRecallGap(String, String);

impl Query for ReadHasRecallGap {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_recall_gaps WHERE owner=?1 AND session=?2)",
        )?
        .query_row(params![self.0, self.1], |r| r.get(0))?)
    }
}

struct ReadHasRecallMessages(String, String);

impl Query for ReadHasRecallMessages {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.prepare_cached(
            "SELECT EXISTS(
               SELECT 1 FROM agent_recall_messages m
               JOIN agent_namespaces ns ON ns.id=m.namespace_id
               WHERE ns.owner=?1 AND ns.session=?2
             )",
        )?
        .query_row(params![self.0, self.1], |r| r.get(0))?)
    }
}

async fn has_recall_messages(fx: &RecallHeadFixture, session: &str) -> bool {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadHasRecallMessages(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn exec(fx: &RecallHeadFixture, sql: &str, session: &str) {
    fx.root
        .data_writer()
        .unwrap()
        .write(ExecSessionSql(
            sql.to_owned(),
            fx.owner_json(),
            session.into(),
        ))
        .await
        .unwrap();
}

struct ExecBatchSql(String);

impl Statement for ExecBatchSql {
    type Value = usize;
    type Output = usize;
    fn execute(&self, c: &Connection) -> Result<Prepared<usize>, maka_event_log::StoreError> {
        c.execute_batch(&self.0)?;
        Ok(Prepared {
            value: 1,
            changed: true,
            notification: Default::default(),
        })
    }
    fn committed(value: usize) -> usize {
        value
    }
    fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
        false
    }
}

async fn exec_batch(fx: &RecallHeadFixture, sql: &str) {
    fx.root
        .data_writer()
        .unwrap()
        .write(ExecBatchSql(sql.to_owned()))
        .await
        .unwrap();
}

// Facts carry FK dependents beyond the history projection; drop them in the
// same order cold-archive freeze uses before removing the authoritative rows.
const ERASE_FACT_DEPENDENTS_SQL: &[&str] = &[
    "DELETE FROM agent_history_content_refs WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_cells WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_diagnostic_coverage WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_diagnostics WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_external_publication_items WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_external_publications WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_external_effects WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_external_steering WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_continuation_successors WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2) OR source_run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_history_snapshot_adoptions WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_artifact_run_bindings WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_model_items WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_attempt_ids WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_request_specs WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_attempts WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_steps WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_tools WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_approvals WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_blockers WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_waits WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_operation_pins WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_answer_parts WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_content_pins WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
    "DELETE FROM agent_facts WHERE run IN (SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2)",
];

async fn erase_authoritative_facts(fx: &RecallHeadFixture, session: &str) {
    for sql in ERASE_FACT_DEPENDENTS_SQL {
        exec(fx, sql, session).await;
    }
}

struct SyncFreeze(String, String, u64);

impl Statement for SyncFreeze {
    type Value = FreezeOutcome;
    type Output = FreezeOutcome;
    fn execute(
        &self,
        c: &Connection,
    ) -> Result<Prepared<FreezeOutcome>, maka_event_log::StoreError> {
        let outcome = freeze_session_sync(c, &self.0, &self.1, self.2)?;
        let changed = matches!(
            outcome,
            FreezeOutcome::Frozen { .. } | FreezeOutcome::DeferredRecall { .. }
        );
        Ok(Prepared {
            value: outcome,
            changed,
            notification: Default::default(),
        })
    }
    fn committed(value: FreezeOutcome) -> FreezeOutcome {
        value
    }
    fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
        false
    }
}

struct ReadFactCount(String, String);

impl Query for ReadFactCount {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_run_specs s
             JOIN agent_facts f ON f.run=s.run
             WHERE s.owner=?1 AND s.session=?2",
            params![self.0, self.1],
            |r| r.get(0),
        )?)
    }
}

struct ReadHistoryCount(String, String);

impl Query for ReadHistoryCount {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_session_history h
             JOIN agent_namespaces ns ON ns.id=h.namespace_id
             WHERE ns.owner=?1 AND ns.session=?2",
            params![self.0, self.1],
            |r| r.get(0),
        )?)
    }
}

struct ReadHistoryContentRefs(String, String);

impl Query for ReadHistoryContentRefs {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_history_content_refs r
             JOIN agent_run_specs s ON s.run=r.run
             WHERE s.owner=?1 AND s.session=?2",
            params![self.0, self.1],
            |r| r.get(0),
        )?)
    }
}

struct ReadRecallMessageCount(String, String);

impl Query for ReadRecallMessageCount {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_recall_messages m
             JOIN agent_namespaces ns ON ns.id=m.namespace_id
             WHERE ns.owner=?1 AND ns.session=?2",
            params![self.0, self.1],
            |r| r.get(0),
        )?)
    }
}

async fn history_content_refs(fx: &RecallHeadFixture, session: &str) -> i64 {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadHistoryContentRefs(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn recall_message_count(fx: &RecallHeadFixture, session: &str) -> i64 {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadRecallMessageCount(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn history_count(fx: &RecallHeadFixture, session: &str) -> i64 {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadHistoryCount(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn fact_count(fx: &RecallHeadFixture, session: &str) -> i64 {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadFactCount(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

fn matches_head(actual: Option<(i64, String)>, expected: &(i64, String)) -> bool {
    actual.as_ref() == Some(expected)
}

#[tokio::test]
async fn recall_head_out_of_range_recovers_on_search_and_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_head_out_of_range";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "alpha head divergence needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert_eq!(initial.hits.len(), 1);
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    assert_eq!(initial.hits[0].session.metadata.id, session);

    exec(
        &fx,
        "UPDATE agent_recall_heads SET sequence = sequence + 1 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    let recovered = search(&recall, "needle").await;
    assert_eq!(recovered.hits.len(), 1);
    assert!(recovered.gaps.is_empty(), "gaps={:?}", recovered.gaps);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "search repair must restore the canonical head"
    );

    exec(
        &fx,
        "UPDATE agent_recall_heads SET sequence = sequence + 1 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "ensure_session_caught_up must repair a divergent head"
    );
    let after_ensure = search(&recall, "needle").await;
    assert_eq!(after_ensure.hits.len(), 1);
    assert!(after_ensure.gaps.is_empty(), "gaps={:?}", after_ensure.gaps);
}

#[tokio::test]
async fn recall_head_digest_mismatch_recovers_on_search_and_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_head_digest_mismatch";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "beta digest divergence needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert_eq!(initial.hits.len(), 1);
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    assert!(
        matches_head(latest_history_head(&fx, session).await, &expected_head),
        "head must match the canonical history tail"
    );

    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "catch-up precheck must detect a same-sequence digest mismatch and repair it"
    );

    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    let recovered = search(&recall, "needle").await;
    assert_eq!(recovered.hits.len(), 1);
    assert!(recovered.gaps.is_empty(), "gaps={:?}", recovered.gaps);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "search repair must restore the canonical digest"
    );

    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    fx.append_turn(session, "t-2", "gamma later needle", 3_000)
        .await;
    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    let expected_latest = latest_history_head(&fx, session)
        .await
        .expect("history tail after second turn");
    assert!(
        expected_latest.0 > expected_head.0,
        "second turn must advance the canonical history tail"
    );
    assert!(
        matches_head(head(&fx, session).await, &expected_latest),
        "rebuild must advance the head exactly to the latest canonical history tail"
    );
    let after_ensure = search(&recall, "needle").await;
    assert_eq!(after_ensure.hits.len(), 2);
    assert!(after_ensure.gaps.is_empty(), "gaps={:?}", after_ensure.gaps);
}

#[tokio::test]
async fn live_history_catches_up_only_to_the_requested_cut() {
    use maka_agent_state::session_history::source_tree::SourceTree;

    let fx = RecallHeadFixture::open().await;
    let session = "ma_pinned_history";
    fx.create_session(session, 1_000).await;
    let history = fx.store.session_history(fx.owner.clone(), session.into());
    fx.append_turn(session, "t-1", "first", 2_000).await;
    let first = history.capture().await.unwrap();
    fx.append_turn(session, "t-2", "second", 3_000).await;
    let latest = history.capture().await.unwrap();
    assert!(latest.through_sequence > first.through_sequence);

    let tree = SourceTree::live(&history, &first).await.unwrap();
    let rows = tree.positions(None, false, false, 10).await.unwrap();
    assert!(!rows.is_empty());
    let pinned = head(&fx, session).await.unwrap();
    assert_eq!(pinned.0 as u64, first.through_sequence);

    let stop = CancellationToken::new();
    stop.cancel();
    assert!(
        SourceTree::live_with_stop(&history, &latest, Some(&stop))
            .await
            .is_err()
    );
    assert_eq!(head(&fx, session).await.unwrap(), pinned);

    let tree = SourceTree::live(&history, &latest).await.unwrap();
    assert!(tree.positions(None, false, false, 10).await.unwrap().len() > rows.len());
}

#[tokio::test]
async fn recall_head_divergence_recovers_on_cut_scoped_reads() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_head_cut_scoped_reads";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "epsilon cut divergence needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert_eq!(initial.hits.len(), 1);
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let cut = recall.capture(session.into(), None).await.unwrap();
    assert!(cut.through_sequence > 0);

    exec(
        &fx,
        "UPDATE agent_recall_heads SET sequence = sequence + 1 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    let positions = recall
        .positions(
            cut.clone(),
            None,
            false,
            false,
            10,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!positions.is_empty());
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "cut-scoped reads must repair a divergent head"
    );

    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_session_caught_up_through(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
        Some(cut.through_sequence),
        Some(&CancellationToken::new()),
    )
    .await
    .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "through-bounded catch-up must repair a same-sequence digest mismatch"
    );
}

#[tokio::test]
async fn orphan_recall_messages_without_head_recover_on_search_and_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_orphan_recall_messages";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "delta orphan messages needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert_eq!(initial.hits.len(), 1);
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");

    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    let recovered = search(&recall, "needle").await;
    assert_eq!(recovered.hits.len(), 1);
    assert!(recovered.gaps.is_empty(), "gaps={:?}", recovered.gaps);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "search repair must recreate the head"
    );

    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "ensure_session_caught_up must recreate the head"
    );
    let after_ensure = search(&recall, "needle").await;
    assert_eq!(after_ensure.hits.len(), 1);
    assert!(after_ensure.gaps.is_empty(), "gaps={:?}", after_ensure.gaps);
}

#[tokio::test]
async fn archived_recall_head_divergence_surfaces_gaps_without_thawing() {
    let fx = RecallHeadFixture::open().await;
    let digest_session = "ma_archived_digest";
    let sequence_session = "ma_archived_sequence";
    let missing_session = "ma_archived_missing";
    let healthy_session = "ma_archived_healthy";
    let unindexed_session = "ma_archived_unindexed";
    for session in [
        digest_session,
        sequence_session,
        missing_session,
        healthy_session,
    ] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "omega archived divergence needle", 2_000)
            .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 4);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    fx.create_session(unindexed_session, 1_000).await;
    fx.append_turn(
        unindexed_session,
        "t-1",
        "theta unindexed archive quill",
        2_000,
    )
    .await;
    let digest_head = head(&fx, digest_session).await.expect("digest head");
    let sequence_head = head(&fx, sequence_session).await.expect("sequence head");

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        2_000 + 100 * 86_400_000,
        false,
        Some(8),
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 5);
    for session in [
        digest_session,
        sequence_session,
        missing_session,
        healthy_session,
        unindexed_session,
    ] {
        assert!(archived(&fx, session).await);
    }

    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        digest_session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_recall_heads SET sequence = sequence + 1 WHERE owner=?1 AND session=?2",
        sequence_session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        missing_session,
    )
    .await;
    // Freeze now indexes lagging sessions before archiving; simulate a legacy
    // archive that was frozen without ever building a Recall head.
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        unindexed_session,
    )
    .await;

    let divergent = [
        digest_session,
        sequence_session,
        missing_session,
        unindexed_session,
    ];
    let unrelated = search(&recall, "nonexistent_archive_term").await;
    assert!(unrelated.hits.is_empty());
    for session in divergent {
        assert!(
            unrelated.gaps.iter().any(|gap| gap.contains(session)),
            "missing gap for {session}: {:?}",
            unrelated.gaps
        );
    }
    assert!(
        !unrelated
            .gaps
            .iter()
            .any(|gap| gap.contains(healthy_session)),
        "healthy archived session must not report a gap: {:?}",
        unrelated.gaps
    );

    let after = search(&recall, "needle").await;
    for session in divergent {
        assert!(
            after.gaps.iter().any(|gap| gap.contains(session)),
            "missing gap for {session}: {:?}",
            after.gaps
        );
        assert!(
            archived(&fx, session).await,
            "search must not thaw archived session {session} on diverged head"
        );
    }
    assert!(
        !after.gaps.iter().any(|gap| gap.contains(healthy_session)),
        "healthy archived session must not report a gap: {:?}",
        after.gaps
    );
    assert_eq!(after.hits.len(), 1);
    assert_eq!(after.hits[0].session.metadata.id, healthy_session);

    let quill = search(&recall, "quill").await;
    assert!(quill.hits.is_empty());
    assert!(
        quill.gaps.iter().any(|gap| gap.contains(unindexed_session)),
        "never-indexed archived session must report a gap: {:?}",
        quill.gaps
    );

    maka_agent_state::recall::ensure_session_caught_up(&data, &fx.owner, digest_session)
        .await
        .unwrap();
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    for session in divergent.iter().chain([healthy_session].iter()) {
        assert!(
            archived(&fx, session).await,
            "automatic catch-up must not thaw archived session {session}"
        );
    }
    assert_eq!(
        head(&fx, digest_session).await,
        Some((
            digest_head.0,
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".to_owned()
        ))
    );
    assert_eq!(
        head(&fx, sequence_session).await,
        Some((sequence_head.0 + 1, sequence_head.1.clone()))
    );
    assert_eq!(head(&fx, missing_session).await, None);
}

#[tokio::test]
async fn freeze_catches_up_lagging_recall_and_keeps_archives_searchable() {
    let fx = RecallHeadFixture::open().await;
    let unindexed_session = "ma_freeze_unindexed";
    let orphan_session = "ma_freeze_orphan";
    for session in [unindexed_session, orphan_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "phi freeze completeness quill", 2_000)
            .await;
    }

    let recall = fx.recall("ma_");
    // Index only the orphan session, then wipe its head so freeze must repair it.
    let scoped = recall
        .search(
            maka_agent_state::recall::SearchQuery {
                terms: vec!["quill".into()],
                session_id: Some(orphan_session.into()),
                since: None,
                until: None,
                exclude: None,
                limit: Some(10),
                transcript_only: false,
                tool_before: None,
            },
            0,
            0,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(scoped.hits.len(), 1);
    let orphan_head = head(&fx, orphan_session).await.expect("orphan head");
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        orphan_session,
    )
    .await;
    assert_eq!(head(&fx, unindexed_session).await, None);

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        2_000 + 100 * 86_400_000,
        false,
        Some(8),
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 2);
    assert_eq!(sweep.deferred_recall, 0);
    for session in [unindexed_session, orphan_session] {
        assert!(archived(&fx, session).await);
    }
    assert!(head(&fx, unindexed_session).await.is_some());
    assert!(
        matches_head(head(&fx, orphan_session).await, &orphan_head),
        "freeze must repair orphan Recall messages before archiving"
    );

    let frozen = search(&recall, "quill").await;
    assert_eq!(frozen.hits.len(), 2);
    assert!(frozen.gaps.is_empty(), "gaps={:?}", frozen.gaps);
    for session in [unindexed_session, orphan_session] {
        assert!(
            archived(&fx, session).await,
            "search must read complete frozen archives without thawing"
        );
    }
}

#[tokio::test]
async fn empty_history_with_surviving_facts_repairs_projection_on_search() {
    let fx = RecallHeadFixture::open().await;
    let indexed_session = "ma_projection_loss_indexed";
    let orphan_session = "ma_projection_loss_orphan";
    let digest_session = "ma_projection_loss_digest";
    for session in [indexed_session, orphan_session, digest_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "psi projection loss needle", 2_000)
            .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 3);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let indexed_head = head(&fx, indexed_session).await.expect("indexed head");
    let orphan_head = head(&fx, orphan_session).await.expect("orphan head");
    let digest_head = head(&fx, digest_session).await.expect("digest head");

    let unindexed_session = "ma_projection_loss_unindexed";
    fx.create_session(unindexed_session, 1_000).await;
    fx.append_turn(
        unindexed_session,
        "t-1",
        "psi projection loss needle",
        2_000,
    )
    .await;
    assert_eq!(head(&fx, unindexed_session).await, None);
    assert!(!has_recall_messages(&fx, unindexed_session).await);

    for session in [
        indexed_session,
        orphan_session,
        digest_session,
        unindexed_session,
    ] {
        exec(
            &fx,
            "DELETE FROM agent_session_history WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
            session,
        )
        .await;
    }
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        orphan_session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        digest_session,
    )
    .await;

    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), 4);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    let repaired_sessions: Vec<&str> = repaired
        .hits
        .iter()
        .map(|hit| hit.session.metadata.id.as_str())
        .collect();
    for session in [
        indexed_session,
        orphan_session,
        digest_session,
        unindexed_session,
    ] {
        assert!(repaired_sessions.contains(&session), "missing {session}");
        let expected_head = if session == indexed_session {
            indexed_head.clone()
        } else if session == orphan_session {
            orphan_head.clone()
        } else if session == digest_session {
            digest_head.clone()
        } else {
            latest_history_head(&fx, session)
                .await
                .expect("history projection rebuilt from authoritative facts")
        };
        assert!(
            matches_head(head(&fx, session).await, &expected_head),
            "projection repair must restore the canonical head for {session}"
        );
        assert!(
            matches_head(latest_history_head(&fx, session).await, &expected_head),
            "history projection must be rebuilt from authoritative facts for {session}"
        );
    }
}

#[tokio::test]
async fn stale_recall_without_history_is_cleared_on_search() {
    let fx = RecallHeadFixture::open().await;
    let head_session = "ma_stale_empty_head";
    let orphan_session = "ma_stale_empty_orphan";
    let gap_session = "ma_stale_empty_gap";
    for session in [head_session, orphan_session, gap_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "tau stale history needle", 2_000)
            .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 3);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    assert!(head(&fx, head_session).await.is_some());
    assert!(head(&fx, orphan_session).await.is_some());

    for session in [head_session, orphan_session, gap_session] {
        exec(
            &fx,
            "DELETE FROM agent_session_history WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
            session,
        )
        .await;
        erase_authoritative_facts(&fx, session).await;
    }
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        orphan_session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_messages WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
        gap_session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        gap_session,
    )
    .await;
    exec(
        &fx,
        "INSERT INTO agent_recall_gaps(owner,session,sequence,reason) VALUES(?1,?2,1,'synthetic gap')",
        gap_session,
    )
    .await;

    let repaired = search(&recall, "needle").await;
    assert!(repaired.hits.is_empty());
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    for session in [head_session, orphan_session, gap_session] {
        assert_eq!(head(&fx, session).await, None);
        assert!(!has_recall_messages(&fx, session).await);
    }
    let gaps_left: bool = fx
        .root
        .data_writer()
        .unwrap()
        .query(ReadHasRecallGap(fx.owner_json(), gap_session.into()))
        .await
        .unwrap();
    assert!(
        !gaps_left,
        "stale recall gap must be cleared by search repair"
    );
    let data = fx.root.data_writer().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner),
    )
    .await
    .expect("owner catch-up must reach a fixed point")
    .unwrap();
    for session in [head_session, orphan_session, gap_session] {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            maka_agent_state::recall::ensure_session_caught_up(&data, &fx.owner, session),
        )
        .await
        .expect("session catch-up must settle after stale cleanup")
        .unwrap();
    }
}

#[tokio::test]
async fn owner_catch_up_repairs_head_divergence() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_owner_divergence";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "upsilon owner divergence needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert_eq!(initial.hits.len(), 1);
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let data = fx.root.data_writer().unwrap();

    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "owner catch-up must repair a same-sequence digest mismatch"
    );

    exec(
        &fx,
        "UPDATE agent_recall_heads SET sequence = sequence + 1 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "owner catch-up must repair an out-of-range head"
    );

    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "owner catch-up must repair orphan Recall messages"
    );

    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn explicit_rebuild_thaws_archived_session_and_restores_head() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_explicit_rebuild_archived";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "sigma explicit rebuild needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert_eq!(initial.hits.len(), 1);
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        2_000 + 100 * 86_400_000,
        false,
        Some(8),
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert!(archived(&fx, session).await);
    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    recall.rebuild(session.into()).await.unwrap();
    assert!(!archived(&fx, session).await);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "explicit rebuild must restore the canonical head"
    );
    let after = search(&recall, "needle").await;
    assert_eq!(after.hits.len(), 1);
    assert!(after.gaps.is_empty(), "gaps={:?}", after.gaps);
}

#[tokio::test]
async fn through_bounded_catch_up_repairs_truncated_history_before_recall() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_truncated_through_bound";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "xi truncated bounded needle alpha", 2_000)
        .await;
    fx.append_turn(session, "t-2", "xi truncated bounded needle beta", 3_000)
        .await;

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 2);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let cut = recall.capture(session.into(), None).await.unwrap();

    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence > (
             SELECT MIN(sequence) FROM agent_session_history
             WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           )",
        session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    maka_agent_state::recall::ensure_session_caught_up_through(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
        Some(cut.through_sequence),
        Some(&CancellationToken::new()),
    )
    .await
    .unwrap();
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "through-bounded catch-up must project Recall after repairing truncated history"
    );
    assert!(
        matches_head(latest_history_head(&fx, session).await, &expected_head),
        "through-bounded catch-up must restore the full history projection"
    );
    let after = search(&recall, "needle").await;
    assert_eq!(after.hits.len(), 2);
    assert!(after.gaps.is_empty(), "gaps={:?}", after.gaps);
}

#[tokio::test]
async fn freeze_repairs_truncated_history_and_archives_all_facts() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_freeze_truncated_history";
    fx.create_session(session, 1_000).await;
    fx.append_turn(
        session,
        "t-1",
        "omicron freeze truncated needle alpha",
        2_000,
    )
    .await;
    fx.append_turn(
        session,
        "t-2",
        "omicron freeze truncated needle beta",
        3_000,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence > (
             SELECT MIN(sequence) FROM agent_session_history
             WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           )",
        session,
    )
    .await;

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        3_000 + 100 * 86_400_000,
        false,
        Some(8),
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.deferred_recall, 0);
    assert!(archived(&fx, session).await);

    let recall = fx.recall("ma_");
    let frozen = search(&recall, "needle").await;
    assert_eq!(frozen.hits.len(), 2);
    assert!(frozen.gaps.is_empty(), "gaps={:?}", frozen.gaps);
}

#[tokio::test]
async fn sync_freeze_defers_when_catch_up_cannot_repair_history() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_sync_freeze_deferred";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "pi sync freeze deferred needle", 2_000)
        .await;
    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE sequence=(
           SELECT f.sequence FROM agent_facts f
           JOIN agent_run_specs s ON s.run=f.run
           WHERE s.owner=?1 AND s.session=?2
           ORDER BY f.sequence DESC LIMIT 1
         )",
        session,
    )
    .await;
    exec_batch(&fx, "DROP TRIGGER IF EXISTS content_immutable").await;
    exec(
        &fx,
        "UPDATE contents SET payload=X'00', encoding=0 WHERE id=(
           SELECT f.body_content_id FROM agent_facts f
           JOIN agent_run_specs s ON s.run=f.run
           WHERE s.owner=?1 AND s.session=?2
           ORDER BY f.sequence DESC LIMIT 1
         )",
        session,
    )
    .await;

    let history_before = history_count(&fx, session).await;
    let refs_before = history_content_refs(&fx, session).await;
    let messages_before = recall_message_count(&fx, session).await;
    let head_before = head(&fx, session).await;
    let outcome = fx
        .root
        .data_writer()
        .unwrap()
        .write(SyncFreeze(fx.owner_json(), session.into(), 5_000))
        .await
        .unwrap();
    assert!(matches!(outcome, FreezeOutcome::DeferredRecall { .. }));
    assert!(
        !archived(&fx, session).await,
        "failed Recall catch-up must defer freeze instead of archiving a partial session"
    );
    assert_eq!(
        history_count(&fx, session).await,
        history_before,
        "deferred sync freeze must roll back partial history edits"
    );
    assert_eq!(
        history_content_refs(&fx, session).await,
        refs_before,
        "deferred sync freeze must roll back partial content-ref edits"
    );
    assert_eq!(
        recall_message_count(&fx, session).await,
        messages_before,
        "deferred sync freeze must roll back partial Recall edits"
    );
    assert_eq!(
        head(&fx, session).await,
        head_before,
        "deferred sync freeze must preserve the Recall head"
    );
}

#[tokio::test]
async fn lifecycle_sweep_defers_bad_catch_up_without_aborting_other_sessions() {
    let fx = RecallHeadFixture::open().await;
    let bad_session = "ma_sweep_bad_catch_up";
    let good_session = "ma_sweep_good_catch_up";
    for session in [bad_session, good_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "rho sweep isolation needle", 2_000)
            .await;
    }
    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence=(
             SELECT f.sequence FROM agent_facts f
             JOIN agent_run_specs s ON s.run=f.run
             WHERE s.owner=?1 AND s.session=?2
             ORDER BY f.sequence DESC LIMIT 1
           )",
        bad_session,
    )
    .await;
    exec_batch(&fx, "DROP TRIGGER IF EXISTS content_immutable").await;
    exec(
        &fx,
        "UPDATE contents SET payload=X'00', encoding=0 WHERE id=(
           SELECT f.body_content_id FROM agent_facts f
           JOIN agent_run_specs s ON s.run=f.run
           WHERE s.owner=?1 AND s.session=?2
           ORDER BY f.sequence DESC LIMIT 1
         )",
        bad_session,
    )
    .await;

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        2_000 + 100 * 86_400_000,
        false,
        Some(8),
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.deferred_recall, 1);
    assert_eq!(sweep.deferred_recall_reasons.len(), 1);
    assert!(archived(&fx, good_session).await);
    assert!(!archived(&fx, bad_session).await);
}

#[tokio::test]
async fn lifecycle_freeze_repairs_empty_history_from_facts() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_freeze_empty_history";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "xi freeze empty history needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;

    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
        session,
    )
    .await;
    assert_eq!(history_count(&fx, session).await, 0);

    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        3_000 + 100 * 86_400_000,
        false,
        Some(8),
    )
    .await
    .unwrap();
    assert_eq!(sweep.frozen_sessions, 1);
    assert_eq!(sweep.deferred_recall, 0);
    assert!(archived(&fx, session).await);

    recall.rebuild(session.into()).await.unwrap();
    assert!(!archived(&fx, session).await);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let thawed = search(&recall, "needle").await;
    assert_eq!(thawed.hits.len(), expected_hits);
    assert!(thawed.gaps.is_empty(), "gaps={:?}", thawed.gaps);
}
