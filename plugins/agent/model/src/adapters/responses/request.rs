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

use super::{
    Error, Result,
    files::{self, StagedFiles},
};
use maka_agent_facts::{
    configuration::MediaTransportCapabilities,
    language::Language,
    model::{
        PlaintextReasoningReplay, PlaintextResponses, ToolInput,
        prompt::{AssistantPart, ContentPart, FileData, Message, ToolOutput},
        request::ToolChoiceMode,
    },
    tools::ToolDefinition,
};
use maka_provider_protocol::responses::{
    self as wire, ItemMetadata, ReasoningMode, Replay,
    request::{Content, Input, Reasoning, SearchKind, Tool},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Canonical projection for Responses. Network state belongs to the session.
pub struct Request<'a> {
    pub language: Language,
    pub model: &'a str,
    pub prompt: &'a [Message],
    pub tools: &'a [Arc<ToolDefinition>],
    pub tool_choice: ToolChoiceMode,
    pub options: &'a Value,
    pub max_output_tokens: Option<u64>,
    pub plaintext: Option<PlaintextResponses>,
}

pub(super) fn reasoning_mode(plaintext: Option<PlaintextResponses>) -> ReasoningMode {
    match plaintext.map(|contract| contract.reasoning_replay) {
        None => ReasoningMode::Encrypted,
        Some(PlaintextReasoningReplay::PlaintextContent) => ReasoningMode::PlaintextContent,
        Some(PlaintextReasoningReplay::PlaintextSummary) => ReasoningMode::PlaintextSummary,
    }
}
fn namespace(plaintext: Option<PlaintextResponses>) -> &'static str {
    if plaintext.is_some() {
        "openResponses"
    } else {
        "openai"
    }
}
pub fn wire_name(name: &str) -> &str {
    if name == "tool_search" {
        "maka_tool_search"
    } else {
        name
    }
}
pub fn local_name(name: &str) -> &str {
    if name == "maka_tool_search" {
        "tool_search"
    } else {
        name
    }
}
fn field(options: &Option<Value>, namespace: &str, key: &str) -> Option<String> {
    options.as_ref()?[namespace][key]
        .as_str()
        .map(str::to_owned)
}
fn replay(options: &Option<Value>) -> Result<Option<Replay>> {
    options
        .as_ref()
        .and_then(|options| options["openai"].get("responsesReplay"))
        .map(|value| Replay::from_value(value.clone()).map_err(Error::from))
        .transpose()
}
fn item_metadata(options: &Option<Value>, namespace: &str) -> Result<Option<ItemMetadata>> {
    let id = field(options, namespace, "itemId");
    let replay = replay(options)?;
    let encrypted_content = field(options, namespace, "reasoningEncryptedContent");
    Ok(
        (id.is_some() || replay.is_some() || encrypted_content.is_some()).then(|| ItemMetadata {
            id: id.unwrap_or_default(),
            replay,
            encrypted_content,
        }),
    )
}
fn content_parts(
    parts: &[ContentPart],
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
    message_index: usize,
    sub_index: usize,
) -> Result<Vec<Content>> {
    let mut out = Vec::with_capacity(parts.len());
    let mut media_ord = 0usize;
    for part in parts {
        let staged_id = if matches!(part, ContentPart::File { .. }) {
            let ord = media_ord;
            media_ord += 1;
            staged.and_then(|s| s.lookup(message_index, sub_index, ord))
        } else {
            None
        };
        out.push(content(part, media_transport, staged_id)?);
    }
    Ok(out)
}
fn content(
    part: &ContentPart,
    media_transport: MediaTransportCapabilities,
    staged_file_id: Option<&str>,
) -> Result<Content> {
    Ok(match part {
        ContentPart::Text { text, .. } => Content::Text(text.clone()),
        ContentPart::File {
            data,
            media_type,
            provider_options,
        } => {
            if media_type.starts_with("audio/")
                && let Some(file_id) = staged_file_id
            {
                return Ok(Content::AudioFile {
                    file_id: file_id.to_owned(),
                });
            }
            if media_type.starts_with("video/") {
                if let Some(file_id) = staged_file_id {
                    return Ok(Content::VideoReference {
                        file_id: file_id.to_owned(),
                    });
                }
                if media_transport.inline_video_file {
                    let FileData::Data(data) = data else {
                        return Err(Error::Invalid(
                            "streaming media source requires prepared wire encoding".into(),
                        ));
                    };
                    return Ok(Content::File {
                        data: format!("data:{media_type};base64,{data}"),
                        filename: files::filename_for_mime(media_type).into(),
                    });
                }
                return Err(Error::Invalid(
                    "Responses route does not support video input".into(),
                ));
            }
            let FileData::Data(data) = data else {
                return Err(Error::Invalid(
                    "streaming media source requires prepared wire encoding".into(),
                ));
            };
            let url = format!("data:{media_type};base64,{data}");
            if media_type.starts_with("image/") {
                Content::Image {
                    url,
                    detail: provider_options
                        .as_ref()
                        .and_then(|options| options["openai"]["imageDetail"].as_str())
                        .unwrap_or("auto")
                        .into(),
                }
            } else if media_type.starts_with("audio/") {
                Content::Audio { url }
            } else if media_type == "application/pdf" {
                Content::File {
                    data: url,
                    filename: "document.pdf".into(),
                }
            } else {
                return Err(Error::Invalid(format!(
                    "Responses does not support file media type {media_type}"
                )));
            }
        }
    })
}
fn output(
    value: &ToolOutput,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
    message_index: usize,
    sub_index: usize,
) -> Result<wire::request::ToolOutput> {
    Ok(match value {
        ToolOutput::Text(text) | ToolOutput::ErrorText(text) => {
            wire::request::ToolOutput::Text(text.clone())
        }
        ToolOutput::Json(value) | ToolOutput::ErrorJson(value) => {
            wire::request::ToolOutput::Text(value.to_string())
        }
        ToolOutput::Content(parts) => wire::request::ToolOutput::Content(content_parts(
            parts,
            media_transport,
            staged,
            message_index,
            sub_index,
        )?),
    })
}
#[allow(clippy::too_many_arguments)]
fn project(
    message: &Message,
    message_index: usize,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    options: &Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
) -> Result<Vec<Input>> {
    project_at(
        message,
        message_index,
        0,
        language,
        plaintext,
        options,
        media_transport,
        staged,
    )
}

#[allow(clippy::too_many_arguments)]
fn project_at(
    message: &Message,
    message_index: usize,
    user_sub_index: usize,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    options: &Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
) -> Result<Vec<Input>> {
    let mut input = Vec::new();
    let namespace = namespace(plaintext);
    match message {
        Message::System { content, .. } => input.push(Input::System(content.clone())),
        Message::User { content: parts, .. } => input.push(Input::User(content_parts(
            parts,
            media_transport,
            staged,
            message_index,
            user_sub_index,
        )?)),
        Message::Assistant { content, .. } => {
            for part in content {
                match part {
                    AssistantPart::Text {
                        text,
                        provider_options,
                    } => input.push(Input::AssistantText {
                        text: text.clone(),
                        replay: if plaintext.is_none() {
                            replay(provider_options)?
                        } else {
                            None
                        },
                    }),
                    AssistantPart::CodexCompaction { item } => {
                        input.push(Input::CodexCompaction(item.clone()))
                    }

                    AssistantPart::Reasoning {
                        text,
                        provider_options,
                    } => input.push(Input::Reasoning(Reasoning {
                        text: text.clone(),
                        item_id: field(provider_options, namespace, "itemId"),
                        encrypted_content: field(
                            provider_options,
                            namespace,
                            "reasoningEncryptedContent",
                        ),
                        summary: provider_options
                            .as_ref()
                            .and_then(|options| options[namespace]["reasoningSummary"].as_array())
                            .cloned(),
                        replay: if plaintext.is_none() {
                            replay(provider_options)?
                        } else {
                            None
                        },
                    })),
                    AssistantPart::ToolCall {
                        tool_call_id,
                        tool_name,
                        input: arguments,
                        provider_executed,
                        provider_options,
                    } => {
                        let custom = matches!(arguments, ToolInput::Json(Value::String(_)))
                            && (field(provider_options, "openai", "toolKind").as_deref()
                                == Some("custom")
                                || field(provider_options, "openResponses", "toolKind").as_deref()
                                    == Some("custom"));
                        let arguments = match arguments {
                            ToolInput::Json(Value::String(source))
                                if custom && plaintext.is_none() =>
                            {
                                wire::ToolInput::Custom(source.clone())
                            }
                            ToolInput::Json(Value::String(source))
                                if custom && tool_name == "exec" =>
                            {
                                wire::ToolInput::Function(json!({"code":source}).to_string())
                            }
                            ToolInput::Json(value) => wire::ToolInput::Function(value.to_string()),
                            ToolInput::InvalidJson { raw } => {
                                wire::ToolInput::Function(raw.clone())
                            }
                        };
                        input.push(Input::ToolCall {
                            id: tool_call_id.clone(),
                            name: wire_name(tool_name).into(),
                            input: arguments,
                            provider_executed: *provider_executed == Some(true),
                            metadata: if *provider_executed == Some(true) {
                                field(provider_options, namespace, "itemId").map(|id| {
                                    ItemMetadata {
                                        id,
                                        replay: None,
                                        encrypted_content: None,
                                    }
                                })
                            } else if plaintext.is_none() {
                                item_metadata(provider_options, namespace)?
                            } else {
                                None
                            },
                        });
                    }
                    AssistantPart::ToolResult {
                        provider_options,
                        output,
                        ..
                    } => {
                        if provider_options
                            .as_ref()
                            .is_some_and(|o| o["openai"]["responsesHostedItems"] == true)
                            && let ToolOutput::Json(Value::Array(items))
                            | ToolOutput::ErrorJson(Value::Array(items)) = output
                        {
                            input.push(Input::HostedItems(items.clone()));
                            continue;
                        }
                        if plaintext.is_some() || options[namespace]["store"] == false {
                            let replay = replay(provider_options)?;
                            let action = match output {
                                ToolOutput::Json(value) | ToolOutput::ErrorJson(value) => {
                                    value["action"].clone()
                                }
                                _ if replay.is_none() => Value::Null,
                                _ => {
                                    return Err(Error::Invalid(
                                        "accepted Responses provider result is not JSON".into(),
                                    ));
                                }
                            };
                            input.push(Input::ProviderResult { replay, action });
                        }
                    }
                }
            }
        }
        Message::Tool { content, .. } => {
            for (sub_index, result) in content.iter().enumerate() {
                let custom = result.is_custom();
                if result.is_notification() {
                    for message in crate::prompt::notification_fallback(
                        vec![Message::Tool {
                            content: vec![result.clone()],
                            provider_options: None,
                        }],
                        language,
                    ) {
                        input.extend(project_at(
                            &message,
                            message_index,
                            sub_index,
                            language,
                            plaintext,
                            options,
                            media_transport,
                            staged,
                        )?);
                    }
                    continue;
                }
                input.push(Input::ToolOutput {
                    id: result.tool_call_id.clone(),
                    custom,
                    output: output(
                        &result.output,
                        media_transport,
                        staged,
                        message_index,
                        sub_index,
                    )?,
                });
            }
        }
    }
    Ok(input)
}
pub(super) fn search_kind(id: &str) -> Option<SearchKind> {
    match id {
        "openai.web_search" | "deepseek.web_search" => Some(SearchKind::Search),
        "openai.web_search_preview" => Some(SearchKind::Preview),
        "deepseek.deepseek_web_search" => Some(SearchKind::Deepseek),
        _ => None,
    }
}

fn tool(tool: &ToolDefinition, plaintext: bool) -> Result<Tool> {
    if let Some(provider) = &tool.provider {
        let kind = search_kind(&provider.id).ok_or_else(|| {
            Error::Invalid(format!(
                "Unsupported provider-executed tool: {}",
                provider.id
            ))
        })?;
        Ok(Tool::WebSearch {
            kind,
            args: provider.args.clone(),
        })
    } else if !plaintext && let Some(format) = &tool.freeform {
        let format =
            serde_json::to_value(format).map_err(|error| Error::Invalid(error.to_string()))?;
        Ok(Tool::Custom {
            name: wire_name(&tool.name).into(),
            description: tool.description.clone(),
            format,
        })
    } else {
        Ok(Tool::Function {
            name: wire_name(&tool.name).into(),
            description: tool.description.clone(),
            parameters: tool.input_schema.clone(),
        })
    }
}
impl Request<'_> {
    pub fn encode(&self) -> Result<Value> {
        let input = self
            .prompt
            .iter()
            .enumerate()
            .map(|(index, message)| {
                project(
                    message,
                    index,
                    self.language,
                    self.plaintext,
                    self.options,
                    MediaTransportCapabilities::default(),
                    None,
                )
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let tools = self
            .tools
            .iter()
            .map(|definition| tool(definition, self.plaintext.is_some()))
            .collect::<Result<Vec<_>>>()?;
        let mut body = wire::request::Request {
            model: self.model,
            input: &input,
            tools: &tools,
            tool_choice: match self.tool_choice {
                ToolChoiceMode::Auto => wire::request::ToolChoice::Auto,
                ToolChoiceMode::None => wire::request::ToolChoice::None,
            },
            options: self.options,
            max_output_tokens: self.max_output_tokens,
            reasoning: reasoning_mode(self.plaintext),
        }
        .encode()
        .map_err(Error::from)?;
        if self
            .plaintext
            .is_some_and(|contract| contract.compatibility.is_some())
        {
            body["store"] = Value::Bool(false);
        }
        Ok(body)
    }
}

/// Encode exactly one captured semantic message without retaining the envelope.
#[allow(clippy::too_many_arguments)]
pub fn encode_message(
    message: &Message,
    message_index: usize,
    language: Language,
    plaintext: Option<PlaintextResponses>,
    options: &Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
) -> Result<Vec<Value>> {
    wire::request::encode_input(
        &project(
            message,
            message_index,
            language,
            plaintext,
            options,
            media_transport,
            staged,
        )?,
        reasoning_mode(plaintext),
        options,
    )
    .map_err(Error::from)
}

/// Fingerprint frozen language, reasoning, media transport and effective reference policy.
pub fn wire_codec(
    language: Language,
    plaintext: Option<PlaintextResponses>,
    options: &Value,
    media_transport: MediaTransportCapabilities,
) -> String {
    let mut payload = json!({
        "responses": 1,
        "language": language,
        "plaintext": plaintext,
        "store": options[namespace(plaintext)]["store"] != false,
    });
    if media_transport != MediaTransportCapabilities::default() {
        payload["mediaTransport"] = json!(media_transport);
    }
    payload.to_string()
}
