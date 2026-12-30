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
    Store,
    turn::{Event, Record},
    wire::{Caller, Text, ToolResponse, decode},
};
use crate::{Error, exact::rows::Row};
use maka_agent_facts::{artifact::content_digest, model::TextKind};
use maka_capabilities::filesystem::database::{Cell, Table};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredMessage {
    id: String,
    ts: u64,
    turn_id: Option<String>,
    #[serde(flatten)]
    body: StoredBody,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum StoredBody {
    User(Text),
    Assistant(Answer),
    ToolCall {
        tool_name: String,
        args: Value,
        step_id: Option<String>,
        #[serde(default, rename = "origin")]
        caller: Caller,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(flatten)]
        response: ToolResponse,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    text: String,
    thinking: Option<Thinking>,
    #[serde(default)]
    content_order: Vec<StepContent>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum StepContent {
    Thinking,
    Text,
    Tools,
}

#[derive(Deserialize)]
struct Thinking {
    text: String,
    parts: Option<Vec<ThinkingPart>>,
}

#[derive(Deserialize)]
struct ThinkingPart {
    text: String,
}

/// Versions before 0.1.11 have no such table.
const CHUNKS: &str = "session_message_chunks";

pub(super) const STORE: Store = Store {
    table: "session_messages",
    select: "SELECT * FROM session_messages WHERE session_id=?1 ORDER BY sequence",
    extra_table: CHUNKS,
    select_extra: "SELECT chunk.*,'sha256:'||payload.sha256 AS digest
                   FROM session_message_chunks AS chunk
                   JOIN session_message_payloads AS payload USING(session_id,sequence)
                   WHERE session_id=?1 ORDER BY sequence,chunk_index",
    read,
};

fn read(messages: &Table, chunks: &Table) -> Result<Vec<Record>, Error> {
    let chunked = join(chunks)?;
    let mut first_rows = HashMap::new();
    let mut records = Vec::with_capacity(messages.rows.len());
    for (index, row) in Row::all(messages).enumerate() {
        let json = match chunked.get(&row.integer("sequence")?) {
            Some(message) => message.json()?,
            None => row.text("record_json")?,
        };
        let record = decode::<StoredMessage>(json)?.into_record(index);
        first_rows.entry(record.turn.clone()).or_insert(index);
        records.push(record);
    }
    // 0.1 could append a message that belongs in the middle of its turn.
    records.sort_by_key(|record| (first_rows[&record.turn], record.at));
    Ok(records)
}

#[derive(Default)]
struct Chunked<'a> {
    digest: &'a str,
    data: Vec<u8>,
}

impl Chunked<'_> {
    fn json(&self) -> Result<&str, Error> {
        if content_digest(&self.data) != self.digest {
            return Err(Error::Invalid("a stored Maka 0.2 message is damaged"));
        }
        std::str::from_utf8(&self.data)
            .map_err(|_| Error::Invalid("a Maka 0.2 message is not UTF-8"))
    }
}

fn join(chunks: &Table) -> Result<HashMap<i64, Chunked<'_>>, Error> {
    let mut messages = HashMap::<_, Chunked>::new();
    for row in Row::all(chunks) {
        let Cell::Blob(data) = row.cell("data")? else {
            return Err(Error::Invalid("a Maka 0.2 message chunk is not binary"));
        };
        let message = messages.entry(row.integer("sequence")?).or_default();
        message.digest = row.text("digest")?;
        message.data.extend(data);
    }
    Ok(messages)
}

impl StoredMessage {
    fn into_record(self, row: usize) -> Record {
        let events = match self.body {
            StoredBody::User(text) => vec![Event::Prompted(text.into_prompt())],
            StoredBody::Assistant(answer) => answer.into_events(&self.id),
            StoredBody::ToolCall {
                tool_name,
                args,
                step_id,
                caller: Caller::Model,
            } => vec![Event::Called {
                step: step_id,
                call_id: self.id.clone(),
                name: tool_name,
                input: args,
                starts_recorded: false,
            }],
            StoredBody::ToolResult {
                tool_use_id,
                response,
            } => vec![Event::Returned {
                call_id: tool_use_id,
                result: response.into_result(),
            }],
            StoredBody::ToolCall { .. } | StoredBody::Other => Vec::new(),
        };
        Record {
            row,
            id: self.id,
            at: self.ts,
            turn: self.turn_id,
            events,
        }
    }
}

impl Answer {
    fn into_events(self, step: &str) -> Vec<Event> {
        let thought_before_calls = self.is_before_calls(StepContent::Thinking);
        let said_before_calls = self.is_before_calls(StepContent::Text);
        let thoughts = match self.thinking {
            Some(Thinking {
                parts: Some(parts), ..
            }) => parts.into_iter().map(|part| part.text).collect(),
            Some(Thinking { text, .. }) => vec![text],
            None => Vec::new(),
        };
        thoughts
            .into_iter()
            .map(|thought| (TextKind::Thinking, thought, thought_before_calls))
            .chain([(TextKind::Text, self.text, said_before_calls)])
            .map(|(kind, text, before_calls)| Event::Said {
                step: Some(step.into()),
                kind,
                text,
                before_calls,
            })
            .collect()
    }

    fn is_before_calls(&self, content: StepContent) -> bool {
        let place = |wanted| self.content_order.iter().position(|kind| *kind == wanted);
        match (place(content), place(StepContent::Tools)) {
            (Some(said), Some(called)) => said < called,
            _ => true,
        }
    }
}
