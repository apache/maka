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

//! Cold session archiving (Tier 1 lossless solid zstd-9 freeze / transparent on-demand thaw)
//! and configurable stale execution-trace pruning (Tier 2).

use crate::{
    session_history::{decode_prefix_digest, encode_prefix_digest, prefix_chain, prefix_seed},
    store::invalid,
};
use maka_agent_facts::{configuration::policy::StorageLifecyclePolicy, durable::RunOwner};
use sha2::{Digest, Sha256};

fn content_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}
use maka_event_log::{
    StoreError,
    connection::Query,
    content,
    root_store::DataWriter,
    writeback::{Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const ARCHIVE_MAGIC: &[u8; 4] = b"MKSA";
const ARCHIVE_FORMAT_VERSION: u32 = 1;
const SOLID_ZSTD_LEVEL: i32 = 9;
const MAX_ARCHIVE_UNCOMPRESSED_BYTES: usize = 512 * 1024 * 1024;
const MS_PER_DAY: u64 = 86_400_000;
const DEFAULT_SWEEP_MAX_SESSIONS: usize = 64;

// Only strictly informational telemetry facts whose removal leaves fold::RunView replay
// and live continuation 100% state-machine equivalent.
const PRUNABLE_TRACE_KINDS: &[&str] = &["model_first_token_observed"];

const TOOL_OUTPUT_KINDS: &[&str] = &["local_tool_returned", "host_tool_result_recorded"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleSweepReport {
    pub dry_run: bool,
    pub eligible_to_freeze: u64,
    pub eligible_to_prune: u64,
    pub frozen_sessions: u64,
    pub pruned_sessions: u64,
    pub pruned_trace_facts: u64,
    pub pruned_blob_bytes: u64,
    pub archived_uncompressed_bytes: u64,
    pub archived_compressed_bytes: u64,
    pub estimated_reclaimable_bytes: u64,
    pub skipped_busy: u64,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PruneOutcome {
    Pruned {
        pruned_trace_facts: u64,
        pruned_blob_bytes: u64,
        before_compressed_bytes: u64,
        after_compressed_bytes: u64,
    },
    AlreadyPruned,
    NotArchived,
    NoOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FactRow {
    sequence: i64,
    id: String,
    run: String,
    revision: i64,
    schema_version: i64,
    at: i64,
    body_blob: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryRow {
    sequence: i64,
    run: String,
    admission_sequence: i64,
    step: Option<String>,
    attempt: Option<String>,
    kind: String,
    prefix_digest: String,
    tool_use_id: Option<String>,
    tool_start: i64,
    opening_message: i64,
    fact_id: String,
    result_source: i64,
    tool_name: Option<String>,
    historical: i64,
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
struct AttemptIdRow {
    attempt: String,
    run: String,
    step: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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

struct ArchiveBlob {
    sha256: String,
    bytes: Vec<u8>,
}

struct DecodedArchive {
    meta: SessionArchiveMeta,
    blobs: Vec<ArchiveBlob>,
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
    archive: DecodedArchive,
}

struct EncodedArchive {
    payload: Vec<u8>,
    uncompressed_bytes: i64,
    compressed_bytes: i64,
}

fn encode_archive(archive: &DecodedArchive) -> Result<Option<EncodedArchive>, StoreError> {
    let meta_bytes = serde_json::to_vec(&archive.meta)?;
    let meta_len = u32::try_from(meta_bytes.len())
        .map_err(|_| invalid("cold archive metadata exceeds u32 length"))?;
    let blob_count = u32::try_from(archive.blobs.len())
        .map_err(|_| invalid("cold archive blob count exceeds u32"))?;

    let mut total_est = 4usize.saturating_add(meta_bytes.len()).saturating_add(4);
    for blob in &archive.blobs {
        total_est = total_est.saturating_add(2 + blob.sha256.len() + 4 + blob.bytes.len());
    }
    if total_est > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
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
    let encoded = content::encode_solid(&raw, SOLID_ZSTD_LEVEL)?;
    let enc_byte: u8 =
        u8::try_from(encoded.encoding).map_err(|_| invalid("invalid solid archive encoding"))?;
    let mut payload = Vec::with_capacity(4 + 4 + 1 + 8 + encoded.payload.len());
    payload.extend_from_slice(ARCHIVE_MAGIC);
    payload.extend_from_slice(&ARCHIVE_FORMAT_VERSION.to_le_bytes());
    payload.push(enc_byte);
    payload.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    payload.extend_from_slice(encoded.payload.as_ref());
    let compressed_bytes =
        i64::try_from(payload.len()).map_err(|_| invalid("cold archive compressed overflow"))?;

    Ok(Some(EncodedArchive {
        payload,
        uncompressed_bytes,
        compressed_bytes,
    }))
}

fn decode_archive(payload: &[u8]) -> Result<DecodedArchive, StoreError> {
    if payload.len() < 17 || &payload[0..4] != ARCHIVE_MAGIC {
        return Err(invalid("corrupt cold session archive header"));
    }
    let version = u32::from_le_bytes(payload[4..8].try_into().expect("4 bytes"));
    if version != ARCHIVE_FORMAT_VERSION {
        return Err(invalid(format!(
            "unsupported cold session archive version {version}"
        )));
    }
    let encoding = i64::from(payload[8]);
    let uncompressed_u64 = u64::from_le_bytes(payload[9..17].try_into().expect("8 bytes"));
    let uncompressed_len =
        usize::try_from(uncompressed_u64).map_err(|_| invalid("cold archive length overflow"))?;
    if uncompressed_len > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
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
    Ok(DecodedArchive { meta, blobs })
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

    let has_facts: bool = c
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_session_history WHERE namespace_id=?1)")?
        .query_row([ns_id], |r| r.get(0))?;
    if !has_facts {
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
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_blockers b WHERE b.run=r.run AND b.pending=1))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_waits w WHERE w.run=r.run AND w.pending=1))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_external_effects e WHERE e.run=r.run AND e.pending=1))
                OR EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?2 AND r.session=?1 AND EXISTS(SELECT 1 FROM agent_external_steering s WHERE s.run=r.run AND s.admitted_fact IS NULL))
                OR EXISTS(SELECT 1 FROM agent_cells cell WHERE cell.session=?1 AND cell.pending=1)
                OR EXISTS(SELECT 1 FROM agent_cell_notifications n WHERE n.session=?1 AND n.consumed_step IS NULL)
                OR EXISTS(SELECT 1 FROM agent_interaction_pending p JOIN agent_interaction_requests req ON req.request=p.request WHERE req.session=?1)
                OR EXISTS(
                    SELECT 1 FROM agent_continuation_successors cs
                    JOIN agent_run_specs src ON src.run = cs.source_run
                    JOIN agent_run_specs dst ON dst.run = cs.run
                    WHERE (src.owner=?2 AND src.session=?1 AND (dst.owner<>?2 OR dst.session<>?1))
                       OR (dst.owner=?2 AND dst.session=?1 AND (src.owner<>?2 OR src.session<>?1))
                )",
        )?
        .query_row(params![session, owner_json], |r| r.get(0))?;
    Ok(!blocked)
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

    fn load_blobs(
        self,
        c: &Connection,
        budget_bytes: usize,
    ) -> Result<Option<Vec<ArchiveBlob>>, StoreError> {
        let mut size_stmt = c.prepare_cached(
            "SELECT content_sha256, COALESCE(logical_bytes, length(payload)) FROM contents WHERE id=?1",
        )?;
        let mut plan = Vec::with_capacity(self.cids.len());
        let mut est_total = 0usize;
        for cid in self.cids {
            let (sha256, logical): (String, i64) =
                size_stmt.query_row([cid], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let len = usize::try_from(logical.max(0)).unwrap_or(usize::MAX);
            est_total = est_total
                .saturating_add(2 + sha256.len() + 4)
                .saturating_add(len);
            if est_total > budget_bytes {
                return Ok(None);
            }
            plan.push(sha256);
        }
        let mut out = Vec::with_capacity(plan.len());
        let mut actual_total = 0usize;
        for sha256 in plan {
            let bytes = content::read(c, &sha256)?
                .ok_or_else(|| invalid("cold archive referenced content missing"))?;
            actual_total = actual_total
                .saturating_add(2 + sha256.len() + 4)
                .saturating_add(bytes.len());
            if actual_total > budget_bytes {
                return Ok(None);
            }
            out.push(ArchiveBlob { sha256, bytes });
        }
        Ok(Some(out))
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
    let Some(last_hist) = history.last() else {
        return Ok(None);
    };
    let tail_sequence = last_hist.sequence;
    let tail_prefix_digest = encode_prefix_digest(&last_hist.prefix_digest)?;
    let fact_count = i64::try_from(history.len()).unwrap_or(i64::MAX);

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
    // Reserve 16 MiB headroom for JSON metadata framing so encode_archive never exceeds MAX_ARCHIVE_UNCOMPRESSED_BYTES.
    let blob_budget = MAX_ARCHIVE_UNCOMPRESSED_BYTES.saturating_sub(16 * 1024 * 1024);
    let Some(loaded_blobs) = blobs.load_blobs(c, blob_budget)? else {
        return Ok(None);
    };
    let meta = SessionArchiveMeta {
        owner: owner_json.to_owned(),
        session: session.to_owned(),
        runs: runs.clone(),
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

    Ok(Some(FreezeSnapshot {
        ns_id,
        owner: owner_json.to_owned(),
        session: session.to_owned(),
        runs,
        fact_count,
        last_activity_ms,
        tail_sequence,
        tail_prefix_digest,
        archive: DecodedArchive {
            meta,
            blobs: loaded_blobs,
        },
    }))
}

fn commit_freeze_in_tx(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
    runs: &[String],
    expected_tail_sequence: i64,
    expected_fact_count: i64,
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

    // Optimistic concurrency guard: abort cleanly if any fact arrived while compressing off-lock.
    let (cur_count, cur_tail): (i64, Option<i64>) = c
        .prepare_cached(
            "SELECT COUNT(*), MAX(sequence) FROM agent_session_history WHERE namespace_id=?1",
        )?
        .query_row([ns_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if cur_count != expected_fact_count || cur_tail != Some(expected_tail_sequence) {
        return Ok(FreezeOutcome::SkippedBusy);
    }

    // Preserve fact_id and transcript_only visibility on Recall rows before dropping hot
    // agent_session_history so cross-session RecallStore::search reads archived sessions
    // without thawing and matches live transcript_only semantics.
    let freeze_recall_sql = format!(
        "UPDATE agent_recall_messages
         SET fact_id = COALESCE(fact_id, (
                 SELECT h.fact_id FROM agent_session_history h
                 WHERE h.namespace_id = agent_recall_messages.namespace_id
                   AND h.sequence = agent_recall_messages.sequence
                   AND h.run = agent_recall_messages.run
             )),
             transcript_visible = CASE WHEN EXISTS(
                 SELECT 1 FROM agent_session_history h
                 WHERE h.namespace_id = agent_recall_messages.namespace_id
                   AND h.sequence = agent_recall_messages.sequence
                   AND h.run = agent_recall_messages.run
                   AND h.kind <> 'model_interrupted'{}
             ) THEN 1 ELSE 0 END
         WHERE namespace_id = ?1",
        crate::session_history::source_tree::TRANSCRIPT_CELL_SQL
    );
    c.prepare_cached(&freeze_recall_sql)?.execute([ns_id])?;
    let settlement_candidates: Vec<(i64, i64)> = {
        let mut stmt = c.prepare_cached(
            "SELECT d.id, d.sequence
             FROM agent_recall_messages d
             JOIN agent_session_history h
               ON h.namespace_id = d.namespace_id AND h.sequence = d.sequence AND h.run = d.run
             WHERE d.namespace_id = ?1
               AND d.transcript_visible = 1
               AND (
                   h.kind = 'operation_observed'
                   OR (
                       h.kind = 'cell' AND NOT h.tool_start
                       AND (
                           SELECT json_extract(maka_content_text(b.payload, b.encoding), '$.fact.event.kind')
                           FROM agent_facts f
                           JOIN contents b ON b.id = f.body_content_id
                           WHERE f.sequence = h.sequence
                       ) = 'child_observed'
                   )
               )",
        )?;
        stmt.query_map([ns_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    if !settlement_candidates.is_empty() {
        let mut hide = c.prepare_cached(
            "UPDATE agent_recall_messages SET transcript_visible = 0 WHERE id = ?1",
        )?;
        for (row_id, seq) in settlement_candidates {
            if let Ok(seq_u64) = u64::try_from(seq)
                && !crate::recall::query::operation_receipt_settled(c, seq_u64)?
            {
                hide.execute([row_id])?;
            }
        }
    }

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

    let archived_at = i64::try_from(now_ms).unwrap_or(i64::MAX);
    c.prepare_cached(
        "INSERT INTO agent_session_archives(
             namespace_id, owner, session, format_version, archived_at_ms, last_activity_ms,
             fact_count, pruned_trace_facts, pruned_blob_bytes, uncompressed_bytes,
             compressed_bytes, tail_sequence, tail_prefix_digest, payload
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,0,0,?8,?9,?10,?11,?12)",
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
        &encoded.payload[..],
    ])?;

    Ok(FreezeOutcome::Frozen {
        fact_count: u64::try_from(expected_fact_count).unwrap_or(0),
        uncompressed_bytes: u64::try_from(encoded.uncompressed_bytes).unwrap_or(0),
        compressed_bytes: u64::try_from(encoded.compressed_bytes).unwrap_or(0),
    })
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
    let Some(snap) = capture_freeze_snapshot(c, owner_json, session)? else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    let Some(encoded) = encode_archive(&snap.archive)? else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    commit_freeze_in_tx(
        c,
        snap.ns_id,
        &snap.owner,
        &snap.session,
        &snap.runs,
        snap.tail_sequence,
        snap.fact_count,
        snap.last_activity_ms,
        &snap.tail_prefix_digest,
        &encoded,
        now_ms,
    )
}

fn restore_decoded_in_tx(
    c: &Connection,
    ns_id: i64,
    archive: &DecodedArchive,
) -> Result<(), StoreError> {
    let mut local_to_cid = Vec::with_capacity(archive.blobs.len());
    for blob in &archive.blobs {
        let cid = content::put(c, &blob.sha256, &blob.bytes)?;
        local_to_cid.push(cid);
    }
    let map_cid = |local: u32| -> Result<i64, StoreError> {
        local_to_cid
            .get(local as usize)
            .copied()
            .ok_or_else(|| invalid("cold archive blob index out of range"))
    };

    let m = &archive.meta;

    // 1. Canonical facts (preserving original AUTOINCREMENT sequence values verbatim).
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

    // 2. Request specs (referenced by agent_attempt_ids).
    {
        let mut stmt = c.prepare_cached(
            "INSERT INTO agent_request_specs(step, run, content_id) VALUES(?1,?2,?3)",
        )?;
        for r in &m.request_specs {
            stmt.execute(params![r.step, r.run, map_cid(r.blob)?])?;
        }
    }

    // 3. Session history (AFTER INSERT trigger auto-repopulates agent_history_tool_metadata).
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

    // 4. History content refs & content pins.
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

    // 5. Remaining per-run tables.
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

    // Clear pending_content_releases only after all referencing rows are restored:
    // SQLite trigger pending_content_released deletes unreferenced contents rows on DELETE.
    {
        let mut clear =
            c.prepare_cached("DELETE FROM pending_content_releases WHERE content_id=?1")?;
        for &cid in &local_to_cid {
            clear.execute([cid])?;
        }
    }

    c.prepare_cached("DELETE FROM agent_session_archives WHERE namespace_id=?1")?
        .execute([ns_id])?;
    Ok(())
}

/// Synchronously thaws a cold-archived session inside an active write transaction.
pub(crate) fn ensure_thawed_in_tx(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<bool, StoreError> {
    let row: Option<(i64, Vec<u8>)> = c
        .prepare_cached(
            "SELECT namespace_id, payload FROM agent_session_archives WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![owner_json, session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((ns_id, payload)) = row else {
        return Ok(false);
    };
    let decoded = decode_archive(&payload)?;
    restore_decoded_in_tx(c, ns_id, &decoded)?;
    Ok(true)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArchiveVersion {
    tail_sequence: i64,
    tail_prefix_digest: Vec<u8>,
    pruned_trace_facts: i64,
    pruned_blob_bytes: i64,
    pruned_checked_min_blob_bytes: Option<i64>,
}

struct ReadArchivePayload {
    owner_json: String,
    session: String,
}

impl Query for ReadArchivePayload {
    type Output = Option<(i64, ArchiveVersion, Vec<u8>)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        Ok(c.prepare_cached(
            "SELECT namespace_id, tail_sequence, tail_prefix_digest, pruned_trace_facts,
                    pruned_blob_bytes, pruned_checked_min_blob_bytes, payload
             FROM agent_session_archives WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![self.owner_json, self.session], |r| {
            Ok((
                r.get(0)?,
                ArchiveVersion {
                    tail_sequence: r.get(1)?,
                    tail_prefix_digest: r.get(2)?,
                    pruned_trace_facts: r.get(3)?,
                    pruned_blob_bytes: r.get(4)?,
                    pruned_checked_min_blob_bytes: r.get(5)?,
                },
                r.get(6)?,
            ))
        })
        .optional()?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThawCommit {
    Thawed,
    NotArchived,
    VersionChanged,
}

struct CommitThaw {
    ns_id: i64,
    owner_json: String,
    session: String,
    expected: ArchiveVersion,
    decoded: DecodedArchive,
}

impl Statement for CommitThaw {
    type Value = ThawCommit;
    type Output = ThawCommit;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let cur: Option<ArchiveVersion> = c
            .prepare_cached(
                "SELECT tail_sequence, tail_prefix_digest, pruned_trace_facts,
                        pruned_blob_bytes, pruned_checked_min_blob_bytes
                 FROM agent_session_archives WHERE namespace_id=?1 AND owner=?2 AND session=?3",
            )?
            .query_row(params![self.ns_id, &self.owner_json, &self.session], |r| {
                Ok(ArchiveVersion {
                    tail_sequence: r.get(0)?,
                    tail_prefix_digest: r.get(1)?,
                    pruned_trace_facts: r.get(2)?,
                    pruned_blob_bytes: r.get(3)?,
                    pruned_checked_min_blob_bytes: r.get(4)?,
                })
            })
            .optional()?;
        let Some(cur) = cur else {
            return Ok(Prepared {
                value: ThawCommit::NotArchived,
                notification: Default::default(),
                changed: false,
            });
        };
        if cur != self.expected {
            return Ok(Prepared {
                value: ThawCommit::VersionChanged,
                notification: Default::default(),
                changed: false,
            });
        }
        restore_decoded_in_tx(c, self.ns_id, &self.decoded)?;
        Ok(Prepared {
            value: ThawCommit::Thawed,
            notification: Default::default(),
            changed: true,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

/// Fast O(1) reader-lane check; decompresses off-lock and thaws atomically only when cold.
pub async fn ensure_thawed(
    data: &DataWriter,
    owner: &RunOwner,
    session: &str,
) -> Result<bool, StoreError> {
    let owner_json = serde_json::to_string(owner)?;
    for _ in 0..4 {
        let Some((ns_id, expected, payload)) = data
            .query(ReadArchivePayload {
                owner_json: owner_json.clone(),
                session: session.to_owned(),
            })
            .await?
        else {
            return Ok(false);
        };
        let decoded = tokio::task::spawn_blocking(move || decode_archive(&payload))
            .await
            .map_err(|e| invalid(format!("cold archive decode task failed: {e}")))??;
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
            ThawCommit::Thawed => return Ok(true),
            ThawCommit::NotArchived => return Ok(false),
            ThawCommit::VersionChanged => continue,
        }
    }
    Err(invalid(
        "cold session archive version changed concurrently during thaw",
    ))
}

fn replace_content_ref_in_value(
    value: &mut Value,
    old_digest: &str,
    old_bytes: i64,
    new_digest: &str,
    new_bytes: i64,
) -> bool {
    match value {
        Value::Object(map) => {
            if map.get("digest").and_then(Value::as_str) == Some(old_digest)
                && map.get("bytes").and_then(Value::as_i64) == Some(old_bytes)
            {
                map.insert("digest".into(), Value::String(new_digest.to_owned()));
                map.insert("bytes".into(), Value::from(new_bytes));
                return true;
            }
            let mut changed = false;
            for child in map.values_mut() {
                changed |= replace_content_ref_in_value(
                    child, old_digest, old_bytes, new_digest, new_bytes,
                );
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for child in items {
                changed |= replace_content_ref_in_value(
                    child, old_digest, old_bytes, new_digest, new_bytes,
                );
            }
            changed
        }
        _ => false,
    }
}

fn prune_large_strings_in_value(value: &mut Value, min_bytes: u64) -> bool {
    const PRESERVE_KEYS: &[&str] = &[
        "digest",
        "sha256",
        "data",
        "base64",
        "url",
        "uri",
        "image_url",
        "path",
        "cursor",
        "next",
    ];
    match value {
        Value::String(s) => {
            if (s.len() as u64) >= min_bytes {
                let orig_len = s.len();
                *s = format!("[pruned stale tool output: {orig_len} bytes]");
                true
            } else {
                false
            }
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= prune_large_strings_in_value(item, min_bytes);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for (k, v) in map.iter_mut() {
                if PRESERVE_KEYS.contains(&k.as_str()) {
                    continue;
                }
                changed |= prune_large_strings_in_value(v, min_bytes);
            }
            changed
        }
        _ => false,
    }
}

/// Preserve the canonical ToolReturn JSON envelope (schemaVersion, artifacts, body structure)
/// and prune only oversized leaf string fields inside `body`.
fn prune_tool_return_json(bytes: &[u8], min_blob_bytes: u64) -> Option<Vec<u8>> {
    let mut doc: Value = serde_json::from_slice(bytes).ok()?;
    let obj = doc.as_object_mut()?;
    let version = obj.get("schemaVersion")?.as_u64()?;
    if version != u64::from(maka_agent_facts::durable::SCHEMA_VERSION) {
        return None;
    }
    // Never rewrite a ToolReturn that carries published artifacts; durable artifact
    // provenance verifies source_digest against the original ToolReturn blob.
    if obj
        .get("artifacts")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return None;
    }
    let body = obj.get_mut("body")?;
    if !prune_large_strings_in_value(body, min_blob_bytes) {
        return None;
    }
    let new_bytes = serde_json::to_vec(&doc).ok()?;
    if new_bytes.len() < bytes.len() {
        Some(new_bytes)
    } else {
        None
    }
}

struct PrunedArchiveResult {
    archive: DecodedArchive,
    pruned_trace_facts: u64,
    pruned_blob_bytes: u64,
    tail_sequence: i64,
    tail_prefix_digest: [u8; 32],
    tail_prefix_digest_str: String,
    surviving_history: Vec<(i64, String)>,
    run_revisions: Vec<(String, i64)>,
}

/// Tier 2: strips intermediate execution trace facts & oversized tool-output blobs from a
/// decoded cold archive, renumbers surviving run revisions contiguously (1..=K), and re-chains
/// `prefix_digest` deterministically so thawing remains 100% invariant-valid.
fn prune_decoded_archive(
    mut archive: DecodedArchive,
    min_blob_bytes: u64,
) -> Result<Option<PrunedArchiveResult>, StoreError> {
    let original_fact_count = archive.meta.facts.len();
    if original_fact_count == 0 {
        return Ok(None);
    }

    // Protect any fact referenced by durable artifact bindings, continuations, snapshots, or steering.
    let mut protected_fact_ids: HashSet<String> = HashSet::new();
    let mut protected_source_digests: HashSet<String> = HashSet::new();
    for b in &archive.meta.artifact_run_bindings {
        protected_fact_ids.insert(b.fact.clone());
        protected_source_digests.insert(b.source_digest.clone());
    }
    for cs in &archive.meta.continuation_successors {
        protected_fact_ids.insert(cs.admission.clone());
    }
    for sa in &archive.meta.snapshot_adoptions {
        protected_fact_ids.insert(sa.fact.clone());
    }
    for es in &archive.meta.external_steering {
        protected_fact_ids.insert(es.prepared_fact.clone());
        if let Some(adm) = &es.admitted_fact {
            protected_fact_ids.insert(adm.clone());
        }
    }

    let mut kept_history = Vec::with_capacity(archive.meta.history.len());
    let mut kept_sequences = HashSet::new();
    let mut tool_output_sequences = HashSet::new();
    let mut tool_accepted_sequences = HashSet::new();
    let mut pruned_trace_facts = 0u64;

    for h in archive.meta.history {
        let is_prunable = PRUNABLE_TRACE_KINDS.contains(&h.kind.as_str())
            && !protected_fact_ids.contains(&h.fact_id)
            && h.opening_message == 0;
        if is_prunable {
            pruned_trace_facts += 1;
            continue;
        }
        if TOOL_OUTPUT_KINDS.contains(&h.kind.as_str()) {
            tool_output_sequences.insert(h.sequence);
        } else if h.kind == "tool_result_accepted" {
            tool_accepted_sequences.insert(h.sequence);
        }
        kept_sequences.insert(h.sequence);
        kept_history.push(h);
    }

    // Collect oversized ToolReturn JSON blobs referenced by surviving tool-output facts
    // and shorten only oversized leaf string values inside ToolReturn.body while preserving
    // schemaVersion, artifacts, and JSON structure.
    let mut fact_body_blobs: HashSet<u32> = HashSet::new();
    for f in &archive.meta.facts {
        if kept_sequences.contains(&f.sequence) {
            fact_body_blobs.insert(f.body_blob);
        }
    }
    let mut tool_blob_replacements: HashMap<u32, (String, i64, Vec<u8>, String)> = HashMap::new();
    let mut pruned_blob_bytes = 0u64;

    for r in &archive.meta.history_content_refs {
        if !tool_output_sequences.contains(&r.first_sequence) {
            continue;
        }
        if fact_body_blobs.contains(&r.blob) || tool_blob_replacements.contains_key(&r.blob) {
            continue;
        }
        let Some(blob) = archive.blobs.get(r.blob as usize) else {
            continue;
        };
        if protected_source_digests.contains(&blob.sha256) {
            continue;
        }
        let orig_len = blob.bytes.len() as u64;
        if orig_len < min_blob_bytes {
            continue;
        }
        let Some(new_bytes) = prune_tool_return_json(&blob.bytes, min_blob_bytes) else {
            continue;
        };
        let new_digest = content_digest(&new_bytes);
        pruned_blob_bytes =
            pruned_blob_bytes.saturating_add(orig_len.saturating_sub(new_bytes.len() as u64));
        tool_blob_replacements.insert(
            r.blob,
            (blob.sha256.clone(), orig_len as i64, new_bytes, new_digest),
        );
    }

    if pruned_trace_facts == 0 && tool_blob_replacements.is_empty() {
        return Ok(None);
    }

    // Two-hop propagation: rewrite any non-fact JSON envelope blobs (e.g. ToolResultAccepted
    // envelopes) that reference a pruned ToolReturn digest, collecting their updated digests
    // so surviving facts referencing either layer stay consistent.
    let mut all_ref_rewrites: Vec<(String, i64, String, i64)> = tool_blob_replacements
        .values()
        .map(|(old_d, old_b, new_bytes, new_d)| {
            (old_d.clone(), *old_b, new_d.clone(), new_bytes.len() as i64)
        })
        .collect();

    if !tool_blob_replacements.is_empty() {
        let mut envelope_rewrites: Vec<(usize, String, Vec<u8>, String, i64)> = Vec::new();
        for (idx, blob) in archive.blobs.iter().enumerate() {
            let local_id = idx as u32;
            if fact_body_blobs.contains(&local_id) || tool_blob_replacements.contains_key(&local_id)
            {
                continue;
            }
            if !blob.bytes.starts_with(b"{") {
                continue;
            }
            let Ok(mut doc) = serde_json::from_slice::<Value>(&blob.bytes) else {
                continue;
            };
            let mut mutated = false;
            for (old_digest, old_bytes, new_digest, new_bytes) in &all_ref_rewrites {
                mutated |= replace_content_ref_in_value(
                    &mut doc, old_digest, *old_bytes, new_digest, *new_bytes,
                );
            }
            if mutated {
                let new_env = serde_json::to_vec(&doc)?;
                let new_sha = content_digest(&new_env);
                envelope_rewrites.push((
                    idx,
                    new_sha,
                    new_env,
                    blob.sha256.clone(),
                    blob.bytes.len() as i64,
                ));
            }
        }
        for (idx, new_sha, new_env, old_sha, old_len) in envelope_rewrites {
            let new_len = new_env.len() as i64;
            archive.blobs[idx].sha256 = new_sha.clone();
            archive.blobs[idx].bytes = new_env;
            all_ref_rewrites.push((old_sha, old_len, new_sha, new_len));
        }
    }

    // Filter surviving facts and renumber revisions contiguously (1..=K) per run.
    let mut kept_facts = Vec::with_capacity(kept_sequences.len());
    let mut rev_map: HashMap<(String, i64), i64> = HashMap::new();
    let mut next_rev_by_run: BTreeMap<String, i64> = BTreeMap::new();

    for mut f in archive.meta.facts {
        if !kept_sequences.contains(&f.sequence) {
            if let Some(blob) = archive.blobs.get(f.body_blob as usize) {
                pruned_blob_bytes = pruned_blob_bytes.saturating_add(blob.bytes.len() as u64);
            }
            continue;
        }
        let entry = next_rev_by_run.entry(f.run.clone()).or_insert(0);
        *entry += 1;
        let new_rev = *entry;
        let old_rev = f.revision;
        rev_map.insert((f.run.clone(), old_rev), new_rev);

        let needs_body_rewrite = new_rev != old_rev
            || (!all_ref_rewrites.is_empty()
                && (tool_output_sequences.contains(&f.sequence)
                    || tool_accepted_sequences.contains(&f.sequence)));
        if needs_body_rewrite {
            let blob = archive
                .blobs
                .get(f.body_blob as usize)
                .ok_or_else(|| invalid("missing fact body blob during trace prune"))?;
            let mut doc: Value = serde_json::from_slice(&blob.bytes)?;
            let mut mutated = false;
            if new_rev != old_rev
                && let Some(obj) = doc.as_object_mut()
            {
                obj.insert("revision".into(), Value::from(new_rev));
                mutated = true;
            }
            if !all_ref_rewrites.is_empty() {
                for (old_digest, old_bytes, new_digest, new_bytes) in &all_ref_rewrites {
                    mutated |= replace_content_ref_in_value(
                        &mut doc, old_digest, *old_bytes, new_digest, *new_bytes,
                    );
                }
            }
            if mutated {
                let new_body = serde_json::to_vec(&doc)?;
                let new_sha = content_digest(&new_body);
                let new_local = u32::try_from(archive.blobs.len())
                    .map_err(|_| invalid("blob table overflow"))?;
                archive.blobs.push(ArchiveBlob {
                    sha256: new_sha,
                    bytes: new_body,
                });
                f.body_blob = new_local;
            }
        }
        f.revision = new_rev;
        kept_facts.push(f);
    }

    // Apply pruned ToolReturn JSON bytes for replaced oversized tool-output blobs.
    for (&local_id, (_, _, new_bytes, new_digest)) in &tool_blob_replacements {
        if let Some(slot) = archive.blobs.get_mut(local_id as usize) {
            slot.sha256 = new_digest.clone();
            slot.bytes = new_bytes.clone();
        }
    }

    // Recompute deterministic prefix_digest chain over surviving history rows.
    let owner_val: RunOwner = serde_json::from_str(&archive.meta.owner)?;
    let fact_sha_by_seq: HashMap<i64, String> = kept_facts
        .iter()
        .map(|f| {
            let sha = archive.blobs[f.body_blob as usize].sha256.clone();
            (f.sequence, sha)
        })
        .collect();
    let mut prefix = prefix_seed(&owner_val, &archive.meta.session)?;
    for h in &mut kept_history {
        let sha = fact_sha_by_seq
            .get(&h.sequence)
            .ok_or_else(|| invalid("surviving history row missing fact body"))?;
        prefix = prefix_chain(&prefix, u64::try_from(h.sequence).unwrap_or(0), sha)?;
        h.prefix_digest = prefix.clone();
    }

    let Some(last_hist) = kept_history.last() else {
        return Ok(None);
    };
    let tail_sequence = last_hist.sequence;
    let tail_prefix_digest_str = last_hist.prefix_digest.clone();
    let tail_prefix_digest = encode_prefix_digest(&tail_prefix_digest_str)?;

    // Drop stale execution working caches and prune references to deleted trace facts.
    let kept_fact_ids: HashSet<String> = kept_facts.iter().map(|f| f.id.clone()).collect();
    archive.meta.facts = kept_facts;
    archive.meta.history = kept_history;
    archive
        .meta
        .history_content_refs
        .retain(|r| kept_sequences.contains(&r.first_sequence));

    archive
        .meta
        .model_items
        .retain(|m| kept_fact_ids.contains(&m.fact_id));
    archive.meta.answer_parts.retain_mut(|p| {
        if let Some(&new_rev) = rev_map.get(&(p.run.clone(), p.revision)) {
            p.revision = new_rev;
            true
        } else {
            false
        }
    });
    archive.meta.external_publications.retain_mut(|p| {
        if let Some(&new_rev) = rev_map.get(&(p.run.clone(), p.revision)) {
            p.revision = new_rev;
            true
        } else {
            false
        }
    });
    archive.meta.external_publication_items.retain_mut(|p| {
        if let Some(&new_rev) = rev_map.get(&(p.run.clone(), p.revision)) {
            p.revision = new_rev;
            true
        } else {
            false
        }
    });
    archive.meta.artifact_run_bindings.retain_mut(|b| {
        if let Some(&new_rev) = rev_map.get(&(b.run.clone(), b.revision)) {
            b.revision = new_rev;
            true
        } else {
            false
        }
    });
    archive.meta.external_effects.retain_mut(|e| {
        if let Some(&new_rev) = rev_map.get(&(e.run.clone(), e.revision)) {
            e.revision = new_rev;
            true
        } else {
            false
        }
    });
    archive.meta.diagnostic_coverage.retain_mut(|cov| {
        let latest_covered = archive
            .meta
            .facts
            .iter()
            .filter(|f| f.run == cov.run && f.sequence <= cov.sequence)
            .max_by_key(|f| f.sequence);
        if let Some(f) = latest_covered {
            cov.revision = f.revision;
            cov.sequence = f.sequence;
            true
        } else {
            false
        }
    });
    if !all_ref_rewrites.is_empty() {
        for tool in &mut archive.meta.tools {
            let mut doc: Value = serde_json::from_str(&tool.body)?;
            let mut mutated = false;
            for (old_digest, old_bytes, new_digest, new_bytes) in &all_ref_rewrites {
                mutated |= replace_content_ref_in_value(
                    &mut doc, old_digest, *old_bytes, new_digest, *new_bytes,
                );
            }
            if mutated {
                tool.body = serde_json::to_string(&doc)?;
            }
        }
    }

    // Rebuild content_pins strictly from surviving references and compact the blob table so
    // pruned trace blobs are completely dropped from the archive.
    let mut live_blobs: BTreeSet<u32> = BTreeSet::new();
    for f in &archive.meta.facts {
        live_blobs.insert(f.body_blob);
    }
    for r in &archive.meta.history_content_refs {
        live_blobs.insert(r.blob);
    }
    for rs in &archive.meta.request_specs {
        live_blobs.insert(rs.blob);
    }
    for ap in &archive.meta.answer_parts {
        live_blobs.insert(ap.blob);
    }
    for es in &archive.meta.external_steering {
        live_blobs.insert(es.descriptor_blob);
    }
    archive
        .meta
        .content_pins
        .retain(|p| live_blobs.contains(&p.blob));

    // Count bytes of blobs exclusively dropped because their owning trace facts were removed.
    for (idx, blob) in archive.blobs.iter().enumerate() {
        let local = idx as u32;
        if !live_blobs.contains(&local) {
            pruned_blob_bytes = pruned_blob_bytes.saturating_add(blob.bytes.len() as u64);
        }
    }

    let mut old_to_new: HashMap<u32, u32> = HashMap::with_capacity(live_blobs.len());
    let mut new_blobs = Vec::with_capacity(live_blobs.len());
    let old_blobs = std::mem::take(&mut archive.blobs);
    for (idx, blob) in old_blobs.into_iter().enumerate() {
        let old_id = idx as u32;
        if live_blobs.contains(&old_id) {
            let new_id = new_blobs.len() as u32;
            old_to_new.insert(old_id, new_id);
            new_blobs.push(blob);
        }
    }
    archive.blobs = new_blobs;

    for f in &mut archive.meta.facts {
        f.body_blob = old_to_new[&f.body_blob];
    }
    for r in &mut archive.meta.history_content_refs {
        r.blob = old_to_new[&r.blob];
    }
    for p in &mut archive.meta.content_pins {
        p.blob = old_to_new[&p.blob];
    }
    for rs in &mut archive.meta.request_specs {
        rs.blob = old_to_new[&rs.blob];
    }
    for ap in &mut archive.meta.answer_parts {
        ap.blob = old_to_new[&ap.blob];
    }
    for es in &mut archive.meta.external_steering {
        es.descriptor_blob = old_to_new[&es.descriptor_blob];
    }

    let surviving_history: Vec<(i64, String)> = archive
        .meta
        .history
        .iter()
        .map(|h| (h.sequence, h.prefix_digest.clone()))
        .collect();
    let run_revisions: Vec<(String, i64)> = next_rev_by_run.into_iter().collect();

    Ok(Some(PrunedArchiveResult {
        archive,
        pruned_trace_facts,
        pruned_blob_bytes,
        tail_sequence,
        tail_prefix_digest,
        tail_prefix_digest_str,
        surviving_history,
        run_revisions,
    }))
}

pub fn prune_archive_traces_sync(
    c: &Connection,
    owner_json: &str,
    session: &str,
    min_blob_bytes: u64,
) -> Result<PruneOutcome, StoreError> {
    let row: Option<(i64, ArchiveVersion, i64, Vec<u8>)> = c
        .prepare_cached(
            "SELECT namespace_id, tail_sequence, tail_prefix_digest, pruned_trace_facts,
                    pruned_blob_bytes, pruned_checked_min_blob_bytes, compressed_bytes, payload
             FROM agent_session_archives WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![owner_json, session], |r| {
            Ok((
                r.get(0)?,
                ArchiveVersion {
                    tail_sequence: r.get(1)?,
                    tail_prefix_digest: r.get(2)?,
                    pruned_trace_facts: r.get(3)?,
                    pruned_blob_bytes: r.get(4)?,
                    pruned_checked_min_blob_bytes: r.get(5)?,
                },
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .optional()?;
    let Some((ns_id, expected, before_compressed, payload)) = row else {
        return Ok(PruneOutcome::NotArchived);
    };
    let min_blob_i64 = i64::try_from(min_blob_bytes).unwrap_or(i64::MAX);
    if expected
        .pruned_checked_min_blob_bytes
        .is_some_and(|checked| checked <= min_blob_i64)
    {
        return Ok(PruneOutcome::AlreadyPruned);
    }
    let decoded = decode_archive(&payload)?;
    let Some(pruned) = prune_decoded_archive(decoded, min_blob_bytes)? else {
        mark_prune_checked_in_tx(c, ns_id, &expected, min_blob_i64)?;
        return Ok(PruneOutcome::NoOp);
    };
    let Some(encoded) = encode_archive(&pruned.archive)? else {
        mark_prune_checked_in_tx(c, ns_id, &expected, min_blob_i64)?;
        return Ok(PruneOutcome::NoOp);
    };
    commit_prune_in_tx(
        c,
        ns_id,
        owner_json,
        session,
        &expected,
        min_blob_i64,
        before_compressed,
        &pruned,
        &encoded,
    )
}

fn mark_prune_checked_in_tx(
    c: &Connection,
    ns_id: i64,
    expected: &ArchiveVersion,
    min_blob_i64: i64,
) -> Result<bool, StoreError> {
    let changed = c
        .prepare_cached(
            "UPDATE agent_session_archives
             SET pruned_checked_min_blob_bytes = MIN(
                 COALESCE(pruned_checked_min_blob_bytes, ?2),
                 ?2
             )
             WHERE namespace_id = ?1
               AND tail_sequence = ?3
               AND tail_prefix_digest = ?4
               AND pruned_trace_facts = ?5
               AND pruned_blob_bytes = ?6",
        )?
        .execute(params![
            ns_id,
            min_blob_i64,
            expected.tail_sequence,
            expected.tail_prefix_digest.as_slice(),
            expected.pruned_trace_facts,
            expected.pruned_blob_bytes,
        ])?;
    if changed > 0 {
        let _ = crate::recall::blocks::slim_namespace_for_stale_archive(c, ns_id)?;
    }
    Ok(changed > 0)
}

#[allow(clippy::too_many_arguments)]
fn commit_prune_in_tx(
    c: &Connection,
    ns_id: i64,
    owner_json: &str,
    session: &str,
    expected: &ArchiveVersion,
    min_blob_i64: i64,
    before_compressed: i64,
    pruned: &PrunedArchiveResult,
    encoded: &EncodedArchive,
) -> Result<PruneOutcome, StoreError> {
    let cur: Option<ArchiveVersion> = c
        .prepare_cached(
            "SELECT tail_sequence, tail_prefix_digest, pruned_trace_facts,
                    pruned_blob_bytes, pruned_checked_min_blob_bytes
             FROM agent_session_archives WHERE namespace_id=?1",
        )?
        .query_row([ns_id], |r| {
            Ok(ArchiveVersion {
                tail_sequence: r.get(0)?,
                tail_prefix_digest: r.get(1)?,
                pruned_trace_facts: r.get(2)?,
                pruned_blob_bytes: r.get(3)?,
                pruned_checked_min_blob_bytes: r.get(4)?,
            })
        })
        .optional()?;
    let Some(cur) = cur else {
        return Ok(PruneOutcome::NotArchived);
    };
    if cur
        .pruned_checked_min_blob_bytes
        .is_some_and(|checked| checked <= min_blob_i64)
    {
        return Ok(PruneOutcome::AlreadyPruned);
    }
    if cur != *expected {
        return Ok(PruneOutcome::NoOp);
    }

    let kept_facts = i64::try_from(pruned.archive.meta.facts.len()).unwrap_or(i64::MAX);
    c.prepare_cached(
        "UPDATE agent_session_archives
         SET fact_count=?2,
             pruned_trace_facts=pruned_trace_facts + ?3,
             pruned_blob_bytes=pruned_blob_bytes + ?4,
             pruned_checked_min_blob_bytes=MIN(COALESCE(pruned_checked_min_blob_bytes, ?5), ?5),
             uncompressed_bytes=?6,
             compressed_bytes=?7,
             tail_sequence=?8,
             tail_prefix_digest=?9,
             payload=?10
         WHERE namespace_id=?1",
    )?
    .execute(params![
        ns_id,
        kept_facts,
        i64::try_from(pruned.pruned_trace_facts).unwrap_or(i64::MAX),
        i64::try_from(pruned.pruned_blob_bytes).unwrap_or(i64::MAX),
        min_blob_i64,
        encoded.uncompressed_bytes,
        encoded.compressed_bytes,
        pruned.tail_sequence,
        &pruned.tail_prefix_digest[..],
        &encoded.payload[..],
    ])?;

    for (run, rev) in &pruned.run_revisions {
        c.prepare_cached("UPDATE agent_runs SET revision=?2 WHERE run=?1")?
            .execute(params![run, rev])?;
    }

    // Rebase agent_recall_heads without fast-forwarding past unindexed history:
    // if Recall was caught up to the pre-prune tail, move it to the pruned tail;
    // otherwise clamp to the latest surviving sequence <= its previous position.
    let existing_head: Option<i64> = c
        .prepare_cached("SELECT sequence FROM agent_recall_heads WHERE owner=?1 AND session=?2")?
        .query_row(params![owner_json, session], |r| r.get(0))
        .optional()?;
    if let Some(head_seq) = existing_head {
        let rebased = if head_seq >= expected.tail_sequence {
            Some((pruned.tail_sequence, pruned.tail_prefix_digest_str.as_str()))
        } else {
            pruned
                .surviving_history
                .iter()
                .rev()
                .find(|(seq, _)| *seq <= head_seq)
                .map(|(seq, digest)| (*seq, digest.as_str()))
        };
        if let Some((new_seq, new_digest)) = rebased {
            c.prepare_cached(
                "UPDATE agent_recall_heads
                 SET sequence=?3, digest=?4
                 WHERE owner=?1 AND session=?2",
            )?
            .execute(params![owner_json, session, new_seq, new_digest])?;
        }
    }

    let _ = crate::recall::blocks::slim_namespace_for_stale_archive(c, ns_id)?;

    Ok(PruneOutcome::Pruned {
        pruned_trace_facts: pruned.pruned_trace_facts,
        pruned_blob_bytes: pruned.pruned_blob_bytes,
        before_compressed_bytes: u64::try_from(before_compressed).unwrap_or(0),
        after_compressed_bytes: u64::try_from(encoded.compressed_bytes).unwrap_or(0),
    })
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
    last_activity_ms: i64,
    tail_prefix_digest: [u8; 32],
    encoded: EncodedArchive,
    now_ms: u64,
}

impl Statement for CommitFreeze {
    type Value = FreezeOutcome;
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
            self.last_activity_ms,
            &self.tail_prefix_digest,
            &self.encoded,
            self.now_ms,
        )?;
        let changed = matches!(outcome, FreezeOutcome::Frozen { .. });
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

/// Async off-lock freeze: reads snapshot on reader pool, compresses zstd-9 on blocking lane,
/// then commits atomically with an optimistic concurrency guard on the writer lane.
pub async fn freeze_session(
    data: &DataWriter,
    owner_json: String,
    session: String,
    now_ms: u64,
) -> Result<FreezeOutcome, StoreError> {
    let Some(snap) = data
        .query(ReadFreezeSnapshot {
            owner_json: owner_json.clone(),
            session: session.clone(),
        })
        .await?
    else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    let archive = snap.archive;
    let Some(encoded) = tokio::task::spawn_blocking(move || encode_archive(&archive))
        .await
        .map_err(|e| invalid(format!("cold archive compress task failed: {e}")))??
    else {
        return Ok(FreezeOutcome::SkippedIneligible);
    };
    data.write(CommitFreeze {
        ns_id: snap.ns_id,
        owner_json: snap.owner,
        session: snap.session,
        runs: snap.runs,
        tail_sequence: snap.tail_sequence,
        fact_count: snap.fact_count,
        last_activity_ms: snap.last_activity_ms,
        tail_prefix_digest: snap.tail_prefix_digest,
        encoded,
        now_ms,
    })
    .await
}

struct ReadPruneTarget {
    owner_json: String,
    session: String,
}

impl Query for ReadPruneTarget {
    type Output = Option<(i64, ArchiveVersion, i64, Vec<u8>)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        Ok(c.prepare_cached(
            "SELECT namespace_id, tail_sequence, tail_prefix_digest, pruned_trace_facts,
                    pruned_blob_bytes, pruned_checked_min_blob_bytes, compressed_bytes, payload
             FROM agent_session_archives WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![self.owner_json, self.session], |r| {
            Ok((
                r.get(0)?,
                ArchiveVersion {
                    tail_sequence: r.get(1)?,
                    tail_prefix_digest: r.get(2)?,
                    pruned_trace_facts: r.get(3)?,
                    pruned_blob_bytes: r.get(4)?,
                    pruned_checked_min_blob_bytes: r.get(5)?,
                },
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .optional()?)
    }
}

struct MarkPruneChecked {
    ns_id: i64,
    expected: ArchiveVersion,
    min_blob_i64: i64,
}

impl Statement for MarkPruneChecked {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let changed = mark_prune_checked_in_tx(c, self.ns_id, &self.expected, self.min_blob_i64)?;
        Ok(Prepared {
            value: (),
            notification: Default::default(),
            changed,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

struct CommitPrune {
    ns_id: i64,
    owner_json: String,
    session: String,
    expected: ArchiveVersion,
    min_blob_i64: i64,
    before_compressed: i64,
    pruned: PrunedArchiveResult,
    encoded: EncodedArchive,
}

impl Statement for CommitPrune {
    type Value = PruneOutcome;
    type Output = PruneOutcome;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let outcome = commit_prune_in_tx(
            c,
            self.ns_id,
            &self.owner_json,
            &self.session,
            &self.expected,
            self.min_blob_i64,
            self.before_compressed,
            &self.pruned,
            &self.encoded,
        )?;
        let changed = matches!(outcome, PruneOutcome::Pruned { .. });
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

/// Async off-lock Tier 2 trace prune for an already-frozen cold archive.
pub async fn prune_archive_traces(
    data: &DataWriter,
    owner_json: String,
    session: String,
    min_blob_bytes: u64,
) -> Result<PruneOutcome, StoreError> {
    let Some((ns_id, expected, before_compressed, payload)) = data
        .query(ReadPruneTarget {
            owner_json: owner_json.clone(),
            session: session.clone(),
        })
        .await?
    else {
        return Ok(PruneOutcome::NotArchived);
    };
    let min_blob_i64 = i64::try_from(min_blob_bytes).unwrap_or(i64::MAX);
    if expected
        .pruned_checked_min_blob_bytes
        .is_some_and(|checked| checked <= min_blob_i64)
    {
        return Ok(PruneOutcome::AlreadyPruned);
    }
    let work = tokio::task::spawn_blocking(
        move || -> Result<Option<(PrunedArchiveResult, EncodedArchive)>, StoreError> {
            let decoded = decode_archive(&payload)?;
            let Some(pruned) = prune_decoded_archive(decoded, min_blob_bytes)? else {
                return Ok(None);
            };
            let Some(encoded) = encode_archive(&pruned.archive)? else {
                return Ok(None);
            };
            Ok(Some((pruned, encoded)))
        },
    )
    .await
    .map_err(|e| invalid(format!("cold archive prune task failed: {e}")))??;
    let Some((pruned, encoded)) = work else {
        data.write(MarkPruneChecked {
            ns_id,
            expected,
            min_blob_i64,
        })
        .await?;
        return Ok(PruneOutcome::NoOp);
    };
    data.write(CommitPrune {
        ns_id,
        owner_json,
        session,
        expected,
        min_blob_i64,
        before_compressed,
        pruned,
        encoded,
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
                 FROM agent_session_history h
                 JOIN agent_facts f ON f.sequence = h.sequence
                 JOIN agent_namespaces ns ON ns.id = h.namespace_id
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
            let min_blob_i64 = i64::try_from(self.policy.prune_min_blob_bytes).unwrap_or(i64::MAX);
            let mut stmt = c.prepare_cached(
                "SELECT owner, session, compressed_bytes
                 FROM agent_session_archives
                 WHERE (pruned_checked_min_blob_bytes IS NULL OR pruned_checked_min_blob_bytes > ?2)
                   AND last_activity_ms <= ?1
                 ORDER BY last_activity_ms ASC
                 LIMIT ?3",
            )?;
            let mut rows = stmt.query(params![
                cutoff_i64,
                min_blob_i64,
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
            .saturating_add(
                candidates
                    .to_prune
                    .iter()
                    .map(|(_, _, b)| b / 2)
                    .sum::<u64>(),
            ),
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
            pruned_trace_facts,
            pruned_blob_bytes,
            ..
        } = prune_archive_traces(data, owner, session, policy.prune_min_blob_bytes).await?
        {
            report.pruned_sessions += 1;
            report.pruned_trace_facts =
                report.pruned_trace_facts.saturating_add(pruned_trace_facts);
            report.pruned_blob_bytes = report.pruned_blob_bytes.saturating_add(pruned_blob_bytes);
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
