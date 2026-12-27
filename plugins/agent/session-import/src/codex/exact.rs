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

use crate::{
    Error, ExactPart, ExactRecord, ExactSink, ExactTranscript,
    access::ReadSource,
    exact::{
        content,
        lines::{Rows, unchanged},
    },
};
use maka_agent_facts::history_snapshot::HistoricalRole;
use maka_capabilities::filesystem::PinnedFile;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TurnKey {
    Foreign(String),
    Derived(u64),
}
#[derive(Default)]
struct Turns {
    current: Option<TurnKey>,
    order: Vec<TurnKey>,
    active: BTreeSet<TurnKey>,
    assistant_seen: bool,
    explicit: bool,
}
impl Turns {
    fn observe(&mut self, row: &Value, number: u64) -> Result<TurnKey, Error> {
        let payload = row.get("payload").unwrap_or(&Value::Null);
        let kind = payload.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "thread_rolled_back" {
            let count = payload
                .get("num_turns")
                .and_then(Value::as_u64)
                .ok_or(Error::Invalid("invalid Codex rollback count"))?;
            let keep = self
                .order
                .len()
                .saturating_sub(usize::try_from(count).unwrap_or(usize::MAX));
            for removed in self.order.drain(keep..) {
                self.active.remove(&removed);
            }
            self.current = None;
            self.explicit = false;
            self.assistant_seen = false;
        }
        let source_turn = source_turn_id(row)?;
        if let Some(turn) = source_turn {
            self.current = Some(TurnKey::Foreign(turn.into()));
            self.explicit = true;
            self.assistant_seen = false;
        } else if matches!(kind, "task_started" | "turn_started") {
            self.current = None;
            self.explicit = false;
            self.assistant_seen = false;
        }
        let category = category(row).map(|(_, category, _)| category);
        if !self.explicit && matches!(category, Some("user" | "context")) && self.assistant_seen {
            self.current = None;
            self.assistant_seen = false;
        }
        if category.is_none()
            && !matches!(
                kind,
                "task_started"
                    | "turn_started"
                    | "task_complete"
                    | "turn_complete"
                    | "turn_aborted"
            )
            && source_turn.is_none()
        {
            return Ok(self.current.clone().unwrap_or(TurnKey::Derived(number)));
        }
        let turn = self.current.get_or_insert(TurnKey::Derived(number)).clone();
        if category.is_some() && self.active.insert(turn.clone()) {
            self.order.push(turn.clone());
        }
        if matches!(category, Some("assistant" | "reasoning" | "tool")) {
            self.assistant_seen = true;
        }
        if matches!(kind, "task_complete" | "turn_complete" | "turn_aborted") {
            self.current = None;
            self.explicit = false;
            self.assistant_seen = false;
        }
        Ok(turn)
    }
}
fn source_turn_id(row: &Value) -> Result<Option<&str>, Error> {
    let payload = &row["payload"];
    if row["type"] == "turn_context"
        || (row["type"] == "event_msg"
            && matches!(
                payload["type"].as_str(),
                Some(
                    "task_started"
                        | "turn_started"
                        | "item_completed"
                        | "task_complete"
                        | "turn_complete"
                        | "turn_aborted"
                )
            ))
    {
        content::source_id(payload.get("turn_id"))
    } else {
        Ok(None)
    }
}
fn category(row: &Value) -> Option<(u8, &'static str, &Value)> {
    let payload = row.get("payload")?;
    let kind = payload.get("type")?.as_str()?;
    match row.get("type")?.as_str()? {
        "response_item" => match kind {
            "message" => match payload.get("role")?.as_str()? {
                "user" => Some((2, "user", payload)),
                "assistant" => Some((2, "assistant", payload)),
                "system" | "developer" => Some((2, "system", payload)),
                _ => None,
            },
            "reasoning" => Some((2, "reasoning", payload)),
            "function_call_output" if is_delegated_call_output(payload) => {
                Some((2, "context", payload))
            }
            "function_call"
            | "custom_tool_call"
            | "function_call_output"
            | "custom_tool_call_output" => Some((2, "tool", payload)),
            _ => None,
        },
        "event_msg" => match kind {
            "user_message" => Some((0, "user", payload)),
            "agent_message" => Some((0, "assistant", payload)),
            "agent_reasoning" | "agent_reasoning_raw_content" => Some((0, "reasoning", payload)),
            "item_completed" => {
                let item = payload.get("item")?;
                let category = match item.get("type")?.as_str()? {
                    "UserMessage" | "usermessage" | "user_message" => "user",
                    "AgentMessage" | "agentmessage" | "agent_message" | "Plan" | "plan" => {
                        "assistant"
                    }
                    "Reasoning" | "reasoning" => "reasoning",
                    _ => return None,
                };
                Some((1, category, item))
            }
            _ => None,
        },
        _ => None,
    }
}

pub async fn read(
    views: &(impl ReadSource + ?Sized),
    file: &PinnedFile,
    expected: &str,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    crate::transcript::identity(expected)?;
    let mut plan = Turns::default();
    let mut preferred = BTreeMap::<(TurnKey, String), Preference>::new();
    let mut cwd = None;
    let mut meta = super::MetaTracker::new(expected.to_owned());
    // Retained-turn real results keyed by call id with their source line number.
    let mut resolved = BTreeMap::<String, Vec<(TurnKey, u64)>>::new();
    let mut rows = Rows::new_zstd(file);
    while let Some(raw) = rows.next().await {
        if let Some(row) = raw.value {
            let turn = plan.observe(&row, raw.number)?;
            if row["type"] == "response_item" {
                let payload = &row["payload"];
                if payload["type"] == "custom_tool_call_output"
                    && !is_notification(payload)
                    && let Some(call) = payload["call_id"].as_str()
                {
                    resolved
                        .entry(call.to_owned())
                        .or_default()
                        .push((turn.clone(), raw.number));
                }
            }
            if row["type"] == "session_meta" {
                let payload = row
                    .get("payload")
                    .ok_or(Error::Invalid("Codex metadata payload is absent"))?;
                meta.observe(
                    payload.get("id").and_then(Value::as_str),
                    payload.get("session_id").and_then(Value::as_str),
                    payload.get("forked_from_id").and_then(Value::as_str),
                )?;
                if cwd.is_none() {
                    cwd = crate::transcript::source_cwd(
                        payload
                            .get("cwd")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    );
                }
            }
            if let Some((priority, category, item)) = category(&row)
                && !matches!(category, "tool" | "context")
            {
                let claims = if matches!(category, "user" | "system") {
                    let item = item.clone();
                    tokio::task::spawn_blocking(move || media_claims(&item)).await??
                } else {
                    MediaClaims::default()
                };
                let entry = preferred.entry((turn, category.into())).or_default();
                entry.observe(priority, claims);
            }
        }
    }
    let fingerprint = rows.finish().await?;
    if !meta.matched() {
        return Err(Error::Invalid("Codex session metadata is missing"));
    }
    validate_media_mirrors(&preferred, &plan.active)?;
    let mut turns = Turns::default();
    let mut turn_ordinals = BTreeMap::new();
    let mut last_ordinal = None;
    let mut calls = BTreeMap::new();
    let mut exec_calls = BTreeSet::<String>::new();
    // Notifications written before their call's result, waiting to join it.
    let mut pending = BTreeMap::<String, Vec<String>>::new();
    let mut rows = Rows::new_zstd(file);
    let mut title = None;
    let mut first_input: Option<(TurnKey, String)> = None;
    // The prompt of another chat names this one only if the user wrote nothing in it.
    let mut first_context: Option<String> = None;
    let mut readable = false;
    while let Some(raw) = rows.next().await {
        let mut messages = Vec::new();
        if let Some(row) = &raw.value {
            let turn = turns.observe(row, raw.number)?;
            if let Some((priority, category, item)) = category(row) {
                let retained = plan.active.contains(&turn);
                // A question without its event still comes before the events of later turns.
                let first = first_input.as_ref().is_none_or(|(first, _)| *first == turn);
                if title.is_none()
                    && first
                    && retained
                    && category == "user"
                    && row["type"] == "event_msg"
                {
                    title = typed(item).map(|text| crate::transcript::title(&text));
                }
                let preferred = matches!(category, "tool" | "context")
                    || preferred
                        .get(&(turn.clone(), category.into()))
                        .is_some_and(|entry| entry.priority == priority);
                if retained && preferred {
                    let id = content::source_id(item.get("client_id"))?
                        .or(content::source_id(item.get("id"))?);
                    let timestamp = content::timestamp(row.get("timestamp"), true)?;
                    let mut parts = Vec::new();
                    match category {
                        "user" | "system" => {
                            let role = if category == "user" {
                                HistoricalRole::User
                            } else {
                                HistoricalRole::System
                            };
                            if let Some(body) = item.get("content") {
                                for block in blocks(body) {
                                    parts.push((
                                        role,
                                        content::input(views, block, cwd.as_deref()).await?,
                                    ));
                                }
                            } else if let Some(text) = item.get("message").and_then(Value::as_str) {
                                parts.push((
                                    role,
                                    ExactPart::Input {
                                        content: text.to_owned().into(),
                                        media: vec![],
                                    },
                                ));
                            }
                            for field in ["images", "local_images", "audio", "local_audio"] {
                                if let Some(media) = item.get(field).filter(|v| !v.is_null()) {
                                    let media = media.as_array().ok_or(Error::Invalid(
                                        "Codex input media is not an array",
                                    ))?;
                                    for value in media {
                                        let block = if let Some(uri) = value.as_str() {
                                            if uri.starts_with("data:") {
                                                json!({"type":"input_image","image_url":uri})
                                            } else {
                                                json!({"type":"file","path":uri})
                                            }
                                        } else {
                                            value.clone()
                                        };
                                        parts.push((
                                            role,
                                            content::input(views, &block, cwd.as_deref()).await?,
                                        ));
                                    }
                                }
                            }
                            for (_, part) in &parts {
                                if category == "user"
                                    && first_input.is_none()
                                    && let ExactPart::Input { content, .. } = part
                                    && !content.text.trim().is_empty()
                                    && !added(&content.text)
                                    && !crate::synthetic::instructions(&content.text)
                                {
                                    first_input = Some((
                                        turn.clone(),
                                        crate::transcript::title(&content.text),
                                    ));
                                }
                            }
                        }
                        "assistant" => {
                            if row["type"] == "response_item" {
                                let body = item.get("content").and_then(Value::as_array).ok_or(
                                    Error::Invalid(
                                        "Codex response message content is not an array",
                                    ),
                                )?;
                                let mut text = String::new();
                                for block in body {
                                    match content::string(block, "type")? {
                                        "output_text" | "text" => {
                                            text.push_str(content::string(block, "text")?);
                                        }
                                        "refusal" => {
                                            text.push_str(content::string(block, "refusal")?);
                                        }
                                        "encrypted_content" => {
                                            content::validate_encrypted_content(block)?;
                                        }
                                        kind => {
                                            return Err(Error::Unsupported(format!(
                                                "Codex assistant response block {kind}"
                                            )));
                                        }
                                    }
                                }
                                parts.push((
                                    HistoricalRole::Assistant,
                                    content::text(&text, false, content::responses_options(item)?),
                                ));
                            } else if let Some(body) = item.get("content") {
                                for block in blocks(body) {
                                    let part = if let Some(text) = block.as_str() {
                                        Some(content::text(text, false, content::options(item)))
                                    } else {
                                        content::assistant(block, &mut calls, "codex")?
                                    };
                                    if let Some(part) = part {
                                        parts.push((HistoricalRole::Assistant, part));
                                    }
                                }
                            } else {
                                let text = item
                                    .get("message")
                                    .or_else(|| item.get("text"))
                                    .and_then(Value::as_str)
                                    .ok_or(Error::Invalid("Codex assistant text is absent"))?;
                                parts.push((
                                    HistoricalRole::Assistant,
                                    content::text(text, false, content::options(item)),
                                ));
                            }
                        }
                        "reasoning" => {
                            let body = item
                                .get("summary")
                                .or_else(|| item.get("summary_text"))
                                .or_else(|| item.get("content"))
                                .or_else(|| item.get("raw_content"))
                                .or_else(|| item.get("text"));
                            let options = if row["type"] == "response_item" {
                                content::responses_options(item)?
                            } else {
                                content::options(item)
                            };
                            let mut text = String::new();
                            if let Some(body) = body {
                                for block in blocks(body) {
                                    text.push_str(
                                        block
                                            .as_str()
                                            .or_else(|| block.get("text").and_then(Value::as_str))
                                            .ok_or_else(|| {
                                                Error::Unsupported(
                                                    "Codex non-text reasoning content".into(),
                                                )
                                            })?,
                                    );
                                }
                            } else if options.is_none() {
                                return Err(Error::Unsupported(
                                    "Codex reasoning has no readable content".into(),
                                ));
                            }
                            parts.push((
                                HistoricalRole::Assistant,
                                content::text(&text, true, options),
                            ));
                        }
                        "context" => {
                            // Codex delegated sub-threads inject parent prompts as
                            // `function_call_output` items with `id` + `name` (e.g.
                            // `codex_app` `create_thread` / `send_message_to_thread`) and
                            // no local `function_call` or `call_id`. Preserve them as
                            // context input rather than emitting an orphan ToolReturn.
                            let output = item
                                .get("output")
                                .filter(|value| !value.is_null())
                                .ok_or(Error::Invalid("Codex tool output is absent"))?;
                            for part in
                                delegated_output_parts(views, output, cwd.as_deref()).await?
                            {
                                if first_context.is_none()
                                    && let ExactPart::Input { content, .. } = &part
                                    && !content.text.trim().is_empty()
                                {
                                    first_context = Some(crate::transcript::title(&content.text));
                                }
                                parts.push((HistoricalRole::Context, part));
                            }
                        }
                        "tool" => match content::string(item, "type")? {
                            "function_call" | "custom_tool_call" => {
                                if item["name"] == "exec"
                                    && let Some(call) = item["call_id"].as_str()
                                {
                                    exec_calls.insert(call.to_owned());
                                }
                                if let Some(part) = content::assistant(item, &mut calls, "codex")? {
                                    parts.push((HistoricalRole::Assistant, part));
                                }
                            }
                            "function_call_output" | "custom_tool_call_output" => {
                                let call = content::string(item, "call_id")?;
                                if is_notification(item) && exec_calls.contains(call) {
                                    let text = content::string(item, "output")?.to_owned();
                                    let has_future_result =
                                        resolved.get(call).is_some_and(|hits| {
                                            hits.iter().any(|(result_turn, line)| {
                                                *line > raw.number
                                                    && plan.active.contains(result_turn)
                                            })
                                        });
                                    if calls.contains_key(call) && has_future_result {
                                        pending.entry(call.to_owned()).or_default().push(text);
                                    } else {
                                        parts.push((
                                            HistoricalRole::Context,
                                            ExactPart::Input {
                                                content: text.into(),
                                                media: vec![],
                                            },
                                        ));
                                    }
                                } else {
                                    let name = calls.remove(call).ok_or_else(|| {
                                        Error::Unsupported(format!(
                                            "Codex tool result has no original call {call}"
                                        ))
                                    })?;
                                    let mut output = item
                                        .get("output")
                                        .ok_or(Error::Invalid("Codex tool output is absent"))?
                                        .clone();
                                    if let Some(notes) = pending.remove(call) {
                                        output = with_notifications(output, notes)?;
                                    }
                                    parts.push((
                                        HistoricalRole::Tool,
                                        content::tool_result(
                                            views,
                                            call,
                                            name,
                                            &output,
                                            item.get("is_error")
                                                .and_then(Value::as_bool)
                                                .unwrap_or(false),
                                            cwd.as_deref(),
                                        )
                                        .await?,
                                    ));
                                }
                            }
                            _ => unreachable!(),
                        },
                        _ => unreachable!(),
                    }
                    let mut metadata = content::metadata(row);
                    metadata
                        .as_object_mut()
                        .expect("metadata is an object")
                        .insert(
                            "originalProviderRole".into(),
                            Value::String(
                                item.get("role")
                                    .and_then(Value::as_str)
                                    .unwrap_or(category)
                                    .into(),
                            ),
                        );
                    if !parts.is_empty() {
                        let ordinal = match turn_ordinals.entry(turn.clone()) {
                            std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                            std::collections::btree_map::Entry::Vacant(entry) => {
                                let ordinal = content::next_turn(last_ordinal)?;
                                last_ordinal = Some(ordinal);
                                *entry.insert(ordinal)
                            }
                        };
                        let source_turn = match &turn {
                            TurnKey::Foreign(id) => Some(id.as_str()),
                            TurnKey::Derived(_) => None,
                        };
                        messages = content::messages(
                            parts,
                            id,
                            source_turn,
                            ordinal,
                            timestamp,
                            &metadata,
                        );
                    }
                    readable |= !messages.is_empty();
                }
            } else if row["type"] == "response_item" && !is_skippable_response_item(row) {
                return Err(Error::Unsupported(format!(
                    "Codex response item {}",
                    row["payload"]["type"]
                )));
            }
        }
        sink.record(ExactRecord {
            raw_record: raw.raw_record,
            messages,
        })
        .await?;
    }
    unchanged(&fingerprint, rows.finish().await?)?;
    if !readable {
        return Err(Error::Invalid("source contains no readable conversation"));
    }
    Ok(ExactTranscript {
        source: maka_agent_facts::import::Source {
            adapter: "codex".into(),
            session_id: expected.into(),
        },
        cwd,
        title: title
            .or(first_input.map(|(_, text)| text))
            .or(first_context)
            .unwrap_or_else(|| expected.into()),
        fingerprint,
    })
}
fn is_skippable_response_item(row: &Value) -> bool {
    matches!(
        row.get("payload")
            .and_then(|payload| payload.get("type"))
            .and_then(Value::as_str),
        Some(
            "web_search_call"
                | "tool_search_call"
                | "tool_search_output"
                | "additional_tools"
                | "configuration_update"
                | "image_generation_call"
                | "agent_message"
                | "ghost_snapshot"
                | "compaction"
                | "compaction_summary"
        )
    )
}

fn is_delegated_call_output(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("function_call_output")
        && matches!(item.get("call_id"), None | Some(Value::Null))
        && item
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| crate::transcript::identity(id).is_ok())
        && item
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| crate::transcript::identity(name).is_ok())
}

/// Codex code mode `notify()` writes an extra output that reuses the `exec`
/// call id. Unlike the call's real result, it carries the tool name.
fn is_notification(item: &Value) -> bool {
    item["type"] == "custom_tool_call_output"
        && item["name"] == "exec"
        && item["output"].is_string()
}

fn with_notifications(output: Value, notes: Vec<String>) -> Result<Value, Error> {
    let text = |text: String| json!({"type":"input_text","text":text});
    let mut blocks = match output {
        Value::Array(blocks) => blocks,
        Value::String(value) => vec![text(value)],
        value => vec![text(serde_json::to_string(&value)?)],
    };
    blocks.extend(notes.into_iter().map(text));
    Ok(Value::Array(blocks))
}

async fn delegated_output_parts(
    views: &(impl ReadSource + ?Sized),
    output: &Value,
    cwd: Option<&str>,
) -> Result<Vec<ExactPart>, Error> {
    match output {
        Value::String(text) => Ok(vec![ExactPart::Input {
            content: text.to_owned().into(),
            media: vec![],
        }]),
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for block in items {
                match block.get("type").and_then(Value::as_str) {
                    Some("output_text") => {
                        parts.push(ExactPart::Input {
                            content: content::string(block, "text")?.to_owned().into(),
                            media: vec![],
                        });
                    }
                    Some("encrypted_content") => {
                        content::validate_encrypted_content(block)?;
                    }
                    _ => {
                        parts.push(content::input(views, block, cwd).await?);
                    }
                }
            }
            Ok(parts)
        }
        value => Ok(vec![ExactPart::Input {
            content: serde_json::to_string(value)?.into(),
            media: vec![],
        }]),
    }
}

/// What the user typed. Codex keeps it in its own event, because the messages for the model also
/// carry the instructions and the environment that Codex adds.
fn typed(item: &Value) -> Option<String> {
    let text: String = blocks(item.get("message").or(item.get("content"))?)
        .into_iter()
        .filter_map(|block| block.as_str().or(block.get("text").and_then(Value::as_str)))
        .collect();
    (!text.trim().is_empty() && !crate::synthetic::instructions(&text)).then_some(text)
}

/// Codex writes these in the user's name in front of the first question. A question can begin
/// with the same words, so the text must also end like them.
fn added(text: &str) -> bool {
    let text = text.trim();
    [
        ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
        ("<environment_context>", "</environment_context>"),
        ("<recommended_plugins>", "</recommended_plugins>"),
        ("<user_instructions>", "</user_instructions>"),
    ]
    .iter()
    .any(|(start, end)| text.starts_with(start) && text.ends_with(end))
}

fn blocks(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(values) => values.iter().collect(),
        value => vec![value],
    }
}

#[derive(Default)]
struct MediaClaims {
    inline_images: BTreeMap<[u8; 32], usize>,
    local_image_paths: BTreeMap<[u8; 32], usize>,
    exact: BTreeMap<[u8; 32], usize>,
}

impl MediaClaims {
    fn merge(&mut self, other: &Self) {
        for (&digest, &count) in &other.inline_images {
            *self.inline_images.entry(digest).or_default() += count;
        }
        for (&digest, &count) in &other.local_image_paths {
            *self.local_image_paths.entry(digest).or_default() += count;
        }
        for (&digest, &count) in &other.exact {
            *self.exact.entry(digest).or_default() += count;
        }
    }
}

#[derive(Default)]
struct Preference {
    priority: u8,
    has_selected: bool,
    layers: [MediaClaims; 3],
}

impl Preference {
    fn observe(&mut self, priority: u8, claims: MediaClaims) {
        self.layers[usize::from(priority)].merge(&claims);
        if !self.has_selected || priority > self.priority {
            self.priority = priority;
            self.has_selected = true;
        }
    }
}

fn validate_media_mirrors(
    preferred: &BTreeMap<(TurnKey, String), Preference>,
    active: &BTreeSet<TurnKey>,
) -> Result<(), Error> {
    struct TurnSurplus {
        per_digest: BTreeMap<[u8; 32], usize>,
        budget: usize,
    }

    for category in ["user", "system"] {
        let mut surpluses: Vec<TurnSurplus> = Vec::new();
        let mut cross_turn_deficits: BTreeMap<[u8; 32], usize> = BTreeMap::new();

        for ((turn, cat), pref) in preferred {
            if cat != category || !active.contains(turn) || !pref.has_selected {
                continue;
            }
            let selected = &pref.layers[usize::from(pref.priority)];
            let mut max_paired_inline: BTreeMap<[u8; 32], usize> = BTreeMap::new();
            let mut max_turn_deficit: BTreeMap<[u8; 32], usize> = BTreeMap::new();
            let mut max_unmatched_local = 0usize;

            for mirror in &pref.layers[..usize::from(pref.priority)] {
                for (digest, &need) in &mirror.exact {
                    let have = selected.exact.get(digest).copied().unwrap_or(0);
                    if have < need {
                        return Err(Error::Unsupported(
                            "Codex message mirrors contain media absent from the selected full record"
                                .into(),
                        ));
                    }
                }
                let mut paired_in_layer = 0usize;
                for (digest, &need) in &mirror.inline_images {
                    let have = selected.inline_images.get(digest).copied().unwrap_or(0);
                    let matched = need.min(have);
                    paired_in_layer += matched;
                    let entry = max_paired_inline.entry(*digest).or_default();
                    *entry = (*entry).max(matched);
                    if need > have {
                        let deficit = max_turn_deficit.entry(*digest).or_default();
                        *deficit = (*deficit).max(need - have);
                    }
                }
                let mut unmatched_local = 0usize;
                for (digest, &need) in &mirror.local_image_paths {
                    let have = selected.local_image_paths.get(digest).copied().unwrap_or(0);
                    if need > have {
                        unmatched_local += need - have;
                    }
                }
                if unmatched_local > 0 {
                    // Codex embeds pasted/local images inline as `data:image/...` URIs in
                    // priority-2 `response_item` messages while lower-priority event mirrors
                    // retain ephemeral local file paths. Only inline images in this turn's
                    // priority-2 record not already paired in this mirror layer may cover them.
                    let total_selected_inline: usize = selected.inline_images.values().sum();
                    let free_in_layer = total_selected_inline.saturating_sub(paired_in_layer);
                    if pref.priority != 2 || free_in_layer < unmatched_local {
                        return Err(Error::Unsupported(
                            "Codex message mirrors contain media absent from the selected full record"
                                .into(),
                        ));
                    }
                    max_unmatched_local = max_unmatched_local.max(unmatched_local);
                }
            }

            for (digest, need) in max_turn_deficit {
                *cross_turn_deficits.entry(digest).or_default() += need;
            }

            let mut per_digest = BTreeMap::new();
            let mut total_unpaired = 0usize;
            for (digest, &have) in &selected.inline_images {
                let paired = max_paired_inline.get(digest).copied().unwrap_or(0);
                if have > paired {
                    let spare = have - paired;
                    per_digest.insert(*digest, spare);
                    total_unpaired += spare;
                }
            }
            let budget = total_unpaired.saturating_sub(max_unmatched_local);
            if budget > 0 {
                surpluses.push(TurnSurplus { per_digest, budget });
            }
        }

        // Satisfy cross-turn inline-image mirror shifts (e.g. migrated turn boundaries)
        // strictly from unpaired, uncommitted selected inline images of active turns
        // within the same category.
        for (digest, mut remaining) in cross_turn_deficits {
            for surplus in &mut surpluses {
                if remaining == 0 {
                    break;
                }
                if surplus.budget == 0 {
                    continue;
                }
                if let Some(avail) = surplus.per_digest.get_mut(&digest) {
                    let take = remaining.min(*avail).min(surplus.budget);
                    *avail -= take;
                    surplus.budget -= take;
                    remaining -= take;
                }
            }
            if remaining > 0 {
                return Err(Error::Unsupported(
                    "Codex message mirrors contain media absent from the selected full record"
                        .into(),
                ));
            }
        }
    }
    Ok(())
}

fn is_inline_image_data_uri(locator: &str) -> bool {
    locator
        .get(..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:image/"))
}

fn is_local_path_locator(locator: &str) -> bool {
    if locator
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return false;
    }
    match crate::exact::content::local_file_uri_path(locator) {
        Ok(Some(_)) => true,
        Ok(None) => !locator.contains("://"),
        Err(_) => false,
    }
}

fn media_claims(item: &Value) -> Result<MediaClaims, Error> {
    let mut claims = MediaClaims::default();
    let mut observe = |value: &Value, is_image_slot: bool| -> Result<(), Error> {
        let source = value.get("source").unwrap_or(value);
        let locator = value
            .as_str()
            .or_else(|| {
                value.get("image_url").and_then(|value| {
                    value
                        .as_str()
                        .or_else(|| value.get("url").and_then(Value::as_str))
                })
            })
            .or_else(|| source.get("url").and_then(Value::as_str))
            .or_else(|| value.get("path").and_then(Value::as_str))
            .or_else(|| value.get("image_path").and_then(Value::as_str));
        let mut hash = Sha256::new();
        enum Bucket {
            InlineImage,
            LocalImagePath,
            Exact,
        }
        let bucket = if let Some(locator) = locator {
            let normalized = crate::exact::content::canonical_media_locator(locator);
            hash.update(normalized.as_bytes());
            if is_image_slot && is_inline_image_data_uri(locator) {
                Bucket::InlineImage
            } else if is_image_slot && is_local_path_locator(locator) {
                Bucket::LocalImagePath
            } else {
                Bucket::Exact
            }
        } else if let Some(data) = source.get("data").and_then(Value::as_str) {
            let mime = source
                .get("media_type")
                .or_else(|| source.get("mime_type"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    Error::Unsupported("Codex mirrored media has no original MIME identity".into())
                })?;
            hash.update(b"data:");
            hash.update(mime.as_bytes());
            hash.update(b";base64,");
            hash.update(data.as_bytes());
            if is_image_slot
                && mime
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
            {
                Bucket::InlineImage
            } else {
                Bucket::Exact
            }
        } else {
            return Err(Error::Unsupported(
                "Codex mirrored media has no exact source identity".into(),
            ));
        };
        let digest: [u8; 32] = hash.finalize().into();
        match bucket {
            Bucket::InlineImage => *claims.inline_images.entry(digest).or_default() += 1,
            Bucket::LocalImagePath => *claims.local_image_paths.entry(digest).or_default() += 1,
            Bucket::Exact => *claims.exact.entry(digest).or_default() += 1,
        }
        Ok(())
    };
    for (field, is_image) in [
        ("images", true),
        ("local_images", true),
        ("audio", false),
        ("local_audio", false),
    ] {
        if let Some(values) = item.get(field).filter(|value| !value.is_null()) {
            for value in values
                .as_array()
                .ok_or(Error::Invalid("Codex source media is not an array"))?
            {
                observe(value, is_image)?;
            }
        }
    }
    if let Some(values) = item.get("content").and_then(Value::as_array) {
        for value in values {
            match value.get("type").and_then(Value::as_str) {
                Some("image" | "input_image" | "local_image" | "Image" | "LocalImage") => {
                    observe(value, true)?;
                }
                Some("audio" | "input_audio" | "Audio" | "document" | "file") => {
                    observe(value, false)?;
                }
                _ => {}
            }
        }
    }
    Ok(claims)
}
