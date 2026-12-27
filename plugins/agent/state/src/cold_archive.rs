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

mod cache;
mod format;
mod migration;
use crate::{
    session_history::{decode_prefix_digest, encode_prefix_digest},
    store::invalid,
};
pub use cache::set_frame_cache_budget;
pub(crate) use format::ArchiveReader;
use format::EncodedArchive;
use maka_agent_facts::{configuration::policy::StorageLifecyclePolicy, durable::RunOwner};
use maka_event_log::{
    StoreError,
    connection::Query,
    content,
    root_store::DataWriter,
    writeback::{Prepared, Statement},
};
pub(crate) use migration::migrate_v131;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const ARCHIVE_MAGIC: &[u8; 4] = b"MKSA";
const ARCHIVE_FORMAT_VERSION: u32 = 2;
const ARCHIVE_FORMAT_VERSION_V1: u32 = 1;
const SOLID_ZSTD_LEVEL_V1: i32 = 9;
const MAX_ARCHIVE_V1_UNCOMPRESSED_BYTES: usize = 512 * 1024 * 1024;
const MS_PER_DAY: u64 = 86_400_000;
const DEFAULT_SWEEP_MAX_SESSIONS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleSweepReport {
    pub dry_run: bool,
    pub eligible_to_freeze: u64,
    pub eligible_to_prune: u64,
    pub frozen_sessions: u64,
    pub pruned_sessions: u64,
    pub pruned_recall_bytes: u64,
    pub archived_uncompressed_bytes: u64,
    pub archived_compressed_bytes: u64,
    pub estimated_reclaimable_bytes: u64,
    pub skipped_busy: u64,
    pub deferred_recall: u64,
    pub deferred_recall_reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreezeOutcome {
    Frozen {
        fact_count: u64,
        uncompressed_bytes: u64,
        compressed_bytes: u64,
    },
    AlreadyArchived,
    SkippedIneligible,
    SkippedBusy,
    DeferredRecall {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PruneOutcome {
    Pruned {
        slimmed_recall_messages: u64,
        pruned_recall_bytes: u64,
    },
    AlreadyPruned,
    NotArchived,
    NoOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FactRow {
    pub(crate) sequence: i64,
    pub(crate) id: String,
    pub(crate) run: String,
    pub(crate) revision: i64,
    pub(crate) schema_version: i64,
    pub(crate) at: i64,
    pub(crate) body_blob: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HistoryRow {
    pub(crate) sequence: i64,
    pub(crate) run: String,
    pub(crate) admission_sequence: i64,
    pub(crate) step: Option<String>,
    pub(crate) attempt: Option<String>,
    pub(crate) kind: String,
    pub(crate) prefix_digest: String,
    pub(crate) tool_use_id: Option<String>,
    pub(crate) tool_start: i64,
    pub(crate) opening_message: i64,
    pub(crate) fact_id: String,
    pub(crate) result_source: i64,
    pub(crate) tool_name: Option<String>,
    pub(crate) historical: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryContentRefRow {
    run: String,
    blob: u32,
    first_sequence: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ContentPinRow {
    run: String,
    blob: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RequestSpecRow {
    step: String,
    run: String,
    blob: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModelItemRow {
    run: String,
    attempt: String,
    item_index: i64,
    fact_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AnswerPartRow {
    run: String,
    revision: i64,
    start: i64,
    end: i64,
    blob: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CellRow {
    cell: String,
    session: String,
    run: Option<String>,
    pending: i64,
    owner_attempt: Option<String>,
    owner_call: Option<String>,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyedPendingRow {
    run: String,
    key: String,
    pending: i64,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AttemptRow {
    run: String,
    key: String,
    pending: i64,
    cleanup_pending: i64,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AttemptIdRow {
    pub(crate) attempt: String,
    pub(crate) run: String,
    pub(crate) step: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WaitRow {
    run: String,
    key: String,
    pending: i64,
    due_at: Option<i64>,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OperationPinRow {
    run: String,
    tool: String,
    reference_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExternalEffectRow {
    run: String,
    operation: String,
    task: String,
    revision: i64,
    pending: i64,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExternalPublicationRow {
    run: String,
    publication: String,
    task: String,
    revision: i64,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExternalPublicationItemRow {
    run: String,
    publication: String,
    item_index: i64,
    revision: i64,
    retained: i64,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExternalSteeringRow {
    run: String,
    steering: String,
    task: String,
    descriptor_blob: u32,
    prepared_fact: String,
    admitted_fact: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ContinuationSuccessorRow {
    source_run: String,
    run: String,
    admission: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiagnosticRow {
    sequence: i64,
    run: String,
    owner: String,
    session: String,
    event_id: String,
    at: i64,
    detail_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiagnosticCoverageRow {
    run: String,
    revision: i64,
    sequence: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArtifactRunBindingRow {
    run: String,
    session: String,
    artifact: String,
    fact: String,
    revision: i64,
    origin: String,
    tool_json: Option<String>,
    cell_json: Option<String>,
    source_digest: String,
    source_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotAdoptionRow {
    run: String,
    snapshot: String,
    fact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SessionArchiveMeta {
    owner: String,
    session: String,
    runs: Vec<String>,
    facts: Vec<FactRow>,
    history: Vec<HistoryRow>,
    history_content_refs: Vec<HistoryContentRefRow>,
    content_pins: Vec<ContentPinRow>,
    request_specs: Vec<RequestSpecRow>,
    model_items: Vec<ModelItemRow>,
    answer_parts: Vec<AnswerPartRow>,
    cells: Vec<CellRow>,
    steps: Vec<KeyedPendingRow>,
    attempts: Vec<AttemptRow>,
    attempt_ids: Vec<AttemptIdRow>,
    tools: Vec<KeyedPendingRow>,
    approvals: Vec<KeyedPendingRow>,
    blockers: Vec<KeyedPendingRow>,
    waits: Vec<WaitRow>,
    operation_pins: Vec<OperationPinRow>,
    external_effects: Vec<ExternalEffectRow>,
    external_publications: Vec<ExternalPublicationRow>,
    external_publication_items: Vec<ExternalPublicationItemRow>,
    external_steering: Vec<ExternalSteeringRow>,
    continuation_successors: Vec<ContinuationSuccessorRow>,
    diagnostics: Vec<DiagnosticRow>,
    diagnostic_coverage: Vec<DiagnosticCoverageRow>,
    artifact_run_bindings: Vec<ArtifactRunBindingRow>,
    snapshot_adoptions: Vec<SnapshotAdoptionRow>,
}

pub(crate) struct DecodedArchive {
    meta: SessionArchiveMeta,
    count: usize,
    pub(crate) generation: i64,
}

#[derive(Debug, Clone)]
struct ArchiveBlob {
    sha256: String,
    bytes: Vec<u8>,
}

pub(crate) struct DecodedV1Archive {
    meta: SessionArchiveMeta,
    blobs: Vec<ArchiveBlob>,
}

impl DecodedV1Archive {
    pub(crate) fn tool_bodies(&self) -> HashMap<(&str, &str), &str> {
        self.meta
            .tools
            .iter()
            .map(|t| ((t.run.as_str(), t.key.as_str()), t.body.as_str()))
            .collect()
    }

    pub(crate) fn blobs_by_digest(&self) -> HashMap<&str, &[u8]> {
        self.blobs
            .iter()
            .map(|b| (b.sha256.as_str(), b.bytes.as_slice()))
            .collect()
    }
}

struct EncodedV1Archive {
    payload: Vec<u8>,
    uncompressed_bytes: i64,
    compressed_bytes: i64,
}

struct FreezeSnapshot {
    ns_id: i64,
    owner: String,
    session: String,
    runs: Vec<String>,
    fact_count: i64,
    last_activity_ms: i64,
    tail_sequence: i64,
    tail_prefix_digest: [u8; 32],
    watermark: FreezeWatermark,
    encoded: EncodedArchive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FreezeWatermark {
    history_count: i64,
    history_tail: Option<i64>,
    generation: i64,
    revision: i64,
    fingerprint: [u8; 32],
}

fn capture_freeze_watermark(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
    runs: &[String],
) -> Result<FreezeWatermark, StoreError> {
    let (history_count, history_tail): (i64, Option<i64>) = c
        .prepare_cached(
            "SELECT COUNT(*), MAX(sequence) FROM agent_session_history WHERE namespace_id=?1",
        )?
        .query_row([ns_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    use rusqlite::types::ValueRef;
    use sha2::{Digest, Sha256};
    let (generation,revision)=c.prepare_cached("SELECT next_generation,source_revision FROM agent_archive_generations WHERE namespace_id=?")?.query_row([ns_id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or((1,1));
    let mut fingerprint = Sha256::new();
    for sql in [
        "SELECT * FROM agent_run_specs WHERE run=?1",
        "SELECT * FROM agent_history_tool_metadata WHERE sequence IN (SELECT sequence FROM agent_facts INDEXED BY agent_facts_run_sequence WHERE run=?1)",
        "SELECT * FROM agent_facts WHERE run=?1",
        "SELECT * FROM agent_session_history WHERE sequence IN (SELECT sequence FROM agent_facts INDEXED BY agent_facts_run_sequence WHERE run=?1)",
        "SELECT * FROM agent_runs WHERE run=?1",
        "SELECT * FROM agent_history_content_refs WHERE run=?1",
        "SELECT * FROM agent_cells WHERE run=?1",
        "SELECT * FROM agent_diagnostics WHERE run=?1",
        "SELECT * FROM agent_content_pins WHERE run=?1",
        "SELECT * FROM agent_request_specs WHERE run=?1",
        "SELECT * FROM agent_model_items WHERE run=?1",
        "SELECT * FROM agent_answer_parts WHERE run=?1",
        "SELECT * FROM agent_steps WHERE run=?1",
        "SELECT * FROM agent_attempts WHERE run=?1",
        "SELECT * FROM agent_attempt_ids WHERE run=?1",
        "SELECT * FROM agent_tools WHERE run=?1",
        "SELECT * FROM agent_approvals WHERE run=?1",
        "SELECT * FROM agent_blockers WHERE run=?1",
        "SELECT * FROM agent_waits WHERE run=?1",
        "SELECT * FROM agent_operation_pins WHERE run=?1",
        "SELECT * FROM agent_external_effects WHERE run=?1",
        "SELECT * FROM agent_external_publications WHERE run=?1",
        "SELECT * FROM agent_external_publication_items WHERE run=?1",
        "SELECT * FROM agent_external_steering WHERE run=?1",
        "SELECT * FROM agent_continuation_successors WHERE run=?1 OR source_run=?1",
        "SELECT * FROM agent_diagnostic_coverage WHERE run=?1",
        "SELECT * FROM agent_artifact_run_bindings WHERE run=?1",
        "SELECT * FROM agent_history_snapshot_adoptions WHERE run=?1",
    ] {
        let mut stmt = c.prepare_cached(sql)?;
        let columns = stmt.column_count();
        for run in runs {
            fingerprint.update([255]);
            let mut rows = stmt.query([run])?;
            while let Some(row) = rows.next()? {
                for i in 0..columns {
                    match row.get_ref(i)? {
                        ValueRef::Null => fingerprint.update([0]),
                        ValueRef::Integer(n) => {
                            fingerprint.update([1]);
                            fingerprint.update(n.to_le_bytes());
                        }
                        ValueRef::Real(n) => {
                            fingerprint.update([2]);
                            fingerprint.update(n.to_le_bytes());
                        }
                        value @ (ValueRef::Text(bytes) | ValueRef::Blob(bytes)) => {
                            fingerprint.update([if matches!(value, ValueRef::Text(_)) {
                                3
                            } else {
                                4
                            }]);
                            fingerprint.update((bytes.len() as u64).to_le_bytes());
                            fingerprint.update(bytes);
                        }
                    }
                }
            }
        }
    }
    let count: i64 = c
        .prepare_cached("SELECT COUNT(*) FROM agent_run_specs WHERE owner=?1 AND session=?2")?
        .query_row(params![owner_json, session], |r| r.get(0))?;
    fingerprint.update(count.to_le_bytes());
    Ok(FreezeWatermark {
        history_count,
        history_tail,
        generation,
        revision,
        fingerprint: fingerprint.finalize().into(),
    })
}

pub fn is_archived_sync(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<bool, StoreError> {
    let exists: bool = c
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_session_archives WHERE owner=?1 AND session=?2)",
        )?
        .query_row(params![owner_json, session], |r| r.get(0))?;
    Ok(exists)
}

fn recall_head_matches_history_tail(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
    tail_sequence: i64,
    tail_prefix_digest: &[u8; 32],
) -> Result<bool, StoreError> {
    let head: Option<(i64, String)> = c
        .prepare_cached(
            "SELECT sequence, digest FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![owner_json, session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((sequence, digest)) = head else {
        return Ok(false);
    };
    if sequence != tail_sequence {
        return Ok(false);
    }
    let expected: Option<String> = c
        .prepare_cached(
            "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=?1 AND sequence=?2",
        )?
        .query_row(params![ns_id, sequence], |r| {
            crate::session_history::read_prefix_digest(r, 0)
        })
        .optional()?;
    let expected =
        expected.unwrap_or_else(|| format!("sha256:{}", hex::encode(tail_prefix_digest)));
    Ok(digest == expected)
}

fn session_is_eligible_for_freeze(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
) -> Result<bool, StoreError> {
    let already_archived: bool = c
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_session_archives WHERE namespace_id=?1)",
        )?
        .query_row([ns_id], |r| r.get(0))?;
    if already_archived {
        return Ok(false);
    }

    if !crate::session_history::session_has_facts(c, owner_json, session)? {
        return Ok(false);
    }

    // Never freeze pinned sessions or sessions with pending work / live runs / unsettled effects.
    let blocked: bool = c
        .prepare_cached(
            "SELECT
                EXISTS(SELECT 1 FROM session_control WHERE id=?1 AND json_extract(configuration, '$.pinned') = 1)
                OR EXISTS(SELECT 1 FROM agent_queue_items WHERE session=?1 AND state='pending')
                OR EXISTS(SELECT 1 FROM agent_runs WHERE owner=?2 AND session=?1 AND terminal IS NULL)
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_attempts a WHERE a.run=r.run AND (a.pending=1 OR a.cleanup_pending=1)))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_tools t WHERE t.run=r.run AND t.pending=1))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_approvals a WHERE a.run=r.run AND a.pending=1))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_waits w WHERE w.run=r.run AND w.pending=1))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_external_steering s WHERE s.run=r.run AND s.admitted_fact IS NULL))
                OR EXISTS(SELECT 1 FROM agent_cells cell LEFT JOIN agent_runs r ON r.run=cell.run WHERE cell.session=?1 AND cell.pending=1 AND (cell.run IS NULL OR r.run IS NULL OR r.owner<>?2 OR r.local=0))
                OR EXISTS(SELECT 1 FROM agent_cell_notifications n WHERE n.session=?1 AND n.consumed_step IS NULL)
                OR EXISTS(SELECT 1 FROM agent_interaction_pending p JOIN agent_interaction_requests req ON req.request=p.request JOIN agent_runs r ON r.run=req.run WHERE req.session=?1 AND r.terminal IS NULL)
                OR EXISTS(
                    SELECT 1 FROM agent_continuation_successors cs
                    JOIN agent_run_specs src ON src.run = cs.source_run
                    JOIN agent_run_specs dst ON dst.run = cs.run
                    WHERE (src.owner=?2 AND src.session=?1 AND (dst.owner<>?2 OR dst.session<>?1))
                       OR (dst.owner=?2 AND dst.session=?1 AND (src.owner<>?2 OR src.session<>?1))
                )",
        )?
        .query_row(params![session, owner_json], |r| r.get(0))?;
    if blocked {
        return Ok(false);
    }
    // Unary + on r.owner keeps SQLite on agent_runs_session(session) instead of scanning agent_runs_due(owner).
    let mut pending_runs = c.prepare_cached(
        "SELECT r.run FROM agent_runs r
         WHERE +r.owner=?2 AND r.session=?1
           AND EXISTS(SELECT 1 FROM agent_blockers b WHERE b.run=r.run AND b.pending=1
               AND NOT (json_extract(b.body,'$.reason.kind')='external_effect_unknown'
                   AND EXISTS(SELECT 1 FROM agent_external_effects e
                       WHERE e.run=b.run AND e.task=json_extract(b.body,'$.reason.task')
                         AND e.operation=json_extract(b.body,'$.reason.operation')
                         AND json_extract(e.body,'$.admitted')=0)))
         UNION
         SELECT r.run FROM agent_runs r
         WHERE +r.owner=?2 AND r.session=?1
           AND EXISTS(SELECT 1 FROM agent_external_effects e WHERE e.run=r.run AND e.pending=1 AND json_extract(e.body,'$.admitted')=1)
         UNION
         SELECT cell.run FROM agent_cells cell
         JOIN agent_runs r ON r.run=cell.run
         WHERE cell.session=?1 AND cell.pending=1 AND r.owner=?2 AND r.local=1",
    )?;
    let mut rows = pending_runs.query(params![session, owner_json])?;
    while let Some(row) = rows.next()? {
        let run: maka_agent_facts::durable::RunId =
            serde_json::from_value(serde_json::Value::String(row.get(0)?))?;
        if !crate::sql::load(c, run, &[], false)?.settled_for_cold_archive() {
            return Ok(false);
        }
    }
    Ok(true)
}

struct BlobCollector {
    cid_to_local: HashMap<i64, u32>,
    cids: Vec<i64>,
}

impl BlobCollector {
    fn new() -> Self {
        Self {
            cid_to_local: HashMap::new(),
            cids: Vec::new(),
        }
    }

    fn intern(&mut self, content_id: i64) -> Result<u32, StoreError> {
        if let Some(&local) = self.cid_to_local.get(&content_id) {
            return Ok(local);
        }
        let local = u32::try_from(self.cids.len())
            .map_err(|_| invalid("cold archive blob table overflow"))?;
        self.cid_to_local.insert(content_id, local);
        self.cids.push(content_id);
        Ok(local)
    }
}

fn capture_freeze_snapshot(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<Option<FreezeSnapshot>, StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner_json, session)? else {
        return Ok(None);
    };
    let ns_id = ns_id.as_i64();
    if !session_is_eligible_for_freeze(c, ns_id, owner_json, session)? {
        return Ok(None);
    }

    let Some((meta, cids, last_activity_ms)) = capture_rows(c, ns_id, owner_json, session)? else {
        return Ok(None);
    };
    let last_hist = meta
        .history
        .last()
        .ok_or_else(|| invalid("missing history tail"))?;
    let tail_sequence = last_hist.sequence;
    let tail_prefix_digest = encode_prefix_digest(&last_hist.prefix_digest)?;
    let fact_count = meta.history.len() as i64;
    let watermark = capture_freeze_watermark(c, ns_id, owner_json, session, &meta.runs)?;
    let encoded = format::encode(c, &meta, &cids, watermark.generation)?;
    let runs = meta.runs;
    Ok(Some(FreezeSnapshot {
        ns_id,
        owner: owner_json.to_owned(),
        session: session.to_owned(),
        runs,
        fact_count,
        last_activity_ms,
        tail_sequence,
        tail_prefix_digest,
        watermark,
        encoded,
    }))
}

fn capture_rows(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
) -> Result<Option<(SessionArchiveMeta, Vec<i64>, i64)>, StoreError> {
    let runs: Vec<String> = {
        let mut stmt = c.prepare_cached(
            "SELECT DISTINCT run FROM agent_session_history WHERE namespace_id=?1 ORDER BY run",
        )?;
        let rows = stmt.query_map([ns_id], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<String>>>()?
    };
    if runs.is_empty() {
        return Ok(None);
    }

    let mut blobs = BlobCollector::new();

    let history: Vec<HistoryRow> = {
        let mut stmt = c.prepare_cached(
            "SELECT sequence, run, admission_sequence, step, attempt, kind, prefix_digest,
                    tool_use_id, tool_start, opening_message, fact_id, result_source,
                    tool_name, historical
             FROM agent_session_history
             WHERE namespace_id=?1
             ORDER BY sequence ASC",
        )?;
        let rows = stmt.query_map([ns_id], |r| {
            Ok(HistoryRow {
                sequence: r.get(0)?,
                run: r.get(1)?,
                admission_sequence: r.get(2)?,
                step: r.get(3)?,
                attempt: r.get(4)?,
                kind: r.get(5)?,
                prefix_digest: decode_prefix_digest(r.get_ref(6)?)?,
                tool_use_id: r.get(7)?,
                tool_start: r.get(8)?,
                opening_message: r.get(9)?,
                fact_id: r.get(10)?,
                result_source: r.get(11)?,
                tool_name: r.get(12)?,
                historical: r.get(13)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if history.is_empty() {
        return Ok(None);
    }
    let mut facts = Vec::with_capacity(history.len());
    let mut last_activity_ms = 0i64;
    let mut history_content_refs = Vec::new();
    let mut content_pins = Vec::new();
    let mut request_specs = Vec::new();
    let mut model_items = Vec::new();
    let mut answer_parts = Vec::new();
    let mut cells = Vec::new();
    let mut steps = Vec::new();
    let mut attempts = Vec::new();
    let mut attempt_ids = Vec::new();
    let mut tools = Vec::new();
    let mut approvals = Vec::new();
    let mut blockers = Vec::new();
    let mut waits = Vec::new();
    let mut operation_pins = Vec::new();
    let mut external_effects = Vec::new();
    let mut external_publications = Vec::new();
    let mut external_publication_items = Vec::new();
    let mut external_steering = Vec::new();
    let mut continuation_successors = Vec::new();
    let mut diagnostics = Vec::new();
    let mut diagnostic_coverage = Vec::new();
    let mut artifact_run_bindings = Vec::new();
    let mut snapshot_adoptions = Vec::new();

    for run in &runs {
        {
            let mut stmt = c.prepare_cached(
                "SELECT sequence, id, run, revision, schema_version, at, body_content_id
                 FROM agent_facts WHERE run=?1 ORDER BY sequence ASC",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let at: i64 = r.get(5)?;
                if at > last_activity_ms {
                    last_activity_ms = at;
                }
                let body_blob = blobs.intern(r.get(6)?)?;
                facts.push(FactRow {
                    sequence: r.get(0)?,
                    id: r.get(1)?,
                    run: r.get(2)?,
                    revision: r.get(3)?,
                    schema_version: r.get(4)?,
                    at,
                    body_blob,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, content_id, first_sequence FROM agent_history_content_refs WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let blob = blobs.intern(r.get(1)?)?;
                history_content_refs.push(HistoryContentRefRow {
                    run: r.get(0)?,
                    blob,
                    first_sequence: r.get(2)?,
                });
            }
        }
        {
            let mut stmt =
                c.prepare_cached("SELECT run, content_id FROM agent_content_pins WHERE run=?1")?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let blob = blobs.intern(r.get(1)?)?;
                content_pins.push(ContentPinRow {
                    run: r.get(0)?,
                    blob,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT step, run, content_id FROM agent_request_specs WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let blob = blobs.intern(r.get(2)?)?;
                request_specs.push(RequestSpecRow {
                    step: r.get(0)?,
                    run: r.get(1)?,
                    blob,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, attempt, item_index, fact_id FROM agent_model_items WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                model_items.push(ModelItemRow {
                    run: r.get(0)?,
                    attempt: r.get(1)?,
                    item_index: r.get(2)?,
                    fact_id: r.get(3)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, revision, start, end, content_id FROM agent_answer_parts WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let blob = blobs.intern(r.get(4)?)?;
                answer_parts.push(AnswerPartRow {
                    run: r.get(0)?,
                    revision: r.get(1)?,
                    start: r.get(2)?,
                    end: r.get(3)?,
                    blob,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT cell, session, run, pending, owner_attempt, owner_call, body, body_encoding
                 FROM agent_cells WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let body = content::decode_inline_text(r.get_ref(6)?, r.get(7)?)?;
                cells.push(CellRow {
                    cell: r.get(0)?,
                    session: r.get(1)?,
                    run: r.get(2)?,
                    pending: r.get(3)?,
                    owner_attempt: r.get(4)?,
                    owner_call: r.get(5)?,
                    body,
                });
            }
        }
        {
            let mut stmt =
                c.prepare_cached("SELECT run, key, pending, body FROM agent_steps WHERE run=?1")?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                steps.push(KeyedPendingRow {
                    run: r.get(0)?,
                    key: r.get(1)?,
                    pending: r.get(2)?,
                    body: r.get(3)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, key, pending, cleanup_pending, body, body_encoding
                 FROM agent_attempts WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let body = content::decode_inline_text(r.get_ref(4)?, r.get(5)?)?;
                attempts.push(AttemptRow {
                    run: r.get(0)?,
                    key: r.get(1)?,
                    pending: r.get(2)?,
                    cleanup_pending: r.get(3)?,
                    body,
                });
            }
        }
        {
            let mut stmt =
                c.prepare_cached("SELECT attempt, run, step FROM agent_attempt_ids WHERE run=?1")?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                attempt_ids.push(AttemptIdRow {
                    attempt: r.get(0)?,
                    run: r.get(1)?,
                    step: r.get(2)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, key, pending, body, body_encoding FROM agent_tools WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let body = content::decode_inline_text(r.get_ref(3)?, r.get(4)?)?;
                tools.push(KeyedPendingRow {
                    run: r.get(0)?,
                    key: r.get(1)?,
                    pending: r.get(2)?,
                    body,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, key, pending, body FROM agent_approvals WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                approvals.push(KeyedPendingRow {
                    run: r.get(0)?,
                    key: r.get(1)?,
                    pending: r.get(2)?,
                    body: r.get(3)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, key, pending, body FROM agent_blockers WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                blockers.push(KeyedPendingRow {
                    run: r.get(0)?,
                    key: r.get(1)?,
                    pending: r.get(2)?,
                    body: r.get(3)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, key, pending, due_at, body FROM agent_waits WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                waits.push(WaitRow {
                    run: r.get(0)?,
                    key: r.get(1)?,
                    pending: r.get(2)?,
                    due_at: r.get(3)?,
                    body: r.get(4)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, tool, reference_json FROM agent_operation_pins WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                operation_pins.push(OperationPinRow {
                    run: r.get(0)?,
                    tool: r.get(1)?,
                    reference_json: r.get(2)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, operation, task, revision, pending, body
                 FROM agent_external_effects WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                external_effects.push(ExternalEffectRow {
                    run: r.get(0)?,
                    operation: r.get(1)?,
                    task: r.get(2)?,
                    revision: r.get(3)?,
                    pending: r.get(4)?,
                    body: r.get(5)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, publication, task, revision, body
                 FROM agent_external_publications WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                external_publications.push(ExternalPublicationRow {
                    run: r.get(0)?,
                    publication: r.get(1)?,
                    task: r.get(2)?,
                    revision: r.get(3)?,
                    body: r.get(4)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, publication, item_index, revision, retained, body
                 FROM agent_external_publication_items WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                external_publication_items.push(ExternalPublicationItemRow {
                    run: r.get(0)?,
                    publication: r.get(1)?,
                    item_index: r.get(2)?,
                    revision: r.get(3)?,
                    retained: r.get(4)?,
                    body: r.get(5)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, steering, task, descriptor_content_id, prepared_fact, admitted_fact
                 FROM agent_external_steering WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                let descriptor_blob = blobs.intern(r.get(3)?)?;
                external_steering.push(ExternalSteeringRow {
                    run: r.get(0)?,
                    steering: r.get(1)?,
                    task: r.get(2)?,
                    descriptor_blob,
                    prepared_fact: r.get(4)?,
                    admitted_fact: r.get(5)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT source_run, run, admission FROM agent_continuation_successors WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                continuation_successors.push(ContinuationSuccessorRow {
                    source_run: r.get(0)?,
                    run: r.get(1)?,
                    admission: r.get(2)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT sequence, run, owner, session, event_id, at, detail_json
                 FROM agent_diagnostics WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                diagnostics.push(DiagnosticRow {
                    sequence: r.get(0)?,
                    run: r.get(1)?,
                    owner: r.get(2)?,
                    session: r.get(3)?,
                    event_id: r.get(4)?,
                    at: r.get(5)?,
                    detail_json: r.get(6)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, revision, sequence FROM agent_diagnostic_coverage WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                diagnostic_coverage.push(DiagnosticCoverageRow {
                    run: r.get(0)?,
                    revision: r.get(1)?,
                    sequence: r.get(2)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, session, artifact, fact, revision, origin, tool_json, cell_json,
                        source_digest, source_bytes
                 FROM agent_artifact_run_bindings WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                artifact_run_bindings.push(ArtifactRunBindingRow {
                    run: r.get(0)?,
                    session: r.get(1)?,
                    artifact: r.get(2)?,
                    fact: r.get(3)?,
                    revision: r.get(4)?,
                    origin: r.get(5)?,
                    tool_json: r.get(6)?,
                    cell_json: r.get(7)?,
                    source_digest: r.get(8)?,
                    source_bytes: r.get(9)?,
                });
            }
        }
        {
            let mut stmt = c.prepare_cached(
                "SELECT run, snapshot, fact FROM agent_history_snapshot_adoptions WHERE run=?1",
            )?;
            let mut rows = stmt.query([run])?;
            while let Some(r) = rows.next()? {
                snapshot_adoptions.push(SnapshotAdoptionRow {
                    run: r.get(0)?,
                    snapshot: r.get(1)?,
                    fact: r.get(2)?,
                });
            }
        }
    }

    facts.sort_by_key(|f| f.sequence);
    let meta = SessionArchiveMeta {
        owner: owner_json.to_owned(),
        session: session.to_owned(),
        runs,
        facts,
        history,
        history_content_refs,
        content_pins,
        request_specs,
        model_items,
        answer_parts,
        cells,
        steps,
        attempts,
        attempt_ids,
        tools,
        approvals,
        blockers,
        waits,
        operation_pins,
        external_effects,
        external_publications,
        external_publication_items,
        external_steering,
        continuation_successors,
        diagnostics,
        diagnostic_coverage,
        artifact_run_bindings,
        snapshot_adoptions,
    };

    Ok(Some((meta, blobs.cids, last_activity_ms)))
}

fn denormalize_frozen_recall(c: &Connection, ns_id: i64) -> Result<(), StoreError> {
    c.prepare_cached(
        "UPDATE agent_recall_messages AS d SET fact_id=h.fact_id
         FROM agent_session_history h
         WHERE d.namespace_id=?1 AND h.namespace_id=d.namespace_id
           AND h.sequence=d.sequence AND h.run=d.run AND d.fact_id IS NULL",
    )?
    .execute([ns_id])?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn commit_freeze_in_tx(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
    runs: &[String],
    expected_tail_sequence: i64,
    expected_fact_count: i64,
    expected_watermark: &FreezeWatermark,
    last_activity_ms: i64,
    tail_prefix_digest: &[u8; 32],
    encoded: &EncodedArchive,
    now_ms: u64,
) -> Result<FreezeOutcome, StoreError> {
    if is_archived_sync(c, owner_json, session)? {
        return Ok(FreezeOutcome::AlreadyArchived);
    }
    if !session_is_eligible_for_freeze(c, ns_id, owner_json, session)? {
        return Ok(FreezeOutcome::SkippedBusy);
    }

    // Optimistic concurrency guard: abort cleanly if any fact or archived auxiliary table
    // changed while compressing off-lock so we never delete rows missing from the snapshot.
    let cur_watermark = capture_freeze_watermark(c, ns_id, owner_json, session, runs)?;
    if cur_watermark != *expected_watermark
        || cur_watermark.history_count != expected_fact_count
        || cur_watermark.history_tail != Some(expected_tail_sequence)
    {
        return Ok(FreezeOutcome::SkippedBusy);
    }

    if !recall_head_matches_history_tail(
        c,
        ns_id,
        owner_json,
        session,
        expected_tail_sequence,
        tail_prefix_digest,
    )? {
        return Ok(FreezeOutcome::DeferredRecall {
            reason: "Recall head does not match the history tail".into(),
        });
    }
    denormalize_frozen_recall(c, ns_id)?;

    let archived_at = i64::try_from(now_ms).unwrap_or(i64::MAX);
    c.prepare_cached(
        "INSERT INTO agent_session_archives(
             namespace_id, owner, session, format_version, archived_at_ms, last_activity_ms,
             fact_count, recall_slimmed, uncompressed_bytes,
             compressed_bytes, tail_sequence, tail_prefix_digest, archive_generation,payload
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,0,?8,?9,?10,?11,?12,zeroblob(?9))",
    )?
    .execute(params![
        ns_id,
        owner_json,
        session,
        i64::from(ARCHIVE_FORMAT_VERSION),
        archived_at,
        last_activity_ms.max(0),
        expected_fact_count,
        encoded.uncompressed_bytes,
        encoded.compressed_bytes,
        expected_tail_sequence,
        &tail_prefix_digest[..],
        encoded.generation,
    ])?;
    let next = encoded
        .generation
        .checked_add(1)
        .ok_or_else(|| invalid("archive generation overflow"))?;
    c.execute("INSERT INTO agent_archive_generations(namespace_id,next_generation) VALUES(?1,?2) ON CONFLICT(namespace_id) DO UPDATE SET next_generation=excluded.next_generation,source_revision=source_revision+1",params![ns_id,next])?;
    encoded.publish(c, ns_id)?;

    release_hot_rows(c, runs)?;
    Ok(FreezeOutcome::Frozen {
        fact_count: u64::try_from(expected_fact_count).unwrap_or(0),
        uncompressed_bytes: u64::try_from(encoded.uncompressed_bytes).unwrap_or(0),
        compressed_bytes: u64::try_from(encoded.compressed_bytes).unwrap_or(0),
    })
}

fn release_hot_rows(c: &Connection, runs: &[String]) -> Result<(), StoreError> {
    // Enqueue all content IDs referenced by these runs for deferred GC (shared blobs survive
    // because content_references still tracks other live runs, artifacts, and snapshots).
    for run in runs {
        c.prepare_cached(
            "INSERT OR IGNORE INTO pending_content_releases(content_id)
             SELECT body_content_id FROM agent_facts WHERE run=?1
             UNION SELECT content_id FROM agent_content_pins WHERE run=?1
             UNION SELECT content_id FROM agent_history_content_refs WHERE run=?1
             UNION SELECT content_id FROM agent_request_specs WHERE run=?1
             UNION SELECT content_id FROM agent_answer_parts WHERE run=?1
             UNION SELECT descriptor_content_id FROM agent_external_steering WHERE run=?1",
        )?
        .execute([run])?;

        // Delete per-run hot rows in strict FK child-before-parent order.
        c.prepare_cached("DELETE FROM agent_history_content_refs WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached(
            "DELETE FROM agent_session_history
             WHERE sequence IN (
                 SELECT sequence FROM agent_facts INDEXED BY agent_facts_run_sequence WHERE run=?1
             )",
        )?
        .execute([run])?;
        c.prepare_cached("DELETE FROM agent_cells WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_diagnostic_coverage WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_diagnostics WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_external_publication_items WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_external_publications WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_external_effects WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_external_steering WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached(
            "DELETE FROM agent_continuation_successors WHERE run=?1 OR source_run=?1",
        )?
        .execute([run])?;
        c.prepare_cached("DELETE FROM agent_history_snapshot_adoptions WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_artifact_run_bindings WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_model_items WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_attempt_ids WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_request_specs WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_attempts WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_steps WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_tools WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_approvals WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_blockers WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_waits WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_operation_pins WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_answer_parts WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_content_pins WHERE run=?1")?
            .execute([run])?;
        c.prepare_cached("DELETE FROM agent_facts WHERE run=?1")?
            .execute([run])?;
    }

    Ok(())
}

/// Recompute `agent_catalog_sessions.activity_at` for sessions already frozen
/// in `agent_session_archives` during v100 migration, where hot history markers
/// and snapshot adoptions live inside the compressed archive payload.
pub fn backfill_archived_catalog_activity(c: &Connection) -> Result<(), StoreError> {
    let namespace_ids: Vec<i64> = {
        let mut stmt = c.prepare_cached(
            "SELECT namespace_id FROM agent_session_archives ORDER BY namespace_id",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row.get(0)?);
        }
        out
    };
    for ns_id in namespace_ids {
        let (owner, session, version): (String, String, i64) = c.query_row(
            "SELECT owner,session,format_version FROM agent_session_archives WHERE namespace_id=?",
            [ns_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let decoded = if version == 1 {
            migration::legacy(c, ns_id, false)?.0
        } else {
            decode_v2_archive(c, ns_id, &owner, &session)?.meta
        };
        let Some(marker) = decoded
            .history
            .iter()
            .filter(|row| row.historical == 1)
            .max_by_key(|row| row.sequence)
        else {
            continue;
        };
        let cutoff = marker.sequence;
        let snapshot_id = decoded
            .snapshot_adoptions
            .iter()
            .find(|row| row.run == marker.run)
            .map(|row| row.snapshot.as_str());
        let admitted_at: i64 = c
            .prepare_cached(
                "SELECT COALESCE((
                     SELECT m.at
                     FROM agent_catalog_runs admitted
                     JOIN agent_catalog_messages m
                       ON m.owner = admitted.owner
                      AND m.session = admitted.session
                      AND m.sequence = admitted.admission_sequence
                     WHERE admitted.owner = ?1
                       AND admitted.session = ?2
                       AND admitted.admission_sequence > ?3
                     ORDER BY admitted.admission_sequence DESC
                     LIMIT 1
                 ), 0)",
            )?
            .query_row(params![&owner, &session, cutoff], |r| r.get(0))?;
        let room_at: i64 = c
            .prepare_cached(
                "SELECT COALESCE((
                     SELECT m.at
                     FROM agent_room_messages m
                     WHERE m.owner = ?1
                       AND m.session = ?2
                       AND EXISTS(
                           SELECT 1 FROM agent_rooms r
                           WHERE r.owner = ?1 AND r.session = ?2
                       )
                     ORDER BY m.sequence DESC
                     LIMIT 1
                 ), 0)",
            )?
            .query_row(params![&owner, &session], |r| r.get(0))?;
        let snapshot_at: i64 = if let Some(snapshot) = snapshot_id {
            c.prepare_cached(
                "SELECT COALESCE((
                     SELECT CAST(json_extract(summary_json, '$.summary.updatedAt') AS INTEGER)
                     FROM agent_history_snapshot_catalog
                     WHERE snapshot = ?1
                 ), 0)",
            )?
            .query_row([snapshot], |r| r.get(0))?
        } else {
            0
        };
        let activity_at = admitted_at.max(room_at).max(snapshot_at);
        c.prepare_cached(
            "INSERT INTO agent_catalog_sessions(owner, session, last_sequence, terminal_sequence, activity_at)
             VALUES(?1, ?2, 0, 0, ?3)
             ON CONFLICT(owner, session) DO UPDATE SET activity_at = excluded.activity_at",
        )?
        .execute(params![&owner, &session, activity_at])?;
    }
    Ok(())
}

fn catch_up_session_atomically(
    c: &Connection,
    owner: &RunOwner,
    owner_json: &str,
    session: &str,
) -> Result<bool, StoreError> {
    // freeze_session_sync converts catch-up errors into Ok(DeferredRecall); a nested
    // savepoint keeps partial history/Recall writes out of the committed statement.
    c.execute_batch("SAVEPOINT freeze_recall_catch_up")?;
    let result = crate::recall::index::catch_up_session(c, owner, owner_json, session);
    match result {
        Ok(changed) => {
            c.execute_batch("RELEASE freeze_recall_catch_up")?;
            Ok(changed)
        }
        Err(error) => {
            if let Err(cleanup) = c
                .execute_batch("ROLLBACK TO freeze_recall_catch_up; RELEASE freeze_recall_catch_up")
            {
                return Err(StoreError::RollbackFailed {
                    cause: std::sync::Arc::new(error),
                    cleanup,
                });
            }
            Err(error)
        }
    }
}

pub fn freeze_session_sync(
    c: &Connection,
    owner_json: &str,
    session: &str,
    now_ms: u64,
) -> Result<FreezeOutcome, StoreError> {
    if is_archived_sync(c, owner_json, session)? {
        return Ok(FreezeOutcome::AlreadyArchived);
    }
    let Some(ns_id) = crate::namespace::find_id(c, owner_json, session)? else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    if !session_is_eligible_for_freeze(c, ns_id.as_i64(), owner_json, session)? {
        return Ok(FreezeOutcome::SkippedIneligible);
    }
    let owner: RunOwner = serde_json::from_str(owner_json)?;
    let canonical_owner = serde_json::to_string(&owner)?;
    if let Err(error) = catch_up_session_atomically(c, &owner, &canonical_owner, session) {
        return defer_catch_up_error(error);
    }
    let Some(snap) = capture_freeze_snapshot(c, &canonical_owner, session)? else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    let encoded = snap.encoded;
    commit_freeze_in_tx(
        c,
        snap.ns_id,
        &snap.owner,
        &snap.session,
        &snap.runs,
        snap.tail_sequence,
        snap.fact_count,
        &snap.watermark,
        snap.last_activity_ms,
        &snap.tail_prefix_digest,
        &encoded,
        now_ms,
    )
}

fn restore_recall_inputs(
    c: &Connection,
    ns_id: i64,
    m: &SessionArchiveMeta,
    map_cid: impl Fn(u32) -> Result<i64, StoreError>,
) -> Result<(), StoreError> {
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_facts(sequence, id, run, revision, schema_version, at, body_content_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
        )?;
        for f in &m.facts {
            stmt.execute(params![
                f.sequence,
                f.id,
                f.run,
                f.revision,
                f.schema_version,
                f.at,
                map_cid(f.body_blob)?,
            ])?;
        }
    }

    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_session_history(
                 namespace_id, sequence, run, admission_sequence, step, attempt, kind,
                 prefix_digest, tool_use_id, tool_start, opening_message, fact_id,
                 result_source, tool_name, historical
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
        )?;
        for h in &m.history {
            let digest_bytes = encode_prefix_digest(&h.prefix_digest)?;
            stmt.execute(params![
                ns_id,
                h.sequence,
                h.run,
                h.admission_sequence,
                h.step,
                h.attempt,
                h.kind,
                &digest_bytes[..],
                h.tool_use_id,
                h.tool_start,
                h.opening_message,
                h.fact_id,
                h.result_source,
                h.tool_name,
                h.historical,
            ])?;
        }
    }

    {
        let mut stmt = c.prepare_cached(
            "INSERT OR IGNORE INTO agent_history_content_refs(run, content_id, first_sequence)
             VALUES(?1,?2,?3)",
        )?;
        for r in &m.history_content_refs {
            stmt.execute(params![r.run, map_cid(r.blob)?, r.first_sequence])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES(?1,?2)",
        )?;
        for p in &m.content_pins {
            stmt.execute(params![p.run, map_cid(p.blob)?])?;
        }
    }

    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_external_steering(run, steering, task, descriptor_content_id, prepared_fact, admitted_fact)
             VALUES(?1,?2,?3,?4,?5,?6)",
        )?;
        for x in &m.external_steering {
            stmt.execute(params![
                x.run,
                x.steering,
                x.task,
                map_cid(x.descriptor_blob)?,
                x.prepared_fact,
                x.admitted_fact,
            ])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_history_snapshot_adoptions(run, snapshot, fact) VALUES(?1,?2,?3)",
        )?;
        for x in &m.snapshot_adoptions {
            let snap_exists: bool = c
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM agent_history_snapshots WHERE snapshot=?1)",
                )?
                .query_row([&x.snapshot], |r| r.get(0))?;
            if snap_exists {
                stmt.execute(params![x.run, x.snapshot, x.fact])?;
            }
        }
    }

    Ok(())
}

pub(crate) fn rebuild_frozen_recall(
    c: &Connection,
    ns_id: i64,
    owner: &str,
    session: &str,
    archive: &DecodedArchive,
) -> Result<(), StoreError> {
    let m = &archive.meta;
    let reader = reader(c, ns_id)?;
    let mut content_ids = vec![None; archive.count];
    let mut inserted = Vec::new();
    let mut find_content = c.prepare_cached("SELECT id FROM contents WHERE content_sha256=?")?;
    for local in m
        .facts
        .iter()
        .map(|row| row.body_blob)
        .chain(m.history_content_refs.iter().map(|row| row.blob))
        .chain(m.content_pins.iter().map(|row| row.blob))
        .chain(m.external_steering.iter().map(|row| row.descriptor_blob))
    {
        let slot = content_ids
            .get_mut(local as usize)
            .ok_or_else(|| invalid("cold archive blob index out of range"))?;
        if slot.is_none() {
            let blob = reader.sha(local as usize)?;
            *slot = Some(
                match find_content
                    .query_row([&blob], |row| row.get(0))
                    .optional()?
                {
                    Some(id) => id,
                    None => {
                        let id = reader.restore(local as usize)?;
                        inserted.push(id);
                        id
                    }
                },
            );
        }
    }

    // Adoption triggers increment the revision for both halves of this temporary restore.
    let catalog_revision = if m.snapshot_adoptions.is_empty() {
        None
    } else {
        Some(c.query_row(
            "SELECT revision FROM agent_catalog_revision WHERE singleton=1",
            [],
            |r| r.get::<_, i64>(0),
        )?)
    };
    restore_recall_inputs(c, ns_id, m, |local| {
        content_ids[local as usize].ok_or_else(|| invalid("missing cold archive Recall content"))
    })?;
    crate::recall::index::rebuild_deferred_session(c, ns_id, owner, session, true)?;
    denormalize_frozen_recall(c, ns_id)?;

    c.prepare_cached("DELETE FROM agent_session_history WHERE namespace_id=?")?
        .execute([ns_id])?;
    for run in &m.runs {
        for sql in [
            "DELETE FROM agent_history_content_refs WHERE run=?",
            "DELETE FROM agent_content_pins WHERE run=?",
            "DELETE FROM agent_external_steering WHERE run=?",
            "DELETE FROM agent_history_snapshot_adoptions WHERE run=?",
            "DELETE FROM agent_facts WHERE run=?",
        ] {
            c.prepare_cached(sql)?.execute([run])?;
        }
    }
    if let Some(revision) = catalog_revision {
        c.prepare_cached(
            "UPDATE agent_catalog_revision SET revision=?1 WHERE singleton=1 AND revision<>?1",
        )?
        .execute([revision])?;
    }
    let mut queue =
        c.prepare_cached("INSERT INTO pending_content_releases(content_id) VALUES(?)")?;
    let mut release =
        c.prepare_cached("DELETE FROM pending_content_releases WHERE content_id=?")?;
    for cid in inserted {
        queue.execute([cid])?;
        release.execute([cid])?;
    }
    Ok(())
}

fn restore_decoded_in_tx(
    c: &Connection,
    ns_id: i64,
    archive: &DecodedArchive,
) -> Result<bool, StoreError> {
    let reader = reader(c, ns_id)?;
    let ids = (0..archive.count)
        .map(|i| reader.restore(i))
        .collect::<Result<Vec<_>, _>>()?;
    let id = reader.identity();
    drop(reader);
    finish_thaw(c, id, &archive.meta, &ids)
}

fn finish_thaw(
    c: &Connection,
    id: cache::ArchiveIdentity,
    meta: &SessionArchiveMeta,
    ids: &[i64],
) -> Result<bool, StoreError> {
    let ns_id = id.namespace_id;
    let (owner, session, recall_slimmed): (String, String, bool) = c
        .prepare_cached("SELECT owner, session, recall_slimmed FROM agent_session_archives WHERE namespace_id=?")?
        .query_row([ns_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    restore_rows(c, ns_id, meta, ids)?;
    c.prepare_cached("DELETE FROM agent_session_archives WHERE namespace_id=?1")?
        .execute([ns_id])?;
    cache::invalidate(id);
    if recall_slimmed {
        crate::recall::index::rebuild_deferred_session(c, ns_id, &owner, &session, false)?;
    }
    crate::session_catalog::refresh_activity_at(c, &owner, &session)?;
    Ok(recall_slimmed)
}

fn restore_rows(
    c: &Connection,
    ns_id: i64,
    m: &SessionArchiveMeta,
    local_to_cid: &[i64],
) -> Result<(), StoreError> {
    let map_cid = |local: u32| -> Result<i64, StoreError> {
        local_to_cid
            .get(local as usize)
            .copied()
            .ok_or_else(|| invalid("cold archive blob index out of range"))
    };

    restore_recall_inputs(c, ns_id, m, map_cid)?;

    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_request_specs(step, run, content_id) VALUES(?1,?2,?3)",
        )?;
        for r in &m.request_specs {
            stmt.execute(params![r.step, r.run, map_cid(r.blob)?])?;
        }
    }

    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_model_items(run, attempt, item_index, fact_id) VALUES(?1,?2,?3,?4)",
        )?;
        for x in &m.model_items {
            stmt.execute(params![x.run, x.attempt, x.item_index, x.fact_id])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_answer_parts(run, revision, start, end, content_id)
             VALUES(?1,?2,?3,?4,?5)",
        )?;
        for x in &m.answer_parts {
            stmt.execute(params![x.run, x.revision, x.start, x.end, map_cid(x.blob)?])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_cells(cell, session, run, pending, owner_attempt, owner_call, body, body_encoding)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        )?;
        for x in &m.cells {
            let enc = content::encode(x.body.as_bytes())?;
            stmt.execute(params![
                x.cell,
                x.session,
                x.run,
                x.pending,
                x.owner_attempt,
                x.owner_call,
                enc.payload.as_ref(),
                enc.encoding,
            ])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_steps(run, key, pending, body) VALUES(?1,?2,?3,?4)",
        )?;
        for x in &m.steps {
            stmt.execute(params![x.run, x.key, x.pending, x.body])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_attempts(run, key, pending, cleanup_pending, body, body_encoding)
             VALUES(?1,?2,?3,?4,?5,?6)",
        )?;
        for x in &m.attempts {
            let enc = content::encode(x.body.as_bytes())?;
            stmt.execute(params![
                x.run,
                x.key,
                x.pending,
                x.cleanup_pending,
                enc.payload.as_ref(),
                enc.encoding,
            ])?;
        }
    }
    {
        let mut stmt =
            c.prepare_cached("INSERT INTO agent_attempt_ids(attempt, run, step) VALUES(?1,?2,?3)")?;
        for x in &m.attempt_ids {
            stmt.execute(params![x.attempt, x.run, x.step])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_tools(run, key, pending, body, body_encoding) VALUES(?1,?2,?3,?4,?5)",
        )?;
        for x in &m.tools {
            let enc = content::encode(x.body.as_bytes())?;
            stmt.execute(params![
                x.run,
                x.key,
                x.pending,
                enc.payload.as_ref(),
                enc.encoding,
            ])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_approvals(run, key, pending, body) VALUES(?1,?2,?3,?4)",
        )?;
        for x in &m.approvals {
            stmt.execute(params![x.run, x.key, x.pending, x.body])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_blockers(run, key, pending, body) VALUES(?1,?2,?3,?4)",
        )?;
        for x in &m.blockers {
            stmt.execute(params![x.run, x.key, x.pending, x.body])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_waits(run, key, pending, due_at, body) VALUES(?1,?2,?3,?4,?5)",
        )?;
        for x in &m.waits {
            stmt.execute(params![x.run, x.key, x.pending, x.due_at, x.body])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_operation_pins(run, tool, reference_json) VALUES(?1,?2,?3)",
        )?;
        for x in &m.operation_pins {
            stmt.execute(params![x.run, x.tool, x.reference_json])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_external_effects(run, operation, task, revision, pending, body)
             VALUES(?1,?2,?3,?4,?5,?6)",
        )?;
        for x in &m.external_effects {
            stmt.execute(params![
                x.run,
                x.operation,
                x.task,
                x.revision,
                x.pending,
                x.body
            ])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_external_publications(run, publication, task, revision, body)
             VALUES(?1,?2,?3,?4,?5)",
        )?;
        for x in &m.external_publications {
            stmt.execute(params![x.run, x.publication, x.task, x.revision, x.body])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_external_publication_items(run, publication, item_index, revision, retained, body)
             VALUES(?1,?2,?3,?4,?5,?6)",
        )?;
        for x in &m.external_publication_items {
            stmt.execute(params![
                x.run,
                x.publication,
                x.item_index,
                x.revision,
                x.retained,
                x.body
            ])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_continuation_successors(source_run, run, admission)
             VALUES(?1,?2,?3)",
        )?;
        for x in &m.continuation_successors {
            stmt.execute(params![x.source_run, x.run, x.admission])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_diagnostics(sequence, run, owner, session, event_id, at, detail_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
        )?;
        for x in &m.diagnostics {
            stmt.execute(params![
                x.sequence,
                x.run,
                x.owner,
                x.session,
                x.event_id,
                x.at,
                x.detail_json
            ])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_diagnostic_coverage(run, revision, sequence) VALUES(?1,?2,?3)",
        )?;
        for x in &m.diagnostic_coverage {
            stmt.execute(params![x.run, x.revision, x.sequence])?;
        }
    }
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_artifact_run_bindings(
                 run, session, artifact, fact, revision, origin, tool_json, cell_json,
                 source_digest, source_bytes
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        )?;
        for x in &m.artifact_run_bindings {
            // Skip binding if the user deleted the parent artifact while the session was cold.
            let artifact_exists: bool = c
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM agent_artifacts WHERE session=?1 AND artifact=?2)",
                )?
                .query_row(params![x.session, x.artifact], |r| r.get(0))?;
            if artifact_exists {
                stmt.execute(params![
                    x.run,
                    x.session,
                    x.artifact,
                    x.fact,
                    x.revision,
                    x.origin,
                    x.tool_json,
                    x.cell_json,
                    x.source_digest,
                    x.source_bytes,
                ])?;
            }
        }
    }
    // Clear pending_content_releases only after all referencing rows are restored:
    // SQLite trigger pending_content_released deletes unreferenced contents rows on DELETE.
    {
        let mut clear =
            c.prepare_cached("DELETE FROM pending_content_releases WHERE content_id=?1")?;
        for &cid in local_to_cid {
            clear.execute([cid])?;
        }
    }

    Ok(())
}

fn reader(c: &Connection, ns: i64) -> Result<ArchiveReader<'_>, StoreError> {
    ArchiveReader::open(c, ns)?.ok_or_else(|| invalid("archive missing or foreign namespace"))
}
pub(crate) fn decode_v2_archive(
    c: &Connection,
    ns: i64,
    owner: &str,
    session: &str,
) -> Result<DecodedArchive, StoreError> {
    ArchiveReader::open_verified(c, ns)?
        .ok_or_else(|| invalid("archive missing or foreign namespace"))?
        .decode(owner, session)
}

fn encode_archive_v1(archive: &DecodedV1Archive) -> Result<Option<EncodedV1Archive>, StoreError> {
    let meta_bytes = serde_json::to_vec(&archive.meta)?;
    let meta_len = u32::try_from(meta_bytes.len())
        .map_err(|_| invalid("cold archive metadata exceeds u32 length"))?;
    let blob_count = u32::try_from(archive.blobs.len())
        .map_err(|_| invalid("cold archive blob count exceeds u32"))?;

    let mut total_est = 4usize.saturating_add(meta_bytes.len()).saturating_add(4);
    for blob in &archive.blobs {
        total_est = total_est.saturating_add(2 + blob.sha256.len() + 4 + blob.bytes.len());
    }
    if total_est > MAX_ARCHIVE_V1_UNCOMPRESSED_BYTES {
        return Ok(None);
    }
    let mut raw = Vec::with_capacity(total_est);
    raw.extend_from_slice(&meta_len.to_le_bytes());
    raw.extend_from_slice(&meta_bytes);
    raw.extend_from_slice(&blob_count.to_le_bytes());
    for blob in &archive.blobs {
        let sha_bytes = blob.sha256.as_bytes();
        let sha_len = u16::try_from(sha_bytes.len())
            .map_err(|_| invalid("cold archive sha256 exceeds u16 length"))?;
        let raw_len = u32::try_from(blob.bytes.len())
            .map_err(|_| invalid("cold archive blob exceeds u32 length"))?;
        raw.extend_from_slice(&sha_len.to_le_bytes());
        raw.extend_from_slice(sha_bytes);
        raw.extend_from_slice(&raw_len.to_le_bytes());
        raw.extend_from_slice(&blob.bytes);
    }

    let uncompressed_bytes =
        i64::try_from(raw.len()).map_err(|_| invalid("cold archive size overflow"))?;
    let encoded = content::encode_solid(&raw, SOLID_ZSTD_LEVEL_V1)?;
    let enc_byte: u8 =
        u8::try_from(encoded.encoding).map_err(|_| invalid("invalid solid archive encoding"))?;
    let mut payload = Vec::with_capacity(4 + 4 + 1 + 8 + encoded.payload.len());
    payload.extend_from_slice(ARCHIVE_MAGIC);
    payload.extend_from_slice(&ARCHIVE_FORMAT_VERSION_V1.to_le_bytes());
    payload.push(enc_byte);
    payload.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    payload.extend_from_slice(encoded.payload.as_ref());
    let compressed_bytes =
        i64::try_from(payload.len()).map_err(|_| invalid("cold archive compressed overflow"))?;

    Ok(Some(EncodedV1Archive {
        payload,
        uncompressed_bytes,
        compressed_bytes,
    }))
}

/// Decodes a legacy MKSA v1 payload (retained for historical migrations 0115 and 0129).
pub(crate) fn decode_archive(payload: &[u8]) -> Result<DecodedV1Archive, StoreError> {
    if payload.len() < 17 || &payload[0..4] != ARCHIVE_MAGIC {
        return Err(invalid("corrupt cold session archive header"));
    }
    let version = u32::from_le_bytes(payload[4..8].try_into().expect("4 bytes"));
    if version != ARCHIVE_FORMAT_VERSION_V1 {
        return Err(invalid(format!(
            "unsupported cold session archive version {version}"
        )));
    }
    let encoding = i64::from(payload[8]);
    let uncompressed_u64 = u64::from_le_bytes(payload[9..17].try_into().expect("8 bytes"));
    let uncompressed_len =
        usize::try_from(uncompressed_u64).map_err(|_| invalid("cold archive length overflow"))?;
    if uncompressed_len > MAX_ARCHIVE_V1_UNCOMPRESSED_BYTES {
        return Err(invalid("cold archive exceeds maximum safe decode size"));
    }
    let body = &payload[17..];
    let raw = if encoding == content::ENCODING_RAW {
        body.to_vec()
    } else {
        content::decode(
            body.to_vec(),
            encoding,
            Some(i64::try_from(uncompressed_len).map_err(|_| invalid("length overflow"))?),
        )?
    };
    if raw.len() != uncompressed_len {
        return Err(invalid("cold archive uncompressed byte count mismatch"));
    }

    let mut pos = 0usize;
    if raw.len() < 4 {
        return Err(invalid("cold archive truncated metadata length"));
    }
    let meta_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().expect("4 bytes")) as usize;
    pos += 4;
    if pos + meta_len + 4 > raw.len() {
        return Err(invalid("cold archive truncated metadata body"));
    }
    let meta: SessionArchiveMeta = serde_json::from_slice(&raw[pos..pos + meta_len])?;
    pos += meta_len;

    let blob_count = u32::from_le_bytes(raw[pos..pos + 4].try_into().expect("4 bytes")) as usize;
    pos += 4;
    let mut blobs = Vec::with_capacity(blob_count);
    for _ in 0..blob_count {
        if pos + 2 > raw.len() {
            return Err(invalid("cold archive truncated blob digest length"));
        }
        let sha_len = u16::from_le_bytes(raw[pos..pos + 2].try_into().expect("2 bytes")) as usize;
        pos += 2;
        if pos + sha_len + 4 > raw.len() {
            return Err(invalid("cold archive truncated blob header"));
        }
        let sha256 = std::str::from_utf8(&raw[pos..pos + sha_len])
            .map_err(|_| invalid("cold archive invalid sha256 utf-8"))?
            .to_owned();
        pos += sha_len;
        let raw_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().expect("4 bytes")) as usize;
        pos += 4;
        if pos + raw_len > raw.len() {
            return Err(invalid("cold archive truncated blob payload"));
        }
        let bytes = raw[pos..pos + raw_len].to_vec();
        pos += raw_len;
        blobs.push(ArchiveBlob { sha256, bytes });
    }
    if pos != raw.len() {
        return Err(invalid("cold archive trailing bytes"));
    }
    Ok(DecodedV1Archive { meta, blobs })
}

/// Synchronously thaws a cold-archived session inside an active write transaction.
pub(crate) fn ensure_thawed_in_tx(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<bool, StoreError> {
    Ok(thaw_in_tx(c, owner_json, session)?.is_some())
}

pub(crate) fn thaw_in_tx(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<Option<bool>, StoreError> {
    let Some(ns_id) = c
        .prepare_cached(
            "SELECT namespace_id FROM agent_session_archives WHERE owner=? AND session=?",
        )?
        .query_row(params![owner_json, session], |r| r.get(0))
        .optional()?
    else {
        return Ok(None);
    };
    let decoded = decode_v2_archive(c, ns_id, owner_json, session)?;
    restore_decoded_in_tx(c, ns_id, &decoded).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArchiveVersion {
    generation: i64,
    tail_sequence: i64,
    tail_prefix_digest: Vec<u8>,
}

struct PreparedThaw {
    meta: SessionArchiveMeta,
    batch: std::cell::RefCell<content::PreparedStreamBatch>,
    blobs: Vec<ThawBlob>,
}

enum ThawBlob {
    Prepared(usize),
    Pinned(i64),
}

impl PreparedThaw {
    fn restore(&self, c: &Connection, id: cache::ArchiveIdentity) -> Result<bool, StoreError> {
        let mut batch = self.batch.borrow_mut();
        let mut ids = Vec::with_capacity(self.blobs.len());
        for blob in &self.blobs {
            ids.push(match *blob {
                ThawBlob::Prepared(index) => batch.insert(c, index)?,
                ThawBlob::Pinned(cid) => cid,
            });
        }
        finish_thaw(c, id, &self.meta, &ids)
    }
}

struct ReadArchivePayload {
    owner_json: String,
    session: String,
}

impl Query for ReadArchivePayload {
    type Output = Option<(i64, ArchiveVersion, PreparedThaw)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(ns) = crate::namespace::find_id(c, &self.owner_json, &self.session)? else {
            return Ok(None);
        };
        let Some(reader) = ArchiveReader::open(c, ns.as_i64())? else {
            return Ok(None);
        };
        let (seq, digest) = reader.tail();
        let expected = ArchiveVersion {
            generation: reader.identity().generation,
            tail_sequence: seq as i64,
            tail_prefix_digest: encode_prefix_digest(&digest)?.to_vec(),
        };
        Ok(Some((
            ns.as_i64(),
            expected,
            reader.prepare_thaw(&self.owner_json, &self.session)?,
        )))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThawCommit {
    Thawed { rebuilt_recall: bool },
    NotArchived,
    VersionChanged,
}

struct CommitThaw {
    ns_id: i64,
    owner_json: String,
    session: String,
    expected: ArchiveVersion,
    decoded: PreparedThaw,
}

impl Statement for CommitThaw {
    type Value = (ThawCommit, Option<cache::ArchiveIdentity>);
    type Output = ThawCommit;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let cur: Option<ArchiveVersion> = c
            .prepare_cached(
                "SELECT tail_sequence, tail_prefix_digest,archive_generation
                 FROM agent_session_archives WHERE namespace_id=?1 AND owner=?2 AND session=?3",
            )?
            .query_row(params![self.ns_id, &self.owner_json, &self.session], |r| {
                Ok(ArchiveVersion {
                    generation: r.get(2)?,
                    tail_sequence: r.get(0)?,
                    tail_prefix_digest: r.get(1)?,
                })
            })
            .optional()?;
        let Some(cur) = cur else {
            return Ok(Prepared {
                value: (ThawCommit::NotArchived, None),
                notification: Default::default(),
                changed: false,
            });
        };
        if cur != self.expected {
            return Ok(Prepared {
                value: (ThawCommit::VersionChanged, None),
                notification: Default::default(),
                changed: false,
            });
        }
        let id = format::identity(c, self.ns_id, cur.generation)?;
        let rebuilt_recall = self.decoded.restore(c, id)?;
        Ok(Prepared {
            value: (ThawCommit::Thawed { rebuilt_recall }, Some(id)),
            notification: Default::default(),
            changed: true,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        if let Some(id) = value.1 {
            cache::invalidate(id);
        }
        value.0
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

enum RunSnapshot<Q, T> {
    Hot(T),
    Cold {
        owner_json: String,
        session: String,
        query: Q,
    },
}

struct WithRunArchiveCheck<Q> {
    run: String,
    query: Q,
}

impl<Q: Query> Query for WithRunArchiveCheck<Q> {
    type Output = RunSnapshot<Q, Q::Output>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let archived: Option<(String, String)> = c
            .prepare_cached(
                "SELECT a.owner, a.session
                 FROM agent_run_specs s
                 JOIN agent_session_archives a
                   ON a.owner = s.owner AND a.session = s.session
                 WHERE s.run = ?1",
            )?
            .query_row([&self.run], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((owner_json, session)) = archived {
            return Ok(RunSnapshot::Cold {
                owner_json,
                session,
                query: self.query,
            });
        }
        self.query.execute(c).map(RunSnapshot::Hot)
    }
}

/// Runs a `RunId`-keyed query and its cold-archive check inside the same SQLite read snapshot.
/// Returns the unconsumed query on cold hit so even `FnOnce` streaming queries avoid `Clone`.
pub(crate) async fn query_run_or_thaw<Q>(
    data: &DataWriter,
    run: maka_agent_facts::durable::RunId,
    barrier: bool,
    mut query: Q,
) -> Result<Q::Output, StoreError>
where
    Q: Query + Send + 'static,
    Q::Output: Send + 'static,
{
    let run_str = run.to_string();
    for _ in 0..4 {
        let wrapped = WithRunArchiveCheck {
            run: run_str.clone(),
            query,
        };
        let result = if barrier {
            data.query_barrier(wrapped).await?
        } else {
            data.query(wrapped).await?
        };
        match result {
            RunSnapshot::Hot(value) => return Ok(value),
            RunSnapshot::Cold {
                owner_json,
                session,
                query: returned,
            } => {
                let _ = ensure_thawed_owner_json(data, &owner_json, &session).await?;
                query = returned;
            }
        }
    }
    Err(invalid(
        "cold session archive refroze concurrently while reading run",
    ))
}

enum SessionSnapshot<Q, T> {
    Hot(T),
    Cold(Q),
}

struct WithSessionArchiveCheck<Q> {
    owner_json: String,
    session: String,
    query: Q,
}

impl<Q: Query> Query for WithSessionArchiveCheck<Q> {
    type Output = SessionSnapshot<Q, Q::Output>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        if is_archived_sync(c, &self.owner_json, &self.session)? {
            return Ok(SessionSnapshot::Cold(self.query));
        }
        self.query.execute(c).map(SessionSnapshot::Hot)
    }
}

/// Runs a session-scoped query and its cold-archive check inside the same SQLite read snapshot.
/// Returns the unconsumed query on cold hit so even `FnOnce` streaming queries avoid `Clone`.
pub(crate) async fn query_session_or_thaw<Q>(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
    barrier: bool,
    mut query: Q,
) -> Result<Q::Output, StoreError>
where
    Q: Query + Send + 'static,
    Q::Output: Send + 'static,
{
    let owner_json = serde_json::to_string(owner)?;
    for _ in 0..4 {
        let wrapped = WithSessionArchiveCheck {
            owner_json: owner_json.clone(),
            session: session.to_owned(),
            query,
        };
        let result = if barrier {
            data.query_barrier(wrapped).await?
        } else {
            data.query(wrapped).await?
        };
        match result {
            SessionSnapshot::Hot(value) => return Ok(value),
            SessionSnapshot::Cold(returned) => {
                let _ = ensure_thawed_owner_json(data, &owner_json, session).await?;
                query = returned;
            }
        }
    }
    Err(invalid(
        "cold session archive refroze concurrently while reading session",
    ))
}

enum SessionOwnersSnapshot<Q, T> {
    Hot(T),
    Cold { owners: Vec<String>, query: Q },
}

struct WithAllOwnersArchiveCheck<Q> {
    session: String,
    query: Q,
}

impl<Q: Query> Query for WithAllOwnersArchiveCheck<Q> {
    type Output = SessionOwnersSnapshot<Q, Q::Output>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owners: Vec<String> = c
            .prepare_cached("SELECT owner FROM agent_session_archives WHERE session=?1")?
            .query_map([&self.session], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if !owners.is_empty() {
            return Ok(SessionOwnersSnapshot::Cold {
                owners,
                query: self.query,
            });
        }
        self.query.execute(c).map(SessionOwnersSnapshot::Hot)
    }
}

/// Runs a session-wide (all-owners) query and its cold-archive check in one SQLite snapshot.
pub(crate) async fn query_session_all_owners_or_thaw<Q>(
    data: &DataWriter,
    session: &str,
    barrier: bool,
    mut query: Q,
) -> Result<Q::Output, StoreError>
where
    Q: Query + Send + 'static,
    Q::Output: Send + 'static,
{
    for _ in 0..4 {
        let wrapped = WithAllOwnersArchiveCheck {
            session: session.to_owned(),
            query,
        };
        let result = if barrier {
            data.query_barrier(wrapped).await?
        } else {
            data.query(wrapped).await?
        };
        match result {
            SessionOwnersSnapshot::Hot(value) => return Ok(value),
            SessionOwnersSnapshot::Cold {
                owners,
                query: returned,
            } => {
                for owner_json in owners {
                    let _ = ensure_thawed_owner_json(data, &owner_json, session).await?;
                }
                query = returned;
            }
        }
    }
    Err(invalid(
        "cold session archive refroze concurrently while inspecting session",
    ))
}

/// Fast O(1) reader-lane check; decompresses off-lock and thaws atomically only when cold.
pub async fn ensure_thawed(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
) -> Result<bool, StoreError> {
    let owner_json = serde_json::to_string(owner)?;
    Ok(ensure_thawed_owner_json(data, &owner_json, session)
        .await?
        .is_some())
}

pub(crate) async fn thaw_rebuilding_pruned_recall(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
) -> Result<bool, StoreError> {
    let owner_json = serde_json::to_string(owner)?;
    Ok(ensure_thawed_owner_json(data, &owner_json, session).await? == Some(true))
}

async fn ensure_thawed_owner_json(
    data: &DataWriter,
    owner_json: &str,
    session: &str,
) -> Result<Option<bool>, StoreError> {
    let owner_json = owner_json.to_owned();
    for _ in 0..4 {
        let Some((ns_id, expected, decoded)) = data
            .query(ReadArchivePayload {
                owner_json: owner_json.clone(),
                session: session.to_owned(),
            })
            .await?
        else {
            return Ok(None);
        };
        match data
            .write(CommitThaw {
                ns_id,
                owner_json: owner_json.clone(),
                session: session.to_owned(),
                expected,
                decoded,
            })
            .await?
        {
            ThawCommit::Thawed { rebuilt_recall } => return Ok(Some(rebuilt_recall)),
            ThawCommit::NotArchived => return Ok(None),
            ThawCommit::VersionChanged => continue,
        }
    }
    Err(invalid(
        "cold session archive version changed concurrently during thaw",
    ))
}

/// Tier 2: slims derived Recall index entries (tool calls/results and internal thoughts)
/// for an already-frozen stale cold archive while leaving the canonical archive payload
/// 100% lossless and immutable.
pub fn prune_archive_traces_sync(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<PruneOutcome, StoreError> {
    let row: Option<(i64, i64)> = c
        .prepare_cached(
            "SELECT namespace_id, recall_slimmed
             FROM agent_session_archives WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![owner_json, session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((ns_id, recall_slimmed)) = row else {
        return Ok(PruneOutcome::NotArchived);
    };
    if recall_slimmed != 0 {
        return Ok(PruneOutcome::AlreadyPruned);
    }
    let (slimmed_rows, slimmed_bytes) =
        crate::recall::blocks::slim_namespace_for_stale_archive(c, ns_id)?;
    c.prepare_cached(
        "UPDATE agent_session_archives SET recall_slimmed = 1 WHERE namespace_id = ?1",
    )?
    .execute([ns_id])?;
    if slimmed_rows > 0 {
        Ok(PruneOutcome::Pruned {
            slimmed_recall_messages: slimmed_rows,
            pruned_recall_bytes: slimmed_bytes,
        })
    } else {
        Ok(PruneOutcome::NoOp)
    }
}

struct CheckFreeze {
    owner_json: String,
    session: String,
}

impl Query for CheckFreeze {
    type Output = Option<bool>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(ns) = crate::namespace::find_id(c, &self.owner_json, &self.session)? else {
            return Ok(None);
        };
        if !session_is_eligible_for_freeze(c, ns.as_i64(), &self.owner_json, &self.session)? {
            return Ok(None);
        }
        Ok(Some(crate::recall::index::needs_catch_up_session(
            c,
            &self.owner_json,
            &self.session,
            None,
        )?))
    }
}

struct ReadFreezeSnapshot {
    owner_json: String,
    session: String,
}

impl Query for ReadFreezeSnapshot {
    type Output = Option<FreezeSnapshot>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        capture_freeze_snapshot(c, &self.owner_json, &self.session)
    }
}

struct CommitFreeze {
    ns_id: i64,
    owner_json: String,
    session: String,
    runs: Vec<String>,
    tail_sequence: i64,
    fact_count: i64,
    watermark: FreezeWatermark,
    last_activity_ms: i64,
    tail_prefix_digest: [u8; 32],
    encoded: EncodedArchive,
    now_ms: u64,
}

impl Statement for CommitFreeze {
    type Value = (FreezeOutcome, Option<cache::ArchiveIdentity>);
    type Output = FreezeOutcome;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let outcome = commit_freeze_in_tx(
            c,
            self.ns_id,
            &self.owner_json,
            &self.session,
            &self.runs,
            self.tail_sequence,
            self.fact_count,
            &self.watermark,
            self.last_activity_ms,
            &self.tail_prefix_digest,
            &self.encoded,
            self.now_ms,
        )?;
        let changed = matches!(outcome, FreezeOutcome::Frozen { .. });
        Ok(Prepared {
            value: (
                outcome,
                if changed {
                    Some(format::identity(c, self.ns_id, self.encoded.generation)?)
                } else {
                    None
                },
            ),
            notification: Default::default(),
            changed,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        if let Some(id) = value.1 {
            cache::invalidate(id);
        }
        value.0
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

fn defer_catch_up_error(error: StoreError) -> Result<FreezeOutcome, StoreError> {
    fn deferred(error: &StoreError) -> bool {
        match error {
            StoreError::Shared(inner) => deferred(inner),
            StoreError::InvalidTransition(_)
            | StoreError::EventConflict
            | StoreError::Json(_)
            | StoreError::SessionNotFound => true,
            StoreError::StatementRejected { cause, .. } => deferred(cause),
            _ => false,
        }
    }
    if deferred(&error) {
        return Ok(FreezeOutcome::DeferredRecall {
            reason: error.to_string(),
        });
    }
    Err(error)
}

pub async fn freeze_session(
    data: &DataWriter,
    owner_json: String,
    session: String,
    now_ms: u64,
) -> Result<FreezeOutcome, StoreError> {
    let Some(lagging) = data
        .query(CheckFreeze {
            owner_json: owner_json.clone(),
            session: session.clone(),
        })
        .await?
    else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    if lagging {
        let catch_up = crate::recall::catch_up_session_batches(
            data,
            &serde_json::from_str(&owner_json)?,
            &session,
            None,
            None,
        )
        .await;
        if let Err(error) = catch_up {
            return defer_catch_up_error(error);
        }
    }
    let Some(snap) = data
        .query(ReadFreezeSnapshot {
            owner_json: owner_json.clone(),
            session: session.clone(),
        })
        .await?
    else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    let encoded = snap.encoded;
    data.write(CommitFreeze {
        ns_id: snap.ns_id,
        owner_json: snap.owner,
        session: snap.session,
        runs: snap.runs,
        tail_sequence: snap.tail_sequence,
        fact_count: snap.fact_count,
        watermark: snap.watermark,
        last_activity_ms: snap.last_activity_ms,
        tail_prefix_digest: snap.tail_prefix_digest,
        encoded,
        now_ms,
    })
    .await
}

struct SlimArchivedRecall {
    owner_json: String,
    session: String,
}

impl Statement for SlimArchivedRecall {
    type Value = PruneOutcome;
    type Output = PruneOutcome;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let outcome = prune_archive_traces_sync(c, &self.owner_json, &self.session)?;
        let changed = !matches!(
            outcome,
            PruneOutcome::AlreadyPruned | PruneOutcome::NotArchived
        );
        Ok(Prepared {
            value: outcome,
            notification: Default::default(),
            changed,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

/// Async Tier 2 stale Recall slimming for an already-frozen cold archive.
pub async fn prune_archive_traces(
    data: &DataWriter,
    owner_json: String,
    session: String,
) -> Result<PruneOutcome, StoreError> {
    data.write(SlimArchivedRecall {
        owner_json,
        session,
    })
    .await
}

struct LifecycleCandidates {
    to_freeze: Vec<(String, String, u64)>,
    to_prune: Vec<(String, String, u64)>,
}

struct FindLifecycleCandidates {
    policy: StorageLifecyclePolicy,
    now_ms: u64,
    limit: usize,
}

impl Query for FindLifecycleCandidates {
    type Output = LifecycleCandidates;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let freeze_cutoff_ms = self.policy.cold_archive_after_days.map(|days| {
            self.now_ms
                .saturating_sub(u64::from(days).saturating_mul(MS_PER_DAY))
        });
        let prune_cutoff_ms = self.policy.prune_stale_traces_after_days.map(|days| {
            self.now_ms
                .saturating_sub(u64::from(days).saturating_mul(MS_PER_DAY))
        });

        // A session that qualifies for Tier 2 pruning must be frozen first if still hot.
        let effective_freeze_cutoff = match (freeze_cutoff_ms, prune_cutoff_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let mut to_freeze = Vec::new();
        if effective_freeze_cutoff.is_some() || self.policy.archive_explicitly_archived {
            let cutoff_i64 = effective_freeze_cutoff
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX))
                .unwrap_or(-1);
            let mut stmt = c.prepare_cached(
                "SELECT ns.id, ns.owner, ns.session, MAX(f.at) AS last_at, COUNT(*) AS fcnt,
                        COALESCE(sc.archived, 0) AS is_archived
                 FROM agent_facts f
                 JOIN agent_run_specs rs ON rs.run = f.run
                 JOIN agent_namespaces ns ON ns.owner = rs.owner AND ns.session = rs.session
                 LEFT JOIN session_control sc ON sc.id = ns.session
                 WHERE NOT EXISTS(SELECT 1 FROM agent_session_archives a WHERE a.namespace_id = ns.id)
                 GROUP BY ns.id
                 HAVING (?1 >= 0 AND last_at <= ?1) OR (?2 = 1 AND is_archived = 1)
                 ORDER BY last_at ASC
                 LIMIT ?3",
            )?;
            let mut rows = stmt.query(params![
                cutoff_i64,
                i64::from(self.policy.archive_explicitly_archived),
                i64::try_from(self.limit.saturating_mul(2)).unwrap_or(i64::MAX),
            ])?;
            while let Some(r) = rows.next()? {
                let ns_id: i64 = r.get(0)?;
                let owner: String = r.get(1)?;
                let session: String = r.get(2)?;
                let fcnt: i64 = r.get(4)?;
                if session_is_eligible_for_freeze(c, ns_id, &owner, &session)? {
                    // Conservative hot B-tree + blob estimate (~1 KiB/fact).
                    let est_bytes = u64::try_from(fcnt).unwrap_or(0).saturating_mul(1024);
                    to_freeze.push((owner, session, est_bytes));
                    if to_freeze.len() >= self.limit {
                        break;
                    }
                }
            }
        }

        let mut to_prune = Vec::new();
        if let Some(prune_cutoff) = prune_cutoff_ms {
            let cutoff_i64 = i64::try_from(prune_cutoff).unwrap_or(i64::MAX);
            let mut stmt = c.prepare_cached(
                r#"SELECT a.owner, a.session,
                          COALESCE((
                              SELECT SUM(m.body_bytes) FROM agent_recall_messages m
                              WHERE m.namespace_id = a.namespace_id
                                AND (m.role IN ('"tool_result"', '"tool_call"') OR m.internal = 1)
                          ), 0)
                   FROM agent_session_archives a
                   WHERE a.recall_slimmed = 0
                     AND a.last_activity_ms <= ?1
                   ORDER BY a.last_activity_ms ASC
                   LIMIT ?2"#,
            )?;
            let mut rows = stmt.query(params![
                cutoff_i64,
                i64::try_from(self.limit).unwrap_or(i64::MAX),
            ])?;
            while let Some(r) = rows.next()? {
                to_prune.push((
                    r.get(0)?,
                    r.get(1)?,
                    u64::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(0),
                ));
            }
        }

        Ok(LifecycleCandidates {
            to_freeze,
            to_prune,
        })
    }
}

/// Evaluates or executes the configured storage lifecycle policy (Tier 1 cold archive +
/// Tier 2 stale execution-trace pruning) in bounded batches.
pub async fn apply_storage_lifecycle(
    data: &DataWriter,
    policy: StorageLifecyclePolicy,
    now_ms: u64,
    dry_run: bool,
    max_sessions: Option<usize>,
) -> Result<LifecycleSweepReport, StoreError> {
    policy.validate().map_err(invalid)?;
    let limit = max_sessions
        .unwrap_or(DEFAULT_SWEEP_MAX_SESSIONS)
        .clamp(1, 2048);
    let candidates = data
        .query(FindLifecycleCandidates {
            policy,
            now_ms,
            limit,
        })
        .await?;

    let mut report = LifecycleSweepReport {
        dry_run,
        eligible_to_freeze: candidates.to_freeze.len() as u64,
        eligible_to_prune: candidates.to_prune.len() as u64,
        estimated_reclaimable_bytes: candidates
            .to_freeze
            .iter()
            .map(|(_, _, b)| b.saturating_mul(3) / 4)
            .sum::<u64>()
            .saturating_add(candidates.to_prune.iter().map(|(_, _, b)| *b).sum::<u64>()),
        ..Default::default()
    };

    if dry_run {
        return Ok(report);
    }

    let prune_cutoff_ms = policy
        .prune_stale_traces_after_days
        .map(|days| now_ms.saturating_sub(u64::from(days).saturating_mul(MS_PER_DAY)));

    // 1. Freeze eligible cold sessions.
    let mut newly_frozen = Vec::new();
    for (owner, session, _) in candidates.to_freeze {
        match freeze_session(data, owner.clone(), session.clone(), now_ms).await? {
            FreezeOutcome::Frozen {
                uncompressed_bytes,
                compressed_bytes,
                ..
            } => {
                report.frozen_sessions += 1;
                report.archived_uncompressed_bytes = report
                    .archived_uncompressed_bytes
                    .saturating_add(uncompressed_bytes);
                report.archived_compressed_bytes = report
                    .archived_compressed_bytes
                    .saturating_add(compressed_bytes);
                newly_frozen.push((owner, session));
            }
            FreezeOutcome::SkippedBusy => {
                report.skipped_busy += 1;
            }
            FreezeOutcome::DeferredRecall { reason } => {
                report.deferred_recall += 1;
                report
                    .deferred_recall_reasons
                    .push(format!("{session}: {reason}"));
            }
            FreezeOutcome::AlreadyArchived | FreezeOutcome::SkippedIneligible => {}
        }
    }

    // 2. Prune stale execution traces on existing cold archives (plus newly frozen ones if past
    //    the Tier 2 cutoff).
    let mut prune_targets: Vec<(String, String)> = candidates
        .to_prune
        .into_iter()
        .map(|(o, s, _)| (o, s))
        .collect();
    if let Some(cutoff) = prune_cutoff_ms {
        for (owner, session) in newly_frozen {
            let last_at: Option<i64> = data
                .query(ReadArchiveLastActivity {
                    owner_json: owner.clone(),
                    session: session.clone(),
                })
                .await?;
            if last_at.is_some_and(|at| u64::try_from(at.max(0)).unwrap_or(0) <= cutoff)
                && !prune_targets
                    .iter()
                    .any(|(o, s)| o == &owner && s == &session)
            {
                prune_targets.push((owner, session));
            }
        }
    }

    for (owner, session) in prune_targets {
        if let PruneOutcome::Pruned {
            pruned_recall_bytes,
            ..
        } = prune_archive_traces(data, owner, session).await?
        {
            report.pruned_sessions += 1;
            report.pruned_recall_bytes = report
                .pruned_recall_bytes
                .saturating_add(pruned_recall_bytes);
        }
    }

    Ok(report)
}

struct ReadArchiveLastActivity {
    owner_json: String,
    session: String,
}

impl Query for ReadArchiveLastActivity {
    type Output = Option<i64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        Ok(c.prepare_cached(
            "SELECT last_activity_ms FROM agent_session_archives WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![self.owner_json, self.session], |r| r.get(0))
        .optional()?)
    }
}

/// Streaming v115 migration over `agent_session_archives`: decodes one archive
/// at a time, rewrites structured legacy `bot` blobs and prefix digest chains,
/// re-encodes and verifies round-trip decoding, and syncs `agent_recall_heads`.
pub(crate) struct ArchiveMigrationBatch {
    pub changed_any: bool,
    pub desc_remaps: crate::migrate_v115::ShaRemapMap,
}

#[cfg(test)]
pub(crate) fn thaw_archive_for_test(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<(), StoreError> {
    let (ns_id, version, recall_slimmed): (i64, u32, bool) = c.query_row(
        "SELECT namespace_id, format_version, recall_slimmed FROM agent_session_archives WHERE owner = ?1 AND session = ?2",
        params![owner_json, session],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if version == 1 {
        let (meta, ids) = migration::legacy(c, ns_id, true)?;
        restore_rows(c, ns_id, &meta, &ids)?;
        c.prepare_cached("DELETE FROM agent_session_archives WHERE namespace_id=?1")?
            .execute([ns_id])?;
        if recall_slimmed {
            crate::recall::index::rebuild_deferred_session(c, ns_id, owner_json, session, false)?;
        }
        crate::session_catalog::refresh_activity_at(c, owner_json, session)?;
    } else {
        let decoded = decode_v2_archive(c, ns_id, owner_json, session)?;
        let _ = restore_decoded_in_tx(c, ns_id, &decoded)?;
    }
    Ok(())
}

pub(crate) fn migrate_archives_v115(
    c: &Connection,
    external_sha_map: &crate::migrate_v115::ShaRemapMap,
) -> Result<ArchiveMigrationBatch, StoreError> {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    let mut select = c.prepare(
        "SELECT namespace_id, owner, session, tail_sequence, payload
         FROM agent_session_archives
         WHERE namespace_id > ?1
         ORDER BY namespace_id LIMIT 1",
    )?;
    let mut update = c.prepare(
        "UPDATE agent_session_archives
         SET uncompressed_bytes = ?1, compressed_bytes = ?2, tail_prefix_digest = ?3, payload = ?4
         WHERE namespace_id = ?5",
    )?;
    let mut update_recall = c.prepare(
        "UPDATE agent_recall_heads SET digest = ?1
         WHERE owner = ?2 AND session = ?3 AND sequence = ?4",
    )?;
    let mut load_content_by_sha = c.prepare(
        "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE content_sha256 = ?1",
    )?;
    let mut load_run_spec_cid =
        c.prepare("SELECT spec_content_id FROM agent_run_specs WHERE run = ?1")?;
    let mut update_run_spec_cid =
        c.prepare("UPDATE agent_run_specs SET spec_content_id = ?1 WHERE run = ?2")?;
    let mut enqueue_release =
        c.prepare("INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES (?1)")?;
    let mut record_archived_digest = c.prepare(
        "INSERT OR REPLACE INTO v115_archived_history_digests(namespace_id, sequence, digest)
         VALUES (?1, ?2, ?3)",
    )?;

    let mut changed_any = false;
    let mut all_desc_remaps: HashMap<String, (String, u64)> = HashMap::new();
    let mut after = 0i64;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get(0)?;
        let owner: String = row.get(1)?;
        let session: String = row.get(2)?;
        let tail_sequence: i64 = row.get(3)?;
        let payload: Vec<u8> = row.get(4)?;

        let mut decoded = decode_archive(&payload)?;
        let fact_blobs: BTreeSet<u32> = decoded.meta.facts.iter().map(|f| f.body_blob).collect();
        let req_blobs: BTreeSet<u32> = decoded.meta.request_specs.iter().map(|r| r.blob).collect();
        let ext_steering_blobs: BTreeSet<u32> = decoded
            .meta
            .external_steering
            .iter()
            .map(|e| e.descriptor_blob)
            .collect();
        let fact_blob_by_seq: BTreeMap<i64, u32> = decoded
            .meta
            .facts
            .iter()
            .map(|f| (f.sequence, f.body_blob))
            .collect();

        let mut blob_pairs: Vec<(String, Vec<u8>)> = decoded
            .blobs
            .iter()
            .map(|b| (b.sha256.clone(), b.bytes.clone()))
            .collect();
        let mut hist_entries: Vec<(i64, String, u32)> = decoded
            .meta
            .history
            .iter()
            .filter_map(|h| {
                fact_blob_by_seq
                    .get(&h.sequence)
                    .map(|&blob_idx| (h.sequence, h.prefix_digest.clone(), blob_idx))
            })
            .collect();

        let Some(migrated) = crate::migrate_v115::migrate_archive_blobs_and_history(
            &owner,
            &session,
            &mut blob_pairs,
            crate::migrate_v115::ArchiveTypedIndexes {
                fact_blobs: &fact_blobs,
                request_spec_blobs: &req_blobs,
                external_steering_blobs: &ext_steering_blobs,
            },
            external_sha_map,
            &mut hist_entries,
        )?
        else {
            continue;
        };
        changed_any = true;
        let new_tail_digest = migrated.tail_prefix_digest;
        all_desc_remaps.extend(migrated.remapped_descriptors);

        // Refresh any externally-remapped blob slot (e.g. adopted snapshot manifest)
        // from SQLite contents so thawed agent_content_pins / agent_history_content_refs
        // point to the migrated manifest content ID.
        for (blob_idx, new_sha) in migrated.remapped_external_blobs {
            if let Some(bytes) = load_content_by_sha
                .query_row([&new_sha], |r| r.get::<_, Vec<u8>>(0))
                .optional()?
                && let Some(slot) = blob_pairs.get_mut(blob_idx)
            {
                slot.0 = new_sha;
                slot.1 = bytes;
            }
        }

        // Sync hot agent_run_specs.spec_content_id for any archived Run whose RunSpec changed,
        // so post-thaw session_history::run_source sees spec == admission.fact.spec.
        for (run_id, new_spec_bytes) in migrated.remapped_run_specs {
            let spec_blob = crate::ContentBlob::new(new_spec_bytes);
            let new_spec_cid = spec_blob.store(c)?;
            if let Some(old_spec_cid) = load_run_spec_cid
                .query_row([&run_id], |r| r.get::<_, i64>(0))
                .optional()?
                && old_spec_cid != new_spec_cid
            {
                update_run_spec_cid.execute(params![new_spec_cid, &run_id])?;
                enqueue_release.execute([old_spec_cid])?;
            }
        }

        decoded.blobs = blob_pairs
            .into_iter()
            .map(|(sha256, bytes)| ArchiveBlob { sha256, bytes })
            .collect();
        let updated_digests: BTreeMap<i64, String> = hist_entries
            .into_iter()
            .map(|(seq, digest, _)| (seq, digest))
            .collect();
        for (&seq, digest) in &updated_digests {
            record_archived_digest.execute(params![after, seq, digest])?;
        }
        for h in &mut decoded.meta.history {
            if let Some(d) = updated_digests.get(&h.sequence) {
                h.prefix_digest = d.clone();
            }
        }

        let encoded = encode_archive_v1(&decoded)?
            .ok_or_else(|| invalid("v115 migrated cold archive exceeds size limit"))?;
        // Verify round-trip decoding before committing to SQLite.
        let _verified = decode_archive(&encoded.payload)?;

        update.execute(params![
            encoded.uncompressed_bytes,
            encoded.compressed_bytes,
            &new_tail_digest[..],
            &encoded.payload,
            after
        ])?;
        let tail_hex = format!("sha256:{}", hex::encode(new_tail_digest));
        update_recall.execute(params![&tail_hex, &owner, &session, tail_sequence])?;
    }
    Ok(ArchiveMigrationBatch {
        changed_any,
        desc_remaps: all_desc_remaps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        durable::{
            BackendSpec, Budget, Fact, RunId, RunOrigin, RunSpec, SCHEMA_VERSION, Terminal,
            Trigger, UnixMillis,
        },
        execution::{CollaborationMode, ModelBinding},
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, Placement, RootSourceMessage},
    };
    use maka_event_log::{
        RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use std::sync::Arc;
    use uuid::Uuid;

    async fn fixture(version: i64) -> (tempfile::TempDir, Arc<RootStore>, RunOwner, String, RunId) {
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
            .chain(crate::MIGRATIONS)
            .filter(|m| m.version <= version)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = crate::Store::new(
            data.clone(),
            crate::DriverDomain::new(data.clone()).unwrap(),
        )
        .unwrap();
        let owner: RunOwner = serde_json::from_value(serde_json::json!({
            "deployment": Uuid::new_v4(),
            "namespace": [Uuid::new_v4()]
        }))
        .unwrap();
        let session = "s-watermark-race".to_string();
        let t0 = 1_700_000_000_000i64;
        let empty = crate::ContentBlob::json(&serde_json::json!({})).unwrap();
        let input_text = MessageInput::from("hello-watermark");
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
        let input = crate::ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let blob = empty.reference().clone();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.clone(),
            owner: owner.clone(),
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
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "conn-1".into(),
                    connection_slug: "fixture".into(),
                    model: "fixture".into(),
                },
                descriptor: blob.clone(),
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
            system_prompt: blob.clone(),
            tool_selection: blob,
            input: input.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        };
        let run = RunId::new();
        let head = store
            .admit(crate::Admission::with_identity(
                run,
                spec,
                UnixMillis(t0),
                vec![input, empty],
            ))
            .await
            .unwrap()
            .head;
        let claim = store.claim(run).await.unwrap();
        store
            .append(
                &claim,
                head,
                vec![crate::Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis(t0 + 10),
                )],
                vec![],
            )
            .await
            .unwrap();

        (temp, root, owner, session, run)
    }

    #[tokio::test]
    async fn commit_freeze_aborts_when_non_history_archived_table_mutates() {
        let (_temp, root, owner, session, _) = fixture(115).await;
        let data = root.data_writer().unwrap();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let t0 = 1_700_000_000_000u64;
        // 1. Capture freeze snapshot before diagnostics coverage is populated.
        let snap = data
            .query(ReadFreezeSnapshot {
                owner_json: owner_json.clone(),
                session: session.clone(),
            })
            .await
            .unwrap()
            .expect("session must be eligible for freeze");
        let encoded = snap.encoded;

        // 2. Concurrently mutate a non-history archived table (agent_diagnostic_coverage)
        //    WITHOUT appending any new history fact.
        let diag =
            crate::diagnostics::DiagnosticsStore::new(data.clone(), owner.clone(), session.clone())
                .unwrap();
        let _ = diag.head().await.unwrap();

        // 3. Committing the stale snapshot MUST abort with SkippedBusy instead of dropping
        //    the newly written diagnostic coverage rows.
        let outcome = data
            .write(CommitFreeze {
                ns_id: snap.ns_id,
                owner_json: snap.owner,
                session: snap.session,
                runs: snap.runs,
                tail_sequence: snap.tail_sequence,
                fact_count: snap.fact_count,
                watermark: snap.watermark,
                last_activity_ms: snap.last_activity_ms,
                tail_prefix_digest: snap.tail_prefix_digest,
                encoded,
                now_ms: (t0 as u64) + 100 * MS_PER_DAY,
            })
            .await
            .unwrap();
        assert_eq!(outcome, FreezeOutcome::SkippedBusy);
    }
    pub(super) async fn offline(
        version: i64,
    ) -> (tempfile::TempDir, Connection, String, String, RunId) {
        let (temp, root, owner, session, run) = fixture(version).await;
        root.shutdown().await.unwrap();
        drop(root);
        let c = Connection::open(
            temp.path()
                .join("root")
                .join(maka_event_log::root::ROOT_DATABASE),
        )
        .unwrap();
        content::register_sql_functions(&c).unwrap();
        for f in maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .filter_map(|m| m.configure)
        {
            f(&c).unwrap()
        }
        c.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        (
            temp,
            c,
            serde_json::to_string(&owner).unwrap(),
            session,
            run,
        )
    }

    fn media(c: &Connection, run: RunId) -> String {
        let mut bytes = Vec::new();
        for n in 0u32..4096 {
            use sha2::Digest;
            bytes.extend(sha2::Sha256::digest(n.to_le_bytes()));
        }
        let sha = maka_agent_facts::artifact::content_digest(&bytes);
        let cid = content::put(c, &sha, &bytes).unwrap();
        c.execute(
            "INSERT INTO agent_content_pins(run,content_id) VALUES(?,?)",
            params![run.to_string(), cid],
        )
        .unwrap();
        sha
    }
    #[tokio::test]
    async fn migrate_114_atomically_and_release_external_media() {
        let (_temp, c, owner, session, run) = offline(114).await;
        let sha = media(&c, run);
        let ns = crate::namespace::find_id(&c, &owner, &session)
            .unwrap()
            .unwrap()
            .as_i64();
        let (meta, ids, _) = capture_rows(&c, ns, &owner, &session).unwrap().unwrap();
        let tail = meta.history.last().unwrap();
        let json = serde_json::to_vec(&meta).unwrap();
        let mut raw = (json.len() as u32).to_le_bytes().to_vec();
        raw.extend(json);
        raw.extend((ids.len() as u32).to_le_bytes());
        for cid in ids {
            let digest: String = c
                .query_row(
                    "SELECT content_sha256 FROM contents WHERE id=?",
                    [cid],
                    |r| r.get(0),
                )
                .unwrap();
            let bytes = content::read(&c, &digest).unwrap().unwrap();
            raw.extend((digest.len() as u16).to_le_bytes());
            raw.extend(digest.as_bytes());
            raw.extend((bytes.len() as u32).to_le_bytes());
            raw.extend(bytes);
        }
        let mut payload = b"MKSA\x01\0\0\0\x01".to_vec();
        payload.extend((raw.len() as u64).to_le_bytes());
        payload.extend(zstd::bulk::compress(&raw, 9).unwrap());
        release_hot_rows(&c, &meta.runs).unwrap();
        c.execute("DELETE FROM pending_content_releases", [])
            .unwrap();
        assert!(content::read(&c, &sha).unwrap().is_none());
        c.execute("INSERT INTO agent_session_archives(namespace_id,owner,session,archived_at_ms,last_activity_ms,fact_count,uncompressed_bytes,compressed_bytes,tail_sequence,tail_prefix_digest,payload) VALUES(?,?,?,1,1,?,?,?,?,?,?)",params![ns,owner,session,meta.facts.len(),raw.len(),payload.len(),tail.sequence,encode_prefix_digest(&tail.prefix_digest).unwrap(),payload]).unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        c.execute_batch("CREATE TEMP TRIGGER fail_upgrade BEFORE UPDATE OF payload ON agent_session_archives BEGIN SELECT RAISE(ABORT,'interrupted'); END").unwrap();
        assert!(maka_event_log::migration::run(&c, &migrations).is_err());
        assert_eq!(
            c.query_row("SELECT payload FROM agent_session_archives", [], |r| r
                .get::<_, Vec<u8>>(0))
                .unwrap(),
            payload
        );
        assert!(
            c.prepare("SELECT archive_generation FROM agent_session_archives")
                .is_err()
        );
        c.execute_batch("DROP TRIGGER fail_upgrade").unwrap();
        maka_event_log::migration::run(&c, &migrations).unwrap();
        c.execute("DELETE FROM pending_content_releases", [])
            .unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM agent_archive_content_pins", [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(content::read(&c, &sha).unwrap().unwrap().len(), 131072);
        let upgraded = decode_v2_archive(&c, ns, &owner, &session).unwrap();
        assert_eq!(
            serde_json::to_vec(&upgraded.meta).unwrap(),
            serde_json::to_vec(&meta).unwrap()
        );
        assert_eq!(upgraded.generation, 1);
        c.execute("DELETE FROM agent_session_archives", []).unwrap();
        c.execute("DELETE FROM pending_content_releases", [])
            .unwrap();
        assert!(content::read(&c, &sha).unwrap().is_none());
    }

    #[tokio::test]
    async fn stale_freeze_and_same_tail_thaw_are_rejected() {
        let (_temp, c, owner, session, run) = offline(115).await;
        let change = |key: &str| {
            c.execute(
                "DELETE FROM agent_operation_pins WHERE run=?",
                [run.to_string()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO agent_operation_pins(run,tool,reference_json) VALUES(?,?,'{}')",
                params![run.to_string(), key],
            )
            .unwrap();
        };
        change("one");
        let s = capture_freeze_snapshot(&c, &owner, &session)
            .unwrap()
            .unwrap();
        change("two");
        assert_eq!(
            commit_freeze_in_tx(
                &c,
                s.ns_id,
                &owner,
                &session,
                &s.runs,
                s.tail_sequence,
                s.fact_count,
                &s.watermark,
                s.last_activity_ms,
                &s.tail_prefix_digest,
                &s.encoded,
                1
            )
            .unwrap(),
            FreezeOutcome::SkippedBusy
        );
        let freeze = || {
            let tx = c.unchecked_transaction().unwrap();
            assert!(matches!(
                freeze_session_sync(&tx, &owner, &session, 1).unwrap(),
                FreezeOutcome::Frozen { .. }
            ));
            tx.commit().unwrap();
        };
        freeze();
        let concurrent = Connection::open(c.path().unwrap()).unwrap();
        content::register_sql_functions(&concurrent).unwrap();
        let snapshot = concurrent.unchecked_transaction().unwrap();
        let (id, expected, decoded) = ReadArchivePayload {
            owner_json: owner.clone(),
            session: session.clone(),
        }
        .execute(&snapshot)
        .unwrap()
        .unwrap();
        let tx = c.unchecked_transaction().unwrap();
        assert!(ensure_thawed_in_tx(&tx, &owner, &session).unwrap());
        tx.commit().unwrap();
        change("three");
        freeze();
        let old = decode_v2_archive(&snapshot, id, &owner, &session).unwrap();
        assert_eq!(old.meta.operation_pins[0].tool, "two");
        assert_eq!(old.generation, expected.generation);
        snapshot.commit().unwrap();
        let next = decode_v2_archive(&concurrent, id, &owner, &session).unwrap();
        assert_eq!(
            next.meta.history.last().unwrap().sequence,
            expected.tail_sequence
        );
        assert_eq!(next.generation, expected.generation + 1);
        assert_eq!(next.meta.operation_pins[0].tool, "three");
        assert_eq!(
            CommitThaw {
                ns_id: id,
                owner_json: owner,
                session,
                expected,
                decoded
            }
            .execute(&c)
            .unwrap()
            .value
            .0,
            ThawCommit::VersionChanged
        );
    }
}
