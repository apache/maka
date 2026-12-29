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

//! Deterministic, strictly read-only runtime snapshot aggregator for Baka sessions.
//!
//! Reuses authoritative host state (baka_work_items, read_open_choices, scheduler
//! catalog, read-only active discovery status, goal, todo checklist, and queued room
//! mentions) without introducing a second task-state classification or any write side effect.

use super::{baka::is_baka_choice_expired, *};
use maka_agent_facts::message::{MessageOrigin, RootSourceMessage};
use maka_agent_state::queue::Placement;
use maka_assistant::todo::Status as TodoStatus;
use maka_scheduler::task::{Outcome as ScheduleOutcome, Status as ScheduleStatus};
use maka_tools::ToolDefinition;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use tokio_util::sync::CancellationToken;

pub(super) const NAME: &str = "GetRuntimeSnapshot";

pub(super) const DEFAULT_MAX_WORK_ITEMS: usize = 8;
pub(super) const HARD_MAX_WORK_ITEMS: usize = 16;

pub(super) const DEFAULT_MAX_OPEN_CHOICES: usize = 8;
pub(super) const HARD_MAX_OPEN_CHOICES: usize = 16;

pub(super) const DEFAULT_MAX_SCHEDULES: usize = 6;
pub(super) const HARD_MAX_SCHEDULES: usize = 16;

pub(super) const DEFAULT_MAX_DISCOVERY: usize = 6;
pub(super) const HARD_MAX_DISCOVERY: usize = 16;

pub(super) const DEFAULT_MAX_TODOS: usize = 10;
pub(super) const HARD_MAX_TODOS: usize = 20;

pub(super) const DEFAULT_MAX_ROOM_MENTIONS: usize = 6;
pub(super) const HARD_MAX_ROOM_MENTIONS: usize = 16;

pub(super) const DEFAULT_MAX_BYTES: usize = 8_192;
pub(super) const MIN_SNAPSHOT_BYTES: usize = 1_024;
pub(super) const HARD_MAX_BYTES: usize = 16_384;

const MAX_QUEUE_SCAN: usize = 64;
const MAX_MEMBERS_PER_WORK_ITEM: usize = 4;
const RECENT_DELIVERY_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

const MAX_TITLE_CHARS: usize = 96;
const MAX_DETAIL_CHARS: usize = 120;
const MAX_PROMPT_CHARS: usize = 140;
const MAX_ERROR_CHARS: usize = 140;
const MAX_OBJECTIVE_CHARS: usize = 160;
const MAX_NOTE_CHARS: usize = 120;
const MAX_TODO_CHARS: usize = 120;
const MAX_AUTHOR_CHARS: usize = 48;
const MAX_PREVIEW_CHARS: usize = 120;
const SHORT_ID_LEN: usize = 8;

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RuntimeSnapshotInput {
    /// Maximum active work items to include (default 8, max 16).
    #[serde(default)]
    pub max_work_items: Option<usize>,
    /// Maximum open choice cards to include (default 8, max 16).
    #[serde(default)]
    pub max_open_choices: Option<usize>,
    /// Maximum scheduled tasks to include (default 6, max 16).
    #[serde(default)]
    pub max_schedules: Option<usize>,
    /// Maximum discovery tasks to include (default 6, max 16).
    #[serde(default)]
    pub max_discovery: Option<usize>,
    /// Maximum pending todo items to include (default 10, max 20).
    #[serde(default)]
    pub max_todos: Option<usize>,
    /// Maximum pending room mentions to include (default 6, max 16).
    #[serde(default)]
    pub max_room_mentions: Option<usize>,
    /// Maximum serialized JSON byte budget (default 8192, min 1024, max 16384).
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeSnapshotOptions {
    pub max_work_items: usize,
    pub max_open_choices: usize,
    pub max_schedules: usize,
    pub max_discovery: usize,
    pub max_todos: usize,
    pub max_room_mentions: usize,
    pub max_bytes: usize,
}

impl Default for RuntimeSnapshotOptions {
    fn default() -> Self {
        Self {
            max_work_items: DEFAULT_MAX_WORK_ITEMS,
            max_open_choices: DEFAULT_MAX_OPEN_CHOICES,
            max_schedules: DEFAULT_MAX_SCHEDULES,
            max_discovery: DEFAULT_MAX_DISCOVERY,
            max_todos: DEFAULT_MAX_TODOS,
            max_room_mentions: DEFAULT_MAX_ROOM_MENTIONS,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl RuntimeSnapshotOptions {
    pub(super) fn from_input(input: RuntimeSnapshotInput) -> Self {
        Self {
            max_work_items: input
                .max_work_items
                .unwrap_or(DEFAULT_MAX_WORK_ITEMS)
                .clamp(1, HARD_MAX_WORK_ITEMS),
            max_open_choices: input
                .max_open_choices
                .unwrap_or(DEFAULT_MAX_OPEN_CHOICES)
                .clamp(1, HARD_MAX_OPEN_CHOICES),
            max_schedules: input
                .max_schedules
                .unwrap_or(DEFAULT_MAX_SCHEDULES)
                .clamp(1, HARD_MAX_SCHEDULES),
            max_discovery: input
                .max_discovery
                .unwrap_or(DEFAULT_MAX_DISCOVERY)
                .clamp(1, HARD_MAX_DISCOVERY),
            max_todos: input
                .max_todos
                .unwrap_or(DEFAULT_MAX_TODOS)
                .clamp(1, HARD_MAX_TODOS),
            max_room_mentions: input
                .max_room_mentions
                .unwrap_or(DEFAULT_MAX_ROOM_MENTIONS)
                .clamp(1, HARD_MAX_ROOM_MENTIONS),
            max_bytes: input
                .max_bytes
                .unwrap_or(DEFAULT_MAX_BYTES)
                .clamp(MIN_SNAPSHOT_BYTES, HARD_MAX_BYTES),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerProgressSummary {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkMemberSnapshot {
    pub short_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    pub title: String,
    pub working: bool,
    pub waiting: bool,
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<WorkerProgressSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkItemSnapshot {
    pub id: String,
    pub short_id: String,
    pub title: String,
    pub mode: WorkMode,
    pub bucket: WorkBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_override: Option<WorkItemOverride>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted_needs_you: bool,
    pub member_count: usize,
    pub members: Vec<WorkMemberSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_choice_ids: Vec<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChoiceSnapshotItem {
    pub id: String,
    pub sequence: u64,
    pub prompt: String,
    pub mode: BakaChoiceMode,
    pub option_count: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_other: bool,
    pub created_at: i64,
    pub age_seconds: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScheduleSnapshotItem {
    pub id: String,
    pub title: String,
    pub status: ScheduleStatus,
    pub errored: bool,
    pub pending_fire: bool,
    pub recently_delivered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fire_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fire_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<ScheduleOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoverySnapshotItem {
    pub id: String,
    pub title: String,
    pub status: ScheduleStatus,
    pub errored: bool,
    pub pending_fire: bool,
    pub recently_delivered: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_followup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fire_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fire_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<ScheduleOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GoalSnapshot {
    pub id: String,
    pub status: GoalStatus,
    pub objective: String,
    pub iterations: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    pub consumed_tokens: u64,
    pub usage_incomplete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_tokens: Option<u64>,
    pub elapsed_seconds: u64,
    pub pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TodoSnapshotItem {
    pub status: TodoStatus,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RoomMentionPlacement {
    Steering,
    Followup,
    Held,
}

impl RoomMentionPlacement {
    fn priority(self) -> u8 {
        match self {
            Self::Steering => 0,
            Self::Followup => 1,
            Self::Held => 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoomMentionSnapshot {
    pub room_id: String,
    pub short_room_id: String,
    pub room_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub author: String,
    pub placement: RoomMentionPlacement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkItemCounts {
    pub total: usize,
    pub needs_you: usize,
    pub blocked: usize,
    pub recently_done: usize,
    pub failed: usize,
    pub in_progress: usize,
    pub done: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChoiceCounts {
    pub total: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScheduleCountsSummary {
    pub total: usize,
    pub active: usize,
    pub failed: usize,
    pub recently_delivered: usize,
    pub paused: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoveryCounts {
    pub total: usize,
    pub active: usize,
    pub investigating: usize,
    pub failed: usize,
    pub recently_delivered: usize,
    pub paused: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TodoCounts {
    pub total: usize,
    pub completed: usize,
    pub in_progress: usize,
    pub pending: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoomMentionCounts {
    pub total: usize,
    pub returned: usize,
    pub omitted: usize,
    pub scan_truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotCounts {
    pub work_items: WorkItemCounts,
    pub open_choices: ChoiceCounts,
    pub schedules: ScheduleCountsSummary,
    pub discovery: DiscoveryCounts,
    pub has_active_goal: bool,
    pub todos: TodoCounts,
    pub room_mentions: RoomMentionCounts,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeSnapshot {
    pub schema_version: u32,
    pub captured_at_ms: i64,
    pub session_id: String,
    pub is_empty: bool,
    pub truncated: bool,
    pub budget_truncated: bool,
    pub counts: SnapshotCounts,
    pub work_items: Vec<WorkItemSnapshot>,
    pub open_choices: Vec<ChoiceSnapshotItem>,
    pub schedules: Vec<ScheduleSnapshotItem>,
    pub discovery: Vec<DiscoverySnapshotItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalSnapshot>,
    pub todos: Vec<TodoSnapshotItem>,
    pub room_mentions: Vec<RoomMentionSnapshot>,
}

pub(super) fn tool_definition() -> ToolDefinition {
    ToolDefinition {
        provider: None,
        name: NAME.into(),
        description: "Strictly read-only runtime snapshot of this Baka session: authoritative bakaWorkItems (ordered blocked > newly delivered > failed > running), open choice cards, scheduled tasks, discovery monitors, active goal, pending todos, and queued room mentions. Bounded by Top-K and byte budget with redaction.".into(),
        input_schema: serde_json::to_value(schemars::schema_for!(RuntimeSnapshotInput))
            .expect("GetRuntimeSnapshot schema"),
        output_schema: None,
        freeform: None,
    }
}

pub(super) fn short_session_id(session_id: &str) -> String {
    let char_count = session_id.chars().count();
    if char_count <= SHORT_ID_LEN + 4 {
        return session_id.to_owned();
    }
    let tail: Vec<char> = session_id.chars().rev().take(SHORT_ID_LEN).collect();
    tail.into_iter().rev().collect()
}

const KNOWN_SECRET_PREFIXES: &[&str] = &[
    "sk-",
    "sk_live_",
    "sk_test_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "AKIA",
    "ASIA",
    "AIza",
    "glpat-",
    "npm_",
    "pypi-",
    "hf_",
];

fn has_known_secret_prefix(raw: &str) -> bool {
    KNOWN_SECRET_PREFIXES
        .iter()
        .any(|prefix| raw.starts_with(prefix) && raw.len() > prefix.len())
}

fn looks_like_secret_token(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | ',' | ';' | ')' | '(' | ']' | '[' | '{' | '}' | '.' | ':'
        )
    });
    if has_known_secret_prefix(trimmed) {
        return true;
    }
    if trimmed.len() < 12 {
        return false;
    }
    if trimmed.starts_with("eyJ") && trimmed.matches('.').count() >= 2 && trimmed.len() >= 24 {
        return true;
    }
    if !trimmed.contains('/') && !trimmed.contains('\\') {
        if trimmed.len() >= 40 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            return true;
        }
        if trimmed.len() >= 32
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '='))
        {
            let has_upper = trimmed.chars().any(|c| c.is_ascii_uppercase());
            let has_lower = trimmed.chars().any(|c| c.is_ascii_lowercase());
            let has_digit = trimmed.chars().any(|c| c.is_ascii_digit());
            if has_upper && has_lower && has_digit {
                return true;
            }
        }
    }
    false
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("access_key")
        || lower.contains("private_key")
        || lower.contains("credential")
        || lower == "authorization"
        || lower == "auth"
}

fn is_auth_scheme(word: &str) -> bool {
    let bare = word.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | ':' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}'
        )
    });
    bare.eq_ignore_ascii_case("bearer")
        || bare.eq_ignore_ascii_case("basic")
        || bare.eq_ignore_ascii_case("token")
        || bare.eq_ignore_ascii_case("digest")
        || bare.eq_ignore_ascii_case("apikey")
        || bare.eq_ignore_ascii_case("api-key")
}

fn redact_url_userinfo(word: &str) -> Option<String> {
    let scheme_end = word.find("://")?;
    let scheme =
        word[..scheme_end].trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | '[' | '{' | '<'));
    let rest = &word[scheme_end + 3..];
    let at_pos = rest.find('@')?;
    let authority_prefix = &rest[..at_pos];
    if authority_prefix.is_empty()
        || authority_prefix.contains('/')
        || authority_prefix.contains('?')
        || authority_prefix.contains('#')
    {
        return None;
    }
    let is_http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let should_redact = authority_prefix.contains(':')
        || is_http
        || looks_like_secret_token(authority_prefix)
        || is_sensitive_key(authority_prefix);
    if !should_redact {
        return None;
    }
    let mut out = String::with_capacity(word.len());
    out.push_str(&word[..scheme_end + 3]);
    out.push_str("[REDACTED]@");
    out.push_str(&rest[at_pos + 1..]);
    Some(out)
}

pub(crate) fn redact_secrets_in_text(input: &str) -> String {
    if input.contains("PRIVATE KEY-----") {
        return "[REDACTED_PRIVATE_KEY]".to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut redact_next = false;
    for (idx, word) in input.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if redact_next {
            if is_auth_scheme(word) {
                out.push_str(word);
                continue;
            }
            out.push_str("[REDACTED]");
            redact_next = false;
            continue;
        }
        let bare = word
            .trim_end_matches(':')
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | '[' | '{'));
        if bare.eq_ignore_ascii_case("bearer") || bare.eq_ignore_ascii_case("basic") {
            out.push_str(word);
            redact_next = true;
            continue;
        }
        if word.ends_with(':') && is_sensitive_key(bare) {
            out.push_str(word);
            redact_next = true;
            continue;
        }
        if let Some(redacted_url) = redact_url_userinfo(word) {
            out.push_str(&redacted_url);
            continue;
        }
        if let Some((key, val)) = word.split_once('=')
            && (is_sensitive_key(key) || looks_like_secret_token(val))
        {
            out.push_str(key);
            out.push_str("=[REDACTED]");
            continue;
        }
        if let Some((key, val)) = word.split_once(':')
            && !val.is_empty()
            && !val.starts_with("//")
            && (is_sensitive_key(key) || looks_like_secret_token(val))
        {
            out.push_str(key);
            out.push_str(":[REDACTED]");
            continue;
        }
        if looks_like_secret_token(word) {
            out.push_str("[REDACTED]");
        } else {
            out.push_str(word);
        }
    }
    out
}

pub(crate) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let redacted = redact_secrets_in_text(&cleaned);
    truncate_chars(&redacted, max_chars)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let keep = max_chars.saturating_sub(1);
        let mut head: String = truncated.chars().take(keep).collect();
        head.push('…');
        head
    } else {
        truncated
    }
}

fn work_item_is_blocked(item: &WorkItem) -> bool {
    item.bucket == WorkBucket::NeedsYou
        && (item.members.iter().any(|m| m.waiting)
            || !item.open_choices.is_empty()
            || matches!(
                item.status_override,
                Some(WorkItemOverride::Blocked | WorkItemOverride::Proposed)
            ))
}

fn work_item_is_failed(item: &WorkItem) -> bool {
    item.bucket == WorkBucket::NeedsYou && item.members.iter().any(|m| m.failed)
}

fn work_item_is_recently_done(item: &WorkItem, captured_at_ms: i64) -> bool {
    item.bucket == WorkBucket::Done
        && i64::try_from(item.updated_at).is_ok_and(|at| {
            let age = captured_at_ms.saturating_sub(at);
            (0..=RECENT_DELIVERY_WINDOW_MS).contains(&age)
        })
}

/// Reporting order over authoritative WorkItem buckets:
/// blocked > newly delivered (recent Done) > failed > running (InProgress).
fn work_item_priority(item: &WorkItem, captured_at_ms: i64) -> u8 {
    match item.bucket {
        WorkBucket::NeedsYou if work_item_is_blocked(item) => 0,
        WorkBucket::Done if work_item_is_recently_done(item, captured_at_ms) => 1,
        WorkBucket::NeedsYou => 2,
        WorkBucket::InProgress => 3,
        WorkBucket::Done => 4,
    }
}

fn schedule_is_errored(task: &ScheduledSummary) -> bool {
    task.last_error.is_some()
        || matches!(
            task.last_outcome,
            Some(ScheduleOutcome::Failed | ScheduleOutcome::Blocked)
        )
}

fn schedule_is_recently_delivered(task: &ScheduledSummary, captured_at_ms: i64) -> bool {
    task.last_outcome == Some(ScheduleOutcome::Ok)
        && task.last_fire_at.is_some_and(|at| {
            let age = captured_at_ms.saturating_sub(at);
            (0..=RECENT_DELIVERY_WINDOW_MS).contains(&age)
        })
}

fn schedule_priority(task: &ScheduledSummary, captured_at_ms: i64, is_investigating: bool) -> u8 {
    if schedule_is_errored(task) {
        0
    } else if is_investigating || task.pending_fire.is_some() {
        1
    } else if schedule_is_recently_delivered(task, captured_at_ms) {
        2
    } else if task.status == ScheduleStatus::Active {
        3
    } else {
        4
    }
}

fn progress_kind_label(progress: &WorkerProgress) -> String {
    serde_json::to_value(progress.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "working".to_owned())
}

#[allow(clippy::too_many_arguments)]
fn build_snapshot(
    captured_at_ms: i64,
    session_id: &str,
    local_root_id: &str,
    options: RuntimeSnapshotOptions,
    work_items: Vec<WorkItem>,
    progress_rows: &worker_progress::Rows,
    mut open_choices: Vec<BakaOpenChoice>,
    schedules: Vec<ScheduledSummary>,
    discovery_tasks: Vec<ScheduledSummary>,
    active_discovery: Option<(String, ScheduledInvestigation)>,
    goal: Option<GoalDetail>,
    todo_items: Vec<(String, TodoStatus)>,
    mut room_mentions: Vec<RoomMentionSnapshot>,
    room_scan_truncated: bool,
) -> RuntimeSnapshot {
    // 1. Authoritative WorkItems: count every bucket, surface active and recently
    //    delivered items ordered blocked > newly delivered (recent Done) > failed > running.
    let mut needs_you_count = 0usize;
    let mut blocked_count = 0usize;
    let mut recently_done_count = 0usize;
    let mut failed_count = 0usize;
    let mut in_progress_count = 0usize;
    let mut done_count = 0usize;

    let mut surfaced_work: Vec<WorkItem> = Vec::new();
    for item in work_items {
        match item.bucket {
            WorkBucket::NeedsYou => {
                needs_you_count += 1;
                if work_item_is_blocked(&item) {
                    blocked_count += 1;
                }
                if work_item_is_failed(&item) {
                    failed_count += 1;
                }
                surfaced_work.push(item);
            }
            WorkBucket::InProgress => {
                in_progress_count += 1;
                surfaced_work.push(item);
            }
            WorkBucket::Done => {
                done_count += 1;
                if work_item_is_recently_done(&item, captured_at_ms) {
                    recently_done_count += 1;
                    surfaced_work.push(item);
                }
            }
        }
    }
    surfaced_work.sort_by(|a, b| {
        work_item_priority(a, captured_at_ms)
            .cmp(&work_item_priority(b, captured_at_ms))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let total_active_work = surfaced_work.len();
    let work_snapshots: Vec<WorkItemSnapshot> = surfaced_work
        .into_iter()
        .take(options.max_work_items)
        .map(|item| {
            let member_count = item.members.len();
            let mut members = item.members;
            members.sort_by(|a, b| {
                let rank = |m: &WorkMember| -> u8 {
                    if m.waiting {
                        0
                    } else if m.failed {
                        1
                    } else if m.working {
                        2
                    } else {
                        3
                    }
                };
                rank(a)
                    .cmp(&rank(b))
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
                    .then_with(|| a.session_id.cmp(&b.session_id))
            });
            let member_snapshots: Vec<WorkMemberSnapshot> = members
                .into_iter()
                .take(MAX_MEMBERS_PER_WORK_ITEM)
                .map(|member| {
                    let is_local = member.root_id == local_root_id;
                    let progress = if is_local {
                        progress_rows.get(&member.session_id).map(|live| {
                            let detail = sanitize_single_line(&live.detail, MAX_DETAIL_CHARS);
                            WorkerProgressSummary {
                                kind: progress_kind_label(live),
                                detail: (!detail.is_empty()).then_some(detail),
                            }
                        })
                    } else {
                        None
                    };
                    let preview = member
                        .preview
                        .as_deref()
                        .map(|p| sanitize_single_line(p, MAX_PREVIEW_CHARS))
                        .filter(|p| !p.is_empty());
                    WorkMemberSnapshot {
                        short_id: short_session_id(&member.session_id),
                        session_id: member.session_id,
                        root_id: (!is_local).then_some(member.root_id),
                        title: sanitize_single_line(&member.title, MAX_TITLE_CHARS),
                        working: member.working,
                        waiting: member.waiting,
                        failed: member.failed,
                        progress,
                        preview,
                        updated_at: member.updated_at,
                    }
                })
                .collect();
            let open_choice_ids = item
                .open_choices
                .into_iter()
                .map(|card| card.choices.id)
                .collect();
            WorkItemSnapshot {
                short_id: short_session_id(&item.id),
                id: item.id,
                title: sanitize_single_line(&item.title, MAX_TITLE_CHARS),
                mode: item.mode,
                bucket: item.bucket,
                status_override: item.status_override,
                muted_needs_you: item.muted_needs_you,
                member_count,
                members: member_snapshots,
                open_choice_ids,
                updated_at: item.updated_at,
            }
        })
        .collect();
    let returned_work = work_snapshots.len();
    let omitted_work = total_active_work.saturating_sub(returned_work);

    // 2. Open Choice Cards (same authoritative source as format_open_choices, chronological).
    open_choices.sort_by(|a, b| {
        a.sequence
            .cmp(&b.sequence)
            .then_with(|| a.at.cmp(&b.at))
            .then_with(|| a.choices.id.cmp(&b.choices.id))
    });
    let total_open_choices = open_choices.len();
    let choice_items: Vec<ChoiceSnapshotItem> = open_choices
        .into_iter()
        .take(options.max_open_choices)
        .map(|entry| ChoiceSnapshotItem {
            id: entry.choices.id,
            sequence: entry.sequence,
            prompt: sanitize_single_line(&entry.choices.prompt, MAX_PROMPT_CHARS),
            mode: entry.choices.mode,
            option_count: entry.choices.options.len(),
            allow_other: entry.choices.allow_other,
            created_at: entry.at,
            age_seconds: captured_at_ms.saturating_sub(entry.at).max(0) / 1000,
        })
        .collect();
    let returned_open_choices = choice_items.len();
    let omitted_open_choices = total_open_choices.saturating_sub(returned_open_choices);

    // 3. Scheduled Tasks (standard ScheduledTask, excluding Discovery).
    let active_schedules = schedules
        .iter()
        .filter(|task| task.status == ScheduleStatus::Active)
        .count();
    let failed_schedules = schedules
        .iter()
        .filter(|task| schedule_is_errored(task))
        .count();
    let recently_delivered_schedules = schedules
        .iter()
        .filter(|task| schedule_is_recently_delivered(task, captured_at_ms))
        .count();
    let paused_schedules = schedules
        .iter()
        .filter(|task| task.status == ScheduleStatus::Paused)
        .count();
    let mut surfaced_schedules: Vec<ScheduledSummary> = schedules
        .into_iter()
        .filter(|task| {
            schedule_is_errored(task)
                || task.pending_fire.is_some()
                || schedule_is_recently_delivered(task, captured_at_ms)
                || task.status == ScheduleStatus::Active
        })
        .collect();
    surfaced_schedules.sort_by(|a, b| {
        schedule_priority(a, captured_at_ms, false)
            .cmp(&schedule_priority(b, captured_at_ms, false))
            .then_with(|| {
                if schedule_is_errored(a) && schedule_is_errored(b)
                    || schedule_is_recently_delivered(a, captured_at_ms)
                        && schedule_is_recently_delivered(b, captured_at_ms)
                {
                    b.last_fire_at
                        .unwrap_or(b.updated_at)
                        .cmp(&a.last_fire_at.unwrap_or(a.updated_at))
                } else {
                    match (a.next_fire_at, b.next_fire_at) {
                        (Some(na), Some(nb)) => na.cmp(&nb),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    }
                }
            })
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let total_surfaced_schedules = surfaced_schedules.len();
    let schedule_items: Vec<ScheduleSnapshotItem> = surfaced_schedules
        .into_iter()
        .take(options.max_schedules)
        .map(|task| {
            let errored = schedule_is_errored(&task);
            let recently_delivered = schedule_is_recently_delivered(&task, captured_at_ms);
            ScheduleSnapshotItem {
                id: task.id,
                title: sanitize_single_line(&task.title, MAX_TITLE_CHARS),
                status: task.status,
                errored,
                pending_fire: task.pending_fire.is_some(),
                recently_delivered,
                next_fire_at: task.next_fire_at,
                last_fire_at: task.last_fire_at,
                last_outcome: task.last_outcome,
                last_error: task
                    .last_error
                    .as_deref()
                    .map(|err| sanitize_single_line(err, MAX_ERROR_CHARS))
                    .filter(|s| !s.is_empty()),
            }
        })
        .collect();
    let returned_schedules = schedule_items.len();
    let omitted_schedules = total_surfaced_schedules.saturating_sub(returned_schedules);

    // 4. Discovery tasks targeting this Baka session + read-only active investigation phase.
    let active_discovery_id = active_discovery.as_ref().map(|(id, _)| id.as_str());
    let active_discovery_phase = active_discovery.as_ref().map(|(_, inv)| {
        match inv.phase {
            InvestigationPhase::Investigating => "investigating",
            InvestigationPhase::Delivering => "delivering",
            InvestigationPhase::Stopping => "stopping",
        }
        .to_owned()
    });
    let active_discovery_count = discovery_tasks
        .iter()
        .filter(|task| task.status == ScheduleStatus::Active)
        .count();
    let investigating_discovery_count = discovery_tasks
        .iter()
        .filter(|task| active_discovery_id == Some(task.id.as_str()))
        .count();
    let failed_discovery_count = discovery_tasks
        .iter()
        .filter(|task| schedule_is_errored(task))
        .count();
    let recently_delivered_discovery_count = discovery_tasks
        .iter()
        .filter(|task| schedule_is_recently_delivered(task, captured_at_ms))
        .count();
    let paused_discovery_count = discovery_tasks
        .iter()
        .filter(|task| task.status == ScheduleStatus::Paused)
        .count();
    let mut surfaced_discovery: Vec<ScheduledSummary> = discovery_tasks
        .into_iter()
        .filter(|task| {
            active_discovery_id == Some(task.id.as_str())
                || schedule_is_errored(task)
                || task.pending_fire.is_some()
                || schedule_is_recently_delivered(task, captured_at_ms)
                || task.status == ScheduleStatus::Active
        })
        .collect();
    surfaced_discovery.sort_by(|a, b| {
        let a_inv = active_discovery_id == Some(a.id.as_str());
        let b_inv = active_discovery_id == Some(b.id.as_str());
        schedule_priority(a, captured_at_ms, a_inv)
            .cmp(&schedule_priority(b, captured_at_ms, b_inv))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let total_surfaced_discovery = surfaced_discovery.len();
    let discovery_items: Vec<DiscoverySnapshotItem> = surfaced_discovery
        .into_iter()
        .take(options.max_discovery)
        .map(|task| {
            let errored = schedule_is_errored(&task);
            let recently_delivered = schedule_is_recently_delivered(&task, captured_at_ms);
            let active_phase = if active_discovery_id == Some(task.id.as_str()) {
                active_discovery_phase.clone()
            } else {
                None
            };
            DiscoverySnapshotItem {
                id: task.id,
                title: sanitize_single_line(&task.title, MAX_TITLE_CHARS),
                status: task.status,
                errored,
                pending_fire: task.pending_fire.is_some(),
                recently_delivered,
                background_followup: task.background_followup,
                active_phase,
                next_fire_at: task.next_fire_at,
                last_fire_at: task.last_fire_at,
                last_outcome: task.last_outcome,
                last_error: task
                    .last_error
                    .as_deref()
                    .map(|err| sanitize_single_line(err, MAX_ERROR_CHARS))
                    .filter(|s| !s.is_empty()),
            }
        })
        .collect();
    let returned_discovery = discovery_items.len();
    let omitted_discovery = total_surfaced_discovery.saturating_sub(returned_discovery);

    // 5. Active Goal (non-dismissed, non-terminal).
    let goal_item = goal
        .filter(|detail| !detail.dismissed && !detail.status.terminal())
        .map(|detail| GoalSnapshot {
            id: detail.id.to_string(),
            status: detail.status,
            objective: sanitize_single_line(&detail.objective, MAX_OBJECTIVE_CHARS),
            iterations: detail.iterations,
            token_budget: detail.token_budget,
            consumed_tokens: detail.consumed.known,
            usage_incomplete: detail.consumed.missing > 0,
            remaining_tokens: detail.remaining_tokens,
            elapsed_seconds: detail.elapsed_seconds,
            pending: detail.pending,
            note: Some(sanitize_single_line(&detail.note, MAX_NOTE_CHARS))
                .filter(|note| !note.is_empty()),
        });

    // 6. Pending Todos (InProgress before Pending, preserving checklist order).
    let todo_total = todo_items.len();
    let todo_completed = todo_items
        .iter()
        .filter(|(_, status)| *status == TodoStatus::Completed)
        .count();
    let mut in_progress_items = Vec::new();
    let mut pending_items = Vec::new();
    for (content, status) in todo_items {
        match status {
            TodoStatus::InProgress => in_progress_items.push(TodoSnapshotItem {
                status,
                content: sanitize_single_line(&content, MAX_TODO_CHARS),
            }),
            TodoStatus::Pending => pending_items.push(TodoSnapshotItem {
                status,
                content: sanitize_single_line(&content, MAX_TODO_CHARS),
            }),
            TodoStatus::Completed => {}
        }
    }
    let todo_in_progress = in_progress_items.len();
    let todo_pending = pending_items.len();
    let todo_unfinished_total = todo_in_progress.saturating_add(todo_pending);
    let todos: Vec<TodoSnapshotItem> = in_progress_items
        .into_iter()
        .chain(pending_items)
        .take(options.max_todos)
        .collect();
    let returned_todos = todos.len();
    let omitted_todos = todo_unfinished_total.saturating_sub(returned_todos);

    // 7. Pending Room mentions: Steering > Followup > Held, preserving queue order.
    let total_room_mentions = room_mentions.len();
    room_mentions.sort_by_key(|item| item.placement.priority());
    room_mentions.truncate(options.max_room_mentions);
    let returned_room_mentions = room_mentions.len();
    let omitted_room_mentions = total_room_mentions.saturating_sub(returned_room_mentions);

    let is_empty = total_active_work == 0
        && total_open_choices == 0
        && total_surfaced_schedules == 0
        && total_surfaced_discovery == 0
        && goal_item.is_none()
        && todo_unfinished_total == 0
        && total_room_mentions == 0;

    let mut snapshot = RuntimeSnapshot {
        schema_version: 1,
        captured_at_ms,
        session_id: session_id.to_owned(),
        is_empty,
        truncated: false,
        budget_truncated: false,
        counts: SnapshotCounts {
            work_items: WorkItemCounts {
                total: total_active_work,
                needs_you: needs_you_count,
                blocked: blocked_count,
                recently_done: recently_done_count,
                failed: failed_count,
                in_progress: in_progress_count,
                done: done_count,
                returned: returned_work,
                omitted: omitted_work,
            },
            open_choices: ChoiceCounts {
                total: total_open_choices,
                returned: returned_open_choices,
                omitted: omitted_open_choices,
            },
            schedules: ScheduleCountsSummary {
                total: total_surfaced_schedules,
                active: active_schedules,
                failed: failed_schedules,
                recently_delivered: recently_delivered_schedules,
                paused: paused_schedules,
                returned: returned_schedules,
                omitted: omitted_schedules,
            },
            discovery: DiscoveryCounts {
                total: total_surfaced_discovery,
                active: active_discovery_count,
                investigating: investigating_discovery_count,
                failed: failed_discovery_count,
                recently_delivered: recently_delivered_discovery_count,
                paused: paused_discovery_count,
                returned: returned_discovery,
                omitted: omitted_discovery,
            },
            has_active_goal: goal_item.is_some(),
            todos: TodoCounts {
                total: todo_total,
                completed: todo_completed,
                in_progress: todo_in_progress,
                pending: todo_pending,
                returned: returned_todos,
                omitted: omitted_todos,
            },
            room_mentions: RoomMentionCounts {
                total: total_room_mentions,
                returned: returned_room_mentions,
                omitted: omitted_room_mentions,
                scan_truncated: room_scan_truncated,
            },
        },
        work_items: work_snapshots,
        open_choices: choice_items,
        schedules: schedule_items,
        discovery: discovery_items,
        goal: goal_item,
        todos,
        room_mentions,
    };

    enforce_byte_budget(&mut snapshot, options.max_bytes);
    snapshot.truncated = snapshot.budget_truncated
        || snapshot.counts.work_items.omitted > 0
        || snapshot.counts.open_choices.omitted > 0
        || snapshot.counts.schedules.omitted > 0
        || snapshot.counts.discovery.omitted > 0
        || snapshot.counts.todos.omitted > 0
        || snapshot.counts.room_mentions.omitted > 0
        || snapshot.counts.room_mentions.scan_truncated;
    snapshot
}

fn serialized_len(snapshot: &RuntimeSnapshot) -> usize {
    serde_json::to_vec(snapshot).map_or(usize::MAX, |bytes| bytes.len())
}

fn enforce_byte_budget(snapshot: &mut RuntimeSnapshot, max_bytes: usize) {
    if serialized_len(snapshot) <= max_bytes {
        return;
    }
    snapshot.budget_truncated = true;
    snapshot.truncated = true;

    // Trim lowest-priority signals first from the tail until within byte budget.
    while serialized_len(snapshot) > max_bytes {
        if snapshot.todos.pop().is_some() {
            snapshot.counts.todos.returned = snapshot.todos.len();
            snapshot.counts.todos.omitted = snapshot.counts.todos.omitted.saturating_add(1);
            continue;
        }
        if snapshot.discovery.pop().is_some() {
            snapshot.counts.discovery.returned = snapshot.discovery.len();
            snapshot.counts.discovery.omitted = snapshot.counts.discovery.omitted.saturating_add(1);
            continue;
        }
        if snapshot.schedules.pop().is_some() {
            snapshot.counts.schedules.returned = snapshot.schedules.len();
            snapshot.counts.schedules.omitted = snapshot.counts.schedules.omitted.saturating_add(1);
            continue;
        }
        if snapshot.room_mentions.pop().is_some() {
            snapshot.counts.room_mentions.returned = snapshot.room_mentions.len();
            snapshot.counts.room_mentions.omitted =
                snapshot.counts.room_mentions.omitted.saturating_add(1);
            continue;
        }
        if snapshot.work_items.pop().is_some() {
            snapshot.counts.work_items.returned = snapshot.work_items.len();
            snapshot.counts.work_items.omitted =
                snapshot.counts.work_items.omitted.saturating_add(1);
            continue;
        }
        if snapshot.open_choices.pop().is_some() {
            snapshot.counts.open_choices.returned = snapshot.open_choices.len();
            snapshot.counts.open_choices.omitted =
                snapshot.counts.open_choices.omitted.saturating_add(1);
            continue;
        }
        if let Some(goal) = snapshot.goal.as_mut() {
            if goal.note.take().is_some() {
                continue;
            }
            if goal.objective.chars().count() > 48 {
                goal.objective = truncate_chars(&goal.objective, 48);
                continue;
            }
        }
        if snapshot.goal.take().is_some() {
            continue;
        }
        break;
    }
}

fn placement_kind(placement: &Placement) -> RoomMentionPlacement {
    match placement {
        Placement::Steering { .. } => RoomMentionPlacement::Steering,
        Placement::Followup | Placement::Completion { .. } => RoomMentionPlacement::Followup,
        Placement::Held => RoomMentionPlacement::Held,
    }
}

impl Owner {
    pub(crate) async fn collect_runtime_snapshot(
        self: &Arc<Self>,
        session_id: &str,
        options: RuntimeSnapshotOptions,
        cancellation: &CancellationToken,
    ) -> Result<RuntimeSnapshot, String> {
        if !self.settings.baka || !self.baka.is(session_id) {
            return Err("runtime_snapshot_requires_baka_session".into());
        }
        if self.session(session_id).await?.archived {
            return Err("baka_unavailable".into());
        }
        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }

        let captured_at_ms = i64::try_from(now()).map_err(|_| "agent_clock_invalid".to_owned())?;

        // 1. Authoritative bakaWorkItems (strictly read-only; no second task-state model).
        let work_items = self
            .baka_work_items()
            .await
            .map_err(|error| format!("runtime_snapshot_work_items_failed: {error}"))?
            .items;
        let progress_rows = self.progress.snapshot(session_id);

        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }

        // 2. Open Choice Cards (same authoritative source as format_open_choices; zero writes).
        let expire_policy = self.baka_choice_auto_expire_policy().await?;
        let open_choices: Vec<BakaOpenChoice> = self
            .baka
            .read_open_choices(session_id)
            .await
            .map_err(|error| format!("runtime_snapshot_choices_failed: {error}"))?
            .into_iter()
            .filter(|item| {
                item.choices.is_open()
                    && !is_baka_choice_expired(item.at, captured_at_ms, expire_policy)
            })
            .collect();

        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }

        // 3 & 4. Scheduled Tasks & Discovery (strictly read-only catalog + active investigation).
        let mut schedules = Vec::new();
        let mut discovery_tasks = Vec::new();
        let mut active_discovery = None;
        if self.settings.scheduled_tasks {
            let catalog = self
                .scheduler
                .load()
                .await
                .map_err(|error| format!("runtime_snapshot_schedules_failed: {error}"))?;
            let mut seen_schedule_ids = HashSet::new();
            let mut seen_discovery_ids = HashSet::new();
            for saved in catalog.plans.values() {
                match &saved.plan.task.effect {
                    ScheduledEffect::Discovery { target, .. } => {
                        if target.session_id == session_id
                            && seen_discovery_ids.insert(saved.plan.task.id.clone())
                        {
                            discovery_tasks.push(saved.summary());
                        }
                    }
                    _ => {
                        if seen_schedule_ids.insert(saved.plan.task.id.clone()) {
                            schedules.push(saved.summary());
                        }
                    }
                }
            }
            active_discovery = self
                .scheduler
                .read_active_discovery()
                .await
                .map_err(|error| format!("runtime_snapshot_discovery_failed: {error}"))?;
        }

        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }

        // 5. Active Goal (strictly read-only).
        let goal = if self.settings.goals {
            self.goal(GoalRead {
                session_id: session_id.to_owned(),
            })
            .await
            .map_err(|error| format!("runtime_snapshot_goal_failed: {error}"))?
            .current
        } else {
            None
        };

        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }

        // 6. Checklist / Todo (strictly read-only).
        let todo_items = if self.settings.todo {
            self.todo
                .items(session_id)
                .await
                .map_err(|error| format!("runtime_snapshot_todos_failed: {error}"))?
        } else {
            Vec::new()
        };

        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }

        // 7. Pending Room Mentions addressed to this Baka session (strictly read-only queue read).
        let queue = self.durable.queue();
        let pending_queue = queue
            .read(session_id.to_owned())
            .await
            .map_err(|error| format!("runtime_snapshot_room_mentions_failed: {error}"))?;
        let room_scan_truncated = pending_queue.entries.len() > MAX_QUEUE_SCAN;
        let mut room_titles = BTreeMap::<String, String>::new();
        let mut room_mentions = Vec::new();
        for entry in pending_queue.entries.into_iter().take(MAX_QUEUE_SCAN) {
            if cancellation.is_cancelled() {
                return Err("cancelled".into());
            }
            let bytes = queue
                .content(
                    session_id.to_owned(),
                    entry.request.id.clone(),
                    entry.request.source.clone(),
                )
                .await
                .map_err(|error| format!("runtime_snapshot_room_mentions_failed: {error}"))?;
            let source: RootSourceMessage = serde_json::from_slice(&bytes)
                .map_err(|error| format!("runtime_snapshot_room_mentions_failed: {error}"))?;
            let placement = placement_kind(&entry.placement);
            match source.message.origin {
                Some(MessageOrigin::Room {
                    root_id,
                    session_id: room_id,
                    message_id,
                    author,
                    ..
                }) => {
                    let room_title = if let Some(cached) = room_titles.get(&room_id) {
                        cached.clone()
                    } else {
                        let resolved = if root_id.is_none() {
                            self.session(&room_id)
                                .await
                                .ok()
                                .map(|s| {
                                    sanitize_single_line(&s.configuration.title, MAX_TITLE_CHARS)
                                })
                                .filter(|t| !t.is_empty())
                                .unwrap_or_else(|| short_session_id(&room_id))
                        } else {
                            short_session_id(&room_id)
                        };
                        room_titles.insert(room_id.clone(), resolved.clone());
                        resolved
                    };
                    let preview = decisions::turn_input_text(&source.message.content)
                        .map(|text| sanitize_single_line(&text, MAX_PREVIEW_CHARS))
                        .filter(|text| !text.is_empty());
                    room_mentions.push(RoomMentionSnapshot {
                        short_room_id: short_session_id(&room_id),
                        room_id,
                        room_title,
                        root_id,
                        message_id: Some(message_id),
                        author: sanitize_single_line(&author.to_string(), MAX_AUTHOR_CHARS),
                        placement,
                        preview,
                    });
                }
                Some(MessageOrigin::RoomSpace {
                    room_id, space_id, ..
                }) => {
                    let room_title = if let Some(cached) = room_titles.get(&room_id) {
                        cached.clone()
                    } else {
                        let resolved = self
                            .session(&room_id)
                            .await
                            .ok()
                            .map(|s| sanitize_single_line(&s.configuration.title, MAX_TITLE_CHARS))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| short_session_id(&room_id));
                        room_titles.insert(room_id.clone(), resolved.clone());
                        resolved
                    };
                    let preview = decisions::turn_input_text(&source.message.content)
                        .map(|text| sanitize_single_line(&text, MAX_PREVIEW_CHARS))
                        .filter(|text| !text.is_empty());
                    room_mentions.push(RoomMentionSnapshot {
                        short_room_id: short_session_id(&room_id),
                        room_id,
                        room_title,
                        root_id: None,
                        message_id: None,
                        author: sanitize_single_line(
                            &format!("space:{space_id}"),
                            MAX_AUTHOR_CHARS,
                        ),
                        placement,
                        preview,
                    });
                }
                _ => {}
            }
        }

        Ok(build_snapshot(
            captured_at_ms,
            session_id,
            &self.data_source.state_domain,
            options,
            work_items,
            &progress_rows,
            open_choices,
            schedules,
            discovery_tasks,
            active_discovery,
            goal,
            todo_items,
            room_mentions,
            room_scan_truncated,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai, reply, tool_call};
    use maka_goal::goal::Meter;
    use serde_json::json;

    const LOCAL_ROOT: &str = "root-local";

    #[allow(clippy::too_many_arguments)]
    fn sample_work_item(
        id: &str,
        title: &str,
        bucket: WorkBucket,
        status_override: Option<WorkItemOverride>,
        waiting: bool,
        failed: bool,
        working: bool,
        updated_at: u64,
    ) -> WorkItem {
        WorkItem {
            id: id.to_owned(),
            title: title.to_owned(),
            mode: WorkMode::Delegated,
            bucket,
            status_override,
            members: vec![WorkMember {
                root_id: LOCAL_ROOT.to_owned(),
                session_id: format!("sess-{id}"),
                title: title.to_owned(),
                adopted: false,
                archived: false,
                working,
                waiting,
                failed,
                preview: Some(format!("preview for {id}")),
                updated_at,
            }],
            open_choices: Vec::new(),
            muted_needs_you: false,
            updated_at,
        }
    }

    fn sample_choice(seq: u64, id: &str, prompt: &str, at: i64) -> BakaOpenChoice {
        BakaOpenChoice {
            sequence: seq,
            turn_id: Some("turn-1".to_owned()),
            at,
            choices: BakaChoicePrompt {
                id: id.to_owned(),
                prompt: prompt.to_owned(),
                mode: BakaChoiceMode::Single,
                options: vec![
                    BakaChoiceOption {
                        id: "yes".to_owned(),
                        label: "Yes".to_owned(),
                        description: None,
                    },
                    BakaChoiceOption {
                        id: "no".to_owned(),
                        label: "No".to_owned(),
                        description: None,
                    },
                ],
                allow_other: false,
                resolution: None,
            },
        }
    }

    fn sample_schedule(
        id: &str,
        title: &str,
        status: ScheduleStatus,
        next_fire_at: Option<i64>,
        last_fire_at: Option<i64>,
        last_outcome: Option<ScheduleOutcome>,
        last_error: Option<&str>,
    ) -> ScheduledSummary {
        ScheduledSummary {
            id: id.to_owned(),
            revision: 1,
            title: title.to_owned(),
            session_id: "baka-1".to_owned(),
            session_title: None,
            home_room_session_id: None,
            home_room_title: None,
            workspace_path: "/tmp".to_owned(),
            schedule: ScheduleSummary::Script { every_seconds: 300 },
            timezone: "UTC".to_owned(),
            starts_new_session: false,
            script: false,
            approved: true,
            status,
            background_followup: false,
            next_fire_at,
            last_fire_at,
            last_outcome,
            fire_count: 1,
            created_at: 1000,
            updated_at: last_fire_at.unwrap_or(1000),
            pending_fire: None,
            last_error: last_error.map(str::to_owned),
        }
    }

    fn sample_goal(status: GoalStatus, objective: &str, dismissed: bool) -> GoalDetail {
        GoalDetail {
            id: uuid::Uuid::nil(),
            revision: 1,
            objective: objective.to_owned(),
            status,
            iterations: 3,
            token_budget: Some(100_000),
            consumed: Meter {
                known: 25_000,
                missing: 0,
            },
            remaining_tokens: Some(75_000),
            elapsed_seconds: 120,
            retry_at: None,
            created_at: 1_000,
            pending: false,
            dismissed,
            report: None,
            note: "All checks green".to_owned(),
        }
    }

    #[test]
    fn empty_state_returns_clean_deterministic_snapshot() {
        let progress = worker_progress::Rows::new();
        let snap = build_snapshot(
            1_700_000_000_000,
            "baka-empty",
            LOCAL_ROOT,
            RuntimeSnapshotOptions::default(),
            Vec::new(),
            &progress,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            None,
            Vec::new(),
            Vec::new(),
            false,
        );
        assert_eq!(snap.schema_version, 1);
        assert_eq!(snap.session_id, "baka-empty");
        assert!(snap.is_empty);
        assert!(!snap.truncated);
        assert!(!snap.budget_truncated);
        assert_eq!(snap.counts.work_items.total, 0);
        assert_eq!(snap.counts.open_choices.total, 0);
        assert_eq!(snap.counts.schedules.total, 0);
        assert_eq!(snap.counts.discovery.total, 0);
        assert!(!snap.counts.has_active_goal);
        assert_eq!(snap.counts.todos.total, 0);
        assert_eq!(snap.counts.room_mentions.total, 0);
        assert!(snap.work_items.is_empty());
        assert!(snap.open_choices.is_empty());
        assert!(snap.schedules.is_empty());
        assert!(snap.discovery.is_empty());
        assert!(snap.goal.is_none());
        assert!(snap.todos.is_empty());
        assert!(snap.room_mentions.is_empty());
        let json = serde_json::to_value(&snap).expect("serialize empty snapshot");
        assert!(
            json.get("goal").is_none(),
            "goal should be omitted when None"
        );
    }

    #[test]
    fn mixed_signals_sort_by_authoritative_priority_and_respect_top_k() {
        let now_ms = 1_700_000_000_000i64;
        let work_items = vec![
            sample_work_item(
                "w-stale-done",
                "Settled last week",
                WorkBucket::Done,
                None,
                false,
                false,
                false,
                (now_ms - 500_000_000) as u64,
            ),
            sample_work_item(
                "w-running",
                "Still running",
                WorkBucket::InProgress,
                None,
                false,
                false,
                true,
                (now_ms - 80_000) as u64,
            ),
            sample_work_item(
                "w-failed",
                "Build failed",
                WorkBucket::NeedsYou,
                None,
                false,
                true,
                false,
                (now_ms - 70_000) as u64,
            ),
            sample_work_item(
                "w-delivered",
                "PR ready for review",
                WorkBucket::Done,
                None,
                false,
                false,
                false,
                (now_ms - 30_000) as u64,
            ),
            sample_work_item(
                "w-blocked",
                "Needs approval",
                WorkBucket::NeedsYou,
                None,
                true,
                false,
                false,
                (now_ms - 50_000) as u64,
            ),
        ];
        let choices = vec![
            sample_choice(12, "c-2", "Second choice", now_ms - 60_000),
            sample_choice(5, "c-1", "First choice", now_ms - 100_000),
            sample_choice(20, "c-3", "Third choice", now_ms - 10_000),
        ];
        let schedules = vec![
            sample_schedule(
                "s-paused",
                "Paused task",
                ScheduleStatus::Paused,
                None,
                Some(now_ms - 500_000_000),
                Some(ScheduleOutcome::Ok),
                None,
            ),
            sample_schedule(
                "s-active-only",
                "Active soon",
                ScheduleStatus::Active,
                Some(now_ms + 3_000),
                Some(now_ms - 500_000_000),
                Some(ScheduleOutcome::Ok),
                None,
            ),
            sample_schedule(
                "s-delivered",
                "Fresh report",
                ScheduleStatus::Active,
                Some(now_ms + 9_000),
                Some(now_ms - 30_000),
                Some(ScheduleOutcome::Ok),
                None,
            ),
            sample_schedule(
                "s-failed",
                "Failed check",
                ScheduleStatus::Active,
                Some(now_ms + 8_000),
                Some(now_ms - 20_000),
                Some(ScheduleOutcome::Failed),
                Some("timeout reaching API"),
            ),
        ];
        let discovery = vec![
            sample_schedule(
                "d-active",
                "Daily monitor",
                ScheduleStatus::Active,
                Some(now_ms + 10_000),
                None,
                None,
                None,
            ),
            sample_schedule(
                "d-investigating",
                "Release watch",
                ScheduleStatus::Active,
                Some(now_ms + 20_000),
                None,
                None,
                None,
            ),
            sample_schedule(
                "d-failed",
                "CI watch",
                ScheduleStatus::Active,
                Some(now_ms + 30_000),
                Some(now_ms - 5_000),
                Some(ScheduleOutcome::Failed),
                Some("rate limited"),
            ),
        ];
        let active_discovery = Some((
            "d-investigating".to_owned(),
            ScheduledInvestigation {
                session_id: "inv-sess".to_owned(),
                turn_id: "inv-turn".to_owned(),
                phase: InvestigationPhase::Investigating,
            },
        ));
        let todos = vec![
            ("Done task".to_owned(), TodoStatus::Completed),
            ("Pending one".to_owned(), TodoStatus::Pending),
            ("Active item".to_owned(), TodoStatus::InProgress),
            ("Pending two".to_owned(), TodoStatus::Pending),
        ];
        let room_mentions = vec![
            RoomMentionSnapshot {
                room_id: "room-held".to_owned(),
                short_room_id: "room-held".to_owned(),
                room_title: "Held Room".to_owned(),
                root_id: None,
                message_id: Some("m-3".to_owned()),
                author: "alice".to_owned(),
                placement: RoomMentionPlacement::Held,
                preview: Some("later".to_owned()),
            },
            RoomMentionSnapshot {
                room_id: "room-steer".to_owned(),
                short_room_id: "room-steer".to_owned(),
                room_title: "Urgent Room".to_owned(),
                root_id: None,
                message_id: Some("m-1".to_owned()),
                author: "bob".to_owned(),
                placement: RoomMentionPlacement::Steering,
                preview: Some("ping @baka".to_owned()),
            },
            RoomMentionSnapshot {
                room_id: "room-follow".to_owned(),
                short_room_id: "room-follow".to_owned(),
                room_title: "Ops Room".to_owned(),
                root_id: None,
                message_id: Some("m-2".to_owned()),
                author: "carol".to_owned(),
                placement: RoomMentionPlacement::Followup,
                preview: Some("status check".to_owned()),
            },
        ];

        let options = RuntimeSnapshotOptions {
            max_work_items: 3,
            max_open_choices: 2,
            max_schedules: 2,
            max_discovery: 2,
            max_todos: 2,
            max_room_mentions: 2,
            max_bytes: DEFAULT_MAX_BYTES,
        };
        let progress = worker_progress::Rows::new();

        let snap = build_snapshot(
            now_ms,
            "baka-mixed",
            LOCAL_ROOT,
            options,
            work_items,
            &progress,
            choices,
            schedules,
            discovery,
            active_discovery,
            Some(sample_goal(GoalStatus::Active, "Ship PR 1", false)),
            todos,
            room_mentions,
            false,
        );

        assert!(!snap.is_empty);
        assert!(snap.truncated);
        assert!(!snap.budget_truncated);

        let work_ids: Vec<&str> = snap.work_items.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(work_ids, vec!["w-blocked", "w-delivered", "w-failed"]);
        assert_eq!(snap.counts.work_items.total, 4);
        assert_eq!(snap.counts.work_items.needs_you, 2);
        assert_eq!(snap.counts.work_items.blocked, 1);
        assert_eq!(snap.counts.work_items.recently_done, 1);
        assert_eq!(snap.counts.work_items.failed, 1);
        assert_eq!(snap.counts.work_items.in_progress, 1);
        assert_eq!(snap.counts.work_items.done, 2);
        assert_eq!(snap.counts.work_items.returned, 3);
        assert_eq!(snap.counts.work_items.omitted, 1);

        let choice_ids: Vec<&str> = snap.open_choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(choice_ids, vec!["c-1", "c-2"]);
        assert_eq!(snap.open_choices[0].age_seconds, 100);
        assert_eq!(snap.counts.open_choices.total, 3);
        assert_eq!(snap.counts.open_choices.omitted, 1);

        let sched_ids: Vec<&str> = snap.schedules.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(sched_ids, vec!["s-failed", "s-delivered"]);
        assert_eq!(snap.counts.schedules.active, 3);
        assert_eq!(snap.counts.schedules.failed, 1);
        assert_eq!(snap.counts.schedules.recently_delivered, 1);
        assert_eq!(snap.counts.schedules.paused, 1);
        assert_eq!(snap.counts.schedules.omitted, 1);

        let disc_ids: Vec<&str> = snap.discovery.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(disc_ids, vec!["d-failed", "d-investigating"]);
        assert_eq!(
            snap.discovery[1].active_phase.as_deref(),
            Some("investigating")
        );
        assert_eq!(snap.counts.discovery.investigating, 1);
        assert_eq!(snap.counts.discovery.failed, 1);
        assert_eq!(snap.counts.discovery.omitted, 1);

        assert!(snap.counts.has_active_goal);
        assert_eq!(snap.goal.as_ref().unwrap().objective, "Ship PR 1");

        assert_eq!(snap.counts.todos.total, 4);
        assert_eq!(snap.counts.todos.completed, 1);
        assert_eq!(snap.counts.todos.in_progress, 1);
        assert_eq!(snap.counts.todos.pending, 2);
        assert_eq!(snap.counts.todos.omitted, 1);
        assert_eq!(snap.todos[0].status, TodoStatus::InProgress);
        assert_eq!(snap.todos[1].content, "Pending one");

        let room_ids: Vec<&str> = snap
            .room_mentions
            .iter()
            .map(|r| r.room_id.as_str())
            .collect();
        assert_eq!(room_ids, vec!["room-steer", "room-follow"]);
        assert_eq!(snap.counts.room_mentions.total, 3);
        assert_eq!(snap.counts.room_mentions.omitted, 1);
    }

    #[test]
    fn byte_budget_trims_lowest_priority_sections_deterministically() {
        let now_ms = 1_700_000_000_000i64;
        let work_items: Vec<WorkItem> = (0..5)
            .map(|i| {
                sample_work_item(
                    &format!("work-{i}"),
                    &format!("Work item number {i} with extra diagnostic summary text"),
                    WorkBucket::InProgress,
                    None,
                    false,
                    false,
                    true,
                    100 + i as u64,
                )
            })
            .collect();
        let choices = vec![sample_choice(
            1,
            "critical-decision",
            "Approve production rollout?",
            now_ms - 100_000,
        )];
        let schedules: Vec<ScheduledSummary> = (0..4)
            .map(|i| {
                sample_schedule(
                    &format!("sched-{i}"),
                    &format!("Scheduled check number {i} running periodically"),
                    ScheduleStatus::Active,
                    Some(now_ms + 2_000 + i),
                    None,
                    None,
                    None,
                )
            })
            .collect();
        let todos: Vec<(String, TodoStatus)> = (0..6)
            .map(|i| {
                (
                    format!("Pending todo item {i} with detailed checklist description"),
                    TodoStatus::Pending,
                )
            })
            .collect();

        let budget = 1_200;
        let progress = worker_progress::Rows::new();
        let snap = build_snapshot(
            now_ms,
            "baka-budget",
            LOCAL_ROOT,
            RuntimeSnapshotOptions {
                max_bytes: budget,
                ..RuntimeSnapshotOptions::default()
            },
            work_items,
            &progress,
            choices,
            schedules,
            Vec::new(),
            None,
            None,
            todos,
            Vec::new(),
            false,
        );

        let bytes = serde_json::to_vec(&snap).expect("serialize budgeted snapshot");
        assert!(
            bytes.len() <= budget,
            "serialized size {} exceeded budget {budget}",
            bytes.len()
        );
        assert!(snap.truncated);
        assert!(snap.budget_truncated);
        assert_eq!(snap.open_choices.len(), 1);
        assert_eq!(snap.open_choices[0].id, "critical-decision");
        assert!(snap.todos.is_empty());
        assert_eq!(snap.counts.todos.omitted, 6);

        // Multi-byte UTF-8 (Chinese + emoji) under tight byte budget must truncate safely with valid UTF-8.
        let utf8_goal = sample_goal(
            GoalStatus::Active,
            "推进多语言运行态快照与字节预算截断边界验证 🚀🔥✨ 并确保中文与表情符号在极端紧凑预算下绝不触发非法 UTF-8 切片恐慌 🎯",
            false,
        );
        let utf8_todos = vec![
            (
                "检查多字节字符截断与预算保护逻辑 🧪🚀 防止按字节索引切坏 UTF-8 边界".to_owned(),
                TodoStatus::InProgress,
            ),
            (
                "验证中文标题与表情符号在压缩后仍保持合法 JSON 📦✅".to_owned(),
                TodoStatus::Pending,
            ),
        ];
        let tight_budget = 1_220;
        let utf8_snap = build_snapshot(
            now_ms,
            "baka-utf8-budget",
            LOCAL_ROOT,
            RuntimeSnapshotOptions {
                max_bytes: tight_budget,
                ..RuntimeSnapshotOptions::default()
            },
            Vec::new(),
            &progress,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Some(utf8_goal),
            utf8_todos,
            Vec::new(),
            false,
        );
        let utf8_bytes = serde_json::to_vec(&utf8_snap).expect("serialize utf8 budgeted snapshot");
        assert!(
            utf8_bytes.len() <= tight_budget,
            "utf8 serialized size {} exceeded tight budget {tight_budget}",
            utf8_bytes.len()
        );
        let utf8_str = std::str::from_utf8(&utf8_bytes).expect("valid utf8 JSON");
        let roundtrip: RuntimeSnapshot =
            serde_json::from_str(utf8_str).expect("roundtrip valid utf8 snapshot");
        assert!(roundtrip.truncated);
        assert!(roundtrip.budget_truncated);
        assert!(roundtrip.counts.has_active_goal);
        assert!(
            roundtrip
                .goal
                .as_ref()
                .is_some_and(|g| g.objective.ends_with('…')),
            "expected multi-byte UTF-8 goal objective to be truncated cleanly: {:?}",
            roundtrip.goal
        );
    }

    #[test]
    fn terminal_or_dismissed_goal_is_excluded() {
        let progress = worker_progress::Rows::new();
        let achieved = build_snapshot(
            1_700_000_000_000,
            "baka-goal",
            LOCAL_ROOT,
            RuntimeSnapshotOptions::default(),
            Vec::new(),
            &progress,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Some(sample_goal(GoalStatus::Achieved, "Done", false)),
            Vec::new(),
            Vec::new(),
            false,
        );
        assert!(achieved.goal.is_none());
        assert!(!achieved.counts.has_active_goal);

        let dismissed = build_snapshot(
            1_700_000_000_000,
            "baka-goal",
            LOCAL_ROOT,
            RuntimeSnapshotOptions::default(),
            Vec::new(),
            &progress,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Some(sample_goal(GoalStatus::Active, "Dismissed", true)),
            Vec::new(),
            Vec::new(),
            false,
        );
        assert!(dismissed.goal.is_none());
        assert!(!dismissed.counts.has_active_goal);
    }

    #[test]
    fn secret_redaction_strips_tokens_credentials_and_control_chars() {
        let raw = "Bearer super_secret_jwt_12345 api_key=abc1234567890 ghp_1234567890abcdefghij https://alice:s3cr3t@example.com/repo\nnext";
        let sanitized = sanitize_single_line(raw, 200);
        assert!(!sanitized.contains("super_secret_jwt_12345"), "{sanitized}");
        assert!(!sanitized.contains("abc1234567890"), "{sanitized}");
        assert!(!sanitized.contains("ghp_1234567890"), "{sanitized}");
        assert!(!sanitized.contains("s3cr3t"), "{sanitized}");
        assert!(!sanitized.contains('\n'), "{sanitized}");
        assert!(sanitized.contains("[REDACTED]"), "{sanitized}");

        // Authorization headers with auth scheme must preserve the scheme and redact the credential.
        let auth_bearer = sanitize_single_line("Authorization: Bearer myshortsecret", 200);
        assert_eq!(auth_bearer, "Authorization: Bearer [REDACTED]");

        let auth_basic = sanitize_single_line("Authorization: Basic dXNlcjpwYXNz", 200);
        assert_eq!(auth_basic, "Authorization: Basic [REDACTED]");

        // Space-separated sensitive key: value pairs.
        let spaced_token = sanitize_single_line("token: myshortsecret", 200);
        assert_eq!(spaced_token, "token: [REDACTED]");

        let spaced_password = sanitize_single_line("password: p@ss123", 200);
        assert_eq!(spaced_password, "password: [REDACTED]");

        let spaced_api_key = sanitize_single_line("api_key: shortkey99", 200);
        assert_eq!(spaced_api_key, "api_key: [REDACTED]");

        // Colonless URL userinfo token (e.g., GitHub PAT in HTTPS URL).
        let url_pat = sanitize_single_line("https://ghp_1234567890abcdef@github.com/org/repo", 200);
        assert_eq!(url_pat, "https://[REDACTED]@github.com/org/repo");

        let short_url_pat = sanitize_single_line("https://ghp_xxx@github.com/org/repo", 200);
        assert_eq!(short_url_pat, "https://[REDACTED]@github.com/org/repo");

        let pem = "-----BEGIN RSA PRIVATE KEY----- MIIEowIBAAKCAQEA -----END RSA PRIVATE KEY-----";
        assert_eq!(sanitize_single_line(pem, 200), "[REDACTED_PRIVATE_KEY]");
    }

    #[test]
    fn short_session_id_uses_unique_tail_for_long_ids() {
        let a = "ma_aedb02384f4944171d89e65c75f1e4483a1926579e78253d761650e31e170383_8940b8f70194788e449da4b00f0ec0e1";
        let b = "ma_aedb02384f4944171d89e65c75f1e4483a1926579e78253d761650e31e170383_11112222333344445555666677778888";
        assert_eq!(short_session_id(a), "0f0ec0e1");
        assert_eq!(short_session_id(b), "77778888");
        assert_ne!(short_session_id(a), short_session_id(b));
        assert_eq!(short_session_id("worker-1"), "worker-1");
    }

    #[tokio::test]
    async fn runtime_snapshot_is_baka_only_and_fail_closed_for_workers() {
        let (script, _started, _release) = Script::new();
        let mock = mock_ai(script, |_, _, _| async move { reply("ok") }).await;
        let fx = Boundary::open_baka_with_decisions(mock, None).await;

        let baka_id = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await["sessionId"]
            .as_str()
            .expect("baka session id")
            .to_owned();

        let worker_id = fx.create_session_with_tools("ordinary-worker", &[]).await;

        let base = fx.owner.mcp_projects.base_ready().await;
        let catalog = &base.tools;
        let baka_tools = fx
            .owner
            .select_catalog_tools(catalog, Some(&baka_id), None, None);
        assert!(
            baka_tools.definitions().any(|def| def.name == NAME),
            "Baka session must see GetRuntimeSnapshot"
        );
        let worker_tools = fx
            .owner
            .select_catalog_tools(catalog, Some(&worker_id), None, None);
        assert!(
            !worker_tools.definitions().any(|def| def.name == NAME),
            "Ordinary worker session must NOT see GetRuntimeSnapshot"
        );

        let rejected = fx
            .mutate(
                "create",
                json!({
                    "title": "sneaky-worker",
                    "automaticTitle": false,
                    "labels": [],
                    "tools": [NAME],
                    "workspace": {"kind": "directory", "path": fx.ws_path},
                    "backend": fx.backend(),
                }),
            )
            .await;
        assert_eq!(rejected["kind"], "rejected", "{rejected}");

        let stop = CancellationToken::new();
        let denied = fx
            .owner
            .collect_runtime_snapshot(&worker_id, RuntimeSnapshotOptions::default(), &stop)
            .await;
        assert!(
            denied.is_err(),
            "collect_runtime_snapshot must fail-closed for non-Baka session"
        );

        let snapshot = fx
            .owner
            .collect_runtime_snapshot(&baka_id, RuntimeSnapshotOptions::default(), &stop)
            .await
            .expect("Baka session collects empty snapshot cleanly");
        assert_eq!(snapshot.session_id, baka_id);
        assert!(snapshot.is_empty);
        assert!(!snapshot.truncated);

        fx.shutdown().await;
    }

    #[tokio::test]
    async fn baka_tool_invocation_returns_runtime_snapshot_json_and_prompt_guides_progress() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = calls.clone();
        let (script, _started, _release) = Script::new();
        let mock = mock_ai(script, move |_, request, _| {
            let calls = calls_for_mock.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                let payload = serde_json::to_string(&request).unwrap_or_default();
                if n == 0 {
                    assert!(
                        payload.contains("GetRuntimeSnapshot") && payload.contains("DismissChoice"),
                        "expected Baka progress-reporting guidance in system prompt: {payload}"
                    );
                    assert!(
                        !payload.contains("/wn"),
                        "system prompt must not hardcode /wn workflow: {payload}"
                    );
                    tool_call("snap-call-1".into(), NAME, json!({}))
                } else {
                    assert!(
                        payload.contains("schemaVersion")
                            && payload.contains("isEmpty")
                            && payload.contains("workItems")
                            && payload.contains("openChoices")
                            && payload.contains("roomMentions")
                            && payload.contains("discovery")
                            && payload.contains("counts"),
                        "expected structured GetRuntimeSnapshot JSON in follow-up request: {payload}"
                    );
                    tool_call("sleep-call-1".into(), super::super::baka::SLEEP, json!({}))
                }
            }
        })
        .await;

        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let baka_id = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await["sessionId"]
            .as_str()
            .expect("baka session id")
            .to_owned();

        let sent = fx
            .send(
                &baka_id,
                json!({"message": "status?", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&baka_id, &sent).await;
        assert!(
            calls.load(Ordering::SeqCst) >= 2,
            "expected GetRuntimeSnapshot tool call followed by second model turn"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn worker_session_tool_call_to_runtime_snapshot_is_rejected_fail_closed() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = calls.clone();
        let (script, _started, _release) = Script::new();
        let mock = mock_ai(script, move |_, request, _| {
            let calls = calls_for_mock.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    tool_call("sneaky-snap".into(), NAME, json!({}))
                } else {
                    let payload = serde_json::to_string(&request).unwrap_or_default();
                    assert!(
                        !payload.contains("capturedAtMs") && !payload.contains("schemaVersion"),
                        "worker must never receive GetRuntimeSnapshot payload: {payload}"
                    );
                    reply("denied as expected")
                }
            }
        })
        .await;

        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let _baka_id = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await["sessionId"]
            .as_str()
            .expect("baka session id")
            .to_owned();
        let worker_id = fx.create_session_with_tools("ordinary-worker", &[]).await;

        let sent = fx
            .send(
                &worker_id,
                json!({"message": "try snapshot", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&worker_id, &sent).await;
        assert!(
            calls.load(Ordering::SeqCst) >= 2,
            "expected rejected tool call followed by final reply"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn collect_runtime_snapshot_reuses_authoritative_baka_work_items_and_choices() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = calls.clone();
        let (script, _started, _release) = Script::new();
        let mock = mock_ai(script, move |_, _, _| {
            let calls = calls_for_mock.clone();
            async move {
                match calls.fetch_add(1, Ordering::SeqCst) {
                    0 => tool_call(
                        "send-choice".into(),
                        super::super::baka::SEND_USER,
                        json!({
                            "messageId": "m-choice-1",
                            "messages": [{
                                "text": "Need your call",
                                "choices": {
                                    "id": "deploy-gate",
                                    "prompt": "Ship PR 1 now?",
                                    "mode": "single",
                                    "options": [
                                        {"id": "yes", "label": "Ship"},
                                        {"id": "hold", "label": "Hold"}
                                    ]
                                }
                            }]
                        }),
                    ),
                    1 => tool_call(
                        "spawn-worker".into(),
                        "SessionCreate",
                        json!({
                            "title": "Audit security posture",
                            "tools": []
                        }),
                    ),
                    _ => tool_call("sleep-done".into(), super::super::baka::SLEEP, json!({})),
                }
            }
        })
        .await;

        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let baka_id = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await["sessionId"]
            .as_str()
            .expect("baka session id")
            .to_owned();

        let sent = fx
            .send(
                &baka_id,
                json!({"message": "prepare release", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&baka_id, &sent).await;

        let authoritative_work = fx
            .owner
            .baka_work_items()
            .await
            .expect("authoritative bakaWorkItems");
        assert_eq!(authoritative_work.items.len(), 1);

        let stop = CancellationToken::new();
        let snap = fx
            .owner
            .collect_runtime_snapshot(&baka_id, RuntimeSnapshotOptions::default(), &stop)
            .await
            .expect("live runtime snapshot");

        assert!(!snap.is_empty);
        assert_eq!(snap.counts.open_choices.total, 1);
        assert_eq!(snap.open_choices.len(), 1);
        assert_eq!(snap.open_choices[0].id, "deploy-gate");
        assert_eq!(snap.open_choices[0].prompt, "Ship PR 1 now?");
        assert_eq!(snap.open_choices[0].option_count, 2);

        assert_eq!(snap.work_items.len(), 1);
        assert_eq!(snap.work_items[0].id, authoritative_work.items[0].id);
        assert_eq!(
            snap.work_items[0].bucket,
            authoritative_work.items[0].bucket
        );
        assert_eq!(snap.work_items[0].title, "Audit security posture");
        assert_eq!(snap.work_items[0].members.len(), 1);

        fx.shutdown().await;
    }
}
