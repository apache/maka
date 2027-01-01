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
        schedule: ToolSchedule,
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
        schedule: Option<ToolSchedule>,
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ToolSchedule {
    Script {
        source: String,
        #[serde(default = "default_script_interval")]
        every_seconds: u32,
        /// Optional Unix ms start timestamp. Omit to run the first check immediately; pass 0 for Unix-epoch alignment.
        start_at: Option<i64>,
    },
    Once {
        run_at: i64,
    },
    Interval {
        every_seconds: u32,
        start_at: i64,
        #[serde(default)]
        cadence: maka_scheduler::schedule::IntervalCadence,
    },
    Calendar {
        recurrence: maka_scheduler::schedule::Recurrence,
        anchor_at: i64,
    },
    Cron {
        expression: String,
        start_at: i64,
    },
}
fn default_script_interval() -> u32 {
    60
}
impl ToolSchedule {
    fn into_schedule(self, now: i64) -> TaskSchedule {
        match self {
            Self::Script {
                source,
                every_seconds,
                start_at,
            } => TaskSchedule::Script {
                source,
                every_seconds,
                start_at: start_at.unwrap_or_else(|| now.saturating_add(1)),
            },
            Self::Once { run_at } => TaskSchedule::Once { run_at },
            Self::Interval {
                every_seconds,
                start_at,
                cadence,
            } => TaskSchedule::Interval {
                every_seconds,
                start_at,
                cadence,
            },
            Self::Calendar {
                recurrence,
                anchor_at,
            } => TaskSchedule::Calendar {
                recurrence,
                anchor_at,
            },
            Self::Cron {
                expression,
                start_at,
            } => TaskSchedule::Cron {
                expression,
                start_at,
            },
        }
    }
}
fn default_timezone() -> String {
    "UTC".into()
}
pub(super) fn agent_can_access_plan(is_baka: bool, session_id: &str, plan: &Plan) -> bool {
    !plan.task.effect.is_room_message()
        && (is_baka
            || (matches!(&plan.task.created_by, Creator::Agent { session_id: creator } if creator == session_id)
                && plan.task.effect.session_id() == Some(session_id)))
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
                    "Watch for events with a JS condition or set a timer to wake this conversation without spending model tokens on background checks. The Baka can manage automations across conversations. Creation activates the rule immediately. When it triggers, intentBody is sent to the agent as the message body. ",
                    "For a model connection, the default is steering. Choose followup to wait for the next turn, or agent_run for a new conversation. To wake this conversation later, create an automation with the message you want to receive, then end the current turn. For external agents, the trigger starts a new turn in the same conversation. ",
                    "Async Code Mode scripts inherit the session’s preapproved nestable tools, including Room, plugin and MCP tools (see ALL_TOOLS). ",
                    "In Baka sessions, scripts bypass the chat’s coordination-only limit and can use all preapproved workspace, Shell, network, plugin and MCP tools within the sandbox (use test_script to inspect live schemas for the full set in ALL_TOOLS). ",
                    "Interactive and Run-only tools, ScheduledTask and ManageMemory are excluded. Checks default to every 60 seconds and run for up to 30 seconds. Shell is synchronous only, without PTY or extra permissions. ",
                    "A failed script check wakes the owning conversation once per failure streak, even for agent_run, without consuming maxFires; discovery script failures are recorded on the plan. ",
                    "Return true, false, or {trigger, dedupeKey, summary, data, state}. Only the boolean trigger is required in an object. Without dedupeKey, boolean checks fire on the first true and rearm only after a false check. With dedupeKey (string up to 64 KiB; empty/null omitted), a true check fires whenever dedupeKey differs from the last fired key, even on consecutive true checks or across false checks. Use an event-specific key (e.g. commit SHA, comment ID, or state fingerprint), not a static constant (a static key fires once and never again). Summary and data accompany the message. Use text(...) for diagnostic output. ",
                    "Use state for the persisted JSON cursor/snapshot (up to 64 KiB): read it with load(\"state\"), update it via the returned state field or store(\"state\", value), omit state to keep it, or pass null to clear it. Preview with mode test_script, source and optional state (executes once without saving a task); pass a synthetic prior state to test the trigger: true branch (including dedupeKey, summary, and data) before creating the task. ",
                    "A new discovery plan waits for user approval. A discovery plan can use a script schedule to watch for source changes: each check runs with the plan's approved discovery tools, and a trigger's summary and data are passed to the investigation. While handling an approved discovery's report, the Baka can schedule a one-time follow-up using the same tool profile and authority. Set workerTools when requesting a specific profile. Check approved in the result. If false, ask the user to approve the plan in Proactive Discovery. Keep successful background scheduling confirmations internal and share material findings separately. Only the user can resume a discovery plan they paused. ",
                    "Times are Unix milliseconds; timezone is an IANA name (defaults to UTC) and script startAt is optional (omit to run the first check immediately and repeat every everySeconds; pass a future Unix ms timestamp to delay, or 0 for epoch alignment). List orders active and errored tasks first with revisions; pass nextCursor back as after (if automations change mid-pagination, list returns scheduler_list_changed and should be restarted without after). Use mode get to inspect full task details including script source, scriptState, lastDedupeKey, consecutiveErrors, and runs; use mode update to patch an existing task in place while preserving scriptState.",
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
                    session.configuration,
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
            let fingerprint =
                hex::encode(Sha256::digest(serde_json::to_vec(&input).map_err(reason)?));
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
            if self.settings.baka {
                self.baka.load().await.map_err(reason)?;
            }
            let is_baka = self.settings.baka && self.baka.is(&context.execution.session_id);
            let mut catalog = self.scheduler.load().await?;
            if let Input::List { after } = &input {
                let catalog_revision = catalog.revision.unwrap_or(0);
                let entries: Vec<&Saved> = catalog
                    .plans
                    .values()
                    .filter(|saved| {
                        agent_can_access_plan(is_baka, &context.execution.session_id, &saved.plan)
                    })
                    .collect();
                let after_id = match after.as_deref() {
                    Some(cursor) => {
                        let Some((rev, id)) = cursor.split_once(':') else {
                            return Err("scheduler_cursor_invalid".into());
                        };
                        let expected_revision = rev
                            .parse::<u64>()
                            .map_err(|_| "scheduler_cursor_invalid".to_string())?;
                        if expected_revision != catalog_revision {
                            return Err("scheduler_list_changed".into());
                        }
                        if !entries.iter().any(|saved| saved.plan.task.id == id) {
                            return Err("scheduler_cursor_invalid".into());
                        }
                        Some(id)
                    }
                    None => None,
                };
                let (tasks, next_id) = paginate_sorted_plans(entries, after_id, 20);
                let next = next_id.map(|id| format!("{catalog_revision}:{id}"));
                return Ok(serde_json::json!({ "tasks": tasks, "nextCursor": next }));
            }
            if let Input::Get { task_id } = &input {
                let saved = catalog.plans.get(task_id).ok_or("scheduler_task_missing")?;
                if !agent_can_access_plan(is_baka, &context.execution.session_id, &saved.plan) {
                    return Err("scheduler_task_outside_conversation".into());
                }
                let mut detail = saved.detail();
                detail.investigation = self.scheduler.discovery_status(task_id).await?;
                return serde_json::to_value(detail).map_err(reason);
            }
            let mut retract_fire = None;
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
                                        if !self.settings.baka
                                            || !self.baka.is(&context.execution.session_id)
                                        {
                                            return Err("discovery_requires_baka".into());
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
                                let approval =
                                    if matches!(effect, ScheduledEffect::Discovery { .. }) {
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
                    let schedule = schedule.into_schedule(at);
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
                    if !agent_can_access_plan(is_baka, &context.execution.session_id, &saved.plan) {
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
                            if !is_discovery && let Some(approval) = &saved.plan.authorization {
                                let grant_ceiling = approval
                                    .sandbox_ceiling()
                                    .unwrap_or(&maka_sandbox::Sandbox::Disabled);
                                if !view
                                    .spec
                                    .permission_ceiling
                                    .sandbox
                                    .contains(grant_ceiling)
                                    .map_err(reason)?
                                {
                                    return Err("scheduler_authorization_changed".into());
                                }
                            }
                            if saved.plan.pending.is_some() {
                                let changes_schedule = schedule.is_some();
                                let changes_timezone = timezone
                                    .as_deref()
                                    .is_some_and(|tz| tz != saved.plan.timezone);
                                let changes_expiry = match expires_at {
                                    Patch::Keep => false,
                                    Patch::Clear => saved.plan.task.expires_at.is_some(),
                                    Patch::Set(next) => saved.plan.task.expires_at != Some(next),
                                };
                                if is_discovery
                                    || changes_schedule
                                    || changes_timezone
                                    || changes_expiry
                                {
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
                                .map(|schedule| schedule.into_schedule(at))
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
                            Some(PauseSource::Baka),
                        )),
                        Input::Resume { .. } => {
                            let Some(approval) = &saved.plan.authorization else {
                                if matches!(
                                    saved.plan.task.effect,
                                    ScheduledEffect::Discovery { .. }
                                ) {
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
                                    if saved.plan.pause_source != Some(PauseSource::Baka) {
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
                                Approval::CancelledDiscovery { .. }
                                | Approval::RoomMessage { .. } => {
                                    return Err("scheduler_execution_unavailable".into());
                                }
                            };
                            self.validate_background(&basis).await?;
                            Some(saved.plan.resume(now() as i64).map_err(reason)?)
                        }
                        _ => {
                            if let Some(fire) = &saved.plan.pending {
                                if matches!(fire.effect, ScheduledEffect::Discovery { .. }) {
                                    return Err("scheduler_trigger_pending".into());
                                }
                                retract_fire = Some(fire.clone());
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
            if let Some(fire) = retract_fire {
                self.scheduler
                    .commit_delete_with_retract(
                        &self.store,
                        &self.prefix,
                        &mut catalog,
                        &id,
                        fire,
                        Some(receipt),
                    )
                    .await?;
            } else {
                self.scheduler
                    .commit(&mut catalog, &id, plan, Some(receipt))
                    .await?;
            }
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
    use super::{Plan, agent_can_access_plan};
    use crate::owner::settings_test_support::*;
    use maka_agent_api::contract::{ScheduledEffect, TaskSchedule};
    use maka_scheduler::task::{Create, Creator};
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

    fn extract_next_cursor(raw: &str) -> String {
        let parsed: Value = serde_json::from_str(raw).expect("tool output json");
        if let Some(cursor) = parsed.get("nextCursor").and_then(Value::as_str) {
            return cursor.to_owned();
        }
        // A 20-item list exceeds the inline tool display budget and is archived with a tailPreview.
        let text = parsed
            .get("tailPreview")
            .or_else(|| parsed.pointer("/page/content"))
            .and_then(Value::as_str)
            .expect("list output or archived preview");
        let marker = r#""nextCursor":""#;
        let rest = text
            .split_once(marker)
            .unwrap_or_else(|| panic!("nextCursor not found in {raw}"))
            .1;
        rest.split_once('"')
            .unwrap_or_else(|| panic!("unterminated nextCursor in {raw}"))
            .0
            .to_owned()
    }

    async fn preview(fx: &Boundary, session: &str, source: &str) -> Value {
        let report = fx
            .mutate(
                "testScheduleScript",
                json!({"sessionId":session,"source":source}),
            )
            .await;
        assert_eq!(report["ok"], true, "{report}");
        serde_json::from_str(report["stdout"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn automation_respects_native_access_after_external_promotion() {
        use maka_agent_facts::execution::SandboxMode;
        let mock = mock_ai(Arc::default(), |_, request, _| async move {
            if tools_after_last_user(&request) == 0 {
                let path = last_user(&request);
                let input = json!({
                    "command":"echo permitted", "login":false, "justification":"Write the requested file",
                    "additional_permissions":{
                        "filesystem":[{"path":path,"scope":"exact","access":"write"}],
                        "network":"denied"
                    }
                });
                return tool_call("request-write".into(), "Shell", input);
            }
            reply("done")
        }).await;
        let fx = Boundary::open_full(
            mock,
            false,
            "read_only",
            Some(SandboxMode::ReadOnly),
            Some(json!({"runtimes":{"claude":false,"codex":true}})),
            true,
            false,
        )
        .await;
        let path = std::path::Path::new(&fx.ws_path).join("protected.txt");
        tokio::fs::write(&path, "original").await.unwrap();
        let path = tokio::fs::canonicalize(&path).await.unwrap();
        let external = json!({
            "kind":"executor", "selection":{"executor":"external","settings":{"runtime":"codex"}}
        });
        let created = fx
            .mutate(
                "create",
                json!({
                    "title":"External", "labels":[], "backend":external,
                    "workspace":{"kind":"directory","path":fx.ws_path}
                }),
            )
            .await;
        assert_eq!(
            created["session"]["permissions"]["access"], "danger_full_access",
            "{created}"
        );
        let parent = created["session"]["id"].as_str().unwrap();
        let source = format!(
            r#"
            let denied=false;
            try {{await tools.SaveFile({{path:"protected.txt",content:"overwrite"}});}} catch(e) {{denied=true;}}
            const worker=await tools.SessionCreate({{title:"Worker",tools:["Shell"],backend:{}}});
            text({{denied,access:worker.session.permissions.access,id:worker.session.id}});
            return true;
        "#,
            fx.backend()
        );
        let result = preview(&fx, parent, &source).await;
        assert_eq!(result["denied"], true, "{result}");
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "original");
        assert_eq!(result["access"], "read_only");
        let worker = result["id"].as_str().unwrap();
        let sent = fx.send(worker, json!(path)).await;
        let request_id = tokio::time::timeout(
            Duration::from_secs(15),
            fx.pending_request(worker, "permissions"),
        )
        .await
        .expect("worker permission request");
        let request = json!({"sessionId":worker,"requestId":request_id});
        let response = |access: &str| {
            json!({
                "sessionId":worker,"requestId":request_id,
                "answer":{"kind":"permissions","decision":{
                    "decision":"allow","scope":"once",
                    "permissions":{"filesystem":[{"path":path,"scope":"exact","access":access}],"network":"denied"}
                }}
            })
        };
        let source = format!(
            r#"
            const write = await tools.SessionRespond({});
            const read = await tools.SessionRespond({});
            text([write,read.kind]);
            return true;
        "#,
            response("write"),
            response("read")
        );
        assert_eq!(
            preview(&fx, parent, &source).await,
            json!([{"kind":"rejected","reason":"human_action_required"},"recorded"])
        );
        let record = fx.query("interaction", request).await;
        assert_eq!(
            record["outcome"]["decision"]["permissions"]["filesystem"][0]["access"], "read",
            "{record}"
        );
        fx.wait_done(worker, &sent).await;
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn automation_baka_runs_workspace_tools_and_delegates_with_remembered_backend() {
        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("ready") }).await;
        let fx = Boundary::open_full(mock, true, "workspace_write", None, None, true, true).await;
        let baka = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await;
        let id = baka["sessionId"].as_str().unwrap();
        let sent = fx
            .send(id, json!({"message":"ready","backend":fx.backend()}))
            .await;
        fx.wait_done(id, &sent).await;
        fx.wait_idle(id).await;
        let path = std::path::Path::new(&fx.ws_path).join("watch.txt");
        tokio::fs::write(&path, "ready").await.unwrap();
        let source = format!(
            r#"
            const names = ALL_TOOLS.map(t => t.name);
            const listed = ["Shell", "Read", "DiscoveryMemory"].filter(n => names.includes(n));
            const leaked = ["SendUser", "DismissChoice", "sleep", "ScheduledTask"]
                .filter(n => names.includes(n) || typeof tools[n] === "function");
            const shell = await tools.Shell({{command:"echo foreground", login:false}});
            const read = await tools.Read({{path:{}}});
            const worker = await tools.SessionCreate({{title:"Worker", tools:["Shell"]}});
            text({{listed, leaked, stdout:shell.value.output.stdout.trim(), content:read.value.content, worker}});
            return true;
        "#,
            json!(path)
        );
        let result = preview(&fx, id, &source).await;
        assert_eq!(
            result["listed"],
            json!(["Shell", "Read", "DiscoveryMemory"]),
            "{result}"
        );
        assert_eq!(result["leaked"], json!([]), "{result}");
        assert_eq!(result["stdout"], "foreground", "{result}");
        assert_eq!(result["content"], "ready", "{result}");
        assert_eq!(result["worker"]["kind"], "created", "{result}");
        let worker = &result["worker"]["session"];
        assert_eq!(worker["parentSessionId"], id);
        assert_eq!(worker["tools"], json!(["Shell"]));
        assert_eq!(worker["backend"]["connectionId"], fx.connection_id);

        let restricted = fx
            .create_session_with_tools("restricted", &["ScheduledTask", "Recall"])
            .await;
        let tools = preview(
            &fx,
            &restricted,
            r#"
            text([ALL_TOOLS.map(t => t.name), typeof tools.Shell]);
            return true;
        "#,
        )
        .await;
        assert_eq!(tools, json!([["Recall"], "undefined"]));
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn automation_inherits_nestable_session_tools_and_room_seat() {
        let mock = mock_ai(Arc::default(), |_, _, _| async {
            panic!("unexpected model call")
        })
        .await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let id = fx
            .create_session_with_tools(
                "watcher",
                &[
                    "ScheduledTask",
                    "SessionCreate",
                    "SessionSend",
                    "NeedsApproval",
                    "RoomSpaceObserve",
                    "RoomSpaceAct",
                    "ListChildren",
                    "PostToRoom",
                    "SessionManage",
                    "SessionStop",
                    "Shell",
                    "Read",
                    "SaveFile",
                    "ArtifactCreate",
                    "todo_write",
                    "todo_read",
                    "SettingsGet",
                    "GetGoal",
                    "CreateGoal",
                    "RawSend",
                ],
            )
            .await;
        let room = fx.mutate("create", json!({
            "title":"Room", "kind":"room", "labels":[],
            "workspace":{"kind":"directory","path":fx.ws_path},
            "layout":{
                "primary":"watch",
                "spaces":[
                    {"id":"watch","package":"test.automation","entry":"watch","config":{},"authority":"home"},
                    {"id":"chat","package":"maka.room.chat","entry":"main","config":{},"authority":"home"}
                ],
                "bindings":[]
            }
        })).await;
        assert_eq!(room["kind"], "created", "{room}");
        let room = room["session"]["id"].as_str().unwrap();
        let joined = fx
            .mutate(
                "roomManage",
                json!({"sessionId":room,"action":{"kind":"add_members","memberSessionIds":[id]}}),
            )
            .await;
        assert_eq!(joined["added"], json!([id]), "{joined}");
        let room_script = format!(
            r#"
            const roomId={room:?};
            const before=await tools.RoomSpaceObserve({{roomId}});
            const after=await tools.RoomSpaceAct({{roomId,action:"ready"}});
            const batch=await tools.RoomSpaceObserve({{roomId}});
            const empty=await tools.RoomSpaceObserve({{roomId}});
            const post=await tools.PostToRoom({{sessionId:roomId,message:"ready"}});
            text([before.seatId,after.ok,after.view,post.kind,before.droppedEventCount,
                batch.droppedEventCount,batch.events.map(e=>[e.kind,e.payload.seq]),
                empty.events,empty.droppedEventCount]);
            return true;
        "#
        );
        let (observation, out, shell) = tokio::join!(
            preview(&fx, &id, &room_script),
            preview(
                &fx,
                &id,
                r#"
            const denied=["ScheduledTask","SessionSend","NeedsApproval","ArtifactPreview","QuickToolsSettingsGet","CreateGoal"];
            const leaked=denied.filter(n=>ALL_TOOLS.some(t=>t.name===n)||typeof tools[n]==="function");
            const child=await tools.SessionCreate({title:"Child"});
            const sessionId=child.session.id;
            for (const send of [tools.RawSend,tools.PostToRoom]) {
                let rejection;
                try { await send({sessionId,message:"unexpected",onComplete:"notify_caller"}); }
                catch (e) { rejection=String(e); }
                if (!rejection?.includes("Completion notifications require an active caller turn")) throw Error(rejection);
            }
            const changed=await tools.SessionManage({sessionId,action:{kind:"update",title:"Renamed"}});
            const stopped=await tools.SessionStop({sessionId});
            const children=await tools.ListChildren({scope:"children"});
            await tools.todo_write({todos:[{content:"watch",status:"pending"}]});
            const read=await tools.todo_read({});
            const plugin=await tools.ArtifactCreate({mark:42});
            const goal=await tools.GetGoal({});
            const settings=await tools.SettingsGet({});
            const forbiddenSummaryKeys=["quickTools","mcp","plugins","networkProxy","remoteAccess","builtinServer","shell"].filter(k=>Object.prototype.hasOwnProperty.call(settings.readOnlySettings??{},k));
            text([leaked,child.kind,children.sessions.some(c=>c.id===sessionId && c.title==="Renamed"),read.items,plugin,changed.kind,stopped.requested,goal.enabled,typeof settings.revision,forbiddenSummaryKeys]);
            return true;
        "#
            ),
            preview(
                &fx,
                &id,
                r#"
            const file = await tools.SaveFile({path:"watch.txt",content:"before"});
            if (file.kind !== "completed") throw Error(JSON.stringify(file));
            const run=opts=>tools.Shell({command:"echo foreground",login:false,...opts});
            const sync=await run({timeout_ms:60000});
            const bg=await run({run_in_background:true});
            const pty=await run({pty:true});
            const extra=await run({additional_permissions:{filesystem:[],network:"allowed"},justification:"network"});
            text([sync.kind,sync.value.output.stdout.trim(),bg.kind,pty.kind,extra.kind]);
            return true;
        "#
            )
        );
        let seat = format!("home:{}", maka_agent_state::room::core::agent_id(room, &id));
        let retained = (2..=65).map(|seq| json!(["move", seq])).collect::<Vec<_>>();
        assert_eq!(
            observation,
            json!([seat, true, [seat, "ready"], "posted", 0, 1, retained, [], 0])
        );
        assert_eq!(out[0], json!([]));
        assert_eq!(out[1], "created");
        assert_eq!(out[2], true);
        assert_eq!(out[3], json!([{"content":"watch","status":"pending"}]));
        assert_eq!(out[5], "updated");
        assert_eq!(out[6], false);
        assert_eq!(out[7], true);
        assert_eq!(out[8], "number");
        assert_eq!(out[9], json!([]));
        assert_eq!(out[4]["content"]["session"], id, "{out}");
        assert_eq!(out[4]["content"]["args"]["mark"], 42);
        assert_eq!(
            tokio::fs::canonicalize(out[4]["content"]["workspace"].as_str().unwrap())
                .await
                .unwrap(),
            tokio::fs::canonicalize(&fx.ws_path).await.unwrap()
        );
        assert!(
            out[4]["content"]["sandbox"]
                .as_str()
                .unwrap()
                .contains("network: Allowed"),
            "{out}"
        );
        assert_eq!(
            shell,
            json!(["completed", "foreground", "failed", "failed", "failed"])
        );
        let restricted = fx
            .request()
            .with_sandbox_floor(&maka_sandbox::Sandbox::Managed {
                filesystem: maka_sandbox::filesystem::Policy::uniform(
                    maka_sandbox::filesystem::Access::Read,
                ),
                network: maka_sandbox::Network::Denied,
            })
            .unwrap();
        let source = r#"
            let denied = false;
            try { await tools.ArtifactCreate({}); } catch (e) { denied = true; }
            const children = await tools.ListChildren({scope:"children"});
            const write = await tools.SaveFile({path:"watch.txt",content:"after"});
            const read = await tools.Read({path:"watch.txt"});
            text([write.kind, read.value.content]);
            return denied && !ALL_TOOLS.some(t => t.name === "ArtifactCreate") && children.sessions.length === 1;
        "#;
        let reply = restricted
            .mutate(
                "agent",
                0,
                "testScheduleScript".into(),
                json!({"sessionId":id,"source":source}),
                uuid::Uuid::new_v4(),
                json!({}),
                maka_host_runtime::application::Attachments::new(),
            )
            .unwrap()
            .await
            .unwrap();
        let report = returned_result(&reply).unwrap();
        assert_eq!(report["triggered"], true, "{report}");
        assert_eq!(
            serde_json::from_str::<Value>(report["stdout"].as_str().unwrap()).unwrap(),
            json!(["failed", "before"])
        );
        restricted.finish().await.unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn script_failure_wakes_owner_once_and_repair_preserves_agent_run_budget() {
        let (script, inspecting, repair) = Script::new();
        let mock = mock_ai(script.clone(), |script, request, _| async move {
            let user = last_user(&request);
            let call = |id: &str, input: Value| {
                tool_call(id.into(), "ScheduledTask", json!({"request":input}))
            };
            match (user, tools_after_last_user(&request)) {
                ("watch", 0) => call(
                    "create",
                    json!({
                        "mode":"create", "title":"Watch build", "effect":"agent_run",
                        "intentBody":"REPORT-BUILD", "maxFires":1,
                        "schedule":{"kind":"script","everySeconds":1,
                            "source":"throw Error('missing build record');"}
                    }),
                ),
                ("watch", _) => reply("watching"),
                (_, 0) if user.contains("missing build record") => {
                    let facts: Value = serde_json::from_str(user.lines().last().unwrap()).unwrap();
                    call("inspect", json!({"mode":"get", "taskId":facts["taskId"]}))
                }
                (_, 1) if user.contains("missing build record") => {
                    let detail: Value = serde_json::from_str(last_tool(&request).unwrap()).unwrap();
                    let id = &detail["task"]["id"];
                    assert_eq!(detail["task"]["createdBy"]["kind"], "agent");
                    let facts: Value = serde_json::from_str(user.lines().last().unwrap()).unwrap();
                    assert_eq!(
                        facts,
                        json!({
                            "taskId":id, "title":"Watch build", "revision":1,
                            "consecutiveErrors":1, "lastError":detail["task"]["lastError"]
                        })
                    );
                    *script.target.lock().await = Some(id.as_str().unwrap().to_owned());
                    script.pause().await;
                    call(
                        "repair",
                        json!({
                            "mode":"update", "taskId":id, "revision":facts["revision"],
                            "schedule":{"kind":"script", "source":"return true;"}
                        }),
                    )
                }
                _ if user.contains("REPORT-BUILD") => reply("reported"),
                _ => reply("done"),
            }
        })
        .await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let owner = fx
            .create_session_with_tools("watcher", &["ScheduledTask"])
            .await;
        fx.send(&owner, json!("watch")).await;
        tokio::time::timeout(Duration::from_secs(15), async {
            inspecting.await.unwrap();
            let id = script.target.lock().await.clone().unwrap();
            let get = || fx.query("schedules", json!({"kind":"get","taskId":id}));
            loop {
                let got = get().await;
                let detail = &got["detail"];
                if detail["consecutiveErrors"].as_u64().unwrap() >= 2 {
                    let task = &detail["task"];
                    assert_eq!(task["fireCount"], 0);
                    assert!(task["lastFireAt"].is_null());
                    assert!(
                        task["lastError"]
                            .as_str()
                            .unwrap()
                            .contains("missing build record")
                    );
                    assert!(detail["pendingFire"].is_null(), "{detail}");
                    assert_eq!(task["runs"][0]["sessionId"], owner);
                    assert_eq!(task["runs"][0]["outcome"], "failed");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            repair.send(()).unwrap();
            loop {
                let got = get().await;
                let detail = &got["detail"];
                let task = &detail["task"];
                if task["status"] == "completed" {
                    assert_eq!(detail["revision"], 2);
                    assert!(detail.get("consecutiveErrors").is_none());
                    assert!(task["lastError"].is_null());
                    assert_eq!(task["fireCount"], 1);
                    assert_eq!(task["runs"].as_array().unwrap().len(), 2);
                    assert_eq!(task["runs"][0]["outcome"], "ok");
                    assert_ne!(task["runs"][0]["sessionId"].as_str().unwrap(), owner);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("owner should inspect and repair the failed script");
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
        let ui_hold = Arc::new(tokio::sync::Barrier::new(2));
        let ui_stale_wakes = Arc::new(AtomicUsize::new(0));

        let long_key_cb = long_key.clone();
        let script_task_cb = script_task.clone();
        let ui_hold_cb = ui_hold.clone();
        let ui_stale_wakes_cb = ui_stale_wakes.clone();

        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_, request, _| {
            let long_key = long_key_cb.clone();
            let script_task = script_task_cb.clone();
            let ui_hold = ui_hold_cb.clone();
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
                                        "everySeconds": 86_400,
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
                                        "maxFires": 1,
                                        "schedule": { "kind": "script", "source": "return true;" }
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
                            assert!(
                                detail["task"]["schedule"]["startAt"]
                                    .as_i64()
                                    .is_some_and(|ts| ts > 1_700_000_000_000),
                                "omitting script startAt must anchor at creation time for immediate first check: {detail}"
                            );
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
                    ui_hold.wait().await;
                    ui_hold.wait().await;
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

        let hold = fx.send(&session, json!("hold-for-ui-delete")).await;
        tokio::time::timeout(Duration::from_secs(10), ui_hold.wait())
            .await
            .expect("session should enter the held turn before scheduling");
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
                            "maxFires": 1,
                            "schedule": {
                                "kind": "script",
                                "source": "return true;",
                                "startAt": 0,
                                "everySeconds": 1
                            },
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

        ui_hold.wait().await;
        fx.wait_done(&session, &hold).await;
        fx.wait_idle(&session).await;
        assert_eq!(
            ui_stale_wakes.load(Ordering::SeqCst),
            0,
            "retracted UI pending fire must never wake the session"
        );
    }

    #[tokio::test]
    async fn scheduled_task_enforces_retargeted_ownership_pending_schedule_edit_and_list_cursor_revision()
     {
        let created_task: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
        let pending_task: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
        let page_cursor: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let wait_pending = Arc::new(tokio::sync::Notify::new());

        let created_task_cb = created_task.clone();
        let pending_task_cb = pending_task.clone();
        let page_cursor_cb = page_cursor.clone();
        let wait_pending_cb = wait_pending.clone();

        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_, request, _| {
            let created_task = created_task_cb.clone();
            let pending_task = pending_task_cb.clone();
            let page_cursor = page_cursor_cb.clone();
            let wait_pending = wait_pending_cb.clone();
            let user = last_user(&request).to_owned();
            let step = tools_after_last_user(&request);
            let prev = last_tool(&request).map(str::to_owned);
            async move {
                if user == "create-owned-task" {
                    return match step {
                        0 => tool_call(
                            "c-own".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "create",
                                    "title": "Owned by A",
                                    "intentBody": "check",
                                    "schedule": {
                                        "kind": "once",
                                        "runAt": now_ms() + 3_600_000
                                    }
                                }
                            }),
                        ),
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            let id = out["taskId"].as_str().unwrap().to_owned();
                            let rev = out["revision"].as_u64().unwrap();
                            *created_task.lock().await = Some((id, rev));
                            reply("created-owned")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "verify-retargeted-denied" {
                    let (task_id, rev) = created_task.lock().await.clone().expect("owned task");
                    return match step {
                        0 => tool_call(
                            "l-retarget".into(),
                            "ScheduledTask",
                            json!({ "request": { "mode": "list" } }),
                        ),
                        1 => {
                            let listed: Value =
                                serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(
                                listed["tasks"],
                                json!([]),
                                "retargeted task must disappear from original creator list: {listed}"
                            );
                            tool_call(
                                "g-retarget".into(),
                                "ScheduledTask",
                                json!({ "request": { "mode": "get", "taskId": task_id } }),
                            )
                        }
                        2 => {
                            let err = prev.as_deref().unwrap();
                            assert!(
                                err.contains("scheduler_task_outside_conversation"),
                                "get must deny retargeted task: {err}"
                            );
                            tool_call(
                                "u-retarget".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "update",
                                        "taskId": task_id,
                                        "revision": rev + 1,
                                        "title": "hijacked"
                                    }
                                }),
                            )
                        }
                        3 => {
                            let err = prev.as_deref().unwrap();
                            assert!(
                                err.contains("scheduler_task_outside_conversation"),
                                "update must deny retargeted task: {err}"
                            );
                            tool_call(
                                "d-retarget".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "delete",
                                        "taskId": task_id,
                                        "revision": rev + 1
                                    }
                                }),
                            )
                        }
                        4 => {
                            let err = prev.as_deref().unwrap();
                            assert!(
                                err.contains("scheduler_task_outside_conversation"),
                                "delete must deny retargeted task: {err}"
                            );
                            reply("retarget-denied-ok")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "create-pending-task" {
                    return match step {
                        0 => tool_call(
                            "c-pend".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "create",
                                    "title": "Pending schedule edit guard",
                                    "intentBody": "pending-guard",
                                    "delivery": "followup",
                                    "schedule": {
                                        "kind": "interval",
                                        "everySeconds": 60,
                                        "startAt": now_ms() + 600
                                    }
                                }
                            }),
                        ),
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            let id = out["taskId"].as_str().unwrap().to_owned();
                            let rev = out["revision"].as_u64().unwrap();
                            *pending_task.lock().await = Some((id, rev));
                            reply("created-pending")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "verify-pending-update-guard" {
                    let (task_id, rev) = pending_task.lock().await.clone().expect("pending task");
                    return match step {
                        0 => {
                            wait_pending.notified().await;
                            tool_call(
                                "u-sched".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "update",
                                        "taskId": task_id,
                                        "revision": rev,
                                        "schedule": {
                                            "kind": "once",
                                            "runAt": now_ms() + 86_400_000
                                        }
                                    }
                                }),
                            )
                        }
                        1 => {
                            let err = prev.as_deref().unwrap();
                            assert!(
                                err.contains("scheduler_trigger_pending"),
                                "updating schedule while pending must fail: {err}"
                            );
                            tool_call(
                                "u-title".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "update",
                                        "taskId": task_id,
                                        "revision": rev,
                                        "title": "Renamed while pending"
                                    }
                                }),
                            )
                        }
                        2 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(out["revision"], rev + 1, "{out}");
                            tool_call(
                                "d-pend".into(),
                                "ScheduledTask",
                                json!({
                                    "request": {
                                        "mode": "delete",
                                        "taskId": task_id,
                                        "revision": rev + 1
                                    }
                                }),
                            )
                        }
                        3 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(out["taskId"], task_id, "{out}");
                            reply("pending-guard-ok")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "create-21-tasks" {
                    if step < 21 {
                        return tool_call(
                            format!("bulk-{step}"),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "create",
                                    "title": format!("Bulk {step:02}"),
                                    "intentBody": "bulk",
                                    "schedule": {
                                        "kind": "once",
                                        "runAt": now_ms() + 3_600_000 + (step as i64) * 1_000
                                    }
                                }
                            }),
                        );
                    }
                    return reply("bulk-created");
                }
                if user == "list-page-1" {
                    return match step {
                        0 => tool_call(
                            "lp-1".into(),
                            "ScheduledTask",
                            json!({ "request": { "mode": "list" } }),
                        ),
                        1 => {
                            let cursor = extract_next_cursor(prev.as_deref().unwrap());
                            assert!(cursor.contains(':'), "cursor must encode revision: {cursor}");
                            *page_cursor.lock().await = Some(cursor);
                            reply("got-page-1")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "verify-stale-cursor-and-restart" {
                    let stale = page_cursor.lock().await.clone().expect("page 1 cursor");
                    return match step {
                        0 => tool_call(
                            "lp-stale".into(),
                            "ScheduledTask",
                            json!({ "request": { "mode": "list", "after": stale } }),
                        ),
                        1 => {
                            let err = prev.as_deref().unwrap();
                            assert!(
                                err.contains("scheduler_list_changed"),
                                "stale cursor after catalog change must fail explicitly: {err}"
                            );
                            tool_call(
                                "lp-fresh-1".into(),
                                "ScheduledTask",
                                json!({ "request": { "mode": "list" } }),
                            )
                        }
                        2 => {
                            let next = extract_next_cursor(prev.as_deref().unwrap());
                            tool_call(
                                "lp-fresh-2".into(),
                                "ScheduledTask",
                                json!({ "request": { "mode": "list", "after": next } }),
                            )
                        }
                        3 => {
                            let page2: Value =
                                serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(page2["tasks"].as_array().map(Vec::len), Some(1), "{page2}");
                            assert!(page2["nextCursor"].is_null(), "{page2}");
                            reply("pagination-ok")
                        }
                        _ => reply("done"),
                    };
                }
                reply("ok")
            }
        })
        .await;

        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let session_a = fx
            .create_session_with_tools("owner-a", &["ScheduledTask"])
            .await;
        let session_b = fx
            .create_session_with_tools("target-b", &["ScheduledTask"])
            .await;

        // C1: Agent A creates a task, user retargets it to Session B via Workbench RPC.
        let r1 = fx.send(&session_a, json!("create-owned-task")).await;
        fx.wait_done(&session_a, &r1).await;
        let (owned_id, owned_rev) = created_task.lock().await.clone().expect("created task");

        let obs_b = fx.query("observe", json!({ "sessionId": session_b })).await;
        let sb = &obs_b["session"];
        let retargeted = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "update",
                    "taskId": owned_id,
                    "revision": owned_rev,
                    "input": {
                        "timezone": "UTC",
                        "misfire": "skip",
                        "task": {
                            "title": "Retargeted to B",
                            "intentBody": "check",
                            "schedule": { "kind": "once", "runAt": now_ms() + 3_600_000 },
                            "effect": {
                                "kind": "session",
                                "delivery": "steering",
                                "target": {
                                    "sessionId": sb["id"],
                                    "workspace": sb["workspace"],
                                    "permissions": sb["permissions"],
                                    "boundaryRevision": sb["boundaryRevision"],
                                    "binding": sb["binding"]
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
        assert_eq!(retargeted["kind"], "committed", "{retargeted}");

        let r2 = fx.send(&session_a, json!("verify-retargeted-denied")).await;
        fx.wait_done(&session_a, &r2).await;

        // I4: Schedule edits are rejected while a trigger is pending; title edits still succeed.
        let r3 = fx.send(&session_a, json!("create-pending-task")).await;
        fx.wait_done(&session_a, &r3).await;
        let (pend_id, _) = pending_task.lock().await.clone().expect("pending task");

        let r4 = fx
            .send(&session_a, json!("verify-pending-update-guard"))
            .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let got = fx
                    .query("schedules", json!({ "kind": "get", "taskId": pend_id }))
                    .await;
                if got["detail"]["pendingFire"].is_string() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("task should enter pendingFire");
        wait_pending.notify_one();
        fx.wait_done(&session_a, &r4).await;
        fx.wait_idle(&session_a).await;

        // I3: Revision-checked pagination rejects stale cursors when catalog changes mid-pagination.
        let r5 = fx.send(&session_a, json!("create-21-tasks")).await;
        fx.wait_done(&session_a, &r5).await;
        let r6 = fx.send(&session_a, json!("list-page-1")).await;
        fx.wait_done(&session_a, &r6).await;

        // Mutate one task via UI RPC to advance catalog revision between page 1 and page 2.
        let list_ui = fx
            .query(
                "schedules",
                json!({ "kind": "list", "sessionId": session_a }),
            )
            .await;
        let first_task = &list_ui["tasks"][0];
        let paused = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "pause",
                    "taskId": first_task["id"],
                    "revision": first_task["revision"]
                }),
            )
            .await;
        assert_eq!(paused["kind"], "committed", "{paused}");

        let r7 = fx
            .send(&session_a, json!("verify-stale-cursor-and-restart"))
            .await;
        fx.wait_done(&session_a, &r7).await;
    }

    #[tokio::test]
    async fn scheduled_task_update_rejects_narrower_run_sandbox_ceiling() {
        let task_ref: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
        let task_ref_cb = task_ref.clone();

        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_, request, _| {
            let task_ref = task_ref_cb.clone();
            let user = last_user(&request).to_owned();
            let step = tools_after_last_user(&request);
            let prev = last_tool(&request).map(str::to_owned);
            async move {
                if user == "create-high-priv-script" {
                    return match step {
                        0 => tool_call(
                            "c-hi".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "create",
                                    "title": "High-priv watcher",
                                    "intentBody": "notify",
                                    "schedule": {
                                        "kind": "script",
                                        "everySeconds": 3600,
                                        "startAt": now_ms() + 3_600_000,
                                        "source": "return false;"
                                    }
                                }
                            }),
                        ),
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            let id = out["taskId"].as_str().unwrap().to_owned();
                            let rev = out["revision"].as_u64().unwrap();
                            *task_ref.lock().await = Some((id, rev));
                            reply("created")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "update-from-restricted-run" {
                    let (task_id, rev) = task_ref.lock().await.clone().expect("created task");
                    return match step {
                        0 => tool_call(
                            "u-lo".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "update",
                                    "taskId": task_id,
                                    "revision": rev,
                                    "schedule": {
                                        "kind": "script",
                                        "everySeconds": 3600,
                                        "startAt": now_ms() + 3_600_000,
                                        "source": "return true;"
                                    }
                                }
                            }),
                        ),
                        1 => {
                            let err = prev.as_deref().unwrap();
                            assert!(
                                err.contains("scheduler_authorization_changed"),
                                "narrower-sandbox run must not rewrite higher-privilege script: {err}"
                            );
                            reply("denied")
                        }
                        _ => reply("done"),
                    };
                }
                if user == "update-from-high-priv-run" {
                    let (task_id, rev) = task_ref.lock().await.clone().expect("created task");
                    return match step {
                        0 => tool_call(
                            "u-hi".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "update",
                                    "taskId": task_id,
                                    "revision": rev,
                                    "schedule": {
                                        "kind": "script",
                                        "everySeconds": 3600,
                                        "startAt": now_ms() + 3_600_000,
                                        "source": "return { trigger: false };"
                                    }
                                }
                            }),
                        ),
                        1 => {
                            let out: Value = serde_json::from_str(prev.as_deref().unwrap()).unwrap();
                            assert_eq!(out["taskId"], task_id, "{out}");
                            assert_eq!(out["revision"], rev + 1, "{out}");
                            reply("updated")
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
            .create_session_with_tools("ceiling-check", &["ScheduledTask"])
            .await;

        let created = fx.send(&session, json!("create-high-priv-script")).await;
        fx.wait_done(&session, &created).await;
        let (task_id, rev) = task_ref.lock().await.clone().expect("created task");

        // Send a turn into the exact same session with a narrower Run sandbox ceiling.
        let restricted = maka_sandbox::Sandbox::Managed {
            filesystem: maka_sandbox::filesystem::Policy::uniform(
                maka_sandbox::filesystem::Access::Read,
            ),
            network: maka_sandbox::Network::Denied,
        };
        let reply = fx
            .request()
            .with_sandbox_floor(&restricted)
            .expect("attach restricted sandbox floor")
            .mutate(
                "agent",
                0,
                "send".into(),
                json!({ "sessionId": session, "message": "update-from-restricted-run" }),
                uuid::Uuid::new_v4(),
                json!({}),
                maka_capabilities::call::Attachments::new(),
            )
            .expect("send restricted mutate")
            .await
            .expect("send restricted response");
        let sent_restricted = returned_result(&reply).expect("restricted send result");
        fx.wait_done(&session, &sent_restricted).await;

        let after_denied = fx
            .query("schedules", json!({ "kind": "get", "taskId": task_id }))
            .await;
        assert_eq!(after_denied["detail"]["revision"], rev, "{after_denied}");
        assert_eq!(
            after_denied["detail"]["task"]["schedule"]["source"], "return false;",
            "{after_denied}"
        );

        // Same session with its normal high-privilege ceiling can still update the task.
        let allowed = fx.send(&session, json!("update-from-high-priv-run")).await;
        fx.wait_done(&session, &allowed).await;
        let after_allowed = fx
            .query("schedules", json!({ "kind": "get", "taskId": task_id }))
            .await;
        assert_eq!(
            after_allowed["detail"]["revision"],
            rev + 1,
            "{after_allowed}"
        );
        assert_eq!(
            after_allowed["detail"]["task"]["schedule"]["source"], "return { trigger: false };",
            "{after_allowed}"
        );
    }

    #[tokio::test]
    async fn discovery_script_trigger_admits_worker_with_trigger_context() {
        let seen_prompt = Arc::new(Mutex::new(None::<String>));
        let read_path = Arc::new(Mutex::new(String::new()));
        let seen_prompt_cb = seen_prompt.clone();
        let read_path_cb = read_path.clone();
        let mock = mock_ai(Arc::default(), move |_, request, _| {
            let seen_prompt = seen_prompt_cb.clone();
            let read_path = read_path_cb.clone();
            async move {
                let user = last_user(&request).to_owned();
                if user.contains("[Trigger context]") {
                    *seen_prompt.lock().await = Some(user);
                }
                if tools_after_last_user(&request) == 0 {
                    tool_call(
                        "read".into(),
                        "Read",
                        json!({"path": read_path.lock().await.clone()}),
                    )
                } else {
                    tool_call(
                        "complete".into(),
                        "DiscoveryComplete",
                        json!({"request":{"kind":"no_report","note":"checked"}}),
                    )
                }
            }
        })
        .await;
        let fx = Boundary::open_full(mock, true, "workspace_write", None, None, true, true).await;
        let file = std::path::Path::new(&fx.ws_path).join("watch.txt");
        tokio::fs::write(&file, "changed").await.unwrap();
        *read_path.lock().await = file.to_string_lossy().into_owned();
        let baka = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await;
        let id = baka["sessionId"].as_str().unwrap().to_owned();
        let observed = fx.query("observe", json!({"sessionId": id})).await;
        let s = &observed["session"];
        let backend = fx.backend();
        let path_json = serde_json::to_string(&*read_path.lock().await).unwrap();
        let script = format!(
            "const state = load(\"state\"); if (state?.done) return false; const read = await tools.Read({{ path: {path_json} }}); return {{ trigger: true, summary: \"watch.txt changed to \" + read.value.content + \" shell=\" + typeof tools.Shell, data: {{ file: \"watch.txt\" }}, state: {{ done: true }} }};"
        );
        let input = json!({
            "timezone": "UTC",
            "misfire": "latest",
            "task": {
                "title": "Source watch",
                "intentBody": "Investigate changed source",
                "maxFires": null,
                "expiresAt": null,
                "schedule": {
                    "kind": "script",
                    "source": script,
                    "everySeconds": 1,
                    "startAt": now_ms() + 60_000
                },
                "effect": {
                    "kind": "discovery",
                    "target": {
                        "sessionId": s["id"],
                        "workspace": s["workspace"],
                        "permissions": s["permissions"],
                        "boundaryRevision": s["boundaryRevision"],
                        "binding": s["binding"]
                    },
                    "model": {
                        "connectionId": backend["connectionId"],
                        "modelId": backend["modelId"]
                    },
                    "thinkingLevel": null,
                    "workerTools": "read_only"
                }
            }
        });
        let created = fx
            .mutate("schedule", json!({"kind": "create", "input": input}))
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let pending = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert!(pending["detail"]["pendingFire"].is_null(), "{pending}");
        let revision = pending["detail"]["revision"].as_u64().unwrap();
        let triggered = fx
            .mutate(
                "schedule",
                json!({"kind": "trigger_now", "taskId": task_id, "revision": revision}),
            )
            .await;
        assert_eq!(triggered["kind"], "committed", "{triggered}");
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if seen_prompt.lock().await.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("script-triggered discovery should reach the worker");
        let prompt = seen_prompt.lock().await.clone().unwrap();
        let origin_json = prompt
            .lines()
            .next()
            .and_then(|line| {
                maka_agent_facts::language::Language::all()
                    .into_iter()
                    .find_map(|lang| {
                        line.strip_prefix(
                            maka_agent_facts::message::MessageOrigin::prompt_header_prefix(lang),
                        )
                    })
            })
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or_else(|| {
                panic!("expected discovery origin header in worker prompt: {prompt}")
            });
        let origin: serde_json::Value = serde_json::from_str(origin_json)
            .unwrap_or_else(|err| panic!("invalid discovery origin header {origin_json}: {err}"));
        assert_eq!(
            origin,
            json!({
                "kind": "discovery",
                "taskId": task_id,
                "title": "Source watch",
            }),
            "{prompt}"
        );
        assert!(
            prompt.contains("Summary: watch.txt changed to changed shell=undefined"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Data: {\"file\":\"watch.txt\"}"),
            "{prompt}"
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let got = fx
                    .query("schedules", json!({"kind": "get", "taskId": task_id}))
                    .await;
                if got["detail"]["task"]["runs"]
                    .as_array()
                    .is_some_and(|runs| runs.iter().any(|run| run["outcome"] == "ok"))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("discovery report should settle");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn a_check_that_never_starts_stays_out_of_the_sidebar() {
        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("ready") }).await;
        let fx = Boundary::open_full(mock, true, "workspace_write", None, None, true, true).await;
        let baka = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await;
        let id = baka["sessionId"].as_str().unwrap().to_owned();
        let observed = fx.query("observe", json!({"sessionId": id})).await;
        let s = &observed["session"];
        let backend = fx.backend();
        let created = fx
            .mutate(
                "schedule",
                json!({"kind": "create", "input": {
                    "timezone": "UTC",
                    "misfire": "latest",
                    "task": {
                        "title": "Patrol",
                        "intentBody": "Check",
                        "maxFires": null,
                        "expiresAt": null,
                        "schedule": {"kind": "once", "runAt": now_ms() + 3_600_000},
                        "effect": {
                            "kind": "discovery",
                            "target": {
                                "sessionId": s["id"],
                                "workspace": s["workspace"],
                                "permissions": s["permissions"],
                                "boundaryRevision": s["boundaryRevision"],
                                "binding": s["binding"]
                            },
                            "model": {
                                "connectionId": backend["connectionId"],
                                "modelId": backend["modelId"]
                            },
                            "thinkingLevel": null,
                            "workerTools": "read_only"
                        }
                    }
                }}),
            )
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let connection = fx.config.catalog().await.unwrap().connections.remove(0);
        fx.config
            .update_connection(
                serde_json::from_value(json!({
                    "expected": {
                        "connectionId": connection.connection_id,
                        "revision": connection.revision
                    },
                    "changes": {"enabled": false}
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let detail = async || {
            fx.query("schedules", json!({"kind": "get", "taskId": task_id}))
                .await["detail"]
                .clone()
        };
        let triggered = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "trigger_now",
                    "taskId": task_id,
                    "revision": detail().await["revision"]
                }),
            )
            .await;
        assert_eq!(triggered["kind"], "committed", "{triggered}");
        let run = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let run = detail().await["task"]["runs"][0].clone();
                if !run.is_null() {
                    break run;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the check should settle");
        assert_eq!(run["outcome"], "blocked", "{run}");
        let check = run["sessionId"].as_str().unwrap();
        let queue = fx.query("queue", json!({"sessionId": check})).await;
        assert_eq!(queue["entries"], json!([]), "{queue}");
        let listed = async |exclude: bool| {
            let page = fx
                .query(
                    "list",
                    json!({
                        "filter": "all",
                        "rootsOnly": false,
                        "excludeScheduled": exclude,
                        "position": {"kind": "start"}
                    }),
                )
                .await;
            page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|session| session["id"] == check)
        };
        assert!(listed(false).await);
        assert!(!listed(true).await);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn discovery_script_read_only_clears_external_native_access() {
        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("ready") }).await;
        let fx = Boundary::open_full(mock, true, "read_only", None, None, true, false).await;
        let baka = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await;
        let id = baka["sessionId"].as_str().unwrap().to_owned();
        let mut config = fx.owner.session(&id).await.unwrap().configuration;
        config.permissions.access = crate::contract::WorkspaceAccess::DangerFullAccess;
        config.native_access_before_external =
            Some(crate::contract::WorkspaceAccess::WorkspaceWrite);
        let grant = super::super::DiscoveryToolGrant {
            profile: crate::contract::DiscoveryWorkerTools::ReadOnly,
            names: vec!["Read".into(), super::super::super::discovery::MEMORY.into()],
        };
        let prepared = fx.owner.discovery_script_config(config, &grant);
        assert_eq!(
            prepared.permissions,
            super::super::super::discovery::permissions()
        );
        assert_eq!(prepared.native_access_before_external, None);
        assert_eq!(
            prepared.tools,
            Some(vec!["Read".to_owned()]),
            "read-only discovery scripts keep only approved read tools"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn baka_creates_paused_discovery_script_plan_until_user_approval() {
        let mock = mock_ai(Arc::default(), |_, request, _| async move {
            if crate::owner::settings_test_support::strip_user_message_id_header(last_user(
                &request,
            )) == "create-source-watch"
            {
                if tools_after_last_user(&request) == 0 {
                    return tool_call(
                        "create".into(),
                        "ScheduledTask",
                        json!({"request":{
                            "mode":"create",
                            "title":"Source watch",
                            "intentBody":"Investigate changed source",
                            "effect":"discovery",
                            "workerTools":"read_only",
                            "schedule":{
                                "kind":"script",
                                "source":"return false;",
                                "everySeconds":1
                            }
                        }}),
                    );
                }
                return reply("waiting for approval");
            }
            reply("ok")
        })
        .await;
        let fx = Boundary::open_full(mock, true, "workspace_write", None, None, true, false).await;
        let baka = fx
            .mutate(
                "openBaka",
                json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await;
        let id = baka["sessionId"].as_str().unwrap().to_owned();
        let sent = fx
            .send(
                &id,
                json!({"message":"create-source-watch","backend":fx.backend()}),
            )
            .await;
        fx.wait_done(&id, &sent).await;
        let page = fx
            .query("schedules", json!({"kind":"discovery","sessionId":id}))
            .await;
        let task = page["tasks"]
            .as_array()
            .and_then(|tasks| tasks.iter().find(|task| task["title"] == "Source watch"))
            .unwrap_or_else(|| panic!("missing discovery script task: {page}"))
            .clone();
        assert_eq!(task["schedule"]["kind"], "script", "{task}");
        assert_eq!(task["approved"], false, "{task}");
        let detail = fx
            .query("schedules", json!({"kind":"get","taskId":task["id"]}))
            .await;
        assert_eq!(detail["detail"]["task"]["status"], "paused", "{detail}");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn trigger_now_on_regular_script_automation_executes_when_script_returns_false() {
        let fired = Arc::new(AtomicUsize::new(0));
        let task_ref: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let fired_cb = fired.clone();
        let task_ref_cb = task_ref.clone();
        let mock = mock_ai(Arc::default(), move |_, request, _| {
            let fired = fired_cb.clone();
            let task_ref = task_ref_cb.clone();
            async move {
                if last_user(&request) == "create-regular-script" {
                    if tools_after_last_user(&request) == 0 {
                        return tool_call(
                            "create".into(),
                            "ScheduledTask",
                            json!({
                                "request": {
                                    "mode": "create",
                                    "title": "Regular run-now script",
                                    "intentBody": "TRIGGER-NOW-REGULAR-SCRIPT-FIRED",
                                    "schedule": {
                                        "kind": "script",
                                        "source": "return false;",
                                        "everySeconds": 3600,
                                        "startAt": now_ms() + 3_600_000
                                    }
                                }
                            }),
                        );
                    }
                    let out: Value = serde_json::from_str(last_tool(&request).unwrap()).unwrap();
                    *task_ref.lock().await = Some(out["taskId"].as_str().unwrap().to_owned());
                    return reply("created");
                }
                if last_user(&request).contains("TRIGGER-NOW-REGULAR-SCRIPT-FIRED") {
                    fired.fetch_add(1, Ordering::SeqCst);
                    return reply("executed");
                }
                reply("ok")
            }
        })
        .await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let owner = fx
            .create_session_with_tools("script-owner", &["ScheduledTask"])
            .await;
        let sent = fx.send(&owner, json!("create-regular-script")).await;
        fx.wait_done(&owner, &sent).await;
        let task_id = task_ref.lock().await.clone().expect("created task");
        let before = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert_eq!(
            before["detail"]["task"]["schedule"]["source"], "return false;",
            "{before}"
        );
        assert!(before["detail"]["pendingFire"].is_null(), "{before}");
        let revision = before["detail"]["revision"].as_u64().unwrap();
        let triggered = fx
            .mutate(
                "schedule",
                json!({"kind": "trigger_now", "taskId": task_id, "revision": revision}),
            )
            .await;
        assert_eq!(triggered["kind"], "committed", "{triggered}");
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if fired.load(Ordering::SeqCst) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect(
            "TriggerNow on a regular script automation must execute even when the script returns false",
        );
        assert_eq!(
            fired.load(Ordering::SeqCst),
            1,
            "TriggerNow should fire exactly once"
        );
        fx.shutdown().await;
    }
    async fn create_test_room(fx: &Boundary, title: &str) -> String {
        let room = fx
            .mutate(
                "create",
                json!({
                    "title": title,
                    "kind": "room",
                    "labels": [],
                    "workspace": {"kind": "directory", "path": fx.ws_path}
                }),
            )
            .await;
        assert_eq!(room["kind"], "created", "{room}");
        room["session"]["id"].as_str().unwrap().to_owned()
    }

    fn room_schedule_input(
        room: &str,
        body: &str,
        schedule: Value,
        mentions: Vec<String>,
    ) -> Value {
        json!({
            "timezone": "UTC",
            "misfire": "skip",
            "task": {
                "title": "Room reminder",
                "intentBody": body,
                "schedule": schedule,
                "effect": {
                    "kind": "room_message",
                    "roomId": room,
                    "mentions": mentions
                }
            }
        })
    }

    async fn room_messages(fx: &Boundary, room: &str) -> Vec<Value> {
        let page = fx
            .query(
                "history",
                json!({"sessionId": room, "position": {"kind": "tail"}}),
            )
            .await;
        page["page"]["items"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn wait_room_messages(fx: &Boundary, room: &str) -> Vec<Value> {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let messages = room_messages(fx, room).await;
                if !messages.is_empty() {
                    break messages;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("scheduled Room message should be posted")
    }

    #[tokio::test]
    async fn room_scheduled_message_posts_once_without_agent_turn() {
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls = model_calls.clone();
        let mock = mock_ai(Arc::default(), move |_, _, _| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                reply("unexpected model call")
            }
        })
        .await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let room = create_test_room(&fx, "Scheduled Room").await;
        let input = room_schedule_input(
            &room,
            "Scheduled room message",
            json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
            Vec::new(),
        );
        let created = fx
            .mutate("schedule", json!({"kind": "create", "input": input}))
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let listed = fx
            .query("schedules", json!({"kind": "list", "sessionId": room}))
            .await;
        let tasks = listed["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 1, "{listed}");
        assert_eq!(tasks[0]["room"], true, "{listed}");
        let detail = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert_eq!(
            detail["detail"]["task"]["effect"]["kind"], "room_message",
            "{detail}"
        );
        let revision = detail["detail"]["revision"].as_u64().unwrap();
        let triggered = fx
            .mutate(
                "schedule",
                json!({"kind": "trigger_now", "taskId": task_id, "revision": revision}),
            )
            .await;
        assert_eq!(triggered["kind"], "committed", "{triggered}");
        let messages = wait_room_messages(&fx, &room).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0]["author"], json!({"kind": "scheduled"}));
        assert_eq!(messages[0]["content"]["text"], "Scheduled room message");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(room_messages(&fx, &room).await.len(), 1);
        assert_eq!(
            model_calls.load(Ordering::SeqCst),
            0,
            "a Room schedule without mentions must not call a model"
        );
        let settled = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert_eq!(
            settled["detail"]["task"]["runs"][0]["outcome"], "ok",
            "{settled}"
        );
        let global_clear = fx
            .mutate("schedule", json!({"kind": "clear_finished"}))
            .await;
        assert_eq!(global_clear["kind"], "cleared", "{global_clear}");
        assert_eq!(global_clear["count"], 0, "{global_clear}");
        let retained = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert!(
            !retained["detail"].is_null(),
            "global clear-finished must not delete Room schedules: {retained}"
        );
        let room_clear = fx
            .mutate(
                "schedule",
                json!({"kind": "clear_finished", "sessionId": room}),
            )
            .await;
        assert_eq!(room_clear["kind"], "cleared", "{room_clear}");
        assert_eq!(room_clear["count"], 1, "{room_clear}");
        let cleared = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert!(cleared["detail"].is_null(), "{cleared}");
        fx.shutdown().await;
    }

    #[test]
    fn baka_cannot_access_room_schedules() {
        let plan = Plan::create(
            "task-room".into(),
            Create {
                title: "Room reminder".into(),
                intent_body: "Scheduled room message".into(),
                schedule: TaskSchedule::Once {
                    run_at: now_ms() + 3_600_000,
                },
                effect: ScheduledEffect::RoomMessage {
                    room_id: "room".into(),
                    mentions: Vec::new(),
                },
                max_fires: None,
                expires_at: None,
            },
            Creator::User,
            "UTC".into(),
            now_ms(),
        )
        .expect("valid Room schedule plan");
        assert!(!agent_can_access_plan(true, "baka", &plan));
        assert!(!agent_can_access_plan(false, "baka", &plan));
    }

    #[tokio::test]
    async fn room_script_schedule_posts_when_condition_matches() {
        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("unexpected") }).await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let room = create_test_room(&fx, "Script Room").await;
        let input = room_schedule_input(
            &room,
            "Script room message",
            json!({
                "kind": "script",
                "source": "return true;",
                "everySeconds": 1,
                "startAt": now_ms() + 50
            }),
            Vec::new(),
        );
        let created = fx
            .mutate("schedule", json!({"kind": "create", "input": input}))
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let messages = wait_room_messages(&fx, &room).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0]["author"], json!({"kind": "scheduled"}));
        assert_eq!(messages[0]["content"]["text"], "Script room message");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn room_schedule_requires_existing_room_and_follows_lifecycle() {
        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("unexpected") }).await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let missing = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        "missing-room",
                        "No room",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        Vec::new()
                    )
                }),
            )
            .await;
        assert_eq!(missing["kind"], "rejected", "{missing}");
        assert_eq!(missing["reason"], "scheduler_room_unavailable");

        let room = create_test_room(&fx, "Lifecycle Room").await;
        let invalid_mention = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        &room,
                        "Invalid mention",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        vec!["maka://root/".into()]
                    )
                }),
            )
            .await;
        assert_eq!(invalid_mention["kind"], "rejected", "{invalid_mention}");
        assert_eq!(invalid_mention["reason"], "scheduler_room_mention_invalid");
        let self_mention = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        &room,
                        "Self mention",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        vec![room.clone()]
                    )
                }),
            )
            .await;
        assert_eq!(self_mention["kind"], "rejected", "{self_mention}");
        assert_eq!(self_mention["reason"], "scheduler_room_mention_invalid");
        let created = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        &room,
                        "Lifecycle room message",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        Vec::new()
                    )
                }),
            )
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let global = fx.query("schedules", json!({"kind": "list"})).await;
        assert!(
            global["tasks"]
                .as_array()
                .is_some_and(|rows| rows.is_empty()),
            "ordinary automation list must keep excluding Room schedules: {global}"
        );
        let rooms = fx
            .query("schedules", json!({"kind": "list", "room": true}))
            .await;
        assert_eq!(rooms["tasks"].as_array().map(Vec::len), Some(1), "{rooms}");
        assert_eq!(rooms["tasks"][0]["id"], task_id, "{rooms}");
        assert_eq!(rooms["tasks"][0]["room"], true, "{rooms}");
        let scoped = fx
            .query(
                "schedules",
                json!({"kind": "list", "room": true, "sessionId": room}),
            )
            .await;
        assert_eq!(
            scoped["tasks"].as_array().map(Vec::len),
            Some(1),
            "{scoped}"
        );
        let observed = fx.query("observe", json!({"sessionId": room})).await;
        let revision = observed["session"]["revision"].as_u64().unwrap();
        let archived = fx
            .mutate(
                "changeSession",
                json!({"sessionId": room, "action": "archive", "expectedRevision": revision}),
            )
            .await;
        assert_eq!(archived["kind"], "changed", "{archived}");
        let detail = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert_eq!(
            detail["detail"]["task"]["status"], "paused",
            "archiving a Room must pause its schedules in the same transaction: {detail}"
        );
        let revision = archived["session"]["revision"].as_u64().unwrap();
        let restored = fx
            .mutate(
                "changeSession",
                json!({"sessionId": room, "action": "restore", "expectedRevision": revision}),
            )
            .await;
        assert_eq!(restored["kind"], "changed", "{restored}");
        let detail = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert_eq!(
            detail["detail"]["task"]["status"], "paused",
            "restoring a Room must not resume schedules automatically: {detail}"
        );
        let revision = restored["session"]["revision"].as_u64().unwrap();
        let removed = fx
            .mutate(
                "changeSession",
                json!({"sessionId": room, "action": "remove", "expectedRevision": revision}),
            )
            .await;
        assert_eq!(removed["kind"], "removed", "{removed}");
        let detail = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        assert!(
            detail["detail"].is_null(),
            "removing a Room must delete its schedules in the same transaction: {detail}"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn room_scheduled_message_wakes_explicitly_mentioned_member() {
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls = model_calls.clone();
        let mock = mock_ai(Arc::default(), move |_, _, _| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                reply("done")
            }
        })
        .await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let room = create_test_room(&fx, "Wake Room").await;
        let worker = fx
            .create_session_with_tools("Room worker", &["SessionSend"])
            .await;
        let added = fx
            .mutate(
                "roomManage",
                json!({
                    "sessionId": room,
                    "action": {"kind": "add_members", "memberSessionIds": [worker]}
                }),
            )
            .await;
        assert_eq!(added["added"], json!([worker]), "{added}");
        let created = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        &room,
                        "Please check the queue",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        vec![worker.clone()]
                    )
                }),
            )
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let detail = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        let revision = detail["detail"]["revision"].as_u64().unwrap();
        let triggered = fx
            .mutate(
                "schedule",
                json!({"kind": "trigger_now", "taskId": task_id, "revision": revision}),
            )
            .await;
        assert_eq!(triggered["kind"], "committed", "{triggered}");
        let messages = wait_room_messages(&fx, &room).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0]["mentions"], json!([worker]), "{messages:?}");
        assert!(
            messages[0]["deliveries"]
                .as_array()
                .is_some_and(|items| items.iter().any(|delivery| {
                    delivery["kind"] == "accepted" && delivery["sessionId"] == worker
                })),
            "{messages:?}"
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if model_calls.load(Ordering::SeqCst) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("mentioned Room member should be woken");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn room_schedule_on_room_without_chat_settles_blocked_immediately() {
        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("unexpected") }).await;
        let fx = Boundary::open_with_scheduled_tasks(mock).await;
        let created = fx
            .mutate(
                "create",
                json!({
                    "title": "No Chat Room",
                    "kind": "room",
                    "labels": [],
                    "workspace": {"kind": "directory", "path": fx.ws_path},
                    "layout": {
                        "primary": "watch",
                        "spaces": [
                            {"id": "watch", "package": "test.automation", "entry": "watch", "config": {}, "authority": "home"}
                        ],
                        "bindings": []
                    }
                }),
            )
            .await;
        assert_eq!(created["kind"], "created", "{created}");
        let room = created["session"]["id"].as_str().unwrap().to_owned();
        let scheduled = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        &room,
                        "No chat mounted",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        Vec::new()
                    )
                }),
            )
            .await;
        assert_eq!(scheduled["kind"], "committed", "{scheduled}");
        let task_id = scheduled["taskId"].as_str().unwrap().to_owned();
        let detail = fx
            .query("schedules", json!({"kind": "get", "taskId": task_id}))
            .await;
        let revision = detail["detail"]["revision"].as_u64().unwrap();
        let triggered = fx
            .mutate(
                "schedule",
                json!({"kind": "trigger_now", "taskId": task_id, "revision": revision}),
            )
            .await;
        assert_eq!(triggered["kind"], "committed", "{triggered}");
        let detail = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let detail = fx
                    .query("schedules", json!({"kind": "get", "taskId": task_id}))
                    .await;
                if detail["detail"]["task"]["runs"][0]["outcome"].is_string() {
                    break detail;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("a Room without Chat should settle immediately");
        assert_eq!(
            detail["detail"]["task"]["runs"][0]["outcome"], "blocked",
            "{detail}"
        );
        assert_eq!(
            detail["detail"]["task"]["runs"][0]["message"], "agent_room_chat_not_mounted",
            "{detail}"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn room_schedule_recovery_reconciles_already_posted_message_before_expiry() {
        use maka_agent_facts::durable::UnixMillis;
        use maka_agent_facts::room::RoomAuthor;
        use maka_agent_state::room::Post;
        use maka_host_runtime::storage::Storage;
        use maka_plugin_core::scope::Scope;
        use maka_plugin_core::storage::{Data, Mutation, Namespace, Store as _};
        use sha2::{Digest, Sha256};

        let mock = mock_ai(Arc::default(), |_, _, _| async { reply("unexpected") }).await;
        let mut fx = Boundary::open_with_scheduled_tasks(mock).await;
        let room = create_test_room(&fx, "Recovery Room").await;
        let created = fx
            .mutate(
                "schedule",
                json!({
                    "kind": "create",
                    "input": room_schedule_input(
                        &room,
                        "Already posted before crash",
                        json!({"kind": "once", "runAt": now_ms() + 3_600_000}),
                        Vec::new()
                    )
                }),
            )
            .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let task_id = created["taskId"].as_str().unwrap().to_owned();
        let prefix = fx.owner.prefix.clone();
        let run_owner = fx.owner.run_owner();
        let seed_task_id = task_id.clone();
        let recovered = fx
            .reactivate_scheduled_with_seed(async move |state, root, _, _| {
                let storage = Storage::new(
                    root.clone(),
                    prefix,
                    Namespace::new("maka.agent.scheduler", Scope::Profile).unwrap(),
                );
                let record = storage
                    .read(format!("task:{seed_task_id}"))
                    .await
                    .unwrap()
                    .expect("persisted schedule");
                let mut plan: Plan =
                    serde_json::from_value(record.data.value().cloned().unwrap()).unwrap();
                plan.task.next_fire_at = Some(now_ms() - 1_000);
                let fire_id = plan
                    .claim(now_ms() - 500)
                    .unwrap()
                    .expect("pending fire")
                    .id
                    .clone();
                plan.task.expires_at = Some(now_ms() - 1_000);
                storage
                    .batch(vec![Mutation {
                        key: format!("task:{seed_task_id}"),
                        expected_revision: Some(record.revision),
                        data: Data::Present(serde_json::to_value(&plan).unwrap()),
                    }])
                    .await
                    .unwrap();
                let ready_record = storage.read("ready".into()).await.unwrap();
                let ready_revision = ready_record.as_ref().map(|record| record.revision);
                let mut ready = ready_record
                    .and_then(|record| record.data.value().cloned())
                    .unwrap_or(json!({"pending": [], "due": {}}));
                if let Some(due) = ready.get_mut("due").and_then(Value::as_object_mut) {
                    for ids in due.values_mut() {
                        if let Some(ids) = ids.as_array_mut() {
                            ids.retain(|id| id != &seed_task_id);
                        }
                    }
                    due.retain(|_, ids| ids.as_array().is_some_and(|ids| !ids.is_empty()));
                }
                ready["pending"]
                    .as_array_mut()
                    .expect("ready pending")
                    .push(json!(seed_task_id));
                storage
                    .batch(vec![Mutation {
                        key: "ready".into(),
                        expected_revision: ready_revision,
                        data: Data::Present(ready),
                    }])
                    .await
                    .unwrap();
                let message_id = format!("m_{}", hex::encode(Sha256::digest(fire_id.as_bytes())));
                root.data_writer()
                    .unwrap()
                    .write(state.rooms(run_owner).post_statement(Post {
                        session: room,
                        id: message_id,
                        at: UnixMillis(now_ms()),
                        author: RoomAuthor::Scheduled,
                        content: "Already posted before crash".into(),
                        reply_to: None,
                        mentions: Vec::new(),
                        deliveries: Vec::new(),
                        published_evidence: Vec::new(),
                    }))
                    .await
                    .unwrap();
                fire_id
            })
            .await;
        assert!(!recovered.is_empty());
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let detail = fx
                    .query("schedules", json!({"kind": "get", "taskId": task_id}))
                    .await;
                if detail["detail"]["task"]["runs"][0]["outcome"].is_string() {
                    break detail;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map(|detail| {
            assert_eq!(
                detail["detail"]["task"]["runs"][0]["outcome"], "ok",
                "{detail}"
            );
            assert_eq!(
                detail["detail"]["task"]["runs"][0]["message"], "Message already posted",
                "{detail}"
            );
        })
        .expect("recovery should settle the already posted Room message");
        fx.shutdown().await;
    }
}
