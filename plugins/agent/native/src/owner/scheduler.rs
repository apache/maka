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

//! Task timing owns durable plans; Agent remains the only execution owner.
mod dispatch;
pub(in crate::owner) use dispatch::Retry;
mod automation_tools;
mod repository;
pub(in crate::owner) use repository::{RoomLifecycleSync, room_lifecycle_sync};
mod scripts;
mod tools;
use super::*;
use maka_host_runtime::storage::Storage;
use maka_plugin_core::storage::Data;
use maka_plugin_core::storage::Mutation;
use maka_plugin_core::storage::Namespace;
use maka_plugin_core::storage::Store;
use maka_scheduler::{
    plan::{PauseSource, TaskPlan},
    task::{Creator, Outcome, Run, Status},
};
use repository::Saved;
use std::sync::{OnceLock, Weak};
use tokio::sync::Notify;
type Plan = TaskPlan<ScheduledEffect, Approval>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::owner) enum RoomScheduleLifecycle {
    Archived,
    Removed,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::owner) enum Approval {
    Execution {
        approval: BackgroundGrant,
    },
    Discovery {
        approval: super::notifications::BackgroundApproval,
        tools: DiscoveryToolGrant,
        authority: DiscoveryAuthority,
    },
    CancelledDiscovery {
        approval: super::notifications::BackgroundApproval,
        tools: DiscoveryToolGrant,
    },
    RoomMessage {
        target: ScheduledTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sandbox_ceiling: Option<maka_sandbox::Sandbox>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::owner) struct DiscoveryToolGrant {
    pub(super) profile: DiscoveryWorkerTools,
    pub(super) names: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::owner) enum DiscoveryAuthority {
    User { generation: uuid::Uuid },
    Followup { grant: FollowupGrant },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::owner) struct FollowupGrant {
    task_id: String,
    generation: uuid::Uuid,
}

impl FollowupGrant {
    fn is_current(&self, plan: &Plan, at: i64) -> bool {
        plan.task.status == Status::Active
            && plan.task.expires_at.is_none_or(|expires| at < expires)
            && matches!(
                &plan.authorization,
                Some(Approval::Discovery {
                    authority: DiscoveryAuthority::User { generation },
                    ..
                }) if *generation == self.generation
            )
    }
}

impl Approval {
    pub(in crate::owner) fn discovery_generation(&self) -> Option<uuid::Uuid> {
        match self {
            Self::Discovery {
                authority: DiscoveryAuthority::User { generation },
                ..
            } => Some(*generation),
            _ => None,
        }
    }

    fn sandbox_ceiling(&self) -> Option<&maka_sandbox::Sandbox> {
        match self {
            Self::Execution { approval } => approval.sandbox_ceiling(),
            Self::Discovery { approval, .. } | Self::CancelledDiscovery { approval, .. } => {
                approval.sandbox_ceiling.as_ref()
            }
            Self::RoomMessage {
                sandbox_ceiling, ..
            } => sandbox_ceiling.as_ref(),
        }
    }

    pub(in crate::owner) fn followup_grant(&self) -> Option<&FollowupGrant> {
        match self {
            Self::Discovery {
                authority: DiscoveryAuthority::Followup { grant },
                ..
            } => Some(grant),
            _ => None,
        }
    }
}

fn validate_room_schedule_mention(room_id: &str, mention: &str) -> Result<(), String> {
    let invalid = || "scheduler_room_mention_invalid".to_string();
    let (root, id) = super::cross_root::session_target(None, mention).map_err(|_| invalid())?;
    if root.is_none() && id == room_id {
        return Err(invalid());
    }
    if root.is_none() && id == "human" {
        return Ok(());
    }
    if let Some(member) = id
        .strip_prefix("guest_human_")
        .or_else(|| id.strip_prefix("guest_agent_"))
    {
        return maka_agent_facts::interaction::entity_id(member).map_err(|_| invalid());
    }
    super::cross_root::validate_id(&id).map_err(|_| invalid())
}

fn pause_plan(plan: &Plan, at: i64, source: Option<PauseSource>) -> Plan {
    let mut paused = plan.pause(at);
    if matches!(paused.task.effect, ScheduledEffect::Discovery { .. })
        && paused.task.status == Status::Paused
        && (plan.task.status == Status::Active || source == Some(PauseSource::User))
    {
        paused.pause_source = source;
    }
    if plan.task.status == Status::Active
        && let Some(Approval::Discovery {
            authority: DiscoveryAuthority::User { generation },
            ..
        }) = &mut paused.authorization
    {
        // A later resume must not restore any follow-ups from the old approval.
        *generation = uuid::Uuid::new_v4();
    }
    if let Some(fire) = &mut paused.pending
        && matches!(fire.effect, ScheduledEffect::Discovery { .. })
    {
        fire.authorization = fire.authorization.take().map(|a| match a {
            Approval::Discovery {
                approval, tools, ..
            } => Approval::CancelledDiscovery { approval, tools },
            other => other,
        });
    }
    paused
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
#[expect(
    clippy::large_enum_variant,
    reason = "Schedule records store their backend inline"
)]
pub(super) enum BackgroundGrant {
    Model(super::notifications::BackgroundApproval),
    Executor(ExecutorApproval),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ExecutorApproval {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) allow_baka_memory: bool,
    pub(super) language: Language,
    pub(super) target: ScheduledTarget,
    pub(super) selection: maka_agent_facts::executor::Selection,
    pub(super) sandbox_ceiling: Option<maka_sandbox::Sandbox>,
}

impl BackgroundGrant {
    pub(super) fn target(&self) -> &ScheduledTarget {
        match self {
            Self::Model(approval) => &approval.target,
            Self::Executor(approval) => &approval.target,
        }
    }

    pub(super) fn language(&self) -> Language {
        match self {
            Self::Model(approval) => approval.language,
            Self::Executor(approval) => approval.language,
        }
    }

    pub(super) fn same_route(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Model(left), Self::Model(right)) => {
                left.model == right.model
                    && left
                        .accepted_model
                        .same_execution_route(&right.accepted_model)
            }
            (Self::Executor(left), Self::Executor(right)) => left.selection == right.selection,
            _ => false,
        }
    }

    fn sandbox_ceiling(&self) -> Option<&maka_sandbox::Sandbox> {
        match self {
            Self::Model(approval) => approval.sandbox_ceiling.as_ref(),
            Self::Executor(approval) => approval.sandbox_ceiling.as_ref(),
        }
    }
}

pub(super) struct ActiveInvestigation {
    pub(super) worker: String,
    pub(super) profile: DiscoveryWorkerTools,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SessionAutomationStats {
    active: u32,
    paused: u32,
    errored: u32,
}

impl SessionAutomationStats {
    fn has_error(self) -> bool {
        self.errored > 0
    }
    fn is_empty(self) -> bool {
        self.active == 0 && self.paused == 0 && self.errored == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlanCountContribution {
    session_id: String,
    active: u32,
    paused: u32,
    errored: u32,
}

impl PlanCountContribution {
    pub(super) fn of(plan: Option<&Plan>) -> Option<Self> {
        let plan = plan?;
        if matches!(plan.task.effect, ScheduledEffect::Discovery { .. }) {
            return None;
        }
        let errored = u32::from(plan.task.last_error.is_some());
        let session_id = plan
            .task
            .effect
            .session_id()
            .expect("non-discovery effect has a session or room id")
            .to_owned();
        match plan.task.status {
            Status::Active => Some(Self {
                session_id,
                active: 1,
                paused: 0,
                errored,
            }),
            Status::Paused => Some(Self {
                session_id,
                active: 0,
                paused: 1,
                errored,
            }),
            Status::Completed | Status::Expired => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct CountDelta {
    pub(super) old: Option<PlanCountContribution>,
    pub(super) new: Option<PlanCountContribution>,
}

#[derive(Clone, Debug)]
struct CachedSessionCounts {
    revision: u64,
    by_session: BTreeMap<String, SessionAutomationStats>,
}

pub(crate) struct Scheduler {
    pub(super) storage: Arc<Storage>,
    pub(in crate::owner) gate: Arc<Mutex<()>>,
    pub(super) wake: Notify,
    changed: tokio::sync::watch::Sender<u64>,
    pub(super) link: OnceLock<Weak<Owner>>,
    pub(super) investigation: std::sync::RwLock<Option<ActiveInvestigation>>,
    session_counts: std::sync::RwLock<Option<CachedSessionCounts>>,
}
impl Scheduler {
    pub(in crate::owner) async fn followup_is_current(
        &self,
        grant: &FollowupGrant,
    ) -> Result<bool, String> {
        Ok(self
            .change_basis(&grant.task_id)
            .await?
            .is_some_and(|saved| grant.is_current(&saved.plan, now() as i64)))
    }

    pub(super) fn notify_status_changed(&self) {
        self.changed.send_modify(|_| {});
    }
    pub(super) fn update_session_counts_delta(&self, revision: u64, delta: CountDelta) {
        let mut guard = self.session_counts.write().unwrap();
        let Some(cached) = guard.as_mut() else {
            return;
        };
        if let Some(old) = delta.old
            && let Some(stats) = cached.by_session.get_mut(&old.session_id)
        {
            stats.active = stats.active.saturating_sub(old.active);
            stats.paused = stats.paused.saturating_sub(old.paused);
            stats.errored = stats.errored.saturating_sub(old.errored);
            if stats.is_empty() {
                cached.by_session.remove(&old.session_id);
            }
        }
        if let Some(new) = delta.new {
            let stats = cached.by_session.entry(new.session_id).or_default();
            stats.active = stats.active.saturating_add(new.active);
            stats.paused = stats.paused.saturating_add(new.paused);
            stats.errored = stats.errored.saturating_add(new.errored);
        }
        cached.revision = revision;
    }
    fn lookup_session_count(&self, session_id: &str) -> Option<(u64, SessionAutomationStats)> {
        let guard = self.session_counts.read().unwrap();
        let cached = guard.as_ref()?;
        Some((
            cached.revision,
            cached
                .by_session
                .get(session_id)
                .copied()
                .unwrap_or_default(),
        ))
    }
    fn store_session_counts(
        &self,
        catalog: &repository::Catalog,
    ) -> (u64, BTreeMap<String, SessionAutomationStats>) {
        let revision = catalog.revision.unwrap_or(0);
        let mut by_session: BTreeMap<String, SessionAutomationStats> = BTreeMap::new();
        for saved in catalog.plans.values() {
            if let Some(contrib) = PlanCountContribution::of(Some(&saved.plan)) {
                let stats = by_session.entry(contrib.session_id).or_default();
                stats.active = stats.active.saturating_add(contrib.active);
                stats.paused = stats.paused.saturating_add(contrib.paused);
                stats.errored = stats.errored.saturating_add(contrib.errored);
            }
        }
        *self.session_counts.write().unwrap() = Some(CachedSessionCounts {
            revision,
            by_session: by_session.clone(),
        });
        (revision, by_session)
    }
    pub fn new(store: Arc<RootStore>, prefix: String) -> Self {
        Self {
            storage: Arc::new(Storage::new(
                store,
                prefix,
                Namespace::new(
                    "maka.agent.scheduler",
                    maka_plugin_core::scope::Scope::Profile,
                )
                .expect("scheduler namespace"),
            )),
            gate: Arc::new(Mutex::new(())),
            wake: Notify::new(),
            changed: tokio::sync::watch::channel(0).0,
            link: OnceLock::new(),
            investigation: std::sync::RwLock::new(None),
            session_counts: std::sync::RwLock::new(None),
        }
    }
    pub fn bind(&self, owner: &Arc<Owner>) {
        self.link
            .set(Arc::downgrade(owner))
            .expect("scheduler bound once");
    }
    pub(super) fn investigation_profile(&self, session: &str) -> Option<DiscoveryWorkerTools> {
        self.investigation
            .read()
            .unwrap()
            .as_ref()
            .filter(|active| active.worker == session)
            .map(|active| active.profile)
    }
    pub async fn finish(&self) -> Result<(), String> {
        self.storage.finish().await
    }
}
impl Owner {
    fn discovery_tool_groups(&self, names: &[String]) -> DiscoveryToolSelection {
        names
            .iter()
            .filter(|name| name.as_str() != super::discovery::COMPLETE)
            .map(|name| (name.clone(), self.discovery_tool_group(name)))
            .collect()
    }

    async fn hydrate_summary_sessions(&self, tasks: &mut [ScheduledSummary]) -> Result<(), String> {
        let mut ids: Vec<_> = tasks.iter().map(|task| task.session_id.clone()).collect();
        ids.sort_unstable();
        ids.dedup();
        let sessions = self
            .canonical_catalog()?
            .metadata_batch(ids)
            .await
            .map_err(|error| error.to_string())?;
        let by_id: std::collections::HashMap<_, _> =
            sessions.iter().map(|row| (&row.id, row)).collect();
        for task in tasks {
            if let Some(session) = by_id.get(&task.session_id) {
                task.session_title = Some(session.title.clone());
                if let Some(room) = &session.home_room {
                    task.home_room_title = Some(room.title.clone());
                    task.home_room_session_id = Some(room.session_id.clone());
                }
                if task.room
                    && task.workspace_path.is_empty()
                    && let Some(workspace_path) = &session.workspace_path
                {
                    task.workspace_path = workspace_path.clone();
                }
            }
        }
        Ok(())
    }

    pub fn schedule_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.scheduler.changed.subscribe()
    }

    async fn validate_scheduled_room(
        &self,
        room_id: &str,
        mentions: &[String],
    ) -> Result<(), String> {
        if !self.owns(room_id) || !self.rooms()?.exists(room_id).await.map_err(reason)? {
            return Err("scheduler_room_unavailable".into());
        }
        if self.session(room_id).await?.archived {
            return Err("scheduler_authorization_changed".into());
        }
        for mention in mentions {
            validate_room_schedule_mention(room_id, mention)?;
        }
        Ok(())
    }
    pub async fn schedules(
        &self,
        input: ScheduleRead,
        _scope: &maka_capabilities::call::Scope,
    ) -> Result<Schedules, String> {
        let scheduler = &self.scheduler;
        if let ScheduleRead::PreviewSchedule {
            schedule,
            timezone,
            count,
        } = input
        {
            let limit = usize::from(count.unwrap_or(3).clamp(1, 5));
            let next_fires = schedule
                .preview_next(now() as i64, &timezone, limit)
                .map_err(reason)?;
            return Ok(Schedules::SchedulePreview { next_fires });
        }
        if let ScheduleRead::SessionCount { session_id } = input {
            if let Some((revision, stats)) = scheduler.lookup_session_count(&session_id) {
                return Ok(Schedules::SessionCount {
                    revision,
                    active: stats.active,
                    paused: stats.paused,
                    has_error: stats.has_error(),
                });
            }
            let _gate = scheduler.gate.lock().await;
            if let Some((revision, stats)) = scheduler.lookup_session_count(&session_id) {
                return Ok(Schedules::SessionCount {
                    revision,
                    active: stats.active,
                    paused: stats.paused,
                    has_error: stats.has_error(),
                });
            }
            let catalog = scheduler.load().await?;
            let (revision, by_session) = scheduler.store_session_counts(&catalog);
            let stats = by_session.get(&session_id).copied().unwrap_or_default();
            return Ok(Schedules::SessionCount {
                revision,
                active: stats.active,
                paused: stats.paused,
                has_error: stats.has_error(),
            });
        }
        if let ScheduleRead::PreviewDiscovery { effect, task_id } = input {
            let ScheduledEffect::Discovery {
                target,
                model,
                thinking_level,
                worker_tools,
                ..
            } = *effect
            else {
                return Err("scheduler_discovery_plan_required".into());
            };
            if !self.settings.baka
                || !self.settings.scheduled_tasks
                || !self.baka.is(&target.session_id)
            {
                return Err("discovery_requires_baka".into());
            }
            let saved = match &task_id {
                Some(id) => scheduler.change_basis(id).await?,
                None => None,
            };
            let floor = saved
                .as_ref()
                .and_then(|saved| saved.plan.authorization.as_ref())
                .and_then(Approval::sandbox_ceiling);
            let basis = self
                .approve_background(
                    &target,
                    model,
                    thinking_level,
                    BackgroundKind::Schedule {
                        task_id: task_id.unwrap_or_default(),
                    },
                    floor,
                )
                .await?;
            let tools = self
                .discovery_tool_grant(&basis, &target, worker_tools, None)
                .await?;
            let groups = self.discovery_tool_groups(&tools.names);
            let approved_names = saved.and_then(|saved| match saved.plan.authorization {
                Some(Approval::Discovery {
                    approval, tools, ..
                }) if approval.target.session_id == target.session_id
                    && tools.profile == worker_tools =>
                {
                    Some(tools.names)
                }
                _ => None,
            });
            return Ok(Schedules::DiscoveryTools {
                names: tools.names,
                groups,
                approved_names,
            });
        }
        let _gate = scheduler.gate.lock().await;
        let catalog = scheduler.load().await?;
        let discovery_session = match &input {
            ScheduleRead::Discovery { session_id, .. } => {
                self.session(session_id).await?;
                Some(session_id.clone())
            }
            _ => None,
        };
        match input {
            ScheduleRead::PreviewDiscovery { .. }
            | ScheduleRead::PreviewSchedule { .. }
            | ScheduleRead::SessionCount { .. } => {
                unreachable!("handled before acquiring the schedule lock")
            }
            ScheduleRead::List {
                cursor,
                expected_revision,
                session_id,
                room,
            } => {
                let revision = catalog.revision.unwrap_or(0);
                if expected_revision.is_some_and(|expected| expected != revision) {
                    return Ok(Schedules::Changed { revision });
                }
                if cursor.is_some() && expected_revision.is_none() {
                    return Err("scheduler_cursor_invalid".into());
                }
                let room_only = room.unwrap_or(false);
                let entries: Vec<&Saved> = catalog
                    .plans
                    .values()
                    .filter(|saved| {
                        if matches!(saved.plan.task.effect, ScheduledEffect::Discovery { .. }) {
                            return false;
                        }
                        let effect = &saved.plan.task.effect;
                        match (&session_id, room_only) {
                            (Some(target), true) => {
                                effect.is_room_message()
                                    && effect.session_id() == Some(target.as_str())
                            }
                            (Some(target), false) => effect.session_id() == Some(target.as_str()),
                            (None, true) => effect.is_room_message(),
                            (None, false) => !effect.is_room_message(),
                        }
                    })
                    .collect();
                let mut counts = ScheduleCounts::default();
                for saved in &entries {
                    counts.total = counts.total.saturating_add(1);
                    match saved.plan.task.status {
                        Status::Active => counts.active = counts.active.saturating_add(1),
                        Status::Paused => counts.paused = counts.paused.saturating_add(1),
                        Status::Completed | Status::Expired => {
                            counts.finished = counts.finished.saturating_add(1);
                            if saved.plan.pending.is_none() {
                                counts.clearable_finished =
                                    counts.clearable_finished.saturating_add(1);
                            }
                        }
                    }
                }
                const LIST_PAGE_SIZE: usize = 50;
                let (mut tasks, next_cursor) =
                    paginate_sorted_plans(entries, cursor.as_deref(), LIST_PAGE_SIZE);
                drop(catalog);
                drop(_gate);
                self.hydrate_summary_sessions(&mut tasks).await?;
                Ok(Schedules::Page {
                    revision,
                    tasks,
                    next_cursor,
                    counts: Some(counts),
                })
            }
            ScheduleRead::Discovery {
                cursor,
                expected_revision,
                ..
            } => {
                let revision = catalog.revision.unwrap_or(0);
                if expected_revision.is_some_and(|expected| expected != revision) {
                    return Ok(Schedules::Changed { revision });
                }
                if cursor.is_some() && expected_revision.is_none() {
                    return Err("scheduler_cursor_invalid".into());
                }
                let mut tasks = Vec::new();
                let mut next_cursor = None;
                for (id, saved) in &catalog.plans {
                    let matches_view = match &saved.plan.task.effect {
                        ScheduledEffect::Discovery { target, .. } => {
                            discovery_session.as_ref() == Some(&target.session_id)
                        }
                        _ => false,
                    };
                    if !matches_view {
                        continue;
                    }
                    if cursor.as_ref().is_some_and(|after| id <= after) {
                        continue;
                    }
                    if tasks.len() == 20 {
                        next_cursor = tasks.last().map(|row: &ScheduledSummary| row.id.clone());
                        break;
                    }
                    tasks.push(saved.summary());
                }
                Ok(Schedules::Page {
                    revision,
                    tasks,
                    next_cursor,
                    counts: None,
                })
            }
            ScheduleRead::Get { task_id } => {
                let mut detail = catalog
                    .plans
                    .get(&task_id)
                    .map(|saved| Box::new(saved.detail()));
                if let Some(detail) = &mut detail {
                    detail.investigation = self.scheduler.discovery_status(&task_id).await?;
                }
                Ok(Schedules::Task { detail })
            }
        }
    }
    pub async fn test_schedule_script(
        self: &Arc<Self>,
        input: ScheduleScriptTest,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<ScheduleScriptTestResult, String> {
        if scope.identity.agent().is_some() {
            return Err("scheduler_use_tool".into());
        }
        if !self.settings.scheduled_tasks {
            return Err("scheduler_disabled".into());
        }
        {
            let runs = self.runs.state().await;
            if runs.closing || self.stop.is_cancelled() {
                return Err("agent_closed".into());
            }
        }
        let session = self.session(&input.session_id).await?;
        if session.archived {
            return Err("scheduler_authorization_changed".into());
        }
        let saved = match &input.task_id {
            Some(id) => self.scheduler.change_basis(id).await?,
            None => None,
        };
        let mut ceiling = scope.sandbox_floor().clone();
        if let Some(saved_ceiling) = saved
            .as_ref()
            .and_then(|saved| saved.plan.authorization.as_ref())
            .and_then(Approval::sandbox_ceiling)
        {
            ceiling = ceiling.intersect(saved_ceiling).map_err(reason)?;
        }
        let cancel = self.stop.child_token();
        let stop_watch = scope.cancellation.clone();
        let cancel_forward = cancel.clone();
        let guard = tokio::spawn(async move {
            stop_watch.cancelled().await;
            cancel_forward.cancel();
        });
        let result = self
            .test_script_preview(
                &input.session_id,
                session.configuration,
                &ceiling,
                input.source,
                cancel,
            )
            .await;
        guard.abort();
        result
    }
    pub async fn schedule_change(
        self: &Arc<Self>,
        input: ScheduleChange,
        operation: maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<ScheduleResult>, String> {
        if scope.identity.agent().is_some() {
            return Err("scheduler_use_tool".into());
        }
        if !self.settings.scheduled_tasks {
            return Err("scheduler_disabled".into());
        }
        {
            let runs = self.runs.state().await;
            if runs.closing || self.stop.is_cancelled() {
                return Err("agent_closed".into());
            }
        }
        let owner = self.clone();
        let sandbox_floor = scope.sandbox_floor().clone();
        let job = self.workers.spawn(async move {
            let id = match &input {
                ScheduleChange::Create { .. } => format!("task-{}", owner.operation_id(&operation)),
                ScheduleChange::ClearFinished { .. } => String::new(),
                ScheduleChange::Update { task_id, .. }
                | ScheduleChange::Approve { task_id, .. }
                | ScheduleChange::Pause { task_id, .. }
                | ScheduleChange::Resume { task_id, .. }
                | ScheduleChange::TriggerNow { task_id, .. }
                | ScheduleChange::ClearHistory { task_id, .. }
                | ScheduleChange::Delete { task_id, .. } => task_id.clone(),
            };
            let writer = owner.store.data_writer().map_err(reason)?;
            let approval = if needs_approval(&input) {
                let saved = owner.scheduler.change_basis(&id).await?;
                match schedule_candidate(&id, &input, saved.as_ref(), now() as i64) {
                    Ok(Some(plan)) => owner
                        .capture_schedule_approval(
                            &plan,
                            saved.as_ref(),
                            &input,
                            &writer,
                            &sandbox_floor,
                        )
                        .await
                        .map(Some),
                    Ok(None) => Err("scheduler_approval_missing".into()),
                    Err(error) => Err(error),
                }
            } else {
                Ok(None)
            };
            let gate = Arc::new(owner.scheduler.gate.clone().lock_owned().await);
            let change = writer
                .prepare_result(|writer| {
                    Ok(repository::ScheduleMutation {
                        scheduler: owner.scheduler.clone(),
                        prefix: owner.prefix.clone(),
                        gate,
                        writer,
                        input,
                        id,
                        approval,
                    })
                })
                .map_err(reason)?;
            Ok(NativeMutation::Computed { change })
        });
        job.await
            .map_err(|_| "scheduler_operation_unknown".to_string())?
    }
    async fn capture_schedule_approval(
        &self,
        plan: &Plan,
        saved: Option<&Saved>,
        change: &ScheduleChange,
        writer: &maka_event_log::root_store::DataWriter,
        sandbox_floor: &maka_sandbox::Sandbox,
    ) -> Result<PreparedBackgroundGrant, String> {
        if let ScheduledEffect::RoomMessage { room_id, mentions } = &plan.task.effect {
            self.validate_scheduled_room(room_id, mentions).await?;
            let current = self.mutable_session(room_id).await?;
            if current.archived {
                return Err("scheduler_authorization_changed".into());
            }
            let target = ScheduledTarget {
                session_id: room_id.clone(),
                workspace: current.configuration.workspace,
                permissions: current.configuration.permissions,
                boundary_revision: current.configuration.boundary_revision,
                binding: current.configuration.binding,
            };
            let previous_ceiling = saved
                .and_then(|saved| saved.plan.authorization.as_ref())
                .and_then(Approval::sandbox_ceiling);
            let sandbox_ceiling = Some(match previous_ceiling {
                Some(previous) => sandbox_floor.intersect(previous).map_err(reason)?,
                None => sandbox_floor.clone(),
            });
            let metadata = Some(
                self.store
                    .session(room_id)
                    .await
                    .map_err(reason)?
                    .revision_guard(writer, current.revision)
                    .map_err(reason)?,
            );
            return Ok(PreparedBackgroundGrant {
                authorization: Approval::RoomMessage {
                    target,
                    sandbox_ceiling,
                },
                metadata,
                effect: plan.task.effect.clone(),
            });
        }
        let previous = saved.and_then(|saved| saved.plan.authorization.as_ref());
        let sandbox_ceiling = previous.and_then(Approval::sandbox_ceiling);
        let expected_tools = match change {
            ScheduleChange::Create { input }
            | ScheduleChange::Update { input, .. }
            | ScheduleChange::Approve {
                input: Some(input), ..
            } => input.approved_tools.as_deref(),
            _ => None,
        };
        let is_discovery = matches!(plan.task.effect, ScheduledEffect::Discovery { .. });
        let retain = is_discovery
            && !matches!(change, ScheduleChange::Approve { input: Some(_), .. })
            && saved.is_some_and(|saved| saved.plan.task.effect == plan.task.effect)
            && expected_tools.is_none_or(|names| {
                matches!(previous, Some(Approval::Discovery { tools, .. }) if tools.names == names)
            });
        let authorization = if let Some(previous @ Approval::Discovery { approval, .. }) =
            previous.filter(|_| retain)
        {
            if let Some(grant) = previous.followup_grant()
                && !self.scheduler.followup_is_current(grant).await?
            {
                return Err("scheduler_user_approval_required".into());
            }
            self.prepare_approved_background(
                approval,
                BackgroundKind::Schedule {
                    task_id: plan.task.id.clone(),
                },
            )
            .await?;
            previous.clone()
        } else {
            if is_discovery && matches!(change, ScheduleChange::Resume { .. }) {
                return Err("scheduler_user_approval_required".into());
            }
            let session = plan
                .task
                .effect
                .target()
                .map(|target| &target.session_id)
                .ok_or_else(|| "scheduler_execution_unavailable".to_string())?;
            let allow_baka_memory = match (change, previous) {
                (ScheduleChange::Create { .. }, None) => self.is_baka_memory_session(session),
                (
                    _,
                    Some(Approval::Execution {
                        approval: BackgroundGrant::Executor(grant),
                    }),
                ) => grant.allow_baka_memory && grant.target.session_id == *session,
                _ => false,
            };
            let authorized = self
                .approve_schedule(plan, sandbox_ceiling, allow_baka_memory)
                .await?;
            if let Approval::Discovery { tools, .. } = &authorized {
                match expected_tools {
                    Some(expected) if expected != tools.names.as_slice() => {
                        return Err("scheduler_discovery_tools_changed".into());
                    }
                    None if tools.profile == DiscoveryWorkerTools::Session
                        || plan.task.effect.selected_discovery_tools().is_some() =>
                    {
                        return Err("scheduler_discovery_tools_confirmation_required".into());
                    }
                    _ => {}
                }
            }
            authorized
        };
        let target = match &authorization {
            Approval::Execution { approval } => Some(approval.target()),
            Approval::Discovery { approval, .. }
            | Approval::CancelledDiscovery { approval, .. } => Some(&approval.target),
            Approval::RoomMessage { .. } => None,
        };
        let Some(target) = target else {
            return Ok(PreparedBackgroundGrant {
                authorization,
                metadata: None,
                effect: plan.task.effect.clone(),
            });
        };
        let current = self.mutable_session(&target.session_id).await?;
        if current.archived
            || current.configuration.workspace != target.workspace
            || current.configuration.permissions != target.permissions
            || current.configuration.boundary_revision != target.boundary_revision
            || current.configuration.binding != target.binding
        {
            return Err("scheduler_authorization_changed".into());
        }
        let metadata = Some(
            self.store
                .session(&target.session_id)
                .await
                .map_err(reason)?
                .revision_guard(writer, current.revision)
                .map_err(reason)?,
        );
        Ok(PreparedBackgroundGrant {
            authorization,
            metadata,
            effect: plan.task.effect.clone(),
        })
    }
}

struct PreparedBackgroundGrant {
    authorization: Approval,
    metadata: Option<maka_event_log::root_store::SessionRevisionGuard>,
    effect: ScheduledEffect,
}
fn summary_bucket(saved: &Saved) -> u8 {
    let task = &saved.plan.task;
    match task.status {
        Status::Active | Status::Paused
            if saved.plan.pending.is_some() || task.last_error.is_some() =>
        {
            0
        }
        Status::Active => 1,
        Status::Paused => 2,
        Status::Completed | Status::Expired => 3,
    }
}

pub(super) fn paginate_sorted_plans(
    mut entries: Vec<&Saved>,
    cursor: Option<&str>,
    limit: usize,
) -> (Vec<ScheduledSummary>, Option<String>) {
    entries.sort_by(|a, b| compare_list_entries(a, b));
    let start = match cursor {
        Some(after) => match entries.iter().position(|saved| saved.plan.task.id == after) {
            Some(index) => index + 1,
            None => entries.len(),
        },
        None => 0,
    };
    let remaining = &entries[start..];
    let has_more = remaining.len() > limit;
    let tasks: Vec<ScheduledSummary> = remaining
        .iter()
        .take(limit)
        .map(|saved| saved.summary())
        .collect();
    let next_cursor = has_more
        .then(|| tasks.last().map(|row| row.id.clone()))
        .flatten();
    (tasks, next_cursor)
}

fn compare_list_entries(a: &Saved, b: &Saved) -> std::cmp::Ordering {
    let bucket_a = summary_bucket(a);
    let bucket_b = summary_bucket(b);
    bucket_a.cmp(&bucket_b).then_with(|| match bucket_a {
        0 => b
            .plan
            .pending
            .is_some()
            .cmp(&a.plan.pending.is_some())
            .then_with(|| b.plan.task.updated_at.cmp(&a.plan.task.updated_at))
            .then_with(|| a.plan.task.id.cmp(&b.plan.task.id)),
        1 => a
            .plan
            .task
            .next_fire_at
            .unwrap_or(i64::MAX)
            .cmp(&b.plan.task.next_fire_at.unwrap_or(i64::MAX))
            .then_with(|| a.plan.task.id.cmp(&b.plan.task.id)),
        2 => b
            .plan
            .task
            .updated_at
            .cmp(&a.plan.task.updated_at)
            .then_with(|| a.plan.task.id.cmp(&b.plan.task.id)),
        _ => b
            .plan
            .task
            .last_fire_at
            .unwrap_or(b.plan.task.updated_at)
            .cmp(&a.plan.task.last_fire_at.unwrap_or(a.plan.task.updated_at))
            .then_with(|| a.plan.task.id.cmp(&b.plan.task.id)),
    })
}

fn expected_revision(input: &ScheduleChange) -> Option<u64> {
    match input {
        ScheduleChange::Create { .. } | ScheduleChange::ClearFinished { .. } => None,
        ScheduleChange::Update { revision, .. }
        | ScheduleChange::Approve { revision, .. }
        | ScheduleChange::Pause { revision, .. }
        | ScheduleChange::Resume { revision, .. }
        | ScheduleChange::TriggerNow { revision, .. }
        | ScheduleChange::ClearHistory { revision, .. }
        | ScheduleChange::Delete { revision, .. } => Some(*revision),
    }
}
fn needs_approval(input: &ScheduleChange) -> bool {
    matches!(
        input,
        ScheduleChange::Create { .. }
            | ScheduleChange::Update { .. }
            | ScheduleChange::Approve { .. }
            | ScheduleChange::Resume { .. }
    )
}
fn schedule_candidate(
    id: &str,
    input: &ScheduleChange,
    saved: Option<&Saved>,
    at: i64,
) -> Result<Option<Plan>, String> {
    let plan = || {
        saved
            .map(|saved| &saved.plan)
            .ok_or_else(|| "scheduler_task_missing".to_string())
    };
    let candidate = match input {
        ScheduleChange::Create { input } => {
            let mut plan = Plan::create(
                id.into(),
                input.task.clone(),
                Creator::User,
                input.timezone.clone(),
                at,
            )
            .map_err(reason)?;
            plan.misfire = input.misfire;
            plan
        }
        ScheduleChange::Update { input, .. } => update_schedule(plan()?, input, at)?,
        ScheduleChange::Approve { input, .. } => {
            let current = plan()?;
            let mut next = if let Some(input) = input {
                if !matches!((&current.task.effect, &input.task.effect),
                    (ScheduledEffect::Discovery { target: old, .. }, ScheduledEffect::Discovery { target: new, .. })
                    if old.session_id == new.session_id)
                {
                    return Err("scheduler_discovery_plan_required".into());
                }
                update_schedule(current, input, at)?
            } else {
                current.clone()
            };
            if next.pending.is_some() {
                return Err("scheduler_trigger_pending".into());
            }
            if !matches!(next.task.status, Status::Active | Status::Paused) {
                return Err("scheduler_task_terminal".into());
            }
            if next.task.status == Status::Paused {
                next = next.resume(at).map_err(reason)?;
            }
            if next.task.last_error.as_deref() == Some("scheduler_authorization_changed") {
                next.task.last_error = None;
            }
            next
        }
        ScheduleChange::Pause { .. } => pause_plan(plan()?, at, Some(PauseSource::User)),
        ScheduleChange::Resume { .. } => plan()?.resume(at).map_err(reason)?,
        ScheduleChange::TriggerNow { .. } => {
            let mut next = plan()?.clone();
            if next.task.status != Status::Active || next.pending.is_some() {
                return Err("scheduler_task_not_ready".into());
            }
            if next.authorization.is_none() {
                return Err("scheduler_execution_unavailable".into());
            }
            next.task.next_fire_at = Some(at);
            if !matches!(
                (&next.task.schedule, &next.task.effect),
                (
                    TaskSchedule::Script { .. },
                    ScheduledEffect::Discovery { .. }
                )
            ) {
                next.claim(at).map_err(reason)?;
            }
            next
        }
        ScheduleChange::ClearHistory { .. } => plan()?.clear_history(at),
        ScheduleChange::Delete { .. } => {
            if let Some(fire) = &plan()?.pending
                && matches!(fire.effect, ScheduledEffect::Discovery { .. })
            {
                return Err("scheduler_trigger_pending".into());
            }
            return Ok(None);
        }
        ScheduleChange::ClearFinished { .. } => {
            unreachable!("ClearFinished executes as an atomic catalog sweep")
        }
    };
    candidate.validate().map_err(reason)?;
    Ok(Some(candidate))
}
fn update_schedule(current: &Plan, input: &ScheduledInput, at: i64) -> Result<Plan, String> {
    if current.pending.is_some() {
        return Err("scheduler_trigger_pending".into());
    }
    let mut base = current.clone();
    base.timezone = input.timezone.clone();
    base.misfire = input.misfire;

    base.update(
        maka_scheduler::command::Update {
            title: Some(input.task.title.clone()),
            intent_body: Some(input.task.intent_body.clone()),
            schedule: (current.task.schedule != input.task.schedule
                || current.timezone != input.timezone)
                .then(|| input.task.schedule.clone()),
            effect: Some(input.task.effect.clone()),
            max_fires: input.task.max_fires.map_or(
                maka_agent_facts::configuration::Patch::Clear,
                maka_agent_facts::configuration::Patch::Set,
            ),
            expires_at: input.task.expires_at.map_or(
                maka_agent_facts::configuration::Patch::Clear,
                maka_agent_facts::configuration::Patch::Set,
            ),
        },
        at,
    )
    .map_err(reason)
}
fn reason(error: impl std::fmt::Display) -> String {
    error.to_string()
}
