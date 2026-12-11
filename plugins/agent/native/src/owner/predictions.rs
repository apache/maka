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

//! Optional next-message generation never becomes a conversation turn.
use super::*;
use maka_agent_engine::{ModelSource, RunError, preparation::PreparationIo};
use maka_agent_facts::{
    accounting::Outcome,
    configuration::policy::{MessagePredictionSettings, default_prediction_prompt},
    context::ModelPurpose,
    durable::{
        BackendSpec, ExternalTaskId, Fact, ModelAttemptId, RunId, StepId, Terminal, Trigger,
    },
    executor,
    input::{MessageInput, RunInput},
    language::Language,
    message::RootSourceMessage,
    model::{ModelPart, TextKind},
    tools::ToolError,
};
use maka_agent_state::session_history::{HistoryCut, HistoryItem, RunSource, SessionHistory};
use maka_capabilities::call::Scope;
use maka_event_log::applications::operations::OperationDispatchScope;
use maka_model::{ModelRequest, prompt::Message};
use maka_plugin_core::operation::RecoveryRef;
use std::collections::{HashMap, HashSet};

const MAX_FALLBACK_TURNS: usize = 6;
const MAX_FALLBACK_SCAN_RUNS: usize = 24;
const MAX_FALLBACK_DIALOGUE_BYTES: usize = 6 * 1024;
const MAX_FALLBACK_MESSAGE_BYTES: usize = 2 * 1024;
const FALLBACK_HISTORY_PAGE_LIMIT: u32 = 256;
const MAX_FALLBACK_HISTORY_PAGES: usize = 16;
const FALLBACK_BOT_OUTBOX_TAIL: usize = 64;
const FALLBACK_OUTPUT_TOKENS: u64 = 512;

enum OriginalPrefixOutcome {
    Resolved(Option<String>),
    ReclaimedFallback,
}

enum PredictionBackendExpectation<'a> {
    Model(&'a crate::model::AcceptedModel),
    Executor(&'a executor::Selection),
}

fn follows_current_backend_expectation(
    preference: &BackendPreference,
    expected: &PredictionBackendExpectation<'_>,
) -> bool {
    match (preference, expected) {
        (
            BackendPreference::Model {
                connection_id,
                model_id,
                service_tier,
                thinking_level,
            },
            PredictionBackendExpectation::Model(model),
        ) => {
            *connection_id == model.binding.connection_id
                && *model_id == model.binding.model
                && *service_tier == model.service_tier
                && *thinking_level == model.thinking_level
        }
        (
            BackendPreference::Executor { selection },
            PredictionBackendExpectation::Executor(expected),
        ) => selection == *expected,
        _ => false,
    }
}

fn prediction_instruction(settings: &MessagePredictionSettings, language: Language) -> String {
    let output_instruction =
        maka_agent_facts::i18n::prediction::output_schema_instruction(language);
    format!(
        "{}\n\n{output_instruction}\n{}",
        settings
            .prompt
            .as_deref()
            .filter(|prompt| !prompt.trim().is_empty())
            .unwrap_or(default_prediction_prompt(language)),
        r#"{"type":"object","properties":{"suggestion":{"type":["string","null"]}},"required":["suggestion"],"additionalProperties":false}"#,
    )
}

fn is_silent_model_unavailable(error: &RunError) -> bool {
    matches!(
        error,
        RunError::InvalidInput(_) | RunError::ModelUnavailable | RunError::AuthenticationRequired
    )
}

#[derive(Debug, PartialEq, Eq)]
struct VisibleTurn {
    user: Option<String>,
    assistant: Option<String>,
}

fn visible_message_text(message: &MessageInput) -> Option<String> {
    let text = message
        .display_text
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(&message.text)
        .trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        let mut end = 0;
        for (idx, ch) in text.char_indices() {
            if idx + ch.len_utf8() > max_bytes {
                break;
            }
            end = idx + ch.len_utf8();
        }
        return text[..end].to_owned();
    }
    let budget = max_bytes - ELLIPSIS.len();
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        if idx + ch.len_utf8() > budget {
            break;
        }
        end = idx + ch.len_utf8();
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&text[..end]);
    out.push_str(ELLIPSIS);
    out
}

fn format_visible_dialogue(turns_newest_first: &[VisibleTurn], max_bytes: usize) -> Option<String> {
    if turns_newest_first.is_empty() || max_bytes == 0 {
        return None;
    }
    let mut selected = Vec::new();
    let mut used_bytes = 0usize;
    for turn in turns_newest_first.iter().take(MAX_FALLBACK_TURNS) {
        let mut block = String::new();
        if let Some(user) = &turn.user {
            block.push_str("User: ");
            block.push_str(&truncate_utf8_bytes(user, MAX_FALLBACK_MESSAGE_BYTES));
        }
        if let Some(assistant) = &turn.assistant {
            if !block.is_empty() {
                block.push('\n');
            }
            block.push_str("Assistant: ");
            block.push_str(&truncate_utf8_bytes(assistant, MAX_FALLBACK_MESSAGE_BYTES));
        }
        if block.is_empty() {
            continue;
        }
        let separator = if selected.is_empty() { 0 } else { 2 };
        if used_bytes + separator + block.len() > max_bytes {
            if selected.is_empty() {
                selected.push(truncate_utf8_bytes(&block, max_bytes));
            }
            break;
        }
        used_bytes += separator + block.len();
        selected.push(block);
    }
    if selected.is_empty() {
        return None;
    }
    selected.reverse();
    Some(selected.join("\n\n"))
}

async fn extract_ordinary_model_reply(
    history: &SessionHistory,
    cut: &HistoryCut,
    run: RunId,
    items: &[HistoryItem],
) -> Result<Option<String>, String> {
    let mut proactive_attempts = HashSet::<ModelAttemptId>::new();
    let mut attempt_steps = HashMap::<ModelAttemptId, StepId>::new();
    let mut succeeded_attempts = HashSet::<ModelAttemptId>::new();
    let mut failed_attempts = HashSet::<ModelAttemptId>::new();
    let mut observed_text: Vec<(ModelAttemptId, String)> = Vec::new();

    for item in items {
        match &item.recorded.fact {
            Fact::ProactiveSummaryPrepared { attempt, .. } => {
                proactive_attempts.insert(*attempt);
            }
            Fact::ModelAttemptPrepared { attempt, step } => {
                attempt_steps.insert(*attempt, *step);
            }
            Fact::ModelClosed {
                attempt, outcome, ..
            } => {
                if *outcome == Outcome::Success {
                    succeeded_attempts.insert(*attempt);
                } else {
                    failed_attempts.insert(*attempt);
                }
            }
            Fact::ModelInterrupted { attempt, .. } => {
                failed_attempts.insert(*attempt);
            }
            Fact::ModelObserved {
                attempt,
                part:
                    ModelPart::Text {
                        text_kind: TextKind::Text,
                        text,
                        ..
                    },
                ..
            } => {
                let rendered = text.chunks().collect::<String>();
                let rendered = rendered.trim();
                if !rendered.is_empty() {
                    observed_text.push((*attempt, rendered.to_owned()));
                }
            }
            _ => {}
        }
    }

    // Internal compaction summaries share ModelObserved(TextKind::Text); require Main purpose.
    let mut step_purposes = HashMap::<StepId, ModelPurpose>::new();
    let mut parts = Vec::new();
    for (attempt, text) in observed_text {
        if proactive_attempts.contains(&attempt)
            || (!succeeded_attempts.contains(&attempt) && failed_attempts.contains(&attempt))
        {
            continue;
        }
        let Some(&step) = attempt_steps.get(&attempt) else {
            continue;
        };
        let purpose = match step_purposes.get(&step).copied() {
            Some(purpose) => purpose,
            None => {
                let request = history
                    .request(cut, run, step)
                    .await
                    .map_err(|error| error.to_string())?;
                step_purposes.insert(step, request.accounting.purpose);
                request.accounting.purpose
            }
        };
        if purpose == ModelPurpose::Main {
            parts.push(text);
        }
    }
    Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
}

fn extract_ordinary_executor_reply(items: &[HistoryItem]) -> Option<String> {
    let mut messages: Vec<(ExternalTaskId, String, String)> = Vec::new();
    let mut index_by_key: HashMap<(ExternalTaskId, String), usize> = HashMap::new();
    let mut completed_tasks = HashSet::<ExternalTaskId>::new();
    let mut failed_tasks = HashSet::<ExternalTaskId>::new();
    let mut final_message: Option<(ExternalTaskId, String)> = None;

    for item in items {
        match &item.recorded.fact {
            Fact::ExternalTaskObserved {
                task,
                output: executor::Output::OutputDelta { message_id, text },
                ..
            } => {
                let key = (*task, message_id.clone());
                if let Some(&idx) = index_by_key.get(&key) {
                    messages[idx].2.push_str(text);
                } else {
                    let idx = messages.len();
                    index_by_key.insert(key, idx);
                    messages.push((*task, message_id.clone(), text.clone()));
                }
            }
            Fact::ExternalTaskClosed {
                task,
                outcome,
                final_message: closed_final,
                ..
            } => {
                if *outcome == Terminal::Completed {
                    completed_tasks.insert(*task);
                    if let Some(final_msg) = closed_final {
                        final_message = Some((*task, final_msg.message_id.clone()));
                    }
                } else {
                    failed_tasks.insert(*task);
                }
            }
            _ => {}
        }
    }

    if let Some((task, final_id)) = final_message
        && !failed_tasks.contains(&task)
        && let Some(&idx) = index_by_key.get(&(task, final_id))
    {
        let trimmed = messages[idx].2.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    let has_completed = !completed_tasks.is_empty();
    let parts: Vec<String> = messages
        .into_iter()
        .filter(|(task, _, _)| {
            if has_completed {
                completed_tasks.contains(task)
            } else {
                !failed_tasks.contains(task)
            }
        })
        .filter_map(|(_, _, body)| {
            let trimmed = body.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

impl Owner {
    pub async fn predict_next_message(
        self: &Arc<Self>,
        input: PredictNextMessage,
        scope: &Scope,
        operation: &RecoveryRef,
        dispatch: OperationDispatchScope,
    ) -> Result<MessagePrediction, String> {
        let operation = operation.clone();
        let owner = self.clone();
        let scope = scope.clone();
        let mut ticket = scope.resources.reserve().map_err(|_| "agent_work_closed")?;
        let mut owner_ticket = self
            .auxiliary
            .resources
            .reserve()
            .map_err(|_| "agent_work_closed")?;
        let (reply, result) = tokio::sync::oneshot::channel();
        self.workers.spawn(async move {
            ticket.start();
            owner_ticket.start();
            match owner
                .predict_message_inner(input, scope, operation, dispatch)
                .await
            {
                Ok(prediction) => {
                    let _ = reply.send(Ok(prediction));
                    ticket.complete(Ok(()));
                    owner_ticket.complete(Ok(()));
                }
                Err(error) => {
                    let message = error.message();
                    let _ = reply.send(Err(message.clone()));
                    match error {
                        PredictionError::Metadata(error) => {
                            owner_ticket.unconfirmed(message.clone(), error.clone());
                            ticket.unconfirmed(message, error);
                        }
                        PredictionError::AuxiliaryCleanup {
                            cleanup,
                            source,
                            material,
                        } => {
                            // A healthy original source still running is not a cleanup failure.
                            let physical = cleanup.wait_physical().await;
                            let closed = match (physical.as_ref(), source) {
                                (Ok(_), Some(source)) => source.close().await,
                                (Ok(_), None) => false,
                                (Err(_), _) => false,
                            };
                            match physical {
                                Ok(auxiliary::PhysicalSettlement::Acknowledged) if closed => {
                                    ticket.complete(Ok(()));
                                    owner_ticket.complete(Ok(()));
                                }
                                Ok(auxiliary::PhysicalSettlement::MetadataFailure(error))
                                    if closed =>
                                {
                                    owner_ticket.unconfirmed(message.clone(), error.clone());
                                    ticket.unconfirmed(message, error);
                                }
                                observation => {
                                    let retained = Arc::new((cleanup, observation, material));
                                    owner_ticket.unconfirmed(message.clone(), retained.clone());
                                    ticket.unconfirmed(message, retained);
                                }
                            }
                        }
                        PredictionError::Cleanup {
                            metadata, material, ..
                        } => {
                            let retained = Arc::new((metadata, material));
                            owner_ticket.unconfirmed(message.clone(), retained.clone());
                            ticket.unconfirmed(message, retained);
                        }
                        PredictionError::Failed(_) => {
                            ticket.complete(Ok(()));
                            owner_ticket.complete(Ok(()));
                        }
                    }
                }
            }
        });
        result.await.map_err(|_| "agent_work_unknown".to_owned())?
    }

    async fn predict_message_inner(
        &self,
        input: PredictNextMessage,
        scope: Scope,
        operation: RecoveryRef,
        dispatch: OperationDispatchScope,
    ) -> Result<MessagePrediction, PredictionError> {
        let session = self.scoped_session(&scope, &input.session_id).await?;
        let policy = self
            .configuration
            .runtime_policy()
            .await
            .map_err(|e| e.to_string())?;
        let language = self.resolve_language(&policy);
        let settings = &policy.policy.predictions;
        let mut result = MessagePrediction {
            source_turn_id: input.expected_turn_id.clone(),
            policy_revision: policy.revision,
            suggestion: None,
        };
        let is_bot = self.is_bot_session(&input.session_id).await?;
        if !settings.enabled
            || session.archived
            || session.configuration.parent_session_id.is_some()
            || (settings.ordinary_sessions_only && is_bot)
        {
            return Ok(result);
        }
        if self.runs.state().await.busy(&input.session_id) {
            return Ok(result);
        }
        if scope.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Ok(result);
        }
        let admission = auxiliary::IdleLease(Some(
            self.auxiliary_lease(&scope, &input.session_id)
                .await
                .map_err(|error| ToolError::from(error).to_string())?,
        ));
        let preparation_store = admission
            .0
            .as_ref()
            .expect("prepared auxiliary lease")
            .store();
        let custody = preparation_store
            .work_custody()
            .map_err(|error| error.to_string())?;
        let state = self
            .durable
            .with_data_writer(
                self.store
                    .data_writer_for_work(custody.as_ref(), &input.session_id)
                    .map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())?;
        drop(custody);
        let history = state.session_history(self.run_owner(), input.session_id.clone());
        let cut = history.capture().await.map_err(|error| error.to_string())?;
        let Some(boundary) = history
            .latest(&cut)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(result);
        };
        if boundary.spec.turn_id != input.expected_turn_id
            || history
                .view_at(&cut, boundary.run)
                .await
                .map_err(|error| error.to_string())?
                .terminal
                != Some(Terminal::Completed)
        {
            return Ok(result);
        }
        let percent = match input.trigger {
            PredictionTrigger::Live => settings.live_sample_percent,
            PredictionTrigger::CatchUp => settings.catch_up_sample_percent,
        };
        if fastrand::f64() * 100.0 >= percent {
            return Ok(result);
        }

        // MakaBot and memory-projected runs bypass wire-prefix reuse so internal
        // monologue, tool traces, and run-scoped memory projections never leak.
        if !is_bot
            && matches!(boundary.spec.backend, BackendSpec::Model { .. })
            && boundary.spec.memory_projection.is_none()
        {
            match self
                .predict_with_original_prefix(
                    &input,
                    &scope,
                    &session,
                    policy.revision,
                    settings,
                    language,
                    &history,
                    &cut,
                    &boundary,
                    &preparation_store,
                    operation.clone(),
                    dispatch.clone(),
                )
                .await?
            {
                OriginalPrefixOutcome::Resolved(suggestion) => {
                    result.suggestion = suggestion;
                    return Ok(result);
                }
                OriginalPrefixOutcome::ReclaimedFallback => {}
            }
        }

        result.suggestion = self
            .predict_with_visible_dialogue_fallback(
                &input,
                &scope,
                &session,
                is_bot,
                policy.revision,
                settings,
                language,
                &history,
                &cut,
                &boundary,
                &preparation_store,
                operation,
                dispatch,
            )
            .await?;
        Ok(result)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Preserves the exact original wire-prefix prediction path with its captured leases and admission scope"
    )]
    async fn predict_with_original_prefix(
        &self,
        input: &PredictNextMessage,
        scope: &Scope,
        session: &SessionRecord<ResolvedConfiguration>,
        policy_revision: u64,
        settings: &MessagePredictionSettings,
        language: Language,
        history: &SessionHistory,
        cut: &HistoryCut,
        boundary: &RunSource,
        preparation_store: &maka_event_log::SessionStore,
        operation: RecoveryRef,
        dispatch: OperationDispatchScope,
    ) -> Result<OriginalPrefixOutcome, PredictionError> {
        let Some(request) =
            context::original_request(history, cut, boundary, &scope.cancellation, &self.stop)
                .await?
        else {
            return Ok(OriginalPrefixOutcome::Resolved(None));
        };
        if !matches!(request.state, ContextRequestState::Completed) {
            return Ok(OriginalPrefixOutcome::Resolved(None));
        }
        let BackendSpec::Model { descriptor, .. } = &boundary.spec.backend else {
            return Ok(OriginalPrefixOutcome::Resolved(None));
        };
        let accepted = crate::model::AcceptedModel::from_backend(
            &boundary.spec.backend,
            &history
                .content(boundary.run, descriptor)
                .await
                .map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let backend = match &session.configuration.backend {
            Some(backend) => Some(backend.clone()),
            None => self.remembered_backend(&input.session_id).await?,
        };
        if !backend.as_ref().is_some_and(|backend| {
            follows_current_backend_expectation(
                backend,
                &PredictionBackendExpectation::Model(&accepted),
            )
        }) {
            return Ok(OriginalPrefixOutcome::Resolved(None));
        }
        let source = crate::model::Source::restore(
            self.configuration.clone(),
            self.credentials.clone(),
            accepted,
            input.session_id.clone(),
            self.revision.clone(),
        )
        .map_err(|error| error.to_string())?;
        let source = match &self.pricing {
            Some(pricing) => source.with_pricing(Arc::clone(pricing)),
            None => source,
        };
        let prepared = match source.capture().await {
            Ok(prepared) => prepared,
            Err(RunError::InvalidInput(_)) => return Ok(OriginalPrefixOutcome::Resolved(None)),
            Err(error) => return Err(error.to_string().into()),
        };
        let quote = source.quote(&prepared).await.map_err(|e| e.to_string())?;
        let cancellation = scope.cancellation.child_token();
        let _cancel = cancellation.clone().drop_guard();
        let instruction = prediction_instruction(settings, language);
        let source_io = PreparationIo::new(preparation_store).map_err(|error| error.to_string())?;
        let source_lease = preparation_store
            .fork_effect()
            .map_err(|error| error.to_string())?;
        let preparation = driver_model::auxiliary::prepare_completed(
            history,
            cut,
            &request,
            source_io.clone(),
            self.services.model_preparation_resources(),
            &prepared,
            maka_agent_facts::context::ModelPurpose::Main,
            instruction,
            &cancellation,
        );
        tokio::pin!(preparation);
        let prediction = match tokio::select! {
            biased;
            _ = self.stop.cancelled() => { cancellation.cancel(); preparation.await },
            result = &mut preparation => result,
        } {
            Ok(prediction) => prediction,
            Err(error) => {
                if error.is_cleanup_unconfirmed() {
                    let message = error.to_string();
                    let material = failed_preparation(source_io, error);
                    source_lease.retain_unconfirmed(material.clone(), message.clone());
                    return Err(PredictionError::Cleanup {
                        message,
                        metadata: None,
                        material: Some(material),
                    });
                }
                source_lease.finish(Ok(()));
                if matches!(
                    error,
                    RunError::Store(maka_event_log::StoreError::InvalidTransition(_))
                ) {
                    return Ok(OriginalPrefixOutcome::ReclaimedFallback);
                }
                return Err(error.to_string().into());
            }
        };
        let expected_backend = PredictionBackendExpectation::Model(&source.accepted);
        let source_current = self
            .prediction_current(
                scope,
                session,
                policy_revision,
                history,
                cut,
                &expected_backend,
            )
            .await;
        match source_current {
            Ok(true) => {}
            stale => {
                if let Err(error) = prediction.close().await {
                    let message = format!("agent_prediction_cleanup_unconfirmed: {error}");
                    let material = failed_preparation(source_io, error);
                    source_lease.retain_unconfirmed(material.clone(), message.clone());
                    return Err(PredictionError::Cleanup {
                        message,
                        metadata: None,
                        material: Some(material),
                    });
                }
                source_lease.finish(Ok(()));
                stale?;
                return Ok(OriginalPrefixOutcome::Resolved(None));
            }
        }
        let generation = {
            let request = self.auxiliary.generate(
                prediction.request(),
                cancellation.clone(),
                &self.store,
                auxiliary::Admission::Operation {
                    authorize_send: None,
                    final_answer_only: false,
                    reference: Box::new(operation),
                    attempt: None,
                    scope: Box::new(dispatch),
                    execution: auxiliary::Execution::Work {
                        custody: preparation_store
                            .work_custody()
                            .map_err(|error| error.to_string())?,
                        session: input.session_id.clone(),
                    },
                    binding: source.accepted.binding.clone(),
                    purpose: maka_agent_facts::context::ModelPurpose::Main,
                    session_id: input.session_id.clone(),
                },
                quote,
            );
            tokio::pin!(request);
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => { cancellation.cancel(); request.await },
                generation = &mut request => generation,
            }
        };
        if let Err(auxiliary::Error::Cleanup(cleanup)) = &generation {
            let cleanup = cleanup.clone();
            let message = cleanup.to_string();
            let material = Arc::new(std::sync::Mutex::new(Some(PredictionSource::Prepared {
                io: source_io,
                prompt: prediction,
            })));
            let source = if cleanup.pending() {
                let settlement =
                    source_lease.retain_original_material(material.clone(), message.clone());
                Some(PendingPredictionSource {
                    material: material.clone(),
                    settlement,
                })
            } else {
                source_lease.retain_unconfirmed((material.clone(), cleanup.clone()), message);
                None
            };
            return Err(PredictionError::AuxiliaryCleanup {
                cleanup: Box::new(cleanup),
                source,
                material: Some(material),
            });
        }
        if let Err(error) = &generation {
            let unconfirmed = match error {
                auxiliary::Error::Model(error) => error.cleanup_unconfirmed(),
                auxiliary::Error::Admission(ToolError::CleanupUnconfirmed(_))
                | auxiliary::Error::Tool(ToolError::CleanupUnconfirmed(_)) => true,
                _ => false,
            };
            if unconfirmed {
                let message =
                    PredictionError::from(generation.expect_err("observed failure")).message();
                let material = Arc::new(std::sync::Mutex::new(Some(PredictionSource::Prepared {
                    io: source_io,
                    prompt: prediction,
                })));
                source_lease.retain_unconfirmed(material.clone(), message.clone());
                return Err(PredictionError::Cleanup {
                    message,
                    metadata: None,
                    material: Some(material),
                });
            }
        }
        if let Err(error) = prediction.close().await {
            let message = format!("agent_prediction_cleanup_unconfirmed: {error}");
            let material = failed_preparation(source_io, error);
            source_lease.retain_unconfirmed(material.clone(), message.clone());
            return Err(PredictionError::Cleanup {
                message,
                metadata: match &generation {
                    Err(auxiliary::Error::Metadata(failure)) => Some(failure.clone()),
                    _ => None,
                },
                material: Some(material),
            });
        }
        source_lease.finish(Ok(()));
        let generation = generation.map_err(PredictionError::from)?;
        if !self
            .prediction_current(
                scope,
                session,
                policy_revision,
                history,
                cut,
                &expected_backend,
            )
            .await?
        {
            return Ok(OriginalPrefixOutcome::Resolved(None));
        }
        Ok(OriginalPrefixOutcome::Resolved(parse_suggestion(
            &generation.text,
        )?))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Fallback prediction mirrors the original prediction admission and staleness checks"
    )]
    async fn predict_with_visible_dialogue_fallback(
        &self,
        input: &PredictNextMessage,
        scope: &Scope,
        session: &SessionRecord<ResolvedConfiguration>,
        is_bot: bool,
        policy_revision: u64,
        settings: &MessagePredictionSettings,
        language: Language,
        history: &SessionHistory,
        cut: &HistoryCut,
        boundary: &RunSource,
        preparation_store: &maka_event_log::SessionStore,
        operation: RecoveryRef,
        dispatch: OperationDispatchScope,
    ) -> Result<Option<String>, PredictionError> {
        let current_backend = match &session.configuration.backend {
            Some(backend) => Some(backend.clone()),
            None => self.remembered_backend(&input.session_id).await?,
        };
        let (source, expected_executor) = match &boundary.spec.backend {
            BackendSpec::Model { descriptor, .. } => {
                let accepted = crate::model::AcceptedModel::from_backend(
                    &boundary.spec.backend,
                    &history
                        .content(boundary.run, descriptor)
                        .await
                        .map_err(|error| error.to_string())?,
                )
                .map_err(|error| error.to_string())?;
                if !current_backend.as_ref().is_some_and(|backend| {
                    follows_current_backend_expectation(
                        backend,
                        &PredictionBackendExpectation::Model(&accepted),
                    )
                }) {
                    return Ok(None);
                }
                let Some(dialogue) = self
                    .extract_visible_dialogue(history, cut, boundary, is_bot)
                    .await?
                else {
                    return Ok(None);
                };
                let source = match crate::model::Source::restore(
                    self.configuration.clone(),
                    self.credentials.clone(),
                    accepted,
                    input.session_id.clone(),
                    self.revision.clone(),
                ) {
                    Ok(source) => source,
                    Err(error) if is_silent_model_unavailable(&error) => return Ok(None),
                    Err(error) => return Err(error.to_string().into()),
                };
                ((source, dialogue), None)
            }
            BackendSpec::Executor { selection, .. } => {
                if !current_backend.as_ref().is_some_and(|backend| {
                    follows_current_backend_expectation(
                        backend,
                        &PredictionBackendExpectation::Executor(selection),
                    )
                }) {
                    return Ok(None);
                }
                let Some(fallback_model) = settings.fallback_model.clone() else {
                    return Ok(None);
                };
                let Some(dialogue) = self
                    .extract_visible_dialogue(history, cut, boundary, is_bot)
                    .await?
                else {
                    return Ok(None);
                };
                let source = match crate::model::Source::select(
                    self.configuration.clone(),
                    self.catalog.clone(),
                    self.credentials.clone(),
                    fallback_model,
                    None,
                    input.session_id.clone(),
                    self.revision.clone(),
                )
                .await
                {
                    Ok(source) => source,
                    Err(error) if is_silent_model_unavailable(&error) => return Ok(None),
                    Err(error) => return Err(error.to_string().into()),
                };
                ((source, dialogue), Some(selection))
            }
            BackendSpec::Historical {} => return Ok(None),
        };
        let (source, dialogue) = source;
        let source = match &self.pricing {
            Some(pricing) => source.with_pricing(Arc::clone(pricing)),
            None => source,
        };
        let prepared = match source.capture_auxiliary().await {
            Ok(prepared) => prepared,
            Err(error) if is_silent_model_unavailable(&error) => return Ok(None),
            Err(error) => return Err(error.to_string().into()),
        };
        let expected_backend = match expected_executor {
            Some(selection) => PredictionBackendExpectation::Executor(selection),
            None => PredictionBackendExpectation::Model(&source.accepted),
        };
        if !self
            .prediction_current(
                scope,
                session,
                policy_revision,
                history,
                cut,
                &expected_backend,
            )
            .await?
        {
            return Ok(None);
        }
        let quote = source.quote(&prepared).await.map_err(|e| e.to_string())?;
        let cancellation = scope.cancellation.child_token();
        let _cancel = cancellation.clone().drop_guard();
        let instruction = prediction_instruction(settings, language);
        let fixed_thinking = maka_providers::api::fixed_thinking_tokens(&prepared.options);
        let requested_tokens = FALLBACK_OUTPUT_TOKENS.saturating_add(fixed_thinking);
        let request = ModelRequest {
            operation: maka_agent_facts::context::ModelOperation::Inference,
            language,
            provider: prepared.provider,
            prompt: vec![
                Message::System {
                    content: instruction,
                    provider_options: None,
                },
                Message::user(dialogue),
            ]
            .into(),
            tools: Vec::new(),
            tool_choice: Default::default(),
            provider_options: prepared.options,
            max_output_tokens: Some(
                prepared
                    .main_output_limit
                    .map_or(requested_tokens, |limit| limit.min(requested_tokens)),
            ),
        };
        let generation = {
            let call = self.auxiliary.generate(
                request,
                cancellation.clone(),
                &self.store,
                auxiliary::Admission::Operation {
                    authorize_send: None,
                    final_answer_only: false,
                    reference: Box::new(operation),
                    attempt: None,
                    scope: Box::new(dispatch),
                    execution: auxiliary::Execution::Work {
                        custody: preparation_store
                            .work_custody()
                            .map_err(|error| error.to_string())?,
                        session: input.session_id.clone(),
                    },
                    binding: source.accepted.binding.clone(),
                    purpose: maka_agent_facts::context::ModelPurpose::Main,
                    session_id: input.session_id.clone(),
                },
                quote,
            );
            tokio::pin!(call);
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => { cancellation.cancel(); call.await },
                generation = &mut call => generation,
            }
        };
        let generation = match generation {
            Ok(generation) => generation,
            Err(auxiliary::Error::Model(
                maka_agent_facts::model::error::ModelError::Http {
                    status: 401 | 403, ..
                }
                | maka_agent_facts::model::error::ModelError::LocalAuthorization(_),
            )) => return Ok(None),
            Err(error) => return Err(PredictionError::from(error)),
        };
        if !self
            .prediction_current(
                scope,
                session,
                policy_revision,
                history,
                cut,
                &expected_backend,
            )
            .await?
        {
            return Ok(None);
        }
        Ok(parse_suggestion(&generation.text)?)
    }

    async fn extract_visible_dialogue(
        &self,
        history: &SessionHistory,
        cut: &HistoryCut,
        boundary: &RunSource,
        is_bot: bool,
    ) -> Result<Option<String>, String> {
        let order = history
            .run_order_after(cut, 0)
            .await
            .map_err(|error| error.to_string())?;
        if order.is_empty() {
            return Ok(None);
        }
        let mut recent_runs: Vec<(u64, RunId)> = order
            .into_iter()
            .rev()
            .take(MAX_FALLBACK_SCAN_RUNS)
            .map(|(admission, (run, _))| (admission, run))
            .collect();
        recent_runs.reverse();
        if !recent_runs.iter().any(|(_, run)| *run == boundary.run) {
            return Ok(None);
        }
        let min_admission_seq = recent_runs.first().map_or(0, |(seq, _)| *seq);
        let run_set: HashSet<RunId> = recent_runs.iter().map(|(_, run)| *run).collect();

        let mut bot_replies: HashMap<String, Vec<String>> = if is_bot {
            let messages = self
                .bot
                .recent_messages(&boundary.spec.session_id, FALLBACK_BOT_OUTBOX_TAIL)
                .await
                .map_err(|error| error.to_string())?;
            let mut by_turn: HashMap<String, Vec<String>> = HashMap::new();
            for message in messages {
                let text = message.text.trim();
                if let Some(turn_id) = message.turn_id
                    && !text.is_empty()
                {
                    by_turn.entry(turn_id).or_default().push(text.to_owned());
                }
            }
            by_turn
        } else {
            HashMap::new()
        };

        let mut facts_by_run: HashMap<RunId, Vec<HistoryItem>> = HashMap::new();
        let mut before: Option<u64> = None;
        for _ in 0..MAX_FALLBACK_HISTORY_PAGES {
            let page = history
                .previous_page(cut, before, FALLBACK_HISTORY_PAGE_LIMIT)
                .await
                .map_err(|error| error.to_string())?;
            let reached_floor = page
                .items
                .first()
                .is_some_and(|first| first.sequence < min_admission_seq);
            for item in page.items {
                if run_set.contains(&item.recorded.run) {
                    facts_by_run
                        .entry(item.recorded.run)
                        .or_default()
                        .push(item);
                }
            }
            if reached_floor || page.next.is_none() {
                break;
            }
            before = page.next;
        }
        for items in facts_by_run.values_mut() {
            items.sort_by_key(|item| item.sequence);
        }

        let mut turns_newest_first = Vec::new();
        for (_, run) in recent_runs.into_iter().rev() {
            let owned_source;
            let source = if run == boundary.run {
                boundary
            } else {
                owned_source = history
                    .run_source(run)
                    .await
                    .map_err(|error| error.to_string())?;
                &owned_source
            };
            if matches!(source.spec.backend, BackendSpec::Historical {})
                || matches!(
                    source.spec.trigger,
                    Trigger::ContextCompact | Trigger::HistorySource
                )
            {
                if run == boundary.run {
                    return Ok(None);
                }
                continue;
            }
            let run_items = facts_by_run.get(&run).map(Vec::as_slice).unwrap_or(&[]);
            let user = self
                .extract_visible_user_text(history, cut, source, run_items)
                .await?;
            let assistant = if is_bot {
                // Consume each turn's SendUser replies once so continuations sharing turn_id do not duplicate them.
                bot_replies
                    .remove(&source.spec.turn_id)
                    .filter(|parts| !parts.is_empty())
                    .map(|parts| parts.join("\n\n"))
            } else {
                match &source.spec.backend {
                    BackendSpec::Model { .. } => {
                        extract_ordinary_model_reply(history, cut, run, run_items).await?
                    }
                    BackendSpec::Executor { .. } => extract_ordinary_executor_reply(run_items),
                    BackendSpec::Historical {} => None,
                }
            };

            if run == boundary.run && user.is_none() && assistant.is_none() {
                return Ok(None);
            }
            if user.is_some() || assistant.is_some() {
                turns_newest_first.push(VisibleTurn { user, assistant });
                if turns_newest_first.len() >= MAX_FALLBACK_TURNS {
                    break;
                }
            }
        }

        Ok(format_visible_dialogue(
            &turns_newest_first,
            MAX_FALLBACK_DIALOGUE_BYTES,
        ))
    }

    async fn extract_visible_user_text(
        &self,
        history: &SessionHistory,
        cut: &HistoryCut,
        source: &RunSource,
        run_items: &[HistoryItem],
    ) -> Result<Option<String>, String> {
        let mut parts = Vec::new();
        let mut seen_ids = HashSet::new();

        let bytes = history
            .content(source.run, &source.spec.input)
            .await
            .map_err(|error| error.to_string())?;
        if let Ok(RunInput::Message {
            content,
            source_messages,
            ..
        }) = serde_json::from_slice::<RunInput>(&bytes)
        {
            if !source_messages.is_empty() {
                for message in source_messages {
                    if message.message.origin.is_none()
                        && seen_ids.insert(message.message.message_id)
                        && let Some(text) = visible_message_text(&message.unprepared_content)
                    {
                        parts.push(text);
                    }
                }
            } else if matches!(source.spec.trigger, Trigger::Message { .. })
                && content.preparation.is_empty()
                && let Some(text) = visible_message_text(&content)
            {
                parts.push(text);
            }
        }

        for item in run_items {
            if !matches!(
                item.recorded.fact,
                Fact::StepPrepared { .. } | Fact::ExternalTaskPrepared { .. }
            ) {
                continue;
            }
            let queue_page = history
                .sources(cut, item.sequence, None, 16)
                .await
                .map_err(|error| error.to_string())?;
            for entry in queue_page.sources {
                let raw = history
                    .source_content(cut, item.sequence, entry.position, &entry.request.source)
                    .await
                    .map_err(|error| error.to_string())?;
                if let Ok(message) = serde_json::from_slice::<RootSourceMessage>(&raw)
                    && message.message.origin.is_none()
                    && seen_ids.insert(message.message.message_id)
                    && let Some(text) = visible_message_text(&message.unprepared_content)
                {
                    parts.push(text);
                }
            }
        }

        Ok((!parts.is_empty()).then(|| parts.join("\n")))
    }

    async fn prediction_current(
        &self,
        scope: &Scope,
        original: &SessionRecord<ResolvedConfiguration>,
        policy_revision: u64,
        history: &SessionHistory,
        cut: &HistoryCut,
        expected: &PredictionBackendExpectation<'_>,
    ) -> Result<bool, String> {
        if scope.cancellation.is_cancelled()
            || self.stop.is_cancelled()
            || self.runs.state().await.busy(&original.id)
        {
            return Ok(false);
        }
        let current = self.scoped_session(scope, &original.id).await?;
        if current.archived
            || current.configuration.parent_session_id.is_some()
            || current.configuration.backend != original.configuration.backend
            || current.configuration.workspace != original.configuration.workspace
            || current.configuration.permissions != original.configuration.permissions
            || current.configuration.permission_basis() != original.configuration.permission_basis()
            || self
                .configuration
                .runtime_policy()
                .await
                .map_err(|error| error.to_string())?
                .revision
                != policy_revision
        {
            return Ok(false);
        }
        let backend = match &current.configuration.backend {
            Some(backend) => Some(backend.clone()),
            None => self.remembered_backend(&original.id).await?,
        };
        if !backend
            .as_ref()
            .is_some_and(|backend| follows_current_backend_expectation(backend, expected))
        {
            return Ok(false);
        }
        Ok(history.capture().await.map_err(|error| error.to_string())? == *cut)
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "Prediction preparation transfers its original prompt or I/O owner as one owned value"
)]
enum PredictionSource {
    Prepared {
        io: PreparationIo,
        prompt: driver_model::auxiliary::PreparedAuxiliary,
    },
    Failed {
        _io: PreparationIo,
        _error: maka_agent_engine::RunError,
    },
}
type PredictionMaterial = Arc<std::sync::Mutex<Option<PredictionSource>>>;
fn failed_preparation(io: PreparationIo, error: maka_agent_engine::RunError) -> PredictionMaterial {
    Arc::new(std::sync::Mutex::new(Some(PredictionSource::Failed {
        _io: io,
        _error: error,
    })))
}
struct PendingPredictionSource {
    material: PredictionMaterial,
    settlement: maka_event_log::root_store::RetainedWorkSettlement,
}
impl PendingPredictionSource {
    async fn close(self) -> bool {
        let PredictionSource::Prepared { io, prompt } = self
            .material
            .lock()
            .unwrap()
            .take()
            .expect("original prediction preparation")
        else {
            unreachable!("prediction source closes once");
        };
        if let Err(error) = prompt.close().await {
            *self.material.lock().unwrap() = Some(PredictionSource::Failed {
                _io: io,
                _error: error,
            });
            return false;
        }
        drop(io);
        self.settlement.confirm_cleanup();
        true
    }
}
enum PredictionError {
    Failed(String),
    Cleanup {
        message: String,
        metadata: Option<Arc<auxiliary::MetadataFailure>>,
        material: Option<PredictionMaterial>,
    },
    Metadata(Arc<auxiliary::MetadataFailure>),
    AuxiliaryCleanup {
        cleanup: Box<auxiliary::Cleanup>,
        source: Option<PendingPredictionSource>,
        material: Option<PredictionMaterial>,
    },
}
impl PredictionError {
    fn message(&self) -> String {
        match self {
            Self::Failed(message) | Self::Cleanup { message, .. } => message.clone(),
            Self::Metadata(error) => error.to_string(),
            Self::AuxiliaryCleanup { cleanup, .. } => cleanup.to_string(),
        }
    }
}
impl From<String> for PredictionError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}
impl From<auxiliary::Error> for PredictionError {
    fn from(error: auxiliary::Error) -> Self {
        let error = match error {
            auxiliary::Error::Metadata(error) => return Self::Metadata(error),
            auxiliary::Error::Cleanup(cleanup) => {
                return Self::AuxiliaryCleanup {
                    cleanup: Box::new(cleanup),
                    source: None,
                    material: None,
                };
            }
            error => error,
        };
        match ToolError::from(error) {
            error @ ToolError::CleanupUnconfirmed(_) => Self::Cleanup {
                message: error.to_string(),
                metadata: None,
                material: None,
            },
            error => Self::Failed(error.to_string()),
        }
    }
}

fn parse_suggestion(text: &str) -> Result<Option<String>, String> {
    #[derive(Deserialize)]
    struct Output {
        #[serde(deserialize_with = "Option::deserialize")]
        suggestion: Option<String>,
    }
    let output: Output =
        serde_json::from_str(text).map_err(|_| "agent_prediction_invalid_output")?;
    Ok(output
        .suggestion
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty()))
}

#[cfg(test)]
mod tests;
