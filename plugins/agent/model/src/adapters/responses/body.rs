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

//! A wire envelope over one immutable prompt. Full and delta requests share the
//! same source; neither transport retains a JSON copy of conversation history.
use super::{Error, Result, files::StagedFiles};
use futures_util::{Stream, StreamExt};
use maka_agent_facts::configuration::MediaTransportCapabilities;
use maka_agent_facts::model::{
    PlaintextResponses,
    prompt_source::{Prompt, PromptCursor, WireCursor, WireFormat},
};
use maka_agent_ports::model::Request as ModelRequest;
use maka_capabilities::http;
use maka_provider_protocol::json_stream::JsonChunks;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct RequestBody {
    pub properties: Value,
    prompt: Prompt,
    pub skip: usize,
    config: Arc<Config>,
}
struct Config {
    native_compaction: bool,
    language: maka_agent_facts::language::Language,
    options: Value,
    plaintext: Option<PlaintextResponses>,
    freeform_tools: bool,
    media_transport: MediaTransportCapabilities,
    staged: StagedFiles,
}
fn closing(native_compaction: bool, comma: bool) -> http::Bytes {
    http::Bytes::from_static(match (native_compaction, comma) {
        (true, true) => br#",{"type":"compaction_trigger"}]}"#,
        (true, false) => br#"{"type":"compaction_trigger"}]}"#,
        (false, _) => b"]}",
    })
}
impl RequestBody {
    pub fn new(
        request: &ModelRequest,
        plaintext: Option<PlaintextResponses>,
        skip: usize,
        staged: StagedFiles,
    ) -> Result<Self> {
        if request.operation == maka_agent_facts::context::ModelOperation::CodexCompaction
            && plaintext.is_some()
        {
            return Err(Error::Invalid(
                "native compaction requires ChatGPT Responses".into(),
            ));
        }
        let freeform_tools = match &request.provider.kind {
            maka_agent_facts::model::request::ProviderKind::OpenaiResponses { freeform_tools } => {
                *freeform_tools
            }
            maka_agent_facts::model::request::ProviderKind::OpenResponses(_) => true,
            _ => false,
        };
        let codec = super::request::wire_codec(
            request.language,
            plaintext,
            freeform_tools,
            &request.provider_options,
            request.provider.media_transport,
        );
        match request.prompt.wire(WireFormat::Responses) {
            Some(wire) if wire.codec.as_ref() != codec => {
                return Err(Error::Invalid(
                    "Responses prepared wire codec does not match request".into(),
                ));
            }
            None if request.prompt.memory_messages().is_none() => {
                return Err(Error::Invalid(
                    "Responses history requires a prepared wire source".into(),
                ));
            }
            _ => {}
        }
        let mut properties = super::request::Request {
            language: request.language,
            model: &request.provider.model,
            prompt: &[],
            tools: &request.tools,
            tool_choice: request.tool_choice,
            options: &request.provider_options,
            max_output_tokens: request.max_output_tokens,
            plaintext,
            freeform_tools,
        }
        .encode()?;
        if let Some(overlay) = &request.provider.body_overlay {
            for (key, value) in overlay {
                if properties.get(key).is_some() {
                    return Err(Error::Invalid(format!(
                        "Extra request body conflicts with a generated field: {key}"
                    )));
                }
                properties[key] = value.clone();
            }
        }
        if staged.has_video_ref && request.provider.media_transport.server_video_read {
            let tools = properties
                .as_object_mut()
                .unwrap()
                .entry("tools")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(array) = tools.as_array_mut() {
                let already_present = array
                    .iter()
                    .any(|tool| tool.get("type").and_then(Value::as_str) == Some("video_read"));
                if !already_present {
                    array.push(json!({"type": "video_read", "execution": "server"}));
                }
            }
        }
        properties.as_object_mut().unwrap().remove("input");
        Ok(Self {
            properties,
            prompt: request.prompt.clone(),
            skip,
            config: Arc::new(Config {
                native_compaction: request.operation
                    == maka_agent_facts::context::ModelOperation::CodexCompaction,
                language: request.language,
                options: request.provider_options.clone(),
                plaintext,
                freeform_tools,
                media_transport: request.provider.media_transport,
                staged,
            }),
        })
    }
    pub fn full(mut self) -> Self {
        self.skip = 0;
        self.properties
            .as_object_mut()
            .unwrap()
            .remove("previous_response_id");
        self
    }
    pub fn chunks(
        self,
    ) -> impl Stream<Item = std::result::Result<http::Bytes, http::Error>> + Send + 'static {
        struct State {
            header: Option<std::iter::Peekable<JsonChunks>>,
            cursor: Option<Box<dyn PromptCursor>>,
            wire: Option<Box<dyn WireCursor>>,
            pending: Option<http::Bytes>,
            inside_item: bool,
            last_message: Option<usize>,
            message_count: usize,
            skip: usize,
            config: Arc<Config>,
            items: std::vec::IntoIter<Value>,
            item: Option<JsonChunks>,
            comma: bool,
            done: bool,
        }
        let wire = if !self.config.staged.is_empty()
            && let Some(recipes) = self.prompt.recipes().cloned()
        {
            Some(crate::adapters::wire::responses::open_staged_cursor(
                recipes,
                self.skip,
                self.config.language,
                self.config.plaintext,
                self.config.freeform_tools,
                self.config.options.clone(),
                self.config.media_transport,
                Arc::new(self.config.staged.clone()),
            ))
        } else {
            self.prompt
                .wire(WireFormat::Responses)
                .map(|wire| wire.open(self.skip))
        };
        let cursor = wire.is_none().then(|| self.prompt.open());
        let state = State {
            header: Some(JsonChunks::new(self.properties).peekable()),
            cursor,
            wire,
            pending: None,
            inside_item: false,
            last_message: None,
            message_count: self.prompt.len(),
            skip: self.skip,
            config: self.config,
            items: Vec::new().into_iter(),
            item: None,
            comma: false,
            done: false,
        };
        futures_util::stream::try_unfold(state, |mut state| async move {
            loop {
                if let Some(header) = &mut state.header {
                    if let Some(mut bytes) = header.next() {
                        if header.peek().is_none() {
                            let closing = bytes.pop();
                            debug_assert_eq!(closing, Some(b'}'));
                            bytes.extend_from_slice(b",\"input\":[");
                            state.header = None;
                        }
                        return Ok(Some((http::Bytes::from(bytes), state)));
                    }
                    unreachable!("JSON object has a closing brace");
                }
                if let Some(bytes) = state.pending.take() {
                    return Ok(Some((bytes, state)));
                }
                if state.done {
                    return Ok(None);
                }
                if let Some(wire) = &mut state.wire {
                    let chunk = wire.next().await.map_err(source_error)?;
                    let Some(chunk) = chunk else {
                        if state.inside_item {
                            return Err(http::Error::Invalid(
                                "truncated Responses prepared wire item".into(),
                            ));
                        }
                        state.done = true;
                        return Ok(Some((
                            closing(state.config.native_compaction, state.comma),
                            state,
                        )));
                    };
                    if chunk.bytes.is_empty() {
                        if state.inside_item
                            || !chunk.item_start
                            || !chunk.item_end
                            || chunk.metadata.is_none()
                            || chunk.message_index < state.skip
                            || chunk.message_index >= state.message_count
                            || state
                                .last_message
                                .is_some_and(|index| chunk.message_index < index)
                        {
                            return Err(http::Error::Invalid(
                                "invalid Responses prepared metadata boundary".into(),
                            ));
                        }
                        state.last_message = Some(chunk.message_index);
                        continue;
                    }
                    if chunk.message_index < state.skip
                        || chunk.message_index >= state.message_count
                        || state
                            .last_message
                            .is_some_and(|index| chunk.message_index < index)
                        || (state.inside_item && state.last_message != Some(chunk.message_index))
                        || chunk.item_start == state.inside_item
                    {
                        return Err(http::Error::Invalid(
                            "invalid Responses prepared wire boundary".into(),
                        ));
                    }
                    state.last_message = Some(chunk.message_index);
                    state.inside_item = !chunk.item_end;
                    let bytes = chunk.bytes;
                    if chunk.item_start {
                        if state.comma {
                            state.pending = Some(bytes);
                            return Ok(Some((http::Bytes::from_static(b","), state)));
                        }
                        state.comma = true;
                    }
                    return Ok(Some((bytes, state)));
                }
                if let Some(item) = &mut state.item {
                    if let Some(bytes) = item.next() {
                        return Ok(Some((http::Bytes::from(bytes), state)));
                    }
                    state.item = None;
                }
                if let Some(item) = state.items.next() {
                    state.item = Some(JsonChunks::new(item));
                    if state.comma {
                        return Ok(Some((http::Bytes::from_static(b","), state)));
                    }
                    state.comma = true;
                    continue;
                }
                if state.done {
                    return Ok(None);
                }
                let message = state
                    .cursor
                    .as_mut()
                    .expect("semantic source for explicit memory input")
                    .next()
                    .await
                    .map_err(source_error)?;
                let Some(message) = message else {
                    state.done = true;
                    return Ok(Some((
                        closing(state.config.native_compaction, state.comma),
                        state,
                    )));
                };
                let message_index = state.last_message.map_or(0, |last| last + 1);
                state.last_message = Some(message_index);
                if message_index < state.skip {
                    continue;
                }
                // Explicit small inputs use the same static codec that storage
                // applies once to each dirty group. Persisted history never
                // materializes a Message on this transport path.
                state.items = super::request::encode_message(
                    &message,
                    message_index,
                    state.config.language,
                    state.config.plaintext,
                    state.config.freeform_tools,
                    &state.config.options,
                    state.config.media_transport,
                    (!state.config.staged.is_empty()).then_some(&state.config.staged),
                )
                .map_err(|error| http::Error::Invalid(error.to_string()))?
                .into_iter();
            }
        })
    }
    pub fn http(self, source: Option<maka_agent_ports::model::RequestSource>) -> http::RequestBody {
        let Some(source) = source else {
            return http::RequestBody::replayable(move || {
                http::RequestBody::stream(self.clone().chunks())
            });
        };
        let properties = self.properties.clone();
        let config = self.config.clone();
        let skip = self.skip;
        let initial = http::RequestBody::stream(self.chunks()).with_cleanup(source.cleanup);
        http::RequestBody::with_replay(initial, move |cancellation| {
            let properties = properties.clone();
            let config = config.clone();
            let frozen = source.frozen.clone();
            Box::pin(async move {
                let materialized = frozen.open(cancellation).await.map_err(source_error)?;
                let body = Self {
                    properties,
                    prompt: materialized.prompt,
                    skip,
                    config,
                };
                Ok(http::RequestBody::stream(body.chunks()).with_cleanup(materialized.cleanup))
            })
        })
    }
    pub fn websocket(mut self) -> maka_agent_ports::model::TextStream {
        let properties = self.properties.as_object_mut().unwrap();
        properties.remove("stream");
        properties.remove("background");
        properties.insert("type".into(), json!("response.create"));
        Box::pin(self.chunks().map(|chunk| {
            chunk.map_err(|error| match error {
                http::Error::CleanupUnconfirmed => {
                    maka_agent_ports::model::Error::CleanupUnconfirmed
                }
                http::Error::Denied => maka_agent_ports::model::Error::Cancelled,
                other => maka_agent_ports::model::Error::Adapter(other.to_string()),
            })
        }))
    }
}

fn source_error(error: maka_agent_ports::model::Error) -> http::Error {
    match error {
        maka_agent_ports::model::Error::CleanupUnconfirmed => http::Error::CleanupUnconfirmed,
        maka_agent_ports::model::Error::Cancelled => http::Error::Denied,
        other => http::Error::Invalid(other.to_string()),
    }
}
