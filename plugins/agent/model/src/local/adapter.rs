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

//! `ProviderAdapter` implementation wiring built-in Candle local models directly
//! into Maka's unified `ModelExecutor` / `agent.sample` execution path.

use super::qwen3_gguf::{GenerationOptions, GenerationStopReason};
use super::tokenizer::{ChatMessage, LocalStreamDelta};
use super::{LocalModelRuntime, global_runtime};
use futures_util::future::BoxFuture;
use maka_agent_facts::model::prompt::{AssistantPart, ContentPart, Message, ToolOutput};
use maka_agent_facts::model::prompt_source::source::{
    self, AssistantRecipe, ChargedBuffer, ContentRecipe, JsonSource, MessageRecipe, MessageSource,
    RecipeSource, SourceBudget, SourceBytes, TextSource, ToolOutputRecipe,
};
use maka_agent_facts::model::{ModelEvent, ModelFinishReason, ModelUsage, TextKind};
use maka_agent_ports::model::{Context, Error, Lifetime, ProviderAdapter, Request, Session};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub struct Adapter {
    runtime: Arc<LocalModelRuntime>,
}

impl Default for Adapter {
    fn default() -> Self {
        Self {
            runtime: Arc::clone(global_runtime()),
        }
    }
}

impl Adapter {
    pub fn with_runtime(runtime: Arc<LocalModelRuntime>) -> Self {
        Self { runtime }
    }
}

impl ProviderAdapter for Adapter {
    fn open(
        &self,
        _lifetime: Lifetime,
        _cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<Arc<dyn Session>, Error>> {
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move { Ok(Arc::new(LocalSession { runtime }) as Arc<dyn Session>) })
    }
}

struct LocalSession {
    runtime: Arc<LocalModelRuntime>,
}

impl Session for LocalSession {
    fn stream(&self, request: Request, context: Context) -> BoxFuture<'static, Result<(), Error>> {
        let runtime = Arc::clone(&self.runtime);
        Box::pin(async move {
            if context.cancellation.is_cancelled() {
                return Err(Error::Cancelled);
            }

            let messages = collect_chat_messages_with_budget(
                &request.prompt,
                DEFAULT_LOCAL_PROMPT_BYTE_BUDGET,
                &context.cancellation,
            )
            .await?;
            let model_id = request.provider.model.clone();
            let lease = runtime.acquire(&model_id).await.map_err(Error::Adapter)?;

            let max_new_tokens = request
                .max_output_tokens
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(1024)
                .clamp(1, 4096);

            let builtin_opts = request.provider_options.get("builtinLocal");
            let disable_thinking = builtin_opts
                .and_then(|v| v.get("disableThinking"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let max_thinking_tokens = if disable_thinking {
                None
            } else {
                builtin_opts
                    .and_then(|v| v.get("maxThinkingTokens"))
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok())
                    .filter(|&v| v > 0)
            };

            let options = GenerationOptions {
                max_new_tokens,
                disable_thinking,
                max_thinking_tokens,
                ..GenerationOptions::default()
            };

            let response_id = format!("local-{}", uuid::Uuid::new_v4());

            context.events.progress();
            context
                .events
                .emit(
                    ModelEvent::ResponseMetadata {
                        id: Some(response_id),
                        model: Some(model_id),
                        timestamp: None,
                    }
                    .into(),
                )
                .await?;

            let (tx, mut rx) = mpsc::channel::<LocalStreamDelta>(32);
            let gen_cancel = context.cancellation.child_token();
            let _gen_cancel_guard = gen_cancel.clone().drop_guard();
            let worker_cancel = gen_cancel.clone();
            let gen_handle = tokio::task::spawn_blocking(move || {
                let model = Arc::clone(lease.model());
                let result = model.generate_chat_stream_events(
                    &messages,
                    &options,
                    &worker_cancel,
                    |delta| {
                        tx.blocking_send(delta)
                            .map_err(|_| "local stream consumer closed".to_owned())
                    },
                );
                drop(lease);
                result
            });

            let mut active_part: Option<(String, TextKind)> = None;
            let mut part_seq = 0usize;
            let mut cancelled = false;
            loop {
                let next_delta = tokio::select! {
                    biased;
                    _ = context.cancellation.cancelled() => {
                        cancelled = true;
                        break;
                    }
                    item = rx.recv() => item,
                };
                let Some(delta) = next_delta else {
                    break;
                };
                if context.cancellation.is_cancelled() {
                    cancelled = true;
                    break;
                }
                let (delta_kind, delta_text) = match delta {
                    LocalStreamDelta::Thinking(text) => (TextKind::Thinking, text),
                    LocalStreamDelta::Text(text) => (TextKind::Text, text),
                };
                if delta_text.is_empty() {
                    continue;
                }
                context.events.progress();

                let needs_new_part = active_part
                    .as_ref()
                    .is_none_or(|(_, current_kind)| *current_kind != delta_kind);
                if needs_new_part {
                    if let Some((prev_id, _)) = active_part.take()
                        && let Err(err) = context
                            .events
                            .emit(
                                ModelEvent::PartFinished {
                                    id: prev_id,
                                    provider_options: None,
                                }
                                .into(),
                            )
                            .await
                    {
                        gen_cancel.cancel();
                        drop(rx);
                        let _ = gen_handle.await;
                        return Err(err);
                    }
                    let prefix = match delta_kind {
                        TextKind::Thinking => "thinking",
                        TextKind::Text => "text",
                    };
                    let new_id = format!("{prefix}-{part_seq}-{}", uuid::Uuid::new_v4());
                    part_seq += 1;
                    if let Err(err) = context
                        .events
                        .emit(
                            ModelEvent::PartStarted {
                                id: new_id.clone(),
                                text_kind: delta_kind,
                                provider_options: None,
                            }
                            .into(),
                        )
                        .await
                    {
                        gen_cancel.cancel();
                        drop(rx);
                        let _ = gen_handle.await;
                        return Err(err);
                    }
                    active_part = Some((new_id, delta_kind));
                }

                let part_id = active_part
                    .as_ref()
                    .expect("active part opened before delta")
                    .0
                    .clone();
                if let Err(err) = context
                    .events
                    .emit(
                        ModelEvent::PartDelta {
                            id: part_id,
                            text: delta_text,
                            provider_options: None,
                        }
                        .into(),
                    )
                    .await
                {
                    gen_cancel.cancel();
                    drop(rx);
                    let _ = gen_handle.await;
                    return Err(err);
                }
            }

            if cancelled || context.cancellation.is_cancelled() {
                gen_cancel.cancel();
            }
            // Drop the bounded channel receiver BEFORE awaiting the blocking worker
            // so a full channel can never deadlock `tx.blocking_send` or pin `ActiveModelLease`.
            drop(rx);

            let worker_result = gen_handle
                .await
                .map_err(|err| Error::Adapter(format!("Local inference worker panicked: {err}")))?;

            if cancelled || context.cancellation.is_cancelled() {
                return Err(Error::Cancelled);
            }

            let summary = worker_result.map_err(Error::Adapter)?;

            if summary.stop_reason == GenerationStopReason::Cancelled {
                return Err(Error::Cancelled);
            }

            if let Some((part_id, _)) = active_part.take() {
                context
                    .events
                    .emit(
                        ModelEvent::PartFinished {
                            id: part_id,
                            provider_options: None,
                        }
                        .into(),
                    )
                    .await?;
            }

            let usage = ModelUsage {
                input_tokens: Some(summary.input_tokens),
                output_tokens: Some(summary.output_tokens),
                cache_read_tokens: (summary.cached_input_tokens > 0)
                    .then_some(summary.cached_input_tokens),
                cache_write_tokens: None,
                reasoning_tokens: (summary.reasoning_tokens > 0)
                    .then_some(summary.reasoning_tokens),
            };
            context.events.observe_terminal_usage(usage.clone());

            let reason = match summary.stop_reason {
                GenerationStopReason::Stop => ModelFinishReason::Stop,
                GenerationStopReason::Length => ModelFinishReason::Length,
                GenerationStopReason::Cancelled => return Err(Error::Cancelled),
            };

            context
                .events
                .emit(
                    ModelEvent::Finished {
                        compaction: None,
                        reason,
                        usage,
                        provider_options: None,
                    }
                    .into(),
                )
                .await?;

            Ok(())
        })
    }
}

/// Maximum cumulative UTF-8 prompt bytes materialized for a single in-process
/// local inference request (4 MiB comfortably covers a full 40,960-token context
/// while failing closed before unbounded memory growth).
pub(crate) const DEFAULT_LOCAL_PROMPT_BYTE_BUDGET: usize = 4 * 1024 * 1024;
const LOCAL_SOURCE_CHUNK_BYTES: usize = 16 * 1024;

/// Bounded SourceBudget enforcing both per-chunk work-buffer limits and a
/// request-wide cumulative byte ceiling across all frozen prompt source reads.
struct LocalPromptBudget {
    max_total_bytes: usize,
    accumulated_bytes: AtomicUsize,
}

impl LocalPromptBudget {
    fn new(max_total_bytes: usize) -> Self {
        Self {
            max_total_bytes,
            accumulated_bytes: AtomicUsize::new(0),
        }
    }

    fn charge_accumulated(&self, bytes: usize) -> Result<(), Error> {
        let mut current = self.accumulated_bytes.load(Ordering::Relaxed);
        loop {
            let next = current.saturating_add(bytes);
            if next > self.max_total_bytes {
                return Err(Error::Adapter(format!(
                    "Prompt exceeds built-in local source byte budget ({next} > {} bytes)",
                    self.max_total_bytes
                )));
            }
            match self.accumulated_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(()),
                Err(observed) => current = observed,
            }
        }
    }

    fn remaining(&self) -> usize {
        self.max_total_bytes
            .saturating_sub(self.accumulated_bytes.load(Ordering::Relaxed))
    }
}

impl SourceBudget for LocalPromptBudget {
    fn allocate(
        &self,
        bytes: usize,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<ChargedBuffer>> + Send + '_>,
    > {
        let max_total = self.max_total_bytes;
        let remaining = self.remaining();
        Box::pin(async move {
            let max_chunk = LOCAL_SOURCE_CHUNK_BYTES.max(max_total.min(64 * 1024));
            if bytes > max_chunk
                || (bytes > remaining.saturating_add(1) && bytes > LOCAL_SOURCE_CHUNK_BYTES)
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "Prompt source allocation exceeds built-in local budget ({bytes} > {max_total} bytes)"
                    ),
                ));
            }
            Ok(ChargedBuffer::new(vec![0u8; bytes], ()))
        })
    }
}

async fn next_recipe_cancellable<T>(
    cursor: &mut dyn source::RecipeCursor<T>,
    cancellation: &CancellationToken,
) -> Result<Option<T>, Error> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(Error::Cancelled),
        res = cursor.next() => res.map_err(|err| Error::Adapter(err.to_string())),
    }
}

async fn read_byte_cursor_bounded(
    mut cursor: Box<dyn source::ByteCursor>,
    budget: &Arc<LocalPromptBudget>,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let dyn_budget: Arc<dyn SourceBudget> = budget.clone();
    loop {
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let chunk_cap = budget
            .remaining()
            .saturating_add(1)
            .clamp(1, LOCAL_SOURCE_CHUNK_BYTES);
        let buf = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(Error::Cancelled),
            res = dyn_budget.allocate(chunk_cap) => {
                res.map_err(|err| Error::Adapter(err.to_string()))?
            }
        };
        let read = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(Error::Cancelled),
            res = cursor.read_chunk(buf) => {
                res.map_err(|err| Error::Adapter(err.to_string()))?
            }
        };
        if read.bytes_read > 0 {
            budget.charge_accumulated(read.bytes_read)?;
            out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        }
        if read.eof {
            break;
        }
    }
    Ok(out)
}

async fn read_text_source_bounded(
    text: &TextSource,
    budget: &Arc<LocalPromptBudget>,
    cancellation: &CancellationToken,
) -> Result<String, Error> {
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let dyn_budget: Arc<dyn SourceBudget> = budget.clone();
    let cursor = source::text::cursor(text.clone(), dyn_budget);
    let raw = read_byte_cursor_bounded(cursor, budget, cancellation).await?;
    String::from_utf8(raw).map_err(|err| Error::Adapter(err.to_string()))
}

async fn read_json_text_bounded(
    json: &JsonSource,
    budget: &Arc<LocalPromptBudget>,
    cancellation: &CancellationToken,
) -> Result<String, Error> {
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let raw = match json.bytes() {
        SourceBytes::Inline(b) => {
            budget.charge_accumulated(b.len())?;
            b.to_vec()
        }
        SourceBytes::Source(src) => {
            let dyn_budget: Arc<dyn SourceBudget> = budget.clone();
            let cursor = src.open(dyn_budget);
            read_byte_cursor_bounded(cursor, budget, cancellation).await?
        }
    };
    String::from_utf8(raw).map_err(|err| Error::Adapter(err.to_string()))
}

async fn flatten_content_recipes(
    source: &Arc<dyn RecipeSource<ContentRecipe>>,
    budget: &Arc<LocalPromptBudget>,
    cancellation: &CancellationToken,
) -> Result<String, Error> {
    let mut cursor = source.open(0);
    let mut buf = String::new();
    while let Some(recipe) = next_recipe_cancellable(cursor.as_mut(), cancellation).await? {
        if let ContentRecipe::Text { text, .. } = recipe {
            let chunk = read_text_source_bounded(&text, budget, cancellation).await?;
            if !buf.is_empty() && !chunk.is_empty() {
                buf.push('\n');
            }
            buf.push_str(&chunk);
        }
    }
    Ok(buf)
}

async fn flatten_tool_output_recipe(
    output: &ToolOutputRecipe,
    budget: &Arc<LocalPromptBudget>,
    cancellation: &CancellationToken,
) -> Result<String, Error> {
    match output {
        ToolOutputRecipe::Text(t) | ToolOutputRecipe::ErrorText(t) => {
            read_text_source_bounded(t, budget, cancellation).await
        }
        ToolOutputRecipe::Json(j) | ToolOutputRecipe::ErrorJson(j) => {
            read_json_text_bounded(j, budget, cancellation).await
        }
        ToolOutputRecipe::Content(parts) => {
            flatten_content_recipes(parts, budget, cancellation).await
        }
    }
}

async fn collect_messages_from_recipes(
    source: &Arc<dyn MessageSource>,
    budget: &Arc<LocalPromptBudget>,
    cancellation: &CancellationToken,
) -> Result<Vec<ChatMessage>, Error> {
    let mut cursor = source.open(0);
    let mut out = Vec::with_capacity(source.len());
    while let Some(recipe) = next_recipe_cancellable(cursor.as_mut(), cancellation).await? {
        match recipe {
            MessageRecipe::System { content, .. } => {
                let text = read_text_source_bounded(&content, budget, cancellation).await?;
                if !text.trim().is_empty() {
                    out.push(ChatMessage {
                        role: "system",
                        content: text,
                    });
                }
            }
            MessageRecipe::User { content, .. } => {
                let text = flatten_content_recipes(&content, budget, cancellation).await?;
                if !text.is_empty() {
                    out.push(ChatMessage {
                        role: "user",
                        content: text,
                    });
                }
            }
            MessageRecipe::Assistant { content, .. } => {
                let mut part_cursor = content.open(0);
                let mut buf = String::new();
                while let Some(part) =
                    next_recipe_cancellable(part_cursor.as_mut(), cancellation).await?
                {
                    if let AssistantRecipe::Text { text, .. } = part {
                        let chunk = read_text_source_bounded(&text, budget, cancellation).await?;
                        if !buf.is_empty() && !chunk.is_empty() {
                            buf.push('\n');
                        }
                        buf.push_str(&chunk);
                    }
                }
                if !buf.is_empty() {
                    out.push(ChatMessage {
                        role: "assistant",
                        content: buf,
                    });
                }
            }
            MessageRecipe::Tool { content, .. } => {
                let mut part_cursor = content.open(0);
                let mut buf = String::new();
                while let Some(result) =
                    next_recipe_cancellable(part_cursor.as_mut(), cancellation).await?
                {
                    let name =
                        read_text_source_bounded(&result.tool_name, budget, cancellation).await?;
                    let body =
                        flatten_tool_output_recipe(&result.output, budget, cancellation).await?;
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(&format!("[{name}] {body}"));
                }
                if !buf.is_empty() {
                    out.push(ChatMessage {
                        role: "user",
                        content: buf,
                    });
                }
            }
        }
    }
    Ok(out)
}

pub(crate) async fn collect_chat_messages_with_budget(
    prompt: &maka_agent_facts::model::prompt_source::Prompt,
    max_total_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<ChatMessage>, Error> {
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let budget = Arc::new(LocalPromptBudget::new(max_total_bytes));
    if let Some(recipes) = prompt.recipes() {
        return collect_messages_from_recipes(recipes, &budget, cancellation).await;
    }

    let mut cursor = prompt.open();
    let mut out = Vec::new();
    while let Some(msg) = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(Error::Cancelled),
        res = cursor.next() => res?,
    } {
        match msg {
            Message::System { content, .. } => {
                if !content.trim().is_empty() {
                    budget.charge_accumulated(content.len())?;
                    out.push(ChatMessage {
                        role: "system",
                        content,
                    });
                }
            }
            Message::User { content, .. } => {
                let text = flatten_content_parts(&content);
                if !text.is_empty() {
                    budget.charge_accumulated(text.len())?;
                    out.push(ChatMessage {
                        role: "user",
                        content: text,
                    });
                }
            }
            Message::Assistant { content, .. } => {
                let mut buf = String::new();
                for part in content {
                    if let AssistantPart::Text { text, .. } = part {
                        if !buf.is_empty() && !text.is_empty() {
                            buf.push('\n');
                        }
                        buf.push_str(&text);
                    }
                }
                if !buf.is_empty() {
                    budget.charge_accumulated(buf.len())?;
                    out.push(ChatMessage {
                        role: "assistant",
                        content: buf,
                    });
                }
            }
            Message::Tool { content, .. } => {
                let mut buf = String::new();
                for res in content {
                    let body = match res.output {
                        ToolOutput::Text(t) | ToolOutput::ErrorText(t) => t,
                        ToolOutput::Json(v) | ToolOutput::ErrorJson(v) => v.to_string(),
                        ToolOutput::Content(parts) => flatten_content_parts(&parts),
                    };
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(&format!("[{}] {body}", res.tool_name));
                }
                if !buf.is_empty() {
                    budget.charge_accumulated(buf.len())?;
                    out.push(ChatMessage {
                        role: "user",
                        content: buf,
                    });
                }
            }
        }
    }
    Ok(out)
}

fn flatten_content_parts(parts: &[ContentPart]) -> String {
    let mut buf = String::new();
    for part in parts {
        if let ContentPart::Text { text, .. } = part {
            if !buf.is_empty() && !text.is_empty() {
                buf.push('\n');
            }
            buf.push_str(text);
        }
    }
    buf
}
