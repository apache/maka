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

//! Pure read-only historical fact merging for offline context reconstruction
//! when ephemeral frozen prompt chunks have been reclaimed. Never calls
//! `materialize.rs`, touches provider credentials, executes tools, or writes DB.

use super::super::{
    FrozenCellKnowledge, FrozenInput, FrozenNotification, HistorySource, extend_observation,
    recovered::{self, RecordedInputs},
};
use super::{
    FailureNote, failed_turn_note, load_recall_output_json, should_keep_assistant_batch,
    strip_memory_facts_from_tool_output, tool_message,
};
use maka_agent_engine::{
    RunError,
    preparation::{self, MediaProjection},
};
use maka_agent_facts::{
    artifact::ToolReturn,
    context::{CodexRequestProvenance, ModelPurpose, RequestContextEvidence},
    durable::{
        ContentRef, Fact, FactId, ModelAttemptId, RequestSpec, RiskDecision, RunId, StepId,
        Terminal, ToolDecision, ToolKey,
    },
    model::{
        ModelPart, TextKind,
        prompt::{AssistantPart, Message, ToolOutput},
        prompt_source::source::ReplayOrigin,
    },
    operation::RecordedOperationReply,
    tool_call::ToolRejection,
    tool_output::{AcceptedToolResult, StoredToolResult},
};
use maka_agent_state::{
    artifacts::{ArtifactScope, SessionScope},
    fold::RunView,
};
use maka_model::ModelPreparationResources;
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

pub(crate) struct ReconstructedMessage {
    pub message: Message,
    pub replay_origin: Option<ReplayOrigin>,
    pub is_native_checkpoint: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadOnlyReplayOptions {
    pub start_after_revision: u64,
    pub up_to_revision: u64,
    pub exclude_memory_tools: bool,
    pub include_user_message_ids: bool,
    pub media_projection: MediaProjection,
    pub failure_note: FailureNote,
}

#[derive(Default)]
pub(crate) struct ReadOnlyReplayState {
    pub steering: BTreeSet<(RunId, String)>,
    pub notifications: BTreeSet<(RunId, FactId)>,
}

#[derive(Default)]
struct ReadOnlyAssistantBatch {
    attempt: Option<ModelAttemptId>,
    parts: Vec<AssistantPart>,
    producer: Option<(String, Option<CodexRequestProvenance>)>,
    tool_outputs: Vec<Message>,
}

impl ReadOnlyAssistantBatch {
    fn is_attempt(&self, attempt: ModelAttemptId) -> bool {
        self.attempt == Some(attempt)
    }

    fn ensure_attempt(
        &mut self,
        attempt: ModelAttemptId,
        view: &RunView,
        out: &mut Vec<ReconstructedMessage>,
    ) {
        if !self.is_attempt(attempt) {
            self.flush(view, out);
            self.attempt = Some(attempt);
        }
    }

    fn flush(&mut self, view: &RunView, out: &mut Vec<ReconstructedMessage>) {
        let attempt = self.attempt.take();
        let producer = self.producer.take();
        let parts = std::mem::take(&mut self.parts);
        let tool_outputs = std::mem::take(&mut self.tool_outputs);
        if !should_keep_assistant_batch(attempt, None, view, &parts, &tool_outputs) {
            return;
        }
        if !parts.is_empty() {
            let replay_origin = producer
                .as_ref()
                .map(|(model_id, codex)| ReplayOrigin::observed(model_id, codex.as_ref()));
            out.push(ReconstructedMessage {
                message: Message::Assistant {
                    content: parts,
                    provider_options: None,
                },
                replay_origin,
                is_native_checkpoint: false,
            });
        }
        for output in tool_outputs {
            out.push(ReconstructedMessage {
                message: output,
                replay_origin: None,
                is_native_checkpoint: false,
            });
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Step steering/notification projection shares exact production order between prior steps and the target step"
)]
pub(crate) async fn append_step_steering_and_notifications_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    spec: &RequestSpec,
    frozen: Option<&FrozenInput>,
    seen_steering: &mut BTreeSet<(RunId, String)>,
    seen_notifications: &mut BTreeSet<(RunId, FactId)>,
    include_user_message_ids: bool,
    media_projection: MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
    out: &mut Vec<ReconstructedMessage>,
) -> Result<(), RunError> {
    for reference in &spec.steering {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let source: maka_agent_facts::message::RootSourceMessage =
            reader.decode(view.run, reference).await?;
        if !seen_steering.insert((view.run, source.message.message_id.clone())) {
            continue;
        }
        let msg = preparation::project_input_from(
            reader.media_source(
                SessionScope {
                    owner: view.spec.owner.clone(),
                    session: view.spec.session_id.clone(),
                }
                .into(),
            ),
            &source.message.content,
            view.spec.language,
            media_projection,
            true,
            source.message.origin.as_ref(),
            (include_user_message_ids && source.message.origin.is_none())
                .then_some(source.message.message_id.as_str()),
            resources,
            cancellation,
        )
        .await?;
        out.push(ReconstructedMessage {
            message: msg,
            replay_origin: None,
            is_native_checkpoint: false,
        });
    }
    if let Some(frozen) = frozen {
        for notice in &frozen.notifications {
            if cancellation.is_cancelled() {
                return Err(RunError::Cancelled);
            }
            if !seen_notifications.insert((view.run, notice.id)) {
                continue;
            }
            append_notification_readonly(
                reader,
                view,
                notice,
                media_projection,
                resources,
                cancellation,
                out,
            )
            .await?;
        }
    }
    Ok(())
}

async fn append_notification_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    notice: &FrozenNotification,
    media_projection: MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
    out: &mut Vec<ReconstructedMessage>,
) -> Result<(), RunError> {
    if let Ok((msg, _)) = preparation::project_cell_notification_from(
        reader.notification_source(),
        &ArtifactScope {
            owner: view.spec.owner.clone(),
            session: view.spec.session_id.clone(),
            run: view.run,
            through: notice.through,
        },
        &maka_agent_state::cells::PendingNotification {
            cell: notice.cell,
            id: notice.id,
            content: notice.content.clone(),
        },
        view.spec.language,
        media_projection,
        resources,
        cancellation,
    )
    .await
    {
        out.push(ReconstructedMessage {
            message: msg,
            replay_origin: None,
            is_native_checkpoint: false,
        });
    }
    if let Some(knowledge) = &notice.knowledge
        && let Some((history, _)) = reader.as_live()
        && let Ok((msg, _)) = preparation::project_cell_knowledge(
            reader.notification_source(),
            history,
            &ArtifactScope {
                owner: view.spec.owner.clone(),
                session: view.spec.session_id.clone(),
                run: view.run,
                through: knowledge.through,
            },
            knowledge.cell,
            &knowledge.children,
            view.spec.language,
            media_projection,
            resources,
            cancellation,
        )
        .await
    {
        out.push(ReconstructedMessage {
            message: msg,
            replay_origin: None,
            is_native_checkpoint: false,
        });
    }
    Ok(())
}

pub(crate) async fn replay_run_facts_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    options: ReadOnlyReplayOptions,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
    out: &mut Vec<ReconstructedMessage>,
) -> Result<ReadOnlyReplayState, RunError> {
    let mut facts = Vec::new();
    let mut after = 0u64;
    loop {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let page = reader.history(view.run, after, 256).await?;
        if page.is_empty() {
            break;
        }
        let mut reached_limit = false;
        for fact in page {
            if fact.revision > options.up_to_revision {
                reached_limit = true;
                break;
            }
            after = fact.revision;
            facts.push(fact);
        }
        if reached_limit {
            break;
        }
    }

    let mut recorded = RecordedInputs::default();
    let mut recovered_cells = BTreeMap::new();
    let mut tool_calls = BTreeMap::new();
    let mut step_producers: BTreeMap<StepId, (String, Option<CodexRequestProvenance>)> =
        BTreeMap::new();
    let mut allowed_attempts = BTreeSet::new();

    for fact in &facts {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let _ = recovered::fold_recorded_fact(
            fact,
            &mut recorded,
            &mut recovered_cells,
            &mut tool_calls,
        )?;
        match &fact.fact {
            Fact::StepPrepared { step, .. } | Fact::ProactiveSummaryPrepared { step, .. } => {
                if let Ok(spec) = reader.request(view.run, *step).await {
                    recorded
                        .step_purposes
                        .entry(*step)
                        .or_insert(spec.accounting.purpose);
                    // Record steering/notifications already covered before start_after_revision
                    // so post-compaction tail replay does not duplicate them.
                    if fact.revision <= options.start_after_revision
                        && spec.accounting.purpose == ModelPurpose::Main
                    {
                        for reference in &spec.steering {
                            if let Ok(source) = reader
                                .decode::<maka_agent_facts::message::RootSourceMessage>(
                                    view.run, reference,
                                )
                                .await
                            {
                                recorded
                                    .steering
                                    .insert((view.run, source.message.message_id));
                            }
                        }
                        if let Ok(frozen) =
                            reader.decode::<FrozenInput>(view.run, &spec.request).await
                        {
                            for notice in frozen.notifications {
                                recorded.notifications.insert((view.run, notice.id));
                            }
                        }
                    }
                }
            }
            Fact::ModelAttemptPrepared { attempt, step } => {
                recorded.attempt_steps.insert(*attempt, *step);
                if fact.revision <= options.start_after_revision
                    && recorded.step_purposes.get(step) == Some(&ModelPurpose::Main)
                {
                    allowed_attempts.insert(*attempt);
                }
            }
            _ => {}
        }
    }
    for (cell, knowledge) in recovered_cells {
        recorded.cells.entry(cell).or_insert(knowledge);
    }

    let sealed = view.terminal.is_some();
    let mut assistant = ReadOnlyAssistantBatch::default();

    for fact in &facts {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        if fact.revision <= options.start_after_revision {
            continue;
        }
        match &fact.fact {
            Fact::StepPrepared { step, .. } => {
                assistant.flush(view, out);
                let Ok(spec) = reader.request(view.run, *step).await else {
                    continue;
                };
                recorded
                    .step_purposes
                    .insert(*step, spec.accounting.purpose);
                if spec.accounting.purpose == ModelPurpose::Summary {
                    continue;
                }
                let frozen = reader
                    .decode::<FrozenInput>(view.run, &spec.request)
                    .await
                    .ok();
                append_step_steering_and_notifications_readonly(
                    reader,
                    view,
                    &spec,
                    frozen.as_ref(),
                    &mut recorded.steering,
                    &mut recorded.notifications,
                    options.include_user_message_ids,
                    options.media_projection,
                    resources,
                    cancellation,
                    out,
                )
                .await?;
            }
            Fact::ModelAttemptPrepared { attempt, step } => {
                recorded.attempt_steps.insert(*attempt, *step);
                if recorded.step_purposes.get(step) == Some(&ModelPurpose::Main) {
                    allowed_attempts.insert(*attempt);
                }
                assistant.flush(view, out);
            }
            Fact::ModelObserved { attempt, part, .. } => {
                let purpose = recorded
                    .attempt_steps
                    .get(attempt)
                    .and_then(|step| recorded.step_purposes.get(step))
                    .copied()
                    .unwrap_or(ModelPurpose::Main);
                if purpose == ModelPurpose::Summary {
                    continue;
                }
                if options.exclude_memory_tools
                    && matches!(
                        part,
                        ModelPart::ToolCall { call }
                            if maka_agent_state::recall::is_manage_memory_tool_name(&call.name)
                    )
                {
                    continue;
                }
                if !allowed_attempts.contains(attempt) {
                    assistant.flush(view, out);
                    out.push(ReconstructedMessage {
                        message: Message::user(format!(
                            "Late original-model observation (data only, not a replayable assistant item; no completion inferred):\n{}",
                            serde_json::to_string(&json!({"attempt": attempt, "part": part}))
                                .map_err(RunError::Json)?
                        )),
                        replay_origin: None,
                        is_native_checkpoint: false,
                    });
                    continue;
                }
                assistant.ensure_attempt(*attempt, view, out);
                if let ModelPart::ToolCall { call } = part
                    && call.provider_executed
                    && recorded.unfinished_provider_calls.contains(&ToolKey {
                        attempt: *attempt,
                        call: call.id.clone(),
                    })
                {
                    assistant.parts.push(AssistantPart::Text {
                        text: format!(
                            "The provider started tool {} (call ID {}). Its outcome is unknown. Continue without repeating this call.",
                            json!(call.name),
                            json!(call.id)
                        ),
                        provider_options: None,
                    });
                    continue;
                }
                if let ModelPart::ToolCall { call } = part
                    && !call.provider_executed
                    && sealed
                {
                    let key = ToolKey {
                        attempt: *attempt,
                        call: call.id.clone(),
                    };
                    if let Some(tool) = view.tools.get(&maka_agent_state::fold::tool_key(&key))
                        && tool.accepted.is_none()
                    {
                        let mut output = unaccepted_tool_output_readonly(
                            reader,
                            view,
                            &recorded.cells,
                            *attempt,
                            tool,
                            options.media_projection,
                            resources,
                            cancellation,
                        )
                        .await?;
                        if options.exclude_memory_tools && call.name == "Recall" {
                            strip_memory_facts_from_tool_output(&mut output, None);
                        }
                        assistant.tool_outputs.push(tool_message(call, output));
                    }
                }
                if matches!(
                    part,
                    ModelPart::Text {
                        text_kind: TextKind::Thinking,
                        ..
                    }
                ) && assistant.producer.is_none()
                    && let Some(step) = recorded.attempt_steps.get(attempt)
                {
                    if let Some(cached) = step_producers.get(step) {
                        assistant.producer = Some(cached.clone());
                    } else if let Ok(req) = reader.request(view.run, *step).await {
                        let codex = reader
                            .decode::<RequestContextEvidence>(view.run, &req.provenance)
                            .await
                            .ok()
                            .and_then(|evidence| evidence.model_context)
                            .and_then(|context| context.codex);
                        let producer = (req.accounting.model_id, codex);
                        step_producers.insert(*step, producer.clone());
                        assistant.producer = Some(producer);
                    }
                }
                if let Some(projected) = preparation::assistant_part(part)? {
                    assistant.parts.push(projected);
                }
            }
            Fact::ToolResultAccepted { tool, result, .. } => {
                let call = match tool_calls.get(tool).cloned() {
                    Some(call) => call,
                    None => match reader.tool_call(view.run, tool).await {
                        Ok(call) => call,
                        Err(_) => continue,
                    },
                };
                if options.exclude_memory_tools
                    && maka_agent_state::recall::is_manage_memory_tool_name(&call.name)
                {
                    continue;
                }
                if call.provider_executed {
                    continue;
                }
                let mut output = project_accepted_ref_readonly(
                    reader,
                    view,
                    fact.revision,
                    &recorded.cells,
                    result,
                    options.media_projection,
                    resources,
                    cancellation,
                )
                .await?;
                if options.exclude_memory_tools && call.name == "Recall" {
                    let recall_json = load_recall_output_json(reader, view.run, fact).await;
                    strip_memory_facts_from_tool_output(&mut output, recall_json.as_ref());
                }
                if !assistant.is_attempt(tool.attempt) {
                    assistant.flush(view, out);
                }
                let message = tool_message(&call, output);
                if assistant.is_attempt(tool.attempt) {
                    assistant.tool_outputs.push(message);
                } else if allowed_attempts.contains(&tool.attempt) {
                    out.push(ReconstructedMessage {
                        message,
                        replay_origin: None,
                        is_native_checkpoint: false,
                    });
                } else if let Message::Tool { mut content, .. } = message {
                    let mut parts = vec![maka_model::prompt::ContentPart::text(format!(
                        "Original tool outcome observed after explicit re-planning, not a new tool settlement ({}):",
                        tool.call
                    ))];
                    extend_observation(&mut parts, content.remove(0).output)?;
                    out.push(ReconstructedMessage {
                        message: Message::User {
                            content: parts,
                            provider_options: None,
                        },
                        replay_origin: None,
                        is_native_checkpoint: false,
                    });
                }
            }
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic,
            } => {
                assistant.flush(view, out);
                if options.failure_note == FailureNote::Include {
                    out.push(ReconstructedMessage {
                        message: Message::user(failed_turn_note(
                            view.spec.language,
                            diagnostic.as_deref(),
                        )),
                        replay_origin: None,
                        is_native_checkpoint: false,
                    });
                }
            }
            _ => {}
        }
    }

    assistant.flush(view, out);
    Ok(ReadOnlyReplayState {
        steering: recorded.steering,
        notifications: recorded.notifications,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Read-only tool result projection carries source, view, revision, cell knowledge, media policy, resources and cancellation"
)]
async fn project_accepted_ref_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    through: u64,
    original_cells: &BTreeMap<maka_agent_facts::cells::CellId, FrozenCellKnowledge>,
    result: &ContentRef,
    media_projection: MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<ToolOutput, RunError> {
    let evidence: AcceptedToolResult = reader.decode(view.run, result).await?;
    project_accepted_readonly(
        reader,
        view,
        through,
        original_cells,
        evidence,
        media_projection,
        resources,
        cancellation,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Read-only accepted evidence projection mirrors replay.rs without touching DriverModel or materialize.rs"
)]
async fn project_accepted_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    through: u64,
    original_cells: &BTreeMap<maka_agent_facts::cells::CellId, FrozenCellKnowledge>,
    evidence: AcceptedToolResult,
    media_projection: MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<ToolOutput, RunError> {
    let language = view.spec.language;
    let evidence = match evidence {
        AcceptedToolResult::ObservedOperation { reply } => AcceptedToolResult::Operation {
            reply: reader.operation_reply(view.run, &reply).await?,
            result: None,
        },
        evidence => evidence,
    };
    Ok(match evidence {
        AcceptedToolResult::Local { result }
        | AcceptedToolResult::Host { result }
        | AcceptedToolResult::Operation {
            result: Some(result),
            ..
        } => {
            project_returned_ref_readonly(
                reader,
                view,
                through,
                &result,
                media_projection,
                resources,
                cancellation,
            )
            .await?
        }
        AcceptedToolResult::Operation {
            reply,
            result: None,
        } => match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => ToolOutput::Json(value),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => ToolOutput::ErrorText(diagnostic),
            Receipt::Recorded {
                outcome: OperationOutcome::NotExecuted { proof },
                ..
            } => ToolOutput::ErrorJson(json!({"notExecuted": proof})),
            _ => ToolOutput::ErrorText("unresolved original operation".into()),
        },
        AcceptedToolResult::ObservedOperation { .. } => {
            unreachable!("resolved operation evidence")
        }
        AcceptedToolResult::RecoveredCell { cell, evidence } => {
            let (message, _) = preparation::project_cell_final(
                reader.notification_source(),
                &ArtifactScope {
                    owner: view.spec.owner.clone(),
                    session: view.spec.session_id.clone(),
                    run: view.run,
                    through,
                },
                cell,
                &evidence,
                language,
                media_projection,
                resources,
                cancellation,
            )
            .await?;
            let Message::User { mut content, .. } = message else {
                return Err(RunError::Internal(
                    "Cell final projection lost its data role".into(),
                ));
            };
            if let Some(knowledge) = original_cells.get(&cell)
                && let Some((history, _)) = reader.as_live()
                && let Ok((
                    Message::User {
                        content: additional,
                        ..
                    },
                    _,
                )) = preparation::project_cell_knowledge(
                    reader.notification_source(),
                    history,
                    &ArtifactScope {
                        owner: view.spec.owner.clone(),
                        session: view.spec.session_id.clone(),
                        run: view.run,
                        through: knowledge.through,
                    },
                    cell,
                    &knowledge.children,
                    language,
                    media_projection,
                    resources,
                    cancellation,
                )
                .await
            {
                content.extend(additional);
            }
            ToolOutput::Content(content)
        }
        AcceptedToolResult::Provider {
            output, is_error, ..
        } => {
            if is_error {
                ToolOutput::ErrorJson(output)
            } else {
                ToolOutput::Json(output)
            }
        }
        AcceptedToolResult::ProviderOutcomeUnknown => {
            ToolOutput::ErrorText("Provider tool outcome unknown".into())
        }
        AcceptedToolResult::Rejected { diagnostic }
        | AcceptedToolResult::OutcomeUnknown { diagnostic } => ToolOutput::ErrorText(diagnostic),
        AcceptedToolResult::RiskAdjudicated { blocker, decision } => match decision {
            RiskDecision::RecordExternalObservation { evidence } => {
                let evidence: Value = reader.decode(view.run, &evidence).await?;
                ToolOutput::Json(json!({
                    "humanRiskAdjudication": blocker,
                    "decision": "record_external_observation",
                    "evidence": evidence,
                    "operationSuccessNotInferred": true,
                }))
            }
            RiskDecision::AuthorizeReplan { evidence } => {
                let evidence: Value = reader.decode(view.run, &evidence).await?;
                ToolOutput::Json(json!({
                    "humanRiskAdjudication": blocker,
                    "decision": "authorize_replan",
                    "evidence": evidence,
                    "operationSuccessNotInferred": true,
                }))
            }
            RiskDecision::CancelBlockedRun { diagnostic } => ToolOutput::ErrorText(diagnostic),
        },
    })
}

async fn project_returned_ref_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    through: u64,
    result: &ContentRef,
    media_projection: MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<ToolOutput, RunError> {
    let returned: ToolReturn<StoredToolResult> = reader.decode(view.run, result).await?;
    let body = match returned.body {
        StoredToolResult::Inline(body) => *body,
        StoredToolResult::Operation(body) => {
            let reply = reader.operation_reply(view.run, &body.operation).await?;
            body.resolve(reply)
                .map_err(|reason| RunError::InvalidInput(reason.into()))?
        }
        StoredToolResult::CellCompleted(body) => {
            let result_ref = body.result_ref().ok_or_else(|| {
                RunError::InvalidInput("shared cell projection missing completed result ref".into())
            })?;
            let obs: maka_agent_facts::cells::CellObservation =
                reader.decode(view.run, result_ref).await?;
            body.resolve(&obs)
                .map_err(|reason| RunError::InvalidInput(reason.into()))?
        }
    };
    preparation::project_durable_projection(
        reader.media_source(
            ArtifactScope {
                owner: view.spec.owner.clone(),
                session: view.spec.session_id.clone(),
                run: view.run,
                through,
            }
            .into(),
        ),
        &body.projection,
        body.is_error,
        view.spec.language,
        media_projection,
        resources,
        cancellation,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Read-only unaccepted tool projection mirrors replay.rs without touching DriverModel"
)]
async fn unaccepted_tool_output_readonly(
    reader: &HistorySource<'_>,
    view: &RunView,
    original_cells: &BTreeMap<maka_agent_facts::cells::CellId, FrozenCellKnowledge>,
    attempt: ModelAttemptId,
    tool: &maka_agent_state::fold::Tool,
    media_projection: MediaProjection,
    resources: &ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<ToolOutput, RunError> {
    if let Some(local) = tool
        .local_returned
        .as_ref()
        .filter(|local| local.settlement != maka_agent_facts::tool_call::ToolSettlement::Unknown)
    {
        return project_accepted_readonly(
            reader,
            view,
            view.revision,
            original_cells,
            AcceptedToolResult::Local {
                result: local.result.clone(),
            },
            media_projection,
            resources,
            cancellation,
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
            return project_accepted_readonly(
                reader,
                view,
                view.revision,
                original_cells,
                AcceptedToolResult::RecoveredCell {
                    cell: cell_view.id,
                    evidence,
                },
                media_projection,
                resources,
                cancellation,
            )
            .await;
        }
    }
    if let Some(host) = &tool.host_returned {
        return project_accepted_readonly(
            reader,
            view,
            view.revision,
            original_cells,
            AcceptedToolResult::Host {
                result: host.result.clone(),
            },
            media_projection,
            resources,
            cancellation,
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
        return project_accepted_readonly(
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
            media_projection,
            resources,
            cancellation,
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
