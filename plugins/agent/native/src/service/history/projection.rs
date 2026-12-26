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

use super::*;
use maka_agent_facts::{input::MessageInput, message::MessageOrigin, model::ToolInput};
use wire::{Chunk, HistoryField, Role, SourceField};

mod cells;

pub(super) enum Field {
    Text(TextBody),
    Json(Value),
    Content(ContentRef),
    Receipt(Box<maka_agent_facts::operation::RecordedOperationReply>),
    CellChildReceipt {
        cell: maka_agent_facts::cells::CellId,
        operation: uuid::Uuid,
        reply: Box<maka_agent_facts::operation::RecordedOperationReply>,
    },
    Imported {
        reference: ContentRef,
        selectors: Vec<String>,
        returned: bool,
    },
}
pub(super) enum Body {
    Text(TextBody),
    Field(SourceField),
    Empty,
}
pub(super) struct Row {
    pub chunk: Chunk,
    pub visible: bool,
    pub continuation: Option<wire::HistoryRowAddress>,
    pub body: Body,
    pub fields: Vec<(SourceField, Field)>,
}
pub(super) fn visible(fact: &Fact) -> bool {
    use maka_agent_facts::cells::CellEvent;
    match fact {
        Fact::Cell {
            event:
                CellEvent::ChildPrepared { .. }
                | CellEvent::ChildRejected { .. }
                | CellEvent::ChildResultRecorded { .. }
                | CellEvent::LocalChildReturned { .. },
        } => true,
        Fact::Cell {
            event: CellEvent::ChildObserved { reply, .. },
        } => maka_agent_facts::operation::recorded_settlement(reply).is_some(),
        Fact::OperationObserved { reply, .. } => {
            maka_agent_facts::operation::recorded_settlement(reply).is_some()
        }
        Fact::Cell { .. } | Fact::ModelInterrupted { .. } => false,
        Fact::ExternalTaskObserved {
            output:
                maka_agent_facts::executor::Output::TurnUsage { .. }
                | maka_agent_facts::executor::Output::ContextUsage(_)
                | maka_agent_facts::executor::Output::SessionTitle { .. },
            ..
        } => false,
        Fact::ExternalEffect { event } => {
            matches!(
                event,
                maka_agent_facts::external_effects::ExternalEffectEvent::Prepared { .. }
                    | maka_agent_facts::external_effects::ExternalEffectEvent::Returned { .. }
            ) || matches!(
                event,
                maka_agent_facts::external_effects::ExternalEffectEvent::Observed { observation, .. }
                    if maka_agent_facts::tool_output::ended_unknown_diagnostic(observation).is_some()
            )
        }
        _ => true,
    }
}
fn base(
    item: &HistoryItem,
    turn: &str,
    index: u64,
    role: Role,
    address: &wire::HistoryRowAddress,
) -> Result<Row, String> {
    let position = address.with_item_index(index);
    Ok(Row {
        visible: visible(&item.recorded.fact),
        continuation: None,
        chunk: Chunk {
            order: wire::HistoryOrder {
                path: vec![item.sequence],
                item_index: index,
            },
            position,
            model_part: None,
            source_citation: false,
            citation: None,
            citation_anchor: None,
            has_references: false,
            quotes: Vec::new(),
            recommendations: None,
            final_output: false,
            reply_info: None,
            final_answer: false,
            model: None,
            origin: None,
            compaction: None,
            timing: None,
            folded_work: None,
            work: None,
            field: HistoryField::Body,
            imported_turn: None,
            message_id: Some(item.recorded.id.to_string()),
            run_id: Some(item.recorded.run),
            turn_id: Some(turn.into()),
            timestamp: Some(
                item.recorded
                    .at
                    .0
                    .try_into()
                    .map_err(|_| "agent_history_timestamp_invalid")?,
            ),
            role,
            offset: 0,
            total_bytes: 0,
            text: String::new(),
            tool: None,
            attachments: Vec::new(),
        },
        body: Body::Empty,
        fields: Vec::new(),
    })
}
fn text(row: &mut Row, field: SourceField, body: TextBody) {
    row.body = Body::Text(body.clone());
    row.fields.push((field, Field::Text(body)));
}
pub(super) fn citation_body(chunk: &mut Chunk, mut citation: wire::HistoryCitation) -> String {
    // Metadata must fit even on a page containing just the first byte of a
    // source row. The complete label and URL remain in the paginated body.
    fn bound_label(label: &mut String) {
        label.truncate(label.floor_char_boundary(512));
    }
    chunk.source_citation = true;
    let body = match &mut citation {
        wire::HistoryCitation::Url { url, title } => {
            let body = title
                .as_ref()
                .map_or_else(|| url.clone(), |title| format!("[{title}]({url})"));
            // A prefix of a URL could point somewhere else.
            if url.len() > 8192 {
                return body;
            }
            if let Some(title) = title {
                bound_label(title);
            }
            body
        }
        wire::HistoryCitation::Document {
            title, filename, ..
        } => {
            let body = filename
                .as_ref()
                .map_or_else(|| title.clone(), |file| format!("{title} ({file})"));
            bound_label(title);
            if let Some(filename) = filename {
                bound_label(filename);
            }
            body
        }
    };
    chunk.citation = Some(citation);
    body
}
pub(super) const MAX_QUOTES: usize = 16;

pub(super) fn quotes(input: &[maka_agent_facts::input::QuoteRef]) -> Vec<wire::HistoryQuote> {
    fn json_char_len(ch: char) -> usize {
        match ch {
            '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        }
    }

    fn json_str_len(text: &str) -> usize {
        text.chars().map(json_char_len).sum()
    }

    fn prefix_bounded(text: &str, max_raw_bytes: usize, max_json_bytes: usize) -> (String, usize) {
        let mut raw = 0usize;
        let mut json = 0usize;
        for ch in text.chars() {
            let next_raw = raw + ch.len_utf8();
            let next_json = json + json_char_len(ch);
            if next_raw > max_raw_bytes || next_json > max_json_bytes {
                break;
            }
            raw = next_raw;
            json = next_json;
        }
        (text[..raw].to_owned(), json)
    }

    // Share one 28 KiB JSON-encoded payload budget across up to 16 quote
    // previews so worst-case control-character escaping stays below the 32 KiB
    // history frame limit while normal notes stay untruncated for kilobytes.
    const TOTAL_JSON_BUDGET: usize = 28 * 1024;
    const EXCERPT_RAW_LIMIT: usize = 256;
    const EXCERPT_JSON_LIMIT: usize = 1024;
    const LABEL_RAW_LIMIT: usize = 64;
    const LABEL_JSON_LIMIT: usize = 256;
    const FORWARDED_REF_JSON_LIMIT: usize = 72;

    let slice = &input[..input.len().min(MAX_QUOTES)];
    let mut used_json = 0usize;
    let mut items = Vec::with_capacity(slice.len());
    for quote in slice {
        let (text, text_json) = prefix_bounded(&quote.text, EXCERPT_RAW_LIMIT, EXCERPT_JSON_LIMIT);
        let truncated = text.len() < quote.text.len();
        used_json += text_json;
        let label = quote
            .transcript
            .as_ref()
            .map(|card| {
                used_json += FORWARDED_REF_JSON_LIMIT;
                card.source.session_name.as_str()
            })
            .or(quote.label.as_deref())
            .or_else(|| quote.source.as_ref().map(|s| s.session_name.as_str()))
            .map(|label| {
                let (bounded, label_json) =
                    prefix_bounded(label, LABEL_RAW_LIMIT, LABEL_JSON_LIMIT);
                used_json += label_json;
                bounded
            });
        let mut preview = wire::HistoryQuote {
            text,
            label,
            truncated,
            note: None,
            source_message_id: None,
            source_turn_id: None,
            source_session_id: None,
            forwarded: quote
                .transcript
                .as_ref()
                .map(|card| wire::HistoryTranscriptRef {
                    id: card.id,
                    count: card.items.len(),
                }),
        };
        // Never truncate an identity or drop just its session qualifier. Reserve
        // 512 bytes per quote (28 KiB / 16 minus excerpt and label), keys included.
        if quote.source_message_id.is_some() || quote.source_turn_id.is_some() {
            let session = quote.source.as_ref().map(|s| &s.session_id);
            let ids = [
                quote.source_message_id.as_ref(),
                quote.source_turn_id.as_ref(),
                session,
            ];
            let bytes: usize = ids
                .into_iter()
                .flatten()
                .map(|id| 24 + json_str_len(id))
                .sum();
            if bytes <= TOTAL_JSON_BUDGET / MAX_QUOTES - EXCERPT_JSON_LIMIT - LABEL_JSON_LIMIT {
                used_json += bytes;
                preview
                    .source_message_id
                    .clone_from(&quote.source_message_id);
                preview.source_turn_id.clone_from(&quote.source_turn_id);
                preview.source_session_id = session.cloned();
            }
        }
        items.push(preview);
    }

    // Water-fill the remaining JSON budget across all notes so short notes fit
    // in full and long notes share the leftover space fairly.
    let mut note_budgets = vec![0usize; items.len()];
    let mut pending: Vec<(usize, usize)> = slice
        .iter()
        .enumerate()
        .filter_map(|(i, q)| q.note.as_ref().map(|n| (i, json_str_len(n.as_str()))))
        .collect();
    pending.sort_by_key(|&(_, need)| need);
    let mut remaining = TOTAL_JSON_BUDGET.saturating_sub(used_json);
    for (pos, &(idx, need)) in pending.iter().enumerate() {
        let left = pending.len() - pos;
        let share = remaining / left;
        let grant = need.min(share);
        note_budgets[idx] = grant;
        remaining = remaining.saturating_sub(grant);
    }

    for (idx, item) in items.iter_mut().enumerate() {
        if let Some(note) = &slice[idx].note {
            let raw = note.as_str();
            let (preview, _) = prefix_bounded(raw, usize::MAX, note_budgets[idx]);
            item.note = Some(wire::HistoryNote {
                truncated: preview.len() < raw.len(),
                text: preview,
            });
        }
    }
    items
}

fn user(
    item: &HistoryItem,
    turn: &str,
    index: u64,
    message: UserInput,
    address: &wire::HistoryRowAddress,
) -> Result<Row, String> {
    let mut row = base(item, turn, index, Role::User, address)?;
    let content = message.content;
    row.chunk.message_id = Some(message.id);
    row.chunk.origin = message.origin;
    row.chunk.quotes = quotes(content.quotes.as_deref().unwrap_or_default());
    row.chunk.recommendations = content
        .turn_recommendations
        .as_ref()
        .filter(|rec| !rec.is_empty())
        .map(|rec| wire::HistoryTurnRecommendations {
            tools: rec.tools.iter().map(|tool| tool.name.clone()).collect(),
            skills: rec
                .skills
                .iter()
                .map(|skill| wire::HistoryRecommendedSkill {
                    reference: skill.reference.clone(),
                    name: skill.name.clone(),
                })
                .collect(),
        });
    let has_references = content
        .quotes
        .as_ref()
        .is_some_and(|value| !value.is_empty())
        || content
            .directory_references
            .as_ref()
            .is_some_and(|value| !value.is_empty())
        || content
            .inline_references
            .as_ref()
            .is_some_and(|value| !value.is_empty());
    input(
        &mut row,
        Field::Text(content.display_text.unwrap_or(content.text).into()),
        content.attachments.unwrap_or_default(),
        has_references,
    );
    Ok(row)
}
pub(super) fn input(
    row: &mut Row,
    body: Field,
    attachments: Vec<maka_agent_facts::attachment::AttachmentRef>,
    has_references: bool,
) {
    row.chunk.attachments = attachments;
    row.chunk.has_references = has_references;
    row.body = match &body {
        Field::Text(text) => Body::Text(text.clone()),
        _ => Body::Field(SourceField::Body),
    };
    row.fields.push((SourceField::Body, body));
}
fn apply_display(call: &mut wire::ToolCall, display: &ToolDisplay) {
    call.title = display
        .title
        .as_ref()
        .map(|title| Box::new(maka_agent_facts::display::Text::plain(title.clone())));
    call.presentation = display.presentation.as_deref().map(Into::into);
}

fn web_search_name(name: &str) -> bool {
    // Providers and gateways may qualify a tool, change its casing, or append a release date.
    let name = name.to_ascii_lowercase();
    let mut segments = name.rsplit(['.', ':', '/']).filter(|s| !s.is_empty());
    let leaf = segments.next().unwrap_or_default();
    let namespace = segments.next();
    if matches!(
        (namespace, leaf),
        (Some("web"), "run" | "search") | (Some("browser" | "google" | "bing"), "search")
    ) {
        return true;
    }
    let compact: String = leaf.chars().filter(|c| !matches!(c, '_' | '-')).collect();
    let stem = compact.trim_end_matches(|c: char| c.is_ascii_digit());
    if !matches!(compact.len() - stem.len(), 0 | 8) {
        return false;
    }
    matches!(
        stem,
        "websearch"
            | "websearchcall"
            | "websearchpreview"
            | "webrun"
            | "browsersearch"
            | "deepseekwebsearch"
            | "searchweb"
            | "searchtheweb"
            | "internetsearch"
            | "searchinternet"
            | "googlesearchretrieval"
            | "googlesearch"
            | "bingsearch"
    )
}

fn first_search_query(value: &Value) -> Option<&str> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim()),
        Value::Array(entries) => entries.iter().find_map(first_search_query),
        Value::Object(fields) => [
            "queries",
            "query",
            "q",
            "search_query",
            "searchQuery",
            "search_queries",
            "searchQueries",
            "search_terms",
            "searchTerms",
            "keywords",
        ]
        .iter()
        .filter_map(|k| fields.get(*k))
        .find_map(first_search_query),
        _ => None,
    }
}

fn apply_provider_search(call: &mut wire::ToolCall, state: &maka_agent_state::fold::Tool) {
    let recorded = &state.call;
    if !recorded.provider_executed
        || recorded
            .provider_options
            .as_ref()
            .and_then(|v| v.pointer("/anthropic/serverName"))
            .is_some()
    {
        return;
    }
    let result = state.provider_result.as_ref();
    let replay = result
        .and_then(|r| r.provider_options.as_ref())
        .and_then(|v| v.pointer("/openai/responsesReplay/fields/type"))
        .and_then(Value::as_str);
    let is_search = match replay {
        Some(kind) => kind == "web_search_call",
        None => web_search_name(&recorded.name),
    };
    if !is_search {
        return;
    }
    call.presentation = Some("provider.web_search".into());
    let action = result.map(|result| &result.output["action"]);
    let query = recorded
        .input
        .as_json()
        .filter(|input| input.is_object())
        .and_then(first_search_query)
        .or_else(|| action.and_then(first_search_query))
        .or_else(|| {
            result
                .filter(|r| r.output.is_object())
                .and_then(|r| first_search_query(&r.output))
        });
    call.title = query
        .and_then(maka_agent_facts::display::Text::single_line)
        .map(Box::new);
}

fn tool(row: &mut Row, id: String, name: Option<String>, is_error: Option<bool>) {
    row.chunk.tool = Some(wire::Tool {
        tool_use_id: id,
        call: name.map(|name| wire::ToolCall {
            ancestor_tool_use_ids: Vec::new(),
            origin: wire::ToolCallOrigin::Provider,
            presentation: None,
            position: row.chunk.position.clone(),
            name,
            title: None,
            pending: false,
            dispatched: false,
            external_target: None,
        }),
        result: is_error.map(|is_error| wire::ToolResult {
            settlement: None,
            position: row.chunk.position.clone(),
            is_error,
            image: false,
            images: 0,
            details: None,
        }),
    });
}

pub(super) struct RunProjection<'a> {
    pub source: &'a maka_agent_state::session_history::RunSource,
    pub executor: Option<&'a maka_agent_state::session_history::ExecutorTranscript>,
    pub final_attempt: Option<maka_agent_facts::durable::ModelAttemptId>,
    pub terminated: bool,
}

type RunViews = std::collections::BTreeMap<RunId, std::sync::Arc<maka_agent_state::fold::RunView>>;

pub(super) async fn forwarded_row(
    reader: &data::DataSource,
    item: &HistoryItem,
    address: &wire::HistoryRowAddress,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Row, String> {
    let run = item.recorded.run;
    let mut views = RunViews::new();
    let executor = match &item.recorded.fact {
        Fact::ModelObserved {
            attempt,
            part:
                ModelPart::Text {
                    text_kind: TextKind::Text,
                    text: body,
                    provider_options,
                },
            ..
        } => {
            if input_ordinal(address)? != 0
                || provider_options
                    .as_deref()
                    .and_then(maka_agent_facts::model::responses_message_phase)
                    == Some("commentary")
                || reader.final_attempt(run).await.map_err(|e| e.to_string())? != Some(*attempt)
            {
                return Err("agent_history_field_invalid".into());
            }
            let source = reader.run_source(run).await.map_err(|e| e.to_string())?;
            let mut row = base(
                item,
                source.spec.turn_id.as_str(),
                0,
                Role::Assistant,
                address,
            )?;
            row.chunk.final_output = true;
            text(&mut row, SourceField::Body, body.clone());
            return Ok(row);
        }
        Fact::RunAdmitted { .. }
        | Fact::StepPrepared { .. }
        | Fact::ExternalTaskPrepared { .. } => None,
        Fact::ExternalTaskObserved {
            output: maka_agent_facts::executor::Output::OutputDelta { .. },
            ..
        } => {
            let (view, transcript) = reader
                .executor_view(run, &mut Default::default())
                .await
                .map_err(|e| e.to_string())?;
            views.insert(run, view);
            Some(transcript)
        }
        _ => return Err("agent_history_field_invalid".into()),
    };
    let source = reader.run_source(run).await.map_err(|e| e.to_string())?;
    project(
        reader,
        item,
        address,
        &mut views,
        RunProjection {
            source: &source,
            executor: executor.as_deref(),
            final_attempt: None,
            terminated: false,
        },
        stop,
    )
    .await?
    .into_iter()
    .find(|row| row.chunk.position == *address)
    .ok_or_else(|| "agent_history_source_missing".into())
}

pub(super) async fn project(
    reader: &data::DataSource,
    item: &HistoryItem,
    address: &wire::HistoryRowAddress,
    views: &mut RunViews,
    run: RunProjection<'_>,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Vec<Row>, String> {
    match &item.recorded.fact {
        Fact::RunAdmitted { .. }
        | Fact::StepPrepared { .. }
        | Fact::ExternalTaskPrepared { .. } => {
            let turn = run.source.spec.turn_id.as_str();
            let ordinal = input_ordinal(address)?;
            let row = match read_input(reader, item, ordinal, Some(run.source)).await? {
                Some(HistoryInput::Message(message)) => {
                    user(item, turn, ordinal, *message, address)?
                }
                Some(HistoryInput::Code(source)) => {
                    let mut row = base(item, turn, ordinal, Role::User, address)?;
                    text(&mut row, SourceField::Body, source.into());
                    row
                }
                None => return Ok(Vec::new()),
            };
            Ok(vec![row])
        }
        Fact::ModelObserved { .. }
        | Fact::LocalToolReturned { .. }
        | Fact::HostToolResultRecorded { .. }
        | Fact::ToolResultAccepted { .. }
        | Fact::OperationObserved { .. } => project_model(reader, item, address, views, run).await,
        _ => project_activity(reader, item, address, views, run, stop).await,
    }
}

fn input_ordinal(address: &wire::HistoryRowAddress) -> Result<u64, String> {
    match address {
        wire::HistoryRowAddress::Live { item_index, .. }
        | wire::HistoryRowAddress::Snapshot { item_index, .. } => Ok(*item_index),
        wire::HistoryRowAddress::Imported { .. } => {
            Err("agent_history_canonical_address_invalid".into())
        }
    }
}

struct UserInput {
    content: MessageInput,
    id: String,
    origin: Option<MessageOrigin>,
}

enum HistoryInput {
    Message(Box<UserInput>),
    Code(String),
}

impl From<maka_agent_facts::message::RootSourceMessage> for HistoryInput {
    fn from(source: maka_agent_facts::message::RootSourceMessage) -> Self {
        Self::Message(Box::new(UserInput {
            content: source.message.content,
            id: source.message.message_id,
            origin: source.message.origin,
        }))
    }
}

pub(super) async fn input_quotes(
    reader: &data::DataSource,
    item: &HistoryItem,
    address: &wire::HistoryRowAddress,
) -> Result<Vec<maka_agent_facts::input::QuoteRef>, String> {
    if !matches!(
        item.recorded.fact,
        Fact::RunAdmitted { .. } | Fact::StepPrepared { .. } | Fact::ExternalTaskPrepared { .. }
    ) {
        return Err("agent_history_source_missing".into());
    }
    match read_input(reader, item, input_ordinal(address)?, None).await? {
        Some(HistoryInput::Message(message)) => Ok(message.content.quotes.unwrap_or_default()),
        _ => Err("agent_history_source_missing".into()),
    }
}

async fn read_input(
    reader: &data::DataSource,
    item: &HistoryItem,
    ordinal: u64,
    cached: Option<&maka_agent_state::session_history::RunSource>,
) -> Result<Option<HistoryInput>, String> {
    if let Some(message) = data::input(reader, item.sequence, ordinal).await? {
        return Ok(Some(message.into()));
    }
    let index = usize::try_from(ordinal).map_err(|_| "agent_history_ordinal_invalid")?;
    match &item.recorded.fact {
        Fact::RunAdmitted { .. } => {
            let loaded;
            let source = match cached {
                Some(source) => source,
                None => {
                    loaded = reader
                        .run_source(item.recorded.run)
                        .await
                        .map_err(|e| e.to_string())?;
                    &loaded
                }
            };
            let input: RunInput =
                data::content(reader, item.recorded.run, &source.spec.input).await?;
            Ok(match input {
                RunInput::Message {
                    content,
                    source_messages,
                    ..
                } if source_messages.is_empty() && index == 0 => {
                    let id = match &source.spec.trigger {
                        Trigger::Message { message_id } => message_id.clone(),
                        _ => item.recorded.id.to_string(),
                    };
                    Some(HistoryInput::Message(Box::new(UserInput {
                        content,
                        id,
                        origin: None,
                    })))
                }
                RunInput::Message {
                    source_messages, ..
                } => source_messages.into_iter().nth(index).map(Into::into),
                RunInput::Code { source } if index == 0 => Some(HistoryInput::Code(source)),
                _ => None,
            })
        }
        Fact::StepPrepared { step, .. } => {
            let request = reader
                .request(item.recorded.run, *step)
                .await
                .map_err(|e| e.to_string())?;
            let Some(reference) = request.steering.get(index) else {
                return Ok(None);
            };
            let source: maka_agent_facts::message::RootSourceMessage =
                data::content(reader, item.recorded.run, reference).await?;
            Ok(Some(source.into()))
        }
        _ => Ok(None),
    }
}

async fn project_model(
    reader: &data::DataSource,
    item: &HistoryItem,
    address: &wire::HistoryRowAddress,
    views: &mut RunViews,
    run: RunProjection<'_>,
) -> Result<Vec<Row>, String> {
    let RunProjection {
        source,
        final_attempt,
        terminated,
        ..
    } = run;
    let turn = source.spec.turn_id.as_str();
    let mut result = Vec::new();
    match &item.recorded.fact {
        Fact::ModelObserved {
            attempt,
            index,
            part,
            ..
        } => {
            let mut row = base(item, turn, 0, Role::Assistant, address)?;
            row.chunk.model_part = Some(wire::ModelPartIdentity {
                step_id: item.scope.step.ok_or("agent_history_step_missing")?,
                attempt_id: *attempt,
                ordinal: *index,
            });
            row.chunk.message_id = Some(item.recorded.id.to_string());
            if let BackendSpec::Model { binding, .. } = &source.spec.backend {
                let reported_model_id = if let Some(step) = item.scope.step
                    && matches!(reader, data::DataSource::Live { .. })
                {
                    reader
                        .reported_model(item.recorded.run, step, *attempt)
                        .await
                        .map_err(|error| error.to_string())?
                } else {
                    if let std::collections::btree_map::Entry::Vacant(e) =
                        views.entry(item.recorded.run)
                    {
                        e.insert(std::sync::Arc::new(
                            reader
                                .view_at(item.recorded.run)
                                .await
                                .map_err(|error| error.to_string())?,
                        ));
                    }
                    let original = views[&item.recorded.run]
                        .attempts
                        .get(attempt)
                        .ok_or("agent_history_original_attempt_missing")?;
                    original
                        .closed
                        .as_ref()
                        .filter(|closed| {
                            closed.outcome == maka_agent_facts::accounting::Outcome::Success
                        })
                        .map(|closed| {
                            serde::Deserialize::deserialize(&closed.protocol)
                                .map(
                                    |protocol: maka_agent_facts::context::ModelClosureProtocol| {
                                        protocol.model
                                    },
                                )
                                .map_err(|error| error.to_string())
                        })
                        .transpose()?
                        .flatten()
                };
                row.chunk.model = Some(wire::HistoryModel::Native {
                    requested_model_id: binding.model.clone(),
                    reported_model_id,
                });
            }
            let final_output_part = match part {
                ModelPart::Text {
                    text_kind,
                    text: body,
                    provider_options,
                } => {
                    let phase = provider_options
                        .as_deref()
                        .and_then(maka_agent_facts::model::responses_message_phase);
                    row.chunk.final_answer =
                        *text_kind == TextKind::Text && phase == Some("final_answer");
                    row.chunk.field = if *text_kind == TextKind::Thinking {
                        HistoryField::Thinking
                    } else {
                        HistoryField::Body
                    };
                    let body = if *text_kind == TextKind::Thinking {
                        maka_presentation::reasoning_text(body, provider_options.as_deref())
                    } else {
                        body.clone()
                    };
                    let field = if *text_kind == TextKind::Thinking {
                        SourceField::Thinking
                    } else {
                        SourceField::Body
                    };
                    text(&mut row, field, body);
                    if let ModelPart::Text { text: original, .. } = part {
                        row.fields[0].1 = Field::Text(original.clone());
                    }
                    *text_kind == TextKind::Text && phase != Some("commentary")
                }
                ModelPart::Source { source, anchor } => {
                    use maka_agent_facts::model::ModelSource;
                    let citation = match source {
                        ModelSource::Url { url, title, .. } => wire::HistoryCitation::Url {
                            url: url.clone(),
                            title: title.clone(),
                        },
                        ModelSource::Document {
                            title,
                            filename,
                            provider_options,
                            ..
                        } => wire::HistoryCitation::Document {
                            title: title.clone(),
                            filename: filename.clone(),
                            document_index: provider_options
                                .as_ref()
                                .and_then(|v| v["anthropic"]["documentIndex"].as_u64()),
                        },
                    };
                    row.chunk.citation_anchor = *anchor;
                    let body = citation_body(&mut row.chunk, citation);
                    text(&mut row, SourceField::Body, body.into());
                    true
                }
                ModelPart::ToolCall { call } => {
                    row.chunk.role = Role::ToolCall;
                    tool(
                        &mut row,
                        super::super::delivery::tool_id(
                            item.recorded.run,
                            &ToolKey {
                                attempt: *attempt,
                                call: call.id.clone(),
                            },
                        ),
                        Some(call.name.clone()),
                        None,
                    );
                    row.fields
                        .push((SourceField::ToolName, Field::Text(call.name.clone().into())));
                    row.fields.push((
                        SourceField::Arguments,
                        match &call.input {
                            ToolInput::Json(value) => Field::Json(value.clone()),
                            ToolInput::InvalidJson { raw } => Field::Text(raw.clone().into()),
                        },
                    ));
                    false
                }
                ModelPart::ToolResult {
                    id,
                    output,
                    is_error,
                    ..
                } => {
                    row.chunk.role = Role::ToolResult;
                    tool(
                        &mut row,
                        super::super::delivery::tool_id(
                            item.recorded.run,
                            &ToolKey {
                                attempt: *attempt,
                                call: id.clone(),
                            },
                        ),
                        None,
                        Some(*is_error),
                    );
                    row.fields
                        .push((SourceField::Result, Field::Json(output.clone())));
                    false
                }
            };
            row.chunk.final_output = final_attempt == Some(*attempt) && final_output_part;
            if let ModelPart::ToolCall { call } = part {
                let key = ToolKey {
                    attempt: *attempt,
                    call: call.id.clone(),
                };
                let projected = reader
                    .projected_tool(item.recorded.run, key.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let state = if let Some(state) = projected.as_ref() {
                    Some(state)
                } else {
                    if let std::collections::btree_map::Entry::Vacant(e) =
                        views.entry(item.recorded.run)
                    {
                        e.insert(std::sync::Arc::new(
                            reader
                                .view_at(item.recorded.run)
                                .await
                                .map_err(|error| error.to_string())?,
                        ));
                    }
                    views[&item.recorded.run]
                        .tools
                        .get(&maka_agent_state::fold::tool_key(&key))
                };
                if let Some(state) = state
                    && let Some(call) = row.chunk.tool.as_mut().and_then(|tool| tool.call.as_mut())
                {
                    call.pending = !terminated && state.accepted.is_none();
                    call.dispatched = state.admitted;
                    if let Some(display) = state.decision.as_ref().map(ToolDecision::display) {
                        apply_display(call, display);
                    } else {
                        apply_provider_search(call, state);
                    }
                    if call.presentation.is_none()
                        && !state.call.provider_executed
                        && state.call.name == crate::owner::compaction::TOOL
                    {
                        call.presentation = Some("maka.agent.Builtin@1/CompactContext".into());
                    }
                }
            }
            result.push(row);
        }
        Fact::LocalToolReturned {
            tool: key,
            result: returned,
            is_error,
            ..
        }
        | Fact::HostToolResultRecorded {
            tool: key,
            result: returned,
            is_error,
            ..
        } => {
            let mut row = base(item, turn, 0, Role::ToolResult, address)?;
            tool(
                &mut row,
                super::super::delivery::tool_id(item.recorded.run, key),
                None,
                Some(*is_error),
            );
            if let Fact::LocalToolReturned { settlement, .. } = &item.recorded.fact {
                row.chunk
                    .tool
                    .as_mut()
                    .expect("tool result row")
                    .result
                    .as_mut()
                    .expect("tool result metadata")
                    .settlement = Some(*settlement);
            }
            if let Fact::HostToolResultRecorded { reference, .. } = &item.recorded.fact {
                row.fields.push((
                    SourceField::Receipt,
                    Field::Json(serde_json::to_value(reference).map_err(|e| e.to_string())?),
                ));
            }
            row.fields
                .push((SourceField::Result, Field::Content(returned.clone())));
            result.push(row);
        }
        Fact::ToolResultAccepted {
            tool: key,
            result: reference,
            outcome,
        } => {
            use maka_agent_facts::{cells::CellStatus, tool_call::ToolSettlement};
            let settlement = match outcome {
                AcceptedResult::Succeeded => ToolSettlement::Returned,
                AcceptedResult::Failed => ToolSettlement::Failed,
                AcceptedResult::Rejected => ToolSettlement::Rejected,
                AcceptedResult::ProviderOutcomeUnknown
                | AcceptedResult::OutcomeUnknown
                | AcceptedResult::RiskAdjudicated { .. } => ToolSettlement::Unknown,
                AcceptedResult::CellRecovered { cell } => {
                    if let std::collections::btree_map::Entry::Vacant(e) =
                        views.entry(item.recorded.run)
                    {
                        e.insert(std::sync::Arc::new(
                            reader
                                .view_at(item.recorded.run)
                                .await
                                .map_err(|error| error.to_string())?,
                        ));
                    }
                    match views[&item.recorded.run]
                        .cells
                        .get(cell)
                        .ok_or("agent_history_cell_missing")?
                        .status
                    {
                        CellStatus::Completed { .. } => ToolSettlement::Returned,
                        CellStatus::Interrupted { .. } => ToolSettlement::Failed,
                        CellStatus::Running => {
                            return Err("agent_history_cell_result_not_final".into());
                        }
                    }
                }
            };
            let mut row = base(item, turn, 0, Role::ToolResult, address)?;
            tool(
                &mut row,
                super::super::delivery::tool_id(item.recorded.run, key),
                None,
                Some(settlement != ToolSettlement::Returned),
            );
            row.chunk
                .tool
                .as_mut()
                .and_then(|tool| tool.result.as_mut())
                .expect("accepted tool result")
                .settlement = Some(settlement);
            row.fields
                .push((SourceField::Result, Field::Content(reference.clone())));
            result.push(row);
        }
        Fact::OperationObserved { tool: key, reply } => {
            let mut row = base(item, turn, 0, Role::ToolResult, address)?;
            let settlement = maka_agent_facts::operation::recorded_settlement(reply);
            tool(
                &mut row,
                super::super::delivery::tool_id(item.recorded.run, key),
                None,
                settlement
                    .map(|value| value != maka_agent_facts::tool_call::ToolSettlement::Returned),
            );
            if let Some(result) = row
                .chunk
                .tool
                .as_mut()
                .and_then(|tool| tool.result.as_mut())
            {
                result.settlement = settlement;
            }
            if settlement.is_some() {
                row.fields
                    .push((SourceField::Result, Field::Receipt(Box::new(reply.clone()))));
            }
            row.fields.push((
                SourceField::Receipt,
                Field::Receipt(Box::new(reply.clone())),
            ));
            result.push(row);
        }
        _ => unreachable!(),
    }
    Ok(result)
}

async fn project_activity(
    reader: &data::DataSource,
    item: &HistoryItem,
    address: &wire::HistoryRowAddress,
    views: &mut RunViews,
    run: RunProjection<'_>,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Vec<Row>, String> {
    let RunProjection {
        source,
        executor,
        terminated,
        ..
    } = run;
    let turn = source.spec.turn_id.as_str();
    let mut result = Vec::new();
    match &item.recorded.fact {
        Fact::ExternalEffect { event } => {
            use maka_agent_facts::external_effects::{
                ExternalEffectEvent, StoredExternalEffectDescriptor,
            };
            let key = event.key();
            if !matches!(
                event,
                ExternalEffectEvent::Prepared { .. } | ExternalEffectEvent::Returned { .. }
            ) && !matches!(
                event,
                ExternalEffectEvent::Observed { observation, .. }
                    if maka_agent_facts::tool_output::ended_unknown_diagnostic(observation).is_some()
            ) {
                return Ok(result);
            }
            if let std::collections::btree_map::Entry::Vacant(e) = views.entry(item.recorded.run) {
                e.insert(std::sync::Arc::new(
                    reader
                        .view_at(item.recorded.run)
                        .await
                        .map_err(|error| error.to_string())?,
                ));
            }
            let view = &views[&item.recorded.run];
            let state = view
                .external
                .as_ref()
                .filter(|external| external.task == key.task)
                .and_then(|external| external.effects.get(&key.operation))
                .ok_or("agent_history_external_effect_missing")?;
            let descriptor: StoredExternalEffectDescriptor =
                data::content(reader, item.recorded.run, &state.descriptor).await?;
            let id = maka_agent_facts::tool_call::tool_use_id(
                item.recorded.run,
                &descriptor.operation_id,
            );
            let mut row = match event {
                ExternalEffectEvent::Prepared { .. } => {
                    let mut row = base(item, turn, 0, Role::ToolCall, address)?;
                    tool(&mut row, id, Some(descriptor.name.clone()), None);
                    let call = row
                        .chunk
                        .tool
                        .as_mut()
                        .and_then(|tool| tool.call.as_mut())
                        .expect("external Host call");
                    call.origin = wire::ToolCallOrigin::HostSdk;
                    if let Some(display) = &state.display {
                        apply_display(call, display);
                    }
                    call.dispatched = state.admitted;
                    call.pending = view.terminal.is_none()
                        && state.returned.is_none()
                        && state.rejected.is_none()
                        && !state.ended_unknown();
                    row.fields
                        .push((SourceField::Arguments, Field::Json(descriptor.input)));
                    row
                }
                ExternalEffectEvent::Returned { output, .. } => {
                    let (is_error, settlement) =
                        super::stream::external_result_metadata(reader, item, output, stop).await?;
                    let mut row = base(item, turn, 0, Role::ToolResult, address)?;
                    tool(&mut row, id, None, Some(is_error));
                    row.chunk
                        .tool
                        .as_mut()
                        .and_then(|tool| tool.result.as_mut())
                        .expect("external Host return")
                        .settlement = Some(settlement);
                    row.fields
                        .push((SourceField::Result, Field::Content(output.clone())));
                    row
                }
                ExternalEffectEvent::Observed { observation, .. } => {
                    let diagnostic =
                        maka_agent_facts::tool_output::ended_unknown_diagnostic(observation)
                            .expect("selected ended-unknown external observation");
                    let mut row = base(item, turn, 0, Role::ToolResult, address)?;
                    tool(&mut row, id, None, Some(true));
                    row.chunk
                        .tool
                        .as_mut()
                        .and_then(|tool| tool.result.as_mut())
                        .expect("external Host observation")
                        .settlement = Some(maka_agent_facts::tool_call::ToolSettlement::Unknown);
                    row.fields.push((
                        SourceField::Result,
                        Field::Text(
                            maka_agent_facts::tool_output::ended_unknown_message(diagnostic).into(),
                        ),
                    ));
                    row
                }
                _ => unreachable!("selected external history event"),
            };
            row.fields
                .push((SourceField::ToolName, Field::Text(descriptor.name.into())));
            result.push(row);
        }
        Fact::ExternalTaskObserved { task, output, .. } => {
            use maka_agent_facts::executor::Output;
            let mut row = base(item, turn, 0, Role::Assistant, address)?;
            match output {
                Output::OutputDelta {
                    message_id,
                    text: body,
                }
                | Output::ThinkingDelta {
                    message_id,
                    text: body,
                } => {
                    let thinking = matches!(output, Output::ThinkingDelta { .. });
                    let message = executor
                        .and_then(|transcript| transcript.text(message_id, thinking))
                        .ok_or("agent_history_executor_text_missing")?;
                    row.chunk.message_id = Some(maka_agent_facts::executor::message_id(
                        item.recorded.run,
                        *task,
                        message_id,
                    ));
                    if item.sequence != message.sequence {
                        let mut first = address.clone();
                        match &mut first {
                            wire::HistoryRowAddress::Live { sequence, fact, .. }
                            | wire::HistoryRowAddress::Snapshot { sequence, fact, .. } => {
                                *sequence = message.sequence;
                                *fact = message.fact;
                            }
                            wire::HistoryRowAddress::Imported { .. } => unreachable!(),
                        }
                        row.continuation = Some(first);
                        row.visible = false;
                    }
                    if !thinking {
                        row.chunk.final_output = views[&item.recorded.run]
                            .external
                            .as_ref()
                            .filter(|external| external.task == *task)
                            .and_then(|external| external.closed.as_ref())
                            .and_then(|closed| closed.final_message.as_ref())
                            .is_some_and(|final_message| final_message.message_id == *message_id);
                    }
                    row.chunk.field = if thinking {
                        HistoryField::Thinking
                    } else {
                        HistoryField::Body
                    };
                    let body = if row.visible {
                        message.body.clone()
                    } else {
                        body.clone().into()
                    };
                    let field = if thinking {
                        SourceField::Thinking
                    } else {
                        SourceField::Body
                    };
                    text(&mut row, field, body);
                }
                Output::ToolStart {
                    tool_call_id,
                    name,
                    input,
                } => {
                    row.chunk.role = Role::ToolCall;
                    let id = super::super::delivery::executor_tool_id(
                        item.recorded.run,
                        *task,
                        tool_call_id,
                    );
                    tool(&mut row, id, Some(name.clone()), None);
                    if let Some(call) = row.chunk.tool.as_mut().and_then(|tool| tool.call.as_mut())
                    {
                        let (title, target) =
                            super::super::delivery::executor_tool_display(name, input);
                        call.origin = wire::ToolCallOrigin::Executor;
                        call.title = title.map(Box::new);
                        call.external_target = target.map(Box::new);
                    }
                    row.fields
                        .push((SourceField::ToolName, Field::Text(name.clone().into())));
                    row.fields
                        .push((SourceField::Arguments, Field::Json(input.clone())));
                }
                Output::ToolProgress {
                    tool_call_id,
                    text: body,
                }
                | Output::ToolResult {
                    tool_call_id,
                    text: body,
                    ..
                } => {
                    row.chunk.role = Role::ToolResult;
                    let id = super::super::delivery::executor_tool_id(
                        item.recorded.run,
                        *task,
                        tool_call_id,
                    );
                    let is_error = match output {
                        Output::ToolResult { is_error, .. } => Some(*is_error),
                        _ => None,
                    };
                    tool(&mut row, id, None, is_error);
                    if let Output::ToolResult { details, .. } = output
                        && let Some(result) = row
                            .chunk
                            .tool
                            .as_mut()
                            .and_then(|tool| tool.result.as_mut())
                    {
                        result.details = details.clone();
                    }
                    text(&mut row, SourceField::Result, body.clone().into());
                }
                Output::MessageStart { .. }
                | Output::MessageEnd { .. }
                | Output::ContextUsage(_)
                | Output::TurnUsage { .. }
                | Output::SessionTitle { .. } => return Ok(result),
            }
            result.push(row);
        }
        Fact::Cell { event } => {
            let projected;
            let cell = if !visible(&item.recorded.fact) {
                None
            } else if let Some(view) = views.get(&item.recorded.run) {
                view.cells.get(&event.cell())
            } else {
                projected = reader
                    .projected_cell(item.recorded.run, event.cell())
                    .await
                    .map_err(|error| error.to_string())?;
                match &projected {
                    Some(cell) => Some(cell),
                    None => {
                        let view = reader
                            .view_at(item.recorded.run)
                            .await
                            .map_err(|error| error.to_string())?;
                        views
                            .entry(item.recorded.run)
                            .or_insert_with(|| std::sync::Arc::new(view))
                            .cells
                            .get(&event.cell())
                    }
                }
            };
            result.push(cells::project(
                item, turn, address, event, cell, terminated,
            )?);
        }
        Fact::ContextCompacted { baseline } => {
            let compact: maka_agent_facts::context::CompactedContext =
                data::content(reader, item.recorded.run, baseline).await?;
            compact.validate().map_err(str::to_owned)?;
            let mut row = base(item, turn, 0, Role::Compaction, address)?;
            let duration_ms = reader
                .compaction_duration_ms(
                    item.recorded.run,
                    compact
                        .summary_origin
                        .map_or(item.recorded.run, |origin| origin.run),
                    compact.checkpoint.summary_step_id,
                    item.sequence,
                    Some(stop),
                )
                .await
                .map_err(|error| error.to_string())?;
            row.chunk.compaction = Some(wire::Compaction { duration_ms });
            if let maka_agent_facts::context::CheckpointContent::Text(summary) =
                compact.checkpoint.summary
            {
                row.body = Body::Text(summary.into());
            }
            row.fields
                .push((SourceField::Body, Field::Content(baseline.clone())));
            result.push(row);
        }
        Fact::ModelInterrupted { diagnostic, .. }
        | Fact::RunTerminated {
            diagnostic: Some(diagnostic),
            ..
        } => {
            let recovery = if matches!(
                item.recorded.fact,
                Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    ..
                }
            ) {
                reader
                    .recovery_failure_at(item)
                    .await
                    .map_err(|error| error.to_string())?
            } else {
                None
            };
            let mut row = base(item, turn, 0, Role::Failure, address)?;
            text(
                &mut row,
                SourceField::FailureMessage,
                recovery.unwrap_or_else(|| diagnostic.clone()).into(),
            );
            result.push(row);
        }
        _ => {}
    }
    Ok(result)
}

#[test]
fn quote_preview_never_detaches_a_message_from_its_session() {
    let mut quote: maka_agent_facts::input::QuoteRef = serde_json::from_value(serde_json::json!({
        "text": "excerpt",
        "sourceMessageId": "message",
        "sourceTurnId": "turn",
        "source": {
            "sessionId": "other",
            "sessionName": "Other",
            "capturedAt": 1,
            "truncated": false
        }
    }))
    .unwrap();
    let preview = serde_json::to_value(quotes(std::slice::from_ref(&quote))).unwrap();
    assert_eq!(preview[0]["sourceSessionId"], "other");
    assert_eq!(preview[0]["sourceMessageId"], "message");
    assert_eq!(preview[0]["sourceTurnId"], "turn");

    quote.source.as_mut().unwrap().session_id = "\x01".repeat(256);
    let preview = serde_json::to_value(quotes(&[quote])).unwrap();
    assert_eq!(preview[0]["text"], "excerpt");
    assert!(preview[0].get("sourceMessageId").is_none());
    assert!(preview[0].get("sourceTurnId").is_none());
    assert!(preview[0].get("sourceSessionId").is_none());
}
