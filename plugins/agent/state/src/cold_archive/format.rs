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
const MAX_INDEX: usize = 32 << 20;
const MAX_BLOBS: usize = 2_000_000;
const HEADER: usize = 40 + 6 * 40 + 16;
const DESC: usize = 44;
const SLOT: usize = 48;
const SLOTS: usize = 2048;
const LARGE: usize = content::SEEKABLE_FRAME_BYTES;
const VIEWS: u64 = 100;
const IDS: u64 = 1 << 63;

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
    ) -> Result<(), StoreError> {
        self.frame_with_codec(key, CODEC_ZSTD, data, compressor)
    }
    fn frame_with_codec(
        &mut self,
        key: u64,
        codec: u32,
        data: &[u8],
        compressor: &mut zstd::bulk::Compressor<'_>,
    ) -> Result<(), StoreError> {
        check(
            !data.is_empty() && data.len() <= MAX_FRAME && self.directory.len() + DESC <= MAX_FRAME,
        )?;
        let compressed = compressor.compress(data)?;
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
    ) -> Result<(), StoreError> {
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
) -> Result<(), StoreError> {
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
        check(section.raw + buf.len() <= MAX_INDEX)?;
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
    check(section.raw <= MAX_INDEX)
}

fn access_index(
    aux: &mut Section,
    m: &SessionArchiveMeta,
    keys: &[u64],
    compressor: &mut zstd::bulk::Compressor<'_>,
) -> Result<(), StoreError> {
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
) -> Result<EncodedArchive, StoreError> {
    check(cids.len() <= MAX_BLOBS && generation > 0)?;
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
    aux.domain(24, &metadata, &mut compressor)?;
    {
        let mut views_buf = Vec::new();
        let mut last_idx = 0u64;
        for (i, run) in m.runs.iter().enumerate() {
            let id: RunId = serde_json::from_value(serde_json::Value::String(run.clone()))?;
            let view = crate::sql::load(c, id, &[], false)?;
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
    for (i, &cid) in cids.iter().enumerate() {
        let (sha, len): (String, usize) = info.query_row([cid], |r| Ok((r.get(0)?, r.get(1)?)))?;
        check(len <= i32::MAX as usize && (!bodies[i] || len <= MAX_FACT))?;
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
    check(aux.raw <= 128 << 20 && manifest.raw <= MAX_BLOBS * 96)?;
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
        total = bounds(total, len, i32::MAX as usize)?;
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
impl Part {
    fn frames(&self) -> impl DoubleEndedIterator<Item = &[u8]> + ExactSizeIterator {
        self.dir.bytes.chunks_exact(DESC)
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
    recent: std::cell::RefCell<[Option<(usize, Arc<Frame>)>; 4]>,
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
        for (i, d) in h[40..HEADER - 16].chunks_exact(40).enumerate() {
            check(wide(d, 0) == offset as u64)?;
            let len = usize::try_from(wide(d, 8)).map_err(|_| invalid("oversized section"))?;
            let end = bounds(offset, len, stored)?;
            check(len >= 4)?;
            let raw = wide(d, 16);
            check(
                (i != 0 || raw <= MAX_INDEX as u64)
                    && (i != 1 || raw == (count * SLOT) as u64)
                    && (i != 2 || raw <= 128 << 20)
                    && (i != 5 || raw <= (count * 96) as u64),
            )?;
            let sum: [u8; 16] = d[24..].try_into().unwrap();
            let read_dir = || {
                let mut size = [0; 4];
                blob.read_at_exact(&mut size, offset)?;
                let n = num(&size, 0);
                check(n <= MAX_FRAME && n % DESC == 0 && (i != 4 || n == 0))?;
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
                for (fidx, desc) in data.chunks_exact(DESC).enumerate() {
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
        }))
    }
    fn text_dict(&self) -> Result<Arc<cache::CachedDict>, StoreError> {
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
        if self.verify {
            let bytes = build()?;
            return Ok(cache::uncached_dict(&bytes));
        }
        cache::load_dict(Key(self.id, start, sum), raw, build)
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
        if !self.verify
            && i < 4
            && let Some((idx, frame)) = &self.recent.borrow()[i]
            && *idx == index
        {
            return Ok(Arc::clone(frame));
        }
        let decode_fn = || -> Result<Vec<u8>, StoreError> {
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
        if !self.verify && i < 4 {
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
        check(wide(d, 0) >= VIEWS && wide(d, 0) < IDS)?;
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
    pub fn tool_metadata(
        &self,
        seq: u64,
    ) -> Result<Option<(bool, bool, u32, Option<String>)>, StoreError> {
        Ok(self
            .domain::<(u64, _)>(2, 24)?
            .into_iter()
            .find(|r| r.0 == seq)
            .map(|r| r.1))
    }
    pub fn attempt_ids(&self) -> Result<Vec<AttemptIdRow>, StoreError> {
        self.domain(2, 9)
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
            let mut data = f.bytes.as_slice();
            let mut page = Vec::new();
            let mut last = if idx == 0 {
                0
            } else {
                wide(&p.dir.bytes, (idx - 1) * DESC)
            };
            while !data.is_empty() {
                check(data.len() >= 84)?;
                let end = bounds(84, num(data, 80), data.len())?;
                let seq = wide(data, 0);
                check(
                    seq > last
                        && seq <= i64::MAX as u64
                        && wide(data, 8) > 0
                        && wide(data, 8) <= seq
                        && data[76..80].iter().all(|&b| b <= 1),
                )?;
                last = seq;
                if seq > after && seq <= through {
                    let (run, fact_id, kind, step, attempt, tool_use_id, tool_name): (
                        String,
                        String,
                        _,
                        _,
                        _,
                        _,
                        _,
                    ) = serde_json::from_slice(&data[84..end])?;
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
                    check(seq <= i64::MAX as u64 && (entry.1.body_blob as usize) < self.count)?;
                    if keep(&entry) {
                        page.push(entry);
                    }
                }
                data = &data[end..];
            }
            check(last == wide(&p.dir.bytes, idx * DESC))?;
            if reverse {
                page.reverse()
            }
            out.extend(page.into_iter().take(limit - out.len()));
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
            check(f.bytes.len() % 16 == 0)?;
            for d in f.bytes.chunks_exact(16).filter(|d| wide(d, 0) == key) {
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
    pub fn admission(&self, run: RunId) -> Result<Entry, StoreError> {
        let name = run.to_string();
        let seq = self
            .c
            .prepare_cached("SELECT admission_sequence FROM agent_runs WHERE run=?")?
            .query_row([&name], |r| r.get(0))?;
        self.at(seq)?
            .filter(|e| e.1.revision == 1 && e.0.run == name)
            .ok_or_else(|| invalid("missing archive admission"))
    }
    pub fn cell_owner(
        &self,
        run: RunId,
        cell: &str,
    ) -> Result<maka_agent_facts::cells::CellOwner, StoreError> {
        let name = run.to_string();
        let row = self
            .domain::<CellRow>(2, 6)?
            .into_iter()
            .find(|r| r.cell == cell && r.run.as_ref() == Some(&name))
            .ok_or_else(|| invalid("missing archive cell"))?;
        Ok(serde_json::from_str::<maka_agent_facts::cells::CellView>(&row.body)?.owner)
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
            check(frame.bytes.len() % 24 == 0)?;
            for row in frame.bytes.chunks_exact(24) {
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
        let (_temp, c, owner, session, _) = super::super::tests::offline(115).await;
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
