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
    response::{self, Annotation, CallEntry, Envelope, TextSpan, ToolDelta, UrlCitation, Usage},
    tools::Tracker,
};
use crate::{
    Error, Result,
    output::{Event, Finish, ProviderError, ReasoningField, Stop, TextKind},
    sse,
};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Receiving,
    TransportEnded,
    Finished,
}
/// One lane owns prose lifecycle; reasoning and visible text cannot be active
/// simultaneously. Tool calls have their own identities and may overlap prose.
#[derive(Default)]
struct Prose {
    active: Option<TextKind>,
    visible: Vec<TextSpan<String>>,
    recorded_field: Option<ReasoningField>,
    pending_field: Option<ReasoningField>,
}
impl Prose {
    fn id(&self, kind: TextKind) -> String {
        match kind {
            TextKind::Text => self
                .visible
                .last()
                .expect("started visible text")
                .part
                .clone(),
            TextKind::Reasoning => "reasoning-0".into(),
        }
    }
    fn close(&mut self, events: &mut Vec<Event>) {
        if let Some(kind) = self.active.take() {
            events.push(Event::TextEnd {
                id: self.id(kind),
                kind,
                citations: vec![],
                extensions: None,
            });
        }
    }
    fn finish(&mut self, events: &mut Vec<Event>) {
        self.close(events);
        if let Some(field) = self.pending_field.take() {
            self.append(TextKind::Reasoning, String::new(), Some(field), events);
            self.close(events);
        }
    }
    fn append_reasoning(
        &mut self,
        text: String,
        field: Option<ReasoningField>,
        events: &mut Vec<Event>,
    ) {
        // Some gateways repeat an empty reasoning field on every content chunk.
        if text.is_empty() {
            if field == self.recorded_field {
                return;
            }
            if self.active == Some(TextKind::Text) {
                self.pending_field = field;
                return;
            }
        }
        self.recorded_field = field;
        self.pending_field = None;
        self.append(TextKind::Reasoning, text, field, events);
    }
    fn append(
        &mut self,
        kind: TextKind,
        text: String,
        reasoning_field: Option<ReasoningField>,
        events: &mut Vec<Event>,
    ) {
        if text.is_empty() && reasoning_field.is_none() {
            return;
        }
        if self.active != Some(kind) {
            self.close(events);
            self.active = Some(kind);
            if kind == TextKind::Text {
                self.visible.push(TextSpan {
                    part: format!("txt-{}", self.visible.len()),
                    end: self.visible.last().map_or(0, |span| span.end),
                });
            }
            events.push(Event::TextStart {
                id: self.id(kind),
                kind,
                extensions: None,
            });
        }
        if kind == TextKind::Text {
            self.visible.last_mut().expect("started visible text").end +=
                text.chars().count() as u64;
        }
        events.push(Event::TextDelta {
            reasoning_field,
            id: self.id(kind),
            kind,
            text,
            extensions: None,
        });
    }
}
fn provider_error(raw: &Value) -> Option<ProviderError> {
    let error = raw
        .get("error")
        .or_else(|| raw.pointer("/choices/0/error"))?;
    let message = error.get("message")?.as_str()?;
    let code = error.get("code");
    Some(ProviderError {
        message: Some(message.into()),
        kind: error.get("type").and_then(Value::as_str).map(Into::into),
        code: code.cloned(),
        // The stream began with 200, so gateways put the HTTP status in the code.
        status: code
            .and_then(Value::as_u64)
            .and_then(|code| u16::try_from(code).ok())
            .filter(|code| (400..600).contains(code)),
        retryable: None,
        data: json!({ "error": error }),
    })
}
/// Transport-independent Chat Completions decoding. Every incoming record is
/// parsed here, including error frames; hosts receive only native events.
pub struct Stream {
    decoder: sse::Decoder,
    namespace: String,
    raw: bool,
    observe_reasoning: bool,
    phase: Phase,
    metadata_emitted: bool,
    prose: Prose,
    pending_annotations: Vec<UrlCitation>,
    finish: Option<(Stop, Option<String>)>,
    usage: Option<Usage>,
    pending: Vec<(f64, ToolDelta)>,
    forwarded: HashSet<String>,
    reported: response::ReportedCalls,
    tools: Tracker,
}
impl Stream {
    pub fn new(namespace: String) -> Self {
        Self {
            decoder: Default::default(),
            namespace,
            raw: false,
            observe_reasoning: false,
            phase: Phase::Receiving,
            metadata_emitted: false,
            prose: Prose::default(),
            pending_annotations: Vec::new(),
            finish: None,
            usage: None,
            pending: vec![],
            forwarded: HashSet::new(),
            reported: Default::default(),
            tools: Tracker::default(),
        }
    }
    /// Preserve the carrier and explicit empty reasoning fields for replay.
    pub fn with_reasoning_observations(mut self, enabled: bool) -> Self {
        self.observe_reasoning = enabled;
        self
    }
    pub fn with_raw_records(mut self, enabled: bool) -> Self {
        self.raw = enabled;
        self
    }
    pub fn terminal(&self) -> bool {
        self.phase != Phase::Receiving
    }
    pub fn push(
        &mut self,
        bytes: &[u8],
        generate_id: &mut dyn FnMut() -> String,
    ) -> Result<Vec<Event>> {
        let mut events = vec![];
        if self.terminal() {
            return Ok(events);
        }
        for record in self.decoder.push(bytes)? {
            if record == "[DONE]" {
                self.phase = Phase::TransportEnded;
                break;
            }
            let raw: Value = match serde_json::from_str(&record) {
                Ok(value) => value,
                Err(error) => {
                    if self.raw {
                        events.push(Event::Raw(json!(record)));
                    }
                    self.finish = Some((Stop::Error, None));
                    events.push(Event::Error(Error::json(&record, error)));
                    continue;
                }
            };
            if self.raw {
                events.push(Event::Raw(raw.clone()));
            }
            // A normal chunk wins if a provider includes an unrelated error
            // extension. Otherwise a complete error envelope is a protocol event.
            // OpenRouter adds the error to the chunk that finishes with "error".
            let envelope = Envelope::parse(&raw, true);
            if envelope.as_ref().map_or(true, Envelope::failed)
                && let Some(error) = provider_error(&raw)
            {
                self.finish = Some((Stop::Error, None));
                let usage = response::decode::<Option<Usage>>(raw["usage"].clone())
                    .ok()
                    .flatten()
                    .or_else(|| self.usage.take())
                    .map(|usage| Box::new(usage.normalized()));
                events.push(Event::ProviderError { usage, error });
                continue;
            }
            let envelope = match envelope {
                Ok(value) => value,
                Err(error) => {
                    self.finish = Some((Stop::Error, None));
                    events.push(Event::Error(error));
                    continue;
                }
            };
            let timestamp = envelope.timestamp();
            if !self.metadata_emitted
                && (timestamp.is_some()
                    || envelope.id.as_ref().is_some_and(|v| !v.is_empty())
                    || envelope.model.as_ref().is_some_and(|v| !v.is_empty()))
            {
                events.push(Event::Response {
                    id: envelope.id,
                    model: envelope.model,
                    created_at_unix_seconds: timestamp,
                });
                self.metadata_emitted = true;
            }
            if let Some(usage) = envelope.usage {
                self.usage = Some(usage);
            }

            let Some(choice) = envelope.choices.into_iter().next() else {
                continue;
            };
            if let Some(reason) = choice.finish_reason {
                self.finish = Some((response::stop(Some(&reason)), Some(reason)));
            }
            let Some(delta) = choice.delta else {
                continue;
            };
            let reasoning = delta
                .reasoning_content
                .map(|text| (ReasoningField::Content, text))
                .or_else(|| {
                    delta
                        .reasoning
                        .map(|text| (ReasoningField::Reasoning, text))
                });
            if let Some((field, text)) = reasoning {
                self.prose.append_reasoning(
                    text,
                    self.observe_reasoning.then_some(field),
                    &mut events,
                );
            }
            for (kind, text) in delta.content.into_iter().flat_map(|v| v.text()) {
                self.prose.append(kind, text, None, &mut events);
            }
            for annotation in delta.annotations.into_iter().flatten() {
                if let Annotation::UrlCitation { url_citation } = annotation {
                    let visible_end = self.prose.visible.last().map_or(0, |span| span.end);
                    if url_citation.end_index.is_some_and(|end| end > visible_end) {
                        self.pending_annotations.push(url_citation);
                    } else {
                        let (source, anchor) =
                            url_citation.source(&self.prose.visible, generate_id);
                        events.push(Event::Source { source, anchor });
                    }
                }
            }
            if delta.tool_calls.as_ref().is_some_and(|v| !v.is_empty())
                && self.prose.active == Some(TextKind::Reasoning)
            {
                self.prose.close(&mut events);
            }
            for entry in delta.tool_calls.into_iter().flatten().chain(
                delta
                    .executed_tools
                    .into_iter()
                    .flatten()
                    .map(CallEntry::Server),
            ) {
                match entry {
                    CallEntry::Local(tool) => self.tool(tool, generate_id, &mut events)?,
                    CallEntry::Server(tool) => {
                        let (call, result) = self.reported.observe(tool);
                        events.extend(call.map(Event::ToolCall));
                        events.extend(result.map(Event::ToolResult));
                    }
                }
            }
        }
        Ok(events)
    }
    fn tool(
        &mut self,
        delta: ToolDelta,
        generate_id: &mut dyn FnMut() -> String,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(index) = delta
            .index
            .filter(|i| !self.forwarded.contains(&i.to_string()))
        else {
            events.extend(self.tools.push(&delta, &self.namespace, generate_id)?);
            return Ok(());
        };
        let position = if let Some(p) = self.pending.iter().position(|(i, _)| *i == index) {
            p
        } else {
            self.pending.push((
                index,
                ToolDelta {
                    index: Some(index),
                    ..Default::default()
                },
            ));
            self.pending.len() - 1
        };
        let pending = &mut self.pending[position].1;
        if pending.id.is_none() {
            pending.id = delta.id;
        }
        if pending.extra_content.is_none() {
            pending.extra_content = delta.extra_content;
        }
        pending
            .function
            .arguments
            .get_or_insert_with(String::new)
            .push_str(delta.function.arguments.as_deref().unwrap_or(""));
        if delta.function.name.is_some() {
            pending.function.name = delta.function.name;
            let (_, pending) = self.pending.remove(position);
            events.extend(self.tools.push(&pending, &self.namespace, generate_id)?);
            self.forwarded.insert(index.to_string());
        }
        Ok(())
    }
    pub fn finish(&mut self, generate_id: &mut dyn FnMut() -> String) -> Result<Vec<Event>> {
        if self.phase == Phase::Finished {
            return Ok(vec![]);
        }
        self.phase = Phase::Finished;
        let mut events = vec![];
        self.prose.finish(&mut events);
        for citation in self.pending_annotations.drain(..) {
            let (source, anchor) = citation.source(&self.prose.visible, generate_id);
            events.push(Event::Source { source, anchor });
        }
        for (_, pending) in self.pending.drain(..) {
            events.extend(self.tools.push(&pending, &self.namespace, generate_id)?);
        }
        events.extend(self.tools.finish());
        let (reason, raw_reason) = self.finish.take().unwrap_or_else(|| {
            events.push(Event::Error(Error::invalid(
                "Response stream ended without a finish reason.",
                Value::Null,
            )));
            (Stop::Error, None)
        });
        let extensions = response::extensions(self.usage.as_ref(), &self.namespace);
        let usage = self.usage.take().map(|usage| usage.normalized());
        events.push(
            if raw_reason.as_deref() == Some("model_context_window_exceeded") {
                Event::ProviderError {
                    usage: usage.map(Box::new),
                    error: ProviderError::context_window_filled(),
                }
            } else {
                Event::Finish(Finish {
                    reason,
                    raw_reason,
                    extensions,
                    usage,
                })
            },
        );
        Ok(events)
    }
}
