/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Discovery owns a scheduler fire; the durable Agent queue owns its execution.
use super::notifications::BackgroundApproval;
use super::send::CaptureError;
use super::*;
use maka_agent_facts::{
    durable::{Fact, Terminal, UnixMillis},
    tool_call::ToolRejection,
    tools::*,
};
use maka_agent_state::{
    Change, Head,
    fold::RunView,
    queue::{MessageResolution, QueueCommand, QueueEdit, RequestId},
};
use maka_plugin_core::storage::{Data, Mutation, Store};
use maka_scheduler::{
    plan::Fire,
    task::{Outcome, Run},
};
use maka_tool_catalog::input::ToolRequest;
use std::sync::Weak;
pub(super) const COMPLETE: &str = "DiscoveryComplete";
pub(super) const MEMORY: &str = "DiscoveryMemory";
pub(super) const UPSERT: &str = "UpsertDossier";
pub(super) const FINISH: &str = "FinishNoChange";
pub(super) const LIST: &str = "ListDossiers";
pub(super) const READ: &str = "ReadDossier";
pub(super) const WORKER_TOOLS: &[&str] = &[COMPLETE, UPSERT, FINISH];
pub(super) const DOSSIER_READS: &[&str] = &[LIST, READ];
pub(super) const VISIBLE_TOOLS: &[&str] = &[COMPLETE, MEMORY, UPSERT, FINISH, LIST, READ];
mod dossiers;
pub(super) const MODEL_ROUTE_CHANGED: &str = "background_model_route_changed";
pub(super) const APPROVED_MODEL_UNAVAILABLE: &str = "background_model_unavailable";
const RECALL_TOOLS: &[&str] = &["Recall", "RecallMore", "RecallMaterial"];
const ACTIVE: &str = "discovery/active";
mod context;
mod records;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Report {
    /// Record a quiet check and its new observations.
    NoReport {
        note: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<records::Note>,
    },
    /// Publish verified findings and source references to the plan’s dossier.
    Report {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<records::Note>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Phase {
    Investigating {
        result: Option<Report>,
    },
    Delivering,
    Stopping {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
struct DossierNotice {
    topic: TopicId,
    revision: u64,
    summary: String,
    reason: String,
}
impl DossierNotice {
    fn identity(&self, fire: &str) -> String {
        format!(
            "dossier-{}-{}",
            report_identity(fire),
            hex::encode(Sha256::digest(
                format!("{}:{}", self.revision, self.topic.0).as_bytes()
            ))
        )
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    fire_id: String,
    task_id: String,
    bot: String,
    worker: String,
    request: String,
    approval: BackgroundApproval,
    tools: scheduler::DiscoveryToolGrant,
    input: MessageInput,
    execution: Option<ExecutionIdentity>,
    phase: Phase,
    checkpoint: Option<records::Note>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    upserted_dossiers: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    interrupts: Vec<DossierNotice>,
}
#[derive(Serialize, Deserialize)]
struct Completed {
    // Older receipts can also contain a copy of the report.
    run: Run,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report_generation: Option<uuid::Uuid>,
}
fn completed_key(fire: &str) -> String {
    format!(
        "discovery/completed/{}",
        hex::encode(Sha256::digest(fire.as_bytes()))
    )
}
pub(super) fn report_identity(fire_id: &str) -> String {
    hex::encode(Sha256::digest(
        format!("discovery-report/{fire_id}").as_bytes(),
    ))
}
fn authorization_revoked<T>(authorized: &Result<T, String>) -> bool {
    matches!(authorized, Err(e) if matches!(e.as_str(), "discovery_cancelled" | "scheduler_authorization_changed" | "agent_session_unavailable"))
}
fn reason(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn result_write_error(error: maka_plugin_core::storage::StoreError) -> ToolError {
    match error {
        maka_plugin_core::storage::StoreError::OutcomeUnknown(message) => {
            ToolError::OutcomeUnknown(message)
        }
        error => ToolError::Failed(error.to_string()),
    }
}
fn mutation<T: Serialize>(
    key: String,
    revision: Option<u64>,
    value: &T,
) -> Result<Mutation, String> {
    Ok(Mutation {
        key,
        expected_revision: revision,
        data: Data::Present(serde_json::to_value(value).map_err(reason)?),
    })
}
pub(super) fn permissions() -> WorkspacePermissions {
    WorkspacePermissions {
        access: WorkspaceAccess::ReadOnly,
        request_permissions: false,
    }
}

impl CaptureError {
    fn discovery_block(self) -> Result<&'static str, String> {
        match self {
            Self::ModelUnavailable => Ok(APPROVED_MODEL_UNAVAILABLE),
            Self::RouteChanged => Ok(MODEL_ROUTE_CHANGED),
            Self::AuthenticationRequired => Ok("agent_authentication_required"),
            Self::WorkspaceUnavailable => Ok("agent_workspace_unavailable"),
            Self::Other(error) => Err(error),
        }
    }
}

fn investigation_prompt(
    language: Language,
    direction: &str,
    memory_allowed: bool,
    history_allowed: bool,
) -> String {
    let direction = direction.trim();
    let focused = maka_agent_facts::i18n::discovery::investigation_focused(language);
    let broad = maka_agent_facts::i18n::discovery::investigation_broad(language);
    let memory = maka_agent_facts::i18n::discovery::investigation_memory(language);
    let history = maka_agent_facts::i18n::discovery::investigation_history(language);
    let finish = maka_agent_facts::i18n::discovery::investigation_finish(language);
    let mut prompt = if direction.is_empty() {
        broad.to_owned()
    } else {
        format!("{focused}\n{direction}")
    };
    if memory_allowed {
        prompt.push_str(&format!("\n\n{memory}"));
    }
    if history_allowed {
        prompt.push_str(&format!("\n{history}"));
    }
    prompt.push_str(&format!("\n\n{finish}"));
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_worker_uses_the_localized_finish_instructions_in_every_locale() {
        use maka_agent_facts::i18n::discovery;
        for language in Language::all() {
            let finish = discovery::investigation_finish(language);
            let prompt = investigation_prompt(language, "review", true, true);
            assert!(prompt.ends_with(finish), "{language}");
            for name in [LIST, READ, UPSERT, FINISH, COMPLETE] {
                assert!(finish.contains(name), "{language} lacks {name}");
            }
        }
    }
}

fn report_message(
    language: Language,
    title: &str,
    worker: &str,
    record: &str,
    text: &str,
    current_time: Option<&str>,
) -> String {
    let intro = maka_agent_facts::i18n::discovery::report_intro(language, title, worker);
    let review = maka_agent_facts::i18n::discovery::report_review(language);
    let decision = maka_agent_facts::i18n::discovery::report_decision(language);
    let time = current_time.map_or_else(String::new, |time| {
        maka_agent_facts::i18n::discovery::report_current_time(language, time)
    });
    format!("{intro}{time}\n{review}\n\n{text}\n\nDiscoveryMemory record: {record}. {decision}")
}

impl scheduler::Scheduler {
    pub(in crate::owner) async fn discovery_status(
        &self,
        task: &str,
    ) -> Result<Option<ScheduledInvestigation>, String> {
        Ok(self
            .investigation()
            .await?
            .1
            .filter(|job| job.task_id == task)
            .and_then(|job| {
                Some(ScheduledInvestigation {
                    session_id: job.execution.as_ref()?.session_id.clone(),
                    turn_id: job.execution.as_ref()?.turn_id.clone(),
                    phase: match job.phase {
                        Phase::Investigating { .. } => InvestigationPhase::Investigating,
                        Phase::Delivering => InvestigationPhase::Delivering,
                        Phase::Stopping { .. } => InvestigationPhase::Stopping,
                    },
                })
            }))
    }
    async fn investigation(&self) -> Result<(Option<u64>, Option<Job>), String> {
        let record = self.storage.read(ACTIVE.into()).await.map_err(reason)?;
        let revision = record.as_ref().map(|r| r.revision);
        let job: Option<Job> = record
            .and_then(|r| r.data.value().cloned())
            .map(serde_json::from_value)
            .transpose()
            .map_err(reason)?;
        *self.investigation.write().unwrap() =
            job.as_ref().map(|job| scheduler::ActiveInvestigation {
                worker: job.worker.clone(),
                profile: job.tools.profile,
            });
        Ok((revision, job))
    }
    async fn save_investigation(
        &self,
        revision: Option<u64>,
        job: &Job,
    ) -> Result<u64, maka_plugin_core::storage::StoreError> {
        let records = self
            .storage
            .batch(vec![
                mutation(ACTIVE.into(), revision, job)
                    .map_err(maka_plugin_core::storage::StoreError::Unavailable)?,
            ])
            .await?;
        *self.investigation.write().unwrap() = Some(scheduler::ActiveInvestigation {
            worker: job.worker.clone(),
            profile: job.tools.profile,
        });
        self.notify_status_changed();
        Ok(records[0].revision)
    }
    async fn has_active_fire(&self, job: &Job) -> Result<bool, String> {
        let Some(saved) = self.change_basis(&job.task_id).await? else {
            return Ok(false);
        };
        let Some(fire) = saved.plan.pending.as_ref().filter(|fire| {
            saved.plan.task.status == maka_scheduler::task::Status::Active && fire.id == job.fire_id
        }) else {
            return Ok(false);
        };
        let Some(approval @ scheduler::Approval::Discovery { .. }) = &fire.authorization else {
            return Ok(false);
        };
        match approval.followup_grant() {
            Some(grant) => self.followup_is_current(grant).await,
            None => Ok(true),
        }
    }

    pub(super) async fn completed_report_generation(
        &self,
        fire: &str,
    ) -> Result<Option<uuid::Uuid>, String> {
        let record = self
            .storage
            .read(completed_key(fire))
            .await
            .map_err(reason)?;
        record
            .and_then(|record| record.data.value().cloned())
            .map(serde_json::from_value::<Completed>)
            .transpose()
            .map(|completed| completed.and_then(|receipt| receipt.report_generation))
            .map_err(reason)
    }
    pub(super) fn discovery_tool(self: &Arc<Self>) -> ToolRegistration {
        ToolRegistration {
            definition: ToolDefinition {
                provider: None, name: COMPLETE.into(),
                description: "Legacy fallback to finish this investigation when UpsertDossier was not used. Do not call DiscoveryComplete after calling UpsertDossier; end the turn with FinishNoChange instead. Both outcomes end the Turn.".into(),
                input_schema: serde_json::to_value(schemars::schema_for!(ToolRequest<Report>)).expect("discovery schema"),
                output_schema: None, freeform: None,
            },
            nesting: ToolNesting::DirectOnly,
            semantics: ToolSemantics::FinishTurn,
            handler: ToolHandler::Prepared(self.clone()),
        }
    }
    pub(super) fn prepare_discovery(
        &self,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.link.get().and_then(Weak::upgrade);
        Box::pin(async move {
            let owner = owner.ok_or(ToolRejection::Unavailable)?;
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let report = serde_json::from_value::<ToolRequest<Report>>(input)
                .map_err(|e| ToolRejection::InvalidInput {
                    message: e.to_string(),
                })?
                .request;
            let (text, notes) = match &report {
                Report::NoReport { note, notes } => (note, notes),
                Report::Report { text, notes } => (text, notes),
            };
            if text.trim().is_empty() || text.len() > records::MAX_TEXT_BYTES {
                return Err(ToolRejection::InvalidInput {
                    message: "Provide a nonempty result or investigation note of at most 16384 UTF-8 bytes; reference the worker record for longer evidence".into(),
                });
            }
            records::validate_notes(notes)
                .map_err(|message| ToolRejection::InvalidInput { message })?;
            Ok(PreparedEffect::new(move |cancel| {
                Box::pin(async move {
                    if cancel.is_cancelled() {
                        return Err(ToolError::Failed("Discovery cancelled".into()));
                    }
                    // An observer cannot discard an accepted result write.
                    let captured = owner.clone();
                    let job = owner.workers.spawn(async move {
                        captured.complete_discovery(context, report, vec![]).await
                    });
                    job.await
                        .map_err(|e| ToolError::OutcomeUnknown(e.to_string()))??;
                    Ok(serde_json::json!({"recorded":true}).into())
                })
            }))
        })
    }
}

impl Owner {
    pub(super) async fn restore_discovery(&self) -> Result<(), String> {
        let (revision, job) = self.scheduler.investigation().await?;
        let Some(mut job) = job else {
            return Ok(());
        };
        let authorized = self.discovery_authorized(&job).await;
        let pending = self.scheduler.has_active_fire(&job).await?;
        let retired = self.discovery_worker_retired(&job).await?;
        if matches!(job.phase, Phase::Stopping { .. })
            || !pending
            || authorization_revoked(&authorized)
            || retired
        {
            for notice in &job.interrupts {
                self.retract_discovery_request(&job.bot, &notice.identity(&job.fire_id))
                    .await?;
            }
            let delivery = self
                .retract_discovery_request(&job.bot, &report_identity(&job.fire_id))
                .await?;
            if matches!(delivery, MessageResolution::Delivered { .. }) {
                return Ok(());
            }
            if !matches!(job.phase, Phase::Stopping { .. }) {
                job.phase = Phase::Stopping { reason: None };
                self.scheduler
                    .save_investigation(revision, &job)
                    .await
                    .map_err(reason)?;
            }
            // Commit cancellation before the ready queue can resume the original worker.
            if !retired
                && let MessageResolution::Delivered { run, shared: false } = self
                    .retract_discovery_request(&job.worker, &job.request)
                    .await?
            {
                let view = self
                    .session_run(&job.worker, run)
                    .await?
                    .ok_or("discovery_execution_unavailable")?;
                self.stop_discovery_run(&view).await?;
            }
        } else {
            authorized?;
        }
        Ok(())
    }
    async fn discovery_worker_retired(&self, job: &Job) -> Result<bool, String> {
        match self.store.session_retirement(&job.worker).await {
            Ok(retired) => Ok(retired.is_some()),
            Err(maka_event_log::StoreError::SessionNotFound) => Ok(false),
            Err(error) => Err(reason(error)),
        }
    }
    async fn retract_discovery_request(
        &self,
        session: &str,
        request: &str,
    ) -> Result<MessageResolution, String> {
        let _ordered = self.runs.ordered(session).await;
        let queue = self.durable.queue();
        let delivery = queue
            .resolve_message(session.to_owned(), format!("m_{request}"))
            .await
            .map_err(reason)?;
        if matches!(delivery, MessageResolution::Pending) {
            let pending = queue.read(session.to_owned()).await.map_err(reason)?;
            queue
                .execute(
                    session.to_owned(),
                    QueueCommand {
                        id: maka_agent_facts::durable::FactId::new(),
                        at: UnixMillis(now() as i64),
                        expected_revision: pending.revision,
                        edit: QueueEdit::Retract {
                            request: RequestId(request.to_owned()),
                        },
                    },
                    vec![],
                )
                .await
                .map_err(reason)?;
            self.wake_notify.notify_one();
            return Ok(MessageResolution::Cancelled);
        }
        Ok(delivery)
    }
    async fn stop_discovery_run(&self, view: &RunView) -> Result<bool, String> {
        if view.terminal.is_some() || view.stopped {
            return Ok(false);
        }
        self.durable
            .control(
                view.run,
                Head::from(view),
                vec![Change::new(
                    Fact::StopRequested {
                        diagnostic: "discovery_cancelled".into(),
                        requester: maka_agent_facts::durable::StopRequester::Internal,
                    },
                    UnixMillis(now() as i64),
                )],
                vec![],
            )
            .await
            .map_err(reason)?;
        self.wake_notify.notify_one();
        Ok(true)
    }
    pub(super) async fn discovery_tool_grant(
        &self,
        basis: &CapturedRun,
        target: &ScheduledTarget,
        profile: DiscoveryWorkerTools,
        selection: Option<&DiscoveryToolSelection>,
    ) -> Result<scheduler::DiscoveryToolGrant, String> {
        let source = self.session(&target.session_id).await?;
        check_target(&source, target)?;
        let catalog = match profile {
            DiscoveryWorkerTools::ReadOnly => &self.mcp_projects.base.tools,
            DiscoveryWorkerTools::Session => {
                &basis
                    .mcp_catalog
                    .as_ref()
                    .ok_or("discovery_tool_catalog_unavailable")?
                    .for_new_session()
                    .tools
            }
        };
        let editing = basis.model.as_ref().and_then(|model| model.editing_tools);
        let mut names = self
            .select_catalog_tools(
                catalog,
                None,
                false,
                source.configuration.tools.as_deref(),
                editing,
            )
            .names();
        if profile == DiscoveryWorkerTools::ReadOnly {
            names.retain(|name| self.read_only_discovery_tool(name));
        }
        names.extend(
            [MEMORY, LIST, READ]
                .into_iter()
                .filter(|name| catalog.contains(name))
                .map(str::to_owned),
        );
        let names =
            self.discovery_worker_tools(&names, source.configuration.tools.as_deref(), selection);
        // Every requested optional name must still be in the profile, in its displayed
        // category, and under the parent ceiling. Dossier reads are intrinsic to the worker.
        if selection.is_some_and(|selected| {
            selected.iter().any(|(name, group)| {
                !names.contains(name) || self.discovery_tool_group(name) != *group
            })
        }) {
            return Err("scheduler_discovery_tools_changed".into());
        }
        Ok(scheduler::DiscoveryToolGrant { profile, names })
    }

    pub(super) fn discovery_tool_group(&self, name: &str) -> DiscoveryToolGroup {
        if let Some(tool) = self.tool_basis.iter().find(|tool| tool.name() == name) {
            return tool.discovery_group;
        }
        if RECALL_TOOLS.contains(&name) || matches!(name, MEMORY | LIST | READ) {
            return DiscoveryToolGroup::History;
        }
        match name {
            "ScheduledTask" | "CreateGoal" | "GetGoal" | "GoalStatus" | "todo_read"
            | "todo_write" => DiscoveryToolGroup::Sessions,
            _ => DiscoveryToolGroup::Other,
        }
    }

    pub(super) fn read_only_discovery_tool(&self, name: &str) -> bool {
        WORKER_TOOLS.contains(&name)
            || matches!(
                self.discovery_tool_group(name),
                DiscoveryToolGroup::ReadFiles | DiscoveryToolGroup::History
            )
    }

    fn discovery_worker_tools(
        &self,
        names: &[String],
        configured: Option<&[String]>,
        selection: Option<&DiscoveryToolSelection>,
    ) -> Vec<String> {
        let mut allowed: Vec<_> = names
            .iter()
            .filter(|name| {
                !WORKER_TOOLS.contains(&name.as_str())
                    && !DOSSIER_READS.contains(&name.as_str())
                    && (self.settings.recall || !RECALL_TOOLS.contains(&name.as_str()))
                    && configured.is_none_or(|configured| configured.contains(name))
                    && selection.is_none_or(|selected| {
                        selected.get(name.as_str()) == Some(&self.discovery_tool_group(name))
                    })
            })
            .cloned()
            .collect();
        allowed.extend(WORKER_TOOLS.iter().map(|name| (*name).to_owned()));
        allowed.extend(DOSSIER_READS.iter().map(|s| (*s).to_owned()));
        allowed.sort_unstable();
        allowed.dedup();
        allowed
    }

    async fn discovery_authorized(&self, job: &Job) -> Result<u64, String> {
        if !self.settings.bot || !self.settings.scheduled_tasks || !self.bot.is(&job.bot) {
            return Err("discovery_cancelled".into());
        }
        let source = self.session(&job.bot).await?;
        check_target(&source, &job.approval.target)?;
        Ok(source.revision)
    }
    async fn check_discovery_invocation(
        &self,
        context: &ToolCallContext,
        job: &Job,
    ) -> Result<u64, String> {
        if context.execution.session_id != job.worker
            || !matches!(job.phase, Phase::Investigating { .. })
        {
            return Err("discovery_wrong_execution".into());
        }
        let view = self
            .session_run(&job.worker, context.execution.run_id)
            .await?
            .ok_or("discovery_execution_unavailable")?;
        if view.spec.turn_id != context.execution.turn_id || view.stopped || view.terminal.is_some()
        {
            return Err("discovery_execution_closed".into());
        }
        if !matches!(self.durable.queue().resolve_message(job.worker.clone(), format!("m_{}",job.request)).await.map_err(reason)?, MessageResolution::Delivered {run, shared:false} if run == context.execution.run_id)
        {
            return Err("discovery_execution_changed".into());
        }
        let revision = self.discovery_authorized(job).await?;
        if !self.scheduler.has_active_fire(job).await? {
            return Err("discovery_cancelled".into());
        }
        Ok(revision)
    }
    async fn complete_discovery(
        &self,
        context: ToolCallContext,
        report: Report,
        checked: Vec<TopicId>,
    ) -> Result<(), ToolError> {
        let _gate = self.scheduler.gate.lock().await;
        let (revision, job) = self
            .scheduler
            .investigation()
            .await
            .map_err(ToolError::Failed)?;
        let mut job = job.ok_or_else(|| ToolError::Failed("discovery_not_active".into()))?;
        self.check_discovery_invocation(&context, &job)
            .await
            .map_err(ToolError::Failed)?;
        let Phase::Investigating { result } = &mut job.phase else {
            unreachable!()
        };
        if let Some(previous) = result {
            return if *previous == report {
                Ok(())
            } else {
                Err(ToolError::Failed("discovery_result_conflict".into()))
            };
        }
        *result = Some(report);
        job.execution = Some(context.execution);
        if checked.is_empty() {
            self.scheduler
                .save_investigation(revision, &job)
                .await
                .map_err(result_write_error)?;
        } else {
            let state = self
                .discovery
                .touch_statement(checked, UnixMillis(now() as i64));
            let active = mutation(ACTIVE.into(), revision, &job).map_err(ToolError::Failed)?;
            self.commit_discovery_writes(state, vec![active])
                .await
                .map_err(dossiers::write_error)?;
            self.scheduler.notify_status_changed();
        }
        self.scheduler.wake.notify_one();
        Ok(())
    }
    pub(super) async fn dispatch_discovery(
        self: &Arc<Self>,
        fire: &Fire<ScheduledEffect, scheduler::Approval>,
        enabled: bool,
        timezone: &str,
        previous: Option<&Run>,
    ) -> Result<Option<Run>, String> {
        if let Some(record) = self
            .scheduler
            .storage
            .read(completed_key(&fire.id))
            .await
            .map_err(reason)?
            && let Some(value) = record.data.value()
        {
            return Ok(Some(
                serde_json::from_value::<Completed>(value.clone())
                    .map_err(reason)?
                    .run,
            ));
        }
        let (mut revision, current) = self.scheduler.investigation().await?;
        if current.as_ref().is_some_and(|j| j.fire_id != fire.id) {
            return Ok(None);
        }
        let new_job = current.is_none();
        let mut job = if let Some(job) = current {
            job
        } else {
            let Some(
                scheduler::Approval::Discovery {
                    approval, tools, ..
                }
                | scheduler::Approval::CancelledDiscovery { approval, tools },
            ) = &fire.authorization
            else {
                return Err("discovery_approval_missing".into());
            };
            let request = hex::encode(Sha256::digest(fire.id.as_bytes()));
            let worker = format!("{}{}", self.prefix, &request[..32]);
            Job {
                fire_id: fire.id.clone(),
                task_id: fire.task_id.clone(),
                bot: approval.target.session_id.clone(),
                worker,
                request,
                approval: approval.clone(),
                tools: tools.clone(),
                input: String::new().into(),
                execution: None,
                phase: Phase::Investigating { result: None },
                checkpoint: None,
                upserted_dossiers: false,
                interrupts: vec![],
            }
        };
        let authorized = self.discovery_authorized(&job).await;
        if new_job {
            if enabled
                && authorized.is_ok()
                && matches!(
                    fire.authorization,
                    Some(scheduler::Approval::Discovery { .. })
                )
            {
                let source = self.session(&job.bot).await?;
                let allowed = self.discovery_worker_tools(
                    &job.tools.names,
                    source.configuration.tools.as_deref(),
                    fire.effect.selected_discovery_tools(),
                );
                job.input = self
                    .discovery_input(&job, fire, previous, timezone, &allowed)
                    .await?;
            }
            revision = Some(
                self.scheduler
                    .save_investigation(revision, &job)
                    .await
                    .map_err(reason)?,
            );
        }
        let retired = self.discovery_worker_retired(&job).await?;
        if retired
            || matches!(job.phase, Phase::Stopping { .. })
            || !enabled
            || matches!(
                fire.authorization,
                Some(scheduler::Approval::CancelledDiscovery { .. })
            )
            || authorization_revoked(&authorized)
        {
            for notice in &job.interrupts {
                self.retract_discovery_request(&job.bot, &notice.identity(&job.fire_id))
                    .await?;
            }
            if matches!(
                self.retract_discovery_request(&job.bot, &report_identity(&job.fire_id))
                    .await?,
                MessageResolution::Delivered { .. }
            ) {
                return self
                    .settle_discovery(fire, revision, &job, Outcome::Ok, "Report admitted to Bot")
                    .await
                    .map(Some);
            }
            if !matches!(job.phase, Phase::Stopping { .. }) {
                job.phase = Phase::Stopping { reason: None };
                revision = Some(
                    self.scheduler
                        .save_investigation(revision, &job)
                        .await
                        .map_err(reason)?,
                );
            }
            if retired {
                return self
                    .settle_discovery(
                        fire,
                        revision,
                        &job,
                        Outcome::Blocked,
                        "Investigation Session retired",
                    )
                    .await
                    .map(Some);
            }
        } else {
            authorized?;
            while let Some(notice) = job.interrupts.first() {
                match self.deliver_dossier_notice(&job, notice).await {
                    Ok(true) => {
                        job.interrupts.remove(0);
                    }
                    Ok(false) => return Ok(None),
                    Err(error) => {
                        // Persist the block before stopping the worker so a restart
                        // completes cleanup and pauses this plan for the same reason.
                        job.phase = Phase::Stopping {
                            reason: Some(error.discovery_block()?.to_owned()),
                        };
                        self.scheduler
                            .save_investigation(revision, &job)
                            .await
                            .map_err(reason)?;
                        self.scheduler.wake.notify_one();
                        return Ok(None);
                    }
                }
                revision = Some(
                    self.scheduler
                        .save_investigation(revision, &job)
                        .await
                        .map_err(reason)?,
                );
            }
        }
        if matches!(job.phase, Phase::Delivering) {
            return self
                .deliver_discovery_report(fire, revision, &job, timezone)
                .await;
        }
        let queue = self.durable.queue();
        let message = format!("m_{}", job.request);
        let resolution = queue
            .resolve_message(job.worker.clone(), message.clone())
            .await
            .map_err(reason)?;
        match resolution {
            MessageResolution::Missing => {
                if matches!(job.phase, Phase::Stopping { .. }) {
                    return self
                        .settle_discovery(
                            fire,
                            revision,
                            &job,
                            Outcome::Blocked,
                            "Investigation cancelled before admission",
                        )
                        .await
                        .map(Some);
                }
                if let Err(error) = self
                    .enqueue_discovery_worker(&job, fire, previous, timezone)
                    .await
                {
                    return self
                        .settle_discovery(
                            fire,
                            revision,
                            &job,
                            Outcome::Blocked,
                            error.discovery_block()?,
                        )
                        .await
                        .map(Some);
                }
                return Ok(None);
            }
            MessageResolution::Pending => {
                if matches!(job.phase, Phase::Stopping { .. }) {
                    self.retract_discovery_request(&job.worker, &job.request)
                        .await?;
                }
                return Ok(None);
            }
            MessageResolution::Cancelled => {
                return self
                    .settle_discovery(
                        fire,
                        revision,
                        &job,
                        Outcome::Blocked,
                        "Investigation cancelled",
                    )
                    .await
                    .map(Some);
            }
            MessageResolution::Delivered { run, shared } => {
                if shared {
                    return Err("discovery_shared_execution".into());
                }
                let view = self
                    .session_run(&job.worker, run)
                    .await?
                    .ok_or("discovery_execution_unavailable")?;
                let execution = ExecutionIdentity {
                    session_id: job.worker.clone(),
                    turn_id: view.spec.turn_id.clone(),
                    run_id: run,
                };
                if job.execution.as_ref() != Some(&execution) {
                    job.execution = Some(execution);
                    revision = Some(
                        self.scheduler
                            .save_investigation(revision, &job)
                            .await
                            .map_err(reason)?,
                    );
                }
                if matches!(job.phase, Phase::Stopping { .. })
                    && self.stop_discovery_run(&view).await?
                {
                    return Ok(None);
                }
                let Some(terminal) = view.terminal else {
                    return Ok(None);
                };
                let runs = self.runs.state().await;
                if runs
                    .controls
                    .get(&job.worker)
                    .is_some_and(|c| c.execution.run_id == run)
                    || runs
                        .preparing
                        .get(&job.worker)
                        .is_some_and(|p| p.run == run)
                    || (!runs.controls.contains_key(&job.worker)
                        && runs.retained_cleanup.contains_key(&job.worker))
                {
                    return Ok(None);
                }
                drop(runs);
                if terminal != Terminal::Completed || matches!(job.phase, Phase::Stopping { .. }) {
                    return self
                        .settle_discovery(
                            fire,
                            revision,
                            &job,
                            if matches!(job.phase, Phase::Stopping { .. }) {
                                Outcome::Blocked
                            } else {
                                Outcome::Failed
                            },
                            "Investigation execution failed or was stopped",
                        )
                        .await
                        .map(Some);
                }
            }
        }
        match &job.phase {
            Phase::Investigating {
                result: Some(Report::NoReport { .. }),
            } => self
                .settle_discovery(
                    fire,
                    revision,
                    &job,
                    Outcome::Ok,
                    if job.upserted_dossiers {
                        "Dossiers updated"
                    } else {
                        "No report"
                    },
                )
                .await
                .map(Some),
            Phase::Investigating {
                result: Some(Report::Report { .. }),
            } if job.upserted_dossiers => self
                .settle_discovery(fire, revision, &job, Outcome::Ok, "Dossiers updated")
                .await
                .map(Some),
            Phase::Investigating {
                result: Some(Report::Report { .. }),
            } => {
                // The memory record is the durable source for resumed delivery.
                let mut writes = self.scheduler.outcome_mutations(&job, &Outcome::Ok).await?;
                job.phase = Phase::Delivering;
                job.checkpoint = None;
                writes.insert(0, mutation(ACTIVE.into(), revision, &job)?);
                let staged = self.scheduler.storage.batch(writes).await.map_err(reason)?;
                self.deliver_discovery_report(fire, Some(staged[0].revision), &job, timezone)
                    .await
            }
            _ => self
                .settle_discovery(
                    fire,
                    revision,
                    &job,
                    Outcome::Failed,
                    "Investigation ended without a completion tool",
                )
                .await
                .map(Some),
        }
    }
    async fn discovery_input(
        &self,
        job: &Job,
        fire: &Fire<ScheduledEffect, scheduler::Approval>,
        previous: Option<&Run>,
        timezone: &str,
        allowed_tools: &[String],
    ) -> Result<MessageInput, String> {
        let history_allowed = fire.effect.selected_discovery_tools().is_none()
            || allowed_tools.iter().any(|name| {
                !DOSSIER_READS.contains(&name.as_str())
                    && self.discovery_tool_group(name) == DiscoveryToolGroup::History
            });
        let mut prompt = investigation_prompt(
            job.approval.language,
            fire.intent.body(),
            allowed_tools.iter().any(|name| name == MEMORY),
            history_allowed,
        );
        prompt.push_str(&context::environment(
            job.approval.language,
            &job.approval.target.workspace.path,
            timezone,
        ));
        if history_allowed {
            prompt.push_str(&self.discovery_opening(job, previous, allowed_tools).await?);
        }
        Ok(prompt.into())
    }

    async fn enqueue_discovery_worker(
        &self,
        job: &Job,
        fire: &Fire<ScheduledEffect, scheduler::Approval>,
        previous: Option<&Run>,
        timezone: &str,
    ) -> Result<(), CaptureError> {
        let source = self.session(&job.bot).await?;
        let allowed_tools = self.discovery_worker_tools(
            &job.tools.names,
            source.configuration.tools.as_deref(),
            fire.effect.selected_discovery_tools(),
        );
        // A narrower live ceiling must also narrow the references supplied to the model.
        let input = if allowed_tools == job.tools.names {
            job.input.clone()
        } else {
            self.discovery_input(job, fire, previous, timezone, &allowed_tools)
                .await?
        };
        if self
            .store
            .get_session::<StoredSessionConfiguration>(&job.worker)
            .await
            .map_err(reason)?
            .is_none()
        {
            self.store
                .create_session(
                    &job.worker,
                    &job.request,
                    &StoredSessionConfiguration {
                        incognito: source.configuration.incognito,
                        parent_session_id: Some(job.bot.clone()),
                        backend: Some(BackendPreference::model(
                            job.approval.model.clone(),
                            job.approval.thinking_level,
                        )),
                        compaction_prompt: None,
                        dossier_topic: None,
                        applied_preset: None,
                        collaboration_mode: CollaborationMode::Agent,
                        tools: Some(allowed_tools.clone()),
                        title: fire.title.clone(),
                        title_is_manual: true,
                        pinned: false,
                        labels: vec![],
                        workspace: source
                            .workspace_binding
                            .as_ref()
                            .ok_or(CaptureError::WorkspaceUnavailable)?
                            .reference(),
                        permissions: if job.tools.profile == DiscoveryWorkerTools::Session {
                            job.approval.target.permissions.clone()
                        } else {
                            permissions()
                        },
                        boundary_revision: 0,
                    },
                    fire.scheduled_at as u64,
                )
                .await
                .map_err(reason)?;
        }
        let native = self
            .services
            .request(
                maka_capabilities::call::Identity::Native,
                self.stop.child_token(),
            )
            .map_err(reason)?;
        let captured = self
            .capture_current_run(
                &job.worker,
                Some(BackendPreference::model(
                    job.approval.model.clone(),
                    job.approval.thinking_level,
                )),
                job.request.clone(),
                crate::owner::send::PinCapture::Excluded,
                native.scope(),
            )
            .await;
        let cleanup = native.finish().await;
        let mut basis = send::finish_capture(captured, cleanup)?;
        if !job
            .approval
            .accepted_model
            .same_execution_route(basis.model.as_ref().ok_or(CaptureError::ModelUnavailable)?)
        {
            return Err(CaptureError::RouteChanged);
        }
        basis.model = Some(job.approval.accepted_model.clone());
        basis.allowed_tools = Some(allowed_tools);
        basis.background = Some(job.approval.target.clone());
        basis.background_sandbox_ceiling = job.approval.sandbox_ceiling.clone();
        basis.background_kind = BackgroundKind::Schedule {
            task_id: job.task_id.clone(),
        };
        let source = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m_{}", job.request),
                origin: None,
                submitted_content_digest: input.content_digest().map_err(reason)?,
                content: input.clone(),
            },
            unprepared_content: input,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::TurnStarted,
            submitted_intent: None,
        };
        self.enqueue_background(
            &job.worker,
            source,
            &basis,
            &job.request,
            Default::default(),
            false,
        )
        .await?;
        Ok(())
    }
    async fn deliver_dossier_notice(
        &self,
        job: &Job,
        notice: &DossierNotice,
    ) -> Result<bool, CaptureError> {
        let route = notifications::ReturnRoute::new(
            job.approval.accepted_model.clone(),
            job.approval.target.workspace.clone(),
            job.approval.target.binding,
        );
        let report = self
            .prepare_notification_checked(
                &job.bot,
                &route,
                &notice.identity(&job.fire_id),
                |_| format!("{}\n{}", notice.reason, notice.summary),
                MessageOrigin::DiscoveryReport {
                    session_id: job.worker.clone(),
                },
                maka_agent_state::queue::Placement::Followup,
                Some(&job.approval.target),
                UnixMillis(now() as i64),
            )
            .await?;
        Ok(report.is_some())
    }
    async fn deliver_discovery_report(
        &self,
        fire: &Fire<ScheduledEffect, scheduler::Approval>,
        revision: Option<u64>,
        job: &Job,
        timezone: &str,
    ) -> Result<Option<Run>, String> {
        let (record, text) = self.scheduler.report_for_delivery(job).await?;
        let route = notifications::ReturnRoute::new(
            job.approval.accepted_model.clone(),
            job.approval.target.workspace.clone(),
            job.approval.target.binding,
        );
        let at = now();
        let current_time =
            context::local_timestamp(at, timezone).or_else(|| context::timestamp(at));
        let notification = match self
            .prepare_notification_checked(
                &job.bot,
                &route,
                &report_identity(&job.fire_id),
                |language| {
                    report_message(
                        language,
                        &fire.title,
                        &job.worker,
                        &record,
                        &text,
                        current_time.as_deref(),
                    )
                },
                MessageOrigin::DiscoveryReport {
                    session_id: job.worker.clone(),
                },
                maka_agent_state::queue::Placement::Followup,
                Some(&job.approval.target),
                UnixMillis(at as i64),
            )
            .await
        {
            Ok(Some(notification)) => notification,
            Ok(None) => return Ok(None),
            Err(error) => {
                let message = error.discovery_block()?;
                return self
                    .settle_discovery(fire, revision, job, Outcome::Blocked, message)
                    .await
                    .map(Some);
            }
        };
        let delivery = self
            .durable
            .queue()
            .resolve_message(job.bot.clone(), notification.message_id)
            .await
            .map_err(reason)?;
        let (outcome, message) = match delivery {
            MessageResolution::Pending | MessageResolution::Delivered { .. } => {
                (Outcome::Ok, "Report admitted to Bot")
            }
            MessageResolution::Cancelled => (Outcome::Blocked, "Report was withdrawn"),
            MessageResolution::Missing => return Err("discovery_report_receipt_missing".into()),
        };
        if outcome == Outcome::Ok && !job.upserted_dossiers {
            let dossier = maka_agent_state::discovery::DossierUpsert {
                topic_id: TopicId(job.task_id.clone()),
                expected_revision: None,
                title: fire.title.clone(),
                signal: maka_agent_facts::discovery::DossierSignal::Yellow,
                priority_weight: 0.,
                window_at: None,
                summary_md: text,
                change_note: None,
                choices: None,
                artifacts: vec![],
                replace_artifacts: false,
                linked_task_ids: None,
            };
            return self
                .settle_discovery_with(
                    fire,
                    revision,
                    job,
                    outcome,
                    message,
                    Some((dossier, fire.title.clone(), UnixMillis(at as i64))),
                )
                .await
                .map(Some);
        }
        self.settle_discovery(fire, revision, job, outcome, message)
            .await
            .map(Some)
    }

    async fn settle_discovery(
        &self,
        fire: &Fire<ScheduledEffect, scheduler::Approval>,
        revision: Option<u64>,
        job: &Job,
        outcome: Outcome,
        message: &str,
    ) -> Result<Run, String> {
        let message = match (&job.phase, &outcome) {
            (
                Phase::Stopping {
                    reason: Some(reason),
                },
                Outcome::Blocked,
            ) => reason.as_str(),
            _ => message,
        };
        self.settle_discovery_with(fire, revision, job, outcome, message, None)
            .await
    }
    async fn settle_discovery_with(
        &self,
        fire: &Fire<ScheduledEffect, scheduler::Approval>,
        revision: Option<u64>,
        job: &Job,
        outcome: Outcome,
        message: &str,
        dossier: Option<(
            maka_agent_state::discovery::DossierUpsert,
            String,
            UnixMillis,
        )>,
    ) -> Result<Run, String> {
        let run = Run {
            id: fire.id.clone(),
            at: (now() as i64).max(fire.scheduled_at),
            outcome,
            message: message.into(),
            session_id: Some(job.worker.clone()),
            run_id: job.execution.as_ref().map(|e| e.run_id),
        };
        let mut writes = self.scheduler.outcome_mutations(job, &run.outcome).await?;
        let report_generation =
            if run.outcome == Outcome::Ok && matches!(job.phase, Phase::Delivering) {
                fire.authorization
                    .as_ref()
                    .and_then(scheduler::Approval::discovery_generation)
            } else {
                None
            };
        writes.extend([
            mutation(
                completed_key(&fire.id),
                None,
                &Completed {
                    run: run.clone(),
                    report_generation,
                },
            )?,
            Mutation {
                key: ACTIVE.into(),
                expected_revision: revision,
                data: Data::Deleted,
            },
        ]);
        if let Some((input, reason, at)) = dossier {
            let state = self.discovery.upsert_statement(
                input,
                Some(reason),
                Some(dossiers::origin(&job.approval.target)?),
                at,
            );
            self.commit_discovery_writes(state, writes)
                .await
                .map_err(self::reason)?;
        } else {
            self.scheduler.storage.batch(writes).await.map_err(reason)?;
        }
        *self.scheduler.investigation.write().unwrap() = None;
        self.scheduler.wake.notify_one();
        Ok(run)
    }
}

pub(super) fn check_target(
    session: &SessionRecord<ResolvedConfiguration>,
    target: &ScheduledTarget,
) -> Result<(), String> {
    if session.archived
        || session.configuration.workspace != target.workspace
        || session.configuration.permissions != target.permissions
        || session.configuration.boundary_revision != target.boundary_revision
        || session.configuration.binding != target.binding
    {
        Err("scheduler_authorization_changed".into())
    } else {
        Ok(())
    }
}
