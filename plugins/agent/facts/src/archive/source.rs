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
    ArchiveIdentity, ArchivedPlaceholder, BoundedTextAccumulator, CanonicalHeader,
    CanonicalPlaceholder, CellStatus, PruneReason, ToolResultAddress, canonical_header,
    canonical_resource_header, extract_cell_status_prefix, identity_string,
    mixed_archive_notice_text, page_and_tail_budgets, projection_identity_source,
    projection_source,
};
use crate::{
    history::HistoryRowAddress,
    model::prompt_source::source::{
        self as pull, ByteSource, JsonSource, SourceBudget,
        json::{self, ArrayCursor},
    },
    read::{self, MAX_PAGE_CHARS, ReadInput, ReadPage},
    tool_output::{DurableToolProjection, ProjectionPart},
};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};
use tokio_util::sync::CancellationToken;

const MAX_MEDIA_PART_BYTES: usize = 64 * 1024;

impl ArchivedPlaceholder {
    /// Prepare only bounded model evidence from an already-authorized projection.
    /// The supplied Fact identity remains the original result's archive locator.
    pub async fn prepare_source(
        event_id: String,
        tool_call_id: String,
        tool_name: String,
        projection: JsonSource,
        budget: Arc<dyn SourceBudget>,
        cancellation: &CancellationToken,
    ) -> io::Result<Option<Self>> {
        Self::prepare_source_with_budget(
            event_id,
            tool_call_id,
            tool_name,
            projection,
            MAX_PAGE_CHARS,
            budget,
            cancellation,
        )
        .await
    }

    pub async fn prepare_source_with_budget(
        event_id: String,
        tool_call_id: String,
        tool_name: String,
        projection: JsonSource,
        display_budget_chars: usize,
        budget: Arc<dyn SourceBudget>,
        cancellation: &CancellationToken,
    ) -> io::Result<Option<Self>> {
        cancellation
            .run_until_cancelled(async {
                if excluded(&projection, budget.clone()).await? {
                    return Ok(None);
                }
                let mut original_bytes = 0u64;
                let mut chars = 0u64;
                let body_sha256 = hash_source(
                    projection_source(projection.clone()),
                    budget.clone(),
                    |bytes| record_size(bytes, &mut original_bytes, &mut chars),
                )
                .await?;
                if chars <= display_budget_chars as u64 {
                    return Ok(None);
                }
                let digest = hash_source(
                    projection_identity_source(projection.clone()),
                    budget.clone(),
                    |_| Ok(()),
                )
                .await?;
                let identity = ArchiveIdentity {
                    runtime_event_id: event_id,
                    tool_call_id,
                    tool_name,
                    source_projection_digest: format!("sha256:{digest}"),
                    body_sha256,
                    original_bytes,
                };
                identity.validate().map_err(invalid)?;
                let header = canonical_header(&identity).map_err(invalid)?;
                let (page, tail_preview, cell_status) = first_page_with_tail(
                    &header,
                    projection,
                    display_budget_chars,
                    budget,
                    cancellation,
                )
                .await?;
                let placeholder = Self {
                    identity,
                    original_estimated_tokens: chars.div_ceil(4),
                    reason: PruneReason::ToolResultPruned,
                    page,
                    cell_status,
                    tail_preview,
                };
                placeholder.validate().map_err(invalid)?;
                Ok(Some(placeholder))
            })
            .await
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::Interrupted, "archive preparation cancelled")
            })?
    }
}

/// Unified streaming archive projection for native tool results: handles both pure-text/JSON
/// placeholders and mixed text+media Content results under one display-body budget.
pub async fn prepare_source_projection(
    event_id: String,
    tool_call_id: String,
    tool_name: String,
    projection: JsonSource,
    display_budget_chars: usize,
    budget: Arc<dyn SourceBudget>,
    cancellation: &CancellationToken,
) -> io::Result<Option<DurableToolProjection>> {
    let mixed = cancellation
        .run_until_cancelled(async {
            let Some(parts) = mixed_media_parts(&projection, budget.clone()).await? else {
                return Ok(None);
            };
            if !identity_string(&event_id)
                || !identity_string(&tool_call_id)
                || !identity_string(&tool_name)
            {
                return Err(invalid("invalid archive identity"));
            }
            let resource_ref = ToolResultAddress::short_event_ref(&event_id).map_err(invalid)?;
            prepare_streaming_mixed_content(
                &tool_name,
                resource_ref,
                projection.clone(),
                parts,
                display_budget_chars,
                budget.clone(),
            )
            .await
            .map(Some)
        })
        .await
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::Interrupted, "archive preparation cancelled")
        })??;
    if let Some(result) = mixed {
        return Ok(result);
    }
    let Some(archived) = ArchivedPlaceholder::prepare_source_with_budget(
        event_id,
        tool_call_id,
        tool_name,
        projection,
        display_budget_chars,
        budget,
        cancellation,
    )
    .await?
    else {
        return Ok(None);
    };
    archived
        .to_canonical_projection()
        .map(Some)
        .map_err(invalid)
}

/// Prepare a bounded archive placeholder for an imported ToolReturn whose
/// original locator is a session history row address rather than a local FactId.
pub async fn prepare_imported_source(
    address: &HistoryRowAddress,
    tool_call_id: String,
    tool_name: String,
    projection: JsonSource,
    budget: Arc<dyn SourceBudget>,
    cancel: &CancellationToken,
) -> io::Result<Option<DurableToolProjection>> {
    prepare_imported_source_with_budget(
        address,
        tool_call_id,
        tool_name,
        projection,
        MAX_PAGE_CHARS,
        budget,
        cancel,
    )
    .await
}

pub async fn prepare_imported_source_with_budget(
    address: &HistoryRowAddress,
    tool_call_id: String,
    tool_name: String,
    projection: JsonSource,
    display_budget_chars: usize,
    budget: Arc<dyn SourceBudget>,
    cancel: &CancellationToken,
) -> io::Result<Option<DurableToolProjection>> {
    cancel
        .run_until_cancelled(async {
            if !identity_string(&tool_call_id) || !identity_string(&tool_name) {
                return Err(invalid("invalid imported tool result identity"));
            }
            if let Some(parts) = mixed_media_parts(&projection, budget.clone()).await? {
                let resource_ref = read::imported_tool_result_path(address).map_err(invalid)?;
                return prepare_streaming_mixed_content(
                    &tool_name,
                    resource_ref,
                    projection,
                    parts,
                    display_budget_chars,
                    budget,
                )
                .await;
            }
            if excluded(&projection, budget.clone()).await? {
                return Ok(None);
            }
            let resource_ref = read::imported_tool_result_path(address).map_err(invalid)?;
            let mut original_bytes = 0u64;
            let mut chars = 0u64;
            scan_source(
                projection_source(projection.clone()),
                budget.clone(),
                |bytes| record_size(bytes, &mut original_bytes, &mut chars),
            )
            .await?;
            if chars <= display_budget_chars as u64 {
                return Ok(None);
            }
            if !(1..=9_007_199_254_740_991).contains(&original_bytes) {
                return Err(invalid("invalid archive byte count"));
            }
            let header = canonical_resource_header(&tool_name, resource_ref, original_bytes);
            let (page, tail_preview, cell_status) =
                first_page_with_tail(&header, projection, display_budget_chars, budget, cancel)
                    .await?;
            let value = serde_json::to_value(CanonicalPlaceholder {
                header,
                cell_status: cell_status.as_ref(),
                page: &page,
                tail_preview: tail_preview.as_deref(),
            })
            .map_err(io::Error::other)?;
            Ok(Some(DurableToolProjection::Json { value }))
        })
        .await
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::Interrupted, "archive preparation cancelled")
        })?
}

async fn first_page_with_tail(
    header: &CanonicalHeader<'_>,
    projection: JsonSource,
    display_budget_chars: usize,
    budget: Arc<dyn SourceBudget>,
    cancel: &CancellationToken,
) -> io::Result<(ReadPage, Option<String>, Option<CellStatus>)> {
    let (page_budget, tail_budget) = page_and_tail_budgets(display_budget_chars);
    let request = ReadInput {
        path: header.resource_ref.clone(),
        offset: None,
        limit: None,
    }
    .resolve()
    .map_err(io::Error::other)?;
    let (page, tail, prefix) = read::projection_page_with_budget_and_prefix(
        projection,
        header.tool_name,
        &request,
        page_budget,
        tail_budget,
        budget,
        cancel,
    )
    .await?;
    let cell_status = extract_cell_status_prefix(&prefix);
    Ok((page, tail, cell_status))
}

const CELL_STATUS_PREFIX_BYTES: usize = crate::read::page::STREAM_PREFIX_CAPTURE_BYTES;

async fn mixed_media_parts(
    projection: &JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Option<JsonSource>> {
    let fields = json::fields(projection, &["kind", "parts"], budget.clone()).await?;
    let kind = fields[0]
        .as_ref()
        .ok_or_else(|| invalid("missing projection kind"))?
        .text()?;
    if !json::text_eq(&kind, "content", budget.clone()).await? {
        return Ok(None);
    }
    let parts = fields[1]
        .as_ref()
        .ok_or_else(|| invalid("missing projection parts"))?;
    let mut cursor = ArrayCursor::open(parts.source.clone(), budget.clone()).await?;
    while let Some(part) = cursor.next().await? {
        let part_kind = json::field(&part.source, &["kind"], budget.clone())
            .await?
            .ok_or_else(|| invalid("missing projection part kind"))?
            .text()?;
        if json::text_eq(&part_kind, "artifact", budget.clone()).await?
            || json::text_eq(&part_kind, "audio", budget.clone()).await?
            || json::text_eq(&part_kind, "video", budget.clone()).await?
        {
            return Ok(Some(parts.source.clone()));
        }
    }
    Ok(None)
}

async fn prepare_streaming_mixed_content(
    tool_name: &str,
    resource_ref: String,
    projection: JsonSource,
    parts_source: JsonSource,
    limit: usize,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Option<DurableToolProjection>> {
    let mut total_text_chars = 0u64;
    let mut cursor = ArrayCursor::open(parts_source.clone(), budget.clone()).await?;
    while let Some(part) = cursor.next().await? {
        let fields = json::fields(&part.source, &["kind", "text"], budget.clone()).await?;
        let part_kind = fields[0]
            .as_ref()
            .ok_or_else(|| invalid("missing projection part kind"))?
            .text()?;
        if json::text_eq(&part_kind, "text", budget.clone()).await? {
            let text_val = fields[1]
                .as_ref()
                .ok_or_else(|| invalid("missing text part content"))?;
            let bytes = pull::text::bytes(text_val.text()?, budget.clone());
            let mut reader = bytes.open(budget.clone());
            let mut buffer = budget.allocate(32 * 1024).await?;
            loop {
                let read = reader.read_chunk(buffer).await?;
                let mut ignored_bytes = 0u64;
                record_size(
                    &read.buffer.as_ref()[..read.bytes_read],
                    &mut ignored_bytes,
                    &mut total_text_chars,
                )?;
                buffer = read.buffer;
                if read.eof {
                    break;
                }
            }
        }
    }
    if total_text_chars <= limit as u64 {
        return Ok(None);
    }

    let mut original_bytes = 0u64;
    let mut ignored_chars = 0u64;
    scan_source(projection_source(projection), budget.clone(), |bytes| {
        record_size(bytes, &mut original_bytes, &mut ignored_chars)
    })
    .await?;

    let mut acc = BoundedTextAccumulator::for_json_notice(limit);
    let mut bounded_parts = Vec::new();
    let mut seen_text = false;
    let mut first_part = true;
    let mut first_part_prefix = String::new();
    let mut cursor = ArrayCursor::open(parts_source, budget.clone()).await?;
    while let Some(part) = cursor.next().await? {
        let is_first_part = first_part;
        first_part = false;
        let fields = json::fields(&part.source, &["kind", "text"], budget.clone()).await?;
        let part_kind = fields[0]
            .as_ref()
            .ok_or_else(|| invalid("missing projection part kind"))?
            .text()?;
        if json::text_eq(&part_kind, "text", budget.clone()).await? {
            if seen_text {
                acc.push_separator();
            }
            seen_text = true;
            let text_val = fields[1]
                .as_ref()
                .ok_or_else(|| invalid("missing text part content"))?;
            let bytes = pull::text::bytes(text_val.text()?, budget.clone());
            let mut reader = bytes.open(budget.clone());
            let mut buffer = budget.allocate(32 * 1024).await?;
            let mut pending = Vec::new();
            let mut kept = String::new();
            loop {
                let read = reader.read_chunk(buffer).await?;
                if read.bytes_read > 0 {
                    pending.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                    let end = match std::str::from_utf8(&pending) {
                        Ok(_) => pending.len(),
                        Err(error) if error.error_len().is_none() => error.valid_up_to(),
                        Err(_) => return Err(invalid("invalid UTF-8 in text projection part")),
                    };
                    let chunk = std::str::from_utf8(&pending[..end])
                        .map_err(|_| invalid("invalid UTF-8 in text projection part"))?;
                    if is_first_part && first_part_prefix.len() < CELL_STATUS_PREFIX_BYTES {
                        for ch in chunk.chars() {
                            if first_part_prefix.len() + ch.len_utf8() > CELL_STATUS_PREFIX_BYTES {
                                break;
                            }
                            first_part_prefix.push(ch);
                        }
                    }
                    acc.push_chunk(chunk, &mut kept);
                    pending.drain(..end);
                }
                buffer = read.buffer;
                if read.eof {
                    break;
                }
            }
            if !pending.is_empty() {
                return Err(invalid("incomplete UTF-8 in text projection part"));
            }
            if !kept.is_empty() {
                bounded_parts.push(ProjectionPart::Text { text: kept });
            }
        } else {
            let raw =
                collect_bounded(part.source.into_bytes(), &budget, MAX_MEDIA_PART_BYTES).await?;
            let media_part: ProjectionPart =
                serde_json::from_slice(&raw).map_err(io::Error::other)?;
            bounded_parts.push(media_part);
        }
    }
    let cell_status = extract_cell_status_prefix(&first_part_prefix);
    let tail = acc.finish_tail();
    let notice = mixed_archive_notice_text(
        tool_name,
        resource_ref,
        original_bytes,
        cell_status.as_ref(),
        tail.as_deref(),
    )
    .map_err(invalid)?;
    bounded_parts.push(ProjectionPart::Text { text: notice });
    Ok(Some(DurableToolProjection::Content {
        parts: bounded_parts,
    }))
}

async fn collect_bounded(
    source: pull::SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    maximum: usize,
) -> io::Result<Vec<u8>> {
    let mut reader = source.open(budget.clone());
    let mut buffer = budget.allocate(16 * 1024).await?;
    let mut out = Vec::new();
    loop {
        let read = reader.read_chunk(buffer).await?;
        if out.len() + read.bytes_read > maximum {
            return Err(invalid("media projection part exceeds bounded size"));
        }
        out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            return Ok(out);
        }
    }
}

fn record_size(bytes: &[u8], original_bytes: &mut u64, chars: &mut u64) -> io::Result<()> {
    *original_bytes = original_bytes
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| invalid("archive byte count overflow"))?;
    let units: u64 = bytes
        .iter()
        .map(|byte| {
            if *byte & 0xc0 == 0x80 {
                0
            } else if *byte >= 0xf0 {
                2
            } else {
                1
            }
        })
        .sum();
    *chars = chars
        .checked_add(units)
        .ok_or_else(|| invalid("archive UTF-16 count overflow"))?;
    Ok(())
}

async fn excluded(projection: &JsonSource, budget: Arc<dyn SourceBudget>) -> io::Result<bool> {
    let fields = json::fields(projection, &["kind", "value", "parts"], budget.clone()).await?;
    let kind = fields[0]
        .as_ref()
        .ok_or_else(|| invalid("missing projection kind"))?
        .text()?;
    if json::text_eq(&kind, "json", budget.clone()).await? {
        let value = fields[1]
            .as_ref()
            .ok_or_else(|| invalid("missing projection value"))?;
        if let Some(kind) = json::field(&value.source, &["kind"], budget.clone()).await?
            && kind.kind == json::JsonKind::String
        {
            return json::text_eq(&kind.text()?, "maka.archived_tool_result", budget).await;
        }
    } else if json::text_eq(&kind, "content", budget.clone()).await? {
        let parts = fields[2]
            .as_ref()
            .ok_or_else(|| invalid("missing projection parts"))?;
        let mut cursor = ArrayCursor::open(parts.source.clone(), budget.clone()).await?;
        while let Some(part) = cursor.next().await? {
            let kind = json::field(&part.source, &["kind"], budget.clone())
                .await?
                .ok_or_else(|| invalid("missing projection part kind"))?
                .text()?;
            if json::text_eq(&kind, "artifact", budget.clone()).await?
                || json::text_eq(&kind, "audio", budget.clone()).await?
                || json::text_eq(&kind, "video", budget.clone()).await?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn hash_source(
    source: Arc<dyn ByteSource>,
    budget: Arc<dyn SourceBudget>,
    mut observe: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<String> {
    let mut digest = Sha256::new();
    scan_source(source, budget, |bytes| {
        observe(bytes)?;
        digest.update(bytes);
        Ok(())
    })
    .await?;
    Ok(hex::encode(digest.finalize()))
}

async fn scan_source(
    source: Arc<dyn ByteSource>,
    budget: Arc<dyn SourceBudget>,
    mut observe: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut cursor = source.open(budget.clone());
    let mut buffer = budget.allocate(32 * 1024).await?;
    loop {
        let read = cursor.read_chunk(buffer).await?;
        observe(&read.buffer.as_ref()[..read.bytes_read])?;
        buffer = read.buffer;
        if read.eof {
            return Ok(());
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
