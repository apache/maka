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

//! Strictly read-only runtime snapshot aggregator for Baka sessions.

use super::{baka::is_baka_choice_expired, *};
use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;
use maka_assistant::todo::Status as TodoStatus;
use maka_scheduler::task::{Outcome as ScheduleOutcome, Status as ScheduleStatus};
use maka_tools::ToolDefinition;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub(super) const NAME: &str = "GetRuntimeSnapshot";

const MAX_WORK_ITEMS: usize = 8;
const MAX_OPEN_CHOICES: usize = 8;
const MAX_SCHEDULES: usize = 6;
const MAX_DISCOVERY: usize = 6;
const MAX_TODOS: usize = 10;
const DEFAULT_MAX_BYTES: usize = 8_192;
const MAX_MEMBERS_PER_WORK_ITEM: usize = 4;
const RECENT_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

const MAX_TITLE_CHARS: usize = 96;
const MAX_TEXT_CHARS: usize = 140;
const MAX_OBJECTIVE_CHARS: usize = 160;

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeSnapshotInput {}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerProgressSummary {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkMemberSnapshot {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    pub title: String,
    pub working: bool,
    pub waiting: bool,
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<WorkerProgressSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    pub updated_at: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkItemSnapshot {
    pub id: String,
    pub title: String,
    pub mode: WorkMode,
    pub bucket: WorkBucket,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_override: Option<WorkItemOverride>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub muted_needs_you: bool,
    pub member_count: usize,
    pub members: Vec<WorkMemberSnapshot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_choice_ids: Vec<String>,
    pub updated_at: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChoiceSnapshotItem {
    pub id: String,
    pub sequence: u64,
    pub prompt: String,
    pub mode: BakaChoiceMode,
    pub option_count: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_other: bool,
    pub created_at: i64,
    pub age_seconds: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskSnapshotItem {
    pub id: String,
    pub title: String,
    pub status: ScheduleStatus,
    pub errored: bool,
    pub pending_fire: bool,
    pub recently_delivered: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub background_followup: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_phase: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_fire_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_fire_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<ScheduleOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GoalSnapshot {
    pub id: String,
    pub status: GoalStatus,
    pub objective: String,
    pub iterations: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    pub consumed_tokens: u64,
    pub usage_incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_tokens: Option<u64>,
    pub elapsed_seconds: u64,
    pub pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TodoSnapshotItem {
    pub status: TodoStatus,
    pub content: String,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkItemCounts {
    pub total: usize,
    pub needs_you: usize,
    pub blocked: usize,
    pub failed: usize,
    pub in_progress: usize,
    pub recently_done: usize,
    pub done: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChoiceCounts {
    pub total: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskSectionCounts {
    pub total: usize,
    pub active: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub investigating: usize,
    pub failed: usize,
    pub recently_delivered: usize,
    pub paused: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TodoCounts {
    pub total: usize,
    pub completed: usize,
    pub in_progress: usize,
    pub pending: usize,
    pub returned: usize,
    pub omitted: usize,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotCounts {
    pub work_items: WorkItemCounts,
    pub open_choices: ChoiceCounts,
    pub schedules: TaskSectionCounts,
    pub discovery: TaskSectionCounts,
    pub has_active_goal: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub goal_omitted: bool,
    pub todos: TodoCounts,
}

#[derive(Debug, Serialize)]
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
    pub schedules: Vec<TaskSnapshotItem>,
    pub discovery: Vec<TaskSnapshotItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalSnapshot>,
    pub todos: Vec<TodoSnapshotItem>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

pub(super) fn tool_definition() -> ToolDefinition {
    ToolDefinition {
        provider: None,
        name: NAME.into(),
        description: "Strictly read-only snapshot of this Baka session: authoritative bakaWorkItems (NeedsYou > InProgress > recent Done), open choice cards, scheduled tasks, discovery monitors, active goal, and pending todos.".into(),
        input_schema: serde_json::to_value(schemars::schema_for!(RuntimeSnapshotInput))
            .expect("GetRuntimeSnapshot schema"),
        output_schema: None,
        freeform: None,
    }
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let (mut count, mut prev_space) = (0usize, true);
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            if prev_space {
                continue;
            }
            prev_space = true;
            ' '
        } else {
            prev_space = false;
            ch
        };
        if count == max_chars {
            if max_chars > 1 {
                out.pop();
            } else {
                out.clear();
            }
            out.push('…');
            return out;
        }
        out.push(mapped);
        count += 1;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn progress_kind_label(kind: WorkerProgressKind) -> &'static str {
    match kind {
        WorkerProgressKind::Working => "working",
        WorkerProgressKind::Thinking => "thinking",
        WorkerProgressKind::Generating => "generating",
        WorkerProgressKind::Summary => "summary",
        WorkerProgressKind::Command => "command",
        WorkerProgressKind::Edit => "edit",
        WorkerProgressKind::Read => "read",
        WorkerProgressKind::Tool => "tool",
        WorkerProgressKind::Approval => "approval",
        WorkerProgressKind::Question => "question",
        WorkerProgressKind::Form => "form",
        WorkerProgressKind::Permission => "permission",
    }
}

fn phase_label(phase: &InvestigationPhase) -> &'static str {
    match phase {
        InvestigationPhase::Investigating => "investigating",
        InvestigationPhase::Delivering => "delivering",
        InvestigationPhase::Stopping => "stopping",
    }
}

fn work_is_blocked(item: &WorkItem) -> bool {
    item.bucket == WorkBucket::NeedsYou
        && (item.members.iter().any(|m| m.waiting)
            || !item.open_choices.is_empty()
            || item.status_override.is_some())
}

fn sanitize_opt(raw: Option<&str>, max_chars: usize) -> Option<String> {
    raw.map(|s| sanitize_single_line(s, max_chars))
        .filter(|s| !s.is_empty())
}

fn is_recent(at: i64, now_ms: i64) -> bool {
    (0..=RECENT_WINDOW_MS).contains(&now_ms.saturating_sub(at))
}

fn work_is_recently_done(item: &WorkItem, now_ms: i64) -> bool {
    item.bucket == WorkBucket::Done
        && i64::try_from(item.updated_at).is_ok_and(|at| is_recent(at, now_ms))
}

fn work_priority(item: &WorkItem) -> u8 {
    match item.bucket {
        WorkBucket::NeedsYou if work_is_blocked(item) => 0,
        WorkBucket::NeedsYou => 1,
        WorkBucket::InProgress => 2,
        WorkBucket::Done => 3,
    }
}

fn build_task_section(
    tasks: Vec<ScheduledSummary>,
    now_ms: i64,
    limit: usize,
    active_inv: Option<(&str, &InvestigationPhase)>,
) -> (TaskSectionCounts, Vec<TaskSnapshotItem>) {
    let active_id = active_inv.map(|(id, _)| id);
    let active_phase = active_inv.map(|(_, phase)| phase_label(phase));
    let mut counts = TaskSectionCounts::default();
    let mut surfaced = Vec::new();
    for task in tasks {
        let inv = active_id == Some(task.id.as_str());
        let err = task.last_error.is_some()
            || matches!(
                task.last_outcome,
                Some(ScheduleOutcome::Failed | ScheduleOutcome::Blocked)
            );
        let recent = task.last_outcome == Some(ScheduleOutcome::Ok)
            && task.last_fire_at.is_some_and(|at| is_recent(at, now_ms));
        counts.active += usize::from(task.status == ScheduleStatus::Active);
        counts.paused += usize::from(task.status == ScheduleStatus::Paused);
        counts.investigating += usize::from(inv);
        counts.failed += usize::from(err);
        counts.recently_delivered += usize::from(recent);
        if inv
            || err
            || task.pending_fire.is_some()
            || recent
            || task.status == ScheduleStatus::Active
        {
            surfaced.push((task, inv, err, recent));
        }
    }
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum SecondaryKey {
        Recent(std::cmp::Reverse<i64>),
        Next { missing: bool, at: Option<i64> },
    }
    fn task_sort_key(
        t: &ScheduledSummary,
        i: bool,
        e: bool,
        r: bool,
    ) -> (u8, SecondaryKey, std::cmp::Reverse<i64>, &str) {
        let rank: u8 = if e {
            0
        } else if i || t.pending_fire.is_some() {
            1
        } else if r {
            2
        } else {
            3
        };
        let secondary = match rank {
            0 | 2 => {
                SecondaryKey::Recent(std::cmp::Reverse(t.last_fire_at.unwrap_or(t.updated_at)))
            }
            _ => SecondaryKey::Next {
                missing: t.next_fire_at.is_none(),
                at: t.next_fire_at,
            },
        };
        (
            rank,
            secondary,
            std::cmp::Reverse(t.updated_at),
            t.id.as_str(),
        )
    }
    surfaced.sort_by(|(a, ai, ae, ar), (b, bi, be, br)| {
        task_sort_key(a, *ai, *ae, *ar).cmp(&task_sort_key(b, *bi, *be, *br))
    });
    counts.total = surfaced.len();
    let items: Vec<TaskSnapshotItem> = surfaced
        .into_iter()
        .take(limit)
        .map(|(t, inv, errored, recently_delivered)| TaskSnapshotItem {
            id: t.id,
            title: sanitize_single_line(&t.title, MAX_TITLE_CHARS),
            status: t.status,
            errored,
            pending_fire: t.pending_fire.is_some(),
            recently_delivered,
            background_followup: t.background_followup,
            active_phase: inv.then_some(active_phase).flatten(),
            next_fire_at: t.next_fire_at,
            last_fire_at: t.last_fire_at,
            last_outcome: t.last_outcome,
            last_error: sanitize_opt(t.last_error.as_deref(), MAX_TEXT_CHARS),
        })
        .collect();
    counts.returned = items.len();
    counts.omitted = counts.total.saturating_sub(counts.returned);
    (counts, items)
}

#[allow(clippy::too_many_arguments)]
fn build_snapshot(
    captured_at_ms: i64,
    session_id: &str,
    local_root_id: &str,
    max_bytes: usize,
    work_items: Vec<WorkItem>,
    progress_rows: &worker_progress::Rows,
    mut open_choices: Vec<BakaOpenChoice>,
    schedules: Vec<ScheduledSummary>,
    discovery_tasks: Vec<ScheduledSummary>,
    active_discovery: Option<(String, ScheduledInvestigation)>,
    goal: Option<GoalDetail>,
    todo_items: Vec<(String, TodoStatus)>,
) -> RuntimeSnapshot {
    let mut work_counts = WorkItemCounts::default();
    let mut surfaced_work = Vec::new();
    for item in work_items {
        match item.bucket {
            WorkBucket::NeedsYou => {
                work_counts.needs_you += 1;
                if work_is_blocked(&item) {
                    work_counts.blocked += 1;
                } else if item.members.iter().any(|m| m.failed) {
                    work_counts.failed += 1;
                }
                surfaced_work.push(item);
            }
            WorkBucket::InProgress => {
                work_counts.in_progress += 1;
                surfaced_work.push(item);
            }
            WorkBucket::Done => {
                work_counts.done += 1;
                if work_is_recently_done(&item, captured_at_ms) {
                    work_counts.recently_done += 1;
                    surfaced_work.push(item);
                }
            }
        }
    }
    surfaced_work.sort_by(|a, b| {
        work_priority(a)
            .cmp(&work_priority(b))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    work_counts.total = surfaced_work.len();
    let work_snapshots: Vec<WorkItemSnapshot> = surfaced_work
        .into_iter()
        .take(MAX_WORK_ITEMS)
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
            let members = members
                .into_iter()
                .take(MAX_MEMBERS_PER_WORK_ITEM)
                .map(|m| {
                    let is_local = m.root_id == local_root_id;
                    let progress = is_local
                        .then(|| progress_rows.get(&m.session_id))
                        .flatten()
                        .map(|live| {
                            let detail = sanitize_single_line(&live.detail, MAX_TEXT_CHARS);
                            WorkerProgressSummary {
                                kind: progress_kind_label(live.kind),
                                detail: (!detail.is_empty()).then_some(detail),
                            }
                        });
                    WorkMemberSnapshot {
                        session_id: m.session_id,
                        root_id: (!is_local).then_some(m.root_id),
                        title: sanitize_single_line(&m.title, MAX_TITLE_CHARS),
                        working: m.working,
                        waiting: m.waiting,
                        failed: m.failed,
                        progress,
                        preview: sanitize_opt(m.preview.as_deref(), MAX_TEXT_CHARS),
                        updated_at: m.updated_at,
                    }
                })
                .collect();
            WorkItemSnapshot {
                id: item.id,
                title: sanitize_single_line(&item.title, MAX_TITLE_CHARS),
                mode: item.mode,
                bucket: item.bucket,
                status_override: item.status_override,
                muted_needs_you: item.muted_needs_you,
                member_count,
                members,
                open_choice_ids: item
                    .open_choices
                    .into_iter()
                    .map(|c| c.choices.id)
                    .collect(),
                updated_at: item.updated_at,
            }
        })
        .collect();
    work_counts.returned = work_snapshots.len();
    work_counts.omitted = work_counts.total.saturating_sub(work_counts.returned);

    open_choices.sort_by(|a, b| {
        a.sequence
            .cmp(&b.sequence)
            .then_with(|| a.at.cmp(&b.at))
            .then_with(|| a.choices.id.cmp(&b.choices.id))
    });
    let total_choices = open_choices.len();
    let choice_items: Vec<ChoiceSnapshotItem> = open_choices
        .into_iter()
        .take(MAX_OPEN_CHOICES)
        .map(|entry| ChoiceSnapshotItem {
            id: entry.choices.id,
            sequence: entry.sequence,
            prompt: sanitize_single_line(&entry.choices.prompt, MAX_TEXT_CHARS),
            mode: entry.choices.mode,
            option_count: entry.choices.options.len(),
            allow_other: entry.choices.allow_other,
            created_at: entry.at,
            age_seconds: captured_at_ms.saturating_sub(entry.at).max(0) / 1000,
        })
        .collect();
    let choice_counts = ChoiceCounts {
        total: total_choices,
        returned: choice_items.len(),
        omitted: total_choices.saturating_sub(choice_items.len()),
    };

    let (schedule_counts, schedule_items) =
        build_task_section(schedules, captured_at_ms, MAX_SCHEDULES, None);
    let active_inv = active_discovery
        .as_ref()
        .map(|(id, inv)| (id.as_str(), &inv.phase));
    let (discovery_counts, discovery_items) =
        build_task_section(discovery_tasks, captured_at_ms, MAX_DISCOVERY, active_inv);

    let goal_item = goal
        .filter(|d| !d.dismissed && !d.status.terminal())
        .map(|d| GoalSnapshot {
            id: d.id.to_string(),
            status: d.status,
            objective: sanitize_single_line(&d.objective, MAX_OBJECTIVE_CHARS),
            iterations: d.iterations,
            token_budget: d.token_budget,
            consumed_tokens: d.consumed.known,
            usage_incomplete: d.consumed.missing > 0,
            remaining_tokens: d.remaining_tokens,
            elapsed_seconds: d.elapsed_seconds,
            pending: d.pending,
            note: sanitize_opt(Some(d.note.as_str()), MAX_TEXT_CHARS),
        });

    let todo_total = todo_items.len();
    let (mut todo_completed, mut in_progress, mut pending) = (0usize, Vec::new(), Vec::new());
    for (content, status) in todo_items {
        match status {
            TodoStatus::InProgress => in_progress.push(TodoSnapshotItem {
                status,
                content: sanitize_single_line(&content, MAX_TEXT_CHARS),
            }),
            TodoStatus::Pending => pending.push(TodoSnapshotItem {
                status,
                content: sanitize_single_line(&content, MAX_TEXT_CHARS),
            }),
            TodoStatus::Completed => todo_completed += 1,
        }
    }
    let (todo_in_progress, todo_pending) = (in_progress.len(), pending.len());
    let todo_unfinished = todo_in_progress + todo_pending;
    let todos: Vec<TodoSnapshotItem> = in_progress
        .into_iter()
        .chain(pending)
        .take(MAX_TODOS)
        .collect();
    let todo_counts = TodoCounts {
        total: todo_total,
        completed: todo_completed,
        in_progress: todo_in_progress,
        pending: todo_pending,
        returned: todos.len(),
        omitted: todo_unfinished.saturating_sub(todos.len()),
    };

    let is_empty = work_counts.total == 0
        && choice_counts.total == 0
        && schedule_counts.total == 0
        && discovery_counts.total == 0
        && goal_item.is_none()
        && todo_unfinished == 0;

    let mut snapshot = RuntimeSnapshot {
        schema_version: 1,
        captured_at_ms,
        session_id: session_id.to_owned(),
        is_empty,
        truncated: false,
        budget_truncated: false,
        counts: SnapshotCounts {
            work_items: work_counts,
            open_choices: choice_counts,
            schedules: schedule_counts,
            discovery: discovery_counts,
            has_active_goal: goal_item.is_some(),
            goal_omitted: false,
            todos: todo_counts,
        },
        work_items: work_snapshots,
        open_choices: choice_items,
        schedules: schedule_items,
        discovery: discovery_items,
        goal: goal_item,
        todos,
    };
    enforce_byte_budget(&mut snapshot, max_bytes);
    snapshot.truncated = snapshot.budget_truncated
        || snapshot.counts.work_items.omitted > 0
        || snapshot.counts.open_choices.omitted > 0
        || snapshot.counts.schedules.omitted > 0
        || snapshot.counts.discovery.omitted > 0
        || snapshot.counts.goal_omitted
        || snapshot.counts.todos.omitted > 0;
    snapshot
}

fn json_len<T: Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |b| b.len())
}

fn trim_vec<T: Serialize>(
    items: &mut Vec<T>,
    returned: &mut usize,
    omitted: &mut usize,
    excess: &mut usize,
) {
    while *excess > 0 {
        let Some(popped) = items.pop() else {
            break;
        };
        *returned = items.len();
        *omitted = omitted.saturating_add(1);
        *excess = excess.saturating_sub(json_len(&popped) + usize::from(!items.is_empty()));
    }
}

/// Attention-preserving linear-time budget enforcement:
/// trims todos -> goal -> discovery -> schedules -> workItems -> openChoices.
fn enforce_byte_budget(snapshot: &mut RuntimeSnapshot, max_bytes: usize) {
    if json_len(snapshot) <= max_bytes {
        return;
    }
    snapshot.budget_truncated = true;
    snapshot.truncated = true;
    for _ in 0..3 {
        let current = json_len(snapshot);
        if current <= max_bytes {
            return;
        }
        let mut excess = current - max_bytes;
        trim_vec(
            &mut snapshot.todos,
            &mut snapshot.counts.todos.returned,
            &mut snapshot.counts.todos.omitted,
            &mut excess,
        );
        if excess > 0
            && let Some(goal) = snapshot.goal.as_mut()
            && let Some(note) = goal.note.take()
        {
            excess = excess.saturating_sub(json_len(&note) + 10);
        }
        if excess > 0
            && let Some(goal) = snapshot.goal.take()
        {
            snapshot.counts.goal_omitted = true;
            excess = excess.saturating_sub(json_len(&goal) + 8);
        }
        trim_vec(
            &mut snapshot.discovery,
            &mut snapshot.counts.discovery.returned,
            &mut snapshot.counts.discovery.omitted,
            &mut excess,
        );
        trim_vec(
            &mut snapshot.schedules,
            &mut snapshot.counts.schedules.returned,
            &mut snapshot.counts.schedules.omitted,
            &mut excess,
        );
        trim_vec(
            &mut snapshot.work_items,
            &mut snapshot.counts.work_items.returned,
            &mut snapshot.counts.work_items.omitted,
            &mut excess,
        );
        trim_vec(
            &mut snapshot.open_choices,
            &mut snapshot.counts.open_choices.returned,
            &mut snapshot.counts.open_choices.omitted,
            &mut excess,
        );
    }
}

impl Owner {
    /// Cold-start-safe strictly read-only entry point for internal callers.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn collect_runtime_snapshot(
        self: &Arc<Self>,
        session_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<RuntimeSnapshot, String> {
        if self.settings.baka {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        if !self.settings.baka || !self.baka.is(session_id) {
            return Err("runtime_snapshot_requires_baka_session".into());
        }
        if self.session(session_id).await?.archived {
            return Err("baka_unavailable".into());
        }
        self.collect_runtime_snapshot_verified(session_id, cancellation)
            .await
    }

    /// Entry point after check_baka_invocation has verified identity and liveness.
    pub(super) async fn collect_runtime_snapshot_verified(
        self: &Arc<Self>,
        session_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<RuntimeSnapshot, String> {
        let captured_at_ms = i64::try_from(now()).map_err(|_| "agent_clock_invalid".to_owned())?;
        let expire_policy = self.baka_choice_auto_expire_policy().await?;
        self.collect_runtime_snapshot_at(
            session_id,
            captured_at_ms,
            expire_policy,
            DEFAULT_MAX_BYTES,
            cancellation,
        )
        .await
    }

    async fn collect_runtime_snapshot_at(
        self: &Arc<Self>,
        session_id: &str,
        captured_at_ms: i64,
        expire_policy: BakaChoiceAutoExpire,
        max_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<RuntimeSnapshot, String> {
        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }
        let open_choices: Vec<BakaOpenChoice> = self
            .baka
            .read_open_choices(session_id)
            .await
            .map_err(|e| format!("runtime_snapshot_choices_failed: {e}"))?
            .into_iter()
            .filter(|c| {
                c.choices.is_open() && !is_baka_choice_expired(c.at, captured_at_ms, expire_policy)
            })
            .collect();
        let work_items = self
            .baka_work_items_with_open_choices(Some(&open_choices))
            .await
            .map_err(|e| format!("runtime_snapshot_work_items_failed: {e}"))?
            .items;
        let progress_rows = self.progress.snapshot(session_id);

        let (mut schedules, mut discovery_tasks, mut active_discovery) =
            (Vec::new(), Vec::new(), None);
        if self.settings.scheduled_tasks {
            let _gate = tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err("cancelled".into()),
                gate = self.scheduler.gate.lock() => gate,
            };
            let catalog = self
                .scheduler
                .load()
                .await
                .map_err(|e| format!("runtime_snapshot_schedules_failed: {e}"))?;
            for saved in catalog.plans.values() {
                match &saved.plan.task.effect {
                    ScheduledEffect::Discovery { target, .. }
                        if target.session_id == session_id =>
                    {
                        discovery_tasks.push(saved.summary());
                    }
                    ScheduledEffect::Discovery { .. } => {}
                    _ => schedules.push(saved.summary()),
                }
            }
            active_discovery = self
                .scheduler
                .read_active_discovery()
                .await
                .map_err(|e| format!("runtime_snapshot_discovery_failed: {e}"))?;
        }
        let goal = if self.settings.goals {
            self.goal(GoalRead {
                session_id: session_id.to_owned(),
            })
            .await
            .map_err(|e| format!("runtime_snapshot_goal_failed: {e}"))?
            .current
        } else {
            None
        };
        let todo_items = if self.settings.todo {
            self.todo
                .items(session_id)
                .await
                .map_err(|e| format!("runtime_snapshot_todos_failed: {e}"))?
        } else {
            Vec::new()
        };
        Ok(build_snapshot(
            captured_at_ms,
            session_id,
            &self.data_source.state_domain,
            max_bytes,
            work_items,
            &progress_rows,
            open_choices,
            schedules,
            discovery_tasks,
            active_discovery,
            goal,
            todo_items,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai, reply, tool_call};
    use maka_goal::goal::Meter;
    use maka_plugin_core::storage::{Data, Mutation, Store as _};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const LOCAL_ROOT: &str = "root-local";

    async fn open_baka(fx: &Boundary) -> String {
        fx.mutate(
            "openBaka",
            json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
        )
        .await["sessionId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn send_choice_call(
        msg_id: &str,
        card_id: &str,
        prompt: &str,
    ) -> Option<maka_mock_ai::TurnPlan> {
        tool_call(
            format!("choice-{card_id}"),
            super::super::baka::SEND_USER,
            json!({
                "messageId": msg_id,
                "messages": [{"text": "Action", "choices": {"id": card_id, "prompt": prompt, "mode": "single", "options": [{"id": "y", "label": "Yes"}]}}]
            }),
        )
    }

    fn work_item(
        id: &str,
        bucket: WorkBucket,
        waiting: bool,
        failed: bool,
        updated_at: u64,
    ) -> WorkItem {
        WorkItem {
            id: id.into(),
            title: id.into(),
            mode: WorkMode::Delegated,
            bucket,
            status_override: None,
            members: vec![WorkMember {
                root_id: LOCAL_ROOT.into(),
                session_id: format!("s-{id}"),
                title: id.into(),
                adopted: false,
                archived: false,
                working: bucket == WorkBucket::InProgress,
                waiting,
                failed,
                preview: None,
                updated_at,
            }],
            open_choices: Vec::new(),
            muted_needs_you: false,
            updated_at,
        }
    }

    #[test]
    fn bucket_priority_mutually_exclusive_counts_and_non_mangling_sanitization() {
        let now_ms = 1_700_000_000_000i64;
        let progress = worker_progress::Rows::new();
        let empty = build_snapshot(
            now_ms,
            "b0",
            LOCAL_ROOT,
            DEFAULT_MAX_BYTES,
            vec![],
            &progress,
            vec![],
            vec![],
            vec![],
            None,
            None,
            vec![],
        );
        assert!(empty.is_empty && !empty.truncated && empty.goal.is_none());

        let mut both = work_item(
            "w-both",
            WorkBucket::NeedsYou,
            true,
            true,
            (now_ms - 60_000) as u64,
        );
        both.title = "Commit 39af8c161b4573749c9610135098a395c29458a5 tokens: 1500\nline2".into();
        let items = vec![
            work_item(
                "w-stale-done",
                WorkBucket::Done,
                false,
                false,
                (now_ms - 500_000_000) as u64,
            ),
            work_item(
                "w-recent-done",
                WorkBucket::Done,
                false,
                false,
                (now_ms - 10_000) as u64,
            ),
            work_item(
                "w-running",
                WorkBucket::InProgress,
                false,
                false,
                (now_ms - 20_000) as u64,
            ),
            work_item(
                "w-failed",
                WorkBucket::NeedsYou,
                false,
                true,
                (now_ms - 30_000) as u64,
            ),
            both,
        ];
        let snap = build_snapshot(
            now_ms,
            "b1",
            LOCAL_ROOT,
            DEFAULT_MAX_BYTES,
            items,
            &progress,
            vec![],
            vec![],
            vec![],
            None,
            None,
            vec![],
        );
        let ids: Vec<&str> = snap.work_items.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["w-both", "w-failed", "w-running", "w-recent-done"]
        );
        assert_eq!(
            (
                snap.counts.work_items.needs_you,
                snap.counts.work_items.blocked,
                snap.counts.work_items.failed
            ),
            (2, 1, 1)
        );
        assert_eq!(
            (
                snap.counts.work_items.done,
                snap.counts.work_items.recently_done
            ),
            (2, 1)
        );
        assert_eq!(
            snap.work_items[0].title,
            "Commit 39af8c161b4573749c9610135098a395c29458a5 tokens: 1500 line2"
        );
    }

    #[test]
    fn byte_budget_trims_goal_before_work_items_and_preserves_utf8() {
        let now_ms = 1_700_000_000_000i64;
        let progress = worker_progress::Rows::new();
        let choice = BakaOpenChoice {
            sequence: 1,
            turn_id: None,
            at: now_ms - 5_000,
            choices: BakaChoicePrompt {
                id: "approve-ship".into(),
                prompt: "发布 PR 1 吗？🚀".into(),
                mode: BakaChoiceMode::Single,
                options: vec![BakaChoiceOption {
                    id: "yes".into(),
                    label: "Yes".into(),
                    description: None,
                }],
                allow_other: false,
                resolution: None,
            },
        };
        let goal = GoalDetail {
            id: uuid::Uuid::nil(),
            revision: 1,
            objective:
                "长期后台目标：推进多语言快照与预算保护 🚀🔥✨ 并在极端紧凑预算下优先保留阻塞项"
                    .into(),
            status: GoalStatus::Active,
            iterations: 5,
            token_budget: Some(100_000),
            consumed: Meter {
                known: 10_000,
                missing: 0,
            },
            remaining_tokens: Some(90_000),
            elapsed_seconds: 300,
            retry_at: None,
            created_at: 1_000,
            pending: false,
            dismissed: false,
            report: None,
            note: "背景备注".into(),
        };
        let todos = vec![
            ("多字节待办一 🧪🚀".into(), TodoStatus::InProgress),
            ("多字节待办二 📦✅".into(), TodoStatus::Pending),
        ];
        let blocked = work_item(
            "w-blocked",
            WorkBucket::NeedsYou,
            true,
            false,
            now_ms as u64,
        );
        let budget = 1_250;
        let snap = build_snapshot(
            now_ms,
            "b-budget",
            LOCAL_ROOT,
            budget,
            vec![blocked],
            &progress,
            vec![choice],
            vec![],
            vec![],
            None,
            Some(goal),
            todos,
        );
        let bytes = serde_json::to_vec(&snap).unwrap();
        assert!(bytes.len() <= budget, "size {} > {budget}", bytes.len());
        assert!(std::str::from_utf8(&bytes).is_ok());
        assert!(snap.budget_truncated && snap.truncated && snap.todos.is_empty());
        assert!(snap.goal.is_none() && snap.counts.has_active_goal && snap.counts.goal_omitted);
        assert_eq!((snap.work_items.len(), snap.open_choices.len()), (1, 1));
    }

    #[tokio::test]
    async fn collect_is_strictly_read_only_without_backfilling_open_choices_index() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (script, _, _) = Script::new();
        let mock = mock_ai(script, move |_, _, _| {
            let c = c.clone();
            async move {
                if c.fetch_add(1, Ordering::SeqCst) == 0 {
                    send_choice_call("m-ro-1", "ro-card", "Proceed?")
                } else {
                    tool_call("sleep".into(), super::super::baka::SLEEP, json!({}))
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let baka_id = open_baka(&fx).await;
        let sent = fx
            .send(&baka_id, json!({"message": "go", "backend": fx.backend()}))
            .await;
        fx.wait_done(&baka_id, &sent).await;

        let index_key = super::super::baka::open_choices_key(&baka_id);
        let rev_before = fx
            .owner
            .baka
            .storage()
            .read(index_key.clone())
            .await
            .unwrap()
            .map(|r| r.revision);
        fx.owner
            .baka
            .storage()
            .batch(vec![Mutation {
                key: index_key.clone(),
                expected_revision: rev_before,
                data: Data::Deleted,
            }])
            .await
            .unwrap();
        let deleted_rev = fx
            .owner
            .baka
            .storage()
            .read(index_key.clone())
            .await
            .unwrap()
            .map(|r| r.revision);

        let snap = fx
            .owner
            .collect_runtime_snapshot(&baka_id, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(snap.open_choices.len(), 1);
        assert_eq!(snap.open_choices[0].id, "ro-card");
        let after = fx.owner.baka.storage().read(index_key).await.unwrap();
        assert!(after.as_ref().and_then(|r| r.data.value()).is_none());
        assert_eq!(after.map(|r| r.revision), deleted_rev);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn expired_choice_is_consistently_excluded_from_work_items_and_open_choices() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), move |script, _, _| {
            let c = c.clone();
            async move {
                if let Some(input) = script.target.lock().await.take() {
                    return tool_call(
                        "group".into(),
                        super::super::baka::GROUP_WORK,
                        serde_json::from_str(&input).unwrap(),
                    );
                }
                match c.fetch_add(1, Ordering::SeqCst) {
                    0 => tool_call(
                        "worker".into(),
                        "SessionCreate",
                        json!({"title": "Release worker", "tools": []}),
                    ),
                    1 => send_choice_call("m-exp-1", "ttl-card", "Ship?"),
                    _ => tool_call("sleep".into(), super::super::baka::SLEEP, json!({})),
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let baka_id = open_baka(&fx).await;
        let sent = fx
            .send(&baka_id, json!({"message": "go", "backend": fx.backend()}))
            .await;
        fx.wait_done(&baka_id, &sent).await;
        let worker_id = fx.owner.baka_work_items().await.unwrap().items[0].members[0]
            .session_id
            .clone();
        *script.target.lock().await = Some(
            json!({"title": "Release gate", "memberSessionIds": [worker_id], "choiceIds": ["ttl-card"]})
                .to_string(),
        );
        let group = fx
            .send(
                &baka_id,
                json!({"message": "group", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&baka_id, &group).await;

        let (stop, now_ms) = (CancellationToken::new(), i64::try_from(now()).unwrap());
        let fresh = fx
            .owner
            .collect_runtime_snapshot_at(
                &baka_id,
                now_ms,
                BakaChoiceAutoExpire::After24h,
                DEFAULT_MAX_BYTES,
                &stop,
            )
            .await
            .unwrap();
        assert_eq!(fresh.open_choices.len(), 1);
        assert_eq!(fresh.work_items[0].open_choice_ids, vec!["ttl-card"]);
        assert_eq!(fresh.work_items[0].bucket, WorkBucket::NeedsYou);

        let expired = fx
            .owner
            .collect_runtime_snapshot_at(
                &baka_id,
                now_ms + 25 * 60 * 60 * 1000,
                BakaChoiceAutoExpire::After24h,
                DEFAULT_MAX_BYTES,
                &stop,
            )
            .await
            .unwrap();
        assert!(expired.open_choices.is_empty());
        assert!(
            expired
                .work_items
                .iter()
                .all(|w| w.open_choice_ids.is_empty() && w.bucket != WorkBucket::NeedsYou)
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn real_e2e_collects_work_schedule_discovery_goal_and_todos() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (script, _, _) = Script::new();
        let mock = mock_ai(script, move |_, _, _| {
            let c = c.clone();
            async move {
                match c.fetch_add(1, Ordering::SeqCst) {
                    0 => tool_call("todo".into(), "todo_write", json!({"todos": [{"content": "Done", "status": "completed"}, {"content": "Active", "status": "in_progress"}, {"content": "Next", "status": "pending"}]})),
                    1 => tool_call("goal".into(), "CreateGoal", json!({"objective": "Ship PR 1", "token_budget": 50000})),
                    2 => tool_call("worker".into(), "SessionCreate", json!({"title": "Audit PR", "tools": []})),
                    _ => tool_call("sleep".into(), super::super::baka::SLEEP, json!({})),
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, None).await;
        let baka_id = open_baka(&fx).await;
        let sent = fx
            .send(
                &baka_id,
                json!({"message": "set up", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&baka_id, &sent).await;

        let observed = fx.query("observe", json!({"sessionId": baka_id})).await;
        let s = &observed["session"];
        let target = json!({"sessionId": s["id"], "workspace": s["workspace"], "permissions": s["permissions"], "boundaryRevision": s["boundaryRevision"], "binding": s["binding"]});
        let model = json!({"connectionId": fx.backend()["connectionId"], "modelId": fx.backend()["modelId"]});
        let future_ms = i64::try_from(now()).unwrap() + 3_600_000;
        for (title, effect) in [
            (
                "Hourly health check",
                json!({"kind": "session", "target": target, "model": model, "thinkingLevel": null}),
            ),
            (
                "Release discovery",
                json!({"kind": "discovery", "target": target, "model": model, "thinkingLevel": null, "workerTools": "read_only"}),
            ),
        ] {
            let created = fx.mutate("schedule", json!({"kind": "create", "input": {"timezone": "UTC", "misfire": "latest", "task": {"title": title, "intentBody": "Check", "maxFires": null, "expiresAt": null, "schedule": {"kind": "once", "runAt": future_ms}, "effect": effect}}})).await;
            assert_eq!(created["kind"], "committed", "{created}");
        }

        let snap = fx
            .owner
            .collect_runtime_snapshot(&baka_id, &CancellationToken::new())
            .await
            .unwrap();
        assert!(!snap.is_empty);
        assert_eq!(snap.work_items.len(), 1);
        assert_eq!(snap.work_items[0].title, "Audit PR");
        assert_eq!(snap.schedules.len(), 1);
        assert_eq!(snap.schedules[0].title, "Hourly health check");
        assert_eq!(snap.discovery.len(), 1);
        assert_eq!(snap.discovery[0].title, "Release discovery");
        assert_eq!(
            snap.goal.as_ref().map(|g| g.objective.as_str()),
            Some("Ship PR 1")
        );
        assert_eq!((snap.counts.todos.completed, snap.todos.len()), (1, 2));
        assert_eq!(snap.todos[0].status, TodoStatus::InProgress);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn baka_only_isolation_automation_exclusion_and_12_locale_prompt() {
        for lang in maka_agent_facts::language::Language::all() {
            let prompt = maka_agent_facts::i18n::baka::prompt_runtime_snapshot(lang);
            assert!(
                prompt.contains(NAME)
                    && prompt.contains("DismissChoice")
                    && !prompt.contains("/wn"),
                "locale {} failed prompt contract: {prompt}",
                lang.tag()
            );
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (script, _, _) = Script::new();
        let mock = mock_ai(script, move |_, request, _| {
            let c = c.clone();
            async move {
                let system_prompt = request.system_text.as_deref().unwrap_or_default();
                let payload = serde_json::to_string(&request).unwrap_or_default();
                match c.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        assert!(
                            maka_agent_facts::language::Language::all().iter().any(|&lang| {
                                system_prompt.contains(
                                    maka_agent_facts::i18n::baka::prompt_runtime_snapshot(lang),
                                )
                            }),
                            "live Baka system prompt missing runtime snapshot guidance: {system_prompt}"
                        );
                        assert!(
                            system_prompt.contains(NAME)
                                && system_prompt.contains("DismissChoice")
                                && !system_prompt.contains("/wn"),
                            "unexpected Baka system prompt: {system_prompt}"
                        );
                        tool_call("snap-1".into(), NAME, json!({}))
                    }
                    1 => {
                        assert!(payload.contains("schemaVersion") && payload.contains("workItems"));
                        tool_call("sleep-1".into(), super::super::baka::SLEEP, json!({}))
                    }
                    2 => {
                        assert!(
                            !system_prompt.contains(NAME),
                            "ordinary worker system prompt must not mention {NAME}: {system_prompt}"
                        );
                        tool_call("worker-snap".into(), NAME, json!({}))
                    }
                    _ => {
                        assert!(!payload.contains("capturedAtMs"));
                        reply("denied")
                    }
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, None).await;
        let baka_id = open_baka(&fx).await;
        let worker_id = fx.create_session_with_tools("ordinary-worker", &[]).await;

        let base = fx.owner.mcp_projects.base_ready().await;
        assert!(
            fx.owner
                .select_catalog_tools(&base.tools, Some(&baka_id), None, None)
                .definitions()
                .any(|d| d.name == NAME)
        );
        assert!(
            !fx.owner
                .select_catalog_tools(&base.tools, Some(&worker_id), None, None)
                .definitions()
                .any(|d| d.name == NAME)
        );
        let rejected = fx.mutate("create", json!({"title": "sneaky", "automaticTitle": false, "labels": [], "tools": [NAME], "workspace": {"kind": "directory", "path": fx.ws_path}, "backend": fx.backend()})).await;
        assert_eq!(rejected["kind"], "rejected");
        assert!(
            fx.owner
                .collect_runtime_snapshot(&worker_id, &CancellationToken::new())
                .await
                .is_err()
        );

        let sb = fx
            .send(
                &baka_id,
                json!({"message": "status?", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&baka_id, &sb).await;
        let sw = fx
            .send(
                &worker_id,
                json!({"message": "try", "backend": fx.backend()}),
            )
            .await;
        fx.wait_done(&worker_id, &sw).await;

        let script_check = fx.mutate("testScheduleScript", json!({"sessionId": baka_id, "source": "const leaked = ALL_TOOLS.some(t => t.name === 'GetRuntimeSnapshot') || typeof tools.GetRuntimeSnapshot === 'function'; text({leaked}); return true;"})).await;
        assert!(
            script_check["stdout"]
                .as_str()
                .unwrap_or_default()
                .contains("\"leaked\":false"),
            "{script_check}"
        );
        fx.shutdown().await;
    }

    #[test]
    fn task_section_sort_satisfies_strict_total_order_for_mixed_rank_one_tasks() {
        let now_ms = 1_700_000_000_000i64;
        let make =
            |id: &str, recent: bool, next_fire_at: i64, last_fire_at: i64| ScheduledSummary {
                id: id.into(),
                revision: 1,
                title: id.into(),
                session_id: "b1".into(),
                room: false,
                session_title: None,
                home_room_title: None,
                home_room_session_id: None,
                workspace_path: "/tmp".into(),
                schedule: ScheduleSummary::Cron {
                    expression: "0 * * * *".into(),
                },
                timezone: "UTC".into(),
                starts_new_session: false,
                script: false,
                approved: true,
                status: ScheduleStatus::Active,
                background_followup: false,
                next_fire_at: Some(next_fire_at),
                last_fire_at: Some(last_fire_at),
                last_outcome: recent.then_some(ScheduleOutcome::Ok),
                fire_count: 1,
                created_at: now_ms - 10_000,
                updated_at: now_ms - 1_000,
                pending_fire: Some("fire-1".into()),
                last_error: None,
            };
        let a = make("A", false, now_ms + 200, now_ms - 5_000);
        let b = make("B", true, now_ms + 100, now_ms - 500);
        let c = make("C", true, now_ms + 300, now_ms - 100);
        for perm in [
            [&a, &b, &c],
            [&a, &c, &b],
            [&b, &a, &c],
            [&b, &c, &a],
            [&c, &a, &b],
            [&c, &b, &a],
        ] {
            let input: Vec<ScheduledSummary> = perm.into_iter().cloned().collect();
            let (_, items) = build_task_section(input, now_ms, MAX_SCHEDULES, None);
            let ids: Vec<&str> = items.iter().map(|t| t.id.as_str()).collect();
            assert_eq!(ids, vec!["B", "A", "C"]);
        }
    }

    #[tokio::test]
    async fn scheduler_snapshot_holds_gate_across_concurrent_delete_and_respects_cancellation() {
        let (script, _, _) = Script::new();
        let mock = mock_ai(script, |_, _, _| async {
            tool_call("sleep".into(), super::super::baka::SLEEP, json!({}))
        })
        .await;
        let fx = Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, None).await;
        let baka_id = open_baka(&fx).await;

        let observed = fx.query("observe", json!({"sessionId": baka_id})).await;
        let s = &observed["session"];
        let target = json!({"sessionId": s["id"], "workspace": s["workspace"], "permissions": s["permissions"], "boundaryRevision": s["boundaryRevision"], "binding": s["binding"]});
        let model = json!({"connectionId": fx.backend()["connectionId"], "modelId": fx.backend()["modelId"]});
        let future_ms = i64::try_from(now()).unwrap() + 3_600_000;
        let created = fx.mutate("schedule", json!({"kind": "create", "input": {"timezone": "UTC", "misfire": "latest", "task": {"title": "Gate test task", "intentBody": "Check", "maxFires": null, "expiresAt": null, "schedule": {"kind": "once", "runAt": future_ms}, "effect": {"kind": "session", "target": target, "model": model, "thinkingLevel": null}}}})).await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let rev = created["revision"].as_u64().unwrap();

        // While scheduler.gate is held, a cancellation while waiting on the gate exits promptly
        // and an active snapshot waits cleanly rather than reading torn scheduler state.
        let held_gate = fx.owner.scheduler.gate.lock().await;
        let cancelling = CancellationToken::new();
        let cancel_trigger = cancelling.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            cancel_trigger.cancel();
        });
        assert_eq!(
            fx.owner
                .collect_runtime_snapshot(&baka_id, &cancelling)
                .await
                .unwrap_err(),
            "cancelled"
        );
        let owner = fx.owner.clone();
        let baka_clone = baka_id.clone();
        let pending = tokio::spawn(async move {
            owner
                .collect_runtime_snapshot(&baka_clone, &CancellationToken::new())
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert!(
            !pending.is_finished(),
            "snapshot must wait for scheduler.gate before reading scheduler storage"
        );
        drop(held_gate);
        let snap = pending.await.unwrap().unwrap();
        assert_eq!(snap.schedules.len(), 1);
        assert_eq!(snap.schedules[0].id, task_id);

        // Concurrent schedule delete + snapshot must both succeed with no torn-read error.
        let token = CancellationToken::new();
        let (delete_res, snap_res) = tokio::join!(
            fx.mutate(
                "schedule",
                json!({"kind": "delete", "taskId": task_id, "revision": rev}),
            ),
            fx.owner.collect_runtime_snapshot(&baka_id, &token),
        );
        assert_eq!(delete_res["kind"], "committed", "{delete_res}");
        assert!(
            snap_res.is_ok(),
            "concurrent delete broke snapshot: {snap_res:?}"
        );
        fx.shutdown().await;
    }
}
