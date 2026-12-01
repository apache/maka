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

//! Decoding at the wire boundary; the rest of the protocol consumes native data.
use crate::{
    Error, Result,
    input::Extensions,
    output::{self, Part, Stop, TextKind},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, hash_map::Entry};

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub prompt_tokens_details: Option<InputDetails>,
    pub completion_tokens_details: Option<OutputDetails>,
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct InputDetails {
    pub cached_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct OutputDetails {
    pub reasoning_tokens: Option<u64>,
    pub accepted_prediction_tokens: Option<u64>,
    pub rejected_prediction_tokens: Option<u64>,
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}
impl Usage {
    pub fn normalized(&self, raw: Value, reason: Option<Stop>) -> output::Usage {
        let default = match reason {
            Some(Stop::ContentFilter | Stop::Other) => None,
            _ => Some(0),
        };
        let output = self.completion_tokens.or(default);
        let cache = self
            .prompt_tokens_details
            .as_ref()
            .and_then(|v| v.cached_tokens)
            .or_else(|| {
                self.extensions
                    .get("prompt_cache_hit_tokens")
                    .and_then(Value::as_u64)
            });
        let cache_write = self
            .prompt_tokens_details
            .as_ref()
            .and_then(|v| v.cache_write_tokens);
        let reasoning = self
            .completion_tokens_details
            .as_ref()
            .and_then(|v| v.reasoning_tokens)
            .or(default);
        output::Usage {
            input: self.prompt_tokens,
            uncached_input: self.prompt_tokens.zip(cache).map(|(input, cache)| {
                i128::from(input) - i128::from(cache) - i128::from(cache_write.unwrap_or(0))
            }),
            cache_read: cache,
            cache_write,
            output,
            reasoning,
            text: output
                .zip(reasoning)
                .map(|(total, reasoning)| i128::from(total.saturating_sub(reasoning))),
            raw: Some(raw),
        }
    }
}
pub fn usage(bytes: &[u8]) -> Result<Option<output::Usage>> {
    let raw: Value = serde_json::from_slice(bytes)
        .map_err(|e| Error::json(&String::from_utf8_lossy(bytes), e))?;
    let parsed: Option<Usage> = decode(raw.clone())?;
    Ok(parsed.map(|v| v.normalized(raw, None)))
}
pub(super) fn extensions(usage: Option<&Usage>, namespace: &str) -> Extensions {
    let mut counters = serde_json::Map::new();
    if let Some(details) = usage.and_then(|v| v.completion_tokens_details.as_ref()) {
        if let Some(n) = details.accepted_prediction_tokens {
            counters.insert("acceptedPredictionTokens".into(), json!(n));
        }
        if let Some(n) = details.rejected_prediction_tokens {
            counters.insert("rejectedPredictionTokens".into(), json!(n));
        }
    }
    Some(BTreeMap::from([(
        namespace.into(),
        Value::Object(counters),
    )]))
}
pub(super) fn stop(reason: Option<&str>) -> Stop {
    match reason {
        Some("stop") => Stop::Stop,
        Some("length") => Stop::Length,
        Some("tool_calls" | "function_call") => Stop::ToolCalls,
        Some("content_filter") => Stop::ContentFilter,
        _ => Stop::Other,
    }
}
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub(super) struct Function {
    pub name: Option<String>,
    pub arguments: Option<String>,
}
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub(super) struct ToolDelta {
    pub id: Option<String>,
    pub index: Option<f64>,
    pub function: Function,
    pub extra_content: Option<ExtraContent>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct ExtraContent {
    pub google: Option<Google>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct Google {
    pub thought_signature: Option<String>,
}
impl ToolDelta {
    pub fn signature(&self, namespace: &str) -> Extensions {
        self.extra_content
            .as_ref()
            .and_then(|v| v.google.as_ref())
            .and_then(|v| v.thought_signature.as_ref())
            .filter(|v| !v.is_empty())
            .map(|s| BTreeMap::from([(namespace.into(), json!({"thoughtSignature":s}))]))
    }
}
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Content {
    Text(String),
    Parts(Vec<ContentPart>),
}
/// Compatibility endpoints may send arbitrary vendor content blocks. Only the
/// block discriminator is universal; fields of extensions remain opaque.
#[derive(Debug, Deserialize)]
pub(super) struct ContentPart {
    #[serde(rename = "type")]
    kind: String,
    #[serde(flatten)]
    fields: BTreeMap<String, Value>,
}
impl Content {
    pub fn text(self) -> Vec<(TextKind, String)> {
        match self {
            Self::Text(text) => {
                if text.is_empty() {
                    vec![]
                } else {
                    vec![(TextKind::Text, text)]
                }
            }
            Self::Parts(parts) => parts
                .into_iter()
                .filter_map(|part| {
                    let (kind, text) = match part.kind.as_str() {
                        "text" => (
                            TextKind::Text,
                            part.fields.get("text")?.as_str()?.to_owned(),
                        ),
                        "thinking" => (
                            TextKind::Reasoning,
                            part.fields
                                .get("thinking")?
                                .as_array()?
                                .iter()
                                .filter(|v| v.get("type").and_then(Value::as_str) == Some("text"))
                                .filter_map(|v| v.get("text").and_then(Value::as_str))
                                .collect(),
                        ),
                        _ => return None,
                    };
                    (!text.is_empty()).then_some((kind, text))
                })
                .collect(),
        }
    }
}
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Annotation {
    UrlCitation {
        url_citation: UrlCitation,
    },
    #[serde(other)]
    Other,
}
#[derive(Debug, Deserialize)]
pub(super) struct UrlCitation {
    url: String,
    title: Option<String>,
    start_index: Option<u64>,
    pub(super) end_index: Option<u64>,
}

/// Cumulative scalar ends in visible content. Reasoning contributes no offsets.
pub(super) struct TextSpan<T> {
    pub part: T,
    pub end: u64,
}

impl UrlCitation {
    pub(super) fn source<T: Clone>(
        self,
        spans: &[TextSpan<T>],
        next_id: &mut dyn FnMut() -> String,
    ) -> (output::Source, Option<output::CitationAnchor<T>>) {
        let anchor = self
            .start_index
            .zip(self.end_index)
            .and_then(|(start, end)| {
                let index = spans.partition_point(|span| span.end <= start);
                let span = spans.get(index)?;
                let base = index.checked_sub(1).map_or(0, |i| spans[i].end);
                (start < end && end <= span.end).then(|| output::CitationAnchor::Range {
                    part: span.part.clone(),
                    start: start - base,
                    end: end - base,
                })
            });
        (
            output::Source::Url {
                id: next_id(),
                url: self.url,
                title: self.title,
                extensions: None,
            },
            anchor,
        )
    }
}
#[derive(Debug, Default, Deserialize)]
pub(super) struct Message {
    pub role: Option<String>,
    pub content: Option<Content>,
    pub annotations: Option<Vec<Annotation>>,
    pub reasoning_content: Option<String>,
    pub reasoning: Option<String>,
    pub tool_calls: Option<Vec<CallEntry>>,
    #[serde(default)]
    pub executed_tools: Option<Vec<ExecutedTool>>,
}

#[derive(Debug)]
pub(super) enum CallEntry {
    Local(ToolDelta),
    Server(ExecutedTool),
}
impl<'de> Deserialize<'de> for CallEntry {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> std::result::Result<Self, D::Error> {
        use serde::de::{Error as _, MapAccess, Visitor};

        enum ExecutionOwner {
            Client,
            Server,
            Other(Value),
        }

        enum BoolOrValue {
            Bool(bool),
            Other(Value),
        }

        enum TypeField {
            Null,
            Function,
            String(String),
            Other,
        }

        struct CallEntryVisitor;

        impl<'de> Visitor<'de> for CallEntryVisitor {
            type Value = CallEntry;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a tool call object")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut id: Option<Option<String>> = None;
                let mut tool_call_id: Option<Option<String>> = None;
                let mut index: Option<Option<f64>> = None;
                let mut function: Option<Function> = None;
                let mut function_raw: Option<Value> = None;
                let mut extra_content: Option<Option<ExtraContent>> = None;
                let mut kind: Option<TypeField> = None;
                let mut execution: Option<ExecutionOwner> = None;
                let mut provider_executed: Option<BoolOrValue> = None;
                let mut extra_fields: Option<serde_json::Map<String, Value>> = None;

                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    match key.as_ref() {
                        "id" => {
                            if extra_fields.is_some() && id.is_some() {
                                let _ = map.next_value::<serde::de::IgnoredAny>()?;
                            } else {
                                id = Some(map.next_value()?);
                            }
                        }
                        "tool_call_id" => {
                            let value: Option<String> = map.next_value()?;
                            tool_call_id = Some(value);
                        }
                        "index" => {
                            let value: Value = match execution {
                                Some(ExecutionOwner::Server) => map.next_value()?,
                                _ if matches!(provider_executed, Some(BoolOrValue::Bool(true))) => {
                                    map.next_value()?
                                }
                                _ => {
                                    index = Some(map.next_value()?);
                                    continue;
                                }
                            };
                            extra_fields
                                .get_or_insert_with(serde_json::Map::new)
                                .insert("index".into(), value);
                        }
                        "function" => {
                            if matches!(execution, Some(ExecutionOwner::Server))
                                || matches!(provider_executed, Some(BoolOrValue::Bool(true)))
                            {
                                function_raw = Some(map.next_value()?);
                            } else {
                                function = Some(map.next_value()?);
                            }
                        }
                        "extra_content" => {
                            if matches!(execution, Some(ExecutionOwner::Server))
                                || matches!(provider_executed, Some(BoolOrValue::Bool(true)))
                            {
                                let value: Value = map.next_value()?;
                                extra_fields
                                    .get_or_insert_with(serde_json::Map::new)
                                    .insert("extra_content".into(), value);
                            } else {
                                extra_content = Some(map.next_value()?);
                            }
                        }
                        "type" => {
                            let value: Value = map.next_value()?;
                            kind = Some(match value {
                                Value::Null => TypeField::Null,
                                Value::String(s) if s == "function" => TypeField::Function,
                                Value::String(s) => TypeField::String(s),
                                _ => TypeField::Other,
                            });
                        }
                        "execution" => {
                            let value: Value = map.next_value()?;
                            execution = Some(match value {
                                Value::String(s) if s == "client" => ExecutionOwner::Client,
                                Value::String(s) if s == "server" => ExecutionOwner::Server,
                                other => ExecutionOwner::Other(other),
                            });
                        }
                        "provider_executed" => {
                            let value: Value = map.next_value()?;
                            provider_executed = Some(match value {
                                Value::Bool(b) => BoolOrValue::Bool(b),
                                other => BoolOrValue::Other(other),
                            });
                        }
                        _ => {
                            let value: Value = map.next_value()?;
                            extra_fields
                                .get_or_insert_with(serde_json::Map::new)
                                .insert(key.into_owned(), value);
                        }
                    }
                }

                let is_client_exec = matches!(execution, Some(ExecutionOwner::Client));
                let is_server_exec = matches!(execution, Some(ExecutionOwner::Server));
                let is_provider_true = matches!(provider_executed, Some(BoolOrValue::Bool(true)));
                let is_provider_false = matches!(provider_executed, Some(BoolOrValue::Bool(false)));

                if (is_client_exec && is_provider_true) || (is_server_exec && is_provider_false) {
                    return Err(A::Error::custom("conflicting tool execution owners"));
                }

                if is_server_exec || is_provider_true {
                    let mut fields = extra_fields.unwrap_or_default();
                    if let Some(index) = index {
                        fields.insert("index".into(), index.map_or(Value::Null, |v| json!(v)));
                    }
                    if let Some(function_raw) = function_raw {
                        fields.insert("function".into(), function_raw);
                    } else if let Some(function) = function {
                        let mut obj = serde_json::Map::new();
                        if let Some(name) = function.name {
                            obj.insert("name".into(), Value::String(name));
                        }
                        if let Some(arguments) = function.arguments {
                            obj.insert("arguments".into(), Value::String(arguments));
                        }
                        fields.insert("function".into(), Value::Object(obj));
                    }
                    if let Some(extra_content) = extra_content {
                        fields.insert(
                            "extra_content".into(),
                            serde_json::to_value(extra_content).map_err(A::Error::custom)?,
                        );
                    }
                    if let Some(execution) = execution {
                        fields.insert(
                            "execution".into(),
                            match execution {
                                ExecutionOwner::Client => Value::String("client".into()),
                                ExecutionOwner::Server => Value::String("server".into()),
                                ExecutionOwner::Other(v) => v,
                            },
                        );
                    }
                    if let Some(provider_executed) = provider_executed {
                        fields.insert(
                            "provider_executed".into(),
                            match provider_executed {
                                BoolOrValue::Bool(b) => Value::Bool(b),
                                BoolOrValue::Other(v) => v,
                            },
                        );
                    }
                    let server_kind = match kind {
                        None | Some(TypeField::Null) => None,
                        Some(TypeField::Function) => Some("function".into()),
                        Some(TypeField::String(s)) => Some(s),
                        Some(TypeField::Other) => {
                            return Err(A::Error::custom("invalid executed tool type"));
                        }
                    };
                    let server_id = id.flatten().or_else(|| tool_call_id.flatten());
                    return Ok(CallEntry::Server(ExecutedTool {
                        id: server_id,
                        kind: server_kind,
                        fields,
                    }));
                }

                if matches!(kind, Some(TypeField::String(_) | TypeField::Other)) {
                    return Err(A::Error::custom("unsupported client tool call type"));
                }

                let function = function.ok_or_else(|| A::Error::missing_field("function"))?;
                Ok(CallEntry::Local(ToolDelta {
                    id: id.flatten(),
                    index: index.flatten(),
                    function,
                    extra_content: extra_content.flatten(),
                }))
            }
        }

        decoder.deserialize_map(CallEntryVisitor)
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ExecutedTool {
    #[serde(alias = "tool_call_id")]
    pub id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
}
#[derive(Default)]
pub(super) struct ReportedCalls(HashMap<String, Option<String>>);

impl ReportedCalls {
    pub(super) fn observe(
        &mut self,
        tool: ExecutedTool,
    ) -> (Option<output::ToolCall>, Option<output::ToolResult>) {
        let Some(id) = tool.id.as_deref().filter(|id| !id.is_empty()) else {
            // Some providers supply only a per-response index or usage counter.
            return (None, None);
        };
        let (call, open) = match self.0.entry(id.to_owned()) {
            Entry::Vacant(entry) => {
                let call = tool.call(id);
                let open = entry.insert(Some(call.name.clone()));
                (Some(call), open)
            }
            Entry::Occupied(entry) => (None, entry.into_mut()),
        };
        let Some(name) = open.as_deref() else {
            return (None, None);
        };
        let result = tool.result(name);
        if result.is_some() {
            *open = None;
        }
        (call, result)
    }
}
impl ExecutedTool {
    pub fn call(&self, id: &str) -> output::ToolCall {
        let function = self.fields.get("function");
        let name = function
            .and_then(|v| v["name"].as_str())
            .or_else(|| self.fields.get("name").and_then(Value::as_str))
            .or(self.kind.as_deref())
            .unwrap_or("provider_tool");
        let input = self
            .fields
            .get("arguments")
            .or_else(|| function.and_then(|v| v.get("arguments")));
        output::ToolCall {
            id: id.into(),
            name: name.into(),
            input: match input {
                Some(Value::String(v)) => v.clone(),
                Some(v) => v.to_string(),
                None => "{}".into(),
            },
            provider_executed: true,
            dynamic: false,
            extensions: None,
        }
    }
    fn result(self, name: &str) -> Option<output::ToolResult> {
        let status = self.fields.get("status").and_then(Value::as_str);
        let error = self.fields.get("is_error") == Some(&Value::Bool(true))
            || self.fields.get("error").is_some_and(|v| !v.is_null());
        let is_error = match status {
            Some("completed") => error,
            Some("failed" | "incomplete") => true,
            None if error
                || [
                    "output",
                    "result",
                    "search_results",
                    "browser_results",
                    "code_results",
                ]
                .iter()
                .any(|key| self.fields.get(*key).is_some_and(|v| !v.is_null())) =>
            {
                error
            }
            _ => return None,
        };
        Some(output::ToolResult {
            id: self.id.expect("identified provider call"),
            name: name.into(),
            is_error,
            dynamic: false,
            extensions: None,
            value: Value::Object(self.fields),
        })
    }
}
#[derive(Debug, Deserialize)]
pub(super) struct Choice {
    pub message: Option<Message>,
    pub delta: Option<Message>,
    pub finish_reason: Option<String>,
}
#[derive(Debug, Deserialize)]
pub(super) struct Envelope {
    pub id: Option<String>,
    pub model: Option<String>,
    pub created: Option<f64>,
    pub choices: Vec<Choice>,
    pub usage: Option<Usage>,
}

/// Fast-path streaming envelope that borrows frame metadata directly from the
/// SSE slice and skips DOM allocation unless `usage` is present.
#[derive(Debug, Deserialize)]
pub(super) struct StreamEnvelope<'a> {
    #[serde(borrow)]
    pub id: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow)]
    pub model: Option<std::borrow::Cow<'a, str>>,
    pub created: Option<f64>,
    pub choices: Vec<Choice>,
    pub usage: Option<Value>,
}

impl StreamEnvelope<'_> {
    pub fn parse_str<'a>(record: &'a str) -> Option<(StreamEnvelope<'a>, Option<Usage>)> {
        let envelope: StreamEnvelope<'a> = serde_json::from_str(record).ok()?;
        for choice in &envelope.choices {
            let Some(message) = choice.delta.as_ref() else {
                continue;
            };
            if message
                .role
                .as_deref()
                .is_some_and(|v| v != "assistant" && !v.is_empty())
            {
                return None;
            }
        }
        let usage = match envelope.usage.as_ref() {
            Some(raw_usage) => Some(Usage::deserialize(raw_usage).ok()?),
            None => None,
        };
        Some((envelope, usage))
    }

    pub fn timestamp(&self) -> Option<f64> {
        self.created.filter(|v| *v != 0.0)
    }
}
pub(super) fn decode<T: serde::de::DeserializeOwned>(raw: Value) -> Result<T> {
    serde_json::from_value(raw.clone())
        .map_err(|_| Error::invalid("Invalid Chat Completions response.", raw))
}
impl Envelope {
    pub fn parse(raw: &Value, streaming: bool) -> Result<Self> {
        let result = Self::deserialize(raw)
            .map_err(|_| Error::invalid("Invalid Chat Completions response.", raw.clone()))?;
        for choice in &result.choices {
            let message = if streaming {
                choice.delta.as_ref()
            } else {
                choice.message.as_ref()
            };
            let Some(message) = message else {
                if streaming {
                    continue;
                }
                return Err(Error::invalid(
                    "Invalid Chat Completions response.",
                    raw.clone(),
                ));
            };
            if message
                .role
                .as_deref()
                .is_some_and(|v| v != "assistant" && !(streaming && v.is_empty()))
                || (!streaming
                    && message
                        .tool_calls
                        .iter()
                        .flatten()
                        .any(|v| matches!(v, CallEntry::Local(v) if v.function.name.is_none() || v.function.arguments.is_none())))
            {
                return Err(Error::invalid(
                    "Invalid Chat Completions response.",
                    raw.clone(),
                ));
            }
        }
        Ok(result)
    }
    pub fn timestamp(&self) -> Option<f64> {
        self.created.filter(|v| *v != 0.0)
    }
}
pub fn generate(
    bytes: &[u8],
    namespace: &str,
    generate_id: &mut dyn FnMut() -> String,
) -> Result<output::Response> {
    let raw: Value = serde_json::from_slice(bytes)
        .map_err(|e| Error::json(&String::from_utf8_lossy(bytes), e))?;
    let mut envelope = Envelope::parse(&raw, false)?;
    let timestamp = envelope.timestamp();
    if envelope.choices.is_empty() {
        return Err(Error::invalid("Response did not contain any choices.", raw));
    }
    let choice = envelope.choices.remove(0);
    let message = choice.message.expect("validated full message");
    let mut parts = vec![];
    let reasoning = message.reasoning_content.or(message.reasoning);
    let texts = reasoning
        .filter(|v| !v.is_empty())
        .map(|v| (TextKind::Reasoning, v))
        .into_iter()
        .chain(message.content.into_iter().flat_map(Content::text));
    let mut spans = Vec::new();
    let mut end = 0;
    for (kind, text) in texts {
        if kind == TextKind::Text && message.annotations.is_some() {
            end += text.chars().count() as u64;
            spans.push(TextSpan {
                part: parts.len(),
                end,
            });
        }
        parts.push(Part::Text {
            kind,
            text,
            citations: vec![],
            extensions: None,
        });
    }
    for annotation in message.annotations.into_iter().flatten() {
        if let Annotation::UrlCitation { url_citation } = annotation {
            let (source, anchor) = url_citation.source(&spans, generate_id);
            parts.push(Part::Source { source, anchor });
        }
    }
    let mut reported = ReportedCalls::default();
    for entry in message.tool_calls.into_iter().flatten().chain(
        message
            .executed_tools
            .into_iter()
            .flatten()
            .map(CallEntry::Server),
    ) {
        let tool = match entry {
            CallEntry::Local(tool) => tool,
            CallEntry::Server(tool) => {
                let (call, result) = reported.observe(tool);
                parts.extend(call.map(Part::ToolCall));
                parts.extend(result.map(Part::ToolResult));
                continue;
            }
        };
        let extensions = tool.signature(namespace);
        parts.push(Part::ToolCall(output::ToolCall {
            id: tool
                .id
                .filter(|v| !v.is_empty())
                .unwrap_or_else(&mut *generate_id),
            name: tool.function.name.expect("validated function name"),
            input: tool.function.arguments.expect("validated arguments"),
            provider_executed: false,
            dynamic: false,
            extensions,
        }));
    }
    let reason = stop(choice.finish_reason.as_deref());
    let finish = output::Finish {
        reason,
        raw_reason: choice.finish_reason,
        usage: envelope
            .usage
            .as_ref()
            .map(|v| v.normalized(raw["usage"].clone(), Some(reason))),
        extensions: extensions(envelope.usage.as_ref(), namespace),
    };
    Ok(output::Response {
        id: envelope.id,
        model: envelope.model,
        created_at_unix_seconds: timestamp,
        parts,
        finish,
        raw,
    })
}
