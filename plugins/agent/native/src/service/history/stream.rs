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
    #[cfg(test)]
    peak: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl SourceBudget for Budget {
    fn allocate(&self, minimum: usize) -> pull::Allocate<'_> {
        #[cfg(test)]
        let peak = self.peak.clone();
        let sem = self.sem.clone();
        Box::pin(async move {
            let count = u32::try_from(minimum).map_err(io::Error::other)?;
            let permit = sem
                .clone()
                .try_acquire_many_owned(count)
                .map_err(|_| io::Error::other("history source work budget exhausted"))?;
            #[cfg(test)]
            if let Some(peak) = peak {
                let in_use = SOURCE_BUDGET_LIMIT_BYTES.saturating_sub(sem.available_permits());
                peak.fetch_max(in_use, std::sync::atomic::Ordering::SeqCst);
            }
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
        #[cfg(test)]
        peak: None,
    })
}

struct ClassifyBudget {
    budget: Arc<dyn SourceBudget>,
    #[cfg(test)]
    peak: Arc<std::sync::atomic::AtomicUsize>,
}

impl ClassifyBudget {
    fn new() -> Self {
        #[cfg(test)]
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let budget: Arc<dyn SourceBudget> = Arc::new(Budget {
            sem: Arc::new(tokio::sync::Semaphore::new(SOURCE_BUDGET_LIMIT_BYTES)),
            #[cfg(test)]
            peak: Some(peak.clone()),
        });
        Self {
            budget,
            #[cfg(test)]
            peak,
        }
    }

    #[cfg(test)]
    fn peak_bytes(&self) -> usize {
        self.peak.load(std::sync::atomic::Ordering::SeqCst)
    }
}

pub(super) struct ExcludedToolResultClassification {
    pub(super) action: super::ExcludedToolResultAction,
    #[cfg(test)]
    pub(super) peak_budget_bytes: usize,
}

/// Streaming RFC 8259 JSON probe matching `maka_agent_state::recall::is_manage_memory_json`
/// without materializing arbitrary fields (such as multi-megabyte `entries` arrays).
struct ManageMemoryJsonProbe(bool);

impl<'de> serde::Deserialize<'de> for ManageMemoryJsonProbe {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoolPresence(bool);
        impl<'de> serde::Deserialize<'de> for BoolPresence {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct BoolVisitor;
                impl<'de> serde::de::Visitor<'de> for BoolVisitor {
                    type Value = BoolPresence;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("any JSON value")
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                        Ok(BoolPresence(true))
                    }
                    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                        Ok(BoolPresence(false))
                    }
                    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                        Ok(BoolPresence(false))
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                        Ok(BoolPresence(false))
                    }
                    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                        Ok(BoolPresence(false))
                    }
                    fn visit_unit<E>(self) -> Result<Self::Value, E> {
                        Ok(BoolPresence(false))
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> Result<Self::Value, A::Error> {
                        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                        Ok(BoolPresence(false))
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut map: A,
                    ) -> Result<Self::Value, A::Error> {
                        while map
                            .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                            .is_some()
                        {}
                        Ok(BoolPresence(false))
                    }
                }
                deserializer.deserialize_any(BoolVisitor)
            }
        }

        struct U64Presence(bool);
        impl<'de> serde::Deserialize<'de> for U64Presence {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct U64Visitor;
                impl<'de> serde::de::Visitor<'de> for U64Visitor {
                    type Value = U64Presence;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("any JSON value")
                    }
                    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                        Ok(U64Presence(true))
                    }
                    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                        Ok(U64Presence(v >= 0))
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                        Ok(U64Presence(false))
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                        Ok(U64Presence(false))
                    }
                    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                        Ok(U64Presence(false))
                    }
                    fn visit_unit<E>(self) -> Result<Self::Value, E> {
                        Ok(U64Presence(false))
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> Result<Self::Value, A::Error> {
                        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                        Ok(U64Presence(false))
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut map: A,
                    ) -> Result<Self::Value, A::Error> {
                        while map
                            .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                            .is_some()
                        {}
                        Ok(U64Presence(false))
                    }
                }
                deserializer.deserialize_any(U64Visitor)
            }
        }

        struct CountsProbe(bool);
        impl<'de> serde::Deserialize<'de> for CountsProbe {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct CountsVisitor;
                impl<'de> serde::de::Visitor<'de> for CountsVisitor {
                    type Value = CountsProbe;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("any JSON value")
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                        Ok(CountsProbe(false))
                    }
                    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                        Ok(CountsProbe(false))
                    }
                    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                        Ok(CountsProbe(false))
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                        Ok(CountsProbe(false))
                    }
                    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                        Ok(CountsProbe(false))
                    }
                    fn visit_unit<E>(self) -> Result<Self::Value, E> {
                        Ok(CountsProbe(false))
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> Result<Self::Value, A::Error> {
                        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                        Ok(CountsProbe(false))
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut map: A,
                    ) -> Result<Self::Value, A::Error> {
                        let mut has_max_pinned = false;
                        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                            if key == "maxPinned" {
                                has_max_pinned = map.next_value::<U64Presence>()?.0;
                            } else {
                                let _ = map.next_value::<serde::de::IgnoredAny>()?;
                            }
                        }
                        Ok(CountsProbe(has_max_pinned))
                    }
                }
                deserializer.deserialize_any(CountsVisitor)
            }
        }

        struct NestedFieldProbe<T> {
            target: &'static str,
            _marker: std::marker::PhantomData<T>,
        }
        impl<T> NestedFieldProbe<T> {
            fn new(target: &'static str) -> Self {
                Self {
                    target,
                    _marker: std::marker::PhantomData,
                }
            }
        }
        impl<'de, T: serde::Deserialize<'de> + Into<bool>> serde::de::Visitor<'de> for NestedFieldProbe<T> {
            type Value = bool;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(false)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(false)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(false)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(false)
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(false)
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(false)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(false)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut matched = false;
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    if key == self.target {
                        matched = map.next_value::<T>()?.into();
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(matched)
            }
        }

        struct ValueProbe(bool);
        impl From<ValueProbe> for bool {
            fn from(v: ValueProbe) -> bool {
                v.0
            }
        }
        impl<'de> serde::Deserialize<'de> for ValueProbe {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Ok(Self(deserializer.deserialize_any(NestedFieldProbe::<
                    ManageMemoryJsonProbe,
                >::new(
                    "value"
                ))?))
            }
        }

        struct ResultProbe(bool);
        impl From<ResultProbe> for bool {
            fn from(v: ResultProbe) -> bool {
                v.0
            }
        }
        impl<'de> serde::Deserialize<'de> for ResultProbe {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Ok(Self(deserializer.deserialize_any(NestedFieldProbe::<
                    ValueProbe,
                >::new(
                    "result"
                ))?))
            }
        }

        struct OutcomeProbe(bool);
        impl From<OutcomeProbe> for bool {
            fn from(v: OutcomeProbe) -> bool {
                v.0
            }
        }
        impl<'de> serde::Deserialize<'de> for OutcomeProbe {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Ok(Self(deserializer.deserialize_any(NestedFieldProbe::<
                    ResultProbe,
                >::new(
                    "outcome"
                ))?))
            }
        }

        struct RootVisitor;
        impl<'de> serde::de::Visitor<'de> for RootVisitor {
            type Value = ManageMemoryJsonProbe;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(ManageMemoryJsonProbe(false))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut has_ok = false;
                let mut has_max_pinned = false;
                let mut receipt_matches = false;
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    match key.as_ref() {
                        "ok" => has_ok = map.next_value::<BoolPresence>()?.0,
                        "counts" => has_max_pinned = map.next_value::<CountsProbe>()?.0,
                        "receipt" => receipt_matches = map.next_value::<OutcomeProbe>()?.0,
                        _ => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(ManageMemoryJsonProbe(
                    (has_ok && has_max_pinned) || receipt_matches,
                ))
            }
        }
        deserializer.deserialize_any(RootVisitor)
    }
}

impl From<ManageMemoryJsonProbe> for bool {
    fn from(v: ManageMemoryJsonProbe) -> bool {
        v.0
    }
}

struct ChannelSyncReader {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    current: Vec<u8>,
    pos: usize,
}

impl io::Read for ChannelSyncReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.current.len() {
            match self.rx.blocking_recv() {
                Some(chunk) => {
                    self.current = chunk;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let n = (self.current.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn spawn_manage_memory_json_parser() -> (
    tokio::sync::mpsc::Sender<Vec<u8>>,
    tokio::task::JoinHandle<bool>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(2);
    let handle = tokio::task::spawn_blocking(move || {
        let reader = ChannelSyncReader {
            rx,
            current: Vec::new(),
            pos: 0,
        };
        let mut de = serde_json::Deserializer::from_reader(reader);
        match <ManageMemoryJsonProbe as serde::Deserialize>::deserialize(&mut de) {
            Ok(probe) if de.end().is_ok() => probe.0,
            _ => false,
        }
    });
    (tx, handle)
}

async fn stream_json_is_manage_memory(
    bytes: SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<bool, String> {
    let (tx, handle) = spawn_manage_memory_json_parser();
    let mut cursor = bytes.open(budget.clone());
    let mut buffer = budget
        .allocate(32 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    loop {
        if stop.is_cancelled() {
            drop(tx);
            let _ = handle.await;
            return Err("agent_history_cancelled".into());
        }
        let read = cursor.read_chunk(buffer).await.map_err(|e| e.to_string())?;
        if read.bytes_read > 0
            && tx
                .send(read.buffer.as_ref()[..read.bytes_read].to_vec())
                .await
                .is_err()
        {
            break;
        }
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    drop(tx);
    Ok(handle.await.unwrap_or(false))
}

const MANAGE_MEMORY_DIAGNOSTIC_NEEDLE: &[u8] = b"Current pinned: [";

fn contains_needle_with_overlap(overlap: &mut Vec<u8>, chunk: &[u8], needle: &[u8]) -> bool {
    if chunk.is_empty() {
        return false;
    }
    if overlap.is_empty() && chunk.windows(needle.len()).any(|w| w == needle) {
        let keep = (needle.len() - 1).min(chunk.len());
        overlap.extend_from_slice(&chunk[chunk.len() - keep..]);
        return true;
    }
    overlap.extend_from_slice(chunk);
    let found = overlap.windows(needle.len()).any(|w| w == needle);
    if overlap.len() >= needle.len() {
        let keep = needle.len() - 1;
        let drain = overlap.len() - keep;
        overlap.drain(..drain);
    }
    found
}

const TEXT_EXCLUSION_SLICE_BYTES: usize = 32 * 1024;

/// Bounded O(1)-memory incremental text scanner checking both:
/// 1. Complete RFC 8259 JSON matching `is_manage_memory_json` (single-line or pretty-printed), and
/// 2. Diagnostic substring `"Current pinned: ["`.
///
/// Mirrors `maka_agent_state::recall::is_manage_memory_result_text` identically across
/// 100-byte and multi-megabyte results with no size threshold or prefix cliff.
struct TextExclusionScanner {
    overlap: Vec<u8>,
    saw_first_non_ws: bool,
    json_tx: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    json_handle: Option<tokio::task::JoinHandle<bool>>,
}

impl TextExclusionScanner {
    fn new() -> Self {
        Self {
            overlap: Vec::with_capacity(MANAGE_MEMORY_DIAGNOSTIC_NEEDLE.len() * 2),
            saw_first_non_ws: false,
            json_tx: None,
            json_handle: None,
        }
    }

    async fn abort(&mut self) {
        self.json_tx = None;
        if let Some(handle) = self.json_handle.take() {
            let _ = handle.await;
        }
    }

    async fn feed(&mut self, chunk: &[u8], stop: &CancellationToken) -> Result<bool, String> {
        if stop.is_cancelled() {
            self.abort().await;
            return Err("agent_history_cancelled".into());
        }
        if contains_needle_with_overlap(&mut self.overlap, chunk, MANAGE_MEMORY_DIAGNOSTIC_NEEDLE) {
            self.abort().await;
            return Ok(true);
        }
        if !chunk.is_empty() {
            if !self.saw_first_non_ws {
                if let Some(pos) = chunk
                    .iter()
                    .position(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    self.saw_first_non_ws = true;
                    if chunk[pos] == b'{' {
                        let (tx, handle) = spawn_manage_memory_json_parser();
                        if tx.send(chunk[pos..].to_vec()).await.is_ok() {
                            self.json_tx = Some(tx);
                        }
                        self.json_handle = Some(handle);
                    }
                }
            } else if let Some(tx) = self.json_tx.as_ref()
                && tx.send(chunk.to_vec()).await.is_err()
            {
                self.json_tx = None;
            }
        }
        Ok(false)
    }

    async fn finish(mut self) -> bool {
        self.json_tx = None;
        if let Some(handle) = self.json_handle.take() {
            return handle.await.unwrap_or(false);
        }
        false
    }
}

async fn stream_text_is_manage_memory_or_diagnostic(
    bytes: SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<bool, String> {
    let mut cursor = bytes.open(budget.clone());
    let mut buffer = budget
        .allocate(TEXT_EXCLUSION_SLICE_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let mut scanner = TextExclusionScanner::new();

    loop {
        if stop.is_cancelled() {
            scanner.abort().await;
            return Err("agent_history_cancelled".into());
        }
        let read = cursor.read_chunk(buffer).await.map_err(|e| e.to_string())?;
        let chunk = &read.buffer.as_ref()[..read.bytes_read];
        if scanner.feed(chunk, stop).await? {
            return Ok(true);
        }
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    Ok(scanner.finish().await)
}

async fn scan_text_body_is_manage_memory_or_diagnostic(
    body: &TextBody,
    stop: &CancellationToken,
) -> Result<bool, String> {
    let mut scanner = TextExclusionScanner::new();
    for piece in body.chunks() {
        for slice in piece.as_bytes().chunks(TEXT_EXCLUSION_SLICE_BYTES) {
            if scanner.feed(slice, stop).await? {
                return Ok(true);
            }
        }
    }
    Ok(scanner.finish().await)
}

async fn try_sanitize_recall_structured_result(
    value_source: &JsonSource,
    fields: &ToolResultFields,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<String>, String> {
    let [facts, passages] = json::fields(value_source, &["facts", "passages"], budget.clone())
        .await
        .map_err(|e| e.to_string())?
        .try_into()
        .expect("two fields");
    let (Some(facts), Some(passages)) = (facts, passages) else {
        return Ok(None);
    };
    if facts.kind != JsonKind::Array || passages.kind == JsonKind::Null {
        return Ok(None);
    }
    let Some(ToolProjectionSource::Text(proj_text)) = fields
        .projection(budget.clone())
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    const MAX_RECALL_SANITIZE_BYTES: usize = 512 * 1024;
    let Ok(facts_bytes) =
        collect(facts.source.into_bytes(), budget, MAX_RECALL_SANITIZE_BYTES).await
    else {
        return Ok(None);
    };
    let Ok(facts_json) = serde_json::from_slice::<Value>(&facts_bytes) else {
        return Ok(None);
    };
    let Ok(text_source) = proj_text.text() else {
        return Ok(None);
    };
    let Ok(text_bytes) = collect(
        pull::text::bytes(text_source, budget.clone()),
        budget,
        MAX_RECALL_SANITIZE_BYTES,
    )
    .await
    else {
        return Ok(None);
    };
    let text = String::from_utf8(text_bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
    let synthetic = serde_json::json!({
        "facts": facts_json,
        "passages": [],
    });
    Ok(maka_agent_state::recall::sanitize_recall_text_with_facts_json(&text, &synthetic))
}

/// Bounded streaming classification for `MemoryAdmission::Excluded` tool results.
///
/// Uses `ToolResultReader` and pull-JSON streaming (`SourceBudget`) instead of
/// deserializing full `StoredExternalReturn` / `AcceptedToolResult` blobs, keeping
/// classification peak memory O(1) and enforcing one uniform policy across all sizes.
async fn inspect_json_or_text_source_for_exclusion(
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<bool, String> {
    match json::kind(&source, budget.clone()).await {
        Ok(JsonKind::Object) => {
            stream_json_is_manage_memory(source.into_bytes(), budget, stop).await
        }
        Ok(JsonKind::String) => {
            if let Ok(val) = json::inspect(&source, budget.clone()).await
                && let Ok(ts) = val.text()
            {
                let text_bytes = pull::text::bytes(ts, budget.clone());
                return stream_text_is_manage_memory_or_diagnostic(text_bytes, budget, stop).await;
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

pub(super) async fn classify_excluded_tool_result(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    row: &projection::Row,
    stop: &CancellationToken,
) -> Result<ExcludedToolResultClassification, String> {
    let tracked = ClassifyBudget::new();
    let action =
        classify_excluded_tool_result_inner(data, item, row, &tracked.budget, stop).await?;
    Ok(ExcludedToolResultClassification {
        action,
        #[cfg(test)]
        peak_budget_bytes: tracked.peak_bytes(),
    })
}

async fn classify_excluded_tool_result_inner(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    row: &projection::Row,
    budget: &Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<super::ExcludedToolResultAction, String> {
    let Some((_, field)) = row
        .fields
        .iter()
        .find(|(field, _)| *field == wire::SourceField::Result)
    else {
        return Ok(super::ExcludedToolResultAction::Default);
    };
    match field {
        projection::Field::Json(value) => {
            if maka_agent_state::recall::is_manage_memory_json(value) {
                return Ok(super::ExcludedToolResultAction::SkipRow);
            }
            Ok(super::ExcludedToolResultAction::Default)
        }
        projection::Field::Text(body) => {
            if scan_text_body_is_manage_memory_or_diagnostic(body, stop).await? {
                return Ok(super::ExcludedToolResultAction::SkipRow);
            }
            Ok(super::ExcludedToolResultAction::Default)
        }
        projection::Field::Content(reference) => {
            let maka_agent_state::session_history::source_tree::SourceItem::Canonical(canonical) =
                item
            else {
                return Ok(super::ExcludedToolResultAction::Default);
            };
            let reader = data::tool_reader(data, canonical.recorded.run, stop);
            let Ok(selected) = reader
                .result(&canonical.recorded.fact, reference, budget.clone())
                .await
            else {
                return Ok(super::ExcludedToolResultAction::Default);
            };
            match selected {
                ToolResultSource::Direct(source) | ToolResultSource::Provider(source) => {
                    if inspect_json_or_text_source_for_exclusion(source, budget, stop).await? {
                        return Ok(super::ExcludedToolResultAction::SkipRow);
                    }
                    Ok(super::ExcludedToolResultAction::Default)
                }
                ToolResultSource::OperationReply { reply, result } => {
                    let display_src = match result {
                        Some(result) => {
                            maka_agent_state::session_history::tool_result_source::unwrap_operation_result(
                                &result,
                                budget.clone(),
                            )
                            .await
                        }
                        None => {
                            maka_agent_state::session_history::tool_result_source::unwrap_operation_reply(
                                &reply,
                                budget.clone(),
                            )
                            .await
                        }
                    };
                    if let Ok(source) = display_src
                        && inspect_json_or_text_source_for_exclusion(source, budget, stop).await?
                    {
                        return Ok(super::ExcludedToolResultAction::SkipRow);
                    }
                    Ok(super::ExcludedToolResultAction::Default)
                }
                ToolResultSource::External { .. } | ToolResultSource::Returned(_) => {
                    let Ok(Some(fields)) = selected.fields(budget.clone()).await else {
                        return Ok(super::ExcludedToolResultAction::Default);
                    };
                    // 1. Inspect structured JSON/Operation outputs first (ManageMemory + Recall).
                    if let Ok(value_source) = fields.value(budget.clone()).await
                        && matches!(
                            json::kind(&value_source, budget.clone()).await,
                            Ok(JsonKind::Object)
                        )
                    {
                        if stream_json_is_manage_memory(
                            value_source.clone().into_bytes(),
                            budget,
                            stop,
                        )
                        .await?
                        {
                            return Ok(super::ExcludedToolResultAction::SkipRow);
                        }
                        if let Some(sanitized) =
                            try_sanitize_recall_structured_result(&value_source, &fields, budget)
                                .await?
                        {
                            return Ok(super::ExcludedToolResultAction::ReplaceResult(sanitized));
                        }
                    }
                    // 2. Inspect the rendered display source once (covers ToolOutput::Text via
                    // FromOutput projection, inline text projections, and operation diagnostics).
                    match fields.projection(budget.clone()).await {
                        Ok(Some(ToolProjectionSource::Text(proj))) => {
                            if let Ok(ts) = proj.text() {
                                let text_bytes = pull::text::bytes(ts, budget.clone());
                                if stream_text_is_manage_memory_or_diagnostic(
                                    text_bytes, budget, stop,
                                )
                                .await?
                                {
                                    return Ok(super::ExcludedToolResultAction::SkipRow);
                                }
                            }
                        }
                        Ok(Some(ToolProjectionSource::Json(proj))) => {
                            if let Ok(display_src) = proj.display_value(budget.clone()).await
                                && inspect_json_or_text_source_for_exclusion(
                                    display_src,
                                    budget,
                                    stop,
                                )
                                .await?
                            {
                                return Ok(super::ExcludedToolResultAction::SkipRow);
                            }
                        }
                        Ok(None) => {
                            if let Ok(display_src) = fields.display_value(budget.clone()).await
                                && inspect_json_or_text_source_for_exclusion(
                                    display_src,
                                    budget,
                                    stop,
                                )
                                .await?
                            {
                                return Ok(super::ExcludedToolResultAction::SkipRow);
                            }
                        }
                        _ => {}
                    }
                    Ok(super::ExcludedToolResultAction::Default)
                }
            }
        }
        projection::Field::Receipt(_)
        | projection::Field::CellChildReceipt { .. }
        | projection::Field::Imported { .. } => {
            if let Ok(source) =
                field_source(data, item, field, None, true, false, stop, budget).await
            {
                match source.format {
                    wire::SourceFormat::Json => {
                        if stream_json_is_manage_memory(source.bytes, budget, stop).await? {
                            return Ok(super::ExcludedToolResultAction::SkipRow);
                        }
                    }
                    wire::SourceFormat::Text => {
                        if stream_text_is_manage_memory_or_diagnostic(source.bytes, budget, stop)
                            .await?
                        {
                            return Ok(super::ExcludedToolResultAction::SkipRow);
                        }
                    }
                    wire::SourceFormat::ImageDescriptor => {}
                }
            }
            Ok(super::ExcludedToolResultAction::Default)
        }
    }
}

#[cfg(test)]
pub(super) async fn classify_stored_external_return_for_test(
    returned: &maka_agent_facts::external_effects::StoredExternalReturn,
) -> super::ExcludedToolResultAction {
    let encoded = serde_json::to_vec(returned).expect("encode StoredExternalReturn");
    let source = JsonSource::new(SourceBytes::Inline(encoded.into()));
    let tracked = ClassifyBudget::new();
    let stop = CancellationToken::new();
    let kind = json::field(&source, &["kind"], tracked.budget.clone())
        .await
        .expect("read kind")
        .expect("kind present")
        .text()
        .expect("kind text");
    if json::text_eq(&kind, "failure", tracked.budget.clone())
        .await
        .expect("compare kind")
    {
        let diag = json::field(&source, &["diagnostic"], tracked.budget.clone())
            .await
            .expect("read diagnostic")
            .expect("diagnostic present");
        let matched =
            inspect_json_or_text_source_for_exclusion(diag.source, &tracked.budget, &stop)
                .await
                .expect("inspect diagnostic");
        return if matched {
            super::ExcludedToolResultAction::SkipRow
        } else {
            super::ExcludedToolResultAction::Default
        };
    }
    let selected = ToolResultSource::External {
        body: source,
        reader: None,
    };
    let fields = selected
        .fields(tracked.budget.clone())
        .await
        .expect("fields")
        .expect("external fields");
    if let Ok(value_source) = fields.value(tracked.budget.clone()).await
        && matches!(
            json::kind(&value_source, tracked.budget.clone()).await,
            Ok(JsonKind::Object)
        )
    {
        if stream_json_is_manage_memory(value_source.clone().into_bytes(), &tracked.budget, &stop)
            .await
            .expect("stream manage memory")
        {
            return super::ExcludedToolResultAction::SkipRow;
        }
        if let Some(sanitized) =
            try_sanitize_recall_structured_result(&value_source, &fields, &tracked.budget)
                .await
                .expect("sanitize recall")
        {
            return super::ExcludedToolResultAction::ReplaceResult(sanitized);
        }
    }
    if let Ok(Some(ToolProjectionSource::Text(proj))) =
        fields.projection(tracked.budget.clone()).await
        && let Ok(ts) = proj.text()
    {
        let text_bytes = pull::text::bytes(ts, tracked.budget.clone());
        if stream_text_is_manage_memory_or_diagnostic(text_bytes, &tracked.budget, &stop)
            .await
            .expect("stream text")
        {
            return super::ExcludedToolResultAction::SkipRow;
        }
    }
    super::ExcludedToolResultAction::Default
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
