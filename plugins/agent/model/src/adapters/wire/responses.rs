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

//! Responses item recipes; payloads stay in their captured byte sources.

use super::source::{self, SourceFragment as F, SourceItem};
use crate::ModelError;
use crate::adapters::responses::files::{self, StagedFiles};
use bytes::Bytes;
use maka_agent_facts::{
    configuration::MediaTransportCapabilities,
    language::Language,
    model::{
        PlaintextReasoningReplay, PlaintextResponses,
        prompt_source::source::{self as recipe, *},
    },
};
use maka_provider_protocol::responses::request::PromptCacheBreakpoint;
use std::sync::Arc;

mod replay;

fn literal(bytes: &'static [u8]) -> F {
    F::literal(bytes)
}
fn text(value: TextSource) -> Vec<F> {
    source::quoted(value)
}
fn generated(value: &'static str) -> TextSource {
    TextSource::new(
        SourceBytes::Inline(Bytes::from_static(value.as_bytes())),
        TextEncoding::Utf8,
    )
}
fn item(fragments: Vec<F>) -> SourceItem {
    SourceItem {
        fragments: fragments.into(),
        metadata: None,
        citation: None,
        owned_bytes: 0,
    }
}
fn failure(error: std::io::Error) -> ModelError {
    ModelError::Adapter(error.to_string())
}
async fn field(
    options: &Option<JsonSource>,
    path: &[&str],
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<recipe::json::JsonValue>, ModelError> {
    match options {
        Some(source) => recipe::json::field(source, path, budget.clone())
            .await
            .map_err(failure),
        None => Ok(None),
    }
}
async fn string_field(
    options: &Option<JsonSource>,
    path: &[&str],
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<recipe::json::JsonValue>, ModelError> {
    Ok(field(options, path, budget)
        .await?
        .filter(|value| value.kind == recipe::json::JsonKind::String))
}
async fn system_reasoning_effort(
    options: &Option<JsonSource>,
    namespace: &str,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<JsonSource>, ModelError> {
    let Some(space) = field(options, &[namespace], budget)
        .await?
        .filter(|value| value.kind == recipe::json::JsonKind::Object)
    else {
        return Ok(None);
    };
    let found = recipe::json::fields(
        &space.source,
        &["reasoningEffort", "reasoning_effort"],
        budget.clone(),
    )
    .await
    .map_err(failure)?
    .into_iter()
    .flatten()
    .find(|value| value.kind != recipe::json::JsonKind::Null);
    let Some(value) = found else {
        return Ok(None);
    };
    if value.kind != recipe::json::JsonKind::String
        || source::is_empty_text(&value.text().map_err(failure)?, budget.clone())
            .await
            .map_err(failure)?
    {
        return Err(ModelError::Adapter(
            "Responses reasoningEffort must be a non-empty string".into(),
        ));
    }
    Ok(Some(value.source))
}
async fn cache_breakpoint(
    options: &Option<JsonSource>,
    namespace: &str,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<PromptCacheBreakpoint>, ModelError> {
    let Some(space) = field(options, &[namespace], budget)
        .await?
        .filter(|value| value.kind == recipe::json::JsonKind::Object)
    else {
        return Ok(None);
    };
    let found = recipe::json::fields(
        &space.source,
        &["promptCacheBreakpoint", "prompt_cache_breakpoint"],
        budget.clone(),
    )
    .await
    .map_err(failure)?
    .into_iter()
    .flatten()
    .find(|value| value.kind != recipe::json::JsonKind::Null);
    let Some(value) = found else {
        return Ok(None);
    };
    if value.kind != recipe::json::JsonKind::Object {
        return Err(ModelError::Adapter(
            "Responses promptCacheBreakpoint must be {\"mode\":\"explicit\"}".into(),
        ));
    }
    let mut keys = recipe::json::ObjectCursor::open(value.source.clone(), budget.clone())
        .await
        .map_err(failure)?;
    let mut count = 0usize;
    let mut has_only_mode = false;
    while let Some((_, selected)) = keys
        .next_named_spans(["mode"].into_iter())
        .await
        .map_err(failure)?
    {
        count += 1;
        has_only_mode = count == 1 && selected == Some(0);
    }
    if !has_only_mode {
        return Err(ModelError::Adapter(
            "Responses promptCacheBreakpoint must be {\"mode\":\"explicit\"}".into(),
        ));
    }
    let mode = recipe::json::field(&value.source, &["mode"], budget.clone())
        .await
        .map_err(failure)?;
    match mode {
        Some(mode)
            if mode.kind == recipe::json::JsonKind::String
                && recipe::json::text_eq(
                    &mode.text().map_err(failure)?,
                    "explicit",
                    budget.clone(),
                )
                .await
                .map_err(failure)? =>
        {
            Ok(Some(PromptCacheBreakpoint::Explicit))
        }
        _ => Err(ModelError::Adapter(
            "Responses promptCacheBreakpoint must be {\"mode\":\"explicit\"}".into(),
        )),
    }
}
fn breakpoint_fragment() -> Vec<F> {
    vec![literal(b"{\"mode\":\"explicit\"}")]
}
async fn configuration_update(
    effort: JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    let reasoning = object(vec![("effort", vec![F::Raw(effort)])], budget).await?;
    object(
        vec![
            ("type", text(generated("configuration_update"))),
            ("reasoning", reasoning),
        ],
        budget,
    )
    .await
}
async fn replay_fields(
    template: &JsonSource,
    expected: &str,
    budget: &Arc<dyn SourceBudget>,
) -> Result<JsonSource, ModelError> {
    let fields = recipe::json::fields(template, &["version", "fields"], budget.clone())
        .await
        .map_err(failure)?;
    let mut fields = fields.into_iter();
    let version = fields
        .next()
        .flatten()
        .ok_or_else(|| ModelError::Adapter("invalid accepted Responses item metadata".into()))?;
    if recipe::json::u64_value(&version.source, budget.clone())
        .await
        .map_err(failure)?
        != 1
    {
        return Err(ModelError::Adapter(
            "invalid accepted Responses item metadata".into(),
        ));
    }
    let fields = fields
        .next()
        .flatten()
        .filter(|value| value.kind == recipe::json::JsonKind::Object)
        .ok_or_else(|| ModelError::Adapter("invalid accepted Responses item metadata".into()))?;
    let kind = recipe::json::field(&fields.source, &["type"], budget.clone())
        .await
        .map_err(failure)?
        .ok_or_else(|| ModelError::Adapter("accepted Responses item kind missing".into()))?;
    if !recipe::json::text_eq(&kind.text().map_err(failure)?, expected, budget.clone())
        .await
        .map_err(failure)?
    {
        return Err(ModelError::Adapter(
            "accepted Responses item kind changed".into(),
        ));
    }
    Ok(fields.source)
}
async fn object(
    fields: Vec<(&'static str, Vec<F>)>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    source::object_with_fields(None, fields, budget.clone())
        .await
        .map_err(failure)
}
async fn output(
    output: ToolOutputRecipe,
    namespace: &'static str,
    media_transport: MediaTransportCapabilities,
    staged: Option<Arc<std::collections::BTreeMap<usize, String>>>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    match output {
        ToolOutputRecipe::Text(value) | ToolOutputRecipe::ErrorText(value) => Ok(text(value)),
        ToolOutputRecipe::Json(value) | ToolOutputRecipe::ErrorJson(value) => {
            Ok(vec![literal(b"\""), F::JsonString(value), literal(b"\"")])
        }
        ToolOutputRecipe::Content(parts) => {
            content(parts, namespace, None, media_transport, staged, budget).await
        }
    }
}
fn owned_text(value: String) -> TextSource {
    TextSource::new(SourceBytes::Inline(Bytes::from(value)), TextEncoding::Utf8)
}
async fn media(
    media: MediaSource,
    media_transport: MediaTransportCapabilities,
    staged_file_id: Option<&str>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    let kind = source::media_kind(&media.media_type, budget.clone())
        .await
        .map_err(failure)?;
    match kind {
        source::MediaKind::AudioWav
        | source::MediaKind::AudioMp3
        | source::MediaKind::AudioOther => {
            if let Some(file_id) = staged_file_id {
                return object(
                    vec![
                        ("type", text(generated("input_audio"))),
                        ("file_id", text(owned_text(file_id.to_owned()))),
                    ],
                    budget,
                )
                .await;
            }
            if media_transport.files_api
                && media
                    .bytes
                    .len()
                    .is_some_and(|len| len > files::INLINE_AUDIO_LIMIT)
            {
                // Offline wire preparation emits a tiny placeholder; send time stages via /files.
                return object(
                    vec![
                        ("type", text(generated("input_audio"))),
                        ("file_id", text(generated(""))),
                    ],
                    budget,
                )
                .await;
            }
        }
        source::MediaKind::Video => {
            if let Some(file_id) = staged_file_id {
                return object(
                    vec![
                        ("type", text(generated("input_video_reference"))),
                        ("execution", text(generated("server"))),
                        ("file_id", text(owned_text(file_id.to_owned()))),
                    ],
                    budget,
                )
                .await;
            }
            if media_transport.files_api && media_transport.server_video_read {
                // Offline wire preparation emits a tiny placeholder; send time stages via /files.
                return object(
                    vec![
                        ("type", text(generated("input_video_reference"))),
                        ("execution", text(generated("server"))),
                        ("file_id", text(generated(""))),
                    ],
                    budget,
                )
                .await;
            }
            if media_transport.inline_video_file {
                let filename =
                    if source::starts_with(&media.media_type, b"video/webm", budget.clone())
                        .await
                        .map_err(failure)?
                    {
                        "video.webm"
                    } else if source::starts_with(
                        &media.media_type,
                        b"video/quicktime",
                        budget.clone(),
                    )
                    .await
                    .map_err(failure)?
                    {
                        "video.mov"
                    } else if source::starts_with(
                        &media.media_type,
                        b"video/x-matroska",
                        budget.clone(),
                    )
                    .await
                    .map_err(failure)?
                    {
                        "video.mkv"
                    } else if source::starts_with(&media.media_type, b"video/ogg", budget.clone())
                        .await
                        .map_err(failure)?
                    {
                        "video.ogv"
                    } else if source::starts_with(&media.media_type, b"video/mpeg", budget.clone())
                        .await
                        .map_err(failure)?
                    {
                        "video.mpeg"
                    } else if source::starts_with(&media.media_type, b"video/3gpp", budget.clone())
                        .await
                        .map_err(failure)?
                    {
                        "video.3gp"
                    } else if source::starts_with(
                        &media.media_type,
                        b"video/x-msvideo",
                        budget.clone(),
                    )
                    .await
                    .map_err(failure)?
                    {
                        "video.avi"
                    } else {
                        "video.mp4"
                    };
                let data = vec![
                    literal(b"\"data:"),
                    F::Text(media.media_type),
                    literal(b";base64,"),
                    F::Base64(media.bytes),
                    literal(b"\""),
                ];
                return object(
                    vec![
                        ("type", text(generated("input_file"))),
                        ("file_data", data),
                        ("filename", text(generated(filename))),
                    ],
                    budget,
                )
                .await;
            }
            return Err(ModelError::Adapter(
                "Responses route does not support video input".into(),
            ));
        }
        _ => {}
    }
    let (kind, key) = if kind == source::MediaKind::Image {
        ("input_image", "image_url")
    } else if matches!(
        kind,
        source::MediaKind::AudioWav | source::MediaKind::AudioMp3 | source::MediaKind::AudioOther
    ) {
        ("input_audio", "audio_url")
    } else if kind == source::MediaKind::Pdf {
        ("input_file", "file_data")
    } else {
        return Err(ModelError::Adapter(
            "Responses does not support this file media type".into(),
        ));
    };
    let data = vec![
        literal(b"\"data:"),
        F::Text(media.media_type),
        literal(b";base64,"),
        F::Base64(media.bytes),
        literal(b"\""),
    ];
    let mut fields = vec![("type", text(generated(kind))), (key, data)];
    if kind == "input_image" {
        fields.push((
            "detail",
            text(media.detail.unwrap_or_else(|| generated("auto"))),
        ));
    }
    if kind == "input_file" {
        fields.push(("filename", text(generated("document.pdf"))));
    }
    object(fields, budget).await
}
pub(in crate::adapters::wire) async fn render_content_part(
    part: ContentRecipe,
    namespace: &'static str,
    fallback_breakpoint: Option<PromptCacheBreakpoint>,
    media_transport: MediaTransportCapabilities,
    staged_file_id: Option<&str>,
    budget: Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    match part {
        ContentRecipe::Text {
            text: value,
            provider_options,
        } => {
            let mut fields = vec![
                ("type", text(generated("input_text"))),
                ("text", text(value)),
            ];
            if cache_breakpoint(&provider_options, namespace, &budget)
                .await?
                .or(fallback_breakpoint)
                .is_some()
            {
                fields.push(("prompt_cache_breakpoint", breakpoint_fragment()));
            }
            object(fields, &budget).await
        }
        ContentRecipe::Media { media: value, .. } => {
            media(value, media_transport, staged_file_id, &budget).await
        }
    }
}
async fn content(
    parts: Arc<dyn RecipeSource<ContentRecipe>>,
    namespace: &'static str,
    trailing_cache_breakpoint: Option<PromptCacheBreakpoint>,
    media_transport: MediaTransportCapabilities,
    staged: Option<Arc<std::collections::BTreeMap<usize, String>>>,
    _budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    source::responses_content_array(
        parts,
        namespace,
        trailing_cache_breakpoint,
        media_transport,
        staged,
    )
    .map_err(failure)
}
async fn message(
    role: &'static str,
    parts: Vec<F>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    object(
        vec![("role", text(generated(role))), ("content", parts)],
        budget,
    )
    .await
}
async fn assistant_text(
    value: TextSource,
    cache_breakpoint: Option<PromptCacheBreakpoint>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    let mut part_fields = vec![
        ("type", text(generated("output_text"))),
        ("text", text(value)),
    ];
    if cache_breakpoint.is_some() {
        part_fields.push(("prompt_cache_breakpoint", breakpoint_fragment()));
    }
    let mut parts = vec![literal(b"[")];
    parts.extend(object(part_fields, budget).await?);
    parts.push(literal(b"]"));
    message("assistant", parts, budget).await
}

#[allow(clippy::too_many_arguments)]
async fn encode_message(
    message_recipe: MessageRecipe,
    message_index: usize,
    sub_index_offset: usize,
    inherit_message_breakpoint: bool,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    freeform_tools: bool,
    options: &serde_json::Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
    budget: Arc<dyn SourceBudget>,
) -> Result<Vec<SourceItem>, ModelError> {
    let namespace = if plaintext.is_some() {
        "openResponses"
    } else {
        "openai"
    };
    let store = options[namespace]["store"] != false;
    let mut items = Vec::new();
    match message_recipe {
        MessageRecipe::System {
            content,
            provider_options,
        } => {
            let role = if plaintext.is_some() {
                "system"
            } else {
                "developer"
            };
            if let Some(effort) =
                system_reasoning_effort(&provider_options, namespace, &budget).await?
            {
                if !source::is_empty_text(&content, budget.clone())
                    .await
                    .map_err(failure)?
                {
                    items.push(item(message(role, text(content), &budget).await?));
                }
                items.push(item(configuration_update(effort, &budget).await?));
            } else {
                items.push(item(message(role, text(content), &budget).await?));
            }
        }
        MessageRecipe::User {
            content: parts,
            provider_options,
            ..
        } => {
            let part_staged = staged.and_then(|s| s.for_content_array(message_index, 0));
            let trailing_breakpoint =
                cache_breakpoint(&provider_options, namespace, &budget).await?;
            items.push(item(
                message(
                    "user",
                    content(
                        parts,
                        namespace,
                        trailing_breakpoint,
                        media_transport,
                        part_staged,
                        &budget,
                    )
                    .await?,
                    &budget,
                )
                .await?,
            ))
        }
        MessageRecipe::Assistant {
            content: parts,
            provider_options: message_options,
        } => {
            let message_breakpoint = cache_breakpoint(&message_options, namespace, &budget).await?;
            let total = parts.len();
            let mut cursor = parts.open(0);
            let mut part_index = 0usize;
            while let Some(part) = cursor.next().await.map_err(failure)? {
                let is_last = inherit_message_breakpoint && part_index + 1 == total;
                part_index += 1;
                tokio::task::coop::consume_budget().await;
                match part {
                    AssistantRecipe::CodexCompaction { item: value } => {
                        if plaintext.is_some() {
                            return Err(ModelError::Adapter(
                                "native Codex compaction requires ChatGPT Responses".into(),
                            ));
                        }
                        items.push(item(vec![F::Raw(value)]));
                    }

                    AssistantRecipe::Text {
                        text: value,
                        provider_options,
                    } => {
                        let bp = cache_breakpoint(&provider_options, namespace, &budget)
                            .await?
                            .or_else(|| is_last.then_some(message_breakpoint).flatten());
                        if plaintext.is_none()
                            && let Some(replay) =
                                field(&provider_options, &["openai", "responsesReplay"], &budget)
                                    .await?
                        {
                            items.push(item(
                                replay_text(
                                    replay.source,
                                    value,
                                    "message",
                                    &provider_options,
                                    bp,
                                    &budget,
                                )
                                .await?,
                            ));
                            continue;
                        }
                        items.push(item(assistant_text(value, bp, &budget).await?));
                    }
                    AssistantRecipe::Reasoning {
                        text: value,
                        provider_options,
                    } => {
                        if plaintext.is_some_and(|contract| {
                            contract.reasoning_replay == PlaintextReasoningReplay::PlaintextContent
                        }) {
                            if source::is_empty_text(&value, budget.clone())
                                .await
                                .map_err(failure)?
                            {
                                continue;
                            }
                            let mut body = vec![literal(b"[")];
                            body.extend(
                                object(
                                    vec![
                                        ("type", text(generated("reasoning_text"))),
                                        ("text", text(value)),
                                    ],
                                    &budget,
                                )
                                .await?,
                            );
                            body.push(literal(b"]"));
                            items.push(item(
                                object(
                                    vec![
                                        ("type", text(generated("reasoning"))),
                                        ("summary", vec![literal(b"[]")]),
                                        ("content", body),
                                    ],
                                    &budget,
                                )
                                .await?,
                            ));
                        } else if plaintext.is_some() {
                            if let Some(summary) =
                                field(&provider_options, &[namespace, "reasoningSummary"], &budget)
                                    .await?
                                    .filter(|value| value.kind == recipe::json::JsonKind::Array)
                            {
                                let mut fields = vec![
                                    ("type", text(generated("reasoning"))),
                                    ("summary", vec![F::Raw(summary.source)]),
                                ];
                                if let Some(id) =
                                    string_field(&provider_options, &[namespace, "itemId"], &budget)
                                        .await?
                                {
                                    fields.push(("id", vec![F::Raw(id.source)]));
                                }
                                items.push(item(object(fields, &budget).await?));
                            }
                        } else if let Some(replay) =
                            field(&provider_options, &["openai", "responsesReplay"], &budget)
                                .await?
                        {
                            items.push(item(
                                replay_text(
                                    replay.source,
                                    value,
                                    "reasoning",
                                    &provider_options,
                                    None,
                                    &budget,
                                )
                                .await?,
                            ));
                        } else if let Some(encrypted) = string_field(
                            &provider_options,
                            &[namespace, "reasoningEncryptedContent"],
                            &budget,
                        )
                        .await?
                        {
                            let mut fields = vec![
                                ("type", text(generated("reasoning"))),
                                ("summary", vec![literal(b"[]")]),
                                ("encrypted_content", vec![F::Raw(encrypted.source)]),
                            ];
                            if let Some(id) =
                                string_field(&provider_options, &[namespace, "itemId"], &budget)
                                    .await?
                            {
                                fields.push(("id", vec![F::Raw(id.source)]));
                            }
                            items.push(item(object(fields, &budget).await?));
                        } else if store
                            && let Some(id) =
                                string_field(&provider_options, &[namespace, "itemId"], &budget)
                                    .await?
                        {
                            items.push(item(
                                object(
                                    vec![
                                        ("type", text(generated("item_reference"))),
                                        ("id", vec![F::Raw(id.source)]),
                                    ],
                                    &budget,
                                )
                                .await?,
                            ));
                        }
                    }
                    AssistantRecipe::ToolCall {
                        tool_call_id,
                        tool_name,
                        input,
                        kind,
                        provider_executed,
                        provider_options,
                    } => {
                        if provider_executed == Some(true) {
                            if store
                                && plaintext.is_none()
                                && let Some(id) =
                                    string_field(&provider_options, &[namespace, "itemId"], &budget)
                                        .await?
                            {
                                items.push(item(
                                    object(
                                        vec![
                                            ("type", text(generated("item_reference"))),
                                            ("id", vec![F::Raw(id.source)]),
                                        ],
                                        &budget,
                                    )
                                    .await?,
                                ));
                            }
                            continue;
                        }
                        let custom_source = kind == ToolCallKind::Custom
                            && match &input {
                                ToolInputRecipe::Json(value) => {
                                    recipe::json::kind(value, budget.clone())
                                        .await
                                        .map_err(failure)?
                                        == recipe::json::JsonKind::String
                                }
                                _ => false,
                            };
                        let custom = custom_source && plaintext.is_none() && freeform_tools;
                        let kind = if custom {
                            "custom_tool_call"
                        } else {
                            "function_call"
                        };
                        let tool_name =
                            if recipe::json::text_eq(&tool_name, "tool_search", budget.clone())
                                .await
                                .map_err(failure)?
                            {
                                generated("maka_tool_search")
                            } else {
                                tool_name
                            };
                        let payload = match input {
                            ToolInputRecipe::Text(value) => text(value),
                            ToolInputRecipe::Json(value) if custom => text(
                                recipe::json::JsonValue {
                                    source: value,
                                    kind: recipe::json::JsonKind::String,
                                }
                                .text()
                                .map_err(failure)?,
                            ),
                            ToolInputRecipe::Json(value)
                                if custom_source
                                    && !custom
                                    && source::escaped_equals(
                                        &tool_name,
                                        b"exec",
                                        budget.clone(),
                                    )
                                    .await
                                    .map_err(failure)?
                                    && recipe::json::kind(&value, budget.clone())
                                        .await
                                        .map_err(failure)?
                                        == recipe::json::JsonKind::String =>
                            {
                                vec![
                                    literal(b"\"{\\\"code\\\":"),
                                    F::JsonString(value),
                                    literal(b"}\""),
                                ]
                            }
                            ToolInputRecipe::Json(value) => {
                                vec![literal(b"\""), F::JsonString(value), literal(b"\"")]
                            }
                        };
                        let fields = vec![
                            ("type", text(generated(kind))),
                            ("call_id", text(tool_call_id)),
                            ("name", text(tool_name)),
                            (if custom { "input" } else { "arguments" }, payload),
                        ];
                        let replay = if plaintext.is_none() && (!custom_source || freeform_tools) {
                            field(&provider_options, &["openai", "responsesReplay"], &budget)
                                .await?
                        } else {
                            None
                        };
                        let replay = match replay {
                            Some(value) => Some(replay_fields(&value.source, kind, &budget).await?),
                            None => None,
                        };
                        items.push(item(
                            source::object_with_fields(replay, fields, budget.clone())
                                .await
                                .map_err(failure)?,
                        ));
                    }
                    AssistantRecipe::ToolResult(result) => {
                        if let Some(marker) = field(
                            &result.provider_options,
                            &["openai", "responsesHostedItems"],
                            &budget,
                        )
                        .await?
                            && marker.kind == recipe::json::JsonKind::Bool
                            && recipe::json::bool_value(&marker.source, budget.clone())
                                .await
                                .map_err(failure)?
                            && let ToolOutputRecipe::Json(value)
                            | ToolOutputRecipe::ErrorJson(value) = &result.output
                        {
                            let mut accepted =
                                recipe::json::ArrayCursor::open(value.clone(), budget.clone())
                                    .await
                                    .map_err(failure)?;
                            let references = store && plaintext.is_none();
                            let mut first = true;
                            while let Some(entry) = accepted.next().await.map_err(failure)? {
                                if references
                                    && let Some(id) =
                                        recipe::json::field(&entry.source, &["id"], budget.clone())
                                            .await
                                            .map_err(failure)?
                                            .filter(|id| id.kind == recipe::json::JsonKind::String)
                                {
                                    if first {
                                        first = false;
                                        continue; // The original call already emitted its reference.
                                    }
                                    items.push(item(vec![
                                        literal(b"{\"type\":\"item_reference\",\"id\":"),
                                        F::Raw(id.source),
                                        literal(b"}"),
                                    ]));
                                } else {
                                    items.push(item(vec![F::Raw(entry.source)]));
                                }
                                first = false;
                            }
                            continue;
                        }
                        if (plaintext.is_some() || !store)
                            && let Some(replay) = field(
                                &result.provider_options,
                                &["openai", "responsesReplay"],
                                &budget,
                            )
                            .await?
                        {
                            let replay =
                                replay_fields(&replay.source, "web_search_call", &budget).await?;
                            let value = match result.output {
                                ToolOutputRecipe::Json(value)
                                | ToolOutputRecipe::ErrorJson(value) => value,
                                _ => {
                                    return Err(ModelError::Adapter(
                                        "accepted Responses provider result is not JSON".into(),
                                    ));
                                }
                            };
                            let mut additions = Vec::new();
                            if let Some(action) = field(
                                &result.provider_options,
                                &["openai", "responsesReplay", "action"],
                                &budget,
                            )
                            .await?
                                && action.kind == recipe::json::JsonKind::Bool
                                && recipe::json::bool_value(&action.source, budget.clone())
                                    .await
                                    .map_err(failure)?
                            {
                                additions.push((
                                    "action",
                                    recipe::json::field(&value, &["action"], budget.clone())
                                        .await
                                        .map_err(failure)?
                                        .map(|value| vec![F::Raw(value.source)])
                                        .unwrap_or_else(|| vec![literal(b"null")]),
                                ));
                            }
                            items.push(item(
                                source::object_with_fields(Some(replay), additions, budget.clone())
                                    .await
                                    .map_err(failure)?,
                            ));
                        }
                    }
                }
            }
        }
        MessageRecipe::Tool {
            content: results,
            provider_options: message_options,
        } => {
            let message_breakpoint = cache_breakpoint(&message_options, namespace, &budget).await?;
            let total = results.len();
            let mut cursor = results.open(0);
            let mut sub_idx = sub_index_offset;
            let mut result_index = 0usize;
            while let Some(result) = cursor.next().await.map_err(failure)? {
                let is_last = inherit_message_breakpoint && result_index + 1 == total;
                result_index += 1;
                tokio::task::coop::consume_budget().await;
                let part_staged = staged.and_then(|s| s.for_content_array(message_index, sub_idx));
                sub_idx += 1;
                let custom = result.call_kind == ToolCallKind::Custom
                    && plaintext.is_none()
                    && freeform_tools;
                if result.kind == ToolResultKind::Notification {
                    let mut owned = 0;
                    let parts = super::chat_source::notification_content(
                        result,
                        language,
                        budget.clone(),
                        &mut owned,
                    )?;
                    let mut notification = item(
                        message(
                            "user",
                            content(
                                parts,
                                namespace,
                                None,
                                media_transport,
                                part_staged,
                                &budget,
                            )
                            .await?,
                            &budget,
                        )
                        .await?,
                    );
                    notification.owned_bytes = owned;
                    items.push(notification);
                    continue;
                }
                let bp = cache_breakpoint(&result.provider_options, namespace, &budget)
                    .await?
                    .or_else(|| is_last.then_some(message_breakpoint).flatten());
                let mut fields = vec![
                    (
                        "type",
                        text(generated(if custom {
                            "custom_tool_call_output"
                        } else {
                            "function_call_output"
                        })),
                    ),
                    ("call_id", text(result.tool_call_id)),
                    (
                        "output",
                        output(
                            result.output,
                            namespace,
                            media_transport,
                            part_staged,
                            &budget,
                        )
                        .await?,
                    ),
                ];
                if bp.is_some() {
                    fields.push(("prompt_cache_breakpoint", breakpoint_fragment()));
                }
                items.push(item(object(fields, &budget).await?));
            }
        }
    }
    Ok(items)
}

struct Single<T>(T);
struct SingleCursor<T>(Option<T>);
impl<T: Clone + Send + Sync + 'static> RecipeSource<T> for Single<T> {
    fn len(&self) -> usize {
        1
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<T>> {
        Box::new(SingleCursor((start == 0).then(|| self.0.clone())))
    }
}
impl<T: Send + 'static> RecipeCursor<T> for SingleCursor<T> {
    fn next(&mut self) -> NextRecipe<'_, T> {
        Box::pin(async move { Ok(self.0.take()) })
    }
}
enum MessageState {
    One(Option<MessageRecipe>),
    Assistant {
        parts: Box<dyn RecipeCursor<AssistantRecipe>>,
        remaining: usize,
        options: Option<JsonSource>,
    },
    Tool {
        parts: Box<dyn RecipeCursor<ToolResultRecipe>>,
        remaining: usize,
        options: Option<JsonSource>,
    },
}
pub(super) struct MessageCursor<'cfg> {
    state: MessageState,
    message_index: usize,
    tool_sub_index: usize,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    freeform_tools: bool,
    options: &'cfg serde_json::Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<Arc<StagedFiles>>,
    budget: Arc<dyn SourceBudget>,
    pending: std::collections::VecDeque<SourceItem>,
}
pub(super) fn open(
    message: MessageRecipe,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    freeform_tools: bool,
    options: &serde_json::Value,
    media_transport: MediaTransportCapabilities,
    budget: Arc<dyn SourceBudget>,
) -> MessageCursor<'_> {
    open_with_staged(
        message,
        0,
        language,
        plaintext,
        freeform_tools,
        options,
        media_transport,
        None,
        budget,
    )
}
#[allow(clippy::too_many_arguments)]
fn open_with_staged(
    message: MessageRecipe,
    message_index: usize,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    freeform_tools: bool,
    options: &serde_json::Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<Arc<StagedFiles>>,
    budget: Arc<dyn SourceBudget>,
) -> MessageCursor<'_> {
    let state = match message {
        MessageRecipe::Assistant {
            content,
            provider_options,
        } => MessageState::Assistant {
            remaining: content.len(),
            parts: content.open(0),
            options: provider_options,
        },
        MessageRecipe::Tool {
            content,
            provider_options,
        } => MessageState::Tool {
            remaining: content.len(),
            parts: content.open(0),
            options: provider_options,
        },
        message => MessageState::One(Some(message)),
    };
    MessageCursor {
        state,
        message_index,
        tool_sub_index: 0,
        language,
        plaintext,
        freeform_tools,
        options,
        media_transport,
        staged,
        budget,
        pending: std::collections::VecDeque::new(),
    }
}
impl MessageCursor<'_> {
    pub(super) async fn next(&mut self) -> Result<Option<SourceItem>, ModelError> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Ok(Some(item));
            }
            let (message, sub_offset, inherit_message_breakpoint) = match &mut self.state {
                MessageState::One(message) => (message.take(), 0, true),
                MessageState::Assistant {
                    parts,
                    remaining,
                    options,
                } => {
                    let next = parts.next().await.map_err(failure)?;
                    let is_last = next.is_some() && {
                        *remaining = remaining.saturating_sub(1);
                        *remaining == 0
                    };
                    let message = next.map(|part| MessageRecipe::Assistant {
                        content: Arc::new(Single(part)),
                        provider_options: if is_last {
                            options.take()
                        } else {
                            options.clone()
                        },
                    });
                    (message, 0, is_last)
                }
                MessageState::Tool {
                    parts,
                    remaining,
                    options,
                } => {
                    let sub = self.tool_sub_index;
                    let next = parts.next().await.map_err(failure)?;
                    let is_last = next.is_some() && {
                        *remaining = remaining.saturating_sub(1);
                        *remaining == 0
                    };
                    let message = next.map(|part| MessageRecipe::Tool {
                        content: Arc::new(Single(part)),
                        provider_options: if is_last {
                            options.take()
                        } else {
                            options.clone()
                        },
                    });
                    if message.is_some() {
                        self.tool_sub_index += 1;
                    }
                    (message, sub, is_last)
                }
            };
            let Some(message) = message else {
                return Ok(None);
            };
            self.pending.extend(
                encode_message(
                    message,
                    self.message_index,
                    sub_offset,
                    inherit_message_breakpoint,
                    self.language,
                    self.plaintext,
                    self.freeform_tools,
                    self.options,
                    self.media_transport,
                    self.staged.as_deref(),
                    self.budget.clone(),
                )
                .await?,
            );
        }
    }
}

/// Send-time streaming WireCursor over canonical recipes with staged OpenAI file_ids.
#[allow(clippy::too_many_arguments)]
pub(in crate::adapters) fn open_staged_cursor(
    recipes: Arc<dyn MessageSource>,
    skip: usize,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    freeform_tools: bool,
    options: serde_json::Value,
    media_transport: MediaTransportCapabilities,
    staged: Arc<StagedFiles>,
) -> Box<dyn maka_agent_facts::model::prompt_source::WireCursor> {
    struct StagedWireCursor {
        messages: Box<dyn RecipeCursor<MessageRecipe>>,
        next_message_index: usize,
        active_message_index: usize,
        language: Language,
        plaintext: Option<PlaintextResponses>,
        freeform_tools: bool,
        options: serde_json::Value,
        media_transport: MediaTransportCapabilities,
        staged: Arc<StagedFiles>,
        budget: Arc<dyn SourceBudget>,
        pending_items: std::collections::VecDeque<SourceItem>,
        active_seq: Option<source::FragmentSequence>,
        item_start: bool,
        buffered: Option<(Bytes, bool)>,
    }
    impl maka_agent_facts::model::prompt_source::WireCursor for StagedWireCursor {
        fn next(&mut self) -> maka_agent_facts::model::prompt_source::NextWire<'_> {
            Box::pin(async move {
                loop {
                    if let Some(seq) = &mut self.active_seq {
                        let mut buf = vec![0u8; 64 * 1024];
                        let (written, done) = seq
                            .copy(&mut buf, self.budget.clone())
                            .await
                            .map_err(failure)?;
                        buf.truncate(written);
                        if done {
                            self.active_seq = None;
                        }
                        if written == 0 {
                            if done && let Some((prev_bytes, prev_start)) = self.buffered.take() {
                                return Ok(Some(
                                    maka_agent_facts::model::prompt_source::WireChunk {
                                        bytes: prev_bytes,
                                        item_start: prev_start,
                                        item_end: true,
                                        message_index: self.active_message_index,
                                        metadata: None,
                                    },
                                ));
                            }
                            continue;
                        }
                        let chunk_bytes = Bytes::from(buf);
                        if done {
                            if let Some((prev_bytes, prev_start)) = self.buffered.take() {
                                self.buffered = Some((chunk_bytes, false));
                                return Ok(Some(
                                    maka_agent_facts::model::prompt_source::WireChunk {
                                        bytes: prev_bytes,
                                        item_start: prev_start,
                                        item_end: false,
                                        message_index: self.active_message_index,
                                        metadata: None,
                                    },
                                ));
                            }
                            let item_start = self.item_start;
                            self.item_start = false;
                            return Ok(Some(maka_agent_facts::model::prompt_source::WireChunk {
                                bytes: chunk_bytes,
                                item_start,
                                item_end: true,
                                message_index: self.active_message_index,
                                metadata: None,
                            }));
                        }
                        if let Some((prev_bytes, prev_start)) =
                            self.buffered.replace((chunk_bytes, false))
                        {
                            return Ok(Some(maka_agent_facts::model::prompt_source::WireChunk {
                                bytes: prev_bytes,
                                item_start: prev_start,
                                item_end: false,
                                message_index: self.active_message_index,
                                metadata: None,
                            }));
                        }
                        let item_start = self.item_start;
                        self.item_start = false;
                        if let Some((_, start)) = self.buffered.as_mut() {
                            *start = item_start;
                        }
                        continue;
                    }
                    if let Some((prev_bytes, prev_start)) = self.buffered.take() {
                        return Ok(Some(maka_agent_facts::model::prompt_source::WireChunk {
                            bytes: prev_bytes,
                            item_start: prev_start,
                            item_end: true,
                            message_index: self.active_message_index,
                            metadata: None,
                        }));
                    }
                    if let Some(item) = self.pending_items.pop_front() {
                        self.active_seq = Some(source::FragmentSequence::new(item.fragments));
                        self.item_start = true;
                        continue;
                    }
                    let Some(recipe) = self.messages.next().await.map_err(failure)? else {
                        return Ok(None);
                    };
                    let idx = self.next_message_index;
                    self.next_message_index += 1;
                    self.active_message_index = idx;
                    let mut cursor = open_with_staged(
                        recipe,
                        idx,
                        self.language,
                        self.plaintext,
                        self.freeform_tools,
                        &self.options,
                        self.media_transport,
                        Some(self.staged.clone()),
                        self.budget.clone(),
                    );
                    while let Some(item) = cursor.next().await? {
                        self.pending_items.push_back(item);
                    }
                }
            })
        }
    }
    Box::new(StagedWireCursor {
        messages: recipes.open(skip),
        next_message_index: skip,
        active_message_index: skip,
        language,
        plaintext,
        freeform_tools,
        options,
        media_transport,
        staged,
        budget: Arc::new(files::FixedBudget),
        pending_items: std::collections::VecDeque::new(),
        active_seq: None,
        item_start: false,
        buffered: None,
    })
}
async fn last_breakpoint_part_index(
    parts: &JsonSource,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Option<usize>, ModelError> {
    let mut cursor = recipe::json::ArrayCursor::open(parts.clone(), budget.clone())
        .await
        .map_err(failure)?;
    let mut index = 0usize;
    let mut found = None;
    while let Some(part) = cursor.next().await.map_err(failure)? {
        let values = recipe::json::fields(&part.source, &["key", "fields"], budget.clone())
            .await
            .map_err(failure)?;
        let mut values = values.into_iter();
        let key = values.next().flatten();
        let fields = values.next().flatten();
        if let Some(key) = key
            && key.kind == recipe::json::JsonKind::String
            && recipe::json::text_eq(&key.text().map_err(failure)?, "text", budget.clone())
                .await
                .map_err(failure)?
            && let Some(fields) = fields
            && fields.kind == recipe::json::JsonKind::Object
            && let Some(part_type) = recipe::json::field(&fields.source, &["type"], budget.clone())
                .await
                .map_err(failure)?
            && part_type.kind == recipe::json::JsonKind::String
            && recipe::json::text_eq(
                &part_type.text().map_err(failure)?,
                "output_text",
                budget.clone(),
            )
            .await
            .map_err(failure)?
        {
            found = Some(index);
        }
        index += 1;
    }
    Ok(found)
}
async fn replay_text(
    template: JsonSource,
    value: TextSource,
    kind: &'static str,
    provider_options: &Option<JsonSource>,
    cache_breakpoint: Option<PromptCacheBreakpoint>,
    budget: &Arc<dyn SourceBudget>,
) -> Result<Vec<F>, ModelError> {
    use recipe::json;
    let values = json::fields(
        &template,
        &["version", "fields", "textField", "parts", "encrypted"],
        budget.clone(),
    )
    .await
    .map_err(failure)?;
    let mut values = values.into_iter();
    let version = values.next().flatten();
    let fields = values.next().flatten();
    let text_field = values.next().flatten();
    let parts = values.next().flatten();
    let encrypted = values.next().flatten();
    let mut additions = Vec::new();
    if let Some(encrypted) = encrypted
        && encrypted.kind == recipe::json::JsonKind::Bool
        && json::bool_value(&encrypted.source, budget.clone())
            .await
            .map_err(failure)?
    {
        let value = field(
            provider_options,
            &["openai", "reasoningEncryptedContent"],
            budget,
        )
        .await?;
        additions.push((
            "encrypted_content",
            value
                .map(|value| vec![F::Raw(value.source)])
                .unwrap_or_else(|| vec![literal(b"null")]),
        ));
    }
    if version.is_none()
        || json::u64_value(&version.expect("checked").source, budget.clone())
            .await
            .map_err(failure)?
            != 1
    {
        return Err(ModelError::Adapter(
            "invalid accepted Responses item metadata".into(),
        ));
    }
    let fields =
        fields.ok_or_else(|| ModelError::Adapter("accepted Responses fields missing".into()))?;
    let encoded_kind = json::field(&fields.source, &["type"], budget.clone())
        .await
        .map_err(failure)?
        .ok_or_else(|| ModelError::Adapter("accepted Responses type missing".into()))?;
    if !json::text_eq(&encoded_kind.text().map_err(failure)?, kind, budget.clone())
        .await
        .map_err(failure)?
    {
        return Err(ModelError::Adapter(
            "accepted Responses item kind changed".into(),
        ));
    }
    let Some(text_field) = text_field else {
        if !source::is_empty_text(&value, budget.clone())
            .await
            .map_err(failure)?
        {
            return Err(ModelError::Adapter(
                "accepted Responses item omitted its canonical text".into(),
            ));
        }
        return source::object_with_fields(Some(fields.source), additions, budget.clone())
            .await
            .map_err(failure);
    };
    let expected = if kind == "message" {
        "content"
    } else {
        "summary"
    };
    if !json::text_eq(
        &text_field.text().map_err(failure)?,
        expected,
        budget.clone(),
    )
    .await
    .map_err(failure)?
    {
        return Err(ModelError::Adapter(
            "invalid accepted Responses text field".into(),
        ));
    }
    let parts =
        parts.ok_or_else(|| ModelError::Adapter("accepted Responses parts missing".into()))?;
    let breakpoint_part = if kind == "message" && cache_breakpoint.is_some() {
        last_breakpoint_part_index(&parts.source, budget).await?
    } else {
        None
    };
    let content = vec![
        replay::content(value, parts.source, kind == "message", breakpoint_part)
            .map_err(failure)?,
    ];
    additions.insert(0, (expected, content));
    source::object_with_fields(Some(fields.source), additions, budget.clone())
        .await
        .map_err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::model::{
        prompt::{AssistantPart, Message},
        prompt_source::source::{RecipeSource, generated::GeneratedMessages},
    };
    use serde_json::json;

    #[tokio::test]
    async fn message_cursor_preserves_provider_options_on_non_last_parts() {
        let invalid_assistant = Message::Assistant {
            content: vec![
                AssistantPart::Text {
                    text: "first".into(),
                    provider_options: None,
                },
                AssistantPart::Text {
                    text: "second".into(),
                    provider_options: None,
                },
            ],
            provider_options: Some(json!({
                "openai": { "promptCacheBreakpoint": { "mode": "invalid" } }
            })),
        };
        let recipes = GeneratedMessages::new(&[invalid_assistant]);
        let mut cursor = recipes.open(0);
        let recipe = cursor.next().await.unwrap().expect("assistant recipe");
        let options = json!({ "openai": { "store": false } });
        let mut msg_cursor = open(
            recipe,
            Language::EN,
            None,
            true,
            &options,
            Default::default(),
            Arc::new(files::FixedBudget),
        );
        assert!(
            msg_cursor.next().await.is_err(),
            "first part must see message-level provider_options rather than None"
        );
    }
}
