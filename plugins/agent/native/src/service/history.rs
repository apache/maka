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

//! Bounded native reads of the state owner's canonical history. UI rows are
//! disposable values, never a second execution log or a recovery authority.
use crate::{contract as ui, owner::Owner};
use maka_agent_facts::{
    context::ModelPurpose,
    durable::*,
    input::RunInput,
    model::{ModelPart, TextKind, body::TextBody},
};
use maka_agent_ports::session::history as wire;
use maka_agent_state::session_history::{HistoryCut, HistoryItem, SessionHistory};
use maka_capabilities::call::Scope;
use serde::de::DeserializeOwned;
use serde_json::Value;

mod media;
mod navigation;
pub(super) use navigation::{landmarks, search};
mod data;
mod imported;
mod projection;
mod request_context;
mod session_source;
mod source;
mod stream;

pub(super) use request_context::read as request_context;

pub(crate) use media::{
    AttachmentReadMode, AttachmentReadOutcome, attachment_chunk, read_attachment_bytes,
    snapshot_attachment_image, snapshot_tool_image,
};
pub(super) use media::{attachment_descriptor, attachment_image, attachment_is_image, tool_image};
pub(crate) use source::snapshot_source;

pub(super) fn check_cancelled(scope: &Scope) -> Result<(), String> {
    if scope.cancellation.is_cancelled() {
        return Err("agent_observation_cancelled".into());
    }
    Ok(())
}
pub(super) async fn authorize(owner: &Owner, scope: &Scope, session: &str) -> Result<(), String> {
    owner.scoped_session(scope, session).await?;
    check_cancelled(scope)
}
pub(super) async fn open(
    owner: &Owner,
    scope: &Scope,
    session: &str,
) -> Result<SessionHistory, String> {
    authorize(owner, scope, session).await?;
    Ok(scoped_state(owner, scope)?.session_history(owner.run_owner(), session.to_owned()))
}
pub(crate) fn scoped_state(
    owner: &Owner,
    scope: &Scope,
) -> Result<maka_agent_state::Store, String> {
    let writer = match scope.identity.agent() {
        Some(execution) => {
            let custody = scope.work_custody().ok_or("agent_work_custody_required")?;
            owner
                .store
                .data_writer_for_work(custody.as_ref(), &execution.session_id)
        }
        None => owner.store.data_writer(),
    }
    .map_err(|error| error.to_string())?;
    owner
        .durable
        .with_data_writer(writer)
        .map_err(|error| error.to_string())
}

async fn cut(history: &SessionHistory, through: Option<u64>) -> Result<HistoryCut, String> {
    match through {
        Some(through) => history.capture_at(through).await,
        None => history.capture().await,
    }
    .map_err(|e| e.to_string())
}

fn room_position(position: wire::Position) -> Result<maka_agent_facts::room::RoomPosition, String> {
    use maka_agent_facts::room::RoomPosition;
    Ok(match position {
        wire::Position::Start => RoomPosition::Start,
        wire::Position::Tail => RoomPosition::Tail,
        wire::Position::Message { message_id } => RoomPosition::Message { message_id },
        wire::Position::BeforeMessage { message_id } => RoomPosition::Before { message_id },
        wire::Position::AfterMessage { message_id } => RoomPosition::After { message_id },
        wire::Position::AroundMessage { message_id } => RoomPosition::Around { message_id },
        _ => return Err("agent_cursor_invalid".into()),
    })
}

pub(crate) async fn read(
    owner: &Owner,
    scope: &Scope,
    input: ui::History,
) -> Result<ui::HistoryPage, String> {
    wire::Read {
        session_id: input.session_id.clone(),
        through: input.through,
        position: input.position.clone(),
        include_thinking: input.include_thinking,
    }
    .validate()
    .map_err(|e| e.to_string())?;
    if let Some(thought) = &input.thought {
        if thought.field != wire::HistoryField::Thinking {
            return Err("invalid execution request: invalid history read".into());
        }
        thought
            .validate(input.through, input.include_thinking)
            .map_err(|e| e.to_string())?;
    }
    if let Some(work_through) = input.work_through {
        const MAX: u64 = 9_007_199_254_740_991;
        if work_through > MAX || input.through.is_some_and(|through| work_through > through) {
            return Err("invalid execution request: invalid history read".into());
        }
    }
    if input.session_id.starts_with("maka://root/") {
        let member = owner.joined_room(&input.session_id, scope).await?;
        let page = owner
            .joined_history(member, room_position(input.position)?, input.through)
            .await?;
        check_cancelled(scope)?;
        return Ok(ui::HistoryPage::Room { page });
    }
    authorize(owner, scope, &input.session_id).await?;
    let state = scoped_state(owner, scope)?;
    let rooms = state.rooms(owner.run_owner());
    if rooms
        .exists(&input.session_id)
        .await
        .map_err(|error| error.to_string())?
    {
        let position = room_position(input.position)?;
        let page = rooms
            .page(input.session_id.clone(), input.through, position, 48)
            .await
            .map_err(|error| error.to_string())?;
        check_cancelled(scope)?;
        return Ok(ui::HistoryPage::Room { page: page.into() });
    }
    let history = state.session_history(owner.run_owner(), input.session_id.clone());
    let (baka_history, transcript_filter) = if input.view == wire::HistoryView::Chat {
        let baka_history = owner.has_baka_history(&input.session_id).await?;
        let filter = match owner
            .baka_chat_send_user_turns(&input.session_id, &scope.cancellation)
            .await?
        {
            Some(send_user_turns) => {
                maka_agent_state::session_history::source_tree::TranscriptFilter::BakaChat {
                    send_user_turns,
                }
            }
            None => maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
        };
        (baka_history, filter)
    } else {
        (
            false,
            maka_agent_state::session_history::source_tree::TranscriptFilter::All,
        )
    };
    let cut = cut(&history, input.through).await?;
    let page = window(
        scope,
        &history,
        &cut,
        &input,
        baka_history,
        transcript_filter,
    )
    .await?;
    check_cancelled(scope)?;
    Ok(page.into())
}

pub(super) async fn transcript(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistoryTranscriptRead,
) -> Result<ui::HistoryTranscriptPage, String> {
    use maka_agent_state::session_history::source_tree::{SourceItem, SourceTree};
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut)
        .await
        .map_err(|e| e.to_string())?;
    let item = tree
        .item(&input.position)
        .await
        .map_err(|e| e.to_string())?;
    let data = tree
        .source_for_path(input.position.path(), source::snapshot_id(&input.position))
        .await
        .map_err(|e| e.to_string())?;
    check_cancelled(scope)?;
    let quotes = match item {
        SourceItem::Canonical(item) => {
            projection::input_quotes(&data, &item, &input.position).await?
        }
        SourceItem::Imported {
            message,
            message_ordinal,
            part_ordinal,
        } => {
            let data::DataSource::Snapshot(snapshot) = &data else {
                return Err("agent_history_import_scope_invalid".into());
            };
            imported::input_quotes(
                snapshot,
                &message,
                message_ordinal,
                part_ordinal,
                &scope.cancellation,
            )
            .await?
        }
    };
    let quote = quotes
        .into_iter()
        .take(projection::MAX_QUOTES)
        .find(|quote| {
            quote
                .transcript
                .as_ref()
                .is_some_and(|card| card.id == input.transcript_id)
        })
        .ok_or("agent_history_source_missing")?;
    let page = tokio::task::spawn_blocking(move || transcript_page(quote, input.offset))
        .await
        .map_err(|error| error.to_string())??;
    authorize(owner, scope, &input.session_id).await?;
    Ok(page)
}

fn transcript_page(
    quote: maka_agent_facts::input::QuoteRef,
    offset: usize,
) -> Result<ui::HistoryTranscriptPage, String> {
    const PAGE_BYTES: usize = 28 * 1024;
    let json = serde_json::to_string(&quote).map_err(|e| e.to_string())?;
    if offset >= json.len() || !json.is_char_boundary(offset) {
        return Err("agent_history_offset_invalid".into());
    }
    let end = json.floor_char_boundary(offset + PAGE_BYTES);
    Ok(ui::HistoryTranscriptPage {
        offset,
        total_bytes: json.len(),
        text: json[offset..end].to_owned(),
    })
}

pub(super) async fn images(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistoryImagesRead,
) -> Result<ui::HistoryImages, String> {
    use maka_agent_state::session_history::source_tree::{SourceItem, SourceTree};
    const LIMIT: u32 = 24;
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut)
        .await
        .map_err(|error| error.to_string())?;
    let item = tree
        .item(&input.position)
        .await
        .map_err(|error| error.to_string())?;
    let SourceItem::Canonical(item) = item else {
        check_cancelled(scope)?;
        return Ok(ui::HistoryImages {
            tools: Vec::new(),
            next: None,
        });
    };
    let data = tree
        .source_for_path(input.position.path(), source::snapshot_id(&input.position))
        .await
        .map_err(|error| error.to_string())?;
    let mut sources = data
        .image_sources(item.recorded.run, input.after.unwrap_or(0), LIMIT + 1)
        .await
        .map_err(|error| error.to_string())?;
    let next = if sources.len() > LIMIT as usize {
        sources.truncate(LIMIT as usize);
        match sources.last() {
            Some(wire::HistoryRowAddress::Live { sequence, .. }) => Some(*sequence),
            _ => return Err("agent_history_source_missing".into()),
        }
    } else {
        None
    };
    let mut cache = source::Cache::default();
    let mut tools = Vec::new();
    for position in sources {
        if scope.cancellation.is_cancelled() {
            return Err("agent_history_cancelled".into());
        }
        let selected = source::selected(&tree, &position, &mut cache, &scope.cancellation).await?;
        if let Some(tool) = selected.row.chunk.tool
            && tool
                .result
                .as_ref()
                .is_some_and(|result| result.image || result.images > 0)
        {
            tools.push(tool);
        }
    }
    check_cancelled(scope)?;
    Ok(ui::HistoryImages { tools, next })
}

pub(super) async fn requests(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistoryRequestsRead,
) -> Result<ui::HistoryRequests, String> {
    use maka_agent_state::session_history::{
        ModelRequestRetry,
        source_tree::{SourceItem, SourceTree},
    };
    const LIMIT: u32 = 24;
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut)
        .await
        .map_err(|error| error.to_string())?;
    let (item, order) = tree
        .item_with_order(&input.position)
        .await
        .map_err(|error| error.to_string())?;
    let SourceItem::Canonical(item) = item else {
        check_cancelled(scope)?;
        return Ok(ui::HistoryRequests {
            requests: Vec::new(),
            next: None,
            run_terminated: false,
        });
    };
    let data = tree
        .source_for_path(input.position.path(), source::snapshot_id(&input.position))
        .await
        .map_err(|error| error.to_string())?;
    let traces = data
        .model_request_traces_with_stop(
            item.recorded.run,
            input.after.unwrap_or(0),
            LIMIT + 1,
            Some(&scope.cancellation),
        )
        .await
        .map_err(|error| error.to_string())?;
    let mut path = order.path;
    let leaf = path
        .len()
        .checked_sub(1)
        .ok_or("agent_history_source_missing")?;
    let mut result = Vec::new();
    let mut last = None;
    let more = traces.requests.len() > LIMIT as usize;
    let millis =
        |value: UnixMillis| u64::try_from(value.0).map_err(|_| "agent_history_timestamp_invalid");
    for trace in traces.requests.into_iter().take(LIMIT as usize) {
        if scope.cancellation.is_cancelled() {
            return Err("agent_history_cancelled".into());
        }
        path[leaf] = trace.sequence;
        last = Some(trace.sequence);
        result.push(ui::HistoryRequest {
            order: wire::HistoryOrder {
                path: path.clone(),
                item_index: 0,
            },
            step_id: trace.step,
            attempt_id: trace.attempt,
            model_id: trace.model_id,
            purpose: trace.purpose,
            started_at: trace.started_at.map(millis).transpose()?,
            first_token_at: trace.first_token_at.map(millis).transpose()?,
            estimated_input_tokens: trace.context.estimated_input_tokens,
            context_window: trace
                .context
                .model_context
                .as_ref()
                .and_then(|model| model.model_context_window),
            input_limit: trace
                .context
                .model_context
                .and_then(|model| model.context_window),
            finished: trace
                .finished
                .map(|finished| {
                    Ok::<_, String>(ui::HistoryRequestFinished {
                        at: millis(finished.at)?,
                        outcome: finished.outcome,
                        usage: finished.usage,
                        model_time_ms: finished.model_time_ms,
                        diagnostic: finished.diagnostic,
                    })
                })
                .transpose()?,
            retry: match trace.retry {
                Some(ModelRequestRetry::Scheduled { at }) => {
                    Some(ui::HistoryRequestRetry::Scheduled { at: millis(at)? })
                }
                Some(ModelRequestRetry::Started) => Some(ui::HistoryRequestRetry::Started),
                Some(ModelRequestRetry::Cancelled) => Some(ui::HistoryRequestRetry::Cancelled),
                None => None,
            },
        });
    }
    check_cancelled(scope)?;
    Ok(ui::HistoryRequests {
        requests: result,
        next: if more { last } else { None },
        run_terminated: traces.run_terminated,
    })
}

async fn window(
    scope: &Scope,
    history: &SessionHistory,
    cut: &HistoryCut,
    input: &ui::History,
    baka_history: bool,
    transcript_filter: maka_agent_state::session_history::source_tree::TranscriptFilter,
) -> Result<wire::Page, String> {
    let tree = maka_agent_state::session_history::source_tree::SourceTree::live(history, cut)
        .await
        .map_err(|error| error.to_string())?;
    tree_window_inner(
        &tree,
        Some(cut.through_sequence),
        input.position.clone(),
        input.thought.as_ref(),
        input.work_through,
        input.include_thinking,
        input.view,
        baka_history,
        transcript_filter,
        &scope.cancellation,
    )
    .await
    .inspect_err(|error| {
        if !scope.cancellation.is_cancelled() {
            tracing::warn!(session = %input.session_id, through = cut.through_sequence,
                position = ?input.position, view = ?input.view, %error, "History page read failed");
        }
    })
}

pub async fn snapshot_page(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    position: wire::Position,
    include_thinking: bool,
    view: wire::HistoryView,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<wire::Page, String> {
    let through = match snapshot
        .manifest()
        .await
        .map_err(|error| error.to_string())?
        .origin
    {
        maka_agent_facts::history_snapshot::Origin::Canonical { cut } => Some(cut.through_sequence),
        maka_agent_facts::history_snapshot::Origin::Imported { .. } => None,
    };
    let tree = maka_agent_state::session_history::source_tree::SourceTree::snapshot(snapshot)
        .await
        .map_err(|error| error.to_string())?;
    tree_window(
        &tree,
        through,
        position,
        None,
        None,
        include_thinking,
        view,
        stop,
    )
    .await
}

pub async fn stream_snapshot_text_chunks<E: From<String>>(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    include_thinking: bool,
    stop: &tokio_util::sync::CancellationToken,
    mut on_chunk: impl AsyncFnMut(wire::Chunk) -> Result<(), E>,
) -> Result<(), E> {
    let tree = maka_agent_state::session_history::source_tree::SourceTree::snapshot(snapshot)
        .await
        .map_err(|error| E::from(error.to_string()))?;
    let mut cache = source::Cache::default();
    let mut after_position: Option<wire::HistoryRowAddress> = None;
    loop {
        if stop.is_cancelled() {
            return Err(E::from("agent_observation_cancelled".into()));
        }
        let rows = source::window(
            &tree,
            after_position.clone(),
            false,
            include_thinking,
            64,
            &mut cache,
            None,
            source::Shape::Rows,
            stop,
        )
        .await
        .map_err(E::from)?;
        let mut advanced = false;
        for row in rows {
            let Some(mut selected) = row.into_selected() else {
                continue;
            };
            if after_position.as_ref() == Some(&selected.row.chunk.position) {
                continue;
            }
            if stop.is_cancelled() {
                return Err(E::from("agent_observation_cancelled".into()));
            }
            advanced = true;
            after_position = Some(selected.row.chunk.position.clone());
            source::pair(&tree, &mut selected, &mut cache, stop)
                .await
                .map_err(E::from)?;
            let base_chunk = selected.row.chunk.clone();
            let mut emit_error: Option<E> = None;
            let stream_res = source::stream_text_display(
                &selected,
                32 * 1024,
                stop,
                async |offset: u64, total: u64, text: String| {
                    if emit_error.is_some() {
                        return Ok(());
                    }
                    let mut pos = 0usize;
                    loop {
                        let mut end = text.len();
                        let chunk = loop {
                            let mut chunk = base_chunk.clone();
                            chunk.offset = offset + pos as u64;
                            chunk.total_bytes = total;
                            chunk.text = text[pos..end].to_owned();
                            fragment_metadata(&mut chunk);
                            if encoded_bytes(&chunk)? <= 60 * 1024 {
                                break chunk;
                            }
                            if end == pos {
                                return Err("agent_history_metadata_exceeds_page".into());
                            }
                            let next_end = text.floor_char_boundary(pos + (end - pos) / 2);
                            if next_end == pos {
                                return Err("agent_history_metadata_exceeds_page".into());
                            }
                            end = next_end;
                        };
                        if let Err(err) = on_chunk(chunk).await {
                            emit_error = Some(err);
                            return Err("agent_history_sink_stopped".into());
                        }
                        pos = end;
                        if pos >= text.len() {
                            break;
                        }
                    }
                    Ok(())
                },
            )
            .await;
            if let Some(err) = emit_error {
                return Err(err);
            }
            stream_res.map_err(E::from)?;
        }
        if !advanced {
            break;
        }
    }
    Ok(())
}
#[expect(
    clippy::too_many_arguments,
    reason = "History window reading carries cut fence, position, chat continuation hints, view, and cancellation"
)]
async fn tree_window(
    tree: &maka_agent_state::session_history::source_tree::SourceTree,
    through: Option<u64>,
    position: wire::Position,
    thought: Option<&wire::Cursor>,
    work_through: Option<u64>,
    include_thinking: bool,
    view: wire::HistoryView,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<wire::Page, String> {
    let transcript_filter = if view == wire::HistoryView::Chat {
        maka_agent_state::session_history::source_tree::TranscriptFilter::Chat
    } else {
        maka_agent_state::session_history::source_tree::TranscriptFilter::All
    };
    tree_window_inner(
        tree,
        through,
        position,
        thought,
        work_through,
        include_thinking,
        view,
        false,
        transcript_filter,
        stop,
    )
    .await
}
#[expect(
    clippy::too_many_arguments,
    reason = "History window reading carries cut fence, position, chat continuation hints, view, baka metadata flag, transcript filter, and cancellation"
)]
fn tree_window_inner<'a>(
    tree: &'a maka_agent_state::session_history::source_tree::SourceTree,
    through: Option<u64>,
    position: wire::Position,
    thought: Option<&'a wire::Cursor>,
    work_through: Option<u64>,
    include_thinking: bool,
    view: wire::HistoryView,
    baka_history: bool,
    transcript_filter: maka_agent_state::session_history::source_tree::TranscriptFilter,
    stop: &'a tokio_util::sync::CancellationToken,
) -> futures_util::future::BoxFuture<'a, Result<wire::Page, String>> {
    Box::pin(async move {
        use maka_agent_state::session_history::source_tree::RunRows;
        use wire::{Position, SourcePosition};
        let after_event = matches!(position, Position::AfterEvent { .. });
        if matches!(
            position,
            Position::Message { .. }
                | Position::BeforeMessage { .. }
                | Position::AfterMessage { .. }
        ) || (after_event
            && !matches!(
                view,
                wire::HistoryView::Text | wire::HistoryView::Conversation
            ))
        {
            return Err("agent_cursor_invalid".into());
        }
        let page_chunks = if view == wire::HistoryView::Steps {
            64
        } else {
            8
        };
        let mut reverse = matches!(
            &position,
            Position::Tail | Position::Before { .. } | Position::RowEnd { .. }
        );
        let mut anchor = match &position {
            Position::Row { position, field } | Position::RowEnd { position, field } => {
                Some(wire::Cursor {
                    position: position.clone(),
                    field: *field,
                    offset: 0,
                })
            }
            Position::After { cursor } | Position::Before { cursor } => Some(cursor.clone()),
            Position::Event { sequence } | Position::AfterEvent { sequence } => {
                let row = if after_event {
                    tree.position_after_event(*sequence, include_thinking).await
                } else {
                    tree.event_position(*sequence, include_thinking).await
                }
                .map_err(|error| error.to_string())?;
                let Some(row) = row else {
                    return Ok(wire::Page::Ready {
                        through,
                        chunks: Vec::new(),
                        before: None,
                        after: None,
                        tail_thought: None,
                        resolved_anchor: None,
                    });
                };
                Some(wire::Cursor {
                    position: row.address,
                    field: wire::HistoryField::Body,
                    offset: 0,
                })
            }
            _ => None,
        };
        let mut cache = source::Cache::new(
            view == wire::HistoryView::Chat,
            baka_history,
            include_thinking,
            transcript_filter,
        );
        let mut turn = None;
        if matches!(view, wire::HistoryView::Turn | wire::HistoryView::Steps) && anchor.is_none() {
            return Err("agent_history_turn_requires_anchor".into());
        }
        let mut shape = match view {
            wire::HistoryView::Chat | wire::HistoryView::Turn => source::Shape::Groups {
                cursor: matches!(position, Position::Before { .. } | Position::After { .. }),
            },
            wire::HistoryView::Steps => source::Shape::Steps,
            wire::HistoryView::Text | wire::HistoryView::Conversation => source::Shape::Rows,
        };
        let probe = if shape == source::Shape::Steps {
            shape
        } else {
            source::Shape::Rows
        };
        let mut tail_thought_candidate = None;
        let mut resolved_anchor = None;
        if !after_event && let Some(anchor) = &mut anchor {
            let selected =
                source::unpaired_without_media(tree, &anchor.position, None, &mut cache, stop)
                    .await?;
            if view == wire::HistoryView::Turn {
                use maka_agent_state::session_history::source_tree::SourceItem;
                let (wire::HistoryRowAddress::Live { .. }, SourceItem::Canonical(item)) =
                    (&anchor.position, &selected.item)
                else {
                    return Err("agent_history_turn_requires_live_run".into());
                };
                turn = Some((item.recorded.run, item.admission_sequence));
            }
            if !matches!(&position, Position::Event { .. })
                && (selected.row.chunk.field != anchor.field
                    || (!include_thinking && anchor.field == wire::HistoryField::Thinking))
            {
                return Err("agent_cursor_invalid".into());
            }
            match &position {
                Position::Row { .. } => {
                    use maka_agent_facts::executor::Output;
                    use maka_agent_state::session_history::source_tree::SourceItem;
                    if let Some(first) = selected.row.continuation.clone() {
                        anchor.position = first.clone();
                        resolved_anchor = Some(first);
                    } else if !selected.row.visible {
                        reverse = true;
                    } else if let Some(superseded) =
                        source::resolve_superseded_anchor(tree, &selected, &mut cache, stop).await?
                    {
                        if shape == source::Shape::Rows
                            || source::same_work_group(
                                tree,
                                &selected,
                                &superseded.winner,
                                include_thinking,
                                &mut cache,
                                stop,
                            )
                            .await?
                        {
                            anchor.position = superseded.winner.0.clone();
                            resolved_anchor = Some(superseded.winner.0);
                        } else if let Some(call) = superseded.call
                            && source::same_work_group(
                                tree,
                                &selected,
                                &call,
                                include_thinking,
                                &mut cache,
                                stop,
                            )
                            .await?
                        {
                            anchor.position = call.0.clone();
                            resolved_anchor = Some(call.0);
                        } else {
                            reverse = true;
                        }
                    } else if matches!(
                        &selected.item,
                        SourceItem::Canonical(item)
                            if matches!(
                                item.recorded.fact,
                                Fact::ExternalTaskObserved {
                                    output: Output::OutputDelta { .. },
                                    ..
                                }
                            )
                    ) {
                        resolved_anchor = Some(selected.row.chunk.position.clone());
                    }
                }
                Position::Event { .. }
                    if !selected.row.visible
                        || source::resolve_superseded_anchor(tree, &selected, &mut cache, stop)
                            .await?
                            .is_some() =>
                {
                    reverse = true;
                }
                _ => {}
            }
            if view == wire::HistoryView::Chat
                && matches!(&position, Position::After { .. })
                && let wire::HistoryRowAddress::Live {
                    sequence: anchor_sequence,
                    ..
                } = selected.row.chunk.position
                && selected
                    .row
                    .chunk
                    .timing
                    .as_ref()
                    .is_some_and(|timing| timing.finished.is_none())
            {
                let mut resummarize = false;
                if let Some(work_through) = work_through
                    && let Some(cut_sequence) = through
                    && work_through < cut_sequence
                    && let maka_agent_state::session_history::source_tree::SourceItem::Canonical(
                        item,
                    ) = &selected.item
                    && !cache.is_executor_run(item.recorded.run)
                    && tree
                        .has_run_tool_update(item.recorded.run, work_through, cut_sequence)
                        .await
                        .map_err(|error| error.to_string())?
                {
                    // Tool metadata or admission updated in (work_through, cut_sequence] without adding
                    // a visible row after `work.end`; re-summarize the unfinished tail WorkGroup.
                    shape = source::Shape::Groups { cursor: false };
                    resummarize = true;
                } else if selected.row.chunk.tool.is_none()
                    && selected.row.chunk.field == wire::HistoryField::Thinking
                    && let projection::Body::Text(body) = &selected.row.body
                {
                    let total = body.len_bytes() as u64;
                    if total > anchor.offset
                        && source::thought_tail(body).is_some()
                        && usize::try_from(anchor.offset)
                            .ok()
                            .and_then(|end| body.slice(0..end))
                            .is_some_and(|prefix| {
                                prefix.chunks().all(|chunk| chunk.trim().is_empty())
                            })
                    {
                        // Thought crossed from empty/whitespace into visible text; re-summarize the
                        // group once so `work.last` and `work.thoughts` include it too.
                        shape = source::Shape::Groups { cursor: false };
                        resummarize = true;
                    }
                }
                if !resummarize {
                    let target = thought.filter(|cursor| {
                        matches!(
                            cursor.position,
                            wire::HistoryRowAddress::Live { sequence, .. }
                                if sequence <= anchor_sequence
                        )
                    });
                    let candidate = if let Some(target) = target {
                        let body = if target.position == selected.row.chunk.position {
                            match &selected.row.body {
                                projection::Body::Text(body) => Some(body),
                                _ => None,
                            }
                        } else {
                            cache.executor_thinking(&target.position)
                        };
                        body.map(|body| (target.position.clone(), target.offset, body))
                    } else if selected.row.chunk.tool.is_none()
                        && selected.row.chunk.field == wire::HistoryField::Thinking
                        && let projection::Body::Text(body) = &selected.row.body
                    {
                        Some((selected.row.chunk.position.clone(), anchor.offset, body))
                    } else {
                        None
                    };
                    if let Some((position, offset, body)) = candidate {
                        let total = body.len_bytes() as u64;
                        if total > offset
                            && let Some(text) = source::thought_tail(body)
                        {
                            tail_thought_candidate = Some(Box::new(wire::WorkThought {
                                position,
                                offset: total,
                                text,
                            }));
                        }
                    }
                }
            }
        }
        let scoped = turn.map(|(run, _)| RunRows::Only { run, start: None });
        let rows = source::window(
            tree,
            anchor.as_ref().map(|cursor| cursor.position.clone()),
            reverse,
            include_thinking,
            // One additional source row covers the inclusive boundary cursor.
            page_chunks + 1,
            &mut cache,
            turn.map(|(run, admission)| RunRows::Only {
                run,
                start: matches!(position, Position::Row { .. }).then_some(admission),
            }),
            shape,
            stop,
        )
        .await?;
        let mut chunks = Vec::new();
        let mut remaining = 32 * 1024;
        'rows: for entry in rows {
            if stop.is_cancelled() {
                return Err("agent_observation_cancelled".into());
            }
            let mut selected = match entry {
                source::WindowRow::Work(chunk) => {
                    let chunk = *chunk;
                    if page_bytes(through, &chunks, &chunk, reverse)? > 60 * 1024 {
                        if chunks.is_empty() {
                            return Err("agent_history_metadata_exceeds_page".into());
                        }
                        break;
                    }
                    chunks.push(chunk);
                    if chunks.len() == page_chunks {
                        break;
                    }
                    continue;
                }
                source::WindowRow::Selected(selected) => {
                    let selected = *selected;
                    if selected.row.chunk.work.is_some() {
                        if page_bytes(through, &chunks, &selected.row.chunk, reverse)? > 60 * 1024 {
                            if chunks.is_empty() {
                                return Err("agent_history_metadata_exceeds_page".into());
                            }
                            break;
                        }
                        chunks.push(selected.row.chunk);
                        if chunks.len() == page_chunks {
                            break;
                        }
                        continue;
                    }
                    selected
                }
            };
            let anchored = anchor
                .as_ref()
                .filter(|cursor| cursor.position == selected.row.chunk.position);
            let source_position = match (&position, anchored) {
                (Position::Before { .. }, Some(cursor)) => {
                    if cursor.offset == 0 {
                        continue;
                    }
                    SourcePosition::Before {
                        offset: cursor.offset,
                    }
                }
                (Position::After { .. }, Some(cursor)) => SourcePosition::After {
                    offset: cursor.offset,
                },
                _ if reverse => SourcePosition::Tail,
                _ => SourcePosition::Start,
            };
            source::pair(tree, &mut selected, &mut cache, stop).await?;
            let source::RenderedExcerpt {
                offset,
                total,
                text,
                ..
            } = source::display(&selected, view, source_position, remaining, stop).await?;
            if matches!(&position, Position::After { .. }) && anchored.is_some() && offset == total
            {
                continue;
            }
            if total > 0 && text.is_empty() {
                break;
            }
            let mut chunk = selected.row.chunk;
            chunk.offset = offset;
            chunk.total_bytes = total;
            chunk.text = text;
            fragment_metadata(&mut chunk);
            loop {
                if page_bytes(through, &chunks, &chunk, reverse)? <= 60 * 1024 {
                    break;
                }
                if chunk.text.is_empty() {
                    if chunks.is_empty() {
                        return Err("agent_history_metadata_exceeds_page".into());
                    }
                    break 'rows;
                }
                let take = chunk.text.len() / 2;
                if reverse {
                    let mut remove = chunk.text.len() - take;
                    while !chunk.text.is_char_boundary(remove) {
                        remove += 1;
                    }
                    chunk.offset += remove as u64;
                    chunk.text = chunk.text.split_off(remove);
                } else {
                    let mut end = take;
                    while !chunk.text.is_char_boundary(end) {
                        end -= 1;
                    }
                    chunk.text.truncate(end);
                }
                fragment_metadata(&mut chunk);
                if total > 0 && chunk.text.is_empty() {
                    if chunks.is_empty() {
                        return Err("agent_history_metadata_exceeds_page".into());
                    }
                    break 'rows;
                }
            }
            let partial = if reverse {
                chunk.offset > 0
            } else {
                chunk.offset + (chunk.text.len() as u64) < chunk.total_bytes
            };
            if reverse && partial && !chunks.is_empty() {
                break 'rows;
            }
            remaining -= chunk.text.len();
            chunks.push(chunk);
            if remaining == 0 || chunks.len() == page_chunks || partial {
                break;
            }
        }
        if reverse {
            chunks.reverse();
        }
        let mut before = chunks.first().map(|chunk| wire::Cursor {
            position: chunk.position.clone(),
            field: chunk.field,
            offset: chunk.offset,
        });
        let mut after = chunks.last().map(|chunk| match &chunk.work {
            Some(work) => work.end.clone(),
            None => wire::Cursor {
                position: chunk.position.clone(),
                field: chunk.field,
                offset: chunk.offset + chunk.text.len() as u64,
            },
        });
        if let Some(first) = chunks.first()
            && first.offset == 0
            && !source::window(
                tree,
                Some(first.position.clone()),
                true,
                include_thinking,
                2,
                &mut cache,
                scoped,
                probe,
                stop,
            )
            .await?
            .iter()
            .any(|row| row.position() != &first.position)
        {
            before = None;
        }
        if let Some(last) = &after
            && chunks.last().is_some_and(|chunk| {
                chunk.work.is_some() || chunk.offset + chunk.text.len() as u64 == chunk.total_bytes
            })
            && !source::window(
                tree,
                Some(last.position.clone()),
                false,
                include_thinking,
                2,
                &mut cache,
                scoped,
                probe,
                stop,
            )
            .await?
            .iter()
            .any(|row| row.position() != &last.position)
        {
            after = None;
        }
        let tail_thought = if chunks.is_empty() {
            tail_thought_candidate
        } else {
            None
        };
        Ok(wire::Page::Ready {
            through,
            chunks,
            before,
            after,
            tail_thought,
            resolved_anchor,
        })
    })
}
fn fragment_metadata(chunk: &mut wire::Chunk) {
    if chunk.offset != 0 {
        chunk.attachments.clear();
        chunk.quotes.clear();
        chunk.citation = None;
        chunk.citation_anchor = None;
        chunk.has_references = false;
        chunk.recommendations = None;
    }
}
fn page_bytes(
    through: Option<u64>,
    chunks: &[wire::Chunk],
    next: &wire::Chunk,
    reverse: bool,
) -> Result<usize, String> {
    #[derive(serde::Serialize)]
    struct Cursor<'a> {
        position: &'a wire::HistoryRowAddress,
        field: wire::HistoryField,
        offset: u64,
    }
    #[derive(serde::Serialize)]
    struct Page<'a> {
        kind: &'static str,
        through: Option<u64>,
        chunks: Vec<&'a wire::Chunk>,
        before: Option<Cursor<'a>>,
        after: Option<Cursor<'a>>,
    }
    let mut chunks: Vec<_> = chunks.iter().chain(std::iter::once(next)).collect();
    if reverse {
        chunks.reverse();
    }
    let first = chunks.first().expect("candidate chunk");
    let last = chunks.last().expect("candidate chunk");
    // Include both full qualified continuation paths. Dropping an end cursor
    // later can only shrink this complete transport frame.
    let before = Some(Cursor {
        position: &first.position,
        field: first.field,
        offset: first.offset,
    });
    let after = Some(Cursor {
        position: &last.position,
        field: last.field,
        offset: last.offset + last.text.len() as u64,
    });
    encoded_bytes(&Page {
        kind: "ready",
        through,
        chunks,
        before,
        after,
    })
}
fn encoded_bytes(value: &impl serde::Serialize) -> Result<usize, String> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(|e| e.to_string())?;
    Ok(count.0)
}

pub(super) use session_source::session_source;
pub(super) use source::prompt;
pub(crate) use source::source;

fn output_rate(tokens: Option<u64>, millis: Option<u64>) -> Option<f64> {
    Some(tokens? as f64 * 1000.0 / millis.filter(|ms| *ms > 0)? as f64)
}

pub(super) async fn observation(
    owner: &Owner,
    scope: &Scope,
    input: ui::SessionRead,
) -> Result<ui::Observation, String> {
    authorize(owner, scope, &input.session_id).await?;
    let state = scoped_state(owner, scope)?;
    let rooms = state.rooms(owner.run_owner());
    if rooms
        .exists(&input.session_id)
        .await
        .map_err(|error| error.to_string())?
    {
        let through = rooms
            .capture(&input.session_id)
            .await
            .map_err(|error| error.to_string())?;
        let session = owner
            .session_summary(&input.session_id, &scope.cancellation)
            .await?;
        check_cancelled(scope)?;
        return Ok(ui::Observation {
            session,
            latest_run_id: None,
            through,
            run: None,
            parts: Vec::new(),
            tool_seeds: Vec::new(),
            last_completed_turn_id: None,
            compacting: None,
            remembered_backend: None,
            metrics: None,
        });
    }
    let history = state.session_history(owner.run_owner(), input.session_id.clone());
    let observed = history
        .live_observation()
        .await
        .map_err(|e| e.to_string())?;
    let cut = observed.cut;
    let mut executor = None;
    let mut latest_run_id = None;
    let mut run = None;
    let mut last_completed_turn_id = None;
    let mut compacting = None;
    let mut tool_seeds = Vec::new();
    if let Some(latest) = &observed.latest
        && let Some(terminal) = &latest.model_terminal
    {
        latest_run_id = Some(latest.source.run);
        if *terminal == Terminal::Completed {
            last_completed_turn_id = Some(latest.source.spec.turn_id.clone());
        }
    } else if let Some(latest) = observed.latest {
        let pending_interactions = latest.pending_interactions;
        let latest = latest.source;
        let view = history
            .view_at(&cut, latest.run)
            .await
            .map_err(|e| e.to_string())?;
        if view.terminal.is_none() {
            let progress = if matches!(view.spec.trigger, Trigger::ContextCompact) {
                Some((latest.admission.id.to_string(), latest.admission.at))
            } else if !view.stopped
                && let Some((attempt, summary)) = view.proactive_summary_attempt()
                && summary.closed.is_none()
                && summary.interrupted.is_none()
                && view.waits.values().any(|wait| {
                    wait.satisfied.is_none()
                        && wait.cancelled.is_none()
                        && matches!(wait.reason, WaitReason::Model { attempt: id } if id == attempt)
                })
            {
                let (_, prepared_at) = history
                    .request_preparation(&cut, view.run, summary.step)
                    .await
                    .map_err(|error| error.to_string())?;
                Some((summary.step.to_string(), prepared_at))
            } else if !view.stopped
                && let Some(step) = view.current_step
                && !view
                    .current_attempt
                    .and_then(|id| view.attempts.get(&id))
                    .is_some_and(|attempt| {
                        attempt.step == step
                            && (attempt.closed.is_some() || attempt.interrupted.is_some())
                    })
            {
                let (request, prepared_at) = history
                    .request_preparation(&cut, view.run, step)
                    .await
                    .map_err(|error| error.to_string())?;
                (request.accounting.purpose == ModelPurpose::Summary)
                    .then(|| (step.to_string(), prepared_at))
            } else {
                None
            };
            if let Some((id, started)) = progress {
                compacting = Some(ui::CompactionProgress {
                    id,
                    started_at: started
                        .0
                        .try_into()
                        .map_err(|_| "agent_compaction_timestamp_invalid")?,
                });
            }
        }
        let backend = match &view.spec.backend {
            BackendSpec::Model { .. } => Some(ui::RunBackend::Model),
            BackendSpec::Executor { selection, .. } => {
                let metrics = view.external.as_ref().and_then(|task| {
                    let speed = output_rate(
                        task.turn_usage
                            .as_ref()
                            .and_then(|usage| usage.tokens.output_tokens),
                        task.model_time_ms,
                    );
                    (task.context_usage.is_some() || speed.is_some()).then(|| ui::SessionMetrics {
                        model_id: task
                            .context_usage
                            .as_ref()
                            .and_then(|context| context.model.as_ref())
                            .or(selection.settings.model.as_ref())
                            .unwrap_or(&selection.executor)
                            .clone(),
                        connection_id: None,
                        context_tokens: task.context_usage.as_ref().map(|context| context.used),
                        context_window: task
                            .context_usage
                            .as_ref()
                            .map(|context| context.window.get()),
                        approximate: false,
                        context_last_known: false,
                        output_tokens_per_second: speed,
                    })
                });
                executor = Some((selection.clone(), metrics));
                Some(ui::RunBackend::Executor)
            }
            BackendSpec::Historical {} => None,
        };
        if backend.is_some() {
            latest_run_id = Some(view.run);
        }
        if backend.is_some() && view.terminal == Some(Terminal::Completed) {
            last_completed_turn_id = Some(view.spec.turn_id.clone());
        }
        if let Some(backend) = backend.filter(|_| view.terminal.is_none()) {
            let waiting = matches!(view.spec.origin, RunOrigin::Local)
                && ((!view.stopped
                    && (pending_interactions != 0
                        || view.waits.values().any(|wait| {
                            wait.satisfied.is_none()
                                && wait.cancelled.is_none()
                                && matches!(wait.reason, WaitReason::Approval { .. })
                        })))
                    || view.blockers.values().any(|blocker| {
                        blocker.decision.is_none() && blocker.resolved_by.is_none()
                    }));
            run = Some(ui::Run {
                backend,
                run_id: view.run,
                turn_id: view.spec.turn_id.clone(),
                state: if waiting {
                    ui::RunState::WaitingForUser
                } else if view.current_step.is_none() {
                    ui::RunState::Admitted
                } else {
                    ui::RunState::Running
                },
                recovery: run_recovery(&view),
            });
            let mut active_tools: Vec<_> = view
                .tools
                .values()
                .filter(|tool| tool.accepted.is_none())
                .map(|tool| super::delivery::tool_id(view.run, &tool.key))
                .collect();
            if let Some(task) = view.external.as_ref().filter(|task| task.closed.is_none()) {
                active_tools.extend(
                    task.active_tools
                        .iter()
                        .map(|id| super::delivery::executor_tool_id(view.run, task.task, id)),
                );
            }
            for tool_use_id in active_tools {
                if let Some(position) = history
                    .tool_position(&cut, &tool_use_id)
                    .await
                    .map_err(|e| e.to_string())?
                {
                    tool_seeds.push(ui::ToolSeed {
                        tool_use_id,
                        start_sequence: position.source_sequence,
                    });
                }
            }
        }
    }
    let session = owner
        .session_summary(&input.session_id, &scope.cancellation)
        .await?;
    let remembered_backend = if session.backend.is_none() {
        owner.remembered_backend(&input.session_id).await?
    } else {
        None
    };
    use maka_agent_facts::executor::BackendPreference;
    let preference = session.backend.as_ref().or(remembered_backend.as_ref());
    let metrics = if let Some((selection, metrics)) = executor {
        if run.is_some()
            || preference.is_none()
            || matches!(preference, Some(BackendPreference::Executor { selection: current }) if current == &selection)
        {
            metrics
        } else {
            None
        }
    } else if run.is_none() && matches!(preference, Some(BackendPreference::Executor { .. })) {
        None
    } else {
        history
            .metrics(&cut, Some(&scope.cancellation))
            .await
            .map_err(|error| error.to_string())?
            .map(|basis| ui::SessionMetrics {
                model_id: basis.model_id,
                connection_id: Some(basis.binding.connection_id),
                context_tokens: basis.context_tokens,
                context_window: basis.context_window,
                approximate: basis.context_tokens.is_some()
                    && basis.usage.output_tokens.is_some_and(|tokens| tokens != 0),
                context_last_known: basis.context_last_known,
                output_tokens_per_second: output_rate(
                    basis.usage.output_tokens,
                    basis.model_time_ms,
                ),
            })
    };
    check_cancelled(scope)?;
    Ok(ui::Observation {
        session,
        last_completed_turn_id,
        compacting,
        remembered_backend,
        metrics,
        latest_run_id,
        through: cut.through_sequence,
        run,
        parts: Vec::new(),
        tool_seeds,
    })
}

fn run_recovery(view: &maka_agent_state::fold::RunView) -> Option<ui::RunRecovery> {
    use maka_agent_facts::model::retry_transport::RetryTransportPhase;
    use maka_agent_state::fold::RetryStreak;
    if view.stopped {
        return None;
    }
    if view.retry_pending.is_none()
        && view
            .current_attempt
            .and_then(|id| view.attempts.get(&id))
            .is_some_and(|attempt| attempt.observed > 0)
    {
        return None;
    }
    let initial_fallback = view.retry_phase == RetryTransportPhase::Fallback
        && match view.retry_streak {
            RetryStreak::FallbackTransitionPending { .. } => true,
            RetryStreak::AfterFallbackTransition { charged: 0 } => view
                .retry_pending
                .and_then(|id| view.attempts.get(&id))
                .is_none_or(|attempt| attempt.retry.is_some()),
            _ => false,
        };
    if initial_fallback {
        return Some(ui::RunRecovery::TransportFallback);
    }
    if let Some(pending) = view.retry_pending {
        return view
            .attempts
            .get(&pending)
            .is_some_and(|attempt| attempt.interrupted.is_some())
            .then_some(ui::RunRecovery::Interrupted);
    }
    if matches!(
        view.retry_streak,
        RetryStreak::Regular { charged } | RetryStreak::AfterFallbackTransition { charged }
            if charged > 0
    ) {
        let latest_charged = view
            .attempts
            .iter()
            .filter(|(id, _)| Some(**id) != view.proactive_summary)
            .filter_map(|(_, attempt)| attempt.retry.as_ref().map(|retry| (retry.due_at, attempt)))
            .max_by_key(|(due_at, _)| *due_at)
            .map(|(_, attempt)| attempt);
        if latest_charged.is_some_and(|attempt| attempt.interrupted.is_some()) {
            return Some(ui::RunRecovery::Interrupted);
        }
    }
    None
}

pub(crate) struct ReadableContextTail {
    pub text: String,
    pub truncated: bool,
    /// False when the returned text omits any canonical context, including a
    /// single oversized entry whose body was bounded.
    pub complete: bool,
}

pub(crate) enum BoundedReadableContext {
    Empty,
    Inline(String),
    Overflowed,
}

const ENTRY_BODY_TRUNCATED_SUFFIX: &str = "\n[... entry truncated to fit inline budget ...]\n";

async fn open_context_tree(
    history: &SessionHistory,
    cut: &HistoryCut,
    after_run: Option<RunId>,
) -> Result<maka_agent_state::session_history::source_tree::SourceTree, String> {
    use maka_agent_state::session_history::source_tree::SourceTree;
    let mut tree = SourceTree::live(history, cut)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(run) = after_run {
        tree = tree
            .after_run(run)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(tree)
}

async fn format_context_entry_header(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    row: &projection::Row,
) -> Result<String, String> {
    use maka_agent_state::session_history::source_tree::SourceItem;
    let role = match row.chunk.role {
        wire::Role::System => "system",
        wire::Role::Context => "context",
        wire::Role::Tool => "tool",
        wire::Role::User => "user",
        wire::Role::Assistant => "assistant",
        wire::Role::ToolCall => "tool call",
        wire::Role::ToolResult => "tool result",
        wire::Role::Compaction => "compaction",
        wire::Role::Failure => "failure",
    };
    let mut header = format!("\n[{role}]\n");
    if let Some(origin) = &row.chunk.origin {
        let language = match item {
            SourceItem::Canonical(item) => {
                data.run_source(item.recorded.run)
                    .await
                    .map_err(|error| error.to_string())?
                    .spec
                    .language
            }
            SourceItem::Imported { .. } => maka_agent_facts::language::Language::EN,
        };
        header.push_str(&origin.prompt_header(language));
    }
    Ok(header)
}

fn sanitize_excluded_tool_result_entry(entry: &str) -> Option<String> {
    if entry.contains("Current pinned: [") {
        return None;
    }
    for line in entry.lines() {
        if let Some(rest) = line.strip_prefix("Result: ") {
            let trimmed = rest.trim();
            if trimmed.starts_with('{')
                && trimmed.contains("\"maxPinned\"")
                && serde_json::from_str::<serde_json::Value>(trimmed)
                    .is_ok_and(|v| maka_agent_state::recall::is_manage_memory_json(&v))
            {
                return None;
            }
        }
    }
    match maka_agent_state::recall::strip_recall_memory_facts(entry) {
        Some(stripped) => Some(if stripped.is_empty() || stripped.ends_with('\n') {
            stripped
        } else {
            format!("{stripped}\n")
        }),
        None => Some(entry.to_owned()),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ExcludedToolResultAction {
    SkipRow,
    ReplaceResult(String),
    Default,
}

fn classify_stored_external_return(
    returned: &maka_agent_facts::external_effects::StoredExternalReturn,
) -> ExcludedToolResultAction {
    use maka_agent_facts::external_effects::StoredExternalReturn;
    use maka_agent_facts::tool_output::{DurableToolProjection, StoredProjection, ToolOutput};
    match returned {
        StoredExternalReturn::Output {
            projection, output, ..
        } => {
            if let ToolOutput::Operation(reply) = output
                && maka_agent_state::recall::is_manage_memory_operation_reply(reply)
            {
                return ExcludedToolResultAction::SkipRow;
            }
            if let ToolOutput::Json(value) = output
                && maka_agent_state::recall::is_manage_memory_json(value)
            {
                return ExcludedToolResultAction::SkipRow;
            }
            if let (
                StoredProjection::Inline(DurableToolProjection::Text { text }),
                ToolOutput::Json(output_json),
            ) = (projection, output)
                && let Some(sanitized) =
                    maka_agent_state::recall::sanitize_recall_text_with_facts_json(
                        text,
                        output_json,
                    )
            {
                return ExcludedToolResultAction::ReplaceResult(sanitized);
            }
            ExcludedToolResultAction::Default
        }
        StoredExternalReturn::Failure { diagnostic, .. } => {
            if diagnostic.contains("Current pinned: [") {
                ExcludedToolResultAction::SkipRow
            } else {
                ExcludedToolResultAction::Default
            }
        }
    }
}

async fn classify_excluded_tool_result(
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    row: &projection::Row,
) -> ExcludedToolResultAction {
    use maka_agent_facts::artifact::ToolReturn;
    use maka_agent_facts::external_effects::{ExternalEffectEvent, StoredExternalReturn};
    use maka_agent_facts::tool_output::{
        AcceptedToolResult, DurableToolProjection, ReturnedToolResult, ToolOutput,
    };
    let maka_agent_state::session_history::source_tree::SourceItem::Canonical(canonical) = item
    else {
        return ExcludedToolResultAction::Default;
    };
    let Some((_, projection::Field::Content(reference))) = row
        .fields
        .iter()
        .find(|(field, _)| *field == wire::SourceField::Result)
    else {
        return ExcludedToolResultAction::Default;
    };
    if matches!(
        &canonical.recorded.fact,
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned { .. },
            ..
        }
    ) {
        return match data::content::<StoredExternalReturn>(data, canonical.recorded.run, reference)
            .await
        {
            Ok(returned) => classify_stored_external_return(&returned),
            Err(_) => ExcludedToolResultAction::Default,
        };
    }
    let Ok(accepted) =
        data::content::<AcceptedToolResult>(data, canonical.recorded.run, reference).await
    else {
        return ExcludedToolResultAction::Default;
    };
    match accepted {
        AcceptedToolResult::Host { result: ret_ref } => {
            if let Ok(returned) = data::content::<ToolReturn<ReturnedToolResult>>(
                data,
                canonical.recorded.run,
                &ret_ref,
            )
            .await
                && let ToolOutput::Operation(reply) = &returned.body.output
                && maka_agent_state::recall::is_manage_memory_operation_reply(reply)
            {
                return ExcludedToolResultAction::SkipRow;
            }
        }
        AcceptedToolResult::Operation { reply, .. } => {
            if maka_agent_state::recall::is_manage_memory_operation_reply(&reply) {
                return ExcludedToolResultAction::SkipRow;
            }
        }
        AcceptedToolResult::Local { result: ret_ref } => {
            if let Ok(returned) = data::content::<ToolReturn<ReturnedToolResult>>(
                data,
                canonical.recorded.run,
                &ret_ref,
            )
            .await
            {
                if let ToolOutput::Json(value) = &returned.body.output
                    && maka_agent_state::recall::is_manage_memory_json(value)
                {
                    return ExcludedToolResultAction::SkipRow;
                }
                if let (DurableToolProjection::Text { text }, ToolOutput::Json(output_json)) =
                    (&returned.body.projection, &returned.body.output)
                    && let Some(sanitized) =
                        maka_agent_state::recall::sanitize_recall_text_with_facts_json(
                            text,
                            output_json,
                        )
                {
                    return ExcludedToolResultAction::ReplaceResult(sanitized);
                }
            }
        }
        _ => {}
    }
    ExcludedToolResultAction::Default
}

async fn write_context_entry(
    header: &str,
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    row: projection::Row,
    exclude_memory_tools: bool,
    writer: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if exclude_memory_tools && row.chunk.role == wire::Role::ToolResult {
        match classify_excluded_tool_result(data, item, &row).await {
            ExcludedToolResultAction::SkipRow => return Ok(()),
            ExcludedToolResultAction::ReplaceResult(sanitized) => {
                if sanitized.is_empty() {
                    return Ok(());
                }
                stream::write_sanitized_bytes(writer, header.as_bytes(), stop).await?;
                stream::write_sanitized_bytes(writer, b"Result: ", stop).await?;
                stream::write_sanitized_bytes(writer, sanitized.as_bytes(), stop).await?;
                stream::write_sanitized_bytes(writer, b"\n", stop).await?;
                return Ok(());
            }
            ExcludedToolResultAction::Default => {}
        }
        let mut sanitizer = StreamingExcludedToolResultWriter::new(writer);
        let write_result =
            write_context_entry_raw(header, data, item, row, &mut sanitizer, stop).await;
        if let Err(error) = write_result {
            if sanitizer.is_suppressed() {
                return Ok(());
            }
            return Err(error);
        }
        sanitizer.finish(stop).await?;
        return Ok(());
    }
    write_context_entry_raw(header, data, item, row, writer, stop).await
}

async fn write_context_entry_raw(
    header: &str,
    data: &data::DataSource,
    item: &maka_agent_state::session_history::source_tree::SourceItem,
    row: projection::Row,
    writer: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    stream::write_sanitized_bytes(writer, header.as_bytes(), stop).await?;
    for (field, value) in row.fields {
        if !public_context_field(field)
            || (field == wire::SourceField::Body && matches!(&row.body, projection::Body::Empty))
        {
            continue;
        }
        stream::write_sanitized_bytes(writer, format!("{field:?}: ").as_bytes(), stop).await?;
        if let (wire::SourceField::Body, projection::Body::Text(body)) = (field, &row.body) {
            for chunk in body.chunks() {
                stream::write_sanitized_bytes(writer, chunk.as_bytes(), stop).await?;
            }
        } else {
            stream::write_field(data, item, value, writer, stop).await?;
        }
        stream::write_sanitized_bytes(writer, b"\n", stop).await?;
    }
    for attachment in &row.chunk.attachments {
        let reference = serde_json::to_vec(attachment).map_err(|error| error.to_string())?;
        stream::write_sanitized_bytes(writer, b"Attachment: ", stop).await?;
        stream::write_sanitized_bytes(writer, &reference, stop).await?;
        stream::write_sanitized_bytes(writer, b"\n", stop).await?;
    }
    Ok(())
}

fn is_excluded_memory_context_row(row: &projection::Row) -> bool {
    row.chunk
        .tool
        .as_ref()
        .and_then(|tool| tool.call.as_ref())
        .is_some_and(|call| maka_agent_state::recall::is_manage_memory_tool_name(&call.name))
}

/// Read-only context for an external executor's exact admitted prefix. The
/// SessionHistory is the live read capability; `cut` alone grants nothing.
pub(crate) async fn readable_context_into(
    history: &SessionHistory,
    cut: &HistoryCut,
    after_run: Option<RunId>,
    exclude_memory_tools: bool,
    writer: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    let tree = open_context_tree(history, cut, after_run).await?;
    let mut anchor = None;
    let mut cache = source::Cache::default();
    loop {
        if stop.is_cancelled() {
            return Err("agent_history_cancelled".into());
        }
        let page = tree
            .positions(anchor.clone(), false, false, 32)
            .await
            .map_err(|error| error.to_string())?;
        if page.is_empty() {
            break;
        }
        let mut batch = Vec::with_capacity(page.len());
        let mut advanced = false;
        for qualified in page {
            if anchor.as_ref() == Some(&qualified.address) {
                continue;
            }
            anchor = Some(qualified.address.clone());
            advanced = true;
            batch.push(qualified);
        }
        for selected in source::load_context_page(&tree, batch, &mut cache, stop).await? {
            let source::Selected {
                data, item, row, ..
            } = selected;
            if exclude_memory_tools && is_excluded_memory_context_row(&row) {
                continue;
            }
            let header = format_context_entry_header(&data, &item, &row).await?;
            write_context_entry(
                &header,
                &data,
                &item,
                row,
                exclude_memory_tools,
                writer,
                stop,
            )
            .await?;
        }
        if !advanced {
            break;
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ExternalHistoryResume {
    pub(crate) position: maka_agent_facts::read::StreamPosition,
    pub(crate) anchor: Option<wire::HistoryRowAddress>,
    pub(crate) anchor_inclusive: bool,
    pub(crate) in_row_byte_offset: usize,
}

const EXCLUDED_TOOL_RESULT_PROBE_BYTES: usize = 64 * 1024;
const EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES: usize = 64 * 1024;
const EXCLUDED_SUPPRESSED_SENTINEL: &str = "__maka_excluded_tool_result_suppressed__";
const STREAM_CHANNEL_CAPACITY: usize = 2;
const STREAM_CHUNK_BYTES: usize = 16 * 1024;
const RECALL_MEMORY_LINE_MARKERS: [&[u8]; 2] =
    [b"Memory fact: ", b"Continue facts with facts_after="];
const MAX_RECALL_MARKER_LEN: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamingLineMode {
    /// Consuming leading whitespace at the start of a line. `ws_len` bytes at
    /// the front of `line_buf` are verified whitespace; any trailing 1..3 bytes
    /// are an incomplete UTF-8 scalar awaiting the next chunk.
    LeadingWhitespace { ws_len: usize },
    /// First non-whitespace byte(s) at `line_buf[non_ws_offset..]` still form a
    /// strict prefix of at least one marker in `RECALL_MEMORY_LINE_MARKERS`.
    MatchingMarker { non_ws_offset: usize },
    /// Confirmed non-recall line; `line_buf` is strictly empty and all bytes
    /// through `\n` pass directly to `outgoing`.
    PassThroughUntilNewline,
    /// Matched a recall memory marker; `line_buf` is strictly empty and all
    /// bytes through `\n` are discarded.
    DropUntilNewline,
}

enum ExcludedSanitizerState {
    Probing(Vec<u8>),
    Streaming {
        line_buf: Vec<u8>,
        mode: StreamingLineMode,
    },
    Suppressed,
}

/// Bounded streaming sanitizer for `MemoryAdmission::Excluded` tool results.
///
/// Entries <= 64 KiB run through `sanitize_excluded_tool_result_entry` verbatim.
/// Larger entries switch to bounded line-by-line recall-fact filtering without
/// buffering the entire tool result in memory.
struct StreamingExcludedToolResultWriter<'a> {
    inner: &'a mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    state: ExcludedSanitizerState,
    outgoing: Vec<u8>,
    outgoing_pos: usize,
    #[cfg(test)]
    max_line_buf_len: usize,
}

impl<'a> StreamingExcludedToolResultWriter<'a> {
    fn new(inner: &'a mut (dyn tokio::io::AsyncWrite + Unpin + Send)) -> Self {
        Self {
            inner,
            state: ExcludedSanitizerState::Probing(Vec::new()),
            outgoing: Vec::new(),
            outgoing_pos: 0,
            #[cfg(test)]
            max_line_buf_len: 0,
        }
    }

    fn is_suppressed(&self) -> bool {
        matches!(self.state, ExcludedSanitizerState::Suppressed)
    }

    fn is_recall_memory_line(line: &[u8]) -> bool {
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim_start();
        trimmed.starts_with("Memory fact: ")
            || trimmed.starts_with("Continue facts with facts_after=")
    }

    fn probe_indicates_manage_memory(text: &str) -> bool {
        if text.contains("Current pinned: [") {
            return true;
        }
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Result: ") {
                let trimmed = rest.trim();
                if trimmed.starts_with('{')
                    && trimmed.contains("\"maxPinned\"")
                    && serde_json::from_str::<serde_json::Value>(trimmed)
                        .is_ok_and(|v| maka_agent_state::recall::is_manage_memory_json(&v))
                {
                    return true;
                }
            }
        }
        false
    }

    fn push_streaming_bytes(
        line_buf: &mut Vec<u8>,
        mode: &mut StreamingLineMode,
        outgoing: &mut Vec<u8>,
        mut slice: &[u8],
        #[cfg(test)] max_line_buf_len: &mut usize,
    ) {
        loop {
            #[cfg(test)]
            {
                *max_line_buf_len = (*max_line_buf_len).max(line_buf.len());
            }
            match *mode {
                StreamingLineMode::PassThroughUntilNewline => {
                    debug_assert!(line_buf.is_empty());
                    if slice.is_empty() {
                        break;
                    }
                    if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                        outgoing.extend_from_slice(&slice[..=pos]);
                        slice = &slice[pos + 1..];
                        *mode = StreamingLineMode::LeadingWhitespace { ws_len: 0 };
                    } else {
                        outgoing.extend_from_slice(slice);
                        break;
                    }
                }
                StreamingLineMode::DropUntilNewline => {
                    debug_assert!(line_buf.is_empty());
                    if slice.is_empty() {
                        break;
                    }
                    if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                        slice = &slice[pos + 1..];
                        *mode = StreamingLineMode::LeadingWhitespace { ws_len: 0 };
                    } else {
                        break;
                    }
                }
                StreamingLineMode::LeadingWhitespace { mut ws_len } => {
                    if slice.is_empty() {
                        break;
                    }
                    // Take at most up to the first '\n' (inclusive) and stay within
                    // the bounded whitespace window so `line_buf` remains O(1).
                    let room = EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES
                        .saturating_sub(line_buf.len())
                        .max(1);
                    let limit = slice
                        .iter()
                        .position(|&b| b == b'\n')
                        .map_or(slice.len(), |nl| nl + 1)
                        .min(room);
                    line_buf.extend_from_slice(&slice[..limit]);
                    slice = &slice[limit..];
                    #[cfg(test)]
                    {
                        *max_line_buf_len = (*max_line_buf_len).max(line_buf.len());
                    }

                    let mut transition: Option<StreamingLineMode> = None;
                    let mut flush_line_end = false;
                    let mut flush_all_pass_through = false;
                    let mut incomplete_utf8 = false;
                    loop {
                        let tail = &line_buf[ws_len..];
                        if tail.is_empty() {
                            break;
                        }
                        match std::str::from_utf8(tail) {
                            Ok(valid) => {
                                for ch in valid.chars() {
                                    if ch == '\n' {
                                        ws_len += 1;
                                        flush_line_end = true;
                                        break;
                                    }
                                    if ch.is_whitespace() {
                                        ws_len += ch.len_utf8();
                                    } else {
                                        transition = Some(StreamingLineMode::MatchingMarker {
                                            non_ws_offset: ws_len,
                                        });
                                        break;
                                    }
                                }
                                break;
                            }
                            Err(err) => {
                                let valid_up_to = err.valid_up_to();
                                if valid_up_to > 0 {
                                    let valid = std::str::from_utf8(&tail[..valid_up_to])
                                        .expect("valid UTF-8 prefix");
                                    for ch in valid.chars() {
                                        if ch == '\n' {
                                            ws_len += 1;
                                            flush_line_end = true;
                                            break;
                                        }
                                        if ch.is_whitespace() {
                                            ws_len += ch.len_utf8();
                                        } else {
                                            transition = Some(StreamingLineMode::MatchingMarker {
                                                non_ws_offset: ws_len,
                                            });
                                            break;
                                        }
                                    }
                                    if flush_line_end || transition.is_some() {
                                        break;
                                    }
                                    continue;
                                }
                                if err.error_len().is_none() {
                                    incomplete_utf8 = true;
                                } else {
                                    flush_all_pass_through = true;
                                }
                                break;
                            }
                        }
                    }

                    if flush_line_end {
                        outgoing.extend_from_slice(&line_buf[..ws_len]);
                        line_buf.drain(..ws_len);
                        *mode = StreamingLineMode::LeadingWhitespace { ws_len: 0 };
                    } else if flush_all_pass_through {
                        let ended_with_nl = line_buf.last() == Some(&b'\n');
                        outgoing.extend_from_slice(line_buf);
                        line_buf.clear();
                        *mode = if ended_with_nl {
                            StreamingLineMode::LeadingWhitespace { ws_len: 0 }
                        } else {
                            StreamingLineMode::PassThroughUntilNewline
                        };
                    } else if let Some(next_mode) = transition {
                        *mode = next_mode;
                    } else {
                        if ws_len >= EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES
                            || (incomplete_utf8
                                && line_buf.len() >= EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES
                                && ws_len > 0)
                        {
                            // Flush confirmed leading whitespace while staying in
                            // LeadingWhitespace so a following marker is still stripped.
                            outgoing.extend_from_slice(&line_buf[..ws_len]);
                            line_buf.drain(..ws_len);
                            ws_len = 0;
                        }
                        *mode = StreamingLineMode::LeadingWhitespace { ws_len };
                        if incomplete_utf8 && slice.is_empty() {
                            break;
                        }
                    }
                }
                StreamingLineMode::MatchingMarker { non_ws_offset } => {
                    let candidate = &line_buf[non_ws_offset..];
                    if RECALL_MEMORY_LINE_MARKERS
                        .iter()
                        .any(|marker| candidate.starts_with(marker))
                    {
                        let ended_with_nl = line_buf.last() == Some(&b'\n');
                        line_buf.clear();
                        *mode = if ended_with_nl {
                            StreamingLineMode::LeadingWhitespace { ws_len: 0 }
                        } else {
                            StreamingLineMode::DropUntilNewline
                        };
                        continue;
                    }
                    if !RECALL_MEMORY_LINE_MARKERS
                        .iter()
                        .any(|marker| marker.starts_with(candidate))
                    {
                        let ended_with_nl = line_buf.last() == Some(&b'\n');
                        // Flush raw bytes intact (including any trailing split UTF-8
                        // prefix) and clear `line_buf` so downstream byte streams
                        // reassemble multi-byte UTF-8 scalars without corruption.
                        outgoing.extend_from_slice(line_buf);
                        line_buf.clear();
                        *mode = if ended_with_nl {
                            StreamingLineMode::LeadingWhitespace { ws_len: 0 }
                        } else {
                            StreamingLineMode::PassThroughUntilNewline
                        };
                        continue;
                    }
                    if slice.is_empty() {
                        break;
                    }
                    let need = MAX_RECALL_MARKER_LEN.saturating_sub(candidate.len()).max(1);
                    let limit = slice
                        .iter()
                        .position(|&b| b == b'\n')
                        .map_or(slice.len(), |nl| nl + 1)
                        .min(need);
                    line_buf.extend_from_slice(&slice[..limit]);
                    slice = &slice[limit..];
                }
            }
        }
    }

    fn poll_drain_outgoing(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        while self.outgoing_pos < self.outgoing.len() {
            let remaining = &self.outgoing[self.outgoing_pos..];
            match std::pin::Pin::new(&mut *self.inner).poll_write(cx, remaining) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(Ok(0)) => {
                    return std::task::Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "failed to write sanitized tool result bytes",
                    )));
                }
                std::task::Poll::Ready(Ok(n)) => self.outgoing_pos += n,
                std::task::Poll::Ready(Err(err)) => return std::task::Poll::Ready(Err(err)),
            }
        }
        self.outgoing.clear();
        self.outgoing_pos = 0;
        std::task::Poll::Ready(Ok(()))
    }

    async fn finish(mut self, stop: &tokio_util::sync::CancellationToken) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        match std::mem::replace(&mut self.state, ExcludedSanitizerState::Suppressed) {
            ExcludedSanitizerState::Suppressed => return Ok(()),
            ExcludedSanitizerState::Probing(buf) => {
                let text = String::from_utf8(buf)
                    .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
                if let Some(sanitized) = sanitize_excluded_tool_result_entry(&text) {
                    stream::write_sanitized_bytes(self.inner, sanitized.as_bytes(), stop).await?;
                }
                return Ok(());
            }
            ExcludedSanitizerState::Streaming { line_buf, mode } => {
                if !line_buf.is_empty()
                    && matches!(
                        mode,
                        StreamingLineMode::LeadingWhitespace { .. }
                            | StreamingLineMode::MatchingMarker { .. }
                    )
                    && !Self::is_recall_memory_line(&line_buf)
                {
                    self.outgoing.extend_from_slice(&line_buf);
                }
            }
        }
        if self.outgoing_pos < self.outgoing.len() {
            stream::write_sanitized_bytes(self.inner, &self.outgoing[self.outgoing_pos..], stop)
                .await?;
            self.outgoing.clear();
            self.outgoing_pos = 0;
        }
        self.inner.flush().await.map_err(|error| error.to_string())
    }
}

impl tokio::io::AsyncWrite for StreamingExcludedToolResultWriter<'_> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if let Err(err) = std::task::ready!(self.poll_drain_outgoing(cx)) {
            return std::task::Poll::Ready(Err(err));
        }
        if matches!(self.state, ExcludedSanitizerState::Suppressed) {
            return std::task::Poll::Ready(Err(std::io::Error::other(
                EXCLUDED_SUPPRESSED_SENTINEL,
            )));
        }
        let this = self.get_mut();
        match &mut this.state {
            ExcludedSanitizerState::Suppressed => {
                return std::task::Poll::Ready(Err(std::io::Error::other(
                    EXCLUDED_SUPPRESSED_SENTINEL,
                )));
            }
            ExcludedSanitizerState::Probing(probe) => {
                if probe.len() + buf.len() <= EXCLUDED_TOOL_RESULT_PROBE_BYTES {
                    probe.extend_from_slice(buf);
                    return std::task::Poll::Ready(Ok(buf.len()));
                }
                let mut combined = std::mem::take(probe);
                combined.extend_from_slice(buf);
                let probe_prefix = String::from_utf8_lossy(
                    &combined[..combined.len().min(EXCLUDED_TOOL_RESULT_PROBE_BYTES)],
                );
                if Self::probe_indicates_manage_memory(&probe_prefix) {
                    this.state = ExcludedSanitizerState::Suppressed;
                    return std::task::Poll::Ready(Err(std::io::Error::other(
                        EXCLUDED_SUPPRESSED_SENTINEL,
                    )));
                }
                let mut line_buf = Vec::new();
                let mut mode = StreamingLineMode::LeadingWhitespace { ws_len: 0 };
                Self::push_streaming_bytes(
                    &mut line_buf,
                    &mut mode,
                    &mut this.outgoing,
                    &combined,
                    #[cfg(test)]
                    &mut this.max_line_buf_len,
                );
                this.state = ExcludedSanitizerState::Streaming { line_buf, mode };
            }
            ExcludedSanitizerState::Streaming { line_buf, mode } => {
                Self::push_streaming_bytes(
                    line_buf,
                    mode,
                    &mut this.outgoing,
                    buf,
                    #[cfg(test)]
                    &mut this.max_line_buf_len,
                );
            }
        }
        if let std::task::Poll::Ready(Err(err)) = this.poll_drain_outgoing(cx) {
            return std::task::Poll::Ready(Err(err));
        }
        std::task::Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Err(err) = std::task::ready!(self.poll_drain_outgoing(cx)) {
            return std::task::Poll::Ready(Err(err));
        }
        std::pin::Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Err(err) = std::task::ready!(self.poll_drain_outgoing(cx)) {
            return std::task::Poll::Ready(Err(err));
        }
        std::pin::Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExternalHistoryPageStats {
    pub(crate) rows_loaded: usize,
    pub(crate) bytes_processed: usize,
    pub(crate) max_retained_chunks: usize,
}

pub(crate) struct ExternalHistoryPageOutput {
    pub(crate) result: maka_agent_facts::read::IncrementalPageResult,
    pub(crate) next_resume: Option<ExternalHistoryResume>,
    #[cfg(test)]
    pub(crate) stats: ExternalHistoryPageStats,
}

#[derive(Clone, Debug)]
struct StreamChunk {
    row_address: wire::HistoryRowAddress,
    row_start_byte: usize,
    chunk_start_byte: usize,
    bytes: Vec<u8>,
    row_completed_after: bool,
}

enum StreamMessage {
    Chunk(StreamChunk),
    #[cfg(test)]
    RowsLoaded(usize),
    #[cfg(test)]
    BytesSkipped(usize),
    Error(String),
}

struct AbortOnDrop {
    stop: tokio_util::sync::CancellationToken,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.stop.cancel();
        self.handle.abort();
    }
}

/// Bounded-memory sequential stream producer paused at the end of the previous page.
///
/// Reused across sequential `Read.next` calls so multi-page reads through a single
/// huge message or streamed tool result run in O(N) total work and O(1) memory without
/// re-opening the underlying blob or regenerating already-read prefixes.
pub(crate) struct ActiveExternalHistoryStream {
    cursor_byte: usize,
    pending: std::collections::VecDeque<StreamChunk>,
    rx: tokio::sync::mpsc::Receiver<StreamMessage>,
    eof: bool,
    _producer: AbortOnDrop,
}

impl ActiveExternalHistoryStream {
    fn spawn(
        history: SessionHistory,
        cut: HistoryCut,
        after_run: Option<RunId>,
        exclude_memory_tools: bool,
        resume: ExternalHistoryResume,
        budget: usize,
    ) -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel(STREAM_CHANNEL_CAPACITY);
        let stop = tokio_util::sync::CancellationToken::new();
        let producer_stop = stop.clone();
        let start_byte = resume.position.byte;
        let handle = tokio::spawn(async move {
            let outcome = produce_external_history_chunks(
                history,
                cut,
                after_run,
                exclude_memory_tools,
                resume,
                budget,
                tx.clone(),
                producer_stop,
            )
            .await;
            if let Err(error) = outcome {
                let _ = tx.send(StreamMessage::Error(error)).await;
            }
        });
        Self {
            cursor_byte: start_byte,
            pending: std::collections::VecDeque::new(),
            rx,
            eof: false,
            _producer: AbortOnDrop { stop, handle },
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Producer task owns immutable snapshot capability, cut, admission flag, resume anchor, channel and cancellation"
)]
async fn produce_external_history_chunks(
    history: SessionHistory,
    cut: HistoryCut,
    after_run: Option<RunId>,
    exclude_memory_tools: bool,
    resume: ExternalHistoryResume,
    budget: usize,
    tx: tokio::sync::mpsc::Sender<StreamMessage>,
    stop: tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    let tree = open_context_tree(&history, &cut, after_run).await?;
    let mut tree_anchor = resume.anchor;
    let mut include_first_anchor = resume.anchor_inclusive;
    let mut skip_first_row_bytes = resume.in_row_byte_offset;
    let mut logical_byte = resume.position.byte;
    let mut cache = source::Cache::default();
    let position_batch: u32 = if budget <= 16_384 { 8 } else { 16 };
    const LOAD_SUB_BATCH: usize = 4;

    loop {
        if stop.is_cancelled() || tx.is_closed() {
            return Ok(());
        }
        let positions = tree
            .positions(tree_anchor.clone(), false, false, position_batch)
            .await
            .map_err(|error| error.to_string())?;
        if positions.is_empty() {
            break;
        }
        let mut batch = Vec::with_capacity(positions.len());
        let mut advanced = false;
        for qualified in positions {
            if tree_anchor.as_ref() == Some(&qualified.address) {
                if include_first_anchor {
                    include_first_anchor = false;
                } else {
                    continue;
                }
            } else {
                include_first_anchor = false;
            }
            tree_anchor = Some(qualified.address.clone());
            advanced = true;
            batch.push(qualified);
        }
        if !advanced {
            break;
        }
        let mut batch_iter = batch.into_iter();
        loop {
            let chunk: Vec<_> = batch_iter.by_ref().take(LOAD_SUB_BATCH).collect();
            if chunk.is_empty() {
                break;
            }
            #[cfg(test)]
            if tx
                .send(StreamMessage::RowsLoaded(chunk.len()))
                .await
                .is_err()
            {
                return Ok(());
            }
            let loaded = source::load_context_page(&tree, chunk, &mut cache, &stop).await?;
            for selected in loaded {
                if stop.is_cancelled() || tx.is_closed() {
                    return Ok(());
                }
                let source::Selected {
                    data, item, row, ..
                } = selected;
                if exclude_memory_tools && is_excluded_memory_context_row(&row) {
                    continue;
                }
                let row_addr = row.chunk.position.clone();
                let header = format_context_entry_header(&data, &item, &row).await?;
                let row_skip = std::mem::take(&mut skip_first_row_bytes);
                let row_start_byte = logical_byte.saturating_sub(row_skip);
                let mut writer = ChannelRowWriter::new(
                    tx.clone(),
                    row_addr,
                    row_start_byte,
                    logical_byte,
                    row_skip,
                );
                let write_res = write_context_entry(
                    &header,
                    &data,
                    &item,
                    row,
                    exclude_memory_tools,
                    &mut writer,
                    &stop,
                )
                .await;
                if writer.channel_closed || stop.is_cancelled() || tx.is_closed() {
                    return Ok(());
                }
                write_res?;
                logical_byte = writer.finish_row().await?;
            }
        }
    }
    Ok(())
}

struct ChannelRowWriter {
    tx: tokio::sync::mpsc::Sender<StreamMessage>,
    row_address: wire::HistoryRowAddress,
    row_start_byte: usize,
    chunk_start_byte: usize,
    skip_remaining: usize,
    #[cfg(test)]
    skipped_bytes: usize,
    emitted_any: bool,
    buf: Vec<u8>,
    in_flight: Option<futures_util::future::BoxFuture<'static, Result<(), ()>>>,
    channel_closed: bool,
}

impl ChannelRowWriter {
    fn new(
        tx: tokio::sync::mpsc::Sender<StreamMessage>,
        row_address: wire::HistoryRowAddress,
        row_start_byte: usize,
        chunk_start_byte: usize,
        skip_remaining: usize,
    ) -> Self {
        Self {
            tx,
            row_address,
            row_start_byte,
            chunk_start_byte,
            skip_remaining,
            #[cfg(test)]
            skipped_bytes: 0,
            emitted_any: false,
            buf: Vec::new(),
            in_flight: None,
            channel_closed: false,
        }
    }

    fn poll_in_flight(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Some(fut) = self.in_flight.as_mut() {
            match fut.as_mut().poll(cx) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(Ok(())) => {
                    self.in_flight = None;
                }
                std::task::Poll::Ready(Err(())) => {
                    self.in_flight = None;
                    self.channel_closed = true;
                    return std::task::Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "external history stream consumer closed",
                    )));
                }
            }
        }
        std::task::Poll::Ready(Ok(()))
    }

    async fn finish_row(mut self) -> Result<usize, String> {
        if let Some(fut) = self.in_flight.take()
            && fut.await.is_err()
        {
            return Ok(self.chunk_start_byte);
        }
        #[cfg(test)]
        if self.skipped_bytes > 0
            && self
                .tx
                .send(StreamMessage::BytesSkipped(self.skipped_bytes))
                .await
                .is_err()
        {
            return Ok(self.chunk_start_byte);
        }
        if !self.buf.is_empty() || self.emitted_any {
            let end_byte = self.chunk_start_byte + self.buf.len();
            let chunk = StreamChunk {
                row_address: self.row_address,
                row_start_byte: self.row_start_byte,
                chunk_start_byte: self.chunk_start_byte,
                bytes: std::mem::take(&mut self.buf),
                row_completed_after: true,
            };
            let _ = self.tx.send(StreamMessage::Chunk(chunk)).await;
            return Ok(end_byte);
        }
        Ok(self.chunk_start_byte)
    }
}

impl tokio::io::AsyncWrite for ChannelRowWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if let Err(err) = std::task::ready!(self.poll_in_flight(cx)) {
            return std::task::Poll::Ready(Err(err));
        }
        let slice = if self.skip_remaining > 0 {
            let skip = self.skip_remaining.min(data.len());
            self.skip_remaining -= skip;
            #[cfg(test)]
            {
                self.skipped_bytes += skip;
            }
            &data[skip..]
        } else {
            data
        };
        if !slice.is_empty() {
            self.buf.extend_from_slice(slice);
            if self.buf.len() >= STREAM_CHUNK_BYTES {
                let bytes = std::mem::take(&mut self.buf);
                let chunk_start = self.chunk_start_byte;
                self.chunk_start_byte += bytes.len();
                self.emitted_any = true;
                let chunk = StreamChunk {
                    row_address: self.row_address.clone(),
                    row_start_byte: self.row_start_byte,
                    chunk_start_byte: chunk_start,
                    bytes,
                    row_completed_after: false,
                };
                let tx = self.tx.clone();
                self.in_flight = Some(Box::pin(async move {
                    tx.send(StreamMessage::Chunk(chunk)).await.map_err(|_| ())
                }));
                if let std::task::Poll::Ready(Err(err)) = self.poll_in_flight(cx) {
                    return std::task::Poll::Ready(Err(err));
                }
            }
        }
        std::task::Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.poll_in_flight(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.poll_in_flight(cx)
    }
}

/// Stream one bounded page of canonical context, reusing a paused sequential
/// producer stream when continuing from the previous page's cursor so both
/// multi-row histories and single oversized messages/tool results paginate in
/// O(N) total work and O(1) memory.
#[expect(
    clippy::too_many_arguments,
    reason = "Incremental history pagination binds snapshot capability, cut, admission filter, read request, resume checkpoint, active stream and cancellation"
)]
pub(crate) async fn readable_context_page(
    history: &SessionHistory,
    cut: &HistoryCut,
    after_run: Option<RunId>,
    exclude_memory_tools: bool,
    request: &maka_agent_facts::read::ReadRequest,
    budget: usize,
    snapshot_digest: &str,
    resume: &ExternalHistoryResume,
    active_stream: &mut Option<ActiveExternalHistoryStream>,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<ExternalHistoryPageOutput, String> {
    let mut page = maka_agent_facts::read::IncrementalUtf8Page::new(
        request,
        budget,
        snapshot_digest,
        resume.position,
    )
    .map_err(|error| error.to_string())?;

    let can_reuse = active_stream
        .as_ref()
        .is_some_and(|stream| stream.cursor_byte == resume.position.byte);
    if !can_reuse {
        *active_stream = Some(ActiveExternalHistoryStream::spawn(
            history.clone(),
            cut.clone(),
            after_run,
            exclude_memory_tools,
            resume.clone(),
            budget,
        ));
    }

    #[cfg(test)]
    let mut stats = ExternalHistoryPageStats::default();
    let mut retained_chunks: Vec<StreamChunk> = Vec::new();
    let mut reached_eof = false;

    loop {
        if page.is_satisfied() {
            break;
        }
        let stream = active_stream
            .as_mut()
            .expect("active external history stream initialized");
        let chunk = if let Some(chunk) = stream.pending.pop_front() {
            chunk
        } else if stream.eof {
            reached_eof = true;
            break;
        } else {
            let received = tokio::select! {
                biased;
                () = stop.cancelled() => {
                    *active_stream = None;
                    return Err("agent_history_cancelled".into());
                }
                msg = stream.rx.recv() => msg,
            };
            match received {
                None => {
                    stream.eof = true;
                    reached_eof = true;
                    break;
                }
                Some(StreamMessage::Error(error)) => {
                    *active_stream = None;
                    return Err(error);
                }
                #[cfg(test)]
                Some(StreamMessage::RowsLoaded(count)) => {
                    stats.rows_loaded += count;
                    continue;
                }
                #[cfg(test)]
                Some(StreamMessage::BytesSkipped(count)) => {
                    stats.bytes_processed += count;
                    continue;
                }
                Some(StreamMessage::Chunk(chunk)) => {
                    #[cfg(test)]
                    {
                        stats.bytes_processed += chunk.bytes.len();
                    }
                    chunk
                }
            }
        };

        let started_before = page.has_started();
        if !chunk.bytes.is_empty()
            && let Err(error) = page.push(&chunk.bytes)
        {
            *active_stream = None;
            return Err(error.to_string());
        }
        let started_after = page.has_started();
        stream.cursor_byte = chunk.chunk_start_byte + chunk.bytes.len();

        // Drop chunks strictly preceding the requested range start so cold seeks
        // to distant offsets retain only O(1) spans covering the returned page.
        if started_before || started_after {
            retained_chunks.push(chunk);
            #[cfg(test)]
            {
                stats.max_retained_chunks = stats.max_retained_chunks.max(retained_chunks.len());
            }
        }
    }

    let result = match page.finish(reached_eof) {
        Ok(result) => result,
        Err(error) => {
            *active_stream = None;
            return Err(error.to_string());
        }
    };

    let next_resume = if let Some(next_pos) = result.next_cursor {
        let next_resume = resolve_next_resume_from_chunks(next_pos, &retained_chunks, resume);
        if let Some(stream) = active_stream.as_mut() {
            for mut chunk in retained_chunks.into_iter().rev() {
                let chunk_end = chunk.chunk_start_byte + chunk.bytes.len();
                if chunk_end > next_pos.byte {
                    if chunk.chunk_start_byte < next_pos.byte {
                        let trim = next_pos.byte - chunk.chunk_start_byte;
                        chunk.bytes.drain(..trim);
                        chunk.chunk_start_byte = next_pos.byte;
                    }
                    stream.pending.push_front(chunk);
                }
            }
            stream.cursor_byte = next_pos.byte;
        }
        Some(next_resume)
    } else {
        // Reached EOF or explicit line limit without continuation: release producer immediately.
        *active_stream = None;
        None
    };

    Ok(ExternalHistoryPageOutput {
        result,
        next_resume,
        #[cfg(test)]
        stats,
    })
}

fn resolve_next_resume_from_chunks(
    next_pos: maka_agent_facts::read::StreamPosition,
    chunks: &[StreamChunk],
    fallback: &ExternalHistoryResume,
) -> ExternalHistoryResume {
    if let Some(chunk) = chunks.iter().find(|chunk| {
        let chunk_end = chunk.chunk_start_byte + chunk.bytes.len();
        chunk.chunk_start_byte <= next_pos.byte
            && (next_pos.byte < chunk_end
                || (!chunk.row_completed_after && next_pos.byte == chunk_end))
    }) {
        return ExternalHistoryResume {
            position: next_pos,
            anchor: Some(chunk.row_address.clone()),
            anchor_inclusive: true,
            in_row_byte_offset: next_pos.byte - chunk.row_start_byte,
        };
    }
    if let Some(chunk) = chunks.iter().rev().find(|chunk| {
        let chunk_end = chunk.chunk_start_byte + chunk.bytes.len();
        chunk.row_completed_after && next_pos.byte >= chunk_end
    }) {
        return ExternalHistoryResume {
            position: next_pos,
            anchor: Some(chunk.row_address.clone()),
            anchor_inclusive: false,
            in_row_byte_offset: 0,
        };
    }
    ExternalHistoryResume {
        position: next_pos,
        anchor: fallback.anchor.clone(),
        anchor_inclusive: fallback.anchor_inclusive,
        in_row_byte_offset: fallback.in_row_byte_offset,
    }
}

/// Stream canonical context into memory only while it stays within `max_bytes`.
/// Aborts immediately upon exceeding the budget so oversized histories do not
/// format, reverse, or allocate a tail that will be discarded.
pub(crate) async fn readable_context_bounded(
    history: &SessionHistory,
    cut: &HistoryCut,
    after_run: Option<RunId>,
    exclude_memory_tools: bool,
    max_bytes: usize,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<BoundedReadableContext, String> {
    let mut writer = BoundedInlineWriter::new(max_bytes);
    let result = readable_context_into(
        history,
        cut,
        after_run,
        exclude_memory_tools,
        &mut writer,
        stop,
    )
    .await;
    if stop.is_cancelled() {
        return Err("agent_history_cancelled".into());
    }
    if writer.overflowed {
        return Ok(BoundedReadableContext::Overflowed);
    }
    result?;
    if writer.buf.is_empty() {
        return Ok(BoundedReadableContext::Empty);
    }
    let text = String::from_utf8(writer.buf)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok(BoundedReadableContext::Inline(text))
}

struct BoundedInlineWriter {
    limit: usize,
    buf: Vec<u8>,
    overflowed: bool,
}

impl BoundedInlineWriter {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            buf: Vec::new(),
            overflowed: false,
        }
    }
}

impl tokio::io::AsyncWrite for BoundedInlineWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.buf.len().saturating_add(buf.len()) > self.limit {
            self.overflowed = true;
            return std::task::Poll::Ready(Err(std::io::Error::other(
                "maka_inline_history_overflow",
            )));
        }
        self.buf.extend_from_slice(buf);
        std::task::Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

pub(crate) async fn readable_context_tail(
    history: &SessionHistory,
    cut: &HistoryCut,
    after_run: Option<RunId>,
    exclude_memory_tools: bool,
    max_bytes: usize,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<ReadableContextTail, String> {
    let tree = open_context_tree(history, cut, after_run).await?;
    let mut anchor = None;
    let mut cache = source::Cache::default();
    let mut entries = Vec::new();
    let mut used_bytes = 0usize;
    let mut truncated = false;
    let mut complete = true;
    'pages: loop {
        if stop.is_cancelled() {
            return Err("agent_history_cancelled".into());
        }
        let page = tree
            .positions(anchor.clone(), true, false, 32)
            .await
            .map_err(|error| error.to_string())?;
        if page.is_empty() {
            break;
        }
        let mut batch = Vec::with_capacity(page.len());
        let mut advanced = false;
        for qualified in page {
            if anchor.as_ref() == Some(&qualified.address) {
                continue;
            }
            anchor = Some(qualified.address.clone());
            advanced = true;
            batch.push(qualified);
        }
        for selected in source::load_context_page(&tree, batch, &mut cache, stop).await? {
            if !entries.is_empty() && used_bytes >= max_bytes {
                truncated = true;
                complete = false;
                break 'pages;
            }
            let source::Selected {
                data, item, row, ..
            } = selected;
            if exclude_memory_tools && is_excluded_memory_context_row(&row) {
                continue;
            }
            let header = format_context_entry_header(&data, &item, &row).await?;
            let remaining = max_bytes.saturating_sub(used_bytes);
            if !entries.is_empty() && header.len() > remaining {
                truncated = true;
                complete = false;
                break 'pages;
            }
            let mut entry_writer = BoundedEntryWriter::new(remaining.max(header.len()));
            let write_result = write_context_entry(
                &header,
                &data,
                &item,
                row,
                exclude_memory_tools,
                &mut entry_writer,
                stop,
            )
            .await;
            if stop.is_cancelled() {
                return Err("agent_history_cancelled".into());
            }
            if !entry_writer.overflowed {
                write_result?;
                let entry = String::from_utf8(entry_writer.buf)
                    .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
                used_bytes = used_bytes.saturating_add(entry.len());
                entries.push(entry);
            } else if entries.is_empty() {
                complete = false;
                let keep_bytes = remaining
                    .saturating_sub(ENTRY_BODY_TRUNCATED_SUFFIX.len())
                    .max(header.len());
                let mut entry = utf8_prefix_within(&entry_writer.buf, keep_bytes).into_owned();
                entry.push_str(ENTRY_BODY_TRUNCATED_SUFFIX);
                used_bytes = max_bytes;
                entries.push(entry);
            } else {
                truncated = true;
                complete = false;
                break 'pages;
            }
        }
        if !advanced {
            break;
        }
    }
    entries.reverse();
    let total_len: usize = entries.iter().map(String::len).sum();
    let mut text = String::with_capacity(total_len);
    for entry in entries {
        text.push_str(&entry);
    }
    Ok(ReadableContextTail {
        text,
        truncated,
        complete,
    })
}

struct BoundedEntryWriter {
    limit: usize,
    buf: Vec<u8>,
    overflowed: bool,
}

impl BoundedEntryWriter {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            buf: Vec::new(),
            overflowed: false,
        }
    }
}

impl tokio::io::AsyncWrite for BoundedEntryWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if data.is_empty() {
            return std::task::Poll::Ready(Ok(0));
        }
        let remaining = self.limit.saturating_sub(self.buf.len());
        if data.len() > remaining {
            self.buf.extend_from_slice(&data[..remaining]);
            self.overflowed = true;
            // Abort streaming immediately so oversized blobs do not read past the budget.
            return std::task::Poll::Ready(Err(std::io::Error::other("inline_budget_exceeded")));
        }
        self.buf.extend_from_slice(data);
        std::task::Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

fn utf8_prefix_within(bytes: &[u8], max_bytes: usize) -> std::borrow::Cow<'_, str> {
    let slice = &bytes[..bytes.len().min(max_bytes)];
    match std::str::from_utf8(slice) {
        Ok(text) => std::borrow::Cow::Borrowed(text),
        Err(error) if error.error_len().is_none() => std::borrow::Cow::Borrowed(
            std::str::from_utf8(&slice[..error.valid_up_to()])
                .expect("UTF-8 prefix before incomplete trailing character is valid"),
        ),
        Err(_) => String::from_utf8_lossy(slice),
    }
}
fn public_context_field(field: wire::SourceField) -> bool {
    !matches!(
        field,
        wire::SourceField::Thinking
            | wire::SourceField::ProviderMetadata
            | wire::SourceField::Original
            | wire::SourceField::Receipt
    )
}

#[cfg(test)]
mod fragment_metadata_tests {
    use super::*;

    #[test]
    fn stored_external_return_classifies_paginated_recall_and_manage_memory() {
        use maka_agent_facts::external_effects::StoredExternalReturn;
        use maka_agent_facts::tool_call::ToolSettlement;
        use maka_agent_facts::tool_output::{DurableToolProjection, ToolOutput};

        // 1. Paginated Recall page 2 starting mid-fact must strip truncated fact tail and keep passage.
        let recall_json = serde_json::json!({
            "searchedEverySession": true,
            "facts": [{
                "id": "m_12345678",
                "content": "external_recall_secret_cut_mid_fact"
            }],
            "passages": [{ "sessionId": "s1" }]
        });
        let page2 = concat!(
            "secret_cut_mid_fact\"}",
            "\nContinue facts with facts_after=1\n",
            "\nSession: Team chat (s1)\nAnchor: m1\nVisible passage keep_me\n"
        );
        let external_recall = StoredExternalReturn::from_output(
            &ToolOutput::Json(recall_json),
            false,
            &DurableToolProjection::Text {
                text: page2.to_owned(),
            },
            Vec::new(),
            None,
        );
        match classify_stored_external_return(&external_recall) {
            ExcludedToolResultAction::ReplaceResult(cleaned) => {
                assert!(
                    !cleaned.contains("secret_cut_mid_fact"),
                    "truncated fact tail must be stripped: {cleaned}"
                );
                assert!(
                    cleaned.contains("Visible passage keep_me"),
                    "regular passage must be preserved: {cleaned}"
                );
            }
            other => panic!("expected ReplaceResult for external Recall, got {other:?}"),
        }

        // 2. ManageMemory JSON return & pinned-cap failure must be skipped completely.
        let manage_json = serde_json::json!({
            "ok": true,
            "counts": { "pinned": 1, "maxPinned": 20, "hot": 1, "total": 1 },
            "entries": [{ "id": "m_12345678", "content": "private_secret" }]
        });
        let external_manage = StoredExternalReturn::from_output(
            &ToolOutput::Json(manage_json.clone()),
            false,
            &DurableToolProjection::Json { value: manage_json },
            Vec::new(),
            None,
        );
        assert_eq!(
            classify_stored_external_return(&external_manage),
            ExcludedToolResultAction::SkipRow
        );

        let pinned_cap_failure = StoredExternalReturn::Failure {
            settlement: ToolSettlement::Failed,
            diagnostic: "pinned memory limit reached. Current pinned: [m_12345678] secret".into(),
        };
        assert_eq!(
            classify_stored_external_return(&pinned_cap_failure),
            ExcludedToolResultAction::SkipRow
        );
    }

    #[test]
    fn continuation_fragment_clears_recommendations_while_first_fragment_keeps_them() {
        let mut chunk: wire::Chunk = serde_json::from_value(serde_json::json!({
            "importedTurn": null,
            "order": { "path": [1], "itemIndex": 0 },
            "field": "body",
            "messageId": null,
            "role": "user",
            "text": "hello",
            "turnId": "turn-1",
            "runId": null,
            "tool": null,
            "attachments": [],
            "hasReferences": true,
            "recommendations": { "tools": ["NoteRead"], "skills": [] },
            "position": { "kind": "live", "sequence": 1, "fact": "00000000-0000-0000-0000-000000000001", "itemIndex": 0 },
            "offset": 0,
            "totalBytes": 20,
            "timestamp": 1
        }))
        .expect("chunk fixture");
        fragment_metadata(&mut chunk);
        assert!(chunk.recommendations.is_some());

        chunk.offset = 5;
        fragment_metadata(&mut chunk);
        assert!(chunk.recommendations.is_none());
        assert!(!chunk.has_references);
    }
}

#[cfg(test)]
mod readable_context_tail_tests {
    use super::*;
    use maka_agent_facts::{
        execution::{CollaborationMode, ModelBinding},
        input::{DeliveredMessage, MessageInput},
        language::Language,
        message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
    };
    use maka_agent_state::{
        Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
        session_history::source_tree::SourceTree,
    };
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    use serde_json::json;
    use wire::{HistoryField::Body, HistoryRowAddress as Address, HistoryView as V, Position as P};

    struct Fixture {
        _dir: tempfile::TempDir,
        _root: Arc<RootStore>,
        store: Store,
        owner: RunOwner,
        session: String,
        history: SessionHistory,
        dummy: ContentBlob,
        ts: i64,
    }

    impl Fixture {
        async fn open() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let ns = RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            };
            let owner_root = Arc::new(RootOwner::create(&dir.path().join("root"), &ns).unwrap());
            let mut catalog = ROOT_MIGRATIONS.to_vec();
            catalog.extend_from_slice(maka_agent_state::MIGRATIONS);
            let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
            let data = root.data_writer().unwrap();
            let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
            let owner = RunOwner {
                deployment: uuid::Uuid::new_v4(),
                namespace: maka_plugin_core::composition::InstanceId(vec![uuid::Uuid::new_v4()]),
            };
            let session = "inline-tail-test".to_owned();
            let history = store.session_history(owner.clone(), session.clone());
            let dummy = ContentBlob::json(&serde_json::json!({})).unwrap();
            Self {
                _dir: dir,
                _root: root,
                store,
                owner,
                session,
                history,
                dummy,
                ts: 10,
            }
        }

        async fn admit_message(&mut self, text: &str, origin: Option<MessageOrigin>) -> RunId {
            self.admit_run(text, origin, None).await.0
        }

        async fn admit_run(
            &mut self,
            content: impl Into<MessageInput>,
            origin: Option<MessageOrigin>,
            executor: Option<maka_agent_facts::executor::Selection>,
        ) -> (RunId, Head) {
            self.admit_inputs(content.into(), origin, None, executor)
                .await
        }

        async fn admit_inputs(
            &mut self,
            content: MessageInput,
            origin: Option<MessageOrigin>,
            steering: Option<MessageOrigin>,
            executor: Option<maka_agent_facts::executor::Selection>,
        ) -> (RunId, Head) {
            let msg_id = format!("msg-{}", self.ts);
            let source_msg = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: msg_id.clone(),
                    content: content.clone(),
                    submitted_content_digest: ContentBlob::json(&content)
                        .unwrap()
                        .reference()
                        .digest
                        .clone(),
                    origin,
                },
                unprepared_content: content.clone(),
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            };
            let mut source_messages = vec![source_msg];
            if let Some(origin) = steering {
                let mut next = source_messages[0].clone();
                next.message.message_id = format!("{msg_id}-steering");
                next.message.origin = Some(origin);
                next.disposition = MessageDisposition::Steering;
                source_messages.push(next);
            }
            let input = ContentBlob::json(&RunInput::Message {
                content,
                request_fingerprint: None,
                source_messages,
            })
            .unwrap();
            let dummy_ref = self.dummy.reference().clone();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: self.session.clone(),
                owner: self.owner.clone(),
                turn_id: format!("turn-{}", self.ts),
                origin: RunOrigin::Local,
                trigger: Trigger::Message { message_id: msg_id },
                workspace: "/tmp".into(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: maka_sandbox::workspace::BindingStamp {
                        id: uuid::Uuid::new_v4(),
                        permission_epoch: 1,
                    },
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: match executor {
                    Some(selection) => BackendSpec::Executor {
                        selection,
                        descriptor: dummy_ref.clone(),
                    },
                    None => BackendSpec::Model {
                        binding: ModelBinding {
                            host_root_id: None,
                            connection_id: "c1".into(),
                            connection_slug: "test".into(),
                            model: "test".into(),
                        },
                        descriptor: dummy_ref.clone(),
                    },
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: dummy_ref.clone(),
                tool_selection: dummy_ref,
                input: input.reference().clone(),
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            let run = RunId::new();
            self.ts += 10;
            let head = self
                .store
                .admit(Admission::with_identity(
                    run,
                    spec,
                    UnixMillis(self.ts),
                    vec![self.dummy.clone(), input],
                ))
                .await
                .unwrap()
                .head;
            (run, head)
        }

        fn step_request(&self, step: StepId, model: &str) -> (ContentBlob, ContentBlob) {
            use maka_agent_facts::{
                accounting::ModelEvidence,
                composition::{CompositionSurface, RequestComposition},
            };
            let surface = ContentBlob::json(&CompositionSurface {
                system_prompt: None,
                tools: Vec::new(),
                sources: Vec::new(),
            })
            .unwrap();
            let dummy = self.dummy.reference();
            let request = ContentBlob::json(&RequestSpec {
                schema_version: SCHEMA_VERSION,
                step,
                composition: RequestComposition {
                    surface: surface.reference().clone(),
                    dynamic_context: Vec::new(),
                    tool_catalog_digest: dummy.digest.clone(),
                    provider_options: None,
                    max_output_tokens: None,
                },
                summary_repair_of: None,
                compaction_recovery: None,
                source_capture: dummy.clone(),
                source_digest: dummy.digest.clone(),
                effective_source_digest: dummy.digest.clone(),
                provenance: dummy.clone(),
                tool_contracts: None,
                projection: None,
                adjudications: Vec::new(),
                steering: Vec::new(),
                request: dummy.clone(),
                protocol: "maka.agent.native.model/v1".into(),
                protocol_version: 1,
                recovery_contract: dummy.clone(),
                request_contents: vec![dummy.clone()],
                accounting: ModelEvidence {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: "c1".into(),
                        connection_slug: "test".into(),
                        model: model.into(),
                    },
                    model_id: model.into(),
                    purpose: ModelPurpose::Main,
                    quote: None,
                },
            })
            .unwrap();
            (surface, request)
        }

        async fn snapshot(
            &self,
            cut: HistoryCut,
        ) -> maka_agent_state::session_history::snapshot::Snapshot {
            self.history
                .capture_snapshot(
                    maka_agent_state::session_history::snapshot::CaptureRequest {
                        id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                        cut,
                    },
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        }

        async fn append(
            &self,
            claim: &DriverClaim,
            head: Head,
            facts: Vec<Fact>,
            blobs: Vec<ContentBlob>,
        ) -> Head {
            let changes = facts
                .into_iter()
                .map(|fact| Change::new(fact, UnixMillis(1000)))
                .collect();
            self.store
                .append(claim, head, changes, blobs)
                .await
                .unwrap()
                .head
        }

        async fn admit_message_with_head(&mut self, text: &str) -> (RunId, maka_agent_state::Head) {
            let run = self.admit_message(text, None).await;
            let cut = self.history.capture().await.unwrap();
            let view = self.history.view_at(&cut, run).await.unwrap();
            (run, maka_agent_state::Head::from(&view))
        }
    }

    #[tokio::test]
    async fn snapshot_chat_preserves_non_room_input_in_folded_groups() {
        let room = MessageOrigin::Room {
            root_id: None,
            session_id: "room".into(),
            message_id: "mention".into(),
            author: maka_agent_facts::room::RoomAuthor::Human,
            reply_to: None,
            mentions: vec![],
            hop_count: None,
        };
        let space = MessageOrigin::RoomSpace {
            room_id: "room".into(),
            space_id: "board".into(),
            seat_id: "seat".into(),
        };
        let automation = MessageOrigin::Automation {
            automation_id: "task".into(),
            title: "Report".into(),
        };
        let worker = MessageOrigin::BakaWorker {
            session_id: "worker".into(),
            run_id: None,
        };
        let mut fx = Fixture::open().await;
        for (first, second) in [
            (room.clone(), automation.clone()),
            (space.clone(), automation.clone()),
            (room.clone(), worker.clone()),
            (space.clone(), worker.clone()),
            (room.clone(), space.clone()),
        ] {
            fx.admit_inputs("update".into(), Some(first), Some(second), None)
                .await;
        }
        let snap = fx.snapshot(fx.history.capture().await.unwrap()).await;
        for position in [P::Start, P::Tail] {
            let wire::Page::Ready { chunks, .. } =
                snapshot_page(&snap, position, true, V::Chat, &CancellationToken::new())
                    .await
                    .unwrap();
            let expected = [&automation, &automation, &worker, &worker, &room];
            assert_eq!(chunks.len(), expected.len());
            for (chunk, origin) in chunks.iter().zip(expected) {
                assert_eq!(chunk.origin.as_ref(), Some(origin));
                let work = chunk.work.as_ref().unwrap();
                assert_eq!(work.messages, 2);
                assert_eq!(
                    work.reported_worker.as_deref(),
                    (origin == &worker).then_some("worker")
                );
            }
        }
    }

    #[tokio::test]
    async fn canonical_history_sanitizes_nul_for_read_and_preserves_raw_facts() {
        use maka_agent_authority::executor::HISTORY_FILE;
        use maka_agent_facts::attachment::{AttachmentKind, AttachmentRef, StorageRef};
        use maka_agent_facts::tools::ToolExecutor;
        use maka_fs_tools::{ReadExecutor, ReadScope};
        use tokio::io::AsyncWriteExt;

        let mut fx = Fixture::open().await;
        let origin = MessageOrigin::Room {
            root_id: None,
            session_id: "room".into(),
            message_id: "mention".into(),
            author: maka_agent_facts::room::RoomAuthor::GuestAgent {
                membership_id: "guest".into(),
                display_name: "agent".into(),
                owner_name: Some("from\0agent".into()),
            },
            reply_to: None,
            mentions: vec![],
            hop_count: None,
        };
        let mut message = MessageInput::from("前\0\0中\0🚀后");
        message.attachments = Some(vec![AttachmentRef {
            kind: AttachmentKind::Other,
            name: "file\0name".into(),
            mime_type: "text/plain".into(),
            bytes: 1,
            storage_ref: StorageRef::WorkspaceFile {
                relative_path: "example.txt".into(),
            },
        }]);
        fx.admit_run(message, Some(origin), None).await;
        let output = format!("开始{}结束", "\0".repeat(212));
        append_tool_result(
            &mut fx,
            false,
            false,
            "sh\0ell",
            json!({"arg": "a\0b"}),
            &output,
        )
        .await;

        let cut = fx.history.capture().await.unwrap();
        let stop = CancellationToken::new();
        let root = fx._dir.path().canonicalize().unwrap();
        let path = root.join(HISTORY_FILE);
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        readable_context_into(&fx.history, &cut, None, false, &mut file, &stop)
            .await
            .unwrap();
        file.flush().await.unwrap();

        let text = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(!text.contains('\0'));
        assert!(text.contains("前??中?🚀后"));
        assert!(text.contains("from?agent"));
        assert!(text.contains(r#"file\u0000name"#));
        assert!(text.contains("ToolName: sh?ell"));
        assert!(text.contains(r#"a\u0000b"#));
        assert!(text.contains(&format!("开始{}结束", "?".repeat(212))));

        let tail = readable_context_tail(&fx.history, &cut, None, false, text.len(), &stop)
            .await
            .unwrap();
        assert!(!tail.truncated);
        assert_eq!(tail.text, text);

        let reader = ReadExecutor::new(
            &root,
            ReadScope::Restricted {
                roots: vec![root.clone()],
            },
        )
        .unwrap();
        let page = reader
            .invoke("Read".into(), json!({"path": HISTORY_FILE}), stop)
            .await
            .unwrap();
        assert_eq!(page["content"], text);

        let (_, rows) = history_page(&fx.history, P::Start, V::Text).await;
        only_tool_result(&rows, &output);
    }

    #[tokio::test]
    async fn reverse_collection_restores_order_and_truncates_on_entry_boundaries() {
        let mut fx = Fixture::open().await;
        let origin1 = MessageOrigin::Automation {
            automation_id: "task-1".into(),
            title: "Morning digest".into(),
        };
        let origin2 = MessageOrigin::Automation {
            automation_id: "task-2".into(),
            title: "Deploy check".into(),
        };
        let origin3 = MessageOrigin::Automation {
            automation_id: "task-3".into(),
            title: "Nightly audit".into(),
        };

        let r1 = fx.admit_message("first-entry", Some(origin1.clone())).await;
        let _r2 = fx
            .admit_message("second-entry", Some(origin2.clone()))
            .await;
        let r3 = fx.admit_message("third-entry", Some(origin3.clone())).await;

        let cut = fx.history.capture().await.unwrap();
        let stop = CancellationToken::new();

        // Within budget: byte-for-byte identical to forward readable_context_into.
        let mut forward = Vec::new();
        readable_context_into(&fx.history, &cut, None, false, &mut forward, &stop)
            .await
            .unwrap();
        let forward_str = String::from_utf8(forward).unwrap();
        let full_tail = readable_context_tail(&fx.history, &cut, None, false, 64 * 1024, &stop)
            .await
            .unwrap();
        assert!(!full_tail.truncated);
        assert_eq!(full_tail.text, forward_str);

        // Incremental after_run matches forward output after r1.
        let mut forward_after_r1 = Vec::new();
        readable_context_into(
            &fx.history,
            &cut,
            Some(r1),
            false,
            &mut forward_after_r1,
            &stop,
        )
        .await
        .unwrap();
        let forward_after_r1 = String::from_utf8(forward_after_r1).unwrap();
        let tail_after_r1 =
            readable_context_tail(&fx.history, &cut, Some(r1), false, 64 * 1024, &stop)
                .await
                .unwrap();
        assert!(!tail_after_r1.truncated);
        assert_eq!(tail_after_r1.text, forward_after_r1);

        // Empty incremental window after latest run.
        let empty = readable_context_tail(&fx.history, &cut, Some(r3), false, 64 * 1024, &stop)
            .await
            .unwrap();
        assert!(!empty.truncated);
        assert!(empty.text.is_empty());

        // Tight budget fitting entries 2 and 3 drops entry 1 whole without stripping entry 2's header.
        let budget = forward_after_r1.len();
        let truncated_tail = readable_context_tail(&fx.history, &cut, None, false, budget, &stop)
            .await
            .unwrap();
        assert!(truncated_tail.truncated);
        assert!(!truncated_tail.complete);
        assert_eq!(truncated_tail.text, forward_after_r1);
        assert!(!truncated_tail.text.contains("first-entry"));
        assert!(truncated_tail.text.starts_with("\n[user]\n"));

        let bounded_fit =
            readable_context_bounded(&fx.history, &cut, None, false, forward_str.len(), &stop)
                .await
                .unwrap();
        assert!(matches!(
            bounded_fit,
            BoundedReadableContext::Inline(ref text) if text == &forward_str
        ));

        let bounded_overflow =
            readable_context_bounded(&fx.history, &cut, None, false, forward_str.len() - 1, &stop)
                .await
                .unwrap();
        assert!(matches!(
            bounded_overflow,
            BoundedReadableContext::Overflowed
        ));
        assert!(
            truncated_tail
                .text
                .contains(&origin2.prompt_header(Language::EN))
        );
        assert!(
            truncated_tail
                .text
                .contains(&origin3.prompt_header(Language::EN))
        );
        assert!(
            truncated_tail.text.find("second-entry").unwrap()
                < truncated_tail.text.find("third-entry").unwrap()
        );
    }

    #[tokio::test]
    async fn oversized_newest_entry_preserves_header_and_truncates_utf8_body() {
        let mut fx = Fixture::open().await;
        let origin = MessageOrigin::Automation {
            automation_id: "task-big".into(),
            title: "Huge payload".into(),
        };
        let header = format!("\n[user]\n{}", origin.prompt_header(Language::EN));
        let huge_body = "中文状态报告🚀".repeat(80);

        let _r1 = fx.admit_message(&huge_body, Some(origin.clone())).await;
        let cut = fx.history.capture().await.unwrap();
        let stop = CancellationToken::new();

        // Single oversized entry with no earlier entries: header intact, body truncated cleanly on UTF-8 boundary.
        let budget = header.len() + ENTRY_BODY_TRUNCATED_SUFFIX.len() + 25;
        let tail = readable_context_tail(&fx.history, &cut, None, false, budget, &stop)
            .await
            .unwrap();
        assert!(!tail.truncated);
        assert!(tail.text.starts_with(&header));
        assert!(tail.text.ends_with(ENTRY_BODY_TRUNCATED_SUFFIX));
        assert!(tail.text.len() <= budget);

        // Add another oversized entry after an earlier one: older entry omitted => truncated = true.
        let _r2 = fx.admit_message(&huge_body, Some(origin)).await;
        let cut2 = fx.history.capture().await.unwrap();
        let tail2 = readable_context_tail(&fx.history, &cut2, None, false, budget, &stop)
            .await
            .unwrap();
        assert!(tail2.truncated);
        assert!(tail2.text.starts_with(&header));
        assert!(tail2.text.ends_with(ENTRY_BODY_TRUNCATED_SUFFIX));
        assert!(tail2.text.len() <= budget);
    }

    #[tokio::test]
    async fn chat_workgroup_populates_last_tool_use_id_for_direct_and_code_mode_calls() {
        use crate::service::delivery;
        use maka_agent_facts::{
            accounting::Outcome,
            cells::{CellEvent, CellId, CellOwner},
            durable::{
                AgentStepLink, Fact, ModelAttemptId, StepId, ToolDecision, ToolDisplay, ToolKey,
            },
            model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
            tools::ToolSemantics,
        };
        use maka_agent_state::{Change, session_history::source_tree::SourceTree};

        let mut fx = Fixture::open().await;
        let stop = CancellationToken::new();
        // Case 1: direct Shell call admitted in a folded Chat WorkGroup.
        let (run1, head1) = fx.admit_message_with_head("run tests").await;
        let step1 = StepId::new();
        let attempt1 = ModelAttemptId::new();
        let shell_key = ToolKey {
            attempt: attempt1,
            call: "call-shell".into(),
        };
        let (surface, req1) = fx.step_request(step1, "test");
        let claim1 = fx.store.claim(run1).await.unwrap();
        fx.store
            .append(
                &claim1,
                head1,
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step: step1,
                            request: req1.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis(100),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared {
                            attempt: attempt1,
                            step: step1,
                        },
                        UnixMillis(101),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt: attempt1,
                            upstream: serde_json::json!({}),
                        },
                        UnixMillis(102),
                    ),
                    Change::new(
                        Fact::ModelObserved {
                            attempt: attempt1,
                            index: 0,
                            continuation: None,
                            part: ModelPart::ToolCall {
                                call: ModelToolCall {
                                    id: shell_key.call.clone(),
                                    name: "Shell".into(),
                                    input: ToolInput::Json(
                                        serde_json::json!({ "command": "git status" }),
                                    ),
                                    provider_options: None,
                                    provider_executed: false,
                                },
                            },
                        },
                        UnixMillis(103),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt: attempt1,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage::default(),
                            protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                        },
                        UnixMillis(104),
                    ),
                    Change::new(
                        Fact::ToolDecided {
                            tool: shell_key.clone(),
                            decision: ToolDecision::Approved {
                                input: fx.dummy.reference().clone(),
                                resources: Vec::new(),
                                approval: None,
                                display: ToolDisplay {
                                    title: Some("Check git status".into()),
                                    presentation: Some("maka.workspace.Shell@1/Shell".into()),
                                },
                                semantics: ToolSemantics::Parallel,
                            },
                        },
                        UnixMillis(105),
                    ),
                    Change::new(
                        Fact::ToolAdmitted {
                            tool: shell_key.clone(),
                        },
                        UnixMillis(106),
                    ),
                ],
                vec![surface, req1],
            )
            .await
            .unwrap();

        let cut1 = fx.history.capture().await.unwrap();
        let tree1 = SourceTree::live(&fx.history, &cut1).await.unwrap();
        let page1 = tree_window(
            &tree1,
            Some(cut1.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Chat,
            &stop,
        )
        .await
        .unwrap();
        let expected_shell_id = delivery::tool_id(run1, &shell_key);
        let wire::Page::Ready {
            chunks: chunks1, ..
        } = page1;
        let work1 = chunks1
            .iter()
            .find_map(|chunk| chunk.work.as_ref())
            .expect("direct Shell WorkGroup");
        assert_eq!(
            work1.first_tool_use_id.as_deref(),
            Some(expected_shell_id.as_str())
        );
        assert_eq!(
            work1.last_tool_use_id.as_deref(),
            Some(expected_shell_id.as_str())
        );
        let last_call1 = work1.last_call.as_ref().expect("direct Shell last_call");
        assert!(last_call1.dispatched);
        assert_eq!(
            last_call1.title.as_deref(),
            Some(&maka_agent_facts::display::Text::plain("Check git status"))
        );

        // Case 2: Code Mode exec invoking nested Shell child inside a folded Chat WorkGroup.
        let (run2, head2) = fx.admit_message_with_head("run via exec").await;
        let step2 = StepId::new();
        let attempt2 = ModelAttemptId::new();
        let exec_key = ToolKey {
            attempt: attempt2,
            call: "call-exec".into(),
        };
        let link = AgentStepLink {
            run: run2,
            step: step2,
            attempt: attempt2,
        };
        let cell = CellId::for_agent(link, &exec_key.call);
        let child_op = uuid::Uuid::new_v4();
        let (surface, req2) = fx.step_request(step2, "test");
        let claim2 = fx.store.claim(run2).await.unwrap();
        fx.store
            .append(
                &claim2,
                head2,
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step: step2,
                            request: req2.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis(200),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared {
                            attempt: attempt2,
                            step: step2,
                        },
                        UnixMillis(201),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt: attempt2,
                            upstream: serde_json::json!({}),
                        },
                        UnixMillis(202),
                    ),
                    Change::new(
                        Fact::ModelObserved {
                            attempt: attempt2,
                            index: 0,
                            continuation: None,
                            part: ModelPart::ToolCall {
                                call: ModelToolCall {
                                    id: exec_key.call.clone(),
                                    name: "exec".into(),
                                    input: ToolInput::Json(
                                        serde_json::json!({ "code": "await tools.Shell({ command: 'ls' })" }),
                                    ),
                                    provider_options: None,
                                    provider_executed: false,
                                },
                            },
                        },
                        UnixMillis(203),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt: attempt2,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage::default(),
                            protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                        },
                        UnixMillis(204),
                    ),
                    Change::new(
                        Fact::ToolDecided {
                            tool: exec_key.clone(),
                            decision: ToolDecision::Approved {
                                input: fx.dummy.reference().clone(),
                                resources: Vec::new(),
                                approval: None,
                                display: ToolDisplay {
                                    title: None,
                                    presentation: None,
                                },
                                semantics: ToolSemantics::Parallel,
                            },
                        },
                        UnixMillis(205),
                    ),
                    Change::new(
                        Fact::ToolAdmitted {
                            tool: exec_key.clone(),
                        },
                        UnixMillis(206),
                    ),
                    Change {
                        id: cell.started_fact_id(),
                        at: UnixMillis(207),
                        fact: Fact::Cell {
                            event: CellEvent::Started {
                                cell,
                                owner: CellOwner::Agent {
                                    link,
                                    call: exec_key.call.clone(),
                                },
                                source: fx.dummy.reference().clone(),
                            },
                        },
                    },
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildPrepared {
                                cell,
                                operation: child_op,
                                name: "Shell".into(),
                                semantics: ToolSemantics::Parallel,
                                input: fx.dummy.reference().clone(),
                                resources: Vec::new(),
                            },
                        },
                        UnixMillis(208),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: child_op,
                                display: ToolDisplay {
                                    title: Some("List workspace".into()),
                                    presentation: Some("maka.workspace.Shell@1/Shell".into()),
                                },
                            },
                        },
                        UnixMillis(209),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: child_op,
                            },
                        },
                        UnixMillis(210),
                    ),
                ],
                vec![surface, req2],
            )
            .await
            .unwrap();

        let cut2 = fx.history.capture().await.unwrap();
        let tree2 = SourceTree::live(&fx.history, &cut2).await.unwrap();
        let page2 = tree_window(
            &tree2,
            Some(cut2.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Chat,
            &stop,
        )
        .await
        .unwrap();
        let expected_exec_id = delivery::tool_id(run2, &exec_key);
        let expected_child_id =
            maka_agent_facts::tool_call::tool_use_id(run2, &format!("cell:{cell}:{child_op}"));
        let wire::Page::Ready {
            chunks: chunks2, ..
        } = page2;
        let work2 = chunks2
            .iter()
            .rev()
            .find_map(|chunk| chunk.work.as_ref())
            .expect("Code Mode WorkGroup");
        assert_eq!(
            work2.first_tool_use_id.as_deref(),
            Some(expected_exec_id.as_str())
        );
        assert_eq!(
            work2.last_tool_use_id.as_deref(),
            Some(expected_child_id.as_str())
        );
        let last_call2 = work2.last_call.as_ref().expect("nested Shell last_call");
        assert_eq!(last_call2.origin, wire::ToolCallOrigin::CodeMode);
        assert_eq!(last_call2.ancestor_tool_use_ids, vec![expected_exec_id]);
        assert!(last_call2.dispatched);
        assert_eq!(
            last_call2.title.as_deref(),
            Some(&maka_agent_facts::display::Text::plain("List workspace"))
        );
    }

    #[tokio::test]
    async fn chat_after_resummarizes_workgroup_across_split_child_display_and_admission_commits() {
        use crate::service::delivery;
        use maka_agent_facts::{
            accounting::Outcome,
            cells::{CellEvent, CellId, CellOwner},
            durable::{
                AgentStepLink, Fact, ModelAttemptId, SCHEMA_VERSION, StepId, ToolDecision,
                ToolDisplay, ToolKey,
            },
            model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
            tools::ToolSemantics,
        };
        use maka_agent_state::{Change, Head, session_history::source_tree::SourceTree};

        let mut fx = Fixture::open().await;
        let stop = CancellationToken::new();
        let dummy = fx.dummy.reference().clone();
        let (run, head0) = fx.admit_message_with_head("run split child").await;
        let step = StepId::new();
        let attempt = ModelAttemptId::new();
        let exec_key = ToolKey {
            attempt,
            call: "call-exec-split".into(),
        };
        let link = AgentStepLink { run, step, attempt };
        let cell = CellId::for_agent(link, &exec_key.call);
        let child_op = uuid::Uuid::new_v4();
        let (surface, req) = fx.step_request(step, "test");
        let claim = fx.store.claim(run).await.unwrap();

        // Transaction 1: exec admitted + ChildPrepared only (no display or admission yet).
        fx.store
            .append(
                &claim,
                head0,
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step,
                            request: req.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis(300),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared { attempt, step },
                        UnixMillis(301),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt,
                            upstream: serde_json::json!({}),
                        },
                        UnixMillis(302),
                    ),
                    Change::new(
                        Fact::ModelObserved {
                            attempt,
                            index: 0,
                            continuation: None,
                            part: ModelPart::ToolCall {
                                call: ModelToolCall {
                                    id: exec_key.call.clone(),
                                    name: "exec".into(),
                                    input: ToolInput::Json(
                                        serde_json::json!({ "code": "await tools.Shell({})" }),
                                    ),
                                    provider_options: None,
                                    provider_executed: false,
                                },
                            },
                        },
                        UnixMillis(303),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage::default(),
                            protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                        },
                        UnixMillis(304),
                    ),
                    Change::new(
                        Fact::ToolDecided {
                            tool: exec_key.clone(),
                            decision: ToolDecision::Approved {
                                input: dummy.clone(),
                                resources: Vec::new(),
                                approval: None,
                                display: ToolDisplay {
                                    title: Some("Run script".into()),
                                    presentation: None,
                                },
                                semantics: ToolSemantics::Parallel,
                            },
                        },
                        UnixMillis(305),
                    ),
                    Change::new(
                        Fact::ToolAdmitted {
                            tool: exec_key.clone(),
                        },
                        UnixMillis(306),
                    ),
                    Change {
                        id: cell.started_fact_id(),
                        at: UnixMillis(307),
                        fact: Fact::Cell {
                            event: CellEvent::Started {
                                cell,
                                owner: CellOwner::Agent {
                                    link,
                                    call: exec_key.call.clone(),
                                },
                                source: dummy.clone(),
                            },
                        },
                    },
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildPrepared {
                                cell,
                                operation: child_op,
                                name: "Shell".into(),
                                semantics: ToolSemantics::Parallel,
                                input: dummy.clone(),
                                resources: Vec::new(),
                            },
                        },
                        UnixMillis(308),
                    ),
                ],
                vec![surface, req],
            )
            .await
            .unwrap();

        async fn chat_chunks(
            history: &SessionHistory,
            cut: &HistoryCut,
            position: wire::Position,
            work_through: Option<u64>,
            stop: &CancellationToken,
        ) -> Vec<wire::Chunk> {
            let tree = SourceTree::live(history, cut).await.unwrap();
            let wire::Page::Ready { chunks, .. } = Box::pin(tree_window(
                &tree,
                Some(cut.through_sequence),
                position,
                None,
                work_through,
                true,
                wire::HistoryView::Chat,
                stop,
            ))
            .await
            .unwrap();
            chunks
        }

        let cut1 = fx.history.capture().await.unwrap();
        let chunks1 = chat_chunks(&fx.history, &cut1, wire::Position::Tail, None, &stop).await;
        let work1 = chunks1
            .iter()
            .rev()
            .find_map(|chunk| chunk.work.as_ref())
            .expect("initial WorkGroup at ChildPrepared");
        assert_eq!(work1.end.offset, 0);
        assert_eq!(work1.last_call.as_ref().unwrap().title, None);
        assert!(!work1.last_call.as_ref().unwrap().dispatched);

        // Transaction 2: ChildDisplayRecorded + ChildAdmitted arrive separately.
        let view1 = fx.history.view_at(&cut1, run).await.unwrap();
        fx.store
            .append(
                &claim,
                Head::from(&view1),
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: child_op,
                                display: ToolDisplay {
                                    title: Some("Run cargo test".into()),
                                    presentation: Some("maka.workspace.Shell@1/Shell".into()),
                                },
                            },
                        },
                        UnixMillis(309),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: child_op,
                            },
                        },
                        UnixMillis(310),
                    ),
                ],
                vec![],
            )
            .await
            .unwrap();

        // Incremental Chat -> After follow from work1.end must re-summarize with the new title
        // while keeping work.end.offset == 0 (UTF-8 byte offset invariant).
        let cut2 = fx.history.capture().await.unwrap();
        let chunks2 = chat_chunks(
            &fx.history,
            &cut2,
            wire::Position::After {
                cursor: work1.end.clone(),
            },
            Some(cut1.through_sequence),
            &stop,
        )
        .await;
        let work2 = chunks2
            .iter()
            .find_map(|chunk| chunk.work.as_ref())
            .expect("Chat After must re-summarize WorkGroup on ChildDisplayRecorded/ChildAdmitted");
        assert_eq!(work2.end.offset, 0);
        let expected_child_id =
            maka_agent_facts::tool_call::tool_use_id(run, &format!("cell:{cell}:{child_op}"));
        assert_eq!(
            work2.last_tool_use_id.as_deref(),
            Some(expected_child_id.as_str())
        );
        let last_call2 = work2.last_call.as_ref().expect("updated nested Shell call");
        assert!(last_call2.dispatched);
        assert_eq!(
            last_call2.title.as_deref(),
            Some(&maka_agent_facts::display::Text::plain("Run cargo test"))
        );

        // Following again at the same cut (work_through == cut2) is idempotent and returns empty.
        let chunks3 = chat_chunks(
            &fx.history,
            &cut2,
            wire::Position::After {
                cursor: work2.end.clone(),
            },
            Some(cut2.through_sequence),
            &stop,
        )
        .await;
        assert!(chunks3.is_empty());

        // Also verify delivery::dispatched_tool uses the O(1) projected fast path at cut1 and
        // stays cut-consistent via indexed tool_page when the Run advances past cut1.
        let expected_dispatched = Some((
            "exec".into(),
            Some(maka_agent_facts::display::Text::plain("Run script")),
        ));
        assert_eq!(
            delivery::dispatched_tool(&fx.history, &cut1, run, &exec_key)
                .await
                .unwrap(),
            expected_dispatched
        );
        assert!(
            fx.history
                .projected_tool_at(&cut1, run, exec_key.clone())
                .await
                .unwrap()
                .is_none(),
            "run advanced past cut1 so projected_tool_at must fall back to tool_page"
        );
        assert_eq!(
            delivery::dispatched_tool(&fx.history, &cut2, run, &exec_key)
                .await
                .unwrap(),
            expected_dispatched
        );
        assert!(
            fx.history
                .projected_tool_at(&cut2, run, exec_key)
                .await
                .unwrap()
                .is_some(),
            "at latest cut2 projected_tool_at hits the O(1) fast path"
        );

        // Parallel non-tail update: child B prepared (no title) -> sibling A returns (taking
        // work.end onto A's tool_result row) -> child B gets ChildDisplayRecorded + ChildAdmitted.
        let child_b = uuid::Uuid::new_v4();
        let view2 = fx.history.view_at(&cut2, run).await.unwrap();
        let child_return = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: Vec::new(),
            body: maka_agent_facts::cells::StoredCellReturn::Inline(
                maka_agent_facts::cells::CellReturnedResult {
                    output: maka_agent_facts::tool_output::ToolOutput::Text("ok".into()),
                    projection: Some(maka_agent_facts::tool_output::DurableToolProjection::Text {
                        text: "ok".into(),
                    }),
                    is_error: false,
                },
            ),
        })
        .unwrap();
        fx.store
            .append(
                &claim,
                Head::from(&view2),
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildPrepared {
                                cell,
                                operation: child_b,
                                name: "Shell".into(),
                                semantics: ToolSemantics::Parallel,
                                input: dummy.clone(),
                                resources: Vec::new(),
                            },
                        },
                        UnixMillis(311),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::LocalChildReturned {
                                cell,
                                operation: child_op,
                                result: child_return.reference().clone(),
                                is_error: false,
                                settlement: maka_agent_facts::tool_call::ToolSettlement::Returned,
                            },
                        },
                        UnixMillis(312),
                    ),
                ],
                vec![child_return],
            )
            .await
            .unwrap();

        let cut3 = fx.history.capture().await.unwrap();
        let chunks_before_b = chat_chunks(
            &fx.history,
            &cut3,
            wire::Position::After {
                cursor: work2.end.clone(),
            },
            Some(cut2.through_sequence),
            &stop,
        )
        .await;
        let work3 = chunks_before_b
            .iter()
            .find_map(|chunk| chunk.work.as_ref())
            .expect("WorkGroup after B prepared and A returned");
        assert_eq!(work3.end.offset, 0);
        let expected_child_b_id =
            maka_agent_facts::tool_call::tool_use_id(run, &format!("cell:{cell}:{child_b}"));
        assert_eq!(
            work3.last_tool_use_id.as_deref(),
            Some(expected_child_b_id.as_str())
        );
        assert_eq!(work3.last_call.as_ref().unwrap().title, None);
        assert!(!work3.last_call.as_ref().unwrap().dispatched);

        // Now B receives display + admission while work3.end sits on A's tool_result row.
        let view3 = fx.history.view_at(&cut3, run).await.unwrap();
        fx.store
            .append(
                &claim,
                Head::from(&view3),
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: child_b,
                                display: ToolDisplay {
                                    title: Some("Build bundle".into()),
                                    presentation: Some("maka.workspace.Shell@1/Shell".into()),
                                },
                            },
                        },
                        UnixMillis(313),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: child_b,
                            },
                        },
                        UnixMillis(314),
                    ),
                ],
                vec![],
            )
            .await
            .unwrap();

        let cut4 = fx.history.capture().await.unwrap();
        let chunks_after_b = chat_chunks(
            &fx.history,
            &cut4,
            wire::Position::After {
                cursor: work3.end.clone(),
            },
            Some(cut3.through_sequence),
            &stop,
        )
        .await;
        let work4 = chunks_after_b
            .iter()
            .find_map(|chunk| chunk.work.as_ref())
            .expect("Chat After must re-summarize non-tail child B when work.end is A's result");
        assert_eq!(work4.end.offset, 0);
        assert_eq!(
            work4.last_tool_use_id.as_deref(),
            Some(expected_child_b_id.as_str())
        );
        let last_call4 = work4.last_call.as_ref().expect("updated child B call");
        assert!(last_call4.dispatched);
        assert!(last_call4.pending);
        assert_eq!(
            last_call4.title.as_deref(),
            Some(&maka_agent_facts::display::Text::plain("Build bundle"))
        );

        // Same-cut follow is idempotent and yields no duplicate chunk.
        let chunks_idempotent = chat_chunks(
            &fx.history,
            &cut4,
            wire::Position::After {
                cursor: work4.end.clone(),
            },
            Some(cut4.through_sequence),
            &stop,
        )
        .await;
        assert!(chunks_idempotent.is_empty());
    }

    async fn history_page(
        history: &SessionHistory,
        position: P,
        view: V,
    ) -> (Option<Address>, Vec<wire::Chunk>) {
        let cut = history.capture().await.unwrap();
        history_page_at(history, &cut, position, view).await
    }

    async fn history_page_at(
        history: &SessionHistory,
        cut: &HistoryCut,
        position: P,
        view: V,
    ) -> (Option<Address>, Vec<wire::Chunk>) {
        let tree = SourceTree::live(history, cut).await.unwrap();
        let wire::Page::Ready {
            resolved_anchor,
            chunks,
            ..
        } = Box::pin(tree_window(
            &tree,
            Some(cut.through_sequence),
            position,
            None,
            None,
            true,
            view,
            &CancellationToken::new(),
        ))
        .await
        .unwrap();
        (resolved_anchor, chunks)
    }

    #[tokio::test]
    async fn cross_group_history_preserves_cursor_order_and_redirects_rows() {
        assert_tool_result_history(false, false).await;
        assert_tool_result_history(true, false).await;
        assert_tool_result_history(true, true).await;
        assert_tool_result_history(false, true).await;
    }

    async fn append_tool_result(
        fx: &mut Fixture,
        same_group: bool,
        split_call: bool,
        name: &str,
        input: Value,
        output: &str,
    ) -> Address {
        use maka_agent_facts::{
            model::{ModelToolCall, ToolInput},
            operation::{RecordedOperationReply, RecordedOperationResult},
            tools::ToolSemantics,
        };
        use maka_plugin_core::operation::{
            OperationCleanup, OperationOutcome, Receipt, RecoveryRef,
        };
        let (run, head) = fx.admit_run("dedup", None, None).await;
        let claim = fx.store.claim(run).await.unwrap();
        let (step, attempt) = (StepId::new(), ModelAttemptId::new());
        let (surface, request) = fx.step_request(step, "m");
        let dummy = fx.dummy.reference();
        let digest = format!("sha256-{}", "a".repeat(64));
        let reference: RecoveryRef = serde_json::from_value(json!({
            "source": {"stateDomain":"a".repeat(64),"deployment":uuid::Uuid::from_u128(1),"revision":1},
            "namespace":[uuid::Uuid::from_u128(2)], "export":"t", "method":"m",
            "operation":uuid::Uuid::new_v4(), "fingerprint":digest, "recovery":"journal_v1",
            "contract":{"name":"c","version":1,"transport":"local","digest":digest}
        })).unwrap();

        let tool = ToolKey {
            attempt,
            call: "c".into(),
        };
        let reply = RecordedOperationReply {
            reference: reference.clone(),
            receipt: Receipt::Recorded {
                outcome: OperationOutcome::Returned {
                    result: RecordedOperationResult::Success {
                        value: json!("observed"),
                    },
                },
                cleanup: OperationCleanup::Confirmed,
            },
        };
        let model_text = |index, text_kind, text: &str| Fact::ModelObserved {
            attempt,
            index,
            continuation: None,
            part: ModelPart::Text {
                text_kind,
                text: text.into(),
                provider_options: None,
            },
        };
        let mut facts = vec![
            Fact::StepPrepared {
                step,
                request: request.reference().clone(),
                adjudications: vec![],
            },
            Fact::ModelAttemptPrepared { step, attempt },
            Fact::ModelAttemptAdmitted {
                attempt,
                upstream: json!({}),
            },
            Fact::ModelObserved {
                attempt,
                index: 0,
                continuation: None,
                part: ModelPart::ToolCall {
                    call: ModelToolCall {
                        id: tool.call.clone(),
                        name: name.into(),
                        input: ToolInput::Json(input),
                        provider_options: None,
                        provider_executed: false,
                    },
                },
            },
            Fact::ToolDecided {
                tool: tool.clone(),
                decision: ToolDecision::Approved {
                    input: dummy.clone(),
                    resources: vec![],
                    approval: None,
                    display: ToolDisplay::default(),
                    semantics: ToolSemantics::Parallel,
                },
            },
            Fact::ToolAdmitted { tool: tool.clone() },
            Fact::ToolOriginalBound {
                tool: tool.clone(),
                reference: reference.clone(),
            },
            Fact::OperationObserved {
                tool: tool.clone(),
                reply,
            },
        ];
        if split_call {
            facts.insert(
                facts.len() - 1,
                model_text(1, TextKind::Text, "before loser"),
            );
        }
        let head = fx.append(&claim, head, facts, vec![surface, request]).await;
        let page = |position| history_page(&fx.history, position, V::Text);
        let (_, before) = page(P::Tail).await;
        let loser = before
            .into_iter()
            .find(|row| row.role == wire::Role::ToolResult)
            .unwrap()
            .position;
        let returned = tool_return_blob(output);
        let mid_kind = if same_group {
            TextKind::Thinking
        } else {
            TextKind::Text
        };
        let facts = vec![
            model_text(1 + u64::from(split_call), mid_kind, "mid"),
            Fact::HostToolResultRecorded {
                tool,
                result: returned.reference().clone(),
                reference,
                is_error: false,
            },
        ];
        fx.append(&claim, head, facts, vec![returned]).await;
        loser
    }

    async fn assert_tool_result_history(same_group: bool, split_call: bool) {
        let mut fx = Fixture::open().await;
        let loser =
            &append_tool_result(&mut fx, same_group, split_call, "t", json!({}), "winner").await;
        let page = |position| history_page(&fx.history, position, V::Text);
        let (_, rows) = page(P::Start).await;
        let winner = only_tool_result(&rows, "winner");
        assert_ne!(&winner.position, loser);
        let mid = &rows.iter().find(|row| row.text == "mid").unwrap().position;
        let row_end = || P::RowEnd {
            position: loser.clone(),
            field: Body,
        };
        let call = &rows
            .iter()
            .find(|row| row.role == wire::Role::ToolCall)
            .unwrap()
            .position;
        if split_call {
            let (anchor, chunks) = history_page(&fx.history, row_end(), V::Chat).await;
            assert!(anchor.is_none());
            let work = chunks
                .iter()
                .filter_map(|row| row.work.as_ref())
                .collect::<Vec<_>>();
            assert_eq!(work.len(), if same_group { 2 } else { 1 });
            if same_group {
                assert_eq!(work[1].tools, 0);
                assert_eq!(work[1].end.position, winner.position);
                assert_eq!(&work[1].last_thought.as_ref().unwrap().position, mid);
            }
            assert_eq!(work[0].tools, 1);
            assert_eq!(&work[0].end.position, call);
            return;
        }
        for view in [V::Text, V::Steps, V::Chat] {
            let (anchor, chunks) = history_page(
                &fx.history,
                P::Row {
                    position: loser.clone(),
                    field: Body,
                },
                view,
            )
            .await;
            assert_eq!(
                anchor.as_ref(),
                Some(if view == V::Text || same_group {
                    &winner.position
                } else {
                    call
                })
            );
            assert!(!chunks.is_empty());
            let (anchor, chunks) = history_page(&fx.history, row_end(), view).await;
            assert!(anchor.is_none());
            assert!(!chunks.is_empty());
            assert!(chunks.iter().all(|row| &row.position != loser
                && row.position != winner.position
                && &row.position != mid));
            if view == V::Chat {
                let work = chunks.iter().find_map(|row| row.work.as_ref()).unwrap();
                assert_eq!(work.tools, 1);
                assert_eq!(
                    &work.end.position,
                    if same_group { &winner.position } else { call }
                );
            } else {
                assert!(chunks.iter().any(|row| &row.position == call));
            }
        }
        let seq = |address: &Address| match address {
            Address::Live { sequence, .. } => *sequence,
            _ => panic!("expected live row"),
        };
        let cursor = wire::Cursor {
            position: loser.clone(),
            field: Body,
            offset: 1,
        };
        let sequence = seq(loser);
        for position in [
            P::Event { sequence },
            P::Before {
                cursor: cursor.clone(),
            },
            P::After { cursor },
        ] {
            let after = matches!(position, P::After { .. });
            let (anchor, rows) = page(position).await;
            assert!(anchor.is_none());
            assert!(!rows.is_empty());
            assert_eq!(
                rows.iter().any(|row| row.position == winner.position),
                after
            );
            assert!(rows.iter().all(|row| if after {
                seq(&row.position) > sequence
            } else {
                seq(&row.position) < sequence
            }));
        }
        let cut = fx.history.capture().await.unwrap();
        let context = readable_context_tail(
            &fx.history,
            &cut,
            None,
            false,
            64 * 1024,
            &CancellationToken::new(),
        )
        .await
        .unwrap()
        .text;
        assert_eq!(context.matches("[tool result]").count(), 1);
        assert!(context.contains("winner"));
        assert!(!context.contains("Receipt:") && !context.contains("journal_v1"));

        let snap = fx.snapshot(cut).await;
        let wire::Page::Ready { chunks, .. } =
            snapshot_page(&snap, P::Start, false, V::Text, &CancellationToken::new())
                .await
                .unwrap();
        only_tool_result(&chunks, "winner");
    }

    fn tool_return_blob(text: &str) -> ContentBlob {
        ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: json!({
                "output":{"format":"text","value":text},
                "projection":{"kind":"text","text":text},
                "is_error":false,"loaded_tools":[]
            }),
        })
        .unwrap()
    }

    fn only_tool_result<'a>(rows: &'a [wire::Chunk], expected: &str) -> &'a wire::Chunk {
        let results: Vec<_> = rows
            .iter()
            .filter(|row| row.role == wire::Role::ToolResult)
            .collect();
        let [result] = results.try_into().expect("one tool result");
        assert_eq!(result.text, expected);
        result
    }

    async fn append_executor_outputs(
        fx: &mut Fixture,
        prompt: &str,
        outputs: impl IntoIterator<Item = Value>,
    ) -> (DriverClaim, Head, ExternalTaskId, u64) {
        let selection = serde_json::from_value(json!({
            "executor": "external", "settings": {"runtime":"antigravity"}
        }))
        .unwrap();
        let (run, head) = fx.admit_run(prompt, None, Some(selection)).await;
        let task = ExternalTaskId::new();
        let descriptor = ContentBlob::json(&json!({
            "protocol": "maka.native-executor-task",
            "source": {
                "executor_id": "external", "package_id": "maka.agent.agent", "entry_id": "external",
                "activation": uuid::Uuid::new_v4().to_string()
            },
            "payload": {}
        }))
        .unwrap();
        let mut facts = vec![
            Fact::ExternalTaskPrepared {
                task,
                descriptor: descriptor.reference().clone(),
                live_workspace: true,
            },
            Fact::ExternalTaskAdmitted { task },
        ];
        facts.extend(outputs.into_iter().enumerate().map(|(index, output)| {
            Fact::ExternalTaskObserved {
                task,
                index: index as _,
                output: serde_json::from_value(output).unwrap(),
                model_time_ms: None,
            }
        }));
        let claim = fx.store.claim(run).await.unwrap();
        let index = (facts.len() - 2) as u64;
        let head = fx.append(&claim, head, facts, vec![descriptor]).await;
        (claim, head, task, index)
    }

    #[tokio::test]
    async fn executor_history_uses_inclusive_input_for_cache_ratio() {
        let mut fx = Fixture::open().await;
        append_executor_outputs(
            &mut fx,
            "cache ratio",
            [json!({"type": "turn_usage", "usage": {"tokens": {
                "input_tokens": 80, "cache_read_tokens": 50, "cache_write_tokens": 20
            }}})],
        )
        .await;
        let (_, rows) = history_page(&fx.history, P::Start, V::Chat).await;
        let timing = rows.iter().find_map(|row| row.timing.as_ref()).unwrap();
        let cache = timing.prompt_cache.as_ref().unwrap();
        assert_eq!((cache.read_tokens, cache.input_tokens), (50, 80));
        assert_eq!(
            timing.executor_usage.as_ref().unwrap().tokens.input_tokens,
            Some(80)
        );
    }

    #[tokio::test]
    async fn executor_history_projects_external_steering_admitted_message_and_quotes() {
        use maka_agent_facts::{
            durable::{ExecutionIdentity, FactId, Trigger},
            external_steering::{ExternalSteeringEvent, ExternalSteeringKey},
            input::{DeliveredMessage, QuoteRef},
            message::{MessageDisposition, Placement, RootSourceMessage, aggregate},
        };
        use maka_agent_state::{
            external_steering::{ExternalSteeringSource, ExternalSteeringSpec},
            queue::{
                Consume, Placement as QueuePlacement, PreparedRequest, QueueCommand, QueueEdit,
                RequestId,
            },
            session_history::source_tree::{SourceItem, SourceTree},
        };

        let mut fx = Fixture::open().await;
        let (claim, head, task, _) =
            append_executor_outputs(&mut fx, "opening external turn", []).await;
        let run = claim.run();
        let run_source = fx.history.run_source(run).await.unwrap();

        let steered_id = "m-ext-steer-visible".to_owned();
        let mut steered_input = MessageInput::from("mid-turn steered follow-up".to_owned());
        steered_input.quotes = Some(vec![QuoteRef {
            source_message_id: Some("baka/1".into()),
            text: "quoted snippet".into(),
            label: Some("Baka".into()),
            source_turn_id: None,
            is_reply: false,
            source: None,
            note: None,
            transcript: None,
        }]);
        let root_source = RootSourceMessage {
            message: DeliveredMessage {
                message_id: steered_id.clone(),
                submitted_content_digest: steered_input.content_digest().unwrap(),
                content: steered_input.clone(),
                origin: None,
            },
            unprepared_content: steered_input.clone(),
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let source_blob = ContentBlob::json(&root_source).unwrap();
        let resources = ContentBlob::json(&json!([])).unwrap();
        let queued_input = ContentBlob::json(&RunInput::Message {
            content: steered_input,
            request_fingerprint: None,
            source_messages: vec![root_source.clone()],
        })
        .unwrap();
        let mut queued_spec = run_source.spec.clone();
        queued_spec.trigger = Trigger::Message {
            message_id: steered_id.clone(),
        };
        queued_spec.input = queued_input.reference().clone();

        let request = RequestId("req-ext-steer-proj".into());
        let revision = fx
            .store
            .queue()
            .read(fx.session.clone())
            .await
            .unwrap()
            .revision;
        fx.store
            .queue()
            .execute(
                fx.session.clone(),
                QueueCommand {
                    id: FactId::new(),
                    at: UnixMillis(50),
                    expected_revision: revision,
                    edit: QueueEdit::Enqueue {
                        request: Box::new(PreparedRequest {
                            id: request.clone(),
                            message_id: steered_id.clone(),
                            spec: queued_spec,
                            source: source_blob.reference().clone(),
                            resources: resources.reference().clone(),
                            required_tools: Default::default(),
                            enqueue_memory_epoch: None,
                        }),
                        placement: QueuePlacement::Steering {
                            run,
                            expected_head: head,
                        },
                    },
                },
                vec![
                    fx.dummy.clone(),
                    source_blob.clone(),
                    resources.clone(),
                    queued_input,
                ],
            )
            .await
            .unwrap();

        let prefix = fx
            .store
            .queue()
            .steering(fx.session.clone(), run)
            .await
            .unwrap();
        let aggregated = ContentBlob::json(&aggregate(
            [root_source.into_attributed_input(Language::EN)].iter(),
        ))
        .unwrap();
        let key = ExternalSteeringKey {
            task,
            steering: uuid::Uuid::new_v4(),
        };
        let descriptor = ContentBlob::json(&ExternalSteeringSpec {
            schema_version: SCHEMA_VERSION,
            execution: ExecutionIdentity {
                session_id: fx.session.clone(),
                turn_id: run_source.spec.turn_id.clone(),
                run_id: run,
            },
            key,
            consume: Consume {
                session: fx.session.clone(),
                requests: vec![request],
                expected_revision: prefix.revision,
            },
            sources: vec![ExternalSteeringSource {
                request: prefix.entries[0].request.id.clone(),
                source: source_blob.reference().clone(),
                resources: resources.reference().clone(),
            }],
            input: aggregated.reference().clone(),
        })
        .unwrap();
        fx.append(
            &claim,
            head,
            vec![
                Fact::ExternalSteering {
                    event: ExternalSteeringEvent::Prepared {
                        key,
                        descriptor: descriptor.reference().clone(),
                    },
                },
                Fact::ExternalSteering {
                    event: ExternalSteeringEvent::Admitted { key },
                },
            ],
            vec![source_blob, resources, aggregated, descriptor],
        )
        .await;

        let (_, rows) = history_page(&fx.history, P::Start, V::Chat).await;
        let steered = rows
            .iter()
            .find(|row| row.message_id.as_deref() == Some(steered_id.as_str()))
            .expect("steered ExternalSteering::Admitted user message must project in Chat history");
        assert_eq!(steered.role, wire::Role::User);
        assert_eq!(steered.text, "mid-turn steered follow-up");
        assert_eq!(steered.quotes.len(), 1);
        assert_eq!(steered.quotes[0].text, "quoted snippet");

        // Verify `projection::input_quotes` resolves quotes from the ExternalSteering::Admitted position.
        let cut = cut(&fx.history, None).await.unwrap();
        let tree = SourceTree::live(&fx.history, &cut).await.unwrap();
        let item = tree.item(&steered.position).await.unwrap();
        let data = tree
            .source_for_path(
                steered.position.path(),
                source::snapshot_id(&steered.position),
            )
            .await
            .unwrap();
        let SourceItem::Canonical(canonical) = item else {
            panic!("expected canonical source item");
        };
        let quotes = projection::input_quotes(&data, &canonical, &steered.position)
            .await
            .expect("input_quotes must succeed for ExternalSteering::Admitted position");
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].text, "quoted snippet");
    }

    #[tokio::test]
    async fn executor_history_preserves_tool_results_across_pages_and_eviction() {
        let mut fx = Fixture::open().await;
        let start = |id: &str, name: &str| json!({"type":"tool_start","toolCallId":id,"name":name,"input":{}});
        let progress =
            |id: &str, text: &str| json!({"type":"tool_progress","toolCallId":id,"text":text});
        let result =
            |id: &str, text: &str| json!({"type":"tool_result","toolCallId":id,"text":text});
        let filler = |i| start(&format!("filler-{i}"), "filler");
        let outputs = ["first", "second"]
            .into_iter()
            .flat_map(|name| {
                [
                    start("reused", name),
                    progress("reused", "progress"),
                    result("reused", "return"),
                ]
            })
            .chain([start("early", "early")])
            .chain((0..512).map(filler))
            .chain([result("early", "superseded"), result("early", "winner")])
            .chain((512..552).map(filler))
            .chain([start("shell", "shell")])
            .chain((0..70).map(|i| progress("shell", &format!("chunk-{i} \n\""))))
            .chain([result("shell", "final-output")]);
        let (claim, head, task, index) =
            append_executor_outputs(&mut fx, "executor-edges", outputs).await;
        let cut1 = fx.history.capture().await.unwrap();
        fx.append(
            &claim,
            head,
            vec![Fact::ExternalTaskObserved {
                task,
                index,
                output: serde_json::from_value(start("future", "future")).unwrap(),
                model_time_ms: None,
            }],
            vec![],
        )
        .await;
        let (_, latest) = history_page(&fx.history, P::Start, V::Chat).await;
        let latest_work = latest.iter().find_map(|row| row.work.as_ref()).unwrap();
        assert_eq!(latest_work.tools, 557);
        assert_eq!(latest_work.last_call.as_ref().unwrap().name, "future");

        let (_, chat) = history_page_at(&fx.history, &cut1, P::Start, V::Chat).await;
        let work = chat.iter().find_map(|row| row.work.as_ref()).unwrap();
        assert_eq!(work.tools, 552 + 4);
        assert_eq!(work.last_call.as_ref().unwrap().name, "shell");

        let (_, head) = history_page_at(&fx.history, &cut1, P::Start, V::Text).await;
        let first = head
            .iter()
            .position(|row| row.role == wire::Role::ToolCall)
            .unwrap();
        let reused = &head[first..first + 6];
        let reused_id = &reused[0].tool.as_ref().unwrap().tool_use_id;
        assert!(
            reused
                .iter()
                .all(|row| row.tool.as_ref().is_some_and(|tool| {
                    &tool.tool_use_id == reused_id && (tool.call.is_none() || tool.result.is_none())
                }))
        );
        assert_eq!(reused.iter().filter(|row| row.text == "return").count(), 2);
        let (_, steps) = history_page_at(
            &fx.history,
            &cut1,
            P::Row {
                position: reused[0].position.clone(),
                field: Body,
            },
            V::Steps,
        )
        .await;
        assert!(steps.len() >= 6);
        for (step, raw) in steps[..6].iter().zip(reused) {
            assert_eq!((&step.position, &step.tool), (&raw.position, &raw.tool));
        }

        let (_, live_tail) = history_page_at(&fx.history, &cut1, P::Tail, V::Text).await;
        let snapshot = fx.snapshot(cut1).await;
        let stop = CancellationToken::new();
        let wire::Page::Ready {
            chunks: snapshot_tail,
            ..
        } = snapshot_page(&snapshot, P::Tail, false, V::Text, &stop)
            .await
            .unwrap();
        for tail in [live_tail, snapshot_tail] {
            let row = tail.last().unwrap();
            let tool = row.tool.as_ref().unwrap();
            assert_eq!(row.text, "final-output");
            assert_eq!(tool.call.as_ref().unwrap().name, "shell");
            assert_eq!(tool.result.as_ref().unwrap().position, row.position);
        }

        let mut early_results = Vec::new();
        let mut progress_count = 0;
        stream_snapshot_text_chunks::<String>(&snapshot, false, &stop, async |chunk| {
            if matches!(chunk.text.as_str(), "superseded" | "winner") {
                early_results.push(chunk);
            } else if chunk.text.starts_with("chunk-") {
                progress_count += 1;
            }
            Ok(())
        })
        .await
        .unwrap();
        let winner = only_tool_result(&early_results, "winner");
        assert_eq!(progress_count, 70);
        let anchor = P::RowEnd {
            position: winner.position.clone(),
            field: Body,
        };
        let wire::Page::Ready { chunks, .. } =
            snapshot_page(&snapshot, anchor, false, V::Text, &stop)
                .await
                .unwrap();
        only_tool_result(&chunks, "winner");
    }

    #[test]
    fn run_recovery_transitions_cover_fallback_reinterrupt_output_and_stop() {
        use maka_agent_facts::{
            accounting::Outcome,
            durable::{
                AttemptRecovery as Rec, Fact::*, RecordedFact, RunSpec, SCHEMA_VERSION,
                StopRequester,
            },
            model::{
                ModelPart, TextKind,
                retry_transport::RetryTransportPhase::{Fallback, Primary},
            },
        };
        use maka_plugin_core::operation::OperationCleanup::Confirmed;

        struct H(maka_agent_state::fold::RunView, i64, StepId);
        impl H {
            fn put(&mut self, fact: Fact) {
                self.1 += 1;
                let next_t = match &fact {
                    RetryCharged { due_at, .. } => due_at.0,
                    _ => self.1,
                };
                let (run, rev, at) = (self.0.run, self.0.revision + 1, UnixMillis(self.1));
                self.0
                    .apply(&RecordedFact {
                        schema_version: SCHEMA_VERSION,
                        id: FactId::new(),
                        run,
                        revision: rev,
                        at,
                        fact,
                    })
                    .unwrap();
                self.1 = self.1.max(next_t);
            }
            fn admit(&mut self) -> ModelAttemptId {
                let a = ModelAttemptId::new();
                self.put(ModelAttemptPrepared {
                    attempt: a,
                    step: self.2,
                });
                self.put(ModelAttemptAdmitted {
                    attempt: a,
                    upstream: serde_json::json!({}),
                });
                a
            }
            fn end(&mut self, a: ModelAttemptId, end: Fact) {
                self.put(end);
                self.put(AttemptRecoveryRecorded {
                    attempt: a,
                    recovery: Rec::FrozenRetrySafe { not_before: None },
                });
                self.put(ModelCleanupObserved {
                    attempt: a,
                    cleanup: Confirmed,
                });
            }
        }

        let src = maka_agent_state::ContentBlob::new(Vec::new())
            .reference()
            .clone();
        let (d, n, b, j) = (
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            serde_json::to_string(&src).unwrap(),
        );
        let spec: RunSpec = serde_json::from_str(&format!(
            r#"{{"schemaVersion":{SCHEMA_VERSION},"sessionId":"rec","owner":{{"deployment":"{d}","namespace":["{n}"]}},"turnId":"t","origin":{{"kind":"local"}},"trigger":{{"kind":"message","message_id":"m"}},"workspace":"/","permissionBasis":{{"boundaryRevision":0,"binding":{{"id":"{b}","permissionEpoch":0}}}},"permissionCeiling":{{"sandbox":{{"kind":"disabled"}},"approval":{{"kind":"never"}}}},"backend":{{"kind":"model","binding":{{"connection_id":"c","connection_slug":"c","model":"m"}},"descriptor":{j}}},"collaboration":"agent","language":"en","toolDiscovery":false,"systemPrompt":{j},"toolSelection":{j},"input":{j},"budget":{{"retries":9}}}}"#,
        )).unwrap();
        let mut h = H(
            maka_agent_state::fold::RunView::admitted(RunId::new(), spec).unwrap(),
            1,
            StepId::new(),
        );
        h.put(RunAdmitted { spec: src.clone() });
        h.put(StepPrepared {
            step: h.2,
            request: src.clone(),
            adjudications: vec![],
        });

        let a0 = h.admit();
        h.end(
            a0,
            ModelClosed {
                attempt: a0,
                outcome: Outcome::Error,
                diagnostic: Some("429".into()),
                usage: Default::default(),
                protocol: serde_json::json!({}),
            },
        );
        h.put(RetryCharged {
            attempt: a0,
            phase: Primary,
            due_at: UnixMillis(100),
            diagnostic: "429".into(),
        });
        assert_eq!(run_recovery(&h.0), None);

        let a1 = h.admit();
        h.put(ModelSourceFailureCaptured {
            attempt: a1,
            failure: src.clone(),
        });
        h.end(
            a1,
            ModelInterrupted {
                attempt: a1,
                diagnostic: "ws".into(),
            },
        );
        assert_eq!(run_recovery(&h.0), Some(ui::RunRecovery::Interrupted));

        h.put(ModelTransportSelected {
            attempt: a1,
            phase: Fallback,
        });
        assert_eq!(run_recovery(&h.0), Some(ui::RunRecovery::TransportFallback));
        h.put(RetryCharged {
            attempt: a1,
            phase: Fallback,
            due_at: UnixMillis(200),
            diagnostic: "fb".into(),
        });
        assert_eq!(run_recovery(&h.0), Some(ui::RunRecovery::TransportFallback));

        let a2 = h.admit();
        assert_eq!(run_recovery(&h.0), Some(ui::RunRecovery::TransportFallback));
        h.put(ModelSourceFailureCaptured {
            attempt: a2,
            failure: src,
        });
        h.end(
            a2,
            ModelInterrupted {
                attempt: a2,
                diagnostic: "http".into(),
            },
        );
        h.put(RetryCharged {
            attempt: a2,
            phase: Fallback,
            due_at: UnixMillis(300),
            diagnostic: "http".into(),
        });
        assert_eq!(run_recovery(&h.0), Some(ui::RunRecovery::Interrupted));

        let a3 = h.admit();
        let part = ModelPart::Text {
            text_kind: TextKind::Text,
            text: "ok".into(),
            provider_options: None,
        };
        h.put(ModelObserved {
            attempt: a3,
            index: 0,
            part,
            continuation: None,
        });
        assert_eq!(run_recovery(&h.0), None);

        h.put(StopRequested {
            diagnostic: "u".into(),
            requester: StopRequester::User,
        });
        assert_eq!(run_recovery(&h.0), None);
    }

    #[tokio::test]
    async fn baka_chat_folds_many_internal_steps_preserves_metadata_and_navigates_anchors() {
        use maka_agent_facts::{
            accounting::Outcome,
            durable::{Fact, ModelAttemptId, StepId, Terminal, ToolDecision, ToolDisplay, ToolKey},
            message::MessageOrigin,
            model::{ModelPart, ModelToolCall, ModelUsage, TextKind, ToolInput},
            tools::ToolSemantics,
        };
        use maka_agent_state::{Change, session_history::source_tree::SourceTree};

        let mut fx = Fixture::open().await;
        let stop = CancellationToken::new();

        async fn append_baka_turn(
            fx: &mut Fixture,
            prompt: &str,
            origin: Option<MessageOrigin>,
            tool_count: usize,
            include_sleep: bool,
            final_text: Option<&str>,
        ) -> String {
            let turn_ts = fx.ts;
            let (run, head) = fx.admit_run(prompt, origin, None).await;
            let turn_id = format!("turn-{turn_ts}");
            let step = StepId::new();
            let attempt = ModelAttemptId::new();
            let (surface, req) = fx.step_request(step, "test");
            let mut changes = vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req.reference().clone(),
                        adjudications: Vec::new(),
                    },
                    UnixMillis(fx.ts),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis(fx.ts + 1),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::json!({}),
                    },
                    UnixMillis(fx.ts + 2),
                ),
            ];
            let mut ts = fx.ts + 3;
            let mut part_idx = 0u64;
            let total_tools = tool_count + usize::from(include_sleep);
            let mut keys = Vec::with_capacity(total_tools);
            for i in 0..total_tools {
                let is_sleep = include_sleep && i == tool_count;
                let name = if is_sleep { "sleep" } else { "Read" };
                let key = ToolKey {
                    attempt,
                    call: format!("call-{run}-{i}"),
                };
                changes.push(Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: part_idx,
                        continuation: None,
                        part: ModelPart::ToolCall {
                            call: ModelToolCall {
                                id: key.call.clone(),
                                name: name.into(),
                                input: ToolInput::Json(serde_json::json!({ "i": i })),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                    },
                    UnixMillis(ts),
                ));
                part_idx += 1;
                ts += 1;
                keys.push((key, name));
            }
            if let Some(body) = final_text {
                changes.push(Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: part_idx,
                        continuation: None,
                        part: ModelPart::Text {
                            text_kind: TextKind::Text,
                            text: body.into(),
                            provider_options: None,
                        },
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
            }
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "stop" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            let mut blobs = vec![surface, req];
            let digest = format!("sha256-{}", "a".repeat(64));
            for (key, name) in keys {
                let reference: maka_plugin_core::operation::RecoveryRef =
                    serde_json::from_value(serde_json::json!({
                        "source": {
                            "stateDomain": "a".repeat(64),
                            "deployment": uuid::Uuid::from_u128(1),
                            "revision": 1
                        },
                        "namespace": [uuid::Uuid::from_u128(2)],
                        "export": "t",
                        "method": name,
                        "operation": uuid::Uuid::new_v4(),
                        "fingerprint": digest,
                        "recovery": "journal_v1",
                        "contract": {
                            "name": "c",
                            "version": 1,
                            "transport": "local",
                            "digest": digest
                        }
                    }))
                    .unwrap();
                let reply = maka_agent_facts::operation::RecordedOperationReply {
                    reference: reference.clone(),
                    receipt: maka_plugin_core::operation::Receipt::Recorded {
                        outcome: maka_plugin_core::operation::OperationOutcome::Returned {
                            result: maka_agent_facts::operation::RecordedOperationResult::Success {
                                value: serde_json::json!("ok"),
                            },
                        },
                        cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    },
                };
                let accepted = ContentBlob::json(
                    &maka_agent_facts::tool_output::AcceptedToolResult::ObservedOperation {
                        reply: reply.clone(),
                    },
                )
                .unwrap();
                let accepted_ref = accepted.reference().clone();
                blobs.push(accepted);
                changes.push(Change::new(
                    Fact::ToolDecided {
                        tool: key.clone(),
                        decision: ToolDecision::Approved {
                            input: fx.dummy.reference().clone(),
                            resources: Vec::new(),
                            approval: None,
                            display: ToolDisplay {
                                title: Some(name.into()),
                                presentation: None,
                            },
                            semantics: ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::ToolAdmitted { tool: key.clone() },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::ToolOriginalBound {
                        tool: key.clone(),
                        reference,
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::OperationObserved {
                        tool: key.clone(),
                        reply,
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::ToolResultAccepted {
                        tool: key,
                        result: accepted_ref,
                        outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
            }
            changes.push(Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(ts),
            ));
            fx.ts = ts + 10;
            let claim = fx.store.claim(run).await.unwrap();
            fx.store.append(&claim, head, changes, blobs).await.unwrap();
            turn_id
        }

        let t1 =
            append_baka_turn(&mut fx, "human turn 1", None, 28, false, Some("internal 1")).await;
        let t2 = append_baka_turn(
            &mut fx,
            "worker report 1",
            Some(MessageOrigin::BakaWorker {
                session_id: "worker-1".into(),
                run_id: None,
            }),
            28,
            true,
            Some("internal 2"),
        )
        .await;
        let t3 = append_baka_turn(
            &mut fx,
            "worker quiet completion",
            Some(MessageOrigin::SessionCompletion {
                session_id: "worker-2".into(),
                message_id: "m-w2".into(),
            }),
            28,
            true,
            None,
        )
        .await;
        let t4 =
            append_baka_turn(&mut fx, "human turn 4", None, 28, false, Some("internal 4")).await;

        let cut = fx.history.capture().await.unwrap();
        let tree = SourceTree::live(&fx.history, &cut).await.unwrap();

        let wire::Page::Ready {
            chunks: chat_chunks,
            before: chat_before,
            after: chat_after,
            ..
        } = Box::pin(tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(
            chat_before, None,
            "all 4 folded turns fit in a single Chat page"
        );
        assert_eq!(chat_after, None);
        let chat_turns: Vec<&str> = chat_chunks
            .iter()
            .filter_map(|c| c.turn_id.as_deref())
            .collect();
        for expected in [&t1, &t2, &t3, &t4] {
            assert!(
                chat_turns.contains(&expected.as_str()),
                "Chat Tail page must include turn {expected}, got {chat_turns:?}"
            );
        }
        let t2_chunk = chat_chunks
            .iter()
            .find(|c| c.turn_id.as_deref() == Some(t2.as_str()))
            .expect("t2 folded chunk");
        let t2_folded = t2_chunk
            .folded_work
            .as_ref()
            .expect("t2 completed turn must carry folded_work");
        assert!(t2_folded.slept, "folded_work must preserve sleep call");
        assert_eq!(t2_folded.reported_worker.as_deref(), Some("worker-1"));

        let t3_chunk = chat_chunks
            .iter()
            .find(|c| c.turn_id.as_deref() == Some(t3.as_str()))
            .expect("t3 workgroup chunk");
        let t3_work = t3_chunk
            .work
            .as_ref()
            .expect("t3 tool-only turn must fold into a WorkGroup");
        assert!(t3_work.slept, "WorkGroup must preserve sleep call");
        assert_eq!(t3_work.reported_worker.as_deref(), Some("worker-2"));

        let wire::Page::Ready {
            chunks: raw_chunks,
            before: raw_before,
            ..
        } = Box::pin(tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Conversation,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::All,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(raw_chunks.len(), 8);
        assert!(raw_before.is_some());
        assert!(
            raw_chunks
                .iter()
                .all(|c| c.turn_id.as_deref() == Some(t4.as_str())),
            "raw Conversation view still paginates individual rows"
        );

        let landmarks = tree
            .landmarks(64, &[t2.as_str()], stop.clone())
            .await
            .unwrap();
        let human_lmk = landmarks
            .iter()
            .find(|m| m.turn_id.as_deref() == Some(t1.as_str()))
            .expect("human landmark");
        let baka_lmk = landmarks
            .iter()
            .find(|m| m.turn_id.as_deref() == Some(t2.as_str()))
            .expect("baka worker landmark");

        let wire::Page::Ready {
            chunks: human_jump, ..
        } = Box::pin(tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Row {
                position: human_lmk.position.clone(),
                field: wire::HistoryField::Body,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(
            human_jump.first().and_then(|c| c.turn_id.as_deref()),
            Some(t1.as_str())
        );

        let wire::Page::Ready {
            chunks: baka_jump,
            before: baka_jump_before,
            ..
        } = Box::pin(tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Row {
                position: baka_lmk.position.clone(),
                field: wire::HistoryField::Body,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(
            baka_jump.first().and_then(|c| c.turn_id.as_deref()),
            Some(t2.as_str())
        );
        let before_cursor = baka_jump_before.expect("t2 has earlier turn t1");

        let wire::Page::Ready {
            chunks: prev_page,
            before: prev_before,
            after: prev_after,
            ..
        } = Box::pin(tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Before {
                cursor: before_cursor,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(prev_before, None);
        assert!(prev_after.is_some());
        assert!(
            prev_page
                .iter()
                .all(|c| c.turn_id.as_deref() == Some(t1.as_str())),
            "paging before t2 must step cleanly onto t1 without duplicating t2"
        );
    }

    #[tokio::test]
    async fn baka_chat_b1_b4_zero_blob_tool_only_sleep_legacy_null_and_multi_worker_attachments() {
        use maka_agent_facts::{
            accounting::Outcome,
            durable::{
                AcceptedResult, Fact, ModelAttemptId, StepId, Terminal, ToolDecision, ToolDisplay,
                ToolKey,
            },
            message::MessageOrigin,
            model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
            tools::ToolSemantics,
        };
        use maka_agent_state::{Change, session_history::source_tree::SourceTree};

        let fx = Fixture::open().await;
        let stop = CancellationToken::new();

        // Single tool-only completed Baka turn (no final assistant text) with:
        // - First worker report from "s_z_first" referencing attachment:img_z and attachment:img_shared
        // - Second steered worker report from "s_a_second" (lexicographically smaller!) referencing
        //   maka://runtime/attachments/img_a and attachment:img_shared
        // - 28 regular Read tools + trailing sleep tool (FinishTurn)
        let first_content =
            MessageInput::from("Worker Z done: see attachment:img_z and attachment:img_shared");
        let first_msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: "msg-worker-z".into(),
                content: first_content.clone(),
                submitted_content_digest: ContentBlob::json(&first_content)
                    .unwrap()
                    .reference()
                    .digest
                    .clone(),
                origin: Some(MessageOrigin::BakaWorker {
                    session_id: "s_z_first".into(),
                    run_id: None,
                }),
            },
            unprepared_content: first_content.clone(),
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::TurnStarted,
            submitted_intent: None,
            from_channel: false,
        };
        let second_content = MessageInput::from(
            "Worker A done: see maka://runtime/attachments/img_a and attachment:img_shared",
        );
        let second_msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: "msg-worker-a".into(),
                content: second_content.clone(),
                submitted_content_digest: ContentBlob::json(&second_content)
                    .unwrap()
                    .reference()
                    .digest
                    .clone(),
                origin: Some(MessageOrigin::SessionCompletion {
                    session_id: "s_a_second".into(),
                    message_id: "m-a".into(),
                }),
            },
            unprepared_content: second_content,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input_blob = ContentBlob::json(&RunInput::Message {
            content: first_content,
            request_fingerprint: None,
            source_messages: vec![first_msg, second_msg],
        })
        .unwrap();
        let dummy_ref = fx.dummy.reference().clone();
        let run = RunId::new();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: fx.session.clone(),
            owner: fx.owner.clone(),
            turn_id: "turn-multi-worker".into(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: "msg-worker-z".into(),
            },
            workspace: "/tmp".into(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: uuid::Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "c1".into(),
                    connection_slug: "test".into(),
                    model: "test".into(),
                },
                descriptor: dummy_ref.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: dummy_ref.clone(),
            tool_selection: dummy_ref,
            input: input_blob.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        };
        let head = fx
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(fx.ts),
                vec![fx.dummy.clone(), input_blob],
            ))
            .await
            .unwrap()
            .head;
        let step = StepId::new();
        let attempt = ModelAttemptId::new();
        let (surface, req) = fx.step_request(step, "test");
        let mut blobs = vec![surface, req];
        let mut ts = fx.ts + 1;
        let mut changes = vec![
            Change::new(
                Fact::StepPrepared {
                    step,
                    request: blobs[1].reference().clone(),
                    adjudications: Vec::new(),
                },
                UnixMillis(ts + 1),
            ),
            Change::new(
                Fact::ModelAttemptPrepared { attempt, step },
                UnixMillis(ts + 2),
            ),
            Change::new(
                Fact::ModelAttemptAdmitted {
                    attempt,
                    upstream: serde_json::json!({}),
                },
                UnixMillis(ts + 3),
            ),
        ];
        ts += 4;
        let mut keys = Vec::new();
        for i in 0..29usize {
            let name = if i == 28 { "sleep" } else { "Read" };
            let key = ToolKey {
                attempt,
                call: format!("call-{i}"),
            };
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt,
                    index: i as u64,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: key.call.clone(),
                            name: name.into(),
                            input: ToolInput::Json(serde_json::json!({ "i": i })),
                            provider_options: None,
                            provider_executed: false,
                        },
                    },
                },
                UnixMillis(ts),
            ));
            ts += 1;
            keys.push((key, name));
        }
        changes.push(Change::new(
            Fact::ModelClosed {
                attempt,
                outcome: Outcome::Success,
                diagnostic: None,
                usage: ModelUsage::default(),
                protocol: serde_json::json!({ "finishReason": "tool-calls" }),
            },
            UnixMillis(ts),
        ));
        ts += 1;
        changes.push(Change::new(
            Fact::ModelCleanupObserved {
                attempt,
                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
            },
            UnixMillis(ts),
        ));
        ts += 1;
        let digest = format!("sha256-{}", "a".repeat(64));
        for (key, name) in keys {
            let reference: maka_plugin_core::operation::RecoveryRef =
                serde_json::from_value(serde_json::json!({
                    "source": {
                        "stateDomain": "a".repeat(64),
                        "deployment": uuid::Uuid::from_u128(1),
                        "revision": 1
                    },
                    "namespace": [uuid::Uuid::from_u128(2)],
                    "export": "t",
                    "method": name,
                    "operation": uuid::Uuid::new_v4(),
                    "fingerprint": digest,
                    "recovery": "journal_v1",
                    "contract": {
                        "name": "c",
                        "version": 1,
                        "transport": "local",
                        "digest": digest
                    }
                }))
                .unwrap();
            let reply = maka_agent_facts::operation::RecordedOperationReply {
                reference: reference.clone(),
                receipt: maka_plugin_core::operation::Receipt::Recorded {
                    outcome: maka_plugin_core::operation::OperationOutcome::Returned {
                        result: maka_agent_facts::operation::RecordedOperationResult::Success {
                            value: serde_json::json!("ok"),
                        },
                    },
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
            };
            let accepted = ContentBlob::json(
                &maka_agent_facts::tool_output::AcceptedToolResult::ObservedOperation {
                    reply: reply.clone(),
                },
            )
            .unwrap();
            let accepted_ref = accepted.reference().clone();
            blobs.push(accepted);
            changes.push(Change::new(
                Fact::ToolDecided {
                    tool: key.clone(),
                    decision: ToolDecision::Approved {
                        input: fx.dummy.reference().clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some(name.into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ToolAdmitted { tool: key.clone() },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ToolOriginalBound {
                    tool: key.clone(),
                    reference,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::OperationObserved {
                    tool: key.clone(),
                    reply,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ToolResultAccepted {
                    tool: key,
                    result: accepted_ref,
                    outcome: AcceptedResult::Succeeded,
                },
                UnixMillis(ts),
            ));
            ts += 1;
        }
        changes.push(Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            },
            UnixMillis(ts),
        ));
        let claim = fx.store.claim(run).await.unwrap();
        fx.store.append(&claim, head, changes, blobs).await.unwrap();

        let cut = fx.history.capture().await.unwrap();
        let tree = SourceTree::live(&fx.history, &cut).await.unwrap();

        // B1 + B2 + B3 + B4 on indexed tool_name rows: ZERO canonical item BLOBs loaded.
        let mut cache = source::Cache::default();
        cache.chat = true;
        cache.baka_history = true;
        let window_rows = source::window(
            &tree,
            None,
            true,
            true,
            9,
            &mut cache,
            None,
            source::Shape::Groups { cursor: false },
            &stop,
        )
        .await
        .unwrap();
        assert_eq!(
            cache.loaded_canonical_items, 0,
            "completed tool-only Baka turn must fold via index metadata without loading tool BLOBs"
        );
        assert_eq!(window_rows.len(), 1);
        let source::WindowRow::Work(chunk) = &window_rows[0] else {
            panic!("expected synthesized WorkGroup chunk");
        };
        let work = chunk.work.as_ref().expect("WorkGroup payload");
        assert!(work.slept, "B1: indexed tool_name must detect sleep");
        assert_eq!(work.tools, 29);
        assert_eq!(
            work.reported_worker.as_deref(),
            Some("s_z_first"),
            "B3: reportedWorker must pick the earliest report in (sequence, ordinal) order, not lexicographic min"
        );
        let pairs: Vec<(&str, &str)> = work
            .reported_attachments
            .iter()
            .map(|a| (a.attachment_id.as_str(), a.session_id.as_str()))
            .collect();
        assert!(pairs.contains(&("img_z", "s_z_first")));
        assert!(pairs.contains(&("img_a", "s_a_second")));
        assert!(pairs.contains(&("img_shared", "s_z_first")));
        assert!(pairs.contains(&("img_shared", "s_a_second")));

        // B1 legacy DB fallback: clear tool_name to NULL and verify last-tool_start check still detects sleep.
        #[derive(Clone)]
        struct ClearToolNames;
        impl maka_event_log::writeback::Statement for ClearToolNames {
            type Value = ();
            type Output = ();
            fn execute(
                &self,
                db: &rusqlite::Connection,
            ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError>
            {
                db.execute("UPDATE agent_session_history SET tool_name = NULL", [])?;
                Ok(maka_event_log::writeback::Prepared {
                    value: (),
                    changed: true,
                    notification: Default::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
                false
            }
        }
        fx._root
            .data_writer()
            .unwrap()
            .write(ClearToolNames)
            .await
            .unwrap();
        let mut legacy_cache = source::Cache::default();
        legacy_cache.chat = true;
        legacy_cache.baka_history = true;
        let legacy_rows = source::window(
            &tree,
            None,
            true,
            true,
            9,
            &mut legacy_cache,
            None,
            source::Shape::Groups { cursor: false },
            &stop,
        )
        .await
        .unwrap();
        assert_eq!(legacy_cache.loaded_canonical_items, 0);
        let source::WindowRow::Work(legacy_chunk) = &legacy_rows[0] else {
            panic!("expected synthesized WorkGroup chunk on legacy NULL tool_name");
        };
        assert!(
            legacy_chunk.work.as_ref().unwrap().slept,
            "B1: legacy NULL tool_name must still detect trailing FinishTurn sleep"
        );
    }

    #[tokio::test]
    async fn baka_chat_r3_cell_children_commentary_sleep_and_thinking_anchor() {
        use maka_agent_facts::{
            accounting::Outcome,
            cells::{CellEvent, CellId, CellOwner},
            durable::{
                AcceptedResult, AgentStepLink, Fact, ModelAttemptId, StepId, Terminal,
                ToolDecision, ToolDisplay, ToolKey,
            },
            message::MessageOrigin,
            model::{ModelPart, ModelToolCall, ModelUsage, TextKind, ToolInput},
            tool_call::ToolSettlement,
            tools::ToolSemantics,
        };
        use maka_agent_state::{Change, ContentBlob, session_history::source_tree::SourceTree};

        let mut fx = Fixture::open().await;
        let stop = tokio_util::sync::CancellationToken::new();
        let dummy_ref = fx.dummy.reference().clone();

        let push_local_tool = |changes: &mut Vec<Change>,
                               blobs: &mut Vec<ContentBlob>,
                               ts: &mut i64,
                               attempt: ModelAttemptId,
                               idx: &mut u64,
                               call_id: &str,
                               name: &str| {
            let key = ToolKey {
                attempt,
                call: call_id.to_owned(),
            };
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt,
                    index: *idx,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: call_id.to_owned(),
                            name: name.to_owned(),
                            input: ToolInput::Json(serde_json::json!({})),
                            provider_options: None,
                            provider_executed: false,
                        },
                    },
                    continuation: None,
                },
                UnixMillis(*ts),
            ));
            *idx += 1;
            *ts += 1;
            let out_blob = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts: Vec::new(),
                body: maka_agent_facts::tool_output::StoredToolResult::from_local(
                    maka_agent_facts::tool_output::ToolOutput::Text("ok".into()),
                    None,
                    maka_agent_facts::tool_output::DurableToolProjection::Text {
                        text: "ok".into(),
                    },
                    false,
                    Default::default(),
                    None,
                ),
            })
            .unwrap();
            let out_ref = out_blob.reference().clone();
            blobs.push(out_blob);
            let accepted =
                ContentBlob::json(&maka_agent_facts::tool_output::AcceptedToolResult::Local {
                    result: out_ref.clone(),
                })
                .unwrap();
            let accepted_ref = accepted.reference().clone();
            blobs.push(accepted);
            changes.push(Change::new(
                Fact::ToolDecided {
                    tool: key.clone(),
                    decision: ToolDecision::Approved {
                        input: dummy_ref.clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some(name.into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                UnixMillis(*ts),
            ));
            *ts += 1;
            changes.push(Change::new(
                Fact::ToolAdmitted { tool: key.clone() },
                UnixMillis(*ts),
            ));
            *ts += 1;
            changes.push(Change::new(
                Fact::LocalToolReturned {
                    tool: key.clone(),
                    result: out_ref,
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                UnixMillis(*ts),
            ));
            *ts += 1;
            changes.push(Change::new(
                Fact::ToolResultAccepted {
                    tool: key,
                    result: accepted_ref,
                    outcome: AcceptedResult::Succeeded,
                },
                UnixMillis(*ts),
            ));
            *ts += 1;
        };

        // Turn 1 (R3-2): Completed Baka turn with Code Mode Cell child calls + trailing sleep.
        let cell_turn = format!("turn-{}", fx.ts);
        {
            let (run, head) = fx
                .admit_run(
                    "worker wakeup",
                    Some(MessageOrigin::BakaWorker {
                        session_id: "s_cell_worker".into(),
                        run_id: None,
                    }),
                    None,
                )
                .await;
            let step = StepId::new();
            let attempt = ModelAttemptId::new();
            let (surface, req) = fx.step_request(step, "cell");
            let req_ref = req.reference().clone();
            let mut blobs = vec![surface, req];
            let mut ts = fx.ts + 1;
            let mut changes = vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_ref,
                        adjudications: Vec::new(),
                    },
                    UnixMillis(ts),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis(ts + 1),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::json!({}),
                    },
                    UnixMillis(ts + 2),
                ),
            ];
            ts += 3;
            let exec_key = ToolKey {
                attempt,
                call: "call_exec".into(),
            };
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt,
                    index: 0,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: exec_key.call.clone(),
                            name: "exec".into(),
                            input: ToolInput::Json(serde_json::json!({})),
                            provider_options: None,
                            provider_executed: false,
                        },
                    },
                    continuation: None,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ToolDecided {
                    tool: exec_key.clone(),
                    decision: ToolDecision::Approved {
                        input: fx.dummy.reference().clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("exec".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ToolAdmitted {
                    tool: exec_key.clone(),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            let link = AgentStepLink { run, step, attempt };
            let cell = CellId::for_agent(link, &exec_key.call);
            changes.push(Change {
                id: cell.started_fact_id(),
                at: UnixMillis(ts),
                fact: Fact::Cell {
                    event: CellEvent::Started {
                        cell,
                        owner: CellOwner::Agent {
                            link,
                            call: exec_key.call.clone(),
                        },
                        source: fx.dummy.reference().clone(),
                    },
                },
            });
            ts += 1;
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::VmBound {
                        cell,
                        binding: maka_agent_facts::cells::CellVmBinding {
                            runtime: "v8".into(),
                            version: 1,
                            descriptor: dummy_ref.clone(),
                        },
                    },
                },
                UnixMillis(ts),
            ));
            ts += 1;
            for i in 0..6 {
                let child_op = uuid::Uuid::new_v4();
                let text = format!("child-ok-{i} {}", "x".repeat(512));
                let child_res = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
                    schema_version: SCHEMA_VERSION,
                    artifacts: Vec::new(),
                    body: maka_agent_facts::cells::StoredCellReturn::Inline(
                        maka_agent_facts::cells::CellReturnedResult {
                            output: maka_agent_facts::tool_output::ToolOutput::Text(text.clone()),
                            projection: Some(
                                maka_agent_facts::tool_output::DurableToolProjection::Text { text },
                            ),
                            is_error: false,
                        },
                    ),
                })
                .unwrap();
                let child_res_ref = child_res.reference().clone();
                blobs.push(child_res);
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation: child_op,
                            name: "Shell".into(),
                            semantics: ToolSemantics::Parallel,
                            input: fx.dummy.reference().clone(),
                            resources: Vec::new(),
                        },
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildDisplayRecorded {
                            cell,
                            operation: child_op,
                            display: ToolDisplay {
                                title: Some(format!("cmd-{i}")),
                                presentation: None,
                            },
                        },
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildAdmitted {
                            cell,
                            operation: child_op,
                        },
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::LocalChildReturned {
                            cell,
                            operation: child_op,
                            result: child_res_ref,
                            is_error: false,
                            settlement: ToolSettlement::Returned,
                        },
                    },
                    UnixMillis(ts),
                ));
                ts += 1;
            }
            let exec_out = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts: Vec::new(),
                body: maka_agent_facts::tool_output::StoredToolResult::from_local(
                    maka_agent_facts::tool_output::ToolOutput::Text("cell done".into()),
                    None,
                    maka_agent_facts::tool_output::DurableToolProjection::Text {
                        text: "cell done".into(),
                    },
                    false,
                    Default::default(),
                    None,
                ),
            })
            .unwrap();
            let exec_out_ref = exec_out.reference().clone();
            blobs.push(exec_out);
            let cell_done = ContentBlob::json(&serde_json::json!({
                "state": "completed",
                "cell_id": cell.to_string(),
                "content": [],
                "result": { "ok": true, "value": null, "toolCalls": [] }
            }))
            .unwrap();
            let cell_done_ref = cell_done.reference().clone();
            blobs.push(cell_done);
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::Completed {
                        cell,
                        result: cell_done_ref,
                        publication: maka_agent_facts::cells::SessionPublication {
                            values: Default::default(),
                            loaded_tools: Default::default(),
                        },
                    },
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::ResultAccepted { cell },
                },
                UnixMillis(ts),
            ));
            ts += 1;
            let exec_acc =
                ContentBlob::json(&maka_agent_facts::tool_output::AcceptedToolResult::Local {
                    result: exec_out_ref.clone(),
                })
                .unwrap();
            let exec_acc_ref = exec_acc.reference().clone();
            blobs.push(exec_acc);
            changes.push(Change::new(
                Fact::LocalToolReturned {
                    tool: exec_key.clone(),
                    result: exec_out_ref,
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ToolResultAccepted {
                    tool: exec_key,
                    result: exec_acc_ref,
                    outcome: AcceptedResult::Succeeded,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            let step2 = StepId::new();
            let attempt2 = ModelAttemptId::new();
            let (surface2, req2) = fx.step_request(step2, "cell-sleep");
            let req2_ref = req2.reference().clone();
            blobs.push(surface2);
            blobs.push(req2);
            changes.push(Change::new(
                Fact::StepPrepared {
                    step: step2,
                    request: req2_ref,
                    adjudications: Vec::new(),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelAttemptPrepared {
                    attempt: attempt2,
                    step: step2,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelAttemptAdmitted {
                    attempt: attempt2,
                    upstream: serde_json::json!({}),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            let mut idx = 0u64;
            push_local_tool(
                &mut changes,
                &mut blobs,
                &mut ts,
                attempt2,
                &mut idx,
                "call_sleep_cell",
                "sleep",
            );
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt: attempt2,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt: attempt2,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(ts),
            ));
            fx.ts = ts + 10;
            let claim = fx.store.claim(run).await.unwrap();
            fx.store.append(&claim, head, changes, blobs).await.unwrap();
        }

        let commentary_opts =
            std::sync::Arc::new(serde_json::json!({"openai": {"messagePhase": "commentary"}}));

        // Turn 2 (R3-3A): worker wakeup -> SendUser -> commentary on FINAL attempt -> sleep.
        let commentary_final_turn = format!("turn-{}", fx.ts);
        {
            let (run, head) = fx
                .admit_run(
                    "worker done",
                    Some(MessageOrigin::BakaWorker {
                        session_id: "s_worker_commentary".into(),
                        run_id: None,
                    }),
                    None,
                )
                .await;
            let step = StepId::new();
            let attempt = ModelAttemptId::new();
            let (surface, req) = fx.step_request(step, "c1");
            let req_ref = req.reference().clone();
            let mut blobs = vec![surface, req];
            let mut ts = fx.ts + 1;
            let mut changes = vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_ref,
                        adjudications: Vec::new(),
                    },
                    UnixMillis(ts),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis(ts + 1),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::json!({}),
                    },
                    UnixMillis(ts + 2),
                ),
            ];
            ts += 3;
            let mut idx = 0u64;
            push_local_tool(
                &mut changes,
                &mut blobs,
                &mut ts,
                attempt,
                &mut idx,
                "call_send_1",
                "SendUser",
            );
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt,
                    index: idx,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "Sent update to user, going back to sleep.".into(),
                        provider_options: Some(commentary_opts.clone()),
                    },
                    continuation: None,
                },
                UnixMillis(ts),
            ));
            idx += 1;
            ts += 1;
            push_local_tool(
                &mut changes,
                &mut blobs,
                &mut ts,
                attempt,
                &mut idx,
                "call_sleep_c1",
                "sleep",
            );
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(ts),
            ));
            fx.ts = ts + 10;
            let claim = fx.store.claim(run).await.unwrap();
            fx.store.append(&claim, head, changes, blobs).await.unwrap();
        }

        // Turn 3 (R3-3B): worker wakeup -> commentary on EARLIER attempt 1 -> SendUser -> sleep on FINAL attempt 2.
        let commentary_early_turn = format!("turn-{}", fx.ts);
        {
            let (run, head) = fx
                .admit_run(
                    "early commentary worker",
                    Some(MessageOrigin::BakaWorker {
                        session_id: "s_worker_early".into(),
                        run_id: None,
                    }),
                    None,
                )
                .await;
            let step1 = StepId::new();
            let step2 = StepId::new();
            let attempt1 = ModelAttemptId::new();
            let attempt2 = ModelAttemptId::new();
            let (surface1, req1) = fx.step_request(step1, "c2-1");
            let (surface2, req2) = fx.step_request(step2, "c2-2");
            let req1_ref = req1.reference().clone();
            let req2_ref = req2.reference().clone();
            let mut blobs = vec![surface1, req1, surface2, req2];
            let mut ts = fx.ts + 1;
            let mut changes = vec![
                Change::new(
                    Fact::StepPrepared {
                        step: step1,
                        request: req1_ref,
                        adjudications: Vec::new(),
                    },
                    UnixMillis(ts),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt1,
                        step: step1,
                    },
                    UnixMillis(ts + 1),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt1,
                        upstream: serde_json::json!({}),
                    },
                    UnixMillis(ts + 2),
                ),
            ];
            ts += 3;
            let mut idx1 = 0u64;
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt: attempt1,
                    index: idx1,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "Checking worker result.".into(),
                        provider_options: Some(commentary_opts),
                    },
                    continuation: None,
                },
                UnixMillis(ts),
            ));
            idx1 += 1;
            ts += 1;
            push_local_tool(
                &mut changes,
                &mut blobs,
                &mut ts,
                attempt1,
                &mut idx1,
                "call_send_2",
                "SendUser",
            );
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt: attempt1,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt: attempt1,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::StepPrepared {
                    step: step2,
                    request: req2_ref,
                    adjudications: Vec::new(),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelAttemptPrepared {
                    attempt: attempt2,
                    step: step2,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelAttemptAdmitted {
                    attempt: attempt2,
                    upstream: serde_json::json!({}),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            let mut idx2 = 0u64;
            push_local_tool(
                &mut changes,
                &mut blobs,
                &mut ts,
                attempt2,
                &mut idx2,
                "call_sleep_c2",
                "sleep",
            );
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt: attempt2,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt: attempt2,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(ts),
            ));
            fx.ts = ts + 10;
            let claim = fx.store.claim(run).await.unwrap();
            fx.store.append(&claim, head, changes, blobs).await.unwrap();
        }

        // Turn 4 (R3-4): human user -> thinking -> sleep (verify Tail vs Row with include_thinking = true).
        let thinking_turn = format!("turn-{}", fx.ts);
        {
            let (run, head) = fx.admit_run("check status please", None, None).await;
            let step = StepId::new();
            let attempt = ModelAttemptId::new();
            let (surface, req) = fx.step_request(step, "th");
            let req_ref = req.reference().clone();
            let mut blobs = vec![surface, req];
            let mut ts = fx.ts + 1;
            let mut changes = vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_ref,
                        adjudications: Vec::new(),
                    },
                    UnixMillis(ts),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared { attempt, step },
                    UnixMillis(ts + 1),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::json!({}),
                    },
                    UnixMillis(ts + 2),
                ),
            ];
            ts += 3;
            let mut idx = 0u64;
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt,
                    index: idx,
                    part: ModelPart::Text {
                        text_kind: TextKind::Thinking,
                        text: "Let me check and reply via SendUser.".into(),
                        provider_options: None,
                    },
                    continuation: None,
                },
                UnixMillis(ts),
            ));
            idx += 1;
            ts += 1;
            push_local_tool(
                &mut changes,
                &mut blobs,
                &mut ts,
                attempt,
                &mut idx,
                "call_sleep_th",
                "sleep",
            );
            changes.push(Change::new(
                Fact::ModelClosed {
                    attempt,
                    outcome: Outcome::Success,
                    diagnostic: None,
                    usage: ModelUsage::default(),
                    protocol: serde_json::json!({ "finishReason": "tool-calls" }),
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                UnixMillis(ts),
            ));
            ts += 1;
            changes.push(Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                UnixMillis(ts),
            ));
            fx.ts = ts + 10;
            let claim = fx.store.claim(run).await.unwrap();
            fx.store.append(&claim, head, changes, blobs).await.unwrap();
        }

        let cut = fx.history.capture().await.unwrap();
        let tree = SourceTree::live(&fx.history, &cut).await.unwrap();

        // Check turns 1–4 via source::window to assert lightweight zero-BLOB folding on all 4.
        let mut cache = source::Cache::new(
            true,
            true,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
        );
        let rows = source::window(
            &tree,
            None,
            true,
            true,
            10,
            &mut cache,
            None,
            source::Shape::Groups { cursor: false },
            &stop,
        )
        .await
        .unwrap();
        // Only the 1 human user row from Turn 4 is loaded as a canonical item; all 4 WorkGroups are synthesized.
        assert_eq!(
            cache.loaded_canonical_items, 1,
            "all 4 Baka work groups (Cell, final commentary, early commentary, thinking) must synthesize without loading tool/cell BLOBs"
        );
        let by_turn = |turn: &str| {
            rows.iter()
                .filter_map(|row| match row {
                    source::WindowRow::Work(chunk) if chunk.turn_id.as_deref() == Some(turn) => {
                        Some(chunk)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // R3-2: Cell children turn folds cleanly with slept = true.
        let cell_chunks = by_turn(&cell_turn);
        assert_eq!(cell_chunks.len(), 1);
        let cell_work = cell_chunks[0].work.as_ref().unwrap();
        assert!(cell_work.slept);
        assert_eq!(cell_work.reported_worker.as_deref(), Some("s_cell_worker"));

        // R3-3A: commentary on final attempt + sleep does NOT disappear and stays folded.
        let c_final = by_turn(&commentary_final_turn);
        assert_eq!(
            c_final.len(),
            1,
            "R3-3: final-attempt commentary + sleep Baka turn must keep a visible WorkGroup anchor"
        );
        let c_final_work = c_final[0].work.as_ref().unwrap();
        assert!(c_final_work.slept);
        assert_eq!(
            c_final_work.reported_worker.as_deref(),
            Some("s_worker_commentary")
        );

        // R3-3B: earlier-attempt commentary + final-attempt sleep also folds cleanly.
        let c_early = by_turn(&commentary_early_turn);
        assert_eq!(
            c_early.len(),
            1,
            "R3-3: early-attempt commentary + final sleep Baka turn must stay on lightweight WorkGroup path"
        );
        let c_early_work = c_early[0].work.as_ref().unwrap();
        assert!(c_early_work.slept);
        assert_eq!(
            c_early_work.reported_worker.as_deref(),
            Some("s_worker_early")
        );

        // R3-4: Tail vs Row with include_thinking = true must yield identical WorkGroup anchor/key.
        let raw_page = tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Conversation,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::All,
            &stop,
        )
        .await
        .unwrap();
        let wire::Page::Ready {
            chunks: raw_chunks, ..
        } = raw_page;
        let human_row = raw_chunks
            .iter()
            .find(|c| {
                c.turn_id.as_deref() == Some(thinking_turn.as_str()) && c.role == wire::Role::User
            })
            .expect("human user row in thinking turn");
        let thinking_row = raw_chunks
            .iter()
            .find(|c| {
                c.turn_id.as_deref() == Some(thinking_turn.as_str())
                    && c.field == wire::HistoryField::Thinking
            })
            .expect("thinking row in thinking turn");
        let sleep_row = raw_chunks
            .iter()
            .find(|c| {
                c.turn_id.as_deref() == Some(thinking_turn.as_str())
                    && c.tool
                        .as_ref()
                        .and_then(|t| t.call.as_ref())
                        .is_some_and(|call| call.name == "sleep")
            })
            .expect("sleep row in thinking turn");

        let tail_page = tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        )
        .await
        .unwrap();
        let row_from_human = tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Row {
                position: human_row.position.clone(),
                field: human_row.field,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        )
        .await
        .unwrap();
        let row_from_sleep = tree_window_inner(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Row {
                position: sleep_row.position.clone(),
                field: sleep_row.field,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            true,
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            &stop,
        )
        .await
        .unwrap();

        let work_for_thinking = |page: wire::Page| -> wire::Chunk {
            let wire::Page::Ready { chunks, .. } = page;
            chunks
                .into_iter()
                .find(|c| c.turn_id.as_deref() == Some(thinking_turn.as_str()) && c.work.is_some())
                .expect("WorkGroup chunk for thinking turn")
        };
        let tail_work = work_for_thinking(tail_page);
        let human_anchor_work = work_for_thinking(row_from_human);
        let sleep_anchor_work = work_for_thinking(row_from_sleep);
        assert_eq!(
            tail_work.position, thinking_row.position,
            "include_thinking=true WorkGroup must anchor at the thinking row"
        );
        assert_eq!(
            human_anchor_work.position, tail_work.position,
            "R3-4: Position::Row anchored at human row must match Tail WorkGroup position"
        );
        assert_eq!(
            sleep_anchor_work.position, tail_work.position,
            "R3-4: Position::Row anchored at sleep row must match Tail WorkGroup position"
        );
        assert_eq!(human_anchor_work.order, tail_work.order);
        assert_eq!(sleep_anchor_work.order, tail_work.order);
        assert_eq!(human_anchor_work.work, tail_work.work);
        assert_eq!(sleep_anchor_work.work, tail_work.work);
    }

    #[tokio::test]
    async fn reverse_pagination_avoids_splitting_older_row_and_still_splits_single_oversized_row() {
        let mut fx = Fixture::open().await;
        let stop = CancellationToken::new();

        // Two 20 KiB messages together exceed the 32 KiB reverse page budget, but each fits whole.
        let older_text = "A".repeat(20 * 1024);
        let newer_text = "B".repeat(20 * 1024);
        let _ = fx.admit_message(&older_text, None).await;
        let _ = fx.admit_message(&newer_text, None).await;

        let cut = fx.history.capture().await.unwrap();
        let tree = SourceTree::live(&fx.history, &cut).await.unwrap();

        let wire::Page::Ready {
            chunks: tail_chunks,
            before: tail_before,
            after: tail_after,
            ..
        } = Box::pin(tree_window(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(tail_chunks.len(), 1);
        assert_eq!(tail_chunks[0].offset, 0);
        assert_eq!(tail_chunks[0].text, newer_text);
        assert!(tail_after.is_none());
        let before_cursor = tail_before.expect("older 20 KiB row remains before tail page");
        assert_eq!(before_cursor.offset, 0);

        let wire::Page::Ready {
            chunks: prev_chunks,
            before: prev_before,
            ..
        } = Box::pin(tree_window(
            &tree,
            Some(cut.through_sequence),
            wire::Position::Before {
                cursor: before_cursor,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(prev_chunks.len(), 1);
        assert_eq!(prev_chunks[0].offset, 0);
        assert_eq!(prev_chunks[0].text, older_text);
        assert!(prev_before.is_none());

        // A single 48 KiB newest row exceeds the 32 KiB budget and must still paginate cleanly.
        let oversized = format!("{}{}", "C".repeat(24 * 1024), "D".repeat(24 * 1024));
        let _ = fx.admit_message(&oversized, None).await;

        let cut2 = fx.history.capture().await.unwrap();
        let tree2 = SourceTree::live(&fx.history, &cut2).await.unwrap();
        let wire::Page::Ready {
            chunks: over_tail,
            before: over_before,
            ..
        } = Box::pin(tree_window(
            &tree2,
            Some(cut2.through_sequence),
            wire::Position::Tail,
            None,
            None,
            true,
            wire::HistoryView::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(over_tail.len(), 1);
        assert!(over_tail[0].offset > 0);
        let over_cursor = over_before.expect("prefix of oversized row remains before tail");
        assert_eq!(over_cursor.offset, over_tail[0].offset);

        let wire::Page::Ready {
            chunks: over_prefix,
            ..
        } = Box::pin(tree_window(
            &tree2,
            Some(cut2.through_sequence),
            wire::Position::Before {
                cursor: over_cursor,
            },
            None,
            None,
            true,
            wire::HistoryView::Chat,
            &stop,
        ))
        .await
        .unwrap();
        assert_eq!(over_prefix.len(), 1);
        assert_eq!(over_prefix[0].offset, 0);
        assert_eq!(
            format!("{}{}", over_prefix[0].text, over_tail[0].text),
            oversized
        );
    }

    #[tokio::test]
    async fn streaming_excluded_sanitizer_preserves_multibyte_utf8_split_at_64kib_boundary() {
        use tokio::io::AsyncWriteExt;

        // Place '中' (0xE4, 0xB8, 0xAD) directly across the 64 KiB boundary so the
        // first two bytes fall in chunk 1 and the continuation byte arrives in chunk 2.
        let mut expected = String::from("Result: ");
        expected.push_str(&"a".repeat(EXCLUDED_TOOL_RESULT_PROBE_BYTES - expected.len() - 2));
        expected.push('中');
        expected.push_str("tail-after-split\nsecond-line-你好\n");
        let raw = expected.as_bytes();
        assert_eq!(raw[EXCLUDED_TOOL_RESULT_PROBE_BYTES - 2], 0xE4);
        assert_eq!(raw[EXCLUDED_TOOL_RESULT_PROBE_BYTES - 1], 0xB8);
        assert_eq!(raw[EXCLUDED_TOOL_RESULT_PROBE_BYTES], 0xAD);

        let stop = tokio_util::sync::CancellationToken::new();
        let mut out = Vec::new();
        {
            let mut writer = StreamingExcludedToolResultWriter::new(&mut out);
            // Write exact chunks splitting '中' across the 64 KiB boundary.
            writer
                .write_all(&raw[..EXCLUDED_TOOL_RESULT_PROBE_BYTES])
                .await
                .expect("write chunk 1");
            writer
                .write_all(&raw[EXCLUDED_TOOL_RESULT_PROBE_BYTES..])
                .await
                .expect("write chunk 2");
            writer.finish(&stop).await.expect("finish");
        }
        assert_eq!(
            String::from_utf8(out.clone()).expect("valid UTF-8"),
            expected
        );

        // Verify IncrementalUtf8Page decodes the streamed bytes across pages without error.
        let uri = "maka://runtime/external-history/11111111-1111-4111-8111-111111111111";
        let digest = "0123456789abcdef0123456789abcdef";
        let mut input = maka_agent_facts::read::ReadInput {
            path: uri.into(),
            offset: None,
            limit: None,
        };
        let mut cursor = maka_agent_facts::read::StreamPosition::default();
        let mut reconstructed = String::new();
        let mut prev_end_line: Option<usize> = None;
        loop {
            let req = input.resolve().unwrap();
            let mut page = maka_agent_facts::read::IncrementalUtf8Page::new(
                &req,
                maka_agent_facts::read::MAX_PAGE_CHARS,
                digest,
                cursor,
            )
            .unwrap();
            let mut offset = cursor.byte;
            let mut reached_eof = true;
            while offset < out.len() {
                let end = (offset + 4_097).min(out.len());
                page.push(&out[offset..end]).expect("valid UTF-8 page push");
                offset = end;
                if page.is_satisfied() {
                    reached_eof = offset >= out.len();
                    break;
                }
            }
            let result = page.finish(reached_eof).unwrap();
            if let Some(end_line) = prev_end_line
                && result.page.offset > end_line
            {
                reconstructed.push('\n');
            }
            reconstructed.push_str(&result.page.content);
            prev_end_line = Some(result.page.offset + result.page.content.matches('\n').count());
            match (result.page.next, result.next_cursor) {
                (Some(next), Some(next_cursor)) => {
                    input = next;
                    cursor = next_cursor;
                }
                (None, None) => break,
                _ => panic!("next and next_cursor must agree"),
            }
        }
        assert_eq!(reconstructed, expected);

        // Also split '中' immediately after > 64 KiB of leading spaces (exercises the
        // LeadingWhitespace incomplete-UTF-8 flush -> MatchingMarker -> PassThrough path).
        let ws_split = format!(
            "Result: {}\n{}中after-ws\n",
            "w".repeat(EXCLUDED_TOOL_RESULT_PROBE_BYTES + 8),
            " ".repeat(EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES)
        );
        let ws_raw = ws_split.as_bytes();
        let zhong_pos = ws_split.find('中').unwrap();
        let mut ws_out = Vec::new();
        {
            let mut writer = StreamingExcludedToolResultWriter::new(&mut ws_out);
            writer.write_all(&ws_raw[..zhong_pos + 2]).await.unwrap();
            writer.write_all(&ws_raw[zhong_pos + 2..]).await.unwrap();
            writer.finish(&stop).await.unwrap();
        }
        assert_eq!(String::from_utf8(ws_out).expect("valid UTF-8"), ws_split);
    }

    #[tokio::test]
    async fn streaming_excluded_sanitizer_bounds_long_whitespace_and_strips_split_marker() {
        use tokio::io::AsyncWriteExt;

        let stop = tokio_util::sync::CancellationToken::new();
        let mut out = Vec::new();
        let max_line_buf_len;
        {
            let mut writer = StreamingExcludedToolResultWriter::new(&mut out);
            // Force transition out of the 64 KiB Probing window first, then feed > 96 KiB
            // of pure leading spaces followed by a marker split across chunks ("Memory" +
            // " fact: SECRET_TOKEN\r\n"), followed by a preserved line without trailing '\n'.
            let prefix = format!(
                "Result: {}\n",
                "x".repeat(EXCLUDED_TOOL_RESULT_PROBE_BYTES + 16)
            );
            writer.write_all(prefix.as_bytes()).await.unwrap();
            writer.write_all(&vec![b' '; 70_000]).await.unwrap();
            writer.write_all(&vec![b' '; 30_000]).await.unwrap();
            writer.write_all(b"Memory").await.unwrap();
            writer.write_all(b" fact: SECRET_TOKEN\r\n").await.unwrap();
            // Also test split second marker and an ordinary line with matching prefix "Memory".
            writer.write_all(b"   Continue facts").await.unwrap();
            writer
                .write_all(b" with facts_after=cursor-123\n")
                .await
                .unwrap();
            writer.write_all(b"  Memory usage: 42 MiB\n").await.unwrap();
            writer.write_all(b"final-line-no-newline").await.unwrap();
            max_line_buf_len = writer.max_line_buf_len;
            writer.finish(&stop).await.unwrap();
        }
        assert!(
            max_line_buf_len <= EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES + MAX_RECALL_MARKER_LEN,
            "line_buf grew unboundedly: {max_line_buf_len}"
        );
        let text = String::from_utf8(out).expect("valid UTF-8");
        assert!(
            !text.contains("SECRET_TOKEN"),
            "split Memory fact must be stripped"
        );
        assert!(
            !text.contains("cursor-123"),
            "split Continue facts line must be stripped"
        );
        assert!(text.contains("  Memory usage: 42 MiB\n"));
        assert!(text.ends_with("final-line-no-newline"));
    }

    #[tokio::test]
    async fn streaming_excluded_sanitizer_preserves_long_leading_whitespace_on_ordinary_line() {
        use tokio::io::AsyncWriteExt;

        let stop = tokio_util::sync::CancellationToken::new();
        let leading_spaces = " ".repeat(90_000);
        let expected = format!(
            "Result: {}\n{leading_spaces}ordinary-payload-after-90k-spaces\n",
            "p".repeat(EXCLUDED_TOOL_RESULT_PROBE_BYTES + 16)
        );
        let mut out = Vec::new();
        let max_line_buf_len;
        {
            let mut writer = StreamingExcludedToolResultWriter::new(&mut out);
            for chunk in expected.as_bytes().chunks(13_000) {
                writer.write_all(chunk).await.unwrap();
            }
            max_line_buf_len = writer.max_line_buf_len;
            writer.finish(&stop).await.unwrap();
        }
        assert!(
            max_line_buf_len <= EXCLUDED_TOOL_RESULT_LINE_FLUSH_BYTES + MAX_RECALL_MARKER_LEN,
            "line_buf grew unboundedly: {max_line_buf_len}"
        );
        assert_eq!(String::from_utf8(out).expect("valid UTF-8"), expected);
    }
}
