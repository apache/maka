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

use crate::{Error, Fingerprint};
use maka_capabilities::filesystem::{PinnedReader, ReadError, ReadRange};
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, Read};

pub(crate) const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
pub(crate) const ZSTD_WINDOW_LOG_MAX: u32 = 23; // 8 MiB max decoder window
const MAX_ZSTD_DECOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
const ZSTD_RATIO_FLOOR_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB before enforcing expansion ratio
const MAX_ZSTD_EXPANSION_RATIO: u64 = 128;

pub(crate) fn decode<'a, T: Deserialize<'a>>(value: &'a RawValue, line: u64) -> Result<T, Error> {
    serde_json::from_str(value.get()).map_err(|source| Error::Decode { line, source })
}

pub(crate) struct Line<'a> {
    pub number: u64,
    pub json: &'a RawValue,
}
impl Line<'_> {
    pub fn decode<'a, T: Deserialize<'a>>(&'a self) -> Result<T, Error> {
        serde_json::from_str(self.json.get()).map_err(|source| Error::Decode {
            line: self.number,
            source,
        })
    }
}

struct PinnedDigestReader<'a, 'b> {
    reader: &'a mut PinnedReader<'b>,
    offset: u64,
    eof: bool,
    compressed_bytes: u64,
    digest: Sha256,
    buf: Vec<u8>,
    pos: usize,
    error: Option<ReadError>,
}

impl<'a, 'b> PinnedDigestReader<'a, 'b> {
    fn new(reader: &'a mut PinnedReader<'b>, first: Vec<u8>, next_offset: Option<u64>) -> Self {
        let mut digest = Sha256::new();
        digest.update(&first);
        let compressed_bytes = first.len() as u64;
        Self {
            reader,
            offset: next_offset.unwrap_or(0),
            eof: next_offset.is_none(),
            compressed_bytes,
            digest,
            buf: first,
            pos: 0,
            error: None,
        }
    }

    fn check(&self) -> Result<(), ReadError> {
        self.reader.check()
    }

    fn compressed_bytes(&self) -> u64 {
        self.compressed_bytes
    }

    fn drain_remaining(&mut self) -> Result<(), Error> {
        if let Some(error) = self.error.take() {
            return Err(error.into());
        }
        while !self.eof {
            let page = self.reader.read(ReadRange {
                offset: self.offset,
                limit: 64 * 1024,
            })?;
            self.compressed_bytes = self
                .compressed_bytes
                .saturating_add(page.bytes.len() as u64);
            self.digest.update(&page.bytes);
            match page.next_offset {
                Some(next) => self.offset = next,
                None => self.eof = true,
            }
        }
        Ok(())
    }
}

impl Read for PinnedDigestReader<'_, '_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for PinnedDigestReader<'_, '_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.pos >= self.buf.len() {
            if self.eof {
                return Ok(&[]);
            }
            match self.reader.read(ReadRange {
                offset: self.offset,
                limit: 64 * 1024,
            }) {
                Ok(page) => {
                    self.compressed_bytes = self
                        .compressed_bytes
                        .saturating_add(page.bytes.len() as u64);
                    self.digest.update(&page.bytes);
                    self.buf = page.bytes;
                    self.pos = 0;
                    match page.next_offset {
                        Some(next) => self.offset = next,
                        None => self.eof = true,
                    }
                    if self.buf.is_empty() && self.eof {
                        return Ok(&[]);
                    }
                }
                Err(error) => {
                    self.error = Some(error);
                    return Err(io::Error::other("pinned read failed"));
                }
            }
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amount: usize) {
        self.pos = self.pos.saturating_add(amount).min(self.buf.len());
    }
}

/// Streams chunks from `reader` while hashing the exact on-disk bytes into a
/// SHA-256 digest. When `allow_zstd` is true and the stream begins with a
/// Zstandard frame header, chunks are streamed through a bounded zstd decoder.
pub(crate) fn stream_chunks(
    reader: &mut PinnedReader<'_>,
    allow_zstd: bool,
    mut on_chunk: impl FnMut(&[u8]) -> Result<(), Error>,
) -> Result<Sha256, Error> {
    let first = reader.read(ReadRange {
        offset: 0,
        limit: 64 * 1024,
    })?;
    if allow_zstd && first.bytes.starts_with(&ZSTD_MAGIC) {
        let mut pinned = PinnedDigestReader::new(reader, first.bytes, first.next_offset);
        let decode_result = (|| -> Result<(), Error> {
            let mut decoder = zstd::stream::read::Decoder::with_buffer(&mut pinned)
                .map_err(|_| Error::Invalid("corrupt compressed JSONL stream"))?;
            decoder
                .window_log_max(ZSTD_WINDOW_LOG_MAX)
                .map_err(|_| Error::Invalid("corrupt compressed JSONL stream"))?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut decompressed = 0u64;
            loop {
                decoder.get_ref().check()?;
                match decoder.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        decompressed = decompressed
                            .checked_add(n as u64)
                            .ok_or(Error::Invalid("compressed JSONL stream exceeds size limit"))?;
                        let compressed = decoder.get_ref().compressed_bytes();
                        if decompressed > MAX_ZSTD_DECOMPRESSED_BYTES
                            || (decompressed > ZSTD_RATIO_FLOOR_BYTES
                                && decompressed
                                    > compressed.saturating_mul(MAX_ZSTD_EXPANSION_RATIO))
                        {
                            return Err(Error::Invalid(
                                "compressed JSONL stream exceeds size limit",
                            ));
                        }
                        on_chunk(&buf[..n])?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        return Err(Error::Invalid("corrupt compressed JSONL stream"));
                    }
                }
            }
            Ok(())
        })();
        if let Some(read_error) = pinned.error.take() {
            return Err(read_error.into());
        }
        decode_result?;
        pinned.drain_remaining()?;
        return Ok(pinned.digest);
    }

    let mut digest = Sha256::new();
    let mut page = first;
    loop {
        digest.update(&page.bytes);
        on_chunk(&page.bytes)?;
        match page.next_offset {
            Some(offset) => {
                page = reader.read(ReadRange {
                    offset,
                    limit: 64 * 1024,
                })?;
            }
            None => break,
        }
    }
    Ok(digest)
}

/// All formats get strict interior parsing, chunked reads and a source digest.
/// Only a syntactically unfinished final write is ignored, never a corrupt row.
pub(crate) fn scan(
    reader: &mut PinnedReader<'_>,
    length: u64,
    accept: impl FnMut(Line<'_>) -> Result<(), Error>,
) -> Result<Fingerprint, Error> {
    scan_with_options(reader, length, false, accept)
}

pub(crate) fn scan_zstd(
    reader: &mut PinnedReader<'_>,
    length: u64,
    accept: impl FnMut(Line<'_>) -> Result<(), Error>,
) -> Result<Fingerprint, Error> {
    scan_with_options(reader, length, true, accept)
}

fn scan_with_options(
    reader: &mut PinnedReader<'_>,
    length: u64,
    allow_zstd: bool,
    mut accept: impl FnMut(Line<'_>) -> Result<(), Error>,
) -> Result<Fingerprint, Error> {
    let mut pending = Vec::new();
    let mut number = 0;
    let digest = stream_chunks(reader, allow_zstd, |bytes| {
        for segment in bytes.split_inclusive(|byte| *byte == b'\n') {
            pending.extend_from_slice(segment);
            if segment.last() == Some(&b'\n') {
                number += 1;
                parse(&pending, number, false, &mut accept)?;
                pending.clear();
            }
        }
        Ok(())
    })?;
    let incomplete_tail = if pending.is_empty() {
        false
    } else {
        number += 1;
        parse(&pending, number, true, &mut accept)?
    };
    Ok(Fingerprint {
        bytes: length,
        sha256: hex::encode(digest.finalize()),
        incomplete_tail,
    })
}
fn parse(
    bytes: &[u8],
    number: u64,
    last: bool,
    accept: &mut impl FnMut(Line<'_>) -> Result<(), Error>,
) -> Result<bool, Error> {
    let bytes = if number == 1 {
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
    } else {
        bytes
    };
    if bytes
        .iter()
        .all(|byte| *byte == 0 || byte.is_ascii_whitespace())
    {
        return Ok(false);
    }
    match serde_json::from_slice::<&RawValue>(bytes) {
        Ok(json) => {
            accept(Line { number, json })?;
            Ok(false)
        }
        Err(error) if last && error.is_eof() => Ok(true),
        Err(source) => Err(Error::Decode {
            line: number,
            source,
        }),
    }
}
