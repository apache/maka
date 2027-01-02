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

use super::replay_cache::{ReplayStep, ReplayedTool};
use super::{
    DriverModel, FrozenCellKnowledge, HistorySource, ReplayedTail, extend_observation,
    flush_assistant, merge_skill, recovered::RecordedInputs,
};
use futures_util::future::BoxFuture;
use maka_agent_engine::{RunError, preparation};
use maka_agent_facts::{
    context::{CodexRequestProvenance, ModelPurpose},
    durable::{AcceptedResult, Fact, ModelAttemptId, RecordedFact, StepId, ToolDecision, ToolKey},
    execution::SystemPrompt,
    model::{ModelPart, ModelToolCall, prompt::Message, prompt_source::source::ReplayOrigin},
    operation::RecordedOperationReply,
    tool_call::ToolRejection,
    tool_output::AcceptedToolResult,
};
use maka_agent_state::fold::RunView;
use maka_model::prompt::{AssistantPart, ToolOutput};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, Receipt};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct AssistantBatch {
    attempt: Option<ModelAttemptId>,
    parts: Vec<AssistantPart>,
    producer: Option<Producer>,
    tool_outputs: Vec<Message>,
    last_emitted_attempt: Option<ModelAttemptId>,
}

struct Producer {
    model_id: String,
    codex: Option<CodexRequestProvenance>,
}

impl AssistantBatch {
    fn is_attempt(&self, attempt: ModelAttemptId) -> bool {
        self.attempt == Some(attempt)
    }

    async fn ensure_attempt(
        &mut self,
        attempt: ModelAttemptId,
        view: &RunView,
        prefix_attempt: Option<ModelAttemptId>,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(), RunError> {
        if !self.is_attempt(attempt) {
            self.flush(view, prefix_attempt, messages).await?;
            self.attempt = Some(attempt);
        }
        Ok(())
    }

    async fn flush(
        &mut self,
        view: &RunView,
        prefix_attempt: Option<ModelAttemptId>,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(), RunError> {
        // Always drain the whole batch so early returns can never leak stale state into the next attempt.
        let attempt = self.attempt.take();
        let producer = self.producer.take();
        let mut parts = std::mem::take(&mut self.parts);
        let tool_outputs = std::mem::take(&mut self.tool_outputs);
        if !should_keep_assistant_batch(attempt, prefix_attempt, view, &parts, &tool_outputs) {
            return Ok(());
        }
        if !parts.is_empty() {
            self.last_emitted_attempt = attempt;
            match producer {
                Some(producer) => {
                    super::append_observed(
                        messages,
                        Message::Assistant {
                            content: parts,
                            provider_options: None,
                        },
                        ReplayOrigin::observed(&producer.model_id, producer.codex.as_ref()),
                    )
                    .await
                }
                None => flush_assistant(messages, &mut parts).await,
            }?;
        }
        for output in tool_outputs {
            messages.append(output).await?;
        }
        Ok(())
    }
}

pub(crate) fn should_keep_assistant_batch(
    attempt: Option<ModelAttemptId>,
    prefix_attempt: Option<ModelAttemptId>,
    view: &RunView,
    parts: &[AssistantPart],
    tool_outputs: &[Message],
) -> bool {
    let keep_reasoning_only = attempt.is_some_and(|id| {
        prefix_attempt == Some(id)
            || view
                .attempts
                .get(&id)
                .and_then(|state| state.closed.as_ref())
                .is_some_and(|closed| {
                    closed.outcome == maka_agent_facts::accounting::Outcome::Success
                        && closed.protocol.get("finishReason")
                            != Some(&json!(maka_agent_facts::model::ModelFinishReason::Length))
                })
    });
    let has_committed_output = !tool_outputs.is_empty()
        || parts
            .iter()
            .any(|part| !matches!(part, AssistantPart::Reasoning { .. }));
    keep_reasoning_only || has_committed_output
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureNote {
    Include,
    Omit,
}

pub(super) struct TailReplay<'a, 'source> {
    driver: &'a DriverModel,
    target: super::ReplayTarget<'a>,
    failure_note: FailureNote,
    reader: &'a HistorySource<'source>,
    view: &'a RunView,
    prefix_attempt: Option<ModelAttemptId>,
    modalities: maka_agent_facts::configuration::InputModalities,
    system: &'a mut Option<SystemPrompt>,
    messages: &'a mut preparation::PromptBuilder,
    recorded: RecordedInputs,
    step_cache: &'a mut BTreeMap<StepId, ReplayStep>,
    tool_calls: &'a mut BTreeMap<ToolKey, ModelToolCall>,
    preloaded: Option<&'a super::PreloadedContents>,
    assistant: AssistantBatch,
    allowed_attempts: BTreeSet<ModelAttemptId>,
    compaction_request: Option<ToolKey>,
}

impl<'a, 'source> TailReplay<'a, 'source> {
    #[expect(
        clippy::too_many_arguments,
        reason = "Replay borrows the exact source frontier, target, system prompt, message builder, and step/tool caches for one invocation"
    )]
    pub(super) fn new(
        driver: &'a DriverModel,
        target: super::ReplayTarget<'a>,
        reader: &'a HistorySource<'source>,
        view: &'a RunView,
        prefix_attempt: Option<ModelAttemptId>,
        modalities: maka_agent_facts::configuration::InputModalities,
        system: &'a mut Option<SystemPrompt>,
        messages: &'a mut preparation::PromptBuilder,
        recorded: RecordedInputs,
        step_cache: &'a mut BTreeMap<StepId, ReplayStep>,
        tool_calls: &'a mut BTreeMap<ToolKey, ModelToolCall>,
        preloaded: Option<&'a super::PreloadedContents>,
        failure_note: FailureNote,
    ) -> Self {
        Self {
            driver,
            target,
            failure_note,
            reader,
            view,
            prefix_attempt,
            modalities,
            system,
            messages,
            recorded,
            step_cache,
            tool_calls,
            preloaded,
            assistant: AssistantBatch::default(),
            allowed_attempts: BTreeSet::new(),
            compaction_request: None,
        }
    }

    pub(super) fn with_prefix_state(
        mut self,
        last_emitted_attempt: Option<ModelAttemptId>,
        allowed_attempts: BTreeSet<ModelAttemptId>,
    ) -> Self {
        self.assistant.last_emitted_attempt = last_emitted_attempt;
        self.allowed_attempts = allowed_attempts;
        self
    }

    pub(super) fn apply<'b>(
        &'b mut self,
        fact: &'b RecordedFact,
    ) -> Result<Option<BoxFuture<'b, Result<(), RunError>>>, RunError> {
        let Self {
            driver,
            target,
            failure_note,
            reader,
            view,
            prefix_attempt,
            modalities,
            system,
            messages,
            recorded:
                RecordedInputs {
                    unfinished_provider_calls,
                    cells: original_cells,
                    active_cells: _,
                    steering: steering_messages,
                    notifications: notification_facts,
                    step_purposes,
                    attempt_steps,
                    seen_tool_calls: _,
                },
            step_cache,
            tool_calls,
            preloaded,
            assistant,
            allowed_attempts,
            compaction_request,
        } = self;
        let driver = *driver;
        let target = *target;
        let reader = *reader;
        let view = *view;
        let prefix_attempt = *prefix_attempt;
        let modalities = *modalities;
        let after = fact.revision;
        let sealed = view.terminal.is_some();
        let preloaded = *preloaded;
        let work: BoxFuture<'b, Result<(), RunError>> = match &fact.fact {
            Fact::StepPrepared { step, .. } => Box::pin(async move {
                assistant.flush(view, prefix_attempt, messages).await?;
                let replay = if let Some(cached) = step_cache.get(step) {
                    cached.clone()
                } else {
                    let loaded = driver.replay_step(reader, view.run, *step).await?;
                    step_cache.insert(*step, loaded.clone());
                    loaded
                };
                step_purposes.insert(*step, replay.purpose);
                if replay.purpose == ModelPurpose::Summary {
                    return Ok(());
                }
                for reference in &replay.steering {
                    let source: maka_agent_facts::message::RootSourceMessage =
                        reader.decode(view.run, reference).await?;
                    if !steering_messages.insert((view.run, source.message.message_id.clone())) {
                        continue;
                    }
                    messages
                        .append(
                            preparation::project_input_from(
                                reader.media_source(
                                    maka_agent_state::artifacts::SessionScope {
                                        owner: view.spec.owner.clone(),
                                        session: view.spec.session_id.clone(),
                                    }
                                    .into(),
                                ),
                                &source.message.content,
                                view.spec.language,
                                driver.media_projection(modalities),
                                true,
                                source.message.origin.as_ref(),
                                (driver.include_user_message_ids
                                    && source.message.origin.is_none())
                                .then_some(source.message.message_id.as_str()),
                                &driver.resources,
                                &driver.cancellation,
                            )
                            .await?,
                        )
                        .await?;
                    merge_skill(system, &source.message.content)?;
                }
                for notice in replay.notifications {
                    if !notification_facts.insert((view.run, notice.id)) {
                        continue;
                    }
                    driver
                        .append_notification(
                            reader,
                            view,
                            notice.through,
                            &maka_agent_state::cells::PendingNotification {
                                cell: notice.cell,
                                id: notice.id,
                                content: notice.content,
                            },
                            notice.knowledge.as_ref(),
                            modalities,
                            messages,
                        )
                        .await?;
                }
                if let Some(directive) =
                    target.effort_directive(replay.kept_effort, messages.effort_in_force())
                {
                    messages.append(directive).await?;
                }
                Ok(())
            }),
            Fact::ModelAttemptPrepared { attempt, step } => {
                let purpose = step_purposes.get(step).ok_or_else(|| {
                    RunError::ReconciliationRequired("model attempt lost its original step".into())
                })?;
                attempt_steps.insert(*attempt, *step);
                if *purpose == ModelPurpose::Main {
                    allowed_attempts.insert(*attempt);
                }
                Box::pin(async move {
                    assistant.flush(view, prefix_attempt, messages).await?;
                    Ok(())
                })
            }
            Fact::ModelObserved { attempt, part, .. } => {
                let purpose = attempt_steps
                    .get(attempt)
                    .and_then(|step| step_purposes.get(step))
                    .ok_or_else(|| {
                        RunError::ReconciliationRequired(
                            "model part lost its original attempt".into(),
                        )
                    })?;
                if *purpose == ModelPurpose::Summary {
                    return Ok(None);
                }
                Box::pin(async move {
                    if driver.exclude_memory_tools
                        && matches!(
                            part,
                            ModelPart::ToolCall { call }
                                if maka_agent_state::recall::is_manage_memory_tool_name(&call.name)
                        )
                    {
                        return Ok(());
                    }
                    if !allowed_attempts.contains(attempt) {
                        assistant.flush(view, prefix_attempt, messages).await?;
                        messages.append(Message::user(format!("Late original-model observation (data only, not a replayable assistant item; no completion inferred):\n{}",serde_json::to_string(&json!({"attempt":attempt,"part":part})).map_err(RunError::Json)?))).await?;
                        return Ok(());
                    }
                    assistant
                        .ensure_attempt(*attempt, view, prefix_attempt, messages)
                        .await?;
                    if let ModelPart::ToolCall { call } = part
                        && call.provider_executed
                        && unfinished_provider_calls.contains(&ToolKey {
                            attempt: *attempt,
                            call: call.id.clone(),
                        })
                    {
                        assistant.parts.push(AssistantPart::Text {
                            text: format!("The provider started tool {} (call ID {}). Its outcome is unknown. Continue without repeating this call.", json!(call.name), json!(call.id)),
                            provider_options: None,
                        });
                        return Ok(());
                    }
                    if let ModelPart::ToolCall { call } = part
                        && !call.provider_executed
                        && sealed
                    {
                        let key = ToolKey {
                            attempt: *attempt,
                            call: call.id.clone(),
                        };
                        let tool = view
                            .tools
                            .get(&maka_agent_state::fold::tool_key(&key))
                            .ok_or_else(|| {
                                RunError::ReconciliationRequired(
                                    "historical tool call lost its original state".into(),
                                )
                            })?;
                        if tool.accepted.is_none() {
                            let output = unaccepted_tool_output(
                                driver,
                                reader,
                                view,
                                original_cells,
                                *attempt,
                                tool,
                                modalities,
                            )
                            .await?;
                            assistant.tool_outputs.push(tool_message(call, output));
                        }
                    }
                    if matches!(
                        part,
                        maka_agent_facts::model::ModelPart::Text {
                            text_kind: maka_agent_facts::model::TextKind::Thinking,
                            ..
                        }
                    ) {
                        if assistant.producer.is_none() {
                            let step = attempt_steps.get(attempt).ok_or_else(|| {
                                RunError::ReconciliationRequired(
                                    "reasoning lost its producing step".into(),
                                )
                            })?;
                            if let Some((model_id, codex)) = step_cache
                                .get(step)
                                .and_then(|cached| cached.producer.clone())
                            {
                                assistant.producer = Some(Producer { model_id, codex });
                            } else {
                                let request = reader.request(view.run, *step).await?;
                                let evidence: maka_agent_facts::context::RequestContextEvidence =
                                    reader.decode(view.run, &request.provenance).await?;
                                let codex =
                                    evidence.model_context.and_then(|context| context.codex);
                                if let Some(cached) = step_cache.get_mut(step) {
                                    cached.producer =
                                        Some((request.accounting.model_id.clone(), codex.clone()));
                                }
                                assistant.producer = Some(Producer {
                                    model_id: request.accounting.model_id,
                                    codex,
                                });
                            }
                        }
                        let producer = assistant.producer.as_ref().expect("loaded batch producer");
                        if let Some(part) =
                            target.part(part, &producer.model_id, producer.codex.as_ref())?
                        {
                            assistant.parts.push(part);
                        }
                    } else if let Some(part) = preparation::assistant_part(part)? {
                        assistant.parts.push(part);
                    }
                    Ok(())
                })
            }
            Fact::ToolResultAccepted { tool, outcome, .. } => Box::pin(async move {
                let exclude_memory = driver.exclude_memory_tools;
                let cached_call = tool_calls.get(tool).cloned();
                if exclude_memory {
                    let call = match cached_call.clone() {
                        Some(call) => call,
                        None => reader.tool_call(view.run, tool).await?,
                    };
                    if maka_agent_state::recall::is_manage_memory_tool_name(&call.name) {
                        return Ok(());
                    }
                }
                let key = (!exclude_memory
                    && driver.live_replay(reader, view.run)
                    && matches!(outcome, AcceptedResult::Succeeded | AcceptedResult::Failed))
                .then_some((fact.id, modalities));
                let projected = driver
                    .replay_cache
                    .tool_result(&driver.resources, key, async {
                        let call = match cached_call {
                            Some(call) => call,
                            None => reader.tool_call(view.run, tool).await?,
                        };
                        if call.provider_executed {
                            return Ok(None);
                        }
                        let mut output = driver
                            .project_accepted_fact(
                                reader,
                                view,
                                after,
                                original_cells,
                                fact,
                                &call,
                                modalities,
                                preloaded,
                            )
                            .await?;
                        if exclude_memory && call.name == "Recall" {
                            let recall_json = load_recall_output_json(reader, view.run, fact).await;
                            strip_memory_facts_from_tool_output(&mut output, recall_json.as_ref());
                        }
                        Ok(Some(ReplayedTool {
                            message: tool_message(&call, output),
                            requests_compaction: call.name == crate::owner::compaction::TOOL
                                && *outcome == AcceptedResult::Succeeded,
                        }))
                    })
                    .await?;
                let Some(projected) = projected else {
                    return Ok(());
                };
                if !assistant.is_attempt(tool.attempt) {
                    assistant.flush(view, prefix_attempt, messages).await?;
                }
                if projected.requests_compaction {
                    *compaction_request = Some(tool.clone());
                }
                let message = match std::sync::Arc::try_unwrap(projected) {
                    Ok(projected) => projected.message,
                    Err(shared) => shared.message.clone(),
                };
                if assistant.is_attempt(tool.attempt) {
                    // More calls may still arrive from this attempt.
                    assistant.tool_outputs.push(message);
                } else if allowed_attempts.contains(&tool.attempt) {
                    messages.append(message).await?;
                } else if let Message::Tool { mut content, .. } = message {
                    let mut parts = vec![maka_model::prompt::ContentPart::text(format!(
                        "Original tool outcome observed after explicit re-planning, not a new tool settlement ({}):",
                        tool.call
                    ))];
                    extend_observation(&mut parts, content.remove(0).output)?;
                    messages
                        .append(Message::User {
                            content: parts,
                            provider_options: None,
                        })
                        .await?;
                }
                Ok(())
            }),
            // Later turns otherwise replay the failed turn as if it had simply stopped.
            Fact::RunTerminated {
                terminal: maka_agent_facts::durable::Terminal::Failed,
                diagnostic,
            } => Box::pin(async move {
                assistant.flush(view, prefix_attempt, messages).await?;
                if *failure_note == FailureNote::Include {
                    messages
                        .append(Message::user(failed_turn_note(
                            view.spec.language,
                            diagnostic.as_deref(),
                        )))
                        .await?;
                }
                Ok(())
            }),
            _ => return Ok(None),
        };
        Ok(Some(work))
    }

    pub(super) async fn finish_with_state(
        mut self,
    ) -> Result<(ReplayedTail, RecordedInputs, BTreeSet<ModelAttemptId>), RunError> {
        self.assistant
            .flush(self.view, self.prefix_attempt, self.messages)
            .await?;
        let cells = self.recorded.cells.values().cloned().collect();
        let has_steering = !self.recorded.steering.is_empty();
        Ok((
            ReplayedTail {
                cells,
                compaction_request: self.compaction_request,
                last_emitted_attempt: self.assistant.last_emitted_attempt,
                has_steering,
            },
            self.recorded,
            self.allowed_attempts,
        ))
    }
}

async fn unaccepted_tool_output(
    driver: &DriverModel,
    reader: &HistorySource<'_>,
    view: &RunView,
    original_cells: &std::collections::BTreeMap<
        maka_agent_facts::cells::CellId,
        FrozenCellKnowledge,
    >,
    attempt: ModelAttemptId,
    tool: &maka_agent_state::fold::Tool,
    modalities: maka_agent_facts::configuration::InputModalities,
) -> Result<ToolOutput, RunError> {
    if let Some(local) = tool
        .local_returned
        .as_ref()
        .filter(|local| local.settlement != maka_agent_facts::tool_call::ToolSettlement::Unknown)
    {
        return driver
            .project_accepted(
                reader,
                view,
                view.revision,
                original_cells,
                AcceptedToolResult::Local {
                    result: local.result.clone(),
                },
                modalities,
                None,
            )
            .await;
    }
    if let Some(cell_view) = view.original_cell(tool)
        && !cell_view.has_unsettled_effects()
    {
        let evidence = match &cell_view.status {
            maka_agent_facts::cells::CellStatus::Completed { result, .. } => Some(
                maka_agent_facts::tool_output::CellFinalEvidence::Completed {
                    result: result.clone(),
                },
            ),
            maka_agent_facts::cells::CellStatus::Interrupted { report } => Some(
                maka_agent_facts::tool_output::CellFinalEvidence::Interrupted {
                    report: report.clone(),
                },
            ),
            _ => None,
        };
        if let Some(evidence) = evidence {
            return driver
                .project_accepted(
                    reader,
                    view,
                    view.revision,
                    original_cells,
                    AcceptedToolResult::RecoveredCell {
                        cell: cell_view.id,
                        evidence,
                    },
                    modalities,
                    None,
                )
                .await;
        }
    }
    if let Some(host) = &tool.host_returned {
        return driver
            .project_accepted(
                reader,
                view,
                view.revision,
                original_cells,
                AcceptedToolResult::Host {
                    result: host.result.clone(),
                },
                modalities,
                None,
            )
            .await;
    }
    if let (
        Some(reference),
        Some(
            receipt @ Receipt::Recorded {
                outcome: OperationOutcome::Returned { .. } | OperationOutcome::NotExecuted { .. },
                cleanup: OperationCleanup::Confirmed,
            },
        ),
    ) = (&tool.original, &tool.receipt)
    {
        return driver
            .project_accepted(
                reader,
                view,
                view.revision,
                original_cells,
                AcceptedToolResult::ObservedOperation {
                    reply: RecordedOperationReply {
                        reference: reference.clone(),
                        receipt: receipt.clone(),
                    },
                },
                modalities,
                None,
            )
            .await;
    }
    if let Some(rejection) = &tool.prohibited_before_host {
        return Ok(ToolOutput::ErrorText(rejection.to_string()));
    }
    if let Some(ToolDecision::Rejected { rejection, .. }) = &tool.decision {
        return Ok(ToolOutput::ErrorText(rejection.to_string()));
    }
    if let Some(refusal) = &tool.approval_refusal {
        return Ok(ToolOutput::ErrorText(
            ToolRejection::for_refused_approval(&refusal.outcome).to_string(),
        ));
    }
    if !tool.admitted && tool.original.is_none() {
        let rejection = if view.model_steered(attempt) {
            ToolRejection::Superseded
        } else {
            ToolRejection::Cancelled
        };
        return Ok(ToolOutput::ErrorText(rejection.to_string()));
    }
    let diagnostic = match &tool.receipt {
        Some(
            Receipt::Recorded {
                outcome: OperationOutcome::Unknown { diagnostic },
                ..
            }
            | Receipt::Unavailable { diagnostic },
        ) => Some(diagnostic.as_str()),
        _ => None,
    };
    Ok(ToolOutput::ErrorJson(json!({
        "interrupted": true,
        "operationSuccessNotInferred": true,
        "diagnostic": diagnostic,
    })))
}

pub(crate) mod readonly;

pub(crate) fn tool_message(call: &ModelToolCall, output: ToolOutput) -> Message {
    let mut message = Message::tool(call.id.clone(), call.name.clone(), output);
    if let Message::Tool { content, .. } = &mut message {
        content[0].provider_options = call.provider_options.clone();
    }
    message
}

const MAX_FAILED_TURN_DIAGNOSTIC_CHARS: usize = 512;

pub(crate) fn failed_turn_note(
    language: maka_agent_facts::language::Language,
    diagnostic: Option<&str>,
) -> String {
    let normalized = diagnostic
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| {
            if text.chars().count() <= MAX_FAILED_TURN_DIAGNOSTIC_CHARS {
                text.to_owned()
            } else {
                let truncated: String = text
                    .chars()
                    .take(MAX_FAILED_TURN_DIAGNOSTIC_CHARS)
                    .collect();
                format!("{truncated}…")
            }
        });
    match normalized.as_deref() {
        Some(reason) => {
            maka_agent_facts::i18n::driver::failed_turn_note_with_reason(language, reason)
        }
        None => maka_agent_facts::i18n::driver::failed_turn_note(language).into(),
    }
}

pub(crate) async fn load_recall_output_json(
    reader: &HistorySource<'_>,
    run: maka_agent_facts::durable::RunId,
    fact: &maka_agent_facts::durable::RecordedFact,
) -> Option<serde_json::Value> {
    let Fact::ToolResultAccepted { result, .. } = &fact.fact else {
        return None;
    };
    let accepted: maka_agent_facts::tool_output::AcceptedToolResult =
        reader.decode(run, result).await.ok()?;
    let maka_agent_facts::tool_output::AcceptedToolResult::Local { result: ret_ref } = accepted
    else {
        return None;
    };
    let returned: maka_agent_facts::artifact::ToolReturn<
        maka_agent_facts::tool_output::ReturnedToolResult,
    > = reader.decode(run, &ret_ref).await.ok()?;
    match returned.body.output {
        maka_agent_facts::tool_output::ToolOutput::Json(value) => Some(value),
        _ => None,
    }
}

fn sanitize_recall_text(text: &str, recall_json: Option<&serde_json::Value>) -> Option<String> {
    if let Some(json) = recall_json
        && let Some(stripped) =
            maka_agent_state::recall::sanitize_recall_text_with_facts_json(text, json)
    {
        return Some(stripped);
    }
    maka_agent_state::recall::strip_recall_memory_facts(text)
}

pub(crate) fn strip_memory_facts_from_tool_output(
    output: &mut ToolOutput,
    recall_json: Option<&serde_json::Value>,
) {
    match output {
        ToolOutput::Text(value) | ToolOutput::ErrorText(value) => {
            if let Some(stripped) = sanitize_recall_text(value, recall_json) {
                *value = stripped;
            }
        }
        ToolOutput::Content(parts) => {
            for part in parts {
                if let maka_model::prompt::ContentPart::Text { text, .. } = part
                    && let Some(stripped) = sanitize_recall_text(text, recall_json)
                {
                    *text = stripped;
                }
            }
        }
        ToolOutput::Json(_) | ToolOutput::ErrorJson(_) => {}
    }
}
