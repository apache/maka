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

use super::{
    DEFAULT_COMPACT_BODY_BYTES, IncrementalPageResult, IncrementalPageScan, PageBudget,
    ReadMetadata, ReadPage, ReadRequest, StreamPosition, TextPageScan,
};
use crate::model::prompt_source::source::{
    self as pull, ByteCursor, JsonSource, SourceBudget, SourceBytes,
    json::{self, JsonKind, JsonValue},
};
use serde_json::Value;
use std::{collections::BTreeMap, io, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Render an already selected projection; callers retain responsibility for read authority.
pub async fn projection_page(
    projection: JsonSource,
    tool_name: &str,
    request: &ReadRequest,
    max_chars: usize,
    budget: Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> io::Result<ReadPage> {
    PageSource::projection(projection, tool_name, &budget)
        .await?
        .page(request, max_chars, budget, stop)
        .await
}

pub(crate) async fn projection_page_with_budget_and_prefix(
    projection: JsonSource,
    tool_name: &str,
    request: &ReadRequest,
    page_budget: PageBudget,
    tail_serialized_budget: usize,
    budget: Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> io::Result<(ReadPage, Option<String>, String)> {
    let PageSource { parts, metadata } =
        PageSource::projection(projection, tool_name, &budget).await?;
    page_with_budget_and_prefix(
        parts,
        metadata,
        request,
        page_budget,
        tail_serialized_budget,
        budget,
        stop,
    )
    .await
}

pub async fn json_page(
    source: JsonSource,
    tool_name: &str,
    request: &ReadRequest,
    max_chars: usize,
    budget: Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> io::Result<ReadPage> {
    PageSource::json(source, tool_name, &budget)
        .await?
        .page(request, max_chars, budget, stop)
        .await
}

pub struct PageSource {
    parts: Vec<SourceBytes>,
    metadata: Option<ReadMetadata>,
}

impl PageSource {
    pub async fn projection(
        source: JsonSource,
        tool_name: &str,
        budget: &Arc<dyn SourceBudget>,
    ) -> io::Result<Self> {
        let (parts, metadata) = projection_parts(source, tool_name, budget).await?;
        Ok(Self { parts, metadata })
    }

    pub async fn json(
        source: JsonSource,
        tool_name: &str,
        budget: &Arc<dyn SourceBudget>,
    ) -> io::Result<Self> {
        let value = json::inspect(&source, budget.clone()).await?;
        let (parts, metadata) = display(value, source.into_bytes(), tool_name, budget).await?;
        Ok(Self { parts, metadata })
    }

    pub async fn page(
        self,
        request: &ReadRequest,
        max_chars: usize,
        budget: Arc<dyn SourceBudget>,
        stop: &CancellationToken,
    ) -> io::Result<ReadPage> {
        page_with_budget_and_prefix(
            self.parts,
            self.metadata,
            request,
            PageBudget::SerializedPage(max_chars),
            0,
            budget,
            stop,
        )
        .await
        .map(|(page, _, _)| page)
    }

    pub fn into_stream(self, budget: Arc<dyn SourceBudget>) -> IncrementalSourceStream {
        IncrementalSourceStream::new(self.parts, self.metadata, budget)
    }
}

const PAGE_CHUNK_BYTES: usize = 32 * 1024;

pub struct IncrementalSourceStream {
    parts: std::vec::IntoIter<SourceBytes>,
    cursor: Option<Box<dyn ByteCursor>>,
    position: StreamPosition,
    unread: Vec<u8>,
    budget: Arc<dyn SourceBudget>,
    metadata: Option<ReadMetadata>,
    part_started: bool,
    previous: bool,
}

impl IncrementalSourceStream {
    pub fn new(
        parts: Vec<SourceBytes>,
        metadata: Option<ReadMetadata>,
        budget: Arc<dyn SourceBudget>,
    ) -> Self {
        let mut parts = parts.into_iter();
        Self {
            cursor: parts.next().map(|part| part.open(budget.clone())),
            parts,
            position: StreamPosition::default(),
            unread: Vec::with_capacity(PAGE_CHUNK_BYTES + DEFAULT_COMPACT_BODY_BYTES + 4),
            budget,
            metadata,
            part_started: false,
            previous: false,
        }
    }

    pub fn position(&self) -> StreamPosition {
        self.position
    }

    pub async fn next_page(
        &mut self,
        request: &ReadRequest,
        digest: &str,
        max_chars: usize,
        stop: &CancellationToken,
    ) -> io::Result<ReadPage> {
        let budget = max_chars.saturating_sub(metadata_overhead(self.metadata.as_ref())?);
        let mut page = IncrementalUtf8Page::new(request, budget, digest, self.position)
            .map_err(io::Error::other)?;
        page.reject_nul = false;
        let mut window_start = self.position.byte;
        page.push(&self.unread)?;
        let mut buffer = None;
        while !page.is_satisfied()
            && let Some(cursor) = &mut self.cursor
        {
            check_stop(stop)?;
            let read = cursor
                .read_chunk(match buffer.take() {
                    Some(buffer) => buffer,
                    None => self.budget.allocate(PAGE_CHUNK_BYTES).await?,
                })
                .await?;
            let old_len = self.unread.len();
            if read.bytes_read != 0 {
                if !self.part_started && self.previous {
                    self.unread.push(b'\n');
                }
                self.unread
                    .extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                page.push(&self.unread[old_len..])?;
                self.part_started = true;
                self.previous = true;
            }
            buffer = Some(read.buffer);
            if read.eof {
                self.cursor = self.parts.next().map(|part| part.open(self.budget.clone()));
                self.part_started = false;
            }
            let keep_from = page.scan.start_byte().unwrap_or_else(|| page.byte_offset());
            self.unread.drain(..keep_from - window_start);
            window_start = keep_from;
        }
        check_stop(stop)?;
        let mut result = page
            .finish(self.cursor.is_none())
            .map_err(io::Error::other)?;
        if let Some(next) = result.next_cursor {
            self.unread.drain(..next.byte - window_start);
            self.position = next;
        } else {
            self.unread.clear();
        }
        result.page.metadata.clone_from(&self.metadata);
        Ok(result.page)
    }
}

fn metadata_overhead(metadata: Option<&ReadMetadata>) -> io::Result<usize> {
    metadata
        .map(serde_json::to_string)
        .transpose()
        .map(|value| value.map_or(0, |value| value.encode_utf16().count() + 12))
        .map_err(io::Error::other)
}

fn check_stop(stop: &CancellationToken) -> io::Result<()> {
    if stop.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "tool call was cancelled",
        ));
    }
    Ok(())
}

async fn page_with_budget_and_prefix(
    parts: Vec<SourceBytes>,
    metadata: Option<ReadMetadata>,
    request: &ReadRequest,
    page_budget: PageBudget,
    tail_serialized_budget: usize,
    budget: Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> io::Result<(ReadPage, Option<String>, String)> {
    let overhead = metadata_overhead(metadata.as_ref())?;
    let adjusted_budget = match page_budget {
        PageBudget::SerializedPage(limit) => {
            PageBudget::SerializedPage(limit.saturating_sub(overhead))
        }
        PageBudget::DisplayBody(limit) => PageBudget::DisplayBody(limit),
    };
    // These parts are serialized JSON or decoded JSON strings, so a NUL
    // belongs to the tool result and is escaped again when the page is encoded.
    let mut page =
        Utf8Page::with_page_budget(request, adjusted_budget, false, tail_serialized_budget);
    let mut previous = false;
    for bytes in parts {
        let mut cursor = bytes.open(budget.clone());
        let mut buffer = budget
            .allocate(PAGE_CHUNK_BYTES)
            .await
            .map_err(io::Error::other)?;
        let mut started = false;
        loop {
            check_stop(stop)?;
            let read = cursor.read_chunk(buffer).await.map_err(io::Error::other)?;
            if read.bytes_read > 0 {
                if !started && previous {
                    page.push(b"\n")?;
                }
                page.push(&read.buffer.as_ref()[..read.bytes_read])?;
                started = true;
                previous = true;
            }
            buffer = read.buffer;
            if read.eof {
                break;
            }
        }
    }
    let (mut page, tail, prefix) = page.finish_with_tail_and_prefix(tail_serialized_budget)?;
    page.metadata = metadata;
    Ok((page, tail, prefix))
}

async fn small(value: JsonValue, budget: &Arc<dyn SourceBudget>) -> io::Result<Value> {
    let bytes = collect(value.source.into_bytes(), budget, 1024).await?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}
async fn collect(
    source: SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    maximum: usize,
) -> io::Result<Vec<u8>> {
    let mut reader = source.open(budget.clone());
    let mut buffer = budget
        .allocate(PAGE_CHUNK_BYTES)
        .await
        .map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    loop {
        let read = reader.read_chunk(buffer).await.map_err(io::Error::other)?;
        if bytes.len() + read.bytes_read > maximum {
            return Err(io::Error::other(
                "Original tool result descriptor is too large",
            ));
        }
        bytes.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            return Ok(bytes);
        }
    }
}

async fn projection_parts(
    projection: JsonSource,
    tool_name: &str,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<(Vec<SourceBytes>, Option<ReadMetadata>)> {
    use crate::archive::{ProjectionBody, projection_body, projection_source};
    match projection_body(&projection, budget.clone()).await? {
        ProjectionBody::Text(text) => Ok((vec![pull::text::bytes(text, budget.clone())], None)),
        ProjectionBody::Content(_) => Ok((
            vec![SourceBytes::Source(projection_source(projection))],
            None,
        )),
        ProjectionBody::Json(value) => {
            display(
                value,
                SourceBytes::Source(projection_source(projection)),
                tool_name,
                budget,
            )
            .await
        }
    }
}

async fn display(
    value: JsonValue,
    serialized: SourceBytes,
    tool_name: &str,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<(Vec<SourceBytes>, Option<ReadMetadata>)> {
    if value.kind == JsonKind::String {
        return Ok((
            vec![pull::text::bytes(
                value.text().map_err(io::Error::other)?,
                budget.clone(),
            )],
            None,
        ));
    }
    if value.kind == JsonKind::Object {
        if matches!(tool_name, "Shell" | "Read")
            && let Some(shell) = shell(&value.source, budget).await?
        {
            return Ok(shell);
        }
        let mut object = json::ObjectCursor::open(value.source.clone(), budget.clone())
            .await
            .map_err(io::Error::other)?;
        let mut count = 0;
        while let Some((_, name)) = object
            .next_named_spans(["kind", "text", "content"].into_iter())
            .await
            .map_err(io::Error::other)?
        {
            count += 1;
            if name.is_none() || count > 2 {
                return Ok((vec![serialized], None));
            }
        }
        if count == 2 {
            let fields = json::fields(&value.source, &["kind", "text"], budget.clone())
                .await
                .map_err(io::Error::other)?;
            if let [Some(kind), Some(text)] = fields.as_slice()
                && kind.kind == JsonKind::String
                && text.kind == JsonKind::String
                && json::text_eq(
                    &kind.text().map_err(io::Error::other)?,
                    "text",
                    budget.clone(),
                )
                .await
                .map_err(io::Error::other)?
            {
                return Ok((
                    vec![pull::text::bytes(
                        text.text().map_err(io::Error::other)?,
                        budget.clone(),
                    )],
                    None,
                ));
            }
        }
        if count == 1
            && tool_name == "Read"
            && let Some(content) = json::field(&value.source, &["content"], budget.clone())
                .await
                .map_err(io::Error::other)?
            && content.kind == JsonKind::String
        {
            return Ok((
                vec![pull::text::bytes(
                    content.text().map_err(io::Error::other)?,
                    budget.clone(),
                )],
                None,
            ));
        }
    }
    Ok((vec![serialized], None))
}

async fn shell(
    source: &JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<Option<(Vec<SourceBytes>, Option<ReadMetadata>)>> {
    let names = [
        "kind",
        "status",
        "mode",
        "revision",
        "exitCode",
        "durationMs",
        "output",
        "failureMessage",
    ];
    let spans = json::fields(source, &names, budget.clone())
        .await
        .map_err(io::Error::other)?;
    let mut fields: BTreeMap<_, _> = names
        .into_iter()
        .zip(spans)
        .filter_map(|(name, value)| value.map(|value| (name, value)))
        .collect();
    let Some(kind) = fields.get("kind") else {
        return Ok(None);
    };
    if kind.kind != JsonKind::String {
        return Ok(None);
    }
    let shell_run = json::text_eq(
        &kind.text().map_err(io::Error::other)?,
        "shell_run",
        budget.clone(),
    )
    .await
    .map_err(io::Error::other)?;
    let terminal = json::text_eq(
        &kind.text().map_err(io::Error::other)?,
        "terminal",
        budget.clone(),
    )
    .await
    .map_err(io::Error::other)?;
    if !shell_run && !terminal {
        return Ok(None);
    }
    let mut metadata = serde_json::Map::new();
    for name in [
        "kind",
        "status",
        "mode",
        "revision",
        "exitCode",
        "durationMs",
    ] {
        if (!shell_run && matches!(name, "mode" | "revision"))
            || (!terminal && name == "durationMs")
        {
            continue;
        }
        if let Some(value) = fields.remove(name)
            && value.kind != JsonKind::Null
        {
            metadata.insert(name.to_owned(), small(value, budget).await?);
        }
    }
    let mut parts = Vec::new();
    if let Some(output) = fields.remove("output")
        && output.kind != JsonKind::Null
    {
        let names = [
            "mode",
            "stdout",
            "stderr",
            "scrollback",
            "screen",
            "lastAlternateScreen",
            "stdoutTruncated",
            "stderrTruncated",
            "truncated",
            "redacted",
        ];
        let spans = json::fields(&output.source, &names, budget.clone())
            .await
            .map_err(io::Error::other)?;
        let mut output: BTreeMap<_, _> = names
            .into_iter()
            .zip(spans)
            .filter_map(|(name, value)| value.map(|value| (name, value)))
            .collect();
        let mode = output
            .remove("mode")
            .ok_or_else(|| io::Error::other("Original tool result field is missing"))?;
        let pipes = json::text_eq(
            &mode.text().map_err(io::Error::other)?,
            "pipes",
            budget.clone(),
        )
        .await
        .map_err(io::Error::other)?;
        let pty = json::text_eq(
            &mode.text().map_err(io::Error::other)?,
            "pty",
            budget.clone(),
        )
        .await
        .map_err(io::Error::other)?;
        let (texts, flags): (&[&str], &[&str]) = if pipes {
            (
                &["stdout", "stderr"],
                &["stdoutTruncated", "stderrTruncated", "redacted"],
            )
        } else if pty {
            (
                &["scrollback", "screen", "lastAlternateScreen"],
                &["truncated", "redacted"],
            )
        } else {
            return Ok(None);
        };
        for name in texts {
            if let Some(text) = output.remove(*name)
                && text.kind != JsonKind::Null
            {
                parts.push(pull::text::bytes(
                    text.text().map_err(io::Error::other)?,
                    budget.clone(),
                ));
            }
        }
        for name in flags {
            if let Some(flag) = output.remove(*name) {
                metadata.insert((*name).to_owned(), small(flag, budget).await?);
            }
        }
    }
    if let Some(failure) = fields.remove("failureMessage")
        && failure.kind != JsonKind::Null
    {
        parts.push(pull::text::bytes(
            failure.text().map_err(io::Error::other)?,
            budget.clone(),
        ));
    }
    let metadata = serde_json::from_value(Value::Object(metadata)).map_err(io::Error::other)?;
    Ok(Some((parts, Some(metadata))))
}

fn push_utf8(
    pending: &mut Vec<u8>,
    bytes: &[u8],
    reject_nul: bool,
    push: impl FnOnce(&str),
) -> io::Result<()> {
    pending.extend_from_slice(bytes);
    let end = match std::str::from_utf8(pending) {
        Ok(_) => pending.len(),
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        Err(_) => {
            return Err(io::Error::other(
                "Read cannot decode this binary content as UTF-8 text",
            ));
        }
    };
    let text = std::str::from_utf8(&pending[..end]).map_err(io::Error::other)?;
    if reject_nul && text.contains('\0') {
        return Err(io::Error::other(
            "Read cannot decode this binary content as text",
        ));
    }
    push(text);
    pending.drain(..end);
    Ok(())
}

pub struct Utf8Page<'a> {
    scan: TextPageScan<'a>,
    pending: Vec<u8>,
    reject_nul: bool,
}
impl<'a> Utf8Page<'a> {
    pub fn new(request: &'a ReadRequest, budget: usize) -> Self {
        Self::with_page_budget(request, PageBudget::SerializedPage(budget), true, 0)
    }

    fn with_page_budget(
        request: &'a ReadRequest,
        budget: PageBudget,
        reject_nul: bool,
        tail_serialized_budget: usize,
    ) -> Self {
        Self {
            scan: request.scan_with_page_budget(budget, tail_serialized_budget),
            pending: Vec::new(),
            reject_nul,
        }
    }
    pub fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        push_utf8(&mut self.pending, bytes, self.reject_nul, |text| {
            self.scan.push(text)
        })
    }
    pub fn finish(self) -> io::Result<ReadPage> {
        self.finish_with_tail_and_prefix(0).map(|(page, _, _)| page)
    }

    pub(crate) fn finish_with_tail_and_prefix(
        self,
        tail_serialized_budget: usize,
    ) -> io::Result<(ReadPage, Option<String>, String)> {
        if !self.pending.is_empty() {
            return Err(io::Error::other("Read cannot decode incomplete UTF-8 text"));
        }
        self.scan
            .finish_with_tail_and_prefix(tail_serialized_budget)
            .map_err(io::Error::other)
    }
}

pub struct IncrementalUtf8Page<'a> {
    scan: IncrementalPageScan<'a>,
    pending: Vec<u8>,
    reject_nul: bool,
}

impl<'a> IncrementalUtf8Page<'a> {
    pub fn new(
        request: &'a ReadRequest,
        budget: usize,
        snapshot_digest: &str,
        initial_position: StreamPosition,
    ) -> Result<Self, super::ReadError> {
        Ok(Self {
            scan: request.incremental_scan_with_budget(
                budget,
                snapshot_digest,
                initial_position,
            )?,
            pending: Vec::new(),
            reject_nul: true,
        })
    }

    pub fn has_started(&self) -> bool {
        self.scan.has_started()
    }

    pub fn is_satisfied(&self) -> bool {
        self.scan.is_satisfied()
    }

    pub fn byte_offset(&self) -> usize {
        self.scan.byte_offset()
    }

    pub fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.scan.is_satisfied() {
            if !bytes.is_empty() {
                self.scan.note_unconsumed_input();
            }
            return Ok(());
        }
        push_utf8(&mut self.pending, bytes, self.reject_nul, |text| {
            self.scan.push(text)
        })
    }

    pub fn finish(self, reached_eof: bool) -> Result<IncrementalPageResult, super::ReadError> {
        if reached_eof && !self.pending.is_empty() {
            return Err(super::ReadError::InvalidInput);
        }
        self.scan.finish(reached_eof)
    }
}
