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

//! Original scoped tool-result bytes and the canonical Accepted/ToolReturn boundary.
use super::{HistoryCut, SessionHistory, StoreError, snapshot::Snapshot};
use maka_agent_facts::{
    cells::CellEvent,
    durable::{ContentRef, Fact, RunId, SCHEMA_VERSION},
    external_effects::ExternalEffectEvent,
    model::prompt_source::source::{
        self as pull, ByteCursor, ByteSource, ChargedBuffer, JsonSource, SourceBudget, SourceBytes,
        json::{self, JsonKind, JsonValue},
    },
};
use sha2::{Digest, Sha256};
use std::{
    io,
    ops::Range,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

type LiveRead = (SessionHistory, HistoryCut, CancellationToken);

#[derive(Default)]
pub struct LiveReadLease(Arc<Mutex<Option<LiveRead>>>);

pub struct LiveReadGuard<'a>(&'a LiveReadLease);

impl LiveReadLease {
    pub fn bind(
        &mut self,
        history: &SessionHistory,
        cut: &HistoryCut,
        stop: &CancellationToken,
    ) -> LiveReadGuard<'_> {
        *self.0.lock().unwrap() = Some((history.clone(), cut.clone(), stop.clone()));
        LiveReadGuard(self)
    }

    fn current(&self) -> io::Result<LiveRead> {
        let read = self.0.lock().unwrap().clone().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "original source read has no lease",
            )
        })?;
        check_stop(&read.2)?;
        Ok(read)
    }
}

impl LiveReadGuard<'_> {
    pub fn reader(&self, run: RunId) -> ToolResultReader {
        ToolResultReader {
            access: Arc::new(Access::Leased {
                lease: LiveReadLease(self.0.0.clone()),
                run,
            }),
            stop: CancellationToken::new(),
            preloaded: None,
        }
    }
}

impl Drop for LiveReadGuard<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap() = None;
    }
}

enum Access {
    Live {
        history: SessionHistory,
        cut: HistoryCut,
        run: RunId,
    },
    Leased {
        lease: LiveReadLease,
        run: RunId,
    },
    Snapshot {
        snapshot: Snapshot,
        run: RunId,
    },
    Imported {
        snapshot: Snapshot,
        message_ordinal: u64,
    },
}
/// A native-authorized Root reader, not a capability reconstructed from a ref.
#[derive(Clone)]
pub struct ToolResultReader {
    // Source slices and cursors share scope strings instead of reallocating them on clone.
    access: Arc<Access>,
    stop: CancellationToken,
    preloaded: Option<Arc<std::collections::BTreeMap<ContentRef, Arc<[u8]>>>>,
}
pub enum ToolResultSource {
    Returned(ReturnedToolSource),
    External {
        body: JsonSource,
        reader: Option<ToolResultReader>,
    },
    OperationReply {
        reply: JsonSource,
        result: Option<JsonSource>,
    },
    Direct(JsonSource),
    Provider(JsonSource),
}
pub struct ReturnedToolSource {
    envelope: JsonSource,
    body: JsonSource,
    reader: Option<ToolResultReader>,
}
pub struct ImportedToolResult {
    pub call_id: pull::TextSource,
    pub name: pull::TextSource,
    pub result: ToolResultSource,
}

enum OutputSource {
    Inline(JsonSource),
    Operation {
        reply: JsonSource,
        reader: ToolResultReader,
    },
}

pub struct ToolResultFields {
    output: OutputSource,
    projection: Option<JsonValue>,
    is_error: Option<JsonValue>,
    display_budget_chars: Option<JsonValue>,
    cell_reader: Option<ToolResultReader>,
}

pub enum ToolProjectionSource {
    Text(JsonValue),
    Json(JsonProjectionSource),
    Content(JsonSource),
    Failure,
}

pub struct JsonProjectionSource(JsonProjection);

enum JsonProjection {
    Inline {
        value: JsonSource,
        from_operation: bool,
    },
    FromInlineOperation(JsonSource),
    FromOperation {
        reply: JsonSource,
        reader: ToolResultReader,
        part: OperationProjectionPart,
    },
}

enum OperationProjectionPart {
    Result,
    Receipt,
}

impl JsonProjectionSource {
    pub async fn value(self, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        self.read(false, budget).await
    }

    pub async fn display_value(self, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        self.read(true, budget).await
    }

    async fn read(self, display: bool, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        match self.0 {
            JsonProjection::Inline {
                value,
                from_operation,
            } => {
                if display && from_operation {
                    maybe_unwrap_operation_reply(value, budget).await
                } else {
                    Ok(value)
                }
            }
            JsonProjection::FromInlineOperation(value) => {
                if display {
                    unwrap_operation_reply(&value, budget).await
                } else {
                    Ok(
                        required(&value, &["receipt", "outcome", "result", "value"], &budget)
                            .await?
                            .source,
                    )
                }
            }
            JsonProjection::FromOperation {
                reply,
                reader,
                part,
            } => match part {
                OperationProjectionPart::Receipt => {
                    reader.read_operation(reply, display, budget).await
                }
                OperationProjectionPart::Result => {
                    let (_, result) = reader.operation_source(reply, &budget).await?;
                    let result = result.ok_or_else(|| {
                        invalid("shared projection has no original success value")
                    })?;
                    Ok(required(&result, &["value"], &budget).await?.source)
                }
            },
        }
    }
}

impl ToolProjectionSource {
    /// The archive codec consumes a tagged projection, never the return body.
    pub async fn into_json(self, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        let (prefix, value): (&'static [u8], _) = match self {
            Self::Text(value) => (b"{\"kind\":\"text\",\"text\":", value.source),
            Self::Json(value) => (b"{\"kind\":\"json\",\"value\":", value.value(budget).await?),
            Self::Content(parts) => (b"{\"kind\":\"content\",\"parts\":", parts),
            Self::Failure => return Ok(JsonSource::new(literal(b"{\"kind\":\"failure\"}"))),
        };
        joined_json(vec![literal(prefix), value.into_bytes(), literal(b"}")])
    }
}

impl ToolResultSource {
    pub async fn fields(
        &self,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<Option<ToolResultFields>> {
        match self {
            Self::Returned(returned) => Ok(Some(returned.fields(budget).await?)),
            Self::External { body, reader } => Ok(Some(
                ToolResultFields::read(body, reader.as_ref(), budget).await?,
            )),
            Self::OperationReply { .. } | Self::Direct(_) | Self::Provider(_) => Ok(None),
        }
    }

    pub async fn value(self, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        match self {
            Self::OperationReply { reply: source, .. }
            | Self::Direct(source)
            | Self::Provider(source) => Ok(source),
            source => {
                source
                    .fields(budget.clone())
                    .await?
                    .expect("returned result")
                    .value(budget)
                    .await
            }
        }
    }
}

impl ReturnedToolSource {
    pub fn into_envelope(self) -> JsonSource {
        self.envelope
    }

    /// Extract the compact v59 `Field::Receipt` string for a `StoredCellReturn`
    /// without materializing large inline results.
    pub async fn compact_cell_receipt(
        &self,
        default_receipt: &str,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<String> {
        let Some(operation) = json::field(&self.body, &["operation"], budget.clone()).await? else {
            return Ok(default_receipt.to_owned());
        };
        let reference = required(&operation.source, &["reference"], &budget).await?;
        let bytes = read_bounded_source_bytes(&reference.source, &budget, 64 * 1024).await?;
        let recovery_ref: maka_plugin_core::operation::RecoveryRef = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("invalid operation receipt reference"))?;
        Ok(crate::recall::index::compact_operation_receipt(
            &recovery_ref,
        ))
    }

    pub async fn fields(&self, budget: Arc<dyn SourceBudget>) -> io::Result<ToolResultFields> {
        ToolResultFields::read(&self.body, self.reader.as_ref(), budget).await
    }
}

impl ToolResultFields {
    async fn read(
        body: &JsonSource,
        reader: Option<&ToolResultReader>,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<Self> {
        let [
            output,
            operation,
            projection,
            is_error,
            cell_error,
            display_budget_chars,
        ] = json::fields(
            body,
            &[
                "output",
                "operation",
                "projection",
                "is_error",
                "isError",
                "display_budget_chars",
            ],
            budget,
        )
        .await?
        .try_into()
        .expect("one field per requested name");
        let output = match operation {
            Some(reply) => OutputSource::Operation {
                reply: reply.source,
                reader: reader
                    .cloned()
                    .ok_or_else(|| invalid("shared operation return has no original Run scope"))?,
            },
            None => OutputSource::Inline(present(output)?.source),
        };
        Ok(Self {
            output,
            projection: projection.filter(|value| value.kind != JsonKind::Null),
            is_error: is_error.or(cell_error),
            display_budget_chars: display_budget_chars.filter(|value| value.kind != JsonKind::Null),
            cell_reader: reader.cloned(),
        })
    }

    pub fn inline_output(&self) -> Option<&JsonSource> {
        match &self.output {
            OutputSource::Inline(output) => Some(output),
            OutputSource::Operation { .. } => None,
        }
    }

    pub async fn is_error(&self, budget: Arc<dyn SourceBudget>) -> io::Result<bool> {
        let value = self
            .is_error
            .as_ref()
            .ok_or_else(|| invalid("canonical tool result has no error flag"))?;
        json::bool_value(&value.source, budget).await
    }

    pub async fn display_budget_chars(
        &self,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<Option<usize>> {
        let Some(value) = self.display_budget_chars.as_ref() else {
            return Ok(None);
        };
        json::usize_value(&value.source, budget).await.map(Some)
    }

    pub(super) async fn is_operation_output(
        &self,
        budget: &Arc<dyn SourceBudget>,
    ) -> io::Result<bool> {
        match &self.output {
            OutputSource::Operation { .. } => Ok(true),
            OutputSource::Inline(output) => {
                let format = required(output, &["format"], budget).await?.text()?;
                json::text_eq(&format, "operation", budget.clone()).await
            }
        }
    }

    pub async fn projection(
        &self,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<Option<ToolProjectionSource>> {
        let Some(projection) = &self.projection else {
            return Ok(None);
        };
        let mut source = projection.source.clone();
        if let OutputSource::Operation { reply, reader } = &self.output {
            let [kind, inline] = json::fields(&source, &["kind", "projection"], budget.clone())
                .await?
                .try_into()
                .expect("one field per requested name");
            let kind = present(kind)?.text()?;
            if json::text_eq(&kind, "inline", budget.clone()).await? {
                source = present(inline)?.source;
            } else {
                let part = if json::text_eq(&kind, "result", budget.clone()).await? {
                    OperationProjectionPart::Result
                } else if json::text_eq(&kind, "receipt", budget.clone()).await? {
                    OperationProjectionPart::Receipt
                } else {
                    return Err(invalid("unsupported shared operation projection"));
                };
                return Ok(Some(ToolProjectionSource::Json(JsonProjectionSource(
                    JsonProjection::FromOperation {
                        reply: reply.clone(),
                        reader: reader.clone(),
                        part,
                    },
                ))));
            }
        }
        let [kind, text, value, parts] =
            json::fields(&source, &["kind", "text", "value", "parts"], budget.clone())
                .await?
                .try_into()
                .expect("one field per requested name");
        let kind = present(kind)?.text()?;
        let projection = if json::text_eq(&kind, "text", budget.clone()).await? {
            ToolProjectionSource::Text(present(text)?)
        } else if json::text_eq(&kind, "json", budget.clone()).await? {
            let from_operation = match &self.output {
                OutputSource::Inline(output) => {
                    let format = required(output, &["format"], &budget).await?.text()?;
                    json::text_eq(&format, "operation", budget).await?
                }
                OutputSource::Operation { .. } => false,
            };
            ToolProjectionSource::Json(JsonProjectionSource(JsonProjection::Inline {
                value: present(value)?.source,
                from_operation,
            }))
        } else if json::text_eq(&kind, "content", budget.clone()).await? {
            ToolProjectionSource::Content(present(parts)?.source)
        } else if json::text_eq(&kind, "failure", budget.clone()).await? {
            ToolProjectionSource::Failure
        } else if json::text_eq(&kind, "from_output", budget.clone()).await? {
            let output = self
                .inline_output()
                .ok_or_else(|| invalid("shared projection requires an inline output"))?;
            let (format, value) = output_fields(output, &budget).await?;
            if json::text_eq(&format, "text", budget.clone()).await? {
                ToolProjectionSource::Text(JsonValue {
                    kind: JsonKind::String,
                    source: value,
                })
            } else if json::text_eq(&format, "cell", budget.clone()).await? {
                ToolProjectionSource::Text(
                    completed_cell_projection_json(&value, self.cell_reader.as_ref(), &budget)
                        .await?,
                )
            } else {
                let projection = if json::text_eq(&format, "operation", budget.clone()).await? {
                    JsonProjection::FromInlineOperation(value)
                } else if json::text_eq(&format, "json", budget).await? {
                    JsonProjection::Inline {
                        value,
                        from_operation: false,
                    }
                } else {
                    return Err(invalid("shared projection requires a returned JSON value"));
                };
                ToolProjectionSource::Json(JsonProjectionSource(projection))
            }
        } else {
            return Err(invalid("unsupported durable projection kind"));
        };
        Ok(Some(projection))
    }

    pub async fn display_value(&self, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        self.read_value(true, budget).await
    }

    pub async fn value(&self, budget: Arc<dyn SourceBudget>) -> io::Result<JsonSource> {
        self.read_value(false, budget).await
    }

    async fn read_value(
        &self,
        display: bool,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        let output = match &self.output {
            OutputSource::Operation { reply, reader } => {
                return reader.read_operation(reply.clone(), display, budget).await;
            }
            OutputSource::Inline(output) => output,
        };
        let (format, value) = output_fields(output, &budget).await?;
        if display && json::text_eq(&format, "operation", budget.clone()).await? {
            return unwrap_operation_reply(&value, budget).await;
        }
        let Some(reader) = &self.cell_reader else {
            return Ok(value);
        };
        if !json::text_eq(&format, "cell", budget.clone()).await? {
            return Ok(value);
        }
        let [observation, state, cell] =
            json::fields(&value, &["observation", "state", "cell"], budget.clone())
                .await?
                .try_into()
                .expect("one field per requested name");
        if observation
            .as_ref()
            .is_some_and(|field| field.kind != JsonKind::Null)
        {
            return Ok(value);
        }
        let had_null_observation = observation.is_some();
        let state = present(state)?.source;
        let kind = required(&state, &["kind"], &budget).await?.text()?;
        let hydrated = if json::text_eq(&kind, "completed", budget.clone()).await? {
            let reference =
                reference_value(required(&state, &["result"], &budget).await?, &budget).await?;
            reader.source(&reference).await?
        } else if json::text_eq(&kind, "interrupted", budget.clone()).await? {
            let reference =
                reference_value(required(&state, &["report"], &budget).await?, &budget).await?;
            let report = reader.cell_report(&reference, budget.clone()).await?;
            let cell = present(cell.clone())?.source;
            joined_json(vec![
                literal(b"{\"state\":\"interrupted\",\"cell_id\":"),
                cell.into_bytes(),
                literal(b",\"report\":"),
                report.into_bytes(),
                literal(b"}"),
            ])?
        } else {
            return Err(invalid("Cell result has no original observation"));
        };
        if had_null_observation {
            let cell = present(cell)?.source;
            return joined_json(vec![
                literal(b"{\"cell\":"),
                cell.into_bytes(),
                literal(b",\"state\":"),
                state.into_bytes(),
                literal(b",\"observation\":"),
                hydrated.into_bytes(),
                literal(b"}"),
            ]);
        }
        let end = value
            .bytes()
            .len()
            .and_then(|size| size.checked_sub(1))
            .ok_or_else(|| invalid("Cell reply has no bounded object bytes"))?;
        joined_json(vec![
            value.bytes().slice(0..end)?,
            literal(b",\"observation\":"),
            hydrated.into_bytes(),
            literal(b"}"),
        ])
    }
}
async fn output_fields(
    output: &JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<(pull::TextSource, JsonSource)> {
    let [format, value] = json::fields(output, &["format", "value"], budget.clone())
        .await?
        .try_into()
        .expect("one field per requested name");
    Ok((present(format)?.text()?, present(value)?.source))
}

/// Stream a `from_output` text projection of a `CellObservation::Completed` as a
/// JSON string `JsonValue` without buffering cell output text chunks in RAM.
async fn completed_cell_projection_json(
    cell_reply: &JsonSource,
    reader: Option<&ToolResultReader>,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<JsonValue> {
    let [observation, state] = json::fields(cell_reply, &["observation", "state"], budget.clone())
        .await?
        .try_into()
        .expect("one field per requested name");
    let obs_source = if let Some(obs) = observation.filter(|v| v.kind != JsonKind::Null) {
        obs.source
    } else {
        let reader =
            reader.ok_or_else(|| invalid("shared cell projection has no original Run scope"))?;
        let state = present(state)?.source;
        let kind = required(&state, &["kind"], budget).await?.text()?;
        if !json::text_eq(&kind, "completed", budget.clone()).await? {
            return Err(invalid("shared cell projection requires a completed cell"));
        }
        let reference =
            reference_value(required(&state, &["result"], budget).await?, budget).await?;
        reader.source(&reference).await?
    };

    let [obs_state, cell_id, content, result] = json::fields(
        &obs_source,
        &["state", "cell_id", "content", "result"],
        budget.clone(),
    )
    .await?
    .try_into()
    .expect("one field per requested name");
    let obs_state = present(obs_state)?.text()?;
    if !json::text_eq(&obs_state, "completed", budget.clone()).await? {
        return Err(invalid("shared cell projection requires a completed cell"));
    }
    let cell_id_bytes = read_bounded_source_bytes(&present(cell_id)?.source, budget, 128).await?;
    let cell_id_val: maka_agent_facts::cells::CellId =
        serde_json::from_slice(&cell_id_bytes).map_err(io::Error::other)?;
    let escaped_result =
        JsonStringEscapedBytes::new(present(result)?.source.bytes().clone(), budget.clone())
            .await?;
    let prefix = format!(
        "\"{{\\\"state\\\":\\\"completed\\\",\\\"cell_id\\\":\\\"{cell_id_val}\\\",\\\"result\\\":"
    );

    let mut pieces = vec![
        SourceBytes::Inline(prefix.into_bytes().into()),
        SourceBytes::Source(Arc::new(escaped_result)),
        literal(b"}"),
    ];
    let mut cursor = json::ArrayCursor::open(present(content)?.source, budget.clone()).await?;
    while let Some(item) = cursor.next().await? {
        let [item_kind, item_text] = json::fields(&item.source, &["kind", "text"], budget.clone())
            .await?
            .try_into()
            .expect("one field per requested name");
        let item_kind = present(item_kind)?.text()?;
        if !json::text_eq(&item_kind, "text", budget.clone()).await? {
            return Err(invalid(
                "shared cell projection requires text-only completed cell outputs",
            ));
        }
        let text_val = present(item_text)?;
        if text_val.kind != JsonKind::String {
            return Err(invalid("completed cell text output is not a JSON string"));
        }
        let len = text_val
            .source
            .bytes()
            .len()
            .ok_or_else(|| invalid("unbounded cell text output"))?;
        if len < 2 {
            return Err(invalid("invalid JSON string token for cell text output"));
        }
        pieces.push(literal(b"\\n"));
        pieces.push(text_val.source.bytes().slice(1..(len - 1))?);
    }
    pieces.push(literal(b"\""));
    Ok(JsonValue {
        kind: JsonKind::String,
        source: joined_json(pieces)?,
    })
}

impl ToolResultReader {
    pub fn live(
        history: &SessionHistory,
        cut: &HistoryCut,
        run: RunId,
        stop: &CancellationToken,
    ) -> Self {
        Self {
            access: Arc::new(Access::Live {
                history: history.clone(),
                cut: cut.clone(),
                run,
            }),
            stop: stop.clone(),
            preloaded: None,
        }
    }
    pub fn with_preloaded(
        mut self,
        preloaded: Arc<std::collections::BTreeMap<ContentRef, Arc<[u8]>>>,
    ) -> Self {
        if !preloaded.is_empty() {
            self.preloaded = Some(preloaded);
        }
        self
    }
    pub fn snapshot(snapshot: &Snapshot, run: RunId, stop: &CancellationToken) -> Self {
        Self {
            access: Arc::new(Access::Snapshot {
                snapshot: snapshot.clone(),
                run,
            }),
            stop: stop.clone(),
            preloaded: None,
        }
    }
    pub fn imported(snapshot: &Snapshot, message_ordinal: u64, stop: &CancellationToken) -> Self {
        Self {
            access: Arc::new(Access::Imported {
                snapshot: snapshot.clone(),
                message_ordinal,
            }),
            stop: stop.clone(),
            preloaded: None,
        }
    }
    pub async fn source(&self, reference: &ContentRef) -> io::Result<JsonSource> {
        // Prove exact Run or imported-message membership before exposing any
        // slice, including an empty source. Snapshot::chunk is closure-scoped.
        self.with_content(reference, |_| Ok(())).await?;
        Ok(self.scoped_source(reference))
    }
    async fn inline_or_source(
        &self,
        reference: &ContentRef,
        inline_limit: u64,
    ) -> io::Result<JsonSource> {
        if let Some(bytes) = self.preloaded.as_ref().and_then(|map| map.get(reference)) {
            return Ok(JsonSource::new(SourceBytes::Inline(
                tokio_util::bytes::Bytes::from_owner(bytes.clone()),
            )));
        }
        if reference.bytes <= inline_limit {
            let cap = reference.bytes as usize;
            let bytes = self
                .with_content(reference, move |blob| {
                    let mut buf = Vec::with_capacity(cap);
                    std::io::Read::read_to_end(blob, &mut buf)?;
                    Ok(buf)
                })
                .await?;
            return Ok(JsonSource::new(SourceBytes::Inline(bytes.into())));
        }
        self.source(reference).await
    }
    async fn with_content<T: Send + 'static>(
        &self,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> io::Result<T> {
        let current = self.cancelled()?;
        match self.access.as_ref() {
            Access::Live { history, cut, run } => {
                history.with_content(cut, *run, reference, consume).await
            }
            Access::Leased { run, .. } => {
                let (history, cut, _) = current.expect("bound reader");
                history.with_content(&cut, *run, reference, consume).await
            }
            Access::Snapshot { snapshot, run } => {
                snapshot.with_content(*run, reference, consume).await
            }
            Access::Imported {
                snapshot,
                message_ordinal,
            } => {
                snapshot
                    .with_imported_content(*message_ordinal, reference, consume)
                    .await
            }
        }
        .map_err(io::Error::other)
    }
    fn scoped_source(&self, reference: &ContentRef) -> JsonSource {
        JsonSource::new(SourceBytes::Source(Arc::new(ScopedByteSource {
            reader: self.clone(),
            reference: reference.clone(),
            range: 0..reference.bytes,
        })))
    }
    pub async fn operation_reply(
        &self,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        Ok(self.operation_reply_with_result(reply, budget).await?.0)
    }

    pub(super) async fn operation_reply_with_result(
        &self,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<(JsonSource, Option<JsonSource>)> {
        let encoded = serde_json::to_vec(reply).map_err(io::Error::other)?;
        let reply_source = JsonSource::new(SourceBytes::Inline(encoded.into()));
        if maka_agent_facts::operation::result_reference(reply).is_none() {
            return Ok((reply_source, None));
        }
        self.operation_source(reply_source, &budget).await
    }

    pub async fn operation_reply_display(
        &self,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        use maka_agent_facts::operation::{
            OperationDisplay, RecordedOperationResult, display_outcome,
        };
        fn inline_json(value: &impl serde::Serialize) -> io::Result<JsonSource> {
            Ok(JsonSource::new(SourceBytes::Inline(
                serde_json::to_vec(value).map_err(io::Error::other)?.into(),
            )))
        }
        match display_outcome(reply) {
            OperationDisplay::Diagnostic(diagnostic) => inline_json(&diagnostic),
            OperationDisplay::Result(result) => match result {
                RecordedOperationResult::Success { value } => inline_json(value),
                RecordedOperationResult::Failure { diagnostic } => inline_json(diagnostic),
                RecordedOperationResult::Referenced { content, is_error } => {
                    let original = self
                        .load_referenced_operation_result(content, *is_error, 8 * 1024, &budget)
                        .await?;
                    unwrap_operation_result(&original, budget).await
                }
            },
        }
    }

    async fn read_operation(
        &self,
        reply: JsonSource,
        display: bool,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        let (reply, result) = self.operation_source(reply, &budget).await?;
        match (display, result) {
            (false, _) => Ok(reply),
            (true, Some(result)) => unwrap_operation_result(&result, budget).await,
            (true, None) => unwrap_operation_reply(&reply, budget).await,
        }
    }

    pub async fn cell_report(
        &self,
        reference: &ContentRef,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        let report = self.source(reference).await?;
        let children_range = member_range(&report, "children", &budget)
            .await?
            .ok_or_else(|| invalid("Cell report has no children"))?;
        let children = report.slice(children_range.clone())?;
        let mut cursor = json::ObjectCursor::open(children.clone(), budget.clone()).await?;
        let mut parts = Vec::new();
        let mut position = 0;
        while let Some(entry) = cursor.next_spans().await? {
            let child = children.slice(entry.value_range.clone())?;
            let Some(reply_range) = member_range(&child, "reply", &budget).await? else {
                continue;
            };
            let reply = child.slice(reply_range.clone())?;
            let Some(result) = json::field(
                &reply,
                &["receipt", "outcome", "result", "kind"],
                budget.clone(),
            )
            .await?
            else {
                continue;
            };
            if !json::text_eq(&result.text()?, "referenced", budget.clone()).await? {
                continue;
            }
            let start = entry.value_range.start + reply_range.start;
            let end = entry.value_range.start + reply_range.end;
            parts.push(children.bytes().slice(position..start)?);
            parts.push(
                self.operation_source_with_inline(reply, &budget, 0)
                    .await?
                    .0
                    .into_bytes(),
            );
            position = end;
        }
        if parts.is_empty() {
            return Ok(report);
        }
        let children_len = children
            .bytes()
            .len()
            .ok_or_else(|| invalid("unbounded Cell children"))?;
        parts.push(children.bytes().slice(position..children_len)?);
        let report_len = report
            .bytes()
            .len()
            .ok_or_else(|| invalid("unbounded Cell report"))?;
        joined_json(vec![
            report.bytes().slice(0..children_range.start)?,
            joined_json(parts)?.into_bytes(),
            report.bytes().slice(children_range.end..report_len)?,
        ])
    }

    pub async fn cell_child_receipt(
        &self,
        cell: maka_agent_facts::cells::CellId,
        operation: uuid::Uuid,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        Ok(self
            .cell_child_receipt_with_result(cell, operation, reply, budget)
            .await?
            .0)
    }

    pub(super) async fn cell_child_receipt_with_result(
        &self,
        cell: maka_agent_facts::cells::CellId,
        operation: uuid::Uuid,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<(JsonSource, Option<JsonSource>)> {
        let (reply, original) = self.operation_reply_with_result(reply, budget).await?;
        let receipt = joined_json(vec![
            literal(b"{\"kind\":\"child_observed\",\"cell\":"),
            SourceBytes::Inline(serde_json::to_vec(&cell).map_err(io::Error::other)?.into()),
            literal(b",\"operation\":"),
            SourceBytes::Inline(
                serde_json::to_vec(&operation)
                    .map_err(io::Error::other)?
                    .into(),
            ),
            literal(b",\"reply\":"),
            reply.into_bytes(),
            literal(b"}"),
        ])?;
        Ok((receipt, original))
    }

    async fn load_referenced_operation_result(
        &self,
        reference: &ContentRef,
        is_error: bool,
        inline_limit: u64,
        budget: &Arc<dyn SourceBudget>,
    ) -> io::Result<JsonSource> {
        reference.validate().map_err(invalid)?;
        let original = self.inline_or_source(reference, inline_limit).await?;
        let mut fields = json::ObjectCursor::open(original.clone(), budget.clone()).await?;
        let Some((kind, Some(0))) = fields.next_named(["kind"].into_iter()).await? else {
            return Err(invalid("original operation result has no kind"));
        };
        drop(fields);
        let expected = if is_error { "failure" } else { "success" };
        if !json::text_eq(&kind.value.text()?, expected, budget.clone()).await? {
            return Err(invalid(
                "original operation result differs from its receipt",
            ));
        }
        Ok(original)
    }

    pub(super) async fn operation_source(
        &self,
        reply: JsonSource,
        budget: &Arc<dyn SourceBudget>,
    ) -> io::Result<(JsonSource, Option<JsonSource>)> {
        self.operation_source_with_inline(reply, budget, 8 * 1024)
            .await
    }

    async fn operation_source_with_inline(
        &self,
        reply: JsonSource,
        budget: &Arc<dyn SourceBudget>,
        inline_limit: u64,
    ) -> io::Result<(JsonSource, Option<JsonSource>)> {
        let Some(result) =
            json::field(&reply, &["receipt", "outcome", "result"], budget.clone()).await?
        else {
            return Ok((reply, None));
        };
        let kind = required(&result.source, &["kind"], budget).await?.text()?;
        if !json::text_eq(&kind, "referenced", budget.clone()).await? {
            return Ok((reply, Some(result.source)));
        }
        let reference = reference_value(
            required(&result.source, &["content"], budget).await?,
            budget,
        )
        .await?;
        let is_error = json::bool_value(
            &required(&result.source, &["is_error"], budget)
                .await?
                .source,
            budget.clone(),
        )
        .await?;
        let original = self
            .load_referenced_operation_result(&reference, is_error, inline_limit, budget)
            .await?;
        let reference = required(&reply, &["reference"], budget).await?.source;
        let cleanup = required(&reply, &["receipt", "cleanup"], budget)
            .await?
            .source;
        let literal = |bytes: &'static [u8]| SourceBytes::Inline(bytes.into());
        let parts = vec![
            literal(b"{\"reference\":"),
            reference.into_bytes(),
            literal(b",\"receipt\":{\"kind\":\"recorded\",\"outcome\":{\"kind\":\"returned\",\"result\":"),
            original.bytes().clone(),
            literal(b"},\"cleanup\":"),
            cleanup.into_bytes(),
            literal(b"}}"),
        ];
        Ok((joined_json(parts)?, Some(original)))
    }
    pub(in crate::session_history) async fn imported_result(
        snapshot: &Snapshot,
        message_ordinal: u64,
        part_ordinal: u64,
        budget: Arc<dyn SourceBudget>,
        stop: &CancellationToken,
    ) -> io::Result<ImportedToolResult> {
        let reader = Self::imported(snapshot, message_ordinal, stop);
        reader.cancelled()?;
        let reference = snapshot
            .imported_reference(message_ordinal)
            .await
            .map_err(io::Error::other)?;
        // This exact PK establishes the message; the authenticated parts array
        // establishes its part. A closure pin alone does not establish either.
        let message = reader.scoped_source(&reference);
        checked_hash(&message, &reference, budget.clone()).await?;
        let parts = required(&message, &["parts"], &budget).await?;
        let mut parts = json::ArrayCursor::open(parts.source, budget.clone()).await?;
        let mut index = 0u64;
        let reference = loop {
            let part = parts
                .next()
                .await?
                .ok_or_else(|| invalid("original imported part ordinal is absent"))?;
            if index == part_ordinal {
                break reference_value(part, &budget).await?;
            }
            index = index
                .checked_add(1)
                .ok_or_else(|| invalid("original imported part ordinal overflow"))?;
        };
        drop(parts);
        let part = reader.scoped_source(&reference);
        checked_hash(&part, &reference, budget.clone()).await?;
        let mut fields = json::fields(
            &part,
            &["kind", "call_id", "name", "result"],
            budget.clone(),
        )
        .await?
        .into_iter();
        let kind = present(fields.next().flatten())?.text()?;
        if !json::text_eq(&kind, "tool_return", budget.clone()).await? {
            return Err(invalid("original imported part is not a ToolReturn"));
        }
        let call_id = present(fields.next().flatten())?.text()?;
        let name = present(fields.next().flatten())?.text()?;
        let envelope = present(fields.next().flatten())?.source;
        Ok(ImportedToolResult {
            call_id,
            name,
            result: Self::returned(envelope, budget).await?,
        })
    }
    pub async fn result(
        &self,
        fact: &Fact,
        reference: &ContentRef,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<ToolResultSource> {
        let source = self.source(reference).await?;
        self.classify_result(fact, reference, source, None, budget)
            .await
    }

    /// Classify the result and retain the original evidence for typed replay.
    pub async fn result_for_replay(
        &self,
        fact: &Fact,
        reference: &ContentRef,
        inline_limit: usize,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<(JsonSource, ToolResultSource)> {
        let original = self
            .source_with_inline_limit(reference, Some(inline_limit))
            .await?;
        let selected = self
            .classify_result(
                fact,
                reference,
                original.clone(),
                Some(inline_limit),
                budget,
            )
            .await?;
        Ok((original, selected))
    }

    async fn classify_result(
        &self,
        fact: &Fact,
        reference: &ContentRef,
        mut source: JsonSource,
        inline_limit: Option<usize>,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<ToolResultSource> {
        let mut returned = matches!(
            fact,
            Fact::LocalToolReturned { .. }
                | Fact::HostToolResultRecorded { .. }
                | Fact::Cell {
                    event: CellEvent::ChildResultRecorded { .. }
                        | CellEvent::LocalChildReturned { .. }
                }
        );
        if matches!(
            fact,
            Fact::ExternalEffect {
                event: ExternalEffectEvent::Returned { .. }
            }
        ) {
            let mut fields = json::fields(
                &source,
                &["kind", "diagnostic", "projection"],
                budget.clone(),
            )
            .await?
            .into_iter();
            let kind = present(fields.next().flatten())?.text()?;
            let diagnostic = fields.next().flatten();
            let projection = fields.next().flatten();
            if json::text_eq(&kind, "output", budget.clone()).await? {
                if present(projection)?.kind != JsonKind::Object {
                    return Err(invalid("canonical external output projection is invalid"));
                }
                return Ok(ToolResultSource::External {
                    body: source,
                    reader: Some(self.clone()),
                });
            }
            if json::text_eq(&kind, "failure", budget).await? {
                let diagnostic = present(diagnostic)?;
                if diagnostic.kind != JsonKind::String {
                    return Err(invalid("canonical external failure diagnostic is invalid"));
                }
                return Ok(ToolResultSource::Direct(diagnostic.source));
            }
            return Err(invalid("unsupported canonical external return"));
        }
        if matches!(
            fact,
            Fact::Cell {
                event: CellEvent::Interrupted { .. }
            }
        ) {
            return Ok(ToolResultSource::Direct(
                self.cell_report(reference, budget).await?,
            ));
        }
        if matches!(fact, Fact::ToolResultAccepted { .. }) {
            let mut fields = json::fields(
                &source,
                &[
                    "kind",
                    "result",
                    "reply",
                    "output",
                    "diagnostic",
                    "evidence",
                ],
                budget.clone(),
            )
            .await?
            .into_iter();
            let kind = present(fields.next().flatten())?;
            let result = fields.next().flatten();
            let reply = fields.next().flatten();
            let output = fields.next().flatten();
            let diagnostic = fields.next().flatten();
            let evidence = fields.next().flatten();
            let kind = kind.text()?;
            if json::text_eq(&kind, "local", budget.clone()).await?
                || json::text_eq(&kind, "host", budget.clone()).await?
            {
                let reference = reference_value(present(result)?, &budget).await?;
                source = self
                    .source_with_inline_limit(&reference, inline_limit)
                    .await?;
                returned = true;
            } else if json::text_eq(&kind, "observed_operation", budget.clone()).await? {
                let (reply, result) = self
                    .operation_source(present(reply)?.source, &budget)
                    .await?;
                return Ok(ToolResultSource::OperationReply { reply, result });
            } else if json::text_eq(&kind, "operation", budget.clone()).await? {
                let result = present(result)?;
                if result.kind == JsonKind::Null {
                    return Ok(ToolResultSource::OperationReply {
                        reply: present(reply)?.source,
                        result: None,
                    });
                } else {
                    let reference = reference_value(result, &budget).await?;
                    source = self
                        .source_with_inline_limit(&reference, inline_limit)
                        .await?;
                    returned = true;
                }
            } else if json::text_eq(&kind, "provider", budget.clone()).await? {
                return Ok(ToolResultSource::Provider(present(output)?.source));
            } else if json::text_eq(&kind, "rejected", budget.clone()).await?
                || json::text_eq(&kind, "outcome_unknown", budget.clone()).await?
            {
                source = present(diagnostic)?.source;
            } else if json::text_eq(&kind, "recovered_cell", budget.clone()).await? {
                let evidence = present(evidence)?;
                let mut fields = json::fields(
                    &evidence.source,
                    &["kind", "result", "report"],
                    budget.clone(),
                )
                .await?
                .into_iter();
                let kind = present(fields.next().flatten())?.text()?;
                let result = fields.next().flatten();
                let report = fields.next().flatten();
                let reference = if json::text_eq(&kind, "completed", budget.clone()).await? {
                    reference_value(present(result)?, &budget).await?
                } else if json::text_eq(&kind, "interrupted", budget.clone()).await? {
                    reference_value(present(report)?, &budget).await?
                } else {
                    return Err(invalid("unsupported canonical recovered Cell evidence"));
                };
                source = if json::text_eq(&kind, "interrupted", budget.clone()).await? {
                    self.cell_report(&reference, budget.clone()).await?
                } else {
                    self.source(&reference).await?
                };
            } else if !json::text_eq(&kind, "risk_adjudicated", budget.clone()).await?
                && !json::text_eq(&kind, "provider_outcome_unknown", budget.clone()).await?
            {
                return Err(invalid("unsupported canonical accepted tool result"));
            }
        }
        if returned {
            return Ok(ToolResultSource::Returned(
                Self::read_return(source, Some(self.clone()), budget).await?,
            ));
        }
        Ok(ToolResultSource::Direct(source))
    }

    /// Decode an already scoped ToolReturn without inventing a Run.
    pub async fn returned(
        envelope: JsonSource,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<ToolResultSource> {
        Ok(ToolResultSource::Returned(
            Self::read_return(envelope, None, budget).await?,
        ))
    }

    async fn source_with_inline_limit(
        &self,
        reference: &ContentRef,
        inline_limit: Option<usize>,
    ) -> io::Result<JsonSource> {
        if let Some(bytes) = self.preloaded.as_ref().and_then(|map| map.get(reference)) {
            return Ok(JsonSource::new(SourceBytes::Inline(
                tokio_util::bytes::Bytes::from_owner(bytes.clone()),
            )));
        }
        if !inline_limit.is_some_and(|limit| reference.bytes <= limit as u64) {
            return self.source(reference).await;
        }
        let size = reference.bytes as usize;
        let bytes = self
            .with_content(reference, move |reader| {
                let mut bytes = vec![0; size];
                reader.read_exact(&mut bytes)?;
                Ok(bytes)
            })
            .await?;
        Ok(JsonSource::new(SourceBytes::Inline(bytes.into())))
    }

    async fn read_return(
        envelope: JsonSource,
        reader: Option<Self>,
        budget: Arc<dyn SourceBudget>,
    ) -> io::Result<ReturnedToolSource> {
        let [version, body] = json::fields(&envelope, &["schemaVersion", "body"], budget.clone())
            .await?
            .try_into()
            .expect("one field per requested name");
        if json::u64_value(&present(version)?.source, budget).await? != u64::from(SCHEMA_VERSION) {
            return Err(invalid("unsupported canonical ToolReturn schema"));
        }
        Ok(ReturnedToolSource {
            envelope,
            body: present(body)?.source,
            reader,
        })
    }

    fn cancelled(&self) -> io::Result<Option<LiveRead>> {
        if let Access::Leased { lease, .. } = self.access.as_ref() {
            return lease.current().map(Some);
        }
        check_stop(&self.stop)?;
        Ok(None)
    }
}

fn check_stop(stop: &CancellationToken) -> io::Result<()> {
    if stop.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "original source read cancelled",
        ));
    }
    Ok(())
}
async fn checked_hash(
    source: &JsonSource,
    reference: &ContentRef,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<()> {
    reference.validate().map_err(invalid)?;
    let mut cursor = source.bytes().open(budget.clone());
    let mut buffer = budget.allocate(32 * 1024).await?;
    let mut hash = Sha256::new();
    let mut count = 0u64;
    loop {
        let read = cursor.read_chunk(buffer).await?;
        count = count
            .checked_add(read.bytes_read as u64)
            .ok_or_else(|| invalid("original imported source length overflow"))?;
        hash.update(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    if count != reference.bytes
        || format!("sha256:{}", hex::encode(hash.finalize())) != reference.digest
    {
        return Err(invalid("original imported source hash or length differs"));
    }
    Ok(())
}
const NOT_EXECUTED_JSON: &[u8] = b"\"Operation was not executed before start.\"";
const UNRESOLVED_JSON: &[u8] = b"\"Operation outcome is unresolved.\"";
const NOT_RECORDED_JSON: &[u8] = b"\"No operation receipt was recorded.\"";

const _: () = {
    use maka_agent_facts::operation::{
        NOT_EXECUTED_DIAGNOSTIC, NOT_RECORDED_DIAGNOSTIC, UNRESOLVED_DIAGNOSTIC,
    };
    let diagnostics = [
        (NOT_EXECUTED_JSON, NOT_EXECUTED_DIAGNOSTIC),
        (NOT_RECORDED_JSON, NOT_RECORDED_DIAGNOSTIC),
        (UNRESOLVED_JSON, UNRESOLVED_DIAGNOSTIC),
    ];
    let mut i = 0;
    while i < diagnostics.len() {
        let (json, text) = diagnostics[i];
        let (body, end) = json.split_at(json.len() - 1);
        let (start, body) = body.split_at(1);
        assert!(start[0] == b'"' && end[0] == b'"' && body.len() == text.len());
        let mut byte = 0;
        while byte < body.len() {
            assert!(body[byte] == text.as_bytes()[byte]);
            byte += 1;
        }
        i += 1;
    }
};

const MAX_OPERATION_REFERENCE_BYTES: usize = 16 * 1024;

async fn unwrap_operation_receipt_opt(
    receipt: &JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Option<JsonSource>> {
    if json::kind(receipt, budget.clone()).await? != JsonKind::Object {
        return Ok(None);
    }
    let [kind, outcome, diagnostic] =
        json::fields(receipt, &["kind", "outcome", "diagnostic"], budget.clone())
            .await?
            .try_into()
            .expect("one field per requested name");
    let Some(kind) = kind.filter(|v| v.kind == JsonKind::String) else {
        return Ok(None);
    };
    let kind = kind.text()?;
    if json::text_eq(&kind, "recorded", budget.clone()).await? {
        let Some(outcome) = outcome.filter(|v| v.kind == JsonKind::Object) else {
            return Ok(None);
        };
        let [out_kind, result, out_diag] = json::fields(
            &outcome.source,
            &["kind", "result", "diagnostic"],
            budget.clone(),
        )
        .await?
        .try_into()
        .expect("one field per requested name");
        let Some(out_kind) = out_kind.filter(|v| v.kind == JsonKind::String) else {
            return Ok(None);
        };
        let out_kind = out_kind.text()?;
        if json::text_eq(&out_kind, "returned", budget.clone()).await? {
            let Some(result) = result.filter(|v| v.kind == JsonKind::Object) else {
                return Ok(None);
            };
            return unwrap_operation_result_opt(&result.source, budget).await;
        }
        if json::text_eq(&out_kind, "unknown", budget.clone()).await? {
            return Ok(out_diag
                .filter(|v| v.kind == JsonKind::String)
                .map(|v| v.source));
        }
        if json::text_eq(&out_kind, "not_executed", budget.clone()).await? {
            return Ok(Some(JsonSource::new(literal(NOT_EXECUTED_JSON))));
        }
        if json::text_eq(&out_kind, "unresolved", budget).await? {
            return Ok(Some(JsonSource::new(literal(UNRESOLVED_JSON))));
        }
        return Ok(None);
    }
    if json::text_eq(&kind, "not_recorded", budget.clone()).await? {
        return Ok(Some(JsonSource::new(literal(NOT_RECORDED_JSON))));
    }
    if json::text_eq(&kind, "unavailable", budget).await? {
        return Ok(diagnostic
            .filter(|v| v.kind == JsonKind::String)
            .map(|v| v.source));
    }
    Ok(None)
}

async fn unwrap_operation_result_opt(
    result: &JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<Option<JsonSource>> {
    let [res_kind, value, res_diag] =
        json::fields(result, &["kind", "value", "diagnostic"], budget.clone())
            .await?
            .try_into()
            .expect("one field per requested name");
    let Some(res_kind) = res_kind.filter(|v| v.kind == JsonKind::String) else {
        return Ok(None);
    };
    let res_kind = res_kind.text()?;
    if json::text_eq(&res_kind, "success", budget.clone()).await? {
        return Ok(value.map(|v| v.source));
    }
    if json::text_eq(&res_kind, "failure", budget).await? {
        return Ok(res_diag
            .filter(|v| v.kind == JsonKind::String)
            .map(|v| v.source));
    }
    Ok(None)
}

pub async fn unwrap_operation_result(
    result: &JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<JsonSource> {
    unwrap_operation_result_opt(result, budget)
        .await?
        .ok_or_else(|| invalid("operation reply result is malformed"))
}

pub async fn unwrap_operation_reply(
    reply: &JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<JsonSource> {
    let receipt = required(reply, &["receipt"], &budget).await?.source;
    unwrap_operation_receipt_opt(&receipt, budget)
        .await?
        .ok_or_else(|| invalid("operation reply receipt is malformed"))
}

async fn maybe_unwrap_operation_reply(
    source: JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> io::Result<JsonSource> {
    if json::kind(&source, budget.clone()).await? != JsonKind::Object {
        return Ok(source);
    }
    let mut cursor = json::ObjectCursor::open(source.clone(), budget.clone()).await?;
    let names = ["reference", "receipt"];
    let Some((first, Some(first_name))) = cursor.next_named_spans(names.into_iter()).await? else {
        return Ok(source);
    };
    let Some((second, Some(second_name))) = cursor.next_named_spans(names.into_iter()).await?
    else {
        return Ok(source);
    };
    if first_name == second_name || cursor.next_spans().await?.is_some() {
        return Ok(source);
    }
    drop(cursor);
    let (reference, receipt) = if first_name == 0 {
        (first, second)
    } else {
        (second, first)
    };
    let ref_range = reference.value_range;
    if receipt.kind != JsonKind::Object
        || ref_range.end - ref_range.start > MAX_OPERATION_REFERENCE_BYTES as u64
    {
        return Ok(source);
    }
    let ref_bytes = read_bounded_source_bytes(
        &source.slice(ref_range)?,
        &budget,
        MAX_OPERATION_REFERENCE_BYTES,
    )
    .await?;
    let Ok(reference) =
        serde_json::from_slice::<maka_plugin_core::operation::RecoveryRef>(&ref_bytes)
    else {
        return Ok(source);
    };
    if reference.validate().is_err() {
        return Ok(source);
    }
    let receipt_source = source.slice(receipt.value_range)?;
    match unwrap_operation_receipt_opt(&receipt_source, budget).await? {
        Some(unwrapped) => Ok(unwrapped),
        None => Ok(source),
    }
}

async fn read_bounded_source_bytes(
    source: &JsonSource,
    budget: &Arc<dyn SourceBudget>,
    max_bytes: usize,
) -> io::Result<Vec<u8>> {
    let mut cursor = source.bytes().open(budget.clone());
    let mut buffer = budget.allocate(max_bytes.clamp(64, 32 * 1024)).await?;
    let mut out = Vec::new();
    loop {
        let read = cursor.read_chunk(buffer).await?;
        if out.len().saturating_add(read.bytes_read) > max_bytes {
            return Err(invalid("bounded JSON metadata field exceeded cap"));
        }
        out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    Ok(out)
}

#[derive(Default)]
struct CompactJsonEscapeState {
    in_string: bool,
    prev_backslash: bool,
}

impl CompactJsonEscapeState {
    /// Feed one raw JSON byte, compacting insignificant whitespace outside JSON strings
    /// and writing its outer JSON-string-escaped representation into `out`.
    fn push_byte(&mut self, byte: u8, out: &mut Vec<u8>) {
        if !self.in_string {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                return;
            }
            if byte == b'"' {
                self.in_string = true;
            }
        } else if self.prev_backslash {
            self.prev_backslash = false;
        } else if byte == b'\\' {
            self.prev_backslash = true;
        } else if byte == b'"' {
            self.in_string = false;
        }
        escape_json_string_byte(byte, out);
    }

    fn escaped_len_for_byte(&mut self, byte: u8) -> usize {
        if !self.in_string {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                return 0;
            }
            if byte == b'"' {
                self.in_string = true;
            }
        } else if self.prev_backslash {
            self.prev_backslash = false;
        } else if byte == b'\\' {
            self.prev_backslash = true;
        } else if byte == b'"' {
            self.in_string = false;
        }
        escaped_json_byte_len(byte)
    }
}

fn escaped_json_byte_len(byte: u8) -> usize {
    match byte {
        b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => 2,
        0x00..=0x1f => 6,
        _ => 1,
    }
}

fn escape_json_string_byte(byte: u8, out: &mut Vec<u8>) {
    match byte {
        b'"' => out.extend_from_slice(b"\\\""),
        b'\\' => out.extend_from_slice(b"\\\\"),
        0x08 => out.extend_from_slice(b"\\b"),
        0x0c => out.extend_from_slice(b"\\f"),
        b'\n' => out.extend_from_slice(b"\\n"),
        b'\r' => out.extend_from_slice(b"\\r"),
        b'\t' => out.extend_from_slice(b"\\t"),
        0x00..=0x1f => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            out.extend_from_slice(&[
                b'\\',
                b'u',
                b'0',
                b'0',
                HEX[(byte >> 4) as usize],
                HEX[(byte & 0x0f) as usize],
            ]);
        }
        _ => out.push(byte),
    }
}

/// Streaming `ByteSource` adapter that compacts an arbitrary JSON value stream and
/// JSON-string-escapes it in bounded 32 KiB chunks without materializing a DOM.
#[derive(Clone)]
struct JsonStringEscapedBytes {
    inner: SourceBytes,
    total_len: u64,
    range: Range<u64>,
}

impl JsonStringEscapedBytes {
    async fn new(inner: SourceBytes, budget: Arc<dyn SourceBudget>) -> io::Result<Self> {
        let mut cursor = inner.open(budget.clone());
        let mut buffer = budget.allocate(32 * 1024).await?;
        let mut state = CompactJsonEscapeState::default();
        let mut total_len = 0u64;
        loop {
            let read = cursor.read_chunk(buffer).await?;
            for &byte in &read.buffer.as_ref()[..read.bytes_read] {
                total_len = total_len
                    .checked_add(state.escaped_len_for_byte(byte) as u64)
                    .ok_or_else(|| invalid("escaped JSON string length overflow"))?;
            }
            buffer = read.buffer;
            if read.eof {
                break;
            }
        }
        Ok(Self {
            inner,
            total_len,
            range: 0..total_len,
        })
    }
}

impl ByteSource for JsonStringEscapedBytes {
    fn len(&self) -> Option<u64> {
        Some(self.range.end - self.range.start)
    }

    fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(JsonStringEscapedCursor {
            inner: self.inner.open(budget.clone()),
            budget,
            state: CompactJsonEscapeState::default(),
            pending: Vec::new(),
            pending_pos: 0,
            skip_remaining: self.range.start,
            emit_remaining: self.range.end - self.range.start,
            inner_eof: false,
        })
    }

    fn slice(&self, range: Range<u64>) -> io::Result<Arc<dyn ByteSource>> {
        let len = self.range.end - self.range.start;
        if range.start > range.end || range.end > len {
            return Err(invalid("escaped JSON slice exceeds bounds"));
        }
        Ok(Arc::new(Self {
            inner: self.inner.clone(),
            total_len: self.total_len,
            range: (self.range.start + range.start)..(self.range.start + range.end),
        }))
    }
}

struct JsonStringEscapedCursor {
    inner: Box<dyn ByteCursor>,
    budget: Arc<dyn SourceBudget>,
    state: CompactJsonEscapeState,
    pending: Vec<u8>,
    pending_pos: usize,
    skip_remaining: u64,
    emit_remaining: u64,
    inner_eof: bool,
}

impl ByteCursor for JsonStringEscapedCursor {
    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> pull::ReadSource<'_> {
        Box::pin(async move {
            let cap = buffer.as_mut().len();
            let mut written = 0usize;
            while written < cap && self.emit_remaining > 0 {
                if self.pending_pos < self.pending.len() {
                    let avail = self.pending.len() - self.pending_pos;
                    if self.skip_remaining > 0 {
                        let skip = (avail as u64).min(self.skip_remaining) as usize;
                        self.pending_pos += skip;
                        self.skip_remaining -= skip as u64;
                        continue;
                    }
                    let take = avail
                        .min(cap - written)
                        .min(usize::try_from(self.emit_remaining).unwrap_or(usize::MAX));
                    buffer.as_mut()[written..written + take]
                        .copy_from_slice(&self.pending[self.pending_pos..self.pending_pos + take]);
                    self.pending_pos += take;
                    written += take;
                    self.emit_remaining -= take as u64;
                    continue;
                }
                if self.inner_eof {
                    break;
                }
                self.pending.clear();
                self.pending_pos = 0;
                let scratch = self.budget.allocate(32 * 1024).await?;
                let read = self.inner.read_chunk(scratch).await?;
                for &byte in &read.buffer.as_ref()[..read.bytes_read] {
                    self.state.push_byte(byte, &mut self.pending);
                }
                if read.eof {
                    self.inner_eof = true;
                } else if read.bytes_read == 0 {
                    return Err(invalid("escaped JSON source made no progress"));
                }
            }
            let eof = self.emit_remaining == 0
                || (self.inner_eof && self.pending_pos >= self.pending.len());
            Ok(pull::SourceRead {
                buffer,
                bytes_read: written,
                eof,
            })
        })
    }
}
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn present(value: Option<JsonValue>) -> io::Result<JsonValue> {
    value.ok_or_else(|| invalid("canonical tool result field is missing"))
}
async fn required(
    source: &JsonSource,
    path: &[&str],
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<JsonValue> {
    present(json::field(source, path, budget.clone()).await?)
}
async fn reference_value(
    value: JsonValue,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<ContentRef> {
    let mut fields = json::fields(&value.source, &["digest", "bytes"], budget.clone())
        .await?
        .into_iter();
    let digest = present(fields.next().flatten())?;
    let bytes = present(fields.next().flatten())?;
    let mut cursor = pull::text::bytes(digest.text()?, budget.clone()).open(budget.clone());
    let mut buffer = budget.allocate(71).await?;
    let mut digest = Vec::with_capacity(71);
    loop {
        let read = cursor.read_chunk(buffer).await?;
        // ContentRef's SHA-256 representation, not a generic JSON size limit.
        if digest.len() + read.bytes_read > 71 {
            return Err(invalid("invalid ContentRef SHA-256 digest length"));
        }
        digest.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    let reference = ContentRef {
        digest: String::from_utf8(digest).map_err(io::Error::other)?,
        bytes: json::u64_value(&bytes.source, budget.clone()).await?,
    };
    reference.validate().map_err(invalid)?;
    Ok(reference)
}
async fn member_range(
    source: &JsonSource,
    name: &str,
    budget: &Arc<dyn SourceBudget>,
) -> io::Result<Option<Range<u64>>> {
    let mut cursor = json::ObjectCursor::open(source.clone(), budget.clone()).await?;
    let mut range = None;
    while let Some((field, selected)) = cursor.next_named_spans([name].into_iter()).await? {
        if selected.is_some() {
            range = Some(field.value_range);
        }
    }
    Ok(range)
}

fn literal(bytes: &'static [u8]) -> SourceBytes {
    SourceBytes::Inline(bytes.into())
}

fn joined_json(parts: Vec<SourceBytes>) -> io::Result<JsonSource> {
    Ok(JsonSource::new(SourceBytes::Source(Arc::new(
        JoinedJson::new(parts)?,
    ))))
}

struct JoinedJson {
    parts: Vec<SourceBytes>,
    len: u64,
}
impl JoinedJson {
    fn new(parts: Vec<SourceBytes>) -> io::Result<Self> {
        let len = parts
            .iter()
            .try_fold(0u64, |len, part| len.checked_add(part.len()?))
            .ok_or_else(|| invalid("joined JSON length is unknown or overflows"))?;
        Ok(Self { parts, len })
    }
}
impl ByteSource for JoinedJson {
    fn len(&self) -> Option<u64> {
        Some(self.len)
    }
    fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(JoinedCursor {
            parts: self.parts.clone().into_iter(),
            budget,
            active: None,
        })
    }
    fn slice(&self, range: Range<u64>) -> io::Result<Arc<dyn ByteSource>> {
        if range.start > range.end || range.end > self.len {
            return Err(invalid("joined JSON range exceeds original"));
        }
        let mut parts = Vec::new();
        let mut start = 0;
        for part in &self.parts {
            let end = start + part.len().expect("known reply component length");
            let lower = range.start.max(start);
            let upper = range.end.min(end);
            if lower < upper {
                parts.push(part.slice(lower - start..upper - start)?);
            }
            start = end;
        }
        Ok(Arc::new(Self {
            parts,
            len: range.end - range.start,
        }))
    }
}
struct JoinedCursor {
    parts: std::vec::IntoIter<SourceBytes>,
    budget: Arc<dyn SourceBudget>,
    active: Option<Box<dyn ByteCursor>>,
}
impl ByteCursor for JoinedCursor {
    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> pull::ReadSource<'_> {
        Box::pin(async move {
            loop {
                let cursor = match &mut self.active {
                    Some(cursor) => cursor,
                    None => match self.parts.next() {
                        Some(part) => self.active.insert(part.open(self.budget.clone())),
                        None => {
                            return Ok(pull::SourceRead {
                                buffer,
                                bytes_read: 0,
                                eof: true,
                            });
                        }
                    },
                };
                let mut read = cursor.read_chunk(buffer).await?;
                if read.eof {
                    self.active = None;
                } else if read.bytes_read == 0 {
                    return Err(invalid("joined JSON component made no progress"));
                }
                if read.bytes_read != 0 {
                    read.eof = self.active.is_none() && self.parts.len() == 0;
                    return Ok(read);
                }
                buffer = read.buffer;
            }
        })
    }
}
#[derive(Clone)]
struct ScopedByteSource {
    reader: ToolResultReader,
    reference: ContentRef,
    range: Range<u64>,
}
impl ByteSource for ScopedByteSource {
    fn len(&self) -> Option<u64> {
        Some(self.range.end - self.range.start)
    }
    fn open(&self, _: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(Cursor {
            source: self.clone(),
            offset: self.range.start,
        })
    }
    fn slice(&self, range: Range<u64>) -> io::Result<Arc<dyn ByteSource>> {
        if range.start > range.end || range.end > self.range.end - self.range.start {
            return Err(invalid("source range exceeds original"));
        }
        let mut source = self.clone();
        source.range = self.range.start + range.start..self.range.start + range.end;
        Ok(Arc::new(source))
    }
}
struct Cursor {
    source: ScopedByteSource,
    offset: u64,
}
impl ByteCursor for Cursor {
    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> pull::ReadSource<'_> {
        Box::pin(async move {
            let current = self.source.reader.cancelled()?;
            let count = (self.source.range.end - self.offset)
                .min(buffer.as_ref().len() as u64)
                .min(u64::from(u32::MAX)) as u32;
            if count == 0 && self.offset < self.source.range.end {
                return Err(invalid("empty source work buffer"));
            }
            let bytes = if count == 0 {
                Vec::new()
            } else {
                match self.source.reader.access.as_ref() {
                    Access::Live { history, cut, run } => {
                        history
                            .chunk(cut, *run, &self.source.reference, self.offset, count)
                            .await
                    }
                    Access::Leased { run, .. } => {
                        let (history, cut, _) = current.expect("bound reader");
                        history
                            .chunk(&cut, *run, &self.source.reference, self.offset, count)
                            .await
                    }
                    Access::Snapshot { snapshot, .. } | Access::Imported { snapshot, .. } => {
                        snapshot
                            .chunk(&self.source.reference, self.offset, count)
                            .await
                    }
                }
                .map_err(io::Error::other)?
            };
            if bytes.len() != count as usize {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "original source length changed",
                ));
            }
            buffer.as_mut()[..bytes.len()].copy_from_slice(&bytes);
            self.offset += bytes.len() as u64;
            Ok(pull::SourceRead {
                buffer,
                bytes_read: bytes.len(),
                eof: self.offset == self.source.range.end,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Admission, ContentBlob, DriverDomain, Store};
    use maka_agent_facts::durable::{
        AcceptedResult, BlockerId, ModelAttemptId, RiskDecision, RunOrigin, RunOwner, RunSpec,
        ToolKey, UnixMillis,
    };
    use maka_agent_facts::tool_output::{AcceptedToolResult, CellFinalEvidence};
    use maka_event_log::{
        RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use serde_json::json;

    struct TestBudget;
    impl SourceBudget for TestBudget {
        fn allocate(&self, minimum: usize) -> pull::Allocate<'_> {
            Box::pin(async move { Ok(ChargedBuffer::new(vec![0u8; minimum.max(1)], ())) })
        }
    }

    fn dummy_recovery_ref() -> maka_plugin_core::operation::RecoveryRef {
        maka_plugin_core::operation::RecoveryRef {
            source: maka_plugin_core::deployment::DeploymentRef {
                state_domain: "a".repeat(64),
                deployment: uuid::Uuid::new_v4(),
                revision: 1,
            },
            namespace: serde_json::from_value(json!([uuid::Uuid::new_v4()])).unwrap(),
            export: "test_export".into(),
            method: "test_method".into(),
            operation: uuid::Uuid::new_v4(),
            fingerprint: format!("sha256-{}", "a".repeat(64)),
            contract: maka_plugin_core::operation::RecoveryContract {
                name: "test_contract".into(),
                version: 1,
                transport: maka_plugin_core::contract::Transport::Local,
                digest: format!("sha256-{}", "b".repeat(64)),
            },
            recovery: maka_plugin_core::operation::RecoveryProtocol::JournalV1,
        }
    }

    #[tokio::test]
    async fn accepted_tool_result_variants_are_all_classified() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root_owner = RootOwner::create(
            &base.join("root"),
            &RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            },
        )
        .unwrap();
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": uuid::Uuid::new_v4(), "namespace": [uuid::Uuid::new_v4()]}),
        )
        .unwrap();
        let session = "sess-1";
        let run = RunId::new();
        let empty = ContentBlob::json(&json!({})).unwrap();
        let input_text = maka_agent_facts::input::MessageInput::from("hello".to_string());
        let msg = maka_agent_facts::message::RootSourceMessage {
            message: maka_agent_facts::input::DeliveredMessage {
                message_id: format!("m-{}", uuid::Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
            submitted_placement: maka_agent_facts::message::Placement::CurrentTurn,
            disposition: maka_agent_facts::message::MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&maka_agent_facts::input::RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .unwrap();
        let return_blob = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
            schema_version: maka_agent_facts::durable::SCHEMA_VERSION,
            artifacts: Vec::new(),
            body: json!({"ok": true}),
        })
        .unwrap();
        let return_ref = return_blob.reference().clone();
        let spec = RunSpec {
            schema_version: maka_agent_facts::durable::SCHEMA_VERSION,
            session_id: session.into(),
            owner: owner.clone(),
            turn_id: uuid::Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: maka_agent_facts::durable::Trigger::Message {
                message_id: format!("m-{}", uuid::Uuid::new_v4()),
            },
            workspace: "/tmp".into(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: uuid::Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: serde_json::from_value(json!({
                "kind": "executor",
                "selection": { "executor": "codex", "settings": {} },
                "descriptor": empty.reference(),
            }))
            .unwrap(),
            collaboration: maka_agent_facts::execution::CollaborationMode::Agent,
            language: maka_agent_facts::language::Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: return_ref.clone(),
            tool_selection: empty.reference().clone(),
            input: input.reference().clone(),
            budget: maka_agent_facts::durable::Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        };
        store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(10),
                vec![input, empty, return_blob],
            ))
            .await
            .unwrap();

        let history = SessionHistory::new(data, owner, session.into());
        let cut = history.capture().await.unwrap();
        let stop = CancellationToken::new();
        let reader = ToolResultReader::live(&history, &cut, run, &stop);

        let fact = Fact::ToolResultAccepted {
            tool: ToolKey {
                attempt: ModelAttemptId::new(),
                call: "call-1".into(),
            },
            result: return_ref.clone(),
            outcome: AcceptedResult::ProviderOutcomeUnknown,
        };
        let budget: Arc<dyn SourceBudget> = Arc::new(TestBudget);

        let mut lease = LiveReadLease::default();
        let first_stop = CancellationToken::new();
        let guard = lease.bind(&history, &cut, &first_stop);
        let source = guard.reader(run).source(&return_ref).await.unwrap();
        let mut cursor = source.bytes().open(budget.clone());
        let first = cursor
            .read_chunk(budget.allocate(8).await.unwrap())
            .await
            .unwrap();
        assert_eq!(first.bytes_read, 8);
        drop(guard);
        assert!(lease.0.lock().unwrap().is_none());
        assert_eq!(
            cursor.read_chunk(first.buffer).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied,
        );

        first_stop.cancel();
        let guard = lease.bind(&history, &cut, &stop);
        let next = cursor
            .read_chunk(budget.allocate(8).await.unwrap())
            .await
            .unwrap();
        assert_eq!(next.bytes_read, 8);
        drop(guard);
        assert!(lease.0.lock().unwrap().is_none());

        let variants = vec![
            AcceptedToolResult::ProviderOutcomeUnknown,
            AcceptedToolResult::OutcomeUnknown {
                diagnostic: "timed out".into(),
            },
            AcceptedToolResult::RecoveredCell {
                cell: maka_agent_facts::cells::CellId::new(),
                evidence: CellFinalEvidence::Completed {
                    result: return_ref.clone(),
                },
            },
            AcceptedToolResult::Local {
                result: return_ref.clone(),
            },
            AcceptedToolResult::Host {
                result: return_ref.clone(),
            },
            AcceptedToolResult::ObservedOperation {
                reply: maka_agent_facts::operation::RecordedOperationReply {
                    reference: dummy_recovery_ref(),
                    receipt: maka_plugin_core::operation::Receipt::Recorded {
                        outcome: maka_plugin_core::operation::OperationOutcome::Unknown {
                            diagnostic: "lost".into(),
                        },
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                },
            },
            AcceptedToolResult::Operation {
                reply: maka_plugin_core::operation::OperationReply {
                    reference: dummy_recovery_ref(),
                    receipt: maka_plugin_core::operation::Receipt::Recorded {
                        outcome: maka_plugin_core::operation::OperationOutcome::Unknown {
                            diagnostic: "lost".into(),
                        },
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                },
                result: None,
            },
            AcceptedToolResult::Operation {
                reply: maka_plugin_core::operation::OperationReply {
                    reference: dummy_recovery_ref(),
                    receipt: maka_plugin_core::operation::Receipt::Recorded {
                        outcome: maka_plugin_core::operation::OperationOutcome::Unknown {
                            diagnostic: "lost".into(),
                        },
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                },
                result: Some(return_ref.clone()),
            },
            AcceptedToolResult::Provider {
                output: json!({"text": "ok"}),
                is_error: false,
                provider_options: None,
            },
            AcceptedToolResult::Rejected {
                diagnostic: "denied".into(),
            },
            AcceptedToolResult::RiskAdjudicated {
                blocker: BlockerId::new(),
                decision: RiskDecision::CancelBlockedRun {
                    diagnostic: "risk".into(),
                },
            },
        ];

        #[derive(Debug, PartialEq, Eq)]
        enum ExpectedClass {
            Returned,
            OperationReply,
            Provider,
            Direct,
        }

        for variant in variants {
            let expected = match &variant {
                AcceptedToolResult::Local { .. }
                | AcceptedToolResult::Host { .. }
                | AcceptedToolResult::Operation {
                    result: Some(_), ..
                } => ExpectedClass::Returned,
                AcceptedToolResult::ObservedOperation { .. }
                | AcceptedToolResult::Operation { result: None, .. } => {
                    ExpectedClass::OperationReply
                }
                AcceptedToolResult::Provider { .. } => ExpectedClass::Provider,
                AcceptedToolResult::ProviderOutcomeUnknown
                | AcceptedToolResult::OutcomeUnknown { .. }
                | AcceptedToolResult::RecoveredCell { .. }
                | AcceptedToolResult::Rejected { .. }
                | AcceptedToolResult::RiskAdjudicated { .. } => ExpectedClass::Direct,
            };
            let bytes = serde_json::to_vec(&variant).unwrap();
            let source = JsonSource::new(SourceBytes::Inline(bytes.into()));
            let classified = reader
                .classify_result(&fact, &return_ref, source, None, budget.clone())
                .await
                .unwrap_or_else(|err| panic!("failed to classify {variant:?}: {err}"));
            let actual = match classified {
                ToolResultSource::Returned(_) => ExpectedClass::Returned,
                ToolResultSource::OperationReply { .. } => ExpectedClass::OperationReply,
                ToolResultSource::Provider(_) => ExpectedClass::Provider,
                ToolResultSource::Direct(_) => ExpectedClass::Direct,
                ToolResultSource::External { .. } => {
                    panic!("unexpected external class for {variant:?}")
                }
            };
            assert_eq!(
                actual, expected,
                "unexpected classification for {variant:?}"
            );
        }
    }

    #[tokio::test]
    async fn operation_reply_unwrap_boundary_contracts() {
        use maka_plugin_core::operation::{OperationReply, Receipt};
        use serde_json::{Value, to_vec};
        let budget: Arc<dyn SourceBudget> = Arc::new(TestBudget);
        let src = |bytes: Vec<u8>| JsonSource::new(SourceBytes::Inline(bytes.into()));
        let read = async |source: JsonSource| {
            let bytes = read_bounded_source_bytes(&source, &budget, 64 * 1024)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        let reply: OperationReply = OperationReply {
            reference: dummy_recovery_ref(),
            receipt: Receipt::Unavailable {
                diagnostic: "offline".into(),
            },
        };
        let raw = json!({"receipt":reply.receipt,"reference":reply.reference});
        let ordered = src(to_vec(&reply).unwrap());
        let peeled = maybe_unwrap_operation_reply(ordered, budget.clone())
            .await
            .unwrap();
        assert_eq!(read(peeled).await, "offline");

        let mut oversized = raw.clone();
        oversized["reference"]["method"] = json!("x".repeat(MAX_OPERATION_REFERENCE_BYTES));
        let unchanged =
            maybe_unwrap_operation_reply(src(to_vec(&oversized).unwrap()), budget.clone())
                .await
                .unwrap();
        assert_eq!(read(unchanged).await, oversized);

        for format in ["operation", "json"] {
            let envelope = src(to_vec(&json!({
                "schemaVersion": SCHEMA_VERSION, "artifacts": [],
                "body": {
                    "output": {"format":format, "value":raw},
                    "projection": {"kind":"json", "value":raw},
                    "is_error": true
                }
            }))
            .unwrap());
            let returned = ToolResultReader::returned(envelope, budget.clone())
                .await
                .unwrap();
            let fields = returned.fields(budget.clone()).await.unwrap().unwrap();
            let Some(ToolProjectionSource::Json(projection)) =
                fields.projection(budget.clone()).await.unwrap()
            else {
                panic!("expected JSON");
            };
            let expected = if format == "operation" {
                json!("offline")
            } else {
                raw.clone()
            };
            for output in [
                fields.display_value(budget.clone()).await,
                projection.display_value(budget.clone()).await,
            ] {
                assert_eq!(read(output.unwrap()).await, expected);
            }
            assert_eq!(read(fields.value(budget.clone()).await.unwrap()).await, raw);
            let archived = fields.projection(budget.clone()).await.unwrap().unwrap();
            assert_eq!(
                read(archived.into_json(budget.clone()).await.unwrap()).await,
                json!({"kind":"json","value":raw})
            );
        }
        struct FailSlice(Option<SourceBytes>);
        impl ByteCursor for FailSlice {
            fn read_chunk(&mut self, _: ChargedBuffer) -> pull::ReadSource<'_> {
                Box::pin(async { Err(io::Error::other("injected read error")) })
            }
        }
        impl ByteSource for FailSlice {
            fn len(&self) -> Option<u64> {
                self.0.as_ref().and_then(SourceBytes::len)
            }
            fn open(&self, budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
                self.0
                    .as_ref()
                    .map_or_else(|| Box::new(Self(None)) as _, |bytes| bytes.open(budget))
            }
            fn slice(&self, _: Range<u64>) -> io::Result<Arc<dyn ByteSource>> {
                Ok(Arc::new(Self(None)))
            }
        }
        let failing = JsonSource::new(SourceBytes::Source(Arc::new(FailSlice(Some(
            src(to_vec(&raw).unwrap()).into_bytes(),
        )))));
        assert_eq!(
            maybe_unwrap_operation_reply(failing, budget.clone())
                .await
                .unwrap_err()
                .to_string(),
            "injected read error"
        );
    }
}
