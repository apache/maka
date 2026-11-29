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

//! Streaming logical commitments and per-term context accounting.
use super::{
    canonical_prompt::{IdentifierBuilder, List, Store},
    frozen::{Items, MessageDescriptor},
};
use maka_agent_facts::{
    context::{ContextBucket, PreparedContextBreakdown},
    model::prompt_source::source::*,
};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Consume one decoded text value without retaining its complete token.
pub(crate) async fn text_bytes(
    text: &TextSource,
    budget: &Arc<dyn SourceBudget>,
    cancellation: &CancellationToken,
    mut consume: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    let mut cursor = text::cursor(text.clone(), budget.clone());
    let mut buffer = budget.allocate(4096).await?;
    let mut total = 0;
    loop {
        if cancellation.is_cancelled() {
            return Err(cancelled());
        }
        let read = cursor.read_chunk(buffer).await?;
        consume(&read.buffer.as_ref()[..read.bytes_read])?;
        total += read.bytes_read as u64;
        buffer = read.buffer;
        if read.eof {
            return Ok(total);
        }
        if read.bytes_read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "decoded text source made no progress",
            ));
        }
    }
}

pub(crate) async fn raw_bytes(
    source: &SourceBytes,
    budget: &Arc<dyn SourceBudget>,
    cancellation: &CancellationToken,
    mut consume: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    match source {
        SourceBytes::Inline(bytes) => {
            consume(bytes)?;
            Ok(bytes.len() as u64)
        }
        SourceBytes::Source(source) => {
            let mut cursor = source.open(budget.clone());
            let mut input = budget.allocate(4096).await?;
            let mut total = 0;
            loop {
                if cancellation.is_cancelled() {
                    return Err(cancelled());
                }
                let read = cursor.read_chunk(input).await?;
                consume(&read.buffer.as_ref()[..read.bytes_read])?;
                total += read.bytes_read as u64;
                input = read.buffer;
                if read.eof {
                    return Ok(total);
                }
                if read.bytes_read == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "byte source made no progress",
                    ));
                }
            }
        }
    }
}
fn cancelled() -> io::Error {
    crate::preparation_cancelled("request preparation cancelled")
}

struct Measure<'a> {
    hash: Sha256,
    bucket: ContextBucket,
    counts: maka_agent_facts::context::ContextCounts,
    budget: &'a Arc<dyn SourceBudget>,
    cancellation: &'a CancellationToken,
}
impl Measure<'_> {
    fn marker(&mut self, marker: &[u8]) {
        self.hash.update((marker.len() as u64).to_le_bytes());
        self.hash.update(marker);
    }
    fn term(&mut self, bytes: u64) {
        self.bucket.content_bytes += bytes;
        self.bucket.estimated_tokens += bytes.div_ceil(3);
    }
    async fn text(&mut self, text: &TextSource, measured: bool) -> io::Result<[u8; 32]> {
        if self.cancellation.is_cancelled() {
            return Err(cancelled());
        }
        let (count, identity) = if let Some(measure) = text.measure() {
            (measure.bytes, measure.sha256)
        } else {
            let mut hash = Sha256::new();
            let count = text_bytes(text, self.budget, self.cancellation, |bytes| {
                hash.update(bytes);
                Ok(())
            })
            .await?;
            (count, <[u8; 32]>::from(hash.finalize()))
        };
        self.marker(b"text");
        self.hash.update(count.to_le_bytes());
        self.hash.update(identity);
        if measured {
            self.term(count);
        }
        Ok(identity)
    }
    async fn json(&mut self, json: &JsonSource, measured: bool) -> io::Result<()> {
        if self.cancellation.is_cancelled() {
            return Err(cancelled());
        }
        let (count, identity) = if let Some(measure) = json.measure() {
            (measure.bytes, measure.sha256)
        } else {
            let mut hash = Sha256::new();
            let count = raw_bytes(json.bytes(), self.budget, self.cancellation, |bytes| {
                hash.update(bytes);
                Ok(())
            })
            .await?;
            (count, <[u8; 32]>::from(hash.finalize()))
        };
        self.marker(b"json");
        self.hash.update(count.to_le_bytes());
        self.hash.update(identity);
        if measured {
            self.term(count);
        }
        Ok(())
    }
    async fn options(&mut self, options: &Option<JsonSource>) -> io::Result<()> {
        self.marker(if options.is_some() { b"some" } else { b"none" });
        if let Some(options) = options {
            self.json(options, false).await?;
        }
        Ok(())
    }
    async fn contents(&mut self, source: &Arc<dyn RecipeSource<ContentRecipe>>) -> io::Result<()> {
        let mut cursor = source.open(0);
        while let Some(part) = cursor.next().await? {
            match part {
                ContentRecipe::Text {
                    text,
                    provider_options,
                } => {
                    self.marker(b"content-text");
                    self.text(&text, true).await?;
                    self.options(&provider_options).await?;
                }
                ContentRecipe::Media {
                    media,
                    provider_options,
                } => {
                    self.marker(b"media");
                    self.counts.media += 1;
                    self.bucket.estimated_tokens += 1024;
                    self.text(&media.media_type, false).await?;
                    if let Some(detail) = media.detail {
                        self.marker(b"detail");
                        self.text(&detail, false).await?;
                    } else {
                        self.marker(b"no-detail");
                    }
                    let mut hash = Sha256::new();
                    let count = raw_bytes(&media.bytes, self.budget, self.cancellation, |bytes| {
                        hash.update(bytes);
                        Ok(())
                    })
                    .await?;
                    self.hash.update(count.to_le_bytes());
                    self.hash.update(hash.finalize());
                    self.options(&provider_options).await?;
                }
            }
        }
        self.marker(b"content-end");
        Ok(())
    }
    async fn result(&mut self, result: &ToolResultRecipe) -> io::Result<IdentifiedText> {
        self.marker(b"result");
        self.counts.tool_results += 1;
        self.bucket.estimated_tokens += 16;
        self.hash.update([
            result.kind as u8,
            result.call_kind as u8,
            result.replay as u8,
        ]);
        let identity = self.text(&result.tool_call_id, false).await?;
        self.text(&result.tool_name, true).await?;
        match &result.output {
            ToolOutputRecipe::Text(text) => {
                self.marker(b"text");
                self.text(text, true).await?;
            }
            ToolOutputRecipe::ErrorText(text) => {
                self.marker(b"error-text");
                self.text(text, true).await?;
            }
            ToolOutputRecipe::Json(json) => {
                self.marker(b"json");
                self.json(json, true).await?;
            }
            ToolOutputRecipe::ErrorJson(json) => {
                self.marker(b"error-json");
                self.json(json, true).await?;
            }
            ToolOutputRecipe::Content(content) => {
                self.marker(b"content");
                self.contents(content).await?;
            }
        }
        self.options(&result.provider_options).await?;
        Ok(IdentifiedText {
            text: result.tool_call_id.clone(),
            identity,
        })
    }
}

enum Identifiers<'a> {
    Resident(&'a mut Vec<IdentifiedText>),
    Backed(&'a mut IdentifierBuilder),
}
impl Identifiers<'_> {
    async fn push(
        &mut self,
        value: IdentifiedText,
        budget: &Arc<dyn SourceBudget>,
        cancel: &CancellationToken,
    ) -> io::Result<()> {
        match self {
            Self::Resident(values) => {
                values.push(value);
                Ok(())
            }
            Self::Backed(writer) => writer.push(value, budget, cancel).await,
        }
    }
}

fn part_capacity(recipe: &MessageRecipe) -> usize {
    match recipe {
        MessageRecipe::Assistant { content, .. } => content.len(),
        MessageRecipe::Tool { content, .. } => content.len(),
        _ => 0,
    }
}

pub(super) struct MessageMeasurement {
    pub role: MessageRole,
    pub last_is_tool_result: bool,
    pub is_native_checkpoint: bool,
    pub breakdown: PreparedContextBreakdown,
    pub commitment: [u8; 32],
}

pub(super) struct BackedDescription {
    pub measurement: MessageMeasurement,
    pub local_tool_names: List,
    pub settled_tool_call_ids: List,
}

pub(crate) async fn describe(
    recipe: MessageRecipe,
    budget: &Arc<dyn SourceBudget>,
    owner: Arc<dyn Send + Sync>,
    cancellation: &CancellationToken,
) -> io::Result<MessageDescriptor> {
    let capacity = part_capacity(&recipe);
    let mut names = Vec::with_capacity(capacity);
    let mut settled = Vec::with_capacity(capacity);
    let measurement = describe_with(
        &recipe,
        budget,
        cancellation,
        Identifiers::Resident(&mut names),
        Identifiers::Resident(&mut settled),
    )
    .await?;
    Ok(MessageDescriptor {
        recipe,
        role: measurement.role,
        last_is_tool_result: measurement.last_is_tool_result,
        is_native_checkpoint: measurement.is_native_checkpoint,
        local_tool_names: Arc::new(Items::new(names, owner.clone())),
        settled_tool_call_ids: Arc::new(Items::new(settled, owner)),
        breakdown: measurement.breakdown,
        logical_identity: hex::encode(measurement.commitment).into(),
        commitment: measurement.commitment,
    })
}

pub(super) async fn describe_backed(
    recipe: &MessageRecipe,
    budget: &Arc<dyn SourceBudget>,
    cancellation: &CancellationToken,
    store: &Store,
) -> io::Result<BackedDescription> {
    let capacity = part_capacity(recipe);
    let mut names = IdentifierBuilder::new(store.clone(), capacity).await?;
    let mut settled = IdentifierBuilder::new(store.clone(), capacity).await?;
    let measurement = describe_with(
        recipe,
        budget,
        cancellation,
        Identifiers::Backed(&mut names),
        Identifiers::Backed(&mut settled),
    )
    .await?;
    Ok(BackedDescription {
        measurement,
        local_tool_names: names.finish(),
        settled_tool_call_ids: settled.finish(),
    })
}

async fn describe_with(
    recipe: &MessageRecipe,
    budget: &Arc<dyn SourceBudget>,
    cancellation: &CancellationToken,
    mut local_tool_names: Identifiers<'_>,
    mut settled: Identifiers<'_>,
) -> io::Result<MessageMeasurement> {
    let mut measure = Measure {
        hash: Sha256::new(),
        bucket: ContextBucket::default(),
        counts: maka_agent_facts::context::ContextCounts::default(),
        budget,
        cancellation,
    };
    measure.marker(b"maka.logical-message");
    measure.counts.messages = 1;
    measure.bucket.estimated_tokens = 16;
    let mut last_is_tool_result = false;
    let mut is_native_checkpoint = false;
    let role = match recipe {
        MessageRecipe::System {
            content,
            provider_options,
        } => {
            measure.marker(b"system");
            measure.text(content, true).await?;
            measure.options(provider_options).await?;
            MessageRole::System
        }
        MessageRecipe::User {
            content,
            provider_options,
            ..
        } => {
            measure.marker(b"user");
            measure.contents(content).await?;
            measure.options(provider_options).await?;
            MessageRole::User
        }
        MessageRecipe::Assistant {
            content,
            provider_options,
        } => {
            measure.marker(b"assistant");
            let mut saw_part = false;
            let mut all_compaction = true;
            let mut cursor = content.open(0);
            while let Some(part) = cursor.next().await? {
                saw_part = true;
                all_compaction &= matches!(part, AssistantRecipe::CodexCompaction { .. });
                last_is_tool_result = matches!(part, AssistantRecipe::ToolResult(_));
                match part {
                    AssistantRecipe::CodexCompaction { item } => {
                        measure.marker(b"codex-compaction");
                        measure.json(&item, false).await?;
                    }

                    AssistantRecipe::Text {
                        text,
                        provider_options,
                    } => {
                        measure.marker(b"text");
                        measure.text(&text, true).await?;
                        measure.options(&provider_options).await?;
                    }
                    AssistantRecipe::Reasoning {
                        text,
                        provider_options,
                    } => {
                        measure.marker(b"reasoning");
                        measure.text(&text, true).await?;
                        measure.options(&provider_options).await?;
                    }
                    AssistantRecipe::ToolCall {
                        tool_call_id,
                        tool_name,
                        input,
                        kind,
                        provider_executed,
                        provider_options,
                    } => {
                        measure.marker(b"call");
                        measure.hash.update([
                            kind as u8,
                            match provider_executed {
                                None => 0,
                                Some(false) => 1,
                                Some(true) => 2,
                            },
                        ]);
                        measure.counts.tool_calls += 1;
                        measure.bucket.estimated_tokens += 16;
                        measure.text(&tool_call_id, false).await?;
                        let name_identity = measure.text(&tool_name, true).await?;
                        if provider_executed != Some(true) {
                            local_tool_names
                                .push(
                                    IdentifiedText {
                                        text: tool_name,
                                        identity: name_identity,
                                    },
                                    budget,
                                    cancellation,
                                )
                                .await?;
                        }
                        match input {
                            ToolInputRecipe::Text(text) => {
                                measure.marker(b"text");
                                measure.text(&text, true).await?;
                            }
                            ToolInputRecipe::Json(json) => {
                                measure.marker(b"json");
                                measure.json(&json, true).await?;
                            }
                        }
                        measure.options(&provider_options).await?;
                    }
                    AssistantRecipe::ToolResult(result) => {
                        let id = measure.result(&result).await?;
                        if result.kind == ToolResultKind::Output {
                            settled.push(id, budget, cancellation).await?;
                        }
                    }
                }
            }
            measure.marker(b"assistant-end");
            is_native_checkpoint = saw_part && all_compaction;
            measure.options(provider_options).await?;
            MessageRole::Assistant
        }
        MessageRecipe::Tool {
            content,
            provider_options,
        } => {
            measure.marker(b"tool");
            let mut cursor = content.open(0);
            while let Some(result) = cursor.next().await? {
                let id = measure.result(&result).await?;
                if result.kind == ToolResultKind::Output {
                    settled.push(id, budget, cancellation).await?;
                }
            }
            measure.marker(b"tool-end");
            measure.options(provider_options).await?;
            MessageRole::Tool
        }
    };
    let mut breakdown = PreparedContextBreakdown {
        counts: measure.counts,
        ..Default::default()
    };
    *match role {
        MessageRole::System => &mut breakdown.system,
        MessageRole::User => &mut breakdown.user,
        MessageRole::Assistant => &mut breakdown.assistant,
        MessageRole::Tool => &mut breakdown.tool,
    } = measure.bucket;
    Ok(MessageMeasurement {
        role,
        last_is_tool_result,
        is_native_checkpoint,
        breakdown,
        commitment: measure.hash.finalize().into(),
    })
}
