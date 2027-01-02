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
use super::*;
use crate::cold_archive::ArchiveReader;
use crate::{
    queue::{DeliveryTarget, Event, QueueEdit},
    store::invalid,
};
use maka_agent_facts::artifact::content_digest;
use maka_agent_facts::history_snapshot::SnapshotPosition;
use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

pub(crate) const HISTORY_HEAD_SQL: &str = "SELECT sequence,prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence<=? ORDER BY sequence DESC LIMIT 1";
pub(crate) const HISTORY_ITEMS_SQL: &str = "
        SELECT h.sequence,h.admission_sequence,h.step,h.attempt,f.schema_version,maka_content_bytes(b.payload,b.encoding)
        FROM json_each(?1) ids
        CROSS JOIN agent_session_history h ON h.sequence=ids.value
        JOIN agent_facts f ON f.sequence=h.sequence
        JOIN contents b ON b.id=f.body_content_id
        WHERE h.namespace_id=?2 AND h.sequence<=?3";
pub(crate) const HISTORY_LATEST_RUN_SQL: &str = "SELECT run FROM agent_session_history INDEXED BY agent_session_history_kind WHERE namespace_id=? AND kind='run_admitted' AND kind NOT IN ('cell','external_task_observed','external_effect') AND sequence<=? AND NOT EXISTS(SELECT 1 FROM agent_runs r WHERE r.run=agent_session_history.run AND r.realtime=1) ORDER BY sequence DESC LIMIT 1";
pub(crate) const RUNS_REPLAY_COVERED_REV_SQL: &str = "SELECT MAX(f.revision) FROM agent_session_history h JOIN agent_facts f ON f.sequence=h.sequence WHERE h.namespace_id=? AND h.run=? AND h.sequence<=?";

pub(super) fn bind_u64(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| invalid("SQLite integer exceeds signed 64-bit range"))
}
pub(super) fn read_u64(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(column)?;
    u64::try_from(value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

fn encode<T: Serialize>(value: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(value)?)
}
pub(super) fn identity<T: DeserializeOwned>(value: String) -> Result<T, StoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(value))?)
}
pub(super) fn limit(value: u32) -> Result<u32, StoreError> {
    if !(1..=256).contains(&value) {
        return Err(invalid("history page size must be 1..=256"));
    }
    Ok(value)
}
fn scope_key(history: &HistoryNamespace) -> Result<String, StoreError> {
    maka_agent_facts::interaction::entity_id(&history.session).map_err(invalid)?;
    if history.owner.deployment.is_nil() {
        return Err(invalid("nil history deployment"));
    }
    encode(&history.owner)
}
pub(crate) fn seed(owner: &RunOwner, session: &str) -> Result<String, StoreError> {
    Ok(content_digest(&serde_json::to_vec(&(
        "maka.session-history.v1",
        owner,
        session,
    ))?))
}
pub(crate) fn chain(previous: &str, sequence: u64, digest: &str) -> Result<String, StoreError> {
    Ok(content_digest(&serde_json::to_vec(&(
        "maka.session-history.fact.v1",
        previous,
        sequence,
        digest,
    ))?))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn encode_prefix_digest(digest: &str) -> Result<[u8; 32], StoreError> {
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| invalid("invalid session history prefix digest"))?;
    if hex.len() != 64 {
        return Err(invalid("invalid session history prefix digest length"));
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])
            .ok_or_else(|| invalid("invalid session history prefix digest hex"))?;
        let lo = hex_nibble(bytes[i * 2 + 1])
            .ok_or_else(|| invalid("invalid session history prefix digest hex"))?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

pub fn decode_prefix_digest(value: rusqlite::types::ValueRef<'_>) -> rusqlite::Result<String> {
    match value {
        rusqlite::types::ValueRef::Blob(bytes) if bytes.len() == 32 => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut out = String::with_capacity(71);
            out.push_str("sha256:");
            for &b in bytes {
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
            Ok(out)
        }
        other => Err(rusqlite::Error::InvalidColumnType(
            0,
            "prefix_digest".into(),
            other.data_type(),
        )),
    }
}

pub(crate) fn read_prefix_digest(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<String> {
    decode_prefix_digest(row.get_ref(idx)?)
}

pub(crate) fn read_optional_prefix_digest(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<String>> {
    match row.get_ref(idx)? {
        rusqlite::types::ValueRef::Null => Ok(None),
        other => decode_prefix_digest(other).map(Some),
    }
}

fn spec(
    c: &Connection,
    history: &HistoryNamespace,
    run: RunId,
) -> Result<(RunSpec, ContentRef), StoreError> {
    let row:Option<(u32,String,Vec<u8>)>=c.query_row("SELECT s.schema_version,b.content_sha256,maka_content_bytes(b.payload,b.encoding) FROM agent_run_specs s JOIN contents b ON b.id=s.spec_content_id WHERE s.owner=? AND s.session=? AND s.run=?",params![scope_key(history)?,history.session,run.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let (version, digest, bytes) =
        row.ok_or_else(|| invalid("Run is not owned by this session namespace"))?;
    let value: RunSpec = serde_json::from_slice(&bytes)?;
    if version != SCHEMA_VERSION || value.schema_version != SCHEMA_VERSION {
        return Err(invalid("unsupported history Run schema"));
    }
    if value.owner != history.owner
        || value.session_id != history.session
        || content_digest(&bytes) != digest
    {
        return Err(invalid("history Run source corrupt"));
    }
    Ok((
        value,
        ContentRef {
            digest,
            bytes: u64::try_from(bytes.len()).map_err(|_| invalid("content length overflow"))?,
        },
    ))
}
pub(super) fn historical_backend(spec: &RunSpec) -> Result<bool, StoreError> {
    if spec.schema_version != SCHEMA_VERSION {
        return Err(invalid("unsupported history Run schema"));
    }
    Ok(matches!(spec.backend, BackendSpec::Historical {}))
}
fn admission_sequence(c: &Connection, run: RunId) -> Result<u64, StoreError> {
    c.prepare_cached("SELECT sequence FROM agent_facts WHERE run=? AND revision=1")?
        .query_row([run.to_string()], |r| read_u64(r, 0))
        .optional()?
        .ok_or_else(|| invalid("Run admission fact missing"))
}
pub(super) fn decode_record(version: u32, bytes: &[u8]) -> Result<RecordedFact, StoreError> {
    let fact: RecordedFact = serde_json::from_slice(bytes)?;
    if version != SCHEMA_VERSION || fact.schema_version != SCHEMA_VERSION {
        return Err(invalid("unsupported history fact schema"));
    }
    Ok(fact)
}
pub(super) fn run_source(
    c: &Connection,
    history: &HistoryNamespace,
    run: RunId,
) -> Result<RunSource, StoreError> {
    let (spec, spec_ref) = spec(c, history, run)?;
    let (sequence, version, bytes, digest, id): (u64, u32, Vec<u8>, String, String) = if let Some(
        reader,
    ) =
        ArchiveReader::for_run(c, run)?
    {
        let e = reader.admission(run)?;
        let (bytes, digest) = reader.body(&e)?;
        (e.sequence(), e.version()?, bytes, digest, e.1.id)
    } else {
        c.prepare_cached("SELECT f.sequence,f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256,f.id FROM agent_facts f JOIN contents b ON b.id=f.body_content_id WHERE f.run=? AND f.revision=1")?.query_row([run.to_string()],|r|Ok((read_u64(r,0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?
    };
    check_bytes(&bytes, &digest)?;
    let admission = decode_record(version, &bytes)?;
    if admission.run != run
        || admission.revision != 1
        || admission.id.to_string() != id
        || !matches!(&admission.fact,Fact::RunAdmitted{spec} if spec==&spec_ref)
    {
        return Err(invalid("Run admission source differs from canonical spec"));
    }
    Ok(RunSource {
        run,
        admission_sequence: sequence,
        spec,
        spec_ref,
        admission,
    })
}
pub(super) fn content(
    c: &Connection,
    history: &HistoryNamespace,
    run: RunId,
    reference: &ContentRef,
) -> Result<Vec<u8>, StoreError> {
    spec(c, history, run)?;
    if let Some(reader) = ArchiveReader::for_run(c, run)? {
        return reader.content(run, reference, None, 0, reference.bytes);
    }
    crate::sql::owned_content(c, run, reference)
}
pub(super) fn run_fact_through(
    c: &Connection,
    run: &str,
    bound: u64,
) -> Result<Option<(u64, u64)>, StoreError> {
    let mut seek = c.prepare_cached(
        "SELECT sequence,revision FROM agent_facts WHERE run=? ORDER BY revision DESC LIMIT 1",
    )?;
    let Some((sequence, revision)) = seek
        .query_row([run], |row| Ok((read_u64(row, 0)?, read_u64(row, 1)?)))
        .optional()?
    else {
        if let Ok(run_id) = identity::<RunId>(run.to_owned())
            && let Some(reader) = ArchiveReader::for_run(c, run_id)?
        {
            return reader.run_fact_through(run, bound);
        }
        return Ok(None);
    };
    if sequence <= bound {
        return Ok(Some((sequence, revision)));
    }
    // Revisions are contiguous and their canonical sequences increase.
    // Old cuts must not scan an arbitrarily long future tail of this Run.
    let mut point =
        c.prepare_cached("SELECT sequence FROM agent_facts WHERE run=? AND revision=?")?;
    let (mut low, mut high, mut selected) = (1, revision, None);
    while low <= high {
        let middle = low + (high - low) / 2;
        let sequence = point.query_row(params![run, bind_u64(middle)?], |row| read_u64(row, 0))?;
        if sequence <= bound {
            selected = Some((sequence, middle));
            low = middle + 1;
        } else {
            high = middle - 1;
        }
    }
    Ok(selected)
}
pub(crate) fn check_bytes(bytes: &[u8], digest: &str) -> Result<(), StoreError> {
    if content_digest(bytes) != digest {
        return Err(invalid("canonical history bytes corrupt"));
    }
    Ok(())
}
pub(crate) fn capture(
    c: &Connection,
    history: &HistoryNamespace,
    before: Option<RunId>,
) -> Result<HistoryCut, StoreError> {
    let owner = scope_key(history)?;
    if let Some(ns) = crate::namespace::find_id(c, &owner, &history.session)?
        && let Some(reader) = ArchiveReader::open(c, ns.as_i64())?
    {
        let (through_sequence, digest) = if let Some(run) = before {
            spec(c, history, run)?;
            let bound = reader.admission(run)?.sequence() - 1;
            match reader.range(0, bound, true, 1, |_| true)?.pop() {
                Some(e) => (e.sequence(), e.0.prefix_digest),
                None => (0, seed(&history.owner, &history.session)?),
            }
        } else {
            reader.tail()
        };
        return Ok(HistoryCut {
            owner: history.owner.clone(),
            session: history.session.clone(),
            through_sequence,
            digest,
        });
    }
    let bound = if let Some(run) = before {
        spec(c, history, run)?;
        admission_sequence(c, run)?
            .checked_sub(1)
            .ok_or_else(|| invalid("invalid admission sequence"))?
    } else {
        i64::MAX as u64
    };
    let row: Option<(u64, String)> = match crate::namespace::find_id(c, &owner, &history.session)? {
        Some(ns_id) => c
            .prepare_cached(HISTORY_HEAD_SQL)?
            .query_row(params![ns_id, bind_u64(bound)?], |r| {
                Ok((read_u64(r, 0)?, read_prefix_digest(r, 1)?))
            })
            .optional()?,
        None => None,
    };
    let (through_sequence, digest) = match row {
        Some(row) => row,
        None => (0, seed(&history.owner, &history.session)?),
    };
    Ok(HistoryCut {
        owner: history.owner.clone(),
        session: history.session.clone(),
        through_sequence,
        digest,
    })
}
fn resolve_cut(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
) -> Result<(String, Option<crate::namespace::NamespaceId>), StoreError> {
    let owner = scope_key(history)?;
    if cut.owner != history.owner
        || cut.session != history.session
        || cut.through_sequence > i64::MAX as u64
    {
        return Err(invalid("foreign or invalid history cut"));
    }
    let ns_id = crate::namespace::find_id(c, &owner, &history.session)?;
    Ok((owner, ns_id))
}
fn check_cut(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
) -> Result<(String, Option<crate::namespace::NamespaceId>), StoreError> {
    let (owner, ns_id) = resolve_cut(c, history, cut)?;
    let expected = if cut.through_sequence == 0 {
        seed(&history.owner, &history.session)?
    } else {
        let Some(ns_id) = ns_id else {
            return Err(invalid(
                "history cut is not retained; explicit rebuild required",
            ));
        };
        if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
            reader
                .at(cut.through_sequence)?
                .ok_or_else(|| invalid("history cut is not retained"))?
                .0
                .prefix_digest
        } else {
            c.prepare_cached("SELECT prefix_digest FROM agent_session_history WHERE namespace_id=?1 AND sequence=?2")?
            .query_row(params![ns_id,bind_u64(cut.through_sequence)?], |r|read_prefix_digest(r,0))
            .optional()?.ok_or_else(||invalid("history cut is not retained; explicit rebuild required"))?
        }
    };
    if cut.digest != expected {
        return Err(StoreError::EventConflict);
    }
    Ok((owner, ns_id))
}
struct HistoryRow {
    sequence: u64,
    admission_sequence: u64,
    step: Option<String>,
    attempt: Option<String>,
    version: u32,
    bytes: Vec<u8>,
    digest: String,
    expected: String,
    run: String,
    fact: String,
    kind: String,
    locator: Option<String>,
    owner: String,
    session: String,
    actual_owner: String,
    actual_session: String,
}

#[derive(Default)]
struct PageValidationCache {
    admissions: std::collections::HashMap<RunId, u64>,
    attempt_steps: std::collections::HashMap<(RunId, ModelAttemptId), StepId>,
    cell_owners: std::collections::HashMap<
        (RunId, maka_agent_facts::cells::CellId),
        maka_agent_facts::cells::CellOwner,
    >,
}

impl PageValidationCache {
    fn admission(&mut self, c: &Connection, run: RunId) -> Result<u64, StoreError> {
        if let Some(&seq) = self.admissions.get(&run) {
            return Ok(seq);
        }
        let seq = admission_sequence(c, run)?;
        self.admissions.insert(run, seq);
        Ok(seq)
    }

    fn attempt_scope(
        &mut self,
        c: &Connection,
        run: RunId,
        attempt: ModelAttemptId,
    ) -> Result<HistoryScope, StoreError> {
        if let Some(&step) = self.attempt_steps.get(&(run, attempt)) {
            return Ok(HistoryScope {
                step: Some(step),
                attempt: Some(attempt),
            });
        }
        let scope = attempt_scope(c, run, attempt)?;
        if let Some(step) = scope.step {
            self.attempt_steps.insert((run, attempt), step);
        }
        Ok(scope)
    }
}

fn history_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryRow> {
    Ok(HistoryRow {
        sequence: read_u64(r, 0)?,
        admission_sequence: read_u64(r, 1)?,
        step: r.get(2)?,
        attempt: r.get(3)?,
        version: r.get(4)?,
        bytes: r.get(5)?,
        digest: r.get(6)?,
        expected: read_prefix_digest(r, 7)?,
        run: r.get(8)?,
        fact: r.get(9)?,
        kind: r.get(10)?,
        locator: r.get(11)?,
        owner: r.get(12)?,
        session: r.get(13)?,
        actual_owner: r.get(14)?,
        actual_session: r.get(15)?,
    })
}

fn decode_history_item(
    c: &Connection,
    prior: &str,
    row: HistoryRow,
    predecoded: Option<RecordedFact>,
    cache: &mut PageValidationCache,
) -> Result<(HistoryItem, String), StoreError> {
    let HistoryRow {
        sequence,
        admission_sequence,
        step,
        attempt,
        version,
        bytes,
        digest,
        expected,
        run,
        fact,
        kind,
        locator,
        owner,
        session,
        actual_owner,
        actual_session,
    } = row;
    check_bytes(&bytes, &digest)?;
    let prefix = chain(prior, sequence, &digest)?;
    if prefix != expected {
        return Err(invalid(
            "history projection has a missing or reordered fact; explicit rebuild required",
        ));
    }
    let scope = HistoryScope {
        step: step.map(identity).transpose()?,
        attempt: attempt.map(identity).transpose()?,
    };
    let recorded = match predecoded {
        Some(recorded) => recorded,
        None => decode_record(version, &bytes)?,
    };
    let run_id: RunId = identity(run)?;
    let fact_id: FactId = identity(fact)?;
    if recorded.run != run_id || recorded.id != fact_id || recorded.schema_version != SCHEMA_VERSION
    {
        return Err(invalid(
            "canonical history header identity differs from its original fact",
        ));
    }
    if cache.admission(c, run_id)? != admission_sequence
        || fact_scope_cached(c, &recorded, cache)? != scope
    {
        return Err(invalid(
            "canonical history header scope differs from its original fact",
        ));
    }
    if owner != actual_owner
        || session != actual_session
        || kind != recorded.fact.kind()
        || locator
            != maka_agent_facts::tool_call::fact_tool_use_id(recorded.run, &recorded.fact)
                .map(|value| value.0)
    {
        return Err(invalid(
            "canonical history header kind/locator/namespace differs from its original fact",
        ));
    }
    Ok((
        HistoryItem {
            sequence,
            admission_sequence,
            scope,
            recorded,
        },
        prefix,
    ))
}

pub(super) fn window_items(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequences: &[u64],
) -> Result<std::collections::BTreeMap<u64, HistoryItem>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(std::collections::BTreeMap::new());
    };
    if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        let mut items = std::collections::BTreeMap::new();
        for &seq in sequences {
            if seq <= cut.through_sequence
                && let Some(e) = reader.at(seq)?
            {
                let recorded = decode_record(e.version()?, &reader.body(&e)?.0)?;
                items.insert(
                    seq,
                    HistoryItem {
                        sequence: seq,
                        admission_sequence: e.0.admission_sequence as u64,
                        scope: HistoryScope {
                            step: e.0.step.map(identity).transpose()?,
                            attempt: e.0.attempt.map(identity).transpose()?,
                        },
                        recorded,
                    },
                );
            }
        }
        return Ok(items);
    }
    let mut statement = c.prepare_cached(HISTORY_ITEMS_SQL)?;
    let mut rows = statement.query(params![
        serde_json::to_string(sequences)?,
        ns_id,
        bind_u64(cut.through_sequence)?
    ])?;
    let mut items = std::collections::BTreeMap::new();
    while let Some(row) = rows.next()? {
        let sequence = read_u64(row, 0)?;
        let admission_sequence = read_u64(row, 1)?;
        let step: Option<String> = row.get(2)?;
        let attempt: Option<String> = row.get(3)?;
        let version: u32 = row.get(4)?;
        let bytes: Vec<u8> = row.get(5)?;
        let item = HistoryItem {
            sequence,
            admission_sequence,
            scope: HistoryScope {
                step: step.map(identity).transpose()?,
                attempt: attempt.map(identity).transpose()?,
            },
            recorded: decode_record(version, &bytes)?,
        };
        items.insert(item.sequence, item);
    }
    Ok(items)
}
fn build_cold_page(
    c: &Connection,
    history: &HistoryNamespace,
    cut_through: u64,
    after: u64,
    reader: &ArchiveReader<'_>,
    entries: Vec<crate::cold_archive::Entry>,
    more: bool,
) -> Result<HistoryPage, StoreError> {
    let mut cache = PageValidationCache::default();
    let prior = reader
        .range(0, after, true, 1, |_| true)?
        .pop()
        .map(|e| e.0.prefix_digest);
    let owner = scope_key(history)?;
    let needed_attempts: std::collections::HashSet<(&str, &str)> = entries
        .iter()
        .filter_map(|e| {
            e.0.attempt
                .as_deref()
                .map(|attempt| (e.0.run.as_str(), attempt))
        })
        .collect();
    if !needed_attempts.is_empty() {
        for ((run, attempt), step) in reader.attempt_steps_for(&needed_attempts)? {
            cache
                .attempt_steps
                .insert((identity(run)?, identity(attempt)?), identity(step)?);
        }
    }
    let mut run_owners: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    let mut prepared_rows: Vec<(HistoryRow, Option<RecordedFact>)> =
        Vec::with_capacity(entries.len());
    let mut needed_cell_keys: Vec<(String, String)> = Vec::new();
    for entry in entries {
        let run: RunId = identity(entry.0.run.clone())?;
        if let std::collections::hash_map::Entry::Vacant(slot) = cache.admissions.entry(run) {
            let admitted = reader
                .at(entry.0.admission_sequence as u64)?
                .ok_or_else(|| invalid("archive admission missing"))?;
            if admitted.1.run != entry.0.run || admitted.1.revision != 1 {
                return Err(invalid("foreign archive admission"));
            }
            slot.insert(admitted.sequence());
        }
        let (actual_owner, actual_session) = match run_owners.get(&entry.0.run) {
            Some(pair) => pair.clone(),
            None => {
                let pair: (String, String) = c
                    .prepare_cached("SELECT owner,session FROM agent_run_specs WHERE run=?")?
                    .query_row([&entry.0.run], |r| Ok((r.get(0)?, r.get(1)?)))?;
                run_owners.insert(entry.0.run.clone(), pair.clone());
                pair
            }
        };
        let (bytes, digest) = reader.body(&entry)?;
        let version = entry.version()?;
        let predecoded = if entry.0.kind == "cell" {
            let recorded = decode_record(version, &bytes)?;
            if let Fact::Cell { event } = &recorded.fact
                && !matches!(event, maka_agent_facts::cells::CellEvent::Started { .. })
            {
                needed_cell_keys.push((entry.0.run.clone(), event.cell().to_string()));
            }
            Some(recorded)
        } else {
            None
        };
        let h = entry.0;
        prepared_rows.push((
            HistoryRow {
                sequence: h.sequence as u64,
                admission_sequence: h.admission_sequence as u64,
                step: h.step,
                attempt: h.attempt,
                version,
                bytes,
                digest,
                expected: h.prefix_digest,
                run: h.run,
                fact: h.fact_id,
                kind: h.kind,
                locator: h.tool_use_id,
                owner: owner.clone(),
                session: history.session.clone(),
                actual_owner,
                actual_session,
            },
            predecoded,
        ));
    }
    if !needed_cell_keys.is_empty() {
        let needed_refs: std::collections::HashSet<(&str, &str)> = needed_cell_keys
            .iter()
            .map(|(r, cell)| (r.as_str(), cell.as_str()))
            .collect();
        for ((run, cell), cell_owner) in reader.cell_owners_for(&needed_refs)? {
            cache
                .cell_owners
                .insert((identity(run)?, identity(cell)?), cell_owner);
        }
    }
    let mut prefix = match prior {
        Some(prior) => prior,
        None => seed(&history.owner, &history.session)?,
    };
    let mut items = Vec::with_capacity(prepared_rows.len());
    for (row, predecoded) in prepared_rows {
        let (item, next_prefix) = decode_history_item(c, &prefix, row, predecoded, &mut cache)?;
        items.push(item);
        prefix = next_prefix;
    }
    if !more && after < cut_through && items.last().map(|item| item.sequence) != Some(cut_through) {
        return Err(invalid("history projection is missing the captured tail"));
    }
    let next = if more {
        items.last().map(|i| i.sequence)
    } else {
        None
    };
    Ok(HistoryPage { items, next })
}

pub(super) fn page(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    after: u64,
    size: u32,
) -> Result<HistoryPage, StoreError> {
    let (_, ns_id) = resolve_cut(c, history, cut)?;
    let size = limit(size)?;
    if after > cut.through_sequence {
        return Err(invalid("history cursor exceeds captured cut"));
    }
    let Some(ns_id) = ns_id else {
        return Ok(HistoryPage {
            items: vec![],
            next: None,
        });
    };
    if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        let mut entries = reader.range(
            after,
            cut.through_sequence,
            false,
            size as usize + 1,
            |_| true,
        )?;
        let more = entries.len() > size as usize;
        entries.truncate(size as usize);
        return build_cold_page(
            c,
            history,
            cut.through_sequence,
            after,
            &reader,
            entries,
            more,
        );
    }
    let mut cache = PageValidationCache::default();
    let rows: Vec<HistoryRow> = c
        .prepare_cached(
            "SELECT h.sequence,h.admission_sequence,h.step,h.attempt,f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256,h.prefix_digest,h.run,h.fact_id,h.kind,h.tool_use_id,ns.owner,ns.session,s.owner,s.session
             FROM agent_session_history h
             LEFT JOIN agent_facts f ON f.sequence=h.sequence
             LEFT JOIN agent_namespaces ns ON ns.id=h.namespace_id
             LEFT JOIN agent_run_specs s ON s.run=f.run
             LEFT JOIN contents b ON b.id=f.body_content_id
             WHERE h.namespace_id=? AND h.sequence>? AND h.sequence<=?
             ORDER BY h.sequence LIMIT ?",
        )?
        .query_map(
            params![ns_id, bind_u64(after)?, bind_u64(cut.through_sequence)?, size + 1],
            history_row,
        )?
        .collect::<Result<_, _>>()?;
    let more = rows.len() > size as usize;
    let prior: Option<String> = c
        .prepare_cached(
            "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence<=? ORDER BY sequence DESC LIMIT 1",
        )?
        .query_row(params![ns_id, bind_u64(after)?], |r| {
            read_prefix_digest(r, 0)
        })
        .optional()?;
    let mut prefix = match prior {
        Some(prior) => prior,
        None => seed(&history.owner, &history.session)?,
    };
    let mut items = Vec::with_capacity(rows.len().min(size as usize));
    for row in rows.into_iter().take(size as usize) {
        let (item, next_prefix) = decode_history_item(c, &prefix, row, None, &mut cache)?;
        items.push(item);
        prefix = next_prefix;
    }
    if !more
        && after < cut.through_sequence
        && items.last().map(|item| item.sequence) != Some(cut.through_sequence)
    {
        return Err(invalid("history projection is missing the captured tail"));
    }
    let next = if more {
        items.last().map(|i| i.sequence)
    } else {
        None
    };
    Ok(HistoryPage { items, next })
}

pub(super) fn request_preparation(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    step: StepId,
) -> Result<(RequestSpec, UnixMillis), StoreError> {
    let (_, ns_id) = resolve_cut(c, history, cut)?;
    spec(c, history, run)?;
    let Some(ns_id) = ns_id else {
        return Err(invalid("request Step is outside captured source cut"));
    };
    let sequence = c
        .query_row(
            "SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_run
             WHERE namespace_id=? AND run=? AND step=?
               AND kind IN ('step_prepared','proactive_summary_prepared') AND kind NOT IN ('cell','external_task_observed','external_effect') AND sequence<=?
             ORDER BY sequence LIMIT 1",
            params![
                ns_id,
                run.to_string(),
                step.to_string(),
                bind_u64(cut.through_sequence)?
            ],
            |row| read_u64(row, 0),
        )
        .optional()?;
    let sequence =
        sequence.ok_or_else(|| invalid("request Step is outside captured source cut"))?;
    let original = item(c, history, cut, sequence)?
        .ok_or_else(|| invalid("original StepPrepared source missing"))?;
    let (Fact::StepPrepared {
        step: actual,
        request,
        ..
    }
    | Fact::ProactiveSummaryPrepared {
        step: actual,
        request,
        ..
    }) = original.recorded.fact
    else {
        return Err(invalid("request source is not its original StepPrepared"));
    };
    if original.recorded.run != run || actual != step {
        return Err(invalid("request original Step identity differs"));
    }
    let request: RequestSpec = owned_metadata(c, run, &request)?;
    if request.schema_version != SCHEMA_VERSION || request.step != step {
        return Err(invalid("request original schema/Step differs"));
    }
    Ok((request, original.recorded.at))
}
pub(super) fn validate_source_record(
    c: &Connection,
    run: RunId,
    fact: FactId,
    admission: u64,
    scope: &HistoryScope,
    record: &RecordedFact,
) -> Result<(), StoreError> {
    if record.run != run || record.id != fact || record.schema_version != SCHEMA_VERSION {
        return Err(invalid(
            "canonical history header identity differs from its original fact",
        ));
    }
    if admission_sequence(c, run)? != admission {
        return Err(invalid(
            "canonical history header scope differs from its original fact",
        ));
    }
    let (owner, session, actual_owner, actual_session, kind, locator): (
        String,
        String,
        String,
        String,
        String,
        Option<String>,
    ) = c
        .prepare_cached(
            "SELECT ns.owner,ns.session,s.owner,s.session,h.kind,h.tool_use_id
             FROM agent_facts f
             JOIN agent_session_history h ON h.sequence=f.sequence
             JOIN agent_namespaces ns ON ns.id=h.namespace_id
             JOIN agent_run_specs s ON s.run=f.run
             WHERE f.id=? AND f.run=?",
        )?
        .query_row(
            params![record.id.to_string(), record.run.to_string()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )?;
    if owner != actual_owner || session != actual_session {
        return Err(invalid(
            "canonical history namespace differs from its original fact",
        ));
    }
    validate_source_fields(c, record, scope, &kind, locator.as_deref())
}
pub(super) fn validate_source_fields(
    c: &Connection,
    record: &RecordedFact,
    scope: &HistoryScope,
    kind: &str,
    locator: Option<&str>,
) -> Result<(), StoreError> {
    if kind != record.fact.kind()
        || locator
            != maka_agent_facts::tool_call::fact_tool_use_id(record.run, &record.fact)
                .as_ref()
                .map(|(id, _)| id.as_str())
        || fact_scope(c, record)? != *scope
    {
        return Err(invalid(
            "canonical history header fields differ from the original fact",
        ));
    }
    Ok(())
}
fn attempt_scope(
    c: &Connection,
    run: RunId,
    attempt: ModelAttemptId,
) -> Result<HistoryScope, StoreError> {
    let step: String = c
        .prepare_cached("SELECT step FROM agent_attempt_ids WHERE run=? AND attempt=?")?
        .query_row(params![run.to_string(), attempt.to_string()], |r| r.get(0))
        .optional()?
        .ok_or_else(|| invalid("history attempt has no original Step"))?;
    Ok(HistoryScope {
        step: Some(identity(step)?),
        attempt: Some(attempt),
    })
}
fn blocker_attempt(reason: &BlockerKind) -> Option<ModelAttemptId> {
    match reason {
        BlockerKind::OperationUnknown { tool, .. }
        | BlockerKind::OriginalAdmissionUnknown { tool }
        | BlockerKind::ToolCleanupUnconfirmed { tool, .. }
        | BlockerKind::ResourcesUnavailable { tool } => Some(tool.attempt),
        BlockerKind::ProviderEffectUnknown { attempt, .. }
        | BlockerKind::ModelCleanupUnconfirmed { attempt, .. } => Some(*attempt),
        _ => None,
    }
}
fn fact_scope_cached(
    c: &Connection,
    record: &RecordedFact,
    cache: &mut PageValidationCache,
) -> Result<HistoryScope, StoreError> {
    fact_scope_inner(c, record, true, None, None, Some(cache))
}
fn fact_scope(c: &Connection, record: &RecordedFact) -> Result<HistoryScope, StoreError> {
    fact_scope_with_attempts(c, record, true, None, None)
}
fn fact_scope_with_attempts(
    c: &Connection,
    record: &RecordedFact,
    encoded_cell_body: bool,
    attempts: Option<&std::collections::BTreeMap<ModelAttemptId, crate::fold::Attempt>>,
    cells: Option<
        &std::collections::BTreeMap<
            maka_agent_facts::cells::CellId,
            maka_agent_facts::cells::CellView,
        >,
    >,
) -> Result<HistoryScope, StoreError> {
    fact_scope_inner(c, record, encoded_cell_body, attempts, cells, None)
}
fn fact_scope_inner(
    c: &Connection,
    record: &RecordedFact,
    encoded_cell_body: bool,
    attempts: Option<&std::collections::BTreeMap<ModelAttemptId, crate::fold::Attempt>>,
    cells: Option<
        &std::collections::BTreeMap<
            maka_agent_facts::cells::CellId,
            maka_agent_facts::cells::CellView,
        >,
    >,
    cache: Option<&mut PageValidationCache>,
) -> Result<HistoryScope, StoreError> {
    let attempt = match &record.fact {
        Fact::Cell { event } => {
            use maka_agent_facts::cells::{CellEvent, CellOwner};
            let owner = match event {
                CellEvent::Started { owner, .. } => owner.clone(),
                _ => match cells.and_then(|map| map.get(&event.cell())) {
                    Some(cell) => cell.owner.clone(),
                    None => match cache
                        .as_deref()
                        .and_then(|c| c.cell_owners.get(&(record.run, event.cell())))
                    {
                        Some(owner) => owner.clone(),
                        None => {
                            if let Some(reader) = ArchiveReader::for_run(c, record.run)? {
                                reader.cell_owner(record.run, &event.cell().to_string())?
                            } else {
                                let sql = if encoded_cell_body {
                                    "SELECT json_extract(maka_content_text(c.body,c.body_encoding),'$.owner') FROM agent_cells c
                             JOIN agent_run_specs s ON s.run=c.run AND s.session=c.session
                             WHERE c.cell=? AND c.run=?"
                                } else {
                                    "SELECT json_extract(c.body,'$.owner') FROM agent_cells c
                             JOIN agent_run_specs s ON s.run=c.run AND s.session=c.session
                             WHERE c.cell=? AND c.run=?"
                                };
                                let owner: String = c.prepare_cached(sql)?.query_row(
                                    params![event.cell().to_string(), record.run.to_string()],
                                    |row| row.get(0),
                                )?;
                                serde_json::from_str(&owner)?
                            }
                        }
                    },
                },
            };
            if owner.run() != Some(record.run) {
                return Err(invalid("Cell history belongs to another Run"));
            }
            return Ok(match owner {
                CellOwner::Agent { link, .. } => HistoryScope {
                    step: Some(link.step),
                    attempt: Some(link.attempt),
                },
                CellOwner::External { .. } => HistoryScope {
                    step: None,
                    attempt: None,
                },
                CellOwner::Standalone { .. } => unreachable!("standalone Cell has no Run"),
            });
        }
        Fact::StepPrepared { step, .. } => {
            return Ok(HistoryScope {
                step: Some(*step),
                attempt: None,
            });
        }
        Fact::ModelAttemptPrepared { attempt, step }
        | Fact::ProactiveSummaryPrepared { attempt, step, .. } => {
            return Ok(HistoryScope {
                step: Some(*step),
                attempt: Some(*attempt),
            });
        }
        Fact::ModelAttemptAdmitted { attempt, .. }
        | Fact::ModelFirstTokenObserved { attempt }
        | Fact::ModelTransportSelected { attempt, .. }
        | Fact::ModelPrivatePartialCaptured { attempt, .. }
        | Fact::ModelSourceFailureCaptured { attempt, .. }
        | Fact::ModelInterrupted { attempt, .. }
        | Fact::ModelObserved { attempt, .. }
        | Fact::AttemptRecoveryRecorded { attempt, .. }
        | Fact::ModelClosed { attempt, .. }
        | Fact::RetryCharged { attempt, .. } => Some(*attempt),
        Fact::ToolDecided { tool, .. }
        | Fact::ToolsLoaded { tool, .. }
        | Fact::ToolOriginalBound { tool, .. }
        | Fact::ToolAdmitted { tool }
        | Fact::ToolPreventedBeforeHostAdmission { tool, .. }
        | Fact::HostToolResultRecorded { tool, .. }
        | Fact::LocalToolReturned { tool, .. }
        | Fact::ToolResultAccepted { tool, .. }
        | Fact::OperationObserved { tool, .. }
        | Fact::ApprovalRecorded { tool, .. }
        | Fact::ApprovalRefused { tool, .. }
        | Fact::ApprovalConsumed { tool, .. } => Some(tool.attempt),
        Fact::Blocked { reason, .. } => blocker_attempt(reason),
        Fact::WaitRegistered { reason, .. } => match reason {
            WaitReason::Model { attempt } | WaitReason::Retry { attempt } => Some(*attempt),
            WaitReason::Operation { tool } => Some(tool.attempt),
            _ => None,
        },
        _ => None,
    };
    attempt
        .map(|a| {
            if let Some(known) = attempts.and_then(|map| map.get(&a)) {
                Ok(HistoryScope {
                    step: Some(known.step),
                    attempt: Some(a),
                })
            } else if let Some(cache) = cache {
                cache.attempt_scope(c, record.run, a)
            } else {
                attempt_scope(c, record.run, a)
            }
        })
        .transpose()
        .map(|s| s.unwrap_or_default())
}

pub(crate) struct HistoryBatchCursor {
    ns_id: crate::namespace::NamespaceId,
    last_sequence: u64,
    last_prefix: String,
}

/// Fast path for freshly inserted canonical facts whose `sequence`, body digest,
/// owner/session, and `admission_sequence` are already known in memory.
#[allow(clippy::too_many_arguments)]
pub(crate) fn index_new_fact(
    c: &Connection,
    spec_value: &RunSpec,
    owner_json: &str,
    admission_sequence: u64,
    sequence: u64,
    body_digest: &str,
    record: &RecordedFact,
    attempts: Option<&std::collections::BTreeMap<ModelAttemptId, crate::fold::Attempt>>,
    cells: Option<
        &std::collections::BTreeMap<
            maka_agent_facts::cells::CellId,
            maka_agent_facts::cells::CellView,
        >,
    >,
    cursor: &mut Option<HistoryBatchCursor>,
) -> Result<(crate::namespace::NamespaceId, String), StoreError> {
    let (ns_id, previous) = if let Some(state) = cursor.as_ref() {
        if state.last_sequence >= sequence {
            return Err(invalid("history index requires canonical commit order"));
        }
        (state.ns_id, state.last_prefix.clone())
    } else {
        let ns_id = crate::namespace::ensure_id(c, owner_json, &spec_value.session_id)?;
        let previous: Option<(u64, String)> = c
            .prepare_cached("SELECT sequence,prefix_digest FROM agent_session_history WHERE namespace_id=? ORDER BY sequence DESC LIMIT 1")?
            .query_row([ns_id], |r| Ok((read_u64(r, 0)?, read_prefix_digest(r, 1)?)))
            .optional()?;
        let previous = match previous {
            Some((prior, digest)) if prior < sequence => digest,
            Some(_) => return Err(invalid("history index requires canonical commit order")),
            None => {
                let earlier: bool = c
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_run_specs s JOIN agent_facts f ON f.run=s.run WHERE s.owner=? AND s.session=? AND f.sequence<? LIMIT 1)")?
                    .query_row(params![owner_json, &spec_value.session_id, bind_u64(sequence)?], |row| row.get(0))?;
                if earlier {
                    return Err(invalid(
                        "session history prefix index missing; explicit rebuild required",
                    ));
                }
                seed(&spec_value.owner, &spec_value.session_id)?
            }
        };
        (ns_id, previous)
    };
    let prefix = chain(&previous, sequence, body_digest)?;
    let scope = fact_scope_with_attempts(c, record, true, attempts, cells)?;
    let locator = maka_agent_facts::tool_call::fact_tool_use_id(record.run, &record.fact);
    let historical = if let Fact::RunAdmitted { spec: expected } = &record.fact {
        let (value, reference) = spec(
            c,
            &HistoryNamespace {
                owner: spec_value.owner.clone(),
                session: spec_value.session_id.clone(),
            },
            record.run,
        )?;
        if &reference != expected {
            return Err(invalid("history admission names another Run specification"));
        }
        historical_backend(&value)?
    } else {
        false
    };
    c.prepare_cached(
        "INSERT INTO agent_session_history(namespace_id,sequence,run,admission_sequence,step,attempt,kind,prefix_digest,tool_use_id,tool_start,opening_message,fact_id,result_source,tool_name,historical) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )?
    .execute(params![
        ns_id,
        bind_u64(sequence)?,
        record.run.to_string(),
        bind_u64(admission_sequence)?,
        scope.step.map(|v| v.to_string()),
        scope.attempt.map(|v| v.to_string()),
        record.fact.kind(),
        &encode_prefix_digest(&prefix)?[..],
        locator.as_ref().map(|value| value.0.as_str()),
        locator.as_ref().is_some_and(|value| value.1),
        false,
        record.id.to_string(),
        result_source(&record.fact),
        fact_tool_name(&record.fact),
        historical,
    ])?;
    *cursor = Some(HistoryBatchCursor {
        ns_id,
        last_sequence: sequence,
        last_prefix: prefix.clone(),
    });
    Ok((ns_id, prefix))
}

/// Called after canonical insertion and immutable Step/attempt registration in
/// the same transaction. Only index data is written; no new semantic fact.
pub(crate) fn index(c: &Connection, record: &RecordedFact) -> Result<(), StoreError> {
    let (sequence, owner, session, digest, kind): (u64, String, String, String, String) = c
        .prepare_cached("SELECT f.sequence,s.owner,s.session,b.content_sha256,json_extract(maka_content_text(b.payload,b.encoding),'$.fact.kind') FROM agent_facts f JOIN agent_run_specs s ON s.run=f.run JOIN contents b ON b.id=f.body_content_id WHERE f.id=? AND f.run=?")?
        .query_row(params![record.id.to_string(), record.run.to_string()], |r| {
            Ok((read_u64(r, 0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    type IndexedHistoryRow = (
        String,
        String,
        String,
        String,
        u64,
        Option<String>,
        Option<String>,
    );
    let existing: Option<IndexedHistoryRow> = c
        .prepare_cached("SELECT ns.owner,ns.session,h.run,h.fact_id,h.admission_sequence,h.step,h.attempt FROM agent_session_history h JOIN agent_namespaces ns ON ns.id=h.namespace_id WHERE h.sequence=?")?
        .query_row([bind_u64(sequence)?], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                read_u64(r, 4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .optional()?;
    if let Some((cached_owner, cached_session, run, fact, admission, step, attempt)) = existing {
        if cached_owner != owner || cached_session != session {
            return Err(invalid(
                "existing history index belongs to another namespace",
            ));
        }
        validate_source_record(
            c,
            identity(run)?,
            identity(fact)?,
            admission,
            &HistoryScope {
                step: step.map(identity).transpose()?,
                attempt: attempt.map(identity).transpose()?,
            },
            record,
        )?;
        return Ok(());
    }
    let owner_value: RunOwner = serde_json::from_str(&owner)?;
    let ns_id = crate::namespace::ensure_id(c, &owner, &session)?;
    let previous: Option<(u64, String)> = c
        .prepare_cached("SELECT sequence,prefix_digest FROM agent_session_history WHERE namespace_id=? ORDER BY sequence DESC LIMIT 1")?
        .query_row([ns_id], |r| Ok((read_u64(r, 0)?, read_prefix_digest(r, 1)?)))
        .optional()?;
    let previous = match previous {
        Some((prior, digest)) if prior < sequence => digest,
        Some(_) => return Err(invalid("history index requires canonical commit order")),
        None => {
            let earlier: bool = c
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_run_specs s JOIN agent_facts f ON f.run=s.run WHERE s.owner=? AND s.session=? AND f.sequence<? LIMIT 1)")?
                .query_row(params![owner, session, bind_u64(sequence)?], |row| row.get(0))?;
            if earlier {
                return Err(invalid(
                    "session history prefix index missing; explicit rebuild required",
                ));
            }
            seed(&owner_value, &session)?
        }
    };
    // Canonical stored bytes, including typed ids, revision, schema and timestamp,
    // are hashed rather than today's reserialized/redacted semantic projection.
    let prefix = chain(&previous, sequence, &digest)?;
    let scope = fact_scope(c, record)?;
    let locator = maka_agent_facts::tool_call::fact_tool_use_id(record.run, &record.fact);
    let historical = if let Fact::RunAdmitted { spec: expected } = &record.fact {
        let (value, reference) = spec(
            c,
            &HistoryNamespace {
                owner: owner_value,
                session: session.clone(),
            },
            record.run,
        )?;
        if &reference != expected {
            return Err(invalid("history admission names another Run specification"));
        }
        historical_backend(&value)?
    } else {
        false
    };
    c.prepare_cached(
        "INSERT INTO agent_session_history(namespace_id,sequence,run,admission_sequence,step,attempt,kind,prefix_digest,tool_use_id,tool_start,opening_message,fact_id,result_source,tool_name,historical) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )?
    .execute(params![
        ns_id,
        bind_u64(sequence)?,
        record.run.to_string(),
        bind_u64(admission_sequence(c, record.run)?)?,
        scope.step.map(|v| v.to_string()),
        scope.attempt.map(|v| v.to_string()),
        kind,
        &encode_prefix_digest(&prefix)?[..],
        locator.as_ref().map(|value| value.0.as_str()),
        locator.as_ref().is_some_and(|value| value.1),
        false,
        record.id.to_string(),
        result_source(&record.fact),
        fact_tool_name(&record.fact),
        historical,
    ])?;
    Ok(())
}
pub(crate) fn index_retained(c: &Connection, record: &RecordedFact) -> Result<(), StoreError> {
    index_retained_with_external(c, record, None)
}
pub(crate) fn index_retained_with_external(
    c: &Connection,
    record: &RecordedFact,
    external: Option<&crate::external_effects::PersistedExternalEffect>,
) -> Result<(), StoreError> {
    let (sequence, owner, session): (u64, String, String) = c
        .prepare_cached("SELECT h.sequence,ns.owner,ns.session FROM agent_session_history h JOIN agent_namespaces ns ON ns.id=h.namespace_id JOIN agent_facts f ON f.sequence=h.sequence WHERE f.id=? AND h.run=?")?
        .query_row(params![record.id.to_string(), record.run.to_string()], |r| {
            Ok((read_u64(r, 0)?, r.get(1)?, r.get(2)?))
        })?;
    index_refs(
        c,
        &serde_json::from_str(&owner)?,
        &session,
        record,
        sequence,
        external,
    )
}

pub(crate) fn index_retained_known(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    record: &RecordedFact,
    sequence: u64,
    external: Option<&crate::external_effects::PersistedExternalEffect>,
) -> Result<(), StoreError> {
    index_refs(c, owner, session, record, sequence, external)
}
fn index_refs(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    record: &RecordedFact,
    sequence: u64,
    external: Option<&crate::external_effects::PersistedExternalEffect>,
) -> Result<(), StoreError> {
    let mut references = record
        .fact
        .content_refs()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    match &record.fact {
        Fact::RunAdmitted { .. } => {
            let (spec, _) = spec(
                c,
                &HistoryNamespace {
                    owner: owner.clone(),
                    session: session.into(),
                },
                record.run,
            )?;
            references.extend(spec.content_refs().into_iter().cloned());
            let adoption: Option<(String, String)> = c
                .query_row(
                    "SELECT snapshot,fact FROM agent_history_snapshot_adoptions WHERE run=?",
                    [record.run.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((snapshot, fact)) = adoption {
                let original = match &spec.origin {
                    RunOrigin::Forked { source, .. } | RunOrigin::Imported { source } => source,
                    RunOrigin::Local => {
                        return Err(invalid("local Run has a historical adoption receipt"));
                    }
                };
                let reference:ContentRef=c.query_row("SELECT b.content_sha256,COALESCE(b.logical_bytes,length(b.payload)) FROM agent_history_snapshots s JOIN contents b ON b.id=s.manifest_content_id WHERE s.snapshot=?",[&snapshot],|row|Ok(ContentRef {digest:row.get(0)?,bytes:read_u64(row,1)?}))?;
                if fact != record.id.to_string()
                    || original != &reference
                    || !historical_backend(&spec)?
                {
                    return Err(invalid(
                        "historical adoption differs from its original Run admission",
                    ));
                }
                let manifest: maka_agent_facts::history_snapshot::Manifest =
                    owned_metadata(c, record.run, original)?;
                manifest.validate().map_err(invalid)?;
                let count: u64 = c.query_row(
                    "SELECT count(*) FROM agent_history_snapshot_pins WHERE snapshot=?",
                    [&snapshot],
                    |row| read_u64(row, 0),
                )?;
                let manifest_pinned:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM agent_history_snapshots s JOIN agent_history_snapshot_pins p ON p.snapshot=s.snapshot AND p.content_id=s.manifest_content_id WHERE s.snapshot=?)",[&snapshot],|row|row.get(0))?;
                if manifest.id.to_string() != snapshot
                    || manifest.objects != count
                    || !manifest_pinned
                {
                    return Err(invalid(
                        "historical adoption original snapshot closure is incomplete",
                    ));
                }
            }
        }
        Fact::StepPrepared { step, request, .. }
        | Fact::ProactiveSummaryPrepared { step, request, .. } => {
            let request: RequestSpec = owned_metadata(c, record.run, request)?;
            if request.schema_version != SCHEMA_VERSION || request.step != *step {
                return Err(invalid("original Step request schema/identity differs"));
            }
            references.extend(request.durable_content_refs().into_iter().cloned());
            let terminated: bool = c
                .prepare_cached("SELECT terminal IS NOT NULL FROM agent_runs WHERE run=?1")?
                .query_row([record.run.to_string()], |r| r.get(0))
                .optional()?
                .unwrap_or(false);
            if !terminated {
                references.extend(request.ephemeral_prompt_refs().iter().cloned());
            } else {
                // Rebuilding history on a terminated Run skips already-reclaimed ephemeral
                // FrozenPrompt chunks while still retaining any still-pinned refs (e.g. an
                // active unconsumed proactive_summary step).
                let run_id = record.run.to_string();
                let mut check = c.prepare_cached(
                    "SELECT 1 FROM agent_run_content p JOIN contents b ON b.id=p.content_id
                     WHERE p.run=?1 AND b.content_sha256=?2 AND COALESCE(b.logical_bytes,length(b.payload))=?3",
                )?;
                for reference in request.ephemeral_prompt_refs() {
                    if check
                        .query_row(
                            params![&run_id, &reference.digest, bind_u64(reference.bytes)?],
                            |_| Ok(()),
                        )
                        .optional()?
                        .is_some()
                    {
                        references.push(reference.clone());
                    }
                }
            }
        }
        Fact::ContextCompacted { baseline } => {
            let compacted: maka_agent_facts::context::CompactedContext =
                owned_metadata(c, record.run, baseline)?;
            if compacted.summary_origin.is_some() {
                references.push(compacted.source_capture);
            }
        }
        Fact::ExternalSteering {
            event:
                maka_agent_facts::external_steering::ExternalSteeringEvent::Prepared { key, descriptor },
        } => {
            let original = crate::external_steering::read_spec(c, record.run, key, descriptor)?;
            references.extend(original.content_refs().into_iter().cloned());
        }
        Fact::ExternalEffect {
            event:
                maka_agent_facts::external_effects::ExternalEffectEvent::Prepared { key, descriptor },
        } => {
            if let Some(crate::external_effects::PersistedExternalEffect::Prepared { extra_refs }) =
                external
            {
                references.extend(extra_refs.iter().cloned());
            } else {
                let (original, definition_ref) =
                    crate::external_effects::read_descriptor_with_definition_ref(
                        c, record.run, key, descriptor,
                    )?;
                references.extend(definition_ref);
                references.extend(original.resources.into_iter().filter_map(|resource| {
                    match resource {
                        ResourceRecovery::Reference { descriptor } => Some(descriptor),
                        _ => None,
                    }
                }));
            }
        }
        Fact::ExternalTaskPrepared { descriptor, .. }
        | Fact::ExternalTaskBound { descriptor, .. } => {
            if let Some(instr_ref) =
                crate::sql::external_task_instructions_ref(c, record.run, descriptor)?
            {
                references.push(instr_ref);
            }
        }
        Fact::ExternalEffect {
            event: maka_agent_facts::external_effects::ExternalEffectEvent::Returned { output, .. },
        } => {
            if let Some(crate::external_effects::PersistedExternalEffect::Returned { returned }) =
                external
            {
                references.extend(returned.completed_cell_result().cloned());
            } else {
                let returned: maka_agent_facts::external_effects::StoredExternalReturn =
                    owned_metadata(c, record.run, output)?;
                references.extend(returned.completed_cell_result().cloned());
            }
        }
        _ => {}
    }
    let owner = encode(owner)?;
    let run_id = record.run.to_string();
    let bound_sequence = bind_u64(sequence)?;
    if !references.is_empty() {
        let mut find_content = c.prepare_cached(
            "SELECT b.id FROM agent_run_content p JOIN contents b ON b.id=p.content_id WHERE p.run=? AND b.content_sha256=? AND COALESCE(b.logical_bytes,length(b.payload))=?",
        )?;
        let mut insert_ref = c.prepare_cached(
            "INSERT OR IGNORE INTO agent_history_content_refs(run,content_id,first_sequence) VALUES(?,?,?)",
        )?;
        for reference in references {
            let content_id: i64 = find_content
                .query_row(
                    params![&run_id, reference.digest, bind_u64(reference.bytes)?],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| {
                    invalid("canonical history content is not retained by its original Run")
                })?;
            insert_ref.execute(params![&run_id, content_id, bound_sequence])?;
        }
    }
    c.prepare_cached("INSERT OR IGNORE INTO agent_history_content_refs(run,content_id,first_sequence) SELECT ?3,a.content_id,?4 FROM agent_artifact_run_bindings r JOIN agent_artifacts a ON a.session=r.session AND a.artifact=r.artifact JOIN agent_run_content p ON p.run=r.run AND p.content_id=a.content_id WHERE r.run=?3 AND r.fact=?5 AND r.revision=?6 AND a.owner=?1 AND a.session=?2")?
        .execute(params![owner, session, run_id, bound_sequence, record.id.to_string(), bind_u64(record.revision)?])?;
    Ok(())
}
pub(crate) fn index_queue(c: &Connection, session: &str, revision: u64) -> Result<(), StoreError> {
    let (id,bytes,digest):(String,Vec<u8>,String)=c.query_row("SELECT e.id,maka_content_bytes(b.payload,b.encoding),b.content_sha256 FROM agent_queue_events e JOIN contents b ON b.id=e.body_content_id WHERE e.session=? AND e.revision=?",params![session,bind_u64(revision)?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    check_bytes(&bytes, &digest)?;
    let event: Event = serde_json::from_slice(&bytes)?;
    if let Event::Consumed {
        cut,
        run,
        target: DeliveryTarget::Run,
    } = &event
    {
        if cut.session != session || cut.requests.is_empty() {
            return Err(invalid("invalid opening message consumption"));
        }
        mark_message(c, session, *run, &id)?;
    }
    if let Event::Command {
        edit: QueueEdit::Enqueue { request, .. } | QueueEdit::Update { request },
        ..
    } = event
    {
        if request.spec.session_id != session {
            return Err(invalid(
                "canonical queue request belongs to another session",
            ));
        }
        c.execute(
            "INSERT OR IGNORE INTO agent_history_queue_requests VALUES(?,?,?,?)",
            params![session, request.id.0, bind_u64(revision)?, id],
        )?;
    }
    Ok(())
}
type ConsumedEvent = (RunId, FactId, u64, crate::queue::Consume, DeliveryTarget);

fn consumed(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequence: u64,
) -> Result<Option<ConsumedEvent>, StoreError> {
    resolve_cut(c, history, cut)?;
    if sequence == 0 || sequence > cut.through_sequence {
        return Err(invalid("source sequence exceeds captured history"));
    }
    let original = item(c, history, cut, sequence)?
        .ok_or_else(|| invalid("source fact outside session namespace"))?;
    let run = original.recorded.run;
    let fact = original.recorded.id;
    let event:Option<(u64,Vec<u8>,String)>=c.query_row("SELECT e.revision,maka_content_bytes(b.payload,b.encoding),b.content_sha256 FROM agent_queue_events e JOIN contents b ON b.id=e.body_content_id WHERE e.session=? AND e.id=?",params![history.session,fact.to_string()],|r|Ok((read_u64(r,0)?,r.get(1)?,r.get(2)?))).optional()?;
    let Some((revision, bytes, digest)) = event else {
        return Ok(None);
    };
    check_bytes(&bytes, &digest)?;
    let event: Event = serde_json::from_slice(&bytes)?;
    let Event::Consumed {
        cut,
        run: consumed_run,
        target,
    } = event
    else {
        return Err(invalid(
            "source fact references a non-consumption queue event",
        ));
    };
    if consumed_run != run || cut.session != history.session {
        return Err(invalid("queue source consumption changed ownership"));
    }
    Ok(Some((run, fact, revision, cut, target)))
}
pub(super) fn sources(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequence: u64,
    after: Option<u64>,
    size: u32,
) -> Result<QueueSourcePage, StoreError> {
    let size = limit(size)?;
    let Some((run, _, consumed_revision, consumption, delivery)) =
        consumed(c, history, cut, sequence)?
    else {
        return Ok(QueueSourcePage {
            sources: vec![],
            next: None,
        });
    };
    let start = after
        .map(|p| {
            p.checked_add(1)
                .ok_or_else(|| invalid("source position overflow"))
        })
        .transpose()?
        .unwrap_or(0);
    let count = u64::try_from(consumption.requests.len())
        .map_err(|_| invalid("queue source count overflow"))?;
    if start > count {
        return Err(invalid("source cursor exceeds consumed requests"));
    }
    let end = start.saturating_add(size as u64).min(count);
    let mut sources = Vec::with_capacity((end - start) as usize);
    for position in start..end {
        let id = &consumption.requests[position as usize];
        let row:Option<(u64,Vec<u8>,String)>=c.query_row("SELECT q.revision,maka_content_bytes(b.payload,b.encoding),b.content_sha256 FROM agent_history_queue_requests q JOIN agent_queue_events e ON e.session=q.session AND e.revision=q.revision JOIN contents b ON b.id=e.body_content_id WHERE q.session=? AND q.request=? AND q.revision<? ORDER BY q.revision DESC LIMIT 1",params![history.session,id.0,bind_u64(consumed_revision)?],|r|Ok((read_u64(r,0)?,r.get(1)?,r.get(2)?))).optional()?;
        let (revision, bytes, digest) = row.ok_or_else(|| {
            invalid("consumed queue snapshot index missing; explicit rebuild required")
        })?;
        check_bytes(&bytes, &digest)?;
        let event: Event = serde_json::from_slice(&bytes)?;
        let Event::Command {
            edit:
                QueueEdit::Enqueue {
                    request: frozen, ..
                }
                | QueueEdit::Update { request: frozen },
            ..
        } = event
        else {
            return Err(invalid(
                "history queue index does not address an immutable request snapshot",
            ));
        };
        if frozen.id != *id
            || frozen.spec.owner != history.owner
            || frozen.spec.session_id != history.session
        {
            return Err(invalid("consumed source belongs to another namespace"));
        }
        match &delivery {
            DeliveryTarget::Run => {
                let (spec, _) = spec(c, history, run)?;
                if !frozen.matches_run_input(spec) {
                    return Err(invalid("original Run input differs from consumed request"));
                }
            }
            DeliveryTarget::Step { step } => {
                let (request_spec, _) = request_preparation(c, history, cut, run, *step)?;
                if request_spec.steering.get(position as usize) != Some(&frozen.source) {
                    return Err(invalid(
                        "Step steering differs from original consumed source order",
                    ));
                }
            }
            DeliveryTarget::External {
                task,
                steering,
                descriptor,
            } => {
                let key = maka_agent_facts::external_steering::ExternalSteeringKey {
                    task: *task,
                    steering: *steering,
                };
                let original = crate::external_steering::read_spec(c, run, &key, descriptor)?;
                if original.consume != consumption
                    || original.sources.len() != consumption.requests.len()
                {
                    return Err(invalid(
                        "External steering differs from original queue prefix",
                    ));
                }
                let source = original
                    .sources
                    .get(position as usize)
                    .ok_or_else(|| invalid("External steering original source missing"))?;
                if source.request != *id
                    || source.source != frozen.source
                    || source.resources != frozen.resources
                {
                    return Err(invalid(
                        "External steering source/resources differ from original order",
                    ));
                }
            }
        }
        sources.push(QueueSource {
            position,
            queue_revision: revision,
            request: *frozen,
        });
    }
    Ok(QueueSourcePage {
        next: if end < count { Some(end - 1) } else { None },
        sources,
    })
}
pub(super) fn source_content(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequence: u64,
    position: u64,
    reference: &ContentRef,
) -> Result<Vec<u8>, StoreError> {
    with_source(c, history, cut, sequence, position, reference, |reader| {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}
pub(super) fn with_source<T>(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequence: u64,
    position: u64,
    reference: &ContentRef,
    consume: impl FnOnce(&mut CheckedBlob<'_, '_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    reference.validate().map_err(invalid)?;
    let page = sources(c, history, cut, sequence, position.checked_sub(1), 1)?;
    let source = page
        .sources
        .first()
        .filter(|s| s.position == position)
        .ok_or_else(|| invalid("queue source position missing"))?;
    if reference != &source.request.source && reference != &source.request.resources {
        return Err(invalid(
            "content is not the original source at this position",
        ));
    }
    let row: Option<i64> = c.query_row(
        "SELECT b.id FROM agent_queue_content_pins p JOIN contents b ON b.id=p.content_id WHERE p.session=? AND p.request=? AND b.content_sha256=? AND COALESCE(b.logical_bytes,length(b.payload))=?",
        params![history.session, source.request.id.0, reference.digest, bind_u64(reference.bytes)?],
        |row| row.get(0),
    ).optional()?;
    let row =
        row.ok_or_else(|| invalid("content is not retained by this original queue source"))?;
    read_blob(c, row, reference, consume)
}
pub(crate) fn session_has_facts(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<bool, StoreError> {
    Ok(c.prepare_cached(
        "SELECT EXISTS(
           SELECT 1 FROM agent_run_specs s
           JOIN agent_facts f ON f.run=s.run
           WHERE s.owner=?1 AND s.session=?2
         )",
    )?
    .query_row(params![owner, session], |r| r.get(0))?)
}

pub(crate) fn history_missing_tail(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<bool, StoreError> {
    Ok(c.prepare_cached(
        "SELECT EXISTS(
           SELECT 1 FROM agent_facts f
           JOIN agent_run_specs s ON s.run=f.run
           WHERE s.owner=?1 AND s.session=?2
             AND f.sequence > COALESCE(
               (SELECT MAX(h.sequence) FROM agent_session_history h
                JOIN agent_namespaces ns ON ns.id=h.namespace_id
                WHERE ns.owner=?1 AND ns.session=?2),
               0
             )
         )",
    )?
    .query_row(params![owner, session], |r| r.get(0))?)
}

pub(crate) fn repair_history(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
) -> Result<bool, StoreError> {
    let history = HistoryNamespace {
        owner: owner.clone(),
        session: session.to_owned(),
    };
    let owner_json = scope_key(&history)?;
    if !history_missing_tail(c, &owner_json, session)? {
        return Ok(false);
    }
    rebuild(c, &history)?;
    Ok(true)
}

pub(super) fn rebuild(
    c: &Connection,
    history: &HistoryNamespace,
) -> Result<HistoryCut, StoreError> {
    let owner = scope_key(history)?;
    if let Some(ns_id) = crate::namespace::find_id(c, &owner, &history.session)? {
        c.execute(
            "DELETE FROM agent_session_history WHERE namespace_id=?",
            [ns_id],
        )?;
    }
    {
        let mut runs =
            c.prepare_cached("SELECT run FROM agent_run_specs WHERE owner=? AND session=?")?;
        let mut rows = runs.query(params![owner, history.session])?;
        while let Some(row) = rows.next()? {
            let run: String = row.get(0)?;
            c.execute("DELETE FROM agent_session_history WHERE sequence IN(SELECT sequence FROM agent_facts WHERE run=?)",[run])?;
        }
    }
    c.execute(
        "DELETE FROM agent_history_content_refs WHERE run IN(SELECT run FROM agent_run_specs WHERE owner=? AND session=?)",
        params![owner, history.session],
    )?;
    c.execute("DELETE FROM agent_continuation_successors WHERE run IN(SELECT run FROM agent_run_specs WHERE owner=? AND session=?)",params![owner,history.session])?;
    {
        // One ordered cursor over only this namespace; do not repeatedly scan
        // every Run for each repair page or retain the complete history in RAM.
        let mut statement = c.prepare_cached("SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256 FROM agent_run_specs s JOIN agent_facts f ON f.run=s.run JOIN contents b ON b.id=f.body_content_id WHERE s.owner=? AND s.session=? ORDER BY f.sequence")?;
        let mut rows = statement.query(params![owner, history.session])?;
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(1)?;
            if content_digest(&bytes) != row.get::<_, String>(2)? {
                return Err(invalid("canonical history bytes corrupt"));
            }
            let record = decode_record(row.get(0)?, &bytes)?;
            index(c, &record)?;
            index_retained(c, &record)?;
            super::continuation::rebuild_record(c, history, &record)?;
        }
    }
    c.execute(
        "DELETE FROM agent_history_queue_requests WHERE session=?",
        [&history.session],
    )?;
    {
        let mut statement = c.prepare_cached(
            "SELECT revision FROM agent_queue_events WHERE session=? ORDER BY revision",
        )?;
        let mut rows = statement.query([&history.session])?;
        while let Some(row) = rows.next()? {
            index_queue(c, &history.session, read_u64(row, 0)?)?;
        }
    }
    capture(c, history, None)
}
pub(super) fn with_content<T>(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    reference: &ContentRef,
    consume: impl FnOnce(&mut CheckedBlob<'_, '_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    RunContentAtCut::new(c, history, cut, run)?.with_content(reference, consume)
}

pub(super) struct RunContentAtCut<'a> {
    connection: &'a Connection,
    lookup: rusqlite::CachedStatement<'a>,
    owner: String,
    session: &'a str,
    run: String,
    through: i64,
}

impl<'a> RunContentAtCut<'a> {
    pub(super) fn new(
        c: &'a Connection,
        history: &'a HistoryNamespace,
        cut: &HistoryCut,
        run: RunId,
    ) -> Result<Self, StoreError> {
        let (owner, _) = resolve_cut(c, history, cut)?;
        Self::new_checked(c, owner, &history.session, cut.through_sequence, run)
    }

    fn new_checked(
        c: &'a Connection,
        owner: String,
        session: &'a str,
        through_sequence: u64,
        run: RunId,
    ) -> Result<Self, StoreError> {
        let lookup = c.prepare_cached(
            "SELECT b.id FROM contents b
             WHERE b.content_sha256=?5 AND COALESCE(b.logical_bytes,length(b.payload))=?6
               AND EXISTS(SELECT 1 FROM agent_history_content h
                          WHERE h.owner=?1 AND h.session=?2 AND h.run=?3 AND h.content_id=b.id
                            AND h.first_sequence<=?4 AND (h.inherited=1 OR EXISTS(
                                SELECT 1 FROM agent_run_content p WHERE p.run=h.run AND p.content_id=b.id)))",
        )?;
        Ok(Self {
            connection: c,
            lookup,
            owner,
            session,
            run: run.to_string(),
            through: bind_u64(through_sequence)?,
        })
    }

    fn read_bytes(&mut self, reference: &ContentRef) -> Result<Vec<u8>, StoreError> {
        self.with_content(reference, |blob| {
            let cap = usize::try_from(reference.bytes).unwrap_or(0);
            let mut bytes = Vec::with_capacity(cap);
            blob.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
    }

    pub(super) fn verify_ref(&mut self, reference: &ContentRef) -> Result<(), StoreError> {
        reference.validate().map_err(invalid)?;
        let row: Option<i64> = self
            .lookup
            .query_row(
                params![
                    self.owner,
                    self.session,
                    self.run,
                    self.through,
                    reference.digest,
                    bind_u64(reference.bytes)?
                ],
                |r| r.get(0),
            )
            .optional()?;
        row.ok_or_else(|| {
            invalid("content is not owned by this Run within the captured source cut")
        })?;
        Ok(())
    }

    pub(super) fn has_content(&mut self, reference: &ContentRef) -> Result<bool, StoreError> {
        reference.validate().map_err(invalid)?;
        let row: Option<i64> = self
            .lookup
            .query_row(
                params![
                    self.owner,
                    self.session,
                    self.run,
                    self.through,
                    reference.digest,
                    bind_u64(reference.bytes)?
                ],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row.is_some())
    }

    pub(super) fn with_content<T>(
        &mut self,
        reference: &ContentRef,
        consume: impl FnOnce(&mut CheckedBlob<'_, '_>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        reference.validate().map_err(invalid)?;
        let row: Option<i64> = self
            .lookup
            .query_row(
                params![
                    self.owner,
                    self.session,
                    self.run,
                    self.through,
                    reference.digest,
                    bind_u64(reference.bytes)?
                ],
                |r| r.get(0),
            )
            .optional()?;
        let row = row.ok_or_else(|| {
            invalid("content is not owned by this Run within the captured source cut")
        })?;
        read_blob(self.connection, row, reference, consume)
    }
}
pub(super) struct CheckedBlob<'a, 'c> {
    blob: &'a mut maka_event_log::content::ContentReader<'c>,
    reference: &'a ContentRef,
    hash: Option<Sha256>,
    position: u64,
    corrupt: bool,
}
impl CheckedBlob<'_, '_> {
    fn finish_hash(&mut self) -> std::io::Result<()> {
        if let Some(hash) = self.hash.take()
            && (self.position != self.reference.bytes
                || format!("sha256:{}", hex::encode(hash.finalize())) != self.reference.digest)
        {
            self.corrupt = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "canonical source Blob hash differs",
            ));
        }
        Ok(())
    }
}
impl Read for CheckedBlob<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.corrupt {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "canonical source Blob hash differs",
            ));
        }
        let count = self.blob.read(buffer)?;
        self.position += count as u64;
        if let Some(hash) = &mut self.hash {
            hash.update(&buffer[..count]);
        }
        if count == 0 || self.position == self.reference.bytes {
            self.finish_hash()?;
        }
        Ok(count)
    }
}
impl Seek for CheckedBlob<'_, '_> {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let next = self.blob.seek(position)?;
        if next != self.position {
            // A random range is not a complete content authentication.
            self.hash = if next == 0 { Some(Sha256::new()) } else { None };
            self.position = next;
        }
        Ok(next)
    }
}
pub(super) fn read_blob<T>(
    c: &Connection,
    row: i64,
    reference: &ContentRef,
    consume: impl FnOnce(&mut CheckedBlob<'_, '_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut blob = maka_event_log::content::open_by_id(c, row)?;
    let result = if blob.len() != reference.bytes {
        Err(invalid("canonical source Blob length changed"))
    } else {
        let mut checked = CheckedBlob {
            blob: &mut blob,
            reference,
            hash: Some(Sha256::new()),
            position: 0,
            corrupt: false,
        };
        let value = consume(&mut checked);
        if checked.corrupt {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "canonical source Blob hash differs",
            )
            .into())
        } else {
            value
        }
    };
    match (result, blob.close()) {
        (result, Ok(())) => result,
        (Ok(_), Err(close)) => Err(close.into()),
        (Err(read), Err(close)) => Err(std::io::Error::other(ReadAndClose { read, close }).into()),
    }
}
#[derive(Debug)]
struct ReadAndClose {
    read: StoreError,
    close: rusqlite::Error,
}
impl std::fmt::Display for ReadAndClose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "source read failed: {}; closing its Blob also failed: {}",
            self.read, self.close
        )
    }
}
impl std::error::Error for ReadAndClose {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.read)
    }
}
pub(super) fn previous(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    before: Option<u64>,
    size: u32,
) -> Result<HistoryPage, StoreError> {
    let (_, ns_id) = resolve_cut(c, history, cut)?;
    let size = limit(size)?;
    let bound = match before {
        Some(0) => {
            return Ok(HistoryPage {
                items: vec![],
                next: None,
            });
        }
        Some(before) if before <= cut.through_sequence => before - 1,
        Some(_) => return Err(invalid("reverse history cursor exceeds captured cut")),
        None => cut.through_sequence,
    };
    let Some(ns_id) = ns_id else {
        return Ok(HistoryPage {
            items: vec![],
            next: None,
        });
    };
    if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        let mut entries = reader.range(0, bound, true, size as usize + 1, |_| true)?;
        let more = entries.len() > size as usize;
        entries.truncate(size as usize);
        if entries.is_empty() {
            return Ok(HistoryPage {
                items: vec![],
                next: None,
            });
        }
        entries.reverse();
        let expected_len = entries.len();
        let first = entries.first().unwrap().sequence();
        let last = entries.last().unwrap().sequence();
        let items = build_cold_page(c, history, last, first - 1, &reader, entries, false)?.items;
        if items.len() != expected_len {
            return Err(invalid("reverse history source is incomplete"));
        }
        return Ok(HistoryPage {
            items,
            next: if more { Some(first) } else { None },
        });
    }
    let mut positions: Vec<u64> = c
        .prepare_cached(
            "SELECT sequence FROM agent_session_history WHERE namespace_id=? AND sequence<=? ORDER BY sequence DESC LIMIT ?",
        )?
        .query_map(params![ns_id, bind_u64(bound)?, size + 1], |row| {
            read_u64(row, 0)
        })?
        .collect::<Result<_, _>>()?;
    let more = positions.len() > size as usize;
    positions.truncate(size as usize);
    let Some(&last) = positions.first() else {
        return Ok(HistoryPage {
            items: vec![],
            next: None,
        });
    };
    let first = *positions.last().unwrap();
    let digest = c
        .prepare_cached(
            "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence=?",
        )?
        .query_row(params![ns_id, bind_u64(last)?], |row| {
            read_prefix_digest(row, 0)
        })?;
    let selected = HistoryCut {
        through_sequence: last,
        digest,
        ..cut.clone()
    };
    let items = page(c, history, &selected, first - 1, size)?.items;
    if items.len() != positions.len() {
        return Err(invalid("reverse history source is incomplete"));
    }
    Ok(HistoryPage {
        items,
        next: if more { Some(first) } else { None },
    })
}

pub(super) fn run_revision_through(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    through: u64,
) -> Result<u64, StoreError> {
    let (owner, _) = resolve_cut(c, history, cut)?;
    if through > cut.through_sequence {
        return Err(invalid("history cursor exceeds captured cut"));
    }
    if through == 0 {
        return Ok(0);
    }
    let run = run.to_string();
    let owned: Option<i64> = c
        .prepare_cached("SELECT 1 FROM agent_run_specs WHERE owner=? AND session=? AND run=?")?
        .query_row(params![owner, history.session, &run], |row| row.get(0))
        .optional()?;
    if owned.is_none() {
        return Ok(0);
    }
    Ok(run_fact_through(c, &run, through)?.map_or(0, |(_, revision)| revision))
}

pub(crate) fn has_risk_adjudication(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
) -> Result<bool, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(false);
    };
    Ok(c.prepare_cached(
        "SELECT EXISTS (
            SELECT 1 FROM agent_session_history INDEXED BY agent_session_history_run
            WHERE run=?1 AND step IS NULL AND kind='risk_adjudicated' AND kind NOT IN ('cell','external_task_observed','external_effect')
              AND sequence<=?2 AND namespace_id=?3
        )",
    )?
    .query_row(
        params![run.to_string(), bind_u64(cut.through_sequence)?, ns_id],
        |row| row.get(0),
    )?)
}

pub(crate) fn capture_at(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    through: Option<u64>,
) -> Result<HistoryCut, StoreError> {
    let history = HistoryNamespace {
        owner: owner.clone(),
        session: session.into(),
    };
    let Some(through) = through else {
        return capture(c, &history, None);
    };
    let key = scope_key(&history)?;
    let digest = if through == 0 {
        seed(owner, session)?
    } else {
        let Some(ns_id) = crate::namespace::find_id(c, &key, session)? else {
            return Err(invalid(
                "history cut is not an exact boundary in this namespace",
            ));
        };
        if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
            let entry = reader
                .at(through)?
                .ok_or_else(|| invalid("history cut is not an exact boundary in this namespace"))?;
            let admission = reader
                .at(entry.0.admission_sequence as u64)?
                .ok_or_else(|| invalid("missing admission"))?;
            if admission.1.revision!=1 || admission.0.run!=entry.0.run || !c.query_row("SELECT EXISTS(SELECT 1 FROM agent_run_specs WHERE owner=? AND session=? AND run=?)",params![key,session,entry.0.run],|r|r.get::<_,bool>(0))?{return Err(invalid("history cut admission mismatch"))}
            entry.0.prefix_digest
        } else {
            c.prepare_cached(
                "SELECT h.prefix_digest FROM agent_namespaces n
             JOIN agent_session_history h ON h.namespace_id=n.id
             JOIN agent_facts f ON f.sequence=h.sequence AND f.id=h.fact_id AND f.run=h.run
             JOIN agent_run_specs r ON r.run=f.run AND r.owner=n.owner AND r.session=n.session
             JOIN agent_facts admission ON admission.run=f.run AND admission.revision=1
             WHERE n.id=? AND h.sequence=? AND admission.sequence=h.admission_sequence",
            )?
            .query_row(params![ns_id, bind_u64(through)?], |r| {
                read_prefix_digest(r, 0)
            })
            .optional()?
            .ok_or_else(|| invalid("history cut is not an exact boundary in this namespace"))?
        }
    };
    Ok(HistoryCut {
        owner: owner.clone(),
        session: session.into(),
        through_sequence: through,
        digest,
    })
}
pub(crate) fn validate_cut_resolved(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    cut: &HistoryCut,
) -> Result<(String, Option<crate::namespace::NamespaceId>), StoreError> {
    check_cut(
        c,
        &HistoryNamespace {
            owner: owner.clone(),
            session: session.into(),
        },
        cut,
    )
}
pub(crate) fn validate_cut(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    cut: &HistoryCut,
) -> Result<(), StoreError> {
    validate_cut_resolved(c, owner, session, cut).map(|_| ())
}
pub(crate) fn sources_at(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    cut: &HistoryCut,
    sequence: u64,
    after: Option<u64>,
    size: u32,
) -> Result<QueueSourcePage, StoreError> {
    sources(
        c,
        &HistoryNamespace {
            owner: owner.clone(),
            session: session.into(),
        },
        cut,
        sequence,
        after,
        size,
    )
}
pub(crate) fn source_content_at(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    cut: &HistoryCut,
    sequence: u64,
    position: u64,
    reference: &ContentRef,
) -> Result<Vec<u8>, StoreError> {
    source_content(
        c,
        &HistoryNamespace {
            owner: owner.clone(),
            session: session.into(),
        },
        cut,
        sequence,
        position,
        reference,
    )
}
pub(super) fn item(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequence: u64,
) -> Result<Option<HistoryItem>, StoreError> {
    if sequence == 0 || sequence > cut.through_sequence {
        resolve_cut(c, history, cut)?;
        return Ok(None);
    }
    Ok(page(c, history, cut, sequence - 1, 1)?
        .items
        .into_iter()
        .find(|item| item.sequence == sequence))
}
pub(super) fn latest(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
) -> Result<Option<RunSource>, StoreError> {
    let (owner, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let run: Option<String> = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        let mut realtime_stmt = c.prepare_cached(
            "SELECT run FROM agent_runs WHERE session=?1 AND owner=?2 AND realtime=1",
        )?;
        let realtime_runs: std::collections::HashSet<String> = realtime_stmt
            .query_map(params![&history.session, &owner], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        reader
            .range(0, cut.through_sequence, true, 1, |e| {
                e.0.kind == "run_admitted" && !realtime_runs.contains(&e.0.run)
            })?
            .pop()
            .map(|e| e.0.run)
    } else {
        c.prepare_cached(HISTORY_LATEST_RUN_SQL)?
            .query_row(params![ns_id, bind_u64(cut.through_sequence)?], |r| {
                r.get(0)
            })
            .optional()?
    };
    run.map(|run| run_source(c, history, identity(run)?))
        .transpose()
}
pub(super) fn view_at(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    observe: impl FnMut(u64, &RecordedFact),
) -> Result<crate::fold::RunView, StoreError> {
    resolve_cut(c, history, cut)?;
    view_through(c, history, run, cut.through_sequence, None, observe)
}

pub(super) fn executor_view_at(
    c: &Connection,
    store_id: Option<u64>,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    stop: Option<&tokio_util::sync::CancellationToken>,
) -> Result<
    (
        std::sync::Arc<crate::fold::RunView>,
        std::sync::Arc<ExecutorTranscript>,
    ),
    StoreError,
> {
    resolve_cut(c, history, cut)?;
    let owner_key = scope_key(history)?;
    let run_str = run.to_string();
    let owned: Option<i64> = c
        .prepare_cached("SELECT 1 FROM agent_run_specs WHERE owner=?1 AND session=?2 AND run=?3")?
        .query_row(params![&owner_key, &history.session, &run_str], |r| {
            r.get(0)
        })
        .optional()?;
    if owned.is_none() {
        return Err(invalid("Run is not owned by this session namespace"));
    }
    let cold_load = || -> Result<
        (std::sync::Arc<crate::fold::RunView>, std::sync::Arc<ExecutorTranscript>),
        StoreError,
    > {
        #[cfg(test)]
        super::executor_cache::record_cold_load(run);
        let mut transcript = ExecutorTranscript::default();
        let view = view_through(c, history, run, cut.through_sequence, stop, |sequence, record| {
            transcript.observe(sequence, record);
        })?;
        Ok((std::sync::Arc::new(view), std::sync::Arc::new(transcript)))
    };
    let Some(store_id) = store_id else {
        return cold_load();
    };
    let Some((_, target_revision)) = run_fact_through(c, &run_str, cut.through_sequence)? else {
        return cold_load();
    };
    let key = super::executor_cache::ExecutorRunKey {
        store_id,
        scope: super::executor_cache::ExecutorScope::Live {
            owner_key,
            session: history.session.clone(),
        },
        run,
    };
    super::executor_cache::executor_view_cache().get_or_load(key, target_revision, |prefix| {
        if let Some((prev_revision, (prev_view, prev_transcript))) = prefix
            && prev_revision < target_revision
            && prev_view.revision == prev_revision
        {
            let mut view = (*prev_view).clone();
            let mut transcript = (*prev_transcript).clone();
            let mut statement = c.prepare_cached(
                "SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256,f.sequence                  FROM agent_facts f JOIN contents b ON b.id=f.body_content_id                  WHERE f.run=?1 AND f.revision>?2 AND f.revision<=?3 ORDER BY f.revision",
            )?;
            let mut rows = statement.query(params![
                &run_str,
                bind_u64(prev_revision)?,
                bind_u64(target_revision)?,
            ])?;
            let mut out_of_cut = false;
            while let Some(row) = rows.next()? {
                if let Some(stop) = stop {
                    tool_stages::check_cancelled(stop)?;
                }
                let row_sequence = read_u64(row, 3)?;
                if row_sequence > cut.through_sequence {
                    out_of_cut = true;
                    break;
                }
                let bytes: Vec<u8> = row.get(1)?;
                let digest: String = row.get(2)?;
                if content_digest(&bytes) != digest {
                    return Err(invalid("canonical history bytes corrupt"));
                }
                let record = decode_record(row.get(0)?, &bytes)?;
                view.apply(&record)?;
                transcript.observe(row_sequence, &record);
            }
            if !out_of_cut && view.revision == target_revision {
                return Ok((std::sync::Arc::new(view), std::sync::Arc::new(transcript)));
            }
        }
        cold_load()
    })
}

pub(crate) const RUN_STOPPED_AT_SQL: &str =
    "SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_run
     WHERE run=?1 AND step IS NULL AND kind IN ('stop_requested','risk_adjudicated')
       AND kind NOT IN ('cell','external_task_observed','external_effect')
       AND namespace_id=?2 AND sequence<=?3";

pub(super) fn run_stopped_at(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
) -> Result<bool, StoreError> {
    let (_, ns_id) = resolve_cut(c, history, cut)?;
    let Some(ns_id) = ns_id else {
        return Ok(false);
    };
    let sequences = c
        .prepare_cached(RUN_STOPPED_AT_SQL)?
        .query_map(
            params![run.to_string(), ns_id, bind_u64(cut.through_sequence)?],
            |row| read_u64(row, 0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    if sequences.is_empty() {
        return Ok(false);
    }
    Ok(window_items(c, history, cut, &sequences)?
        .into_values()
        .any(|item| {
            matches!(
                item.recorded.fact,
                Fact::StopRequested { .. }
                    | Fact::RiskAdjudicated {
                        scope: maka_agent_facts::durable::RiskActionScope::RunCancellation,
                        ..
                    }
            )
        }))
}

pub(super) fn preview_evidence(
    c: &Connection,
    preview: &PreviewEvidence,
) -> Result<Vec<HistoryItem>, StoreError> {
    let (_, ns_id) = resolve_cut(c, &preview.namespace, &preview.cut)?;
    let Some(ns_id) = ns_id else {
        return Ok(Vec::new());
    };
    let sequences = c
        .prepare_cached(
            "SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_run
             WHERE run=?1 AND step=?2 AND kind IN ('model_observed','model_closed','model_interrupted') AND kind NOT IN ('cell','external_task_observed','external_effect')
               AND namespace_id=?3 AND attempt=?4 AND sequence<=?5
             UNION ALL
             SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_run
             WHERE run=?1 AND step IS NULL AND kind IN ('stop_requested','run_terminated','risk_adjudicated') AND kind NOT IN ('cell','external_task_observed','external_effect')
               AND namespace_id=?3 AND sequence<=?5",
        )?
        .query_map(
            params![
                preview.run.to_string(),
                preview.step.to_string(),
                ns_id,
                preview.attempt.to_string(),
                bind_u64(preview.cut.through_sequence)?,
            ],
            |row| read_u64(row, 0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    if sequences.is_empty() {
        return Ok(Vec::new());
    }
    Ok(
        window_items(c, &preview.namespace, &preview.cut, &sequences)?
            .into_values()
            .collect(),
    )
}

pub(super) fn recovery_failure_at(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    revision: u64,
    sequence: u64,
) -> Result<Option<String>, StoreError> {
    let (owner, _) = resolve_cut(c, history, cut)?;
    let head: Option<u64> = c
        .query_row(
            "SELECT revision FROM agent_runs WHERE run=? AND owner=? AND session=?
         AND EXISTS (SELECT 1 FROM agent_blockers WHERE run=agent_runs.run)",
            params![run.to_string(), owner, history.session],
            |row| read_u64(row, 0),
        )
        .optional()?;
    let Some(head) = head else { return Ok(None) };
    let view = if head == revision {
        crate::sql::load(c, run, &[], false)?
    } else {
        view_through(
            c,
            history,
            run,
            sequence.min(cut.through_sequence),
            None,
            |_, _| {},
        )?
    };
    Ok(view.recovery_failure_diagnostic())
}

fn view_through(
    c: &Connection,
    history: &HistoryNamespace,
    run: RunId,
    through_sequence: u64,
    stop: Option<&tokio_util::sync::CancellationToken>,
    mut observe: impl FnMut(u64, &RecordedFact),
) -> Result<crate::fold::RunView, StoreError> {
    let source = run_source(c, history, run)?;
    if source.admission_sequence > through_sequence {
        return Err(invalid("Run was not admitted within the captured cut"));
    }
    let mut view = crate::fold::RunView::admitted(run, source.spec)?;
    let mut statement=c.prepare_cached("SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256,f.sequence FROM agent_facts f JOIN contents b ON b.id=f.body_content_id WHERE f.run=? AND f.sequence<=? ORDER BY f.revision")?;
    let mut rows = statement.query(params![run.to_string(), bind_u64(through_sequence)?])?;
    while let Some(row) = rows.next()? {
        if let Some(stop) = stop {
            tool_stages::check_cancelled(stop)?;
        }
        let bytes: Vec<u8> = row.get(1)?;
        let digest: String = row.get(2)?;
        if content_digest(&bytes) != digest {
            return Err(invalid("canonical history bytes corrupt"));
        }
        let record = decode_record(row.get(0)?, &bytes)?;
        view.apply(&record)?;
        observe(read_u64(row, 3)?, &record);
    }
    Ok(view)
}
const LIVE_TOOL_STAGES_SQL: &str =
    "SELECT d.run,h.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal,
            f.schema_version,f.revision,maka_content_bytes(b.payload,b.encoding),b.content_sha256,
            h.kind,h.tool_start,m.external_settlement
     FROM agent_session_history h INDEXED BY agent_session_history_tool
     CROSS JOIN agent_recall_messages d
       ON d.namespace_id=h.namespace_id AND d.sequence=h.sequence AND d.ordinal=0
     LEFT JOIN agent_facts f ON f.sequence=h.sequence AND f.id=h.fact_id AND f.run=h.run
     LEFT JOIN contents b ON b.id=f.body_content_id
     LEFT JOIN agent_history_tool_metadata m ON m.sequence=h.sequence
     WHERE h.namespace_id=?1 AND h.tool_use_id=?2 AND h.sequence<=?3 AND h.admission_sequence>?4
       AND (h.tool_start=1 OR h.result_source=1 OR h.kind IN
            ('model_observed','operation_observed','cell','external_effect'))
     ORDER BY h.sequence";

fn live_tool_stage(
    row: &rusqlite::Row<'_>,
    id: &str,
) -> Result<
    Option<(
        SnapshotPosition,
        maka_agent_facts::tool_call::ToolHistoryStage,
    )>,
    StoreError,
> {
    use maka_agent_facts::{
        external_effects::ExternalEffectEvent,
        tool_call::{fact_tool_use_id, tool_history_stage},
    };
    let run: RunId = identity(row.get(0)?)?;
    let fact: FactId = identity(row.get(3)?)?;
    let version: u32 = row.get(6)?;
    let revision: u64 = read_u64(row, 7)?;
    let bytes = row
        .get_ref(8)?
        .as_blob()
        .map_err(|_| invalid("canonical tool stage body is missing"))?;
    let digest: String = row.get(9)?;
    let kind = row
        .get_ref(10)?
        .as_str()
        .map_err(|_| invalid("invalid canonical history fact kind"))?;
    let start: bool = row.get(11)?;
    check_bytes(bytes, &digest)?;
    let recorded = decode_record(version, bytes)?;
    if recorded.run != run
        || recorded.id != fact
        || recorded.revision != revision
        || version != SCHEMA_VERSION
        || recorded.schema_version != version
        || recorded.fact.kind() != kind
        || !fact_tool_use_id(run, &recorded.fact)
            .is_some_and(|(actual, is_start)| actual == id && is_start == start)
    {
        return Err(invalid(
            "canonical tool stage differs from its original fact",
        ));
    }
    let settlement = if matches!(
        recorded.fact,
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned { .. }
        }
    ) {
        Some(
            decode_external_settlement(row.get(12)?)?
                .ok_or_else(|| invalid("canonical external return settlement is missing"))?,
        )
    } else {
        None
    };
    tool_history_stage(&recorded.fact, settlement)
        .map(|stage| Ok((tool_position_row(row)?, stage)))
        .transpose()
}

pub(super) fn resolve_tool_stages(
    c: &Connection,
    history: &SessionHistory,
    cut: &HistoryCut,
    request: tool_stages::Request,
) -> Result<tool_stages::Output, StoreError> {
    let scope = &history.namespace;
    crate::recall::checked_source_cut(c, &scope.owner, cut)?;
    let Some(namespace) = crate::namespace::find_owner_id(c, &scope.owner, &scope.session)? else {
        return Ok(request.empty());
    };
    let store_id = history.data.store_instance_id();
    let mut probe = c.prepare_cached(
        "SELECT h.run,h.kind
         FROM agent_session_history h INDEXED BY agent_session_history_tool
         WHERE h.namespace_id=?1 AND h.tool_use_id=?2 AND h.sequence<=?3
           AND h.admission_sequence>?4 ORDER BY h.sequence LIMIT 1",
    )?;
    let mut position = c.prepare_cached(
        "SELECT h.run,h.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal
         FROM agent_session_history h
         CROSS JOIN agent_recall_messages d
           ON d.namespace_id=h.namespace_id AND d.sequence=h.sequence AND d.ordinal=0 AND d.run=h.run
         WHERE h.namespace_id=?1 AND h.sequence=?2 AND h.run=?3 AND h.fact_id=?4
           AND h.sequence<=?5 AND h.admission_sequence>?6 AND h.tool_use_id=?7",
    )?;
    request.resolve(
        c,
        LIVE_TOOL_STAGES_SQL,
        &namespace,
        cut.through_sequence,
        |runs, id, bounds, stop| {
            let key: Option<(String, String)> = probe
                .query_row(
                    params![namespace, id, bounds.through, bounds.admission],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((run, kind)) = key else {
                return Ok(Some(ToolStageResolution::Resolved {
                    call: None,
                    winner: None,
                }));
            };
            if kind != "external_task_observed" {
                return Ok(None);
            }
            let run_id = identity(run.clone())?;
            let load = || executor_view_at(c, store_id, scope, cut, run_id, Some(stop));
            let lookup =
                |(sequence, fact): (u64, FactId)| {
                    let mut rows = position.query(params![
                        namespace,
                        bind_u64(sequence)?,
                        run,
                        fact.to_string(),
                        bounds.through,
                        bounds.admission,
                        id
                    ])?;
                    tool_position_row(rows.next()?.ok_or_else(|| {
                        invalid("executor tool stage position differs from its fact")
                    })?)
                };
            tool_stages::executor_positions(runs, run_id, id, load, lookup).map(Some)
        },
        live_tool_stage,
    )
}

pub(super) fn tool_position_row(row: &rusqlite::Row<'_>) -> Result<SnapshotPosition, StoreError> {
    Ok(SnapshotPosition::Canonical {
        run: identity(row.get(0)?)?,
        sequence: read_u64(row, 1)?,
        admission_sequence: read_u64(row, 2)?,
        fact: identity(row.get(3)?)?,
        item_index: read_u64(row, 4)?,
        internal: row.get(5)?,
    })
}

pub(super) struct ToolPositionWindow {
    pub id: String,
    pub bound: Option<(u64, u64)>,
    pub reverse: bool,
    pub admission: u64,
    pub limit: u32,
}

impl ToolPositionWindow {
    pub(super) fn query(
        self,
        c: &Connection,
        from: &str,
        order: (&str, &str),
        source: &dyn rusqlite::ToSql,
        through: u64,
    ) -> Result<Vec<SnapshotPosition>, StoreError> {
        let (major, minor) = order;
        let (cmp, direction, default_bound) = if self.reverse {
            ("<", "DESC", (i64::MAX as u64, i64::MAX as u64))
        } else {
            (">", "ASC", (0, 0))
        };
        let bound = self.bound.unwrap_or(default_bound);
        let through = if self.reverse {
            through.min(bound.0)
        } else {
            through
        };
        let mut stmt = c.prepare_cached(&format!(
            "{from} AND {major} {cmp}= ?5 AND ({major},{minor}) {cmp} (?5,?6)
             ORDER BY {major} {direction},{minor} {direction} LIMIT ?7"
        ))?;
        let mut rows = stmt.query(params![
            source,
            self.id,
            bind_u64(through)?,
            bind_u64(self.admission)?,
            bind_u64(bound.0)?,
            bind_u64(bound.1)?,
            self.limit,
        ])?;
        let mut positions = Vec::new();
        while let Some(row) = rows.next()? {
            positions.push(tool_position_row(row)?);
        }
        Ok(positions)
    }
}

pub(crate) fn captured_tool_call(
    c: &Connection,
    cut: &HistoryCut,
    run: RunId,
    key: &ToolKey,
) -> Result<maka_agent_facts::model::ModelToolCall, StoreError> {
    let history = HistoryNamespace {
        owner: cut.owner.clone(),
        session: cut.session.clone(),
    };
    tool_call(c, &history, cut, run, key)
}

pub(super) fn tool_call(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    key: &ToolKey,
) -> Result<maka_agent_facts::model::ModelToolCall, StoreError> {
    use maka_agent_facts::model::ModelPart;
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Err(invalid(
            "original model tool call missing or ambiguous in captured cut",
        ));
    };
    let use_id = maka_agent_facts::tool_call::tool_use_id(run, &crate::fold::tool_key(key));
    let mut rows: Vec<(u32, Vec<u8>, String, String)> = c.prepare_cached("SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256,f.id FROM agent_session_history h INDEXED BY agent_session_history_tool JOIN agent_facts f ON f.id=h.fact_id AND f.sequence=h.sequence AND f.run=h.run JOIN contents b ON b.id=f.body_content_id WHERE h.namespace_id=? AND h.tool_use_id=? AND h.run=? AND h.attempt=? AND h.tool_start=1 AND h.sequence<=? ORDER BY h.sequence LIMIT 2")?.query_map(params![ns_id,use_id,run.to_string(),key.attempt.to_string(),bind_u64(cut.through_sequence)?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?.collect::<Result<_,_>>()?;
    if rows.len() != 1 {
        return Err(invalid(
            "original model tool call missing or ambiguous in captured cut",
        ));
    }
    let (version, bytes, digest, id) = rows.remove(0);
    check_bytes(&bytes, &digest)?;
    let recorded = decode_record(version, &bytes)?;
    if recorded.run != run || recorded.id.to_string() != id {
        return Err(invalid("original model tool call fact identity differs"));
    }
    match recorded.fact {
        Fact::ModelObserved {
            attempt,
            part: ModelPart::ToolCall { call },
            ..
        } if attempt == key.attempt && call.id == key.call => Ok(call),
        _ => Err(invalid("original model tool call source identity differs")),
    }
}
pub(super) fn tool_position(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    id: &str,
) -> Result<Option<maka_agent_facts::history::RowPosition>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let rows:Vec<u64>=c.prepare_cached("SELECT sequence FROM agent_session_history WHERE namespace_id=? AND tool_use_id=? AND tool_start=1 AND sequence<=? ORDER BY sequence LIMIT 2")?.query_map(params![ns_id,id,bind_u64(cut.through_sequence)?],|r|read_u64(r,0))?.collect::<Result<_,_>>()?;
    if rows.len() > 1 {
        return Err(invalid(
            "tool display identity has multiple original call sources",
        ));
    }
    Ok(rows
        .first()
        .map(|sequence| maka_agent_facts::history::RowPosition {
            source_sequence: *sequence,
            item_index: 0,
        }))
}
pub(super) fn tool_positions_batch(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    ids: &[String],
) -> Result<Vec<(String, u64)>, StoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(Vec::new());
    };
    if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        let id_set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        let entries = reader.range(0, cut.through_sequence, false, usize::MAX, |e| {
            e.0.tool_start == 1
                && e.0
                    .tool_use_id
                    .as_deref()
                    .is_some_and(|id| id_set.contains(id))
        })?;
        let mut found = std::collections::HashMap::<String, u64>::with_capacity(ids.len());
        for entry in entries {
            let seq = entry.sequence();
            if let Some(id) = entry.0.tool_use_id
                && found.insert(id, seq).is_some()
            {
                return Err(invalid(
                    "tool display identity has multiple original call sources",
                ));
            }
        }
        let mut seeds = Vec::with_capacity(found.len());
        for id in ids {
            if let Some(sequence) = found.get(id) {
                seeds.push((id.clone(), *sequence));
            }
        }
        return Ok(seeds);
    }
    let encoded_ids = serde_json::to_string(ids)?;
    let mut statement = c.prepare_cached(
        "SELECT h.tool_use_id, h.sequence
         FROM json_each(?1) ids
         CROSS JOIN agent_session_history h
           ON h.namespace_id=?2 AND h.tool_use_id=ids.value
         WHERE h.tool_use_id IS NOT NULL AND h.tool_start=1 AND h.sequence<=?3
         ORDER BY h.tool_use_id, h.sequence",
    )?;
    let mut rows = statement.query(params![encoded_ids, ns_id, bind_u64(cut.through_sequence)?])?;
    let mut found = std::collections::HashMap::<String, u64>::with_capacity(ids.len());
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let sequence = read_u64(row, 1)?;
        if found.insert(id, sequence).is_some() {
            return Err(invalid(
                "tool display identity has multiple original call sources",
            ));
        }
    }
    let mut seeds = Vec::with_capacity(found.len());
    for id in ids {
        if let Some(sequence) = found.get(id) {
            seeds.push((id.clone(), *sequence));
        }
    }
    Ok(seeds)
}
pub(super) fn tool_page(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    id: &str,
    after: u64,
    size: u32,
) -> Result<HistoryPage, StoreError> {
    let (_, ns_id) = resolve_cut(c, history, cut)?;
    let size = limit(size)?;
    if after > cut.through_sequence {
        return Err(invalid("tool history cursor exceeds captured cut"));
    }
    let Some(ns_id) = ns_id else {
        return Ok(HistoryPage {
            items: vec![],
            next: None,
        });
    };
    let mut positions:Vec<u64>=c.prepare_cached("SELECT sequence FROM agent_session_history WHERE namespace_id=? AND tool_use_id=? AND sequence>? AND sequence<=? ORDER BY sequence LIMIT ?")?.query_map(params![ns_id,id,bind_u64(after)?,bind_u64(cut.through_sequence)?,size+1],|r|read_u64(r,0))?.collect::<Result<_,_>>()?;
    let more = positions.len() > size as usize;
    positions.truncate(size as usize);
    let next = if more {
        positions.last().copied()
    } else {
        None
    };
    let mut items = Vec::with_capacity(positions.len());
    for sequence in positions {
        items.push(
            item(c, history, cut, sequence)?
                .ok_or_else(|| invalid("tool source index missing canonical fact"))?,
        );
    }
    Ok(HistoryPage { items, next })
}
pub(super) fn chunk(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    reference: &ContentRef,
    offset: u64,
    size: u32,
) -> Result<Vec<u8>, StoreError> {
    use std::io::{Read, Seek, SeekFrom};
    if offset > reference.bytes {
        return Err(invalid("invalid source chunk range"));
    }
    if let (_, Some(ns)) = resolve_cut(c, history, cut)?
        && let Some(reader) = ArchiveReader::open(c, ns.as_i64())?
    {
        return reader.content(
            run,
            reference,
            Some(cut.through_sequence),
            offset,
            size as u64,
        );
    }
    with_content(c, history, cut, run, reference, |blob| {
        blob.seek(SeekFrom::Start(offset))?;
        let amount = u64::from(size).min(reference.bytes - offset);
        let mut bytes = Vec::with_capacity(
            usize::try_from(amount).map_err(|_| invalid("source chunk size overflow"))?,
        );
        blob.take(amount).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != amount {
            return Err(invalid("canonical source chunk truncated"));
        }
        Ok(bytes)
    })
}

fn mark_message(c: &Connection, session: &str, run: RunId, fact: &str) -> Result<(), StoreError> {
    let (version,bytes):(u32,Vec<u8>)=c.query_row("SELECT s.schema_version,maka_content_bytes(b.payload,b.encoding) FROM agent_run_specs s JOIN contents b ON b.id=s.spec_content_id WHERE s.run=? AND s.session=?",params![run.to_string(),session],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let spec: RunSpec = serde_json::from_slice(&bytes)?;
    if version != SCHEMA_VERSION || spec.schema_version != SCHEMA_VERSION {
        return Err(invalid("unsupported message Run schema"));
    }
    if !matches!(spec.trigger, Trigger::Message { .. }) {
        return Ok(());
    }
    let is_message:bool=c.query_row("SELECT json_extract(maka_content_text(b.payload,b.encoding),'$.kind')='message' FROM agent_run_content p JOIN contents b ON b.id=p.content_id WHERE p.run=? AND b.content_sha256=? AND COALESCE(b.logical_bytes,length(b.payload))=?",params![run.to_string(),spec.input.digest,bind_u64(spec.input.bytes)?],|r|r.get(0))?;
    if is_message {
        let ns_id = crate::namespace::find_owner_id(c, &spec.owner, session)?
            .ok_or_else(|| invalid("opening consumption has no original indexed Run admission"))?;
        let changed=c.execute("UPDATE agent_session_history SET opening_message=1 WHERE namespace_id=? AND run=? AND kind='run_admitted' AND sequence=(SELECT sequence FROM agent_facts WHERE id=? AND run=? AND revision=1)",params![ns_id,run.to_string(),fact,run.to_string()])?;
        if changed != 1 {
            return Err(invalid(
                "opening consumption has no original indexed Run admission",
            ));
        }
    }
    Ok(())
}
pub(super) fn first_message(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
) -> Result<Option<RunSource>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let run: Option<String> = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        reader
            .range(0, cut.through_sequence, false, 1, |e| {
                e.0.opening_message == 1
            })?
            .pop()
            .map(|e| e.0.run)
    } else {
        c.query_row("SELECT run FROM agent_session_history WHERE namespace_id=? AND opening_message=1 AND sequence<=? ORDER BY sequence LIMIT 1",params![ns_id,bind_u64(cut.through_sequence)?],|r|r.get(0)).optional()?
    };
    run.map(|run| run_source(c, history, identity(run)?))
        .transpose()
}

fn owned_metadata<T: DeserializeOwned>(
    c: &Connection,
    run: RunId,
    reference: &ContentRef,
) -> Result<T, StoreError> {
    reference.validate().map_err(invalid)?;
    let row:i64=c.query_row("SELECT b.id FROM agent_run_content p JOIN contents b ON b.id=p.content_id WHERE p.run=? AND b.content_sha256=? AND COALESCE(b.logical_bytes,length(b.payload))=?",params![run.to_string(),reference.digest,bind_u64(reference.bytes)?],|r|r.get(0))?;
    decode_original(c, row, reference)
}
const SLICE_DECODE_LIMIT: u64 = 4 * 1024 * 1024;

pub(super) fn decode_original<T: DeserializeOwned>(
    c: &Connection,
    row: i64,
    reference: &ContentRef,
) -> Result<T, StoreError> {
    read_blob(c, row, reference, |blob| {
        if reference.bytes <= SLICE_DECODE_LIMIT {
            let mut bytes = Vec::with_capacity(reference.bytes as usize);
            blob.read_to_end(&mut bytes)?;
            return Ok(serde_json::from_slice(&bytes)?);
        }
        let mut reader = std::io::BufReader::new(blob);
        let value = serde_json::from_reader(&mut reader)?;
        std::io::copy(&mut reader, &mut std::io::sink())?;
        Ok(value)
    })
}

pub(super) fn fact_sequence(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    fact: FactId,
) -> Result<Option<u64>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let sequence: Option<u64> = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        reader
            .by_id(&fact.to_string())?
            .filter(|e| e.0.run == run.to_string() && e.sequence() <= cut.through_sequence)
            .map(|e| e.sequence())
    } else {
        c.query_row("SELECT h.sequence FROM agent_facts f JOIN agent_session_history h ON h.sequence=f.sequence WHERE f.id=? AND f.run=? AND h.namespace_id=? AND h.sequence<=?",params![fact.to_string(),run.to_string(),ns_id,bind_u64(cut.through_sequence)?],|r|read_u64(r,0)).optional()?
    };
    let Some(sequence) = sequence else {
        return Ok(None);
    };
    let item =
        item(c, history, cut, sequence)?.ok_or_else(|| invalid("fact source index missing"))?;
    if item.recorded.run != run || item.recorded.id != fact {
        return Err(invalid("fact source identity corrupt"));
    }
    Ok(Some(sequence))
}

fn fact_tool_name(fact: &Fact) -> Option<&str> {
    match fact {
        Fact::ModelObserved {
            part: maka_agent_facts::model::ModelPart::ToolCall { call },
            ..
        } => Some(call.name.as_str()),
        Fact::Cell {
            event: maka_agent_facts::cells::CellEvent::ChildPrepared { name, .. },
        } => Some(name.as_str()),
        _ => None,
    }
}
fn result_source(fact: &Fact) -> bool {
    matches!(
        fact,
        Fact::ToolResultAccepted { .. }
            | Fact::LocalToolReturned { .. }
            | Fact::HostToolResultRecorded { .. }
            | Fact::ExternalEffect {
                event: maka_agent_facts::external_effects::ExternalEffectEvent::Returned { .. },
            }
            | Fact::Cell {
                event: maka_agent_facts::cells::CellEvent::ChildResultRecorded { .. }
                    | maka_agent_facts::cells::CellEvent::LocalChildReturned { .. }
            }
    )
}

pub(super) fn tool_result_metadata(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    sequence: u64,
) -> Result<Option<ToolResultMetadata>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let row = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        if sequence > cut.through_sequence {
            return Ok(None);
        }
        reader.tool_metadata(sequence)?
    } else {
        c.prepare_cached(
            "SELECT m.is_error,m.image,m.images,m.external_settlement
         FROM agent_session_history h JOIN agent_history_tool_metadata m ON m.sequence=h.sequence
         WHERE h.namespace_id=? AND h.sequence=? AND h.sequence<=?",
        )?
        .query_row(
            params![ns_id, bind_u64(sequence)?, bind_u64(cut.through_sequence)?],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?
    };
    row.map(|(is_error, image, images, external_settlement)| {
        Ok(ToolResultMetadata {
            is_error,
            image,
            images,
            external_settlement: decode_external_settlement(external_settlement)?,
        })
    })
    .transpose()
}

fn decode_external_settlement(
    settlement: Option<String>,
) -> Result<Option<maka_agent_facts::tool_call::ToolSettlement>, StoreError> {
    Ok(settlement
        .map(|settlement| serde_json::from_value(serde_json::Value::String(settlement)))
        .transpose()?)
}

pub(super) fn resolve_tool_result(
    c: &Connection,
    scope: &SessionHistory,
    cut: &HistoryCut,
    locator: &str,
) -> Result<Option<ToolResultSource>, StoreError> {
    validate_cut(c, &scope.namespace.owner, &scope.namespace.session, cut)?;
    if locator.is_empty() || locator.contains('\0') {
        return Err(invalid("invalid opaque tool result locator"));
    }
    let Some(ns_id) =
        crate::namespace::find_owner_id(c, &scope.namespace.owner, &scope.namespace.session)?
    else {
        return Ok(None);
    };
    let exact: Option<u64> = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        reader
            .by_id(locator)?
            .filter(|e| e.0.result_source == 1 && e.sequence() <= cut.through_sequence)
            .map(|e| e.sequence())
    } else {
        c.query_row("SELECT sequence FROM agent_session_history WHERE namespace_id=? AND result_source=1 AND fact_id=? AND sequence<=?",params![ns_id,locator,bind_u64(cut.through_sequence)?],|r|read_u64(r,0)).optional()?
    };
    let sequence = if let Some(exact) = exact {
        exact
    } else {
        let upper = locator.char_indices().rev().find_map(|(offset, last)| {
            let mut next = last as u32 + 1;
            while next <= 0x10ffff && char::from_u32(next).is_none() {
                next += 1;
            }
            char::from_u32(next).map(|next| {
                let mut bound = locator[..offset].to_owned();
                bound.push(next);
                bound
            })
        });
        let rows: Vec<u64> = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
            reader
                .range(0, cut.through_sequence, false, 2, |e| {
                    e.0.result_source == 1 && e.0.fact_id.starts_with(locator)
                })?
                .iter()
                .map(|e| e.sequence())
                .collect()
        } else {
            c.prepare_cached("SELECT sequence FROM agent_session_history WHERE namespace_id=? AND result_source=1 AND fact_id>=? AND (?3 IS NULL OR fact_id<?3) AND sequence<=?4 ORDER BY fact_id LIMIT 2")?.query_map(params![ns_id,locator,upper,bind_u64(cut.through_sequence)?],|r|read_u64(r,0))?.collect::<Result<_,_>>()?
        };
        match rows.as_slice() {
            [] => return Ok(None),
            [only] => *only,
            _ => {
                return Err(invalid(
                    "ambiguous tool result locator in this fixed session cut",
                ));
            }
        }
    };
    let item = item(c, &scope.namespace, cut, sequence)?.ok_or_else(|| {
        invalid("tool result source index missing; explicit history rebuild required")
    })?;
    if !result_source(&item.recorded.fact) {
        return Err(invalid(
            "tool result index does not reference an original retained result fact",
        ));
    }
    let (use_id, _) =
        maka_agent_facts::tool_call::fact_tool_use_id(item.recorded.run, &item.recorded.fact)
            .ok_or_else(|| invalid("tool result has no original tool identity"))?;
    let starts: Vec<u64> = if let Some(reader) = ArchiveReader::open(c, ns_id.as_i64())? {
        let run = item.recorded.run.to_string();
        let attempt = item.scope.attempt.map(|a| a.to_string());
        reader
            .range(0, item.sequence - 1, false, 2, |e| {
                e.0.run == run
                    && e.0.attempt == attempt
                    && e.0.tool_use_id.as_ref() == Some(&use_id)
                    && e.0.tool_start == 1
            })?
            .iter()
            .map(|e| e.sequence())
            .collect()
    } else {
        c.prepare_cached(
            "SELECT sequence FROM agent_session_history
             WHERE namespace_id=? AND run=? AND attempt IS ? AND tool_use_id=?
               AND tool_start=1 AND sequence<? ORDER BY sequence LIMIT 2",
        )?
        .query_map(
            params![
                ns_id,
                item.recorded.run.to_string(),
                item.scope.attempt.map(|id| id.to_string()),
                use_id,
                bind_u64(item.sequence)?,
            ],
            |row| read_u64(row, 0),
        )?
        .collect::<Result<_, _>>()?
    };
    let start = match starts.as_slice() {
        [start] => *start,
        [] => return Err(invalid("original archived tool call missing")),
        _ => return Err(invalid("conflicting original archived tool calls")),
    };
    let original = self::item(c, &scope.namespace, cut, start)?
        .ok_or_else(|| invalid("original archived tool call missing"))?;
    let tool_name = match original.recorded.fact {
        Fact::ModelObserved {
            part: maka_agent_facts::model::ModelPart::ToolCall { call },
            ..
        } => call.name,
        Fact::Cell {
            event: maka_agent_facts::cells::CellEvent::ChildPrepared { name, .. },
        } => name,
        Fact::ExternalEffect {
            event:
                maka_agent_facts::external_effects::ExternalEffectEvent::Prepared { key, descriptor },
        } => {
            crate::external_effects::read_descriptor(c, original.recorded.run, &key, &descriptor)?
                .name
        }
        _ => return Err(invalid("archive source is not an original tool call")),
    };
    Ok(Some(ToolResultSource { item, tool_name }))
}

pub(super) fn verify_single_run_tail(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    after_cut_sequence: u64,
    run: RunId,
    boundary: &HistoryCut,
) -> Result<bool, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(false);
    };
    if boundary.owner != history.owner
        || boundary.session != history.session
        || boundary.through_sequence == 0
        || boundary.through_sequence > cut.through_sequence
    {
        return Ok(false);
    }
    let has_other_run: bool = c
        .prepare_cached(
            "SELECT EXISTS(
                SELECT 1 FROM agent_session_history
                WHERE namespace_id=? AND sequence>? AND sequence<=? AND run!=?
                LIMIT 1
            )",
        )?
        .query_row(
            params![
                ns_id,
                bind_u64(after_cut_sequence)?,
                bind_u64(cut.through_sequence)?,
                run.to_string()
            ],
            |row| row.get(0),
        )?;
    if has_other_run {
        return Ok(false);
    }
    let digest: Option<String> = c
        .prepare_cached(
            "SELECT prefix_digest FROM agent_session_history
             WHERE namespace_id=? AND sequence=?",
        )?
        .query_row(params![ns_id, bind_u64(boundary.through_sequence)?], |r| {
            read_prefix_digest(r, 0)
        })
        .optional()?;
    Ok(digest.as_deref() == Some(boundary.digest.as_str()))
}

fn query_run_order(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    min_sequence: u64,
    inclusive: bool,
    through_sequence: u64,
) -> Result<std::collections::BTreeMap<u64, (RunId, u64)>, StoreError> {
    let sql = if inclusive {
        "SELECT h.admission_sequence, h.run, MAX(f.revision)
         FROM agent_session_history h
         JOIN agent_facts f ON f.sequence=h.sequence
         WHERE h.namespace_id=? AND h.sequence>=? AND h.sequence<=?
         GROUP BY h.admission_sequence, h.run"
    } else {
        "SELECT h.admission_sequence, h.run, MAX(f.revision)
         FROM agent_session_history h
         JOIN agent_facts f ON f.sequence=h.sequence
         WHERE h.namespace_id=? AND h.sequence>? AND h.sequence<=?
         GROUP BY h.admission_sequence, h.run"
    };
    let mut statement = c.prepare_cached(sql)?;
    let mut rows = statement.query(params![
        ns_id,
        bind_u64(min_sequence)?,
        bind_u64(through_sequence)?
    ])?;
    let mut order = std::collections::BTreeMap::new();
    while let Some(row) = rows.next()? {
        let admission = read_u64(row, 0)?;
        let run: RunId = identity(row.get::<_, String>(1)?)?;
        let max_revision = read_u64(row, 2)?;
        order.insert(admission, (run, max_revision));
    }
    Ok(order)
}

pub(super) fn run_order_after(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    after_sequence: u64,
) -> Result<std::collections::BTreeMap<u64, (RunId, u64)>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(std::collections::BTreeMap::new());
    };
    query_run_order(c, ns_id, after_sequence, false, cut.through_sequence)
}

pub(super) fn latest_compaction_id(
    c: &Connection,
    history: &HistoryNamespace,
) -> Result<Option<FactId>, StoreError> {
    let Some(ns) = crate::namespace::find_id(c, &scope_key(history)?, &history.session)? else {
        return Ok(None);
    };
    if let Some(reader) = ArchiveReader::open(c, ns.as_i64())? {
        return reader
            .range(0, reader.tail_sequence(), true, 1, |e| {
                e.0.kind == "context_compacted"
            })?
            .pop()
            .map(|e| identity(e.0.fact_id))
            .transpose();
    }
    c.prepare_cached(
        "SELECT fact_id FROM agent_session_history INDEXED BY agent_session_history_kind
         WHERE namespace_id=? AND kind='context_compacted'
         AND kind NOT IN ('cell','external_task_observed','external_effect')
         ORDER BY sequence DESC LIMIT 1",
    )?
    .query_row([ns], |r| r.get::<_, String>(0))
    .optional()?
    .map(identity)
    .transpose()
}

pub(super) fn project_base_plan(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
) -> Result<ProjectBasePlan, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(ProjectBasePlan {
            base: ProjectBase::None,
            order: std::collections::BTreeMap::new(),
        });
    };
    let through = bind_u64(cut.through_sequence)?;
    let mut floor_seq: u64 = 0;
    let mut base = ProjectBase::None;

    let compacted: Option<(u64, u32, Vec<u8>, String, String, String)> = c
        .prepare_cached(
            "SELECT h.sequence,f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256,h.run,h.fact_id
             FROM agent_session_history h INDEXED BY agent_session_history_kind
             JOIN agent_facts f ON f.sequence=h.sequence
             JOIN contents b ON b.id=f.body_content_id
             WHERE h.namespace_id=? AND h.kind='context_compacted' AND h.kind NOT IN ('cell','external_task_observed','external_effect') AND h.sequence<=?
             ORDER BY h.sequence DESC LIMIT 1",
        )?
        .query_row(params![ns_id, through], |r| {
            Ok((
                read_u64(r, 0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?;
    if let Some((sequence, version, bytes, digest, run_str, fact_str)) = compacted {
        check_bytes(&bytes, &digest)?;
        let recorded = decode_record(version, &bytes)?;
        let run: RunId = identity(run_str)?;
        let id: FactId = identity(fact_str)?;
        if recorded.run != run || recorded.id != id {
            return Err(invalid(
                "canonical history header identity differs from its original fact",
            ));
        }
        let Fact::ContextCompacted { baseline } = recorded.fact else {
            return Err(invalid(
                "canonical history header kind/locator/namespace differs from its original fact",
            ));
        };
        floor_seq = sequence;
        base = ProjectBase::Compacted {
            sequence,
            id,
            run,
            baseline,
        };
    }

    let non_local: Option<(u64, String)> = c
        .prepare_cached(
            "SELECT h.sequence, h.run
             FROM agent_session_history h INDEXED BY agent_session_history_kind
             JOIN agent_run_specs s ON s.run=h.run
             JOIN contents c ON c.id=s.spec_content_id
             WHERE h.namespace_id=? AND h.kind='run_admitted' AND h.kind NOT IN ('cell','external_task_observed','external_effect')
               AND h.sequence>? AND h.sequence<=?
               AND (h.historical=1 OR json_extract(maka_content_text(c.payload,c.encoding),'$.origin.kind')!='local')
             ORDER BY h.sequence DESC LIMIT 1",
        )?
        .query_row(params![ns_id, bind_u64(floor_seq)?, through], |r| {
            Ok((read_u64(r, 0)?, r.get(1)?))
        })
        .optional()?;
    if let Some((sequence, run_str)) = non_local {
        let run: RunId = identity(run_str)?;
        let source = run_source(c, history, run)?;
        if !matches!(source.spec.origin, RunOrigin::Local) {
            floor_seq = sequence;
            base = if matches!(source.spec.backend, BackendSpec::Historical {}) {
                ProjectBase::Snapshot { sequence, run }
            } else {
                ProjectBase::UnsupportedNonLocal { sequence, run }
            };
        }
    }

    let mut adj_stmt = c.prepare_cached(
        "SELECT h.sequence, h.run, h.step
         FROM agent_session_history h INDEXED BY agent_session_history_kind
         JOIN agent_facts f ON f.sequence=h.sequence
         JOIN contents b ON b.id=f.body_content_id
         WHERE h.namespace_id=? AND h.kind='step_prepared' AND h.kind NOT IN ('cell','external_task_observed','external_effect')
           AND h.sequence>? AND h.sequence<=?
           AND json_array_length(maka_content_text(b.payload,b.encoding),'$.fact.adjudications')>0
         ORDER BY h.sequence DESC",
    )?;
    let adj_candidates: Vec<(u64, String, Option<String>)> = adj_stmt
        .query_map(params![ns_id, bind_u64(floor_seq)?, through], |r| {
            Ok((read_u64(r, 0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    for (sequence, run_str, step_str) in adj_candidates {
        let run: RunId = identity(run_str)?;
        let step_str = step_str.ok_or_else(|| {
            invalid("canonical history header scope differs from its original fact")
        })?;
        let step: StepId = identity(step_str)?;
        let (request, _) = request_preparation(c, history, cut, run, step)?;
        if !request.adjudications.is_empty() {
            floor_seq = sequence;
            base = ProjectBase::Request {
                sequence,
                run,
                request: Box::new(request),
            };
            break;
        }
    }

    let order = query_run_order(c, ns_id, floor_seq, floor_seq > 0, cut.through_sequence)?;
    Ok(ProjectBasePlan { base, order })
}

pub(super) fn runs_replay_batch(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    covered: Option<u64>,
    runs: &[(u64, RunId, u64)],
    byte_budget: usize,
) -> Result<RunReplayBatch, StoreError> {
    let (owner, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(RunReplayBatch {
            entries: Vec::new(),
            consumed: runs.len(),
        });
    };
    const REPLAY_INLINE_LIMIT: u64 = 8 * 1024;
    let through_seq = bind_u64(cut.through_sequence)?;
    let mut entries = Vec::with_capacity(runs.len());
    let mut batch_bytes: usize = 0;
    let mut consumed: usize = 0;

    for &(admission, run, through_rev) in runs {
        if !entries.is_empty() && batch_bytes >= byte_budget {
            break;
        }
        consumed += 1;
        let after = match covered {
            Some(cov) if admission <= cov => {
                let bound = cov.min(cut.through_sequence);
                let run_str = run.to_string();
                let mut stmt = c.prepare_cached(RUNS_REPLAY_COVERED_REV_SQL)?;
                let rev: Option<i64> =
                    stmt.query_row(params![ns_id, run_str, bind_u64(bound)?], |row| row.get(0))?;
                match rev {
                    Some(v) => {
                        u64::try_from(v).map_err(|_| invalid("negative revision in history"))?
                    }
                    None => 0,
                }
            }
            _ => 0,
        };
        if after >= through_rev {
            continue;
        }
        let source = run_source(c, history, run)?;
        if source.admission_sequence > cut.through_sequence {
            return Err(invalid("Run was not admitted within the captured cut"));
        }
        if matches!(source.spec.backend, BackendSpec::Historical {}) {
            continue;
        }
        let include_input = !covered.is_some_and(|cov| admission <= cov);
        let mut view = crate::fold::RunView::admitted(run, source.spec.clone())?;
        let mut facts = Vec::new();
        let mut tool_calls = std::collections::BTreeMap::new();
        let mut seen_tool_calls = std::collections::BTreeSet::new();
        let mut step_requests = Vec::new();
        let mut attempt_steps = std::collections::HashMap::<ModelAttemptId, StepId>::new();
        let mut thinking_steps = std::collections::HashSet::<StepId>::new();
        {
            let mut stmt = c.prepare_cached(
                "SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256
                 FROM agent_facts f
                 JOIN contents b ON b.id=f.body_content_id
                 WHERE f.run=? AND f.sequence<=?
                 ORDER BY f.revision",
            )?;
            let mut rows = stmt.query(params![run.to_string(), through_seq])?;
            while let Some(row) = rows.next()? {
                let bytes: Vec<u8> = row.get(1)?;
                let digest: String = row.get(2)?;
                if content_digest(&bytes) != digest {
                    return Err(invalid("canonical history bytes corrupt"));
                }
                let record = decode_record(row.get(0)?, &bytes)?;
                batch_bytes = batch_bytes
                    .saturating_add(bytes.len())
                    .saturating_add(std::mem::size_of::<RecordedFact>());
                view.apply(&record)?;
                match &record.fact {
                    Fact::StepPrepared { step, request, .. } => {
                        step_requests.push((*step, request.clone()));
                    }
                    Fact::ModelAttemptPrepared { attempt, step } => {
                        attempt_steps.insert(*attempt, *step);
                    }
                    Fact::ModelObserved {
                        attempt,
                        part: maka_agent_facts::model::ModelPart::ToolCall { call },
                        ..
                    } => {
                        let key = ToolKey {
                            attempt: *attempt,
                            call: call.id.clone(),
                        };
                        if !seen_tool_calls.insert(key.clone()) {
                            tool_calls.remove(&key);
                        } else {
                            tool_calls.insert(key, call.clone());
                        }
                    }
                    Fact::ModelObserved {
                        attempt,
                        part:
                            maka_agent_facts::model::ModelPart::Text {
                                text_kind: maka_agent_facts::model::TextKind::Thinking,
                                ..
                            },
                        ..
                    } => {
                        if let Some(&step) = attempt_steps.get(attempt) {
                            thinking_steps.insert(step);
                        }
                    }
                    _ => {}
                }
                facts.push(record);
            }
        }
        let mut content = RunContentAtCut::new_checked(
            c,
            owner.clone(),
            &history.session,
            cut.through_sequence,
            run,
        )?;
        let input_bytes = if include_input {
            let bytes = content.read_bytes(&view.spec.input)?;
            batch_bytes = batch_bytes.saturating_add(bytes.len());
            Some(bytes)
        } else {
            None
        };
        let mut steps = std::collections::BTreeMap::new();
        for (step, request_ref) in step_requests {
            let spec: RequestSpec = owned_metadata(c, run, &request_ref)?;
            if spec.schema_version != SCHEMA_VERSION || spec.step != step {
                return Err(invalid("request original schema/Step differs"));
            }
            let need_frozen =
                spec.accounting.purpose == maka_agent_facts::context::ModelPurpose::Main;
            let need_provenance = thinking_steps.contains(&step);
            let step_bytes = if need_frozen {
                usize::try_from(spec.request.bytes).unwrap_or(usize::MAX)
            } else {
                0
            }
            .saturating_add(if need_provenance {
                usize::try_from(spec.provenance.bytes).unwrap_or(usize::MAX)
            } else {
                0
            });
            if batch_bytes.saturating_add(step_bytes) > byte_budget {
                continue;
            }
            let frozen_bytes = if need_frozen {
                let bytes = content.read_bytes(&spec.request)?;
                batch_bytes = batch_bytes.saturating_add(bytes.len());
                Some(bytes)
            } else {
                None
            };
            let provenance_bytes = if need_provenance {
                let bytes = content.read_bytes(&spec.provenance)?;
                batch_bytes = batch_bytes.saturating_add(bytes.len());
                Some(bytes)
            } else {
                None
            };
            steps.insert(
                step,
                RunReplayStep {
                    protocol: spec.protocol,
                    protocol_version: spec.protocol_version,
                    purpose: spec.accounting.purpose,
                    model_id: spec.accounting.model_id,
                    steering: spec.steering,
                    frozen_bytes,
                    provenance_bytes,
                },
            );
        }
        let mut inline_contents =
            std::collections::BTreeMap::<ContentRef, std::sync::Arc<[u8]>>::new();
        for fact in &facts {
            if fact.revision <= after {
                continue;
            }
            if let Fact::ToolResultAccepted { result, .. } = &fact.fact
                && result.bytes <= REPLAY_INLINE_LIMIT
                && batch_bytes.saturating_add(result.bytes as usize) <= byte_budget
                && !inline_contents.contains_key(result)
                && let Ok(bytes) = content.read_bytes(result)
            {
                let inner_ref = serde_json::from_slice::<maka_agent_facts::tool_output::AcceptedToolResult>(&bytes)
                    .ok()
                    .and_then(|accepted| match accepted {
                        maka_agent_facts::tool_output::AcceptedToolResult::Local { result }
                        | maka_agent_facts::tool_output::AcceptedToolResult::Host { result }
                        | maka_agent_facts::tool_output::AcceptedToolResult::Operation {
                            result: Some(result),
                            ..
                        } => Some(result),
                        maka_agent_facts::tool_output::AcceptedToolResult::ObservedOperation {
                            reply,
                        } => maka_agent_facts::operation::result_reference(&reply).cloned(),
                        maka_agent_facts::tool_output::AcceptedToolResult::RecoveredCell {
                            evidence:
                                maka_agent_facts::tool_output::CellFinalEvidence::Completed {
                                    result,
                                },
                            ..
                        } => Some(result),
                        maka_agent_facts::tool_output::AcceptedToolResult::RecoveredCell {
                            evidence:
                                maka_agent_facts::tool_output::CellFinalEvidence::Interrupted {
                                    report,
                                },
                            ..
                        } => Some(report),
                        _ => None,
                    });
                batch_bytes = batch_bytes.saturating_add(bytes.len());
                inline_contents.insert(result.clone(), std::sync::Arc::from(bytes));
                if let Some(inner) = inner_ref
                    && inner.bytes <= REPLAY_INLINE_LIMIT
                    && batch_bytes.saturating_add(inner.bytes as usize) <= byte_budget
                    && !inline_contents.contains_key(&inner)
                    && let Ok(inner_bytes) = content.read_bytes(&inner)
                {
                    batch_bytes = batch_bytes.saturating_add(inner_bytes.len());
                    inline_contents.insert(inner, std::sync::Arc::from(inner_bytes));
                }
            }
        }
        entries.push(RunReplayEntry {
            run,
            after_revision: after,
            view,
            facts,
            input_bytes,
            tool_calls,
            steps,
            inline_contents,
        });
    }
    Ok(RunReplayBatch { entries, consumed })
}

pub(super) fn recent_runs_before(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    before_sequence: Option<u64>,
    limit: u32,
) -> Result<Vec<(u64, RunId, Option<maka_agent_facts::durable::Terminal>)>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(Vec::new());
    };
    let through = bind_u64(cut.through_sequence)?;
    let before = before_sequence.map(bind_u64).transpose()?;
    let mut stmt = c.prepare_cached(
        "SELECT h.sequence, h.run, r.terminal
         FROM agent_session_history h INDEXED BY agent_session_history_kind
         LEFT JOIN agent_runs r ON r.run = h.run
         WHERE h.namespace_id = ?1
           AND h.kind = 'run_admitted'
           AND h.kind NOT IN ('cell', 'external_task_observed', 'external_effect')
           AND h.sequence <= ?2
           AND (?3 IS NULL OR h.sequence < ?3)
         ORDER BY h.sequence DESC
         LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![ns_id, through, before, i64::from(limit)])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let seq = read_u64(row, 0)?;
        let run: RunId = identity(row.get::<_, String>(1)?)?;
        let terminal: Option<maka_agent_facts::durable::Terminal> = row
            .get::<_, Option<String>>(2)?
            .map(|raw| serde_json::from_str(&raw))
            .transpose()?;
        out.push((seq, run, terminal));
    }
    Ok(out)
}

fn ensure_run_in_namespace(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    run: RunId,
    through: i64,
) -> Result<bool, StoreError> {
    c.prepare_cached(
        "SELECT 1
         FROM agent_session_history h INDEXED BY agent_session_history_run
         WHERE h.run = ?1
           AND h.namespace_id = ?2
           AND h.kind = 'run_admitted'
           AND h.kind NOT IN ('cell', 'external_task_observed', 'external_effect')
           AND h.sequence <= ?3
         LIMIT 1",
    )?
    .query_row(params![run.to_string(), ns_id, through], |_| Ok(()))
    .optional()
    .map(|found| found.is_some())
    .map_err(StoreError::from)
}

pub(super) fn run_prepared_sequences(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
) -> Result<Vec<u64>, StoreError> {
    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(Vec::new());
    };
    let through = bind_u64(cut.through_sequence)?;
    let mut stmt = c.prepare_cached(
        "SELECT h.sequence
         FROM agent_session_history h INDEXED BY agent_session_history_run
         WHERE h.run = ?1
           AND h.namespace_id = ?2
           AND h.kind IN ('step_prepared', 'external_task_prepared')
           AND h.kind NOT IN ('cell', 'external_task_observed', 'external_effect')
           AND h.sequence <= ?3
         ORDER BY h.sequence ASC",
    )?;
    let mut rows = stmt.query(params![run.to_string(), ns_id, through])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(read_u64(row, 0)?);
    }
    Ok(out)
}

pub(super) fn run_last_main_model_reply(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
) -> Result<Option<String>, StoreError> {
    use maka_agent_facts::{
        accounting::Outcome,
        durable::{Fact, ModelAttemptId, StepId},
        model::{ModelPart, TextKind},
    };
    use std::collections::{HashMap, HashSet};

    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let through = bind_u64(cut.through_sequence)?;
    if !ensure_run_in_namespace(c, ns_id, run, through)? {
        return Ok(None);
    }
    let run_str = run.to_string();

    // Resolve Main-purpose step IDs in one query so multi-step runs never incur N+1 request loads.
    let main_steps: HashSet<StepId> = {
        let mut stmt = c.prepare_cached(
            "SELECT r.step
             FROM agent_request_specs r
             JOIN contents c ON c.id = r.content_id
             WHERE r.run = ?1
               AND json_extract(maka_content_text(c.payload, c.encoding), '$.accounting.purpose') = 'main'",
        )?;
        let mut rows = stmt.query([&run_str])?;
        let mut steps = HashSet::new();
        while let Some(row) = rows.next()? {
            steps.insert(identity(row.get::<_, String>(0)?)?);
        }
        steps
    };
    if main_steps.is_empty() {
        return Ok(None);
    }

    let mut proactive_attempts = HashSet::<ModelAttemptId>::new();
    let mut attempt_steps = HashMap::<ModelAttemptId, StepId>::new();
    let mut succeeded_attempts = HashSet::<ModelAttemptId>::new();
    let mut failed_attempts = HashSet::<ModelAttemptId>::new();
    let mut text_by_attempt: Vec<(ModelAttemptId, Vec<String>)> = Vec::new();
    let mut index_by_attempt = HashMap::<ModelAttemptId, usize>::new();

    let mut stmt = c.prepare_cached(
        "SELECT f.schema_version, maka_content_bytes(b.payload, b.encoding), b.content_sha256
         FROM agent_session_history h INDEXED BY agent_session_history_run
         JOIN agent_facts f ON f.sequence = h.sequence
         JOIN contents b ON b.id = f.body_content_id
         WHERE h.run = ?1
           AND h.namespace_id = ?2
           AND h.kind IN ('model_attempt_prepared', 'proactive_summary_prepared', 'model_observed', 'model_closed', 'model_interrupted')
           AND h.kind NOT IN ('cell', 'external_task_observed', 'external_effect')
           AND h.sequence <= ?3
         ORDER BY h.sequence ASC",
    )?;
    let mut rows = stmt.query(params![&run_str, ns_id, through])?;
    while let Some(row) = rows.next()? {
        let version: u32 = row.get(0)?;
        let bytes: Vec<u8> = row.get(1)?;
        let digest: String = row.get(2)?;
        check_bytes(&bytes, &digest)?;
        let recorded = decode_record(version, &bytes)?;
        match recorded.fact {
            Fact::ProactiveSummaryPrepared { attempt, .. } => {
                proactive_attempts.insert(attempt);
            }
            Fact::ModelAttemptPrepared { attempt, step } => {
                attempt_steps.insert(attempt, step);
            }
            Fact::ModelClosed {
                attempt, outcome, ..
            } => {
                if outcome == Outcome::Success {
                    succeeded_attempts.insert(attempt);
                } else {
                    failed_attempts.insert(attempt);
                }
            }
            Fact::ModelInterrupted { attempt, .. } => {
                failed_attempts.insert(attempt);
            }
            Fact::ModelObserved {
                attempt,
                part:
                    ModelPart::Text {
                        text_kind: TextKind::Text,
                        text,
                        ..
                    },
                ..
            } => {
                let rendered = text.chunks().collect::<String>();
                let rendered = rendered.trim();
                if !rendered.is_empty() {
                    if let Some(&idx) = index_by_attempt.get(&attempt) {
                        text_by_attempt[idx].1.push(rendered.to_owned());
                    } else {
                        let idx = text_by_attempt.len();
                        index_by_attempt.insert(attempt, idx);
                        text_by_attempt.push((attempt, vec![rendered.to_owned()]));
                    }
                }
            }
            _ => {}
        }
    }

    // Keep only the final qualifying Main attempt so multi-step runs preserve their closing answer.
    for (attempt, parts) in text_by_attempt.into_iter().rev() {
        if proactive_attempts.contains(&attempt)
            || (!succeeded_attempts.contains(&attempt) && failed_attempts.contains(&attempt))
        {
            continue;
        }
        if attempt_steps
            .get(&attempt)
            .is_some_and(|step| main_steps.contains(step))
        {
            return Ok(Some(parts.join("\n\n")));
        }
    }
    Ok(None)
}

pub(super) fn run_last_external_reply(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    run: RunId,
    max_tail_bytes: usize,
) -> Result<Option<String>, StoreError> {
    use maka_agent_facts::{
        durable::{ExternalTaskId, Fact, Terminal},
        executor,
    };
    use std::collections::HashSet;

    const PAGE_LIMIT: i64 = 256;

    let (_, Some(ns_id)) = resolve_cut(c, history, cut)? else {
        return Ok(None);
    };
    let through = bind_u64(cut.through_sequence)?;
    if !ensure_run_in_namespace(c, ns_id, run, through)? {
        return Ok(None);
    }
    let run_str = run.to_string();

    let mut completed_tasks = HashSet::<ExternalTaskId>::new();
    let mut failed_tasks = HashSet::<ExternalTaskId>::new();
    let mut target_key: Option<(ExternalTaskId, String)> = None;
    let mut reversed_chunks: Vec<String> = Vec::new();
    let mut seen_non_ws = false;
    let mut effective_bytes = 0usize;
    let mut leading_ws_bytes = 0usize;
    let mut before_revision: Option<i64> = None;

    let mut stmt = c.prepare_cached(
        "SELECT f.revision, f.schema_version, maka_content_bytes(b.payload, b.encoding), b.content_sha256
         FROM agent_facts f
         JOIN contents b ON b.id = f.body_content_id
         WHERE f.run = ?1
           AND f.sequence <= ?2
           AND (?3 IS NULL OR f.revision < ?3)
         ORDER BY f.revision DESC
         LIMIT ?4",
    )?;

    'pages: loop {
        let mut rows = stmt.query(params![&run_str, through, before_revision, PAGE_LIMIT])?;
        let mut count = 0i64;
        let mut last_rev = None;
        while let Some(row) = rows.next()? {
            count += 1;
            let rev: i64 = row.get(0)?;
            last_rev = Some(rev);
            let version: u32 = row.get(1)?;
            let bytes: Vec<u8> = row.get(2)?;
            let digest: String = row.get(3)?;
            check_bytes(&bytes, &digest)?;
            let recorded = decode_record(version, &bytes)?;
            match recorded.fact {
                Fact::ExternalTaskClosed {
                    task,
                    outcome,
                    final_message,
                    ..
                } => {
                    if outcome == Terminal::Completed {
                        completed_tasks.insert(task);
                        if target_key.is_none()
                            && let Some(final_msg) = final_message
                        {
                            target_key = Some((task, final_msg.message_id));
                        }
                    } else {
                        failed_tasks.insert(task);
                    }
                }
                Fact::ExternalTaskObserved {
                    task,
                    output: executor::Output::OutputDelta { message_id, text },
                    ..
                } => {
                    if failed_tasks.contains(&task)
                        || (!completed_tasks.is_empty() && !completed_tasks.contains(&task))
                    {
                        continue;
                    }
                    let matches_target = match &target_key {
                        Some((target_task, target_msg)) => {
                            *target_task == task && *target_msg == message_id
                        }
                        None => {
                            if text.trim().is_empty() {
                                false
                            } else {
                                target_key = Some((task, message_id));
                                true
                            }
                        }
                    };
                    if !matches_target {
                        continue;
                    }
                    if seen_non_ws {
                        let trimmed_start = text.trim_start();
                        if trimmed_start.is_empty() {
                            leading_ws_bytes = leading_ws_bytes.saturating_add(text.len());
                        } else {
                            let lead = text.len() - trimmed_start.len();
                            effective_bytes = effective_bytes
                                .saturating_add(leading_ws_bytes)
                                .saturating_add(trimmed_start.len());
                            leading_ws_bytes = lead;
                        }
                    } else {
                        let trimmed_end = text.trim_end();
                        if !trimmed_end.is_empty() {
                            seen_non_ws = true;
                            let trimmed_both = trimmed_end.trim_start();
                            effective_bytes = trimmed_both.len();
                            leading_ws_bytes = trimmed_end.len() - trimmed_both.len();
                        }
                    }
                    reversed_chunks.push(text);
                    if max_tail_bytes > 0 && effective_bytes > max_tail_bytes {
                        break 'pages;
                    }
                }
                Fact::ExternalTaskAdmitted { task } | Fact::ExternalTaskPrepared { task, .. }
                    if target_key.as_ref().is_some_and(|(t, _)| *t == task)
                        && !reversed_chunks.is_empty() =>
                {
                    break 'pages;
                }
                _ => {}
            }
        }
        if count < PAGE_LIMIT {
            break;
        }
        before_revision = last_rev;
    }

    if reversed_chunks.is_empty() {
        return Ok(None);
    }
    reversed_chunks.reverse();
    let joined = reversed_chunks.concat();
    let trimmed = joined.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

impl SessionHistory {
    pub async fn sync_plan(
        &self,
        previous: Option<&HistoryCut>,
        cut: &HistoryCut,
    ) -> Result<AgentSyncPlanResult, StoreError> {
        self.data
            .query(AgentSyncPlan {
                owner: self.namespace.owner.clone(),
                session: self.namespace.session.clone(),
                through: cut.through_sequence,
                cut: cut.clone(),
                previous: previous
                    .filter(|p| p.owner == cut.owner && p.session == cut.session)
                    .cloned(),
            })
            .await
    }
}
struct AgentSyncPlan {
    owner: RunOwner,
    session: String,
    through: u64,
    cut: HistoryCut,
    previous: Option<HistoryCut>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSyncPlanResult {
    pub earliest: Option<u64>,
    pub latest_run: Option<u64>,
}

impl Query for AgentSyncPlan {
    type Output = AgentSyncPlanResult;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        validate_cut(db, &self.owner, &self.session, &self.cut)?;
        let owner = serde_json::to_string(&self.owner)?;
        let Some(namespace): Option<i64> = db
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![owner, self.session],
                |row| row.get(0),
            )
            .optional()?
        else {
            return Ok(AgentSyncPlanResult {
                earliest: None,
                latest_run: None,
            });
        };
        if let Some(reader) = ArchiveReader::open(db, namespace)? {
            let latest_run = reader
                .range(0, self.through, true, 1, |e| e.0.kind == "run_admitted")?
                .pop()
                .map(|e| e.sequence());
            let mut earliest = None;
            if let Some(previous) = self.previous
                && previous.through_sequence < self.through
                && reader
                    .at(previous.through_sequence)?
                    .is_some_and(|e| e.0.prefix_digest == previous.digest)
            {
                let mut replaced = false;
                reader.range(previous.through_sequence, self.through, false, 1, |e| {
                    replaced |= e.0.historical != 0;
                    let seq = e.0.admission_sequence as u64;
                    earliest = Some(earliest.map_or(seq, |old: u64| old.min(seq)));
                    replaced
                })?;
                if replaced {
                    earliest = None
                }
            }
            return Ok(AgentSyncPlanResult {
                latest_run,
                earliest,
            });
        }
        // Repeats the partial index predicate from 0090_normalize_runtime_storage.sql so SQLite
        // can satisfy INDEXED BY agent_session_history_kind.
        let latest_run: Option<u64> = db
            .prepare_cached(
                "SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_kind
                 WHERE namespace_id=?1 AND kind='run_admitted'
                   AND kind NOT IN ('cell','external_task_observed','external_effect')
                   AND sequence<=?2
                 ORDER BY sequence DESC LIMIT 1",
            )?
            .query_row(params![namespace, self.through], |row| row.get(0))
            .optional()?;

        let earliest = match self.previous {
            Some(previous) if self.through > previous.through_sequence => {
                let prefix = db
                    .query_row(
                        "SELECT prefix_digest FROM agent_session_history
                         WHERE namespace_id=?1 AND sequence=?2",
                        params![namespace, previous.through_sequence],
                        |row| decode_prefix_digest(row.get_ref(0)?),
                    )
                    .optional()?;
                if prefix.as_ref() == Some(&previous.digest) {
                    // New facts can change the projection of their existing Run's earlier rows.
                    // Historical adoptions replace the visible source tree and invalidate its addresses.
                    let (earliest, replaced): (Option<u64>, bool) = db.query_row(
                        "SELECT MIN(admission_sequence),COALESCE(MAX(historical),0)
                         FROM agent_session_history
                         WHERE namespace_id=?1 AND sequence>?2 AND sequence<=?3",
                        params![namespace, previous.through_sequence, self.through],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?;
                    earliest.filter(|_| !replaced)
                } else {
                    None
                }
            }
            _ => None,
        };
        Ok(AgentSyncPlanResult {
            earliest,
            latest_run,
        })
    }
}
