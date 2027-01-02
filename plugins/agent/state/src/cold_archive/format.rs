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
use cache::{ArchiveIdentity, Frame, Key};
use maka_agent_facts::durable::RunId;
use rusqlite::blob::Blob;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    sync::Arc,
};

const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
const TARGET: usize = if MOBILE { 128 << 10 } else { 256 << 10 };
const DICT_MAX: usize = if MOBILE { 64 << 10 } else { 256 << 10 };
const DICT_MIN_INLINE: usize = TARGET * 2;
const LEVEL: i32 = if MOBILE { 3 } else { 6 };
const CODEC_ZSTD: u32 = 1;
const CODEC_ZSTD_DICT: u32 = 2;
const CODEC_DICT: u32 = 3;
const DICT_KEY: u64 = 1;
const MAX_FACT: usize = 32 << 20;
const MAX_FRAME: usize = 2 << 20;
const MAX_INDEX: usize = 512 << 20;
const MAX_AUX: usize = 512 << 20;
const MAX_BLOBS: usize = 2_000_000;
const AUX_INDEX_TARGET: usize = 8 << 10;
const KEY_MASK_60: u64 = (1u64 << 60) - 1;
pub(in crate::cold_archive) const TOOL_META_BASE: u64 = 1u64 << 60;
pub(in crate::cold_archive) const CELL_OWNERS_BASE: u64 = 2u64 << 60;
pub(in crate::cold_archive) const ATTEMPT_STEPS_BASE: u64 = 3u64 << 60;
const CELL_OWNERS_CACHE_TAG: usize = usize::MAX - 6;
const ATTEMPT_STEPS_CACHE_TAG: usize = usize::MAX - 9;
const TOOL_METADATA_CACHE_TAG: usize = usize::MAX - 24;

#[cfg(test)]
pub(super) mod perf_counters {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CELL_OWNER_ROWS: AtomicUsize = AtomicUsize::new(0);
    static TOOL_METADATA_ROWS: AtomicUsize = AtomicUsize::new(0);
    static ATTEMPT_STEP_ROWS: AtomicUsize = AtomicUsize::new(0);
    static AUX_FRAMES_DECOMPRESSED: AtomicUsize = AtomicUsize::new(0);
    static AUX_BYTES_DECOMPRESSED: AtomicUsize = AtomicUsize::new(0);
    static TOTAL_FRAMES_DECOMPRESSED: AtomicUsize = AtomicUsize::new(0);
    static TOTAL_BYTES_DECOMPRESSED: AtomicUsize = AtomicUsize::new(0);

    pub(in crate::cold_archive) fn reset() {
        CELL_OWNER_ROWS.store(0, Ordering::SeqCst);
        TOOL_METADATA_ROWS.store(0, Ordering::SeqCst);
        ATTEMPT_STEP_ROWS.store(0, Ordering::SeqCst);
        AUX_FRAMES_DECOMPRESSED.store(0, Ordering::SeqCst);
        AUX_BYTES_DECOMPRESSED.store(0, Ordering::SeqCst);
        TOTAL_FRAMES_DECOMPRESSED.store(0, Ordering::SeqCst);
        TOTAL_BYTES_DECOMPRESSED.store(0, Ordering::SeqCst);
    }

    pub(super) fn inc_cell_owner_row() {
        CELL_OWNER_ROWS.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn inc_tool_metadata_row() {
        TOOL_METADATA_ROWS.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn inc_attempt_step_row() {
        ATTEMPT_STEP_ROWS.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_frame_decompress(section: usize, raw_bytes: usize) {
        TOTAL_FRAMES_DECOMPRESSED.fetch_add(1, Ordering::Relaxed);
        TOTAL_BYTES_DECOMPRESSED.fetch_add(raw_bytes, Ordering::Relaxed);
        if section == 2 {
            AUX_FRAMES_DECOMPRESSED.fetch_add(1, Ordering::Relaxed);
            AUX_BYTES_DECOMPRESSED.fetch_add(raw_bytes, Ordering::Relaxed);
        }
    }

    pub(in crate::cold_archive) fn counts() -> (usize, usize, usize) {
        (
            CELL_OWNER_ROWS.load(Ordering::SeqCst),
            TOOL_METADATA_ROWS.load(Ordering::SeqCst),
            ATTEMPT_STEP_ROWS.load(Ordering::SeqCst),
        )
    }

    pub(in crate::cold_archive) fn frame_counts() -> (usize, usize, usize, usize) {
        (
            AUX_FRAMES_DECOMPRESSED.load(Ordering::SeqCst),
            AUX_BYTES_DECOMPRESSED.load(Ordering::SeqCst),
            TOTAL_FRAMES_DECOMPRESSED.load(Ordering::SeqCst),
            TOTAL_BYTES_DECOMPRESSED.load(Ordering::SeqCst),
        )
    }
}

fn max_sqlite_blob_bytes(c: &Connection) -> Result<usize, StoreError> {
    let limit = c.limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH)?;
    if limit <= 0 {
        Ok(i32::MAX as usize)
    } else {
        Ok((limit as usize).min(i32::MAX as usize))
    }
}
const HEADER: usize = 40 + 6 * 40 + 16;
const DESC: usize = 44;
const SLOT: usize = 48;
const SLOTS: usize = 2048;
const LARGE: usize = content::SEEKABLE_FRAME_BYTES;
const VIEWS: u64 = 100;
pub(in crate::cold_archive) const IDS: u64 = 1 << 63;

fn cell_owner_key(run: &str, cell: &str) -> u64 {
    CELL_OWNERS_BASE | (wide(&hash(format!("{run}\0{cell}").as_bytes()), 0) & KEY_MASK_60)
}

fn attempt_step_key(run: &str, attempt: &str) -> u64 {
    ATTEMPT_STEPS_BASE | (wide(&hash(format!("{run}\0{attempt}").as_bytes()), 0) & KEY_MASK_60)
}

fn hash(data: &[u8]) -> [u8; 16] {
    Sha256::digest(data)[..16].try_into().unwrap()
}
fn scope(owner: &str, session: &str) -> [u8; 16] {
    hash(format!("{owner}\0{session}").as_bytes())
}
pub(super) fn identity(
    c: &Connection,
    namespace_id: i64,
    generation: i64,
) -> Result<ArchiveIdentity, StoreError> {
    let root_instance_id = c
        .prepare_cached("SELECT maka_root_instance_id()")?
        .query_row([], |r| r.get(0))?;
    Ok(ArchiveIdentity {
        root_instance_id,
        namespace_id,
        generation,
    })
}
fn num(data: &[u8], at: usize) -> usize {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
}
fn wide(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}
fn small(n: usize) -> Result<[u8; 4], StoreError> {
    Ok(u32::try_from(n)
        .map_err(|_| invalid("archive length overflow"))?
        .to_le_bytes())
}
pub(super) enum EncodeOutcome {
    Encoded(Box<EncodedArchive>),
    ExceedsCapacity { reason: &'static str },
}

enum EncodeError {
    Store(StoreError),
    Oversized(&'static str),
}

impl From<StoreError> for EncodeError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for EncodeError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<serde_json::Error> for EncodeError {
    fn from(error: serde_json::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for EncodeError {
    fn from(error: std::io::Error) -> Self {
        Self::Store(error.into())
    }
}

fn ensure_capacity(ok: bool, reason: &'static str) -> Result<(), EncodeError> {
    if ok {
        Ok(())
    } else {
        Err(EncodeError::Oversized(reason))
    }
}

fn check(ok: bool) -> Result<(), StoreError> {
    if ok {
        Ok(())
    } else {
        Err(invalid("invalid MKSA v2 archive"))
    }
}
fn bounds(start: usize, len: usize, total: usize) -> Result<usize, StoreError> {
    start
        .checked_add(len)
        .filter(|end| *end <= total)
        .ok_or_else(|| invalid("archive range out of bounds"))
}
fn id_key(id: &str) -> u64 {
    IDS | wide(&hash(id.as_bytes()), 0)
}
fn digest(s: &str) -> Result<[u8; 32], StoreError> {
    encode_prefix_digest(s)
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    InlineTextFrame,
    LargeSeekable,
    ExternalPin,
}

struct Section {
    file: File,
    directory: Vec<u8>,
    stored: usize,
    raw: usize,
}
impl Section {
    fn new() -> Result<Self, StoreError> {
        Ok(Self {
            file: tempfile::tempfile()?,
            directory: vec![],
            stored: 0,
            raw: 0,
        })
    }
    fn frame(
        &mut self,
        key: u64,
        data: &[u8],
        compressor: &mut zstd::bulk::Compressor<'_>,
    ) -> Result<(), EncodeError> {
        self.frame_with_codec(key, CODEC_ZSTD, data, compressor)
    }
    fn frame_with_codec(
        &mut self,
        key: u64,
        codec: u32,
        data: &[u8],
        compressor: &mut zstd::bulk::Compressor<'_>,
    ) -> Result<(), EncodeError> {
        check(!data.is_empty())?;
        ensure_capacity(data.len() <= MAX_FRAME, "archive frame exceeds size limit")?;
        ensure_capacity(
            self.directory.len() + DESC <= MAX_FRAME,
            "archive section directory exceeds size limit",
        )?;
        let compressed = compressor.compress(data)?;
        ensure_capacity(
            compressed.len() <= MAX_FRAME + 65536,
            "compressed archive frame exceeds size limit",
        )?;
        self.directory.extend(key.to_le_bytes());
        self.directory.extend((self.stored as u64).to_le_bytes());
        self.directory.extend(small(compressed.len())?);
        self.directory.extend(small(data.len())?);
        self.directory.extend(codec.to_le_bytes());
        self.directory.extend(hash(&compressed));
        self.file.write_all(&compressed)?;
        self.stored += compressed.len();
        self.raw += data.len();
        Ok(())
    }
    fn domain<T: Serialize>(
        &mut self,
        key: u64,
        rows: &[T],
        compressor: &mut zstd::bulk::Compressor<'_>,
    ) -> Result<(), EncodeError> {
        let mut buf = Vec::new();
        for row in rows {
            serde_json::to_writer(&mut buf, row)?;
            buf.push(b'\n');
            if buf.len() >= TARGET {
                self.frame(key, &buf, compressor)?;
                buf.clear();
            }
        }
        if !buf.is_empty() {
            self.frame(key, &buf, compressor)?
        }
        Ok(())
    }
}

pub(super) struct EncodedArchive {
    header: Vec<u8>,
    sections: [Section; 6],
    pins: Vec<(String, i64)>,
    pub generation: i64,
    pub uncompressed_bytes: i64,
    pub compressed_bytes: i64,
}

impl EncodedArchive {
    pub fn publish(&self, c: &Connection, ns: i64) -> Result<(), StoreError> {
        let mut out = c.blob_open("main", "agent_session_archives", "payload", ns, false)?;
        out.write_all(&self.header)?;
        for section in &self.sections {
            out.write_all(&small(section.directory.len())?)?;
            out.write_all(&section.directory)?;
            let mut input = &section.file;
            input.rewind()?;
            check(std::io::copy(&mut input, &mut out)? == section.stored as u64)?;
        }
        out.close()?;
        let mut pin = c.prepare_cached(
            "INSERT INTO agent_archive_content_pins(namespace_id,content_id)
             SELECT ?1,id FROM contents
             WHERE content_sha256=?2 AND COALESCE(logical_bytes,length(payload))=?3",
        )?;
        for (sha, len) in &self.pins {
            check(pin.execute(params![ns, sha, len])? == 1)?;
        }
        cache::invalidate(identity(c, ns, self.generation)?);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Entry(pub HistoryRow, pub FactRow);
impl Entry {
    pub fn sequence(&self) -> u64 {
        self.0.sequence as u64
    }
    pub fn version(&self) -> Result<u32, StoreError> {
        u32::try_from(self.1.schema_version).map_err(|_| invalid("bad archive schema"))
    }
}

fn index(
    m: &SessionArchiveMeta,
    section: &mut Section,
    compressor: &mut zstd::bulk::Compressor<'_>,
) -> Result<(), EncodeError> {
    check(m.facts.len() == m.history.len())?;
    let mut ids = Vec::new();
    let mut buf = Vec::new();
    let mut prior = 0;
    for (h, f) in m.history.iter().zip(&m.facts) {
        check(
            h.sequence > prior
                && f.sequence == h.sequence
                && f.id == h.fact_id
                && h.run == f.run
                && h.admission_sequence > 0
                && h.admission_sequence <= h.sequence
                && f.revision > 0,
        )?;
        prior = h.sequence;
        ids.push((id_key(&f.id), f.sequence));
        buf.extend(h.sequence.to_le_bytes());
        buf.extend(h.admission_sequence.to_le_bytes());
        buf.extend(f.revision.to_le_bytes());
        buf.extend(f.at.to_le_bytes());
        buf.extend(f.schema_version.to_le_bytes());
        buf.extend(f.body_blob.to_le_bytes());
        buf.extend(digest(&h.prefix_digest)?);
        for flag in [
            h.tool_start,
            h.opening_message,
            h.result_source,
            h.historical,
        ] {
            check(matches!(flag, 0 | 1))?;
            buf.push(flag as u8);
        }
        let start = buf.len();
        buf.extend([0; 4]);
        serde_json::to_writer(
            &mut buf,
            &(
                &h.run,
                &h.fact_id,
                &h.kind,
                &h.step,
                &h.attempt,
                &h.tool_use_id,
                &h.tool_name,
            ),
        )?;
        let size = small(buf.len() - start - 4)?;
        buf[start..start + 4].copy_from_slice(&size);
        if buf.len() >= TARGET {
            section.frame(prior as u64, &buf, compressor)?;
            buf.clear()
        }
        ensure_capacity(
            section.raw.saturating_add(buf.len()) <= MAX_INDEX,
            "archive history index exceeds size limit",
        )?;
    }
    if !buf.is_empty() {
        section.frame(prior as u64, &buf, compressor)?;
    }
    ids.sort_unstable();
    for page in ids.chunks(8192) {
        buf.clear();
        for (id, seq) in page {
            buf.extend(id.to_le_bytes());
            buf.extend(seq.to_le_bytes());
        }
        section.frame(page.last().unwrap().0, &buf, compressor)?;
    }
    ensure_capacity(
        section.raw <= MAX_INDEX,
        "archive history index exceeds size limit",
    )
}

fn access_index(
    aux: &mut Section,
    m: &SessionArchiveMeta,
    keys: &[u64],
    compressor: &mut zstd::bulk::Compressor<'_>,
) -> Result<(), EncodeError> {
    let cuts: HashMap<_, _> = m
        .history_content_refs
        .iter()
        .map(|r| ((r.run.as_str(), r.blob), r.first_sequence as u64))
        .collect();
    let mut entries = Vec::new();
    for (run, blob) in m
        .content_pins
        .iter()
        .map(|p| (&p.run, p.blob))
        .chain(m.facts.iter().map(|f| (&f.run, f.body_blob)))
    {
        let run_idx = m
            .runs
            .binary_search(run)
            .map_err(|_| invalid("missing archive run"))?;
        let key = *keys
            .get(blob as usize)
            .ok_or_else(|| invalid("missing archive content"))?;
        let first = cuts.get(&(run.as_str(), blob)).copied().unwrap_or(u64::MAX);
        entries.push((key, run_idx as u32, blob, first));
    }
    entries.sort_unstable();
    entries.dedup();
    let mut buf = Vec::new();
    for page in entries.chunks(TARGET / 24) {
        buf.clear();
        for (key, run, blob, first) in page {
            buf.extend(key.to_le_bytes());
            buf.extend(run.to_le_bytes());
            buf.extend(blob.to_le_bytes());
            buf.extend(first.to_le_bytes());
        }
        aux.frame(page.last().unwrap().0, &buf, compressor)?;
    }
    Ok(())
}

macro_rules! domains {
    ($action:ident, $io:ident, $meta:ident) => {
        $action!(
            $io, $meta,
            0 => runs,
            1 => history_content_refs,
            2 => content_pins,
            3 => request_specs,
            4 => model_items,
            5 => answer_parts,
            6 => cells,
            7 => steps,
            8 => attempts,
            9 => attempt_ids,
            10 => tools,
            11 => approvals,
            12 => blockers,
            13 => waits,
            14 => operation_pins,
            15 => external_effects,
            16 => external_publications,
            17 => external_publication_items,
            18 => external_steering,
            19 => continuation_successors,
            20 => diagnostics,
            21 => diagnostic_coverage,
            22 => artifact_run_bindings,
            23 => snapshot_adoptions
        )
    };
}
macro_rules! write_domains {
    ($io:ident,$m:ident,$($key:literal => $field:ident),*)=>{{ $($io.0.domain($key,&$m.$field,$io.1)?;)* }};
}
macro_rules! read_domains {
    ($reader:ident,$m:ident,$($key:literal => $field:ident),*)=>{{ $($m.$field=$reader.domain(2,$key)?;)* }};
}

pub(super) fn load_or_replay_run_view_status(
    c: &Connection,
    run: RunId,
) -> Result<(crate::fold::RunView, Option<usize>), StoreError> {
    match crate::sql::load(c, run, &[], false) {
        Ok(view) => Ok((view, None)),
        Err(StoreError::InvalidTransition(_)) => {
            let (spec, _) = crate::sql::spec(c, run)?;
            let mut view = crate::fold::RunView::admitted(run, spec)?;
            let mut utterances = 0usize;
            let mut stmt = c.prepare_cached(
                "SELECT f.schema_version, maka_content_bytes(b.payload, b.encoding), b.content_sha256
                 FROM agent_facts f JOIN contents b ON b.id=f.body_content_id
                 WHERE f.run=?1 ORDER BY f.revision",
            )?;
            let mut rows = stmt.query([run.to_string()])?;
            while let Some(row) = rows.next()? {
                let ver: u32 = row.get(0)?;
                let bytes: Vec<u8> = row.get(1)?;
                let digest: String = row.get(2)?;
                crate::session_history::check_bytes(&bytes, &digest)?;
                let record: maka_agent_facts::durable::RecordedFact =
                    serde_json::from_slice(&bytes)?;
                if ver != maka_agent_facts::durable::SCHEMA_VERSION
                    || record.schema_version != maka_agent_facts::durable::SCHEMA_VERSION
                {
                    return Err(invalid("unsupported canonical fact schema version"));
                }
                utterances += usize::from(matches!(
                    record.fact,
                    maka_agent_facts::durable::Fact::CallUtterance(_)
                ));
                view.apply(&record)?;
            }
            Ok((view, Some(utterances)))
        }
        Err(error) => Err(error),
    }
}

fn load_or_replay_run_view(c: &Connection, run: RunId) -> Result<crate::fold::RunView, StoreError> {
    load_or_replay_run_view_status(c, run).map(|(view, _)| view)
}

fn build_session_dict(
    c: &Connection,
    inline_samples: &[(i64, usize)],
) -> Result<Vec<u8>, StoreError> {
    if inline_samples.is_empty() {
        return Ok(Vec::new());
    }
    const MAX_SAMPLES: usize = 64;
    let take = inline_samples.len().min(MAX_SAMPLES);
    let per_sample = (DICT_MAX / take).clamp(1024, 8192);
    let mut dict = Vec::with_capacity(DICT_MAX);
    let mut seen = std::collections::HashSet::with_capacity(take);
    for k in 0..take {
        let idx = (k * inline_samples.len()) / take;
        let (cid, len) = inline_samples[idx];
        if !seen.insert(cid) {
            continue;
        }
        let remaining = DICT_MAX.saturating_sub(dict.len());
        if remaining < 256 {
            break;
        }
        let want = len.min(per_sample).min(remaining);
        let start = dict.len();
        content::open_by_id(c, cid)?
            .take(want as u64)
            .read_to_end(&mut dict)?;
        if dict.len() == start {
            continue;
        }
    }
    if dict.len() < 4096 {
        dict.clear();
    }
    Ok(dict)
}

pub(super) fn encode(
    c: &Connection,
    m: &SessionArchiveMeta,
    cids: &[i64],
    generation: i64,
) -> Result<EncodeOutcome, StoreError> {
    match encode_inner(c, m, cids, generation) {
        Ok(encoded) => Ok(EncodeOutcome::Encoded(Box::new(encoded))),
        Err(EncodeError::Oversized(reason)) => Ok(EncodeOutcome::ExceedsCapacity { reason }),
        Err(EncodeError::Store(error)) => Err(error),
    }
}

fn encode_inner(
    c: &Connection,
    m: &SessionArchiveMeta,
    cids: &[i64],
    generation: i64,
) -> Result<EncodedArchive, EncodeError> {
    check(generation > 0)?;
    ensure_capacity(cids.len() <= MAX_BLOBS, "archive blob count exceeds limit")?;
    let mut compressor = zstd::bulk::Compressor::new(LEVEL)?;
    let [
        mut history,
        mut directory,
        mut aux,
        mut text,
        mut large,
        mut manifest,
    ] = [
        Section::new()?,
        Section::new()?,
        Section::new()?,
        Section::new()?,
        Section::new()?,
        Section::new()?,
    ];
    index(m, &mut history, &mut compressor)?;
    {
        let io = (&mut aux, &mut compressor);
        domains!(write_domains, io, m);
    }
    {
        let mut views_buf = Vec::new();
        let mut last_idx = 0u64;
        for (i, run) in m.runs.iter().enumerate() {
            let id: RunId = serde_json::from_value(serde_json::Value::String(run.clone()))?;
            let view = load_or_replay_run_view(c, id)?;
            let encoded = serde_json::to_vec(&view)?;
            let entry_len = 8 + encoded.len();
            if !views_buf.is_empty() && views_buf.len() + entry_len > TARGET {
                aux.frame(VIEWS + last_idx, &views_buf, &mut compressor)?;
                views_buf.clear();
            }
            views_buf.extend(small(i)?);
            views_buf.extend(small(encoded.len())?);
            views_buf.extend(&encoded);
            last_idx = i as u64;
        }
        if !views_buf.is_empty() {
            aux.frame(VIEWS + last_idx, &views_buf, &mut compressor)?;
        }
    }
    // Key-indexed auxiliary lookup tables (strictly ascending frame keys below IDS):
    // 1) tool_metadata: key = TOOL_META_BASE | last_sequence
    {
        let metadata = c
            .prepare_cached(
                "SELECT m.sequence,m.is_error,m.image,m.images,m.external_settlement
             FROM agent_session_history h JOIN agent_history_tool_metadata m USING(sequence)
             WHERE h.namespace_id=? ORDER BY h.sequence",
            )?
            .query_map([crate::namespace::find_id(c, &m.owner, &m.session)?], |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    (
                        r.get::<_, bool>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, u32>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut buf = Vec::new();
        let mut last_key = 0u64;
        for row in &metadata {
            check(row.0 <= KEY_MASK_60)?;
            let key = TOOL_META_BASE | row.0;
            if !buf.is_empty() && buf.len() >= AUX_INDEX_TARGET {
                aux.frame(last_key, &buf, &mut compressor)?;
                buf.clear();
            }
            serde_json::to_writer(&mut buf, row)?;
            buf.push(b'\n');
            last_key = key;
        }
        if !buf.is_empty() {
            aux.frame(last_key, &buf, &mut compressor)?;
        }
    }
    // 2) cell_owners: lightweight (run, cell) -> CellOwner index, key = CELL_OWNERS_BASE | hash60
    {
        #[derive(Deserialize)]
        struct CellViewOwnerOnly {
            owner: maka_agent_facts::cells::CellOwner,
        }
        let mut entries: Vec<(u64, &str, &str, maka_agent_facts::cells::CellOwner)> =
            Vec::with_capacity(m.cells.len());
        for cell in &m.cells {
            let Some(run) = cell.run.as_deref() else {
                continue;
            };
            let view: CellViewOwnerOnly = serde_json::from_str(&cell.body)?;
            entries.push((
                cell_owner_key(run, &cell.cell),
                run,
                cell.cell.as_str(),
                view.owner,
            ));
        }
        entries.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(b.1))
                .then_with(|| a.2.cmp(b.2))
        });
        let mut buf = Vec::new();
        let mut last_key = 0u64;
        for (key, run, cell, owner) in &entries {
            if !buf.is_empty() && buf.len() >= AUX_INDEX_TARGET {
                aux.frame(last_key, &buf, &mut compressor)?;
                buf.clear();
            }
            serde_json::to_writer(&mut buf, &(run, cell, owner))?;
            buf.push(b'\n');
            last_key = *key;
        }
        if !buf.is_empty() {
            aux.frame(last_key, &buf, &mut compressor)?;
        }
    }
    // 3) attempt_steps: lightweight (run, attempt) -> step index, key = ATTEMPT_STEPS_BASE | hash60
    {
        let mut entries: Vec<(u64, &AttemptIdRow)> = m
            .attempt_ids
            .iter()
            .map(|r| (attempt_step_key(&r.run, &r.attempt), r))
            .collect();
        entries.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.run.cmp(&b.1.run))
                .then_with(|| a.1.attempt.cmp(&b.1.attempt))
        });
        let mut buf = Vec::new();
        let mut last_key = 0u64;
        for (key, row) in &entries {
            if !buf.is_empty() && buf.len() >= AUX_INDEX_TARGET {
                aux.frame(last_key, &buf, &mut compressor)?;
                buf.clear();
            }
            serde_json::to_writer(&mut buf, row)?;
            buf.push(b'\n');
            last_key = *key;
        }
        if !buf.is_empty() {
            aux.frame(last_key, &buf, &mut compressor)?;
        }
    }
    let mut bodies = vec![false; cids.len()];
    for fact in &m.facts {
        *bodies
            .get_mut(fact.body_blob as usize)
            .ok_or_else(|| invalid("missing archive fact body"))? = true;
    }
    let mut info = c.prepare_cached(
        "SELECT content_sha256,COALESCE(logical_bytes,length(payload)) FROM contents WHERE id=?",
    )?;
    let mut meta_list = Vec::with_capacity(cids.len());
    let mut inline_total = 0usize;
    let mut inline_samples = Vec::new();
    let max_blob_bytes = max_sqlite_blob_bytes(c)?;
    for (i, &cid) in cids.iter().enumerate() {
        let (sha, len): (String, usize) = info.query_row([cid], |r| Ok((r.get(0)?, r.get(1)?)))?;
        ensure_capacity(
            len <= max_blob_bytes && (!bodies[i] || len <= MAX_FACT),
            "archive fact or blob exceeds size limit",
        )?;
        if len < LARGE {
            inline_total = inline_total.saturating_add(len);
            if len >= 256 {
                inline_samples.push((cid, len));
            }
        }
        meta_list.push((cid, sha, len));
    }
    let dict_bytes = if inline_total > DICT_MIN_INLINE {
        build_session_dict(c, &inline_samples)?
    } else {
        Vec::new()
    };
    let enc_dict = if !dict_bytes.is_empty() {
        Some(zstd::dict::EncoderDictionary::copy(&dict_bytes, LEVEL))
    } else {
        None
    };
    let mut dict_compressor = match &enc_dict {
        Some(dict) => Some(zstd::bulk::Compressor::with_prepared_dictionary(dict)?),
        None => None,
    };
    let mut keys = Vec::with_capacity(cids.len());
    let mut slots = Vec::new();
    let mut raw = Vec::new();
    let mut pins = Vec::new();
    let mut shared = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM agent_content_pins WHERE content_id=?1 LIMIT 1 OFFSET 1)
        OR EXISTS(SELECT 1 FROM agent_facts WHERE body_content_id=?1 LIMIT 1 OFFSET 1)
        OR EXISTS(SELECT 1 FROM agent_history_content_refs WHERE content_id=?1 LIMIT 1 OFFSET 1)
        OR EXISTS(SELECT 1 FROM agent_history_snapshot_pins WHERE content_id=?1)
        OR EXISTS(SELECT 1 FROM agent_artifacts WHERE content_id=?1)
        OR EXISTS(SELECT 1 FROM agent_archive_content_pins WHERE content_id=?1)
        OR EXISTS(SELECT 1 FROM agent_run_specs WHERE spec_content_id=?1)",
    )?;
    for (i, (cid, sha, len)) in meta_list.into_iter().enumerate() {
        let (kind, frame, offset, stored) = if len >= LARGE {
            let at = large.stored;
            let stored = if shared.query_row([cid], |r| r.get::<_, bool>(0))? {
                None
            } else {
                content::write_seekable_if_smaller(
                    &sha,
                    len as u64,
                    &mut content::open_by_id(c, cid)?,
                    &mut large.file,
                )?
            };
            if let Some(size) = stored {
                large.stored += size as usize;
                large.raw += len;
                (Kind::LargeSeekable, 0, at, size as usize)
            } else {
                pins.push((sha.clone(), len as i64));
                (Kind::ExternalPin, 0, 0, 0)
            }
        } else {
            if raw.len() + len > TARGET {
                match &mut dict_compressor {
                    Some(dc) => text.frame_with_codec(0, CODEC_ZSTD_DICT, &raw, dc)?,
                    None => text.frame(0, &raw, &mut compressor)?,
                }
                raw.clear();
            }
            let at = raw.len();
            content::open_by_id(c, cid)?
                .take((len + 1) as u64)
                .read_to_end(&mut raw)?;
            check(
                raw.len() - at == len
                    && digest(&sha)? == <[u8; 32]>::from(Sha256::digest(&raw[at..])),
            )?;
            (Kind::InlineTextFrame, text.directory.len() / DESC, at, 0)
        };
        keys.push(id_key(&sha));
        slots.extend(digest(&sha)?);
        slots.extend(small(len)?);
        slots.extend(small((frame << 2) | kind as usize)?);
        slots.extend(small(offset)?);
        slots.extend(small(stored)?);
        if slots.len() == SLOTS * SLOT || i + 1 == cids.len() {
            directory.frame(0, &slots, &mut compressor)?;
            slots.clear();
        }
    }
    if !raw.is_empty() {
        match &mut dict_compressor {
            Some(dc) => text.frame_with_codec(0, CODEC_ZSTD_DICT, &raw, dc)?,
            None => text.frame(0, &raw, &mut compressor)?,
        }
    }
    if !dict_bytes.is_empty() {
        text.frame_with_codec(DICT_KEY, CODEC_DICT, &dict_bytes, &mut compressor)?;
    }
    access_index(&mut aux, m, &keys, &mut compressor)?;
    manifest.domain(0, &pins, &mut compressor)?;
    ensure_capacity(
        aux.raw <= MAX_AUX,
        "archive auxiliary metadata exceeds size limit",
    )?;
    ensure_capacity(
        manifest.raw <= MAX_BLOBS * 96,
        "archive pin manifest exceeds size limit",
    )?;
    let sections = [history, directory, aux, text, large, manifest];
    let mut header = ARCHIVE_MAGIC.to_vec();
    header.extend(ARCHIVE_FORMAT_VERSION.to_le_bytes());
    header.extend(0u32.to_le_bytes());
    header.extend(generation.to_le_bytes());
    header.extend(scope(&m.owner, &m.session));
    header.extend(small(cids.len())?);
    let mut total = HEADER;
    let mut logical = 0i64;
    for section in &sections {
        let len = 4 + section.directory.len() + section.stored;
        header.extend((total as u64).to_le_bytes());
        header.extend((len as u64).to_le_bytes());
        header.extend((section.raw as u64).to_le_bytes());
        header.extend(hash(&section.directory));
        total = total
            .checked_add(len)
            .filter(|end| *end <= max_blob_bytes)
            .ok_or(EncodeError::Oversized(
                "compressed archive exceeds SQLite BLOB size limit",
            ))?;
        logical += section.raw as i64;
    }
    header.extend(hash(&header));
    Ok(EncodedArchive {
        header,
        sections,
        pins,
        generation,
        compressed_bytes: total as i64,
        uncompressed_bytes: logical,
    })
}

struct Part {
    base: usize,
    len: usize,
    dir: Arc<Frame>,
}
type RecentFrames = std::cell::RefCell<[Option<(usize, Arc<Frame>)>; 4]>;
pub(crate) type ArchiveToolMetadata = (bool, bool, u32, Option<String>);

impl Part {
    fn frames(&self) -> impl DoubleEndedIterator<Item = &[u8]> + ExactSizeIterator {
        self.dir
            .bytes
            .as_chunks::<DESC>()
            .0
            .iter()
            .map(<[u8; DESC]>::as_slice)
    }
    fn position(&self, key: u64) -> usize {
        let mut low = 0;
        let mut high = self.frames().len();
        while low < high {
            let mid = low + (high - low) / 2;
            if wide(&self.dir.bytes, mid * DESC) < key {
                low = mid + 1
            } else {
                high = mid
            }
        }
        low
    }
}
pub(crate) struct ArchiveReader<'c> {
    c: &'c Connection,
    blob: Blob<'c>,
    id: ArchiveIdentity,
    parts: Vec<Part>,
    count: usize,
    facts: usize,
    tail: (i64, String),
    verify: bool,
    recent: RecentFrames,
    dict: std::cell::RefCell<Option<Arc<cache::CachedDict>>>,
}
impl<'c> ArchiveReader<'c> {
    pub fn for_run(c: &'c Connection, run: RunId) -> Result<Option<Self>, StoreError> {
        let ns = c
            .prepare_cached(
                "SELECT a.namespace_id FROM agent_run_specs r
             JOIN agent_namespaces n USING(owner,session)
             JOIN agent_session_archives a ON a.namespace_id=n.id WHERE r.run=?",
            )?
            .query_row([run.to_string()], |r| r.get(0))
            .optional()?;
        match ns {
            Some(ns) => Self::open(c, ns),
            None => Ok(None),
        }
    }
    pub fn open(c: &'c Connection, ns: i64) -> Result<Option<Self>, StoreError> {
        Self::open_inner(c, ns, false)
    }
    pub(super) fn open_verified(c: &'c Connection, ns: i64) -> Result<Option<Self>, StoreError> {
        Self::open_inner(c, ns, true)
    }
    fn open_inner(c: &'c Connection, ns: i64, verify: bool) -> Result<Option<Self>, StoreError> {
        let archived: bool = c
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM agent_session_archives WHERE namespace_id=?)",
            )?
            .query_row([ns], |r| r.get(0))?;
        if !archived {
            return Ok(None);
        }
        let row = c.prepare_cached(
            "SELECT a.owner,a.session,a.format_version,a.archive_generation,a.fact_count,
                    a.tail_sequence,a.tail_prefix_digest,a.compressed_bytes,
                    n.owner=a.owner AND n.session=a.session AND g.next_generation-1=a.archive_generation
             FROM agent_session_archives a
             LEFT JOIN agent_namespaces n ON n.id=a.namespace_id
             LEFT JOIN agent_archive_generations g ON g.namespace_id=a.namespace_id
             WHERE a.namespace_id=?")?
            .query_row([ns], |r| Ok((
                r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,u32>(2)?,
                r.get::<_,i64>(3)?,r.get::<_,usize>(4)?,r.get::<_,i64>(5)?,
                decode_prefix_digest(r.get_ref(6)?)?,r.get::<_,usize>(7)?,r.get::<_,bool>(8)?
            ))).optional()?;
        let Some((owner, session, version, generation, facts, seq, tail, stored, valid)) = row
        else {
            return Ok(None);
        };
        check(valid && facts > 0)?;
        let blob = c.blob_open("main", "agent_session_archives", "payload", ns, true)?;
        check(
            version == 2 && seq > 0 && generation > 0 && blob.len() == stored && stored >= HEADER,
        )?;
        let id = identity(c, ns, generation)?;
        let mut checksum = [0; 16];
        blob.read_at_exact(&mut checksum, HEADER - 16)?;
        let read_header = || {
            let mut bytes = vec![0; HEADER];
            blob.read_at_exact(&mut bytes, 0)?;
            check(hash(&bytes[..HEADER - 16]) == checksum)?;
            Ok(bytes)
        };
        let header = if verify {
            cache::uncached(read_header()?)
        } else {
            cache::load(Key(id, 0, checksum), Some(HEADER), 0, read_header)?
        };
        let h = header.bytes.as_slice();
        check(
            &h[..4] == ARCHIVE_MAGIC
                && num(h, 4) == 2
                && num(h, 8) == 0
                && wide(h, 12) == generation as u64
                && h[20..36] == scope(&owner, &session),
        )?;
        let count = num(h, 36);
        check(count <= MAX_BLOBS && facts <= MAX_INDEX / 84)?;
        let mut parts = Vec::new();
        let mut offset = HEADER;
        for (i, d) in h[40..HEADER - 16].as_chunks::<40>().0.iter().enumerate() {
            check(wide(d, 0) == offset as u64)?;
            let len = usize::try_from(wide(d, 8)).map_err(|_| invalid("oversized section"))?;
            let end = bounds(offset, len, stored)?;
            check(len >= 4)?;
            let raw = wide(d, 16);
            check(
                (i != 0 || raw <= MAX_INDEX as u64)
                    && (i != 1 || raw == (count * SLOT) as u64)
                    && (i != 2 || raw <= MAX_AUX as u64)
                    && (i != 5 || raw <= (count * 96) as u64),
            )?;
            let sum: [u8; 16] = d[24..].try_into().unwrap();
            let read_dir = || {
                let mut size = [0; 4];
                blob.read_at_exact(&mut size, offset)?;
                let n = num(&size, 0);
                check(n <= MAX_FRAME && n.is_multiple_of(DESC) && (i != 4 || n == 0))?;
                let base = bounds(offset + 4, n, end)?;
                let mut data = vec![0; n];
                blob.read_at_exact(&mut data, offset + 4)?;
                check(hash(&data) == sum)?;
                let mut at = 0;
                let mut total = 0u64;
                let mut last = 0;
                let frame_count = n / DESC;
                let mut needs_dict = false;
                let mut has_dict = false;
                for (fidx, desc) in data.as_chunks::<DESC>().0.iter().enumerate() {
                    let key = wide(desc, 0);
                    let size = num(desc, 16);
                    let decoded = num(desc, 20);
                    let codec = num(desc, 24) as u32;
                    let codec_ok = if i == 3 {
                        match codec {
                            CODEC_ZSTD => key == 0,
                            CODEC_ZSTD_DICT => {
                                needs_dict = true;
                                key == 0
                            }
                            CODEC_DICT => {
                                has_dict = true;
                                key == DICT_KEY && fidx + 1 == frame_count && decoded <= DICT_MAX
                            }
                            _ => false,
                        }
                    } else {
                        codec == CODEC_ZSTD
                    };
                    check(
                        key >= last
                            && wide(desc, 8) == at as u64
                            && size > 0
                            && size <= MAX_FRAME + 65536
                            && decoded > 0
                            && decoded <= MAX_FRAME
                            && codec_ok,
                    )?;
                    at = bounds(at, size, end - base)?;
                    total += decoded as u64;
                    last = key;
                }
                check(!needs_dict || has_dict)?;
                check(i == 4 || (at == end - base && total == raw))?;
                Ok(data)
            };
            let dir = if verify {
                cache::uncached(read_dir()?)
            } else {
                cache::load(Key(id, offset, hash(d)), None, 0, read_dir)?
            };
            let n = dir.bytes.len();
            let base = bounds(offset + 4, n, end)?;
            parts.push(Part {
                base,
                len: end - base,
                dir,
            });
            offset = end;
        }
        let history = &parts[0];
        let index_end = history.position(IDS);
        check(
            offset == stored
                && index_end > 0
                && index_end < history.frames().len()
                && wide(&history.dir.bytes, (index_end - 1) * DESC) == seq as u64
                && parts[1].frames().len() == count.div_ceil(SLOTS),
        )?;
        Ok(Some(Self {
            c,
            blob,
            id,
            parts,
            count,
            facts,
            tail: (seq, tail),
            verify,
            recent: Default::default(),
            dict: Default::default(),
        }))
    }
    fn text_dict(&self) -> Result<Arc<cache::CachedDict>, StoreError> {
        if let Some(cached) = self.dict.borrow().as_ref() {
            return Ok(Arc::clone(cached));
        }
        let part = &self.parts[3];
        let idx = part.position(DICT_KEY);
        let d = part
            .frames()
            .nth(idx)
            .ok_or_else(|| invalid("missing archive text dictionary"))?;
        check(wide(d, 0) == DICT_KEY && num(d, 24) as u32 == CODEC_DICT)?;
        let start = bounds(part.base, wide(d, 8) as usize, part.base + part.len)?;
        let size = num(d, 16);
        let raw = num(d, 20);
        check(raw > 0 && raw <= DICT_MAX)?;
        bounds(start, size, part.base + part.len)?;
        let sum: [u8; 16] = d[28..].try_into().unwrap();
        let build = || -> Result<Vec<u8>, StoreError> {
            let mut compressed = vec![0; size];
            self.blob.read_at_exact(&mut compressed, start)?;
            check(
                hash(&compressed) == sum
                    && zstd::zstd_safe::find_frame_compressed_size(&compressed) == Ok(size),
            )?;
            let mut decoder = zstd::stream::read::Decoder::with_buffer(compressed.as_slice())?;
            decoder.window_log_max(21)?;
            let mut data = vec![0; raw];
            decoder.read_exact(&mut data)?;
            check(decoder.read(&mut [0])? == 0)?;
            Ok(data)
        };
        let loaded = if self.verify {
            let bytes = build()?;
            cache::uncached_dict(&bytes)
        } else {
            cache::load_dict(Key(self.id, start, sum), raw, build)?
        };
        *self.dict.borrow_mut() = Some(Arc::clone(&loaded));
        Ok(loaded)
    }
    fn frame(&self, i: usize, index: usize) -> Result<Arc<Frame>, StoreError> {
        let part = &self.parts[i];
        let d = part
            .frames()
            .nth(index)
            .ok_or_else(|| invalid("missing archive frame"))?;
        let start = bounds(part.base, wide(d, 8) as usize, part.base + part.len)?;
        let size = num(d, 16);
        let raw = num(d, 20);
        let codec = num(d, 24) as u32;
        bounds(start, size, part.base + part.len)?;
        let sum = d[28..].try_into().unwrap();
        // Reuse verified frames within this reader instance (including open_verified)
        // so sequential directory-page slot scans do not re-decompress 96 KiB pages per slot.
        if i < 4
            && let Some((idx, frame)) = &self.recent.borrow()[i]
            && *idx == index
        {
            return Ok(Arc::clone(frame));
        }
        let decode_fn = || -> Result<Vec<u8>, StoreError> {
            #[cfg(test)]
            perf_counters::record_frame_decompress(i, raw);
            let mut compressed = vec![0; size];
            self.blob.read_at_exact(&mut compressed, start)?;
            check(
                hash(&compressed) == sum
                    && zstd::zstd_safe::find_frame_compressed_size(&compressed) == Ok(size),
            )?;
            let mut data = vec![0; raw];
            if codec == CODEC_ZSTD_DICT {
                check(i == 3)?;
                let dict = self.text_dict()?;
                let mut decoder = zstd::stream::read::Decoder::with_prepared_dictionary(
                    compressed.as_slice(),
                    &dict.dict,
                )?;
                decoder.window_log_max(21)?;
                decoder.read_exact(&mut data)?;
                check(decoder.read(&mut [0])? == 0)?;
            } else {
                check(codec == CODEC_ZSTD || (i == 3 && codec == CODEC_DICT))?;
                let mut decoder = zstd::stream::read::Decoder::with_buffer(compressed.as_slice())?;
                decoder.window_log_max(21)?;
                decoder.read_exact(&mut data)?;
                check(decoder.read(&mut [0])? == 0)?;
            }
            Ok(data)
        };
        let frame = if self.verify {
            cache::uncached(decode_fn()?)
        } else {
            cache::load(Key(self.id, start, sum), Some(raw), size, decode_fn)?
        };
        if i < 4 {
            self.recent.borrow_mut()[i] = Some((index, Arc::clone(&frame)))
        }
        Ok(frame)
    }
    fn domain<T: serde::de::DeserializeOwned>(
        &self,
        section: usize,
        key: u64,
    ) -> Result<Vec<T>, StoreError> {
        let p = &self.parts[section];
        let mut out = Vec::new();
        for (idx, _) in p
            .frames()
            .enumerate()
            .skip(p.position(key))
            .take_while(|(_, d)| wide(d, 0) == key)
        {
            let frame = self.frame(section, idx)?;
            for row in serde_json::Deserializer::from_slice(&frame.bytes).into_iter() {
                out.push(row?);
            }
        }
        Ok(out)
    }
    pub fn run_view(&self, run: RunId) -> Result<crate::fold::RunView, StoreError> {
        let names: Vec<String> = self.domain(2, 0)?;
        let idx = names
            .binary_search(&run.to_string())
            .map_err(|_| invalid("archive run absent"))?;
        let key = VIEWS + idx as u64;
        let frame_idx = self.parts[2].position(key);
        let d = self.parts[2]
            .frames()
            .nth(frame_idx)
            .ok_or_else(|| invalid("missing archive run view frame"))?;
        check(wide(d, 0) >= VIEWS && wide(d, 0) < TOOL_META_BASE)?;
        let frame = self.frame(2, frame_idx)?;
        let mut slice = frame.bytes.as_slice();
        let mut found = None;
        while !slice.is_empty() {
            check(slice.len() >= 8)?;
            let run_idx = num(slice, 0);
            let len = num(slice, 4);
            let end = bounds(8, len, slice.len())?;
            if run_idx == idx {
                found = Some(&slice[8..end]);
                break;
            }
            slice = &slice[end..];
        }
        let raw_view = found.ok_or_else(|| invalid("missing archive run view entry"))?;
        let view: crate::fold::RunView = serde_json::from_slice(raw_view)?;
        check(
            view.run == run
                && crate::namespace::find_owner_id(
                    self.c,
                    &view.spec.owner,
                    &view.spec.session_id,
                )?
                .map(|n| n.as_i64())
                    == Some(self.id.namespace_id),
        )?;
        Ok(view)
    }
    fn aux_range_frames(&self, start_key: u64, end_key: u64) -> (Vec<usize>, usize, [u8; 16]) {
        let p = &self.parts[2];
        let mut frame_indices = Vec::new();
        let mut total_raw = 0usize;
        let mut hasher = Sha256::new();
        for (idx, d) in p
            .frames()
            .enumerate()
            .skip(p.position(start_key))
            .take_while(|(_, d)| wide(d, 0) < end_key)
        {
            frame_indices.push(idx);
            total_raw = total_raw.saturating_add(num(d, 20));
            hasher.update(&d[28..44]);
        }
        let sum: [u8; 16] = hasher.finalize()[..16].try_into().unwrap();
        (frame_indices, total_raw, sum)
    }
    #[cfg(test)]
    pub(in crate::cold_archive) fn aux_key_range_frame_count(
        &self,
        start_key: u64,
        end_key: u64,
    ) -> usize {
        self.aux_range_frames(start_key, end_key).0.len()
    }
    fn parse_seq_prefix(line: &[u8]) -> Option<u64> {
        let rest = line.strip_prefix(b"[")?;
        let comma = rest.iter().position(|&b| b == b',')?;
        std::str::from_utf8(&rest[..comma]).ok()?.parse().ok()
    }
    pub fn tool_metadata(&self, seq: u64) -> Result<Option<ArchiveToolMetadata>, StoreError> {
        if seq > KEY_MASK_60 {
            return Ok(None);
        }
        let p = &self.parts[2];
        let start_idx = p.position(TOOL_META_BASE);
        let end_idx = p.position(CELL_OWNERS_BASE);
        if start_idx >= end_idx {
            return Ok(None);
        }
        let budget = cache::budget();
        if !self.verify && budget > 0 {
            let (frame_indices, total_raw, sum) =
                self.aux_range_frames(TOOL_META_BASE, CELL_OWNERS_BASE);
            let est_mem = total_raw.saturating_mul(2).saturating_add(4096);
            if est_mem <= budget / 2 {
                let map = cache::load_parsed::<HashMap<u64, ArchiveToolMetadata>>(
                    Key(self.id, TOOL_METADATA_CACHE_TAG, sum),
                    || {
                        let mut map = HashMap::new();
                        let mut mem = 0usize;
                        for &idx in &frame_indices {
                            let frame = self.frame(2, idx)?;
                            for row in serde_json::Deserializer::from_slice(&frame.bytes)
                                .into_iter::<(u64, ArchiveToolMetadata)>()
                            {
                                let (row_seq, meta) = row?;
                                #[cfg(test)]
                                perf_counters::inc_tool_metadata_row();
                                mem =
                                    mem.saturating_add(48 + meta.3.as_ref().map_or(0, String::len));
                                map.insert(row_seq, meta);
                            }
                        }
                        Ok((map, mem))
                    },
                )?;
                return Ok(map.get(&seq).cloned());
            }
        }
        // Direct O(log F) key->frame positioning: each tool_metadata frame key is
        // TOOL_META_BASE | max_seq_in_frame, so at most 1 frame can contain seq.
        let target_key = TOOL_META_BASE | seq;
        let idx = p.position(target_key);
        if idx >= end_idx {
            return Ok(None);
        }
        let frame = self.frame(2, idx)?;
        for line in frame.bytes.split(|&b| b == b'\n') {
            if line.is_empty() {
                continue;
            }
            if let Some(row_seq) = Self::parse_seq_prefix(line) {
                if row_seq < seq {
                    continue;
                }
                if row_seq > seq {
                    return Ok(None);
                }
            }
            #[cfg(test)]
            perf_counters::inc_tool_metadata_row();
            let (row_seq, meta): (u64, ArchiveToolMetadata) = serde_json::from_slice(line)?;
            if row_seq == seq {
                return Ok(Some(meta));
            }
            if row_seq > seq {
                return Ok(None);
            }
        }
        Ok(None)
    }
    pub fn attempt_steps_for(
        &self,
        needed: &std::collections::HashSet<(&str, &str)>,
    ) -> Result<HashMap<(String, String), String>, StoreError> {
        if needed.is_empty() {
            return Ok(HashMap::new());
        }
        let p = &self.parts[2];
        let start_idx = p.position(ATTEMPT_STEPS_BASE);
        let end_idx = p.position(IDS);
        if start_idx >= end_idx {
            return Ok(HashMap::new());
        }
        let budget = cache::budget();
        if !self.verify && budget > 0 {
            let (frame_indices, total_raw, sum) = self.aux_range_frames(ATTEMPT_STEPS_BASE, IDS);
            let est_mem = total_raw.saturating_mul(2).saturating_add(4096);
            if est_mem <= budget / 2 {
                let map = cache::load_parsed::<HashMap<(String, String), String>>(
                    Key(self.id, ATTEMPT_STEPS_CACHE_TAG, sum),
                    || {
                        let mut map = HashMap::new();
                        let mut mem = 0usize;
                        for &idx in &frame_indices {
                            let frame = self.frame(2, idx)?;
                            for row in serde_json::Deserializer::from_slice(&frame.bytes)
                                .into_iter::<AttemptIdRow>()
                            {
                                let row = row?;
                                #[cfg(test)]
                                perf_counters::inc_attempt_step_row();
                                mem = mem.saturating_add(
                                    row.run.len() + row.attempt.len() + row.step.len() + 96,
                                );
                                map.insert((row.run, row.attempt), row.step);
                            }
                        }
                        Ok((map, mem))
                    },
                )?;
                let mut out = HashMap::with_capacity(needed.len());
                for &(run, attempt) in needed {
                    let key = (run.to_owned(), attempt.to_owned());
                    if let Some(step) = map.get(&key) {
                        out.insert(key, step.clone());
                    }
                }
                return Ok(out);
            }
        }
        // Direct O(log F) key->frame positioning for uncached/oversized readers:
        // group needed keys by their exact target frame index so only hit frames are decompressed.
        let mut by_frame: std::collections::BTreeMap<usize, Vec<(u64, &str, &str)>> =
            std::collections::BTreeMap::new();
        for &(run, attempt) in needed {
            let key = attempt_step_key(run, attempt);
            let idx = p.position(key);
            if idx < end_idx {
                by_frame.entry(idx).or_default().push((key, run, attempt));
            }
        }
        let mut out = HashMap::with_capacity(needed.len());
        let mut overflow_probes: Vec<(usize, u64, &str, &str)> = Vec::new();
        for (idx, group) in by_frame {
            let frame = self.frame(2, idx)?;
            let frame_key = wide(&p.dir.bytes, idx * DESC);
            for line in frame.bytes.split(|&b| b == b'\n') {
                if line.is_empty() {
                    continue;
                }
                if !group.iter().any(|(_, _, attempt)| {
                    let needle = attempt.as_bytes();
                    line.windows(needle.len()).any(|w| w == needle)
                }) {
                    continue;
                }
                #[cfg(test)]
                perf_counters::inc_attempt_step_row();
                let row: AttemptIdRow = serde_json::from_slice(line)?;
                if needed.contains(&(row.run.as_str(), row.attempt.as_str())) {
                    out.insert((row.run, row.attempt), row.step);
                }
            }
            for (key, run, attempt) in group {
                if frame_key == key && !out.contains_key(&(run.to_owned(), attempt.to_owned())) {
                    overflow_probes.push((idx + 1, key, run, attempt));
                }
            }
        }
        for (mut idx, key, run, attempt) in overflow_probes {
            while idx < end_idx {
                let frame = self.frame(2, idx)?;
                let needle = attempt.as_bytes();
                for line in frame.bytes.split(|&b| b == b'\n') {
                    if line.is_empty() || !line.windows(needle.len()).any(|w| w == needle) {
                        continue;
                    }
                    #[cfg(test)]
                    perf_counters::inc_attempt_step_row();
                    let row: AttemptIdRow = serde_json::from_slice(line)?;
                    if row.run == run && row.attempt == attempt {
                        out.insert((row.run, row.attempt), row.step);
                        break;
                    }
                }
                if out.contains_key(&(run.to_owned(), attempt.to_owned()))
                    || wide(&p.dir.bytes, idx * DESC) > key
                {
                    break;
                }
                idx += 1;
            }
        }
        Ok(out)
    }
    pub fn cell_owners_for(
        &self,
        needed: &std::collections::HashSet<(&str, &str)>,
    ) -> Result<HashMap<(String, String), maka_agent_facts::cells::CellOwner>, StoreError> {
        if needed.is_empty() {
            return Ok(HashMap::new());
        }
        let p = &self.parts[2];
        let start_idx = p.position(CELL_OWNERS_BASE);
        let end_idx = p.position(ATTEMPT_STEPS_BASE);
        if start_idx >= end_idx {
            return Ok(HashMap::new());
        }
        type CellOwnerEntry = (String, String, maka_agent_facts::cells::CellOwner);
        let budget = cache::budget();
        if !self.verify && budget > 0 {
            let (frame_indices, total_raw, sum) =
                self.aux_range_frames(CELL_OWNERS_BASE, ATTEMPT_STEPS_BASE);
            let est_mem = total_raw.saturating_mul(2).saturating_add(4096);
            if est_mem <= budget / 2 {
                let map = cache::load_parsed::<
                    HashMap<(String, String), maka_agent_facts::cells::CellOwner>,
                >(Key(self.id, CELL_OWNERS_CACHE_TAG, sum), || {
                    let mut map = HashMap::new();
                    let mut mem = 0usize;
                    for &idx in &frame_indices {
                        let frame = self.frame(2, idx)?;
                        for row in serde_json::Deserializer::from_slice(&frame.bytes)
                            .into_iter::<CellOwnerEntry>()
                        {
                            let (run, cell, owner) = row?;
                            #[cfg(test)]
                            perf_counters::inc_cell_owner_row();
                            mem = mem.saturating_add(run.len() + cell.len() + 128);
                            map.insert((run, cell), owner);
                        }
                    }
                    Ok((map, mem))
                })?;
                let mut out = HashMap::with_capacity(needed.len());
                for &(run, cell) in needed {
                    let key = (run.to_owned(), cell.to_owned());
                    if let Some(owner) = map.get(&key) {
                        out.insert(key, owner.clone());
                    }
                }
                return Ok(out);
            }
        }
        // Direct O(log F) key->frame positioning on the lightweight cell_owners index:
        // never opens domain 6 (full CellRow bodies) and never scans from frame 0.
        let mut by_frame: std::collections::BTreeMap<usize, Vec<(u64, &str, &str)>> =
            std::collections::BTreeMap::new();
        for &(run, cell) in needed {
            let key = cell_owner_key(run, cell);
            let idx = p.position(key);
            if idx < end_idx {
                by_frame.entry(idx).or_default().push((key, run, cell));
            }
        }
        let mut out = HashMap::with_capacity(needed.len());
        let mut overflow_probes: Vec<(usize, u64, &str, &str)> = Vec::new();
        for (idx, group) in by_frame {
            let frame = self.frame(2, idx)?;
            let frame_key = wide(&p.dir.bytes, idx * DESC);
            for line in frame.bytes.split(|&b| b == b'\n') {
                if line.is_empty() {
                    continue;
                }
                if !group.iter().any(|(_, _, cell)| {
                    let needle = cell.as_bytes();
                    line.windows(needle.len()).any(|w| w == needle)
                }) {
                    continue;
                }
                #[cfg(test)]
                perf_counters::inc_cell_owner_row();
                let (run, cell, owner): CellOwnerEntry = serde_json::from_slice(line)?;
                if needed.contains(&(run.as_str(), cell.as_str())) {
                    out.insert((run, cell), owner);
                }
            }
            for (key, run, cell) in group {
                if frame_key == key && !out.contains_key(&(run.to_owned(), cell.to_owned())) {
                    overflow_probes.push((idx + 1, key, run, cell));
                }
            }
        }
        for (mut idx, key, run, cell) in overflow_probes {
            while idx < end_idx {
                let frame = self.frame(2, idx)?;
                let needle = cell.as_bytes();
                for line in frame.bytes.split(|&b| b == b'\n') {
                    if line.is_empty() || !line.windows(needle.len()).any(|w| w == needle) {
                        continue;
                    }
                    #[cfg(test)]
                    perf_counters::inc_cell_owner_row();
                    let (row_run, row_cell, owner): CellOwnerEntry = serde_json::from_slice(line)?;
                    if row_run == run && row_cell == cell {
                        out.insert((row_run, row_cell), owner);
                        break;
                    }
                }
                if out.contains_key(&(run.to_owned(), cell.to_owned()))
                    || wide(&p.dir.bytes, idx * DESC) > key
                {
                    break;
                }
                idx += 1;
            }
        }
        Ok(out)
    }
    fn parse_entry(data: &[u8], count: usize) -> Result<Entry, StoreError> {
        let seq = wide(data, 0);
        let (run, fact_id, kind, step, attempt, tool_use_id, tool_name): (
            String,
            String,
            _,
            _,
            _,
            _,
            _,
        ) = serde_json::from_slice(&data[84..])?;
        let entry = Entry(
            HistoryRow {
                sequence: seq as i64,
                run: run.clone(),
                fact_id: fact_id.clone(),
                admission_sequence: wide(data, 8) as i64,
                step,
                attempt,
                kind,
                prefix_digest: format!("sha256:{}", hex::encode(&data[44..76])),
                tool_use_id,
                tool_start: data[76] as i64,
                opening_message: data[77] as i64,
                result_source: data[78] as i64,
                historical: data[79] as i64,
                tool_name,
            },
            FactRow {
                sequence: seq as i64,
                id: fact_id,
                run,
                revision: wide(data, 16) as i64,
                at: wide(data, 24) as i64,
                schema_version: wide(data, 32) as i64,
                body_blob: num(data, 40) as u32,
            },
        );
        check(seq <= i64::MAX as u64 && (entry.1.body_blob as usize) < count)?;
        Ok(entry)
    }
    pub fn range(
        &self,
        after: u64,
        through: u64,
        reverse: bool,
        limit: usize,
        mut keep: impl FnMut(&Entry) -> bool,
    ) -> Result<Vec<Entry>, StoreError> {
        if after >= through || limit == 0 {
            return Ok(vec![]);
        }
        let p = &self.parts[0];
        let start = p.position(after + 1);
        let stop = (p.position(through) + 1).min(p.position(IDS));
        let mut out = Vec::new();
        for j in start..stop {
            let idx = if reverse { stop - 1 - (j - start) } else { j };
            let f = self.frame(0, idx)?;
            let bytes = f.bytes.as_slice();
            let mut pos = 0usize;
            let mut last = if idx == 0 {
                0
            } else {
                wide(&p.dir.bytes, (idx - 1) * DESC)
            };
            if !reverse {
                while pos < bytes.len() {
                    check(bytes.len() - pos >= 84)?;
                    let slice = &bytes[pos..];
                    let end = bounds(84, num(slice, 80), slice.len())?;
                    let seq = wide(slice, 0);
                    check(
                        seq > last
                            && seq <= i64::MAX as u64
                            && wide(slice, 8) > 0
                            && wide(slice, 8) <= seq
                            && slice[76..80].iter().all(|&b| b <= 1),
                    )?;
                    last = seq;
                    if seq > after && seq <= through && out.len() < limit {
                        let entry = Self::parse_entry(&slice[..end], self.count)?;
                        if keep(&entry) {
                            out.push(entry);
                        }
                    }
                    pos += end;
                    if !self.verify && (seq >= through || out.len() == limit) {
                        break;
                    }
                }
                if self.verify || pos == bytes.len() {
                    check(last == wide(&p.dir.bytes, idx * DESC))?;
                }
            } else {
                let mut window = Vec::new();
                while pos < bytes.len() {
                    check(bytes.len() - pos >= 84)?;
                    let slice = &bytes[pos..];
                    let end = bounds(84, num(slice, 80), slice.len())?;
                    let seq = wide(slice, 0);
                    check(
                        seq > last
                            && seq <= i64::MAX as u64
                            && wide(slice, 8) > 0
                            && wide(slice, 8) <= seq
                            && slice[76..80].iter().all(|&b| b <= 1),
                    )?;
                    last = seq;
                    if seq > after && seq <= through {
                        window.push((pos, pos + end));
                    }
                    pos += end;
                }
                check(last == wide(&p.dir.bytes, idx * DESC))?;
                for (rec_start, rec_end) in window.into_iter().rev() {
                    let entry = Self::parse_entry(&bytes[rec_start..rec_end], self.count)?;
                    if keep(&entry) {
                        out.push(entry);
                        if out.len() == limit {
                            break;
                        }
                    }
                }
            }
            if out.len() == limit {
                break;
            }
        }
        Ok(out)
    }
    pub fn at(&self, seq: u64) -> Result<Option<Entry>, StoreError> {
        Ok(self
            .range(seq.saturating_sub(1), seq, false, 1, |_| true)?
            .pop())
    }
    pub fn by_id(&self, id: &str) -> Result<Option<Entry>, StoreError> {
        let key = id_key(id);
        let p = &self.parts[0];
        for idx in p.position(key)..p.frames().len() {
            let f = self.frame(0, idx)?;
            check(f.bytes.len().is_multiple_of(16))?;
            for d in f
                .bytes
                .as_chunks::<16>()
                .0
                .iter()
                .filter(|d| wide(d.as_slice(), 0) == key)
            {
                if let Some(e) = self.at(wide(d, 8))?
                    && e.0.fact_id == id
                {
                    return Ok(Some(e));
                }
            }
            if wide(&p.dir.bytes, idx * DESC) > key {
                break;
            }
        }
        Ok(None)
    }
    pub(super) fn identity(&self) -> ArchiveIdentity {
        self.id
    }
    pub(super) fn sha(&self, idx: usize) -> Result<String, StoreError> {
        Ok(self.slot(idx)?.sha)
    }
    fn slot(&self, idx: usize) -> Result<Slot, StoreError> {
        check(idx < self.count)?;
        let f = self.frame(1, idx / SLOTS)?;
        let at = (idx % SLOTS) * SLOT;
        let d = f
            .bytes
            .get(at..at + SLOT)
            .ok_or_else(|| invalid("truncated blob directory"))?;
        let kind = match num(d, 36) & 3 {
            0 => Kind::InlineTextFrame,
            1 => Kind::LargeSeekable,
            2 => Kind::ExternalPin,
            _ => return Err(invalid("unknown archive storage kind")),
        };
        let len = num(d, 32);
        check(len <= i32::MAX as usize && (len < LARGE) == (kind == Kind::InlineTextFrame))?;
        match kind {
            Kind::InlineTextFrame => check(num(d, 44) == 0)?,
            Kind::ExternalPin => check(num(d, 36) == 2 && num(d, 40) == 0 && num(d, 44) == 0)?,
            Kind::LargeSeekable => check(num(d, 36) == 1 && num(d, 44) > 0 && num(d, 44) < len)?,
        }
        Ok(Slot {
            sha: format!("sha256:{}", hex::encode(&d[..32])),
            len,
            kind,
            frame: num(d, 36) >> 2,
            offset: num(d, 40),
            stored: num(d, 44),
        })
    }
    fn external(&self, s: &Slot) -> Result<i64, StoreError> {
        Ok(self
            .c
            .prepare_cached(
                "SELECT c.id FROM contents c
             JOIN agent_archive_content_pins p ON p.content_id=c.id
             WHERE p.namespace_id=?1 AND c.content_sha256=?2
             AND COALESCE(c.logical_bytes,length(c.payload))=?3",
            )?
            .query_row(params![self.id.namespace_id, s.sha, s.len], |r| r.get(0))?)
    }
    fn seekable(&self, s: &Slot) -> Result<content::SeekableZstdReader<'c>, StoreError> {
        let p = &self.parts[4];
        bounds(s.offset, s.stored, p.len)?;
        let blob = self.c.blob_open(
            "main",
            "agent_session_archives",
            "payload",
            self.id.namespace_id,
            true,
        )?;
        content::SeekableZstdReader::open_range(blob, p.base + s.offset, s.stored, s.len as u64)
    }
    fn bytes(&self, s: &Slot, start: usize, len: usize) -> Result<Vec<u8>, StoreError> {
        let end = bounds(start, len, s.len)?;
        let out = match s.kind {
            Kind::InlineTextFrame => {
                if s.len == 0 {
                    crate::session_history::check_bytes(&[], &s.sha)?;
                    return Ok(vec![]);
                }
                let d = self.parts[3]
                    .frames()
                    .nth(s.frame)
                    .ok_or_else(|| invalid("missing archive text frame"))?;
                check(wide(d, 0) == 0 && num(d, 24) as u32 != CODEC_DICT)?;
                let f = self.frame(3, s.frame)?;
                let last = bounds(s.offset, s.len, f.bytes.len())?;
                f.bytes[s.offset..last][start..end].to_vec()
            }
            Kind::LargeSeekable => read_range(self.seekable(s)?, start, len)?,
            Kind::ExternalPin => {
                read_range(content::open_by_id(self.c, self.external(s)?)?, start, len)?
            }
        };
        if len == s.len {
            crate::session_history::check_bytes(&out, &s.sha)?
        }
        Ok(out)
    }
    pub fn body(&self, e: &Entry) -> Result<(Vec<u8>, String), StoreError> {
        let s = self.slot(e.1.body_blob as usize)?;
        check(s.len <= MAX_FACT)?;
        Ok((self.bytes(&s, 0, s.len)?, s.sha))
    }
    pub(super) fn prepare_thaw(
        &self,
        owner: &str,
        session: &str,
    ) -> Result<PreparedThaw, StoreError> {
        let archive = self.decode(owner, session)?;
        let mut batch = content::PreparedStreamBatch::new();
        let mut blobs = Vec::with_capacity(self.count);
        for i in 0..self.count {
            let slot = self.slot(i)?;
            blobs.push(match slot.kind {
                Kind::ExternalPin => ThawBlob::Pinned(self.external(&slot)?),
                Kind::InlineTextFrame => {
                    let bytes = self.bytes(&slot, 0, slot.len)?;
                    ThawBlob::Prepared(batch.push(
                        &slot.sha,
                        slot.len as u64,
                        &mut bytes.as_slice(),
                    )?)
                }
                Kind::LargeSeekable => ThawBlob::Prepared(batch.push(
                    &slot.sha,
                    slot.len as u64,
                    &mut self.seekable(&slot)?,
                )?),
            });
        }
        Ok(PreparedThaw {
            meta: archive.meta,
            batch: batch.into(),
            blobs,
        })
    }
    pub(super) fn restore(&self, idx: usize) -> Result<i64, StoreError> {
        let s = self.slot(idx)?;
        match s.kind {
            Kind::InlineTextFrame => content::put(self.c, &s.sha, &self.bytes(&s, 0, s.len)?),
            Kind::LargeSeekable => {
                content::put_stream(self.c, &s.sha, s.len as u64, &mut self.seekable(&s)?)
            }
            Kind::ExternalPin => self.external(&s),
        }
    }
    pub(super) fn read_all_blobs(&self) -> Result<Vec<ArchiveBlob>, StoreError> {
        let mut blobs = Vec::with_capacity(self.count);
        for i in 0..self.count {
            let slot = self.slot(i)?;
            let bytes = self.bytes(&slot, 0, slot.len)?;
            blobs.push(ArchiveBlob {
                sha256: slot.sha,
                bytes,
            });
        }
        Ok(blobs)
    }
    pub(super) fn decode(&self, owner: &str, session: &str) -> Result<DecodedArchive, StoreError> {
        check(
            crate::namespace::find_id(self.c, owner, session)?.map(|id| id.as_i64())
                == Some(self.id.namespace_id),
        )?;
        let mut meta = SessionArchiveMeta {
            owner: owner.into(),
            session: session.into(),
            ..Default::default()
        };
        domains!(read_domains, self, meta);
        let entries = self.range(0, i64::MAX as u64, false, usize::MAX, |_| true)?;
        check(
            entries.len() == self.facts
                && entries.last().is_some_and(|e| {
                    e.0.sequence == self.tail.0 && e.0.prefix_digest == self.tail.1
                }),
        )?;
        let mut previous = 0;
        for Entry(h, f) in entries {
            check(h.sequence > previous)?;
            previous = h.sequence;
            meta.history.push(h);
            meta.facts.push(f);
        }
        let pins: Vec<(String, i64)> = self.domain(5, 0)?;
        let mut pos = 0;
        let mut large_end = 0;
        for i in 0..self.count {
            let slot = self.slot(i)?;
            if slot.kind == Kind::LargeSeekable {
                check(slot.offset == large_end)?;
                large_end = bounds(large_end, slot.stored, self.parts[4].len)?;
            }
            if slot.kind == Kind::ExternalPin {
                check(
                    pins.get(pos)
                        .is_some_and(|(sha, len)| sha == &slot.sha && *len == slot.len as i64),
                )?;
                self.external(&slot)?;
                pos += 1;
            }
        }
        check(
            large_end == self.parts[4].len
                && pos == pins.len()
                && pos
                    == self.c.query_row(
                        "SELECT count(*) FROM agent_archive_content_pins WHERE namespace_id=?",
                        [self.id.namespace_id],
                        |r| r.get::<_, usize>(0),
                    )?,
        )?;
        Ok(DecodedArchive {
            meta,
            count: self.count,
            generation: self.id.generation,
        })
    }
}
struct Slot {
    sha: String,
    len: usize,
    kind: Kind,
    frame: usize,
    offset: usize,
    stored: usize,
}
fn read_range(
    mut reader: impl Read + Seek,
    start: usize,
    len: usize,
) -> Result<Vec<u8>, StoreError> {
    reader.seek(SeekFrom::Start(start as u64))?;
    let mut out = Vec::new();
    reader.take(len as u64).read_to_end(&mut out)?;
    check(out.len() == len)?;
    Ok(out)
}

impl ArchiveReader<'_> {
    pub fn tail(&self) -> (u64, String) {
        (self.tail.0 as u64, self.tail.1.clone())
    }
    pub fn tail_sequence(&self) -> u64 {
        self.tail.0 as u64
    }
    pub fn run_fact_through(
        &self,
        run: &str,
        bound: u64,
    ) -> Result<Option<(u64, u64)>, StoreError> {
        let clamped = bound.min(self.tail_sequence());
        Ok(self
            .range(0, clamped, true, 1, |e| e.0.run == run)?
            .pop()
            .map(|e| (e.sequence(), e.1.revision as u64)))
    }
    pub fn admission(&self, run: RunId) -> Result<Entry, StoreError> {
        let name = run.to_string();
        let seq: Option<u64> = self
            .c
            .prepare_cached("SELECT admission_sequence FROM agent_runs WHERE run=?")?
            .query_row([&name], |r| r.get(0))
            .optional()?;
        if let Some(seq) = seq {
            return self
                .at(seq)?
                .filter(|e| e.1.revision == 1 && e.0.run == name)
                .ok_or_else(|| invalid("missing archive admission"));
        }
        self.range(0, self.tail_sequence(), false, 1, |e| {
            e.0.run == name && e.1.revision == 1
        })?
        .pop()
        .ok_or_else(|| invalid("missing archive admission"))
    }
    pub fn cell_owner(
        &self,
        run: RunId,
        cell: &str,
    ) -> Result<maka_agent_facts::cells::CellOwner, StoreError> {
        let name = run.to_string();
        let mut needed = std::collections::HashSet::with_capacity(1);
        needed.insert((name.as_str(), cell));
        self.cell_owners_for(&needed)?
            .remove(&(name, cell.to_owned()))
            .ok_or_else(|| invalid("missing archive cell"))
    }
    pub fn content(
        &self,
        run: RunId,
        reference: &maka_agent_facts::durable::ContentRef,
        through: Option<u64>,
        start: u64,
        size: u64,
    ) -> Result<Vec<u8>, StoreError> {
        reference.validate().map_err(invalid)?;
        check(start <= reference.bytes && reference.bytes <= i32::MAX as u64)?;
        let len = size.min(reference.bytes - start) as usize;
        let name = run.to_string();
        let run_idx = self
            .domain::<String>(2, 0)?
            .binary_search(&name)
            .map_err(|_| invalid("missing archive run"))?;
        let key = id_key(&reference.digest);
        let part = &self.parts[2];
        for i in part.position(key)..part.frames().len() {
            let frame = self.frame(2, i)?;
            check(frame.bytes.len().is_multiple_of(24))?;
            for row in frame.bytes.as_chunks::<24>().0 {
                if wide(row, 0) != key
                    || num(row, 8) != run_idx
                    || through.is_some_and(|cut| wide(row, 16) > cut)
                {
                    continue;
                }
                let slot = self.slot(num(row, 12))?;
                if slot.sha == reference.digest && slot.len as u64 == reference.bytes {
                    return self.bytes(&slot, start as usize, len);
                }
            }
            if wide(&part.dir.bytes, i * DESC) > key {
                break;
            }
        }
        for row in self
            .domain::<SnapshotAdoptionRow>(2, 23)?
            .into_iter()
            .filter(|r| r.run == name)
        {
            let Some(entry) = self.by_id(&row.fact)? else {
                return Err(invalid("missing snapshot admission"));
            };
            check(entry.0.run == name)?;
            if through.is_some_and(|bound| entry.sequence() > bound) {
                continue;
            }
            let cid=self.c.prepare_cached(
                "SELECT b.id FROM agent_history_snapshot_pins p
                 JOIN agent_history_snapshots s USING(snapshot) JOIN contents b ON b.id=p.content_id
                 WHERE p.snapshot=? AND b.content_sha256=? AND COALESCE(b.logical_bytes,length(b.payload))=?")?
                .query_row(params![row.snapshot,reference.digest,reference.bytes],|r|r.get(0)).optional()?;
            if let Some(cid) = cid {
                return read_range(content::open_by_id(self.c, cid)?, start as usize, len);
            }
        }
        Err(invalid(
            "content is not owned by this Run within the captured source cut",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn malformed_archive_fails_closed() {
        let (_temp, c, owner, session, _) = super::super::tests::offline(131).await;
        let tx = c.unchecked_transaction().unwrap();
        assert!(matches!(
            freeze_session_sync(&tx, &owner, &session, 1).unwrap(),
            FreezeOutcome::Frozen { .. }
        ));
        tx.commit().unwrap();
        let (ns, payload): (i64, Vec<u8>) = c
            .query_row(
                "SELECT namespace_id,payload FROM agent_session_archives",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        for pos in [
            4,
            8,
            12,
            20,
            36,
            40,
            48,
            80,
            HEADER - 1,
            HEADER + 4 + 24,
            HEADER + 4 + DESC,
            HEADER + 4 + num(&payload, HEADER),
        ] {
            let mut bad = payload.clone();
            bad[pos] ^= 255;
            if pos == 36 {
                bad[36..40].fill(255);
            }
            if pos == 48 {
                bad[48..56].fill(255);
            }
            if pos == HEADER + 4 + 24 {
                let end = HEADER + 4 + num(&bad, HEADER);
                let checksum = hash(&bad[HEADER + 4..end]);
                bad[64..80].copy_from_slice(&checksum);
            }
            if pos < HEADER - 16 || pos == HEADER + 4 + 24 {
                let checksum = hash(&bad[..HEADER - 16]);
                bad[HEADER - 16..HEADER].copy_from_slice(&checksum);
            }
            c.execute("UPDATE agent_session_archives SET payload=?", [bad])
                .unwrap();
            assert!(
                decode_v2_archive(&c, ns, &owner, &session).is_err(),
                "offset {pos}"
            );
        }
        c.execute(
            "UPDATE agent_session_archives SET payload=?,archive_generation=2",
            [payload],
        )
        .unwrap();
        assert!(decode_v2_archive(&c, ns, &owner, &session).is_err());
    }
}
