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

use super::send::NativeMutation;
use super::*;
use crate::service;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use maka_agent_facts::{
    attachment::StorageRef,
    durable::{RunId, Terminal},
    history::HistoryRowAddress,
    message::MessageOrigin,
    read::ResourceAddress,
    room::{
        RoomActor, RoomAuthor, RoomDeliveryState, RoomMember, RoomMessage as FactRoomMessage,
        RoomPosition,
    },
    session::ForkPosition,
};
use maka_agent_ports::session::history as wire;
use maka_capabilities::call::Scope;
use maka_plugin_core::operation::RecoveryRef;

#[derive(Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
enum OpaqueSessionCursor {
    AgentBefore {
        through: Option<u64>,
        cursor: wire::Cursor,
        #[serde(default)]
        raw: bool,
        #[serde(default)]
        include_thinking: bool,
    },
    AgentAfter {
        through: Option<u64>,
        cursor: wire::Cursor,
        #[serde(default)]
        raw: bool,
        #[serde(default)]
        include_thinking: bool,
    },
    RoomBefore {
        through: u64,
        message_id: String,
    },
    RoomAfter {
        through: u64,
        message_id: String,
    },
}

fn encode_cursor(token: &OpaqueSessionCursor) -> Option<String> {
    let bytes = serde_json::to_vec(token).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_cursor(encoded: &str) -> Result<OpaqueSessionCursor, String> {
    let bytes = URL_SAFE_NO_PAD.decode(encoded.trim()).map_err(|_| {
        "Invalid SessionRead cursor; pass beforeCursor or afterCursor unchanged from a previous SessionRead response".to_owned()
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        "Invalid SessionRead cursor; pass beforeCursor or afterCursor unchanged from a previous SessionRead response".to_owned()
    })
}

fn enum_snake<T: serde::Serialize>(val: &T) -> String {
    serde_json::to_value(val)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

pub(crate) fn humanize_agent_error(err: String) -> String {
    match err.as_str() {
        "agent_session_unavailable" => {
            "Session or Room was not found or is archived; check the ID with SessionList".into()
        }
        "agent_room_message_required" => {
            "mentions and replyTo are only valid when sessionId is a Room; omit them when sending to an Agent conversation".into()
        }
        "agent_room_has_no_backend" => {
            "Target sessionId is a Room; Rooms hold shared messages and do not execute a model backend directly".into()
        }
        "agent_room_reply_unavailable" => {
            "replyTo messageId was not found in the target Room; read recent Room messages first".into()
        }
        "agent_room_expected_run_unsupported" => {
            "expectedRunId is only valid for Agent conversations, not Rooms".into()
        }
        "agent_room_self_mention" => {
            "An Agent session cannot mention itself in a Room".into()
        }
        "agent_room_hop_limit_reached" => {
            "Room reached the consecutive Agent-to-Agent mention limit; waiting for human input before waking more Agents".into()
        }
        "agent_room_reply_tool_unavailable" => {
            "Target Agent session does not have SessionSend enabled and cannot reply in a Room".into()
        }
        "agent_message_invalid" => {
            "Message must include non-empty text or at least one valid attachment".into()
        }
        "agent_cursor_invalid" | "invalid history read" => {
            "Invalid history cursor or position; omit cursor to read from tail/start, or pass beforeCursor/afterCursor unchanged".into()
        }
        _ => err,
    }
}

fn tool_result_path(session_id: &str, position: &HistoryRowAddress) -> Option<String> {
    match position {
        HistoryRowAddress::Live { fact, .. } => ResourceAddress::SessionToolResult {
            session_id: session_id.to_owned(),
            event_id: fact.to_string(),
        }
        .canonical_path()
        .ok(),
        HistoryRowAddress::Imported { .. } => ResourceAddress::SessionImportedToolResult {
            session_id: session_id.to_owned(),
            address: position.clone(),
        }
        .canonical_path()
        .ok(),
        HistoryRowAddress::Snapshot { .. } => None,
    }
}

const MAX_REPLY_PREVIEW_CHARS: usize = 160;

fn preview_text(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            if count + 1 >= MAX_REPLY_PREVIEW_CHARS {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= MAX_REPLY_PREVIEW_CHARS {
                truncated = true;
                break;
            }
            out.push(ch);
            count += 1;
        }
        if truncated {
            break;
        }
    }
    if out.is_empty() {
        return None;
    }
    if truncated {
        while out.chars().count() >= MAX_REPLY_PREVIEW_CHARS {
            out.pop();
        }
        let trimmed_len = out.trim_end().len();
        out.truncate(trimmed_len);
        out.push('…');
    }
    Some(out)
}

fn covers_complete_final_entry_for_turn(entries: &[AgentTranscriptEntry], turn_id: &str) -> bool {
    let Some(last) = entries.last() else {
        return false;
    };
    if last.turn_id.as_deref() != Some(turn_id) {
        return false;
    }
    let Some(last_offset) = last.offset else {
        return true;
    };
    let Some(total_bytes) = last.total_bytes else {
        return last_offset == 0;
    };
    if last_offset.saturating_add(last.text.len() as u64) != total_bytes {
        return false;
    }
    let mut expected_offset = last_offset;
    let mut idx = entries.len().saturating_sub(1);
    while expected_offset > 0 {
        let Some(prev_idx) = idx.checked_sub(1) else {
            return false;
        };
        let prev = &entries[prev_idx];
        if prev.role != last.role
            || prev.turn_id != last.turn_id
            || prev.message_id != last.message_id
            || prev.total_bytes != Some(total_bytes)
        {
            return false;
        }
        let Some(prev_offset) = prev.offset else {
            return false;
        };
        if prev_offset.saturating_add(prev.text.len() as u64) != expected_offset {
            return false;
        }
        expected_offset = prev_offset;
        idx = prev_idx;
    }
    true
}

fn chunk_to_entry(
    session_id: &str,
    chunk: HistoryChunk,
    include_byte_bounds: bool,
    include_thinking: bool,
) -> Option<AgentTranscriptEntry> {
    let sliced =
        include_byte_bounds || chunk.offset > 0 || chunk.total_bytes > chunk.text.len() as u64;
    let offset = sliced.then_some(chunk.offset);
    let total_bytes = sliced.then_some(chunk.total_bytes);
    match chunk.role {
        wire::Role::User => Some(AgentTranscriptEntry {
            role: "user".into(),
            turn_id: chunk.turn_id,
            message_id: chunk.message_id,
            tool_name: None,
            status: None,
            result_path: None,
            offset,
            total_bytes,
            source_citation: false,
            attachments: chunk
                .attachments
                .into_iter()
                .map(|att| SessionAttachmentEntry {
                    name: att.name,
                    mime_type: att.mime_type,
                    bytes: att.bytes,
                    kind: att.kind,
                    resource_path: None,
                })
                .collect(),
            text: chunk.text,
        }),
        wire::Role::Assistant => {
            let role = if chunk.field == wire::HistoryField::Thinking {
                if !include_thinking || chunk.text.is_empty() {
                    return None;
                }
                "thinking"
            } else {
                "assistant"
            };
            Some(AgentTranscriptEntry {
                role: role.into(),
                turn_id: chunk.turn_id,
                message_id: chunk.message_id,
                tool_name: None,
                status: None,
                result_path: None,
                offset,
                total_bytes,
                source_citation: chunk.source_citation,
                attachments: Vec::new(),
                text: chunk.text,
            })
        }
        wire::Role::Failure => {
            if chunk.text.is_empty() {
                None
            } else {
                Some(AgentTranscriptEntry {
                    role: "failure".into(),
                    turn_id: chunk.turn_id,
                    message_id: chunk.message_id,
                    tool_name: None,
                    status: None,
                    result_path: None,
                    offset,
                    total_bytes,
                    source_citation: false,
                    attachments: Vec::new(),
                    text: chunk.text,
                })
            }
        }
        wire::Role::Compaction => {
            if chunk.text.is_empty() {
                None
            } else {
                Some(AgentTranscriptEntry {
                    role: "compaction".into(),
                    turn_id: chunk.turn_id,
                    message_id: chunk.message_id,
                    tool_name: None,
                    status: None,
                    result_path: None,
                    offset,
                    total_bytes,
                    source_citation: false,
                    attachments: Vec::new(),
                    text: chunk.text,
                })
            }
        }
        wire::Role::ToolCall => {
            let Some(tool) = chunk.tool else {
                return (!chunk.text.is_empty()).then(|| AgentTranscriptEntry {
                    role: "tool".into(),
                    turn_id: chunk.turn_id,
                    message_id: chunk.message_id,
                    tool_name: None,
                    status: None,
                    result_path: None,
                    offset,
                    total_bytes,
                    source_citation: false,
                    attachments: Vec::new(),
                    text: chunk.text,
                });
            };
            let call = tool.call.as_ref();
            if call.is_some_and(|c| !c.ancestor_tool_use_ids.is_empty()) && chunk.text.is_empty() {
                return None;
            }
            let (status, result_path) = match tool.result.as_ref() {
                Some(res) => {
                    let st = if res.is_error {
                        "error".to_owned()
                    } else {
                        enum_snake(&res.settlement)
                    };
                    (Some(st), tool_result_path(session_id, &res.position))
                }
                None => (
                    Some(
                        if call.is_some_and(|c| c.pending) {
                            "running"
                        } else {
                            "pending"
                        }
                        .into(),
                    ),
                    None,
                ),
            };
            let name = call
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "tool".into());
            let title = call
                .and_then(|c| c.title.as_ref())
                .map(|t| t.fallback.as_str())
                .unwrap_or("");
            let summary_text = if !chunk.text.is_empty() {
                chunk.text
            } else if !title.is_empty() {
                title.to_owned()
            } else {
                name.clone()
            };
            Some(AgentTranscriptEntry {
                role: "tool".into(),
                turn_id: chunk.turn_id,
                message_id: chunk.message_id,
                tool_name: Some(name),
                status,
                result_path,
                offset,
                total_bytes,
                source_citation: false,
                attachments: Vec::new(),
                text: summary_text,
            })
        }
        wire::Role::ToolResult => {
            if chunk.text.is_empty() {
                None
            } else {
                let tool_name = chunk
                    .tool
                    .as_ref()
                    .and_then(|t| t.call.as_ref())
                    .map(|c| c.name.clone());
                let result_path = tool_result_path(session_id, &chunk.position);
                Some(AgentTranscriptEntry {
                    role: "tool_result".into(),
                    turn_id: chunk.turn_id,
                    message_id: chunk.message_id,
                    tool_name,
                    status: None,
                    result_path,
                    offset,
                    total_bytes,
                    source_citation: false,
                    attachments: Vec::new(),
                    text: chunk.text,
                })
            }
        }
        _ => None,
    }
}

impl Owner {
    fn resolve_caller_or_target(
        &self,
        explicit: Option<String>,
        scope: &Scope,
    ) -> Result<String, String> {
        match explicit.filter(|id| !id.trim().is_empty()) {
            Some(id) => Ok(id),
            None => scope
                .identity
                .agent()
                .map(|exec| exec.session_id.clone())
                .ok_or_else(|| {
                    "sessionId is required when calling outside an Agent session".into()
                }),
        }
    }

    pub async fn session_list_tool(
        self: &Arc<Self>,
        mut input: SessionListInput,
        scope: &Scope,
    ) -> Result<SessionListOutput, String> {
        if let Some(target) = input.root_id.take() {
            cross_root::validate_id(&target)?;
            if target != self.data_source.state_domain {
                return self.list_remote_sessions(input, target).await;
            }
        }
        self.session_list_local(input, scope, false, true).await
    }

    pub(super) async fn session_list_local(
        self: &Arc<Self>,
        input: SessionListInput,
        scope: &Scope,
        exclude_incognito: bool,
        include_peers: bool,
    ) -> Result<SessionListOutput, String> {
        let limit = input.limit.unwrap_or(25).clamp(1, 100);
        let (list_scope, only_archived, include_archived) = match input.scope {
            SessionToolScope::All => (SessionListScope::All, false, false),
            SessionToolScope::Archived => (SessionListScope::All, true, true),
            SessionToolScope::Children => {
                let parent = self.resolve_caller_or_target(input.parent_session_id, scope)?;
                (
                    SessionListScope::Children { session_id: parent },
                    false,
                    false,
                )
            }
        };
        let mut exclusive_after = input
            .cursor
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());
        let query_lower = input
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_lowercase);
        let ws_filter = input
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|w| !w.is_empty());

        let mut matched = Vec::with_capacity(limit);
        let mut next_cursor = None;
        let mut pages_scanned = 0usize;

        let joined_after = exclusive_after
            .as_deref()
            .and_then(|c| c.strip_prefix("joined:"))
            .map(str::to_owned);
        while joined_after.is_none() && matched.len() < limit && pages_scanned < 16 {
            pages_scanned += 1;
            let position = match &exclusive_after {
                Some(cursor) => SessionPosition::At {
                    cursor: cursor.clone(),
                },
                None => SessionPosition::Start,
            };
            let page = service::catalog_page_for_tool(
                self,
                &List {
                    kind: input.kind,
                    filter: if only_archived {
                        SessionFilter::Archived
                    } else {
                        SessionFilter::All
                    },
                    include_archived,
                    roots_only: false,
                    exclude_scheduled: false,
                    position,
                    scope: list_scope.clone(),
                    title_query: String::new(),
                },
                exclude_incognito,
                &scope.cancellation,
            )
            .await
            .map_err(humanize_agent_error)?;

            let page_after = page.after;
            let items = page.sessions;
            let mut progressed = false;
            for (idx, session) in items.iter().enumerate() {
                if exclusive_after.as_deref() == Some(session.id.as_str()) {
                    exclusive_after = None;
                    continue;
                }
                progressed = true;
                if exclude_incognito && session.incognito {
                    continue;
                }
                if let Some(expected_activity) = &input.activity
                    && !matches!(
                        (&session.activity, expected_activity),
                        (SessionActivity::Idle, SessionActivity::Idle)
                            | (SessionActivity::Working, SessionActivity::Working)
                            | (SessionActivity::Waiting, SessionActivity::Waiting)
                    )
                {
                    continue;
                }
                if let Some(ws) = ws_filter
                    && session.workspace.path != ws
                    && session
                        .workspace
                        .worktree
                        .as_ref()
                        .is_none_or(|wt| wt.directory() != std::path::Path::new(ws))
                {
                    continue;
                }
                if let Some(q) = &query_lower {
                    let in_title = session.title.to_lowercase().contains(q);
                    let in_ws = session.workspace.path.to_lowercase().contains(q);
                    if !in_title && !in_ws {
                        continue;
                    }
                }
                matched.push(SessionSummary::from(session.clone()));
                if matched.len() == limit {
                    let has_more = idx + 1 < items.len() || page_after.is_some();
                    next_cursor = has_more.then(|| session.id.clone());
                    break;
                }
            }
            if matched.len() == limit {
                break;
            }
            if !progressed {
                next_cursor = None;
                break;
            }
            match page_after {
                Some(after_id) => {
                    exclusive_after = Some(after_id.clone());
                    next_cursor = Some(after_id);
                }
                None => {
                    next_cursor = None;
                    break;
                }
            }
        }

        if !exclude_incognito
            && next_cursor.is_none()
            && matches!(input.kind, Some(SessionKind::Room))
            && matches!(input.scope, SessionToolScope::All)
            && ws_filter.is_none()
            && matches!(input.activity, None | Some(SessionActivity::Idle))
        {
            let remaining = limit - matched.len();
            let after = joined_after.unwrap_or_default();
            let rooms = self
                .message_writer(scope)?
                .query(maka_agent_state::room::guest::Bindings::Page {
                    after: after.clone(),
                    limit: remaining + 1,
                    query: query_lower,
                    session: scope.identity.agent().map(|exec| exec.session_id.clone()),
                })
                .await
                .map_err(|e| e.to_string())?;
            if rooms.len() > remaining {
                next_cursor = Some(format!(
                    "joined:{}",
                    rooms[..remaining].last().map_or(after.as_str(), |r| &r.id)
                ));
            }
            matched.extend(rooms.iter().take(remaining).map(joined_rooms::summary));
        }
        let peers = if include_peers {
            self.root_router
                .as_ref()
                .map(|router| {
                    router
                        .peers()
                        .into_iter()
                        .map(|peer| RemotePeerSummary {
                            root_id: peer.root_id,
                            name: peer.name,
                            online: peer.online,
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(SessionListOutput {
            sessions: matched,
            next_cursor,
            peers,
        })
    }

    async fn session_run_overview_with_terminal(
        &self,
        session_id: &str,
        observed_run: Option<&crate::contract::Run>,
        observed_latest_run_id: Option<RunId>,
        scope: &Scope,
    ) -> Result<Option<(SessionRunOverview, Option<(RunId, String)>)>, String> {
        let latest = match observed_run {
            Some(active) => Some(active.run_id),
            None => observed_latest_run_id,
        };
        let view = if let Some(id) = latest {
            self.session_run(session_id, id).await.ok().flatten()
        } else {
            None
        };
        // The Run can finish between the observation and the detail read.
        if let Some(active) =
            observed_run.filter(|_| view.as_ref().is_none_or(|v| v.terminal.is_none()))
        {
            let blockers = view
                .iter()
                .flat_map(|v| v.blockers.values())
                .filter(|b| b.decision.is_none() && b.resolved_by.is_none())
                .map(|b| format!("{:?}", b.reason))
                .collect();
            let artifacts = self.run_produced_artifacts(session_id, active.run_id).await;
            return Ok(Some((
                SessionRunOverview {
                    run_id: active.run_id,
                    state: enum_snake(&active.state),
                    stopped: view.as_ref().is_some_and(|v| v.stopped),
                    error: None,
                    reply_preview: None,
                    blockers,
                    artifacts,
                },
                None,
            )));
        }
        let Some(view) = view else {
            return Ok(None);
        };

        let latest_id = view.run;
        // Never treat a run that was still active in the original observation as claimable.
        let terminal_run = (observed_run.is_none() && observed_latest_run_id == Some(latest_id))
            .then(|| {
                view.terminal
                    .as_ref()
                    .map(|_| (latest_id, view.spec.turn_id.clone()))
            })
            .flatten();
        let state = match &view.terminal {
            Some(term) => enum_snake(term),
            None if view.stopped => "stopped".into(),
            None => "running".into(),
        };
        let failure = match self.execution_for_reader(&view, scope).await?.state {
            ExecutionState::Failed { reason } => reason,
            _ => view.recovery_failure().cloned(),
        };
        let mut error = failure.as_ref().and_then(|f| {
            serde_json::to_value(f).ok().and_then(|v| {
                v.get("diagnostic")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        });
        let reply_preview = match &view.terminal {
            Some(Terminal::Completed) => self
                .run_result(session_id, latest_id, &Terminal::Completed)
                .await?
                .reply
                .and_then(|reply| preview_text(&reply)),
            Some(Terminal::Failed) => {
                if error.is_none() {
                    error = self
                        .run_result(session_id, latest_id, &Terminal::Failed)
                        .await?
                        .failure;
                }
                None
            }
            _ => None,
        };
        if error.is_none() {
            error = failure.as_ref().and_then(|f| serde_json::to_string(f).ok());
        }
        let artifacts = self.run_produced_artifacts(session_id, latest_id).await;
        Ok(Some((
            SessionRunOverview {
                run_id: latest_id,
                state,
                stopped: view.stopped,
                error,
                reply_preview,
                blockers: Vec::new(),
                artifacts,
            },
            terminal_run,
        )))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keeps Agent transcript pagination off session_read_tool's stack frame"
    )]
    async fn read_agent_transcript(
        self: &Arc<Self>,
        session_id: &str,
        observed_through: u64,
        row: Option<SessionRowLookup>,
        cursor: Option<&str>,
        view: SessionTranscriptView,
        position: Option<SessionWindowPosition>,
        scope: &Scope,
    ) -> Result<Option<SessionTranscript>, String> {
        let (through, pos, hist_view, is_raw, include_thinking) = if let Some(row) = row {
            let inc_thinking = row.field == wire::HistoryField::Thinking;
            (
                Some(row.through.unwrap_or(observed_through)),
                wire::Position::Row {
                    position: row.position,
                    field: row.field,
                },
                wire::HistoryView::Text,
                true,
                inc_thinking,
            )
        } else if let Some(cur) = cursor {
            let explicit_raw = matches!(view, SessionTranscriptView::Raw);
            match decode_cursor(cur)? {
                OpaqueSessionCursor::AgentBefore {
                    through,
                    cursor,
                    raw,
                    include_thinking,
                } => {
                    let use_raw = raw || explicit_raw;
                    let view = if use_raw {
                        wire::HistoryView::Text
                    } else {
                        wire::HistoryView::Conversation
                    };
                    (
                        through,
                        wire::Position::Before { cursor },
                        view,
                        use_raw,
                        include_thinking,
                    )
                }
                OpaqueSessionCursor::AgentAfter {
                    through,
                    cursor,
                    raw,
                    include_thinking,
                } => {
                    let use_raw = raw || explicit_raw;
                    let view = if use_raw {
                        wire::HistoryView::Text
                    } else {
                        wire::HistoryView::Conversation
                    };
                    (
                        through,
                        wire::Position::After { cursor },
                        view,
                        use_raw,
                        include_thinking,
                    )
                }
                _ => return Err("Cursor belongs to a Room, not an Agent session".into()),
            }
        } else {
            let use_raw = matches!(view, SessionTranscriptView::Raw);
            let view = if use_raw {
                wire::HistoryView::Text
            } else {
                wire::HistoryView::Conversation
            };
            let p = match position.unwrap_or(SessionWindowPosition::Tail) {
                SessionWindowPosition::Tail => wire::Position::Tail,
                SessionWindowPosition::Start => wire::Position::Start,
            };
            (None, p, view, use_raw, false)
        };

        // Isolate deep history projection on a fresh Tokio worker stack so
        // debug builds never overflow the 2 MiB thread stack underneath SessionRead.
        let owner = Arc::clone(self);
        let task_scope = scope.clone();
        let req = History {
            session_id: session_id.to_owned(),
            through,
            position: pos,
            include_thinking,
            view: hist_view,
            thought: None,
            work_through: None,
        };
        let handle =
            tokio::spawn(
                async move { crate::service::history::read(&owner, &task_scope, req).await },
            );
        struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);
        impl<T> Drop for AbortOnDrop<T> {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let mut guard = AbortOnDrop(handle);
        let page = (&mut guard.0)
            .await
            .map_err(|_| "agent_history_read_failed".to_owned())?
            .map_err(humanize_agent_error)?;

        Ok(match page {
            HistoryPage::Ready {
                through,
                chunks,
                before,
                after,
                ..
            } => {
                let before_cursor = before.and_then(|cursor| {
                    encode_cursor(&OpaqueSessionCursor::AgentBefore {
                        through,
                        cursor,
                        raw: is_raw,
                        include_thinking,
                    })
                });
                let after_cursor = after.and_then(|cursor| {
                    encode_cursor(&OpaqueSessionCursor::AgentAfter {
                        through,
                        cursor,
                        raw: is_raw,
                        include_thinking,
                    })
                });
                let items = chunks
                    .into_iter()
                    .filter_map(|c| chunk_to_entry(session_id, c, is_raw, include_thinking))
                    .collect();
                Some(SessionTranscript::Agent {
                    items,
                    before_cursor,
                    after_cursor,
                })
            }
            HistoryPage::Room { .. } => None,
        })
    }

    async fn run_produced_artifacts(
        &self,
        session_id: &str,
        run_id: RunId,
    ) -> Vec<SessionAttachmentEntry> {
        self.durable
            .artifacts()
            .list_produced_for_run(
                maka_agent_state::artifacts::SessionScope {
                    owner: self.run_owner(),
                    session: session_id.to_owned(),
                },
                run_id,
            )
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|artifact| {
                let mime_type = artifact
                    .mime_type
                    .unwrap_or_else(|| "application/octet-stream".into());
                let kind = maka_agent_facts::attachment::AttachmentKind::from_metadata(
                    &mime_type,
                    &artifact.name,
                );
                let resource_path = ResourceAddress::SessionAttachment {
                    session_id: session_id.to_owned(),
                    attachment_id: artifact.id,
                }
                .canonical_path()
                .ok();
                SessionAttachmentEntry {
                    name: artifact.name,
                    mime_type,
                    bytes: artifact.size_bytes,
                    kind,
                    resource_path,
                }
            })
            .collect()
    }

    pub async fn session_read_tool(
        self: &Arc<Self>,
        input: SessionReadInput,
        scope: &Scope,
    ) -> Result<SessionReadOutput, String> {
        let cursor = input.cursor.filter(|c| !c.trim().is_empty());
        let message_id = input.message_id.filter(|m| !m.trim().is_empty());
        let search_query = input
            .search_query
            .map(|q| q.trim().to_owned())
            .filter(|q| !q.is_empty());
        let locator_count = u8::from(input.position.is_some())
            + u8::from(cursor.is_some())
            + u8::from(message_id.is_some())
            + u8::from(search_query.is_some())
            + u8::from(input.row.is_some());
        if locator_count > 1 {
            return Err(
                "Specify at most one of position, cursor, messageId, searchQuery, or row in SessionRead".into(),
            );
        }
        if input.anchor.is_some() && message_id.is_none() {
            return Err("anchor requires messageId in SessionRead".into());
        }

        let session_id = self.resolve_caller_or_target(input.session_id, scope)?;
        let session_id = session_id
            .strip_prefix("maka://session/")
            .unwrap_or(&session_id);
        let (root, session_id) = cross_root::session_target(None, session_id)?;
        if let Some(root) = root
            && root != self.data_source.state_domain
        {
            use maka_agent_state::room::projection::RoomRequest;
            if input.row.is_some() {
                return Err("row is only valid for Agent conversations".into());
            }
            let binding = self
                .joined(&root, &session_id, scope)
                .await?
                .ok_or("Room not joined")?;
            let request = if let Some(query) = search_query {
                RoomRequest::Search { query, limit: 32 }
            } else {
                let (through, position) =
                    room_position(cursor.as_deref(), message_id, input.anchor, input.position)?;
                RoomRequest::Page {
                    position,
                    through,
                    limit: 48,
                }
            };
            return self
                .read_joined(
                    binding,
                    request,
                    matches!(input.view, SessionTranscriptView::StatusOnly),
                )
                .await;
        }
        let observed = service::history_observation_for_tool(
            self,
            scope,
            SessionRead {
                session_id: session_id.clone(),
            },
        )
        .await
        .map_err(humanize_agent_error)?;

        let is_room = matches!(observed.session.kind, SessionKind::Room);
        if is_room && input.row.is_some() {
            return Err(
                "row is only valid for Agent conversations, not Rooms; use messageId, searchQuery, or cursor for Rooms".into(),
            );
        }
        if !is_room && (message_id.is_some() || input.anchor.is_some() || search_query.is_some()) {
            return Err(
                "messageId, anchor, and searchQuery are only valid for Rooms; use position, cursor, or row for Agent conversations".into(),
            );
        }

        let summary = SessionSummary::from(observed.session);

        let mut run_overview = None;
        let mut terminal_run = None;
        let mut live_output_preview = None;
        if !is_room {
            if let Some(active_run) = &observed.run
                && let Ok(Some(work)) = self.durable.work(active_run.run_id, 0, 2048).await
                && !work.answer.text.is_empty()
            {
                let mut preview: String = work.answer.text.chars().take(800).collect();
                if work.answer.next.is_some() || work.answer.text.chars().count() > 800 {
                    preview.push('…');
                }
                live_output_preview = Some(preview);
            }
            if let Some((overview, terminal)) = Box::pin(self.session_run_overview_with_terminal(
                &session_id,
                observed.run.as_ref(),
                observed.latest_run_id,
                scope,
            ))
            .await?
            {
                run_overview = Some(overview);
                terminal_run = terminal;
            }
        }

        let mut pending_interactions = Vec::new();
        if !is_room
            && self
                .require_interaction_access(scope, &session_id)
                .await
                .is_ok()
            && let Ok(pending) = self.pending_interactions(&session_id).await
        {
            for item in pending.entries {
                if let Ok(record) = self.interaction(&session_id, &item.request_id).await {
                    pending_interactions.push(record);
                }
            }
        }

        let mut queued_messages = Vec::new();
        let mut queue_revision = None;
        if !is_room && let Ok(q) = self.queue(&session_id).await {
            let caller_id = scope.identity.agent().map(|e| e.session_id.as_str());
            queue_revision = Some(q.revision);
            for entry in q.entries {
                let editable = match caller_id {
                    None => true,
                    Some(cid) => matches!(
                        &entry.origin,
                        Some(MessageOrigin::Session { execution, .. }) if execution.session_id == cid
                    ),
                };
                queued_messages.push(QueuedMessageOverview {
                    message_id: entry.message_id,
                    text: entry.preview,
                    editable_by_caller: editable,
                });
            }
        }

        let room_state = if is_room {
            self.rooms()?
                .state(&session_id)
                .await
                .map_err(|e| humanize_agent_error(e.to_string()))
                .ok()
        } else {
            None
        };
        let room_overview = room_state.as_ref().map(|st| RoomOverview {
            topic: st.topic.clone(),
            members: st.members.clone(),
            pinned_message_ids: st.pinned.iter().map(|m| m.id.clone()).collect(),
        });

        let requested_tail = !is_room
            && !matches!(input.view, SessionTranscriptView::StatusOnly)
            && cursor.is_none()
            && input.row.is_none()
            && matches!(input.position, None | Some(SessionWindowPosition::Tail));

        let transcript = if matches!(input.view, SessionTranscriptView::StatusOnly) {
            None
        } else if is_room {
            let rooms = self.rooms()?;
            if let Some(query) = search_query {
                let page = rooms
                    .search(&session_id, query, 32, None)
                    .await
                    .map_err(|e| humanize_agent_error(e.to_string()))?;
                let names = participant_name_map(
                    room_state
                        .as_ref()
                        .map(|s| s.members.as_slice())
                        .unwrap_or(&[]),
                    room_state
                        .as_ref()
                        .and_then(|s| s.owner_display_name.as_deref()),
                );
                let items = page
                    .items
                    .into_iter()
                    .map(|m| fact_to_room_post_entry(m.message, &names))
                    .collect();
                Some(SessionTranscript::Room {
                    items,
                    before_cursor: None,
                    after_cursor: None,
                })
            } else {
                let (through, pos) =
                    room_position(cursor.as_deref(), message_id, input.anchor, input.position)?;
                let page = rooms
                    .page(session_id.clone(), through, pos, 48)
                    .await
                    .map_err(|e| humanize_agent_error(e.to_string()))?;
                let mut names = participant_name_map(
                    &page.participants,
                    room_state
                        .as_ref()
                        .and_then(|s| s.owner_display_name.as_deref()),
                );
                if let Some(st) = room_state.as_ref() {
                    names.extend(participant_name_map(
                        &st.members,
                        st.owner_display_name.as_deref(),
                    ));
                }
                let items = page
                    .items
                    .into_iter()
                    .map(|m| fact_to_room_post_entry(m, &names))
                    .collect();
                Some(room_transcript(
                    items,
                    page.through,
                    page.before,
                    page.after,
                ))
            }
        } else {
            Box::pin(self.read_agent_transcript(
                &session_id,
                observed.through,
                input.row,
                cursor.as_deref(),
                input.view,
                input.position,
                scope,
            ))
            .await?
        };

        if requested_tail
            && let Some(caller) = scope.identity.agent()
            && let Some((run, turn_id)) = terminal_run
            && matches!(
                &transcript,
                Some(SessionTranscript::Agent {
                    items,
                    after_cursor: None,
                    ..
                }) if covers_complete_final_entry_for_turn(items, &turn_id)
            )
        {
            self.claim_completion_on_session_read(&session_id, caller, run)
                .await
                .map_err(humanize_agent_error)?;
        }

        let system_prompt = if !is_room && summary.has_system_prompt {
            self.system_prompt(SessionRead {
                session_id: session_id.clone(),
            })
            .await
            .ok()
            .and_then(|value| value.prompt)
        } else {
            None
        };

        Ok(SessionReadOutput {
            session: summary,
            system_prompt,
            run: run_overview,
            pending_interactions,
            queued_messages,
            queue_revision,
            live_output_preview,
            room: room_overview,
            transcript,
        })
    }

    pub async fn render_session_markdown(
        self: &Arc<Self>,
        session_id: &str,
        through: Option<u64>,
        before: Option<&str>,
        qualify_root: Option<&str>,
        scope: &Scope,
    ) -> Result<(String, Option<u64>), String> {
        let rendered = self
            .render_session_markdown_inner(session_id, through, before, qualify_root, scope)
            .await?;
        Ok((rendered.markdown, rendered.through))
    }

    pub async fn render_session_resource_snapshot(
        self: &Arc<Self>,
        session_id: &str,
        through: Option<u64>,
        before: Option<&str>,
        scope: &Scope,
    ) -> Result<maka_agent_authority::computer::RenderedSessionResource, String> {
        self.render_session_markdown_inner(session_id, through, before, None, scope)
            .await
    }

    async fn render_session_markdown_inner(
        self: &Arc<Self>,
        session_id: &str,
        through: Option<u64>,
        before: Option<&str>,
        qualify_root: Option<&str>,
        scope: &Scope,
    ) -> Result<maka_agent_authority::computer::RenderedSessionResource, String> {
        let observed = service::history_observation_for_tool(
            self,
            scope,
            SessionRead {
                session_id: session_id.to_owned(),
            },
        )
        .await
        .map_err(humanize_agent_error)?;
        self.render_session_markdown_for_observation(
            session_id,
            observed,
            through,
            before,
            qualify_root,
            scope,
        )
        .await
    }

    pub(super) async fn render_session_markdown_for_observation(
        self: &Arc<Self>,
        session_id: &str,
        observed: crate::contract::Observation,
        through: Option<u64>,
        before: Option<&str>,
        qualify_root: Option<&str>,
        scope: &Scope,
    ) -> Result<maka_agent_authority::computer::RenderedSessionResource, String> {
        let pinned_through = through.unwrap_or(observed.through);
        let summary = SessionSummary::from(observed.session);
        let mut terminal_run = None;
        let mut out = String::new();
        let session_uri =
            qualify_resource_uri(&format!("maka://session/{}", summary.id), qualify_root);

        match summary.kind {
            SessionKind::Room => {
                out.push_str(&format!(
                    "# Room: {} ({session_uri})\nWorkspace: {}\n",
                    summary.title, summary.workspace_path
                ));
                let rooms = self.rooms()?;
                let room_state = rooms.state(session_id).await.ok();
                if let Some(state) = room_state.as_ref() {
                    if !state.topic.is_empty() {
                        out.push_str(&format!("Topic: {}\n", state.topic));
                    }
                    if let Some(owner_name) = state.owner_display_name.as_deref() {
                        out.push_str(&format!("Room owner: {owner_name}\n"));
                    }
                    if !state.members.is_empty() {
                        let roster: Vec<String> = state
                            .members
                            .iter()
                            .filter(|m| !m.unavailable)
                            .map(|m| {
                                let mut s = match &m.root_id {
                                    Some(root_id) => {
                                        let label = m
                                            .root_name
                                            .as_deref()
                                            .map(|n| format!("{n} · {}", m.title))
                                            .unwrap_or_else(|| m.title.clone());
                                        format!(
                                            "{label} (maka://root/{root_id}/session/{})",
                                            m.session_id
                                        )
                                    }
                                    None => format!(
                                        "{} ({})",
                                        m.title,
                                        qualify_resource_uri(
                                            &format!("maka://session/{}", m.session_id),
                                            qualify_root
                                        )
                                    ),
                                };
                                if let Some(role) = &m.role_name {
                                    s.push_str(&format!(" [role: {role}]"));
                                }
                                let act = enum_snake(&m.activity);
                                if act != "idle" {
                                    s.push_str(&format!(" [{act}]"));
                                }
                                s
                            })
                            .collect();
                        if !roster.is_empty() {
                            out.push_str(&format!("Participants: {}\n", roster.join(", ")));
                        }
                    }
                    if !state.pinned.is_empty() {
                        out.push_str("\n## Pinned\n");
                        for pin in &state.pinned {
                            let preview: String = pin.content.text.chars().take(200).collect();
                            out.push_str(&format!(
                                "- [{} · #{}] {}\n",
                                pin.id, pin.sequence, preview
                            ));
                        }
                    }
                }
                out.push('\n');

                let position = match before {
                    Some(message_id) => RoomPosition::Before {
                        message_id: message_id.to_owned(),
                    },
                    None => RoomPosition::Tail,
                };
                let page = rooms
                    .page(session_id.to_owned(), Some(pinned_through), position, 48)
                    .await
                    .map_err(|e| humanize_agent_error(e.to_string()))?;
                let mut names = participant_name_map(
                    &page.participants,
                    room_state
                        .as_ref()
                        .and_then(|s| s.owner_display_name.as_deref()),
                );
                if let Some(st) = room_state.as_ref() {
                    names.extend(participant_name_map(
                        &st.members,
                        st.owner_display_name.as_deref(),
                    ));
                }
                let entries: Vec<RoomPostEntry> = page
                    .items
                    .into_iter()
                    .map(|m| fact_to_room_post_entry(m, &names))
                    .collect();

                let mut rendered_blocks: Vec<String> = Vec::new();
                let mut budget_used = out.len();
                const TARGET_PAGE_BUDGET: usize = 6_200;
                let mut first_included_idx = entries.len();
                for (idx, post) in entries.iter().enumerate().rev() {
                    let block = format_room_post_markdown(post, &names, qualify_root);
                    if !rendered_blocks.is_empty() && budget_used + block.len() > TARGET_PAGE_BUDGET
                    {
                        break;
                    }
                    budget_used += block.len();
                    rendered_blocks.push(block);
                    first_included_idx = idx;
                }
                rendered_blocks.reverse();

                let older_cursor_mid = if first_included_idx > 0 {
                    entries.get(first_included_idx).map(|p| p.id.clone())
                } else {
                    page.before
                };
                if let Some(mid) = older_cursor_mid {
                    if let Some(root) = qualify_root {
                        let more_uri = ResourceAddress::Session {
                            session_id: session_id.to_owned(),
                            through: Some(pinned_through),
                            before: Some(mid),
                        }
                        .format_qualified(root)
                        .unwrap_or_else(|_| {
                            format!(
                                "maka://root/{root}/session/{session_id}?through={pinned_through}"
                            )
                        });
                        let more_call = serde_json::json!({ "path": more_uri });
                        out.push_str(&format!(
                            "> Earlier Room messages omitted; call Read({more_call}) for older posts.\n\n"
                        ));
                    } else if let Some(cur) = encode_cursor(&OpaqueSessionCursor::RoomBefore {
                        through: pinned_through,
                        message_id: mid,
                    }) {
                        let more_call = serde_json::json!({
                            "sessionId": session_id,
                            "cursor": cur,
                        });
                        out.push_str(&format!(
                            "> Earlier Room messages omitted; call SessionRead({more_call}) for older posts.\n\n"
                        ));
                    }
                }
                if rendered_blocks.is_empty() {
                    out.push_str("(No messages in this Room yet.)\n");
                } else {
                    for block in rendered_blocks {
                        out.push_str(&block);
                    }
                }
            }
            SessionKind::Agent => {
                out.push_str(&format!(
                    "# Conversation: {} ({session_uri})\nWorkspace: {}\n\n",
                    summary.title, summary.workspace_path
                ));
                let mut all_entries: Vec<AgentTranscriptEntry> = Vec::new();
                let mut pos = wire::Position::Tail;
                let mut older_wire_cursor = None;
                let mut effective_through = Some(pinned_through);
                for _ in 0..6 {
                    let page = crate::service::history::read(
                        self,
                        scope,
                        History {
                            session_id: session_id.to_owned(),
                            through: effective_through,
                            position: pos,
                            include_thinking: false,
                            view: wire::HistoryView::Conversation,
                            thought: None,
                            work_through: None,
                        },
                    )
                    .await
                    .map_err(humanize_agent_error)?;
                    let HistoryPage::Ready {
                        through: page_through,
                        chunks,
                        before,
                        ..
                    } = page
                    else {
                        break;
                    };
                    effective_through = page_through.or(effective_through);
                    older_wire_cursor = before;
                    let mut batch: Vec<AgentTranscriptEntry> = chunks
                        .into_iter()
                        .filter_map(|c| chunk_to_entry(session_id, c, false, false))
                        .collect();
                    batch.extend(all_entries);
                    all_entries = batch;
                    let Some(cursor) = older_wire_cursor.clone() else {
                        break;
                    };
                    pos = wire::Position::Before { cursor };
                }
                if let Some(cursor) = older_wire_cursor {
                    if qualify_root.is_some() {
                        out.push_str(
                            "> Earlier turns omitted on this remote Conversation (showing the most recent pages).\n\n",
                        );
                    } else if let Some(cur) = encode_cursor(&OpaqueSessionCursor::AgentBefore {
                        through: effective_through,
                        cursor,
                        raw: false,
                        include_thinking: false,
                    }) {
                        let more_call = serde_json::json!({
                            "sessionId": session_id,
                            "cursor": cur,
                        });
                        out.push_str(&format!(
                            "> Earlier turns omitted; call SessionRead({more_call}) for older turns.\n\n"
                        ));
                    }
                }
                if qualify_root.is_none()
                    && before.is_none()
                    && pinned_through >= observed.through
                    && scope
                        .identity
                        .agent()
                        .is_some_and(|caller| caller.session_id != session_id)
                    && let Some((_, Some((run, turn_id)))) =
                        Box::pin(self.session_run_overview_with_terminal(
                            session_id,
                            observed.run.as_ref(),
                            observed.latest_run_id,
                            scope,
                        ))
                        .await?
                    && covers_complete_final_entry_for_turn(&all_entries, &turn_id)
                {
                    terminal_run = Some(run);
                }
                if all_entries.is_empty() {
                    out.push_str("(No messages in this Conversation yet.)\n");
                } else {
                    for entry in all_entries {
                        match entry.role.as_str() {
                            "user" => {
                                out.push_str("### User\n");
                                out.push_str(&entry.text);
                                if !entry.text.ends_with('\n') {
                                    out.push('\n');
                                }
                                out.push('\n');
                            }
                            "assistant" => {
                                out.push_str("### Assistant\n");
                                out.push_str(&entry.text);
                                if !entry.text.ends_with('\n') {
                                    out.push('\n');
                                }
                                out.push('\n');
                            }
                            "failure" => {
                                out.push_str("### Failure\n");
                                out.push_str(&entry.text);
                                if !entry.text.ends_with('\n') {
                                    out.push('\n');
                                }
                                out.push('\n');
                            }
                            "compaction" => {
                                out.push_str("### Context Summary\n");
                                out.push_str(&entry.text);
                                if !entry.text.ends_with('\n') {
                                    out.push('\n');
                                }
                                out.push('\n');
                            }
                            "tool" => {
                                let name = entry.tool_name.as_deref().unwrap_or("tool");
                                let status = entry
                                    .status
                                    .as_ref()
                                    .map(|status| format!(" · {status}"))
                                    .unwrap_or_default();
                                if let Some(path) = &entry.result_path {
                                    let qualified_path = qualify_resource_uri(path, qualify_root);
                                    out.push_str(&format!(
                                        "- [Tool {name}{status}]: {} (output: {qualified_path})\n",
                                        entry.text
                                    ));
                                } else {
                                    out.push_str(&format!(
                                        "- [Tool {name}{status}]: {}\n",
                                        entry.text
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(maka_agent_authority::computer::RenderedSessionResource {
            markdown: out,
            through: Some(pinned_through),
            terminal_run,
        })
    }

    pub async fn claim_completion_on_resource_read(
        self: &Arc<Self>,
        session_id: &str,
        run: RunId,
        scope: &Scope,
    ) -> Result<(), String> {
        let Some(caller) = scope.identity.agent() else {
            return Ok(());
        };
        if caller.session_id == session_id {
            return Ok(());
        }
        self.claim_completion_on_session_read(session_id, caller, run)
            .await
            .map_err(humanize_agent_error)
    }

    pub async fn session_create_tool(
        self: &Arc<Self>,
        mut input: SessionCreateInput,
        operation: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SessionCreateOutput>, String> {
        if let Some(target) = input.target_root.take() {
            cross_root::validate_id(&target)?;
            if target != self.data_source.state_domain {
                return self.create_remote(input, target, operation, scope).await;
            }
        }
        self.create_session_tool_local(input, operation, scope, None)
            .await
    }

    pub(super) async fn create_session_tool_local(
        self: &Arc<Self>,
        input: SessionCreateInput,
        operation: &RecoveryRef,
        scope: &Scope,
        relay: Option<creation::Relay>,
    ) -> Result<NativeMutation<SessionCreateOutput>, String> {
        if input.work_mode.is_some()
            && (input.fork_from.is_some()
                || matches!(input.kind, Some(SessionKind::Room))
                || scope.identity.agent().is_none())
        {
            return Err("Only Baka can set workMode for a new Agent conversation".into());
        }
        if let Some(fork_source) = input.fork_from {
            if input.kind.is_some()
                || input.workspace.is_some()
                || input.role.is_some()
                || input.role_location.is_some()
                || input.backend.is_some()
                || input.tools.is_some()
                || input.automatic_title.is_some()
                || input.system_prompt.is_some()
            {
                return Err(
                    "forkFrom clones the source conversation's workspace, backend, tool, and systemPrompt configuration; omit workspace, kind, role, roleLocation, backend, tools, automaticTitle, and systemPrompt when forking".into(),
                );
            }
            let expected_revision = match fork_source.expected_revision {
                Some(rev) => rev,
                None => {
                    self.scoped_session(scope, &fork_source.session_id)
                        .await
                        .map_err(humanize_agent_error)?
                        .revision
                }
            };
            let position = match fork_source.turn_id.filter(|t| !t.trim().is_empty()) {
                Some(turn_id) => ForkPosition::ThroughTurn { turn_id },
                None => ForkPosition::End,
            };
            return self
                .fork_for_session_create(
                    Fork {
                        host_capabilities: input.host_capabilities,
                        session_id: fork_source.session_id,
                        expected_revision,
                        position,
                        title: input.title,
                        labels: input.labels,
                        side: false,
                    },
                    operation,
                    scope,
                )
                .await
                .map_err(humanize_agent_error);
        }

        let kind = input.kind.unwrap_or(SessionKind::Agent);
        let workspace_target = match input.workspace {
            Some(explicit) => explicit,
            None => {
                let mut target = SessionWorkspaceTarget::Same;
                if matches!(kind, SessionKind::Agent)
                    && let Some(slug) = &input.role
                {
                    let caller_id = scope.identity.agent().map(|e| e.session_id.clone());
                    if let Ok(Some(detail)) = self
                        .role(
                            maka_agent_api::role::RoleRead {
                                slug: slug.clone(),
                                location: input.role_location,
                                session_id: caller_id,
                                workspace: None,
                            },
                            scope,
                        )
                        .await
                        && detail.summary.workspace == maka_agent_api::role::RoleWorkspace::Worktree
                    {
                        target = SessionWorkspaceTarget::Worktree { path: None };
                    }
                }
                target
            }
        };
        let automatic_title = input.automatic_title.unwrap_or(false);

        let workspace = match workspace_target {
            SessionWorkspaceTarget::Same => {
                let caller_id = scope
                    .identity
                    .agent()
                    .map(|e| e.session_id.clone())
                    .ok_or_else(|| {
                        "workspace must specify a directory when called outside an Agent session"
                            .to_owned()
                    })?;
                WorkspaceSelection::Session {
                    session_id: caller_id,
                }
            }
            SessionWorkspaceTarget::Worktree { path } => {
                let repo_path = match path.filter(|p| !p.trim().is_empty()) {
                    Some(p) => p,
                    None => {
                        let caller_id = scope
                            .identity
                            .agent()
                            .map(|e| e.session_id.clone())
                            .ok_or_else(|| {
                                "workspace.path is required for worktree outside an Agent session"
                                    .to_owned()
                            })?;
                        self.scoped_session(scope, &caller_id)
                            .await
                            .map_err(humanize_agent_error)?
                            .configuration
                            .workspace
                            .path
                    }
                };
                WorkspaceSelection::IsolatedGit { path: repo_path }
            }
            SessionWorkspaceTarget::Directory { path } => WorkspaceSelection::Directory { path },
            SessionWorkspaceTarget::Session { session_id } => {
                WorkspaceSelection::Session { session_id }
            }
            SessionWorkspaceTarget::Project { project_id, path } => {
                WorkspaceSelection::Project { project_id, path }
            }
        };

        self.create_for_session_tool(
            Create {
                layout: None,
                home_room: None,
                guest_agent: false,
                baka_work_mode: input.work_mode,
                host_capabilities: input.host_capabilities,
                incognito: false,
                kind,
                role: input.role,
                role_location: input.role_location,
                backend: input.backend,
                automatic_title,
                tools: input.tools,
                system_prompt: input.system_prompt,
                title: input.title,
                labels: input.labels,
                workspace,
            },
            operation,
            scope,
            relay,
        )
        .await
        .map_err(humanize_agent_error)
    }

    pub async fn session_send_tool(
        self: &Arc<Self>,
        mut input: SessionSendInput,
        operation: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SendResult>, String> {
        let (root, session) = cross_root::session_target(input.root_id.take(), &input.session_id)?;
        input.session_id = session;
        if matches!(input.on_complete, Some(SessionNotifyMode::DeliverToUser)) {
            if matches!(input.delivery, Some(SendDelivery::Steer)) {
                return Err("Delivering a worker answer requires a separate queued task".into());
            }
            input.delivery = Some(SendDelivery::Queue);
        }
        let automation = scope
            .identity
            .agent()
            .is_some_and(ExecutionIdentity::is_automation);
        if automation && input.on_complete.is_none() {
            input.on_complete = Some(SessionNotifyMode::None);
        }
        if let Some(target) = root
            && target != self.data_source.state_domain
        {
            if automation && matches!(input.on_complete, Some(SessionNotifyMode::NotifyCaller)) {
                self.completion_request(scope, &input.session_id, Some(OnComplete::NotifyCaller))
                    .await?;
            }
            if let Some(member) = self.joined(&target, &input.session_id, scope).await? {
                if matches!(input.on_complete, Some(SessionNotifyMode::DeliverToUser)) {
                    return Err("Room posts cannot deliver worker answers".into());
                }
                if input.backend.is_some() || input.expected_run_id.is_some() {
                    return Err("Room posts have no backend or run".into());
                }
                let post = PostToRoom {
                    session_id: member.uri(),
                    text: input.message,
                    mentions: input.mentions,
                    reply_to: input.reply_to,
                };
                return self
                    .send_joined(member, post, &input.attachments, operation, scope)
                    .await;
            }
            return self.send_remote(input, target, operation, scope).await;
        }
        let is_room = self
            .rooms()?
            .exists(&input.session_id)
            .await
            .map_err(|e| e.to_string())?;
        let on_complete = match input.on_complete {
            Some(SessionNotifyMode::DeliverToUser) => Some(OnComplete::DeliverToUser),
            Some(SessionNotifyMode::NotifyCaller) => Some(OnComplete::NotifyCaller),
            Some(SessionNotifyMode::None) => None,
            None => {
                if !is_room
                    && !(self.settings.baka && self.baka.is(&input.session_id))
                    && scope
                        .identity
                        .agent()
                        .is_some_and(|caller| caller.session_id != input.session_id)
                {
                    Some(OnComplete::NotifyCaller)
                } else {
                    None
                }
            }
        };
        self.send(
            Send {
                session_id: input.session_id,
                message: input.message,
                delivery: input.delivery,
                on_complete,
                backend: input.backend,
                expected_run_id: input.expected_run_id,
                attachments: input.attachments,
                mentions: input.mentions,
                reply_to: input.reply_to,
                quotes: vec![],
                stage_context: None,
            },
            operation,
            scope,
            None,
        )
        .await
        .map_err(humanize_agent_error)
    }

    pub async fn session_stop_tool(
        self: &Arc<Self>,
        input: SessionStopInput,
        operation: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SessionStopOutput>, String> {
        let target_run = match input.run_id {
            Some(run) => Some(run),
            None => {
                match self
                    .durable
                    .latest_run(input.session_id.clone())
                    .await
                    .map_err(|e| e.to_string())?
                {
                    Some(run) => {
                        let view = self.session_run(&input.session_id, run).await?;
                        view.filter(|v| v.terminal.is_none() && !v.stopped)
                            .map(|_| run)
                    }
                    None => None,
                }
            }
        };
        let Some(run_id) = target_run else {
            return Ok(NativeMutation::Returned(SessionStopOutput {
                requested: false,
                run_id: None,
            }));
        };
        self.prepare_session_stop(&input.session_id, run_id, operation, scope)
            .await
            .map_err(humanize_agent_error)
    }

    pub async fn session_manage_tool(
        self: &Arc<Self>,
        input: SessionManageInput,
        operation: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SessionManageOutput>, String> {
        if let SessionManageAction::JoinRoom {
            uri,
            name,
            agent_display_name,
        } = input.action
        {
            let RoomJoined {
                session_id,
                membership_id,
            } = self
                .join_room(
                    JoinRoom {
                        new_agent: false,
                        uri,
                        name,
                        session_id: input.session_id,
                        agent_display_name,
                    },
                    joined_rooms::RoomJoinSource::SessionManage,
                    scope,
                )
                .await?;
            return Ok(NativeMutation::Returned(SessionManageOutput::RoomJoined {
                session_id,
                membership_id,
            }));
        }
        let session_id = input
            .session_id
            .filter(|s| !s.trim().is_empty())
            .ok_or("sessionId is required except for join_room")?;
        match input.action {
            SessionManageAction::JoinRoom { .. } => unreachable!(),
            SessionManageAction::CreateRoomInvite {
                mode,
                max_uses,
                expires_at_ms,
            } => {
                let RoomInviteCreated { invite_id, uri, .. } = self
                    .create_room_invite(
                        CreateRoomInvite {
                            session_id,
                            mode,
                            max_uses,
                            expires_at_ms,
                        },
                        scope,
                    )
                    .await?;
                Ok(NativeMutation::Returned(
                    SessionManageOutput::RoomInviteCreated { uri, invite_id },
                ))
            }
            SessionManageAction::RevokeRoomInvite { invite_id } => {
                self.revoke_room_invite(
                    RevokeRoomInvite {
                        session_id,
                        invite_id,
                    },
                    scope,
                )
                .await?;
                Ok(NativeMutation::Returned(
                    SessionManageOutput::RoomInviteRevoked,
                ))
            }
            SessionManageAction::LeaveRoom => {
                self.leave_room(&session_id, scope).await?;
                Ok(NativeMutation::Returned(SessionManageOutput::RoomLeft))
            }
            SessionManageAction::Update {
                title,
                labels,
                pinned,
                expected_revision,
            } => {
                let current = self
                    .scoped_session(scope, &session_id)
                    .await
                    .map_err(humanize_agent_error)?;
                let rev = expected_revision.unwrap_or(current.revision);
                let new_title = title.unwrap_or_else(|| current.configuration.title.clone());
                let new_labels = labels.unwrap_or_else(|| current.configuration.labels.clone());
                let res = self
                    .metadata(
                        Metadata {
                            session_id,
                            move_to_conversations: false,
                            expected_revision: rev,
                            title: new_title,
                            labels: new_labels,
                            pinned,
                            permissions: None,
                            host_capabilities: None,
                        },
                        scope,
                        operation,
                    )
                    .await
                    .map_err(humanize_agent_error)?;
                res.map_fixed(|m| match m {
                    MetadataResult::Committed { session } => SessionManageOutput::Updated {
                        session: Box::new(SessionSummary::from(*session)),
                    },
                    MetadataResult::RevisionConflict { expected, actual } => {
                        SessionManageOutput::RevisionConflict { expected, actual }
                    }
                    MetadataResult::Rejected { reason } => SessionManageOutput::Rejected { reason },
                })
            }
            SessionManageAction::SetSystemPrompt {
                prompt,
                expected_revision,
            } => {
                let rev = match expected_revision {
                    Some(r) => r,
                    None => {
                        self.scoped_session(scope, &session_id)
                            .await
                            .map_err(humanize_agent_error)?
                            .revision
                    }
                };
                let res = self
                    .set_system_prompt(
                        SetSessionSystemPrompt {
                            session_id,
                            expected_revision: rev,
                            prompt,
                        },
                        scope,
                        operation,
                    )
                    .await
                    .map_err(humanize_agent_error)?;
                res.map_fixed(|m| match m {
                    MetadataResult::Committed { session } => SessionManageOutput::Updated {
                        session: Box::new(SessionSummary::from(*session)),
                    },
                    MetadataResult::RevisionConflict { expected, actual } => {
                        SessionManageOutput::RevisionConflict { expected, actual }
                    }
                    MetadataResult::Rejected { reason } => SessionManageOutput::Rejected { reason },
                })
            }
            SessionManageAction::Archive { expected_revision }
            | SessionManageAction::Restore { expected_revision }
            | SessionManageAction::Remove { expected_revision } => {
                let action = match input.action {
                    SessionManageAction::Archive { .. } => SessionAction::Archive,
                    SessionManageAction::Restore { .. } => SessionAction::Restore,
                    SessionManageAction::Remove { .. } => SessionAction::Remove,
                    _ => unreachable!(),
                };
                let rev = match expected_revision {
                    Some(r) => r,
                    None => {
                        self.canonical_catalog()?
                            .record(&session_id)
                            .await
                            .map_err(|e| e.to_string())?
                            .ok_or_else(|| {
                                humanize_agent_error("agent_session_unavailable".into())
                            })?
                            .metadata
                            .revision
                    }
                };
                let res = self
                    .change_session(
                        ChangeSession {
                            confirmed_member_ids: Vec::new(),
                            session_id,
                            expected_revision: rev,
                            action,
                        },
                        operation,
                    )
                    .await
                    .map_err(humanize_agent_error)?;
                res.map_fixed(|c| match c {
                    SessionChanged::Changed { session } => SessionManageOutput::Updated {
                        session: Box::new(SessionSummary::from(*session)),
                    },
                    SessionChanged::Removed { session_id } => {
                        SessionManageOutput::Removed { session_id }
                    }
                    SessionChanged::RevisionConflict { expected, actual } => {
                        SessionManageOutput::RevisionConflict { expected, actual }
                    }
                    SessionChanged::Rejected { reason } => SessionManageOutput::Rejected { reason },
                })
            }
            SessionManageAction::EditQueue {
                edit,
                expected_revision,
            } => {
                let rev = match expected_revision {
                    Some(r) => r,
                    None => {
                        self.queue(&session_id)
                            .await
                            .map_err(humanize_agent_error)?
                            .revision
                    }
                };
                let res = self
                    .edit_queue(
                        QueueMutation {
                            session_id,
                            expected_revision: rev,
                            edit,
                        },
                        operation,
                        scope,
                        None,
                    )
                    .await
                    .map_err(humanize_agent_error)?;
                res.map_fixed(|result| SessionManageOutput::QueueEdited { result })
            }
            SessionManageAction::ContinueRun {
                model,
                thinking_level,
                source_run_id,
                source_high_water,
            } => {
                let run_id = match source_run_id {
                    Some(r) => r,
                    None => self
                        .durable
                        .latest_run(session_id.clone())
                        .await
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| {
                            "No previous Run exists on this Session to continue".to_owned()
                        })?,
                };
                let high_water = match source_high_water {
                    Some(hw) => hw,
                    None => {
                        self.session_run(&session_id, run_id)
                            .await?
                            .ok_or_else(|| "Source Run was not found on this Session".to_owned())?
                            .revision
                    }
                };
                let res = self
                    .continue_run(
                        ContinueRun {
                            session_id,
                            source_run_id: run_id,
                            source_high_water: high_water,
                            model,
                            thinking_level,
                        },
                        operation,
                        scope,
                    )
                    .await
                    .map_err(humanize_agent_error)?;
                res.map_fixed(|c| match c {
                    ContinuationResult::Started { execution } => {
                        SessionManageOutput::ContinuationStarted {
                            execution: Box::new(execution),
                        }
                    }
                    ContinuationResult::Rejected { reason } => {
                        SessionManageOutput::ContinuationRejected { reason }
                    }
                })
            }
            SessionManageAction::RoomReadCore => self
                .room_manage_mapped(
                    RoomManage {
                        session_id,
                        action: RoomManageAction::ReadCore,
                    },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error),
            SessionManageAction::RoomDetachGuestAgent { local_session_id } => self
                .room_manage_mapped(
                    RoomManage {
                        session_id,
                        action: RoomManageAction::DetachGuestAgent { local_session_id },
                    },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error),
            SessionManageAction::RoomTopic { topic } => self
                .room_manage_mapped(
                    RoomManage {
                        session_id,
                        action: RoomManageAction::SetTopic { topic },
                    },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error),
            SessionManageAction::RoomMembers { add, remove } => {
                if !add.is_empty() && !remove.is_empty() {
                    return Err(
                        "Specify either add or remove in a single room_members action".into(),
                    );
                }
                let action = if !add.is_empty() {
                    RoomManageAction::AddMembers {
                        member_session_ids: add,
                    }
                } else if !remove.is_empty() {
                    RoomManageAction::RemoveMembers {
                        member_session_ids: remove,
                    }
                } else {
                    return Err(
                        "room_members requires at least one session ID in add or remove".into(),
                    );
                };
                self.room_manage_mapped(
                    RoomManage { session_id, action },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error)
            }
            SessionManageAction::RoomReact {
                message_id,
                emoji,
                add,
            } => self
                .room_manage_mapped(
                    RoomManage {
                        session_id,
                        action: RoomManageAction::React {
                            message_id,
                            emoji,
                            add,
                        },
                    },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error),
            SessionManageAction::RoomPin { message_id, pinned } => {
                let action = if pinned {
                    RoomManageAction::Pin { message_id }
                } else {
                    RoomManageAction::Unpin { message_id }
                };
                self.room_manage_mapped(
                    RoomManage { session_id, action },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error)
            }
            SessionManageAction::RoomEdit { message_id, text } => self
                .room_manage_mapped(
                    RoomManage {
                        session_id,
                        action: RoomManageAction::EditMessage { message_id, text },
                    },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error),
            SessionManageAction::RoomDelete { message_id } => self
                .room_manage_mapped(
                    RoomManage {
                        session_id,
                        action: RoomManageAction::DeleteMessage { message_id },
                    },
                    operation,
                    scope,
                    |result| SessionManageOutput::RoomUpdated { result },
                )
                .await
                .map_err(humanize_agent_error),
        }
    }
}

fn participant_name_map(
    members: &[RoomMember],
    owner_display_name: Option<&str>,
) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::with_capacity(members.len() + 1);
    if let Some(name) = owner_display_name
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        map.insert("human".to_owned(), name.to_owned());
    }
    for m in members {
        let base =
            maka_agent_facts::room::format_guest_agent_label(&m.title, m.owner_name.as_deref());
        let label = if m.unavailable {
            format!("{base} (deleted)")
        } else {
            base
        };
        if let Some(root_id) = &m.root_id {
            map.insert(
                format!("maka://root/{root_id}/session/{}", m.session_id),
                label.clone(),
            );
        }
        map.insert(m.session_id.clone(), label);
    }
    map
}

fn fact_to_room_post_entry(
    m: FactRoomMessage,
    names: &std::collections::HashMap<String, String>,
) -> RoomPostEntry {
    let author_name = match &m.author {
        RoomAuthor::Human => Some(
            names
                .get("human")
                .cloned()
                .unwrap_or_else(|| "Human".to_owned()),
        ),
        RoomAuthor::GuestHuman { display_name, .. } => Some(display_name.clone()),
        RoomAuthor::GuestAgent {
            display_name,
            owner_name,
            ..
        } => Some(maka_agent_facts::room::format_guest_agent_label(
            display_name,
            owner_name.as_deref(),
        )),
        RoomAuthor::Session { execution } => names
            .get(&execution.session_id)
            .cloned()
            .or_else(|| Some(execution.session_id.clone())),
        RoomAuthor::Remote {
            root_id,
            session_id,
        } => names
            .get(&format!("maka://root/{root_id}/session/{session_id}"))
            .cloned()
            .or_else(|| Some(m.author.to_string())),
        author => Some(author.to_string()),
    };
    let attachments = m
        .content
        .attachments
        .unwrap_or_default()
        .into_iter()
        .map(|att| {
            let resource_path = match &att.storage_ref {
                StorageRef::SessionFile {
                    session_id,
                    relative_path,
                } => ResourceAddress::SessionAttachment {
                    session_id: session_id.clone(),
                    attachment_id: relative_path.clone(),
                }
                .canonical_path()
                .ok(),
                _ => None,
            };
            RoomAttachmentEntry {
                name: att.name,
                mime_type: att.mime_type,
                bytes: att.bytes,
                kind: att.kind,
                resource_path,
            }
        })
        .collect();
    RoomPostEntry {
        id: m.id,
        sequence: m.sequence,
        at: m.at,
        author: m.author,
        author_name,
        text: m.content.display_text.unwrap_or(m.content.text),
        attachments,
        reply_to: m.reply_to,
        mentions: m.mentions,
        deliveries: m.deliveries,
        published_evidence: m.published_evidence,
        delivery_states: m.delivery_states,
        reactions: m.reactions,
        pinned: m.pinned,
        edited_at: m.edited_at,
        deleted: m.deleted_at.is_some(),
    }
}

fn format_utc_millis(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02} UTC")
}

pub(super) fn qualify_resource_uri(uri: &str, qualify_root: Option<&str>) -> String {
    match qualify_root {
        Some(root) => match uri.strip_prefix("maka://session/") {
            Some(rest) => format!("maka://root/{root}/session/{rest}"),
            None => uri.to_owned(),
        },
        None => uri.to_owned(),
    }
}

fn format_room_post_markdown(
    post: &RoomPostEntry,
    names: &std::collections::HashMap<String, String>,
    qualify_root: Option<&str>,
) -> String {
    let mut out = String::new();
    let author = match &post.author {
        RoomAuthor::Human => post
            .author_name
            .clone()
            .unwrap_or_else(|| "Human".to_owned()),
        RoomAuthor::Session { execution } => match &post.author_name {
            Some(name) if name != &execution.session_id => {
                format!("{name} ({})", execution.session_id)
            }
            _ => format!("Agent {}", execution.session_id),
        },
        RoomAuthor::Remote {
            root_id,
            session_id,
        } => match &post.author_name {
            Some(name) if name != &post.author.to_string() => {
                format!("{name} (maka://root/{root_id}/session/{session_id})")
            }
            _ => post.author.to_string(),
        },
        author => author.to_string(),
    };
    let ts = format_utc_millis(post.at);
    out.push_str(&format!(
        "### [{} · #{} · {} · {}]",
        post.id, post.sequence, author, ts
    ));
    if let Some(reply) = &post.reply_to {
        out.push_str(&format!(" (replyTo: {reply})"));
    }
    if post.pinned {
        out.push_str(" [pinned]");
    }
    if post.edited_at.is_some() {
        out.push_str(" [edited]");
    }
    out.push('\n');
    if !post.mentions.is_empty() {
        let mlist: Vec<String> = post
            .mentions
            .iter()
            .map(|id| match names.get(id) {
                Some(name) => format!("@{name} ({id})"),
                None => format!("@{id}"),
            })
            .collect();
        out.push_str(&format!("Mentions: {}\n", mlist.join(", ")));
    }
    if post.deleted {
        out.push_str("*(Message deleted)*\n\n");
        return out;
    }
    if !post.text.is_empty() {
        out.push_str(&post.text);
        if !post.text.ends_with('\n') {
            out.push('\n');
        }
    }
    if !post.attachments.is_empty() {
        out.push_str("Attachments:\n");
        for att in &post.attachments {
            if let Some(uri) = &att.resource_path {
                let qualified_uri = qualify_resource_uri(uri, qualify_root);
                out.push_str(&format!(
                    "- {} ({}, {} B) -> Read({{\"path\":\"{qualified_uri}\"}})\n",
                    att.name, att.mime_type, att.bytes
                ));
            } else {
                out.push_str(&format!(
                    "- {} ({}, {} B)\n",
                    att.name, att.mime_type, att.bytes
                ));
            }
        }
    }
    if !post.reactions.is_empty() {
        let rlist: Vec<String> = post
            .reactions
            .iter()
            .map(|r| {
                let actors: Vec<String> = r
                    .actors
                    .iter()
                    .map(|a| match a {
                        RoomActor::Human => names
                            .get("human")
                            .cloned()
                            .unwrap_or_else(|| "Human".to_owned()),
                        RoomActor::GuestHuman { membership_id } => names
                            .get(&format!("guest_human_{membership_id}"))
                            .cloned()
                            .unwrap_or_else(|| format!("Guest human ({membership_id})")),
                        RoomActor::GuestAgent { membership_id } => names
                            .get(&format!("guest_agent_{membership_id}"))
                            .cloned()
                            .unwrap_or_else(|| format!("Guest agent ({membership_id})")),
                        RoomActor::Session { session_id } => names
                            .get(session_id)
                            .cloned()
                            .unwrap_or_else(|| session_id.clone()),
                    })
                    .collect();
                format!("{} {} ({})", r.emoji, r.actors.len(), actors.join(", "))
            })
            .collect();
        out.push_str(&format!("Reactions: {}\n", rlist.join(" · ")));
    }
    let failed: Vec<String> = post
        .delivery_states
        .iter()
        .filter_map(|st| match st {
            RoomDeliveryState::Rejected { session_id, reason } => Some(format!(
                "{}: rejected ({reason})",
                names
                    .get(session_id)
                    .map(String::as_str)
                    .unwrap_or(session_id)
            )),
            RoomDeliveryState::Silent { session_id, .. } => Some(format!(
                "{}: finished run without posting in Room",
                names
                    .get(session_id)
                    .map(String::as_str)
                    .unwrap_or(session_id)
            )),
            RoomDeliveryState::Failed { session_id, .. } => Some(format!(
                "{}: run failed",
                names
                    .get(session_id)
                    .map(String::as_str)
                    .unwrap_or(session_id)
            )),
            _ => None,
        })
        .collect();
    if !failed.is_empty() {
        out.push_str(&format!("Delivery notes: {}\n", failed.join("; ")));
    }
    out.push('\n');
    out
}

fn room_position(
    cursor: Option<&str>,
    message_id: Option<String>,
    anchor: Option<RoomAnchorMode>,
    position: Option<SessionWindowPosition>,
) -> Result<(Option<u64>, RoomPosition), String> {
    let (through, pos) = if let Some(cur) = cursor {
        match decode_cursor(cur)? {
            OpaqueSessionCursor::RoomBefore {
                through,
                message_id,
            } => (Some(through), RoomPosition::Before { message_id }),
            OpaqueSessionCursor::RoomAfter {
                through,
                message_id,
            } => (Some(through), RoomPosition::After { message_id }),
            _ => return Err("Cursor belongs to an Agent session, not a Room".into()),
        }
    } else if let Some(mid) = message_id {
        let pos = match anchor.unwrap_or(RoomAnchorMode::At) {
            RoomAnchorMode::At => RoomPosition::Message { message_id: mid },
            RoomAnchorMode::Before => RoomPosition::Before { message_id: mid },
            RoomAnchorMode::After => RoomPosition::After { message_id: mid },
            RoomAnchorMode::Around => RoomPosition::Around { message_id: mid },
        };
        (None, pos)
    } else {
        let p = match position.unwrap_or(SessionWindowPosition::Tail) {
            SessionWindowPosition::Tail => RoomPosition::Tail,
            SessionWindowPosition::Start => RoomPosition::Start,
        };
        (None, p)
    };

    Ok((through, pos))
}
pub(super) fn room_transcript(
    items: Vec<RoomPostEntry>,
    through: u64,
    before: Option<String>,
    after: Option<String>,
) -> SessionTranscript {
    SessionTranscript::Room {
        items,
        before_cursor: before.and_then(|message_id| {
            encode_cursor(&OpaqueSessionCursor::RoomBefore {
                through,
                message_id,
            })
        }),
        after_cursor: after.and_then(|message_id| {
            encode_cursor(&OpaqueSessionCursor::RoomAfter {
                through,
                message_id,
            })
        }),
    }
}
