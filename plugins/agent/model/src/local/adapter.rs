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
use maka_agent_facts::model::prompt::{AssistantPart, ContentPart, Message};
use maka_agent_facts::model::{ModelEvent, ModelFinishReason, ModelUsage, TextKind};
use maka_agent_ports::model::{Context, Error, Lifetime, ProviderAdapter, Request, Session};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const DEFAULT_MAX_OUTPUT_TOKENS: usize = 1024;
const MAX_LOCAL_OUTPUT_TOKENS: usize = 4096;

#[derive(Clone)]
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
                .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)
                .clamp(1, MAX_LOCAL_OUTPUT_TOKENS);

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

            context
                .events
                .emit(
                    ModelEvent::ResponseMetadata {
                        id: Some(response_id),
                        model: Some(model_id.clone()),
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
            let gen_handle = tokio::task::spawn_blocking(move || {
                let model = Arc::clone(lease.model());
                let result =
                    model.generate_chat_stream(&messages, &options, &gen_cancel, |delta| {
                        tx.blocking_send(delta.to_owned())
                            .map_err(|_| "local stream consumer closed".to_owned())
                    });
                drop(lease);
                result
            });

            while let Some(delta) = rx.recv().await {
                if context.cancellation.is_cancelled() {
                    break;
                }
                context.events.progress();
                context
                    .events
                    .emit(
                        ModelEvent::PartDelta {
                            id: part_id.clone(),
                            text: delta,
                            provider_options: None,
                        }
                        .into(),
                    )
                    .await?;
            }

            let summary = gen_handle
                .await
                .map_err(|err| Error::Adapter(format!("Local inference worker panicked: {err}")))?
                .map_err(Error::Adapter)?;

            if summary.stop_reason == GenerationStopReason::Cancelled
                || context.cancellation.is_cancelled()
            {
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

async fn collect_chat_messages(
    prompt: &maka_agent_facts::model::prompt_source::Prompt,
) -> Result<Vec<ChatMessage>, Error> {
    let mut out = Vec::new();
    let mut has_system = false;

    let mut cursor = prompt.open();
    while let Some(message) = cursor
        .next()
        .await
        .map_err(|err| Error::Adapter(format!("Failed reading prompt: {err}")))?
    {
        match message {
            Message::System { content, .. } => {
                if !content.trim().is_empty() {
                    has_system = true;
                    out.push(ChatMessage {
                        role: "system",
                        content,
                    });
                }
            }
            Message::User { content, .. } => {
                let mut text = String::new();
                for part in content {
                    if let ContentPart::Text { text: t, .. } = part {
                        if !text.is_empty() && !t.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&t);
                    }
                }
                if !text.is_empty() {
                    out.push(ChatMessage {
                        role: "user",
                        content: text,
                    });
                }
            }
            Message::Assistant { content, .. } => {
                let mut text = String::new();
                for part in content {
                    if let AssistantPart::Text { text: t, .. } = part {
                        if !text.is_empty() && !t.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&t);
                    }
                }
                if !text.is_empty() {
                    out.push(ChatMessage {
                        role: "assistant",
                        content: text,
                    });
                }
            }
            Message::Tool { .. } => {}
        }
    }

    if !has_system
        && let Some(instructions) = prompt.instructions()
        && !instructions.trim().is_empty()
    {
        out.insert(
            0,
            ChatMessage {
                role: "system",
                content: instructions.to_owned(),
            },
        );
    }

    Ok(out)
}
