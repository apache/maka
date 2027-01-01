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

use super::{MAX_PAGE_CHARS, PREFIX, ReadError, ReadInput, ReadRequest, Start, URL_SAFE_NO_PAD};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, num::NonZeroUsize};

/// JSON overhead for appending ,"tailPreview": inside a canonical archive JSON object.
pub(crate) const TAIL_PREVIEW_KEY_UTF16: usize = 15;
pub(crate) const STREAM_PREFIX_CAPTURE_BYTES: usize = 256;

/// Budget mode for TextPageScan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageBudget {
    /// Cap the entire serialized ReadPage JSON (including envelope and next),
    /// always advancing at least one scalar on non-empty input. Used by Read.
    SerializedPage(usize),
    /// Cap only the optional display body (serialized JSON UTF-16 cost of
    /// page.content plus optional tailPreview key and JSON string). Fixed
    /// protocol metadata is outside this cap, and 0 produces an empty head page
    /// with next at offset 0 so zero optional body characters leak.
    DisplayBody(usize),
}

impl PageBudget {
    fn raw_limit(self) -> usize {
        match self {
            Self::SerializedPage(limit) | Self::DisplayBody(limit) => limit,
        }
    }
}

/// Fixed-memory UTF-16 trailing ring buffer shared by pure-text archive paging,
/// mixed text+media archiving, and asynchronous Cell notification bounding.
#[derive(Clone, Debug)]
pub(crate) struct TailRing {
    ring: VecDeque<char>,
    used_utf16: usize,
    start_byte: usize,
    cap_utf16: usize,
    json_escaped: bool,
}

impl TailRing {
    pub(crate) fn new(cap_utf16: usize, json_escaped: bool) -> Self {
        Self {
            ring: VecDeque::new(),
            used_utf16: 0,
            start_byte: 0,
            cap_utf16,
            json_escaped,
        }
    }

    fn char_cost(&self, ch: char) -> usize {
        if self.json_escaped {
            json_char_utf16_len(ch)
        } else {
            ch.len_utf16()
        }
    }

    pub(crate) fn push(&mut self, ch: char, byte_offset: usize) {
        if self.cap_utf16 == 0 {
            return;
        }
        let cost = self.char_cost(ch);
        if cost > self.cap_utf16 {
            self.ring.clear();
            self.used_utf16 = 0;
            self.start_byte = byte_offset + ch.len_utf8();
            return;
        }
        if self.ring.is_empty() {
            self.start_byte = byte_offset;
        }
        self.ring.push_back(ch);
        self.used_utf16 += cost;
        while self.used_utf16 > self.cap_utf16 {
            if let Some(dropped) = self.ring.pop_front() {
                self.used_utf16 -= self.char_cost(dropped);
                self.start_byte += dropped.len_utf8();
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    pub(crate) fn used_utf16(&self) -> usize {
        self.used_utf16
    }

    /// Snap the tail to a clean newline boundary when near the front, strip any
    /// prefix overlapping bytes already kept in the head (last_kept_byte),
    /// and return the final trailing preview text.
    pub(crate) fn finish(self, last_kept_byte: usize) -> Option<String> {
        if self.ring.is_empty() {
            return None;
        }
        let mut text: String = self.ring.into_iter().collect();

        // First strip any prefix already emitted in the head page/parts.
        let overlap = last_kept_byte.saturating_sub(self.start_byte);
        if overlap >= text.len() {
            return None;
        }
        if overlap > 0 {
            let mut cut = overlap;
            while cut < text.len() && !text.is_char_boundary(cut) {
                cut += 1;
            }
            text.drain(..cut);
        }

        // Then snap to the first newline within the leading quarter for clean line alignment.
        let mut snap_window = text.len() / 4;
        while snap_window > 0 && !text.is_char_boundary(snap_window) {
            snap_window -= 1;
        }
        if let Some(nl) = text[..snap_window].find('\n') {
            let next = nl + 1;
            if next < text.len() {
                text.drain(..next);
            }
        }
        (!text.is_empty()).then_some(text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadPage {
    pub content: String,
    pub offset: usize,
    pub returned_lines: usize,
    /// Exact total line count when the source has been scanned to EOF; omitted
    /// when an incremental stream stopped before EOF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial_line: bool,
    pub next: Option<ReadInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<super::ReadMetadata>,
}

impl ReadPage {
    pub fn reached_source_end(&self, request: &ReadRequest) -> bool {
        self.next.is_none()
            && self.returned_lines > 0
            && request.limit.is_none()
            && request.started_at_head()
            && self
                .total_lines
                .is_some_and(|total| self.offset.saturating_add(self.returned_lines) == total)
            && (request.is_continuation() || (!self.content.is_empty() && !self.partial_line))
    }
}

/// Serializes a ReadPage with continuation metadata before content without changing ReadPage's
/// default wire order for non-compact consumers under workspace serde_json/preserve_order.
pub(crate) struct CompactPage<'a>(pub(crate) &'a ReadPage);

impl Serialize for CompactPage<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let ReadPage {
            content,
            offset,
            returned_lines,
            total_lines,
            partial_line,
            next,
            metadata,
        } = self.0;
        let mut page = serializer.serialize_map(None)?;
        page.serialize_entry("next", next)?;
        page.serialize_entry("offset", offset)?;
        page.serialize_entry("returnedLines", returned_lines)?;
        if let Some(total) = total_lines {
            page.serialize_entry("totalLines", total)?;
        }
        if *partial_line {
            page.serialize_entry("partialLine", partial_line)?;
        }
        if let Some(metadata) = metadata {
            page.serialize_entry("metadata", metadata)?;
        }
        page.serialize_entry("content", content)?;
        page.end()
    }
}

#[derive(Clone, Copy, Default)]
struct Position {
    byte: usize,
    utf16: usize,
    line: usize,
    line_start: usize,
    before_newline: bool,
}

struct PageWindow<'a> {
    request: &'a ReadRequest,
    content: &'a str,
    digest: &'a str,
    start: Position,
    observed_lines: usize,
    reached_eof: bool,
}

impl PageWindow<'_> {
    fn offset(&self) -> usize {
        self.request.start_line().unwrap_or(self.start.line)
    }

    fn page(&self, stop: Position, complete: bool) -> (ReadPage, Option<StreamPosition>) {
        let offset = self.offset();
        let next_line = offset.max(stop.line);
        let compact = self.request.is_compact();
        let skip_newline = !complete && !compact && stop.before_newline && stop.line == next_line;
        let ends_mid_line = !complete
            && !skip_newline
            && (!compact || stop.byte == self.start.byte || stop.byte > stop.line_start);
        let returned_lines = if offset >= self.observed_lines {
            0
        } else if complete {
            self.request
                .limit
                .map_or(self.observed_lines - offset, |limit| {
                    limit.get().min(self.observed_lines - offset)
                })
        } else {
            next_line - offset + usize::from(skip_newline)
        };
        let next = (!complete).then(|| StreamPosition {
            byte: stop.byte + usize::from(skip_newline),
            utf16: stop.utf16 + usize::from(skip_newline),
            line: stop.line + usize::from(skip_newline),
            line_start: if skip_newline {
                stop.byte + 1
            } else {
                stop.line_start
            },
        });
        (
            ReadPage {
                metadata: None,
                content: self.content[..stop.byte.saturating_sub(self.start.byte)].into(),
                offset,
                returned_lines,
                total_lines: self.reached_eof.then_some(self.observed_lines),
                partial_line: ends_mid_line
                    || (offset < self.observed_lines && self.start.byte > self.start.line_start),
                next: next.map(|cursor| ReadInput {
                    path: self.request.cursor(cursor.utf16, self.digest),
                    offset: None,
                    limit: self.request.limit.map(|limit| {
                        NonZeroUsize::new(limit.get() - returned_lines)
                            .expect("incomplete line range")
                    }),
                }),
            },
            next,
        )
    }

    fn fits(&self, page: &ReadPage, budget: PageBudget) -> bool {
        self.request.compact_body_bytes.is_none_or(|limit| {
            page.content
                .bytes()
                .map(compact_wire_byte_cost)
                .sum::<usize>()
                <= limit
        }) && match budget {
            PageBudget::SerializedPage(limit) => {
                serde_json::to_string(page)
                    .expect("ReadPage contains only JSON fields")
                    .encode_utf16()
                    .count()
                    <= limit
            }
            PageBudget::DisplayBody(limit) => json_string_body_utf16_len(&page.content) <= limit,
        }
    }

    fn select_stop(
        &self,
        candidates: &[Position],
        force_one_scalar: bool,
        fits: impl Fn(Position) -> bool,
    ) -> (usize, Position) {
        let (mut low, mut high) = (0, candidates.len() - 1);
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if fits(candidates[middle]) {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        if low == 0 {
            return (
                0,
                candidates[usize::from(force_one_scalar && candidates.len() > 1)],
            );
        }
        let mut stop = candidates[low];
        let span = stop.byte - self.start.byte;
        if !self.request.is_compact()
            && let Some(relative) = self.content[..span]
                .rfind('\n')
                .filter(|relative| *relative * 2 >= span && !stop.before_newline)
        {
            stop = *candidates
                .iter()
                .find(|candidate| candidate.byte == self.start.byte + relative)
                .expect("retained scalar boundary");
        }
        (low, stop)
    }
}

/// One text scan, retaining only candidates for the requested bounded page.
/// The caller must feed the entire source before finishing, including its tail.
pub struct TextPageScan<'a> {
    request: &'a ReadRequest,
    budget: PageBudget,
    digest: Sha256,
    position: Position,
    start: Option<Position>,
    end: Option<Position>,
    content: String,
    candidates: Vec<Position>,
    full: bool,
    tail: TailRing,
    prefix: String,
}

impl ReadRequest {
    fn cursor(&self, position: usize, digest: &str) -> String {
        let head = if self.complete_from_start
            && self.compact_body_bytes.is_none()
            && matches!(
                super::ResourceAddress::parse(&self.path),
                Ok(Some(super::ResourceAddress::Session { .. }))
            ) {
            "&head=1"
        } else {
            ""
        };
        let suffix = self.compact_body_bytes.map_or("", |_| "&compact=1");
        format!(
            "{PREFIX}{}?at={position}&sha={digest}{head}{suffix}",
            URL_SAFE_NO_PAD.encode(&self.path)
        )
    }

    pub fn scan_with_budget(&self, budget: usize) -> TextPageScan<'_> {
        self.scan_with_page_budget(PageBudget::SerializedPage(budget), 0)
    }

    /// Stream one bounded head page under an explicit PageBudget while optionally
    /// retaining a fixed-size JSON-escaped ring buffer of trailing characters.
    pub fn scan_with_page_budget(
        &self,
        budget: PageBudget,
        tail_serialized_budget: usize,
    ) -> TextPageScan<'_> {
        let tail_content_cap = tail_serialized_budget.saturating_sub(TAIL_PREVIEW_KEY_UTF16 + 2);
        TextPageScan {
            request: self,
            budget,
            digest: Sha256::new(),
            position: Position::default(),
            start: None,
            end: None,
            content: String::new(),
            candidates: Vec::new(),
            full: false,
            tail: TailRing::new(tail_content_cap, true),
            prefix: String::new(),
        }
    }

    pub fn page(&self, text: &str) -> Result<ReadPage, ReadError> {
        self.page_with_budget(text, MAX_PAGE_CHARS)
    }

    /// Target serialized UTF-16 length, including the original continuation.
    /// One complete scalar or an empty completed range always progresses.
    /// Callers adding execution metadata reserve its serialized size here.
    pub fn page_with_budget(&self, text: &str, budget: usize) -> Result<ReadPage, ReadError> {
        let mut scan = self.scan_with_budget(budget);
        scan.push(text);
        scan.finish()
    }

    pub fn page_with_page_budget(
        &self,
        text: &str,
        budget: PageBudget,
        tail_serialized_budget: usize,
    ) -> Result<(ReadPage, Option<String>), ReadError> {
        let mut scan = self.scan_with_page_budget(budget, tail_serialized_budget);
        scan.push(text);
        scan.finish_with_tail(tail_serialized_budget)
    }
}

impl TextPageScan<'_> {
    fn select_start(&mut self) {
        if self.start.is_some() {
            return;
        }
        let matches = match self.request.start {
            Start::Line(line) => {
                self.position.line == line && self.position.byte == self.position.line_start
            }
            Start::Continuation { position, .. } => self.position.utf16 == position,
        };
        if matches {
            self.start = Some(self.position);
            self.candidates.push(self.position);
            if matches!(self.budget, PageBudget::DisplayBody(0)) {
                self.full = true;
            }
        }
    }

    pub fn push(&mut self, text: &str) {
        if !self.request.is_compact() {
            self.digest.update(text.as_bytes());
        }
        let raw_limit = self.budget.raw_limit();
        let require_one_scalar = matches!(self.budget, PageBudget::SerializedPage(_));
        for character in text.chars() {
            if self.position.byte == self.prefix.len()
                && self.prefix.len() + character.len_utf8() <= STREAM_PREFIX_CAPTURE_BYTES
            {
                self.prefix.push(character);
            }
            self.select_start();
            self.position.before_newline = character == '\n';
            if let Some(last) = self.candidates.last_mut()
                && last.byte == self.position.byte
            {
                last.before_newline = self.position.before_newline;
            }
            if let Some(start) = self.start {
                if self.end.is_none()
                    && character == '\n'
                    && self.request.limit.is_some_and(|limit| {
                        self.position.line + 1 == start.line.saturating_add(limit.get())
                    })
                {
                    self.end = Some(self.position);
                }
                if self.end.is_none() && !self.full {
                    let fits_raw =
                        self.position.utf16 - start.utf16 + character.len_utf16() <= raw_limit;
                    if fits_raw || (require_one_scalar && self.content.is_empty()) {
                        self.content.push(character);
                    } else {
                        self.full = true;
                    }
                }
            }
            self.tail.push(character, self.position.byte);
            self.position.byte += character.len_utf8();
            self.position.utf16 += character.len_utf16();
            if character == '\n' {
                self.position.line += 1;
                self.position.line_start = self.position.byte;
            }
            self.position.before_newline = false;
            if self.start.is_some() && self.end.is_none() && !self.full {
                self.candidates.push(self.position);
            }
        }
    }

    pub fn finish(self) -> Result<ReadPage, ReadError> {
        self.finish_with_tail(0).map(|(page, _)| page)
    }

    /// Finish scanning and, when the page truncates the source and budget permits,
    /// return a non-overlapping trailing preview whose serialized JSON overhead fits
    /// within tail_serialized_budget (deducted from the page budget).
    pub fn finish_with_tail(
        self,
        tail_serialized_budget: usize,
    ) -> Result<(ReadPage, Option<String>), ReadError> {
        self.finish_with_tail_and_prefix(tail_serialized_budget)
            .map(|(page, tail, _)| (page, tail))
    }

    pub(crate) fn finish_with_tail_and_prefix(
        mut self,
        tail_serialized_budget: usize,
    ) -> Result<(ReadPage, Option<String>, String), ReadError> {
        self.select_start();
        let digest = if self.request.is_compact() {
            self.request
                .compact_digest()
                .ok_or(ReadError::InvalidInput)?
        } else {
            hex::encode(&self.digest.finalize()[..16])
        };
        let digest = digest.as_str();
        if let Start::Continuation {
            digest: expected, ..
        } = &self.request.start
        {
            if digest != expected {
                return Err(ReadError::ContentChanged);
            }
            if self.start.is_none() {
                return Err(ReadError::InvalidPosition);
            }
        }
        let start = self.start.unwrap_or(self.position);
        if self.candidates.is_empty() {
            self.candidates.push(start);
        }
        let total_lines = self.position.line + 1;
        let window = PageWindow {
            request: self.request,
            content: &self.content,
            digest,
            start,
            observed_lines: total_lines,
            reached_eof: true,
        };
        let offset = window.offset();
        let end = self.end.unwrap_or(self.position);
        let make_page = |stop: Position| window.page(stop, stop.byte >= end.byte).0;
        let empty_incomplete_page = || ReadPage {
            metadata: None,
            content: String::new(),
            offset,
            returned_lines: 0,
            total_lines: Some(total_lines),
            partial_line: offset < total_lines && start.byte > start.line_start,
            next: Some(ReadInput {
                path: self.request.cursor(start.utf16, digest),
                offset: None,
                limit: self.request.limit,
            }),
        };

        if let PageBudget::DisplayBody(0) = self.budget {
            if start.byte >= end.byte {
                return Ok((make_page(end), None, self.prefix));
            }
            return Ok((empty_incomplete_page(), None, self.prefix));
        }

        let fits = |page: &ReadPage, limit| {
            let budget = match self.budget {
                PageBudget::SerializedPage(_) => PageBudget::SerializedPage(limit),
                PageBudget::DisplayBody(_) => PageBudget::DisplayBody(limit),
            };
            window.fits(page, budget)
        };

        let total_budget = self.budget.raw_limit();
        if end.utf16.saturating_sub(start.utf16) <= total_budget {
            let page = make_page(end);
            if fits(&page, total_budget) {
                return Ok((page, None, self.prefix));
            }
        }

        let force_one_scalar = matches!(self.budget, PageBudget::SerializedPage(_));
        let select_stop = |limit| {
            window.select_stop(&self.candidates, force_one_scalar, |stop| {
                fits(&make_page(stop), limit)
            })
        };

        let tail_enabled =
            tail_serialized_budget > TAIL_PREVIEW_KEY_UTF16 + 2 && !self.tail.is_empty();
        let reserved_tail_cost = if tail_enabled {
            TAIL_PREVIEW_KEY_UTF16 + 2 + self.tail.used_utf16()
        } else {
            0
        };
        let mut keep_tail = tail_enabled && reserved_tail_cost < total_budget;
        let head_budget = if keep_tail {
            total_budget.saturating_sub(reserved_tail_cost)
        } else {
            total_budget
        };
        let (low, mut stop) = select_stop(head_budget);
        if low == 0 && keep_tail {
            // When space is tight, drop tailPreview first and give the full budget to head.
            keep_tail = false;
            stop = select_stop(total_budget).1;
        }
        if !force_one_scalar && stop.byte <= start.byte && end.byte > start.byte {
            return Ok((empty_incomplete_page(), None, self.prefix));
        }
        let page = make_page(stop);
        let tail_preview = if page.next.is_none() || !keep_tail {
            None
        } else {
            self.tail.finish(stop.byte)
        };
        Ok((page, tail_preview, self.prefix))
    }
}

pub fn json_string_body_utf16_len(text: &str) -> usize {
    text.chars().map(json_char_utf16_len).sum()
}

/// Resumable stream coordinates for incremental pagination over immutable snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamPosition {
    pub byte: usize,
    pub utf16: usize,
    pub line: usize,
    pub line_start: usize,
}

impl From<StreamPosition> for Position {
    fn from(pos: StreamPosition) -> Self {
        Self {
            byte: pos.byte,
            utf16: pos.utf16,
            line: pos.line,
            line_start: pos.line_start,
            before_newline: false,
        }
    }
}

/// Output of one incremental page scan over an immutable stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncrementalPageResult {
    pub page: ReadPage,
    /// Starting UTF-16 offset of the returned page content.
    pub start_utf16: usize,
    /// Ending UTF-16 offset covered by this page (next resume offset when `next` is present,
    /// or range end when complete).
    pub end_utf16: usize,
    /// Exact stream coordinates where `page.next` resumes, when `page.next.is_some()`.
    pub next_cursor: Option<StreamPosition>,
    /// True only when the page reached the true end of the underlying stream
    /// (not merely an explicit `limit` line slice).
    pub reached_eof: bool,
}

/// Incremental page scanner for immutable snapshot streams.
///
/// Unlike `TextPageScan`, this scanner binds continuation tokens to a caller-supplied
/// immutable 32-hex `snapshot_digest` and stops accepting input as soon as the current
/// page (or explicit line range) is satisfied, avoiding O(N^2) full-stream rescans and
/// full-stream hashing across sequential `Read.next` calls.
pub struct IncrementalPageScan<'a> {
    request: &'a ReadRequest,
    budget: usize,
    snapshot_digest: String,
    position: Position,
    start: Option<Position>,
    end: Option<Position>,
    content: String,
    candidates: Vec<Position>,
    full: bool,
    compact_bytes: usize,
    past_target: bool,
    unconsumed_input: bool,
}

impl ReadRequest {
    pub fn incremental_scan_with_budget<'a>(
        &'a self,
        budget: usize,
        snapshot_digest: &str,
        initial_position: StreamPosition,
    ) -> Result<IncrementalPageScan<'a>, ReadError> {
        if snapshot_digest.len() != 32
            || !snapshot_digest
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return Err(ReadError::InvalidInput);
        }
        match &self.start {
            Start::Continuation { position, digest } => {
                if digest != snapshot_digest {
                    return Err(ReadError::ContentChanged);
                }
                if initial_position.utf16 > *position {
                    return Err(ReadError::InvalidPosition);
                }
            }
            Start::Line(line) => {
                if initial_position.line > *line
                    || (initial_position.line == *line
                        && initial_position.byte > initial_position.line_start)
                {
                    return Err(ReadError::InvalidPosition);
                }
            }
        }
        Ok(IncrementalPageScan {
            request: self,
            budget,
            snapshot_digest: snapshot_digest.to_owned(),
            position: initial_position.into(),
            start: None,
            end: None,
            content: String::new(),
            candidates: Vec::new(),
            full: false,
            compact_bytes: 0,
            past_target: false,
            unconsumed_input: false,
        })
    }
}

impl IncrementalPageScan<'_> {
    pub fn has_started(&self) -> bool {
        self.start.is_some()
    }

    pub fn is_satisfied(&self) -> bool {
        self.past_target || self.end.is_some() || (self.start.is_some() && self.full)
    }

    pub fn byte_offset(&self) -> usize {
        self.position.byte
    }

    pub(crate) fn start_byte(&self) -> Option<usize> {
        self.start.map(|start| start.byte)
    }

    pub(crate) fn note_unconsumed_input(&mut self) {
        self.unconsumed_input = true;
    }

    fn select_start(&mut self) {
        if self.start.is_some() {
            return;
        }
        let matches = match self.request.start {
            Start::Line(line) => {
                self.position.line == line && self.position.byte == self.position.line_start
            }
            Start::Continuation { position, .. } => self.position.utf16 == position,
        };
        if matches {
            self.start = Some(self.position);
            self.candidates.push(self.position);
        }
    }

    pub fn push(&mut self, text: &str) {
        for character in text.chars() {
            if self.is_satisfied() {
                self.unconsumed_input = true;
                break;
            }
            self.select_start();
            if let Start::Continuation { position, .. } = self.request.start
                && self.start.is_none()
                && self.position.utf16 > position
            {
                self.past_target = true;
                break;
            }
            self.position.before_newline = character == '\n';
            if let Some(last) = self.candidates.last_mut()
                && last.byte == self.position.byte
            {
                last.before_newline = self.position.before_newline;
            }
            if let Some(start) = self.start {
                if self.end.is_none()
                    && character == '\n'
                    && self.request.limit.is_some_and(|limit| {
                        self.position.line + 1 == start.line.saturating_add(limit.get())
                    })
                {
                    self.end = Some(self.position);
                }
                if self.end.is_none() && !self.full {
                    let fits_raw =
                        self.position.utf16 - start.utf16 + character.len_utf16() <= self.budget;
                    if let Some(limit) = self.request.compact_body_bytes {
                        let cost = compact_scalar_cost(character);
                        if (!fits_raw || self.compact_bytes + cost > limit)
                            && !self.content.is_empty()
                        {
                            self.full = true;
                            self.unconsumed_input = true;
                            break;
                        }
                        self.compact_bytes += cost;
                    }
                    if fits_raw || self.content.is_empty() {
                        self.content.push(character);
                    } else {
                        self.full = true;
                    }
                }
            }
            self.position.byte += character.len_utf8();
            self.position.utf16 += character.len_utf16();
            if character == '\n' {
                self.position.line += 1;
                self.position.line_start = self.position.byte;
            }
            self.position.before_newline = false;
            if self.start.is_some() && self.end.is_none() && !self.full {
                self.candidates.push(self.position);
            }
        }
    }

    pub fn finish(mut self, reached_eof: bool) -> Result<IncrementalPageResult, ReadError> {
        let reached_eof = reached_eof && !self.unconsumed_input;
        if !self.past_target {
            self.select_start();
        }
        if matches!(self.request.start, Start::Continuation { .. }) && self.start.is_none() {
            return Err(ReadError::InvalidPosition);
        }
        let start = self.start.unwrap_or(self.position);
        if self.candidates.is_empty() {
            self.candidates.push(start);
        }
        let window = PageWindow {
            request: self.request,
            content: &self.content,
            digest: &self.snapshot_digest,
            start,
            observed_lines: self.position.line + 1,
            reached_eof,
        };
        let end = self.end.unwrap_or(self.position);
        let reached_range_end = reached_eof || self.end.is_some();
        let make_page =
            |stop: Position| window.page(stop, reached_range_end && stop.byte >= end.byte);

        let fits = |page: &ReadPage| window.fits(page, PageBudget::SerializedPage(self.budget));

        if reached_range_end && end.utf16.saturating_sub(start.utf16) <= self.budget {
            let (page, next_cursor) = make_page(end);
            if fits(&page) {
                return Ok(IncrementalPageResult {
                    page,
                    start_utf16: start.utf16,
                    end_utf16: end.utf16,
                    next_cursor,
                    reached_eof: reached_eof && next_cursor.is_none() && self.end.is_none(),
                });
            }
        }

        let (_, stop) = window.select_stop(&self.candidates, true, |stop| fits(&make_page(stop).0));
        let (page, next_cursor) = make_page(stop);
        let end_utf16 = next_cursor.map_or(end.utf16, |cursor| cursor.utf16);
        Ok(IncrementalPageResult {
            page,
            start_utf16: start.utf16,
            end_utf16,
            next_cursor,
            reached_eof: reached_eof && next_cursor.is_none() && self.end.is_none(),
        })
    }
}

pub fn json_char_utf16_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\u{08}' | '\u{0c}' | '\n' | '\r' | '\t' => 2,
        '\u{00}'..='\u{1f}' => 6,
        _ => ch.len_utf16(),
    }
}

// Default escaped-byte cap for compact continuation cursors that cross nested JSON envelopes.
pub const DEFAULT_COMPACT_BODY_BYTES: usize = 6_400;

fn compact_scalar_cost(character: char) -> usize {
    character
        .encode_utf8(&mut [0; 4])
        .bytes()
        .map(compact_wire_byte_cost)
        .sum()
}

pub fn compact_wire_byte_cost(byte: u8) -> usize {
    match byte {
        b'"' | b'\\' => 8,
        8 | 12 | b'\n' | b'\r' | b'\t' => 5,
        0..=31 => 9,
        _ => 1,
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn incremental_scan_paginates_multibyte_and_surrogates_without_rescanning() {
        let mut full = String::new();
        for idx in 0..40 {
            full.push_str(&format!("line-{idx:02}: 你好🚀 payload-{}", "x".repeat(40)));
            full.push('\n');
        }
        let mut input = ReadInput {
            path: "maka://runtime/external-history/11111111-1111-4111-8111-111111111111".into(),
            offset: None,
            limit: None,
        };
        let mut cursor = StreamPosition::default();
        let mut reconstructed = String::new();
        let mut pages = 0usize;
        let mut prev_end_line: Option<usize> = None;
        loop {
            let request = input.resolve().unwrap();
            let mut scan = request
                .incremental_scan_with_budget(320, DIGEST, cursor)
                .unwrap();
            let mut reached_eof = true;
            let mut slice_start = cursor.byte;
            while slice_start < full.len() {
                let mut slice_end = (slice_start + 37).min(full.len());
                while slice_end < full.len() && !full.is_char_boundary(slice_end) {
                    slice_end += 1;
                }
                scan.push(&full[slice_start..slice_end]);
                slice_start = slice_end;
                if scan.is_satisfied() {
                    reached_eof = slice_start >= full.len();
                    break;
                }
            }
            let result = scan.finish(reached_eof).unwrap();
            if let Some(end_line) = prev_end_line
                && result.page.offset > end_line
            {
                reconstructed.push('\n');
            }
            reconstructed.push_str(&result.page.content);
            prev_end_line = Some(result.page.offset + result.page.content.matches('\n').count());
            pages += 1;
            match (result.page.next, result.next_cursor) {
                (Some(next), Some(next_cursor)) => {
                    assert!(!result.reached_eof);
                    if pages == 1 {
                        assert_eq!(
                            result.page.total_lines, None,
                            "early-stopped incremental page must omit totalLines"
                        );
                    } else {
                        assert!(
                            result.page.total_lines.is_none()
                                || result.page.total_lines == Some(41),
                            "totalLines must be None before EOF or the exact EOF total (41), got {:?}",
                            result.page.total_lines
                        );
                    }
                    input = next;
                    cursor = next_cursor;
                }
                (None, None) => {
                    assert!(result.reached_eof);
                    assert_eq!(result.page.total_lines, Some(41));
                    break;
                }
                _ => panic!("next and next_cursor must agree"),
            }
        }
        assert!(pages >= 8, "expected multiple pages, got {pages}");
        assert_eq!(reconstructed, full);
    }

    #[test]
    fn incremental_scan_consecutive_long_lines_and_limit_distinguish_unknown_total_lines() {
        // Two consecutive long lines each larger than the page budget ensure a page
        // starts mid-line (partial_line = true) yet ends cleanly at a '\n' delimiter
        // whose newline is skipped by the next cursor.
        let full = format!("{}\n{}\nshort-tail", "a".repeat(310), "b".repeat(310));
        let path = "archive:line-boundary".to_owned();

        // limit = 1 stops at the first newline without reaching EOF -> totalLines must be None.
        let limited_req = ReadInput {
            path: path.clone(),
            offset: Some(0),
            limit: NonZeroUsize::new(1),
        }
        .resolve()
        .unwrap();
        let mut limited_scan = limited_req
            .incremental_scan_with_budget(1024, DIGEST, StreamPosition::default())
            .unwrap();
        limited_scan.push(&full);
        assert!(limited_scan.is_satisfied());
        let limited_res = limited_scan.finish(false).unwrap();
        assert_eq!(limited_res.page.content, "a".repeat(310));
        assert_eq!(limited_res.page.returned_lines, 1);
        assert_eq!(limited_res.page.next, None);
        assert_eq!(limited_res.page.total_lines, None);
        assert!(!limited_res.reached_eof);
        let limited_json = serde_json::to_value(&limited_res.page).unwrap();
        assert!(limited_json.get("totalLines").is_none());

        // Paginate across consecutive long lines with a tight budget so mid-line -> '\n' occurs.
        let mut input = ReadInput {
            path,
            offset: None,
            limit: None,
        };
        let compact = input.resolve().unwrap().compact_with_body_bytes(315);
        let first = compact.page(&full).unwrap();
        assert_eq!((first.content.len(), first.partial_line), (311, false));
        let next = first.next.unwrap().resolve().unwrap().page(&full).unwrap();
        assert_eq!(first.content + &next.content, full);
        let mut cursor = StreamPosition::default();
        let mut reconstructed = String::new();
        let mut prev_end_line: Option<usize> = None;
        let mut saw_midline_to_newline_page = false;
        let mut prev_partial_line = false;
        let mut page_idx = 0usize;
        loop {
            let req = input.resolve().unwrap();
            let mut scan = req
                .incremental_scan_with_budget(340, DIGEST, cursor)
                .unwrap();
            scan.push(&full[cursor.byte..]);
            let result = scan.finish(true).unwrap();
            if let Some(end_line) = prev_end_line
                && result.page.offset > end_line
            {
                if prev_partial_line {
                    saw_midline_to_newline_page = true;
                }
                reconstructed.push('\n');
            }
            reconstructed.push_str(&result.page.content);
            prev_end_line = Some(result.page.offset + result.page.content.matches('\n').count());
            prev_partial_line = result.page.partial_line;
            page_idx += 1;
            match (result.page.next, result.next_cursor) {
                (Some(next), Some(next_cursor)) => {
                    if page_idx == 1 {
                        assert_eq!(result.page.total_lines, None);
                    } else {
                        assert!(
                            result.page.total_lines.is_none() || result.page.total_lines == Some(3),
                            "got {:?}",
                            result.page.total_lines
                        );
                    }
                    input = next;
                    cursor = next_cursor;
                }
                (None, None) => {
                    assert!(result.reached_eof);
                    assert_eq!(result.page.total_lines, Some(3));
                    break;
                }
                _ => panic!("next and next_cursor must agree"),
            }
        }
        assert!(
            saw_midline_to_newline_page,
            "expected a page starting mid-line (partial_line=true) and ending at a newline delimiter"
        );
        assert_eq!(reconstructed, full);
    }

    #[test]
    fn incremental_scan_rejects_wrong_digest_and_out_of_bounds_position() {
        let bad_next = ReadInput {
            path: format!(
                "{PREFIX}{}?at=10&sha=ffffffffffffffffffffffffffffffff",
                URL_SAFE_NO_PAD
                    .encode("maka://runtime/external-history/11111111-1111-4111-8111-111111111111")
            ),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        assert_eq!(
            bad_next
                .incremental_scan_with_budget(300, DIGEST, StreamPosition::default())
                .err(),
            Some(ReadError::ContentChanged)
        );

        let oob_next = ReadInput {
            path: format!(
                "{PREFIX}{}?at=9999&sha={DIGEST}",
                URL_SAFE_NO_PAD
                    .encode("maka://runtime/external-history/11111111-1111-4111-8111-111111111111")
            ),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let mut scan = oob_next
            .incremental_scan_with_budget(300, DIGEST, StreamPosition::default())
            .unwrap();
        scan.push("short text\n");
        assert_eq!(scan.finish(true).unwrap_err(), ReadError::InvalidPosition);
    }

    #[test]
    fn head_cursor_marker_is_scoped_to_local_session_resources() {
        let content = "line 0 payload\nline 1 payload\nline 2 payload\n".repeat(4);

        let file_req = ReadInput {
            path: "notes.md".into(),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let file_next = file_req
            .page_with_budget(&content, 120)
            .unwrap()
            .next
            .expect("file read should paginate");
        assert!(
            !file_next.path.contains("&head=1"),
            "ordinary file cursor must stay free of session-only head marker: {}",
            file_next.path
        );

        let misplaced = ReadInput {
            path: format!("{}&head=1", file_next.path),
            offset: None,
            limit: None,
        }
        .resolve();
        assert_eq!(misplaced.err(), Some(ReadError::InvalidContinuation));

        let session_req = ReadInput {
            path: "maka://session/w1".into(),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let session_next = session_req
            .page_with_budget(&content, 120)
            .unwrap()
            .next
            .expect("session read should paginate");
        assert!(session_next.path.contains("&head=1"));
        assert!(session_next.resolve().unwrap().started_at_head());

        let session_offset_req = ReadInput {
            path: "maka://session/w1".into(),
            offset: Some(1),
            limit: None,
        }
        .resolve()
        .unwrap();
        let session_offset_next = session_offset_req
            .page_with_budget(&content, 120)
            .unwrap()
            .next
            .expect("offset session read should paginate");
        assert!(!session_offset_next.path.contains("&head=1"));
        assert!(!session_offset_next.resolve().unwrap().started_at_head());
    }
}
