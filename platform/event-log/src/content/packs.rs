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

use crate::StoreError;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const ENCODING_PACKED: i64 = 4;
pub const PACK_POINTER_BYTES: usize = 20;
pub const PACK_TARGET_LOGICAL_BYTES: usize = 2 * 1024 * 1024;
pub const PACK_MAX_ROWS: usize = 4096;
pub const PACK_MAX_ROW_LOGICAL_BYTES: usize = 256 * 1024;
pub const PACK_ZSTD_LEVEL: i32 = 9;
pub const PACK_MIN_ROWS_BACKGROUND: usize = 256;
pub const PACK_MIN_LOGICAL_BACKGROUND: usize = 512 * 1024;
pub const PACK_MIN_ROWS_COMPACT: usize = 16;
pub const PACK_MIN_LOGICAL_COMPACT: usize = 16 * 1024;

const PACK_CACHE_MAX_ENTRIES: usize = 8;
const PACK_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

struct CachedPack {
    key: (i64, u32),
    bytes: Arc<[u8]>,
}

struct PackCache {
    entries: VecDeque<CachedPack>,
    total_bytes: usize,
}

impl PackCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(PACK_CACHE_MAX_ENTRIES),
            total_bytes: 0,
        }
    }

    fn get(&mut self, key: (i64, u32)) -> Option<Arc<[u8]>> {
        let pos = self.entries.iter().position(|e| e.key == key)?;
        let entry = self.entries.remove(pos)?;
        let bytes = Arc::clone(&entry.bytes);
        self.entries.push_back(entry);
        Some(bytes)
    }

    fn insert(&mut self, key: (i64, u32), bytes: Arc<[u8]>) {
        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            if let Some(old) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
            }
        }
        let len = bytes.len();
        if len > PACK_CACHE_MAX_BYTES {
            return;
        }
        while self.entries.len() >= PACK_CACHE_MAX_ENTRIES
            || self.total_bytes.saturating_add(len) > PACK_CACHE_MAX_BYTES
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.push_back(CachedPack { key, bytes });
    }
}

static PACK_CACHE: OnceLock<Mutex<PackCache>> = OnceLock::new();

fn pack_cache() -> &'static Mutex<PackCache> {
    PACK_CACHE.get_or_init(|| Mutex::new(PackCache::new()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PackPointer {
    pub(crate) pack_id: i64,
    pub(crate) offset: usize,
    pub(crate) len: usize,
    pub(crate) tag: u32,
}

impl PackPointer {
    pub(crate) fn encode(self) -> Result<[u8; PACK_POINTER_BYTES], StoreError> {
        let pack_id = u64::try_from(self.pack_id)
            .map_err(|_| StoreError::InvalidTransition("negative content pack id".into()))?;
        let offset = u32::try_from(self.offset)
            .map_err(|_| StoreError::InvalidTransition("content pack offset exceeds u32".into()))?;
        let len = u32::try_from(self.len)
            .map_err(|_| StoreError::InvalidTransition("content pack slice exceeds u32".into()))?;
        let mut out = [0u8; PACK_POINTER_BYTES];
        out[0..8].copy_from_slice(&pack_id.to_le_bytes());
        out[8..12].copy_from_slice(&offset.to_le_bytes());
        out[12..16].copy_from_slice(&len.to_le_bytes());
        out[16..20].copy_from_slice(&self.tag.to_le_bytes());
        Ok(out)
    }

    pub(crate) fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != PACK_POINTER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid content pack pointer length {}", bytes.len()),
            ));
        }
        let pack_id_u64 = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
        let pack_id = i64::try_from(pack_id_u64).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "content pack id overflows i64")
        })?;
        let offset = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let tag = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        Ok(Self {
            pack_id,
            offset,
            len,
            tag,
        })
    }
}

fn pack_tag(compressed: &[u8]) -> u32 {
    let digest = Sha256::digest(compressed);
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
}

fn decompress_pack(compressed: &[u8], logical_bytes: i64, expected_tag: u32) -> io::Result<Arc<[u8]>> {
    let actual_tag = pack_tag(compressed);
    if actual_tag != expected_tag {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "content pack tag mismatch",
        ));
    }
    let expected = usize::try_from(logical_bytes).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "invalid content pack logical_bytes")
    })?;
    let mut out = vec![0u8; expected];
    let written = super::decode_zstd_into(compressed, &mut out)?;
    if written != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("content pack decoded {written} bytes, expected {expected}"),
        ));
    }
    Ok(Arc::from(out))
}

fn slice_pack(pack: &[u8], ptr: PackPointer) -> io::Result<Vec<u8>> {
    let end = ptr
        .offset
        .checked_add(ptr.len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "pack slice overflow"))?;
    if end > pack.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "content pack slice exceeds pack bounds",
        ));
    }
    Ok(pack[ptr.offset..end].to_vec())
}

fn load_pack_from_conn(conn: &Connection, ptr: PackPointer) -> io::Result<Arc<[u8]>> {
    if let Ok(mut guard) = pack_cache().lock()
        && let Some(hit) = guard.get((ptr.pack_id, ptr.tag))
    {
        return Ok(hit);
    }
    let (logical_bytes, compressed): (i64, Vec<u8>) = conn
        .prepare_cached("SELECT logical_bytes, payload FROM content_packs WHERE id = ?1")
        .map_err(io::Error::other)?
        .query_row([ptr.pack_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("content pack {} missing", ptr.pack_id),
            )
        })?;
    let pack = decompress_pack(&compressed, logical_bytes, ptr.tag)?;
    if let Ok(mut guard) = pack_cache().lock() {
        guard.insert((ptr.pack_id, ptr.tag), Arc::clone(&pack));
    }
    Ok(pack)
}

/// Separate read-only SQLite connection bound lazily on cache miss so SQL scalar UDFs
/// never run reentrant queries on the caller's active statement connection.
pub(crate) struct PackReader {
    db_path: Option<PathBuf>,
    conn: Mutex<Option<Connection>>,
}

impl PackReader {
    pub(crate) fn for_connection(connection: &Connection) -> Self {
        let db_path = connection
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        Self {
            db_path,
            conn: Mutex::new(None),
        }
    }

    pub(crate) fn decode_slice(&self, pointer_bytes: &[u8]) -> io::Result<Vec<u8>> {
        let ptr = PackPointer::decode(pointer_bytes)?;
        if let Ok(mut guard) = pack_cache().lock()
            && let Some(hit) = guard.get((ptr.pack_id, ptr.tag))
        {
            return slice_pack(&hit, ptr);
        }
        let path = self.db_path.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot resolve packed content via SQL UDF on an in-memory database",
            )
        })?;
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| io::Error::other("pack reader lock poisoned"))?;
        if guard.is_none() {
            let ro = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(io::Error::other)?;
            let _ = ro.pragma_update(None, "query_only", "ON");
            let _ = ro.pragma_update(None, "cache_size", -1024i64);
            let _ = ro.busy_timeout(std::time::Duration::from_secs(5));
            *guard = Some(ro);
        }
        let ro = guard.as_ref().expect("initialized pack reader connection");
        let pack = load_pack_from_conn(ro, ptr)?;
        slice_pack(&pack, ptr)
    }
}

pub(crate) fn decode_packed_with_conn(
    conn: &Connection,
    pointer_bytes: &[u8],
    expected_len: Option<usize>,
) -> Result<Vec<u8>, StoreError> {
    let ptr = PackPointer::decode(pointer_bytes)?;
    if let Some(expected) = expected_len
        && ptr.len != expected
    {
        return Err(StoreError::InvalidTransition(format!(
            "packed content length {} differs from logical_bytes {expected}",
            ptr.len
        )));
    }
    let pack = load_pack_from_conn(conn, ptr)?;
    Ok(slice_pack(&pack, ptr)?)
}

pub(crate) struct PackCandidateRow {
    pub(crate) id: i64,
    pub(crate) encoding: i64,
    pub(crate) logical_bytes: Option<i64>,
    pub(crate) payload: Vec<u8>,
}

pub(crate) struct PackCandidates {
    pub(crate) rows: Vec<PackCandidateRow>,
    pub(crate) next_cursor: i64,
    pub(crate) logical_bytes: usize,
}

pub(crate) struct PreparedPackEntry {
    pub(crate) id: i64,
    pub(crate) offset: usize,
    pub(crate) len: usize,
}

pub(crate) struct PreparedPack {
    pub(crate) entries: Vec<PreparedPackEntry>,
    pub(crate) logical_bytes: usize,
    pub(crate) compressed: Vec<u8>,
    pub(crate) tag: u32,
    pub(crate) next_cursor: i64,
    pub(crate) bytes_saved: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PackBatchReport {
    pub packed_rows: usize,
    pub bytes_saved: u64,
    pub done: bool,
}

fn has_pack_tables(conn: &Connection) -> Result<bool, StoreError> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='content_packs')",
        )?
        .query_row([], |row| row.get(0))?)
}

/// Phase 1 (short read): select up to PACK_TARGET_LOGICAL_BYTES of unpacked contents rows
/// in chronological id order so consecutive facts/cells from the same session share one pack.
pub(crate) fn fetch_pack_candidates(
    conn: &Connection,
    min_rows: usize,
    min_logical_bytes: usize,
) -> Result<Option<PackCandidates>, StoreError> {
    if conn.path().is_none_or(|p| p.is_empty()) || !has_pack_tables(conn)? {
        return Ok(None);
    }
    let cursor_id: i64 = conn
        .prepare_cached("SELECT cursor_id FROM content_pack_state WHERE singleton = 1")?
        .query_row([], |row| row.get(0))
        .optional()?
        .unwrap_or(0);

    // Exclude raw blobs >= COMPRESS_THRESHOLD_BYTES (already incompressible media like PNG/JPEG)
    // and large seekable blobs > PACK_MAX_ROW_LOGICAL_BYTES (preserve O(64 KiB) range streaming).
    let mut stmt = conn.prepare_cached(
        "SELECT id, encoding, logical_bytes, COALESCE(logical_bytes, length(payload)), length(payload)
         FROM contents
         WHERE id > ?1
           AND pack_id IS NULL
           AND encoding IN (0, 1, 2, 3)
           AND NOT (encoding = 0 AND length(payload) >= ?2)
           AND COALESCE(logical_bytes, length(payload)) <= ?3
           AND NOT EXISTS(SELECT 1 FROM pending_content_releases p WHERE p.content_id = contents.id)
         ORDER BY id ASC
         LIMIT ?4",
    )?;
    let meta: Vec<(i64, i64, Option<i64>, usize, usize)> = stmt
        .query_map(
            params![
                cursor_id,
                super::COMPRESS_THRESHOLD_BYTES as i64,
                PACK_MAX_ROW_LOGICAL_BYTES as i64,
                PACK_MAX_ROWS as i64,
            ],
            |row| {
                let id: i64 = row.get(0)?;
                let enc: i64 = row.get(1)?;
                let lb: Option<i64> = row.get(2)?;
                let logical: i64 = row.get(3)?;
                let stored: i64 = row.get(4)?;
                Ok((
                    id,
                    enc,
                    lb,
                    usize::try_from(logical.max(0)).unwrap_or(0),
                    usize::try_from(stored.max(0)).unwrap_or(0),
                ))
            },
        )?
        .collect::<rusqlite::Result<_>>()?;

    if meta.is_empty() {
        return Ok(None);
    }

    let mut selected_ids = Vec::new();
    let mut total_logical = 0usize;
    let mut next_cursor = cursor_id;
    for (id, _enc, _lb, logical, _stored) in meta {
        if !selected_ids.is_empty()
            && total_logical.saturating_add(logical) > PACK_TARGET_LOGICAL_BYTES
        {
            break;
        }
        selected_ids.push(id);
        total_logical = total_logical.saturating_add(logical);
        next_cursor = id;
    }

    if selected_ids.len() < min_rows && total_logical < min_logical_bytes {
        return Ok(None);
    }

    let mut fetch_row = conn.prepare_cached(
        "SELECT id, encoding, logical_bytes, payload FROM contents WHERE id = ?1 AND pack_id IS NULL",
    )?;
    let mut rows = Vec::with_capacity(selected_ids.len());
    for id in selected_ids {
        if let Some(row) = fetch_row
            .query_row([id], |r| {
                Ok(PackCandidateRow {
                    id: r.get(0)?,
                    encoding: r.get(1)?,
                    logical_bytes: r.get(2)?,
                    payload: r.get(3)?,
                })
            })
            .optional()?
        {
            rows.push(row);
        }
    }
    if rows.len() < min_rows && total_logical < min_logical_bytes {
        return Ok(None);
    }
    Ok(Some(PackCandidates {
        rows,
        next_cursor,
        logical_bytes: total_logical,
    }))
}

/// Phase 2 (off writer thread): decode loose rows, concatenate contiguously, compress with
/// zstd -9, and return a PreparedPack only when strictly >= 10% smaller than loose storage.
pub(crate) fn build_pack(candidates: PackCandidates) -> Result<Option<PreparedPack>, StoreError> {
    let mut raw_buf = Vec::with_capacity(candidates.logical_bytes);
    let mut entries = Vec::with_capacity(candidates.rows.len());
    let mut actual_stored = 0usize;
    for row in candidates.rows {
        actual_stored = actual_stored.saturating_add(row.payload.len());
        let decoded = super::decode(row.payload, row.encoding, row.logical_bytes)?;
        let offset = raw_buf.len();
        let len = decoded.len();
        raw_buf.extend_from_slice(&decoded);
        entries.push(PreparedPackEntry {
            id: row.id,
            offset,
            len,
        });
    }
    if raw_buf.is_empty() || entries.is_empty() {
        return Ok(None);
    }
    let compressed = zstd::bulk::compress(&raw_buf, PACK_ZSTD_LEVEL)?;
    let new_total = compressed
        .len()
        .saturating_add(entries.len().saturating_mul(PACK_POINTER_BYTES));
    // Require at least 10% real payload savings over current loose storage.
    if new_total.saturating_mul(10) >= actual_stored.saturating_mul(9) {
        return Ok(None);
    }
    let tag = pack_tag(&compressed);
    let bytes_saved = actual_stored.saturating_sub(new_total) as u64;
    Ok(Some(PreparedPack {
        entries,
        logical_bytes: raw_buf.len(),
        compressed,
        tag,
        next_cursor: candidates.next_cursor,
        bytes_saved,
    }))
}

/// Phase 3 (short writer tx): insert one immutable pack and repoint packed contents rows.
pub(crate) fn apply_pack(
    conn: &mut Connection,
    prepared: Option<PreparedPack>,
    advance_cursor: i64,
) -> Result<PackBatchReport, StoreError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut packed_rows = 0usize;
    let mut bytes_saved = 0u64;
    if let Some(pack) = prepared {
        let logical_i64 = i64::try_from(pack.logical_bytes)
            .map_err(|_| StoreError::InvalidTransition("pack logical_bytes overflow".into()))?;
        tx.prepare_cached("INSERT INTO content_packs(logical_bytes, payload) VALUES (?1, ?2)")?
            .execute(params![logical_i64, pack.compressed.as_slice()])?;
        let pack_id = tx.last_insert_rowid();
        {
            let mut update = tx.prepare_cached(
                "UPDATE contents
                 SET payload = ?1, encoding = ?2, logical_bytes = ?3, pack_id = ?4
                 WHERE id = ?5 AND pack_id IS NULL AND encoding IN (0, 1, 2, 3)",
            )?;
            for entry in &pack.entries {
                let ptr = PackPointer {
                    pack_id,
                    offset: entry.offset,
                    len: entry.len,
                    tag: pack.tag,
                }
                .encode()?;
                let changed = update.execute(params![
                    ptr.as_slice(),
                    ENCODING_PACKED,
                    entry.len as i64,
                    pack_id,
                    entry.id,
                ])?;
                packed_rows += changed;
            }
        }
        if packed_rows == 0 {
            tx.execute("DELETE FROM content_packs WHERE id = ?1", [pack_id])?;
        } else {
            bytes_saved = pack.bytes_saved;
        }
        tx.execute(
            "UPDATE content_pack_state SET cursor_id = MAX(cursor_id, ?1) WHERE singleton = 1",
            [pack.next_cursor],
        )?;
    } else {
        tx.execute(
            "UPDATE content_pack_state SET cursor_id = MAX(cursor_id, ?1) WHERE singleton = 1",
            [advance_cursor],
        )?;
    }
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(PackBatchReport {
        packed_rows,
        bytes_saved,
        done: false,
    })
}

/// Remove unreferenced content_packs rows after session/content deletion.
pub(crate) fn sweep_orphan_packs(conn: &mut Connection) -> Result<usize, StoreError> {
    if !has_pack_tables(conn)? {
        return Ok(0);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let deleted = tx.execute(
        "DELETE FROM content_packs
         WHERE NOT EXISTS(SELECT 1 FROM contents c WHERE c.pack_id = content_packs.id)",
        [],
    )?;
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(deleted)
}

/// Synchronous one-pack step used by compact_storage() (yields between packs).
pub(crate) fn pack_one_step_sync(
    conn: &mut Connection,
    min_rows: usize,
    min_logical_bytes: usize,
) -> Result<PackBatchReport, StoreError> {
    let Some(candidates) = fetch_pack_candidates(conn, min_rows, min_logical_bytes)? else {
        let _ = sweep_orphan_packs(conn)?;
        return Ok(PackBatchReport {
            packed_rows: 0,
            bytes_saved: 0,
            done: true,
        });
    };
    let advance_cursor = candidates.next_cursor;
    let prepared = build_pack(candidates)?;
    apply_pack(conn, prepared, advance_cursor)
}
