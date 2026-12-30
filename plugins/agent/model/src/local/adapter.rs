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
use super::tokenizer::ChatMessage;
use super::{LocalModelRuntime, global_runtime};
use futures_util::future::BoxFuture;
use maka_agent_facts::model::prompt::{AssistantPart, ContentPart, Message, ToolOutput};
use maka_agent_facts::model::prompt_source::source::{
    AssistantRecipe, ChargedBuffer, ContentRecipe, JsonSource, MessageRecipe, MessageSource,
    RecipeSource, SourceBudget, SourceBytes, TextEncoding, TextSource, ToolOutputRecipe,
};
use maka_agent_facts::model::{ModelEvent, ModelFinishReason, ModelUsage, TextKind};
use maka_agent_ports::model::{Context, Error, Lifetime, ProviderAdapter, Request, Session};
use std::sync::Arc;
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

            let messages = collect_chat_messages(&request.prompt).await?;
            let model_id = request.provider.model.clone();
            let lease = runtime.acquire(&model_id).await.map_err(Error::Adapter)?;

            let max_new_tokens = request
                .max_output_tokens
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(1024)
                .clamp(1, 4096);

            let disable_thinking = request
                .provider_options
                .get("builtinLocal")
                .and_then(|v| v.get("disableThinking"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let options = GenerationOptions {
                max_new_tokens,
                disable_thinking,
                ..GenerationOptions::default()
            };

            let response_id = format!("local-{}", uuid::Uuid::new_v4());
            let part_id = format!("text-{}", uuid::Uuid::new_v4());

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
            context
                .events
                .emit(
                    ModelEvent::PartStarted {
                        id: part_id.clone(),
                        text_kind: TextKind::Text,
                        provider_options: None,
                    }
                    .into(),
                )
                .await?;

            let (tx, mut rx) = mpsc::channel::<String>(32);
            let gen_cancel = context.cancellation.child_token();
            let _gen_cancel_guard = gen_cancel.clone().drop_guard();
            let worker_cancel = gen_cancel.clone();
            let gen_handle = tokio::task::spawn_blocking(move || {
                let model = Arc::clone(lease.model());
                let result =
                    model.generate_chat_stream(&messages, &options, &worker_cancel, |delta| {
                        tx.blocking_send(delta.to_owned())
                            .map_err(|_| "local stream consumer closed".to_owned())
                    });
                drop(lease);
                result
            });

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
                context.events.progress();
                if let Err(err) = context
                    .events
                    .emit(
                        ModelEvent::PartDelta {
                            id: part_id.clone(),
                            text: delta,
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

            let usage = ModelUsage {
                input_tokens: Some(summary.input_tokens),
                output_tokens: Some(summary.output_tokens),
                ..ModelUsage::default()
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

struct UnboundedBudget;

impl SourceBudget for UnboundedBudget {
    fn allocate(
        &self,
        bytes: usize,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<ChargedBuffer>> + Send + '_>,
    > {
        Box::pin(async move { Ok(ChargedBuffer::new(vec![0u8; bytes], ())) })
    }
}

async fn read_source_bytes(bytes: &SourceBytes) -> Result<Vec<u8>, Error> {
    match bytes {
        SourceBytes::Inline(b) => Ok(b.to_vec()),
        SourceBytes::Source(src) => {
            let budget: Arc<dyn SourceBudget> = Arc::new(UnboundedBudget);
            let mut cursor = src.open(budget.clone());
            let mut out = Vec::new();
            loop {
                let buf = budget
                    .allocate(64 * 1024)
                    .await
                    .map_err(|err| Error::Adapter(err.to_string()))?;
                let read = cursor
                    .read_chunk(buf)
                    .await
                    .map_err(|err| Error::Adapter(err.to_string()))?;
                if read.bytes_read > 0 {
                    out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                }
                if read.eof {
                    break;
                }
            }
            Ok(out)
        }
    }
}

async fn read_text_source(source: &TextSource) -> Result<String, Error> {
    let raw = read_source_bytes(source.bytes()).await?;
    match source.encoding() {
        TextEncoding::Utf8 => String::from_utf8(raw).map_err(|err| Error::Adapter(err.to_string())),
        TextEncoding::JsonString => {
            serde_json::from_slice(&raw).map_err(|err| Error::Adapter(err.to_string()))
        }
    }
}

async fn read_json_text(source: &JsonSource) -> Result<String, Error> {
    let raw = read_source_bytes(source.bytes()).await?;
    String::from_utf8(raw).map_err(|err| Error::Adapter(err.to_string()))
}

async fn flatten_content_recipes(
    source: &Arc<dyn RecipeSource<ContentRecipe>>,
) -> Result<String, Error> {
    let mut cursor = source.open(0);
    let mut buf = String::new();
    while let Some(recipe) = cursor
        .next()
        .await
        .map_err(|err| Error::Adapter(err.to_string()))?
    {
        if let ContentRecipe::Text { text, .. } = recipe {
            let chunk = read_text_source(&text).await?;
            if !buf.is_empty() && !chunk.is_empty() {
                buf.push('\n');
            }
            buf.push_str(&chunk);
        }
    }
    Ok(buf)
}

async fn flatten_tool_output_recipe(output: &ToolOutputRecipe) -> Result<String, Error> {
    match output {
        ToolOutputRecipe::Text(t) | ToolOutputRecipe::ErrorText(t) => read_text_source(t).await,
        ToolOutputRecipe::Json(j) | ToolOutputRecipe::ErrorJson(j) => read_json_text(j).await,
        ToolOutputRecipe::Content(parts) => flatten_content_recipes(parts).await,
    }
}

async fn collect_messages_from_recipes(
    source: &Arc<dyn MessageSource>,
) -> Result<Vec<ChatMessage>, Error> {
    let mut cursor = source.open(0);
    let mut out = Vec::with_capacity(source.len());
    while let Some(recipe) = cursor
        .next()
        .await
        .map_err(|err| Error::Adapter(err.to_string()))?
    {
        match recipe {
            MessageRecipe::System { content, .. } => {
                let text = read_text_source(&content).await?;
                if !text.trim().is_empty() {
                    out.push(ChatMessage {
                        role: "system",
                        content: text,
                    });
                }
            }
            MessageRecipe::User { content, .. } => {
                let text = flatten_content_recipes(&content).await?;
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
                while let Some(part) = part_cursor
                    .next()
                    .await
                    .map_err(|err| Error::Adapter(err.to_string()))?
                {
                    if let AssistantRecipe::Text { text, .. } = part {
                        let chunk = read_text_source(&text).await?;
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
                while let Some(result) = part_cursor
                    .next()
                    .await
                    .map_err(|err| Error::Adapter(err.to_string()))?
                {
                    let name = read_text_source(&result.tool_name).await?;
                    let body = flatten_tool_output_recipe(&result.output).await?;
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

async fn collect_chat_messages(
    prompt: &maka_agent_facts::model::prompt_source::Prompt,
) -> Result<Vec<ChatMessage>, Error> {
    if let Some(recipes) = prompt.recipes() {
        return collect_messages_from_recipes(recipes).await;
    }

    let mut cursor = prompt.open();
    let mut out = Vec::new();
    while let Some(msg) = cursor.next().await? {
        match msg {
            Message::System { content, .. } => {
                if !content.trim().is_empty() {
                    out.push(ChatMessage {
                        role: "system",
                        content,
                    });
                }
            }
            Message::User { content, .. } => {
                let text = flatten_content_parts(&content);
                if !text.is_empty() {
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
