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
//! Policy-independent document vocabulary shared by live and frozen navigation.
use super::*;
use maka_agent_facts::{
    cells::CellEvent,
    executor::Output,
    input::MessageInput,
    model::ModelPart,
    tool_output::{DurableToolProjection, ProjectionPart},
};
use serde_json::Value;
mod external;
pub(super) use external::{prepared as external_prepared, returned as external_returned};

pub(crate) enum Rule<'a> {
    Admission,
    QueueSources,
    Model(&'a ModelPart),
    Returned {
        result: &'a ContentRef,
        receipt: Option<&'a maka_plugin_core::operation::RecoveryRef>,
    },
    Accepted(&'a ContentRef),
    External(&'a Output),
    ExternalPrepared {
        key: &'a maka_agent_facts::external_effects::ExternalEffectKey,
        descriptor: &'a ContentRef,
    },
    ExternalReturned(&'a ContentRef),
    ExternalObserved(&'a str),
    Cell(&'a CellEvent),
    Receipt(&'a maka_agent_facts::operation::RecordedOperationReply),
    Failure(&'a str),
    Compaction(&'a ContentRef),
}

/// Extract the user-visible display title from a tool display payload, if non-empty.
pub(crate) fn display_title(display: &maka_agent_facts::durable::ToolDisplay) -> Option<&str> {
    display
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Pure internal Cell state-machine bookkeeping events (and title-less display records)
/// carry no searchable user or tool content and are omitted from new Recall indexing.
pub(crate) fn is_omitted_cell_bookkeeping(fact: &Fact) -> bool {
    match fact {
        Fact::Cell {
            event:
                CellEvent::VmBound { .. }
                | CellEvent::LoadedToolsPublished { .. }
                | CellEvent::ChildAdmitted { .. }
                | CellEvent::ChildApprovalConsumed { .. }
                | CellEvent::ChildBound { .. }
                | CellEvent::ResultAccepted { .. }
                | CellEvent::FinalNotificationQueued { .. }
                | CellEvent::NotificationConsumed { .. },
        } => true,
        Fact::Cell {
            event: CellEvent::ChildDisplayRecorded { display, .. },
        } => display_title(display).is_none(),
        _ => false,
    }
}

/// Indexing rule for new Recall rows (v58+): omits pure internal Cell bookkeeping.
pub(crate) fn rule(fact: &Fact) -> Option<Rule<'_>> {
    if is_omitted_cell_bookkeeping(fact) {
        return None;
    }
    rule_for_existing_position(fact)
}

/// Projection rule for any already-persisted position (legacy pre-v58 snapshot positions,
/// pre-v58 Memory-evidenced historical rows, or new v58 coalesced positions).
pub(crate) fn rule_for_existing_position(fact: &Fact) -> Option<Rule<'_>> {
    Some(match fact {
        Fact::RunAdmitted { .. } => Rule::Admission,
        Fact::StepPrepared { .. }
        | Fact::ExternalTaskPrepared { .. }
        | Fact::ExternalSteering {
            event: maka_agent_facts::external_steering::ExternalSteeringEvent::Admitted { .. },
        } => Rule::QueueSources,
        Fact::ModelObserved { part, .. } => Rule::Model(part),
        Fact::LocalToolReturned { result, .. } => Rule::Returned {
            result,
            receipt: None,
        },
        Fact::HostToolResultRecorded {
            result, reference, ..
        } => Rule::Returned {
            result,
            receipt: Some(reference),
        },
        Fact::ToolResultAccepted { result, .. } => Rule::Accepted(result),
        Fact::ExternalTaskObserved { output, .. } => Rule::External(output),
        Fact::ExternalEffect {
            event:
                maka_agent_facts::external_effects::ExternalEffectEvent::Prepared { key, descriptor },
        } => Rule::ExternalPrepared { key, descriptor },
        Fact::ExternalEffect {
            event: maka_agent_facts::external_effects::ExternalEffectEvent::Returned { output, .. },
        } => Rule::ExternalReturned(output),
        Fact::ExternalEffect {
            event:
                maka_agent_facts::external_effects::ExternalEffectEvent::Observed {
                    observation, ..
                },
        } => Rule::ExternalObserved(maka_agent_facts::tool_output::ended_unknown_diagnostic(
            observation,
        )?),
        Fact::Cell { event } => Rule::Cell(event),
        Fact::OperationObserved { reply, .. } => Rule::Receipt(reply),
        Fact::ModelInterrupted { diagnostic, .. } => Rule::Failure(diagnostic),
        Fact::RunTerminated {
            diagnostic: Some(diagnostic),
            ..
        } => Rule::Failure(diagnostic),
        Fact::ContextCompacted { baseline } => Rule::Compaction(baseline),
        _ => return None,
    })
}
pub(crate) fn strings(value: &Value, out: &mut String) {
    let append = |out: &mut String, text: &str| {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(text);
    };
    match value {
        Value::String(s) => append(out, s),
        Value::Array(values) => {
            for value in values {
                strings(value, out)
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                append(out, key);
                strings(value, out)
            }
        }
        Value::Bool(_) | Value::Number(_) => append(out, &value.to_string()),
        Value::Null => {}
    }
}
pub(crate) fn json_text(value: &Value) -> String {
    let mut text = String::new();
    strings(value, &mut text);
    text
}
pub(crate) fn cell_text(content: Vec<maka_agent_facts::cells::CellOutput>) -> String {
    content
        .into_iter()
        .filter_map(|part| match part {
            maka_agent_facts::cells::CellOutput::Text { text } => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub(crate) fn field(message: &mut Message, field: Field, text: &str, internal: bool) {
    append_field(
        &mut message.body,
        &mut message.fields,
        field,
        text,
        internal,
    );
}

fn append_field(
    body: &mut String,
    fields: &mut Vec<FieldSpan>,
    field: Field,
    text: &str,
    internal: bool,
) {
    if !body.is_empty() {
        body.push('\n');
    }
    let start = body.len();
    body.push_str(text);
    fields.push(FieldSpan {
        field,
        start,
        end: body.len(),
        internal,
    });
}

pub(super) fn public_fields(
    body: &str,
    fields: &[FieldSpan],
) -> Result<Option<(String, Vec<FieldSpan>)>, StoreError> {
    if fields.iter().all(FieldSpan::is_public) {
        return Ok(None);
    }
    let mut public_body = String::new();
    let mut public_fields = Vec::new();
    for span in fields.iter().filter(|span| span.is_public()) {
        let text = body.get(span.start..span.end).ok_or_else(|| {
            invalid("Recall source field span corrupt; explicit rebuild required")
        })?;
        append_field(
            &mut public_body,
            &mut public_fields,
            span.field,
            text,
            false,
        );
    }
    Ok(Some((public_body, public_fields)))
}

pub fn is_manage_memory_tool_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed == "ManageMemory"
        || trimmed == "manageMemory"
        || trimmed.ends_with("/ManageMemory")
        || trimmed.ends_with("__ManageMemory")
        || trimmed.ends_with(":ManageMemory")
}

pub fn is_manage_memory_json(value: &Value) -> bool {
    let matches_shape = |v: &Value| {
        v.get("ok").and_then(Value::as_bool).is_some()
            && v.get("counts")
                .and_then(|c| c.get("maxPinned"))
                .and_then(Value::as_u64)
                .is_some()
    };
    if matches_shape(value) {
        return true;
    }
    value
        .pointer("/receipt/outcome/result/value")
        .is_some_and(matches_shape)
}

pub(in crate::recall) fn is_manage_memory_diagnostic(text: &str) -> bool {
    text.contains("Current pinned: [")
}

pub(in crate::recall) fn is_manage_memory_result_text(text: &str) -> bool {
    let trimmed = text.trim();
    if is_manage_memory_diagnostic(trimmed) {
        return true;
    }
    trimmed.starts_with('{')
        && serde_json::from_str::<Value>(trimmed).is_ok_and(|value| is_manage_memory_json(&value))
}

pub fn is_manage_memory_operation_reply(
    reply: &maka_plugin_core::operation::OperationReply,
) -> bool {
    use maka_agent_facts::operation::{OperationDisplay, display_outcome};
    use maka_plugin_core::operation::OperationResult;
    match display_outcome(reply) {
        OperationDisplay::Result(OperationResult::Success { value }) => {
            is_manage_memory_json(value)
        }
        OperationDisplay::Result(OperationResult::Failure { diagnostic }) => {
            is_manage_memory_diagnostic(diagnostic)
        }
        OperationDisplay::Diagnostic(diagnostic) => is_manage_memory_diagnostic(diagnostic),
    }
}

pub fn strip_recall_memory_facts(text: &str) -> Option<String> {
    if !text.contains("Memory fact: ") && !text.contains("Continue facts with facts_after=") {
        return None;
    }
    let mut kept = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("Memory fact: ")
            || trimmed.starts_with("Continue facts with facts_after=")
        {
            continue;
        }
        if !kept.is_empty() {
            kept.push('\n');
        }
        kept.push_str(line);
    }
    Some(kept)
}

pub fn sanitize_recall_text_with_facts_json(text: &str, output_json: &Value) -> Option<String> {
    let facts = output_json.get("facts")?.as_array()?;
    if facts.is_empty() || output_json.get("passages").is_none() {
        return None;
    }
    let serialized_facts: Vec<String> = facts
        .iter()
        .filter_map(|f| serde_json::to_string(f).ok())
        .collect();
    let mut kept = String::with_capacity(text.len());
    let mut in_passages = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if !in_passages
            && (trimmed.starts_with("Ranked anchors (")
                || trimmed.starts_with("Session: ")
                || trimmed.starts_with("Continue older tool messages with tool_before="))
        {
            in_passages = true;
        }
        if !in_passages {
            if trimmed.starts_with("Memory fact: ")
                || trimmed.starts_with("Continue facts with facts_after=")
            {
                continue;
            }
            let raw = line.trim_end_matches('\r');
            if !raw.is_empty()
                && !trimmed.starts_with("Search complete: ")
                && serialized_facts.iter().any(|fact| fact.contains(raw))
            {
                continue;
            }
        }
        if !kept.is_empty() {
            kept.push('\n');
        }
        kept.push_str(line);
    }
    Some(kept)
}

pub(in crate::recall) fn sanitize_tool_result_text(text: &str) -> String {
    if is_manage_memory_result_text(text) {
        return String::new();
    }
    strip_recall_memory_facts(text).unwrap_or_else(|| text.to_owned())
}

pub(in crate::recall) fn projection_with_output(
    value: DurableToolProjection,
    output: &maka_agent_facts::tool_output::ToolOutput,
) -> String {
    if let (
        DurableToolProjection::Text { text },
        maka_agent_facts::tool_output::ToolOutput::Json(output_json),
    ) = (&value, output)
        && let Some(stripped) = sanitize_recall_text_with_facts_json(text, output_json)
    {
        return stripped;
    }
    projection(value)
}

pub(super) fn operation_search_text(reply: &maka_plugin_core::operation::OperationReply) -> String {
    use maka_agent_facts::operation::{OperationDisplay, display_outcome};
    use maka_plugin_core::operation::OperationResult;
    if is_manage_memory_operation_reply(reply) {
        return String::new();
    }
    match display_outcome(reply) {
        OperationDisplay::Result(OperationResult::Success { value }) => {
            if let Some(text) = value.as_str() {
                sanitize_tool_result_text(text)
            } else {
                sanitize_tool_result_text(&json_text(value))
            }
        }
        OperationDisplay::Result(OperationResult::Failure { diagnostic }) => {
            sanitize_tool_result_text(diagnostic)
        }
        OperationDisplay::Diagnostic(diagnostic) => sanitize_tool_result_text(diagnostic),
    }
}

pub(crate) fn projection(value: DurableToolProjection) -> String {
    match value {
        DurableToolProjection::Text { text } => sanitize_tool_result_text(&text),
        DurableToolProjection::Json { value } => {
            if is_manage_memory_json(&value) {
                return String::new();
            }
            let mut text = String::new();
            strings(&value, &mut text);
            sanitize_tool_result_text(&text)
        }
        DurableToolProjection::Content { parts } => {
            let joined = parts
                .into_iter()
                .filter_map(|p| match p {
                    ProjectionPart::Text { text } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            sanitize_tool_result_text(&joined)
        }
        DurableToolProjection::Failure => {
            maka_agent_facts::tool_output::DURABLE_TOOL_PROJECTION_FAILURE_MESSAGE.into()
        }
    }
}
pub(crate) fn input_message(
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    ordinal: u64,
    id: String,
    input: MessageInput,
    reference: ContentRef,
) -> Message {
    let mut body = input.display_text.unwrap_or(input.text);
    let display_bytes = body.len();
    for attachment in input.attachments.iter().flatten() {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&attachment_label(&attachment.name, attachment.bytes));
    }
    for directory in input.directory_references.iter().flatten() {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&directory_label(&directory.path));
    }
    Message {
        fact: fact.id,
        message_id: id,
        position: RowPosition {
            source_sequence: sequence,
            item_index: ordinal,
        },
        run: fact.run,
        turn_id: spec.turn_id.clone(),
        timestamp: u64::try_from(fact.at.0).expect("validated fact time"),
        role: Role::User,
        body,
        attachments: input.attachments.unwrap_or_default(),
        references: vec![reference],
        fields: vec![FieldSpan {
            field: Field::Body,
            start: 0,
            end: display_bytes,
            internal: false,
        }],
        origin: None,
    }
}

pub(crate) fn attachment_label(name: &str, bytes: u64) -> String {
    let size = if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1_048_576 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
    };
    format!("↳ {name} · {size}")
}
pub(crate) fn directory_label(path: &str) -> String {
    format!("▱ {path}")
}
