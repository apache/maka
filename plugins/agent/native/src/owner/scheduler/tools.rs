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
use maka_agent_facts::configuration::Patch;
use maka_agent_facts::tool_call::ToolRejection;
use maka_agent_facts::tools::*;
use maka_agent_facts::{
    durable::{ContentRef, RunId},
    input::RunInput,
};
use maka_tool_catalog::input::ToolRequest;
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "mode",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Input {
    Create {
        title: String,
        intent_body: String,
        schedule: TaskSchedule,
        #[serde(default = "default_timezone")]
        timezone: String,
        #[serde(default)]
        misfire: TaskMisfire,
        #[serde(default)]
        effect: Target,
        #[serde(default)]
        delivery: AutomationDelivery,
        /// Optional tool profile for discoveries. Follow-ups normally reuse the approved profile.
        worker_tools: Option<DiscoveryWorkerTools>,
        max_fires: Option<u32>,
        expires_at: Option<i64>,
    },
    Get {
        task_id: String,
    },
    Update {
        task_id: String,
        revision: u64,
        title: Option<String>,
        intent_body: Option<String>,
        schedule: Option<TaskSchedule>,
        timezone: Option<String>,
        misfire: Option<TaskMisfire>,
        #[serde(default)]
        max_fires: Patch<u32>,
        #[serde(default)]
        expires_at: Patch<i64>,
    },
    List {
        after: Option<String>,
    },
    Pause {
        task_id: String,
        revision: u64,
    },
    Resume {
        task_id: String,
        revision: u64,
    },
    Delete {
        task_id: String,
        revision: u64,
    },
    TestScript {
        source: String,
        /// Previous script state as JSON (at most 64 KiB compact). Omit or pass null to start without state.
        state: Option<Value>,
    },
}
fn default_timezone() -> String {
    "UTC".into()
}
#[derive(Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Target {
    #[default]
    Session,
    AgentRun,
    Discovery,
}
impl Scheduler {
    pub fn tools(self: &Arc<Self>) -> Vec<ToolRegistration> {
        let mut tools = vec![ToolRegistration {
            definition: ToolDefinition { provider: None, name: "ScheduledTask".into(),
                description: concat!(
                    "Manage automations for this conversation (or across conversations when called from the Bot). Creation activates the rule immediately. When it triggers, intentBody is sent to the agent as the message body. ",
                    "For a model connection, the default is steering. Choose followup to wait for the next turn, or agent_run for a new conversation. To wake this conversation later, create an automation with the message you want to receive, then end the current turn. For external agents, the trigger starts a new turn in the same conversation. ",
                    "Use a time schedule or a Code Mode script. Scripts run async JavaScript with the conversation's sandboxed tools (tools.Read, tools.Write, tools.Edit, tools.ApplyPatch, tools.Shell, tools.WebFetch, tools.SessionList, tools.SessionRead, tools.Recall, tools.RecallMore, and permitted tools.mcp__* listed in ALL_TOOLS) and default to 60-second checks. ",
                    "Return true, false, or {trigger, dedupeKey, summary, data, state}. Only the boolean trigger is required in an object. Without dedupeKey, boolean checks fire on the first true and rearm only after a false check. With dedupeKey (string up to 64 KiB; empty/null omitted), a true check fires whenever dedupeKey differs from the last fired key, even on consecutive true checks or across false checks—use an event-specific key (e.g. commit SHA, comment ID, or state fingerprint), not a static constant (a static key fires once and never again). Summary and data accompany the message. Use text(...) for diagnostic output. ",
                    "Use state for the persisted JSON cursor/snapshot (up to 64 KiB): read it with load(\"state\"), update it via the returned state field or store(\"state\", value), omit state to keep it, or pass null to clear it. Preview with mode test_script, source and optional state (executes once without saving a task); pass a synthetic prior state to test the trigger: true branch (including dedupeKey, summary, and data) before creating the task. ",
                    "A new discovery plan waits for user approval. While handling an approved discovery's report, the Bot can schedule a one-time follow-up using the same tool profile and authority. Set workerTools when requesting a specific profile. Check approved in the result. If false, ask the user to approve the plan in Proactive Discovery. Keep successful background scheduling confirmations internal and share material findings separately. Only the user can resume a discovery plan they paused. ",
                    "Times are Unix milliseconds; timezone is an IANA name (defaults to UTC) and script startAt defaults to 0 (start immediately). List orders active and errored tasks first with revisions. Use mode get to inspect full task details including script source, scriptState, lastDedupeKey, consecutiveErrors, and runs; use mode update to patch an existing task in place while preserving scriptState.",
                ).into(),
                input_schema: serde_json::to_value(schemars::schema_for!(ToolRequest<Input>)).expect("task tool schema"),
                output_schema: None, freeform: None },
            nesting: ToolNesting::Nestable, semantics: ToolSemantics::ExclusiveStep,
            handler: ToolHandler::Prepared(self.clone()),
        }];
        tools.push(self.discovery_tool());
        tools.push(self.discovery_memory_tool());
        tools
    }
}
impl ToolPreparer for Scheduler {
    fn names(&self) -> Vec<String> {
        vec![
            "ScheduledTask".into(),
            super::super::discovery::COMPLETE.into(),
            super::super::discovery::MEMORY.into(),
        ]
    }
    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.link.get().and_then(Weak::upgrade);
        if name == super::super::discovery::COMPLETE {
            return self.prepare_discovery(input, context, cancellation);
        }
        if name == super::super::discovery::MEMORY {
            return self.prepare_discovery_memory(input, context, cancellation);
        }
        Box::pin(async move {
            if name != "ScheduledTask" || owner.is_none() {
                return Err(ToolRejection::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let input = serde_json::from_value::<ToolRequest<Input>>(input)
                .map_err(|error| ToolRejection::InvalidInput {
                    message: error.to_string(),
                })?
                .request;
            let owner = owner.expect("checked owner");
            use maka_agent_facts::display::Text;
            let title = match &input {
                Input::Create { title, .. } => {
                    if let Some(title) = Text::single_line(title) {
                        let title = title.fallback;
                        Text::for_locales(|locale| {
                            maka_agent_facts::i18n::tool_title::create_automation_titled(
                                locale, &title,
                            )
                        })
                    } else {
                        Text::for_locales(|locale| {
                            maka_agent_facts::i18n::tool_title::create_automation(locale).to_owned()
                        })
                    }
                }
                Input::Get { .. } => Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::get_automation(locale).to_owned()
                }),
                Input::Update { title, .. } => {
                    if let Some(title) = title.as_deref().and_then(Text::single_line) {
                        let title = title.fallback;
                        Text::for_locales(|locale| {
                            maka_agent_facts::i18n::tool_title::update_automation_titled(
                                locale, &title,
                            )
                        })
                    } else {
                        Text::for_locales(|locale| {
                            maka_agent_facts::i18n::tool_title::update_automation(locale).to_owned()
                        })
                    }
                }
                Input::List { .. } => Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::list_automations(locale).to_owned()
                }),
                Input::TestScript { .. } => Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::test_automation_script(locale).to_owned()
                }),
                Input::Pause { .. } => Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::pause_automation(locale).to_owned()
                }),
                Input::Resume { .. } => Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::resume_automation(locale).to_owned()
                }),
                Input::Delete { .. } => Text::for_locales(|locale| {
                    maka_agent_facts::i18n::tool_title::delete_automation(locale).to_owned()
                }),
            };
            Ok(PreparedEffect::new(move |cancellation| {
                Box::pin(async move {
                    if cancellation.is_cancelled() {
                        return Err(failed("Scheduled task cancelled"));
                    }
                    let runs = owner.runs.state().await;
                    if runs.closing || !owner.settings.scheduled_tasks {
                        return Err(failed("Scheduled tasks unavailable"));
                    }
                    let captured = owner.clone();
                    let job = owner.workers.spawn(async move {
                        captured.scheduled_tool(input, context, cancellation).await
                    });
                    drop(runs);
                    let value = job.await.map_err(failed)??;
                    Ok(value.into())
                })
            })
            .titled(title)
            .presented("maka.agent.Builtin@1/ScheduledTask".into()))
        })
    }
}
impl Owner {
    async fn followup_approval(
        &self,
        catalog: &repository::Catalog,
        plan: &mut Plan,
        requested_tools: Option<DiscoveryWorkerTools>,
        run: RunId,
        input: &ContentRef,
        at: i64,
    ) -> Result<Option<Approval>, String> {
        let TaskSchedule::Once { run_at } = &plan.task.schedule else {
            return Ok(None);
        };
        let ScheduledEffect::Discovery {
            target,
            model,
            thinking_level,
            worker_tools,
            selected_tools,
        } = &mut plan.task.effect
        else {
            return Ok(None);
        };
        let RunInput::Message {
            source_messages, ..
        } = self.run_content(run, input).await.map_err(reason)?
        else {
            return Ok(None);
        };
        let [source] = source_messages.as_slice() else {
            return Ok(None);
        };
        let Some(MessageOrigin::DiscoveryReport { session_id }) = &source.message.origin else {
            return Ok(None);
        };
        for saved in catalog.plans.values() {
            let parent = &saved.plan;
            let Some(Approval::Discovery {
                approval,
                tools: approved,
                authority: DiscoveryAuthority::User { generation },
            }) = &parent.authorization
            else {
                continue;
            };
            let ScheduledEffect::Discovery {
                target: parent_target,
                model: parent_model,
                thinking_level: parent_thinking,
                selected_tools: parent_selection,
                ..
            } = &parent.task.effect
            else {
                continue;
            };
            if target != parent_target
                || model != parent_model
                || thinking_level != parent_thinking
                || parent.task.status != Status::Active
                || parent
                    .task
                    .expires_at
                    .is_some_and(|expiry| at.max(*run_at) >= expiry)
            {
                continue;
            }
            let profile = requested_tools.unwrap_or(approved.profile);
            if profile == DiscoveryWorkerTools::Session
                && approved.profile == DiscoveryWorkerTools::ReadOnly
            {
                continue;
            }
            let Some(fire) = parent.task.runs.iter().find(|fire| {
                fire.outcome == Outcome::Ok
                    && fire.session_id.as_ref() == Some(session_id)
                    && source.message.message_id
                        == format!("m_{}", super::super::discovery::report_identity(&fire.id))
            }) else {
                continue;
            };
            if self.scheduler.completed_report_generation(&fire.id).await? == Some(*generation) {
                *worker_tools = profile;
                let mut tools = approved.clone();
                tools.profile = profile;
                if profile == DiscoveryWorkerTools::ReadOnly {
                    tools
                        .names
                        .retain(|name| self.read_only_discovery_tool(name));
                }
                *selected_tools = parent_selection.as_ref().map(|selection| {
                    selection
                        .iter()
                        .filter(|(name, _)| tools.names.contains(name))
                        .map(|(name, group)| (name.clone(), *group))
                        .collect()
                });
                return Ok(Some(Approval::Discovery {
                    approval: approval.clone(),
                    tools,
                    authority: DiscoveryAuthority::Followup {
                        grant: FollowupGrant {
                            task_id: parent.task.id.clone(),
                            generation: *generation,
                        },
                    },
                }));
            }
        }
        Ok(None)
    }

    async fn scheduled_tool(
        self: &Arc<Self>,
        input: Input,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        let _gate = match &input {
            Input::TestScript { .. } => None,
            _ => Some(self.scheduler.gate.lock().await),
        };
        let (view, session) = async {
            let session = self
                .tool_store(&context)?
                .get::<StoredSessionConfiguration>()
                .await
                .map_err(|error| error.to_string())?
                .ok_or("agent_session_unavailable")?;
            let view = self
                .durable
                .frontier(context.execution.run_id)
                .await
                .map_err(reason)?;
            if view.spec.session_id != context.execution.session_id
                || view.spec.turn_id != context.execution.turn_id
                || view.stopped
                || view.terminal.is_some()
            {
                return Err("scheduler_invocation_closed".into());
            }
            Ok::<_, String>((view, session))
        }
        .await
        .map_err(failed)?;
        let current_session = || {
            let session = resolve_session(session)?;
            if session.archived
                || session.configuration.permission_basis() != view.spec.permission_basis
            {
                return Err("scheduler_authorization_changed".to_string());
            }
            Ok(session)
        };
        if let Input::TestScript { source, state } = input {
            let session = current_session().map_err(failed)?;
            return self
                .test_script(
                    &context.execution.session_id,
                    &session.configuration,
                    &view.spec.permission_ceiling.sandbox,
                    source,
                    state,
                    cancellation,
                )
                .await;
        }
        let result: Result<Value, String> = async {
        let identity = hex::encode(Sha256::digest(
            serde_json::to_vec(&(&context.execution, &context.operation_id)).map_err(reason)?,
        ));
        let key = format!("tool:{identity}");
        let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&input).map_err(reason)?));
        if let Some(record) = self
            .scheduler
            .storage
            .read(key.clone())
            .await
            .map_err(reason)?
        {
            let receipt = record.data.value().ok_or("scheduler_receipt_invalid")?;
            if receipt["fingerprint"] != fingerprint {
                return Err("scheduler_receipt_conflict".into());
            }
            return Ok(receipt["result"].clone());
        }
        if self.settings.bot {
            self.bot.load().await.map_err(reason)?;
        }
        let is_bot = self.settings.bot && self.bot.is(&context.execution.session_id);
        let mut catalog = self.scheduler.load().await?;
        if let Input::List { after } = &input {
            let entries: Vec<&Saved> = catalog
                .plans
                .values()
                .filter(|saved| {
                    is_bot
                        || matches!(
                            &saved.plan.task.created_by,
                            Creator::Agent { session_id } if session_id == &context.execution.session_id
                        )
                })
                .collect();
            let (tasks, next) = paginate_sorted_plans(entries, after.as_deref(), 20);
            return Ok(serde_json::json!({ "tasks": tasks, "nextCursor": next }));
        }
        if let Input::Get { task_id } = &input {
            let saved = catalog.plans.get(task_id).ok_or("scheduler_task_missing")?;
            if !is_bot
                && !matches!(
                    &saved.plan.task.created_by,
                    Creator::Agent { session_id } if session_id == &context.execution.session_id
                )
            {
                return Err("scheduler_task_outside_conversation".into());
            }
            let mut detail = saved.detail();
            detail.investigation = self.scheduler.discovery_status(task_id).await?;
            return serde_json::to_value(detail).map_err(reason);
        }
        let (id, mut plan) = match input {
            Input::Create {
                title,
                intent_body,
                schedule,
                timezone,
                misfire,
                effect,
                delivery,
                worker_tools,
                max_fires,
                expires_at,
            } => {
                let (effect, authorization) = {
                    let session = current_session()?;
                    let basis = {
                        let runs = self.runs.state().await;
                        runs.controls
                            .get(&context.execution.session_id)
                            .filter(|control| control.execution == context.execution)
                            .ok_or("scheduler_invocation_closed")?
                            .basis
                            .clone()
                    };
                    let target = ScheduledTarget {
                        session_id: session.id,
                        workspace: session.configuration.workspace,
                        permissions: session.configuration.permissions,
                        boundary_revision: session.configuration.boundary_revision,
                        binding: session.configuration.binding,
                    };
                    let sandbox_ceiling = Some(view.spec.permission_ceiling.sandbox);
                    match (&basis.model, &basis.executor) {
                        (Some(accepted), None) => {
                            let model = accepted.selection();
                            let thinking_level = accepted.thinking_level;
                            let effect = match effect {
                                Target::Discovery => {
                                    if !self.settings.bot
                                        || !self.bot.is(&context.execution.session_id)
                                    {
                                        return Err("discovery_requires_bot".into());
                                    }
                                    if matches!(schedule, TaskSchedule::Script { .. }) {
                                        return Err("discovery_requires_time_schedule".into());
                                    }
                                    ScheduledEffect::Discovery {
                                        target: target.clone(),
                                        model: model.clone(),
                                        thinking_level,
                                        worker_tools: worker_tools.unwrap_or_default(),
                                        selected_tools: None,
                                    }
                                }
                                Target::Session => ScheduledEffect::Session {
                                    delivery,
                                    target: target.clone(),
                                    model: model.clone(),
                                    thinking_level,
                                },
                                Target::AgentRun => ScheduledEffect::AgentRun {
                                    target: target.clone(),
                                    model: model.clone(),
                                    thinking_level,
                                },
                            };
                            let approval = if matches!(effect, ScheduledEffect::Discovery { .. }) {
                                None
                            } else {
                                Some(Approval::Execution {
                                    approval: BackgroundGrant::Model(
                                        super::super::notifications::BackgroundApproval {
                                            target,
                                            model,
                                            thinking_level,
                                            accepted_model: accepted.clone(),
                                            language: view.spec.language,
                                            sandbox_ceiling,
                                        },
                                    ),
                                })
                            };
                            (effect, approval)
                        }
                        (None, Some(executor)) if executor.selection.executor == "external" => {
                            if !matches!(effect, Target::Session) {
                                return Err(
                                    "External agents schedule follow-ups in their own conversation"
                                        .into(),
                                );
                            }
                            let selection = executor.selection.clone();
                            (
                                ScheduledEffect::ExecutorSession {
                                    target: target.clone(),
                                    selection: selection.clone(),
                                },
                                Some(Approval::Execution {
                                    approval: BackgroundGrant::Executor(ExecutorApproval {
                                        language: view.spec.language,
                                        target,
                                        selection,
                                        sandbox_ceiling,
                                    }),
                                }),
                            )
                        }
                        _ => return Err("scheduler_backend_unavailable".into()),
                    }
                };
                let id = format!("task-{identity}");
                let at = now() as i64;
                let mut plan = Plan::create(
                    id.clone(),
                    maka_scheduler::task::Create {
                        title,
                        intent_body,
                        schedule,
                        effect,
                        max_fires,
                        expires_at,
                    },
                    Creator::Agent {
                        session_id: context.execution.session_id,
                    },
                    timezone,
                    at,
                )
                .map_err(reason)?;
                plan.misfire = misfire;
                plan.authorization =
                    if matches!(plan.task.effect, ScheduledEffect::Discovery { .. }) {
                        self.followup_approval(
                            &catalog,
                            &mut plan,
                            worker_tools,
                            view.run,
                            &view.spec.input,
                            at,
                        )
                        .await?
                    } else {
                        authorization
                    };
                if plan.authorization.is_none() {
                    plan = plan.pause(at);
                }
                (id, Some(plan))
            }
            Input::Update {
                ref task_id,
                revision,
                ..
            }
            | Input::Pause {
                ref task_id,
                revision,
            }
            | Input::Resume {
                ref task_id,
                revision,
            }
            | Input::Delete {
                ref task_id,
                revision,
            } => {
                let saved = catalog.plans.get(task_id).ok_or("scheduler_task_missing")?;
                if saved.plan.edit_revision != revision {
                    return Err("scheduler_revision_changed".into());
                }
                if !is_bot
                    && !matches!(&saved.plan.task.created_by, Creator::Agent { session_id } if session_id == &context.execution.session_id)
                {
                    return Err("scheduler_task_outside_conversation".into());
                }
                let plan = match input {
                    Input::Update {
                        title,
                        intent_body,
                        schedule,
                        timezone,
                        misfire,
                        max_fires,
                        expires_at,
                        ..
                    } => {
                        let _session = current_session()?;
                        let is_discovery =
                            matches!(saved.plan.task.effect, ScheduledEffect::Discovery { .. });
                        if is_discovery && matches!(schedule, Some(TaskSchedule::Script { .. })) {
                            return Err("discovery_requires_time_schedule".into());
                        }
                        if saved.plan.pending.is_some() {
                            let changes_expiry = match expires_at {
                                Patch::Keep => false,
                                Patch::Clear => saved.plan.task.expires_at.is_some(),
                                Patch::Set(next) => saved.plan.task.expires_at != Some(next),
                            };
                            if is_discovery || changes_expiry {
                                return Err("scheduler_trigger_pending".into());
                            }
                        }
                        let mut base = saved.plan.clone();
                        let timezone_changed = if let Some(tz) = timezone {
                            let changed = base.timezone != tz;
                            base.timezone = tz;
                            changed
                        } else {
                            false
                        };
                        if let Some(misfire) = misfire {
                            base.misfire = misfire;
                        }
                        let at = now() as i64;
                        let schedule = schedule
                            .or_else(|| timezone_changed.then(|| base.task.schedule.clone()));
                        let mut updated = base
                            .update(
                                maka_scheduler::command::Update {
                                    title,
                                    intent_body,
                                    schedule,
                                    effect: None,
                                    max_fires,
                                    expires_at,
                                },
                                at,
                            )
                            .map_err(reason)?;
                        if is_discovery {
                            // Editing an approved discovery plan requires fresh user approval.
                            updated.authorization = None;
                            updated = updated.pause(at);
                        }
                        Some(updated)
                    }
                    Input::Pause { .. } => Some(pause_plan(
                        &saved.plan,
                        now() as i64,
                        Some(PauseSource::Bot),
                    )),
                    Input::Resume { .. } => {
                        let Some(approval) = &saved.plan.authorization else {
                            if matches!(saved.plan.task.effect, ScheduledEffect::Discovery { .. }) {
                                return Err("scheduler_user_approval_required".into());
                            }
                            return Err("scheduler_execution_unavailable".into());
                        };
                        if let Some(grant) = approval.followup_grant()
                            && !self.scheduler.followup_is_current(grant).await?
                        {
                            return Err("scheduler_user_approval_required".into());
                        }
                        let basis = match approval {
                            Approval::Execution { approval } => {
                                self.prepare_scheduled_background(approval, &saved.plan.task.id)
                                    .await?
                            }
                            Approval::Discovery { approval, .. } => {
                                if saved.plan.pause_source != Some(PauseSource::Bot) {
                                    return Err("scheduler_user_resume_required".into());
                                }
                                self.prepare_approved_background(
                                    approval,
                                    BackgroundKind::Schedule {
                                        task_id: saved.plan.task.id.clone(),
                                    },
                                )
                                .await?
                            }
                            Approval::CancelledDiscovery { .. } => {
                                return Err("scheduler_execution_unavailable".into());
                            }
                        };
                        self.validate_background(&basis).await?;
                        Some(saved.plan.resume(now() as i64).map_err(reason)?)
                    }
                    _ => {
                        if let Some(fire) = saved.plan.pending.clone() {
                            self.retract_pending_fire(&fire).await?;
                        }
                        None
                    }
                };
                (task_id.clone(), plan)
            }
            Input::Get { .. } | Input::List { .. } | Input::TestScript { .. } => unreachable!(),
        };
        let revision = catalog
            .plans
            .get(&id)
            .map_or(1, |saved| saved.plan.edit_revision + 1);
        if let Some(plan) = &mut plan {
            plan.edit_revision = revision;
        }
        let mut result = serde_json::json!({ "taskId": id, "revision": revision });
        if let Some(plan) = &plan
            && matches!(plan.task.effect, ScheduledEffect::Discovery { .. })
        {
            result["approved"] = serde_json::json!(plan.authorization.is_some());
        }
        let receipt = Mutation {
            key,
            expected_revision: None,
            data: Data::Present(
                serde_json::json!({ "fingerprint": fingerprint, "result": result }),
            ),
        };
        self.scheduler
            .commit(&mut catalog, &id, plan, Some(receipt))
            .await?;
        self.scheduler.wake.notify_one();
        Ok(result)
        }
        .await;
        result.map_err(failed)
    }
}
fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    use crate::owner::settings_test_support::*;
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tokio::sync::Mutex;

    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("unix epoch")
            .as_millis() as i64
    }

    #[tokio::test]
    async fn scheduled_task_tool_handles_long_dedupe_keys_script_diagnostics_and_pending_delete() {
        let long_key = format!("snap:{}", "x".repeat(512));
        let task_ref: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
        let wait_pending = Arc::new(tokio::sync::Notify::new());
        let trigger_wakes = Arc::new(AtomicUsize::new(0));

        let long_key_cb = long_key.clone();
        let task_ref_cb = task_ref.clone();
        let wait_pending_cb = wait_pending.clone();
        let trigger_wakes_cb = trigger_wakes.clone();

        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_, request, _| {
            let long_key = long_key_cb.clone();
            let task_ref = task_ref_cb.clone();
            let wait_pending = wait_pending_cb.clone();
            let trigger_wakes = trigger_wakes_cb.clone();
            let user = last_user(&request).to_owned();
            let step = tools_after_last_user(&request);
            let prev = last_tool(&request).map(str::to_owned);
            async move {
                if user.contains("STALE-PENDING-WAKE") {
                    trigger_wakes.fetch_add(1, Ordering::SeqCst);
                    return reply("unexpected-stale-wake");
                }
                if user == "probe-and-create" {
                    return match step {
                        0 => tool_call(
                            "t-long".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "test_script",
                                    "state": { "rev": 1 },
                                    "source": format!(
                                        r#"const s = load("state"); return {{ trigger: true, dedupeKey: "{long_key}", summary: null, data: null, state: {{ rev: s.rev + 1 }} }};"#
                                    )
                                }
                            }),
                        ),
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(out["ok"], true, "{out}");
                            assert_eq!(out["triggered"], true, "{out}");
                            assert_eq!(out["dedupeKey"], long_key, "{out}");
                            assert!(out.get("summary").is_none(), "{out}");
                            assert!(out.get("data").is_none(), "{out}");
                            assert_eq!(out["state"], json!({ "rev": 2 }), "{out}");
                            tool_call(
                                "t-undef".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "test_script",
                                        "source": r#"text("only-stdout");"#
                                    }
                                }),
                            )
                        }
                        2 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(out["ok"], false, "{out}");
                            assert!(
                                out["error"]
                                    .as_str()
                                    .is_some_and(|e| e.contains("got null/undefined")),
                                "{out}"
                            );
                            tool_call(
                                "t-empty".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "test_script",
                                        "source": "   "
                                    }
                                }),
                            )
                        }
                        3 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(out["ok"], false, "{out}");
                            tool_call(
                                "t-create".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "create",
                                        "title": "Pending fire delete check",
                                        "intentBody": "STALE-PENDING-WAKE",
                                        "delivery": "followup",
                                        "timezone": "UTC",
                                        "schedule": {
                                            "kind": "once",
                                            "runAt": now_ms() + 1_200
                                        }
                                    }
                                }),
                            )
                        }
                        4 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            let id = out["taskId"].as_str().unwrap().to_owned();
                            let rev = out["revision"].as_u64().unwrap();
                            *task_ref.lock().await = Some((id, rev));
                            reply("created")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "hold-and-delete" {
                    return match step {
                        0 => {
                            wait_pending.notified().await;
                            let (task_id, revision) =
                                task_ref.lock().await.clone().expect("created task");
                            tool_call(
                                "t-delete".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "delete",
                                        "taskId": task_id,
                                        "revision": revision
                                    }
                                }),
                            )
                        }
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert!(out["taskId"].is_string(), "delete must succeed: {out}");
                            reply("deleted")
                        }
                        _ => reply("done"),
                    };
                }
                reply("ok")
            }
        })
        .await;

        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let session = fx
            .create_session_with_tools("scheduler-ax", &["ScheduledTask"])
            .await;

        let first = fx.send(&session, json!("probe-and-create")).await;
        fx.wait_done(&session, &first).await;
        let (task_id, _) = task_ref.lock().await.clone().expect("task created");

        // Hold the session busy until the scheduled followup fires and queues its pending message.
        let second = fx.send(&session, json!("hold-and-delete")).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let got = fx
                    .query("schedules", json!({ "kind": "get", "taskId": task_id }))
                    .await;
                if got["detail"]["pendingFire"].is_string() {
                    let queued = fx.query("queue", json!({ "sessionId": session })).await;
                    if queued["entries"]
                        .as_array()
                        .is_some_and(|entries| !entries.is_empty())
                    {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("scheduled followup should enter pendingFire and queue while session is busy");

        wait_pending.notify_one();
        fx.wait_done(&session, &second).await;
        fx.wait_idle(&session).await;

        // Give the queue/scheduler loop a moment to prove the retracted trigger never wakes the session.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            trigger_wakes.load(Ordering::SeqCst),
            0,
            "retracted pending fire must never wake the session after delete"
        );
        let after = fx
            .query("schedules", json!({ "kind": "get", "taskId": task_id }))
            .await;
        assert!(after["detail"].is_null(), "task must be deleted: {after}");
    }

    #[tokio::test]
    async fn scheduled_task_get_update_defaults_sorted_list_and_ui_delete_retract() {
        let long_key = format!("pr-snap:{}", "y".repeat(320));
        let script_task: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
        let wait_ui_delete = Arc::new(tokio::sync::Notify::new());
        let ui_stale_wakes = Arc::new(AtomicUsize::new(0));

        let long_key_cb = long_key.clone();
        let script_task_cb = script_task.clone();
        let wait_ui_delete_cb = wait_ui_delete.clone();
        let ui_stale_wakes_cb = ui_stale_wakes.clone();

        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_, request, _| {
            let long_key = long_key_cb.clone();
            let script_task = script_task_cb.clone();
            let wait_ui_delete = wait_ui_delete_cb.clone();
            let ui_stale_wakes = ui_stale_wakes_cb.clone();
            let user = last_user(&request).to_owned();
            let step = tools_after_last_user(&request);
            let prev = last_tool(&request).map(str::to_owned);
            async move {
                if user.contains("UI-STALE-PENDING") {
                    ui_stale_wakes.fetch_add(1, Ordering::SeqCst);
                    return reply("unexpected-ui-stale-wake");
                }
                if user.contains("SCRIPT-WATCH-FIRED") || user.contains("ONCE-DONE-FIRED") {
                    return reply("noted");
                }
                if user == "create-defaults" {
                    return match step {
                        0 => tool_call(
                            "c-script".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "create",
                                    "title": "PR watcher v1",
                                    "intentBody": "SCRIPT-WATCH-FIRED",
                                    "delivery": "followup",
                                    "schedule": {
                                        "kind": "script",
                                        "everySeconds": 1,
                                        "source": format!(
                                            r#"const s = load("state"); if (s?.done) return false; return {{ trigger: true, dedupeKey: "{long_key}", state: {{ done: true, rev: 1 }} }};"#
                                        )
                                    }
                                }
                            }),
                        ),
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            let id = out["taskId"].as_str().unwrap().to_owned();
                            let rev = out["revision"].as_u64().unwrap();
                            *script_task.lock().await = Some((id, rev));
                            tool_call(
                                "c-once".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "create",
                                        "title": "One-shot finished",
                                        "intentBody": "ONCE-DONE-FIRED",
                                        "delivery": "followup",
                                        "schedule": {
                                            "kind": "once",
                                            "runAt": now_ms() + 300
                                        }
                                    }
                                }),
                            )
                        }
                        2 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert!(out["taskId"].is_string(), "{out}");
                            reply("created-both")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "inspect-update-list" {
                    let (task_id, rev) = script_task.lock().await.clone().expect("script task");
                    return match step {
                        0 => tool_call(
                            "g-1".into(),
                            "ScheduledTask",
                            json!({ "request": { "mode": "get", "taskId": task_id } }),
                        ),
                        1 => {
                            let detail: Value =
                                serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(detail["timezone"], "UTC", "{detail}");
                            assert_eq!(detail["task"]["schedule"]["startAt"], 0, "{detail}");
                            assert!(
                                detail["task"]["schedule"]["source"]
                                    .as_str()
                                    .is_some_and(|s| s.contains("pr-snap:")),
                                "{detail}"
                            );
                            assert_eq!(
                                detail["scriptState"],
                                json!({ "done": true, "rev": 1 }),
                                "{detail}"
                            );
                            assert_eq!(detail["lastDedupeKey"], long_key, "{detail}");
                            assert_eq!(
                                detail["task"]["runs"].as_array().map(Vec::len),
                                Some(1),
                                "{detail}"
                            );
                            tool_call(
                                "u-1".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "update",
                                        "taskId": task_id,
                                        "revision": rev,
                                        "title": "PR watcher v2",
                                        "schedule": {
                                            "kind": "script",
                                            "everySeconds": 60,
                                            "source": "return false;"
                                        }
                                    }
                                }),
                            )
                        }
                        2 => {
                            let updated: Value =
                                serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(updated["taskId"], task_id, "{updated}");
                            assert_eq!(updated["revision"], rev + 1, "{updated}");
                            tool_call(
                                "g-2".into(),
                                "ScheduledTask",
                                json!({ "request": { "mode": "get", "taskId": task_id } }),
                            )
                        }
                        3 => {
                            let detail: Value =
                                serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(detail["task"]["title"], "PR watcher v2", "{detail}");
                            assert_eq!(
                                detail["task"]["schedule"]["source"], "return false;",
                                "{detail}"
                            );
                            assert_eq!(
                                detail["scriptState"],
                                json!({ "done": true, "rev": 1 }),
                                "update must preserve scriptState: {detail}"
                            );
                            assert!(
                                detail.get("lastDedupeKey").is_none(),
                                "changing script must reset lastDedupeKey: {detail}"
                            );
                            tool_call(
                                "l-1".into(),
                                "ScheduledTask",
                                json!({ "request": { "mode": "list" } }),
                            )
                        }
                        4 => {
                            let listed: Value =
                                serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            let tasks = listed["tasks"].as_array().expect("tasks array");
                            assert_eq!(tasks.len(), 2, "{listed}");
                            assert_eq!(
                                tasks[0]["status"], "active",
                                "active tasks must sort before completed tasks: {listed}"
                            );
                            assert_eq!(tasks[1]["status"], "completed", "{listed}");
                            reply("verified")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "hold-for-ui-delete" {
                    wait_ui_delete.notified().await;
                    return reply("released");
                }
                reply("ok")
            }
        })
        .await;

        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let session = fx
            .create_session_with_tools("scheduler-ax-2", &["ScheduledTask"])
            .await;

        let first = fx.send(&session, json!("create-defaults")).await;
        fx.wait_done(&session, &first).await;
        let (script_id, _) = script_task.lock().await.clone().expect("script task");

        // Wait until the script watcher has fired & settled and the one-shot task has completed.
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let page = fx
                    .query("schedules", json!({ "kind": "list", "sessionId": session }))
                    .await;
                let tasks = page["tasks"].as_array().cloned().unwrap_or_default();
                let script_settled = tasks.iter().any(|t| {
                    t["id"] == script_id
                        && t["fireCount"].as_u64().unwrap_or(0) >= 1
                        && t["pendingFire"].is_null()
                });
                let once_done = tasks
                    .iter()
                    .any(|t| t["title"] == "One-shot finished" && t["status"] == "completed");
                if script_settled && once_done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("script task should settle and one-shot task should complete");
        fx.wait_idle(&session).await;

        let inspect = fx.send(&session, json!("inspect-update-list")).await;
        fx.wait_done(&session, &inspect).await;

        // Verify UI ScheduleChange::Delete atomically retracts a queued pendingFire in one SQLite transaction.
        let obs = fx.query("observe", json!({ "sessionId": session })).await;
        let s = &obs["session"];
        let created = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": {
                        "timezone": "UTC",
                        "misfire": "skip",
                        "task": {
                            "title": "UI pending delete",
                            "intentBody": "UI-STALE-PENDING",
                            "schedule": { "kind": "once", "runAt": now_ms() + 1_200 },
                            "effect": {
                                "kind": "session",
                                "delivery": "followup",
                                "target": {
                                    "sessionId": s["id"],
                                    "workspace": s["workspace"],
                                    "permissions": s["permissions"],
                                    "boundaryRevision": s["boundaryRevision"],
                                    "binding": s["binding"]
                                },
                                "model": {
                                    "connectionId": fx.backend()["connectionId"],
                                    "modelId": fx.backend()["modelId"]
                                },
                                "thinkingLevel": null
                            }
                        }
                    }
                }),
            )
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let ui_task_id = created["taskId"].as_str().unwrap().to_owned();
        let ui_rev = created["revision"].as_u64().unwrap();

        let hold = fx.send(&session, json!("hold-for-ui-delete")).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let got = fx
                    .query("schedules", json!({ "kind": "get", "taskId": ui_task_id }))
                    .await;
                if got["detail"]["pendingFire"].is_string() {
                    let queued = fx.query("queue", json!({ "sessionId": session })).await;
                    if queued["entries"]
                        .as_array()
                        .is_some_and(|entries| !entries.is_empty())
                    {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("UI task should enter pendingFire and queue while session is busy");

        let deleted = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "delete",
                    "taskId": ui_task_id,
                    "revision": ui_rev
                }),
            )
            .await;
        assert_eq!(deleted["kind"], "committed", "{deleted}");

        let queue_after = fx.query("queue", json!({ "sessionId": session })).await;
        assert_eq!(
            queue_after["entries"].as_array().map(Vec::len),
            Some(0),
            "UI delete must atomically retract the pending queued fire: {queue_after}"
        );
        let detail_after = fx
            .query("schedules", json!({ "kind": "get", "taskId": ui_task_id }))
            .await;
        assert!(detail_after["detail"].is_null(), "{detail_after}");

        wait_ui_delete.notify_one();
        fx.wait_done(&session, &hold).await;
        fx.wait_idle(&session).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            ui_stale_wakes.load(Ordering::SeqCst),
            0,
            "retracted UI pending fire must never wake the session"
        );
    }
}
