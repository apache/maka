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
use serde_json::Value;

pub const DEFAULT_FAST_PATH_TIMEOUT: Duration = Duration::from_secs(10);
pub const SESSION_LIST_TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
pub const SESSION_HOST_RPC_TIMEOUT: Duration = Duration::from_secs(3);
pub const ASK_PREFLIGHT_RPC_TIMEOUT: Duration = Duration::from_secs(4);
pub const POLL_RPC_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_SPOKEN_CHARS: usize = 320;
pub const LIVE_ACTIVITY_FRESHNESS_SECS: f64 = 300.0;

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
            "{target_label} is still working on your request. Track progress in the Dynamic Island."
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
        let message = format!(
            "{target_label} needs your input to continue. Open Maka or check the Dynamic Island."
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
        "archived" | "session_archived" => {
            "This chat is archived. Choose an active chat or leave Session empty to ask Baka."
        }
        "busy" | "rate_limited" | "queue_full" => {
            "Baka is busy right now. Please try again in a moment."
        }
        "not_found" | "session_not_found" => "The selected chat is no longer available.",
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
    DeferredToLiveActivity {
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
        return FastSlowDecision::DeferredToLiveActivity {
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
        Ok(WaitReplyOutcome::WaitingForUser) => FastSlowDecision::DeferredToLiveActivity {
            root_id,
            session_id,
            waiting_for_user: true,
        },
        Ok(WaitReplyOutcome::Failed(message)) => FastSlowDecision::Failed {
            code: "execution_failed",
            message,
        },
        Err(_) => FastSlowDecision::DeferredToLiveActivity {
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
    Started { run_id: Option<String> },
    Queued,
    Rejected { reason: String },
    Other,
}

pub fn parse_send_result(value: &Value) -> SendOutcome {
    match value["kind"].as_str() {
        Some("started") => SendOutcome::Started {
            run_id: value["runId"].as_str().map(str::to_owned),
        },
        Some("queued") => SendOutcome::Queued,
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
    baseline_turn_id: Option<String>,
    baseline_through: u64,
    expected_run_id: Option<String>,
    observed_expected_turn_id: Option<String>,
}

impl ReplyPollTracker {
    pub fn new(baseline: &ObservationSnapshot, expected_run_id: Option<String>) -> Self {
        Self {
            baseline_turn_id: baseline.last_completed_turn_id.clone(),
            baseline_through: baseline.through.unwrap_or(0),
            expected_run_id,
            observed_expected_turn_id: None,
        }
    }

    pub fn observe(&mut self, obs: &ObservationSnapshot) -> PollStep {
        if let Some(ref active_state) = obs.active_run {
            if let Some(ref expected) = self.expected_run_id
                && obs.active_run_id.as_deref() == Some(expected.as_str())
                && obs.active_run_turn_id.is_some()
            {
                self.observed_expected_turn_id = obs.active_run_turn_id.clone();
            }
            return match active_state {
                ActiveRunState::WaitingForUser => PollStep::WaitingForUser,
                ActiveRunState::Admitted | ActiveRunState::Running => PollStep::KeepPolling,
            };
        }

        if let Some(ref expected) = self.expected_run_id {
            if obs.latest_run_id.as_deref() != Some(expected.as_str()) {
                return PollStep::KeepPolling;
            }
            let target_turn_id = self.observed_expected_turn_id.clone().or_else(|| {
                obs.last_completed_turn_id
                    .as_ref()
                    .filter(|turn| Some(turn.as_str()) != self.baseline_turn_id.as_deref())
                    .cloned()
            });
            return PollStep::ReadyToRead {
                target_turn_id,
                target_run_id: Some(expected.clone()),
                through: obs.through,
            };
        }

        let turn_advanced = obs.last_completed_turn_id.is_some()
            && obs.last_completed_turn_id.as_deref() != self.baseline_turn_id.as_deref();
        let through_advanced = obs.through.is_some_and(|t| t > self.baseline_through);
        if turn_advanced && through_advanced {
            return PollStep::ReadyToRead {
                target_turn_id: obs.last_completed_turn_id.clone(),
                target_run_id: obs.latest_run_id.clone(),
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
    target_turn_id: Option<&str>,
) -> BotOutboxReply {
    let Some(messages) = outbox["messages"].as_array() else {
        return BotOutboxReply::Empty;
    };
    let post_baseline: Vec<&Value> = messages
        .iter()
        .filter(|msg| {
            msg["sequence"]
                .as_u64()
                .is_some_and(|seq| seq > baseline_through)
        })
        .collect();
    if post_baseline.is_empty() {
        return BotOutboxReply::Empty;
    }

    let selected: Vec<&Value> = if let Some(turn_id) = target_turn_id {
        let matched: Vec<&Value> = post_baseline
            .iter()
            .copied()
            .filter(|msg| msg["turnId"].as_str() == Some(turn_id))
            .collect();
        if matched.is_empty() {
            post_baseline
        } else {
            matched
        }
    } else {
        post_baseline
    };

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveActivitySnapshot {
    pub running: i32,
    pub waiting: i32,
    pub observed_at: f64,
    pub offline_waiting: bool,
}

pub fn merge_deferred_live_activity(
    previous: Option<LiveActivitySnapshot>,
    now: f64,
    waiting_for_user: bool,
) -> LiveActivitySnapshot {
    let fresh = previous.filter(|snap| {
        let age = now - snap.observed_at;
        (0.0..LIVE_ACTIVITY_FRESHNESS_SECS).contains(&age)
            && (snap.running > 0 || snap.waiting > 0 || snap.offline_waiting)
    });
    match fresh {
        Some(prev) => LiveActivitySnapshot {
            running: if waiting_for_user {
                prev.running
            } else {
                prev.running.max(1)
            },
            waiting: if waiting_for_user {
                prev.waiting.max(1)
            } else {
                prev.waiting
            },
            observed_at: now,
            offline_waiting: prev.offline_waiting,
        },
        None => LiveActivitySnapshot {
            running: i32::from(!waiting_for_user),
            waiting: i32::from(waiting_for_user),
            observed_at: now,
            offline_waiting: false,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedHostCandidate {
    pub root_id: String,
    pub connection_id: u64,
    pub has_agent: bool,
}

pub fn select_preferred_root(candidates: &[ConnectedHostCandidate]) -> Option<String> {
    candidates
        .iter()
        .filter(|host| host.has_agent)
        .max_by(|a, b| {
            a.connection_id
                .cmp(&b.connection_id)
                .then_with(|| b.root_id.cmp(&a.root_id))
        })
        .map(|host| host.root_id.clone())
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
            FastSlowDecision::DeferredToLiveActivity {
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
            FastSlowDecision::DeferredToLiveActivity {
                root_id: "root-1".into(),
                session_id: "sess-1".into(),
                waiting_for_user: false,
            }
        );
    }

    #[test]
    fn bot_outbox_extracts_only_post_baseline_send_user_messages() {
        let outbox = json!({
            "enabled": true,
            "isBot": true,
            "through": 7,
            "messages": [
                { "sequence": 5, "turnId": "turn-old", "text": "Old reply" },
                { "sequence": 6, "turnId": "turn-new", "text": "First part." },
                { "sequence": 7, "turnId": "turn-new", "text": "Second part." }
            ]
        });
        assert_eq!(
            extract_bot_reply_from_outbox(&outbox, 5, Some("turn-new")),
            BotOutboxReply::Text("First part.\n\nSecond part.".into())
        );
        assert_eq!(
            extract_bot_reply_from_outbox(&outbox, 7, Some("turn-new")),
            BotOutboxReply::Empty
        );

        let choice_only = json!({
            "messages": [
                { "sequence": 8, "turnId": "turn-choice", "text": "", "choices": { "id": "c1" } }
            ]
        });
        assert_eq!(
            extract_bot_reply_from_outbox(&choice_only, 7, Some("turn-choice")),
            BotOutboxReply::NonTextUpdate
        );
    }

    #[test]
    fn poll_tracker_ignores_stale_turns_until_expected_run_completes() {
        let baseline = parse_observation(&json!({
            "through": 10,
            "lastCompletedTurnId": "turn-1",
            "latestRunId": "run-1",
            "run": null,
            "session": { "title": "Release Checklist" }
        }));
        assert_eq!(baseline.session_title.as_deref(), Some("Release Checklist"));

        let mut tracker = ReplyPollTracker::new(&baseline, Some("run-2".into()));

        // An earlier queued turn completes before run-2 starts: must not be mistaken for run-2.
        let earlier = parse_observation(&json!({
            "through": 12,
            "lastCompletedTurnId": "turn-1b",
            "latestRunId": "run-1b",
            "run": null
        }));
        assert_eq!(tracker.observe(&earlier), PollStep::KeepPolling);

        // run-2 runs with turn-2, then completes.
        let active = parse_observation(&json!({
            "through": 13,
            "lastCompletedTurnId": "turn-1b",
            "latestRunId": "run-2",
            "run": { "runId": "run-2", "turnId": "turn-2", "state": "running" }
        }));
        assert_eq!(tracker.observe(&active), PollStep::KeepPolling);

        let done = parse_observation(&json!({
            "through": 15,
            "lastCompletedTurnId": "turn-2",
            "latestRunId": "run-2",
            "run": null
        }));
        assert_eq!(
            tracker.observe(&done),
            PollStep::ReadyToRead {
                target_turn_id: Some("turn-2".into()),
                target_run_id: Some("run-2".into()),
                through: Some(15),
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
    fn merge_deferred_live_activity_preserves_existing_multi_task_counts() {
        let existing = LiveActivitySnapshot {
            running: 3,
            waiting: 1,
            observed_at: 1000.0,
            offline_waiting: true,
        };
        let merged_running = merge_deferred_live_activity(Some(existing), 1010.0, false);
        assert_eq!(merged_running.running, 3);
        assert_eq!(merged_running.waiting, 1);
        assert!(merged_running.offline_waiting);

        let merged_waiting = merge_deferred_live_activity(
            Some(LiveActivitySnapshot {
                running: 2,
                waiting: 0,
                observed_at: 1000.0,
                offline_waiting: false,
            }),
            1020.0,
            true,
        );
        assert_eq!(merged_waiting.running, 2);
        assert_eq!(merged_waiting.waiting, 1);

        let stale = merge_deferred_live_activity(Some(existing), 1400.0, false);
        assert_eq!(stale.running, 1);
        assert_eq!(stale.waiting, 0);
        assert!(!stale.offline_waiting);
    }

    #[test]
    fn select_preferred_root_picks_latest_connected_agent_host() {
        let hosts = vec![
            ConnectedHostCandidate {
                root_id: "aaaa".into(),
                connection_id: 2,
                has_agent: true,
            },
            ConnectedHostCandidate {
                root_id: "bbbb".into(),
                connection_id: 9,
                has_agent: false,
            },
            ConnectedHostCandidate {
                root_id: "cccc".into(),
                connection_id: 5,
                has_agent: true,
            },
        ];
        assert_eq!(select_preferred_root(&hosts).as_deref(), Some("cccc"));
    }
}
