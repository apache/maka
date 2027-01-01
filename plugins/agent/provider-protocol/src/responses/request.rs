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

use super::{Error, ItemMetadata, ReasoningMode, Replay, Result, ToolInput};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolChoice {
    #[default]
    Auto,
    None,
    Required,
}

pub struct Request<'a> {
    pub model: &'a str,
    pub input: &'a [Input],
    pub tools: &'a [Tool],
    pub tool_choice: ToolChoice,
    pub options: &'a Value,
    pub max_output_tokens: Option<u64>,
    pub reasoning: ReasoningMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptCacheBreakpoint {
    Explicit,
}

impl PromptCacheBreakpoint {
    pub fn from_value(value: &Value) -> Result<Self> {
        match value
            .as_object()
            .filter(|object| object.len() == 1)
            .and_then(|object| object.get("mode"))
            .and_then(Value::as_str)
        {
            Some("explicit") => Ok(Self::Explicit),
            _ => Err(Error::Invalid(
                "Responses promptCacheBreakpoint must be {\"mode\":\"explicit\"}".into(),
            )),
        }
    }

    fn encode(self) -> Value {
        match self {
            Self::Explicit => json!({"mode": "explicit"}),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Input {
    CodexCompaction(Value),
    ConfigurationUpdate {
        reasoning_effort: String,
    },
    System(String),
    User(Vec<Content>),
    AssistantText {
        text: String,
        replay: Option<Replay>,
        cache_breakpoint: Option<PromptCacheBreakpoint>,
    },
    Reasoning(Reasoning),
    ToolCall {
        id: String,
        name: String,
        input: ToolInput,
        provider_executed: bool,
        metadata: Option<ItemMetadata>,
    },
    ToolOutput {
        id: String,
        custom: bool,
        output: ToolOutput,
        cache_breakpoint: Option<PromptCacheBreakpoint>,
    },
    HostedItems(Vec<Value>),
    ProviderResult {
        replay: Option<Replay>,
        action: Value,
    },
}
#[derive(Debug, Clone)]
pub enum Content {
    Text {
        text: String,
        cache_breakpoint: Option<PromptCacheBreakpoint>,
    },
    Image {
        url: String,
        detail: String,
    },
    Audio {
        url: String,
    },
    AudioFile {
        file_id: String,
    },
    VideoReference {
        file_id: String,
    },
    File {
        data: String,
        filename: String,
    },
}
#[derive(Debug, Clone)]
pub struct Reasoning {
    pub text: String,
    pub item_id: Option<String>,
    pub encrypted_content: Option<String>,
    pub summary: Option<Vec<Value>>,
    pub replay: Option<Replay>,
}
#[derive(Debug, Clone)]
pub enum ToolOutput {
    Text(String),
    Json(Value),
    Content(Vec<Content>),
}
#[derive(Debug, Clone)]
pub enum Tool {
    Function {
        name: String,
        description: String,
        parameters: Value,
    },
    Custom {
        name: String,
        description: String,
        format: Value,
    },
    WebSearch {
        kind: SearchKind,
        args: Value,
    },
    VideoRead,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    Search,
    Preview,
    Deepseek,
}

impl Content {
    fn encode(&self) -> Value {
        match self {
            Self::Text {
                text,
                cache_breakpoint,
            } => {
                let mut part = json!({"type":"input_text", "text":text});
                if let Some(breakpoint) = cache_breakpoint {
                    part["prompt_cache_breakpoint"] = breakpoint.encode();
                }
                part
            }
            Self::Image { url, detail } => {
                json!({"type":"input_image", "image_url":url, "detail":detail})
            }
            Self::Audio { url } => json!({"type":"input_audio", "audio_url":url}),
            Self::AudioFile { file_id } => json!({"type":"input_audio", "file_id":file_id}),
            Self::VideoReference { file_id } => {
                json!({"type":"input_video_reference", "execution":"server", "file_id":file_id})
            }
            Self::File { data, filename } => {
                json!({"type":"input_file", "file_data":data, "filename":filename})
            }
        }
    }
}
impl ToolOutput {
    fn encode(&self) -> Value {
        match self {
            Self::Text(text) => Value::String(text.clone()),
            Self::Json(value) => Value::String(value.to_string()),
            Self::Content(parts) => Value::Array(parts.iter().map(Content::encode).collect()),
        }
    }
}
impl Tool {
    fn encode(&self) -> Result<Value> {
        Ok(match self {
            Self::Function {
                name,
                description,
                parameters,
            } => {
                json!({"type":"function", "name":name, "description":description, "parameters":parameters, "strict":false})
            }
            Self::Custom {
                name,
                description,
                format,
            } => {
                let mut format = format
                    .as_object()
                    .cloned()
                    .ok_or_else(|| Error::Invalid("custom tool format must be an object".into()))?;
                format.insert("type".into(), json!("grammar"));
                json!({"type":"custom", "name":name, "description":description, "format":format})
            }
            Self::WebSearch { kind, args } => {
                let tool_type = match kind {
                    SearchKind::Search => "web_search",
                    SearchKind::Preview => "web_search_preview",
                    SearchKind::Deepseek => "deepseek_web_search",
                };
                let mut value = json!({"type": tool_type});
                let args = args.as_object().ok_or_else(|| {
                    Error::Invalid("provider tool arguments must be an object".into())
                })?;
                for (key, val) in args {
                    let key = match key.as_str() {
                        "searchContextSize" => "search_context_size",
                        "userLocation" => "user_location",
                        "externalWebAccess" => "external_web_access",
                        other => other,
                    };
                    if key == "type" {
                        return Err(Error::Invalid(
                            "provider tool cannot override its type".into(),
                        ));
                    }
                    value[key] = val.clone();
                }
                value
            }
            Self::VideoRead => json!({"type":"video_read", "execution":"server"}),
        })
    }
}
static EMPTY_OPTIONS: Value = Value::Null;
fn options(options: &Value, reasoning: ReasoningMode) -> Result<&Value> {
    let namespace = if reasoning.is_plaintext() {
        "openResponses"
    } else {
        "openai"
    };
    match options.get(namespace) {
        Some(value) if !value.is_object() => {
            Err(Error::Invalid("Responses options must be an object".into()))
        }
        Some(value) => Ok(value),
        None => Ok(&EMPTY_OPTIONS),
    }
}

pub fn encode_input(
    input: &[Input],
    reasoning: ReasoningMode,
    provider_options: &Value,
) -> Result<Vec<Value>> {
    encode_items(input, reasoning, options(provider_options, reasoning)?)
}

fn encode_items(input: &[Input], reasoning: ReasoningMode, options: &Value) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    for item in input {
        match item {
            Input::CodexCompaction(item) => items.push(item.clone()),
            Input::ConfigurationUpdate { reasoning_effort } => {
                if reasoning_effort.is_empty() {
                    return Err(Error::Invalid(
                        "Responses configuration_update reasoning effort must not be empty".into(),
                    ));
                }
                items.push(json!({
                    "type": "configuration_update",
                    "reasoning": { "effort": reasoning_effort },
                }));
            }
            Input::System(text) => items.push(json!({
                "role": if reasoning.is_plaintext() { "system" } else { "developer" },
                "content": text,
            })),
            Input::User(content) => items.push(json!({"role":"user", "content":content.iter().map(Content::encode).collect::<Vec<_>>()})),
            Input::AssistantText {
                text,
                replay,
                cache_breakpoint,
            } => {
                items.push(if reasoning == ReasoningMode::Encrypted && let Some(replay) = replay {
                    let mut item = replay.text(text, "message", None)?;
                    if let Some(breakpoint) = cache_breakpoint
                        && let Some(index) = replay.last_breakpoint_part_index()
                        && let Some(part) = item
                            .get_mut("content")
                            .and_then(Value::as_array_mut)
                            .and_then(|parts| parts.get_mut(index))
                    {
                        part["prompt_cache_breakpoint"] = breakpoint.encode();
                    }
                    item
                } else {
                    let mut part = json!({"type":"output_text", "text":text});
                    if let Some(breakpoint) = cache_breakpoint {
                        part["prompt_cache_breakpoint"] = breakpoint.encode();
                    }
                    json!({"role":"assistant", "content":[part]})
                });
            }
            Input::Reasoning(part) => match reasoning {
                ReasoningMode::PlaintextContent => {
                    if !part.text.is_empty() {
                        items.push(json!({"type":"reasoning", "summary":[], "content":[{"type":"reasoning_text", "text":part.text}]}));
                    }
                }
                ReasoningMode::PlaintextSummary => {
                    if let Some(summary) = &part.summary {
                        let mut item = json!({"type":"reasoning", "summary":summary});
                        if let Some(id) = &part.item_id { item["id"] = json!(id); }
                        items.push(item);
                    }
                }
                ReasoningMode::Encrypted => {
                    if let Some(replay) = &part.replay {
                        items.push(replay.text(&part.text, "reasoning", part.encrypted_content.as_deref())?);
                    } else if let Some(encrypted_content) = &part.encrypted_content {
                        let mut item = json!({"type":"reasoning", "summary":[], "encrypted_content":encrypted_content});
                        if let Some(id) = &part.item_id { item["id"] = json!(id); }
                        items.push(item);
                    } else if options["store"] != false && let Some(id) = &part.item_id {
                        items.push(json!({"type":"item_reference", "id":id}));
                    }
                }
            },
            Input::ToolCall { id, name, input, provider_executed, metadata } => {
                if *provider_executed {
                    if !reasoning.is_plaintext() && options["store"] != false && let Some(metadata) = metadata && !metadata.id.is_empty() {
                        items.push(json!({"type":"item_reference", "id":metadata.id}));
                    }
                    continue;
                }
                let (kind, field, payload) = match input {
                    ToolInput::Function(arguments) => ("function_call", "arguments", arguments),
                    ToolInput::Custom(source) => ("custom_tool_call", "input", source),
                };
                let replay = if reasoning == ReasoningMode::Encrypted { metadata.as_ref().and_then(|metadata| metadata.replay.as_ref()) } else { None };
                items.push(if let Some(replay) = replay {
                    replay.call(kind, id, name, payload)?
                } else {
                    let mut item = json!({"type":kind, "call_id":id, "name":name});
                    item[field] = json!(payload);
                    item
                });
            }
            Input::ToolOutput {
                id,
                custom,
                output,
                cache_breakpoint,
            } => {
                let mut item = json!({
                    "type": if *custom && reasoning == ReasoningMode::Encrypted { "custom_tool_call_output" } else { "function_call_output" },
                    "call_id": id,
                    "output": output.encode(),
                });
                if let Some(breakpoint) = cache_breakpoint {
                    item["prompt_cache_breakpoint"] = breakpoint.encode();
                }
                items.push(item);
            }
            Input::HostedItems(accepted) => {
                if options["store"] == false || reasoning.is_plaintext() {
                    items.extend(accepted.iter().cloned());
                } else {
                    // The original call already contributed its item reference.
                    let referenced_call = accepted.first().is_some_and(|call| call["id"].is_string());
                    items.extend(accepted.iter().skip(usize::from(referenced_call)).map(|receipt| match receipt["id"].as_str() {
                        Some(id) => json!({"type":"item_reference","id":id}),
                        None => receipt.clone(),
                    }));
                }
            }
            Input::ProviderResult { replay, action } => {
                if (reasoning.is_plaintext() || options["store"] == false) && let Some(replay) = replay {
                    items.push(replay.provider(action)?);
                }
            }
        }
    }
    Ok(items)
}

impl Request<'_> {
    pub fn encode(&self) -> Result<Value> {
        let options = options(self.options, self.reasoning)?;
        let input = encode_items(self.input, self.reasoning, options)?;
        let mut body = json!({"model":self.model,"input":input,"stream":true});
        let object = body
            .as_object_mut()
            .expect("Responses envelope is an object");
        if let Some(maximum) = self.max_output_tokens {
            object.insert("max_output_tokens".into(), json!(maximum));
        }
        for (source, target) in [
            ("store", "store"),
            ("previousResponseId", "previous_response_id"),
            ("instructions", "instructions"),
            ("parallelToolCalls", "parallel_tool_calls"),
            ("user", "user"),
            ("metadata", "metadata"),
            ("serviceTier", "service_tier"),
            ("promptCacheKey", "prompt_cache_key"),
            ("promptCacheRetention", "prompt_cache_retention"),
            ("truncation", "truncation"),
            ("maxToolCalls", "max_tool_calls"),
            ("safetyIdentifier", "safety_identifier"),
        ] {
            if let Some(value) = options.get(source) {
                object.insert(target.into(), value.clone());
            }
        }
        let mut reasoning = serde_json::Map::new();
        if let Some(effort) = options
            .get("reasoningEffort")
            .filter(|value| !value.is_null())
            .or_else(|| {
                options
                    .get("reasoning_effort")
                    .filter(|value| !value.is_null())
            })
        {
            reasoning.insert("effort".into(), effort.clone());
        }
        if let Some(summary) = options.get("reasoningSummary") {
            reasoning.insert("summary".into(), summary.clone());
        }
        if !reasoning.is_empty() {
            object.insert("reasoning".into(), Value::Object(reasoning));
        }
        if let Some(verbosity) = options.get("textVerbosity") {
            object.insert("text".into(), json!({"verbosity":verbosity}));
        }
        let mut include = options
            .get("include")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if self.reasoning == ReasoningMode::Encrypted
            && options["store"] == false
            && !include.contains(&json!("reasoning.encrypted_content"))
        {
            include.push(json!("reasoning.encrypted_content"));
        }
        if self.reasoning == ReasoningMode::Encrypted
            && self.tools.iter().any(|tool| {
                matches!(
                    tool,
                    Tool::WebSearch {
                        kind: SearchKind::Search,
                        ..
                    }
                )
            })
            && !include.contains(&json!("web_search_call.action.sources"))
        {
            include.push(json!("web_search_call.action.sources"));
        }
        if !include.is_empty() {
            object.insert("include".into(), Value::Array(include));
        }
        if !self.tools.is_empty() {
            let tools = self
                .tools
                .iter()
                .map(Tool::encode)
                .collect::<Result<Vec<_>>>()?;
            object.insert("tools".into(), json!(tools));
            object.insert(
                "tool_choice".into(),
                json!(match self.tool_choice {
                    ToolChoice::Auto => "auto",
                    ToolChoice::None => "none",
                    ToolChoice::Required => "required",
                }),
            );
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_configuration_update_and_explicit_cache_breakpoints() {
        let input = vec![
            Input::System("Base instructions".into()),
            Input::User(vec![Content::Text {
                text: "Stable prefix".into(),
                cache_breakpoint: Some(PromptCacheBreakpoint::Explicit),
            }]),
            Input::AssistantText {
                text: "Ack".into(),
                replay: None,
                cache_breakpoint: Some(PromptCacheBreakpoint::Explicit),
            },
            Input::ToolOutput {
                id: "call_1".into(),
                custom: false,
                output: ToolOutput::Text("ok".into()),
                cache_breakpoint: Some(PromptCacheBreakpoint::Explicit),
            },
            Input::ConfigurationUpdate {
                reasoning_effort: "low".into(),
            },
        ];
        let options = json!({
            "openai": {
                "reasoningEffort": "high",
                "promptCacheKey": "sess-1"
            }
        });
        let body = Request {
            model: "gpt-6.1-sol",
            input: &input,
            tools: &[],
            tool_choice: ToolChoice::Auto,
            options: &options,
            max_output_tokens: None,
            reasoning: ReasoningMode::Encrypted,
        }
        .encode()
        .expect("encode request");

        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["prompt_cache_key"], "sess-1");
        let items = body["input"].as_array().expect("input array");
        assert_eq!(items.len(), 5);
        assert_eq!(
            items[1]["content"][0]["prompt_cache_breakpoint"],
            json!({"mode": "explicit"})
        );
        assert_eq!(
            items[2]["content"][0]["prompt_cache_breakpoint"],
            json!({"mode": "explicit"})
        );
        assert_eq!(
            items[3]["prompt_cache_breakpoint"],
            json!({"mode": "explicit"})
        );
        assert_eq!(
            items[4],
            json!({"type": "configuration_update", "reasoning": {"effort": "low"}})
        );
    }

    #[test]
    fn rejects_empty_configuration_update_and_invalid_cache_breakpoint() {
        let err = encode_input(
            &[Input::ConfigurationUpdate {
                reasoning_effort: String::new(),
            }],
            ReasoningMode::Encrypted,
            &json!({}),
        )
        .expect_err("empty effort must fail");
        assert!(matches!(err, Error::Invalid(_)));

        assert!(PromptCacheBreakpoint::from_value(&json!({"mode": "explicit"})).is_ok());
        assert!(PromptCacheBreakpoint::from_value(&json!({"mode": "auto"})).is_err());
        assert!(PromptCacheBreakpoint::from_value(&json!({"type": "ephemeral"})).is_err());
    }

    #[test]
    fn attaches_cache_breakpoint_to_replayed_assistant_text_without_mutating_encrypted_parts() {
        let output_and_encrypted = super::super::replay::capture(&json!({
            "type": "message",
            "id": "msg_1",
            "role": "assistant",
            "status": "completed",
            "content": [
                {"type": "output_text", "annotations": [], "text": "Hello"},
                {"type": "encrypted_content", "encrypted_content": "cipher-blob"}
            ]
        }))
        .expect("capture replay with encrypted content");
        let encrypted_only = super::super::replay::capture(&json!({
            "type": "message",
            "id": "msg_2",
            "role": "assistant",
            "status": "completed",
            "content": [
                {"type": "encrypted_content", "encrypted_content": "cipher-only"}
            ]
        }))
        .expect("capture encrypted-only replay");

        let items = encode_input(
            &[
                Input::AssistantText {
                    text: "Hello".into(),
                    replay: Some(output_and_encrypted),
                    cache_breakpoint: Some(PromptCacheBreakpoint::Explicit),
                },
                Input::AssistantText {
                    text: String::new(),
                    replay: Some(encrypted_only),
                    cache_breakpoint: Some(PromptCacheBreakpoint::Explicit),
                },
            ],
            ReasoningMode::Encrypted,
            &json!({}),
        )
        .expect("encode replayed assistant messages with breakpoints");

        assert_eq!(
            items[0]["content"][0]["prompt_cache_breakpoint"],
            json!({"mode": "explicit"})
        );
        assert_eq!(
            items[0]["content"][1],
            json!({"type": "encrypted_content", "encrypted_content": "cipher-blob"})
        );
        assert!(items[0].get("prompt_cache_breakpoint").is_none());

        assert!(items[1].get("prompt_cache_breakpoint").is_none());
        assert_eq!(
            items[1]["content"][0],
            json!({"type": "encrypted_content", "encrypted_content": "cipher-only"})
        );
    }

    #[test]
    fn encodes_envelope_reasoning_effort_aliases_and_skips_null() {
        let input = [Input::User(vec![Content::Text {
            text: "hi".into(),
            cache_breakpoint: None,
        }])];
        let encode = |options: &Value, reasoning: ReasoningMode| {
            Request {
                model: "gpt-6.1-sol",
                input: &input,
                tools: &[],
                tool_choice: ToolChoice::Auto,
                options,
                max_output_tokens: None,
                reasoning,
            }
            .encode()
            .expect("encode request")
        };

        for (namespace, mode) in [
            ("openai", ReasoningMode::Encrypted),
            ("openResponses", ReasoningMode::PlaintextContent),
        ] {
            let snake_only = json!({ namespace: { "reasoning_effort": "high" } });
            assert_eq!(encode(&snake_only, mode)["reasoning"]["effort"], "high");

            let null_camel = json!({
                namespace: { "reasoningEffort": null, "reasoning_effort": "medium" }
            });
            assert_eq!(encode(&null_camel, mode)["reasoning"]["effort"], "medium");

            let camel_wins = json!({
                namespace: { "reasoningEffort": "high", "reasoning_effort": "low" }
            });
            assert_eq!(encode(&camel_wins, mode)["reasoning"]["effort"], "high");

            let null_only = json!({ namespace: { "reasoningEffort": null } });
            assert!(encode(&null_only, mode).get("reasoning").is_none());
        }
    }

    #[test]
    fn responses_encodes_required_tool_choice() {
        let input = [Input::User(vec![Content::Text {
            text: "Hi".into(),
            cache_breakpoint: None,
        }])];
        let tools = [Tool::Function {
            name: "SendUser".into(),
            description: "Send a message".into(),
            parameters: json!({"type": "object"}),
        }];
        let opts = json!({});
        let body = Request {
            model: "gpt-6.2-sol",
            input: &input,
            tools: &tools,
            tool_choice: ToolChoice::Required,
            reasoning: ReasoningMode::Encrypted,
            options: &opts,
            max_output_tokens: None,
        }
        .encode()
        .unwrap();
        assert_eq!(body["tool_choice"], json!("required"));
    }
}
