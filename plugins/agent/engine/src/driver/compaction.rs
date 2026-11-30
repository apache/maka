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

use crate::{
    Engine, RunError,
    reconcile::{CompactionLevel, ModelLevel, ProactiveDeferral},
};
use maka_agent_facts::{
    accounting::Outcome,
    context::{
        CheckpointContent, CheckpointMode, CompactedContext, CompactionOptions, ContextCheckpoint,
        ModelClosureProtocol, ModelFailureProtocol, ModelOperation, ModelPurpose, NativeCheckpoint,
        RequestContextEvidence, SummaryOrigin, SummaryResult,
    },
    durable::*,
    history_snapshot::RequestSource,
    input::RunInput,
    model::ModelFinishReason,
};
use maka_agent_state::{
    ContentBlob,
    fold::{Attempt, RunView},
};
use serde::{Deserialize, de::DeserializeOwned};

#[derive(Deserialize)]
struct FrozenRouteEvidence {
    #[serde(rename = "routeIdentity")]
    route_identity: String,
}

#[derive(Deserialize)]
struct RequestProviderCompression {
    provider: Option<RequestCompressionField>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestCompressionField {
    #[serde(default)]
    request_compression: maka_agent_facts::model::request::RequestCompression,
}

enum ProactiveFailureKind<'a> {
    Deterministic,
    EncodingRejected { encoding: &'a str },
    Retryable { not_before: Option<UnixMillis> },
    NonFailure,
}

fn compression_uses_encoding(
    compression: maka_agent_facts::model::request::RequestCompression,
    encoding: &str,
) -> bool {
    matches!(
        compression,
        maka_agent_facts::model::request::RequestCompression::Zstd
    ) && encoding.eq_ignore_ascii_case("zstd")
}

fn classify_proactive_failure(error: &maka_model::ModelError) -> ProactiveFailureKind<'_> {
    match error {
        maka_model::ModelError::Cancelled
        | maka_model::ModelError::LocalAuthorization(_)
        | maka_model::ModelError::CleanupUnconfirmed => ProactiveFailureKind::NonFailure,
        maka_model::ModelError::RequestEncodingRejected { encoding, .. } => {
            ProactiveFailureKind::EncodingRejected { encoding }
        }
        maka_model::ModelError::TimedOut => ProactiveFailureKind::Retryable { not_before: None },
        maka_model::ModelError::Provider(failure)
            if failure.retryable() && failure.replay_safe() =>
        {
            match failure.retry_at_unix_ms() {
                Some(ms) => match i64::try_from(ms) {
                    Ok(ms) => ProactiveFailureKind::Retryable {
                        not_before: Some(UnixMillis(ms)),
                    },
                    Err(_) => ProactiveFailureKind::Deterministic,
                },
                None => ProactiveFailureKind::Retryable { not_before: None },
            }
        }
        _ => ProactiveFailureKind::Deterministic,
    }
}

fn compaction_timing(evidence: &RequestContextEvidence) -> (bool, bool) {
    if evidence.compaction_request.is_some() {
        return (true, true);
    }
    let threshold = evidence
        .model_context
        .as_ref()
        .filter(|context| context.operation == ModelOperation::Inference)
        .and_then(|context| context.declared_window);
    match threshold {
        Some(threshold) => (
            u128::from(evidence.estimated_input_tokens) * 100 >= u128::from(threshold) * 85,
            evidence.needs_compaction(),
        ),
        None => (false, false),
    }
}

// This subset has no pre-attempt compaction work in model_level.
pub(super) fn ordinary_main(view: &RunView, prepared: &crate::ports::PreparedStep) -> bool {
    let request = &prepared.request;
    if request.accounting.purpose != ModelPurpose::Main
        || request.compaction_recovery.is_some()
        || view.baseline.is_some()
        || view.proactive_summary.is_some()
        || view
            .current_attempt
            .and_then(|id| view.attempts.get(&id))
            .is_some_and(|attempt| attempt.compactable_overflow())
    {
        return false;
    }
    prepared
        .contents
        .iter()
        .find(|blob| blob.reference() == &request.provenance)
        .and_then(ContentBlob::memory_bytes)
        .and_then(|bytes| serde_json::from_slice::<RequestContextEvidence>(bytes).ok())
        .is_some_and(|evidence| compaction_timing(&evidence) == (false, false))
}

impl Engine {
    pub(super) async fn model_level(
        &self,
        view: &RunView,
        rejected: &[SummaryOrigin],
        overflow: bool,
    ) -> Result<ModelLevel, RunError> {
        let input = decode(self, view.run, &view.spec.input, "run-input-schema").await?;
        let baseline: Option<CompactedContext> = match &view.baseline {
            Some(reference) => {
                Some(decode(self, view.run, reference, "compacted-context-schema").await?)
            }
            None => None,
        };
        let request = match view.current_step {
            Some(step) => Some(self.store.request(view.run, step).await?),
            None => None,
        };
        let context = match &request {
            Some(request) => Some(
                decode::<RequestContextEvidence>(
                    self,
                    view.run,
                    &request.provenance,
                    "request-provenance-schema",
                )
                .await?,
            ),
            None => None,
        };
        let mut handoff = None;
        let mut compaction = CompactionLevel::None;
        if let (Some(request), Some(provenance)) = (&request, &context) {
            if request.accounting.purpose == ModelPurpose::Summary {
                handoff = provenance.resume_model.clone();
                let main = if baseline
                    .as_ref()
                    .is_some_and(|baseline| baseline.checkpoint.summary_step_id == request.step)
                {
                    None
                } else {
                    self.store
                        .compaction_fallback(view.run, request.step)
                        .await?
                };
                let native = provenance
                    .model_context
                    .as_ref()
                    .is_some_and(|context| context.operation == ModelOperation::CodexCompaction);
                let adopt = match main {
                    Some(step) => {
                        let original = self.store.request(view.run, step).await?;
                        let evidence: RequestContextEvidence = decode(
                            self,
                            view.run,
                            &original.provenance,
                            "request-provenance-schema",
                        )
                        .await?;
                        compaction_timing(&evidence).1
                    }
                    None => true,
                };
                compaction = CompactionLevel::Summary {
                    main,
                    adopt,
                    native,
                };
            } else {
                let options = self
                    .store
                    .compaction_options(
                        view.run,
                        &request.source_capture,
                        provenance.compaction_request.as_ref(),
                    )
                    .await?;
                let first_main = view
                    .current_attempt
                    .and_then(|id| view.attempts.get(&id))
                    .is_none_or(|attempt| {
                        baseline.as_ref().is_some_and(|baseline| {
                            baseline
                                .native
                                .as_ref()
                                .is_some_and(|native| native.continuation.is_some())
                                && baseline.checkpoint.summary_step_id == attempt.step
                        })
                    });
                let (prepare, adopt) = if first_main
                    && !matches!(view.spec.trigger, Trigger::CheckpointHandoff { .. })
                    && provenance
                        .model_context
                        .as_ref()
                        .is_some_and(|c| c.codex.is_some())
                {
                    (false, false)
                } else {
                    compaction_timing(provenance)
                };
                let mut can_prepare = true;
                let mut deferred: Option<(ProactiveDeferral, SummaryOrigin)> = None;
                let mut proactive_baseline = baseline
                    .as_ref()
                    .is_some_and(|baseline| baseline.summary_origin.is_some());
                if let Some((summary, original)) = view.proactive_summary_attempt() {
                    let origin = SummaryOrigin {
                        run: view.run,
                        attempt: summary,
                    };
                    let summary_request = self.store.request(view.run, original.step).await?;
                    let summary_provenance: RequestContextEvidence = decode(
                        self,
                        view.run,
                        &summary_request.provenance,
                        "request-provenance-schema",
                    )
                    .await?;
                    can_prepare = (original.closed.is_some() || original.interrupted.is_some())
                        && (original.admission.is_none()
                            || original.cleanup
                                == maka_plugin_core::operation::OperationCleanup::Confirmed);
                    let already_adopted = baseline.as_ref().is_some_and(|baseline| {
                        baseline.checkpoint.summary_step_id == original.step
                    });
                    proactive_baseline |= already_adopted;
                    if provenance.accepts_background_summary(&summary_provenance, &options) {
                        if original.closed.is_none() && original.interrupted.is_none() {
                            compaction = CompactionLevel::Pending {
                                attempt: summary,
                                adopt,
                            };
                        } else if !rejected.contains(&origin)
                            && usable_summary(original, &summary_provenance)?
                        {
                            compaction = if already_adopted {
                                CompactionLevel::Adopted { summary }
                            } else if original.cleanup
                                != maka_plugin_core::operation::OperationCleanup::Confirmed
                            {
                                CompactionLevel::Pending {
                                    attempt: summary,
                                    adopt,
                                }
                            } else {
                                CompactionLevel::Candidate { origin, adopt }
                            };
                        } else if can_prepare
                            && provenance.compaction_request.is_none()
                            && provenance.same_summary_route(
                                request,
                                &summary_request,
                                &summary_provenance,
                            )
                            && let Some(reason) = self
                                .proactive_deferral(
                                    view, request, provenance, &options, summary, original,
                                )
                                .await?
                        {
                            deferred = Some((reason, origin));
                        }
                    }
                }
                if compaction == CompactionLevel::None {
                    let adopted_origin = baseline
                        .as_ref()
                        .and_then(|baseline| baseline.summary_origin);
                    let candidate = match adopted_origin {
                        Some(origin) => Some(origin),
                        None if prepare || overflow => {
                            self.store.previous_proactive_summary(view).await?
                        }
                        None => None,
                    };
                    if let Some(origin) = candidate.filter(|origin| !rejected.contains(origin)) {
                        let original = self.store.model_attempt(origin.run, origin.attempt).await?;
                        let summary_request = self.store.request(origin.run, original.step).await?;
                        let previous: RequestContextEvidence = decode(
                            self,
                            origin.run,
                            &summary_request.provenance,
                            "request-provenance-schema",
                        )
                        .await?;
                        if provenance.accepts_background_summary(&previous, &options)
                            && usable_summary(&original, &previous)?
                        {
                            compaction = if adopted_origin.is_some() {
                                CompactionLevel::Adopted {
                                    summary: origin.attempt,
                                }
                            } else {
                                CompactionLevel::Candidate { origin, adopt }
                            };
                        }
                    }
                }
                if compaction == CompactionLevel::None
                    && let Some(summary) = request.compaction_recovery
                    && !rejected.contains(&SummaryOrigin {
                        run: view.run,
                        attempt: summary,
                    })
                {
                    let original = self.store.model_attempt(view.run, summary).await?;
                    let summary_request = self.store.request(view.run, original.step).await?;
                    if summary_request.accounting.purpose == ModelPurpose::Summary {
                        let summary_provenance: RequestContextEvidence = decode(
                            self,
                            view.run,
                            &summary_request.provenance,
                            "request-provenance-schema",
                        )
                        .await?;
                        if provenance.same_compaction_input(&summary_provenance)
                            && usable_summary(&original, &summary_provenance)?
                        {
                            if baseline.as_ref().is_some_and(|baseline| {
                                baseline.checkpoint.summary_step_id == original.step
                            }) {
                                compaction = CompactionLevel::Adopted { summary };
                            } else {
                                compaction = CompactionLevel::Candidate {
                                    origin: SummaryOrigin {
                                        run: view.run,
                                        attempt: summary,
                                    },
                                    adopt,
                                };
                            }
                        }
                    }
                }
                if compaction == CompactionLevel::None
                    && (!proactive_baseline
                        || (!prepare && !overflow)
                        || self.progress_since_checkpoint(view, provenance).await?)
                    && (request.compaction_recovery.is_none()
                        || self
                            .store
                            .compaction_progress(view.run, request.step)
                            .await?
                            .is_some())
                {
                    compaction = match deferred {
                        Some((reason, origin)) if prepare => CompactionLevel::Deferred {
                            reason,
                            origin,
                            adopt,
                        },
                        _ => CompactionLevel::Fresh {
                            prepare: prepare && can_prepare,
                            adopt,
                        },
                    };
                }
                handoff = options.resume_model;
            }
        }
        Ok(ModelLevel {
            handoff,
            codex: context
                .as_ref()
                .and_then(|c| c.model_context.as_ref())
                .is_some_and(|c| c.codex.is_some()),
            input,
            request,
            baseline,
            compaction,
            failure: None,
            fallback_available: false,
        })
    }

    async fn progress_since_checkpoint(
        &self,
        view: &RunView,
        provenance: &RequestContextEvidence,
    ) -> Result<bool, RunError> {
        let Some(attempt) = view
            .current_attempt
            .and_then(|id| view.attempts.get(&id))
            .filter(|attempt| {
                attempt.closed.as_ref().is_some_and(|closed| {
                    closed.outcome == Outcome::Success && closed.diagnostic.is_none()
                })
            })
        else {
            return Ok(false);
        };
        let request = self.store.request(view.run, attempt.step).await?;
        let previous: RequestContextEvidence = decode(
            self,
            view.run,
            &request.provenance,
            "request-provenance-schema",
        )
        .await?;
        Ok(request.accounting.purpose == ModelPurpose::Main
            && previous.previous_checkpoint_id == provenance.previous_checkpoint_id)
    }

    async fn attempt_failure(
        &self,
        run: RunId,
        attempt: &Attempt,
    ) -> Result<Option<ModelFailureProtocol>, RunError> {
        if let Some(reference) = &attempt.source_failure {
            Ok(Some(
                decode::<ModelFailureProtocol>(self, run, reference, "model-source-failure-schema")
                    .await?,
            ))
        } else if let Some(closed) = attempt
            .closed
            .as_ref()
            .filter(|closed| closed.outcome == Outcome::Error)
            && closed
                .protocol
                .get("failure")
                .is_some_and(|failure| !failure.is_null())
        {
            serde_json::from_value::<ModelFailureProtocol>(closed.protocol.clone())
                .map(Some)
                .map_err(|error| unsupported(format!("model-failure-schema: {error}")))
        } else {
            Ok(None)
        }
    }

    async fn request_compression(
        &self,
        run: RunId,
        request: &RequestSpec,
        provenance: &RequestContextEvidence,
    ) -> Result<Option<maka_agent_facts::model::request::RequestCompression>, RunError> {
        if let Some(compression) = provenance.request_compression {
            return Ok(Some(compression));
        }
        let bytes = self.store.content(run, request.request.clone()).await?;
        Ok(serde_json::from_slice::<RequestProviderCompression>(&bytes)
            .ok()
            .and_then(|parsed| parsed.provider.map(|provider| provider.request_compression)))
    }

    async fn proactive_deferral(
        &self,
        view: &RunView,
        main_request: &RequestSpec,
        main_provenance: &RequestContextEvidence,
        options: &CompactionOptions,
        summary_attempt_id: ModelAttemptId,
        summary_attempt: &Attempt,
    ) -> Result<Option<ProactiveDeferral>, RunError> {
        let failed = summary_attempt.source_failure.is_some()
            || summary_attempt
                .closed
                .as_ref()
                .is_some_and(|closed| closed.outcome == Outcome::Error);
        if !failed {
            return Ok(None);
        }
        let Some(protocol) = self.attempt_failure(view.run, summary_attempt).await? else {
            return Ok(Some(ProactiveDeferral::DeterministicFailure));
        };
        match classify_proactive_failure(&protocol.failure) {
            ProactiveFailureKind::NonFailure => Ok(None),
            ProactiveFailureKind::Deterministic => {
                Ok(Some(ProactiveDeferral::DeterministicFailure))
            }
            ProactiveFailureKind::EncodingRejected { encoding } => {
                let current_compression = self
                    .request_compression(view.run, main_request, main_provenance)
                    .await?;
                if current_compression
                    .is_none_or(|compression| compression_uses_encoding(compression, encoding))
                {
                    Ok(Some(ProactiveDeferral::DeterministicFailure))
                } else {
                    Ok(None)
                }
            }
            ProactiveFailureKind::Retryable { not_before } => {
                let allowed_retries = u64::from(view.spec.budget.retries);
                if allowed_retries == 0 {
                    return Ok(Some(ProactiveDeferral::RetryExhausted));
                }
                let stop_after = allowed_retries.saturating_add(1);
                let failed_attempts = self
                    .store
                    .count_matching_failed_proactive_summaries(
                        view.run,
                        summary_attempt_id,
                        main_request.step,
                        options.clone(),
                        stop_after,
                    )
                    .await?;
                if failed_attempts > allowed_retries {
                    Ok(Some(ProactiveDeferral::RetryExhausted))
                } else {
                    Ok(not_before.map(|not_before| ProactiveDeferral::RetryBackoff { not_before }))
                }
            }
        }
    }

    pub(super) async fn refresh_model_failure(
        &self,
        view: &RunView,
        level: &mut ModelLevel,
    ) -> Result<(), RunError> {
        let failure = match view
            .current_attempt
            .and_then(|id| view.attempts.get(&id))
            .filter(|attempt| {
                level
                    .request
                    .as_ref()
                    .is_some_and(|request| request.step == attempt.step)
            }) {
            Some(attempt) => self.attempt_failure(view.run, attempt).await?,
            None => None,
        };
        level.fallback_available = false;
        if let (Some(transport), Some(request)) = (
            failure
                .as_ref()
                .and_then(|failure| failure.transport.as_ref()),
            level.request.as_ref(),
        ) && transport.fallback
            == maka_agent_facts::model::retry_transport::FallbackAvailability::WarmIdlePrimary
            && transport.adapter.kind == maka_agent_facts::composition::SourceKind::ModelAdapter
        {
            let surface: maka_agent_facts::composition::CompositionSurface = decode(
                self,
                view.run,
                &request.composition.surface,
                "request-composition-surface-schema",
            )
            .await?;
            if surface
                .sources
                .iter()
                .any(|source| source == &transport.adapter)
            {
                let provenance: FrozenRouteEvidence = decode(
                    self,
                    view.run,
                    &request.provenance,
                    "model-route-evidence-schema",
                )
                .await?;
                level.fallback_available = provenance.route_identity == transport.route_identity;
            }
        }
        level.failure = failure;
        Ok(())
    }

    pub(super) async fn checkpoint_for_next_run(
        &self,
        view: &RunView,
    ) -> Result<Option<ContentBlob>, RunError> {
        if view.cancelled_by_risk
            || !view.compaction_frontier_is_closed()
            || !matches!(view.spec.backend, BackendSpec::Model { .. })
        {
            return Ok(None);
        }
        let Some(step) = view.current_step else {
            return Ok(None);
        };
        let Some(attempt) = self
            .store
            .ready_summary(view.run, step, view.current_attempt)
            .await?
        else {
            return Ok(None);
        };
        self.compaction_checkpoint(
            view,
            SummaryOrigin {
                run: view.run,
                attempt,
            },
        )
        .await?
        .as_ref()
        .map(ContentBlob::json)
        .transpose()
        .map_err(Into::into)
    }

    pub(super) async fn compaction_checkpoint(
        &self,
        view: &RunView,
        origin: SummaryOrigin,
    ) -> Result<Option<CompactedContext>, RunError> {
        let original = self.store.model_attempt(origin.run, origin.attempt).await?;
        if let Some(reference) = &view.baseline {
            let baseline: CompactedContext =
                decode(self, view.run, reference, "compacted-context-schema").await?;
            if baseline.checkpoint.summary_step_id == original.step {
                return Ok(None);
            }
        }
        let request = self.store.request(origin.run, original.step).await?;
        if request.accounting.purpose != ModelPurpose::Summary {
            return Err(unsupported("compaction-requires-summary-purpose"));
        }
        let closed = original
            .closed
            .as_ref()
            .ok_or_else(|| unsupported("summary-upstream-terminal-missing"))?;
        if closed.outcome != Outcome::Success {
            return Err(unsupported(format!(
                "summary-upstream-outcome-{:?}",
                closed.outcome
            )));
        }
        if closed.diagnostic.is_some() {
            return Err(unsupported("summary-upstream-diagnostic-present"));
        }
        let provenance: RequestContextEvidence = decode(
            self,
            origin.run,
            &request.provenance,
            "request-provenance-schema",
        )
        .await?;
        let protocol = ModelClosureProtocol::deserialize(&closed.protocol)
            .map_err(|error| unsupported(format!("summary-terminal-protocol: {error}")))?;
        match &protocol.summary {
            Some(SummaryResult::RejectedToolContent) => {
                return Err(RunError::CompactionFailed(
                    "summary_contains_tool_content".into(),
                ));
            }
            Some(SummaryResult::Incomplete) => {
                return Err(RunError::CompactionFailed(
                    "summary_has_invalid_finish_reason".into(),
                ));
            }
            Some(SummaryResult::ProviderEffectsUnknown { .. }) => {
                return Err(unsupported("summary-provider-effects-unknown"));
            }
            _ => {}
        }
        let native_operation = provenance
            .model_context
            .as_ref()
            .is_some_and(|context| context.operation == ModelOperation::CodexCompaction);
        let (summary, native) = if native_operation {
            if protocol.finish_reason != ModelFinishReason::Stop {
                return Err(RunError::CompactionFailed(
                    "summary_has_invalid_finish_reason".into(),
                ));
            }
            let item = protocol.compaction.ok_or_else(|| {
                RunError::CompactionFailed("native-compaction-material-missing".into())
            })?;
            let producer = provenance
                .model_context
                .as_ref()
                .and_then(|context| context.codex.as_ref())
                .ok_or_else(|| unsupported("native-compaction-producer-provenance-missing"))?
                .clone();
            let estimated_tokens = closed
                .usage
                .output_tokens
                .ok_or_else(|| unsupported("native-compaction-output-usage-missing"))?;
            (
                CheckpointContent::native(&item, estimated_tokens),
                Some(NativeCheckpoint {
                    item,
                    producer,
                    continuation: provenance.codex_preflight.map(|p| p.target),
                }),
            )
        } else {
            if protocol.compaction.is_some() {
                return Err(unsupported(
                    "native-compaction-operation-provenance-missing",
                ));
            }
            if protocol.finish_reason != ModelFinishReason::Stop {
                return Err(RunError::CompactionFailed(
                    "summary_has_invalid_finish_reason".into(),
                ));
            }
            let Some(SummaryResult::Text { summary: text }) = protocol.summary else {
                return Err(unsupported("summary-terminal-material-missing"));
            };
            if text.text.trim().is_empty() {
                return Err(RunError::CompactionFailed("summary_text_empty".into()));
            }
            (CheckpointContent::text(text), None)
        };
        let source: RequestSource = decode(
            self,
            origin.run,
            &request.source_capture,
            "request-source-schema",
        )
        .await?;
        let input: RunInput = decode(self, view.run, &view.spec.input, "run-input-schema").await?;
        let mode = if matches!(input, RunInput::ContextCompact { .. }) {
            CheckpointMode::Standalone
        } else if source.current_revision == 0 {
            CheckpointMode::PreTurn
        } else {
            let history = self
                .store
                .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
            match history
                .previous_page(&source.current, None, 1)
                .await?
                .items
                .last()
            {
                Some(anchor) => CheckpointMode::MidTurn {
                    anchor_event_id: anchor.recorded.id.to_string(),
                },
                None => CheckpointMode::PreTurn,
            }
        };
        let compacted = CompactedContext {
            memory_replay: request.memory_replay,
            summary_origin: (origin.run != view.run).then_some(origin),
            source_capture: request.source_capture,
            checkpoint: ContextCheckpoint {
                mode,
                covered_through: source.current.through_sequence,
                source_digest: request.source_digest,
                previous_checkpoint_id: provenance.previous_checkpoint_id,
                summary,
                summary_step_id: original.step,
            },
            native,
        };
        compacted.validate().map_err(unsupported)?;
        Ok(Some(compacted))
    }
}

fn usable_summary(
    attempt: &maka_agent_state::fold::Attempt,
    provenance: &RequestContextEvidence,
) -> Result<bool, RunError> {
    let Some(closed) = attempt
        .closed
        .as_ref()
        .filter(|closed| closed.outcome == Outcome::Success && closed.diagnostic.is_none())
    else {
        return Ok(false);
    };
    let protocol = ModelClosureProtocol::deserialize(&closed.protocol)
        .map_err(|error| unsupported(format!("summary-terminal-protocol: {error}")))?;
    let native = provenance
        .model_context
        .as_ref()
        .is_some_and(|context| context.operation == ModelOperation::CodexCompaction);
    Ok(protocol.finish_reason == ModelFinishReason::Stop
        && if native {
            protocol.compaction.is_some()
        } else {
            matches!(protocol.summary, Some(SummaryResult::Text { summary }) if !summary.text.trim().is_empty())
        })
}

async fn decode<T: DeserializeOwned>(
    engine: &Engine,
    run: RunId,
    reference: &ContentRef,
    protocol: &str,
) -> Result<T, RunError> {
    let bytes = engine.store.content(run, reference.clone()).await?;
    serde_json::from_slice(&bytes).map_err(|error| unsupported(format!("{protocol}: {error}")))
}

fn unsupported(reason: impl Into<String>) -> RunError {
    RunError::from(BlockerKind::UnsupportedProtocol {
        protocol: reason.into(),
        version: 1,
    })
}
