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

//! Read the original scoped BLOB through the shared pull-JSON source adapters.
use super::*;
use maka_agent_facts::attachment::StorageRef;
use maka_agent_facts::model::prompt_source::source::{
    self as pull, ChargedBuffer, JsonSource, SourceBudget, SourceBytes,
    json::{self, JsonKind, JsonValue},
};
use maka_agent_state::session_history::tool_result_source::{
    ToolProjectionSource, ToolResultFields, ToolResultReader, ToolResultSource,
};
use std::{io, sync::Arc};
use tokio_util::sync::CancellationToken;

struct FieldSource {
    format: wire::SourceFormat,
    bytes: SourceBytes,
}

impl FieldSource {
    fn new(format: wire::SourceFormat, bytes: SourceBytes) -> Self {
        Self { format, bytes }
    }
}

const SOURCE_BUDGET_LIMIT_BYTES: usize = 2 * 1024 * 1024;

struct Budget {
    sem: Arc<tokio::sync::Semaphore>,
}

impl SourceBudget for Budget {
    fn allocate(&self, minimum: usize) -> pull::Allocate<'_> {
        let sem = self.sem.clone();
        Box::pin(async move {
            let count = u32::try_from(minimum).map_err(io::Error::other)?;
            let permit = sem
                .try_acquire_many_owned(count)
                .map_err(|_| io::Error::other("history source work budget exhausted"))?;
            Ok(ChargedBuffer::new(vec![0; minimum], permit))
        })
    }
}
async fn required(
    source: &JsonSource,
    path: &[&str],
    budget: &Arc<dyn SourceBudget>,
) -> Result<JsonValue, String> {
    json::field(source, path, budget.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or("agent_history_field_invalid".into())
}
async fn small<T: DeserializeOwned>(
    value: JsonValue,
    budget: &Arc<dyn SourceBudget>,
) -> Result<T, String> {
    let bytes = collect(value.source.into_bytes(), budget, 1024).await?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
async fn collect(
    source: SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    maximum: usize,
) -> Result<Vec<u8>, String> {
    let mut reader = source.open(budget.clone());
    let mut buffer = budget
        .allocate(32 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    loop {
        let read = reader.read_chunk(buffer).await.map_err(|e| e.to_string())?;
        if bytes.len() + read.bytes_read > maximum {
            return Err("agent_history_descriptor_too_large".into());
        }
        bytes.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            return Ok(bytes);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Source reading binds immutable content identity, presentation mode, cancellation and source budget"
)]
async fn content_source(
    data: &data::DataSource,
    run: RunId,
    fact: &Fact,
    reference: &ContentRef,
    path: Option<&[wire::SourceSegment]>,
    display: bool,
    stop: &CancellationToken,
    budget: &Arc<dyn SourceBudget>,
) -> Result<FieldSource, String> {
    let reader = data::tool_reader(data, run, stop);
    if matches!(
        fact,
        Fact::Cell {
            event: maka_agent_facts::cells::CellEvent::Started { .. }
        }
    ) {
        if path.is_some_and(|path| !path.is_empty()) {
            return Err("agent_history_path_invalid".into());
        }
        return Ok(FieldSource::new(
            wire::SourceFormat::Text,
            reader
                .source(reference)
                .await
                .map_err(|e| e.to_string())?
                .into_bytes(),
        ));
    }
    let selected = reader
        .result(fact, reference, budget.clone())
        .await
        .map_err(|error| error.to_string())?;
    let source = result_value(
        selected,
        display,
        matches!(
            fact,
            Fact::Cell {
                event: maka_agent_facts::cells::CellEvent::LocalChildReturned { .. }
                    | maka_agent_facts::cells::CellEvent::ChildResultRecorded { .. }
            }
        ),
        budget,
    )
    .await?;
    selected_json(source, path, budget).await
}

pub(super) async fn result_value(
    selected: maka_agent_state::session_history::tool_result_source::ToolResultSource,
    display: bool,
    optional_projection: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<JsonSource, String> {
    use maka_agent_state::session_history::tool_result_source::{
        unwrap_operation_reply, unwrap_operation_result,
    };
    match selected {
        ToolResultSource::OperationReply { reply, result } => {
            return if display {
                match result {
                    Some(result) => unwrap_operation_result(&result, budget.clone()).await,
                    None => unwrap_operation_reply(&reply, budget.clone()).await,
                }
                .map_err(|error| error.to_string())
            } else {
                Ok(reply)
            };
        }
        ToolResultSource::Direct(source) | ToolResultSource::Provider(source) => return Ok(source),
        _ => {}
    }
    let fields = selected
        .fields(budget.clone())
        .await
        .map_err(|error| error.to_string())?
        .expect("returned result");
    if display {
        match fields
            .projection(budget.clone())
            .await
            .map_err(|error| error.to_string())?
        {
            Some(ToolProjectionSource::Text(value)) => return Ok(value.source),
            Some(ToolProjectionSource::Json(value)) => {
                return value
                    .display_value(budget.clone())
                    .await
                    .map_err(|error| error.to_string());
            }
            Some(ToolProjectionSource::Content(value)) => return Ok(value),
            Some(ToolProjectionSource::Failure) => {
                return Ok(JsonSource::new(SourceBytes::Inline(
                    serde_json::to_vec(
                        maka_agent_facts::tool_output::DURABLE_TOOL_PROJECTION_FAILURE_MESSAGE,
                    )
                    .map_err(|error| error.to_string())?
                    .into(),
                )));
            }
            None if !optional_projection => return Err("agent_history_projection_missing".into()),
            None => {
                return fields
                    .display_value(budget.clone())
                    .await
                    .map_err(|error| error.to_string());
            }
        }
    }
    fields
        .value(budget.clone())
        .await
        .map_err(|error| error.to_string())
}

async fn selected_json(
    source: JsonSource,
    path: Option<&[wire::SourceSegment]>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<FieldSource, String> {
    let mut value = json::inspect(&source, budget.clone())
        .await
        .map_err(|e| e.to_string())?;
    for segment in path.unwrap_or_default() {
        value = match segment {
            wire::SourceSegment::Key(key) => {
                required(&value.source, &[key.as_str()], budget).await?
            }
            wire::SourceSegment::Index(index) => {
                if value.kind != JsonKind::Array {
                    return Err("agent_history_path_invalid".into());
                }
                let mut cursor = json::ArrayCursor::open(value.source, budget.clone())
                    .await
                    .map_err(|e| e.to_string())?;
                let mut selected = None;
                for _ in 0..=*index {
                    selected = cursor.next().await.map_err(|e| e.to_string())?;
                    if selected.is_none() {
                        break;
                    }
                }
                selected.ok_or("agent_history_path_invalid")?
            }
        };
    }
    let (format, bytes) = if value.kind == JsonKind::String {
        (
            wire::SourceFormat::Text,
            pull::text::bytes(value.text().map_err(|e| e.to_string())?, budget.clone()),
        )
    } else {
        (wire::SourceFormat::Json, value.source.into_bytes())
    };
    Ok(FieldSource::new(format, bytes))
}

pub(super) async fn write_sanitized_bytes(
    writer: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    bytes: &[u8],
    stop: &CancellationToken,
) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut sanitized = Vec::new();
    for chunk in bytes.chunks(32 * 1024) {
        let chunk = if chunk.contains(&0) {
            sanitized.clear();
            sanitized.extend(
                chunk
                    .iter()
                    .map(|&byte| if byte == 0 { b'?' } else { byte }),
            );
            sanitized.as_slice()
        } else {
            chunk
        };
        tokio::select! {
            biased;
            () = stop.cancelled() => return Err("agent_history_cancelled".into()),
            result = writer.write_all(chunk) => result.map_err(|e| e.to_string())?,
        }
    }
    Ok(())
}

pub(super) async fn write_json(
    value: Value,
    writer: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    stop: &CancellationToken,
) -> Result<(), String> {
    struct Chunks {
        send: tokio::sync::mpsc::Sender<Vec<u8>>,
        buffer: Vec<u8>,
    }
    impl io::Write for Chunks {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let count = bytes.len().min(32 * 1024 - self.buffer.len());
            self.buffer.extend_from_slice(&bytes[..count]);
            if self.buffer.len() == 32 * 1024 {
                io::Write::flush(self)?;
            }
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            if !self.buffer.is_empty() {
                let bytes = std::mem::replace(&mut self.buffer, Vec::with_capacity(32 * 1024));
                self.send.blocking_send(bytes).map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "history sink closed")
                })?;
            }
            Ok(())
        }
    }
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    let worker = tokio::task::spawn_blocking(move || {
        let mut chunks = Chunks {
            send,
            buffer: Vec::with_capacity(32 * 1024),
        };
        serde_json::to_writer(&mut chunks, &value).map_err(|e| e.to_string())?;
        io::Write::flush(&mut chunks).map_err(|e| e.to_string())
    });
    let written = async {
        loop {
            let chunk = tokio::select! {
                biased;
                () = stop.cancelled() => return Err("agent_history_cancelled".to_owned()),
                chunk = receive.recv() => chunk,
            };
            let Some(chunk) = chunk else {
                return Ok(());
            };
            write_sanitized_bytes(writer, &chunk, stop).await?;
        }
    }
    .await;
    drop(receive);
    let encoded = worker.await.map_err(|e| e.to_string())?;
    written?;
    encoded
}

async fn read_window(
    bytes: SourceBytes,
    format: wire::SourceFormat,
    position: wire::SourcePosition,
    limit: usize,
    budget: &Arc<dyn SourceBudget>,
) -> Result<source::RenderedExcerpt, String> {
    if let Some(total) = bytes.len() {
        let (start, end) = super::source::resolve_range(position, total, limit)?;
        let slice = bytes.slice(start..end).map_err(|e| e.to_string())?;
        let selected = collect(slice, budget, limit).await?;
        return super::source::finish(format, start, total, selected, position);
    }
    let mut cursor = bytes.open(budget.clone());
    let mut buffer = budget
        .allocate(32 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    match position {
        wire::SourcePosition::Tail => {
            let mut tail = super::source::TailWindow::new(limit);
            loop {
                let read = cursor.read_chunk(buffer).await.map_err(|e| e.to_string())?;
                tail.write_all(&read.buffer.as_ref()[..read.bytes_read])
                    .map_err(|e| e.to_string())?;
                buffer = read.buffer;
                if read.eof {
                    break;
                }
            }
            let total = tail.total;
            let start = total.saturating_sub(limit as u64);
            super::source::finish(format, start, total, tail.into_bytes(), position)
        }
        wire::SourcePosition::Start
        | wire::SourcePosition::After { .. }
        | wire::SourcePosition::Before { .. } => {
            let (start, end, check_offset) = match position {
                wire::SourcePosition::Start => (0, limit as u64, None),
                wire::SourcePosition::After { offset } => {
                    (offset, offset.saturating_add(limit as u64), Some(offset))
                }
                wire::SourcePosition::Before { offset } => {
                    (offset.saturating_sub(limit as u64), offset, Some(offset))
                }
                wire::SourcePosition::Tail => unreachable!(),
            };
            let mut window = super::source::Window::new(start, end);
            loop {
                let read = cursor.read_chunk(buffer).await.map_err(|e| e.to_string())?;
                window
                    .write_all(&read.buffer.as_ref()[..read.bytes_read])
                    .map_err(|e| e.to_string())?;
                buffer = read.buffer;
                if read.eof {
                    break;
                }
            }
            let total = window.total;
            if check_offset.is_some_and(|offset| offset > total) {
                return Err("agent_cursor_invalid".into());
            }
            super::source::finish(format, start, total, window.bytes, position)
        }
    }
}
async fn measure(
    source: &SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<u64, String> {
    if let Some(length) = source.len() {
        return Ok(length);
    }
    let mut cursor = source.open(budget.clone());
    let mut buffer = budget
        .allocate(32 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let mut total = 0;
    loop {
        if stop.is_cancelled() {
            return Err("agent_observation_cancelled".into());
        }
        let read = cursor.read_chunk(buffer).await.map_err(|e| e.to_string())?;
        total += read.bytes_read as u64;
        buffer = read.buffer;
        if read.eof {
            return Ok(total);
        }
    }
}

pub(super) fn budget() -> Arc<dyn SourceBudget> {
    Arc::new(Budget {
        sem: Arc::new(tokio::sync::Semaphore::new(SOURCE_BUDGET_LIMIT_BYTES)),
    })
}

async fn returned_source(
    data: &data::DataSource,
    item: &HistoryItem,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<Option<ToolResultFields>, String> {
    let Some(reference) = returned_reference(item) else {
        return Ok(None);
    };
    let source = data::tool_reader(data, item.recorded.run, stop)
        .result(&item.recorded.fact, reference, budget.clone())
        .await
        .map_err(|error| error.to_string())?;
    source
        .fields(budget.clone())
        .await
        .map_err(|error| error.to_string())
}

fn returned_reference(item: &HistoryItem) -> Option<&ContentRef> {
    let reference = match &item.recorded.fact {
        Fact::LocalToolReturned { result, .. }
        | Fact::HostToolResultRecorded { result, .. }
        | Fact::ToolResultAccepted { result, .. } => result,
        Fact::ExternalEffect {
            event: maka_agent_facts::external_effects::ExternalEffectEvent::Returned { output, .. },
        } => output,
        Fact::Cell {
            event:
                maka_agent_facts::cells::CellEvent::LocalChildReturned { result, .. }
                | maka_agent_facts::cells::CellEvent::ChildResultRecorded { result, .. },
        } => result,
        _ => return None,
    };
    Some(reference)
}

pub(super) async fn external_result_metadata(
    data: &data::DataSource,
    item: &HistoryItem,
    reference: &ContentRef,
    stop: &CancellationToken,
) -> Result<(bool, maka_agent_facts::tool_call::ToolSettlement), String> {
    use maka_agent_facts::tool_call::ToolSettlement;
    if let data::DataSource::Live { history, cut } = data {
        let metadata = history
            .tool_result_metadata(cut, item.sequence)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("agent_history_external_return_metadata_missing")?;
        return Ok((
            metadata.is_error,
            metadata
                .external_settlement
                .ok_or("agent_history_external_return_codec_invalid")?,
        ));
    }
    let budget = budget();
    let body = data::tool_reader(data, item.recorded.run, stop)
        .source(reference)
        .await
        .map_err(|error| error.to_string())?;
    let kind: String = small(required(&body, &["kind"], &budget).await?, &budget).await?;
    match kind.as_str() {
        "output" => Ok((
            small(required(&body, &["is_error"], &budget).await?, &budget).await?,
            ToolSettlement::Returned,
        )),
        "failure" => Ok((
            true,
            small(required(&body, &["settlement"], &budget).await?, &budget).await?,
        )),
        _ => Err("agent_history_external_return_codec_invalid".into()),
    }
}

pub(super) async fn media_metadata_from(
    data: &data::DataSource,
    item: &HistoryItem,
    stop: &CancellationToken,
) -> Result<Option<(bool, u32, bool)>, String> {
    if let data::DataSource::Live { history, cut } = data {
        if returned_reference(item).is_none() {
            return Ok(None);
        }
        return history
            .tool_result_metadata(cut, item.sequence)
            .await
            .map(|metadata| metadata.map(|m| (m.image, m.images, m.is_error)))
            .map_err(|error| error.to_string());
    }
    // Keep snapshot decoding off the stack of every live history row projection.
    Box::pin(async {
        let budget = budget();
        let Some(source) = returned_source(data, item, &budget, stop).await? else {
            return Ok(None);
        };
        let optional_projection = matches!(item.recorded.fact, Fact::Cell { .. });
        media_metadata_value(&source, optional_projection, &budget)
            .await
            .map(Some)
    })
    .await
}
async fn media_metadata_value(
    source: &ToolResultFields,
    optional_projection: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(bool, u32, bool), String> {
    let is_error = source
        .is_error(budget.clone())
        .await
        .map_err(|error| error.to_string())?;
    let mut inline_image = inline_image_reference(source, budget).await?;
    let mut images = 0u32;
    match source
        .projection(budget.clone())
        .await
        .map_err(|error| error.to_string())?
    {
        Some(ToolProjectionSource::Content(parts)) => {
            let mut cursor = json::ArrayCursor::open(parts, budget.clone())
                .await
                .map_err(|e| e.to_string())?;
            while let Some(part) = cursor.next().await.map_err(|e| e.to_string())? {
                let kind: String =
                    small(required(&part.source, &["kind"], budget).await?, budget).await?;
                if kind == "artifact" {
                    images = images.checked_add(1).ok_or("agent_image_count_overflow")?;
                    if let Some(inline) = &inline_image {
                        let projected: StorageRef = small(
                            required(&part.source, &["image", "ref"], budget).await?,
                            budget,
                        )
                        .await?;
                        if inline == &projected {
                            inline_image = None;
                        }
                    }
                }
            }
        }
        None if !optional_projection => return Err("agent_history_projection_missing".into()),
        _ => {}
    }
    Ok((inline_image.is_some(), images, is_error))
}

pub(super) async fn image_reference_from(
    data: &data::DataSource,
    item: &HistoryItem,
    index: Option<u32>,
    stop: &CancellationToken,
) -> Result<maka_agent_facts::attachment::StorageRef, String> {
    let budget = budget();
    let source = returned_source(data, item, &budget, stop)
        .await?
        .ok_or("agent_image_source_invalid")?;
    image_reference_value(&source, index, &budget).await
}
async fn image_reference_value(
    source: &ToolResultFields,
    index: Option<u32>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<maka_agent_facts::attachment::StorageRef, String> {
    if let Some(mut index) = index {
        let Some(ToolProjectionSource::Content(parts)) = source
            .projection(budget.clone())
            .await
            .map_err(|error| error.to_string())?
        else {
            return Err("agent_image_source_invalid".into());
        };
        let mut cursor = json::ArrayCursor::open(parts, budget.clone())
            .await
            .map_err(|e| e.to_string())?;
        while let Some(part) = cursor.next().await.map_err(|e| e.to_string())? {
            let kind: String =
                small(required(&part.source, &["kind"], budget).await?, budget).await?;
            if kind == "artifact" {
                if index == 0 {
                    return small(
                        required(&part.source, &["image", "ref"], budget).await?,
                        budget,
                    )
                    .await;
                }
                index -= 1;
            }
        }
        Err("agent_image_source_invalid".into())
    } else {
        inline_image_reference(source, budget)
            .await?
            .ok_or_else(|| "agent_image_source_invalid".into())
    }
}

async fn inline_image_reference(
    source: &ToolResultFields,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<StorageRef>, String> {
    let Some(output) = source.inline_output() else {
        return Ok(None);
    };
    let format: String = small(required(output, &["format"], budget).await?, budget).await?;
    if format != "image" {
        return Ok(None);
    }
    small(required(output, &["value", "ref"], budget).await?, budget)
        .await
        .map(Some)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Field reading binds the exact history item, path, presentation mode, cancellation and source budget"
)]
async fn field_source(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    field: &projection::Field,
    path: Option<&[wire::SourceSegment]>,
    display: bool,
    raw: bool,
    stop: &CancellationToken,
    budget: &Arc<dyn SourceBudget>,
) -> Result<FieldSource, String> {
    use maka_agent_state::session_history::source_tree::SourceItem;
    match (field, item, data) {
        (projection::Field::Receipt(reply), SourceItem::Canonical(item), _) => {
            let reader = data::tool_reader(data, item.recorded.run, stop);
            let receipt = if display {
                reader.operation_reply_display(reply, budget.clone()).await
            } else {
                reader.operation_reply(reply, budget.clone()).await
            }
            .map_err(|error| error.to_string())?;
            selected_json(receipt, path, budget).await
        }
        (
            projection::Field::CellChildReceipt {
                cell,
                operation,
                reply,
            },
            SourceItem::Canonical(item),
            _,
        ) => {
            let receipt = data::tool_reader(data, item.recorded.run, stop)
                .cell_child_receipt(*cell, *operation, reply, budget.clone())
                .await
                .map_err(|error| error.to_string())?;
            selected_json(receipt, path, budget).await
        }
        (projection::Field::Content(reference), SourceItem::Canonical(item), _) => {
            content_source(
                data,
                item.recorded.run,
                &item.recorded.fact,
                reference,
                path,
                display,
                stop,
                budget,
            )
            .await
        }
        (
            projection::Field::Imported {
                reference,
                selectors,
                returned,
            },
            SourceItem::Imported {
                message_ordinal, ..
            },
            data::DataSource::Snapshot(snapshot),
        ) => {
            let mut source = ToolResultReader::imported(snapshot, *message_ordinal, stop)
                .source(reference)
                .await
                .map_err(|error| error.to_string())?;
            if raw {
                if path.is_some_and(|path| !path.is_empty()) {
                    return Err("agent_history_path_invalid".into());
                }
                return Ok(FieldSource::new(
                    wire::SourceFormat::Text,
                    source.into_bytes(),
                ));
            }
            if !selectors.is_empty() {
                let keys: Vec<_> = selectors.iter().map(String::as_str).collect();
                source = required(&source, &keys, budget).await?.source;
            }
            if *returned {
                source = result_value(
                    ToolResultReader::returned(source, budget.clone())
                        .await
                        .map_err(|error| error.to_string())?,
                    display,
                    false,
                    budget,
                )
                .await?;
            }
            selected_json(source, path, budget).await
        }
        _ => Err("agent_history_field_source_mismatch".into()),
    }
}
#[expect(
    clippy::too_many_arguments,
    reason = "Excerpt reading binds the exact item, path, cursor, presentation mode and cancellation"
)]
pub(super) async fn field_excerpt(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    field: &projection::Field,
    path: Option<&[wire::SourceSegment]>,
    position: wire::SourcePosition,
    limit: usize,
    display: bool,
    raw: bool,
    stop: &CancellationToken,
) -> Result<source::RenderedExcerpt, String> {
    if matches!(
        field,
        projection::Field::Text(_) | projection::Field::Json(_)
    ) {
        return source::excerpt_ref(field, path, position, limit);
    }
    let budget = budget();
    let source = field_source(data, item, field, path, display, raw, stop, &budget).await?;
    read_window(source.bytes, source.format, position, limit, &budget).await
}
pub(super) async fn stream_field(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    field: &projection::Field,
    chunk_limit: usize,
    stop: &CancellationToken,
    on_piece: impl AsyncFnMut(u64, u64, String) -> Result<(), String>,
) -> Result<(), String> {
    let budget = budget();
    let source = field_source(data, item, field, None, true, false, stop, &budget).await?;
    stream_bytes(source.bytes, chunk_limit, &budget, stop, on_piece).await
}

async fn stream_bytes(
    bytes: SourceBytes,
    chunk_limit: usize,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
    mut on_piece: impl AsyncFnMut(u64, u64, String) -> Result<(), String>,
) -> Result<(), String> {
    let total = measure(&bytes, budget, stop).await?;
    if total == 0 {
        return on_piece(0, 0, String::new()).await;
    }
    let mut cursor = bytes.open(budget.clone());
    let mut buffer = budget
        .allocate(32 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let mut pending = Vec::<u8>::with_capacity(chunk_limit + 4);
    let mut offset = 0u64;
    loop {
        if stop.is_cancelled() {
            return Err("agent_observation_cancelled".into());
        }
        let read = cursor.read_chunk(buffer).await.map_err(|e| e.to_string())?;
        pending.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        while pending.len() >= chunk_limit || (read.eof && !pending.is_empty()) {
            let take = pending.len().min(chunk_limit);
            let slice = &pending[..take];
            let valid = match std::str::from_utf8(slice) {
                Ok(_) => take,
                Err(err) if err.error_len().is_none() && (take < pending.len() || !read.eof) => {
                    err.valid_up_to()
                }
                Err(_) => return Err("agent_cursor_invalid".into()),
            };
            if valid == 0 {
                if read.eof {
                    return Err("agent_cursor_invalid".into());
                }
                break;
            }
            let text = String::from_utf8(pending.drain(..valid).collect())
                .map_err(|_| "agent_cursor_invalid".to_owned())?;
            on_piece(offset, total, text).await?;
            offset += valid as u64;
        }
        if read.eof {
            break;
        }
    }
    Ok(())
}

pub(super) async fn write_field(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    field: projection::Field,
    writer: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    stop: &CancellationToken,
) -> Result<(), String> {
    match field {
        projection::Field::Text(body) => {
            for chunk in body.chunks() {
                write_sanitized_bytes(writer, chunk.as_bytes(), stop).await?;
            }
            Ok(())
        }
        projection::Field::Json(value) => write_json(value, writer, stop).await,
        field => {
            let budget = budget();
            let source = field_source(data, item, &field, None, true, false, stop, &budget).await?;
            let mut cursor = source.bytes.open(budget.clone());
            let mut buffer = budget
                .allocate(32 * 1024)
                .await
                .map_err(|error| error.to_string())?;
            loop {
                if stop.is_cancelled() {
                    return Err("agent_history_cancelled".into());
                }
                let read = cursor
                    .read_chunk(buffer)
                    .await
                    .map_err(|error| error.to_string())?;
                write_sanitized_bytes(writer, &read.buffer.as_ref()[..read.bytes_read], stop)
                    .await?;
                buffer = read.buffer;
                if read.eof {
                    return Ok(());
                }
            }
        }
    }
}

async fn imported_returned(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    ordinal: u64,
    field: &projection::Field,
    stop: &CancellationToken,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<ToolResultFields>, String> {
    let projection::Field::Imported {
        reference,
        selectors,
        returned: true,
    } = field
    else {
        return Ok(None);
    };
    let mut source = ToolResultReader::imported(snapshot, ordinal, stop)
        .source(reference)
        .await
        .map_err(|error| error.to_string())?;
    let keys: Vec<_> = selectors.iter().map(String::as_str).collect();
    if !keys.is_empty() {
        source = required(&source, &keys, budget).await?.source;
    }
    let source = ToolResultReader::returned(source, budget.clone())
        .await
        .map_err(|error| error.to_string())?;
    source
        .fields(budget.clone())
        .await
        .map_err(|error| error.to_string())
}
pub(super) async fn imported_media(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    ordinal: u64,
    row: &projection::Row,
    stop: &CancellationToken,
) -> Result<Option<(bool, u32, bool)>, String> {
    let Some((_, field)) = row
        .fields
        .iter()
        .find(|(field, _)| *field == wire::SourceField::Result)
    else {
        return Ok(None);
    };
    let budget = budget();
    let Some(source) = imported_returned(snapshot, ordinal, field, stop, &budget).await? else {
        return Ok(None);
    };
    media_metadata_value(&source, false, &budget)
        .await
        .map(Some)
}
pub(super) async fn selected_image(
    selected: &source::Selected,
    index: Option<u32>,
    stop: &CancellationToken,
) -> Result<maka_agent_facts::attachment::StorageRef, String> {
    use maka_agent_state::session_history::source_tree::SourceItem;
    match (&selected.data, &selected.item) {
        (_, SourceItem::Canonical(item)) => {
            image_reference_from(&selected.data, item, index, stop).await
        }
        (
            data::DataSource::Snapshot(snapshot),
            SourceItem::Imported {
                message_ordinal, ..
            },
        ) => {
            let field = &selected
                .row
                .fields
                .iter()
                .find(|(field, _)| *field == wire::SourceField::Result)
                .ok_or("agent_image_source_invalid")?
                .1;
            let budget = budget();
            let source = imported_returned(snapshot, *message_ordinal, field, stop, &budget)
                .await?
                .ok_or("agent_image_source_invalid")?;
            image_reference_value(&source, index, &budget).await
        }
        _ => Err("agent_image_source_invalid".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::model::prompt_source::source::{ByteCursor, ByteSource};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::bytes::Bytes;

    struct CountingUnknownLen {
        inner: SourceBytes,
        opens: Arc<AtomicUsize>,
    }

    impl ByteSource for CountingUnknownLen {
        fn len(&self) -> Option<u64> {
            None
        }
        fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            self.inner.open(budget)
        }
    }

    #[tokio::test]
    async fn read_window_scans_unknown_length_streams_once_across_all_positions() {
        // Build > 64 KiB payload with multi-byte UTF-8 straddling 32 KiB read buffers.
        let mut payload = "a".repeat(32 * 1024 - 2);
        payload.push_str("你好世界😀");
        payload.push_str(&"b".repeat(32 * 1024));
        payload.push_str("尾端🚀");
        let total = payload.len() as u64;
        let budget = budget();

        let run = |position: wire::SourcePosition, limit: usize| {
            let bytes = Bytes::from(payload.clone().into_bytes());
            let budget = budget.clone();
            async move {
                let opens = Arc::new(AtomicUsize::new(0));
                let unknown = SourceBytes::Source(Arc::new(CountingUnknownLen {
                    inner: SourceBytes::Inline(bytes.clone()),
                    opens: opens.clone(),
                }));
                let known = SourceBytes::Inline(bytes);
                let got =
                    read_window(unknown, wire::SourceFormat::Text, position, limit, &budget).await;
                let expected =
                    read_window(known, wire::SourceFormat::Text, position, limit, &budget).await;
                assert_eq!(
                    opens.load(Ordering::SeqCst),
                    1,
                    "unknown-length stream must be opened once for {position:?}"
                );
                assert_eq!(got.is_ok(), expected.is_ok(), "mismatch for {position:?}");
                if let (Ok(g), Ok(e)) = (got, expected) {
                    assert_eq!(g.offset, e.offset);
                    assert_eq!(g.total, e.total);
                    assert_eq!(g.text, e.text);
                }
            }
        };

        run(wire::SourcePosition::Start, 32 * 1024).await;
        run(
            wire::SourcePosition::After {
                offset: 32 * 1024 - 2,
            },
            16,
        )
        .await;
        run(wire::SourcePosition::After { offset: total }, 16).await;
        run(wire::SourcePosition::After { offset: total + 1 }, 16).await;
        run(
            wire::SourcePosition::Before {
                offset: 32 * 1024 + 5,
            },
            20,
        )
        .await;
        run(wire::SourcePosition::Before { offset: total + 1 }, 20).await;
        run(wire::SourcePosition::Tail, 15).await;
        run(wire::SourcePosition::Tail, 0).await;
    }

    #[tokio::test]
    async fn stream_bytes_splits_multibyte_utf8_cleanly_and_honors_cancellation() {
        let mut payload = "a".repeat(32 * 1024 - 2);
        payload.push_str("你好世界😀");
        payload.push_str(&"b".repeat(32 * 1024));
        payload.push_str("尾端🚀");
        let budget = budget();
        let opens = Arc::new(AtomicUsize::new(0));
        let unknown = SourceBytes::Source(Arc::new(CountingUnknownLen {
            inner: SourceBytes::Inline(Bytes::from(payload.clone().into_bytes())),
            opens: opens.clone(),
        }));
        let stop = CancellationToken::new();
        let mut joined = String::new();
        let mut expected_offset = 0u64;
        let mut chunks = 0usize;
        stream_bytes(
            unknown,
            32 * 1024,
            &budget,
            &stop,
            async |offset, total, text| {
                assert_eq!(offset, expected_offset);
                assert_eq!(total, payload.len() as u64);
                expected_offset += text.len() as u64;
                joined.push_str(&text);
                chunks += 1;
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(chunks >= 3);
        assert_eq!(joined, payload);
        assert_eq!(expected_offset, payload.len() as u64);
        assert_eq!(opens.load(Ordering::SeqCst), 2);

        // Cancelled token aborts before scanning an unknown-length stream.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = stream_bytes(
            SourceBytes::Source(Arc::new(CountingUnknownLen {
                inner: SourceBytes::Inline(Bytes::from(payload.into_bytes())),
                opens: Arc::new(AtomicUsize::new(0)),
            })),
            32 * 1024,
            &budget,
            &cancelled,
            async |_, _, _| Ok(()),
        )
        .await
        .unwrap_err();
        assert_eq!(err, "agent_observation_cancelled");
    }
}
