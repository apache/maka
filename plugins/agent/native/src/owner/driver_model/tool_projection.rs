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
        prompt_source::source::{SourceBytes, json},
    },
    read::MAX_PAGE_CHARS,
    tool_output::StoredToolResult,
};
use maka_agent_state::{
    artifacts::SessionScope, session_history::tool_result_source::ToolResultSource,
};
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn archived_imported_tool_result(
        &self,
        snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
        scope: &SessionScope,
        path: &[RunId],
        message_ordinal: u64,
        part_ordinal: u64,
        reference: &ContentRef,
        language: maka_agent_facts::language::Language,
        modalities: maka_agent_facts::configuration::InputModalities,
    ) -> Result<Option<(String, String, ToolOutput)>, RunError> {
        use maka_agent_state::session_history::tool_result_source::ToolResultReader;
        let result = async {
            let work = self.resources.acquire_work().await?;
            let budget = work.budget();
            let original =
                ToolResultReader::imported(snapshot, message_ordinal, &self.cancellation)
                    .source(reference)
                    .await?;
            let mut fields = json::fields(
                &original,
                &["kind", "call_id", "name", "result"],
                budget.clone(),
            )
            .await?
            .into_iter();
            let kind = fields
                .next()
                .flatten()
                .ok_or_else(|| RunError::InvalidInput("imported part has no kind".into()))?;
            if !json::text_eq(&kind.text()?, "tool_return", budget.clone()).await? {
                return Ok(None);
            }
            let call_id = fields.next().flatten().ok_or_else(|| {
                RunError::InvalidInput("imported tool return has no call identity".into())
            })?;
            let name = fields.next().flatten().ok_or_else(|| {
                RunError::InvalidInput("imported tool return has no tool name".into())
            })?;
            let returned = fields.next().flatten().ok_or_else(|| {
                RunError::InvalidInput("imported tool return has no result".into())
            })?;
            let ToolResultSource::Returned(returned) =
                ToolResultReader::returned(returned.source, budget.clone()).await?
            else {
                unreachable!("canonical ToolReturn decoder returns its original body")
            };
            let fields = returned.fields(budget.clone()).await?;
            let projection = fields
                .projection(budget.clone())
                .await?
                .ok_or_else(|| {
                    RunError::InvalidInput("imported ToolReturn has no projection".into())
                })?
                .into_json(budget.clone())
                .await?;
            let is_error = fields.is_error(budget.clone()).await?;
            let display_budget = fields.display_budget_chars(budget.clone()).await?;
            let call_id = imported_identifier(call_id.source, budget.clone()).await?;
            let name = imported_identifier(name.source, budget.clone()).await?;
            let address = maka_agent_facts::history::HistoryRowAddress::Imported {
                path: path.to_vec(),
                snapshot: snapshot.id(),
                message_ordinal,
                part_ordinal,
            };
            let Some(archived) = prepare_imported_source_with_budget(
                &address,
                call_id.clone(),
                name.clone(),
                projection,
                display_budget.unwrap_or(MAX_PAGE_CHARS),
                budget,
                &self.cancellation,
            )
            .await?
            else {
                return Ok(None);
            };
            drop(work);
            let output = preparation::project_durable_projection(
                preparation::MediaSource::Snapshot {
                    snapshot,
                    scope: scope.clone().into(),
                },
                &archived,
                is_error,
                language,
                self.media_projection(modalities),
                &self.resources,
                &self.cancellation,
            )
            .await?;
            Ok(Some((call_id, name, output)))
        }
        .await;
        result.map_err(|error| match error {
            RunError::Preparation(error)
                if error.kind() == std::io::ErrorKind::Interrupted
                    && self.cancellation.is_cancelled() =>
            {
                RunError::Cancelled
            }
            error => error,
        })
    }
}

async fn imported_identifier(
    source: maka_agent_facts::model::prompt_source::source::JsonSource,
    budget: Arc<dyn maka_agent_facts::model::prompt_source::source::SourceBudget>,
) -> Result<String, RunError> {
    let length = source
        .bytes()
        .len()
        .and_then(|length| usize::try_from(length).ok())
        .ok_or_else(|| {
            RunError::InvalidInput("imported identity has no bounded original span".into())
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
                RunError::InvalidInput("imported identity source length changed".into())
            })?;
        target.as_mut()[offset..end].copy_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        offset = end;
        buffer = read.buffer;
        if read.eof {
            break;
        }
        if read.bytes_read == 0 {
            return Err(RunError::InvalidInput(
                "imported identity source made no progress".into(),
            ));
        }
    }
    if offset != length {
        return Err(RunError::InvalidInput(
            "imported identity source was truncated".into(),
        ));
    }
    serde_json::from_slice(&target.as_ref()[..length]).map_err(RunError::Json)
}
