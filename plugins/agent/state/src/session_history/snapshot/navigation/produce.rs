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
//! Deterministic document rendering; source bytes stay behind the shared reader.
use super::*;
use crate::{
    recall::document::{self, Rule},
    session_history::tool_result_source::{
        ToolProjectionSource, ToolResultFields, ToolResultReader, ToolResultSource,
        unwrap_operation_reply, unwrap_operation_result,
    },
};
use maka_agent_facts::{
    cells::{CellEvent, CellId},
    executor::Output,
    history_snapshot::ImportedMessage,
    model::ModelPart,
    model::prompt_source::source::{
        self as pull, ChargedBuffer, JsonSource, SourceBudget, SourceBytes,
        json::{self, JsonKind, JsonStructureEvent, JsonValue},
    },
};
use serde::de::DeserializeOwned;
use std::{io, sync::Arc};

struct Budget(Arc<tokio::sync::Semaphore>);
impl SourceBudget for Budget {
    fn allocate(&self, n: usize) -> pull::Allocate<'_> {
        Box::pin(async move {
            let permit = self
                .0
                .clone()
                .try_acquire_many_owned(u32::try_from(n).map_err(io::Error::other)?)
                .map_err(|_| io::Error::other("navigation source work budget exhausted"))?;
            Ok(ChargedBuffer::new(vec![0; n], permit))
        })
    }
}
pub(super) struct Producer {
    snapshot: Snapshot,
    stop: CancellationToken,
    budget: Arc<dyn SourceBudget>,
    run: Option<RunSource>,
    imported: Option<(u64, ImportedMessage)>,
    catalog: CatalogBuilder,
    imported_preview: Option<String>,
    imported_after: Option<u64>,
    imported_page: std::vec::IntoIter<(u64, ImportedMessage)>,
    imported_eof: bool,
    imported_source: bool,
    model_start: Option<u64>,
    last_delta_position: HashMap<
        (
            RunId,
            maka_agent_facts::durable::ExternalTaskId,
            String,
            bool,
        ),
        u64,
    >,
}
impl Producer {
    pub async fn new(snapshot: Snapshot, stop: CancellationToken) -> Result<Self, StoreError> {
        let catalog = CatalogBuilder::new(&snapshot).await?;
        let header = snapshot.data.query(read::Header(snapshot.clone())).await?;
        Ok(Self {
            snapshot,
            stop,
            budget: Arc::new(Budget(Arc::new(tokio::sync::Semaphore::new(
                2 * 1024 * 1024,
            )))),
            run: None,
            imported: None,
            catalog,
            imported_preview: None,
            imported_after: None,
            imported_page: Vec::new().into_iter(),
            imported_eof: false,
            model_start: match &header.origin {
                Origin::Imported { model_start, .. } => *model_start,
                _ => None,
            },
            imported_source: matches!(header.origin, Origin::Imported { .. }),
            last_delta_position: HashMap::new(),
        })
    }
    fn flush_imported(&mut self) -> Result<(), StoreError> {
        if let Some((ordinal, message)) = self.imported.take() {
            if self.model_start == Some(ordinal)
                && message.role == maka_agent_facts::history_snapshot::HistoricalRole::Context
            {
                self.imported_preview = None;
                return Ok(());
            }
            self.catalog
                .observe_imported(&message, self.imported_preview.take())?;
        }
        Ok(())
    }
    async fn next_imported(&mut self) -> Result<Option<(u64, ImportedMessage)>, StoreError> {
        loop {
            check(&self.stop)?;
            if let Some(item) = self.imported_page.next() {
                return Ok(Some(item));
            }
            if self.imported_eof {
                return Ok(None);
            }
            let page = self.snapshot.imported(self.imported_after, 256).await?;
            self.imported_eof = page.next.is_none();
            self.imported_after = page.next;
            self.imported_page = page.items.into_iter();
        }
    }
    async fn imported_message(&mut self, ordinal: u64) -> Result<(), StoreError> {
        self.flush_imported()?;
        while let Some((n, message)) = self.next_imported().await? {
            if n == ordinal {
                self.imported = Some((n, message));
                return Ok(());
            }
            if n > ordinal || !message.parts.is_empty() {
                return Err(invalid(
                    "imported message positions do not match original headers",
                ));
            }
            self.catalog.observe_imported(&message, None)?;
        }
        Err(invalid("original imported header unavailable"))
    }
    pub async fn finish(mut self) -> Result<CatalogBuilder, StoreError> {
        self.flush_imported()?;
        if self.imported_source {
            while let Some((_, message)) = self.next_imported().await? {
                if !message.parts.is_empty() {
                    return Err(invalid("imported message has no indexed original parts"));
                }
                self.catalog.observe_imported(&message, None)?;
            }
        }
        Ok(self.catalog)
    }
    pub(super) async fn document(
        &mut self,
        row: &SnapshotPosition,
        batch: &mut Batch,
    ) -> Result<(), StoreError> {
        check(&self.stop)?;
        match row {
            SnapshotPosition::Canonical {
                run,
                sequence,
                fact,
                item_index,
                ..
            } => {
                Box::pin(self.canonical_document(batch, row, *run, *sequence, *fact, *item_index))
                    .await
            }
            SnapshotPosition::Imported {
                message_ordinal,
                part_ordinal,
                ..
            } => {
                Box::pin(self.imported_document(batch, row, *message_ordinal, *part_ordinal)).await
            }
        }
    }

    async fn canonical_document(
        &mut self,
        batch: &mut Batch,
        row: &SnapshotPosition,
        run: RunId,
        sequence: u64,
        fact: FactId,
        item_index: u64,
    ) -> Result<(), StoreError> {
        if self.run.as_ref().is_none_or(|s| s.run != run) {
            self.run = Some(self.snapshot.run_source(run).await?);
        }
        let spec = &self.run.as_ref().expect("original Run source loaded").spec;
        let item = self
            .snapshot
            .item(sequence)
            .await?
            .ok_or_else(|| invalid("navigation original fact is unavailable"))?;
        if item.recorded.id != fact || item.recorded.run != run {
            return Err(StoreError::EventConflict);
        }
        self.catalog.observe_canonical(spec, &item)?;
        let compact = self
            .snapshot
            .position_is_compact(sequence, item_index)
            .await?;
        let rule = if compact {
            document::rule(&item.recorded.fact)
        } else {
            document::rule_for_existing_position(&item.recorded.fact)
        }
        .ok_or_else(|| invalid("source position has no Recall document rule"))?;
        let reader = ToolResultReader::snapshot(&self.snapshot, run, &self.stop);
        let mut metadata = Metadata {
            turn: Some(spec.turn_id.clone()),
            imported_turn: None,
            role: AuthorRole::Canonical(Role::Assistant),
            origin: None,
        };
        if matches!(rule, Rule::Admission | Rule::QueueSources) {
            match Box::pin(self.canonical_input_source(
                batch,
                row,
                sequence,
                item_index,
                &rule,
                &spec.input,
                &reader,
                metadata,
            ))
            .await?
            {
                None => return Ok(()),
                Some(remaining) => metadata = remaining,
            }
        }
        if let Some(role) = canonical_role(&rule, compact) {
            metadata.role = AuthorRole::Canonical(role);
        }
        let body = self
            .snapshot
            .data
            .query(FactBody(self.snapshot.clone(), sequence, fact))
            .await?;
        let raw = reader.source(&body).await.map_err(io_error)?;
        let mut doc = Document::new(batch, row, metadata).await?;
        match rule {
            Rule::Admission => {
                Box::pin(admission_document(
                    &mut doc,
                    &reader,
                    &spec.input,
                    &self.budget,
                ))
                .await?
            }
            Rule::Model(part) => {
                Box::pin(model_document(&mut doc, part, &raw, &self.budget)).await?
            }
            Rule::ExternalPrepared { descriptor, .. } => {
                Box::pin(external_prepared_document(
                    &mut doc,
                    &reader,
                    descriptor,
                    &self.budget,
                ))
                .await?
            }
            Rule::ExternalObserved(diagnostic) => {
                literal(
                    &mut doc,
                    Field::Result,
                    &maka_agent_facts::tool_output::ended_unknown_message(diagnostic),
                )
                .await?;
            }
            Rule::ExternalReturned(output) => {
                Box::pin(external_returned_document(
                    &mut doc,
                    &reader,
                    &item.recorded.fact,
                    output,
                    &self.budget,
                ))
                .await?
            }
            Rule::Returned { result, receipt } => {
                Box::pin(returned_document(
                    &mut doc,
                    &reader,
                    &item.recorded.fact,
                    result,
                    receipt,
                    &self.budget,
                ))
                .await?
            }
            Rule::Accepted(result) => {
                Box::pin(accepted_document(
                    &mut doc,
                    &reader,
                    &item.recorded.fact,
                    result,
                    compact,
                    &self.budget,
                ))
                .await?
            }
            Rule::Cell(event) => {
                Box::pin(cell_document(
                    &mut doc,
                    &reader,
                    &item.recorded.fact,
                    &raw,
                    event,
                    compact,
                    &self.budget,
                ))
                .await?
            }
            Rule::External(output) => {
                Box::pin(self.external_document(
                    &mut doc,
                    run,
                    sequence,
                    &item.recorded.fact,
                    &raw,
                    output,
                    compact,
                ))
                .await?
            }
            Rule::Receipt(reply) => {
                Box::pin(receipt_document(
                    &mut doc,
                    &reader,
                    &raw,
                    reply,
                    &self.budget,
                ))
                .await?
            }
            Rule::Failure(text) => literal(&mut doc, Field::FailureMessage, text).await?,
            Rule::Compaction(baseline) => {
                Box::pin(compaction_document(
                    &mut doc,
                    &reader,
                    baseline,
                    &self.budget,
                ))
                .await?
            }
            Rule::QueueSources => {
                unreachable!("input source was handled before document construction")
            }
        }
        doc.finish().await
    }

    #[allow(clippy::too_many_arguments)]
    async fn canonical_input_source(
        &self,
        batch: &mut Batch,
        row: &SnapshotPosition,
        sequence: u64,
        item_index: u64,
        rule: &Rule<'_>,
        spec_input: &ContentRef,
        reader: &ToolResultReader,
        mut metadata: Metadata,
    ) -> Result<Option<Metadata>, StoreError> {
        let page = self
            .snapshot
            .sources(sequence, item_index.checked_sub(1), 1)
            .await?;
        if let Some(source) = page.sources.into_iter().find(|s| s.position == item_index) {
            let json = reader.source(&source.source).await.map_err(io_error)?;
            let origin = json::field(&json, &["origin"], self.budget.clone())
                .await
                .map_err(io_error)?;
            metadata.role = AuthorRole::Canonical(Role::User);
            metadata.origin = match origin {
                Some(v) if v.kind != JsonKind::Null => Some(small(v, &self.budget).await?),
                _ => None,
            };
            let mut doc = Document::new(batch, row, metadata).await?;
            input(
                &mut doc,
                required(&json, &["content"], &self.budget).await?.source,
                &self.budget,
            )
            .await?;
            doc.finish().await?;
            return Ok(None);
        }
        let input_source = match rule {
            Rule::Admission => {
                let original = reader.source(spec_input).await.map_err(io_error)?;
                let kind = required(&original, &["kind"], &self.budget).await?;
                if eq(&kind, "message", &self.budget).await? {
                    match json::field(&original, &["source_messages"], self.budget.clone())
                        .await
                        .map_err(io_error)?
                    {
                        Some(sources) => {
                            array_item(sources.source, item_index, &self.budget).await?
                        }
                        None => None,
                    }
                } else {
                    None
                }
            }
            Rule::QueueSources => {
                return Err(invalid(
                    "snapshot queue source position has no consumed input",
                ));
            }
            _ => unreachable!("input classifier already matched"),
        };
        if let Some(source) = input_source {
            metadata.role = AuthorRole::Canonical(Role::User);
            metadata.origin = match json::field(&source.source, &["origin"], self.budget.clone())
                .await
                .map_err(io_error)?
                .filter(|v| v.kind != JsonKind::Null)
            {
                Some(value) => Some(small(value, &self.budget).await?),
                None => None,
            };
            let mut doc = Document::new(batch, row, metadata).await?;
            input(
                &mut doc,
                required(&source.source, &["content"], &self.budget)
                    .await?
                    .source,
                &self.budget,
            )
            .await?;
            doc.finish().await?;
            return Ok(None);
        }
        Ok(Some(metadata))
    }

    #[allow(clippy::too_many_arguments)]
    async fn external_document(
        &mut self,
        doc: &mut Document<'_>,
        run: RunId,
        sequence: u64,
        fact: &Fact,
        raw: &JsonSource,
        output: &Output,
        compact: bool,
    ) -> Result<(), StoreError> {
        match output {
            Output::OutputDelta {
                message_id,
                text: delta_text,
            }
            | Output::ThinkingDelta {
                message_id,
                text: delta_text,
            } => {
                let thinking = matches!(output, Output::ThinkingDelta { .. });
                let Fact::ExternalTaskObserved { task, .. } = fact else {
                    return Err(invalid("external delta position has wrong fact kind"));
                };
                let text = if !compact {
                    delta_text.clone()
                } else {
                    let prev = self
                        .last_delta_position
                        .insert((run, *task, message_id.clone(), thinking), sequence);
                    match prev {
                        // First delta position for this stream is S0 (single delta): O(1).
                        None => delta_text.clone(),
                        Some(min_sequence) => {
                            self.snapshot
                                .coalesced_external_delta(
                                    run,
                                    *task,
                                    message_id.clone(),
                                    thinking,
                                    sequence,
                                    min_sequence,
                                )
                                .await?
                        }
                    }
                };
                let mut field = doc
                    .field(
                        if thinking {
                            Field::Thinking
                        } else {
                            Field::Body
                        },
                        thinking,
                    )
                    .await?;
                field.push(text.as_bytes()).await?;
                field.finish().await
            }
            Output::ToolStart { name, .. } => {
                literal(doc, Field::ToolName, name).await?;
                raw_field(
                    doc,
                    Field::Arguments,
                    required(raw, &["fact", "output", "input"], &self.budget)
                        .await?
                        .source,
                    &self.budget,
                )
                .await
            }
            Output::ToolProgress { text, .. } | Output::ToolResult { text, .. } => {
                literal(doc, Field::Result, text).await
            }
            _ => Err(invalid("external position has no document")),
        }
    }

    async fn imported_document(
        &mut self,
        batch: &mut Batch,
        row: &SnapshotPosition,
        message_ordinal: u64,
        part_ordinal: u64,
    ) -> Result<(), StoreError> {
        if self
            .imported
            .as_ref()
            .is_none_or(|(n, _)| *n != message_ordinal)
        {
            self.imported_message(message_ordinal).await?;
        }
        let message = &self
            .imported
            .as_ref()
            .expect("original imported header loaded")
            .1;
        let reference = message
            .parts
            .get(
                usize::try_from(part_ordinal)
                    .map_err(|_| invalid("imported part ordinal overflow"))?,
            )
            .ok_or_else(|| invalid("imported navigation part unavailable"))?;
        let reader = ToolResultReader::imported(&self.snapshot, message_ordinal, &self.stop);
        let source = reader.source(reference).await.map_err(io_error)?;
        let kind = required(&source, &["kind"], &self.budget).await?;
        let metadata = Metadata {
            turn: message.source_turn_id.clone(),
            imported_turn: Some(message.turn_ordinal),
            role: AuthorRole::Imported(message.role),
            origin: None,
        };
        let mut doc = Document::new(batch, row, metadata).await?;
        doc.preview_requested = true;
        if eq(&kind, "input", &self.budget).await? {
            input(
                &mut doc,
                required(&source, &["content"], &self.budget).await?.source,
                &self.budget,
            )
            .await?;
        } else if eq(&kind, "tool_return", &self.budget).await? {
            returned(
                &mut doc,
                ToolResultReader::returned(
                    required(&source, &["result"], &self.budget).await?.source,
                    self.budget.clone(),
                )
                .await
                .map_err(io_error)?,
                &self.budget,
                false,
            )
            .await?;
        } else if eq(&kind, "model", &self.budget).await? {
            model_source(
                &mut doc,
                required(&source, &["part"], &self.budget).await?.source,
                &self.budget,
            )
            .await?;
        } else {
            return Err(invalid("unsupported normalized imported document kind"));
        }
        if let Some(preview) = doc.preview.take().filter(|s| !s.is_empty()) {
            let pending = self.imported_preview.get_or_insert_with(String::new);
            if !pending.is_empty() && pending.chars().count() < 160 {
                pending.push('\n');
            }
            let left = 160usize.saturating_sub(pending.chars().count());
            pending.extend(preview.chars().take(left));
        }
        doc.finish().await
    }
}

fn canonical_role(rule: &Rule<'_>, compact: bool) -> Option<Role> {
    match rule {
        Rule::Admission => Some(Role::User),
        Rule::Cell(CellEvent::ChildPrepared { .. }) if compact => Some(Role::ToolCall),
        Rule::Returned { .. }
        | Rule::ExternalReturned(_)
        | Rule::ExternalObserved { .. }
        | Rule::Accepted(_)
        | Rule::Cell(_)
        | Rule::Receipt(_) => Some(Role::ToolResult),
        Rule::Failure(_) => Some(Role::Failure),
        Rule::Compaction(_) => Some(Role::Compaction),
        Rule::ExternalPrepared { .. } => Some(Role::ToolCall),
        Rule::Model(ModelPart::ToolCall { .. }) => Some(Role::ToolCall),
        Rule::Model(ModelPart::ToolResult { .. }) => Some(Role::ToolResult),
        Rule::External(Output::ToolStart { .. }) => Some(Role::ToolCall),
        Rule::External(Output::ToolProgress { .. } | Output::ToolResult { .. }) => {
            Some(Role::ToolResult)
        }
        _ => None,
    }
}

async fn admission_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    spec_input: &ContentRef,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let original = reader.source(spec_input).await.map_err(io_error)?;
    let kind = required(&original, &["kind"], budget).await?;
    if eq(&kind, "message", budget).await? {
        input(
            doc,
            required(&original, &["content"], budget).await?.source,
            budget,
        )
        .await
    } else if eq(&kind, "code", budget).await? {
        text_field(
            doc,
            Field::Body,
            false,
            required(&original, &["source"], budget).await?,
            budget,
        )
        .await
    } else {
        Err(invalid(
            "historical source marker cannot produce an input document",
        ))
    }
}

async fn model_document(
    doc: &mut Document<'_>,
    part: &ModelPart,
    raw: &JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    model(
        doc,
        part,
        required(raw, &["fact", "part"], budget).await?.source,
        budget,
    )
    .await
}

async fn external_prepared_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    descriptor: &ContentRef,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let source = reader.source(descriptor).await.map_err(io_error)?;
    text_field(
        doc,
        Field::ToolName,
        false,
        required(&source, &["name"], budget).await?,
        budget,
    )
    .await?;
    raw_field(
        doc,
        Field::Arguments,
        required(&source, &["input"], budget).await?.source,
        budget,
    )
    .await
}

async fn external_returned_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    fact: &Fact,
    output: &ContentRef,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let selected = reader
        .result(fact, output, budget.clone())
        .await
        .map_err(io_error)?;
    match selected {
        ToolResultSource::External { .. } => returned(doc, selected, budget, false).await,
        ToolResultSource::Direct(source) => {
            let value = json::inspect(&source, budget.clone())
                .await
                .map_err(io_error)?;
            text_field(doc, Field::Result, false, value, budget).await
        }
        ToolResultSource::Returned(_)
        | ToolResultSource::OperationReply { .. }
        | ToolResultSource::Provider(_) => Err(invalid("Unexpected canonical external return")),
    }
}

async fn returned_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    fact: &Fact,
    result: &ContentRef,
    receipt: Option<&maka_plugin_core::operation::RecoveryRef>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let selected = reader
        .result(fact, result, budget.clone())
        .await
        .map_err(io_error)?;
    returned(doc, selected, budget, false).await?;
    if let Some(receipt) = receipt {
        literal(doc, Field::Receipt, &serde_json::to_string(receipt)?).await?;
    }
    Ok(())
}

async fn accepted_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    fact: &Fact,
    result: &ContentRef,
    compact: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let original = reader.source(result).await.map_err(io_error)?;
    let kind = required(&original, &["kind"], budget).await?;
    let selected = reader
        .result(fact, result, budget.clone())
        .await
        .map_err(io_error)?;
    if let ToolResultSource::Returned(selected) = selected {
        let fields = selected.fields(budget.clone()).await.map_err(io_error)?;
        if eq(&kind, "host", budget).await?
            && !fields.is_operation_output(budget).await.map_err(io_error)?
        {
            raw_field(
                doc,
                Field::Result,
                fields.value(budget.clone()).await.map_err(io_error)?,
                budget,
            )
            .await?;
        }
        returned_projection(doc, &fields, budget, false).await?;
    } else if let ToolResultSource::OperationReply { reply, result } = selected {
        operation_result_document(doc, &reply, result.as_ref(), budget).await?;
    } else if eq(&kind, "provider", budget).await? {
        raw_field(
            doc,
            Field::Result,
            selected.value(budget.clone()).await.map_err(io_error)?,
            budget,
        )
        .await?;
    } else if eq(&kind, "rejected", budget).await? || eq(&kind, "outcome_unknown", budget).await? {
        let source = selected.value(budget.clone()).await.map_err(io_error)?;
        text_field(
            doc,
            Field::Result,
            false,
            json::inspect(&source, budget.clone())
                .await
                .map_err(io_error)?,
            budget,
        )
        .await?;
    } else if eq(&kind, "provider_outcome_unknown", budget).await? {
        literal(doc, Field::Result, "Provider tool outcome unknown").await?;
    } else if eq(&kind, "recovered_cell", budget).await? {
        let cell: CellId = small(required(&original, &["cell"], budget).await?, budget).await?;
        let source = selected.value(budget.clone()).await.map_err(io_error)?;
        let evidence = required(&original, &["evidence", "kind"], budget).await?;
        Box::pin(final_cell(
            doc,
            cell,
            source,
            eq(&evidence, "completed", budget).await?,
            compact,
            budget,
        ))
        .await?;
    }
    Ok(())
}

async fn cell_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    fact: &Fact,
    raw: &JsonSource,
    event: &CellEvent,
    compact: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    if let CellEvent::ChildObserved {
        cell,
        operation,
        reply,
    } = event
    {
        if compact && maka_agent_facts::operation::result_reference(reply).is_some() {
            let compact_receipt = crate::recall::index::compact_operation_receipt(&reply.reference);
            literal(doc, Field::Receipt, &compact_receipt).await?;
            if maka_agent_facts::operation::recorded_settlement(reply).is_some() {
                let value = reader
                    .operation_reply_display(reply, budget.clone())
                    .await
                    .map_err(io_error)?;
                flatten_field(doc, Field::Result, value, budget).await?;
            }
            return Ok(());
        }
        let (receipt, original) = if maka_agent_facts::operation::result_reference(reply).is_some()
        {
            reader
                .cell_child_receipt_with_result(*cell, *operation, reply, budget.clone())
                .await
                .map_err(io_error)?
        } else {
            (
                required(raw, &["fact", "event"], budget).await?.source,
                None,
            )
        };
        raw_field(doc, Field::Receipt, receipt.clone(), budget).await?;
        if maka_agent_facts::operation::recorded_settlement(reply).is_some() {
            if let Some(original) = original {
                let value = unwrap_operation_result(&original, budget.clone())
                    .await
                    .map_err(io_error)?;
                flatten_field(doc, Field::Result, value, budget).await?;
            } else {
                let source = required(&receipt, &["reply"], budget).await?.source;
                operation_result_document(doc, &source, None, budget).await?;
            }
        }
        return Ok(());
    }
    if !compact || matches!(event, CellEvent::ChildRejected { .. }) {
        let receipt = required(raw, &["fact", "event"], budget).await?.source;
        raw_field(doc, Field::Receipt, receipt, budget).await?;
    }
    match event {
        CellEvent::LocalChildReturned { result, .. }
        | CellEvent::ChildResultRecorded { result, .. } => {
            let source = reader
                .result(fact, result, budget.clone())
                .await
                .map_err(io_error)?;
            if compact {
                let default_receipt = if matches!(event, CellEvent::LocalChildReturned { .. }) {
                    "local_child_returned"
                } else {
                    "child_result_recorded"
                };
                // Match live compact v59 field ordering (Field::Receipt key=0,
                // Field::Result key=1) without raw UUID/SHA receipt shells.
                let resolved_receipt = match &source {
                    ToolResultSource::Returned(ret) => ret
                        .compact_cell_receipt(default_receipt, budget.clone())
                        .await
                        .map_err(io_error)?,
                    _ => default_receipt.to_owned(),
                };
                literal(doc, Field::Receipt, &resolved_receipt).await?;
            }
            Box::pin(returned(doc, source, budget, true)).await
        }
        CellEvent::Started { source, .. } => {
            let mut field = doc.field(Field::Body, false).await?;
            append(
                &mut field,
                reader.source(source).await.map_err(io_error)?.into_bytes(),
                budget,
            )
            .await?;
            field.finish().await
        }
        CellEvent::ChildPrepared { name, input, .. } => {
            if compact {
                literal(doc, Field::ToolName, name).await?;
            }
            Box::pin(flatten_field(
                doc,
                Field::Arguments,
                reader.source(input).await.map_err(io_error)?,
                budget,
            ))
            .await
        }
        CellEvent::ChildDisplayRecorded { display, .. } if compact => {
            if let Some(title) = document::display_title(display) {
                literal(doc, Field::Body, title).await?;
            }
            Ok(())
        }
        CellEvent::ChildApprovalRecorded { input, .. } => {
            if compact {
                literal(doc, Field::Receipt, "child_approval_recorded").await?;
            }
            Box::pin(flatten_field(
                doc,
                Field::Arguments,
                reader.source(input).await.map_err(io_error)?,
                budget,
            ))
            .await
        }
        CellEvent::Completed { cell, result, .. } => {
            Box::pin(final_cell(
                doc,
                *cell,
                reader.source(result).await.map_err(io_error)?,
                true,
                compact,
                budget,
            ))
            .await
        }
        CellEvent::Interrupted { cell, report } => {
            Box::pin(final_cell(
                doc,
                *cell,
                reader.source(report).await.map_err(io_error)?,
                false,
                compact,
                budget,
            ))
            .await
        }
        CellEvent::SessionValuePublished { value, .. } => {
            Box::pin(flatten_field(
                doc,
                Field::Result,
                reader.source(value).await.map_err(io_error)?,
                budget,
            ))
            .await
        }
        CellEvent::ChildRejected { diagnostic, .. } => {
            literal(doc, Field::Result, diagnostic).await
        }
        CellEvent::NotificationQueued { content, .. } => {
            Box::pin(flatten_field(
                doc,
                Field::Body,
                reader.source(content).await.map_err(io_error)?,
                budget,
            ))
            .await
        }
        _ => Ok(()),
    }
}

async fn receipt_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    raw: &JsonSource,
    reply: &maka_agent_facts::operation::RecordedOperationReply,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let source = required(raw, &["fact", "reply"], budget).await?.source;
    let (source, original) = if maka_agent_facts::operation::result_reference(reply).is_some() {
        reader
            .operation_source(source, budget)
            .await
            .map_err(io_error)?
    } else {
        (source, None)
    };
    raw_field(doc, Field::Receipt, source.clone(), budget).await?;
    if maka_agent_facts::operation::recorded_settlement(reply).is_some() {
        operation_result_document(doc, &source, original.as_ref(), budget).await?;
    }
    Ok(())
}

async fn operation_result_document(
    doc: &mut Document<'_>,
    reply: &JsonSource,
    original: Option<&JsonSource>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let value = match original {
        Some(result) => unwrap_operation_result(result, budget.clone()).await,
        None => unwrap_operation_reply(reply, budget.clone()).await,
    }
    .map_err(io_error)?;
    flatten_field(doc, Field::Result, value, budget).await
}

async fn compaction_document(
    doc: &mut Document<'_>,
    reader: &ToolResultReader,
    baseline: &ContentRef,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let compact = reader.source(baseline).await.map_err(io_error)?;
    let summary = required(&compact, &["checkpoint", "summary"], budget).await?;
    if let Some(text) = json::field(&summary.source, &["text"], budget.clone())
        .await
        .map_err(io_error)?
    {
        text_field(doc, Field::Body, false, text, budget).await?;
    }
    Ok(())
}
fn io_error(error: io::Error) -> StoreError {
    invalid(error.to_string())
}
async fn required(
    source: &JsonSource,
    path: &[&str],
    budget: &Arc<dyn SourceBudget>,
) -> Result<JsonValue, StoreError> {
    json::field(source, path, budget.clone())
        .await
        .map_err(io_error)?
        .ok_or_else(|| invalid("document source field missing"))
}
async fn eq(
    value: &JsonValue,
    text: &str,
    budget: &Arc<dyn SourceBudget>,
) -> Result<bool, StoreError> {
    json::text_eq(&value.text().map_err(io_error)?, text, budget.clone())
        .await
        .map_err(io_error)
}
async fn small<T: DeserializeOwned>(
    value: JsonValue,
    budget: &Arc<dyn SourceBudget>,
) -> Result<T, StoreError> {
    let mut cursor = value.source.into_bytes().open(budget.clone());
    let mut buffer = budget.allocate(CHUNK_BYTES).await.map_err(io_error)?;
    let mut bytes = Vec::new();
    loop {
        let read = cursor.read_chunk(buffer).await.map_err(io_error)?;
        bytes.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    Ok(serde_json::from_slice(&bytes)?)
}
async fn append(
    field: &mut FieldWriter<'_, '_>,
    source: SourceBytes,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let mut cursor = source.open(budget.clone());
    let mut buffer = budget.allocate(CHUNK_BYTES).await.map_err(io_error)?;
    loop {
        let read = cursor.read_chunk(buffer).await.map_err(io_error)?;
        field.push(&read.buffer.as_ref()[..read.bytes_read]).await?;
        buffer = read.buffer;
        if read.eof {
            return Ok(());
        }
    }
}
async fn literal(doc: &mut Document<'_>, kind: Field, text: &str) -> Result<(), StoreError> {
    let mut field = doc.field(kind, kind == Field::Receipt).await?;
    field.push(text.as_bytes()).await?;
    field.finish().await
}
async fn raw_field(
    doc: &mut Document<'_>,
    kind: Field,
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let mut field = doc.field(kind, kind == Field::Receipt).await?;
    append(&mut field, source.into_bytes(), budget).await?;
    field.finish().await
}
async fn text_field(
    doc: &mut Document<'_>,
    kind: Field,
    internal: bool,
    text: JsonValue,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let mut field = doc.field(kind, internal).await?;
    append(
        &mut field,
        pull::text::bytes(text.text().map_err(io_error)?, budget.clone()),
        budget,
    )
    .await?;
    field.finish().await
}
async fn flatten_field(
    doc: &mut Document<'_>,
    kind: Field,
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let mut field = doc.field(kind, false).await?;
    flatten(&mut field, source, budget).await?;
    field.finish().await
}
async fn flatten(
    field: &mut FieldWriter<'_, '_>,
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let mut cursor = json::StructureCursor::open(source.clone(), budget.clone())
        .await
        .map_err(io_error)?;
    while let Some(event) = cursor.next().await.map_err(io_error)? {
        if let JsonStructureEvent::Value(value) = event {
            if let Some(range) = value.key_range {
                if field.bytes() > 0 {
                    field.push(b"\n").await?;
                }
                let text = JsonValue {
                    source: source.slice(range).map_err(io_error)?,
                    kind: JsonKind::String,
                };
                append(
                    field,
                    pull::text::bytes(text.text().map_err(io_error)?, budget.clone()),
                    budget,
                )
                .await?;
            }
            if let Some(end) = value.end {
                if value.kind == JsonKind::Null {
                    continue;
                }
                if field.bytes() > 0 {
                    field.push(b"\n").await?;
                }
                let source = source.slice(value.start..end).map_err(io_error)?;
                if value.kind == JsonKind::String {
                    let text = JsonValue {
                        source,
                        kind: JsonKind::String,
                    };
                    append(
                        field,
                        pull::text::bytes(text.text().map_err(io_error)?, budget.clone()),
                        budget,
                    )
                    .await?;
                } else {
                    append(field, source.into_bytes(), budget).await?;
                }
            }
        }
    }
    Ok(())
}
async fn input(
    doc: &mut Document<'_>,
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    if doc.preview_requested {
        doc.preview = Some(String::new());
    }
    let mut fields = json::fields(&source, &["display_text", "text"], budget.clone())
        .await
        .map_err(io_error)?
        .into_iter();
    let display = fields.next().flatten();
    let text = fields.next().flatten();
    let value = display
        .filter(|v| v.kind != JsonKind::Null)
        .or(text)
        .ok_or_else(|| invalid("input display text missing"))?;
    text_field(doc, Field::Body, false, value, budget).await?;
    // These are presentation-only tails: they were never searchable Body spans.
    for name in ["attachments", "directory_references"] {
        if doc.label_closed || doc.label.len() >= 96 {
            break;
        }
        let Some(items) = json::field(&source, &[name], budget.clone())
            .await
            .map_err(io_error)?
            .filter(|v| v.kind != JsonKind::Null)
        else {
            continue;
        };
        let mut cursor = json::ArrayCursor::open(items.source, budget.clone())
            .await
            .map_err(io_error)?;
        while !doc.label_closed && doc.label.len() < 96 {
            let Some(item) = cursor.next().await.map_err(io_error)? else {
                break;
            };
            let label = if name == "attachments" {
                #[derive(Deserialize)]
                struct AttachmentLabel {
                    name: String,
                    bytes: u64,
                }
                let value: AttachmentLabel = small(item, budget).await?;
                document::attachment_label(&value.name, value.bytes)
            } else {
                #[derive(Deserialize)]
                struct DirectoryLabel {
                    path: String,
                }
                let value: DirectoryLabel = small(item, budget).await?;
                document::directory_label(&value.path)
            };
            if doc.body_nonempty {
                doc.label_bytes("\n");
            }
            doc.label_bytes(&label);
        }
    }
    Ok(())
}
async fn model(
    doc: &mut Document<'_>,
    _part: &ModelPart,
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    model_source(doc, source, budget).await
}
async fn model_source(
    doc: &mut Document<'_>,
    source: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let kind = required(&source, &["kind"], budget).await?;
    if eq(&kind, "text", budget).await? {
        let thinking = eq(
            &required(&source, &["text_kind"], budget).await?,
            "thinking",
            budget,
        )
        .await?;
        if doc.preview_requested && !thinking {
            doc.preview = Some(String::new());
        }
        text_field(
            doc,
            if thinking {
                Field::Thinking
            } else {
                Field::Body
            },
            thinking,
            required(&source, &["text"], budget).await?,
            budget,
        )
        .await?;
    } else if eq(&kind, "tool_call", budget).await? {
        let call = required(&source, &["call"], budget).await?.source;
        text_field(
            doc,
            Field::ToolName,
            false,
            required(&call, &["name"], budget).await?,
            budget,
        )
        .await?;
        let input = required(&call, &["input"], budget).await?.source;
        let kind = required(&input, &["kind"], budget).await?;
        if eq(&kind, "json", budget).await? {
            raw_field(
                doc,
                Field::Arguments,
                required(&input, &["data"], budget).await?.source,
                budget,
            )
            .await?;
        } else if eq(&kind, "invalid_json", budget).await? {
            text_field(
                doc,
                Field::Arguments,
                false,
                required(&input, &["data", "raw"], budget).await?,
                budget,
            )
            .await?;
        } else {
            return Err(invalid("unsupported original tool input kind"));
        }
    } else if eq(&kind, "tool_result", budget).await? {
        raw_field(
            doc,
            Field::Result,
            required(&source, &["output"], budget).await?.source,
            budget,
        )
        .await?;
    } else if eq(&kind, "source", budget).await? {
        let original = required(&source, &["source"], budget).await?.source;
        let value: maka_agent_facts::model::ModelSource = small(
            json::inspect(&original, budget.clone())
                .await
                .map_err(io_error)?,
            budget,
        )
        .await?;
        literal(doc, Field::Body, &value.citation_text()).await?;
    } else {
        return Err(invalid("unsupported model document kind"));
    }
    Ok(())
}
async fn returned(
    doc: &mut Document<'_>,
    source: ToolResultSource,
    budget: &Arc<dyn SourceBudget>,
    child_output: bool,
) -> Result<(), StoreError> {
    let fields = source
        .fields(budget.clone())
        .await
        .map_err(io_error)?
        .ok_or_else(|| invalid("original returned document lacks a projection body"))?;
    returned_projection(doc, &fields, budget, child_output).await
}
async fn returned_projection(
    doc: &mut Document<'_>,
    fields: &ToolResultFields,
    budget: &Arc<dyn SourceBudget>,
    child_output: bool,
) -> Result<(), StoreError> {
    match fields.projection(budget.clone()).await.map_err(io_error)? {
        Some(ToolProjectionSource::Text(text)) => {
            text_field(doc, Field::Result, false, text, budget).await?
        }
        Some(ToolProjectionSource::Json(value)) => {
            flatten_field(
                doc,
                Field::Result,
                value
                    .display_value(budget.clone())
                    .await
                    .map_err(io_error)?,
                budget,
            )
            .await?
        }
        Some(ToolProjectionSource::Content(parts)) => {
            let mut cursor = json::ArrayCursor::open(parts, budget.clone())
                .await
                .map_err(io_error)?;
            let mut field = doc.field(Field::Result, false).await?;
            let mut first = true;
            while let Some(part) = cursor.next().await.map_err(io_error)? {
                if eq(
                    &required(&part.source, &["kind"], budget).await?,
                    "text",
                    budget,
                )
                .await?
                {
                    if !first {
                        field.push(b"\n").await?;
                    }
                    first = false;
                    let text = required(&part.source, &["text"], budget).await?;
                    append(
                        &mut field,
                        pull::text::bytes(text.text().map_err(io_error)?, budget.clone()),
                        budget,
                    )
                    .await?;
                }
            }
            field.finish().await?;
        }
        Some(ToolProjectionSource::Failure) => {
            literal(
                doc,
                Field::Result,
                maka_agent_facts::tool_output::DURABLE_TOOL_PROJECTION_FAILURE_MESSAGE,
            )
            .await?
        }
        None if child_output => {
            if let Some(output) = fields.inline_output() {
                let format = required(output, &["format"], budget).await?;
                if eq(&format, "text", budget).await? {
                    text_field(
                        doc,
                        Field::Result,
                        false,
                        required(output, &["value"], budget).await?,
                        budget,
                    )
                    .await?;
                } else if eq(&format, "json", budget).await? {
                    raw_field(
                        doc,
                        Field::Result,
                        required(output, &["value"], budget).await?.source,
                        budget,
                    )
                    .await?;
                } else if eq(&format, "operation", budget).await? {
                    operation_result_document(
                        doc,
                        &required(output, &["value"], budget).await?.source,
                        None,
                        budget,
                    )
                    .await?;
                }
            } else {
                let value = fields
                    .display_value(budget.clone())
                    .await
                    .map_err(io_error)?;
                flatten_field(doc, Field::Result, value, budget).await?;
            }
        }
        None => return Err(invalid("ordinary ToolReturn projection is missing or null")),
    }
    Ok(())
}
async fn final_cell(
    doc: &mut Document<'_>,
    cell: CellId,
    source: JsonSource,
    completed: bool,
    omit_empty_fields: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    if completed {
        let id: CellId = small(required(&source, &["cell_id"], budget).await?, budget).await?;
        if id != cell {
            return Err(StoreError::EventConflict);
        }
        let content = required(&source, &["content"], budget).await?.source;
        cell_text(doc, content, omit_empty_fields, budget).await?;
        let result = required(&source, &["result"], budget).await?;
        if !omit_empty_fields || !matches!(result.kind, JsonKind::Null) {
            flatten_field_opt(doc, Field::Result, result.source, omit_empty_fields, budget).await?;
        }
    } else {
        let id: CellId = small(required(&source, &["cell"], budget).await?, budget).await?;
        if id != cell {
            return Err(StoreError::EventConflict);
        }
        text_field(
            doc,
            Field::Result,
            false,
            required(&source, &["diagnostic"], budget).await?,
            budget,
        )
        .await?;
        if let Some(prior) = json::field(&source, &["priorOutput"], budget.clone())
            .await
            .map_err(io_error)?
            .filter(|v| v.kind != JsonKind::Null)
        {
            cell_text(
                doc,
                required(&prior.source, &["content"], budget).await?.source,
                omit_empty_fields,
                budget,
            )
            .await?;
        }
    }
    Ok(())
}
async fn flatten_field_opt(
    doc: &mut Document<'_>,
    kind: Field,
    source: JsonSource,
    omit_empty: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    if !omit_empty {
        return flatten_field(doc, kind, source, budget).await;
    }
    let mut probe = json::StructureCursor::open(source.clone(), budget.clone())
        .await
        .map_err(io_error)?;
    let mut non_empty = false;
    while let Some(event) = probe.next().await.map_err(io_error)? {
        if let JsonStructureEvent::Value(value) = event {
            if let Some(range) = value.key_range
                && range.end.saturating_sub(range.start) > 2
            {
                non_empty = true;
                break;
            }
            if let Some(end) = value.end {
                match value.kind {
                    JsonKind::Null => {}
                    JsonKind::String => {
                        if end.saturating_sub(value.start) > 2 {
                            non_empty = true;
                            break;
                        }
                    }
                    _ => {
                        non_empty = true;
                        break;
                    }
                }
            }
        }
    }
    if non_empty {
        flatten_field(doc, kind, source, budget).await?;
    }
    Ok(())
}
async fn cell_text(
    doc: &mut Document<'_>,
    source: JsonSource,
    omit_empty: bool,
    budget: &Arc<dyn SourceBudget>,
) -> Result<(), StoreError> {
    let mut cursor = json::ArrayCursor::open(source, budget.clone())
        .await
        .map_err(io_error)?;
    let mut field = if omit_empty {
        None
    } else {
        Some(doc.field(Field::Result, false).await?)
    };
    let mut first = true;
    while let Some(part) = cursor.next().await.map_err(io_error)? {
        if eq(
            &required(&part.source, &["kind"], budget).await?,
            "text",
            budget,
        )
        .await?
        {
            let text = required(&part.source, &["text"], budget).await?;
            let bytes = pull::text::bytes(text.text().map_err(io_error)?, budget.clone());
            if !first {
                if field.is_none() {
                    field = Some(doc.field(Field::Result, false).await?);
                }
                field.as_mut().unwrap().push(b"\n").await?;
            }
            first = false;
            if let Some(f) = field.as_mut() {
                append(f, bytes, budget).await?;
            } else {
                let mut reader = bytes.open(budget.clone());
                let mut buffer = budget.allocate(CHUNK_BYTES).await.map_err(io_error)?;
                loop {
                    let read = reader.read_chunk(buffer).await.map_err(io_error)?;
                    if read.bytes_read > 0 {
                        if field.is_none() {
                            field = Some(doc.field(Field::Result, false).await?);
                        }
                        field
                            .as_mut()
                            .unwrap()
                            .push(&read.buffer.as_ref()[..read.bytes_read])
                            .await?;
                    }
                    buffer = read.buffer;
                    if read.eof {
                        break;
                    }
                }
            }
        }
    }
    if let Some(f) = field {
        f.finish().await?;
    }
    Ok(())
}
struct FactBody(Snapshot, u64, FactId);
impl Query for FactBody {
    type Output = ContentRef;
    fn execute(self, c: &Connection) -> Result<ContentRef, StoreError> {
        read::Header(self.0.clone()).execute(c)?;
        let raw:String=c.query_row("SELECT entry_json FROM agent_history_snapshot_entries WHERE snapshot=? AND kind='fact' AND sequence=?",params![self.0.id.to_string(),bind_u64(self.1)?],|r|r.get(0))?;
        let Entry::Fact { id, body, .. } = serde_json::from_str(&raw)? else {
            return Err(invalid("original fact entry kind differs"));
        };
        if id != self.2 {
            return Err(StoreError::EventConflict);
        }
        Ok(body)
    }
}

async fn array_item(
    source: JsonSource,
    ordinal: u64,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<JsonValue>, StoreError> {
    let mut cursor = json::ArrayCursor::open(source, budget.clone())
        .await
        .map_err(io_error)?;
    let mut index = 0u64;
    while let Some(value) = cursor.next().await.map_err(io_error)? {
        if index == ordinal {
            return Ok(Some(value));
        }
        index = index
            .checked_add(1)
            .ok_or_else(|| invalid("document source ordinal overflow"))?;
    }
    Ok(None)
}
