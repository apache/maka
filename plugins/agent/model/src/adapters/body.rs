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

//! Replayable provider body encoding with pull-driven bounded JSON output.
use super::{
    chat_completions::Projector,
    http_header::{ArrayKey, Header, Prefix},
    media, prompt,
};
use crate::{
    ModelError,
    prompt::{Message, PreparedWire, Prompt, PromptCursor, WireFormat},
};
use maka_agent_facts::language::Language;
use maka_capabilities::http;
use maka_provider_protocol::{
    chat_completions::request::{self, PromptOptions},
    json_stream::JsonChunks,
};
use serde_json::Value;
use std::collections::VecDeque;

pub(super) struct ChatMessages {
    cursor: Box<dyn PromptCursor>,
    projector: Option<Projector>,
    pending: VecDeque<Message>,
    language: Language,
}
impl ChatMessages {
    pub(super) fn new(source: &Prompt, language: Language) -> Self {
        Self {
            cursor: source.open(),
            projector: Some(Projector::new(language)),
            pending: VecDeque::new(),
            language,
        }
    }
    pub(super) async fn next(&mut self) -> Result<Option<Message>, ModelError> {
        loop {
            if let Some(message) = self.pending.pop_front() {
                return Ok(Some(message));
            }
            let Some(projector) = &mut self.projector else {
                return Ok(None);
            };
            match self.cursor.next().await? {
                Some(message) => {
                    let mut messages =
                        crate::prompt::notification_fallback(vec![message], self.language);
                    media::audio_fallback(&mut messages, self.language, false);
                    for message in messages {
                        self.pending.extend(projector.push(message));
                    }
                }
                None => self
                    .pending
                    .extend(self.projector.take().expect("active projector").finish()),
            }
        }
    }
}

pub(super) async fn validate(
    source: &Prompt,
    options: &PromptOptions,
    language: Language,
) -> Result<(), ModelError> {
    let mut messages = ChatMessages::new(source, language);
    while let Some(message) = messages.next().await? {
        let message = prompt::messages(vec![message])?;
        request::messages(&message, options).map_err(super::http::failure)?;
    }
    Ok(())
}

pub(super) fn chat(
    fields: Header,
    source: Prompt,
    options: PromptOptions,
    language: Language,
) -> http::RequestBody {
    if let Some(wire) = source.wire(WireFormat::ChatCompletions) {
        return prepared(fields, wire.clone(), ArrayKey::Messages);
    }
    struct State {
        fields: Option<Prefix>,
        messages: ChatMessages,
        options: PromptOptions,
        pending: VecDeque<Value>,
        current: Option<JsonChunks>,
        first: bool,
        finished: bool,
    }
    let state = State {
        fields: Some(fields.open(ArrayKey::Messages)),
        messages: ChatMessages::new(&source, language),
        options,
        pending: VecDeque::new(),
        current: None,
        first: true,
        finished: false,
    };
    let stream = futures_util::stream::try_unfold(state, |mut state| async move {
        loop {
            if state.finished {
                return Ok(None);
            }
            if let Some(fields) = &mut state.fields {
                if let Some(bytes) = fields.next() {
                    return Ok(Some((bytes, state)));
                }
                state.fields = None;
            }

            if let Some(current) = &mut state.current {
                if let Some(bytes) = current.next() {
                    return Ok(Some((http::Bytes::from(bytes), state)));
                }
                state.current = None;
            }
            if let Some(value) = state.pending.pop_front() {
                state.current = Some(JsonChunks::new(value));
                if !state.first {
                    return Ok(Some((http::Bytes::from_static(b","), state)));
                }
                state.first = false;
                continue;
            }
            match state
                .messages
                .next()
                .await
                .map_err(super::http::upload_error)?
            {
                Some(message) => {
                    let messages =
                        prompt::messages(vec![message]).map_err(super::http::upload_error)?;
                    state.pending.extend(
                        request::messages(&messages, &state.options).map_err(|error| {
                            super::http::upload_error(super::http::failure(error))
                        })?,
                    );
                }
                None => {
                    state.finished = true;
                    return Ok(Some((http::Bytes::from_static(b"]}"), state)));
                }
            }
        }
    });
    http::RequestBody::stream(stream)
}

/// Ordinary persisted history passes through without constructing Message or Value.
pub(super) fn prepared(fields: Header, wire: PreparedWire, key: ArrayKey) -> http::RequestBody {
    struct State {
        fields: Option<Prefix>,
        cursor: Box<dyn crate::prompt::WireCursor>,
        pending: Option<http::Bytes>,
        first: bool,
        finished: bool,
    }
    let state = State {
        fields: Some(fields.open(key)),
        cursor: wire.open(0),
        pending: None,
        first: true,
        finished: false,
    };
    http::RequestBody::stream(futures_util::stream::try_unfold(
        state,
        |mut state| async move {
            loop {
                if state.finished {
                    return Ok(None);
                }
                if let Some(bytes) = state.pending.take() {
                    return Ok(Some((bytes, state)));
                }
                if let Some(fields) = &mut state.fields {
                    if let Some(bytes) = fields.next() {
                        return Ok(Some((bytes, state)));
                    }
                    state.fields = None;
                }

                match state
                    .cursor
                    .next()
                    .await
                    .map_err(super::http::upload_error)?
                {
                    Some(chunk) => {
                        if chunk.bytes.is_empty() {
                            continue;
                        }
                        if chunk.item_start {
                            if !state.first {
                                state.pending = Some(chunk.bytes);
                                return Ok(Some((http::Bytes::from_static(b","), state)));
                            }
                            state.first = false;
                        }
                        return Ok(Some((chunk.bytes, state)));
                    }
                    None => {
                        state.finished = true;
                        return Ok(Some((http::Bytes::from_static(b"]}"), state)));
                    }
                }
            }
        },
    ))
}
