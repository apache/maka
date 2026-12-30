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
    request::{Content, Input, PromptCacheBreakpoint, Reasoning, SearchKind, Tool},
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
    pub freeform_tools: bool,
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
fn option_field<'a>(space: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    space
        .get(camel)
        .filter(|value| !value.is_null())
        .or_else(|| space.get(snake).filter(|value| !value.is_null()))
}
fn system_reasoning_effort(options: &Option<Value>, namespace: &str) -> Result<Option<String>> {
    let Some(space) = options.as_ref().and_then(|value| value.get(namespace)) else {
        return Ok(None);
    };
    let Some(value) = option_field(space, "reasoningEffort", "reasoning_effort") else {
        return Ok(None);
    };
    match value.as_str() {
        Some(effort) if !effort.is_empty() => Ok(Some(effort.to_owned())),
        _ => Err(Error::Invalid(
            "Responses reasoningEffort must be a non-empty string".into(),
        )),
    }
}
fn cache_breakpoint(
    options: &Option<Value>,
    namespace: &str,
) -> Result<Option<PromptCacheBreakpoint>> {
    let Some(space) = options.as_ref().and_then(|value| value.get(namespace)) else {
        return Ok(None);
    };
    let Some(value) = option_field(space, "promptCacheBreakpoint", "prompt_cache_breakpoint")
    else {
        return Ok(None);
    };
    PromptCacheBreakpoint::from_value(value)
        .map(Some)
        .map_err(Error::from)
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
#[allow(clippy::too_many_arguments)]
fn content_parts(
    parts: &[ContentPart],
    namespace: &str,
    trailing_cache_breakpoint: Option<PromptCacheBreakpoint>,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
    message_index: usize,
    sub_index: usize,
) -> Result<Vec<Content>> {
    let mut out = Vec::with_capacity(parts.len());
    let mut media_ord = 0usize;
    let total = parts.len();
    for (index, part) in parts.iter().enumerate() {
        let staged_id = if matches!(part, ContentPart::File { .. }) {
            let ord = media_ord;
            media_ord += 1;
            staged.and_then(|s| s.lookup(message_index, sub_index, ord))
        } else {
            None
        };
        let fallback_breakpoint = (index + 1 == total)
            .then_some(trailing_cache_breakpoint)
            .flatten();
        out.push(content(
            part,
            namespace,
            fallback_breakpoint,
            media_transport,
            staged_id,
        )?);
    }
    Ok(out)
}
fn content(
    part: &ContentPart,
    namespace: &str,
    fallback_breakpoint: Option<PromptCacheBreakpoint>,
    media_transport: MediaTransportCapabilities,
    staged_file_id: Option<&str>,
) -> Result<Content> {
    Ok(match part {
        ContentPart::Text {
            text,
            provider_options,
        } => Content::Text {
            text: text.clone(),
            cache_breakpoint: cache_breakpoint(provider_options, namespace)?
                .or(fallback_breakpoint),
        },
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
    namespace: &str,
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
            namespace,
            None,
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
    freeform_tools: bool,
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
        freeform_tools,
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
    freeform_tools: bool,
    options: &Value,
    media_transport: MediaTransportCapabilities,
    staged: Option<&StagedFiles>,
) -> Result<Vec<Input>> {
    let mut input = Vec::new();
    let namespace = namespace(plaintext);
    match message {
        Message::System {
            content,
            provider_options,
        } => {
            if let Some(reasoning_effort) = system_reasoning_effort(provider_options, namespace)? {
                if !content.is_empty() {
                    input.push(Input::System(content.clone()));
                }
                input.push(Input::ConfigurationUpdate { reasoning_effort });
            } else {
                input.push(Input::System(content.clone()));
            }
        }
        Message::User {
            content: parts,
            provider_options,
        } => input.push(Input::User(content_parts(
            parts,
            namespace,
            cache_breakpoint(provider_options, namespace)?,
            media_transport,
            staged,
            message_index,
            user_sub_index,
        )?)),
        Message::Assistant {
            content,
            provider_options: message_options,
        } => {
            let message_breakpoint = cache_breakpoint(message_options, namespace)?;
            for (index, part) in content.iter().enumerate() {
                let is_last = index + 1 == content.len();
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
                        cache_breakpoint: cache_breakpoint(provider_options, namespace)?
                            .or_else(|| is_last.then_some(message_breakpoint).flatten()),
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
                        let is_custom = matches!(arguments, ToolInput::Json(Value::String(_)))
                            && (field(provider_options, "openai", "toolKind").as_deref()
                                == Some("custom")
                                || field(provider_options, "openResponses", "toolKind").as_deref()
                                    == Some("custom"));
                        let custom = is_custom && freeform_tools && plaintext.is_none();
                        let arguments = match arguments {
                            ToolInput::Json(Value::String(source)) if custom => {
                                wire::ToolInput::Custom(source.clone())
                            }
                            ToolInput::Json(Value::String(source))
                                if is_custom && tool_name == "exec" =>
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
                            } else if plaintext.is_none() && (!is_custom || freeform_tools) {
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
        Message::Tool {
            content,
            provider_options: message_options,
        } => {
            let message_breakpoint = cache_breakpoint(message_options, namespace)?;
            let total = content.len();
            for (sub_index, result) in content.iter().enumerate() {
                let custom = result.is_custom() && freeform_tools && plaintext.is_none();
                let is_last = sub_index + 1 == total;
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
                            freeform_tools,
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
                        namespace,
                        media_transport,
                        staged,
                        message_index,
                        sub_index,
                    )?,
                    cache_breakpoint: cache_breakpoint(&result.provider_options, namespace)?
                        .or_else(|| is_last.then_some(message_breakpoint).flatten()),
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

fn tool(tool: &ToolDefinition, plaintext: bool, freeform_tools: bool) -> Result<Tool> {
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
    } else if !plaintext
        && freeform_tools
        && let Some(format) = &tool.freeform
    {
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
                    self.freeform_tools,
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
            .map(|definition| tool(definition, self.plaintext.is_some(), self.freeform_tools))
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
    freeform_tools: bool,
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
            freeform_tools,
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
    freeform_tools: bool,
    options: &Value,
    media_transport: MediaTransportCapabilities,
) -> String {
    let mut payload = json!({
        "responses": 1,
        "language": language,
        "plaintext": plaintext,
        "freeformTools": freeform_tools,
        "store": options[namespace(plaintext)]["store"] != false,
    });
    if media_transport != MediaTransportCapabilities::default() {
        payload["mediaTransport"] = json!(media_transport);
    }
    payload.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ModelPreparationResources, PreparationPolicy, ProviderAuth, ProviderConfig, ProviderKind,
        WireEncoding,
    };
    use maka_agent_facts::model::prompt_source::source::generated::GeneratedMessages;

    #[tokio::test]
    async fn function_only_routes_fall_back_for_code_mode_and_its_history() {
        let definition = Arc::new(ToolDefinition {
            provider: None,
            name: "exec".into(),
            description: "Execute code".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "code": { "type": "string" } },
                "required": ["code"]
            }),
            freeform: Some(maka_agent_facts::tools::FreeformGrammar::Lark {
                definition: "start: /[\\s\\S]*/".into(),
            }),
            output_schema: None,
        });
        let mut result = Message::tool("call-1", "exec", ToolOutput::Text("done".into()));
        if let Message::Tool { content, .. } = &mut result {
            content[0].provider_options = Some(json!({ "openai": { "toolKind": "custom" } }));
        }
        let messages = [
            Message::Assistant {
                content: vec![AssistantPart::ToolCall {
                    tool_call_id: "call-1".into(),
                    tool_name: "exec".into(),
                    input: ToolInput::Json(Value::String("text('ok')".into())),
                    provider_executed: None,
                    provider_options: Some(json!({ "openai": { "toolKind": "custom" } })),
                }],
                provider_options: None,
            },
            result,
        ];
        let options = json!({});
        let body = Request {
            language: Language::EN,
            model: "grok-4.5",
            prompt: &messages,
            tools: std::slice::from_ref(&definition),
            tool_choice: ToolChoiceMode::Auto,
            options: &options,
            max_output_tokens: None,
            plaintext: None,
            freeform_tools: false,
        }
        .encode()
        .unwrap();

        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["input"][0]["type"], "function_call");
        assert_eq!(body["input"][0]["arguments"], "{\"code\":\"text('ok')\"}");
        assert_eq!(body["input"][1]["type"], "function_call_output");

        let streamed = encode_streamed(
            ProviderKind::OpenaiResponses {
                freeform_tools: false,
            },
            &options,
            &messages,
        )
        .await
        .unwrap();
        assert_eq!(body["input"], Value::Array(streamed));
    }

    #[tokio::test]
    async fn static_and_streaming_responses_encoders_match_for_config_update_and_breakpoints() {
        let options = json!({ "openai": { "store": false, "reasoningEffort": "high" } });
        let mut tool_msg = Message::tool("call_1", "Shell", ToolOutput::Text("clean".into()));
        if let Message::Tool {
            provider_options, ..
        } = &mut tool_msg
        {
            *provider_options = Some(json!({
                "openai": { "promptCacheBreakpoint": { "mode": "explicit" } }
            }));
        }
        let messages = vec![
            Message::System {
                content: "Base instructions".into(),
                provider_options: None,
            },
            Message::User {
                content: vec![
                    ContentPart::Text {
                        text: "part-1".into(),
                        provider_options: None,
                    },
                    ContentPart::Text {
                        text: "part-2".into(),
                        provider_options: None,
                    },
                ],
                provider_options: Some(json!({
                    "openai": { "promptCacheBreakpoint": { "mode": "explicit" } }
                })),
            },
            Message::Assistant {
                content: vec![AssistantPart::Text {
                    text: "Checking status.".into(),
                    provider_options: Some(json!({
                        "openai": { "promptCacheBreakpoint": { "mode": "explicit" } }
                    })),
                }],
                provider_options: None,
            },
            tool_msg,
            Message::System {
                content: String::new(),
                provider_options: Some(json!({ "openai": { "reasoningEffort": "low" } })),
            },
        ];

        let static_body = Request {
            language: Language::EN,
            model: "gpt-6.1-sol",
            prompt: &messages,
            tools: &[],
            tool_choice: ToolChoiceMode::Auto,
            options: &options,
            max_output_tokens: None,
            plaintext: None,
            freeform_tools: true,
        }
        .encode()
        .expect("static responses encode");

        let provider = ProviderConfig {
            remote: None,
            image_input: None,
            adapter: None,
            connection_id: None,
            capabilities: Default::default(),
            kind: ProviderKind::OpenaiResponses {
                freeform_tools: true,
            },
            model: "gpt-6.1-sol".into(),
            base_url: "http://127.0.0.1:1".into(),
            auth: ProviderAuth::ApiKey("test".into()),
            headers: Default::default(),
            network: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: Default::default(),
            media_transport: Default::default(),
        };
        let encoding = WireEncoding::new(Language::EN, &provider, &options, &[]).unwrap();
        let res = ModelPreparationResources::new(PreparationPolicy::default()).unwrap();
        let recipes = Arc::new(GeneratedMessages::new(&messages));
        let wire = encoding.prepare_source(recipes, res).await.unwrap();
        let mut cursor = wire.source.open(0);
        let mut streamed = Vec::new();
        let mut buf: Option<Vec<u8>> = None;
        while let Some(chunk) = cursor.next().await.unwrap() {
            if chunk.item_start {
                buf = Some(Vec::new());
            }
            if let Some(current) = buf.as_mut() {
                current.extend_from_slice(&chunk.bytes);
            }
            if chunk.item_end
                && let Some(bytes) = buf.take()
                && !bytes.is_empty()
            {
                streamed.push(serde_json::from_slice::<Value>(&bytes).unwrap());
            }
        }

        assert_eq!(static_body["reasoning"]["effort"], "high");
        assert_eq!(static_body["input"], Value::Array(streamed));
    }

    async fn encode_streamed(
        kind: ProviderKind,
        options: &Value,
        messages: &[Message],
    ) -> Result<Vec<Value>> {
        let provider = ProviderConfig {
            remote: None,
            image_input: None,
            adapter: None,
            connection_id: None,
            capabilities: Default::default(),
            kind,
            model: "gpt-6.1-sol".into(),
            base_url: "http://127.0.0.1:1".into(),
            auth: ProviderAuth::ApiKey("test".into()),
            headers: Default::default(),
            network: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: Default::default(),
            media_transport: Default::default(),
        };
        let encoding = WireEncoding::new(Language::EN, &provider, options, &[])
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let res = ModelPreparationResources::new(PreparationPolicy::default())
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let recipes = Arc::new(GeneratedMessages::new(messages));
        let wire = encoding
            .prepare_source(recipes, res)
            .await
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let mut cursor = wire.source.open(0);
        let mut streamed = Vec::new();
        let mut buf: Option<Vec<u8>> = None;
        while let Some(chunk) = cursor
            .next()
            .await
            .map_err(|error| Error::Invalid(error.to_string()))?
        {
            if chunk.item_start {
                buf = Some(Vec::new());
            }
            if let Some(current) = buf.as_mut() {
                current.extend_from_slice(&chunk.bytes);
            }
            if chunk.item_end
                && let Some(bytes) = buf.take()
                && !bytes.is_empty()
            {
                streamed.push(serde_json::from_slice::<Value>(&bytes).unwrap());
            }
        }
        Ok(streamed)
    }

    #[tokio::test]
    async fn static_and_streaming_match_for_null_aliases_null_namespace_replay_and_multipart() {
        let options = json!({ "openai": { "store": false, "reasoningEffort": "high" } });
        let replay_with_encrypted = serde_json::to_value(
            wire::replay::capture(&json!({
                "type": "message",
                "id": "msg_replay_1",
                "role": "assistant",
                "status": "completed",
                "content": [
                    { "type": "output_text", "annotations": [], "text": "Part A" },
                    { "type": "encrypted_content", "encrypted_content": "enc_blob_1" }
                ]
            }))
            .expect("capture replay with encrypted content"),
        )
        .unwrap();
        let replay_encrypted_only = serde_json::to_value(
            wire::replay::capture(&json!({
                "type": "message",
                "id": "msg_replay_2",
                "role": "assistant",
                "status": "completed",
                "content": [
                    { "type": "encrypted_content", "encrypted_content": "enc_only" }
                ]
            }))
            .expect("capture encrypted-only replay"),
        )
        .unwrap();

        let messages = vec![
            Message::System {
                content: "Null namespace ignored".into(),
                provider_options: Some(json!({ "openai": null })),
            },
            Message::User {
                content: vec![ContentPart::Text {
                    text: "Snake fallback".into(),
                    provider_options: Some(json!({
                        "openai": {
                            "promptCacheBreakpoint": null,
                            "prompt_cache_breakpoint": { "mode": "explicit" }
                        }
                    })),
                }],
                provider_options: Some(json!({ "openai": null })),
            },
            Message::Assistant {
                content: vec![
                    AssistantPart::Text {
                        text: "First part".into(),
                        provider_options: None,
                    },
                    AssistantPart::Text {
                        text: "Part A".into(),
                        provider_options: Some(json!({
                            "openai": { "responsesReplay": replay_with_encrypted }
                        })),
                    },
                ],
                provider_options: Some(json!({
                    "openai": { "promptCacheBreakpoint": { "mode": "explicit" } }
                })),
            },
            Message::Assistant {
                content: vec![AssistantPart::Text {
                    text: String::new(),
                    provider_options: Some(json!({
                        "openai": {
                            "responsesReplay": replay_encrypted_only,
                            "promptCacheBreakpoint": { "mode": "explicit" }
                        }
                    })),
                }],
                provider_options: None,
            },
            {
                let Message::Tool { mut content, .. } =
                    Message::tool("call_1", "Shell", ToolOutput::Text("first".into()))
                else {
                    unreachable!();
                };
                let Message::Tool {
                    content: second, ..
                } = Message::tool("call_2", "Shell", ToolOutput::Text("second".into()))
                else {
                    unreachable!();
                };
                content.extend(second);
                Message::Tool {
                    content,
                    provider_options: Some(json!({
                        "openai": {
                            "promptCacheBreakpoint": null,
                            "prompt_cache_breakpoint": { "mode": "explicit" }
                        }
                    })),
                }
            },
            Message::System {
                content: String::new(),
                provider_options: Some(json!({
                    "openai": {
                        "reasoningEffort": null,
                        "reasoning_effort": "low"
                    }
                })),
            },
        ];

        let static_body = Request {
            language: Language::EN,
            model: "gpt-6.1-sol",
            prompt: &messages,
            tools: &[],
            tool_choice: ToolChoiceMode::Auto,
            options: &options,
            max_output_tokens: None,
            plaintext: None,
            freeform_tools: true,
        }
        .encode()
        .expect("static responses encode");

        let streamed = encode_streamed(
            ProviderKind::OpenaiResponses {
                freeform_tools: true,
            },
            &options,
            &messages,
        )
        .await
        .expect("streaming responses encode");
        assert_eq!(static_body["input"], Value::Array(streamed.clone()));

        assert_eq!(
            streamed[1]["content"][0]["prompt_cache_breakpoint"],
            json!({ "mode": "explicit" })
        );
        assert!(
            streamed[2]["content"][0]
                .get("prompt_cache_breakpoint")
                .is_none()
        );
        assert_eq!(
            streamed[3]["content"][0]["prompt_cache_breakpoint"],
            json!({ "mode": "explicit" })
        );
        assert_eq!(
            streamed[3]["content"][1],
            json!({ "type": "encrypted_content", "encrypted_content": "enc_blob_1" })
        );
        assert!(streamed[4].get("prompt_cache_breakpoint").is_none());
        assert_eq!(
            streamed[4]["content"][0],
            json!({ "type": "encrypted_content", "encrypted_content": "enc_only" })
        );
        assert!(streamed[5].get("prompt_cache_breakpoint").is_none());
        assert_eq!(
            streamed[6]["prompt_cache_breakpoint"],
            json!({ "mode": "explicit" })
        );
        assert_eq!(
            streamed[7],
            json!({ "type": "configuration_update", "reasoning": { "effort": "low" } })
        );

        let plaintext = PlaintextResponses {
            reasoning_replay: PlaintextReasoningReplay::PlaintextContent,
            compatibility: None,
        };
        let open_options = json!({ "openResponses": { "reasoningEffort": "high" } });
        let open_messages = vec![
            Message::System {
                content: "Null openResponses namespace".into(),
                provider_options: Some(json!({ "openResponses": null })),
            },
            Message::System {
                content: String::new(),
                provider_options: Some(json!({
                    "openResponses": {
                        "reasoningEffort": null,
                        "reasoning_effort": "minimal"
                    }
                })),
            },
        ];
        let static_open = Request {
            language: Language::EN,
            model: "gpt-6.1-sol",
            prompt: &open_messages,
            tools: &[],
            tool_choice: ToolChoiceMode::Auto,
            options: &open_options,
            max_output_tokens: None,
            plaintext: Some(plaintext),
            freeform_tools: true,
        }
        .encode()
        .expect("static openResponses encode");
        let streamed_open = encode_streamed(
            ProviderKind::OpenResponses(plaintext),
            &open_options,
            &open_messages,
        )
        .await
        .expect("streaming openResponses encode");
        assert_eq!(static_open["input"], Value::Array(streamed_open));
    }
}
