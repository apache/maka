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

use std::{
    ffi::{CString, c_char, c_void},
    fmt,
    future::Future,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DEFAULT_FAST_PATH_TIMEOUT: Duration = Duration::from_secs(10);
pub const MESSAGE_BINDING_MAX_PAGES: usize = 5;
pub const SESSION_LIST_TOTAL_TIMEOUT: Duration = Duration::from_secs(6);
pub const SESSION_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub const SESSION_HOST_RPC_TIMEOUT: Duration = Duration::from_secs(3);
pub const ASK_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
pub const ASK_PREFLIGHT_RPC_TIMEOUT: Duration = Duration::from_secs(4);
pub const POLL_RPC_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_SPOKEN_CHARS: usize = 320;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionEntityId {
    root_id: String,
    session_id: String,
}

impl SessionEntityId {
    const DELIMITER: &'static str = "::";

    pub fn new(root_id: impl Into<String>, session_id: impl Into<String>) -> Option<Self> {
        let root_id = root_id.into();
        let session_id = session_id.into();
        if root_id.is_empty()
            || session_id.is_empty()
            || root_id.contains(Self::DELIMITER)
            || session_id.contains(Self::DELIMITER)
        {
            return None;
        }
        Some(Self {
            root_id,
            session_id,
        })
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (root, session) = raw.split_once(Self::DELIMITER)?;
        Self::new(root, session)
    }

    pub fn root_id(&self) -> &str {
        &self.root_id
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn encode(&self) -> String {
        format!("{}{}{}", self.root_id, Self::DELIMITER, self.session_id)
    }
}

impl fmt::Display for SessionEntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}{}", self.root_id, Self::DELIMITER, self.session_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEntityDto {
    pub id: String,
    pub title: String,
    pub host_name: String,
    pub is_baka: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionListResponse {
    pub sessions: Vec<SessionEntityDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskBakaRequest {
    pub question: String,
    #[serde(default)]
    pub session_entity_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskBakaOutcome {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spoken_reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_reply: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

impl AskBakaOutcome {
    pub fn completed(root_id: String, session_id: String, raw_reply: &str) -> Self {
        let display = raw_reply.trim().to_owned();
        let spoken = format_spoken_reply(&display, MAX_SPOKEN_CHARS);
        Self {
            kind: "completed",
            spoken_reply: Some(spoken),
            display_reply: Some(display),
            root_id: Some(root_id),
            session_id: Some(session_id),
            error_code: None,
            error_message: None,
        }
    }

    pub fn deferred(root_id: String, session_id: String, target_label: &str) -> Self {
        let message = format!(
            "{target_label} is still working on your request. Open Maka to follow progress."
        );
        Self {
            kind: "deferred",
            spoken_reply: Some(message.clone()),
            display_reply: Some(message),
            root_id: Some(root_id),
            session_id: Some(session_id),
            error_code: None,
            error_message: None,
        }
    }

    pub fn waiting_for_user(root_id: String, session_id: String, target_label: &str) -> Self {
        let message = format!("{target_label} needs your input to continue. Open Maka to respond.");
        Self {
            kind: "deferred",
            spoken_reply: Some(message.clone()),
            display_reply: Some(message),
            root_id: Some(root_id),
            session_id: Some(session_id),
            error_code: None,
            error_message: None,
        }
    }

    pub fn unconfirmed(root_id: String, session_id: String) -> Self {
        let message =
            "Your request was sent, but confirmation timed out. Open Maka to check before trying again."
                .to_owned();
        Self {
            kind: "deferred",
            spoken_reply: Some(message.clone()),
            display_reply: Some(message),
            root_id: Some(root_id),
            session_id: Some(session_id),
            error_code: None,
            error_message: None,
        }
    }

    pub fn error(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: "error",
            spoken_reply: None,
            display_reply: None,
            root_id: None,
            session_id: None,
            error_code: Some(code),
            error_message: Some(message.into()),
        }
    }
}

pub fn sanitize_send_rejection(reason: &str) -> &'static str {
    match reason {
        "model_unavailable" => {
            "No model is currently available on your computer. Open Maka to check your model settings."
        }
        "workspace_unavailable" => {
            "The workspace for this chat is unavailable on your computer. Open Maka to check the session."
        }
        "mcp_trust_required" => {
            "This workspace requires MCP connection approval on your computer. Open Maka to approve or skip it."
        }
        "skills_unavailable" => {
            "Required skills are unavailable for this chat. Open Maka to check the session."
        }
        "turn_stopped" => {
            "This turn was stopped before your message could be accepted. Open Maka to check the session."
        }
        "original_operation_unsettled" => {
            "Your previous request is still being processed. Open Maka to check before sending again."
        }
        _ => "Baka could not accept the request. Open Maka to check the session.",
    }
}

pub type MakaIntentCallback = extern "C" fn(*mut c_void, *const c_char);

pub struct CallbackHandle {
    context: usize,
    callback: Option<MakaIntentCallback>,
    fallback_json: &'static str,
    invoked: bool,
}

impl CallbackHandle {
    pub fn new(
        context: *mut c_void,
        callback: Option<MakaIntentCallback>,
        fallback_json: &'static str,
    ) -> Self {
        Self {
            context: context as usize,
            callback,
            fallback_json,
            invoked: false,
        }
    }

    pub fn invoke(mut self, payload: &impl Serialize) {
        let json = serde_json::to_string(payload).unwrap_or_else(|_| self.fallback_json.to_owned());
        self.deliver_str(&json);
    }

    fn deliver_str(&mut self, json: &str) {
        if self.invoked {
            return;
        }
        self.invoked = true;
        let Some(callback) = self.callback else {
            return;
        };
        let cstr = CString::new(json).unwrap_or_else(|_| {
            CString::new(self.fallback_json)
                .unwrap_or_else(|_| CString::new("{}").expect("static CString"))
        });
        callback(self.context as *mut c_void, cstr.as_ptr());
    }
}

impl Drop for CallbackHandle {
    fn drop(&mut self) {
        if !self.invoked {
            self.deliver_str(self.fallback_json);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitReplyOutcome {
    Completed(String),
    WaitingForUser,
    Failed(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastSlowDecision {
    Completed {
        root_id: String,
        session_id: String,
        reply: String,
    },
    Deferred {
        root_id: String,
        session_id: String,
        waiting_for_user: bool,
    },
    Failed {
        code: &'static str,
        message: &'static str,
    },
}

pub async fn race_fast_path<F>(
    root_id: String,
    session_id: String,
    fast_timeout: Duration,
    wait_reply: F,
) -> FastSlowDecision
where
    F: Future<Output = WaitReplyOutcome>,
{
    if fast_timeout.is_zero() {
        return FastSlowDecision::Deferred {
            root_id,
            session_id,
            waiting_for_user: false,
        };
    }
    match tokio::time::timeout(fast_timeout, wait_reply).await {
        Ok(WaitReplyOutcome::Completed(reply)) => FastSlowDecision::Completed {
            root_id,
            session_id,
            reply,
        },
        Ok(WaitReplyOutcome::WaitingForUser) => FastSlowDecision::Deferred {
            root_id,
            session_id,
            waiting_for_user: true,
        },
        Ok(WaitReplyOutcome::Failed(message)) => FastSlowDecision::Failed {
            code: "execution_failed",
            message,
        },
        Err(_) => FastSlowDecision::Deferred {
            root_id,
            session_id,
            waiting_for_user: false,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveRunState {
    Admitted,
    Running,
    WaitingForUser,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationSnapshot {
    pub active_run: Option<ActiveRunState>,
    pub active_run_id: Option<String>,
    pub active_run_turn_id: Option<String>,
    pub last_completed_turn_id: Option<String>,
    pub latest_run_id: Option<String>,
    pub through: Option<u64>,
    pub session_title: Option<String>,
}

pub fn parse_observation(obs: &Value) -> ObservationSnapshot {
    let run_obj = obs["run"].as_object();
    let active_run = run_obj.map(|run| match run.get("state").and_then(Value::as_str) {
        Some("waiting_for_user") => ActiveRunState::WaitingForUser,
        Some("admitted") => ActiveRunState::Admitted,
        _ => ActiveRunState::Running,
    });
    let active_run_id = run_obj
        .and_then(|run| run.get("runId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let active_run_turn_id = run_obj
        .and_then(|run| run.get("turnId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let session_title = obs["session"]["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    ObservationSnapshot {
        active_run,
        active_run_id,
        active_run_turn_id,
        last_completed_turn_id: obs["lastCompletedTurnId"].as_str().map(str::to_owned),
        latest_run_id: obs["latestRunId"].as_str().map(str::to_owned),
        through: obs["through"].as_u64(),
        session_title,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Started {
        run_id: Option<String>,
        message_id: Option<String>,
    },
    Queued {
        message_id: Option<String>,
    },
    Rejected {
        reason: String,
    },
    Other,
}

pub fn parse_send_result(value: &Value) -> SendOutcome {
    match value["kind"].as_str() {
        Some("started") => SendOutcome::Started {
            run_id: value["runId"].as_str().map(str::to_owned),
            message_id: value["messageId"].as_str().map(str::to_owned),
        },
        Some("queued") => SendOutcome::Queued {
            message_id: value["messageId"].as_str().map(str::to_owned),
        },
        Some("rejected") => {
            let reason = value["reason"]
                .as_str()
                .or_else(|| value["reason"]["kind"].as_str())
                .unwrap_or("rejected")
                .to_owned();
            SendOutcome::Rejected { reason }
        }
        _ => SendOutcome::Other,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessageBinding {
    pub turn_id: Option<String>,
    pub run_id: Option<String>,
}

pub fn history_tail_query(session_id: &str, through: Option<u64>, before: Option<&Value>) -> Value {
    let position = match before {
        Some(cursor) => json!({ "kind": "before", "cursor": cursor }),
        None => json!({ "kind": "tail" }),
    };
    json!({
        "sessionId": session_id,
        "through": through,
        "position": position,
        "includeThinking": false,
        "view": "chat",
    })
}

pub async fn resolve_user_message_binding<F, Fut>(
    session_id: &str,
    message_id: &str,
    through: Option<u64>,
    max_pages: usize,
    mut fetch_page: F,
) -> Option<UserMessageBinding>
where
    F: FnMut(Value) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    let mut before: Option<Value> = None;
    let mut fence = through;
    for _ in 0..max_pages.max(1) {
        let request = history_tail_query(session_id, fence, before.as_ref());
        let page = fetch_page(request).await?;
        if let Some(binding) = find_user_message_binding(&page, message_id) {
            return Some(binding);
        }
        if fence.is_none() {
            fence = page["through"].as_u64();
        }
        let next_before = page.get("before").filter(|v| !v.is_null()).cloned();
        match next_before {
            Some(cursor) => before = Some(cursor),
            None => break,
        }
    }
    None
}

pub fn find_user_message_binding(page: &Value, message_id: &str) -> Option<UserMessageBinding> {
    if page["kind"].as_str() != Some("ready") {
        return None;
    }
    let chunks = page["chunks"].as_array()?;
    for chunk in chunks.iter().rev() {
        if chunk["role"].as_str() != Some("user") {
            continue;
        }
        if chunk["messageId"].as_str() != Some(message_id) {
            continue;
        }
        let turn_id = chunk["turnId"].as_str().map(str::to_owned);
        let run_id = chunk["runId"].as_str().map(str::to_owned);
        if turn_id.is_some() || run_id.is_some() {
            return Some(UserMessageBinding { turn_id, run_id });
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollStep {
    KeepPolling,
    WaitingForUser,
    ReadyToRead {
        target_turn_id: Option<String>,
        target_run_id: Option<String>,
        through: Option<u64>,
    },
}

#[derive(Debug, Clone)]
pub struct ReplyPollTracker {
    expected_run_id: Option<String>,
    expected_message_id: Option<String>,
    resolved_turn_id: Option<String>,
}

impl ReplyPollTracker {
    pub fn new(expected_run_id: Option<String>, expected_message_id: Option<String>) -> Self {
        Self {
            expected_run_id,
            expected_message_id,
            resolved_turn_id: None,
        }
    }

    pub fn expected_message_id(&self) -> Option<&str> {
        self.expected_message_id.as_deref()
    }

    pub fn needs_message_binding(&self) -> bool {
        self.expected_message_id.is_some()
            && (self.expected_run_id.is_none() || self.resolved_turn_id.is_none())
    }

    pub fn bind_message(&mut self, binding: UserMessageBinding) {
        if self.resolved_turn_id.is_none() {
            self.resolved_turn_id = binding.turn_id;
        }
        if self.expected_run_id.is_none() {
            self.expected_run_id = binding.run_id;
        }
    }

    pub fn observe(&mut self, obs: &ObservationSnapshot) -> PollStep {
        if let Some(ref active_state) = obs.active_run {
            let matches_run = self.expected_run_id.is_some()
                && obs.active_run_id.as_deref() == self.expected_run_id.as_deref();
            let matches_turn = self.resolved_turn_id.is_some()
                && obs.active_run_turn_id.as_deref() == self.resolved_turn_id.as_deref();

            if matches_run || matches_turn {
                if self.resolved_turn_id.is_none() && obs.active_run_turn_id.is_some() {
                    self.resolved_turn_id = obs.active_run_turn_id.clone();
                }
                if self.expected_run_id.is_none() && obs.active_run_id.is_some() {
                    self.expected_run_id = obs.active_run_id.clone();
                }
                return match active_state {
                    ActiveRunState::WaitingForUser => PollStep::WaitingForUser,
                    ActiveRunState::Admitted | ActiveRunState::Running => PollStep::KeepPolling,
                };
            }

            // A different run is currently active. Only read if our strictly bound
            // turn has already completed; never mistake another run's state for ours.
            if self.resolved_turn_id.is_some()
                && obs.last_completed_turn_id.as_deref() == self.resolved_turn_id.as_deref()
            {
                return PollStep::ReadyToRead {
                    target_turn_id: self.resolved_turn_id.clone(),
                    target_run_id: self.expected_run_id.clone(),
                    through: obs.through,
                };
            }
            return PollStep::KeepPolling;
        }

        if let Some(ref expected_run) = self.expected_run_id {
            let run_finished = obs.latest_run_id.as_deref() == Some(expected_run.as_str());
            let turn_finished = self.resolved_turn_id.is_some()
                && obs.last_completed_turn_id.as_deref() == self.resolved_turn_id.as_deref();
            if run_finished || turn_finished {
                return PollStep::ReadyToRead {
                    target_turn_id: self.resolved_turn_id.clone(),
                    target_run_id: Some(expected_run.clone()),
                    through: obs.through,
                };
            }
            return PollStep::KeepPolling;
        }

        if let Some(ref target_turn) = self.resolved_turn_id
            && obs.last_completed_turn_id.as_deref() == Some(target_turn.as_str())
        {
            return PollStep::ReadyToRead {
                target_turn_id: Some(target_turn.clone()),
                target_run_id: None,
                through: obs.through,
            };
        }

        PollStep::KeepPolling
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOutboxReply {
    Text(String),
    NonTextUpdate,
    Empty,
}

pub fn extract_bot_reply_from_outbox(
    outbox: &Value,
    baseline_through: u64,
    target_turn_id: &str,
) -> BotOutboxReply {
    let Some(messages) = outbox["messages"].as_array() else {
        return BotOutboxReply::Empty;
    };
    let selected: Vec<&Value> = messages
        .iter()
        .filter(|msg| {
            msg["sequence"]
                .as_u64()
                .is_some_and(|seq| seq > baseline_through)
                && msg["turnId"].as_str() == Some(target_turn_id)
        })
        .collect();
    if selected.is_empty() {
        return BotOutboxReply::Empty;
    }

    let mut texts = Vec::new();
    let mut has_non_text = false;
    for msg in selected {
        let text = msg["text"].as_str().map(str::trim).unwrap_or_default();
        if !text.is_empty() {
            texts.push(text);
        }
        let has_attachments = msg["attachments"]
            .as_array()
            .is_some_and(|items| !items.is_empty());
        let has_choices = msg["choices"].is_object();
        if has_attachments || has_choices {
            has_non_text = true;
        }
    }

    if !texts.is_empty() {
        BotOutboxReply::Text(texts.join("\n\n"))
    } else if has_non_text {
        BotOutboxReply::NonTextUpdate
    } else {
        BotOutboxReply::Empty
    }
}

pub fn extract_assistant_reply_from_history(
    page: &Value,
    target_turn_id: Option<&str>,
    target_run_id: Option<&str>,
) -> Option<String> {
    if page["kind"].as_str() != Some("ready") {
        return None;
    }
    let chunks = page["chunks"].as_array()?;
    let body_chunks: Vec<&Value> = chunks
        .iter()
        .filter(|chunk| {
            chunk["role"].as_str() == Some("assistant")
                && chunk["field"].as_str() == Some("body")
                && chunk["sourceCitation"].as_bool() != Some(true)
        })
        .collect();
    if body_chunks.is_empty() {
        return None;
    }

    // Prefer target_run_id over target_turn_id when known so an earlier turn's
    // completed reply can never leak into a newly started run.
    let matched: Vec<&Value> = if let Some(run_id) = target_run_id {
        body_chunks
            .iter()
            .copied()
            .filter(|chunk| chunk["runId"].as_str() == Some(run_id))
            .collect()
    } else {
        let turn_id = target_turn_id?;
        body_chunks
            .iter()
            .copied()
            .filter(|chunk| chunk["turnId"].as_str() == Some(turn_id))
            .collect()
    };

    if matched.is_empty() {
        return None;
    }

    let has_final_output = matched
        .iter()
        .any(|chunk| chunk["finalOutput"].as_bool() == Some(true));
    let mut combined = String::new();
    for chunk in matched {
        if has_final_output && chunk["finalOutput"].as_bool() != Some(true) {
            continue;
        }
        if let Some(piece) = chunk["text"].as_str() {
            combined.push_str(piece);
        }
    }

    let trimmed = combined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCandidate {
    pub root_id: String,
    pub host_name: String,
    pub connected: bool,
    pub has_agent: bool,
    pub generation: Option<u64>,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultHostSelection {
    NotPaired,
    Offline,
    Ambiguous(Vec<String>),
    Selected { root_id: String, generation: u64 },
}

pub fn select_default_host(
    has_configured_hosts: bool,
    hosts: &[HostCandidate],
) -> DefaultHostSelection {
    if !has_configured_hosts {
        return DefaultHostSelection::NotPaired;
    }

    let active_configured: Vec<&HostCandidate> = hosts.iter().filter(|h| !h.paused).collect();
    if active_configured.len() > 1 {
        let mut names: Vec<String> = active_configured
            .iter()
            .map(|h| h.host_name.clone())
            .collect();
        names.sort();
        return DefaultHostSelection::Ambiguous(names);
    }

    let ready: Vec<&HostCandidate> = active_configured
        .into_iter()
        .filter(|h| h.connected && h.has_agent && h.generation.is_some())
        .collect();
    match ready.as_slice() {
        [] => DefaultHostSelection::Offline,
        [only] => DefaultHostSelection::Selected {
            root_id: only.root_id.clone(),
            generation: only.generation.expect("checked generation"),
        },
        many => {
            let mut names: Vec<String> = many.iter().map(|h| h.host_name.clone()).collect();
            names.sort();
            DefaultHostSelection::Ambiguous(names)
        }
    }
}

pub fn filter_and_rank_sessions(
    sessions: Vec<SessionEntityDto>,
    query: Option<&str>,
) -> Vec<SessionEntityDto> {
    let needle = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);

    let mut baka = Vec::new();
    let mut others = Vec::new();
    for item in sessions {
        if let Some(ref needle) = needle {
            let matches = item.title.to_lowercase().contains(needle)
                || item.host_name.to_lowercase().contains(needle);
            if !matches {
                continue;
            }
        }
        if item.is_baka {
            baka.push(item);
        } else {
            others.push(item);
        }
    }
    baka.extend(others);
    baka
}

pub fn format_spoken_reply(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_fence = false;
    let mut skipped_code = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            if in_fence {
                skipped_code = true;
            }
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches(['#', '-', '*', '>', ' '])
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(cleaned);
    }

    if out.is_empty() {
        if skipped_code {
            out.push_str("Baka returned a code snippet. Open Maka to view it.");
        } else {
            out.push_str("Baka finished replying. Open Maka to read the details.");
        }
    }

    truncate_on_char_boundary(&out, max_chars)
}

fn truncate_on_char_boundary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 1 {
        return "…".to_owned();
    }
    let mut truncated: String = text.chars().take(max_chars - 1).collect();
    if let Some(last_space) = truncated.rfind(' ')
        && last_space > truncated.len() / 2
    {
        truncated.truncate(last_space);
    }
    truncated.trim_end().to_owned() + "…"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{ffi::CStr, sync::Mutex};

    #[test]
    fn session_entity_id_rejects_empty_or_delimiter_injection() {
        assert!(SessionEntityId::new("", "s1").is_none());
        assert!(SessionEntityId::new("r1", "").is_none());
        assert!(SessionEntityId::new("r1::evil", "s1").is_none());
        assert!(SessionEntityId::new("r1", "s1::extra").is_none());

        let valid = SessionEntityId::new("root-alpha", "sess-42").expect("valid id");
        assert_eq!(valid.encode(), "root-alpha::sess-42");
        assert_eq!(SessionEntityId::parse(&valid.encode()), Some(valid));
        assert!(SessionEntityId::parse("no-delimiter").is_none());
    }

    #[test]
    fn filter_and_rank_prioritizes_baka_and_matches_case_insensitively() {
        let items = vec![
            SessionEntityDto {
                id: "r1::s1".into(),
                title: "Refactor CI".into(),
                host_name: "Studio Mac".into(),
                is_baka: false,
            },
            SessionEntityDto {
                id: "r1::bot".into(),
                title: "Baka".into(),
                host_name: "Studio Mac".into(),
                is_baka: true,
            },
            SessionEntityDto {
                id: "r2::s2".into(),
                title: "iOS Shortcuts".into(),
                host_name: "Laptop".into(),
                is_baka: false,
            },
        ];

        let all = filter_and_rank_sessions(items.clone(), None);
        assert_eq!(all[0].id, "r1::bot");
        assert_eq!(all.len(), 3);

        let by_host = filter_and_rank_sessions(items.clone(), Some("studio"));
        assert_eq!(
            by_host.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["r1::bot", "r1::s1"]
        );

        let by_title = filter_and_rank_sessions(items, Some("SHORTCUTS"));
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, "r2::s2");
    }

    #[test]
    fn format_spoken_reply_strips_markdown_and_respects_budget() {
        let raw = "## Summary\n\n- **Done**: deployed `v2`\n```rust\nfn main() {}\n```\nAll checks passed.";
        let spoken = format_spoken_reply(raw, 200);
        assert_eq!(spoken, "Summary Done: deployed v2 All checks passed.");

        let code_only = "```swift\nlet x = 1\n```";
        assert_eq!(
            format_spoken_reply(code_only, 200),
            "Baka returned a code snippet. Open Maka to view it."
        );

        let long_cjk = "你好世界".repeat(100);
        let truncated = format_spoken_reply(&long_cjk, 40);
        assert!(truncated.chars().count() <= 40);
        assert!(truncated.ends_with('…'));
    }

    #[tokio::test]
    async fn race_fast_path_handles_fast_waiting_and_timeout_paths() {
        let fast = race_fast_path(
            "root-1".into(),
            "sess-1".into(),
            Duration::from_millis(200),
            async { WaitReplyOutcome::Completed("42".to_owned()) },
        )
        .await;
        assert_eq!(
            fast,
            FastSlowDecision::Completed {
                root_id: "root-1".into(),
                session_id: "sess-1".into(),
                reply: "42".into(),
            }
        );

        let waiting = race_fast_path(
            "root-1".into(),
            "sess-1".into(),
            Duration::from_millis(200),
            async { WaitReplyOutcome::WaitingForUser },
        )
        .await;
        assert_eq!(
            waiting,
            FastSlowDecision::Deferred {
                root_id: "root-1".into(),
                session_id: "sess-1".into(),
                waiting_for_user: true,
            }
        );

        let slow = race_fast_path(
            "root-1".into(),
            "sess-1".into(),
            Duration::from_millis(25),
            async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                WaitReplyOutcome::Completed("late".to_owned())
            },
        )
        .await;
        assert_eq!(
            slow,
            FastSlowDecision::Deferred {
                root_id: "root-1".into(),
                session_id: "sess-1".into(),
                waiting_for_user: false,
            }
        );
    }

    #[test]
    fn bot_outbox_strictly_matches_target_turn_and_never_leaks_other_turns() {
        let outbox = json!({
            "enabled": true,
            "isBot": true,
            "through": 8,
            "messages": [
                { "sequence": 5, "turnId": "turn-old", "text": "Old reply" },
                { "sequence": 6, "turnId": "turn-other", "text": "Unrelated concurrent reply" },
                { "sequence": 7, "turnId": "turn-target", "text": "First part." },
                { "sequence": 8, "turnId": "turn-target", "text": "Second part." }
            ]
        });
        assert_eq!(
            extract_bot_reply_from_outbox(&outbox, 5, "turn-target"),
            BotOutboxReply::Text("First part.\n\nSecond part.".into())
        );
        // Must not fall back to turn-other when turn-target has not emitted yet.
        assert_eq!(
            extract_bot_reply_from_outbox(&outbox, 5, "turn-missing"),
            BotOutboxReply::Empty
        );

        let choice_only = json!({
            "messages": [
                { "sequence": 9, "turnId": "turn-choice", "text": "", "choices": { "id": "c1" } }
            ]
        });
        assert_eq!(
            extract_bot_reply_from_outbox(&choice_only, 8, "turn-choice"),
            BotOutboxReply::NonTextUpdate
        );
    }

    #[test]
    fn queued_message_tracker_never_confuses_earlier_turn_or_foreign_waiting_for_user() {
        assert_eq!(
            parse_send_result(&json!({
                "kind": "queued",
                "sessionId": "s1",
                "messageId": "msg-queued-99",
                "revision": 4
            })),
            SendOutcome::Queued {
                message_id: Some("msg-queued-99".into())
            }
        );

        let mut tracker = ReplyPollTracker::new(None, Some("msg-queued-99".into()));
        assert!(tracker.needs_message_binding());

        // Foreign run waiting for user must not trigger WaitingForUser for our queued message.
        let foreign_wait = parse_observation(&json!({
            "through": 20,
            "lastCompletedTurnId": "turn-1",
            "latestRunId": "run-1",
            "run": { "runId": "run-1", "turnId": "turn-1", "state": "waiting_for_user" }
        }));
        assert_eq!(tracker.observe(&foreign_wait), PollStep::KeepPolling);

        // Foreign turn finishes while our queued message is still unbound: must keep polling.
        let foreign_done = parse_observation(&json!({
            "through": 21,
            "lastCompletedTurnId": "turn-1",
            "latestRunId": "run-1",
            "run": null
        }));
        assert_eq!(tracker.observe(&foreign_done), PollStep::KeepPolling);

        // Bind queued message via history lookup.
        let history_page = json!({
            "kind": "ready",
            "chunks": [
                { "role": "user", "messageId": "msg-queued-99", "turnId": "turn-2", "runId": "run-2", "text": "Hi" }
            ]
        });
        let binding = find_user_message_binding(&history_page, "msg-queued-99").expect("binding");
        assert_eq!(binding.turn_id.as_deref(), Some("turn-2"));
        assert_eq!(binding.run_id.as_deref(), Some("run-2"));
        tracker.bind_message(binding);
        assert!(!tracker.needs_message_binding());

        // Now waiting_for_user on our bound run triggers WaitingForUser.
        let our_wait = parse_observation(&json!({
            "through": 22,
            "lastCompletedTurnId": "turn-1",
            "latestRunId": "run-2",
            "run": { "runId": "run-2", "turnId": "turn-2", "state": "waiting_for_user" }
        }));
        assert_eq!(tracker.observe(&our_wait), PollStep::WaitingForUser);

        // Completion of our bound run/turn becomes ReadyToRead.
        let our_done = parse_observation(&json!({
            "through": 25,
            "lastCompletedTurnId": "turn-2",
            "latestRunId": "run-2",
            "run": null
        }));
        assert_eq!(
            tracker.observe(&our_done),
            PollStep::ReadyToRead {
                target_turn_id: Some("turn-2".into()),
                target_run_id: Some("run-2".into()),
                through: Some(25),
            }
        );
    }

    #[test]
    fn sanitize_send_rejection_matches_all_contract_variants() {
        for variant in [
            "model_unavailable",
            "workspace_unavailable",
            "mcp_trust_required",
            "skills_unavailable",
            "turn_stopped",
            "original_operation_unsettled",
        ] {
            let msg = sanitize_send_rejection(variant);
            assert_ne!(
                msg,
                sanitize_send_rejection("unknown_future_variant"),
                "expected dedicated message for {variant}"
            );
        }
    }

    #[test]
    fn select_default_host_handles_server_only_and_rejects_multi_host_drift() {
        assert_eq!(
            select_default_host(false, &[]),
            DefaultHostSelection::NotPaired
        );
        // Server enrolled with no connected hosts yet must report Offline, not NotPaired.
        assert_eq!(
            select_default_host(true, &[]),
            DefaultHostSelection::Offline
        );

        let single_server = vec![HostCandidate {
            root_id: "srv-root".into(),
            host_name: "Office Mac".into(),
            connected: true,
            has_agent: true,
            generation: Some(7),
            paused: false,
        }];
        assert_eq!(
            select_default_host(true, &single_server),
            DefaultHostSelection::Selected {
                root_id: "srv-root".into(),
                generation: 7,
            }
        );

        // Two unpaused computers: must require explicit Session even if one is temporarily offline.
        let multi = vec![
            HostCandidate {
                root_id: "root-a".into(),
                host_name: "Studio Mac".into(),
                connected: false,
                has_agent: false,
                generation: None,
                paused: false,
            },
            HostCandidate {
                root_id: "root-b".into(),
                host_name: "MacBook".into(),
                connected: true,
                has_agent: true,
                generation: Some(9),
                paused: false,
            },
        ];
        assert_eq!(
            select_default_host(true, &multi),
            DefaultHostSelection::Ambiguous(vec!["MacBook".into(), "Studio Mac".into()])
        );

        // If the second computer is explicitly paused, the sole active computer is selected deterministically.
        let mut one_paused = multi;
        one_paused[0].paused = true;
        assert_eq!(
            select_default_host(true, &one_paused),
            DefaultHostSelection::Selected {
                root_id: "root-b".into(),
                generation: 9,
            }
        );
    }

    #[test]
    fn extract_assistant_reply_prefers_run_id_and_skips_thinking_and_citations() {
        let page = json!({
            "kind": "ready",
            "through": 50,
            "chunks": [
                {
                    "role": "assistant",
                    "field": "body",
                    "turnId": "turn-1",
                    "runId": "run-1",
                    "finalOutput": true,
                    "text": "Stale reply"
                },
                {
                    "role": "assistant",
                    "field": "thinking",
                    "turnId": "turn-2",
                    "runId": "run-2",
                    "text": "Internal thought"
                },
                {
                    "role": "assistant",
                    "field": "body",
                    "turnId": "turn-2",
                    "runId": "run-2",
                    "finalOutput": true,
                    "text": "Build is green"
                },
                {
                    "role": "assistant",
                    "field": "body",
                    "turnId": "turn-2",
                    "runId": "run-2",
                    "finalOutput": true,
                    "sourceCitation": true,
                    "text": "[1] ci.yml"
                }
            ]
        });

        assert_eq!(
            extract_assistant_reply_from_history(&page, Some("turn-1"), Some("run-2")).as_deref(),
            Some("Build is green")
        );
        assert_eq!(
            extract_assistant_reply_from_history(&page, None, Some("run-missing")),
            None
        );
    }

    #[test]
    fn callback_handle_invokes_exactly_once_and_fires_fallback_on_drop() {
        extern "C" fn capture(ctx: *mut c_void, json: *const c_char) {
            let log = unsafe { &*(ctx as *const Mutex<Vec<String>>) };
            let text = unsafe { CStr::from_ptr(json) }
                .to_string_lossy()
                .into_owned();
            log.lock().unwrap().push(text);
        }

        let log = Mutex::new(Vec::<String>::new());
        let ctx = (&log as *const Mutex<Vec<String>>)
            .cast_mut()
            .cast::<c_void>();

        let normal = CallbackHandle::new(ctx, Some(capture), r#"{"fallback":true}"#);
        normal.invoke(&json!({"ok": 1}));
        assert_eq!(log.lock().unwrap().as_slice(), &[r#"{"ok":1}"#]);

        {
            let _dropped = CallbackHandle::new(ctx, Some(capture), r#"{"fallback":true}"#);
        }
        assert_eq!(
            log.lock().unwrap().as_slice(),
            &[r#"{"ok":1}"#, r#"{"fallback":true}"#]
        );

        let null_cb = CallbackHandle::new(std::ptr::null_mut(), None, r#"{"fallback":true}"#);
        drop(null_cb);
    }

    #[test]
    fn deferred_and_unconfirmed_outcomes_do_not_promise_dynamic_island_or_blind_retry() {
        let deferred = AskBakaOutcome::deferred("r1".into(), "s1".into(), "Baka");
        assert!(
            !deferred
                .spoken_reply
                .as_deref()
                .unwrap()
                .contains("Dynamic Island")
        );

        let unconfirmed = AskBakaOutcome::unconfirmed("r1".into(), "s1".into());
        assert_eq!(unconfirmed.kind, "deferred");
        assert!(
            unconfirmed
                .spoken_reply
                .as_deref()
                .unwrap()
                .contains("check before trying again")
        );
    }

    #[tokio::test]
    async fn resolve_user_message_binding_uses_tail_and_before_cursors_never_message_position() {
        // 1. Direct hit on first tail page (also simulates fast Bot turn finishing before first poll).
        let seen_requests = Mutex::new(Vec::<Value>::new());
        let fast_hit = resolve_user_message_binding(
            "bot-sess",
            "msg-fast",
            Some(40),
            MESSAGE_BINDING_MAX_PAGES,
            |req| {
                seen_requests.lock().unwrap().push(req);
                async {
                    Some(json!({
                        "kind": "ready",
                        "through": 40,
                        "chunks": [
                            { "role": "user", "messageId": "msg-fast", "turnId": "turn-fast", "runId": "run-fast", "text": "Ping" }
                        ],
                        "before": null
                    }))
                }
            },
        )
        .await
        .expect("fast turn binding");
        assert_eq!(fast_hit.turn_id.as_deref(), Some("turn-fast"));
        assert_eq!(fast_hit.run_id.as_deref(), Some("run-fast"));
        {
            let reqs = seen_requests.lock().unwrap();
            assert_eq!(reqs.len(), 1);
            assert_eq!(reqs[0]["position"]["kind"], "tail");
            assert_ne!(reqs[0]["position"]["kind"], "message");
        }

        // Fast Bot completion: tracker saw idle on first poll without running state,
        // resolved turn_id via tail history, then reads exact turn from botOutbox.
        let mut tracker = ReplyPollTracker::new(Some("run-fast".into()), Some("msg-fast".into()));
        let fast_obs = parse_observation(&json!({
            "through": 40,
            "lastCompletedTurnId": "turn-fast",
            "latestRunId": "run-fast",
            "run": null
        }));
        assert!(tracker.needs_message_binding());
        tracker.bind_message(fast_hit);
        assert_eq!(
            tracker.observe(&fast_obs),
            PollStep::ReadyToRead {
                target_turn_id: Some("turn-fast".into()),
                target_run_id: Some("run-fast".into()),
                through: Some(40),
            }
        );
        let outbox = json!({
            "messages": [
                { "sequence": 1, "turnId": "turn-prev", "text": "Old" },
                { "sequence": 2, "turnId": "turn-fast", "text": "Pong from Baka." }
            ]
        });
        assert_eq!(
            extract_bot_reply_from_outbox(&outbox, 1, "turn-fast"),
            BotOutboxReply::Text("Pong from Baka.".into())
        );

        // 2. Paginated hit across before cursor with locked through fence.
        let paged_requests = Mutex::new(Vec::<Value>::new());
        let cursor_page_1 =
            json!({ "field": "body", "position": { "turn": 3, "index": 0 }, "offset": 0 });
        let paged_hit = resolve_user_message_binding(
            "sess-paged",
            "msg-older",
            None,
            MESSAGE_BINDING_MAX_PAGES,
            |req| {
                let page_idx = {
                    let mut guard = paged_requests.lock().unwrap();
                    guard.push(req);
                    guard.len()
                };
                let cursor = cursor_page_1.clone();
                async move {
                    if page_idx == 1 {
                        Some(json!({
                            "kind": "ready",
                            "through": 99,
                            "chunks": [
                                { "role": "assistant", "turnId": "turn-newer", "runId": "run-newer", "text": "Newer output" }
                            ],
                            "before": cursor
                        }))
                    } else {
                        Some(json!({
                            "kind": "ready",
                            "through": 99,
                            "chunks": [
                                { "role": "user", "messageId": "msg-older", "turnId": "turn-older", "runId": "run-older", "text": "Earlier prompt" }
                            ],
                            "before": null
                        }))
                    }
                }
            },
        )
        .await
        .expect("paged binding");
        assert_eq!(paged_hit.turn_id.as_deref(), Some("turn-older"));
        assert_eq!(paged_hit.run_id.as_deref(), Some("run-older"));
        {
            let reqs = paged_requests.lock().unwrap();
            assert_eq!(reqs.len(), 2);
            assert_eq!(reqs[0]["position"]["kind"], "tail");
            assert_eq!(reqs[1]["position"]["kind"], "before");
            assert_eq!(reqs[1]["position"]["cursor"], cursor_page_1);
            assert_eq!(reqs[1]["through"], 99);
            assert!(reqs.iter().all(|r| r["position"]["kind"] != "message"));
        }

        // 3. Respects max_pages cap when message is absent and before cursor keeps repeating.
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let missing = resolve_user_message_binding("sess-cap", "msg-absent", Some(10), 3, |_| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async {
                Some(json!({
                    "kind": "ready",
                    "through": 10,
                    "chunks": [],
                    "before": { "field": "body", "position": { "turn": 1, "index": 0 }, "offset": 0 }
                }))
            }
        })
        .await;
        assert_eq!(missing, None);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }
}
