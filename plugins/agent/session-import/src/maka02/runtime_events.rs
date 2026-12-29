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
use maka_agent_facts::model::TextKind;
use maka_capabilities::filesystem::database::Table;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeEvent {
    id: String,
    ts: u64,
    run_id: String,
    turn_id: String,
    role: Role,
    #[serde(default)]
    partial: bool,
    #[serde(default)]
    model_visibility: Visibility,
    #[serde(default, rename = "origin")]
    caller: Caller,
    content: Option<Content>,
    #[serde(default)]
    actions: Actions,
    #[serde(default)]
    refs: Refs,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    User,
    Model,
    #[serde(other)]
    Host,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    #[default]
    Visible,
    Hidden,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Content {
    InvocationOpened(Opening),
    Text(Text),
    Thinking {
        text: String,
    },
    FunctionCall {
        id: String,
        name: String,
        args: Value,
        #[serde(default)]
        provider_executed: bool,
    },
    FunctionResponse {
        id: String,
        #[serde(flatten)]
        response: ToolResponse,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Opening {
    source: OpeningSource,
    #[serde(default)]
    lineage: Lineage,
}

#[derive(Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum OpeningSource {
    Fresh,
    #[serde(other)]
    Continued,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lineage {
    parent_run_id: Option<String>,
    agent_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Actions {
    /// 0.2 sets it in a run that also records the start of each tool.
    runtime_protocol: Option<IgnoredAny>,
    tool_dispatch: Option<ToolDispatch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolDispatch {
    provider_tool_call_id: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Refs {
    provider_event_id: Option<String>,
    stored_message_id: Option<String>,
    step_id: Option<String>,
}

#[derive(Default)]
struct Run {
    shown: bool,
    records_starts: bool,
}

impl Opening {
    fn is_shown(&self) -> bool {
        self.lineage.parent_run_id.is_none()
            || (self.source != OpeningSource::Fresh && self.lineage.agent_id.is_none())
    }
}

pub(super) const OPENINGS: &str = "runtime_legacy_invocation_openings";

pub(super) const STORE: Store = Store {
    table: "runtime_events",
    select: "SELECT o.ordinal,e.* FROM runtime_session_event_ordinals o
             JOIN runtime_events e ON e.event_id=o.event_id
             WHERE o.session_id=?1 ORDER BY o.ordinal",
    extra_table: OPENINGS,
    select_extra: "SELECT * FROM runtime_legacy_invocation_openings
                   WHERE session_id=?1 ORDER BY opened_at,invocation_id",
    read,
};

fn read(events: &Table, legacy_openings: &Table) -> Result<Vec<Record>, Error> {
    let mut runs = HashMap::<String, Run>::new();
    for row in Row::all(legacy_openings) {
        let opening: Opening = decode(row.text("opening_json")?)?;
        runs.entry(row.text("run_id")?.into()).or_default().shown = opening.is_shown();
    }
    let events = Row::all(events)
        .map(|row| decode(row.text("payload_json")?))
        .collect::<Result<Vec<RuntimeEvent>, Error>>()?;
    for event in &events {
        let run = runs.entry(event.run_id.clone()).or_default();
        if let Some(Content::InvocationOpened(opening)) = &event.content {
            run.shown = opening.is_shown();
        }
        run.records_starts |= event.actions.runtime_protocol.is_some();
    }
    Ok(events
        .into_iter()
        .enumerate()
        .map(|(row, event)| {
            let run = &runs[&event.run_id];
            event.into_record(row, run)
        })
        .collect())
}

impl RuntimeEvent {
    fn into_record(self, row: usize, run: &Run) -> Record {
        // Providers use the ids of steps and calls again in another run.
        let in_run = |id: String| format!("{}/{id}", self.run_id);
        let is_converted = self.refs.provider_event_id.is_none();
        let step = (self.refs.provider_event_id).or(self.refs.stored_message_id);
        let said = |kind, text| Event::Said {
            step: step.map(in_run),
            kind,
            text,
            before_calls: is_converted,
        };
        let broke_off = self.model_visibility == Visibility::Hidden;
        let by_script = matches!(self.caller, Caller::CodeMode);
        let event = match (self.role, self.content) {
            _ if self.partial || !run.shown || by_script => None,
            (Role::User, Some(Content::Text(text))) => Some(Event::Prompted(text.into_prompt())),
            (Role::Model, Some(Content::Text(text))) if broke_off => {
                Some(Event::BrokeOff(text.into_reply()))
            }
            (Role::Model, Some(Content::Thinking { .. })) if broke_off => None,
            (Role::Model, Some(Content::Text(text))) => {
                Some(said(TextKind::Text, text.into_reply()))
            }
            (Role::Model, Some(Content::Thinking { text })) => Some(said(TextKind::Thinking, text)),
            (
                _,
                Some(Content::FunctionCall {
                    id,
                    name,
                    args,
                    provider_executed,
                }),
            ) => Some(Event::Called {
                step: self.refs.step_id.map(in_run),
                call_id: in_run(id),
                name,
                input: args,
                starts_recorded: run.records_starts && !provider_executed,
            }),
            (_, Some(Content::FunctionResponse { id, response })) => Some(Event::Returned {
                call_id: in_run(id),
                result: response.into_result(),
            }),
            _ => self.actions.tool_dispatch.map(|dispatch| Event::Started {
                call_id: in_run(dispatch.provider_tool_call_id),
            }),
        };
        Record {
            row,
            id: self.id,
            at: self.ts,
            turn: Some(self.turn_id),
            events: event.into_iter().collect(),
        }
    }
}
