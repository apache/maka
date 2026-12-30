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

use super::*;
use maka_agent_facts::{
    archive::{prepare_imported_source_with_budget, prepare_source_projection},
    artifact::ToolReturn,
    model::{
        ModelToolCall,
        prompt_source::source::{
            JsonSource, SourceBudget, SourceBytes, TextEncoding, TextSource, json,
        },
    },
    read::MAX_PAGE_CHARS,
    tool_output::{DurableToolProjection, StoredToolResult},
};
use maka_agent_state::session_history::{snapshot::Snapshot, tool_result_source::ToolResultSource};
use maka_model::prompt::ToolOutput;

const MAX_INLINE_REPLAY_BYTES: usize = 8 * 1024;

impl DriverModel {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn project_accepted_fact(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        through: u64,
        original_cells: &BTreeMap<maka_agent_facts::cells::CellId, FrozenCellKnowledge>,
        fact: &RecordedFact,
        call: &ModelToolCall,
        modalities: maka_agent_facts::configuration::InputModalities,
        preloaded: Option<&PreloadedContents>,
    ) -> Result<ToolOutput, RunError> {
        let Fact::ToolResultAccepted { result, .. } = &fact.fact else {
            return Err(RunError::InvalidInput(
                "archive source is not an accepted tool result".into(),
            ));
        };
        let work = self.resources.acquire_work().await?;
        let budget = work.budget();
        let failed = |error: std::io::Error| {
            if error.kind() == std::io::ErrorKind::Interrupted && self.cancellation.is_cancelled() {
                RunError::Cancelled
            } else {
                RunError::Preparation(error)
            }
        };
        // Legacy Operation evidence can embed a large receipt alongside the
        // original return ref. Classify it before any typed decode.
        let mut tool_reader = reader.tool_result_reader(view.run, &self.cancellation);
        if let Some(preloaded) = preloaded {
            tool_reader = tool_reader.with_preloaded(preloaded.clone());
        }
        let (original, selected) = tool_reader
            .result_for_replay(&fact.fact, result, MAX_INLINE_REPLAY_BYTES, budget.clone())
            .await
            .map_err(failed)?;
        let inline = if let ToolResultSource::Returned(returned) = selected {
            let fields = returned.fields(budget.clone()).await.map_err(failed)?;
            let projection = fields
                .projection(budget.clone())
                .await
                .map_err(failed)?
                .ok_or_else(|| {
                    RunError::InvalidInput("original ToolReturn has no projection".into())
                })?
                .into_json(budget.clone())
                .await
                .map_err(failed)?;
            let is_error = fields.is_error(budget.clone()).await.map_err(failed)?;
            let display_budget = fields
                .display_budget_chars(budget.clone())
                .await
                .map_err(failed)?;
            let archived = prepare_source_projection(
                fact.id.to_string(),
                call.id.clone(),
                call.name.clone(),
                projection,
                display_budget.unwrap_or(MAX_PAGE_CHARS),
                budget.clone(),
                &self.cancellation,
            )
            .await
            .map_err(failed)?;
            if let Some(archived) = archived {
                drop(budget);
                drop(work);
                return preparation::project_durable_projection(
                    reader.media_source(
                        maka_agent_state::artifacts::ArtifactScope {
                            owner: view.spec.owner.clone(),
                            session: view.spec.session_id.clone(),
                            run: view.run,
                            through,
                        }
                        .into(),
                    ),
                    &archived,
                    is_error,
                    view.spec.language,
                    self.media_projection(modalities),
                    &self.resources,
                    &self.cancellation,
                )
                .await;
            }
            match returned.into_envelope().into_bytes() {
                SourceBytes::Inline(bytes) => Some(bytes),
                SourceBytes::Source(_) => None,
            }
        } else {
            None
        };
        drop(budget);
        drop(work);
        let evidence = match original.into_bytes() {
            SourceBytes::Inline(bytes) => serde_json::from_slice(&bytes).map_err(RunError::Json)?,
            SourceBytes::Source(_) => reader.decode(view.run, result).await?,
        };
        self.project_accepted(
            reader,
            view,
            through,
            original_cells,
            evidence,
            modalities,
            inline.as_deref(),
        )
        .await
    }

    pub(super) async fn returned_projection(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        through: u64,
        result: &ContentRef,
        inline: Option<&[u8]>,
        modalities: maka_agent_facts::configuration::InputModalities,
    ) -> Result<ToolOutput, RunError> {
        let returned: ToolReturn<StoredToolResult> = match inline {
            Some(bytes) => serde_json::from_slice(bytes).map_err(RunError::Json)?,
            None => reader.decode(view.run, result).await?,
        };
        returned
            .validate()
            .map_err(|_| unsupported("tool-return-envelope-version"))?;
        let body = match returned.body {
            StoredToolResult::Inline(body) => *body,
            StoredToolResult::Operation(body) => {
                let reply = reader.operation_reply(view.run, &body.operation).await?;
                body.resolve(reply)
                    .map_err(|reason| RunError::InvalidInput(reason.into()))?
            }
            StoredToolResult::CellCompleted(body) => {
                let result_ref = body.result_ref().ok_or_else(|| {
                    RunError::InvalidInput(
                        "shared cell projection missing completed result ref".into(),
                    )
                })?;
                let obs: maka_agent_facts::cells::CellObservation =
                    reader.decode(view.run, result_ref).await?;
                body.resolve(&obs)
                    .map_err(|reason| RunError::InvalidInput(reason.into()))?
            }
        };
        preparation::project_returned_tool_from(
            reader.media_source(
                maka_agent_state::artifacts::ArtifactScope {
                    owner: view.spec.owner.clone(),
                    session: view.spec.session_id.clone(),
                    run: view.run,
                    through,
                }
                .into(),
            ),
            &body,
            view.spec.language,
            self.media_projection(modalities),
            &self.resources,
            &self.cancellation,
        )
        .await
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ImportedKind {
    ToolReturn,
}

#[derive(Deserialize)]
struct ImportedTool<P> {
    #[serde(rename = "kind")]
    _kind: ImportedKind,
    call_id: String,
    name: String,
    result: ToolReturn<ImportedBody<P>>,
}

#[derive(Deserialize)]
struct ImportedBody<P> {
    #[serde(rename = "output")]
    _output: serde::de::IgnoredAny,
    projection: P,
    is_error: bool,
    display_budget_chars: Option<usize>,
}

async fn read_tool<P: serde::de::DeserializeOwned + Send + 'static>(
    snapshot: &Snapshot,
    ordinal: u64,
    reference: &ContentRef,
) -> Result<ImportedTool<P>, RunError> {
    let tool: ImportedTool<P> = snapshot
        .with_imported_content(ordinal, reference, |reader| {
            Ok(serde_json::from_reader(std::io::BufReader::new(reader)))
        })
        .await?
        .map_err(RunError::Json)?;
    if tool.name.is_empty() || tool.call_id.is_empty() {
        return Err(RunError::InvalidInput(
            "invalid imported tool result identity".into(),
        ));
    }
    tool.result
        .validate()
        .map_err(|reason| RunError::InvalidInput(reason.into()))?;
    Ok(tool)
}

pub(crate) async fn imported_tool(
    snapshot: &Snapshot,
    path: &[RunId],
    message_ordinal: u64,
    part_ordinal: u64,
    reference: &ContentRef,
    resources: &ModelPreparationResources,
    stop: &CancellationToken,
) -> Result<(String, String, DurableToolProjection, bool), RunError> {
    use maka_agent_state::session_history::tool_result_source::ToolResultReader;
    if reference.bytes <= MAX_PAGE_CHARS as u64 {
        let tool = read_tool::<DurableToolProjection>(snapshot, message_ordinal, reference).await?;
        let body = tool.result.body;
        if body
            .display_budget_chars
            .is_none_or(|limit| reference.bytes <= limit as u64)
        {
            return Ok((tool.call_id, tool.name, body.projection, body.is_error));
        }
    }
    let result = async {
        let work = resources.acquire_work().await?;
        let budget = work.budget();
        let tool = read_tool::<serde::de::IgnoredAny>(snapshot, message_ordinal, reference).await?;
        let original = ToolResultReader::imported(snapshot, message_ordinal, stop)
            .source(reference)
            .await?;
        let projection = projection_source(original, budget.clone()).await?;
        let address = maka_agent_facts::history::HistoryRowAddress::Imported {
            path: path.to_vec(),
            snapshot: snapshot.id(),
            message_ordinal,
            part_ordinal,
        };
        let archived = prepare_imported_source_with_budget(
            &address,
            tool.call_id.clone(),
            tool.name.clone(),
            projection.clone(),
            tool.result
                .body
                .display_budget_chars
                .unwrap_or(MAX_PAGE_CHARS),
            budget.clone(),
            stop,
        )
        .await?;
        let projection = match archived {
            Some(projection) => projection,
            None => read_projection(projection, budget).await?,
        };
        Ok((
            tool.call_id,
            tool.name,
            projection,
            tool.result.body.is_error,
        ))
    }
    .await;
    result.map_err(|error| match error {
        RunError::Preparation(error)
            if error.kind() == std::io::ErrorKind::Interrupted && stop.is_cancelled() =>
        {
            RunError::Cancelled
        }
        error => error,
    })
}

async fn projection_source(
    source: JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> Result<JsonSource, RunError> {
    use json::JsonStructureEvent::{End, Value};
    let missing = || RunError::InvalidInput("imported tool result lacks projection".into());
    let mut cursor = json::StructureCursor::open(source.clone(), budget.clone()).await?;
    let Some(Value(mut parent)) = cursor.next().await? else {
        return Err(missing());
    };
    for name in ["result", "body", "projection"] {
        loop {
            match cursor.next().await?.ok_or_else(missing)? {
                End { ordinal, .. } if ordinal == parent.ordinal => return Err(missing()),
                Value(value) if value.parent == Some(parent.ordinal) => {
                    let key = value.key_range.clone().ok_or_else(missing)?;
                    let text =
                        TextSource::new(source.bytes().slice(key)?, TextEncoding::JsonString);
                    if json::text_eq(&text, name, budget.clone()).await? {
                        parent = value;
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    while let Some(event) = cursor.next().await? {
        if let End { ordinal, end } = event
            && ordinal == parent.ordinal
        {
            return Ok(source.slice(parent.start..end)?);
        }
    }
    Err(missing())
}

async fn read_projection(
    source: JsonSource,
    budget: Arc<dyn SourceBudget>,
) -> Result<DurableToolProjection, RunError> {
    let length = source
        .bytes()
        .len()
        .and_then(|length| usize::try_from(length).ok())
        .ok_or_else(|| {
            RunError::InvalidInput("imported projection has no bounded original span".into())
        })?;
    let mut target = budget.allocate(length).await?;
    let mut cursor = source.bytes().open(budget.clone());
    let mut buffer = budget.allocate(32 * 1024).await?;
    let mut offset = 0usize;
    loop {
        let read = cursor.read_chunk(buffer).await?;
        let end = offset
            .checked_add(read.bytes_read)
            .filter(|end| *end <= length)
            .ok_or_else(|| {
                RunError::InvalidInput("imported projection source length changed".into())
            })?;
        target.as_mut()[offset..end].copy_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        offset = end;
        buffer = read.buffer;
        if read.eof {
            break;
        }
        if read.bytes_read == 0 {
            return Err(RunError::InvalidInput(
                "imported projection source made no progress".into(),
            ));
        }
    }
    if offset != length {
        return Err(RunError::InvalidInput(
            "imported projection source was truncated".into(),
        ));
    }
    serde_json::from_slice(&target.as_ref()[..length]).map_err(RunError::Json)
}
