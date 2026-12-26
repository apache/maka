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
    pub total_lines: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial_line: bool,
    pub next: Option<ReadInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<super::ReadMetadata>,
}

/// Serializes a ReadPage with continuation metadata before content without changing ReadPage's
/// default wire order for non-compact consumers under workspace serde_json/preserve_order.
pub(crate) struct CompactPage<'a>(pub(crate) &'a ReadPage);

impl Serialize for CompactPage<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let ReadPage {
            content,
            offset,
            returned_lines,
            total_lines,
            partial_line,
            next,
            metadata,
        } = self.0;
        let count = 5 + usize::from(*partial_line) + usize::from(metadata.is_some());
        let mut s = serializer.serialize_struct("ReadPage", count)?;
        s.serialize_field("next", next)?;
        s.serialize_field("offset", offset)?;
        s.serialize_field("returnedLines", returned_lines)?;
        s.serialize_field("totalLines", total_lines)?;
        if *partial_line {
            s.serialize_field("partialLine", partial_line)?;
        }
        if let Some(metadata) = metadata {
            s.serialize_field("metadata", metadata)?;
        }
        s.serialize_field("content", content)?;
        s.end()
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
        let suffix = if self.compact_body_bytes.is_some() {
            "&compact=1"
        } else {
            ""
        };
        format!(
            "{PREFIX}{}?at={position}&sha={digest}{suffix}",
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
        self.digest.update(text.as_bytes());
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
        let digest = hex::encode(self.digest.finalize());
        let digest = &digest[..32];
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
        let offset = match self.request.start {
            Start::Line(offset) => offset,
            Start::Continuation { .. } => start.line,
        };
        let total_lines = self.position.line + 1;
        let last_line = offset
            .saturating_add(self.request.limit.map_or(total_lines, NonZeroUsize::get))
            .min(total_lines);
        let end = self.end.unwrap_or(self.position);
        let make_page = |stop: Position| {
            let complete = stop.byte >= end.byte;
            let next_line = offset.max(stop.line);
            let boundary = self.request.compact_body_bytes.is_none()
                && stop.before_newline
                && stop.line == next_line;
            let partial = !complete && !boundary;
            let returned_lines = if offset >= total_lines {
                0
            } else if complete {
                last_line - offset
            } else {
                next_line - offset + usize::from(!partial)
            };
            ReadPage {
                metadata: None,
                content: self.content[..stop.byte.saturating_sub(start.byte)].into(),
                offset,
                returned_lines,
                total_lines,
                partial_line: partial || (offset < total_lines && start.byte > start.line_start),
                next: (!complete).then(|| ReadInput {
                    path: self
                        .request
                        .cursor(stop.utf16 + usize::from(!partial), digest),
                    offset: None,
                    limit: self.request.limit.map(|limit| {
                        NonZeroUsize::new(limit.get() - returned_lines)
                            .expect("incomplete line range")
                    }),
                }),
            }
        };
        let empty_incomplete_page = || ReadPage {
            metadata: None,
            content: String::new(),
            offset,
            returned_lines: 0,
            total_lines,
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

        let fits = |page: &ReadPage, limit: usize| {
            if let Some(max_body_bytes) = self.request.compact_body_bytes
                && escaped_page_body_bytes(&page.content) > max_body_bytes
            {
                return false;
            }
            match self.budget {
                PageBudget::SerializedPage(_) => {
                    serde_json::to_string(page)
                        .expect("ReadPage contains only JSON fields")
                        .encode_utf16()
                        .count()
                        <= limit
                }
                PageBudget::DisplayBody(_) => json_string_body_utf16_len(&page.content) <= limit,
            }
        };

        let total_budget = self.budget.raw_limit();
        if end.utf16.saturating_sub(start.utf16) <= total_budget {
            let page = make_page(end);
            if fits(&page, total_budget) {
                return Ok((page, None, self.prefix));
            }
        }

        let force_one_scalar = matches!(self.budget, PageBudget::SerializedPage(_));
        let select_stop = |limit: usize| -> (usize, Position) {
            let (mut low, mut high) = (0, self.candidates.len() - 1);
            while low < high {
                let middle = low + (high - low).div_ceil(2);
                if fits(&make_page(self.candidates[middle]), limit) {
                    low = middle;
                } else {
                    high = middle - 1;
                }
            }
            if low == 0 {
                if force_one_scalar {
                    return (0, self.candidates[usize::from(self.candidates.len() > 1)]);
                }
                return (0, start);
            }
            let mut stop = self.candidates[low];
            let span = stop.byte - start.byte;
            if self.request.compact_body_bytes.is_none()
                && let Some(relative) = self.content[..span]
                    .rfind('\n')
                    .filter(|relative| *relative * 2 >= span && !stop.before_newline)
            {
                stop = *self
                    .candidates
                    .iter()
                    .find(|candidate| candidate.byte == start.byte + relative)
                    .expect("retained scalar boundary");
            }
            (low, stop)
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

pub(crate) fn json_string_body_utf16_len(text: &str) -> usize {
    text.chars().map(json_char_utf16_len).sum()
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

fn escaped_page_body_bytes(text: &str) -> usize {
    text.bytes()
        .map(|byte| match byte {
            b'"' | b'\\' => 8,
            8 | 12 | b'\n' | b'\r' | b'\t' => 5,
            0..=31 => 9,
            _ => 1,
        })
        .sum()
}
