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
    cold_archive::{
        FreezeOutcome, apply_storage_lifecycle, freeze_session, freeze_session_sync,
        is_archived_sync,
    },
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
#[path = "support/recall_corpus.rs"]
mod recall_corpus;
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

struct ReadCatalogLastSequence(String, String);

impl Query for ReadCatalogLastSequence {
    type Output = Option<i64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT last_sequence FROM agent_catalog_sessions WHERE owner=?1 AND session=?2",
            params![self.0, self.1],
            |r| r.get(0),
        )
        .optional()?)
    }
}

struct ReadCatalogTerminalSequence(String, String);

impl Query for ReadCatalogTerminalSequence {
    type Output = Option<i64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT terminal_sequence FROM agent_catalog_sessions WHERE owner=?1 AND session=?2",
            params![self.0, self.1],
            |r| r.get(0),
        )
        .optional()?)
    }
}

struct ReadHistoryPrefixBytesCount(String, String, Vec<u8>);

impl Query for ReadHistoryPrefixBytesCount {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_session_history h
             JOIN agent_namespaces ns ON ns.id=h.namespace_id
             WHERE ns.owner=?1 AND ns.session=?2 AND h.prefix_digest=?3",
            params![self.0, self.1, &self.2[..]],
            |r| r.get(0),
        )?)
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

struct ReadOrphanMetaCount(String, String);

impl Query for ReadOrphanMetaCount {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_recall_meta m
             JOIN agent_namespaces ns ON ns.id=m.ns_id
             WHERE ns.owner=?1 AND ns.session=?2 AND m.id=999999",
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

async fn catalog_last_sequence(fx: &RecallHeadFixture, session: &str) -> Option<i64> {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadCatalogLastSequence(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn catalog_terminal_sequence(fx: &RecallHeadFixture, session: &str) -> Option<i64> {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadCatalogTerminalSequence(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

async fn history_prefix_bytes_count(fx: &RecallHeadFixture, session: &str, bytes: &[u8]) -> i64 {
    fx.root
        .data_writer()
        .unwrap()
        .query(ReadHistoryPrefixBytesCount(
            fx.owner_json(),
            session.into(),
            bytes.to_vec(),
        ))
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
    for session in [head_session, orphan_session, gap_session] {
        assert_eq!(
            catalog_last_sequence(&fx, session).await,
            Some(0),
            "orphaned catalog sequence must be reconciled for {session}"
        );
        assert_eq!(
            catalog_terminal_sequence(&fx, session).await,
            Some(0),
            "orphaned catalog terminal sequence must be cleared for {session}"
        );
    }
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

    let expected_catalog = catalog_last_sequence(&fx, session)
        .await
        .expect("catalog row exists");
    exec(
        &fx,
        "UPDATE agent_catalog_sessions
         SET last_sequence=last_sequence+1000
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    assert_eq!(
        catalog_last_sequence(&fx, session).await,
        Some(expected_catalog),
        "owner divergence repair must reconcile the stale catalog sequence"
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
async fn truncated_history_tail_repairs_without_dropping_facts() {
    let fx = RecallHeadFixture::open().await;
    let full_head_session = "ma_truncated_full_head";
    let tail_head_session = "ma_truncated_tail_head";
    for session in [full_head_session, tail_head_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "nu truncated history needle alpha", 2_000)
            .await;
        fx.append_turn(session, "t-2", "nu truncated history needle beta", 3_000)
            .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 4);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let full_head = head(&fx, full_head_session).await.expect("full head");
    let tail_head = head(&fx, tail_head_session).await.expect("tail head");

    for session in [full_head_session, tail_head_session] {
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
    }
    exec(
        &fx,
        "UPDATE agent_recall_heads
         SET sequence = (
               SELECT MAX(sequence) FROM agent_session_history
               WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
             ),
             digest = (
               SELECT 'sha256:' || lower(hex(prefix_digest)) FROM agent_session_history
               WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
               ORDER BY sequence DESC LIMIT 1
             )
         WHERE owner=?1 AND session=?2",
        tail_head_session,
    )
    .await;

    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), 4);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    for (session, expected) in [
        (full_head_session, &full_head),
        (tail_head_session, &tail_head),
    ] {
        assert!(
            matches_head(head(&fx, session).await, expected),
            "history repair must keep the full canonical head for {session}"
        );
        assert!(
            matches_head(latest_history_head(&fx, session).await, expected),
            "history projection must be restored through the latest fact for {session}"
        );
        let latest = latest_history_head(&fx, session).await;
        assert_eq!(head(&fx, session).await, latest);
    }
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
async fn room_catalog_sequence_does_not_flag_history_or_hang_owner_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let room_session = "ma_room_catalog_a";
    let lagging_session = "ma_room_catalog_b";
    for session in [room_session, lagging_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "phi room catalog needle", 2_000)
            .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 2);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);

    exec(
        &fx,
        "INSERT INTO agent_rooms(session,owner) VALUES(?2,?1)",
        room_session,
    )
    .await;
    exec(
        &fx,
        "INSERT INTO agent_room_messages(owner,session,sequence,message,at,body_json)
         VALUES(?1,?2,50,'room message',2000,'{}')",
        room_session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_catalog_sessions SET last_sequence=999999
         WHERE owner=?1 AND session=?2",
        room_session,
    )
    .await;
    fx.append_turn(lagging_session, "t-2", "phi room catalog needle", 3_000)
        .await;
    let expected_head = latest_history_head(&fx, lagging_session)
        .await
        .expect("lagging session head");

    let data = fx.root.data_writer().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner),
    )
    .await
    .expect("owner catch-up must not spin on room catalog sequences")
    .unwrap();
    assert!(
        matches_head(head(&fx, lagging_session).await, &expected_head),
        "owner catch-up must still repair the real lagging session"
    );
    let after = search(&recall, "needle").await;
    assert_eq!(after.hits.len(), 3);
    assert!(after.gaps.is_empty(), "gaps={:?}", after.gaps);
}

#[tokio::test]
async fn large_truncated_history_repairs_full_projection() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_large_truncated_history";
    fx.create_session(session, 1_000).await;
    let mut turn = 0;
    loop {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "theta large truncated needle",
            2_000 + turn * 100,
        )
        .await;
        turn += 1;
        if turn % 4 == 0 && fact_count(&fx, session).await > 64 {
            break;
        }
        assert!(turn < 80, "fixture did not produce enough facts");
    }
    let facts = fact_count(&fx, session).await;
    assert!(facts > 64, "large repair fixture needs more than one batch");
    assert_eq!(history_count(&fx, session).await, facts);

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert!(!indexed.hits.is_empty());
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");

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

    let repaired = search(&recall, "needle").await;
    assert!(!repaired.hits.is_empty());
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "large history repair must restore the canonical head"
    );
    assert!(
        matches_head(latest_history_head(&fx, session).await, &expected_head),
        "large history repair must project every authoritative fact"
    );
    assert_eq!(history_count(&fx, session).await, facts);
}

#[tokio::test]
async fn stale_healthy_catalog_reconciles_before_owner_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let healthy_session = "ma_stale_catalog_healthy";
    let lagging_session = "ma_stale_catalog_lagging";
    for session in [healthy_session, lagging_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "chi stale catalog needle", 2_000)
            .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 2);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let healthy_max = latest_history_head(&fx, healthy_session)
        .await
        .expect("healthy history tail")
        .0;
    exec(
        &fx,
        "UPDATE agent_catalog_sessions SET last_sequence=last_sequence+1000
         WHERE owner=?1 AND session=?2",
        healthy_session,
    )
    .await;
    fx.append_turn(lagging_session, "t-2", "chi stale catalog needle", 3_000)
        .await;
    let expected_lagging_head = latest_history_head(&fx, lagging_session)
        .await
        .expect("lagging history tail");

    let data = fx.root.data_writer().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner),
    )
    .await
    .expect("stale healthy catalog must not starve owner catch-up")
    .unwrap();
    assert_eq!(
        catalog_last_sequence(&fx, healthy_session).await,
        Some(healthy_max),
        "stale catalog must be reconciled to the canonical history tail"
    );
    assert!(
        matches_head(head(&fx, lagging_session).await, &expected_lagging_head),
        "owner catch-up must still repair the real lagging session"
    );
    let after = search(&recall, "needle").await;
    assert_eq!(after.hits.len(), 3);
    assert!(after.gaps.is_empty(), "gaps={:?}", after.gaps);
}

#[tokio::test]
async fn middle_history_hole_repairs_from_authoritative_facts() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_middle_history_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "omega middle history needle",
            2_000 + turn * 100,
        )
        .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert!(!indexed.hits.is_empty());
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let expected_hits = indexed.hits.len();
    let facts = fact_count(&fx, session).await;
    assert_eq!(history_count(&fx, session).await, facts);

    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE sequence = (
           SELECT sequence FROM agent_session_history
           WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           ORDER BY sequence LIMIT 1 OFFSET 1
         )",
        session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence NOT IN (
             SELECT sequence FROM agent_session_history
             WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           )",
        session,
    )
    .await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "middle-hole repair must preserve the canonical Recall head"
    );
    assert!(
        matches_head(latest_history_head(&fx, session).await, &expected_head),
        "middle-hole repair must rebuild the complete history chain"
    );
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn room_history_hole_repairs_on_search() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_room_history_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "sigma room history needle",
            2_000 + turn * 100,
        )
        .await;
    }

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    assert!(!indexed.hits.is_empty());
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;

    exec(
        &fx,
        "INSERT INTO agent_rooms(session,owner) VALUES(?2,?1)",
        session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE sequence = (
           SELECT sequence FROM agent_session_history
           WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           ORDER BY sequence LIMIT 1 OFFSET 1
         )",
        session,
    )
    .await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "room history repair must preserve the canonical Recall head"
    );
    assert!(
        matches_head(latest_history_head(&fx, session).await, &expected_head),
        "room history repair must rebuild the complete history chain"
    );
}

#[tokio::test]
async fn full_rebuild_removes_orphaned_recall_meta_rows() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_orphaned_recall_meta";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "psi orphan recall meta needle", 2_000)
        .await;

    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 1);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    exec(
        &fx,
        "INSERT INTO agent_recall_meta(id,ns_id,turn_seq,at,flags)
         SELECT 999999,id,1,2000,0 FROM agent_namespaces WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_recall_heads SET digest = 'sha256:0000000000000000000000000000000000000000000000000000000000000000' WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), 1);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    let orphans: i64 = fx
        .root
        .data_writer()
        .unwrap()
        .query(ReadOrphanMetaCount(fx.owner_json(), session.into()))
        .await
        .unwrap();
    assert_eq!(orphans, 0, "full rebuild must remove orphaned recall meta");
}

async fn delete_middle_history_row(fx: &RecallHeadFixture, session: &str) {
    exec(
        fx,
        "DELETE FROM agent_session_history
         WHERE sequence = (
           SELECT sequence FROM agent_session_history
           WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           ORDER BY sequence LIMIT 1 OFFSET 1
         )",
        session,
    )
    .await;
}

async fn delete_middle_history_and_recall_rows(fx: &RecallHeadFixture, session: &str) {
    delete_middle_history_row(fx, session).await;
    exec(
        fx,
        "DELETE FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence NOT IN (
             SELECT sequence FROM agent_session_history
             WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           )",
        session,
    )
    .await;
}

async fn delete_tail_history_row_and_lower_catalog(fx: &RecallHeadFixture, session: &str) {
    exec(
        fx,
        "DELETE FROM agent_session_history
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence=(
             SELECT MAX(sequence) FROM agent_session_history
             WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           )",
        session,
    )
    .await;
    exec(
        fx,
        "UPDATE agent_catalog_sessions
         SET last_sequence=COALESCE(
           (SELECT MAX(h.sequence) FROM agent_session_history h
            JOIN agent_namespaces ns ON ns.id=h.namespace_id
            WHERE ns.owner=?1 AND ns.session=?2),
           0
         )
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
}

#[tokio::test]
async fn truncated_history_tail_repairs_when_catalog_matches_history_max() {
    let fx = RecallHeadFixture::open().await;
    let owner_session = "ma_tail_catalog_owner";
    let search_session = "ma_tail_catalog_search";
    for session in [owner_session, search_session] {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "rho tail catalog needle alpha", 2_000)
            .await;
        fx.append_turn(session, "t-2", "rho tail catalog needle beta", 3_000)
            .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let owner_facts = fact_count(&fx, owner_session).await;
    let search_facts = fact_count(&fx, search_session).await;
    let owner_expected_head = latest_history_head(&fx, owner_session)
        .await
        .expect("owner session history tail");
    let search_expected_head = latest_history_head(&fx, search_session)
        .await
        .expect("search session history tail");

    delete_tail_history_row_and_lower_catalog(&fx, owner_session).await;
    assert_eq!(history_count(&fx, owner_session).await, owner_facts - 1);
    let data = fx.root.data_writer().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner),
    )
    .await
    .expect("owner catch-up must detect a truncated tail without catalog lead")
    .unwrap();
    assert_eq!(history_count(&fx, owner_session).await, owner_facts);
    assert!(
        matches_head(head(&fx, owner_session).await, &owner_expected_head),
        "owner catch-up must repair the truncated tail"
    );

    delete_tail_history_row_and_lower_catalog(&fx, search_session).await;
    assert_eq!(history_count(&fx, search_session).await, search_facts - 1);
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(history_count(&fx, search_session).await, search_facts);
    assert!(
        matches_head(head(&fx, search_session).await, &search_expected_head),
        "search catch-up must repair the truncated tail"
    );
}

#[tokio::test]
async fn freeze_repairs_middle_history_hole_before_archiving() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_freeze_middle_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "tau freeze middle hole needle",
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

    delete_middle_history_and_recall_rows(&fx, session).await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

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

    let frozen = search(&recall, "needle").await;
    assert_eq!(frozen.hits.len(), expected_hits);
    assert!(frozen.gaps.is_empty(), "gaps={:?}", frozen.gaps);

    recall.rebuild(session.into()).await.unwrap();
    assert!(!archived(&fx, session).await);
    assert_eq!(
        history_count(&fx, session).await,
        facts,
        "archive must store the repaired history projection"
    );
    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn sync_freeze_repairs_middle_history_hole_before_archiving() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_sync_freeze_middle_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "upsilon sync freeze middle hole needle",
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

    delete_middle_history_and_recall_rows(&fx, session).await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

    let outcome = fx
        .root
        .data_writer()
        .unwrap()
        .write(SyncFreeze(fx.owner_json(), session.into(), 5_000))
        .await
        .unwrap();
    assert!(matches!(outcome, FreezeOutcome::Frozen { .. }));
    assert!(archived(&fx, session).await);
    let frozen = search(&recall, "needle").await;
    assert_eq!(frozen.hits.len(), expected_hits);
    assert!(frozen.gaps.is_empty(), "gaps={:?}", frozen.gaps);

    recall.rebuild(session.into()).await.unwrap();
    assert!(!archived(&fx, session).await);
    assert_eq!(
        history_count(&fx, session).await,
        facts,
        "archive must store the repaired history projection"
    );
    assert!(matches_head(head(&fx, session).await, &expected_head));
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

#[tokio::test]
async fn owner_catch_up_repairs_multiple_room_middle_holes_without_starvation() {
    let fx = RecallHeadFixture::open().await;
    let rooms = ["ma_room_hole_a", "ma_room_hole_b", "ma_room_hole_c"];
    let lagging = "ma_room_hole_lagging";
    for session in rooms.into_iter().chain([lagging]) {
        fx.create_session(session, 1_000).await;
        fx.append_turn(session, "t-1", "phi multi room hole needle", 2_000)
            .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let initial_hits = indexed.hits.len();
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let mut expected_heads = Vec::new();
    let mut facts = Vec::new();
    for session in rooms {
        expected_heads.push(head(&fx, session).await.expect("room head"));
        facts.push(fact_count(&fx, session).await);
        exec(
            &fx,
            "INSERT INTO agent_rooms(session,owner) VALUES(?2,?1)",
            session,
        )
        .await;
        delete_middle_history_row(&fx, session).await;
        assert_eq!(history_count(&fx, session).await, facts.last().unwrap() - 1);
    }
    fx.append_turn(lagging, "t-2", "phi multi room hole needle", 3_000)
        .await;
    let expected_lagging_head = latest_history_head(&fx, lagging)
        .await
        .expect("lagging head");

    let data = fx.root.data_writer().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner),
    )
    .await
    .expect("owner catch-up must not starve on room history holes")
    .unwrap();
    for ((session, expected), count) in rooms.into_iter().zip(expected_heads).zip(facts) {
        assert_eq!(
            history_count(&fx, session).await,
            count,
            "room history hole must be repaired for {session}"
        );
        assert!(
            matches_head(head(&fx, session).await, &expected),
            "room history hole must preserve the head for {session}"
        );
    }
    assert!(
        matches_head(head(&fx, lagging).await, &expected_lagging_head),
        "owner catch-up must still repair the lagging session after room holes"
    );
    let after = search(&recall, "needle").await;
    assert_eq!(after.hits.len(), initial_hits + 1);
    assert!(after.gaps.is_empty(), "gaps={:?}", after.gaps);
}

#[tokio::test]
async fn catch_up_chain_mismatch_rebuilds_history_from_facts() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_chain_mismatch_history";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "chi chain mismatch needle",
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

    delete_middle_history_row(&fx, session).await;
    exec(
        &fx,
        "UPDATE agent_recall_heads
         SET sequence=first.sequence,
             digest='sha256:' || lower(hex(first.prefix_digest))
         FROM (
           SELECT h.sequence, h.prefix_digest
           FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2
           ORDER BY h.sequence LIMIT 1
         ) first
         WHERE owner=?1 AND session=?2",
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
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "chain mismatch repair must restore the canonical head"
    );
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn lagging_catch_up_repairs_middle_history_hole_before_head() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_lagging_middle_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "lambda lagging middle hole needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let initial_hits = indexed.hits.len();
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);

    delete_middle_history_row(&fx, session).await;
    fx.append_turn(session, "t-3", "lambda lagging middle hole needle", 2_500)
        .await;
    let expected_head = latest_history_head(&fx, session)
        .await
        .expect("lagging history tail");
    let facts = fact_count(&fx, session).await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), initial_hits + 1);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn complete_history_prefix_chain_corruption_rebuilds_from_facts() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_corrupt_history_chain";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "mu corrupt history chain needle",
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
    let corrupt = vec![0xAAu8; 32];

    exec(
        &fx,
        "UPDATE agent_session_history
         SET prefix_digest=X'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2
           ORDER BY h.sequence LIMIT 1 OFFSET 2
         )",
        session,
    )
    .await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    exec(
        &fx,
        "UPDATE agent_recall_heads
         SET sequence=first.sequence,
             digest='sha256:' || lower(hex(first.prefix_digest))
         FROM (
           SELECT h.sequence, h.prefix_digest
           FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2
           ORDER BY h.sequence LIMIT 1
         ) first
         WHERE owner=?1 AND session=?2",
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
    assert_eq!(history_count(&fx, session).await, facts);
    assert_eq!(
        history_prefix_bytes_count(&fx, session, &corrupt).await,
        0,
        "corrupt prefix digest must be rebuilt from canonical facts"
    );
    assert!(matches_head(head(&fx, session).await, &expected_head));
    assert!(matches_head(
        latest_history_head(&fx, session).await,
        &expected_head
    ));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn history_repair_restores_orphaned_catalog_terminal() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_history_repair_catalog_terminal";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "nu history repair catalog needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let expected_terminal = catalog_terminal_sequence(&fx, session)
        .await
        .expect("catalog session exists");
    let facts = fact_count(&fx, session).await;

    delete_middle_history_row(&fx, session).await;
    exec(
        &fx,
        "UPDATE agent_catalog_sessions SET terminal_sequence=0 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

    maka_agent_state::recall::ensure_session_caught_up(
        &fx.root.data_writer().unwrap(),
        &fx.owner,
        session,
    )
    .await
    .unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert_eq!(
        catalog_terminal_sequence(&fx, session).await,
        Some(expected_terminal),
        "history repair must reconcile the catalog terminal sequence"
    );
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn explicit_rebuild_repairs_incomplete_history() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_explicit_rebuild_incomplete_history";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "psi explicit rebuild incomplete needle",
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

    delete_middle_history_row(&fx, session).await;
    assert_eq!(history_count(&fx, session).await, facts - 1);

    recall.rebuild(session.into()).await.unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(
        matches_head(head(&fx, session).await, &expected_head),
        "explicit rebuild must restore the complete history chain"
    );
    let rebuilt = search(&recall, "needle").await;
    assert_eq!(rebuilt.hits.len(), expected_hits);
    assert!(rebuilt.gaps.is_empty(), "gaps={:?}", rebuilt.gaps);
}

#[tokio::test]
async fn normal_session_middle_hole_repairs_on_search_and_owner_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_normal_middle_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "normal middle hole needle",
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

    delete_middle_history_and_recall_rows(&fx, session).await;
    assert_eq!(history_count(&fx, session).await, facts - 1);
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    delete_middle_history_and_recall_rows(&fx, session).await;
    let data = fx.root.data_writer().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner),
    )
    .await
    .expect("owner catch-up must repair a normal middle history hole")
    .unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn cut_scoped_catch_up_and_capture_repair_normal_middle_hole() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_cut_middle_hole";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "cut middle hole needle",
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
    let data = fx.root.data_writer().unwrap();
    let through = u64::try_from(expected_head.0).expect("positive cut sequence");

    delete_middle_history_and_recall_rows(&fx, session).await;
    maka_agent_state::recall::ensure_session_caught_up_through(
        &data,
        &fx.owner,
        session,
        Some(through),
        None,
    )
    .await
    .unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);

    delete_middle_history_and_recall_rows(&fx, session).await;
    let history = maka_agent_state::session_history::SessionHistory::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    );
    let cut = history.capture().await.unwrap();
    history
        .capture_snapshot(
            maka_agent_state::session_history::snapshot::CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn tail_head_corrupt_history_chain_rebuilds_on_rebuild_and_freeze() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_tail_corrupt_history_chain";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "tail corrupt history chain needle",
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
    let corrupt = vec![0xAAu8; 32];

    let corrupt_middle = "UPDATE agent_session_history
         SET prefix_digest=X'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2
           ORDER BY h.sequence LIMIT 1 OFFSET 2
         )";
    exec(&fx, corrupt_middle, session).await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    recall.rebuild(session.into()).await.unwrap();
    assert_eq!(
        history_prefix_bytes_count(&fx, session, &corrupt).await,
        0,
        "explicit rebuild must restore a corrupt prefix chain even with the head at the tail"
    );
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    exec(&fx, corrupt_middle, session).await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    let data = fx.root.data_writer().unwrap();
    let sweep = apply_storage_lifecycle(
        &data,
        StorageLifecyclePolicy::default(),
        2_400 + 100 * 86_400_000,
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
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

struct ReadArchivePayload(String, String);

impl Query for ReadArchivePayload {
    type Output = Option<(Vec<u8>, i64, i64)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT payload, uncompressed_bytes, compressed_bytes FROM agent_session_archives
             WHERE owner=?1 AND session=?2",
            params![self.0, self.1],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
    }
}

struct UpdateArchivePayload {
    owner: String,
    session: String,
    payload: Vec<u8>,
    raw_len: i64,
    compressed_len: i64,
}

impl Statement for UpdateArchivePayload {
    type Value = usize;
    type Output = usize;
    fn execute(&self, c: &Connection) -> Result<Prepared<usize>, maka_event_log::StoreError> {
        let changed = c.execute(
            "UPDATE agent_session_archives
             SET payload=?1, uncompressed_bytes=?2, compressed_bytes=?3
             WHERE owner=?4 AND session=?5",
            params![
                &self.payload,
                self.raw_len,
                self.compressed_len,
                &self.owner,
                &self.session
            ],
        )?;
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

struct ScalarI64(String);

impl Query for ScalarI64 {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(&self.0, [], |r| r.get(0))?)
    }
}

fn decode_archive_raw(payload: &[u8]) -> Vec<u8> {
    assert_eq!(&payload[..4], b"MKSA");
    let encoding = i64::from(payload[8]);
    let len = u64::from_le_bytes(payload[9..17].try_into().unwrap());
    let body = &payload[17..];
    if encoding == maka_event_log::content::ENCODING_RAW {
        body.to_vec()
    } else {
        maka_event_log::content::decode(body.to_vec(), encoding, Some(len as i64)).unwrap()
    }
}

fn encode_archive_raw(raw: &[u8]) -> Vec<u8> {
    let encoded = maka_event_log::content::encode_solid(raw, 9).unwrap();
    let mut payload = Vec::with_capacity(17 + encoded.payload.len());
    payload.extend_from_slice(b"MKSA");
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.push(u8::try_from(encoded.encoding).unwrap());
    payload.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    payload.extend_from_slice(encoded.payload.as_ref());
    payload
}

#[tokio::test]
async fn frozen_recall_backfill_repairs_truncated_archive_history() {
    use recall_corpus::model_turn;

    let fx = RecallHeadFixture::open().await;
    let session = "ma_frozen_backfill_truncated_history";
    let at = 1_000u64;
    fx.create_session(session, at).await;
    let (run, head, claim) = fx
        .admit_turn(
            session,
            "t-1",
            "frozen backfill repair needle",
            at + 10,
            None,
        )
        .await;
    let corpus = model_turn(run, at + 20, 0, fx.empty.reference());
    let mut changes = corpus.turn.changes;
    changes.push(Change::new(
        Fact::RunTerminated {
            terminal: Terminal::Completed,
            diagnostic: None,
        },
        UnixMillis((at + 100) as i64),
    ));
    fx.store
        .append(&claim, head, changes, corpus.contents)
        .await
        .unwrap();

    let data = fx.root.data_writer().unwrap();
    let owner = fx.owner_json();
    assert!(matches!(
        freeze_session(&data, owner.clone(), session.into(), at + 40 * 86_400_000)
            .await
            .unwrap(),
        FreezeOutcome::Frozen { .. }
    ));
    assert!(archived(&fx, session).await);

    let (payload, _, _) = fx
        .root
        .data_writer()
        .unwrap()
        .query(ReadArchivePayload(owner.clone(), session.into()))
        .await
        .unwrap()
        .expect("archive payload");
    let mut raw = decode_archive_raw(&payload);
    let meta_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    let mut meta: serde_json::Value = serde_json::from_slice(&raw[4..4 + meta_len]).unwrap();
    let history = meta["history"].as_array_mut().unwrap();
    assert!(history.len() >= 3);
    history.remove(history.len() / 2);
    let new_meta = serde_json::to_vec(&meta).unwrap();
    let mut truncated = Vec::with_capacity(4 + new_meta.len() + raw.len() - 4 - meta_len);
    truncated.extend_from_slice(&(new_meta.len() as u32).to_le_bytes());
    truncated.extend_from_slice(&new_meta);
    truncated.extend_from_slice(&raw[4 + meta_len..]);
    raw.clear();
    let payload = encode_archive_raw(&truncated);
    let raw_len = i64::try_from(truncated.len()).unwrap();
    let compressed_len = i64::try_from(payload.len()).unwrap();
    fx.root
        .data_writer()
        .unwrap()
        .write(UpdateArchivePayload {
            owner: owner.clone(),
            session: session.into(),
            payload,
            raw_len,
            compressed_len,
        })
        .await
        .unwrap();

    exec(
        &fx,
        "DELETE FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
        session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    exec_batch(
        &fx,
        "INSERT INTO agent_recall_stage_backfill(namespace_cursor, last_namespace)
         SELECT 0, MAX(id) FROM agent_namespaces",
    )
    .await;

    let mut steps = 0;
    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {
        steps += 1;
        assert!(steps < 16, "backfill failed to drain");
    }
    assert!(steps > 0);

    let recall = fx.recall("ma_");
    let hits = search(&recall, "model-prose-0").await;
    assert_eq!(hits.hits.len(), 1, "frozen archive must remain searchable");
    assert!(hits.gaps.is_empty(), "gaps={:?}", hits.gaps);
    for table in [
        "agent_cells",
        "agent_attempt_ids",
        "agent_request_specs",
        "agent_artifact_run_bindings",
        "agent_continuation_successors",
    ] {
        let count: i64 = fx
            .root
            .data_writer()
            .unwrap()
            .query(ScalarI64(format!("SELECT COUNT(*) FROM {table}")))
            .await
            .unwrap();
        assert_eq!(count, 0, "temporary rebuild rows leaked in {table}");
    }
    assert!(archived(&fx, session).await);
}

const CORRUPT_PREFIX: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

async fn corrupt_tail_history_chain(fx: &RecallHeadFixture, session: &str) {
    exec(
        fx,
        "UPDATE agent_session_history
         SET prefix_digest=X'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           AND sequence=(
             SELECT MAX(sequence) FROM agent_session_history
             WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
           )",
        session,
    )
    .await;
}

async fn point_head_at_corrupt_tail(fx: &RecallHeadFixture, session: &str) {
    exec(
        fx,
        "UPDATE agent_recall_heads
         SET sequence=(
               SELECT MAX(sequence) FROM agent_session_history
               WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)
             ),
             digest='sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
}

async fn corrupt_middle_history_prefix(fx: &RecallHeadFixture, session: &str, offset: i64) {
    let sql = format!(
        "UPDATE agent_session_history
         SET prefix_digest=X'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2 ORDER BY h.sequence LIMIT 1 OFFSET {offset}
         )"
    );
    exec(fx, &sql, session).await;
}

#[tokio::test]
async fn tail_history_chain_corruption_repairs_before_cut_reads_and_snapshot() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_tail_chain_cut_reads";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "tail chain cut reads needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    assert!(expected_hits > 0);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let anchor = indexed
        .hits
        .iter()
        .find(|hit| hit.cut.session == session)
        .expect("session hit")
        .anchor
        .message_id
        .clone();
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let corrupt = vec![0xAAu8; 32];
    let data = fx.root.data_writer().unwrap();
    let canonical_cut = recall.capture(session.into(), None).await.unwrap();
    let history = maka_agent_state::session_history::SessionHistory::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    );

    corrupt_tail_history_chain(&fx, session).await;
    point_head_at_corrupt_tail(&fx, session).await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    let context = recall
        .context(
            session.into(),
            anchor.clone(),
            maka_agent_state::recall::ContextWindow {
                before: 1,
                after: 1,
            },
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(context.anchor.message_id, anchor);
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_tail_history_chain(&fx, session).await;
    point_head_at_corrupt_tail(&fx, session).await;
    let positions = recall
        .positions(
            canonical_cut.clone(),
            None,
            false,
            false,
            10,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!positions.is_empty());
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_tail_history_chain(&fx, session).await;
    point_head_at_corrupt_tail(&fx, session).await;
    let cut = recall.capture(session.into(), None).await.unwrap();
    assert!(matches_head(
        Some((cut.through_sequence as i64, cut.digest)),
        &expected_head
    ));
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_tail_history_chain(&fx, session).await;
    point_head_at_corrupt_tail(&fx, session).await;
    let captured = history.capture().await.unwrap();
    assert!(matches_head(
        Some((captured.through_sequence as i64, captured.digest)),
        &expected_head
    ));
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);

    corrupt_tail_history_chain(&fx, session).await;
    point_head_at_corrupt_tail(&fx, session).await;
    history
        .capture_snapshot(
            maka_agent_state::session_history::snapshot::CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: canonical_cut,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn context_repairs_empty_history_with_surviving_facts() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_context_empty_history";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "empty history context needle", 2_000)
        .await;
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let anchor = indexed
        .hits
        .iter()
        .find(|hit| hit.cut.session == session)
        .expect("session hit")
        .anchor
        .message_id
        .clone();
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

    let context = recall
        .context(
            session.into(),
            anchor.clone(),
            maka_agent_state::recall::ContextWindow {
                before: 1,
                after: 1,
            },
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(context.anchor.message_id, anchor);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    assert!(matches_head(
        latest_history_head(&fx, session).await,
        &expected_head
    ));
}

#[tokio::test]
async fn search_repairs_middle_history_chain_corruption_with_head_at_tail() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_search_middle_chain_corrupt";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "middle chain corrupt search needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    assert!(expected_hits > 0);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let corrupt = vec![0xAAu8; 32];
    corrupt_middle_history_prefix(&fx, session, 1).await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn owner_catch_up_repairs_middle_history_chain_corruption_with_head_at_tail() {
    let fx = RecallHeadFixture::open().await;
    let sessions = [
        "ma_owner_middle_chain_corrupt_a",
        "ma_owner_middle_chain_corrupt_b",
    ];
    for session in sessions {
        fx.create_session(session, 1_000).await;
        for turn in 0..3 {
            fx.append_turn(
                session,
                &format!("t-{turn}"),
                "owner middle chain corrupt needle",
                2_000 + turn * 100,
            )
            .await;
        }
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    let mut expected = Vec::new();
    for session in sessions {
        expected.push((
            session,
            head(&fx, session).await.expect("Recall head created"),
            fact_count(&fx, session).await,
        ));
    }
    let corrupt = vec![0xAAu8; 32];
    for session in sessions {
        corrupt_middle_history_prefix(&fx, session, 1).await;
        assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    }

    let data = fx.root.data_writer().unwrap();
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    for (session, expected_head, facts) in expected {
        assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
        assert_eq!(history_count(&fx, session).await, facts);
        assert!(matches_head(head(&fx, session).await, &expected_head));
    }
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn lagging_catch_up_repairs_chain_corruption_before_head() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_lagging_chain_corrupt_before_head";
    fx.create_session(session, 1_000).await;
    for turn in 0..4 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "lagging corrupt chain needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let corrupt = vec![0xAAu8; 32];
    corrupt_middle_history_prefix(&fx, session, 1).await;
    exec(
        &fx,
        "UPDATE agent_recall_heads
         SET sequence=target.sequence,
             digest='sha256:' || lower(hex(target.prefix_digest))
         FROM (
           SELECT h.sequence, h.prefix_digest
           FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2
           ORDER BY h.sequence LIMIT 1 OFFSET 2
         ) target
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);

    let data = fx.root.data_writer().unwrap();
    maka_agent_state::recall::ensure_session_caught_up(&data, &fx.owner, session)
        .await
        .unwrap();
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
}

#[tokio::test]
async fn search_repairs_corrupt_tail_with_head_digest_mismatch() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_search_corrupt_tail_mismatch";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "corrupt tail mismatch needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let corrupt = vec![0xAAu8; 32];
    corrupt_tail_history_chain(&fx, session).await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn frozen_recall_backfill_repairs_corrupt_archive_history_chain() {
    use recall_corpus::model_turn;

    let fx = RecallHeadFixture::open().await;
    let session = "ma_frozen_backfill_corrupt_chain";
    let at = 1_000u64;
    fx.create_session(session, at).await;
    let (run, head, claim) = fx
        .admit_turn(
            session,
            "t-1",
            "frozen backfill corrupt chain needle",
            at + 10,
            None,
        )
        .await;
    let corpus = model_turn(run, at + 20, 0, fx.empty.reference());
    let mut changes = corpus.turn.changes;
    changes.push(Change::new(
        Fact::RunTerminated {
            terminal: Terminal::Completed,
            diagnostic: None,
        },
        UnixMillis((at + 100) as i64),
    ));
    fx.store
        .append(&claim, head, changes, corpus.contents)
        .await
        .unwrap();

    let expected_tail = latest_history_head(&fx, session)
        .await
        .expect("history tail before freeze");
    let data = fx.root.data_writer().unwrap();
    let owner = fx.owner_json();
    assert!(matches!(
        freeze_session(&data, owner.clone(), session.into(), at + 40 * 86_400_000)
            .await
            .unwrap(),
        FreezeOutcome::Frozen { .. }
    ));
    assert!(archived(&fx, session).await);
    exec(
        &fx,
        "UPDATE agent_catalog_sessions SET last_sequence=0 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    let (payload, _, _) = fx
        .root
        .data_writer()
        .unwrap()
        .query(ReadArchivePayload(owner.clone(), session.into()))
        .await
        .unwrap()
        .expect("archive payload");
    let mut raw = decode_archive_raw(&payload);
    let meta_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    let mut meta: serde_json::Value = serde_json::from_slice(&raw[4..4 + meta_len]).unwrap();
    let history = meta["history"].as_array_mut().unwrap();
    let middle = history.len() / 2;
    assert!(history.len() >= 3);
    history[middle]["prefix_digest"] = json!(CORRUPT_PREFIX);
    let new_meta = serde_json::to_vec(&meta).unwrap();
    let mut corrupted = Vec::with_capacity(4 + new_meta.len() + raw.len() - 4 - meta_len);
    corrupted.extend_from_slice(&(new_meta.len() as u32).to_le_bytes());
    corrupted.extend_from_slice(&new_meta);
    corrupted.extend_from_slice(&raw[4 + meta_len..]);
    raw.clear();
    let payload = encode_archive_raw(&corrupted);
    let raw_len = i64::try_from(corrupted.len()).unwrap();
    let compressed_len = i64::try_from(payload.len()).unwrap();
    fx.root
        .data_writer()
        .unwrap()
        .write(UpdateArchivePayload {
            owner: owner.clone(),
            session: session.into(),
            payload,
            raw_len,
            compressed_len,
        })
        .await
        .unwrap();

    exec(
        &fx,
        "DELETE FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
        session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    exec_batch(
        &fx,
        "INSERT INTO agent_recall_stage_backfill(namespace_cursor, last_namespace)
         SELECT 0, MAX(id) FROM agent_namespaces",
    )
    .await;

    let mut steps = 0;
    while maka_agent_state::recall::backfill_step(&data)
        .await
        .unwrap()
    {
        steps += 1;
        assert!(steps < 16, "backfill failed to drain");
    }
    assert!(steps > 0);

    let recall = fx.recall("ma_");
    let hits = search(&recall, "model-prose-0").await;
    assert_eq!(hits.hits.len(), 1, "frozen archive must remain searchable");
    assert!(hits.gaps.is_empty(), "gaps={:?}", hits.gaps);
    for table in [
        "agent_cells",
        "agent_attempt_ids",
        "agent_request_specs",
        "agent_artifact_run_bindings",
        "agent_continuation_successors",
    ] {
        let count: i64 = fx
            .root
            .data_writer()
            .unwrap()
            .query(ScalarI64(format!("SELECT COUNT(*) FROM {table}")))
            .await
            .unwrap();
        assert_eq!(count, 0, "temporary rebuild rows leaked in {table}");
    }
    assert!(archived(&fx, session).await);
    assert_eq!(
        catalog_last_sequence(&fx, session).await,
        Some(expected_tail.0),
        "frozen history repair must reconcile stale catalog coordinates"
    );
    exec(
        &fx,
        "UPDATE agent_catalog_sessions SET last_sequence=0 WHERE owner=?1 AND session=?2",
        session,
    )
    .await;

    recall.rebuild(session.into()).await.unwrap();
    assert!(!archived(&fx, session).await);
    let corrupt = vec![0xAAu8; 32];
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(
        catalog_last_sequence(&fx, session).await,
        Some(expected_tail.0),
        "thaw history repair must reconcile stale catalog coordinates"
    );
    let hits = search(&recall, "model-prose-0").await;
    assert_eq!(hits.hits.len(), 1, "thaw must preserve archive search");
    assert!(hits.gaps.is_empty(), "gaps={:?}", hits.gaps);
}

#[tokio::test]
async fn stale_terminal_only_catalog_with_empty_history_is_reconciled() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_stale_terminal_only_catalog";
    fx.create_session(session, 1_000).await;
    fx.append_turn(session, "t-1", "stale terminal catalog needle", 2_000)
        .await;
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert_eq!(indexed.hits.len(), 1);

    exec(
        &fx,
        "DELETE FROM agent_session_history
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
        session,
    )
    .await;
    erase_authoritative_facts(&fx, session).await;
    exec(
        &fx,
        "DELETE FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
        session,
    )
    .await;
    exec(
        &fx,
        "DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_catalog_sessions
         SET last_sequence=0, terminal_sequence=1
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    assert_eq!(catalog_terminal_sequence(&fx, session).await, Some(1));

    let data = fx.root.data_writer().unwrap();
    maka_agent_state::recall::ensure_owner_caught_up(&data, &fx.owner)
        .await
        .unwrap();
    assert_eq!(catalog_last_sequence(&fx, session).await, Some(0));
    assert_eq!(catalog_terminal_sequence(&fx, session).await, Some(0));

    exec(
        &fx,
        "UPDATE agent_catalog_sessions
         SET last_sequence=0, terminal_sequence=1
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    let repaired = search(&recall, "needle").await;
    assert!(repaired.hits.is_empty());
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(catalog_last_sequence(&fx, session).await, Some(0));
    assert_eq!(catalog_terminal_sequence(&fx, session).await, Some(0));
}

#[tokio::test]
async fn middle_history_chain_corruption_repairs_before_cut_reads_and_snapshot() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_middle_chain_cut_reads";
    fx.create_session(session, 1_000).await;
    let (run, admitted_head, claim) = fx
        .admit_turn(
            session,
            "t-0",
            "middle chain cut reads needle zero",
            2_000,
            None,
        )
        .await;
    fx.store
        .append(
            &claim,
            admitted_head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(2_050),
            )],
            Vec::new(),
        )
        .await
        .unwrap();
    for turn in 1..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "middle chain cut reads needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert!(indexed.hits.len() >= 3);
    assert!(indexed.gaps.is_empty(), "gaps={:?}", indexed.gaps);
    let anchor = indexed
        .hits
        .iter()
        .find(|hit| hit.cut.session == session)
        .expect("session hit")
        .anchor
        .message_id
        .clone();
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let corrupt = vec![0xAAu8; 32];
    let data = fx.root.data_writer().unwrap();
    let canonical_cut = recall.capture(session.into(), None).await.unwrap();
    let history = maka_agent_state::session_history::SessionHistory::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    );

    corrupt_middle_history_prefix(&fx, session, 1).await;
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 1);
    let context = recall
        .context(
            session.into(),
            anchor.clone(),
            maka_agent_state::recall::ContextWindow {
                before: 1,
                after: 1,
            },
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(context.anchor.message_id, anchor);
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let positions = recall
        .positions(
            canonical_cut.clone(),
            None,
            false,
            false,
            10,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!positions.is_empty());
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let found = recall
        .find_page(
            canonical_cut.clone(),
            maka_agent_state::recall::Find {
                after: None,
                query: "needle".into(),
                case_sensitive: false,
                whole_word: false,
                include_internal: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!found.matches.is_empty());
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let landmarks = recall
        .landmarks(canonical_cut.clone(), 10, CancellationToken::new())
        .await
        .unwrap();
    assert!(!landmarks.is_empty());
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let cut = recall.capture(session.into(), None).await.unwrap();
    assert!(matches_head(
        Some((cut.through_sequence as i64, cut.digest)),
        &expected_head
    ));
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let captured = history.capture().await.unwrap();
    assert!(matches_head(
        Some((captured.through_sequence as i64, captured.digest)),
        &expected_head
    ));
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let at = history
        .capture_at(canonical_cut.through_sequence)
        .await
        .unwrap();
    assert_eq!(at, canonical_cut);
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let before = history.capture_before(run).await.unwrap();
    assert_eq!(before.through_sequence, 0);
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);

    corrupt_middle_history_prefix(&fx, session, 1).await;
    let observation = history.live_observation().await.unwrap();
    assert!(observation.latest.is_some());
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);

    corrupt_middle_history_prefix(&fx, session, 1).await;
    history
        .capture_snapshot(
            maka_agent_state::session_history::snapshot::CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: canonical_cut,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(history_prefix_bytes_count(&fx, session, &corrupt).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn search_repairs_hit_chain_corruption_after_lagging_catch_up() {
    let fx = RecallHeadFixture::open().await;
    let lagging = "ma_mixed_lagging_session";
    let corrupt_session = "ma_mixed_corrupt_session";
    for session in [lagging, corrupt_session] {
        fx.create_session(session, 1_000).await;
        for turn in 0..2 {
            fx.append_turn(
                session,
                &format!("t-{turn}"),
                "mixed lagging corrupt needle",
                2_000 + turn * 100,
            )
            .await;
        }
    }
    let recall = fx.recall("ma_");
    let initial = search(&recall, "needle").await;
    assert!(initial.gaps.is_empty(), "gaps={:?}", initial.gaps);
    let initial_hits = initial.hits.len();
    let corrupt = vec![0xAAu8; 32];
    let corrupt_head = head(&fx, corrupt_session)
        .await
        .expect("corrupt session head");
    let corrupt_facts = fact_count(&fx, corrupt_session).await;

    fx.append_turn(
        lagging,
        "t-2",
        "mixed lagging corrupt needle fresh tail",
        3_000,
    )
    .await;
    corrupt_middle_history_prefix(&fx, corrupt_session, 1).await;
    assert_eq!(
        history_prefix_bytes_count(&fx, corrupt_session, &corrupt).await,
        1
    );
    assert!(matches_head(
        head(&fx, corrupt_session).await,
        &corrupt_head
    ));

    let repaired = search(&recall, "needle").await;
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert!(repaired.hits.len() > initial_hits);
    assert!(
        repaired
            .hits
            .iter()
            .any(|hit| hit.cut.session == corrupt_session)
    );
    assert_eq!(
        history_prefix_bytes_count(&fx, corrupt_session, &corrupt).await,
        0
    );
    assert_eq!(history_count(&fx, corrupt_session).await, corrupt_facts);
    assert!(matches_head(
        head(&fx, corrupt_session).await,
        &corrupt_head
    ));
    assert_eq!(
        history_count(&fx, lagging).await,
        fact_count(&fx, lagging).await
    );
    assert!(matches_head(
        head(&fx, lagging).await,
        &latest_history_head(&fx, lagging).await.unwrap()
    ));
}

struct CountMalformedPrefix(String, String);

impl Query for CountMalformedPrefix {
    type Output = i64;
    fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
        Ok(c.query_row(
            "SELECT COUNT(*) FROM agent_session_history h
             JOIN agent_namespaces ns ON ns.id=h.namespace_id
             WHERE ns.owner=?1 AND ns.session=?2
               AND (typeof(h.prefix_digest)<>'blob' OR length(h.prefix_digest)<>32)",
            params![self.0, self.1],
            |r| r.get(0),
        )?)
    }
}

async fn malformed_prefix_count(fx: &RecallHeadFixture, session: &str) -> i64 {
    fx.root
        .data_writer()
        .unwrap()
        .query(CountMalformedPrefix(fx.owner_json(), session.into()))
        .await
        .unwrap()
}

#[tokio::test]
async fn malformed_history_prefix_digest_repairs_on_reads_and_search() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_malformed_prefix_digest";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "malformed prefix digest needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    let expected_hits = indexed.hits.len();
    assert!(expected_hits >= 3);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let data = fx.root.data_writer().unwrap();
    let history = maka_agent_state::session_history::SessionHistory::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    );
    let malformed_sqls = [
        "UPDATE agent_session_history
         SET prefix_digest='sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2 ORDER BY h.sequence DESC LIMIT 1
         )",
        "UPDATE agent_session_history
         SET prefix_digest=X'AA'
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2 ORDER BY h.sequence LIMIT 1 OFFSET 1
         )",
        "UPDATE agent_session_history
         SET prefix_digest=12345
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2 ORDER BY h.sequence LIMIT 1 OFFSET 2
         )",
    ];

    exec(&fx, malformed_sqls[0], session).await;
    assert_eq!(malformed_prefix_count(&fx, session).await, 1);
    let cut = recall.capture(session.into(), None).await.unwrap();
    assert!(matches_head(
        Some((cut.through_sequence as i64, cut.digest)),
        &expected_head
    ));
    assert_eq!(malformed_prefix_count(&fx, session).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    exec(&fx, malformed_sqls[1], session).await;
    assert_eq!(malformed_prefix_count(&fx, session).await, 1);
    let repaired = search(&recall, "needle").await;
    assert_eq!(repaired.hits.len(), expected_hits);
    assert!(repaired.gaps.is_empty(), "gaps={:?}", repaired.gaps);
    assert_eq!(malformed_prefix_count(&fx, session).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));

    exec(&fx, malformed_sqls[2], session).await;
    assert_eq!(malformed_prefix_count(&fx, session).await, 1);
    let captured = history
        .capture_at(u64::try_from(expected_head.0).unwrap())
        .await
        .unwrap();
    assert!(matches_head(
        Some((captured.through_sequence as i64, captured.digest)),
        &expected_head
    ));
    assert_eq!(malformed_prefix_count(&fx, session).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn malformed_prefix_digest_repairs_lagging_catch_up_and_snapshot() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_malformed_prefix_lagging_snapshot";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "malformed lagging snapshot needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert!(indexed.hits.len() >= 3);
    let expected_head = head(&fx, session).await.expect("Recall head created");
    let facts = fact_count(&fx, session).await;
    let canonical_cut = recall.capture(session.into(), None).await.unwrap();
    let data = fx.root.data_writer().unwrap();
    let history = maka_agent_state::session_history::SessionHistory::new(
        data,
        fx.owner.clone(),
        session.into(),
    );

    exec(
        &fx,
        "UPDATE agent_session_history
         SET prefix_digest=X'AA'
         WHERE sequence=(
           SELECT h.sequence FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2 ORDER BY h.sequence LIMIT 1 OFFSET 1
         )",
        session,
    )
    .await;
    exec(
        &fx,
        "UPDATE agent_recall_heads
         SET sequence=target.sequence,
             digest='sha256:' || lower(hex(target.prefix_digest))
         FROM (
           SELECT h.sequence, h.prefix_digest
           FROM agent_session_history h
           JOIN agent_namespaces ns ON ns.id=h.namespace_id
           WHERE ns.owner=?1 AND ns.session=?2
           ORDER BY h.sequence LIMIT 1 OFFSET 0
         ) target
         WHERE owner=?1 AND session=?2",
        session,
    )
    .await;
    assert_eq!(malformed_prefix_count(&fx, session).await, 1);

    history
        .capture_snapshot(
            maka_agent_state::session_history::snapshot::CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: canonical_cut,
            },
            CancellationToken::new(),
        )
        .await
        .expect("snapshot capture must repair malformed history before cut validation");
    assert_eq!(malformed_prefix_count(&fx, session).await, 0);
    assert_eq!(history_count(&fx, session).await, facts);
    assert!(matches_head(head(&fx, session).await, &expected_head));
}

#[tokio::test]
async fn snapshot_capture_repairs_history_before_validating_cut() {
    let fx = RecallHeadFixture::open().await;
    let session = "ma_snapshot_corrupt_cut";
    fx.create_session(session, 1_000).await;
    for turn in 0..3 {
        fx.append_turn(
            session,
            &format!("t-{turn}"),
            "snapshot corrupt cut needle",
            2_000 + turn * 100,
        )
        .await;
    }
    let recall = fx.recall("ma_");
    let indexed = search(&recall, "needle").await;
    assert!(indexed.hits.len() >= 3);
    let canonical_cut = recall.capture(session.into(), None).await.unwrap();
    let data = fx.root.data_writer().unwrap();
    let history = maka_agent_state::session_history::SessionHistory::new(
        data.clone(),
        fx.owner.clone(),
        session.into(),
    );

    corrupt_tail_history_chain(&fx, session).await;
    let corrupt_cut = maka_agent_facts::history_snapshot::HistoryCut {
        owner: fx.owner.clone(),
        session: session.into(),
        through_sequence: canonical_cut.through_sequence,
        digest: CORRUPT_PREFIX.into(),
    };
    let error = match history
        .capture_snapshot(
            maka_agent_state::session_history::snapshot::CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: corrupt_cut,
            },
            CancellationToken::new(),
        )
        .await
    {
        Ok(_) => panic!("capture must reject a cut invalidated by history repair"),
        Err(error) => error,
    };
    assert!(
        matches!(error, maka_event_log::StoreError::EventConflict),
        "capture must repair history before cut validation: {error:?}"
    );
}
