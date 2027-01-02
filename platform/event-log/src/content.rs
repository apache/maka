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

//! Immutable bytes are shared; domain bindings retain ownership and access policy.
//!
//! Blobs in `contents` are stored in one of four encodings:
//! - `encoding = 0` (`ENCODING_RAW`): raw uncompressed bytes (`logical_bytes IS NULL`).
//! - `encoding = 1` (`ENCODING_ZSTD`): single zstd frame for payloads `256 B..=64 KiB`
//!   (`logical_bytes = uncompressed byte count`).
//! - `encoding = 2` (`ENCODING_ZSTD_SEEKABLE`): independent `64 KiB` zstd frames followed
//!   by a standard Zstd Seekable Format skippable footer (`0x184D2A5E` / `0x8F92EAB1`) for
//!   payloads `> 64 KiB`, enabling bounded `O(64 KiB)` random-access reads over SQLite
//!   incremental Blob I/O without loading or decompressing the entire blob.
//! - `encoding = 3` (`ENCODING_ZSTD_DICT_V1`): single zstd frame compressed with the
//!   bundled 32 KiB schema-only dictionary (`content/dict_v1.bin`) for small JSON-like
//!   payloads (`128 B..=4 KiB`) when smaller than plain zstd and raw.
//!
//! `content_sha256` always digests the uncompressed bytes.

use crate::StoreError;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{OptionalExtension, params};
use std::borrow::Cow;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) mod packs;

pub const ENCODING_RAW: i64 = 0;
pub const ENCODING_ZSTD: i64 = 1;
pub const ENCODING_ZSTD_SEEKABLE: i64 = 2;
pub const ENCODING_ZSTD_DICT_V1: i64 = 3;
pub use packs::ENCODING_PACKED;
pub const ENCODING_LOOSE: i64 = 5;
const LOOSE_INLINE_MAX_BYTES: usize = 64;
pub const DICT_MIN_BYTES: usize = 128;
pub const DICT_MAX_BYTES: usize = 4 * 1024;
pub const COMPRESS_THRESHOLD_BYTES: usize = 256;
pub const SEEKABLE_FRAME_BYTES: usize = 64 * 1024;
pub const ZSTD_LEVEL: i32 = 3;
pub const RECOMPRESS_DEFAULT_BATCH_BYTES: usize = 8 * 1024 * 1024;
const RECOMPRESS_MAX_BATCH_ROWS: i64 = 512;

static DICT_V1_BYTES: &[u8] = include_bytes!("content/dict_v1.bin");
static ENCODER_DICT_V1: OnceLock<zstd::dict::EncoderDictionary<'static>> = OnceLock::new();
static DECODER_DICT_V1: OnceLock<zstd::dict::DecoderDictionary<'static>> = OnceLock::new();

const DECODE_CACHE_SHARDS: usize = 16;
const DECODE_CACHE_SLOTS_PER_SHARD: usize = 4;

struct DecodedCacheEntry {
    hash: u64,
    encoding: i64,
    compressed: Arc<[u8]>,
    decoded: Arc<[u8]>,
}

struct DecodedCacheShard {
    entries: [Option<DecodedCacheEntry>; DECODE_CACHE_SLOTS_PER_SHARD],
    next_evict: usize,
}

impl DecodedCacheShard {
    const fn new() -> Self {
        Self {
            entries: [const { None }; DECODE_CACHE_SLOTS_PER_SHARD],
            next_evict: 0,
        }
    }
}

static DECODE_CACHE: OnceLock<[Mutex<DecodedCacheShard>; DECODE_CACHE_SHARDS]> = OnceLock::new();

fn decode_cache() -> &'static [Mutex<DecodedCacheShard>; DECODE_CACHE_SHARDS] {
    DECODE_CACHE.get_or_init(|| std::array::from_fn(|_| Mutex::new(DecodedCacheShard::new())))
}

fn payload_cache_hash(encoding: i64, payload: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    encoding.hash(&mut hasher);
    payload.len().hash(&mut hasher);
    // Hash head, middle, and tail samples for O(1) shard/tag lookup; hits always
    // verify exact byte equality against the stored compressed payload.
    const SAMPLE: usize = 64;
    if payload.len() <= SAMPLE * 3 {
        payload.hash(&mut hasher);
    } else {
        let mid = (payload.len() - SAMPLE) / 2;
        payload[..SAMPLE].hash(&mut hasher);
        payload[mid..mid + SAMPLE].hash(&mut hasher);
        payload[payload.len() - SAMPLE..].hash(&mut hasher);
    }
    hasher.finish()
}

/// Pure memoized decode for single-frame compressed blobs up to SEEKABLE_FRAME_BYTES.
/// Cache hits require exact (encoding, compressed_payload) byte equality so corrupt
/// or distinct rows can never alias across databases.
fn decode_single_frame_cached(
    payload: &[u8],
    encoding: i64,
    expected_len: Option<usize>,
) -> Result<Arc<[u8]>, StoreError> {
    if !matches!(encoding, ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1)
        || expected_len.is_some_and(|n| n > SEEKABLE_FRAME_BYTES)
        || payload.len() > SEEKABLE_FRAME_BYTES
    {
        return Ok(Arc::from(decode_payload(payload, encoding, expected_len)?));
    }
    let hash = payload_cache_hash(encoding, payload);
    let shard = &decode_cache()[(hash as usize) & (DECODE_CACHE_SHARDS - 1)];
    {
        let guard = shard.lock().unwrap_or_else(|e| e.into_inner());
        for slot in guard.entries.iter().flatten() {
            if slot.hash == hash
                && slot.encoding == encoding
                && slot.compressed.as_ref() == payload
                && expected_len.is_none_or(|n| slot.decoded.len() == n)
            {
                return Ok(Arc::clone(&slot.decoded));
            }
        }
    }
    let decoded = decode_payload(payload, encoding, expected_len)?;
    let decoded: Arc<[u8]> = Arc::from(decoded);
    if decoded.len() <= SEEKABLE_FRAME_BYTES {
        let entry = DecodedCacheEntry {
            hash,
            encoding,
            compressed: Arc::from(payload),
            decoded: Arc::clone(&decoded),
        };
        let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.entries.iter().flatten().find(|slot| {
            slot.hash == hash && slot.encoding == encoding && slot.compressed.as_ref() == payload
        }) {
            return Ok(Arc::clone(&existing.decoded));
        }
        let idx = guard.next_evict;
        guard.entries[idx] = Some(entry);
        guard.next_evict = (idx + 1) % DECODE_CACHE_SLOTS_PER_SHARD;
    }
    Ok(decoded)
}

fn encoder_dict_v1() -> &'static zstd::dict::EncoderDictionary<'static> {
    ENCODER_DICT_V1.get_or_init(|| zstd::dict::EncoderDictionary::copy(DICT_V1_BYTES, ZSTD_LEVEL))
}

fn decoder_dict_v1() -> &'static zstd::dict::DecoderDictionary<'static> {
    DECODER_DICT_V1.get_or_init(|| zstd::dict::DecoderDictionary::copy(DICT_V1_BYTES))
}

const SKIPPABLE_MAGIC_SEEKABLE: u32 = 0x184D_2A5E;
const SEEKABLE_FOOTER_MAGIC: u32 = 0x8F92_EAB1;
const SKIPPABLE_HEADER_SIZE: usize = 8;
const SEEKABLE_FOOTER_SIZE: usize = 9;
const SEEK_ENTRY_SIZE: usize = 8;
const MAX_SEEKABLE_FRAME_BYTES: usize = 16 * 1024 * 1024;

const INSERT: &str = "INSERT INTO contents(content_sha256,payload,encoding,logical_bytes) VALUES(?1,?2,?3,?4) ON CONFLICT(content_sha256) DO NOTHING RETURNING id";
const READ_ID: &str = "SELECT id FROM contents WHERE content_sha256=?";

thread_local! {
    static COMPRESSOR: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    static DECOMPRESSOR: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
    static DICT_COMPRESSOR: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    static DICT_DECOMPRESSOR: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
}

#[cfg(test)]
#[derive(Default, Clone, Copy, Debug)]
struct SeekableReadStats {
    decompressed_bytes: u64,
    frames_decompressed: u64,
    peak_frame_buf: usize,
}

#[cfg(test)]
thread_local! {
    static SEEKABLE_STATS: std::cell::Cell<SeekableReadStats> = const {
        std::cell::Cell::new(SeekableReadStats {
            decompressed_bytes: 0,
            frames_decompressed: 0,
            peak_frame_buf: 0,
        })
    };
}

pub(super) fn with_compressor<T>(
    f: impl FnOnce(&mut zstd::bulk::Compressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    COMPRESSOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(zstd::bulk::Compressor::new(ZSTD_LEVEL)?);
        }
        f(slot.as_mut().expect("compressor initialized"))
    })
}

pub(super) fn with_decompressor<T>(
    f: impl FnOnce(&mut zstd::bulk::Decompressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    DECOMPRESSOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(zstd::bulk::Decompressor::new()?);
        }
        f(slot.as_mut().expect("decompressor initialized"))
    })
}

fn with_dict_compressor<T>(
    f: impl FnOnce(&mut zstd::bulk::Compressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    DICT_COMPRESSOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(zstd::bulk::Compressor::with_prepared_dictionary(
                encoder_dict_v1(),
            )?);
        }
        f(slot.as_mut().expect("dict compressor initialized"))
    })
}

fn with_dict_decompressor<T>(
    f: impl FnOnce(&mut zstd::bulk::Decompressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    DICT_DECOMPRESSOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(zstd::bulk::Decompressor::with_prepared_dictionary(
                decoder_dict_v1(),
            )?);
        }
        f(slot.as_mut().expect("dict decompressor initialized"))
    })
}

/// Encoded representation ready to store in `contents`.
#[derive(Debug)]
pub struct EncodedContent<'a> {
    pub payload: Cow<'a, [u8]>,
    pub encoding: i64,
    pub logical_bytes: Option<i64>,
}

/// Encode bytes for storage in `contents`.
///
/// - `< 128 B`: stored raw (`ENCODING_RAW`, `logical_bytes = None`).
/// - `128 B..=4 KiB` JSON-like payloads (`{` or `[`): tries bundled schema dictionary v1
///   (`ENCODING_ZSTD_DICT_V1`) against plain zstd (`ENCODING_ZSTD` when `>= 256 B`) and
///   picks the smallest representation strictly smaller than raw.
/// - `256 B..=64 KiB`: single zstd frame (`ENCODING_ZSTD`) if strictly smaller, else raw.
/// - `> 64 KiB`: independent `64 KiB` zstd frames + standard Zstd Seekable Format footer
///   (`ENCODING_ZSTD_SEEKABLE`) if strictly smaller, else raw.
///
/// Compress bytes into a single solid zstd frame at the requested level without 64 KiB
/// frame resets, preserving raw bytes when below COMPRESS_THRESHOLD_BYTES or incompressible.
pub fn encode_solid(bytes: &[u8], level: i32) -> Result<EncodedContent<'_>, StoreError> {
    if bytes.len() < COMPRESS_THRESHOLD_BYTES {
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }
    let logical = i64::try_from(bytes.len())
        .map_err(|_| StoreError::InvalidTransition("content byte length overflow".into()))?;
    let compressed = if level == packs::PACK_ZSTD_LEVEL {
        packs::compress_pack_level(bytes)?
    } else if level == ZSTD_LEVEL {
        with_compressor(|compressor| compressor.compress(bytes))?
    } else {
        zstd::bulk::compress(bytes, level)?
    };
    if compressed.len() < bytes.len() {
        Ok(EncodedContent {
            payload: Cow::Owned(compressed),
            encoding: ENCODING_ZSTD,
            logical_bytes: Some(logical),
        })
    } else {
        Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        })
    }
}

pub fn encode(bytes: &[u8]) -> Result<EncodedContent<'_>, StoreError> {
    if bytes.len() < DICT_MIN_BYTES {
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }
    let logical = i64::try_from(bytes.len())
        .map_err(|_| StoreError::InvalidTransition("content byte length overflow".into()))?;
    let json_like = matches!(bytes.first(), Some(b'{' | b'['));
    if bytes.len() <= DICT_MAX_BYTES && json_like {
        let dict_compressed = with_dict_compressor(|compressor| compressor.compress(bytes))?;
        if bytes.len() >= COMPRESS_THRESHOLD_BYTES {
            // Skip redundant plain-zstd pass when the bundled schema dictionary already
            // shrinks the payload by at least 25% (typical Maka fact JSON shrinks ~50%).
            if dict_compressed.len().saturating_mul(4) <= bytes.len().saturating_mul(3) {
                return Ok(EncodedContent {
                    payload: Cow::Owned(dict_compressed),
                    encoding: ENCODING_ZSTD_DICT_V1,
                    logical_bytes: Some(logical),
                });
            }
            let plain_compressed = with_compressor(|compressor| compressor.compress(bytes))?;
            if dict_compressed.len() <= plain_compressed.len()
                && dict_compressed.len() < bytes.len()
            {
                return Ok(EncodedContent {
                    payload: Cow::Owned(dict_compressed),
                    encoding: ENCODING_ZSTD_DICT_V1,
                    logical_bytes: Some(logical),
                });
            }
            if plain_compressed.len() < bytes.len() {
                return Ok(EncodedContent {
                    payload: Cow::Owned(plain_compressed),
                    encoding: ENCODING_ZSTD,
                    logical_bytes: Some(logical),
                });
            }
        } else if dict_compressed.len() < bytes.len() {
            return Ok(EncodedContent {
                payload: Cow::Owned(dict_compressed),
                encoding: ENCODING_ZSTD_DICT_V1,
                logical_bytes: Some(logical),
            });
        }
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }
    if bytes.len() < COMPRESS_THRESHOLD_BYTES {
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }
    if bytes.len() <= SEEKABLE_FRAME_BYTES {
        let compressed = with_compressor(|compressor| compressor.compress(bytes))?;
        if compressed.len() < bytes.len() {
            return Ok(EncodedContent {
                payload: Cow::Owned(compressed),
                encoding: ENCODING_ZSTD,
                logical_bytes: Some(logical),
            });
        }
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }

    let num_frames = bytes.len().div_ceil(SEEKABLE_FRAME_BYTES);
    let table_body_len = num_frames
        .checked_mul(SEEK_ENTRY_SIZE)
        .and_then(|n| n.checked_add(SEEKABLE_FOOTER_SIZE))
        .ok_or_else(|| StoreError::InvalidTransition("seekable frame table overflow".into()))?;
    let table_body_u32 = u32::try_from(table_body_len)
        .map_err(|_| StoreError::InvalidTransition("seekable frame table exceeds u32".into()))?;
    let table_total_len = SKIPPABLE_HEADER_SIZE
        .checked_add(table_body_len)
        .ok_or_else(|| StoreError::InvalidTransition("seekable footer length overflow".into()))?;
    if table_total_len >= bytes.len() {
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }
    let max_compressed_data = bytes.len() - table_total_len;

    let mut out = Vec::with_capacity((bytes.len() / 2).max(SEEKABLE_FRAME_BYTES));
    let mut entries = Vec::with_capacity(num_frames);
    let shrunk = with_compressor(|compressor| {
        for chunk in bytes.chunks(SEEKABLE_FRAME_BYTES) {
            let frame = compressor.compress(chunk)?;
            if out.len().saturating_add(frame.len()) >= max_compressed_data {
                return Ok(false);
            }
            let comp_size = u32::try_from(frame.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "compressed frame exceeds u32")
            })?;
            let dec_size = u32::try_from(chunk.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "decompressed frame exceeds u32")
            })?;
            out.extend_from_slice(&frame);
            entries.push((comp_size, dec_size));
        }
        Ok(true)
    })?;

    if !shrunk {
        return Ok(EncodedContent {
            payload: Cow::Borrowed(bytes),
            encoding: ENCODING_RAW,
            logical_bytes: None,
        });
    }

    let num_frames_u32 = u32::try_from(entries.len())
        .map_err(|_| StoreError::InvalidTransition("seekable frame count exceeds u32".into()))?;
    out.reserve(table_total_len);
    out.extend_from_slice(&SKIPPABLE_MAGIC_SEEKABLE.to_le_bytes());
    out.extend_from_slice(&table_body_u32.to_le_bytes());
    for (comp_size, dec_size) in entries {
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&dec_size.to_le_bytes());
    }
    out.extend_from_slice(&num_frames_u32.to_le_bytes());
    out.push(0_u8); // flags: checksum_flag = 0, reserved = 0
    out.extend_from_slice(&SEEKABLE_FOOTER_MAGIC.to_le_bytes());
    debug_assert!(out.len() < bytes.len());

    Ok(EncodedContent {
        payload: Cow::Owned(out),
        encoding: ENCODING_ZSTD_SEEKABLE,
        logical_bytes: Some(logical),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeekEntry {
    comp_offset: u64,
    comp_size: u32,
    dec_offset: u64,
    dec_size: u32,
}

#[derive(Debug, Clone)]
struct SeekTable {
    entries: Vec<SeekEntry>,
    total_decompressed: u64,
}

impl SeekTable {
    fn parse_footer(
        footer: &[u8; SEEKABLE_FOOTER_SIZE],
        blob_len: u64,
    ) -> io::Result<(usize, u64, u32)> {
        let num_frames = u32::from_le_bytes(footer[0..4].try_into().expect("4-byte frame count"));
        let flags = footer[4];
        let magic = u32::from_le_bytes(footer[5..9].try_into().expect("4-byte footer magic"));
        if magic != SEEKABLE_FOOTER_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid zstd seekable footer magic",
            ));
        }
        if flags != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported zstd seekable footer flags {flags:#x}"),
            ));
        }
        if num_frames == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd seekable table has zero frames",
            ));
        }
        let table_body_len = u64::from(num_frames)
            .checked_mul(SEEK_ENTRY_SIZE as u64)
            .and_then(|n| n.checked_add(SEEKABLE_FOOTER_SIZE as u64))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "zstd seekable table size overflow",
                )
            })?;
        let table_body_u32 = u32::try_from(table_body_len).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd seekable table exceeds u32",
            )
        })?;
        let table_total_len = table_body_len
            .checked_add(SKIPPABLE_HEADER_SIZE as u64)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "zstd seekable footer size overflow",
                )
            })?;
        if table_total_len > blob_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd seekable table extends past payload boundary",
            ));
        }
        let num_frames_usize = usize::try_from(num_frames).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd seekable frame count overflow",
            )
        })?;
        Ok((num_frames_usize, blob_len - table_total_len, table_body_u32))
    }

    fn parse_body(
        skippable_prefix: &[u8],
        num_frames: usize,
        expected_frame_size: u32,
        data_end: u64,
        expected_logical: Option<u64>,
    ) -> io::Result<Self> {
        let expected_prefix_len = SKIPPABLE_HEADER_SIZE + num_frames * SEEK_ENTRY_SIZE;
        if skippable_prefix.len() != expected_prefix_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd seekable table prefix length mismatch",
            ));
        }
        let magic = u32::from_le_bytes(
            skippable_prefix[0..4]
                .try_into()
                .expect("4-byte skippable magic"),
        );
        let frame_size = u32::from_le_bytes(
            skippable_prefix[4..8]
                .try_into()
                .expect("4-byte frame size"),
        );
        if magic != SKIPPABLE_MAGIC_SEEKABLE || frame_size != expected_frame_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid zstd seekable skippable frame header",
            ));
        }
        let mut entries = Vec::with_capacity(num_frames);
        let mut comp_offset = 0_u64;
        let mut dec_offset = 0_u64;
        for chunk in skippable_prefix[SKIPPABLE_HEADER_SIZE..]
            .as_chunks::<SEEK_ENTRY_SIZE>()
            .0
        {
            let comp_size = u32::from_le_bytes(chunk[0..4].try_into().expect("4-byte comp_size"));
            let dec_size = u32::from_le_bytes(chunk[4..8].try_into().expect("4-byte dec_size"));
            if comp_size == 0 || dec_size == 0 || (dec_size as usize) > MAX_SEEKABLE_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid zstd seekable frame dimensions",
                ));
            }
            let next_comp = comp_offset
                .checked_add(u64::from(comp_size))
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "compressed offset overflow")
                })?;
            let next_dec = dec_offset.checked_add(u64::from(dec_size)).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "decompressed offset overflow")
            })?;
            entries.push(SeekEntry {
                comp_offset,
                comp_size,
                dec_offset,
                dec_size,
            });
            comp_offset = next_comp;
            dec_offset = next_dec;
        }
        if comp_offset != data_end {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd seekable frame sizes do not cover compressed payload",
            ));
        }
        if let Some(expected) = expected_logical
            && dec_offset != expected
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "zstd seekable logical length {dec_offset} differs from expected {expected}"
                ),
            ));
        }
        Ok(Self {
            entries,
            total_decompressed: dec_offset,
        })
    }

    fn from_slice(payload: &[u8], expected_logical: Option<u64>) -> io::Result<Self> {
        if payload.len() < SKIPPABLE_HEADER_SIZE + SEEKABLE_FOOTER_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated zstd seekable payload",
            ));
        }
        let footer: [u8; SEEKABLE_FOOTER_SIZE] = payload[payload.len() - SEEKABLE_FOOTER_SIZE..]
            .try_into()
            .expect("9-byte seekable footer");
        let (num_frames, table_start, frame_size) =
            Self::parse_footer(&footer, payload.len() as u64)?;
        let start = usize::try_from(table_start).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "seekable table offset overflow")
        })?;
        let prefix = &payload[start..payload.len() - SEEKABLE_FOOTER_SIZE];
        Self::parse_body(
            prefix,
            num_frames,
            frame_size,
            table_start,
            expected_logical,
        )
    }

    fn from_blob(
        blob: &rusqlite::blob::Blob<'_>,
        expected_logical: Option<u64>,
    ) -> io::Result<Self> {
        Self::from_range(blob, 0, blob.len(), expected_logical, None)
    }

    fn from_range(
        blob: &rusqlite::blob::Blob<'_>,
        base: usize,
        blob_len: usize,
        expected_logical: Option<u64>,
        max_frames: Option<usize>,
    ) -> io::Result<Self> {
        if blob_len < SKIPPABLE_HEADER_SIZE + SEEKABLE_FOOTER_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated zstd seekable blob",
            ));
        }
        let mut footer = [0_u8; SEEKABLE_FOOTER_SIZE];
        blob.read_at_exact(&mut footer, base + blob_len - SEEKABLE_FOOTER_SIZE)
            .map_err(io::Error::other)?;
        let (num_frames, table_start, frame_size) = Self::parse_footer(&footer, blob_len as u64)?;
        let start = usize::try_from(table_start).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "seekable table offset overflow")
        })?;
        if max_frames.is_some_and(|max| num_frames > max) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized frame directory",
            ));
        }
        let prefix_len = blob_len - SEEKABLE_FOOTER_SIZE - start;
        let mut prefix = vec![0_u8; prefix_len];
        blob.read_at_exact(&mut prefix, base + start)
            .map_err(io::Error::other)?;
        Self::parse_body(
            &prefix,
            num_frames,
            frame_size,
            table_start,
            expected_logical,
        )
    }

    fn frame_index_for_offset(&self, offset: u64) -> Option<usize> {
        let idx = self
            .entries
            .partition_point(|e| e.dec_offset.saturating_add(u64::from(e.dec_size)) <= offset);
        (idx < self.entries.len()).then_some(idx)
    }
}

const MAX_SQL_UDF_DECODE_BYTES: usize = 64 * 1024 * 1024;
const RECOMPRESS_OVERSIZED_MAX_WRITE_BYTES: u64 = 16 * 1024 * 1024;

fn decode_zstd(payload: &[u8], expected_len: Option<usize>) -> io::Result<Vec<u8>> {
    let target = match expected_len {
        Some(len) => Some(len),
        None => match zstd::zstd_safe::get_frame_content_size(payload) {
            Ok(Some(size)) => {
                if size > MAX_SQL_UDF_DECODE_BYTES as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd frame exceeds SQL decode limit",
                    ));
                }
                let cap = payload.len().saturating_mul(64).max(64 * 1024) as u64;
                if size <= cap {
                    usize::try_from(size).ok()
                } else {
                    None
                }
            }
            Ok(None) => None,
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid zstd frame header",
                ));
            }
        },
    };
    if let Some(len) = target {
        let mut out = vec![0_u8; len];
        let written =
            with_decompressor(|decompressor| decompressor.decompress_to_buffer(payload, &mut out))?;
        if written != len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("decoded content length {written} differs from expected {len}"),
            ));
        }
        return Ok(out);
    }
    let decoder = zstd::stream::Decoder::new(payload)?;
    let mut limited = decoder.take((MAX_SQL_UDF_DECODE_BYTES + 1) as u64);
    let mut out = Vec::new();
    limited.read_to_end(&mut out)?;
    if out.len() > MAX_SQL_UDF_DECODE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "zstd stream exceeds SQL decode limit",
        ));
    }
    Ok(out)
}

fn decode_seekable(payload: &[u8], expected_len: Option<usize>) -> io::Result<Vec<u8>> {
    let table = SeekTable::from_slice(payload, expected_len.map(|n| n as u64))?;
    if expected_len.is_none() && table.total_decompressed > MAX_SQL_UDF_DECODE_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "seekable content exceeds SQL decode limit",
        ));
    }
    let total = usize::try_from(table.total_decompressed).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "seekable content length overflow",
        )
    })?;
    let mut out = vec![0_u8; total];
    with_decompressor(|decompressor| {
        for entry in &table.entries {
            let comp_start = usize::try_from(entry.comp_offset).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "compressed offset overflow")
            })?;
            let comp_end = comp_start
                .checked_add(entry.comp_size as usize)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "compressed range overflow")
                })?;
            let dec_start = usize::try_from(entry.dec_offset).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "decompressed offset overflow")
            })?;
            let dec_end = dec_start
                .checked_add(entry.dec_size as usize)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "decompressed range overflow")
                })?;
            let written = decompressor.decompress_to_buffer(
                &payload[comp_start..comp_end],
                &mut out[dec_start..dec_end],
            )?;
            if written != entry.dec_size as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "seekable frame decoded {written} bytes, expected {}",
                        entry.dec_size
                    ),
                ));
            }
        }
        Ok(())
    })?;
    Ok(out)
}

fn decode_zstd_dict_v1(payload: &[u8], expected_len: Option<usize>) -> io::Result<Vec<u8>> {
    let target = match expected_len {
        Some(len) => Some(len),
        None => match zstd::zstd_safe::get_frame_content_size(payload) {
            Ok(Some(size)) => {
                if size > MAX_SQL_UDF_DECODE_BYTES as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd dict frame exceeds SQL decode limit",
                    ));
                }
                let cap = payload.len().saturating_mul(64).max(64 * 1024) as u64;
                if size <= cap {
                    usize::try_from(size).ok()
                } else {
                    None
                }
            }
            Ok(None) => None,
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid zstd dict frame header",
                ));
            }
        },
    };
    if let Some(len) = target {
        let mut out = vec![0_u8; len];
        let written = with_dict_decompressor(|decompressor| {
            decompressor.decompress_to_buffer(payload, &mut out)
        })?;
        if written != len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("decoded dict content length {written} differs from expected {len}"),
            ));
        }
        return Ok(out);
    }
    let decoder = zstd::stream::Decoder::with_prepared_dictionary(payload, decoder_dict_v1())?;
    let mut limited = decoder.take((MAX_SQL_UDF_DECODE_BYTES + 1) as u64);
    let mut out = Vec::new();
    limited.read_to_end(&mut out)?;
    if out.len() > MAX_SQL_UDF_DECODE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "zstd dict stream exceeds SQL decode limit",
        ));
    }
    Ok(out)
}

pub(crate) fn decode_zstd_into(compressed: &[u8], out: &mut [u8]) -> io::Result<usize> {
    with_decompressor(|decompressor| decompressor.decompress_to_buffer(compressed, out))
}

fn decode_payload(
    payload: &[u8],
    encoding: i64,
    expected_len: Option<usize>,
) -> io::Result<Vec<u8>> {
    match encoding {
        ENCODING_RAW => Ok(payload.to_vec()),
        ENCODING_ZSTD => decode_zstd(payload, expected_len),
        ENCODING_ZSTD_SEEKABLE => decode_seekable(payload, expected_len),
        ENCODING_ZSTD_DICT_V1 => decode_zstd_dict_v1(payload, expected_len),
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported content encoding {other}"),
        )),
    }
}

/// Decode a `contents` row's stored payload according to its `encoding` and `logical_bytes`.
pub fn decode(
    payload: Vec<u8>,
    encoding: i64,
    logical_bytes: Option<i64>,
) -> Result<Vec<u8>, StoreError> {
    match encoding {
        ENCODING_RAW => {
            if logical_bytes.is_some() {
                return Err(StoreError::InvalidTransition(
                    "raw content row must not carry logical_bytes".into(),
                ));
            }
            Ok(payload)
        }
        ENCODING_ZSTD | ENCODING_ZSTD_SEEKABLE | ENCODING_ZSTD_DICT_V1 => {
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "compressed content row missing valid logical_bytes".into(),
                    )
                })?;
            Ok(decode_payload(&payload, encoding, Some(expected))?)
        }
        other => Err(StoreError::InvalidTransition(format!(
            "unsupported content encoding {other}"
        ))),
    }
}

/// Decode an inline encoded JSON column (`BLOB` or `TEXT`) supporting solid packs (`0..=4`).
pub fn decode_inline_text_with_conn(
    connection: &rusqlite::Connection,
    value: ValueRef<'_>,
    encoding: i64,
) -> Result<String, StoreError> {
    if encoding == ENCODING_PACKED {
        let ValueRef::Blob(bytes) = value else {
            return Err(StoreError::InvalidTransition(format!(
                "unexpected packed inline payload storage class {:?}",
                value.data_type()
            )));
        };
        let decoded = packs::decode_packed_with_conn(connection, bytes, None)?;
        return String::from_utf8(decoded).map_err(|err| {
            StoreError::InvalidTransition(format!(
                "packed inline payload is not valid UTF-8: {err}"
            ))
        });
    }
    decode_inline_text(value, encoding)
}

/// Decode an inline encoded JSON column (`BLOB` or `TEXT`) using `encoding` (`0..=3`).
pub fn decode_inline_text(value: ValueRef<'_>, encoding: i64) -> Result<String, StoreError> {
    let bytes = match value {
        ValueRef::Blob(bytes) | ValueRef::Text(bytes) => bytes,
        other => {
            return Err(StoreError::InvalidTransition(format!(
                "unexpected inline payload storage class {:?}",
                other.data_type()
            )));
        }
    };
    let decoded = match encoding {
        ENCODING_RAW => bytes.to_vec(),
        ENCODING_ZSTD | ENCODING_ZSTD_SEEKABLE | ENCODING_ZSTD_DICT_V1 => {
            decode_payload(bytes, encoding, None)?
        }
        other => {
            return Err(StoreError::InvalidTransition(format!(
                "unsupported inline content encoding {other}"
            )));
        }
    };
    String::from_utf8(decoded).map_err(|err| {
        StoreError::InvalidTransition(format!("inline payload is not valid UTF-8: {err}"))
    })
}

/// Register SQLite scalar UDFs `maka_content_bytes(payload, encoding)` and
/// `maka_content_text(payload, encoding)` on `connection`.
///
/// Safe to call multiple times on the same connection.
fn decode_loose_via_ctx(
    ctx: &rusqlite::functions::Context<'_>,
    ptr_bytes: &[u8],
) -> io::Result<Vec<u8>> {
    let raw: [u8; 8] = ptr_bytes.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid loose content pointer length {}", ptr_bytes.len()),
        )
    })?;
    let loose_id = i64::from_le_bytes(raw);
    // SAFETY: Each SQLite connection is owned by a single-threaded actor and never sent
    // across threads; ConnectionRef borrows the handle synchronously for a read-only SELECT
    // on loose_contents in the caller's exact transaction/WAL snapshot.
    let conn = unsafe { ctx.get_connection() }.map_err(io::Error::other)?;
    let mut stmt = conn
        .prepare("SELECT payload, inner_encoding FROM loose_contents WHERE id = ?1")
        .map_err(io::Error::other)?;
    let (payload, inner_encoding): (Vec<u8>, i64) = stmt
        .query_row([loose_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("loose content {loose_id} missing"),
            )
        })?;
    match inner_encoding {
        ENCODING_RAW => Ok(payload),
        ENCODING_ZSTD | ENCODING_ZSTD_SEEKABLE | ENCODING_ZSTD_DICT_V1 => {
            decode_payload(&payload, inner_encoding, None)
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported loose inner encoding {other}"),
        )),
    }
}

fn decode_packed_via_ctx(
    ctx: &rusqlite::functions::Context<'_>,
    ptr_bytes: &[u8],
) -> io::Result<Vec<u8>> {
    if let Some(hit) = packs::decode_packed_from_cache(ptr_bytes)? {
        return Ok(hit);
    }
    // SAFETY: Single-threaded SQLite actor connection; synchronous read-only SELECT in the
    // caller's exact WAL snapshot without retaining statements past return.
    let conn = unsafe { ctx.get_connection() }.map_err(io::Error::other)?;
    packs::decode_packed_from_ctx_conn(&conn, ptr_bytes)
}

pub fn register_sql_functions(connection: &rusqlite::Connection) -> Result<(), StoreError> {
    if !connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_function_list WHERE name='maka_root_instance_id')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        crate::connection::register_instance_id(connection, crate::connection::new_instance_id())?;
    }
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;

    connection.create_scalar_function("maka_content_bytes", 2, flags, move |ctx| {
        let encoding = ctx.get::<Option<i64>>(1)?;
        match ctx.get_raw(0) {
            ValueRef::Null => Ok(Value::Null),
            ValueRef::Blob(bytes) => match encoding {
                Some(ENCODING_RAW) => Ok(Value::Blob(bytes.to_vec())),
                Some(enc @ (ENCODING_ZSTD | ENCODING_ZSTD_SEEKABLE | ENCODING_ZSTD_DICT_V1)) => {
                    let decoded = decode_payload(bytes, enc, None)
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    Ok(Value::Blob(decoded))
                }
                Some(ENCODING_PACKED) => {
                    let decoded = decode_packed_via_ctx(ctx, bytes)
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    Ok(Value::Blob(decoded))
                }
                Some(ENCODING_LOOSE) => {
                    let decoded = decode_loose_via_ctx(ctx, bytes)
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    Ok(Value::Blob(decoded))
                }
                other => Err(rusqlite::Error::UserFunctionError(
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unsupported content encoding {other:?}"),
                    )
                    .into(),
                )),
            },
            ValueRef::Text(bytes) => match encoding {
                Some(ENCODING_RAW) => Ok(Value::Blob(bytes.to_vec())),
                other => Err(rusqlite::Error::UserFunctionError(
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("text payload with non-raw content encoding {other:?}"),
                    )
                    .into(),
                )),
            },
            other => Err(rusqlite::Error::UserFunctionError(
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected payload storage class {:?}", other.data_type()),
                )
                .into(),
            )),
        }
    })?;

    connection.create_scalar_function("maka_content_text", 2, flags, move |ctx| {
        let encoding = ctx.get::<Option<i64>>(1)?;
        match ctx.get_raw(0) {
            ValueRef::Null => Ok(Value::Null),
            ValueRef::Blob(bytes) => match encoding {
                Some(ENCODING_RAW) => {
                    let text = std::str::from_utf8(bytes).map_err(|err| {
                        rusqlite::Error::UserFunctionError(
                            io::Error::new(io::ErrorKind::InvalidData, err).into(),
                        )
                    })?;
                    Ok(Value::Text(text.to_owned()))
                }
                Some(enc @ (ENCODING_ZSTD | ENCODING_ZSTD_SEEKABLE | ENCODING_ZSTD_DICT_V1)) => {
                    let decoded = decode_payload(bytes, enc, None)
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    let text = String::from_utf8(decoded).map_err(|err| {
                        rusqlite::Error::UserFunctionError(
                            io::Error::new(io::ErrorKind::InvalidData, err).into(),
                        )
                    })?;
                    Ok(Value::Text(text))
                }
                Some(ENCODING_PACKED) => {
                    let decoded = decode_packed_via_ctx(ctx, bytes)
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    let text = String::from_utf8(decoded).map_err(|err| {
                        rusqlite::Error::UserFunctionError(
                            io::Error::new(io::ErrorKind::InvalidData, err).into(),
                        )
                    })?;
                    Ok(Value::Text(text))
                }
                Some(ENCODING_LOOSE) => {
                    let decoded = decode_loose_via_ctx(ctx, bytes)
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    let text = String::from_utf8(decoded).map_err(|err| {
                        rusqlite::Error::UserFunctionError(
                            io::Error::new(io::ErrorKind::InvalidData, err).into(),
                        )
                    })?;
                    Ok(Value::Text(text))
                }
                other => Err(rusqlite::Error::UserFunctionError(
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unsupported content encoding {other:?}"),
                    )
                    .into(),
                )),
            },
            ValueRef::Text(bytes) => match encoding {
                Some(ENCODING_RAW) => {
                    let text = std::str::from_utf8(bytes).map_err(|err| {
                        rusqlite::Error::UserFunctionError(
                            io::Error::new(io::ErrorKind::InvalidData, err).into(),
                        )
                    })?;
                    Ok(Value::Text(text.to_owned()))
                }
                other => Err(rusqlite::Error::UserFunctionError(
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("text payload with non-raw content encoding {other:?}"),
                    )
                    .into(),
                )),
            },
            other => Err(rusqlite::Error::UserFunctionError(
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected payload storage class {:?}", other.data_type()),
                )
                .into(),
            )),
        }
    })?;

    Ok(())
}

/// Returns whether migration 63 (`contents.encoding`) is present on `connection`.
///
/// Used by read-only inspection paths and historical upgrade checks that may open
/// pre-v63 databases without running forward migrations.
pub fn has_encoding_column(connection: &rusqlite::Connection) -> Result<bool, StoreError> {
    Ok(connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contents') WHERE name = 'encoding')",
        )?
        .query_row([], |row| row.get(0))?)
}

pub(crate) fn is_loose_eligible(
    payload_len: usize,
    encoding: i64,
    logical_bytes: Option<i64>,
) -> bool {
    if !matches!(
        encoding,
        ENCODING_RAW | ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1
    ) {
        return false;
    }
    if payload_len <= LOOSE_INLINE_MAX_BYTES {
        return false;
    }
    if encoding == ENCODING_RAW && payload_len >= COMPRESS_THRESHOLD_BYTES {
        return false;
    }
    let logical = logical_bytes
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(payload_len);
    logical <= packs::PACK_MAX_ROW_LOGICAL_BYTES
}

pub(crate) fn insert_encoded(
    connection: &rusqlite::Connection,
    digest: &str,
    payload: &[u8],
    encoding: i64,
    logical_bytes: Option<i64>,
) -> Result<i64, StoreError> {
    if is_loose_eligible(payload.len(), encoding, logical_bytes) {
        match connection.prepare_cached(
            "INSERT INTO loose_contents(payload, inner_encoding) VALUES (?1, ?2) RETURNING id",
        ) {
            Ok(mut loose_stmt) => {
                let logical = match logical_bytes {
                    Some(n) => n,
                    None => i64::try_from(payload.len()).map_err(|_| {
                        StoreError::InvalidTransition("content byte length overflow".into())
                    })?,
                };
                let loose_id: i64 =
                    loose_stmt.query_row(params![payload, encoding], |row| row.get(0))?;
                let ptr = loose_id.to_le_bytes();
                let inserted: Option<i64> = connection
                    .prepare_cached(
                        "INSERT INTO contents(content_sha256, payload, encoding, logical_bytes, loose_id)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(content_sha256) DO NOTHING
                         RETURNING id",
                    )?
                    .query_row(
                        params![digest, ptr.as_slice(), ENCODING_LOOSE, logical, loose_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(id) = inserted {
                    return Ok(id);
                }
                connection
                    .prepare_cached("DELETE FROM loose_contents WHERE id = ?1")?
                    .execute([loose_id])?;
                return Ok(connection
                    .prepare_cached(READ_ID)?
                    .query_row([digest], |row| row.get(0))?);
            }
            // Pre-v94 historical migrations (e.g. v82/v85) invoke content::put before v94 runs.
            Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                if msg.contains("loose_contents") => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(connection
        .prepare_cached(INSERT)?
        .query_row(params![digest, payload, encoding, logical_bytes], |row| {
            row.get(0)
        })?)
}

/// Trusted native SQL content insertion; the domain owns the durable reference.
pub fn put(
    connection: &rusqlite::Connection,
    digest: &str,
    bytes: &[u8],
) -> Result<i64, StoreError> {
    if let Some(id) = connection
        .prepare_cached(READ_ID)?
        .query_row([digest], |row| row.get(0))
        .optional()?
    {
        return Ok(id);
    }
    let EncodedContent {
        payload: stored,
        encoding,
        logical_bytes,
    } = encode(bytes)?;
    insert_encoded(connection, digest, stored.as_ref(), encoding, logical_bytes)
}

/// Insert bytes already encoded off-thread by `encode`, avoiding redundant writer-thread compression.
pub fn put_encoded(
    connection: &rusqlite::Connection,
    digest: &str,
    payload: &[u8],
    encoding: i64,
    logical_bytes: Option<i64>,
) -> Result<i64, StoreError> {
    if let Some(id) = connection
        .prepare_cached(READ_ID)?
        .query_row([digest], |row| row.get(0))
        .optional()?
    {
        return Ok(id);
    }
    insert_encoded(connection, digest, payload, encoding, logical_bytes)
}

/// Read immutable bytes by digest in the caller's already authorized Root view.
fn decode_joined_loose(
    loose_payload: Option<Vec<u8>>,
    inner_encoding: Option<i64>,
    logical_bytes: Option<i64>,
) -> Result<Arc<[u8]>, StoreError> {
    let bytes = loose_payload.ok_or_else(|| {
        StoreError::InvalidTransition("loose content row payload is missing".into())
    })?;
    let inner_enc = inner_encoding.ok_or_else(|| {
        StoreError::InvalidTransition("loose content row encoding is missing".into())
    })?;
    let expected = logical_bytes
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| {
            StoreError::InvalidTransition("loose content row missing valid logical_bytes".into())
        })?;
    match inner_enc {
        ENCODING_RAW => {
            if bytes.len() != expected {
                return Err(StoreError::InvalidTransition(format!(
                    "loose raw content length {} differs from logical_bytes {expected}",
                    bytes.len()
                )));
            }
            Ok(Arc::from(bytes))
        }
        ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1 => {
            decode_single_frame_cached(&bytes, inner_enc, Some(expected))
        }
        ENCODING_ZSTD_SEEKABLE => Ok(Arc::from(decode(bytes, inner_enc, Some(expected as i64))?)),
        other => Err(StoreError::InvalidTransition(format!(
            "unsupported loose inner content encoding {other}"
        ))),
    }
}

fn is_repack_miss_error(err: &StoreError) -> bool {
    matches!(
        err,
        StoreError::Io(io_err)
            if matches!(
                io_err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            )
    )
}

fn read_joined_snapshot_by_digest(
    connection: &rusqlite::Connection,
    digest: &str,
) -> Result<Option<Vec<u8>>, StoreError> {
    type JoinedReadRow = (
        Vec<u8>,
        i64,
        Option<i64>,
        Option<Vec<u8>>,
        Option<i64>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let row: Option<JoinedReadRow> = match connection.prepare_cached(
        "SELECT c.payload, c.encoding, c.logical_bytes, p.payload, p.logical_bytes,
                l.payload, l.inner_encoding
         FROM contents c
         LEFT JOIN content_packs p ON p.id = c.pack_id
         LEFT JOIN loose_contents l ON l.id = c.loose_id
         WHERE c.content_sha256 = ?",
    ) {
        Ok(mut stmt) => stmt
            .query_row([digest], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })
            .optional()?,
        Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
            if msg.contains("loose_contents") || msg.contains("loose_id") =>
        {
            connection
                .prepare_cached(
                    "SELECT c.payload, c.encoding, c.logical_bytes, p.payload, p.logical_bytes
                     FROM contents c
                     LEFT JOIN content_packs p ON p.id = c.pack_id
                     WHERE c.content_sha256 = ?",
                )?
                .query_row([digest], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        None,
                        None,
                    ))
                })
                .optional()?
        }
        Err(err) => return Err(err.into()),
    };
    row.map(
        |(
            payload,
            encoding,
            logical_bytes,
            pack_payload,
            pack_logical,
            loose_payload,
            loose_enc,
        )| match encoding {
            ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1 => {
                let expected = logical_bytes
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        StoreError::InvalidTransition(
                            "compressed content row missing valid logical_bytes".into(),
                        )
                    })?;
                Ok(decode_single_frame_cached(&payload, encoding, Some(expected))?.to_vec())
            }
            ENCODING_PACKED => {
                let expected = logical_bytes
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        StoreError::InvalidTransition(
                            "packed content row missing valid logical_bytes".into(),
                        )
                    })?;
                if let Some(slice) = packs::try_get_cached_pack_slice(&payload, Some(expected))? {
                    return Ok(slice.as_slice().to_vec());
                }
                Ok(packs::decode_packed_slice_from_pack_payload(
                    &payload,
                    Some(expected),
                    pack_payload.as_deref(),
                    pack_logical,
                )?
                .as_slice()
                .to_vec())
            }
            ENCODING_LOOSE => {
                Ok(decode_joined_loose(loose_payload, loose_enc, logical_bytes)?.to_vec())
            }
            _ => decode(payload, encoding, logical_bytes),
        },
    )
    .transpose()
}

pub fn read(
    connection: &rusqlite::Connection,
    digest: &str,
) -> Result<Option<Vec<u8>>, StoreError> {
    type ReadMetaRow = (Vec<u8>, i64, Option<i64>, Option<Vec<u8>>, Option<i64>);
    let row: Option<ReadMetaRow> = match connection.prepare_cached(
        "SELECT c.payload, c.encoding, c.logical_bytes, l.payload, l.inner_encoding
         FROM contents c
         LEFT JOIN loose_contents l ON l.id = c.loose_id
         WHERE c.content_sha256 = ?",
    ) {
        Ok(mut stmt) => stmt
            .query_row([digest], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .optional()?,
        Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
            if msg.contains("loose_contents") || msg.contains("loose_id") =>
        {
            connection
                .prepare_cached(
                    "SELECT payload, encoding, logical_bytes FROM contents WHERE content_sha256=?",
                )?
                .query_row([digest], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, None, None))
                })
                .optional()?
        }
        Err(err) => return Err(err.into()),
    };
    let Some((payload, encoding, logical_bytes, loose_payload, loose_enc)) = row else {
        return Ok(None);
    };
    match encoding {
        ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1 => {
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "compressed content row missing valid logical_bytes".into(),
                    )
                })?;
            Ok(Some(
                decode_single_frame_cached(&payload, encoding, Some(expected))?.to_vec(),
            ))
        }
        ENCODING_PACKED => {
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "packed content row missing valid logical_bytes".into(),
                    )
                })?;
            if let Some(slice) = packs::try_get_cached_pack_slice(&payload, Some(expected))? {
                return Ok(Some(slice.as_slice().to_vec()));
            }
            match packs::load_pack_slice_with_conn(connection, &payload, Some(expected)) {
                Ok(slice) => Ok(Some(slice.as_slice().to_vec())),
                Err(err) if connection.is_autocommit() && is_repack_miss_error(&err) => {
                    // Concurrent repack + orphan sweep relocated this row between autocommit
                    // lookups; re-read atomically in a single SQL snapshot.
                    read_joined_snapshot_by_digest(connection, digest)
                }
                Err(err) => Err(err),
            }
        }
        ENCODING_LOOSE => Ok(Some(
            decode_joined_loose(loose_payload, loose_enc, logical_bytes)?.to_vec(),
        )),
        _ => Ok(Some(decode(payload, encoding, logical_bytes)?)),
    }
}

/// Random-access streaming reader over an `ENCODING_ZSTD_SEEKABLE` SQLite Blob.
///
/// Reads only the seek-table footer on open and decompresses at most one `<= 64 KiB`
/// frame at a time into a reused working buffer.
pub struct SeekableZstdReader<'c> {
    blob: rusqlite::blob::Blob<'c>,
    table: SeekTable,
    embedded: bool,
    pos: u64,
    cached_frame: Option<usize>,
    comp_buf: Vec<u8>,
    frame_buf: Vec<u8>,
}

impl<'c> SeekableZstdReader<'c> {
    fn open(
        blob: rusqlite::blob::Blob<'c>,
        logical_bytes: Option<i64>,
    ) -> Result<Self, StoreError> {
        let expected = logical_bytes
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| {
                StoreError::InvalidTransition(
                    "seekable compressed content row missing valid logical_bytes".into(),
                )
            })?;
        let table = SeekTable::from_blob(&blob, Some(expected))?;
        Ok(Self {
            blob,
            table,
            embedded: false,
            pos: 0,
            cached_frame: None,
            comp_buf: Vec::new(),
            frame_buf: Vec::new(),
        })
    }

    pub fn open_range(
        blob: rusqlite::blob::Blob<'c>,
        base: usize,
        len: usize,
        logical: u64,
    ) -> Result<Self, StoreError> {
        if base.checked_add(len).is_none_or(|end| end > blob.len()) || logical > i32::MAX as u64 {
            return Err(StoreError::InvalidTransition(
                "invalid seekable content range".into(),
            ));
        }
        let count = (logical as usize).div_ceil(SEEKABLE_FRAME_BYTES);
        let mut table = SeekTable::from_range(&blob, base, len, Some(logical), Some(count))?;
        for entry in &mut table.entries {
            if entry.comp_size as usize > SEEKABLE_FRAME_BYTES * 2
                || entry.dec_size as usize > SEEKABLE_FRAME_BYTES
            {
                return Err(StoreError::InvalidTransition(
                    "invalid embedded seekable frame".into(),
                ));
            }
            entry.comp_offset += base as u64;
        }
        Ok(Self {
            blob,
            table,
            embedded: true,
            pos: 0,
            cached_frame: None,
            comp_buf: Vec::new(),
            frame_buf: Vec::new(),
        })
    }

    fn load_frame(&mut self, idx: usize) -> io::Result<()> {
        if self.cached_frame == Some(idx) {
            return Ok(());
        }
        // Invalidate cache before mutating working buffers so any mid-read or
        // decompression error never leaves cached_frame pointing to truncated/corrupt bytes.
        self.cached_frame = None;
        let entry = self.table.entries[idx];
        let comp_offset = usize::try_from(entry.comp_offset).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "compressed frame offset overflow",
            )
        })?;
        self.comp_buf.resize(entry.comp_size as usize, 0);
        self.blob
            .read_at_exact(&mut self.comp_buf, comp_offset)
            .map_err(io::Error::other)?;
        self.frame_buf.resize(entry.dec_size as usize, 0);
        let written = if self.embedded {
            if self.comp_buf.get(4).is_none_or(|flags| flags & 4 == 0)
                || zstd::zstd_safe::find_frame_compressed_size(&self.comp_buf)
                    != Ok(self.comp_buf.len())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid archive seekable frame",
                ));
            }
            let mut decoder = zstd::stream::read::Decoder::with_buffer(self.comp_buf.as_slice())?;
            decoder.window_log_max(16)?;
            decoder.read_exact(&mut self.frame_buf)?;
            if decoder.read(&mut [0])? != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "oversized archive seekable frame",
                ));
            }
            self.frame_buf.len()
        } else {
            with_decompressor(|decompressor| {
                decompressor.decompress_to_buffer(&self.comp_buf, &mut self.frame_buf)
            })?
        };
        if written != entry.dec_size as usize {
            self.cached_frame = None;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "seekable frame decoded {written} bytes, expected {}",
                    entry.dec_size
                ),
            ));
        }
        #[cfg(test)]
        SEEKABLE_STATS.with(|cell| {
            let mut s = cell.get();
            s.decompressed_bytes = s.decompressed_bytes.saturating_add(written as u64);
            s.frames_decompressed = s.frames_decompressed.saturating_add(1);
            s.peak_frame_buf = s.peak_frame_buf.max(self.frame_buf.len());
            cell.set(s);
        });
        self.cached_frame = Some(idx);
        Ok(())
    }
}

impl Read for SeekableZstdReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.table.total_decompressed {
            return Ok(0);
        }
        let Some(idx) = self.table.frame_index_for_offset(self.pos) else {
            return Ok(0);
        };
        self.load_frame(idx)?;
        let entry = self.table.entries[idx];
        let within = (self.pos - entry.dec_offset) as usize;
        let available = self.frame_buf.len() - within;
        let take = available.min(buf.len());
        buf[..take].copy_from_slice(&self.frame_buf[within..within + take]);
        self.pos += take as u64;
        Ok(take)
    }
}

impl Seek for SeekableZstdReader<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(offset) => offset,
            SeekFrom::End(delta) => self
                .table
                .total_decompressed
                .checked_add_signed(delta)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid seek to a negative or overflowing position",
                    )
                })?,
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid seek to a negative or overflowing position",
                )
            })?,
        };
        self.pos = next;
        Ok(self.pos)
    }
}

/// Read/seek handle over a `contents` row:
/// - `Raw`: zero-copy SQLite incremental Blob I/O (`encoding = 0`).
/// - `Decoded`: in-memory single-frame decoded bytes (`encoding = 1`, `<= 64 KiB`).
/// - `Packed`: zero-copy slice into an immutable decompressed content pack in `PackCache`
///   (`encoding = 4`).
/// - `Seekable`: SQLite incremental Blob I/O + on-demand `<= 64 KiB` frame decompression
///   (`encoding = 2`, `> 64 KiB`).
pub enum ContentReader<'c> {
    Raw(rusqlite::blob::Blob<'c>),
    Decoded(Cursor<Arc<[u8]>>),
    Packed(Cursor<packs::PackedSlice>),
    Seekable(SeekableZstdReader<'c>),
}

impl ContentReader<'_> {
    #[must_use]
    pub fn len(&self) -> u64 {
        match self {
            Self::Raw(blob) => u64::try_from(blob.len()).unwrap_or(0),
            Self::Decoded(cursor) => cursor.get_ref().len() as u64,
            Self::Packed(cursor) => cursor.get_ref().len() as u64,
            Self::Seekable(reader) => reader.table.total_decompressed,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn close(self) -> Result<(), rusqlite::Error> {
        match self {
            Self::Raw(blob) => blob.close(),
            Self::Decoded(_) | Self::Packed(_) => Ok(()),
            Self::Seekable(reader) => reader.blob.close(),
        }
    }
}

impl Read for ContentReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Raw(blob) => blob.read(buf),
            Self::Decoded(cursor) => cursor.read(buf),
            Self::Packed(cursor) => cursor.read(buf),
            Self::Seekable(reader) => reader.read(buf),
        }
    }
}

impl Seek for ContentReader<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Raw(blob) => blob.seek(pos),
            Self::Decoded(cursor) => cursor.seek(pos),
            Self::Packed(cursor) => cursor.seek(pos),
            Self::Seekable(reader) => reader.seek(pos),
        }
    }
}

/// Open a `contents` row by rowid for streaming/random-access reading.
///
/// For both raw (`encoding = 0`) and seekable zstd (`encoding = 2`) rows, this opens a
/// SQLite incremental Blob handle directly without reading the full `payload` into RAM.
fn open_joined_snapshot_by_id<'c>(
    connection: &'c rusqlite::Connection,
    id: i64,
    expected_sha256: &str,
) -> Result<ContentReader<'c>, StoreError> {
    type JoinedOpenRow = (
        i64,
        Option<Vec<u8>>,
        Option<i64>,
        Option<Vec<u8>>,
        Option<i64>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let (encoding, payload, logical_bytes, pack_payload, pack_logical, loose_payload, loose_enc): JoinedOpenRow =
        match connection.prepare_cached(
            "SELECT c.encoding,
                    CASE WHEN c.encoding IN (1, 3, 4) THEN c.payload ELSE NULL END,
                    c.logical_bytes,
                    CASE WHEN c.encoding = 4 THEN p.payload ELSE NULL END,
                    CASE WHEN c.encoding = 4 THEN p.logical_bytes ELSE NULL END,
                    CASE WHEN c.encoding = 5 THEN l.payload ELSE NULL END,
                    CASE WHEN c.encoding = 5 THEN l.inner_encoding ELSE NULL END
             FROM contents c
             LEFT JOIN content_packs p ON p.id = c.pack_id
             LEFT JOIN loose_contents l ON l.id = c.loose_id
             WHERE c.id = ?1 AND c.content_sha256 = ?2",
        ) {
            Ok(mut stmt) => stmt.query_row(params![id, expected_sha256], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?,
            Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                if msg.contains("loose_contents") || msg.contains("loose_id") =>
            {
                connection
                    .prepare_cached(
                        "SELECT c.encoding,
                                CASE WHEN c.encoding IN (1, 3, 4) THEN c.payload ELSE NULL END,
                                c.logical_bytes,
                                CASE WHEN c.encoding = 4 THEN p.payload ELSE NULL END,
                                CASE WHEN c.encoding = 4 THEN p.logical_bytes ELSE NULL END
                         FROM contents c
                         LEFT JOIN content_packs p ON p.id = c.pack_id
                         WHERE c.id = ?1 AND c.content_sha256 = ?2",
                    )?
                    .query_row(params![id, expected_sha256], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            None,
                            None,
                        ))
                    })?
            }
            Err(err) => return Err(err.into()),
        };
    match encoding {
        ENCODING_RAW => {
            if logical_bytes.is_some() {
                return Err(StoreError::InvalidTransition(
                    "raw content row must not carry logical_bytes".into(),
                ));
            }
            let blob = connection.blob_open("main", "contents", "payload", id, true)?;
            Ok(ContentReader::Raw(blob))
        }
        ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1 => {
            let bytes = payload.ok_or_else(|| {
                StoreError::InvalidTransition("compressed content row payload is missing".into())
            })?;
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "compressed content row missing valid logical_bytes".into(),
                    )
                })?;
            let decoded = decode_single_frame_cached(&bytes, encoding, Some(expected))?;
            Ok(ContentReader::Decoded(Cursor::new(decoded)))
        }
        ENCODING_PACKED => {
            let bytes = payload.ok_or_else(|| {
                StoreError::InvalidTransition("packed content row payload is missing".into())
            })?;
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "packed content row missing valid logical_bytes".into(),
                    )
                })?;
            if let Some(slice) = packs::try_get_cached_pack_slice(&bytes, Some(expected))? {
                return Ok(ContentReader::Packed(Cursor::new(slice)));
            }
            let slice = packs::decode_packed_slice_from_pack_payload(
                &bytes,
                Some(expected),
                pack_payload.as_deref(),
                pack_logical,
            )?;
            Ok(ContentReader::Packed(Cursor::new(slice)))
        }
        ENCODING_LOOSE => {
            let decoded = decode_joined_loose(loose_payload, loose_enc, logical_bytes)?;
            Ok(ContentReader::Decoded(Cursor::new(decoded)))
        }
        ENCODING_ZSTD_SEEKABLE => {
            let blob = connection.blob_open("main", "contents", "payload", id, true)?;
            Ok(ContentReader::Seekable(SeekableZstdReader::open(
                blob,
                logical_bytes,
            )?))
        }
        other => Err(StoreError::InvalidTransition(format!(
            "unsupported content encoding {other}"
        ))),
    }
}

pub fn open_by_id<'c>(
    connection: &'c rusqlite::Connection,
    id: i64,
) -> Result<ContentReader<'c>, StoreError> {
    type OpenMetaRow = (
        i64,
        Option<Vec<u8>>,
        Option<i64>,
        Option<String>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let (encoding, payload, logical_bytes, content_sha256, loose_payload, loose_enc): OpenMetaRow =
        match connection.prepare_cached(
            "SELECT c.encoding,
                    CASE WHEN c.encoding IN (1, 3, 4) THEN c.payload ELSE NULL END,
                    c.logical_bytes,
                    CASE WHEN c.encoding = 4 THEN c.content_sha256 ELSE NULL END,
                    CASE WHEN c.encoding = 5 THEN l.payload ELSE NULL END,
                    CASE WHEN c.encoding = 5 THEN l.inner_encoding ELSE NULL END
             FROM contents c
             LEFT JOIN loose_contents l ON l.id = c.loose_id
             WHERE c.id = ?1",
        ) {
            Ok(mut stmt) => stmt.query_row([id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?,
            Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                if msg.contains("loose_contents") || msg.contains("loose_id") =>
            {
                connection
                    .prepare_cached(
                        "SELECT encoding,
                                CASE WHEN encoding IN (1, 3, 4) THEN payload ELSE NULL END,
                                logical_bytes,
                                CASE WHEN encoding = 4 THEN content_sha256 ELSE NULL END
                         FROM contents
                         WHERE id = ?1",
                    )?
                    .query_row([id], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            None,
                            None,
                        ))
                    })?
            }
            Err(err) => return Err(err.into()),
        };
    match encoding {
        ENCODING_RAW => {
            if logical_bytes.is_some() {
                return Err(StoreError::InvalidTransition(
                    "raw content row must not carry logical_bytes".into(),
                ));
            }
            let blob = connection.blob_open("main", "contents", "payload", id, true)?;
            Ok(ContentReader::Raw(blob))
        }
        ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1 => {
            let bytes = payload.ok_or_else(|| {
                StoreError::InvalidTransition("compressed content row payload is missing".into())
            })?;
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "compressed content row missing valid logical_bytes".into(),
                    )
                })?;
            let decoded = decode_single_frame_cached(&bytes, encoding, Some(expected))?;
            Ok(ContentReader::Decoded(Cursor::new(decoded)))
        }
        ENCODING_PACKED => {
            let bytes = payload.ok_or_else(|| {
                StoreError::InvalidTransition("packed content row payload is missing".into())
            })?;
            let expected = logical_bytes
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    StoreError::InvalidTransition(
                        "packed content row missing valid logical_bytes".into(),
                    )
                })?;
            if let Some(slice) = packs::try_get_cached_pack_slice(&bytes, Some(expected))? {
                return Ok(ContentReader::Packed(Cursor::new(slice)));
            }
            match packs::load_pack_slice_with_conn(connection, &bytes, Some(expected)) {
                Ok(slice) => Ok(ContentReader::Packed(Cursor::new(slice))),
                Err(err) if connection.is_autocommit() && is_repack_miss_error(&err) => {
                    let digest = content_sha256.ok_or_else(|| {
                        StoreError::InvalidTransition(
                            "packed content row missing content_sha256".into(),
                        )
                    })?;
                    // Concurrent repack + orphan sweep relocated this row; re-read atomically
                    // while asserting content_sha256 matches to prevent rowid-reuse ABA.
                    open_joined_snapshot_by_id(connection, id, &digest)
                }
                Err(err) => Err(err),
            }
        }
        ENCODING_LOOSE => {
            let decoded = decode_joined_loose(loose_payload, loose_enc, logical_bytes)?;
            Ok(ContentReader::Decoded(Cursor::new(decoded)))
        }
        ENCODING_ZSTD_SEEKABLE => {
            let blob = connection.blob_open("main", "contents", "payload", id, true)?;
            Ok(ContentReader::Seekable(SeekableZstdReader::open(
                blob,
                logical_bytes,
            )?))
        }
        other => Err(StoreError::InvalidTransition(format!(
            "unsupported content encoding {other}"
        ))),
    }
}

/// Read an exact byte range `[offset, offset + min(len, remaining))` from a `contents` row
/// using bounded incremental I/O (`O(64 KiB)` working memory for seekable compressed blobs).
pub fn read_range_by_id(
    connection: &rusqlite::Connection,
    id: i64,
    offset: u64,
    len: u64,
) -> Result<Vec<u8>, StoreError> {
    let mut reader = open_by_id(connection, id)?;
    let total = reader.len();
    let result = if offset > total {
        Err(StoreError::InvalidTransition(
            "content range offset exceeds immutable payload length".into(),
        ))
    } else {
        let want = (total - offset).min(len);
        let cap = usize::try_from(want).map_err(|_| {
            StoreError::InvalidTransition("content range length exceeds addressable memory".into())
        })?;
        (|| -> Result<Vec<u8>, StoreError> {
            reader.seek(SeekFrom::Start(offset))?;
            let mut out = Vec::with_capacity(cap);
            reader.by_ref().take(want).read_to_end(&mut out)?;
            if out.len() != cap {
                return Err(StoreError::InvalidTransition(
                    "content range ended before expected immutable length".into(),
                ));
            }
            Ok(out)
        })()
    };
    let close = reader.close();
    let bytes = result?;
    close?;
    Ok(bytes)
}

/// Outcome of one bounded background recompression step over legacy raw `contents`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecompressBatchReport {
    pub scanned: usize,
    pub recompressed: usize,
    pub raw_bytes_saved: u64,
    pub done: bool,
}

pub(crate) enum RecompressCandidates {
    Batch {
        rows: Vec<(i64, String, Vec<u8>)>,
        next_cursor: i64,
        target_max_id: i64,
    },
    Oversized {
        id: i64,
        content_sha256: String,
        raw_len: usize,
        next_cursor: i64,
        target_max_id: i64,
    },
}

pub(crate) struct RecompressedRow {
    pub id: i64,
    pub content_sha256: String,
    pub payload: Vec<u8>,
    pub encoding: i64,
    pub logical_bytes: i64,
    pub bytes_saved: u64,
}

pub(crate) enum PreparedRecompressBatch {
    Batch {
        scanned: usize,
        updates: Vec<RecompressedRow>,
        next_cursor: i64,
        target_max_id: i64,
    },
    Oversized {
        id: i64,
        content_sha256: String,
        raw_len: usize,
        staged: Option<stream::StagedSeekable>,
        next_cursor: i64,
        target_max_id: i64,
    },
    Cancelled,
}

/// Phase 1 (short read): select the next bounded batch of pre-v63 raw `contents` rows
/// using metadata (`octet_length(payload)`) BEFORE loading any payload bytes so rejected
/// or oversized rows never blow writer-actor memory.
pub(crate) fn fetch_recompress_candidates(
    connection: &rusqlite::Connection,
    max_raw_bytes: usize,
) -> Result<Option<RecompressCandidates>, StoreError> {
    let budget = max_raw_bytes.max(1);
    let state: Option<(i64, i64)> = connection
        .prepare_cached(
            "SELECT cursor_id, target_max_id FROM content_recompression_state WHERE singleton = 1",
        )?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((cursor_id, target_max_id)) = state else {
        return Ok(None);
    };
    if cursor_id >= target_max_id {
        return Ok(None);
    }

    let mut meta_stmt = connection.prepare_cached(
        "SELECT id, content_sha256, octet_length(payload)
         FROM contents
         WHERE id > ?1 AND id <= ?2 AND encoding = 0
         ORDER BY id
         LIMIT ?3",
    )?;
    let mut query =
        meta_stmt.query(params![cursor_id, target_max_id, RECOMPRESS_MAX_BATCH_ROWS])?;
    let mut selected: Vec<(i64, String)> = Vec::new();
    let mut raw_total = 0usize;
    let mut fetched = 0i64;
    let mut hit_budget = false;
    let mut last_id = cursor_id;
    while let Some(row) = query.next()? {
        let id: i64 = row.get(0)?;
        let digest: String = row.get(1)?;
        let len_i64: i64 = row.get(2)?;
        let len = usize::try_from(len_i64).map_err(|_| {
            StoreError::InvalidTransition("negative content length during recompression".into())
        })?;
        if selected.is_empty() && len > budget {
            return Ok(Some(RecompressCandidates::Oversized {
                id,
                content_sha256: digest,
                raw_len: len,
                next_cursor: id,
                target_max_id,
            }));
        }
        if !selected.is_empty() && raw_total.saturating_add(len) > budget {
            hit_budget = true;
            break;
        }
        fetched += 1;
        last_id = id;
        raw_total = raw_total.saturating_add(len);
        selected.push((id, digest));
        if raw_total >= budget {
            hit_budget = true;
            break;
        }
    }
    let next_cursor = if !hit_budget && fetched < RECOMPRESS_MAX_BATCH_ROWS {
        target_max_id
    } else {
        last_id
    };

    let mut rows = Vec::with_capacity(selected.len());
    let mut payload_stmt = connection.prepare_cached(
        "SELECT payload FROM contents WHERE id = ?1 AND content_sha256 = ?2 AND encoding = 0",
    )?;
    for (id, digest) in selected {
        if let Some(payload) = payload_stmt
            .query_row(params![id, &digest], |row| row.get::<_, Vec<u8>>(0))
            .optional()?
        {
            rows.push((id, digest, payload));
        }
    }
    Ok(Some(RecompressCandidates::Batch {
        rows,
        next_cursor,
        target_max_id,
    }))
}

/// Phase 2a (pure CPU, no DB lock): compress in-budget candidate rows using the current `encode` policy.
pub(crate) fn compress_candidates(
    rows: Vec<(i64, String, Vec<u8>)>,
    next_cursor: i64,
    target_max_id: i64,
) -> Result<PreparedRecompressBatch, StoreError> {
    let scanned = rows.len();
    let mut updates = Vec::with_capacity(scanned);
    for (id, content_sha256, raw) in rows {
        let raw_len = raw.len();
        let encoded = encode(&raw)?;
        if encoded.encoding != ENCODING_RAW
            && let Some(logical_bytes) = encoded.logical_bytes
            && encoded.payload.len() < raw_len
        {
            let bytes_saved = (raw_len - encoded.payload.len()) as u64;
            updates.push(RecompressedRow {
                id,
                content_sha256,
                payload: encoded.payload.into_owned(),
                encoding: encoded.encoding,
                logical_bytes,
                bytes_saved,
            });
        }
    }
    Ok(PreparedRecompressBatch::Batch {
        scanned,
        updates,
        next_cursor,
        target_max_id,
    })
}

/// Phase 2b (read-only connection, bounded RAM): stream-compress one oversized legacy raw row
/// via SQLite incremental Blob I/O into a seekable zstd staging sink (spilling beyond 2 MiB).
pub(crate) fn compress_oversized_candidate(
    connection: &rusqlite::Connection,
    id: i64,
    content_sha256: String,
    raw_len: usize,
    next_cursor: i64,
    target_max_id: i64,
    stop: Option<&tokio_util::sync::CancellationToken>,
) -> Result<PreparedRecompressBatch, StoreError> {
    // Keep identity check and incremental Blob open inside one DEFERRED read snapshot so
    // concurrent package/content reclamation cannot remove or reuse the rowid in between.
    let read_tx =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Deferred)?;
    let still_raw: Option<i64> = read_tx
        .prepare_cached(
            "SELECT octet_length(payload)
             FROM contents
             WHERE id = ?1 AND content_sha256 = ?2 AND encoding = 0",
        )?
        .query_row(params![id, &content_sha256], |row| row.get(0))
        .optional()?;
    if let Some(current_len) = still_raw
        && usize::try_from(current_len).ok() == Some(raw_len)
    {
        if raw_len <= SEEKABLE_FRAME_BYTES {
            let raw: Option<Vec<u8>> = read_tx
                .prepare_cached(
                    "SELECT payload FROM contents WHERE id = ?1 AND content_sha256 = ?2 AND encoding = 0",
                )?
                .query_row(params![id, &content_sha256], |row| row.get(0))
                .optional()?;
            drop(read_tx);
            let rows = raw
                .map(|bytes| vec![(id, content_sha256, bytes)])
                .unwrap_or_default();
            return compress_candidates(rows, next_cursor, target_max_id);
        }
        let blob = read_tx.blob_open(rusqlite::MAIN_DB, "contents", "payload", id, true)?;
        let staged = stream::stage_seekable_from_blob(
            &blob,
            raw_len,
            RECOMPRESS_OVERSIZED_MAX_WRITE_BYTES,
            stop,
        );
        let close = blob.close();
        drop(read_tx);
        let outcome = staged?;
        close?;
        return match outcome {
            stream::StageOversizedOutcome::Staged(sink) => Ok(PreparedRecompressBatch::Oversized {
                id,
                content_sha256,
                raw_len,
                staged: Some(sink),
                next_cursor,
                target_max_id,
            }),
            stream::StageOversizedOutcome::Skipped => Ok(PreparedRecompressBatch::Oversized {
                id,
                content_sha256,
                raw_len,
                staged: None,
                next_cursor,
                target_max_id,
            }),
            stream::StageOversizedOutcome::Cancelled => Ok(PreparedRecompressBatch::Cancelled),
        };
    }
    Ok(PreparedRecompressBatch::Oversized {
        id,
        content_sha256,
        raw_len,
        staged: None,
        next_cursor,
        target_max_id,
    })
}

fn verify_seekable_blob_digest(
    connection: &rusqlite::Connection,
    id: i64,
    expected_len: usize,
    expected_sha256: &str,
) -> Result<(), StoreError> {
    use sha2::Digest as _;
    let blob = connection.blob_open(rusqlite::MAIN_DB, "contents", "payload", id, true)?;
    let verify_res = (|| -> Result<(), StoreError> {
        let table = SeekTable::from_blob(&blob, Some(expected_len as u64))?;
        let mut hash = sha2::Sha256::new();
        let mut comp_buf = Vec::new();
        let mut dec_buf = vec![0_u8; SEEKABLE_FRAME_BYTES];
        let mut decoded_total = 0usize;
        for entry in &table.entries {
            let comp_off = usize::try_from(entry.comp_offset).map_err(|_| {
                StoreError::InvalidTransition("seekable compressed offset overflow".into())
            })?;
            let comp_len = entry.comp_size as usize;
            let dec_len = entry.dec_size as usize;
            if dec_len > dec_buf.len() {
                dec_buf.resize(dec_len, 0);
            }
            comp_buf.resize(comp_len, 0);
            blob.read_at_exact(&mut comp_buf, comp_off)?;
            let written = with_decompressor(|decompressor| {
                decompressor.decompress_to_buffer(&comp_buf, &mut dec_buf[..dec_len])
            })?;
            if written != dec_len {
                return Err(StoreError::InvalidTransition(
                    "oversized seekable frame decoded length mismatch".into(),
                ));
            }
            hash.update(&dec_buf[..dec_len]);
            decoded_total = decoded_total.checked_add(dec_len).ok_or_else(|| {
                StoreError::InvalidTransition("decoded byte count overflow".into())
            })?;
        }
        if decoded_total != expected_len {
            return Err(StoreError::InvalidTransition(
                "oversized seekable recompression logical length mismatch".into(),
            ));
        }
        let actual = format!("sha256:{}", hex::encode(hash.finalize()));
        if actual != expected_sha256 {
            return Err(StoreError::InvalidTransition(
                "oversized seekable recompression SHA-256 mismatch".into(),
            ));
        }
        Ok(())
    })();
    let close_res = blob.close();
    verify_res?;
    close_res?;
    Ok(())
}

/// Phase 3 (short IMMEDIATE write txn): apply content-preserving encoding upgrades guarded
/// by `WHERE id = ? AND content_sha256 = ? AND encoding = 0` (preventing ABA rowid-reuse
/// corruption) and advance `content_recompression_state.cursor_id`.
pub(crate) fn apply_recompressed_batch(
    connection: &rusqlite::Connection,
    batch: PreparedRecompressBatch,
) -> Result<RecompressBatchReport, StoreError> {
    if matches!(batch, PreparedRecompressBatch::Cancelled) {
        return Ok(RecompressBatchReport {
            done: true,
            ..Default::default()
        });
    }
    let tx =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)?;
    let mut recompressed = 0usize;
    let mut raw_bytes_saved = 0u64;
    let (scanned, next_cursor, target_max_id) = match batch {
        PreparedRecompressBatch::Batch {
            scanned,
            updates,
            next_cursor,
            target_max_id,
        } => {
            let mut update = tx.prepare_cached(
                "UPDATE contents
                 SET payload = ?1, encoding = ?2, logical_bytes = ?3
                 WHERE id = ?4 AND content_sha256 = ?5 AND encoding = 0",
            )?;
            for row in updates {
                let changed = update.execute(params![
                    row.payload,
                    row.encoding,
                    row.logical_bytes,
                    row.id,
                    row.content_sha256,
                ])?;
                if changed == 1 {
                    recompressed += 1;
                    raw_bytes_saved = raw_bytes_saved.saturating_add(row.bytes_saved);
                }
            }
            (scanned, next_cursor, target_max_id)
        }
        PreparedRecompressBatch::Oversized {
            id,
            content_sha256,
            raw_len,
            mut staged,
            next_cursor,
            target_max_id,
        } => {
            if let Some(ref mut sink) = staged {
                let staged_len = i64::try_from(sink.len()).map_err(|_| {
                    StoreError::InvalidTransition("staged seekable blob exceeds i64".into())
                })?;
                let logical_bytes = i64::try_from(raw_len).map_err(|_| {
                    StoreError::InvalidTransition("logical content length exceeds i64".into())
                })?;
                let changed = tx
                    .prepare_cached(
                        "UPDATE contents
                         SET payload = zeroblob(?1), encoding = ?2, logical_bytes = ?3
                         WHERE id = ?4 AND content_sha256 = ?5 AND encoding = 0",
                    )?
                    .execute(params![
                        staged_len,
                        ENCODING_ZSTD_SEEKABLE,
                        logical_bytes,
                        id,
                        &content_sha256,
                    ])?;
                if changed == 1 {
                    let mut blob =
                        tx.blob_open(rusqlite::MAIN_DB, "contents", "payload", id, false)?;
                    let write_res = sink.write_to_blob(&mut blob);
                    let close_res = blob.close();
                    write_res?;
                    close_res?;
                    verify_seekable_blob_digest(&tx, id, raw_len, &content_sha256)?;
                    recompressed = 1;
                    raw_bytes_saved = (raw_len as u64).saturating_sub(sink.len());
                }
            }
            (1, next_cursor, target_max_id)
        }
        PreparedRecompressBatch::Cancelled => unreachable!("handled before opening write tx"),
    };
    tx.prepare_cached(
        "UPDATE content_recompression_state
         SET cursor_id = ?1
         WHERE singleton = 1 AND cursor_id < ?1",
    )?
    .execute([next_cursor])?;
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(RecompressBatchReport {
        scanned,
        recompressed,
        raw_bytes_saved,
        done: next_cursor >= target_max_id,
    })
}

/// Synchronously recompress one bounded batch of legacy raw `contents` rows in place.
///
/// Production Root maintenance calls the split phases so CPU compression executes outside
/// the SQLite writer actor; this wrapper shares the exact same logic for deterministic
/// testing and offline compaction passes.
pub fn recompress_legacy_batch(
    connection: &rusqlite::Connection,
    max_raw_bytes: usize,
) -> Result<RecompressBatchReport, StoreError> {
    let Some(candidates) = fetch_recompress_candidates(connection, max_raw_bytes)? else {
        return Ok(RecompressBatchReport {
            done: true,
            ..Default::default()
        });
    };
    let prepared = match candidates {
        RecompressCandidates::Batch {
            rows,
            next_cursor,
            target_max_id,
        } => compress_candidates(rows, next_cursor, target_max_id)?,
        RecompressCandidates::Oversized {
            id,
            content_sha256,
            raw_len,
            next_cursor,
            target_max_id,
        } => compress_oversized_candidate(
            connection,
            id,
            content_sha256,
            raw_len,
            next_cursor,
            target_max_id,
            None,
        )?,
    };
    apply_recompressed_batch(connection, prepared)
}

mod stream;
pub use stream::{
    PreparedStreamBatch, PreparedStreamContent, prepare_stream, prepare_stream_raw,
    put_prepared_stream, put_stream, write_seekable_if_smaller,
};
