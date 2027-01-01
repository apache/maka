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
    configuration::policy::{MessagePredictionSettings, default_prediction_prompt},
    durable::{BackendSpec, Terminal, Trigger},
    executor,
    input::{MessageInput, RunInput},
    language::Language,
    message::RootSourceMessage,
    tools::ToolError,
};
use maka_agent_state::session_history::{HistoryCut, RunSource, SessionHistory};
use maka_capabilities::call::Scope;
use maka_event_log::applications::operations::OperationDispatchScope;
use maka_model::{ModelRequest, prompt::Message};
use maka_plugin_core::operation::RecoveryRef;
use std::collections::{HashMap, HashSet};

const MAX_FALLBACK_TURNS: usize = 6;
const MAX_FALLBACK_SCAN_RUNS_ORDINARY: usize = 32;
const MAX_FALLBACK_SCAN_RUNS_BAKA: usize = 128;
const FALLBACK_RUN_PAGE_LIMIT: u32 = 16;
const MAX_FALLBACK_DIALOGUE_BYTES: usize = 6 * 1024;
const MAX_FALLBACK_MESSAGE_BYTES: usize = 2 * 1024;
const FALLBACK_BAKA_OUTBOX_TAIL: usize = 64;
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
                host_root_id,
                connection_id,
                model_id,
                service_tier,
                thinking_level,
            },
            PredictionBackendExpectation::Model(model),
        ) => {
            *host_root_id == model.binding.host_root_id
                && *connection_id == model.binding.connection_id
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

fn truncate_utf8_bytes_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        let mut start = text.len() - max_bytes;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        return text[start..].to_owned();
    }
    let budget = max_bytes - ELLIPSIS.len();
    let mut start = text.len() - budget;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut out = String::with_capacity(ELLIPSIS.len() + (text.len() - start));
    out.push_str(ELLIPSIS);
    out.push_str(&text[start..]);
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
            block.push_str(&truncate_utf8_bytes_tail(
                assistant,
                MAX_FALLBACK_MESSAGE_BYTES,
            ));
        }
        if block.is_empty() {
            continue;
        }
        let separator = if selected.is_empty() { 0 } else { 2 };
        if used_bytes + separator + block.len() > max_bytes {
            if selected.is_empty() {
                selected.push(truncate_utf8_bytes_tail(&block, max_bytes));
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
        let is_baka = self.is_baka_session(&input.session_id).await?;
        if !settings.enabled
            || session.archived
            || session.configuration.parent_session_id.is_some()
            || (settings.ordinary_sessions_only && is_baka)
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

        // MakaBaka and memory-projected runs bypass wire-prefix reuse so internal
        // monologue, tool traces, and run-scoped memory projections never leak.
        if !is_baka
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
                is_baka,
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
            let cleanup = (**cleanup).clone();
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
        is_baka: bool,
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
                    .extract_visible_dialogue(history, cut, boundary, is_baka)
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
                    .extract_visible_dialogue(history, cut, boundary, is_baka)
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
            BackendSpec::Realtime { .. } | BackendSpec::Historical {} => return Ok(None),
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
        is_baka: bool,
    ) -> Result<Option<String>, String> {
        if matches!(boundary.spec.backend, BackendSpec::Historical {})
            || matches!(
                boundary.spec.trigger,
                Trigger::ContextCompact | Trigger::HistorySource
            )
        {
            return Ok(None);
        }

        let mut baka_replies: HashMap<String, Vec<String>> = if is_baka {
            let messages = self
                .baka
                .recent_messages(&boundary.spec.session_id, FALLBACK_BAKA_OUTBOX_TAIL)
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

        let max_scan_runs = if is_baka {
            MAX_FALLBACK_SCAN_RUNS_BAKA
        } else {
            MAX_FALLBACK_SCAN_RUNS_ORDINARY
        };
        let mut turns_newest_first = Vec::new();
        let mut before_sequence: Option<u64> = None;
        let mut seen_boundary = false;
        let mut scanned_runs = 0usize;

        'scan: loop {
            let page = history
                .recent_runs_before(cut, before_sequence, FALLBACK_RUN_PAGE_LIMIT)
                .await
                .map_err(|error| error.to_string())?;
            if page.is_empty() {
                break;
            }
            let last_sequence = page.last().map(|(seq, _, _)| *seq);
            let page_full = page.len() as u32 >= FALLBACK_RUN_PAGE_LIMIT;

            for (_, run, terminal) in page {
                if !seen_boundary {
                    if run != boundary.run {
                        continue;
                    }
                    seen_boundary = true;
                }
                scanned_runs += 1;
                if run != boundary.run && terminal != Some(Terminal::Completed) {
                    if scanned_runs >= max_scan_runs {
                        break 'scan;
                    }
                    continue;
                }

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
                // ContextCompact marks a hard conversation boundary; do not scan pre-compaction turns.
                if matches!(source.spec.trigger, Trigger::ContextCompact) {
                    break 'scan;
                }
                if matches!(source.spec.backend, BackendSpec::Historical {})
                    || matches!(source.spec.trigger, Trigger::HistorySource)
                {
                    if scanned_runs >= max_scan_runs {
                        break 'scan;
                    }
                    continue;
                }

                let user = self.extract_visible_user_text(history, cut, source).await?;
                let assistant = if is_baka {
                    // Consume each turn's SendUser replies once so continuations sharing turn_id do not duplicate them.
                    baka_replies
                        .remove(&source.spec.turn_id)
                        .filter(|parts| !parts.is_empty())
                        .map(|parts| parts.join("\n\n"))
                } else {
                    match &source.spec.backend {
                        BackendSpec::Model { .. } => history
                            .run_last_main_model_reply(cut, run)
                            .await
                            .map_err(|error| error.to_string())?,
                        BackendSpec::Executor { .. } => history
                            .run_last_external_reply(cut, run, MAX_FALLBACK_MESSAGE_BYTES)
                            .await
                            .map_err(|error| error.to_string())?,
                        BackendSpec::Realtime { .. } | BackendSpec::Historical {} => None,
                    }
                };

                if run == boundary.run && user.is_none() && assistant.is_none() {
                    return Ok(None);
                }
                if user.is_some() || assistant.is_some() {
                    turns_newest_first.push(VisibleTurn { user, assistant });
                    if turns_newest_first.len() >= MAX_FALLBACK_TURNS {
                        break 'scan;
                    }
                }
                if scanned_runs >= max_scan_runs {
                    break 'scan;
                }
            }

            if !page_full {
                break;
            }
            before_sequence = last_sequence;
        }

        if !seen_boundary {
            return Ok(None);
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

        let prepared_sequences = history
            .run_prepared_sequences(cut, source.run)
            .await
            .map_err(|error| error.to_string())?;
        for sequence in prepared_sequences {
            let queue_page = history
                .sources(cut, sequence, None, 16)
                .await
                .map_err(|error| error.to_string())?;
            for entry in queue_page.sources {
                let raw = history
                    .source_content(cut, sequence, entry.position, &entry.request.source)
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
                    cleanup,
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
