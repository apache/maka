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
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{
    Arc, Condvar, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

pub const ENCODING_PACKED: i64 = 4;
pub const PACK_POINTER_BYTES: usize = 20;
pub const PACK_TARGET_LOGICAL_BYTES: usize = 2 * 1024 * 1024;
pub const PACK_MAX_ROWS: usize = 4096;
pub const PACK_MAX_ROW_LOGICAL_BYTES: usize = super::SEEKABLE_FRAME_BYTES;
pub const PACK_ZSTD_LEVEL: i32 = 9;
pub const PACK_MIN_ROWS_BACKGROUND: usize = 256;
pub const PACK_MIN_LOGICAL_BACKGROUND: usize = 512 * 1024;
pub const PACK_MIN_ROWS_COMPACT: usize = 16;
pub const PACK_MIN_LOGICAL_COMPACT: usize = 16 * 1024;

const PACK_CACHE_SHARDS: usize = 16;
const PACK_COMPRESSOR_SLOTS: usize = 2;

static PACK_COMPRESSOR_POOL: OnceLock<
    [Mutex<Option<zstd::bulk::Compressor<'static>>>; PACK_COMPRESSOR_SLOTS],
> = OnceLock::new();
static PACK_COMPRESSOR_NEXT: AtomicUsize = AtomicUsize::new(0);

/// Compress pack payloads using a bounded 2-slot Zstd-9 compressor pool so Tokio
/// spawn_blocking worker threads cannot multiply ~10.5 MiB ZSTD_CCtx allocations.
/// Discards and rebuilds the slot's compressor on error to avoid state pollution.
pub(crate) fn compress_pack_level(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let pool = PACK_COMPRESSOR_POOL.get_or_init(|| std::array::from_fn(|_| Mutex::new(None)));
    let start = PACK_COMPRESSOR_NEXT.fetch_add(1, Ordering::Relaxed) % PACK_COMPRESSOR_SLOTS;
    let mut acquired = None;
    for offset in 0..PACK_COMPRESSOR_SLOTS {
        if let Ok(guard) = pool[(start + offset) % PACK_COMPRESSOR_SLOTS].try_lock() {
            acquired = Some(guard);
            break;
        }
    }
    let mut slot = match acquired {
        Some(guard) => guard,
        None => pool[start].lock().unwrap_or_else(|e| e.into_inner()),
    };
    if slot.is_none() {
        *slot = Some(zstd::bulk::Compressor::new(PACK_ZSTD_LEVEL)?);
    }
    match slot
        .as_mut()
        .expect("pack compressor initialized")
        .compress(bytes)
    {
        Ok(out) => Ok(out),
        Err(err) => {
            *slot = None;
            Err(err)
        }
    }
}

type PackCacheKey = (i64, u32);

struct CachedPack {
    key: PackCacheKey,
    bytes: Arc<[u8]>,
}

struct InFlightPack {
    result: Mutex<Option<Option<Arc<[u8]>>>>,
    ready: Condvar,
}

impl InFlightPack {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn wait(&self) -> Option<Arc<[u8]>> {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        while guard.is_none() {
            guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        guard.as_ref().and_then(|v| v.as_ref().map(Arc::clone))
    }

    fn finish(&self, bytes: Option<Arc<[u8]>>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(bytes);
        self.ready.notify_all();
    }
}

struct PackCacheState {
    entries: VecDeque<CachedPack>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    in_flight: HashMap<PackCacheKey, Arc<InFlightPack>>,
}

impl PackCacheState {
    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(max_entries),
            total_bytes: 0,
            max_entries,
            max_bytes,
            in_flight: HashMap::new(),
        }
    }

    fn get(&mut self, key: PackCacheKey) -> Option<Arc<[u8]>> {
        let pos = self.entries.iter().position(|e| e.key == key)?;
        let entry = self.entries.remove(pos)?;
        let bytes = Arc::clone(&entry.bytes);
        self.entries.push_back(entry);
        Some(bytes)
    }

    fn insert(&mut self, key: PackCacheKey, bytes: Arc<[u8]>) {
        if let Some(pos) = self.entries.iter().position(|e| e.key == key)
            && let Some(old) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
        }
        let len = bytes.len();
        if self.max_entries == 0 || len > self.max_bytes {
            return;
        }
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(len) > self.max_bytes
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

struct PackCache {
    state: Mutex<PackCacheState>,
}

struct InFlightGuard<'a> {
    cache: &'a PackCache,
    key: PackCacheKey,
    flight: Arc<InFlightPack>,
    settled: bool,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        {
            let mut state = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .in_flight
                .get(&self.key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.flight))
            {
                state.in_flight.remove(&self.key);
            }
        }
        self.flight.finish(None);
    }
}

impl PackCache {
    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(PackCacheState::with_limits(max_entries, max_bytes)),
        }
    }

    fn get(&self, key: PackCacheKey) -> Option<Arc<[u8]>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
    }

    fn get_or_load<F>(&self, key: PackCacheKey, load: F) -> io::Result<Arc<[u8]>>
    where
        F: FnOnce() -> io::Result<Arc<[u8]>>,
    {
        let flight = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = state.get(key) {
                return Ok(hit);
            }
            if let Some(existing) = state.in_flight.get(&key) {
                Err(Arc::clone(existing))
            } else {
                let created = Arc::new(InFlightPack::new());
                state.in_flight.insert(key, Arc::clone(&created));
                Ok(created)
            }
        };

        let flight = match flight {
            Ok(leader) => leader,
            Err(waiter) => {
                if let Some(bytes) = waiter.wait() {
                    return Ok(bytes);
                }
                // Leader failed or panicked; evaluate on this caller's snapshot without looping.
                let bytes = load()?;
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, Arc::clone(&bytes));
                return Ok(bytes);
            }
        };

        let mut guard = InFlightGuard {
            cache: self,
            key,
            flight: Arc::clone(&flight),
            settled: false,
        };
        let bytes = load()?;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.insert(key, Arc::clone(&bytes));
            if state
                .in_flight
                .get(&key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &flight))
            {
                state.in_flight.remove(&key);
            }
        }
        flight.finish(Some(Arc::clone(&bytes)));
        guard.settled = true;
        Ok(bytes)
    }
}

struct ShardedPackCache {
    shards: [PackCache; PACK_CACHE_SHARDS],
}

impl ShardedPackCache {
    fn with_limits(total_entries: usize, total_bytes: usize) -> Self {
        let per_shard_entries = (total_entries / PACK_CACHE_SHARDS).max(1);
        let per_shard_bytes = (total_bytes / PACK_CACHE_SHARDS).max(1);
        Self {
            shards: std::array::from_fn(|_| {
                PackCache::with_limits(per_shard_entries, per_shard_bytes)
            }),
        }
    }

    #[inline]
    fn shard_index(key: PackCacheKey) -> usize {
        // pack_id is SQLite AUTOINCREMENT (monotonically sequential), so modulo-16
        // stripes contiguous pack ranges perfectly evenly across all 16 shards.
        (key.0 as usize) & (PACK_CACHE_SHARDS - 1)
    }

    fn get(&self, key: PackCacheKey) -> Option<Arc<[u8]>> {
        self.shards[Self::shard_index(key)].get(key)
    }

    fn get_or_load<F>(&self, key: PackCacheKey, load: F) -> io::Result<Arc<[u8]>>
    where
        F: FnOnce() -> io::Result<Arc<[u8]>>,
    {
        self.shards[Self::shard_index(key)].get_or_load(key, load)
    }
}

static PACK_CACHE: OnceLock<ShardedPackCache> = OnceLock::new();

fn pack_cache() -> &'static ShardedPackCache {
    PACK_CACHE.get_or_init(|| {
        let budget = crate::connection::memory_budget();
        ShardedPackCache::with_limits(budget.pack_cache_max_entries, budget.pack_cache_max_bytes)
    })
}

/// Zero-copy slice into an immutable decompressed content pack held in PackCache.
#[derive(Clone, Debug)]
pub struct PackedSlice {
    pack: Arc<[u8]>,
    offset: usize,
    len: usize,
}

impl PackedSlice {
    pub(crate) fn new(pack: Arc<[u8]>, offset: usize, len: usize) -> io::Result<Self> {
        let end = offset
            .checked_add(len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "pack slice overflow"))?;
        if end > pack.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "content pack slice exceeds pack bounds",
            ));
        }
        Ok(Self { pack, offset, len })
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.pack[self.offset..self.offset + self.len]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl AsRef<[u8]> for PackedSlice {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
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

fn decompress_pack(
    compressed: &[u8],
    logical_bytes: i64,
    expected_tag: u32,
) -> io::Result<Arc<[u8]>> {
    let actual_tag = pack_tag(compressed);
    if actual_tag != expected_tag {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "content pack tag mismatch",
        ));
    }
    let expected = usize::try_from(logical_bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid content pack logical_bytes",
        )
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

fn fetch_pack_row(conn: &Connection, pack_id: i64, cache_stmt: bool) -> io::Result<(i64, Vec<u8>)> {
    const SQL: &str = "SELECT logical_bytes, payload FROM content_packs WHERE id = ?1";
    let row = if cache_stmt {
        conn.prepare_cached(SQL)
            .map_err(io::Error::other)?
            .query_row([pack_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(io::Error::other)?
    } else {
        let mut stmt = conn.prepare(SQL).map_err(io::Error::other)?;
        stmt.query_row([pack_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(io::Error::other)?
    };
    row.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("content pack {pack_id} missing"),
        )
    })
}

fn load_pack_from_conn(
    conn: &Connection,
    ptr: PackPointer,
    cache_stmt: bool,
) -> io::Result<Arc<[u8]>> {
    pack_cache().get_or_load((ptr.pack_id, ptr.tag), || {
        let (logical_bytes, compressed) = fetch_pack_row(conn, ptr.pack_id, cache_stmt)?;
        decompress_pack(&compressed, logical_bytes, ptr.tag)
    })
}

pub(crate) fn decode_packed_from_cache(pointer_bytes: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let ptr = PackPointer::decode(pointer_bytes)?;
    if let Some(hit) = pack_cache().get((ptr.pack_id, ptr.tag)) {
        return slice_pack(&hit, ptr).map(Some);
    }
    Ok(None)
}

pub(crate) fn decode_packed_from_ctx_conn(
    conn: &Connection,
    pointer_bytes: &[u8],
) -> io::Result<Vec<u8>> {
    let ptr = PackPointer::decode(pointer_bytes)?;
    // SQLite UDF Context::get_connection() returns a borrowed ConnectionRef; do not retain cached statements.
    let pack = load_pack_from_conn(conn, ptr, false)?;
    slice_pack(&pack, ptr)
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
    let pack = load_pack_from_conn(conn, ptr, true)?;
    Ok(slice_pack(&pack, ptr)?)
}

fn parse_and_validate_ptr(
    ptr_bytes: &[u8],
    expected_logical: Option<usize>,
) -> Result<PackPointer, StoreError> {
    let ptr = PackPointer::decode(ptr_bytes)?;
    if let Some(expected) = expected_logical
        && ptr.len != expected
    {
        return Err(StoreError::InvalidTransition(format!(
            "packed content length {} differs from logical_bytes {expected}",
            ptr.len
        )));
    }
    Ok(ptr)
}

/// Fast-path lookup into the sharded in-memory pack cache without touching content_packs.
pub(crate) fn try_get_cached_pack_slice(
    ptr_bytes: &[u8],
    expected_logical: Option<usize>,
) -> Result<Option<PackedSlice>, StoreError> {
    let ptr = parse_and_validate_ptr(ptr_bytes, expected_logical)?;
    let Some(pack) = pack_cache().get((ptr.pack_id, ptr.tag)) else {
        return Ok(None);
    };
    Ok(Some(PackedSlice::new(pack, ptr.offset, ptr.len)?))
}

/// Cache-miss path: singleflight load of content_packs by pack_id and verify pack_tag.
/// Returns io::ErrorKind::NotFound or InvalidData if a concurrent repack + orphan sweep
/// removed the old pack before this autocommit lookup ran.
pub(crate) fn load_pack_slice_with_conn(
    conn: &Connection,
    ptr_bytes: &[u8],
    expected_logical: Option<usize>,
) -> Result<PackedSlice, StoreError> {
    let ptr = parse_and_validate_ptr(ptr_bytes, expected_logical)?;
    let pack = load_pack_from_conn(conn, ptr, true)?;
    Ok(PackedSlice::new(pack, ptr.offset, ptr.len)?)
}

/// Decode a zero-copy packed slice using a pack payload joined in the caller's own SQL snapshot.
pub(crate) fn decode_packed_slice_from_pack_payload(
    ptr_bytes: &[u8],
    expected_logical: Option<usize>,
    pack_payload: Option<&[u8]>,
    pack_logical: Option<i64>,
) -> Result<PackedSlice, StoreError> {
    let ptr = parse_and_validate_ptr(ptr_bytes, expected_logical)?;
    let pack = pack_cache().get_or_load((ptr.pack_id, ptr.tag), || {
        let (compressed, logical_bytes) = match (pack_payload, pack_logical) {
            (Some(c), Some(lb)) => (c, lb),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("content pack {} missing", ptr.pack_id),
                ));
            }
        };
        decompress_pack(compressed, logical_bytes, ptr.tag)
    })?;
    Ok(PackedSlice::new(pack, ptr.offset, ptr.len)?)
}

pub(crate) struct PackCandidateRow {
    pub(crate) id: i64,
    pub(crate) content_sha256: String,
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
    pub(crate) content_sha256: String,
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

pub(crate) const PACK_BACKLOG_PROBE_MAX_ROWS: usize = 16_384;

/// Incremental estimate of pack-eligible logical bytes ahead of `content_pack_state.cursor_id`.
/// Advances `scanned_through_id` monotonically so repeated busy-yield checks never re-scan
/// already counted rows or issue full-table `SUM` queries.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct PackBacklogEstimate {
    cursor_id: i64,
    scanned_through_id: i64,
    estimated_logical_bytes: usize,
}

impl PackBacklogEstimate {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn on_pack_applied(&mut self, next_cursor: i64, packed_logical_bytes: usize) {
        if next_cursor >= self.scanned_through_id {
            self.cursor_id = next_cursor;
            self.scanned_through_id = next_cursor;
            self.estimated_logical_bytes = 0;
        } else {
            self.cursor_id = next_cursor;
            self.estimated_logical_bytes = self
                .estimated_logical_bytes
                .saturating_sub(packed_logical_bytes);
        }
    }
}

pub(crate) fn probe_pack_backlog_high_water(
    conn: &Connection,
    estimate: &mut PackBacklogEstimate,
    high_water_bytes: usize,
    scan_limit: usize,
) -> Result<bool, StoreError> {
    let scan_limit = scan_limit.max(1);
    if conn.path().is_none_or(|p| p.is_empty()) || !has_pack_tables(conn)? {
        return Ok(false);
    }
    let cursor_id: i64 = conn
        .prepare_cached("SELECT cursor_id FROM content_pack_state WHERE singleton = 1")?
        .query_row([], |row| row.get(0))
        .optional()?
        .unwrap_or(0);
    if cursor_id != estimate.cursor_id {
        estimate.cursor_id = cursor_id;
        estimate.scanned_through_id = cursor_id;
        estimate.estimated_logical_bytes = 0;
    }
    if estimate.estimated_logical_bytes >= high_water_bytes {
        return Ok(true);
    }
    let max_id: i64 = conn
        .prepare_cached("SELECT COALESCE(MAX(id), 0) FROM contents")?
        .query_row([], |row| row.get(0))?;
    if max_id <= estimate.scanned_through_id {
        return Ok(false);
    }
    let remaining_bytes = high_water_bytes.saturating_sub(estimate.estimated_logical_bytes);
    let max_possible_new_rows =
        usize::try_from(max_id.saturating_sub(estimate.scanned_through_id)).unwrap_or(usize::MAX);
    if max_possible_new_rows.saturating_mul(PACK_MAX_ROW_LOGICAL_BYTES) < remaining_bytes {
        return Ok(false);
    }

    let mut stmt = conn.prepare_cached(
        "SELECT id, COALESCE(logical_bytes, length(payload))
         FROM contents
         WHERE id > ?1
           AND pack_id IS NULL
           AND encoding IN (0, 1, 3, 5)
           AND NOT (encoding = 0 AND length(payload) >= ?2)
           AND COALESCE(logical_bytes, length(payload)) <= ?3
           AND NOT EXISTS(SELECT 1 FROM pending_content_releases p WHERE p.content_id = contents.id)
         ORDER BY id ASC
         LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![
        estimate.scanned_through_id,
        super::COMPRESS_THRESHOLD_BYTES as i64,
        PACK_MAX_ROW_LOGICAL_BYTES as i64,
        scan_limit as i64,
    ])?;
    let mut count = 0usize;
    let mut last_id = estimate.scanned_through_id;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let logical: i64 = row.get(1)?;
        let logical = usize::try_from(logical.max(0)).unwrap_or(0);
        count += 1;
        last_id = id;
        estimate.estimated_logical_bytes = estimate.estimated_logical_bytes.saturating_add(logical);
        if estimate.estimated_logical_bytes >= high_water_bytes {
            estimate.scanned_through_id = last_id;
            return Ok(true);
        }
    }
    estimate.scanned_through_id = if count < scan_limit {
        max_id.max(last_id)
    } else {
        last_id
    };
    Ok(false)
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
        "SELECT c.id, c.content_sha256, c.encoding, c.logical_bytes,
                COALESCE(c.logical_bytes, length(c.payload)),
                c.payload, c.loose_id, l.payload, l.inner_encoding
         FROM contents c
         LEFT JOIN loose_contents l ON l.id = c.loose_id
         WHERE c.id > ?1
           AND c.pack_id IS NULL
           AND c.encoding IN (0, 1, 3, 5)
           AND NOT (c.encoding = 0 AND length(c.payload) >= ?2)
           AND COALESCE(c.logical_bytes, length(c.payload)) <= ?3
           AND NOT EXISTS(SELECT 1 FROM pending_content_releases p WHERE p.content_id = c.id)
         ORDER BY c.id ASC
         LIMIT ?4",
    )?;
    let mut query = stmt.query(params![
        cursor_id,
        super::COMPRESS_THRESHOLD_BYTES as i64,
        PACK_MAX_ROW_LOGICAL_BYTES as i64,
        PACK_MAX_ROWS as i64,
    ])?;

    let mut rows = Vec::new();
    let mut total_logical = 0usize;
    let mut next_cursor = cursor_id;
    while let Some(row) = query.next()? {
        let logical_i64: i64 = row.get(4)?;
        let logical = usize::try_from(logical_i64.max(0)).unwrap_or(0);
        if !rows.is_empty() && total_logical.saturating_add(logical) > PACK_TARGET_LOGICAL_BYTES {
            break;
        }
        let cid: i64 = row.get(0)?;
        let sha: String = row.get(1)?;
        let enc: i64 = row.get(2)?;
        let lb: Option<i64> = row.get(3)?;
        if enc == super::ENCODING_LOOSE {
            let loose_id: Option<i64> = row.get(6)?;
            let loose_payload: Option<Vec<u8>> = row.get(7)?;
            let loose_enc: Option<i64> = row.get(8)?;
            let (Some(_lid), Some(l_payload), Some(l_enc)) = (loose_id, loose_payload, loose_enc)
            else {
                return Err(StoreError::InvalidTransition(format!(
                    "loose content row missing payload for content {cid}"
                )));
            };
            rows.push(PackCandidateRow {
                id: cid,
                content_sha256: sha,
                encoding: l_enc,
                logical_bytes: if l_enc == super::ENCODING_RAW {
                    None
                } else {
                    lb
                },
                payload: l_payload,
            });
        } else {
            let payload: Vec<u8> = row.get(5)?;
            rows.push(PackCandidateRow {
                id: cid,
                content_sha256: sha,
                encoding: enc,
                logical_bytes: lb,
                payload,
            });
        }
        total_logical = total_logical.saturating_add(logical);
        next_cursor = cid;
    }

    if rows.is_empty() || (rows.len() < min_rows && total_logical < min_logical_bytes) {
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
            content_sha256: row.content_sha256,
            offset,
            len,
        });
    }
    if raw_buf.is_empty() || entries.is_empty() {
        return Ok(None);
    }
    let compressed = compress_pack_level(&raw_buf)?;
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
            // Clearing loose_id fires the contents_pack_delete_loose trigger, deleting the
            // exact OLD.loose_id of the updated row even across same-digest id reuse.
            let mut update = tx.prepare_cached(
                "UPDATE contents
                 SET payload = ?1, encoding = ?2, logical_bytes = ?3, pack_id = ?4, loose_id = NULL
                 WHERE id = ?5 AND content_sha256 = ?6 AND pack_id IS NULL AND encoding IN (0, 1, 3, 5)",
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
                    entry.content_sha256.as_str(),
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

/// Snapshot currently unreferenced non-app content_packs IDs.
/// Callers must wait for a reader barrier before passing the returned IDs to
/// `delete_orphan_pack_ids` so in-flight WAL readers never observe a missing pack.
pub(crate) fn list_orphan_pack_ids(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<i64>, StoreError> {
    if !has_pack_tables(conn)? || limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM content_packs
         WHERE owned_by_apps = 0
           AND NOT EXISTS(SELECT 1 FROM contents c WHERE c.pack_id = content_packs.id)
         ORDER BY id ASC
         LIMIT ?1",
    )?;
    let ids = stmt
        .query_map([limit as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(ids)
}

/// Delete specific orphan pack IDs observed prior to a reader barrier.
pub(crate) fn delete_orphan_pack_ids(
    conn: &mut Connection,
    ids: &[i64],
) -> Result<usize, StoreError> {
    if ids.is_empty() || !has_pack_tables(conn)? {
        return Ok(0);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut deleted = 0usize;
    {
        let mut stmt = tx.prepare_cached(
            "DELETE FROM content_packs
             WHERE id = ?1 AND owned_by_apps = 0
               AND NOT EXISTS(SELECT 1 FROM contents c WHERE c.pack_id = ?1)",
        )?;
        for &id in ids {
            deleted += stmt.execute([id])?;
        }
    }
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(deleted)
}

fn insert_app_pack(
    c: &Connection,
    logical_len: usize,
    compressed: &[u8],
    entries: &[(usize, usize)],
) -> Result<Vec<[u8; PACK_POINTER_BYTES]>, StoreError> {
    let logical_i64 = i64::try_from(logical_len)
        .map_err(|_| StoreError::InvalidTransition("app pack logical_bytes overflow".into()))?;
    let tag = pack_tag(compressed);
    c.prepare_cached(
        "INSERT INTO content_packs(logical_bytes, payload, owned_by_apps) VALUES (?1, ?2, 1)",
    )?
    .execute(params![logical_i64, compressed])?;
    let pack_id = c.last_insert_rowid();
    let mut ptrs = Vec::with_capacity(entries.len());
    for &(offset, len) in entries {
        ptrs.push(
            PackPointer {
                pack_id,
                offset,
                len,
                tag,
            }
            .encode()?,
        );
    }
    Ok(ptrs)
}

pub(crate) fn migrate_v91_app_tables(c: &Connection) -> Result<(), StoreError> {
    let file_backed = c.path().is_some_and(|p| !p.is_empty());
    let saved_views: Vec<(String, String)> = c
        .prepare("SELECT name, sql FROM sqlite_master WHERE type='view' AND sql IS NOT NULL ORDER BY rowid")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let saved_triggers: Vec<(String, String)> = c
        .prepare("SELECT name, sql FROM sqlite_master WHERE type='trigger' AND sql IS NOT NULL ORDER BY rowid")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    for (name, _) in &saved_triggers {
        c.execute(&format!(r#"DROP TRIGGER "{name}""#), [])?;
    }
    for (name, _) in &saved_views {
        c.execute(&format!(r#"DROP VIEW "{name}""#), [])?;
    }

    // 1. Rebuild application_operations allowing encoding=4 and solid-packing settled rows.
    c.execute_batch(
        r#"CREATE TABLE "application_operations_v91" (
             deployment TEXT NOT NULL,
             namespace TEXT NOT NULL,
             operation TEXT NOT NULL,
             source_revision INTEGER NOT NULL,
             request_json BLOB NOT NULL,
             request_encoding INTEGER NOT NULL DEFAULT 0 CHECK(request_encoding IN (0, 1, 2, 3, 4)),
             outcome_content_id INTEGER REFERENCES contents(id),
             outcome_json TEXT NOT NULL CHECK(json_valid(outcome_json)),
             cleanup_json TEXT NOT NULL CHECK(json_valid(cleanup_json)),
             contract_digest TEXT NOT NULL REFERENCES application_operation_contracts(digest),
             PRIMARY KEY(deployment, namespace, operation),
             CHECK(request_encoding != 0 OR json_valid(CAST(request_json AS TEXT)))
         );"#,
    )?;
    {
        struct OpRow {
            deployment: String,
            namespace: String,
            operation: String,
            source_revision: i64,
            request_bytes: Vec<u8>,
            request_encoding: i64,
            outcome_content_id: Option<i64>,
            outcome_json: String,
            cleanup_json: String,
            contract_digest: String,
        }
        let mut select = c.prepare(
            "SELECT deployment, namespace, operation, source_revision,
                    request_json, request_encoding,
                    outcome_content_id, outcome_json, cleanup_json, contract_digest
             FROM application_operations ORDER BY rowid",
        )?;
        let mut insert = c.prepare(
            "INSERT INTO application_operations_v91(
                 deployment, namespace, operation, source_revision,
                 request_json, request_encoding,
                 outcome_content_id, outcome_json, cleanup_json, contract_digest
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        let mut pending: Vec<OpRow> = Vec::new();
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut slices: Vec<(usize, usize)> = Vec::new();
        let mut stored_sum = 0usize;

        let flush_ops = |c: &Connection,
                         insert: &mut rusqlite::Statement<'_>,
                         pending: &mut Vec<OpRow>,
                         raw_buf: &mut Vec<u8>,
                         slices: &mut Vec<(usize, usize)>,
                         stored_sum: &mut usize|
         -> Result<(), StoreError> {
            if pending.is_empty() {
                return Ok(());
            }
            let can_pack = file_backed && pending.len() >= 16 && !raw_buf.is_empty();
            let ptrs = if can_pack {
                let comp = compress_pack_level(raw_buf)?;
                let new_sz = comp.len() + pending.len() * PACK_POINTER_BYTES;
                if new_sz.saturating_mul(10) < (*stored_sum).saturating_mul(9) {
                    Some(insert_app_pack(c, raw_buf.len(), &comp, slices)?)
                } else {
                    None
                }
            } else {
                None
            };
            raw_buf.clear();
            slices.clear();
            for (idx, row) in pending.drain(..).enumerate() {
                let (payload_ref, enc): (&[u8], i64) = match &ptrs {
                    Some(p) => (p[idx].as_slice(), ENCODING_PACKED),
                    None => (row.request_bytes.as_slice(), row.request_encoding),
                };
                insert.execute(params![
                    row.deployment,
                    row.namespace,
                    row.operation,
                    row.source_revision,
                    payload_ref,
                    enc,
                    row.outcome_content_id,
                    row.outcome_json,
                    row.cleanup_json,
                    row.contract_digest,
                ])?;
            }
            *stored_sum = 0;
            Ok(())
        };

        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let req_enc: i64 = row.get(5)?;
            let req_val = row.get_ref(4)?;
            let req_bytes = match req_val {
                rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                    b.to_vec()
                }
                _ => {
                    return Err(StoreError::InvalidTransition(
                        "unexpected operation request_json".into(),
                    ));
                }
            };
            let decoded = super::decode_inline_text(req_val, req_enc)?;
            let offset = raw_buf.len();
            let len = decoded.len();
            if !pending.is_empty()
                && (pending.len() >= PACK_MAX_ROWS
                    || raw_buf.len().saturating_add(len) > PACK_TARGET_LOGICAL_BYTES)
            {
                flush_ops(
                    c,
                    &mut insert,
                    &mut pending,
                    &mut raw_buf,
                    &mut slices,
                    &mut stored_sum,
                )?;
            }
            let offset = if pending.is_empty() { 0 } else { offset };
            stored_sum = stored_sum.saturating_add(req_bytes.len());
            raw_buf.extend_from_slice(decoded.as_bytes());
            slices.push((offset, len));
            pending.push(OpRow {
                deployment: row.get(0)?,
                namespace: row.get(1)?,
                operation: row.get(2)?,
                source_revision: row.get(3)?,
                request_bytes: req_bytes,
                request_encoding: req_enc,
                outcome_content_id: row.get(6)?,
                outcome_json: row.get(7)?,
                cleanup_json: row.get(8)?,
                contract_digest: row.get(9)?,
            });
        }
        flush_ops(
            c,
            &mut insert,
            &mut pending,
            &mut raw_buf,
            &mut slices,
            &mut stored_sum,
        )?;
    }
    c.execute_batch(
        "DROP TABLE application_operations;
         ALTER TABLE application_operations_v91 RENAME TO application_operations;
         CREATE INDEX operation_content_refs ON application_operations(outcome_content_id)
         WHERE outcome_content_id IS NOT NULL;",
    )?;

    // 2. Rebuild application_intents allowing encoding=4 and solid-packing reference & recovery JSON.
    let saved_seq: Option<i64> = c
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'application_intents'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    c.execute_batch(
        r#"CREATE TABLE "application_intents_v91" (
             cursor INTEGER PRIMARY KEY AUTOINCREMENT,
             deployment TEXT NOT NULL,
             consumer TEXT NOT NULL CHECK(json_valid(consumer)),
             operation TEXT NOT NULL,
             source_revision INTEGER NOT NULL,
             reference_json BLOB NOT NULL,
             reference_encoding INTEGER NOT NULL DEFAULT 0 CHECK(reference_encoding IN (0, 1, 2, 3, 4)),
             recovery_json BLOB NOT NULL DEFAULT X'6e756c6c',
             recovery_encoding INTEGER NOT NULL DEFAULT 0 CHECK(recovery_encoding IN (0, 1, 2, 3, 4)),
             UNIQUE(deployment, consumer, operation),
             CHECK(reference_encoding != 0 OR json_valid(CAST(reference_json AS TEXT))),
             CHECK(recovery_encoding != 0 OR json_valid(CAST(recovery_json AS TEXT)))
         );"#,
    )?;
    {
        struct IntentRow {
            cursor: i64,
            deployment: String,
            consumer: String,
            operation: String,
            source_revision: i64,
            ref_bytes: Vec<u8>,
            ref_enc: i64,
            rec_bytes: Vec<u8>,
            rec_enc: i64,
        }
        let mut select = c.prepare(
            "SELECT cursor, deployment, consumer, operation, source_revision,
                    reference_json, reference_encoding, recovery_json, recovery_encoding
             FROM application_intents ORDER BY cursor",
        )?;
        let mut insert = c.prepare(
            "INSERT INTO application_intents_v91(
                 cursor, deployment, consumer, operation, source_revision,
                 reference_json, reference_encoding, recovery_json, recovery_encoding
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        let mut pending: Vec<IntentRow> = Vec::new();
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut slices: Vec<(usize, usize)> = Vec::new();
        let mut stored_sum = 0usize;

        let flush_intents = |c: &Connection,
                             insert: &mut rusqlite::Statement<'_>,
                             pending: &mut Vec<IntentRow>,
                             raw_buf: &mut Vec<u8>,
                             slices: &mut Vec<(usize, usize)>,
                             stored_sum: &mut usize|
         -> Result<(), StoreError> {
            if pending.is_empty() {
                return Ok(());
            }
            let can_pack = file_backed && pending.len() >= 16 && !raw_buf.is_empty();
            let ptrs = if can_pack {
                let comp = compress_pack_level(raw_buf)?;
                let new_sz = comp.len() + slices.len() * PACK_POINTER_BYTES;
                if new_sz.saturating_mul(10) < (*stored_sum).saturating_mul(9) {
                    Some(insert_app_pack(c, raw_buf.len(), &comp, slices)?)
                } else {
                    None
                }
            } else {
                None
            };
            raw_buf.clear();
            slices.clear();
            for (idx, row) in pending.drain(..).enumerate() {
                let (ref_p, ref_e, rec_p, rec_e): (&[u8], i64, &[u8], i64) = match &ptrs {
                    Some(p) => (
                        p[idx * 2].as_slice(),
                        ENCODING_PACKED,
                        p[idx * 2 + 1].as_slice(),
                        ENCODING_PACKED,
                    ),
                    None => (
                        row.ref_bytes.as_slice(),
                        row.ref_enc,
                        row.rec_bytes.as_slice(),
                        row.rec_enc,
                    ),
                };
                insert.execute(params![
                    row.cursor,
                    row.deployment,
                    row.consumer,
                    row.operation,
                    row.source_revision,
                    ref_p,
                    ref_e,
                    rec_p,
                    rec_e,
                ])?;
            }
            *stored_sum = 0;
            Ok(())
        };

        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let ref_enc: i64 = row.get(6)?;
            let rec_enc: i64 = row.get(8)?;
            let ref_val = row.get_ref(5)?;
            let rec_val = row.get_ref(7)?;
            let ref_bytes = match ref_val {
                rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                    b.to_vec()
                }
                _ => {
                    return Err(StoreError::InvalidTransition(
                        "unexpected intent reference_json".into(),
                    ));
                }
            };
            let rec_bytes = match rec_val {
                rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                    b.to_vec()
                }
                _ => {
                    return Err(StoreError::InvalidTransition(
                        "unexpected intent recovery_json".into(),
                    ));
                }
            };
            let ref_text = super::decode_inline_text(ref_val, ref_enc)?;
            let rec_text = super::decode_inline_text(rec_val, rec_enc)?;
            let added = ref_text.len() + rec_text.len();
            if !pending.is_empty()
                && (pending.len() >= PACK_MAX_ROWS / 2
                    || raw_buf.len().saturating_add(added) > PACK_TARGET_LOGICAL_BYTES)
            {
                flush_intents(
                    c,
                    &mut insert,
                    &mut pending,
                    &mut raw_buf,
                    &mut slices,
                    &mut stored_sum,
                )?;
            }
            stored_sum = stored_sum
                .saturating_add(ref_bytes.len())
                .saturating_add(rec_bytes.len());
            let o1 = raw_buf.len();
            raw_buf.extend_from_slice(ref_text.as_bytes());
            slices.push((o1, ref_text.len()));
            let o2 = raw_buf.len();
            raw_buf.extend_from_slice(rec_text.as_bytes());
            slices.push((o2, rec_text.len()));
            pending.push(IntentRow {
                cursor: row.get(0)?,
                deployment: row.get(1)?,
                consumer: row.get(2)?,
                operation: row.get(3)?,
                source_revision: row.get(4)?,
                ref_bytes,
                ref_enc,
                rec_bytes,
                rec_enc,
            });
        }
        flush_intents(
            c,
            &mut insert,
            &mut pending,
            &mut raw_buf,
            &mut slices,
            &mut stored_sum,
        )?;
    }
    c.execute_batch(
        "DROP TABLE application_intents;
         ALTER TABLE application_intents_v91 RENAME TO application_intents;
         CREATE INDEX application_intent_history ON application_intents(deployment, consumer, cursor);",
    )?;
    if let Some(seq) = saved_seq {
        c.execute(
            "INSERT OR REPLACE INTO sqlite_sequence(name, seq) VALUES('application_intents', ?1)",
            [seq],
        )?;
    }

    let max_op_rowid: i64 = c.query_row(
        "SELECT COALESCE(MAX(rowid), 0) FROM application_operations",
        [],
        |r| r.get(0),
    )?;
    let max_intent_cursor: i64 = c.query_row(
        "SELECT COALESCE(MAX(cursor), 0) FROM application_intents",
        [],
        |r| r.get(0),
    )?;
    c.execute(
        "UPDATE content_pack_state SET ops_cursor_rowid = ?1, intents_cursor = ?2 WHERE singleton = 1",
        params![max_op_rowid, max_intent_cursor],
    )?;

    for (_, sql) in &saved_views {
        c.execute_batch(sql)?;
    }
    for (_, sql) in &saved_triggers {
        c.execute_batch(sql)?;
    }
    Ok(())
}

pub(crate) enum AppPackKind {
    Operations { rowids: Vec<i64> },
    Intents { cursors: Vec<i64> },
}

pub(crate) struct AppPackCandidates {
    kind: AppPackKind,
    raw_buf: Vec<u8>,
    slices: Vec<(usize, usize)>,
    stored_sum: usize,
    next_cursor: i64,
}

pub(crate) struct PreparedAppPack {
    kind: AppPackKind,
    logical_bytes: usize,
    compressed: Option<Vec<u8>>,
    slices: Vec<(usize, usize)>,
    next_cursor: i64,
}

/// Fetch one bounded batch of unpacked application_operations / application_intents rows.
pub(crate) fn fetch_app_pack_candidates(
    conn: &Connection,
) -> Result<Option<AppPackCandidates>, StoreError> {
    if conn.path().is_none_or(|p| p.is_empty()) || !has_pack_tables(conn)? {
        return Ok(None);
    }
    let (ops_cursor, intents_cursor): (i64, i64) = conn
        .prepare_cached(
            "SELECT ops_cursor_rowid, intents_cursor FROM content_pack_state WHERE singleton = 1",
        )?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;

    let op_rows: Vec<(i64, Vec<u8>, i64)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT rowid, request_json, request_encoding
             FROM application_operations
             WHERE rowid > ?1 AND request_encoding IN (0, 1, 2, 3)
             ORDER BY rowid ASC LIMIT 1024",
        )?;
        stmt.query_map([ops_cursor], |r| {
            let raw = match r.get_ref(1)? {
                rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                    b.to_vec()
                }
                _ => Vec::new(),
            };
            Ok((r.get(0)?, raw, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    if op_rows.len() >= 64 {
        let mut raw_buf = Vec::new();
        let mut slices = Vec::new();
        let mut rowids = Vec::new();
        let mut stored_sum = 0usize;
        let mut next_cursor = ops_cursor;
        for (rowid, bytes, enc) in op_rows {
            let text = super::decode_inline_text(rusqlite::types::ValueRef::Blob(&bytes), enc)?;
            if !rowids.is_empty()
                && raw_buf.len().saturating_add(text.len()) > PACK_TARGET_LOGICAL_BYTES
            {
                break;
            }
            stored_sum = stored_sum.saturating_add(bytes.len());
            let off = raw_buf.len();
            raw_buf.extend_from_slice(text.as_bytes());
            slices.push((off, text.len()));
            rowids.push(rowid);
            next_cursor = rowid;
        }
        return Ok(Some(AppPackCandidates {
            kind: AppPackKind::Operations { rowids },
            raw_buf,
            slices,
            stored_sum,
            next_cursor,
        }));
    }

    type IntentContentRow = (i64, Vec<u8>, i64, Vec<u8>, i64);
    let intent_rows: Vec<IntentContentRow> = {
        let mut stmt = conn.prepare_cached(
            "SELECT cursor, reference_json, reference_encoding, recovery_json, recovery_encoding
             FROM application_intents
             WHERE cursor > ?1 AND (reference_encoding IN (0, 1, 2, 3) OR recovery_encoding IN (0, 1, 2, 3))
             ORDER BY cursor ASC LIMIT 1024",
        )?;
        stmt.query_map([intents_cursor], |r| {
            let b1 = match r.get_ref(1)? {
                rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                    b.to_vec()
                }
                _ => Vec::new(),
            };
            let b2 = match r.get_ref(3)? {
                rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                    b.to_vec()
                }
                _ => Vec::new(),
            };
            Ok((r.get(0)?, b1, r.get(2)?, b2, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    if intent_rows.len() >= 64 {
        let mut raw_buf = Vec::new();
        let mut slices = Vec::new();
        let mut cursors = Vec::new();
        let mut stored_sum = 0usize;
        let mut next_cursor = intents_cursor;
        for (cursor, b1, e1, b2, e2) in intent_rows {
            let t1 = super::decode_inline_text_with_conn(
                conn,
                rusqlite::types::ValueRef::Blob(&b1),
                e1,
            )?;
            let t2 = super::decode_inline_text_with_conn(
                conn,
                rusqlite::types::ValueRef::Blob(&b2),
                e2,
            )?;
            if !cursors.is_empty()
                && raw_buf.len().saturating_add(t1.len() + t2.len()) > PACK_TARGET_LOGICAL_BYTES
            {
                break;
            }
            stored_sum = stored_sum.saturating_add(b1.len()).saturating_add(b2.len());
            let o1 = raw_buf.len();
            raw_buf.extend_from_slice(t1.as_bytes());
            slices.push((o1, t1.len()));
            let o2 = raw_buf.len();
            raw_buf.extend_from_slice(t2.as_bytes());
            slices.push((o2, t2.len()));
            cursors.push(cursor);
            next_cursor = cursor;
        }
        return Ok(Some(AppPackCandidates {
            kind: AppPackKind::Intents { cursors },
            raw_buf,
            slices,
            stored_sum,
            next_cursor,
        }));
    }

    Ok(None)
}

/// Pure CPU zstd compression for an app-table pack (safe to run off the SQLite writer thread).
pub(crate) fn build_app_pack(candidates: AppPackCandidates) -> Result<PreparedAppPack, StoreError> {
    let comp = compress_pack_level(&candidates.raw_buf)?;
    let worth_packing = (comp.len() + candidates.slices.len() * PACK_POINTER_BYTES)
        .saturating_mul(10)
        < candidates.stored_sum.saturating_mul(9);
    Ok(PreparedAppPack {
        kind: candidates.kind,
        logical_bytes: candidates.raw_buf.len(),
        compressed: worth_packing.then_some(comp),
        slices: candidates.slices,
        next_cursor: candidates.next_cursor,
    })
}

/// Commit a pre-compressed app-table pack on the SQLite writer thread.
pub(crate) fn apply_app_pack(
    conn: &mut Connection,
    prepared: PreparedAppPack,
) -> Result<(), StoreError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    match prepared.kind {
        AppPackKind::Operations { rowids } => {
            if let Some(comp) = &prepared.compressed {
                let ptrs = insert_app_pack(&tx, prepared.logical_bytes, comp, &prepared.slices)?;
                let mut upd = tx.prepare_cached(
                    "UPDATE application_operations SET request_json = ?1, request_encoding = ?2
                     WHERE rowid = ?3 AND request_encoding != 4",
                )?;
                for (rowid, ptr) in rowids.into_iter().zip(ptrs) {
                    upd.execute(params![ptr.as_slice(), ENCODING_PACKED, rowid])?;
                }
            }
            tx.execute(
                "UPDATE content_pack_state SET ops_cursor_rowid = MAX(ops_cursor_rowid, ?1) WHERE singleton = 1",
                [prepared.next_cursor],
            )?;
        }
        AppPackKind::Intents { cursors } => {
            if let Some(comp) = &prepared.compressed {
                let ptrs = insert_app_pack(&tx, prepared.logical_bytes, comp, &prepared.slices)?;
                let mut upd = tx.prepare_cached(
                    "UPDATE application_intents
                     SET reference_json = ?1, reference_encoding = ?2,
                         recovery_json = ?3, recovery_encoding = ?4
                     WHERE cursor = ?5 AND (reference_encoding != 4 OR recovery_encoding != 4)",
                )?;
                for (idx, cursor) in cursors.into_iter().enumerate() {
                    upd.execute(params![
                        ptrs[idx * 2].as_slice(),
                        ENCODING_PACKED,
                        ptrs[idx * 2 + 1].as_slice(),
                        ENCODING_PACKED,
                        cursor,
                    ])?;
                }
            }
            tx.execute(
                "UPDATE content_pack_state SET intents_cursor = MAX(intents_cursor, ?1) WHERE singleton = 1",
                [prepared.next_cursor],
            )?;
        }
    }
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(())
}

struct SparsePackInput {
    pack_id: i64,
    logical_bytes: i64,
    stored_bytes: usize,
    payload: Vec<u8>,
    live_rows: Vec<(i64, String, PackPointer)>,
}

pub(crate) struct RepackCandidates {
    sparse_packs: Vec<SparsePackInput>,
    acc_live_bytes: usize,
    next_cursor: i64,
}

pub(crate) enum RepackFetch {
    Done { reset_cursor: bool },
    AdvanceCursor(i64),
    Ready(RepackCandidates),
}

pub(crate) struct PreparedRepack {
    logical_bytes: usize,
    compressed: Option<Vec<u8>>,
    relocated: Vec<(i64, String, i64, usize, usize)>,
    next_cursor: i64,
}

/// Fetch one bounded batch of fragmented content_packs (owned_by_apps = 0) whose live rows
/// occupy < 50% of the pack's logical bytes, returning raw compressed payloads for off-thread work.
/// Pure read-only: cursor updates are returned to the caller for a short writer transaction.
pub(crate) fn fetch_repack_candidates(conn: &Connection) -> Result<RepackFetch, StoreError> {
    if !has_pack_tables(conn)? {
        return Ok(RepackFetch::Done {
            reset_cursor: false,
        });
    }
    let cursor: i64 = conn
        .prepare_cached("SELECT repack_cursor_pack_id FROM content_pack_state WHERE singleton = 1")?
        .query_row([], |r| r.get(0))
        .optional()?
        .unwrap_or(0);

    let packs: Vec<(i64, i64, usize)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id, logical_bytes, length(payload)
             FROM content_packs
             WHERE owned_by_apps = 0 AND id > ?1
             ORDER BY id ASC
             LIMIT 64",
        )?;
        stmt.query_map([cursor], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                usize::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(0),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    if packs.is_empty() {
        return Ok(RepackFetch::Done {
            reset_cursor: cursor > 0,
        });
    }

    let mut sparse_packs: Vec<SparsePackInput> = Vec::new();
    let mut acc_live_bytes = 0usize;
    let mut next_cursor = cursor;

    {
        let mut live_stmt = conn.prepare_cached(
            "SELECT id, content_sha256, payload, logical_bytes FROM contents WHERE pack_id = ?1 AND encoding = 4",
        )?;
        let mut fetch_payload =
            conn.prepare_cached("SELECT payload FROM content_packs WHERE id = ?1")?;
        for (pack_id, pack_logical, pack_stored) in packs {
            next_cursor = pack_id;
            let rows: Vec<(i64, String, Vec<u8>, i64)> = live_stmt
                .query_map([pack_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            if rows.is_empty() {
                continue;
            }
            let live_logical: i64 = rows.iter().map(|(_, _, _, lb)| (*lb).max(0)).sum();
            if live_logical.saturating_mul(2) >= pack_logical {
                continue;
            }
            let live_usize = usize::try_from(live_logical.max(0)).unwrap_or(0);
            if !sparse_packs.is_empty()
                && acc_live_bytes.saturating_add(live_usize) > PACK_TARGET_LOGICAL_BYTES
            {
                next_cursor = pack_id - 1;
                break;
            }
            let Some(payload): Option<Vec<u8>> = fetch_payload
                .query_row([pack_id], |r| r.get(0))
                .optional()?
            else {
                continue;
            };
            let mut parsed = Vec::with_capacity(rows.len());
            for (cid, digest, ptr_bytes, _) in rows {
                let ptr = PackPointer::decode(&ptr_bytes).map_err(StoreError::Io)?;
                parsed.push((cid, digest, ptr));
            }
            acc_live_bytes = acc_live_bytes.saturating_add(live_usize);
            sparse_packs.push(SparsePackInput {
                pack_id,
                logical_bytes: pack_logical,
                stored_bytes: pack_stored,
                payload,
                live_rows: parsed,
            });
            if sparse_packs.len() >= 16 || acc_live_bytes >= PACK_TARGET_LOGICAL_BYTES {
                break;
            }
        }
    }

    if sparse_packs.is_empty() {
        return Ok(RepackFetch::AdvanceCursor(next_cursor));
    }

    Ok(RepackFetch::Ready(RepackCandidates {
        sparse_packs,
        acc_live_bytes,
        next_cursor,
    }))
}

/// Persist an updated repack_cursor_pack_id in a minimal writer transaction.
pub(crate) fn set_repack_cursor(conn: &mut Connection, next_cursor: i64) -> Result<(), StoreError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE content_pack_state SET repack_cursor_pack_id = ?1 WHERE singleton = 1",
        [next_cursor],
    )?;
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(())
}

/// Pure CPU decompress + re-compress of sparse packs (safe to run off the SQLite writer thread).
pub(crate) fn build_repack(candidates: RepackCandidates) -> Result<PreparedRepack, StoreError> {
    let mut raw_buf = Vec::with_capacity(candidates.acc_live_bytes);
    let mut relocated: Vec<(i64, String, i64, usize, usize)> = Vec::new();
    let mut old_stored_sum = 0usize;
    let mut old_pack_count = 0usize;

    for sp in candidates.sparse_packs {
        let Some((_, _, first_ptr)) = sp.live_rows.first() else {
            continue;
        };
        let decompressed = decompress_pack(&sp.payload, sp.logical_bytes, first_ptr.tag)
            .map_err(StoreError::Io)?;
        old_stored_sum = old_stored_sum.saturating_add(sp.stored_bytes);
        old_pack_count += 1;
        for (cid, digest, ptr) in sp.live_rows {
            let slice = slice_pack(&decompressed, ptr).map_err(StoreError::Io)?;
            let offset = raw_buf.len();
            let len = slice.len();
            raw_buf.extend_from_slice(&slice);
            relocated.push((cid, digest, sp.pack_id, offset, len));
        }
    }

    let compressed = if !raw_buf.is_empty() {
        let comp = compress_pack_level(&raw_buf)?;
        if comp.len() < old_stored_sum || old_pack_count >= 2 {
            Some(comp)
        } else {
            None
        }
    } else {
        None
    };

    Ok(PreparedRepack {
        logical_bytes: raw_buf.len(),
        compressed,
        relocated,
        next_cursor: candidates.next_cursor,
    })
}

/// Commit a pre-compressed sparse-pack repack on the SQLite writer thread.
pub(crate) fn apply_repack(
    conn: &mut Connection,
    prepared: PreparedRepack,
) -> Result<(), StoreError> {
    // Leave emptied old packs unreferenced for bounded orphan sweeping after a reader barrier.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if let Some(comp) = prepared.compressed {
        let tag = pack_tag(&comp);
        let logical_i64 = i64::try_from(prepared.logical_bytes)
            .map_err(|_| StoreError::InvalidTransition("repacked logical size overflow".into()))?;
        let new_pack_id: i64 = tx.query_row(
            "INSERT INTO content_packs(logical_bytes, payload, owned_by_apps)
             VALUES(?1, ?2, 0) RETURNING id",
            params![logical_i64, comp.as_slice()],
            |r| r.get(0),
        )?;
        let mut repointed = 0usize;
        {
            let mut upd = tx.prepare_cached(
                "UPDATE contents SET payload = ?1, pack_id = ?2
                 WHERE id = ?3 AND content_sha256 = ?4 AND pack_id = ?5 AND encoding = 4",
            )?;
            for (cid, digest, old_pack_id, offset, len) in prepared.relocated {
                let ptr = PackPointer {
                    pack_id: new_pack_id,
                    offset,
                    len,
                    tag,
                }
                .encode()?;
                repointed += upd.execute(params![
                    ptr.as_slice(),
                    new_pack_id,
                    cid,
                    digest.as_str(),
                    old_pack_id
                ])?;
            }
        }
        if repointed == 0 {
            tx.execute("DELETE FROM content_packs WHERE id = ?1", [new_pack_id])?;
        }
    }
    tx.execute(
        "UPDATE content_pack_state SET repack_cursor_pack_id = ?1 WHERE singleton = 1",
        [prepared.next_cursor],
    )?;
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_pack_skips_stale_candidate_after_rowid_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("aba.sqlite");
        let mut conn = Connection::open(&db_path).unwrap();
        crate::content::register_sql_functions(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE loose_contents (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 payload BLOB NOT NULL,
                 inner_encoding INTEGER NOT NULL
             );
             CREATE TABLE contents (
                 id INTEGER PRIMARY KEY,
                 content_sha256 TEXT NOT NULL UNIQUE,
                 payload BLOB NOT NULL,
                 encoding INTEGER NOT NULL DEFAULT 0,
                 logical_bytes INTEGER,
                 pack_id INTEGER,
                 loose_id INTEGER REFERENCES loose_contents(id)
             );
             CREATE INDEX contents_loose_id ON contents(loose_id) WHERE loose_id IS NOT NULL;
             CREATE TABLE content_packs (
                 id INTEGER PRIMARY KEY,
                 logical_bytes INTEGER NOT NULL,
                 payload BLOB NOT NULL,
                 owned_by_apps INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE content_pack_state (
                 singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                 cursor_id INTEGER NOT NULL DEFAULT 0,
                 ops_cursor_rowid INTEGER NOT NULL DEFAULT 0,
                 intents_cursor INTEGER NOT NULL DEFAULT 0,
                 repack_cursor_pack_id INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO content_pack_state(singleton) VALUES(1);
             CREATE TABLE pending_content_releases (content_id INTEGER PRIMARY KEY);",
        )
        .unwrap();

        let shared = r#"{"kind":"tool_result","status":"ok","pad":""#;
        let old_payload = format!("{shared}{}}}", "A".repeat(400)).into_bytes();
        let old_sha = format!("sha256:{}", hex::encode(Sha256::digest(&old_payload)));
        let new_payload = format!("{shared}{}}}", "B".repeat(400)).into_bytes();
        let new_sha = format!("sha256:{}", hex::encode(Sha256::digest(&new_payload)));
        assert_eq!(old_payload.len(), new_payload.len());

        // Insert 16 rows where row id=16 is the tail row that will suffer rowid reuse.
        let mut last_id = 0i64;
        for i in 0..16usize {
            let bytes = if i == 15 {
                old_payload.clone()
            } else {
                format!("{shared}row-{i}-{}}}", "X".repeat(380)).into_bytes()
            };
            let sha = if i == 15 {
                old_sha.clone()
            } else {
                format!("sha256:{}", hex::encode(Sha256::digest(&bytes)))
            };
            last_id = crate::content::put(&conn, &sha, &bytes).unwrap();
        }

        // Phase 1 + 2: snapshot candidates and compress off-lock.
        let candidates = fetch_pack_candidates(&conn, 1, 1).unwrap().unwrap();
        let advance_cursor = candidates.next_cursor;
        let prepared = build_pack(candidates).unwrap();
        assert!(prepared.is_some());

        // Concurrent ABA: delete tail row and insert different equal-length content reusing the same id.
        conn.execute("DELETE FROM contents WHERE id = ?1", [last_id])
            .unwrap();
        conn.execute(
            "INSERT INTO contents(id, content_sha256, payload, encoding, logical_bytes)
             VALUES(?1, ?2, ?3, 0, NULL)",
            params![last_id, &new_sha, &new_payload],
        )
        .unwrap();

        // Phase 3: apply_pack MUST skip the reused id because content_sha256 no longer matches.
        let report = apply_pack(&mut conn, prepared, advance_cursor).unwrap();
        assert_eq!(report.packed_rows, 15);
        let read_back = crate::content::read(&conn, &new_sha).unwrap().unwrap();
        assert_eq!(read_back, new_payload);
    }

    #[test]
    fn loose_contents_reclaims_space_via_incremental_vacuum_without_full_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("loose.sqlite");
        let mut conn = Connection::open(&db_path).unwrap();
        crate::schema::initialize_connection(&conn, crate::ROOT_MIGRATIONS, Some(&db_path))
            .unwrap();
        crate::content::register_sql_functions(&conn).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();

        // Verify uncommitted same-transaction SELECT maka_content_bytes works on ENCODING_LOOSE.
        {
            let tx = conn.transaction().unwrap();
            let mut sample = br#"{"kind":"uncommitted","body":""#.to_vec();
            let mut s = 0xCAFE_BABEu64;
            for _ in 0..220 {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                sample.push(b'a' + (s % 26) as u8);
            }
            sample.extend_from_slice(br#""}"#);
            sample.extend(std::iter::repeat_n(b' ', 400));
            let sha = format!("sha256:{}", hex::encode(Sha256::digest(&sample)));
            let cid = crate::content::put(&tx, &sha, &sample).unwrap();
            let (enc, decoded_bytes, decoded_text): (i64, Vec<u8>, String) = tx
                .query_row(
                    "SELECT encoding, maka_content_bytes(payload, encoding), maka_content_text(payload, encoding)
                     FROM contents WHERE id = ?1",
                    [cid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(enc, crate::content::ENCODING_LOOSE);
            assert_eq!(decoded_bytes, sample);
            assert_eq!(decoded_text.as_bytes(), sample.as_slice());
            tx.rollback().unwrap();
        }

        // Insert 2,000 pack-eligible rows (~4 KiB each) so loose_contents grows to several MiB.
        let mut expected = Vec::new();
        {
            let tx = conn.transaction().unwrap();
            let mut state = 0x1234_5678_9ABC_DEF0u64;
            for i in 0..2000u32 {
                let mut body = format!(r#"{{"kind":"tool_output","seq":{i},"data":""#).into_bytes();
                for _ in 0..320 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    body.push(b'a' + (state % 26) as u8);
                }
                body.extend_from_slice(br#""}"#);
                // Mix incompressible ASCII noise with compressible repetition so compressed payload > 64 B.
                body.extend(std::iter::repeat_n(b' ', 1200));
                let sha = format!("sha256:{}", hex::encode(Sha256::digest(&body)));
                let cid = crate::content::put(&tx, &sha, &body).unwrap();
                expected.push((cid, sha, body));
            }
            tx.commit().unwrap();
        }

        let loose_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM loose_contents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(loose_before, 2000);

        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        let size_before = std::fs::metadata(&db_path).unwrap().len();

        // Pack all loose rows and reclaim freed loose_contents pages via incremental_vacuum ONLY (NO VACUUM!).
        while let Some(candidates) = fetch_pack_candidates(&conn, 1, 1).unwrap() {
            let advance = candidates.next_cursor;
            let prepared = build_pack(candidates).unwrap();
            let report = apply_pack(&mut conn, prepared, advance).unwrap();
            if report.done {
                break;
            }
        }
        let loose_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM loose_contents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            loose_after, 0,
            "apply_pack must delete packed loose_contents rows"
        );

        let mut stmt = conn.prepare("PRAGMA incremental_vacuum").unwrap();
        let mut rows = stmt.query([]).unwrap();
        while rows.next().unwrap().is_some() {}
        drop(rows);
        drop(stmt);
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        let size_after = std::fs::metadata(&db_path).unwrap().len();

        assert!(
            size_after + 256 * 1024 <= size_before,
            "incremental_vacuum alone must shrink DB after packing loose_contents: before={size_before}, after={size_after}"
        );

        // Contents B-tree itself must have zero mergeable leaf slack after packing loose_contents.
        let (_pg, mergeable_slack, _live) =
            crate::root_store::storage::read_contents_mergeable_slack(&conn)
                .unwrap()
                .unwrap();
        assert_eq!(
            mergeable_slack, 0,
            "packing loose_contents must leave zero mergeable leaf slack on contents"
        );

        // Verify all packed rows read back identically via read(), open_by_id(), and SQL UDF.
        for (cid, sha, raw) in expected.iter().step_by(100) {
            assert_eq!(crate::content::read(&conn, sha).unwrap().unwrap(), *raw);
            let mut reader = crate::content::open_by_id(&conn, *cid).unwrap();
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut reader, &mut buf).unwrap();
            assert_eq!(buf, *raw);
            let udf: Vec<u8> = conn
                .query_row(
                    "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id = ?1",
                    [cid],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(udf, *raw);
        }

        // Verify DELETE FROM loose_contents uses contents_loose_id index (no full scan on contents).
        let plan_ops: Vec<String> = conn
            .prepare("EXPLAIN DELETE FROM loose_contents WHERE id = 1")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan_ops.iter().any(|op| op == "SeekGE"),
            "FK check on loose_contents delete must use contents_loose_id index: {plan_ops:?}"
        );
        assert!(
            !plan_ops.iter().any(|op| op == "Rewind"),
            "FK check on loose_contents delete must not full-scan contents: {plan_ops:?}"
        );

        // Verify deleting an unpacked loose contents row cascades cleanly to loose_contents via trigger.
        let mut extra = br#"{"kind":"delete_me","pad":""#.to_vec();
        let mut es = 0xDEAD_BEEFu64;
        for _ in 0..220 {
            es ^= es << 13;
            es ^= es >> 7;
            es ^= es << 17;
            extra.push(b'a' + (es % 26) as u8);
        }
        extra.extend_from_slice(br#""}"#);
        extra.extend(std::iter::repeat_n(b' ', 400));
        let extra_sha = format!("sha256:{}", hex::encode(Sha256::digest(&extra)));
        let extra_id = crate::content::put(&conn, &extra_sha, &extra).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM loose_contents", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        // Verify content_payload_sizes records real encoded loose payload length (not 8-byte pointer).
        let (cps_bytes, loose_bytes): (i64, i64) = conn
            .query_row(
                "SELECT s.payload_bytes, length(l.payload)
                 FROM contents c
                 JOIN content_payload_sizes s ON s.id = c.id
                 JOIN loose_contents l ON l.id = c.loose_id
                 WHERE c.id = ?1",
                [extra_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(cps_bytes, loose_bytes);
        assert!(cps_bytes > 64);

        conn.execute("DELETE FROM contents WHERE id = ?1", [extra_id])
            .unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM loose_contents", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );

        // Verify same-digest delete + reinsert ABA before apply_pack leaves zero orphan loose rows.
        let mut aba_rows = Vec::new();
        for i in 0..16u32 {
            let mut body = format!(r#"{{"kind":"aba_same_sha","i":{i},"pad":""#).into_bytes();
            let mut st = (i as u64)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(7);
            for _ in 0..220 {
                st ^= st << 13;
                st ^= st >> 7;
                st ^= st << 17;
                body.push(b'a' + (st % 26) as u8);
            }
            body.extend_from_slice(br#""}"#);
            body.extend(std::iter::repeat_n(b' ', 600));
            let sha = format!("sha256:{}", hex::encode(Sha256::digest(&body)));
            let cid = crate::content::put(&conn, &sha, &body).unwrap();
            aba_rows.push((cid, sha, body));
        }
        let candidates = fetch_pack_candidates(&conn, 1, 1).unwrap().unwrap();
        let advance = candidates.next_cursor;
        let prepared = build_pack(candidates).unwrap();
        assert!(prepared.is_some());

        // Delete tail row and reinsert the EXACT same digest -> reuses contents.id with new loose_id.
        let (tail_id, tail_sha, tail_body) = aba_rows.last().unwrap();
        conn.execute("DELETE FROM contents WHERE id = ?1", [tail_id])
            .unwrap();
        let reinserted_id = crate::content::put(&conn, tail_sha, tail_body).unwrap();
        assert_eq!(reinserted_id, *tail_id);

        let report = apply_pack(&mut conn, prepared, advance).unwrap();
        assert_eq!(report.packed_rows, 16);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM loose_contents", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "same-digest ABA reuse must not orphan the newly allocated loose_contents row"
        );
        assert_eq!(
            crate::content::read(&conn, tail_sha).unwrap().unwrap(),
            *tail_body
        );
    }

    #[test]
    fn pack_cache_singleflight_deduplicates_concurrent_misses() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = Arc::new(PackCache::with_limits(8, 1024 * 1024));
        let loads = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(8));
        let release = Arc::new((Mutex::new(false), Condvar::new()));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let cache = Arc::clone(&cache);
            let loads = Arc::clone(&loads);
            let start = Arc::clone(&start);
            let release = Arc::clone(&release);
            handles.push(std::thread::spawn(move || {
                start.wait();
                cache
                    .get_or_load((42, 7), || {
                        loads.fetch_add(1, Ordering::SeqCst);
                        let (lock, cv) = &*release;
                        let mut open = lock.lock().unwrap();
                        while !*open {
                            open = cv.wait(open).unwrap();
                        }
                        Ok(Arc::from(b"decompressed-pack".as_slice()))
                    })
                    .unwrap()
            }));
        }

        // Wait until the leader has entered the loader, then release it.
        while loads.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let (lock, cv) = &*release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }

        for h in handles {
            assert_eq!(h.join().unwrap().as_ref(), b"decompressed-pack");
        }
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn pack_cache_singleflight_recovers_after_leader_error_and_panic() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = Arc::new(PackCache::with_limits(8, 1024));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let proceed = Arc::new((Mutex::new(false), Condvar::new()));

        // 1. Leader fails with io::Error; waiter wakes and loads successfully.
        let leader = {
            let cache = Arc::clone(&cache);
            let entered = Arc::clone(&entered);
            let proceed = Arc::clone(&proceed);
            std::thread::spawn(move || {
                cache.get_or_load((1, 1), || {
                    {
                        let (l, cv) = &*entered;
                        *l.lock().unwrap() = true;
                        cv.notify_all();
                    }
                    let (l, cv) = &*proceed;
                    let mut go = l.lock().unwrap();
                    while !*go {
                        go = cv.wait(go).unwrap();
                    }
                    Err(io::Error::new(io::ErrorKind::NotFound, "boom"))
                })
            })
        };
        {
            let (l, cv) = &*entered;
            let mut g = l.lock().unwrap();
            while !*g {
                g = cv.wait(g).unwrap();
            }
        }
        let waiter_loads = Arc::new(AtomicUsize::new(0));
        let waiter = {
            let cache = Arc::clone(&cache);
            let waiter_loads = Arc::clone(&waiter_loads);
            std::thread::spawn(move || {
                cache.get_or_load((1, 1), || {
                    waiter_loads.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::from(b"recovered".as_slice()))
                })
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(15));
        {
            let (l, cv) = &*proceed;
            *l.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(
            leader.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(waiter.join().unwrap().unwrap().as_ref(), b"recovered");
        assert_eq!(waiter_loads.load(Ordering::SeqCst), 1);

        // 2. Leader panics; InFlightGuard cleans up and next caller succeeds.
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = cache.get_or_load((2, 2), || -> io::Result<Arc<[u8]>> {
                panic!("simulated loader panic");
            });
        }));
        assert!(panic_res.is_err());
        let after_panic = cache
            .get_or_load((2, 2), || Ok(Arc::from(b"after-panic".as_slice())))
            .unwrap();
        assert_eq!(after_panic.as_ref(), b"after-panic");
    }

    #[test]
    fn pack_cache_evicts_lru_within_entry_and_byte_budgets() {
        let cache = PackCache::with_limits(2, 10);
        cache
            .get_or_load((1, 1), || Ok(Arc::from([1u8; 4].as_slice())))
            .unwrap();
        cache
            .get_or_load((2, 2), || Ok(Arc::from([2u8; 4].as_slice())))
            .unwrap();
        // Promote (1, 1) so (2, 2) is LRU.
        assert!(cache.get((1, 1)).is_some());
        cache
            .get_or_load((3, 3), || Ok(Arc::from([3u8; 4].as_slice())))
            .unwrap();
        assert!(cache.get((1, 1)).is_some());
        assert!(cache.get((2, 2)).is_none());
        assert!(cache.get((3, 3)).is_some());

        // Byte cap (10): inserting 8 bytes evicts older entries until <= 10.
        cache
            .get_or_load((4, 4), || Ok(Arc::from([4u8; 8].as_slice())))
            .unwrap();
        assert!(cache.get((4, 4)).is_some());
        assert!(cache.get((1, 1)).is_none());
        assert!(cache.get((3, 3)).is_none());

        // Entry larger than max_bytes is returned to caller without poisoning cache.
        let huge = cache
            .get_or_load((5, 5), || Ok(Arc::from([5u8; 16].as_slice())))
            .unwrap();
        assert_eq!(huge.len(), 16);
        assert!(cache.get((5, 5)).is_none());
        assert!(cache.get((4, 4)).is_some());
    }

    #[test]
    fn list_orphan_pack_ids_uses_partial_index_and_protects_active_and_app_packs() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orphan-packs.sqlite");
        let mut conn = Connection::open(&db_path).unwrap();
        crate::schema::initialize_connection(&conn, crate::ROOT_MIGRATIONS, Some(&db_path))
            .unwrap();
        crate::content::register_sql_functions(&conn).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();

        let partial: Option<i64> = conn
            .query_row(
                "SELECT partial FROM pragma_index_list('content_packs') WHERE name = 'content_packs_gc'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(
            partial,
            Some(1),
            "expected partial index content_packs_gc on content_packs"
        );

        let insert_batch = |conn: &Connection, tag: &str| -> Vec<(i64, String, Vec<u8>)> {
            let mut rows = Vec::new();
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..PACK_MIN_ROWS_COMPACT {
                let body = format!(
                    r#"{{"batch":"{tag}","seq":{i},"pad":"{}"}}"#,
                    "x".repeat(1200)
                )
                .into_bytes();
                let sha = format!("sha256:{}", hex::encode(Sha256::digest(&body)));
                let cid = crate::content::put(&tx, &sha, &body).unwrap();
                rows.push((cid, sha, body));
            }
            tx.commit().unwrap();
            rows
        };

        let pack_next = |conn: &mut Connection| -> i64 {
            let candidates =
                fetch_pack_candidates(conn, PACK_MIN_ROWS_COMPACT, PACK_MIN_LOGICAL_COMPACT)
                    .unwrap()
                    .expect("expected pack candidates");
            let advance = candidates.next_cursor;
            let prepared = build_pack(candidates).unwrap();
            let report = apply_pack(conn, prepared, advance).unwrap();
            assert_eq!(report.packed_rows, PACK_MIN_ROWS_COMPACT);
            conn.query_row(
                "SELECT MAX(id) FROM content_packs WHERE owned_by_apps = 0",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };

        let orphan_batch_1 = insert_batch(&conn, "orphan-1");
        let orphan_pack_1 = pack_next(&mut conn);
        let active_batch = insert_batch(&conn, "active");
        let active_pack = pack_next(&mut conn);
        let orphan_batch_2 = insert_batch(&conn, "orphan-2");
        let orphan_pack_2 = pack_next(&mut conn);

        let app_pack: i64 = {
            let tx = conn.unchecked_transaction().unwrap();
            let compressed = zstd::bulk::compress(b"app-pack-payload", 1).unwrap();
            tx.execute(
                "INSERT INTO content_packs(logical_bytes, payload, owned_by_apps) VALUES (?1, ?2, 1)",
                params![16i64, compressed],
            )
            .unwrap();
            let id = tx.last_insert_rowid();
            tx.commit().unwrap();
            id
        };

        for (cid, _, _) in orphan_batch_1.iter().chain(orphan_batch_2.iter()) {
            conn.execute("DELETE FROM contents WHERE id = ?1", [cid])
                .unwrap();
        }

        assert_eq!(list_orphan_pack_ids(&conn, 1).unwrap(), vec![orphan_pack_1]);
        assert_eq!(
            list_orphan_pack_ids(&conn, 256).unwrap(),
            vec![orphan_pack_1, orphan_pack_2]
        );

        let deleted = delete_orphan_pack_ids(
            &mut conn,
            &[orphan_pack_1, active_pack, app_pack, orphan_pack_2],
        )
        .unwrap();
        assert_eq!(deleted, 2);
        assert!(list_orphan_pack_ids(&conn, 256).unwrap().is_empty());

        let remaining_ids: Vec<i64> = conn
            .prepare("SELECT id FROM content_packs ORDER BY id ASC")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(remaining_ids, vec![active_pack, app_pack]);

        for (_, sha, expected) in &active_batch {
            let actual = crate::content::read(&conn, sha).unwrap().unwrap();
            assert_eq!(&actual, expected);
        }
    }

    #[test]
    fn sharded_pack_cache_distributes_shards_and_enforces_byte_budget() {
        let cache = ShardedPackCache::with_limits(PACK_CACHE_SHARDS * 4, PACK_CACHE_SHARDS * 64);
        let mut shards_hit = std::collections::HashSet::new();
        for i in 1..=64i64 {
            let key = (i, (i as u32).wrapping_mul(2654435761));
            shards_hit.insert(ShardedPackCache::shard_index(key));
            let val = cache
                .get_or_load(key, || Ok(Arc::from(vec![i as u8; 16])))
                .unwrap();
            assert_eq!(val.len(), 16);
        }
        assert!(
            shards_hit.len() >= PACK_CACHE_SHARDS / 2,
            "expected keys to spread across shards, only hit {}",
            shards_hit.len()
        );
        // Oversized entry exceeding per-shard budget must still return data without caching.
        let big = cache
            .get_or_load((999, 1), || Ok(Arc::from(vec![7u8; 128])))
            .unwrap();
        assert_eq!(big.len(), 128);
        assert!(cache.get((999, 1)).is_none());
    }

    #[test]
    fn mixed_archive_with_high_entropy_prefix_still_compresses_without_blowup() {
        // Simulate a mixed ZIP_STORED archive where an incompressible 256 KiB high-entropy PNG
        // sits at the front followed by an 8 MiB highly compressible CSV body.
        let mut mixed = Vec::with_capacity(256 * 1024 + 8 * 1024 * 1024);
        mixed.extend_from_slice(b"PK\x03\x04\x14\x00\x00\x00\x00\x00\x89PNG\r\n\x1a\n");
        let mut seed: u64 = 0x243f_6a88_85a3_08d3;
        while mixed.len() < 256 * 1024 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            mixed.extend_from_slice(&seed.to_le_bytes());
        }
        mixed.truncate(256 * 1024);
        let csv_row = b"2027-01-02T12:00:00Z,session-alpha,metric_name,123456,ok,steady_state\n";
        while mixed.len() < 256 * 1024 + 8 * 1024 * 1024 {
            mixed.extend_from_slice(csv_row);
        }

        // encode() must compress the trailing 8 MiB CSV rather than bailing out on the first frame.
        let enc = crate::content::encode(&mixed).unwrap();
        assert_eq!(enc.encoding, crate::content::ENCODING_ZSTD_SEEKABLE);
        assert!(
            enc.payload.len() < 512 * 1024,
            "mixed archive should compress to < 512 KiB (mostly raw 256 KiB prefix + tiny CSV), got {} bytes",
            enc.payload.len()
        );

        // encode_solid() (using bounded Zstd-9 pool) must likewise compress cleanly.
        let solid = crate::content::encode_solid(&mixed, PACK_ZSTD_LEVEL).unwrap();
        assert_eq!(solid.encoding, crate::content::ENCODING_ZSTD);
        assert!(
            solid.payload.len() < 512 * 1024,
            "encode_solid on mixed archive must compress to < 512 KiB, got {} bytes",
            solid.payload.len()
        );

        // content::put() and prepare_stream() roundtrip through SQLite with zero blowup.
        let conn = Connection::open_in_memory().unwrap();
        crate::schema::initialize_connection(&conn, crate::ROOT_MIGRATIONS, None).unwrap();
        let sha = format!("sha256:{}", hex::encode(Sha256::digest(&mixed)));
        let id = crate::content::put(&conn, &sha, &mixed).unwrap();
        let (db_enc, stored_len): (i64, i64) = conn
            .query_row(
                "SELECT encoding, length(payload) FROM contents WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(db_enc, crate::content::ENCODING_ZSTD_SEEKABLE);
        assert!(
            stored_len < 512 * 1024,
            "stored mixed archive must be < 512 KiB, got {stored_len} bytes"
        );
        assert_eq!(crate::content::read(&conn, &sha).unwrap().unwrap(), mixed);

        let mut cursor = std::io::Cursor::new(mixed.as_slice());
        let mut seek_out = Vec::new();
        let seek_len = crate::content::write_seekable_if_smaller(
            &sha,
            mixed.len() as u64,
            &mut cursor,
            &mut seek_out,
        )
        .unwrap()
        .expect("mixed archive must produce smaller seekable stream");
        assert!(seek_len < 512 * 1024);

        // Empty (0-byte) stream edge case on write_seekable_if_smaller.
        let empty_sha = format!("sha256:{}", hex::encode(Sha256::digest([])));
        let mut empty_cursor = std::io::Cursor::new(&[][..]);
        let mut empty_out = Vec::new();
        assert_eq!(
            crate::content::write_seekable_if_smaller(
                &empty_sha,
                0,
                &mut empty_cursor,
                &mut empty_out
            )
            .unwrap(),
            None
        );
        assert!(empty_out.is_empty());
    }
}
