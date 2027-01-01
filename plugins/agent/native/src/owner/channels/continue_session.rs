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

use super::super::*;
use super::spec_fallback;
use crate::contract::{
    List as SessionListRequest, SessionFilter, SessionKind, SessionListScope, SessionPosition,
};
use maka_agent_facts::{
    durable::{BackendSpec, RunId, Terminal},
    language::Language,
};
use maka_config::channels::{PendingInbox, WorkerAccount};
use maka_plugin_core::storage::{Data, Mutation, Namespace, Store as _, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) const CONTINUE_LIST_LIMIT: usize = 5;
const CANDIDATE_SNAPSHOT_TTL_MS: u64 = 10 * 60 * 1000;
const MAX_DESKTOP_REPLY_BYTES: usize = 128 * 1024;
const CONTEXT_PREVIEW_MAX_CHARS: usize = 120;
const ROUTE_NAMESPACE: &str = "maka.channel.routes";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ChannelCommand {
    ContinueList,
    ContinueSelect(usize),
    ContinueInvalidArg,
    ReturnToBaka,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ChannelRouteState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) target_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) recent_candidates: Vec<String>,
    #[serde(default)]
    pub(super) candidates_listed_at: u64,
    #[serde(default)]
    pub(super) updated_at: u64,
}

#[derive(Clone, Debug)]
pub(super) struct ContinuableSession {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) workspace_path: String,
    pub(super) updated_at: u64,
}

#[derive(Clone)]
pub(super) struct ChannelRouteStore {
    storage: maka_host_runtime::storage::Storage,
}

impl ChannelRouteStore {
    pub(super) fn new(store: Arc<RootStore>, prefix: String) -> Self {
        let storage = maka_host_runtime::storage::Storage::new(
            store,
            prefix,
            Namespace::new(ROUTE_NAMESPACE, maka_plugin_core::scope::Scope::Profile)
                .expect("channel route namespace"),
        );
        Self { storage }
    }

    fn route_key(account_id: Uuid, conversation_id: &str, sender_id: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"maka.channel.route.v1\0");
        hasher.update(conversation_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(sender_id.as_bytes());
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("route/{account_id}/{digest}")
    }

    pub(super) async fn load(
        &self,
        account_id: Uuid,
        conversation_id: &str,
        sender_id: &str,
    ) -> Result<(Option<u64>, ChannelRouteState), String> {
        let key = Self::route_key(account_id, conversation_id, sender_id);
        let record = self
            .storage
            .read(key)
            .await
            .map_err(|error| error.to_string())?;
        let revision = record.as_ref().map(|r| r.revision);
        let state = match record.and_then(|r| r.data.value().cloned()) {
            Some(value) => match serde_json::from_value(value) {
                Ok(parsed) => parsed,
                Err(error) => {
                    tracing::warn!(
                        account_id = %account_id,
                        error = %error,
                        "Corrupt channel route state; resetting to default"
                    );
                    ChannelRouteState::default()
                }
            },
            None => ChannelRouteState::default(),
        };
        Ok((revision, state))
    }

    pub(super) async fn save(
        &self,
        account_id: Uuid,
        conversation_id: &str,
        sender_id: &str,
        expected_revision: Option<u64>,
        state: &ChannelRouteState,
    ) -> Result<(), String> {
        let key = Self::route_key(account_id, conversation_id, sender_id);
        let value = serde_json::to_value(state).map_err(|error| error.to_string())?;
        match self
            .storage
            .batch(vec![Mutation {
                key: key.clone(),
                expected_revision,
                data: Data::Present(value.clone()),
            }])
            .await
        {
            Ok(_) => Ok(()),
            Err(StoreError::Conflict { .. }) => {
                let latest_rev = self
                    .storage
                    .read(key.clone())
                    .await
                    .map_err(|error| error.to_string())?
                    .map(|record| record.revision);
                self.storage
                    .batch(vec![Mutation {
                        key,
                        expected_revision: latest_rev,
                        data: Data::Present(value),
                    }])
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

pub(super) fn parse_channel_command(text: &str) -> Option<ChannelCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let head = parts.next()?;
    let cmd = head.split('@').next().unwrap_or(head);
    let first_arg = parts.next();
    let extra_arg = parts.next();

    if cmd.eq_ignore_ascii_case("/continue") {
        let Some(arg) = first_arg else {
            return Some(ChannelCommand::ContinueList);
        };
        if extra_arg.is_some() {
            return Some(ChannelCommand::ContinueInvalidArg);
        }
        if arg.eq_ignore_ascii_case("back")
            || arg.eq_ignore_ascii_case("reset")
            || arg.eq_ignore_ascii_case("baka")
        {
            return Some(ChannelCommand::ReturnToBaka);
        }
        return match arg.parse::<usize>() {
            Ok(n) if n > 0 => Some(ChannelCommand::ContinueSelect(n)),
            _ => Some(ChannelCommand::ContinueInvalidArg),
        };
    }

    if cmd.eq_ignore_ascii_case("/baka") && first_arg.is_none() {
        return Some(ChannelCommand::ReturnToBaka);
    }

    None
}

/// Fail-closed DM boundary check per channel kind so group chats can never list or attach
/// to personal desktop conversations.
pub(in crate::owner) fn is_direct_message_target(
    channel_kind: &str,
    conversation_id: &str,
    sender_id: &str,
    reply_target: &Value,
) -> bool {
    match channel_kind {
        "telegram" => {
            if let Some(chat_type) = reply_target.get("chatType").and_then(Value::as_str) {
                return chat_type == "private";
            }
            !conversation_id.is_empty()
                && !conversation_id.starts_with('-')
                && !conversation_id.contains(':')
                && conversation_id == sender_id
                && reply_target
                    .get("chatId")
                    .and_then(Value::as_str)
                    .is_some_and(|chat_id| chat_id == conversation_id)
        }
        "discord" => {
            reply_target
                .get("channelId")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty())
                && reply_target.get("guildId").is_some_and(Value::is_null)
        }
        "slack" => match reply_target.get("channelType").and_then(Value::as_str) {
            Some("im") => true,
            Some(_) => false,
            None => {
                reply_target.get("kind").and_then(Value::as_str) == Some("slack")
                    && reply_target
                        .get("channel")
                        .and_then(Value::as_str)
                        .is_some_and(|channel| channel.starts_with('D'))
            }
        },
        "feishu" | "dingtalk" => {
            reply_target.get("chatType").and_then(Value::as_str) == Some("p2p")
        }
        "wechat" => {
            reply_target.get("kind").and_then(Value::as_str) == Some("wechat_ilink")
                && !sender_id.is_empty()
                && conversation_id == sender_id
        }
        _ => false,
    }
}

fn is_chinese(language: Language) -> bool {
    matches!(
        language,
        Language::ZH_CN | Language::ZH_TW | Language::ZH_HK
    )
}

fn now_millis_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn display_title(raw: &str, language: Language) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        if is_chinese(language) {
            "未命名对话".to_owned()
        } else {
            "Untitled conversation".to_owned()
        }
    } else {
        trimmed.to_owned()
    }
}

fn workspace_short_name(path: &str) -> Option<&str> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .or(Some(trimmed))
}

pub(super) fn format_relative_time(updated_at_ms: u64, now_ms: u64, language: Language) -> String {
    let elapsed_secs = now_ms.saturating_sub(updated_at_ms) / 1_000;
    if is_chinese(language) {
        if elapsed_secs < 60 {
            "刚刚".to_owned()
        } else if elapsed_secs < 3_600 {
            format!("{}分钟前", elapsed_secs / 60)
        } else if elapsed_secs < 86_400 {
            format!("{}小时前", elapsed_secs / 3_600)
        } else {
            format!("{}天前", elapsed_secs / 86_400)
        }
    } else if elapsed_secs < 60 {
        "just now".to_owned()
    } else if elapsed_secs < 3_600 {
        format!("{}m ago", elapsed_secs / 60)
    } else if elapsed_secs < 86_400 {
        format!("{}h ago", elapsed_secs / 3_600)
    } else {
        format!("{}d ago", elapsed_secs / 86_400)
    }
}

fn truncate_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

pub(super) fn format_dm_only_rejection(language: Language) -> String {
    if is_chinese(language) {
        "该命令仅支持在私聊中使用，群聊无法访问或接续个人桌面对话。".to_owned()
    } else {
        "This command is only available in direct messages; group chats cannot access desktop conversations.".to_owned()
    }
}

pub(super) fn format_bound_session_unavailable(language: Language) -> String {
    if is_chinese(language) {
        "之前接续的桌面对话已归档或不存在，已自动切回默认 Baka 对话。请重新发送消息，或发送 /continue 选择其他桌面对话。".to_owned()
    } else {
        "The desktop conversation you were continuing is no longer available. Switched back to Baka — resend your message or send /continue to pick another conversation.".to_owned()
    }
}

fn format_continue_list(
    sessions: &[ContinuableSession],
    active_session_id: Option<&str>,
    now_ms: u64,
    language: Language,
) -> String {
    if sessions.is_empty() {
        return if is_chinese(language) {
            "当前没有可接续的桌面对话。".to_owned()
        } else {
            "No recent desktop conversations available to continue.".to_owned()
        };
    }

    let mut lines = Vec::with_capacity(sessions.len() + 3);
    if is_chinese(language) {
        lines.push("最近可接续的桌面对话：".to_owned());
    } else {
        lines.push("Recent desktop conversations:".to_owned());
    }
    for (idx, session) in sessions.iter().enumerate() {
        let title = display_title(&session.title, language);
        let rel = format_relative_time(session.updated_at, now_ms, language);
        let current_tag = if active_session_id == Some(session.id.as_str()) {
            if is_chinese(language) {
                " [当前]"
            } else {
                " [current]"
            }
        } else {
            ""
        };
        lines.push(format!("{}. {} ({}){}", idx + 1, title, rel, current_tag));
    }
    lines.push(String::new());
    if is_chinese(language) {
        lines.push(format!(
            "回复 /continue <1-{}> 切换对话，或发送 /baka 切回 Baka。",
            sessions.len()
        ));
    } else {
        lines.push(format!(
            "Send /continue <1-{}> to switch, or /baka to return to Baka.",
            sessions.len()
        ));
    }
    lines.join("\n")
}

fn format_continue_snapshot_expired(language: Language) -> String {
    if is_chinese(language) {
        "对话列表已过期，原对话绑定保持不变。请先发送 /continue 刷新列表后再选择。".to_owned()
    } else {
        "Your /continue list has expired and your current route is unchanged. Send /continue to refresh the list first.".to_owned()
    }
}

fn format_continue_candidate_unavailable(language: Language) -> String {
    if is_chinese(language) {
        "所选桌面对话已归档或不可用，原对话绑定保持不变。请发送 /continue 刷新列表。".to_owned()
    } else {
        "That desktop conversation is no longer available and your current route is unchanged. Send /continue to refresh the list.".to_owned()
    }
}

fn format_continue_invalid_arg(count: usize, language: Language) -> String {
    if count == 0 {
        return if is_chinese(language) {
            "编号无效，当前没有可接续的桌面对话。".to_owned()
        } else {
            "Invalid selection. No desktop conversations are available to continue.".to_owned()
        };
    }
    if is_chinese(language) {
        format!("编号无效，请输入 /continue <1-{count}>，或先发送 /continue 查看列表。")
    } else {
        format!("Invalid selection. Send /continue <1-{count}> or /continue to view the list.")
    }
}

fn format_continue_switched(
    session: &ContinuableSession,
    preview: Option<&str>,
    language: Language,
) -> String {
    let title = display_title(&session.title, language);
    let workspace = workspace_short_name(&session.workspace_path);
    let mut lines = Vec::new();
    if is_chinese(language) {
        match workspace {
            Some(ws) => lines.push(format!("已切换到桌面对话：{title}（{ws}）")),
            None => lines.push(format!("已切换到桌面对话：{title}")),
        }
        if let Some(snippet) = preview.filter(|s| !s.is_empty()) {
            lines.push(format!("最近上下文：{snippet}"));
        }
        lines.push("后续消息将直接发送到该对话，发送 /baka 可随时切回 Baka。".to_owned());
    } else {
        match workspace {
            Some(ws) => lines.push(format!("Switched to desktop conversation: {title} ({ws})")),
            None => lines.push(format!("Switched to desktop conversation: {title}")),
        }
        if let Some(snippet) = preview.filter(|s| !s.is_empty()) {
            lines.push(format!("Latest context: {snippet}"));
        }
        lines.push(
            "Subsequent messages will go directly to this conversation. Send /baka anytime to return to Baka.".to_owned(),
        );
    }
    lines.join("\n")
}

fn format_returned_to_baka(was_bound: bool, language: Language) -> String {
    if is_chinese(language) {
        if was_bound {
            "已切回默认 Baka 对话。".to_owned()
        } else {
            "当前已在默认 Baka 对话中。".to_owned()
        }
    } else if was_bound {
        "Switched back to Baka.".to_owned()
    } else {
        "Already chatting with Baka.".to_owned()
    }
}

pub(super) async fn list_recent_desktop_sessions(
    owner: &Owner,
    stop: &CancellationToken,
) -> Result<Vec<ContinuableSession>, String> {
    const MAX_CATALOG_PAGES: usize = 16;
    owner.baka.load().await.map_err(|error| error.to_string())?;
    let mut candidates = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut unpinned_count = 0usize;
    let mut position = SessionPosition::Start;
    for _ in 0..MAX_CATALOG_PAGES {
        let page = crate::service::catalog_page_for_tool(
            owner,
            &SessionListRequest {
                kind: Some(SessionKind::Agent),
                filter: SessionFilter::All,
                include_archived: false,
                roots_only: true,
                exclude_scheduled: false,
                position,
                scope: SessionListScope::All,
                title_query: String::new(),
            },
            true,
            stop,
        )
        .await?;
        for session in page.sessions {
            if !seen_ids.insert(session.id.clone()) {
                continue;
            }
            if session.archived
                || session.incognito
                || session.kind != SessionKind::Agent
                || session.parent_session_id.is_some()
            {
                continue;
            }
            if owner.baka.is_or_was(&session.id).await? {
                continue;
            }
            if !session.pinned {
                unpinned_count += 1;
            }
            candidates.push(ContinuableSession {
                id: session.id,
                title: session.title,
                workspace_path: session.workspace.path,
                updated_at: session.updated_at,
            });
        }
        let Some(after) = page.after else {
            break;
        };
        // Catalog pages place pinned sessions ahead of unpinned ones; keep scanning
        // until enough unpinned sessions are observed so recent unpinned chats are never starved.
        if unpinned_count >= CONTINUE_LIST_LIMIT {
            break;
        }
        position = SessionPosition::After {
            revision: Some(page.revision),
            cursor: after,
        };
    }
    candidates.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    candidates.truncate(CONTINUE_LIST_LIMIT);
    Ok(candidates)
}

pub(super) async fn load_continuable_session(
    owner: &Owner,
    session_id: &str,
) -> Result<Option<ContinuableSession>, String> {
    if !owner.owns(session_id) {
        return Ok(None);
    }
    owner.baka.load().await.map_err(|error| error.to_string())?;
    if owner.baka.is_or_was(session_id).await? {
        return Ok(None);
    }
    let stored = match owner.session(session_id).await {
        Ok(stored) => stored,
        Err(error) if error == "agent_session_unavailable" => return Ok(None),
        Err(error) => return Err(error),
    };
    if stored.archived
        || stored.configuration.incognito
        || stored.configuration.parent_session_id.is_some()
        || owner
            .durable
            .rooms(owner.run_owner())
            .exists(session_id)
            .await
            .map_err(|error| error.to_string())?
    {
        return Ok(None);
    }
    Ok(Some(ContinuableSession {
        id: session_id.to_owned(),
        title: stored.configuration.title,
        workspace_path: stored.configuration.workspace.path,
        updated_at: 0,
    }))
}

async fn read_latest_context_preview(owner: &Owner, session_id: &str) -> Option<String> {
    let history = owner
        .durable
        .session_history(owner.run_owner(), session_id.to_owned());
    let cut = history.capture().await.ok()?;
    let latest = history.latest(&cut).await.ok()??;
    let raw = match &latest.spec.backend {
        BackendSpec::Model { .. } => history
            .run_last_main_model_reply(&cut, latest.run)
            .await
            .ok()?,
        BackendSpec::Executor { .. } => history
            .run_last_external_reply(&cut, latest.run, 8 * 1024)
            .await
            .ok()?,
        BackendSpec::Realtime { .. } | BackendSpec::Historical {} => None,
    }?;
    let cleaned = spec_fallback::format_channel_text(&raw);
    let preview = truncate_single_line(&cleaned, CONTEXT_PREVIEW_MAX_CHARS);
    (!preview.is_empty()).then_some(preview)
}

pub(super) async fn extract_desktop_run_reply(
    owner: &Owner,
    session_id: &str,
    run: RunId,
    terminal: Terminal,
    language: Language,
) -> Result<String, String> {
    let history = owner
        .durable
        .session_history(owner.run_owner(), session_id.to_owned());
    let cut = history.capture().await.map_err(|error| error.to_string())?;
    let source = history
        .run_source(run)
        .await
        .map_err(|error| error.to_string())?;
    let raw_reply = match &source.spec.backend {
        BackendSpec::Model { .. } => history
            .run_last_main_model_reply(&cut, run)
            .await
            .map_err(|error| error.to_string())?,
        BackendSpec::Executor { .. } => history
            .run_last_external_reply(&cut, run, MAX_DESKTOP_REPLY_BYTES)
            .await
            .map_err(|error| error.to_string())?,
        BackendSpec::Realtime { .. } | BackendSpec::Historical {} => None,
    };
    if let Some(raw) = raw_reply {
        let formatted = spec_fallback::format_channel_text(&raw);
        if !formatted.trim().is_empty() {
            let body = formatted.into_owned();
            return Ok(match terminal {
                Terminal::Completed => body,
                Terminal::Failed => {
                    if is_chinese(language) {
                        format!("[该轮对话执行失败]\n{body}")
                    } else {
                        format!("[Turn failed]\n{body}")
                    }
                }
                Terminal::Cancelled => {
                    if is_chinese(language) {
                        format!("[该轮对话已取消]\n{body}")
                    } else {
                        format!("[Turn cancelled]\n{body}")
                    }
                }
            });
        }
    }
    Ok(match terminal {
        Terminal::Completed => {
            if is_chinese(language) {
                "（该轮对话已完成，没有文本输出。）".to_owned()
            } else {
                "(Turn completed with no text output.)".to_owned()
            }
        }
        Terminal::Cancelled => {
            if is_chinese(language) {
                "（该轮对话已取消。）".to_owned()
            } else {
                "(Turn was cancelled.)".to_owned()
            }
        }
        Terminal::Failed => {
            if is_chinese(language) {
                "（该轮对话执行失败，请在桌面端查看详情。）".to_owned()
            } else {
                "(Turn failed; check the desktop conversation for details.)".to_owned()
            }
        }
    })
}

pub(super) async fn execute_channel_command(
    owner: &Owner,
    routes: &ChannelRouteStore,
    account: &WorkerAccount,
    pending: &PendingInbox,
    command: ChannelCommand,
    language: Language,
    stop: &CancellationToken,
) -> Result<String, String> {
    if !is_direct_message_target(
        &account.channel_kind,
        &pending.conversation_id,
        &pending.sender_id,
        &pending.reply_target,
    ) {
        return Ok(format_dm_only_rejection(language));
    }

    let now_ms = now_millis_u64();
    let (revision, mut state) = routes
        .load(account.id, &pending.conversation_id, &pending.sender_id)
        .await?;

    match command {
        ChannelCommand::ContinueList => {
            let sessions = list_recent_desktop_sessions(owner, stop).await?;
            state.recent_candidates = sessions.iter().map(|s| s.id.clone()).collect();
            state.candidates_listed_at = now_ms;
            state.updated_at = now_ms;
            routes
                .save(
                    account.id,
                    &pending.conversation_id,
                    &pending.sender_id,
                    revision,
                    &state,
                )
                .await?;
            Ok(format_continue_list(
                &sessions,
                state.target_session_id.as_deref(),
                now_ms,
                language,
            ))
        }
        ChannelCommand::ContinueSelect(index) => {
            if state.candidates_listed_at > 0 {
                if now_ms.saturating_sub(state.candidates_listed_at) > CANDIDATE_SNAPSHOT_TTL_MS {
                    return Ok(format_continue_snapshot_expired(language));
                }
                let count = state.recent_candidates.len();
                let Some(chosen_id) = state
                    .recent_candidates
                    .get(index.saturating_sub(1))
                    .cloned()
                else {
                    return Ok(format_continue_invalid_arg(count, language));
                };
                let Some(chosen) = load_continuable_session(owner, &chosen_id).await? else {
                    return Ok(format_continue_candidate_unavailable(language));
                };
                state.target_session_id = Some(chosen.id.clone());
                state.updated_at = now_ms;
                routes
                    .save(
                        account.id,
                        &pending.conversation_id,
                        &pending.sender_id,
                        revision,
                        &state,
                    )
                    .await?;
                let preview = read_latest_context_preview(owner, &chosen.id).await;
                return Ok(format_continue_switched(
                    &chosen,
                    preview.as_deref(),
                    language,
                ));
            }

            let sessions = list_recent_desktop_sessions(owner, stop).await?;
            state.recent_candidates = sessions.iter().map(|s| s.id.clone()).collect();
            state.candidates_listed_at = now_ms;
            let Some(chosen) = sessions.get(index.saturating_sub(1)) else {
                state.updated_at = now_ms;
                routes
                    .save(
                        account.id,
                        &pending.conversation_id,
                        &pending.sender_id,
                        revision,
                        &state,
                    )
                    .await?;
                return Ok(format_continue_invalid_arg(sessions.len(), language));
            };
            state.target_session_id = Some(chosen.id.clone());
            state.updated_at = now_ms;
            routes
                .save(
                    account.id,
                    &pending.conversation_id,
                    &pending.sender_id,
                    revision,
                    &state,
                )
                .await?;
            let preview = read_latest_context_preview(owner, &chosen.id).await;
            Ok(format_continue_switched(
                chosen,
                preview.as_deref(),
                language,
            ))
        }
        ChannelCommand::ContinueInvalidArg => {
            let count = if !state.recent_candidates.is_empty()
                && now_ms.saturating_sub(state.candidates_listed_at) <= CANDIDATE_SNAPSHOT_TTL_MS
            {
                state.recent_candidates.len()
            } else {
                list_recent_desktop_sessions(owner, stop).await?.len()
            };
            Ok(format_continue_invalid_arg(count, language))
        }
        ChannelCommand::ReturnToBaka => {
            let was_bound = state.target_session_id.take().is_some();
            if was_bound {
                state.updated_at = now_ms;
                routes
                    .save(
                        account.id,
                        &pending.conversation_id,
                        &pending.sender_id,
                        revision,
                        &state,
                    )
                    .await?;
            }
            Ok(format_returned_to_baka(was_bound, language))
        }
    }
}
