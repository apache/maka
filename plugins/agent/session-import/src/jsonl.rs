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
use maka_capabilities::filesystem::{
    PinnedReader, ReadError, ReadRange, ReadViewInput, Reader, Symlinks,
    entries::{FilePage, ReadFile},
};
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    Plain,
    AutoZstd,
    Harness,
}

pub(crate) enum Input<'a, 'b> {
    Pinned(&'a mut PinnedReader<'b>),
    Catalog(&'a Reader<'b>, &'a str, u64),
}
impl Input<'_, '_> {
    fn read(&mut self, range: ReadRange) -> Result<FilePage, ReadError> {
        match self {
            Self::Pinned(reader) => reader.read(range),
            Self::Catalog(reader, path, length) => {
                let limit = length.saturating_sub(range.offset).min(range.limit as u64) as usize;
                if limit == 0 {
                    return Ok(FilePage {
                        bytes: Vec::new(),
                        next_offset: None,
                    });
                }
                let mut page = reader.read(ReadViewInput {
                    file: ReadFile {
                        path: (*path).into(),
                        offset: range.offset,
                        limit,
                    },
                    symlinks: Symlinks::Reject,
                })?;
                if page.bytes.len() != limit {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "source changed while listing",
                    )
                    .into());
                }
                if page.next_offset == Some(*length) {
                    page.next_offset = None;
                }
                Ok(page)
            }
        }
    }
}

struct DigestReader<'a, 'b> {
    reader: Input<'a, 'b>,
    offset: u64,
    eof: bool,
    compressed_bytes: u64,
    digest: Sha256,
    buf: Vec<u8>,
    pos: usize,
    error: Option<ReadError>,
}

impl<'a, 'b> DigestReader<'a, 'b> {
    fn new(reader: Input<'a, 'b>, first: Vec<u8>, next_offset: Option<u64>) -> Self {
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
        match &self.reader {
            Input::Pinned(reader) => reader.check(),
            Input::Catalog(..) => Ok(()),
        }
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

impl Read for DigestReader<'_, '_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for DigestReader<'_, '_> {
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

pub(crate) fn stream_chunks(
    mut reader: Input<'_, '_>,
    framing: Framing,
    mut on_chunk: impl FnMut(&[u8]) -> Result<(), Error>,
) -> Result<(Sha256, bool), Error> {
    let first = reader.read(ReadRange {
        offset: 0,
        limit: 64 * 1024,
    })?;
    if framing != Framing::Plain && first.bytes.starts_with(&ZSTD_MAGIC) {
        let mut pinned = DigestReader::new(reader, first.bytes, first.next_offset);
        let decode_result = (|| -> Result<bool, Error> {
            let mut decoder = zstd::stream::read::Decoder::with_buffer(&mut pinned)
                .map_err(|_| Error::Invalid("corrupt compressed JSONL stream"))?;
            decoder
                .window_log_max(ZSTD_WINDOW_LOG_MAX)
                .map_err(|_| Error::Invalid("corrupt compressed JSONL stream"))?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut decompressed = 0u64;
            let mut at_record_boundary = true;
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
                        at_record_boundary = buf[n - 1] == b'\n';
                        on_chunk(&buf[..n])?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error)
                        if framing == Framing::Harness
                            && error.kind() == io::ErrorKind::UnexpectedEof =>
                    {
                        return Ok(true);
                    }
                    Err(_) => {
                        return Err(Error::Invalid("corrupt compressed JSONL stream"));
                    }
                }
            }
            if framing == Framing::Harness && !at_record_boundary {
                return Err(Error::Invalid(
                    "complete DeepSeek Harness Zstd stream ends within a record",
                ));
            }
            Ok(false)
        })();
        if let Some(read_error) = pinned.error.take() {
            return Err(read_error.into());
        }
        let torn = decode_result?;
        pinned.drain_remaining()?;
        return Ok((pinned.digest, torn));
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
    Ok((digest, false))
}

/// The first line of a file, without reading the rest of it.
pub(crate) fn first_line(reader: &mut PinnedReader<'_>, limit: u64) -> Result<Vec<u8>, Error> {
    let first = reader.read(ReadRange {
        offset: 0,
        limit: 64 * 1024,
    })?;
    let compressed = first.bytes.starts_with(&ZSTD_MAGIC);
    let mut source = DigestReader::new(Input::Pinned(reader), first.bytes, first.next_offset);
    let mut line = Vec::new();
    let result = if compressed {
        zstd::stream::read::Decoder::with_buffer(&mut source).and_then(|mut decoder| {
            decoder.window_log_max(ZSTD_WINDOW_LOG_MAX)?;
            io::BufReader::new(decoder)
                .take(limit)
                .read_until(b'\n', &mut line)
        })
    } else {
        (&mut source).take(limit).read_until(b'\n', &mut line)
    };
    if let Some(error) = source.error.take() {
        return Err(error.into());
    }
    result.map_err(|_| Error::Invalid("corrupt compressed JSONL stream"))?;
    if line.last() != Some(&b'\n') {
        return Err(Error::Invalid("JSONL file has no complete first record"));
    }
    Ok(line)
}

/// Splits chunks into numbered lines, across files if one continues another.
#[derive(Default)]
pub(crate) struct Lines {
    pending: Vec<u8>,
    number: u64,
}
impl Lines {
    /// Leaves out what follows `end`, counted in decompressed bytes. It must be the end of a line.
    pub fn read(
        &mut self,
        input: Input<'_, '_>,
        framing: Framing,
        end: Option<u64>,
        mut accept: impl FnMut(Vec<u8>, u64) -> Result<(), Error>,
    ) -> Result<(Sha256, bool), Error> {
        let mut left = end.unwrap_or(u64::MAX);
        let result = stream_chunks(input, framing, |bytes| {
            let kept = usize::try_from(left).map_or(bytes.len(), |left| left.min(bytes.len()));
            left -= kept as u64;
            for segment in bytes[..kept].split_inclusive(|byte| *byte == b'\n') {
                self.pending.extend_from_slice(segment);
                if segment.last() == Some(&b'\n') {
                    self.number += 1;
                    accept(std::mem::take(&mut self.pending), self.number)?;
                }
            }
            Ok(())
        })?;
        if end.is_some() && (left != 0 || !self.pending.is_empty()) {
            return Err(Error::Invalid("kept history does not end with a record"));
        }
        Ok(result)
    }
    /// What follows the last newline.
    pub fn unfinished(self) -> Option<(Vec<u8>, u64)> {
        (!self.pending.is_empty()).then_some((self.pending, self.number + 1))
    }
}

/// All formats get strict interior parsing, chunked reads and a source digest.
/// Only a syntactically unfinished final write is ignored, never a corrupt row.
pub(crate) fn scan(
    reader: &mut PinnedReader<'_>,
    length: u64,
    mut accept: impl FnMut(Line<'_>) -> Result<(), Error>,
) -> Result<Fingerprint, Error> {
    let mut lines = Lines::default();
    let (digest, _) = lines.read(
        Input::Pinned(reader),
        Framing::Plain,
        None,
        |line, number| parse(&line, number, false, &mut accept).map(drop),
    )?;
    let incomplete_tail = match lines.unfinished() {
        Some((line, number)) => parse(&line, number, true, &mut accept)?,
        None => false,
    };
    Ok(Fingerprint {
        bytes: length,
        sha256: hex::encode(digest.finalize()),
        incomplete_tail,
    })
}
pub(crate) fn parse(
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
