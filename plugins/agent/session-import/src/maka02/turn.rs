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

use maka_agent_facts::{
    history_snapshot::HistoricalRole,
    input::MessageInput,
    model::{ModelPart, ModelToolCall, TextKind, ToolInput},
    tool_output::ToolOutput,
};
use serde_json::Value;
use std::collections::HashMap;

pub(super) struct Record {
    pub row: usize,
    pub id: String,
    pub at: u64,
    pub turn: Option<String>,
    pub events: Vec<Event>,
}

pub(super) enum Event {
    Prompted(Box<Prompt>),
    Said {
        step: Option<String>,
        kind: TextKind,
        text: String,
        /// 0.1 showed a step's text before its calls, in whatever order it stored them.
        before_calls: bool,
    },
    Called {
        step: Option<String>,
        call_id: String,
        name: String,
        input: Value,
    },
    Returned {
        call_id: String,
        result: ToolResult,
    },
}

pub(super) struct Prompt {
    pub from_user: bool,
    pub input: MessageInput,
    pub attachments: Vec<Attachment>,
}

pub(super) struct ToolResult {
    pub output: ToolOutput,
    pub is_error: bool,
    pub shown: Vec<Shown>,
}

pub(super) enum Shown {
    Text(String),
    Attachment(Attachment),
}

pub(super) struct Attachment {
    pub name: String,
    pub mime_type: String,
    pub artifact: Option<String>,
}

pub(super) struct Turn {
    pub id: Option<String>,
    pub rows: Vec<TurnRow>,
}

pub(super) struct TurnRow {
    pub row: usize,
    pub messages: Vec<Message>,
}

pub(super) struct Message {
    pub origin: Origin,
    pub body: Body,
}

#[derive(Clone)]
pub(super) struct Origin {
    position: usize,
    pub id: String,
    pub at: Option<u64>,
}

pub(super) enum Body {
    Prompt(Box<Prompt>),
    Assistant(Vec<ModelPart>),
    Returned {
        call_id: String,
        name: String,
        result: ToolResult,
    },
    Interrupted {
        call_id: String,
        name: String,
    },
}

impl Body {
    pub fn role(&self) -> HistoricalRole {
        match self {
            Self::Prompt(prompt) if prompt.from_user => HistoricalRole::User,
            Self::Prompt(_) => HistoricalRole::Context,
            Self::Assistant(_) => HistoricalRole::Assistant,
            Self::Returned { .. } | Self::Interrupted { .. } => HistoricalRole::Tool,
        }
    }
}

struct Builder {
    ordinal: usize,
    rows: Vec<TurnRow>,
    entries: Vec<Entry>,
    replies: Vec<Reply>,
    steps: HashMap<String, Step>,
    newest_calls: HashMap<String, CallPlace>,
}

enum Entry {
    Message(Box<Message>),
    Reply(usize),
}

#[derive(Clone, Copy)]
struct Step {
    first_reply: usize,
    last_reply: usize,
}

#[derive(Clone, Copy)]
struct CallPlace {
    reply: usize,
    call: usize,
}

struct Reply {
    origin: Origin,
    thoughts: Vec<ModelPart>,
    texts: Vec<ModelPart>,
    calls: Vec<Call>,
}

struct Call {
    call: ModelToolCall,
    outcome: Outcome,
}

enum Outcome {
    Missing,
    Returned(Origin, ToolResult),
}

impl Turn {
    pub fn group(records: Vec<Record>) -> Vec<Self> {
        let mut turns = Vec::new();
        let mut places = HashMap::new();
        for record in records {
            let place = *places.entry(record.turn.clone()).or_insert_with(|| {
                turns.push((record.turn.clone(), Builder::new(turns.len())));
                turns.len() - 1
            });
            turns[place].1.observe(record);
        }
        turns
            .into_iter()
            .map(|(id, builder)| Self {
                id,
                rows: builder.into_rows(),
            })
            .collect()
    }
}

impl Builder {
    fn new(ordinal: usize) -> Self {
        Self {
            ordinal,
            rows: Vec::new(),
            entries: Vec::new(),
            replies: Vec::new(),
            steps: HashMap::new(),
            newest_calls: HashMap::new(),
        }
    }

    fn observe(&mut self, record: Record) {
        let origin = Origin {
            position: self.rows.len(),
            id: record.id,
            at: Some(record.at),
        };
        self.rows.push(TurnRow {
            row: record.row,
            messages: Vec::new(),
        });
        for event in record.events {
            self.apply(origin.clone(), event);
        }
    }

    fn apply(&mut self, origin: Origin, event: Event) {
        match event {
            Event::Prompted(prompt) => {
                self.entries.push(Entry::Message(Box::new(Message {
                    origin,
                    body: Body::Prompt(prompt),
                })));
            }
            Event::Said { text, .. } if text.is_empty() => {}
            Event::Said {
                step,
                kind,
                text,
                before_calls,
            } => {
                let reply = match self.step(&step) {
                    Some(step) if before_calls => step.first_reply,
                    Some(step) if self.replies[step.last_reply].calls.is_empty() => step.last_reply,
                    _ => self.start_reply(step, origin),
                };
                self.replies[reply].say(kind, text);
            }
            Event::Called {
                step,
                call_id,
                name,
                input,
            } => {
                let reply = match self.step(&step) {
                    Some(step) => step.last_reply,
                    None => self.start_reply(step, origin),
                };
                let call = self.replies[reply].calls.len();
                let id = format!("maka02_{}_{reply}_{call}", self.ordinal);
                self.replies[reply].calls.push(Call::new(id, name, input));
                self.newest_calls.insert(call_id, CallPlace { reply, call });
            }
            Event::Returned { call_id, result } => {
                if let Some(place) = self.newest_calls.get(&call_id) {
                    self.replies[place.reply].calls[place.call].outcome =
                        Outcome::Returned(origin, result);
                }
            }
        }
    }

    fn step(&self, id: &Option<String>) -> Option<Step> {
        self.steps.get(id.as_ref()?).copied()
    }

    fn start_reply(&mut self, step: Option<String>, origin: Origin) -> usize {
        let place = self.replies.len();
        self.entries.push(Entry::Reply(place));
        self.replies.push(Reply {
            origin,
            thoughts: Vec::new(),
            texts: Vec::new(),
            calls: Vec::new(),
        });
        if let Some(step) = step {
            self.steps
                .entry(step)
                .or_insert(Step {
                    first_reply: place,
                    last_reply: place,
                })
                .last_reply = place;
        }
        place
    }

    fn into_rows(self) -> Vec<TurnRow> {
        let mut replies: Vec<_> = self.replies.into_iter().map(Reply::into_messages).collect();
        let mut rows = self.rows;
        let mut latest = 0;
        for entry in self.entries {
            let messages = match entry {
                Entry::Message(message) => vec![*message],
                Entry::Reply(place) => std::mem::take(&mut replies[place]),
            };
            for message in messages {
                latest = latest.max(message.origin.position);
                rows[latest].messages.push(message);
            }
        }
        rows
    }
}

impl Reply {
    fn say(&mut self, kind: TextKind, text: String) {
        match kind {
            TextKind::Thinking => &mut self.thoughts,
            TextKind::Text => &mut self.texts,
        }
        .push(text_part(kind, text));
    }

    fn into_messages(self) -> Vec<Message> {
        let mut parts = self.thoughts;
        parts.extend(self.texts);
        let mut results = Vec::with_capacity(self.calls.len());
        for Call { call, outcome } in self.calls {
            results.push(outcome.into_message(&call, self.origin.position));
            parts.push(ModelPart::ToolCall { call });
        }
        let mut messages = vec![Message {
            origin: self.origin,
            body: Body::Assistant(parts),
        }];
        messages.extend(results);
        messages
    }
}

impl Call {
    fn new(id: String, name: String, input: Value) -> Self {
        Self {
            call: ModelToolCall {
                id,
                name,
                input: ToolInput::Json(input),
                provider_options: None,
                provider_executed: false,
            },
            outcome: Outcome::Missing,
        }
    }
}

impl Outcome {
    fn into_message(self, call: &ModelToolCall, called_at: usize) -> Message {
        let (call_id, name) = (call.id.clone(), call.name.clone());
        match self {
            Self::Returned(origin, result) => Message {
                origin,
                body: Body::Returned {
                    call_id,
                    name,
                    result,
                },
            },
            Self::Missing => Message {
                origin: Origin {
                    position: called_at,
                    id: format!("interrupted:{call_id}"),
                    at: None,
                },
                body: Body::Interrupted { call_id, name },
            },
        }
    }
}

fn text_part(text_kind: TextKind, text: String) -> ModelPart {
    ModelPart::Text {
        text_kind,
        text: text.into(),
        provider_options: None,
    }
}
