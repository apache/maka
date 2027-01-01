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

//! The only next-action policy. State folds facts; Native executes capabilities.
use crate::ports::Preparation;
use maka_agent_facts::operation::RecordedReceipt;
use maka_agent_facts::tool_call::ToolRejection;
use maka_agent_facts::{
    cells::{CellId, CellOwner, CellStatus},
    context::{ModelClosureProtocol, SummaryOrigin, SummaryResult},
    durable::*,
    external_publication::{
        ExternalPublicationBlocker, ExternalPublicationKey, ExternalPublicationOutcome,
    },
};
use maka_agent_state::fold::RunView;
use maka_plugin_core::operation::{OperationOutcome, Receipt};
use serde::Deserialize;
use std::collections::BTreeSet;

#[cfg(test)]
mod invariants;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum WorkKey {
    Prepare,
    PrepareProactiveSummary,
    CancelModel(ModelAttemptId),
    External,
    Publication(ExternalPublicationId),
    Cell(CellId),
    Model(ModelAttemptId),
    Assess(ModelAttemptId),
    Tool(ToolKey),
    Dispatch(ToolKey),
}
pub(crate) struct ModelLevel {
    pub handoff: Option<maka_agent_facts::configuration::ModelSelection>,
    pub input: maka_agent_facts::input::RunInput,
    pub request: Option<RequestSpec>,
    pub baseline: Option<maka_agent_facts::context::CompactedContext>,
    pub compaction: CompactionLevel,
    pub failure: Option<maka_agent_facts::context::ModelFailureProtocol>,
    pub fallback_availability: maka_agent_facts::model::retry_transport::FallbackAvailability,
    pub codex: bool,
}
pub(crate) enum CleanupAction {
    Done,
    Wait(UnixMillis),
    Observe,
}
pub(crate) fn cleanup_next(
    view: &maka_agent_state::CleanupFrontier,
    now: UnixMillis,
) -> CleanupAction {
    if view.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed {
        return CleanupAction::Done;
    }
    match view.not_before {
        Some(at) if at > now => CleanupAction::Wait(at),
        _ => CleanupAction::Observe,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProactiveDeferral {
    DeterministicFailure,
    RetryBackoff { not_before: UnixMillis },
    RetryExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactionLevel {
    None,
    Fresh {
        prepare: bool,
        adopt: bool,
    },
    Deferred {
        reason: ProactiveDeferral,
        origin: SummaryOrigin,
        adopt: bool,
    },
    Pending {
        attempt: ModelAttemptId,
        adopt: bool,
    },
    Summary {
        main: Option<StepId>,
        adopt: bool,
        native: bool,
    },
    Candidate {
        origin: SummaryOrigin,
        adopt: bool,
    },
    Adopted {
        summary: ModelAttemptId,
    },
}

fn closure_protocol(
    closed: &maka_agent_state::fold::ModelClosure,
) -> Result<ModelClosureProtocol, Box<BlockerKind>> {
    ModelClosureProtocol::deserialize(&closed.protocol).map_err(|error| {
        Box::new(BlockerKind::UnsupportedProtocol {
            protocol: format!("model-closure: {error}"),
            version: 1,
        })
    })
}

const OUTPUT_LIMIT_TOOL_REJECTION: &str = "your output reached the output length limit, so the arguments of this tool call may be cut off. The call was not run. Retry with smaller calls, for example by splitting a large write into several edits";
/// A Run keeps going after this many outputs cut off at the length limit; the
/// next one ends it, so a reply that never fits cannot loop forever.
const MAX_OUTPUT_LIMIT_CONTINUATIONS: u32 = 3;
pub(crate) const OUTPUT_LIMIT_DIAGNOSTIC: &str = "The model's output reached its length limit again after being asked to continue, so the turn stopped. Ask for a shorter answer or smaller steps.";

/// Whether this Run's main-model outputs ended at the output length limit more
/// often than it continues them.
pub(crate) fn output_limit_exhausted(view: &RunView) -> bool {
    view.output_limit_continuations > MAX_OUTPUT_LIMIT_CONTINUATIONS
}

pub(crate) fn tool_incomplete(
    view: &RunView,
    attempt: ModelAttemptId,
) -> Result<bool, Box<BlockerKind>> {
    let closed = view
        .attempts
        .get(&attempt)
        .and_then(|attempt| attempt.closed.as_ref())
        .filter(|closed| {
            closed.diagnostic.is_none()
                && closed.outcome == maka_agent_facts::accounting::Outcome::Success
        });
    match closed {
        Some(closed) => Ok(closure_protocol(closed)?.finish_reason
            == maka_agent_facts::model::ModelFinishReason::Length),
        None => Ok(false),
    }
}

fn summary_effects(view: &RunView) -> Option<Action> {
    if view.cancelled_by_risk {
        return None;
    }
    [view.current_attempt, view.proactive_summary]
        .into_iter()
        .flatten()
        .find_map(|id| summary_effects_for(view, id))
}

fn summary_effects_for(view: &RunView, id: ModelAttemptId) -> Option<Action> {
    let closed = view.attempts.get(&id)?.closed.as_ref()?;
    if closed
        .protocol
        .get("summary")
        .is_none_or(serde_json::Value::is_null)
    {
        return None;
    }
    let protocol = match closure_protocol(closed) {
        Ok(protocol) => protocol,
        Err(reason) => {
            return Some(
                if view
                    .blockers
                    .values()
                    .any(|blocker| blocker.reason == *reason && active(blocker))
                {
                    Action::Idle
                } else {
                    Action::Block(*reason)
                },
            );
        }
    };
    let Some(SummaryResult::ProviderEffectsUnknown { calls }) = protocol.summary else {
        return None;
    };
    for call in calls {
        let reason = BlockerKind::ProviderEffectUnknown { attempt: id, call };
        if !view
            .blockers
            .values()
            .any(|blocker| blocker.reason == reason)
        {
            return Some(Action::Block(reason));
        }
    }
    Some(Action::Idle)
}
#[derive(Default)]
pub(crate) struct Live {
    pub work: BTreeSet<WorkKey>,
    pub preparation_failure: Option<String>,
    pub prepared_prompt: Option<PreparedStepPrompt>,
    pub proactive_preparation_failed: bool,
    pub rejected_summaries: Vec<SummaryOrigin>,
    /// At most one read per physical activation. Further observations are due waits.
    pub observed: BTreeSet<ToolKey>,
    pub looked_up: BTreeSet<ToolKey>,
    pub models_observed: BTreeSet<ModelAttemptId>,
    pub models_cancelled: BTreeSet<ModelAttemptId>,
    pub external_observed: bool,
    pub cells_observed: BTreeSet<CellId>,
    pub stop_request: Option<FactId>,
    pub publication_prepared: BTreeSet<ExternalPublicationId>,
    pub publication_looked_up: BTreeSet<ExternalPublicationKey>,
    pub publication_observed: BTreeSet<ExternalPublicationKey>,
    /// Local calls whose dispatch recorded an unknown return in this activation.
    pub ended_unknown: BTreeSet<ToolKey>,
}
pub(crate) struct PreparedStepPrompt {
    pub step: StepId,
    pub request: ContentRef,
    pub prompt: Box<crate::prepared_prompt::PreparedPrompt>,
}
pub(crate) enum Action {
    Prepare(Preparation),
    PrepareProactiveSummary,
    ObserveCell(CellId),
    AcceptCellFinal(CellId),
    ReportCellInterruption(CellId),
    Compact(ModelAttemptId),
    AdoptCandidate(SummaryOrigin),
    PreparePublication(ExternalPublicationId),
    ValidatePublication(ExternalPublicationKey),
    LookupPublication(ExternalPublicationKey),
    ObservePublication(
        ExternalPublicationKey,
        maka_plugin_core::operation::RecoveryRef,
    ),
    AbandonPublication(ExternalPublicationId),
    PrepareExternal(ExternalTaskId),
    StartExternal(ExternalTaskId),
    ObserveExternal(ExternalTaskId, ContentRef),
    Attempt(StepId),
    Start(ModelAttemptId),
    Assess(ModelAttemptId),
    ObserveModel(ModelAttemptId, ContentRef),
    Interrupt(ModelAttemptId, String),
    CancelModel(ModelAttemptId),
    Decide(ToolKey),
    Lookup(ToolKey),
    Observe(ToolKey),
    Reject(ToolKey, ToolRejection),
    Accept(ToolKey, AcceptedResult),
    ChargeRetry(
        ModelAttemptId,
        maka_agent_facts::model::retry_transport::RetryTransportPhase,
    ),
    SelectTransport(
        ModelAttemptId,
        maka_agent_facts::model::retry_transport::RetryTransportPhase,
    ),
    Block(BlockerKind),
    Wait(WaitReason, Option<UnixMillis>),
    Satisfy(WaitId),
    CancelWait(WaitId),
    Terminate(Terminal),
    Idle,
}
fn waiting(view: &RunView, reason: &WaitReason, due: Option<UnixMillis>, now: UnixMillis) -> bool {
    view.waits.values().any(|wait| {
        wait.reason == *reason
            && wait.satisfied.is_none()
            && wait.cancelled.is_none()
            && match (wait.due_at, due) {
                (None, None) => true,
                (Some(old), Some(_)) => old > now,
                _ => false,
            }
    })
}
pub(crate) fn wait(
    view: &RunView,
    reason: WaitReason,
    due: Option<UnixMillis>,
    now: UnixMillis,
) -> Action {
    if waiting(view, &reason, due, now) {
        Action::Idle
    } else {
        Action::Wait(reason, due)
    }
}

fn wait_proactive_summary(view: &RunView, attempt: ModelAttemptId, now: UnixMillis) -> Action {
    let summary = &view.attempts[&attempt];
    if summary.admission.is_some()
        && summary.cleanup != maka_plugin_core::operation::OperationCleanup::Confirmed
    {
        wait(view, WaitReason::Model { attempt }, None, now)
    } else {
        Action::Idle
    }
}
fn recovered_cell(view: &RunView, tool: &maka_agent_state::fold::Tool) -> Option<CellId> {
    if tool.accepted.is_some()
        || tool.local_returned.as_ref().is_some_and(|result| {
            result.settlement != maka_agent_facts::tool_call::ToolSettlement::Unknown
        })
    {
        return None;
    }
    let cell = view.original_cell(tool)?;
    (!cell.has_unsettled_effects() || (view.stopped && cell.settled_for_cancellation()))
        .then_some(cell.id)
}

pub(crate) fn recovery_action(view: &RunView, live: &Live) -> Option<Action> {
    let observe_tool = |tool: &ToolKey| {
        let key = maka_agent_state::fold::tool_key(tool);
        if !live.observed.contains(tool)
            && view.tools.get(&key).is_some_and(|t| t.original.is_some())
        {
            Some(Action::Observe(tool.clone()))
        } else {
            None
        }
    };
    view.recovery_failures().find_map(|reason| match reason {
        BlockerKind::OriginalAdmissionUnknown { tool } => {
            let parent = view.tools.get(&maka_agent_state::fold::tool_key(tool))?;
            if let Some(cell) = recovered_cell(view, parent) {
                Some(Action::Accept(
                    tool.clone(),
                    AcceptedResult::CellRecovered { cell },
                ))
            } else if let Some(cell) = view.original_cell(parent) {
                (cell.has_unsettled_effects()
                    && !cell.settled_for_cancellation()
                    && !live.cells_observed.contains(&cell.id))
                .then_some(Action::ObserveCell(cell.id))
            } else {
                (!live.looked_up.contains(tool)).then(|| Action::Lookup(tool.clone()))
            }
        }
        // A later observation may confirm that the call ended after all.
        BlockerKind::OperationUnknown { tool, .. } => observe_tool(tool).or_else(|| {
            unknown_outcome(
                view,
                live,
                view.tools.get(&maka_agent_state::fold::tool_key(tool))?,
            )
        }),
        BlockerKind::ToolCleanupUnconfirmed { tool, .. } => observe_tool(tool),
        BlockerKind::CleanupUnconfirmed { reference } => view
            .tools
            .values()
            .find(|tool| tool.original.as_ref() == Some(reference))
            .and_then(|tool| observe_tool(&tool.key)),
        BlockerKind::CodeCellRecoveryUnavailable { cell } => {
            let cell = view.recovery_cell(cell)?;
            (cell.has_unsettled_effects()
                && !cell.settled_for_cancellation()
                && !live.cells_observed.contains(&cell.id))
            .then_some(Action::ObserveCell(cell.id))
        }
        BlockerKind::ExternalPublicationItem { key, .. } => {
            let publication = view.external.as_ref()?.publication.as_ref()?;
            let item = publication
                .items
                .get(&key.index)
                .filter(|item| item.key == *key)?;
            if item.settled() {
                None
            } else if let Some(reference) = &item.original {
                (!live.publication_observed.contains(key))
                    .then(|| Action::ObservePublication(*key, reference.clone()))
            } else {
                (!live.publication_looked_up.contains(key) && !item.known())
                    .then_some(Action::LookupPublication(*key))
            }
        }
        BlockerKind::ExternalTaskUnobservable { descriptor } if !live.external_observed => view
            .external
            .as_ref()
            .map(|task| Action::ObserveExternal(task.task, descriptor.clone())),
        _ => None,
    })
}
/// A call that ended without a known result goes back to the model, which
/// decides what to check next; it is never run again. A Host operation has
/// ended once its cleanup is confirmed. A local return is ambiguous on its own
/// (a failed Cell wait records one too), so only this activation's dispatch
/// proves that a local call ended; after a restart the call keeps its recovery.
fn unknown_outcome(
    view: &RunView,
    live: &Live,
    tool: &maka_agent_state::fold::Tool,
) -> Option<Action> {
    if view.cancelled_by_risk
        || tool.accepted.is_some()
        || tool.call.provider_executed
        || live.tool_busy(&tool.key)
    {
        return None;
    }
    let ended = match &tool.original {
        Some(_) => matches!(
            &tool.receipt,
            Some(Receipt::Recorded {
                outcome: OperationOutcome::Unknown { .. },
                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
            })
        ),
        None => live.ended_unknown.contains(&tool.key),
    };
    ended.then(|| Action::Accept(tool.key.clone(), AcceptedResult::OutcomeUnknown))
}
fn unresolved(view: &RunView) -> bool {
    view.blockers
        .values()
        .any(|blocker| blocker.decision.is_none() && blocker.resolved_by.is_none())
}
fn active(blocker: &maka_agent_state::fold::Blocker) -> bool {
    blocker.decision.is_none() && blocker.resolved_by.is_none()
}
fn known(receipt: &Option<RecordedReceipt>) -> bool {
    matches!(
        receipt,
        Some(Receipt::Recorded {
            outcome: OperationOutcome::Returned { .. } | OperationOutcome::NotExecuted { .. },
            ..
        })
    )
}
fn cell_context_recovered(tool: &maka_agent_state::fold::Tool) -> bool {
    tool.accepted
        .as_ref()
        .is_some_and(|accepted| matches!(accepted.outcome, AcceptedResult::CellRecovered { .. }))
}

fn outcome(tool: &maka_agent_state::fold::Tool) -> Option<AcceptedResult> {
    if let Some(local) = tool
        .local_returned
        .as_ref()
        .filter(|local| local.settlement != maka_agent_facts::tool_call::ToolSettlement::Unknown)
    {
        return Some(if local.is_error {
            AcceptedResult::Failed
        } else {
            AcceptedResult::Succeeded
        });
    }
    if let Some(provider) = &tool.provider_result {
        return Some(if provider.is_error {
            AcceptedResult::Failed
        } else {
            AcceptedResult::Succeeded
        });
    }
    // A successful Host operation can return a normalized tool error.
    match &tool.receipt {
        Some(Receipt::Recorded {
            outcome: OperationOutcome::Returned { result },
            ..
        }) => Some(
            if tool
                .host_returned
                .as_ref()
                .map_or_else(|| result.is_error(), |returned| returned.is_error)
            {
                AcceptedResult::Failed
            } else {
                AcceptedResult::Succeeded
            },
        ),
        Some(Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            ..
        }) => Some(AcceptedResult::Rejected),
        _ if tool.prohibited_before_host.is_some()
            || matches!(tool.decision, Some(ToolDecision::Rejected { .. })) =>
        {
            Some(AcceptedResult::Rejected)
        }
        _ => None,
    }
}
impl Live {
    fn cell_unobserved(&self, id: CellId) -> bool {
        !self.cells_observed.contains(&id) && !self.work.contains(&WorkKey::Cell(id))
    }

    pub(crate) fn tool_busy(&self, key: &ToolKey) -> bool {
        self.work.contains(&WorkKey::Tool(key.clone()))
            || self.work.contains(&WorkKey::Dispatch(key.clone()))
    }

    pub(crate) fn recovering_tools(&self, view: &RunView) -> bool {
        view.tools.values().any(|tool| {
            tool.admitted
                && !tool.outcome_unknown_accepted()
                && !cell_context_recovered(tool)
                && (if tool.original.is_some() {
                    !known(&tool.receipt)
                } else {
                    outcome(tool).is_none()
                })
                && (tool.receipt.is_some()
                    || tool.local_returned.is_some()
                    || !self.work.contains(&WorkKey::Dispatch(tool.key.clone())))
        })
    }

    pub(crate) fn only_cleanup(&self, view: &RunView) -> bool {
        self.work.iter().all(|key| match key {
            WorkKey::Model(id) => view.attempts.get(id).is_some_and(|a| a.closed.is_some()),
            WorkKey::External => view
                .external
                .as_ref()
                .is_some_and(|task| task.closed.is_some()),
            WorkKey::Tool(key) | WorkKey::Dispatch(key) => view
                .tools
                .get(&maka_agent_state::fold::tool_key(key))
                .is_some_and(|tool| tool.accepted.is_some() && outcome(tool).is_some()),
            WorkKey::Cell(id) => view
                .cells
                .get(id)
                .is_some_and(|cell| !matches!(cell.status, CellStatus::Running)),
            WorkKey::Publication(id) => view
                .external
                .as_ref()
                .and_then(|task| task.publication.as_ref())
                .is_some_and(|publication| {
                    publication.id == *id
                        && (publication.applied()
                            || (!publication.items.is_empty()
                                && publication.items.values().all(|item| item.known())))
                }),
            WorkKey::Prepare
            | WorkKey::PrepareProactiveSummary
            | WorkKey::CancelModel(_)
            | WorkKey::Assess(_) => false,
        })
    }
}
fn cell_acknowledged(view: &RunView, reason: &BlockerKind) -> bool {
    view.cancelled_by_risk
        || view.blockers.values().any(|b| {
            b.decision
                .as_ref()
                .is_some_and(|d| matches!(d.scope, RiskActionScope::RunCancellation))
                || (&b.reason == reason && b.decision.is_some())
        })
}

pub(crate) fn after_recovery_failure(view: &RunView, live: &Live, fenced: bool) -> Action {
    for cell in view.cells.values() {
        if !matches!(cell.owner, CellOwner::External { run, .. } if run == view.run) {
            continue;
        }
        if !fenced
            && matches!(
                cell.status,
                CellStatus::Completed {
                    accepted: false,
                    ..
                }
            )
            && !cell.has_unsettled_effects()
        {
            return Action::AcceptCellFinal(cell.id);
        }
        if matches!(cell.status, CellStatus::Running)
            && live.cell_unobserved(cell.id)
            && !(fenced
                && cell_acknowledged(
                    view,
                    &BlockerKind::CodeCellRecoveryUnavailable {
                        cell: cell.id.to_string(),
                    },
                ))
        {
            return Action::ObserveCell(cell.id);
        }
    }
    Action::Terminate(Terminal::Failed)
}

fn wait_targets_cell(tool: &maka_agent_state::fold::Tool, cell: CellId) -> bool {
    tool.call.name == "wait"
        && tool
            .call
            .input
            .as_json()
            .and_then(|input| input.get("cell_id"))
            .and_then(|value| value.as_str())
            .and_then(|id| id.parse::<uuid::Uuid>().ok())
            .and_then(|id| CellId::try_from(id).ok())
            == Some(cell)
}

fn cell_action(view: &RunView, live: &Live, fenced: bool) -> Option<Action> {
    for cell in view.cells.values() {
        let running = matches!(cell.status, CellStatus::Running);
        let reason = BlockerKind::CodeCellRecoveryUnavailable {
            cell: cell.id.as_uuid().to_string(),
        };
        let acknowledged = cell_acknowledged(view, &reason);
        if running && !(fenced && acknowledged) && live.cell_unobserved(cell.id) {
            return Some(Action::ObserveCell(cell.id));
        }
        if running && live.work.contains(&WorkKey::Cell(cell.id)) {
            return Some(Action::Idle);
        }
        if fenced && running && !acknowledged && cell.vm_uncertainty.is_none() {
            return Some(Action::Idle);
        }
        let interrupted = matches!(cell.status, CellStatus::Interrupted { .. });
        let unknown = cell.vm_uncertainty.is_some()
            || cell.children.values().any(|child| {
                child.local_result.as_ref().is_some_and(|r| {
                    r.settlement == maka_agent_facts::tool_call::ToolSettlement::Unknown
                }) || matches!(
                    child.reply.as_ref().map(|r| &r.receipt),
                    Some(
                        Receipt::NotRecorded
                            | Receipt::Unavailable { .. }
                            | Receipt::Recorded {
                                outcome: OperationOutcome::Unknown { .. },
                                ..
                            }
                    )
                )
            })
            || (interrupted && cell.children.values().any(|child| !child.known()));
        let blocked = (cell.blocks_effect_admission()
            || unknown
            || (fenced && cell.children.values().any(|child| !child.known())))
            && !(view.stopped && cell.settled_for_cancellation());
        if blocked && !acknowledged {
            return Some(
                if view
                    .blockers
                    .values()
                    .any(|b| b.reason == reason && active(b))
                {
                    Action::Idle
                } else {
                    Action::Block(reason)
                },
            );
        }
        let synchronous_pending = match &cell.owner {
            CellOwner::Agent { link, .. } => view.tools.values().any(|tool| {
                tool.key.attempt == link.attempt
                    && (live.tool_busy(&tool.key)
                        || (tool.accepted.is_none() && tool.local_returned.is_some()))
            }),
            CellOwner::Standalone { .. } | CellOwner::External { .. } => false,
        };
        let wait_pending = !view.stopped
            && view.tools.values().any(|tool| {
                wait_targets_cell(tool, cell.id)
                    && tool.accepted.is_none()
                    && !tool.call.provider_executed
                    && (live.tool_busy(&tool.key)
                        || tool.local_returned.as_ref().is_some_and(|local| {
                            local.settlement != maka_agent_facts::tool_call::ToolSettlement::Unknown
                        })
                        || (!tool.admitted
                            && !unresolved(view)
                            && view.attempts.get(&tool.key.attempt).is_none_or(|attempt| {
                                (attempt.interrupted.is_none() && attempt.source_failure.is_none())
                                    || attempt.recovery.is_some()
                            })))
            });
        if !fenced && !synchronous_pending && !wait_pending {
            if matches!(
                cell.status,
                CellStatus::Completed {
                    accepted: false,
                    ..
                }
            ) {
                return Some(Action::AcceptCellFinal(cell.id));
            }
            if interrupted
                && matches!(cell.owner, CellOwner::Agent { .. })
                && cell.children.values().all(|child| child.known())
                && cell.final_notification.is_none()
            {
                return Some(Action::ReportCellInterruption(cell.id));
            }
        }
    }
    None
}
fn publication_action(view: &RunView, live: &Live, stopped: bool) -> Option<Action> {
    let publication = view.external.as_ref()?.publication.as_ref()?;
    if view.cancelled_by_risk || publication.applied() {
        return None;
    }
    let blocked = |reason: BlockerKind| {
        if view
            .blockers
            .values()
            .any(|b| b.reason == reason && active(b))
        {
            Action::Idle
        } else {
            Action::Block(reason)
        }
    };
    let busy = live.work.contains(&WorkKey::Publication(publication.id));
    for item in publication.items.values() {
        if item.known() {
            continue;
        }
        if busy {
            return Some(Action::Idle);
        }
        if let Some(reference) = &item.original {
            if !live.publication_observed.contains(&item.key) {
                return Some(Action::ObservePublication(item.key, reference.clone()));
            }
        } else if !live.publication_looked_up.contains(&item.key) {
            return Some(Action::LookupPublication(item.key));
        }
        return Some(blocked(BlockerKind::ExternalPublicationItem {
            key: item.key,
            reason: ExternalPublicationBlocker::Unknown,
        }));
    }
    if stopped {
        return (!publication.abandoned).then_some(Action::AbandonPublication(publication.id));
    }
    if publication.abandoned {
        return None;
    }
    for item in publication.items.values() {
        let reason = match item.outcome {
            Some(ExternalPublicationOutcome::Conflict) => {
                Some(ExternalPublicationBlocker::Conflict)
            }
            Some(ExternalPublicationOutcome::Unsupported) => {
                Some(ExternalPublicationBlocker::Unsupported)
            }
            Some(
                ExternalPublicationOutcome::Failed
                | ExternalPublicationOutcome::NotExecuted
                | ExternalPublicationOutcome::Prevented,
            ) => Some(ExternalPublicationBlocker::Failed),
            Some(ExternalPublicationOutcome::NotAttempted) => {
                Some(ExternalPublicationBlocker::NotAttempted)
            }
            _ => None,
        };
        if let Some(reason) = reason {
            return Some(blocked(BlockerKind::ExternalPublicationItem {
                key: item.key,
                reason,
            }));
        }
        if item.known() && item.cleanup != maka_plugin_core::operation::OperationCleanup::Confirmed
        {
            if busy {
                return Some(Action::Idle);
            }
            if let Some(reference) = &item.original
                && !live.publication_observed.contains(&item.key)
            {
                return Some(Action::ObservePublication(item.key, reference.clone()));
            }
            return Some(blocked(BlockerKind::ExternalPublicationItem {
                key: item.key,
                reason: ExternalPublicationBlocker::CleanupUnconfirmed,
            }));
        }
    }
    if busy {
        return Some(Action::Idle);
    }
    if publication.manifest.is_none() {
        if !live.publication_prepared.contains(&publication.id) {
            return Some(Action::PreparePublication(publication.id));
        }
        return Some(Action::Idle);
    }
    if unresolved(view) {
        return None;
    }
    if publication
        .item_count
        .is_some_and(|count| publication.settled < count)
    {
        return Some(Action::ValidatePublication(ExternalPublicationKey {
            publication: publication.id,
            index: publication.settled,
        }));
    }
    None
}
pub(crate) fn budget_exhausted(view: &RunView) -> bool {
    view.spec
        .budget
        .tokens
        .is_some_and(|limit| view.tokens >= limit)
}

// Only the canonical final reply may settle at the limit; next() still requires cleanup ACKs.
pub(crate) fn complete_at_budget(view: &RunView, request: &RequestSpec, now: UnixMillis) -> bool {
    budget_exhausted(view) && final_model_response(view, request, now)
}

pub(crate) fn final_model_response(view: &RunView, request: &RequestSpec, now: UnixMillis) -> bool {
    final_reply(view, request, now)
        && !view.waits.values().any(|wait| {
            wait.satisfied.is_none()
                && wait.cancelled.is_none()
                && matches!(wait.reason, WaitReason::Child { .. })
        })
}

pub(crate) fn model_settlement_action(
    view: &RunView,
    request: &RequestSpec,
    now: UnixMillis,
) -> Option<Action> {
    let final_response = final_model_response(view, request, now);
    if final_response || (budget_exhausted(view) && final_reply(view, request, now)) {
        Some(next(view, &Live::default(), now, None, final_response))
    } else {
        None
    }
}

fn needs_required_tool_fallback(
    attempt: &maka_agent_state::fold::Attempt,
    request: &RequestSpec,
    protocol: &maka_agent_facts::context::ModelClosureProtocol,
) -> bool {
    !attempt.has_tools
        && protocol.finish_reason == maka_agent_facts::model::ModelFinishReason::Stop
        && request.required_tool_choice
        && request.required_tool_fallback_of.is_none()
}

fn final_reply(view: &RunView, request: &RequestSpec, now: UnixMillis) -> bool {
    if view.stopped
        || view.cancelled_by_risk
        || view.spec.budget.deadline.is_some_and(|at| now >= at)
        || !matches!(view.spec.backend, BackendSpec::Model { .. })
        || matches!(view.spec.trigger, Trigger::ContextCompact)
        || !view.replans.is_empty()
        || view.blockers.values().any(|blocker| {
            active(blocker)
                && !matches!(
                    &blocker.reason,
                    BlockerKind::CurrentAuthorityUnavailable { .. }
                )
        })
        || view.current_step != Some(request.step)
        || request.accounting.purpose != maka_agent_facts::context::ModelPurpose::Main
        || view.tools.values().any(|tool| tool.accepted.is_none())
        || view
            .cells
            .values()
            .any(|cell| cell.pending() || !cell.notifications.is_empty())
    {
        return false;
    }
    let Some(id) = view.current_attempt else {
        return false;
    };
    let Some(attempt) = view.attempts.get(&id) else {
        return false;
    };
    attempt.step == request.step
        && attempt.admission.is_some()
        && attempt.closed.as_ref().is_some_and(|closed| {
            closed.outcome == maka_agent_facts::accounting::Outcome::Success
                && closed.diagnostic.is_none()
                && matches!(closure_protocol(closed), Ok(protocol)
                    if protocol.finish_reason == maka_agent_facts::model::ModelFinishReason::Stop
                        && !needs_required_tool_fallback(attempt, request, &protocol))
        })
}

pub(crate) fn next(
    view: &RunView,
    live: &Live,
    now: UnixMillis,
    model: Option<&ModelLevel>,
    complete_at_budget: bool,
) -> Action {
    let action = next_action(view, live, now, model, complete_at_budget);
    let handing_off = matches!(action, Action::Compact(_) | Action::AdoptCandidate(_))
        && model.is_some_and(|m| m.handoff.is_some());
    if !(handing_off || matches!(action, Action::Terminate(Terminal::Completed))) {
        return action;
    }
    if live
        .work
        .iter()
        .any(|work| matches!(work, WorkKey::CancelModel(_)))
    {
        return Action::Idle;
    }
    if let Some((attempt, original)) = view.attempts.iter().find(|(id, attempt)| {
        attempt.admission.is_some()
            && attempt.cleanup != maka_plugin_core::operation::OperationCleanup::Confirmed
            && (Some(**id) != view.proactive_summary
                || (matches!(action, Action::Terminate(Terminal::Completed))
                    && (view.finish_requested() || complete_at_budget)
                    && (attempt.closed.is_some() || attempt.interrupted.is_some())))
    }) {
        if original.closed.is_none() && original.interrupted.is_none() {
            return Action::Idle;
        }
        return wait(view, WaitReason::Model { attempt: *attempt }, None, now);
    }
    if let Some(cell) = view
        .cells
        .values()
        .find(|cell| !cell.physical_cleanup_confirmed())
    {
        return wait(view, WaitReason::Cell { cell: cell.id }, None, now);
    }
    if let Some(tool) = view.tools.values().find(|tool| {
        tool.original.is_some()
            && !matches!(
                &tool.receipt,
                Some(Receipt::Recorded {
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                    ..
                })
            )
    }) {
        if !live.observed.contains(&tool.key) && !live.tool_busy(&tool.key) {
            return Action::Observe(tool.key.clone());
        }
        return wait(
            view,
            WaitReason::Operation {
                tool: tool.key.clone(),
            },
            None,
            now,
        );
    }
    action
}

fn fence_state(view: &RunView, now: UnixMillis, complete_at_budget: bool) -> (bool, bool, bool) {
    let deadline = view.spec.budget.deadline.is_some_and(|at| now >= at);
    let exhausted = budget_exhausted(view);
    let finish = view.finish_requested() || complete_at_budget;
    let interrupted_fence =
        view.stopped || view.cancelled_by_risk || deadline || (exhausted && !complete_at_budget);
    let fenced = interrupted_fence || finish;
    (finish, interrupted_fence, fenced)
}

pub(crate) fn interruption_fenced(view: &RunView, at: UnixMillis) -> bool {
    let (_, interrupted, _) = fence_state(view, at, false);
    interrupted
}

/// Additional plain tool acceptances eligible to batch behind `first` in the
/// same `Action::Accept` publish. Restricted to the normal non-recovery,
/// non-fenced path, and stops (`break`) at the first following unaccepted tool
/// in `view.tools` order that is unsettled or needs a different action so
/// acceptances never reorder past `Observe`, `Block`, `CellRecovered`, or
/// other pending work.
pub(crate) fn batch_accept_siblings(
    view: &RunView,
    live: &Live,
    now: UnixMillis,
    complete_at_budget: bool,
    first: &ToolKey,
    first_outcome: &AcceptedResult,
) -> Vec<(ToolKey, AcceptedResult)> {
    if !matches!(
        first_outcome,
        AcceptedResult::Succeeded | AcceptedResult::Failed | AcceptedResult::Rejected
    ) || view.recovery_failure().is_some()
        || view.terminal.is_some()
        || matches!(view.spec.backend, BackendSpec::Historical {})
    {
        return Vec::new();
    }
    let (_, _, fenced) = fence_state(view, now, complete_at_budget);
    if fenced {
        return Vec::new();
    }
    let first_id = maka_agent_state::fold::tool_key(first);
    let mut after_first = false;
    let mut siblings = Vec::new();
    for (k, tool) in &view.tools {
        if !after_first {
            if k == &first_id {
                after_first = true;
            }
            continue;
        }
        if tool.accepted.is_some() {
            continue;
        }
        if live.tool_busy(&tool.key)
            || tool.outcome_unknown_accepted()
            || view.provider_outcome_unknown(tool)
            || recovered_cell(view, tool).is_some()
        {
            break;
        }
        let Some(next_outcome) = outcome(tool) else {
            break;
        };
        if matches!(next_outcome, AcceptedResult::CellRecovered { .. }) {
            break;
        }
        siblings.push((tool.key.clone(), next_outcome));
    }
    siblings
}

fn next_action(
    view: &RunView,
    live: &Live,
    now: UnixMillis,
    model: Option<&ModelLevel>,
    complete_at_budget: bool,
) -> Action {
    if view.terminal.is_some() || matches!(view.spec.backend, BackendSpec::Historical {}) {
        return Action::Idle;
    }
    let deadline = view.spec.budget.deadline.is_some_and(|at| now >= at);
    let exhausted = budget_exhausted(view);
    let (finish, interrupted_fence, fenced) = fence_state(view, now, complete_at_budget);
    for (id, pending) in &view.waits {
        if pending.satisfied.is_some() || pending.cancelled.is_some() {
            continue;
        }
        if interrupted_fence
            || (finish
                && !matches!(
                    pending.reason,
                    WaitReason::Model { .. }
                        | WaitReason::Cell { .. }
                        | WaitReason::Operation { .. }
                ))
        {
            if exhausted
                && !view.stopped
                && !view.cancelled_by_risk
                && !deadline
                && matches!(pending.reason, WaitReason::Child { .. })
            {
                continue;
            }
            return Action::CancelWait(*id);
        }
        let ready = pending.due_at.is_some_and(|due| now >= due) || match &pending.reason {
            WaitReason::Approval { approval } => {
                view.approvals.contains_key(approval)
                    || view.tools.values().any(|tool| {
                        tool.approval_refusal.as_ref().is_some_and(|refusal| refusal.approval == *approval)
                    })
                    || !view.tools.values().any(|tool| tool.accepted.is_none() && matches!(&tool.decision,Some(ToolDecision::Approved { approval:Some(id),.. }) if id == approval))
            },
            WaitReason::Operation { tool } => view.tools.get(&maka_agent_state::fold::tool_key(tool)).is_none_or(|tool| {
                let confirmed = matches!(&tool.receipt, Some(Receipt::Recorded {
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed, ..
                }));
                if pending.due_at.is_some() {
                    return known(&tool.receipt) && (!finish || confirmed);
                }
                confirmed && known(&tool.receipt)
            }),
            WaitReason::Blocker { blocker } => view.blockers.get(blocker).is_none_or(|blocker| !active(blocker)),
            WaitReason::Model { attempt } => view.attempts.get(attempt).is_some_and(|attempt| {
                if pending.due_at.is_none() {
                    (attempt.closed.is_some() || attempt.interrupted.is_some())
                        && attempt.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed
                } else {
                    attempt.closed.is_some() || attempt.interrupted.is_some()
                }
            }),
            WaitReason::Cell { cell } => view.cells.get(cell).is_none_or(|cell| {
                if pending.due_at.is_some() && !finish { !matches!(cell.status, CellStatus::Running) }
                else { cell.physical_cleanup_confirmed() }
            }),
            WaitReason::External { task } => view.external.as_ref().is_some_and(|external| external.task == *task && external.closed.is_some()),
            WaitReason::Retry { .. } | WaitReason::ProviderBackoff { .. } | WaitReason::Child { .. } => false,
        };
        if ready {
            return Action::Satisfy(*id);
        }
    }
    for tool in view.tools.values() {
        if tool.accepted.is_some() {
            continue;
        }
        if view.provider_outcome_unknown(tool) {
            return Action::Accept(tool.key.clone(), AcceptedResult::ProviderOutcomeUnknown);
        }
        // A live callback owns the result, even after its Cell finishes.
        if let Some(cell) = recovered_cell(view, tool)
            && !live.tool_busy(&tool.key)
        {
            return Action::Accept(tool.key.clone(), AcceptedResult::CellRecovered { cell });
        }
        if let Some(result) = outcome(tool) {
            return Action::Accept(tool.key.clone(), result);
        }
        if let Some(action) = unknown_outcome(view, live, tool) {
            return action;
        }
    }
    if fenced {
        if finish
            && !interrupted_fence
            && !complete_at_budget
            && let Some((attempt, _)) = view.attempts.iter().find(|(id, attempt)| {
                attempt.admission.is_some()
                    && live.work.contains(&WorkKey::Model(**id))
                    && !live.models_cancelled.contains(*id)
            })
        {
            return Action::CancelModel(*attempt);
        }
        for tool in view.tools.values() {
            if tool.accepted.is_none()
                && !tool.admitted
                && tool.original.is_none()
                && !tool.call.provider_executed
            {
                return Action::Reject(tool.key.clone(), ToolRejection::Cancelled);
            }
        }
        for (id, attempt) in view
            .attempts
            .iter()
            .filter(|(id, a)| a.closed.is_none() && !live.work.contains(&WorkKey::Model(**id)))
        {
            if !view.cancelled_by_risk
                && let Some(AttemptRecovery::ObserveOriginal { descriptor }) = &attempt.recovery
            {
                if !live.models_observed.contains(id) {
                    return Action::ObserveModel(*id, descriptor.clone());
                }
                return if unresolved(view) {
                    Action::Idle
                } else {
                    Action::Block(BlockerKind::UnsupportedProtocol {
                        protocol:
                            "original model observation ended without a terminal upstream receipt"
                                .into(),
                        version: 1,
                    })
                };
            }
            if attempt.interrupted.is_none() {
                return Action::Interrupt(
                    *id,
                    "Run stopped before original upstream completion".into(),
                );
            }
        }
        for tool in view.tools.values() {
            if live.tool_busy(&tool.key) || tool.outcome_unknown_accepted() {
                continue;
            }
            if tool.original.is_some()
                && !known(&tool.receipt)
                && !live.observed.contains(&tool.key)
            {
                return Action::Observe(tool.key.clone());
            }
            if tool.admitted
                && !cell_context_recovered(tool)
                && !live.looked_up.contains(&tool.key)
                && tool.original.is_none()
                && tool.local_returned.as_ref().is_none_or(|r| {
                    r.settlement == maka_agent_facts::tool_call::ToolSettlement::Unknown
                })
            {
                return Action::Lookup(tool.key.clone());
            }
        }
        if let Some(action) = publication_action(view, live, true) {
            return action;
        }
        if finish
            && !interrupted_fence
            && let Some(action) = cell_action(view, live, false)
        {
            return action;
        }
        let only_cleanup = live.only_cleanup(view);
        if !live.work.is_empty() && (!only_cleanup || (finish && !complete_at_budget)) {
            return Action::Idle;
        }
        if let Some(action) = cell_action(view, live, interrupted_fence) {
            return action;
        }
        for tool in view.tools.values() {
            if view.cancelled_by_risk || tool.outcome_unknown_accepted() {
                continue;
            }
            let reason = if tool.call.provider_executed
                && tool.provider_result.is_none()
                && tool.accepted.is_none()
            {
                Some(BlockerKind::ProviderEffectUnknown {
                    attempt: tool.key.attempt,
                    call: tool.key.call.clone(),
                })
            } else if let Some(reference) = &tool.original {
                if !known(&tool.receipt) {
                    Some(BlockerKind::OperationUnknown {
                        tool: tool.key.clone(),
                        reference: reference.clone(),
                    })
                } else {
                    None
                }
            } else if tool.admitted
                && !cell_context_recovered(tool)
                && tool.prohibited_before_host.is_none()
                && tool.local_returned.as_ref().is_none_or(|r| {
                    r.settlement == maka_agent_facts::tool_call::ToolSettlement::Unknown
                })
            {
                Some(BlockerKind::OriginalAdmissionUnknown {
                    tool: tool.key.clone(),
                })
            } else {
                None
            };
            if let Some(reason) = reason {
                return if view
                    .blockers
                    .values()
                    .any(|b| b.reason == reason && active(b))
                {
                    Action::Idle
                } else {
                    Action::Block(reason)
                };
            }
        }
        if let Some(action) = summary_effects(view) {
            return action;
        }
        if let Some(task) = &view.external
            && task.admitted
            && task.closed.is_none()
            && !view.cancelled_by_risk
        {
            if view.stopped
                && task.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed
            {
                // Missing ports prevent new work, but cancellation needs only
                // canonical evidence once every original obligation is settled.
                if view.blockers.values().any(|blocker| {
                    active(blocker)
                        && !matches!(
                            blocker.reason,
                            BlockerKind::CurrentAuthorityUnavailable { .. }
                        )
                        && !matches!(
                            &blocker.reason,
                            BlockerKind::CodeCellRecoveryUnavailable { cell }
                                if view
                                    .recovery_cell(cell)
                                    .is_some_and(|cell| cell.settled_for_cancellation())
                        )
                        && !view.is_unadmitted_external_effect_blocker(&blocker.reason)
                }) {
                    return Action::Idle;
                }
                if let Some((&operation, _)) =
                    task.effects.iter().find(|(_, effect)| effect.unsettled())
                {
                    return Action::Block(BlockerKind::ExternalEffectUnknown {
                        task: task.task,
                        operation,
                    });
                }
                return Action::Terminate(Terminal::Cancelled);
            }
            let descriptor = task
                .binding
                .clone()
                .unwrap_or_else(|| task.descriptor.clone());
            if !live.external_observed && !(view.stopped && task.binding.is_none()) {
                return Action::ObserveExternal(task.task, descriptor);
            }
            if unresolved(view)
                || (view.stopped
                    && task.cleanup == maka_plugin_core::operation::OperationCleanup::Unconfirmed)
            {
                return Action::Idle;
            }
            let reason = BlockerKind::ExternalTaskUnobservable { descriptor };
            return if view
                .blockers
                .values()
                .any(|b| b.reason == reason && active(b))
            {
                Action::Idle
            } else {
                Action::Block(reason)
            };
        }
        // A finished turn cannot complete a Run whose external task closed otherwise.
        let unsuccessful = view
            .external
            .as_ref()
            .and_then(|task| task.closed.as_ref())
            .is_some_and(|closed| closed.outcome != Terminal::Completed);
        return Action::Terminate(if view.stopped || view.cancelled_by_risk {
            Terminal::Cancelled
        } else if finish && !deadline && (!exhausted || complete_at_budget) && !unsuccessful {
            Terminal::Completed
        } else {
            Terminal::Failed
        });
    }
    if let Some(action) = publication_action(view, live, false) {
        return action;
    }
    for tool in view.tools.values() {
        let Some(reference) = &tool.original else {
            continue;
        };
        if known(&tool.receipt)
            && matches!(&tool.receipt,Some(Receipt::Recorded{cleanup,..}) if *cleanup!=maka_plugin_core::operation::OperationCleanup::Confirmed)
        {
            let reason = BlockerKind::CleanupUnconfirmed {
                reference: reference.clone(),
            };
            if !view
                .blockers
                .values()
                .any(|b| b.reason == reason && active(b))
            {
                return Action::Block(reason);
            }
        }
    }
    if let Some(action) = cell_action(view, live, false) {
        return action;
    }
    let recovering_tools = live.recovering_tools(view);
    for tool in view.tools.values() {
        if live.tool_busy(&tool.key) || tool.outcome_unknown_accepted() {
            continue;
        }
        if tool.accepted.is_none()
            && let Some(result) = outcome(tool)
        {
            return Action::Accept(tool.key.clone(), result);
        }
        if let Some(reference) = &tool.original
            && !known(&tool.receipt)
        {
            let reason = BlockerKind::OperationUnknown {
                tool: tool.key.clone(),
                reference: reference.clone(),
            };
            if view
                .blockers
                .values()
                .any(|blocker| blocker.reason == reason && active(blocker))
            {
                continue;
            }
            if !live.observed.contains(&tool.key)
                && !matches!(
                    tool.receipt,
                    Some(Receipt::Recorded {
                        outcome: OperationOutcome::Unknown { .. },
                        ..
                    })
                )
            {
                return Action::Observe(tool.key.clone());
            }
            return Action::Block(reason);
        }
        if tool.accepted.is_some() {
            continue;
        }
        if tool.call.provider_executed {
            continue;
        }
        if tool.admitted {
            if !live.looked_up.contains(&tool.key) {
                return Action::Lookup(tool.key.clone());
            }
            if tool.local_returned.as_ref().is_some_and(|r| {
                r.settlement == maka_agent_facts::tool_call::ToolSettlement::Unknown
            }) {
                let reason = BlockerKind::OriginalAdmissionUnknown {
                    tool: tool.key.clone(),
                };
                if !view
                    .blockers
                    .values()
                    .any(|b| b.reason == reason && active(b))
                {
                    return Action::Block(reason);
                }
            }
            continue;
        }
        if view.model_steered(tool.key.attempt) {
            return Action::Reject(tool.key.clone(), ToolRejection::Superseded);
        }
        if model.is_some_and(|model| {
            model.request.as_ref().is_some_and(|request| {
                request.accounting.purpose == maka_agent_facts::context::ModelPurpose::Summary
                    && view
                        .attempts
                        .get(&tool.key.attempt)
                        .is_some_and(|attempt| attempt.step == request.step)
            })
        }) {
            return Action::Reject(
                tool.key.clone(),
                ToolRejection::PolicyDenied {
                    message: "Summary model requests cannot execute tools".into(),
                },
            );
        }
        if let Some(refusal) = &tool.approval_refusal {
            return Action::Reject(
                tool.key.clone(),
                ToolRejection::for_refused_approval(&refusal.outcome),
            );
        }
        if let Some(attempt) = view.attempts.get(&tool.key.attempt) {
            if view.current_attempt != Some(tool.key.attempt) && attempt.interrupted.is_some() {
                return Action::Reject(tool.key.clone(), ToolRejection::Superseded);
            }
            if matches!(
                attempt.recovery,
                Some(AttemptRecovery::ContextOverflow { .. })
            ) {
                return Action::Reject(
                    tool.key.clone(),
                    ToolRejection::PreparationFailed {
                        message: "model response overflowed the context window".into(),
                    },
                );
            }
            if (attempt.interrupted.is_some() || attempt.source_failure.is_some())
                && attempt.recovery.is_none()
            {
                continue;
            }
        }
        if recovering_tools || unresolved(view) {
            continue;
        }
        if model.is_some_and(|model| {
            model.request.as_ref().is_some_and(|request| {
                request.accounting.purpose == maka_agent_facts::context::ModelPurpose::Main
                    && view
                        .attempts
                        .get(&tool.key.attempt)
                        .is_some_and(|attempt| attempt.step == request.step)
            })
        }) {
            match tool_incomplete(view, tool.key.attempt) {
                Ok(true) => {
                    return Action::Reject(
                        tool.key.clone(),
                        ToolRejection::PreparationFailed {
                            message: OUTPUT_LIMIT_TOOL_REJECTION.into(),
                        },
                    );
                }
                Ok(false) => {}
                Err(reason) => return Action::Block(*reason),
            }
        }
        match &tool.decision {
            None => return Action::Decide(tool.key.clone()),
            Some(ToolDecision::Approved {
                resources,
                approval,
                ..
            }) => {
                if resources
                    .iter()
                    .any(|resource| matches!(resource, ResourceRecovery::Unavailable { .. }))
                {
                    return Action::Block(BlockerKind::ResourcesUnavailable {
                        tool: tool.key.clone(),
                    });
                }
                if let Some(id) = approval {
                    match view.approvals.get(id) {
                        None => {
                            let action =
                                wait(view, WaitReason::Approval { approval: *id }, None, now);
                            if !matches!(action, Action::Idle) {
                                return action;
                            }
                            continue;
                        }
                        Some(grant) if grant.expires_at.is_some_and(|expiry| now >= expiry) => {
                            return Action::Reject(
                                tool.key.clone(),
                                ToolRejection::PolicyDenied {
                                    message: "Approval expired before admission".into(),
                                },
                            );
                        }
                        _ => {}
                    }
                }
                return Action::Lookup(tool.key.clone());
            }
            Some(ToolDecision::Rejected { .. }) => unreachable!(),
        }
    }
    if recovering_tools {
        return Action::Idle;
    }
    if let Some(action) = summary_effects(view) {
        return action;
    }
    if unresolved(view) {
        return Action::Idle;
    }
    if view.waits.values().any(|pending| {
        pending.satisfied.is_none()
            && pending.cancelled.is_none()
            && matches!(pending.reason, WaitReason::Child { .. })
    }) {
        return Action::Idle;
    }
    if matches!(view.spec.backend, BackendSpec::Executor { .. }) {
        return external(view, live, now, false);
    }
    if live.work.contains(&WorkKey::Prepare) {
        return Action::Idle;
    }
    if let Some(CompactionLevel::Adopted { summary }) = model.map(|model| model.compaction) {
        return Action::Prepare(Preparation::AfterCompaction { attempt: summary });
    }
    let current = view
        .current_attempt
        .and_then(|id| view.attempts.get(&id).map(|a| (id, a)));
    let Some(step) = view.current_step else {
        return Action::Prepare(
            if model.is_some_and(|m| {
                matches!(
                    m.input,
                    maka_agent_facts::input::RunInput::ContextCompact { .. }
                )
            }) {
                Preparation::Summary
            } else {
                Preparation::Initial
            },
        );
    };
    if current.is_none_or(|(_, a)| a.step != step) {
        if let Some((attempt, original)) = current
            && original.admission.is_some()
            && original.cleanup != maka_plugin_core::operation::OperationCleanup::Confirmed
        {
            return wait(view, WaitReason::Model { attempt }, None, now);
        }
        match model.map(|model| model.compaction) {
            Some(
                CompactionLevel::Fresh { adopt: true, .. }
                | CompactionLevel::Deferred { adopt: true, .. },
            ) if live.work.contains(&WorkKey::PrepareProactiveSummary) => {
                return Action::Idle;
            }
            Some(
                CompactionLevel::Fresh { adopt: true, .. }
                | CompactionLevel::Deferred { adopt: true, .. },
            ) => {
                return Action::Prepare(Preparation::Summary);
            }
            Some(CompactionLevel::Fresh {
                prepare: true,
                adopt: false,
            }) if !live.proactive_preparation_failed
                && !live.work.contains(&WorkKey::PrepareProactiveSummary) =>
            {
                return Action::PrepareProactiveSummary;
            }
            Some(CompactionLevel::Deferred {
                reason: ProactiveDeferral::RetryBackoff { not_before },
                adopt: false,
                ..
            }) if now >= not_before
                && !live.proactive_preparation_failed
                && !live.work.contains(&WorkKey::PrepareProactiveSummary) =>
            {
                return Action::PrepareProactiveSummary;
            }
            Some(CompactionLevel::Pending {
                attempt,
                adopt: true,
            }) => {
                return wait_proactive_summary(view, attempt, now);
            }
            Some(CompactionLevel::Candidate {
                origin,
                adopt: true,
            }) => {
                return Action::AdoptCandidate(origin);
            }
            _ => {}
        }
        return Action::Attempt(step);
    }
    let Some((id, attempt)) = current else {
        return Action::Idle;
    };
    if live.work.contains(&WorkKey::Model(id)) && attempt.closed.is_none() {
        return Action::Idle;
    }
    if attempt.admission.is_none() && attempt.closed.is_none() && attempt.interrupted.is_none() {
        return Action::Start(id);
    }
    // A captured source failure proves the stream ended, so there is nothing left to observe.
    // Interrupt before assessing, as the live driver does: overflow recovery needs it.
    if attempt.source_failure.is_some() && attempt.closed.is_none() && attempt.interrupted.is_none()
    {
        let diagnostic = model
            .and_then(|model| model.failure.as_ref())
            .map(|protocol| protocol.failure.to_string())
            .unwrap_or_else(|| "Original model source failed".into());
        return Action::Interrupt(id, diagnostic);
    }
    if attempt.recovery.is_none()
        && attempt.closed.as_ref().is_none_or(|closed| {
            closed.diagnostic.is_some()
                || closed.outcome != maka_agent_facts::accounting::Outcome::Success
        })
    {
        if live.work.contains(&WorkKey::Assess(id)) {
            return Action::Idle;
        }
        return Action::Assess(id);
    }
    if attempt.closed.is_none() && attempt.interrupted.is_none() {
        if let Some(AttemptRecovery::ObserveOriginal { descriptor }) = &attempt.recovery {
            if !live.models_observed.contains(&id) {
                return Action::ObserveModel(id, descriptor.clone());
            }
            return Action::Block(BlockerKind::UnsupportedProtocol {
                protocol: "original model observation ended without a terminal upstream receipt"
                    .into(),
                version: 1,
            });
        }
        return Action::Interrupt(
            id,
            "Original transport ended; upstream completion is not known".into(),
        );
    }
    if view.tools.values().any(|tool| tool.accepted.is_none()) {
        return Action::Idle;
    }
    if attempt.closed.as_ref().is_some_and(|closed| {
        closed.diagnostic.is_none()
            && closed.outcome == maka_agent_facts::accounting::Outcome::Success
    }) {
        if let Some(model) = model.filter(|m| {
            m.request.as_ref().is_some_and(|r| {
                r.accounting.purpose == maka_agent_facts::context::ModelPurpose::Summary
            })
        }) {
            let protocol =
                match closure_protocol(attempt.closed.as_ref().expect("known source closure")) {
                    Ok(protocol) => protocol,
                    Err(reason) => return Action::Block(*reason),
                };
            if matches!(&protocol.summary, Some(SummaryResult::RejectedToolContent))
                && model
                    .request
                    .as_ref()
                    .is_some_and(|request| request.summary_repair_of.is_none())
            {
                return Action::Prepare(Preparation::SummaryRepair { attempt: id });
            }
            let rejected = protocol.finish_reason
                != maka_agent_facts::model::ModelFinishReason::Stop
                || (matches!(
                    model.compaction,
                    CompactionLevel::Summary { native: true, .. }
                ) && protocol.compaction.is_none())
                || match protocol.summary.as_ref() {
                    Some(SummaryResult::RejectedToolContent | SummaryResult::Incomplete) => true,
                    Some(SummaryResult::Text { summary }) => summary.text.trim().is_empty(),
                    _ => false,
                };
            if rejected
                && let CompactionLevel::Summary {
                    main: Some(main), ..
                } = model.compaction
            {
                return Action::Prepare(Preparation::CompactionFallback { main, summary: id });
            }
            if model
                .baseline
                .as_ref()
                .is_none_or(|b| b.checkpoint.summary_step_id != attempt.step)
            {
                if !rejected
                    && let CompactionLevel::Summary {
                        main: Some(main),
                        adopt: false,
                        ..
                    } = model.compaction
                {
                    return Action::Prepare(Preparation::CompactionDeferred { main, summary: id });
                }
                return Action::Compact(id);
            }
            return if matches!(
                model.input,
                maka_agent_facts::input::RunInput::ContextCompact { .. }
            ) {
                Action::Terminate(Terminal::Completed)
            } else {
                Action::Prepare(Preparation::AfterCompaction { attempt: id })
            };
        }
        let protocol =
            match closure_protocol(attempt.closed.as_ref().expect("known source closure")) {
                Ok(protocol) => protocol,
                Err(reason) => return Action::Block(*reason),
            };
        // Output cut off at the length limit goes back to the model: its tool calls
        // were rejected above, and a cut-off reply is continued.
        let truncated =
            protocol.finish_reason == maka_agent_facts::model::ModelFinishReason::Length;
        if truncated && output_limit_exhausted(view) {
            return Action::Terminate(Terminal::Failed);
        }
        if view
            .cells
            .values()
            .any(|cell| !cell.notifications.is_empty())
        {
            return Action::Prepare(Preparation::Notifications { attempt: id });
        }
        let required_tool_fallback = model
            .as_ref()
            .and_then(|m| m.request.as_ref())
            .is_some_and(|req| needs_required_tool_fallback(attempt, req, &protocol));
        let needs_continuation = truncated
            || required_tool_fallback
            || protocol.finish_reason == maka_agent_facts::model::ModelFinishReason::ToolCalls;
        if let Some(cell) = view
            .cells
            .values()
            .find(|cell| matches!(cell.status, CellStatus::Running))
            && !needs_continuation
        {
            return wait(view, WaitReason::Cell { cell: cell.id }, None, now);
        }
        return if required_tool_fallback {
            Action::Prepare(Preparation::RequiredToolFallback { attempt: id })
        } else if needs_continuation {
            Action::Prepare(Preparation::ToolContinuation { attempt: id })
        } else {
            Action::Terminate(Terminal::Completed)
        };
    }
    if let Some(CompactionLevel::Summary {
        main: Some(main), ..
    }) = model.map(|model| model.compaction)
        && !attempt.semantic
        && !attempt.has_tools
        && let Some(closed) = attempt
            .closed
            .as_ref()
            .filter(|closed| closed.outcome == maka_agent_facts::accounting::Outcome::Error)
    {
        let failure = match closed
            .protocol
            .get("failure")
            .filter(|value| !value.is_null())
        {
            Some(value) => match serde_json::from_value::<maka_model::ModelError>(value.clone()) {
                Ok(failure) => Some(failure),
                Err(error) => {
                    return Action::Block(BlockerKind::UnsupportedProtocol {
                        protocol: format!("model-failure: {error}"),
                        version: 1,
                    });
                }
            },
            None => None,
        };
        let known_safe_failure = match failure.as_ref() {
            Some(maka_model::ModelError::ContextOverflow {
                observed_output: false,
            }) => true,
            Some(maka_model::ModelError::Provider(failure)) => {
                !failure.retryable() && failure.replay_safe()
            }
            _ => false,
        };
        if known_safe_failure {
            return Action::Prepare(Preparation::CompactionFallback { main, summary: id });
        }
    }
    match &attempt.recovery {
        Some(AttemptRecovery::CodexCompactionFallback) => {
            Action::Prepare(Preparation::CodexFallback { attempt: id })
        }
        Some(AttemptRecovery::ContextOverflow { .. }) => {
            if model.is_some_and(|m| m.codex) {
                return Action::Terminate(Terminal::Failed);
            }
            let compactable = attempt.compactable_overflow();
            if compactable
                && let Some(CompactionLevel::Pending { attempt, .. }) =
                    model.map(|model| model.compaction)
            {
                return wait_proactive_summary(view, attempt, now);
            }
            if compactable && live.work.contains(&WorkKey::PrepareProactiveSummary) {
                return Action::Idle;
            }
            if compactable
                && let Some(CompactionLevel::Candidate { origin, .. }) =
                    model.map(|model| model.compaction)
            {
                return Action::AdoptCandidate(origin);
            }
            if compactable
                && model.is_some_and(|model| {
                    model.request.as_ref().is_some_and(|request| {
                        request.accounting.purpose == maka_agent_facts::context::ModelPurpose::Main
                            && matches!(
                                model.compaction,
                                CompactionLevel::Fresh { .. } | CompactionLevel::Deferred { .. }
                            )
                    })
                })
            {
                Action::Prepare(Preparation::ContextOverflow { attempt: id })
            } else {
                Action::Terminate(Terminal::Failed)
            }
        }
        Some(AttemptRecovery::ObserveOriginal { descriptor }) => {
            if !live.models_observed.contains(&id) {
                Action::ObserveModel(id, descriptor.clone())
            } else {
                Action::Block(BlockerKind::UnsupportedProtocol {
                    protocol: "original model observation unavailable".into(),
                    version: 1,
                })
            }
        }
        Some(AttemptRecovery::ProjectPrefixSafe { prefix, not_before })
            if !attempt.has_provider_failure_evidence() =>
        {
            if let Some(due) = not_before.filter(|due| *due > now) {
                return wait(
                    view,
                    WaitReason::ProviderBackoff { attempt: id },
                    Some(due),
                    now,
                );
            }
            Action::Prepare(Preparation::Prefix {
                attempt: id,
                proof: prefix.clone(),
            })
        }
        Some(
            AttemptRecovery::FrozenRetrySafe { .. }
            | AttemptRecovery::ContinueFromHistory { .. }
            | AttemptRecovery::ProjectPrefixSafe { .. },
        ) => {
            if matches!(
                attempt.recovery,
                Some(AttemptRecovery::ContinueFromHistory { .. })
            ) && model.is_some_and(|m| {
                m.request.as_ref().is_some_and(|r| {
                    r.accounting.purpose == maka_agent_facts::context::ModelPurpose::Summary
                })
            }) {
                return Action::Terminate(Terminal::Failed);
            }
            if matches!(
                attempt.recovery,
                Some(AttemptRecovery::FrozenRetrySafe { .. })
            ) && attempt.semantic
            {
                return Action::Terminate(Terminal::Failed);
            }
            if attempt.retry.is_none() {
                return select_retry_or_fallback(view, id, attempt, model, now);
            }
            let due = attempt.retry.as_ref().expect("charged retry").due_at;
            if now < due {
                wait(view, WaitReason::Retry { attempt: id }, Some(due), now)
            } else if attempt.admission.is_some()
                && attempt.cleanup != maka_plugin_core::operation::OperationCleanup::Confirmed
            {
                wait(view, WaitReason::Model { attempt: id }, None, now)
            } else {
                match &attempt.recovery {
                    Some(AttemptRecovery::ContinueFromHistory { .. }) => {
                        Action::Prepare(Preparation::ResumeFromHistory)
                    }
                    Some(AttemptRecovery::ProjectPrefixSafe { prefix, .. }) => {
                        Action::Prepare(Preparation::Prefix {
                            attempt: id,
                            proof: prefix.clone(),
                        })
                    }
                    _ => Action::Attempt(attempt.step),
                }
            }
        }
        _ if attempt.has_provider_failure_evidence() => Action::Terminate(Terminal::Failed),
        _ => Action::Block(BlockerKind::UnsupportedProtocol {
            protocol: "adapter supplied no safe interrupted-attempt recovery evidence".into(),
            version: 1,
        }),
    }
}

fn fallback_provider_failure<'a>(
    view: &RunView,
    id: ModelAttemptId,
    attempt: &maka_agent_state::fold::Attempt,
    model: Option<&'a ModelLevel>,
    phase: maka_agent_facts::model::retry_transport::RetryTransportPhase,
) -> Option<&'a maka_model::ProviderFailure> {
    if phase != maka_agent_facts::model::retry_transport::RetryTransportPhase::Primary
        || view.retry_pending != Some(id)
        || attempt.admission.is_none()
        || !attempt.recovery_allows_fallback()
        || (attempt
            .closed
            .as_ref()
            .is_some_and(|closed| closed.outcome == maka_agent_facts::accounting::Outcome::Unknown)
            && attempt.source_failure.is_none())
        || !view.replans.is_empty()
        || !view.attempts.iter().all(|(other, a)| {
            Some(*other) == view.proactive_summary || a.closed.is_some() || a.interrupted.is_some()
        })
    {
        return None;
    }
    let model = model.filter(|m| {
        m.fallback_availability.can_fallback()
            && m.request.as_ref().is_some_and(|r| {
                r.accounting.purpose == maka_agent_facts::context::ModelPurpose::Main
            })
    })?;
    let Some(maka_model::ModelError::Provider(failure)) =
        model.failure.as_ref().map(|e| &e.failure)
    else {
        return None;
    };
    attempt
        .recovery
        .as_ref()
        .filter(|rec| failure.supports_transport_fallback(rec))
        .map(|_| failure)
}

fn select_retry_or_fallback(
    view: &RunView,
    id: ModelAttemptId,
    attempt: &maka_agent_state::fold::Attempt,
    model: Option<&ModelLevel>,
    now: UnixMillis,
) -> Action {
    let phase = if model.is_some_and(|m| {
        m.request.as_ref().is_some_and(|r| {
            r.accounting.purpose == maka_agent_facts::context::ModelPurpose::Summary
        })
    }) {
        maka_agent_facts::model::retry_transport::RetryTransportPhase::Primary
    } else {
        view.retry_phase
    };
    if fallback_provider_failure(view, id, attempt, model, phase).is_some_and(|f| {
        (f.reason().is_immediate_transport_failure()
            && model.is_some_and(|m| m.fallback_availability.allows_immediate_fallback()))
            || !view.can_charge_retry(id)
    }) {
        return if attempt.admission.is_none()
            || attempt.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed
        {
            Action::SelectTransport(
                id,
                maka_agent_facts::model::retry_transport::RetryTransportPhase::Fallback,
            )
        } else {
            wait(view, WaitReason::Model { attempt: id }, None, now)
        };
    }
    if view.can_charge_retry(id) {
        Action::ChargeRetry(id, phase)
    } else {
        Action::Terminate(Terminal::Failed)
    }
}

fn external(view: &RunView, live: &Live, _now: UnixMillis, _fenced: bool) -> Action {
    if let Some(closed) = view.external.as_ref().and_then(|task| task.closed.as_ref()) {
        return Action::Terminate(closed.outcome.clone());
    }
    if live.work.contains(&WorkKey::External) {
        return Action::Idle;
    }
    let Some(task) = &view.external else {
        return Action::PrepareExternal(ExternalTaskId::new());
    };
    if !task.admitted {
        return Action::StartExternal(task.task);
    }
    let descriptor = task
        .binding
        .clone()
        .unwrap_or_else(|| task.descriptor.clone());
    if !live.external_observed {
        return Action::ObserveExternal(task.task, descriptor);
    }
    Action::Block(BlockerKind::ExternalTaskUnobservable { descriptor })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DriverExit, Engine, RunError,
        ports::{
            AdmittedModelInput, CellPorts, DispatchOutcome, DriverPorts, ExternalPorts,
            ExternalPublicationPorts, ModelConnection, OriginalLookup, PreparedDecision,
            PreparedStep, RecoveryEvidence, ToolValidation,
        },
    };
    use futures_util::future::BoxFuture;
    use maka_agent_facts::{
        durable::{
            ExecutionIdentity, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, StopRequester,
            Trigger,
        },
        external_effects::{
            ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey,
            StoredExternalEffectDescriptor,
        },
        input::{DeliveredMessage, MessageInput, RunInput},
        message::{MessageDisposition, Placement, RootSourceMessage},
        tool_call::ToolOrigin,
        tools::ToolDefinition,
    };
    use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain, Store, fold::Tool};
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_plugin_core::operation::{OperationCleanup, OperationReply, RecoveryRef};
    use serde_json::json;
    use std::{collections::BTreeMap, sync::Arc};
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    struct NoopPorts;

    impl DriverPorts for NoopPorts {
        fn handoff_checkpoint<'a>(
            &'a self,
            _view: &'a RunView,
            _baseline: ContentBlob,
            _target: maka_agent_facts::configuration::ModelSelection,
            _candidate: Option<maka_agent_facts::context::SummaryOrigin>,
        ) -> BoxFuture<'a, Result<(), RunError>> {
            unreachable!("no handoff expected")
        }
        fn external(&self) -> Option<Arc<dyn ExternalPorts>> {
            None
        }
        fn cells(&self) -> Option<Arc<dyn CellPorts>> {
            None
        }
        fn publication(&self) -> Option<Arc<dyn ExternalPublicationPorts>> {
            None
        }
        fn now(&self) -> UnixMillis {
            UnixMillis(2_000)
        }
        fn prepare_step(
            self: Arc<Self>,
            _view: RunView,
            _preparation: Preparation,
        ) -> BoxFuture<'static, Result<PreparedStep, RunError>> {
            unreachable!("no step preparation expected")
        }
        fn assess_recovery<'a>(
            &'a self,
            _view: &'a RunView,
            _attempt: ModelAttemptId,
            _request: RequestSpec,
        ) -> BoxFuture<'a, Result<RecoveryEvidence, RunError>> {
            unreachable!("no model recovery expected")
        }
        fn validate_transport_selection<'a>(
            &'a self,
            _view: &'a RunView,
            _attempt: ModelAttemptId,
            _phase: maka_agent_facts::model::retry_transport::RetryTransportPhase,
        ) -> BoxFuture<'a, Result<(), RunError>> {
            unreachable!("no transport validation expected")
        }
        fn start_model(
            &self,
            _run: RunId,
            _attempt: ModelAttemptId,
            _input: AdmittedModelInput,
            _witness: crate::ModelWitness,
        ) -> BoxFuture<'_, Result<ModelConnection, RunError>> {
            unreachable!("no model start expected")
        }
        fn observe_model(
            &self,
            _run: RunId,
            _attempt: ModelAttemptId,
            _descriptor: ContentRef,
            _after_index: u64,
            _witness: crate::ModelWitness,
        ) -> BoxFuture<'_, Result<ModelConnection, RunError>> {
            unreachable!("no model observation expected")
        }
        fn decide_tool<'a>(
            &'a self,
            _view: &'a RunView,
            _tool: &'a Tool,
        ) -> BoxFuture<'a, Result<PreparedDecision, RunError>> {
            unreachable!("no tool decision expected")
        }
        fn validate_tool<'a>(
            &'a self,
            _view: &'a RunView,
            _tool: &'a Tool,
        ) -> BoxFuture<'a, Result<ToolValidation, RunError>> {
            unreachable!("no tool validation expected")
        }
        fn lookup_original(
            &self,
            _run: RunId,
            _key: ToolKey,
        ) -> BoxFuture<'_, Result<OriginalLookup, RunError>> {
            unreachable!("no original lookup expected")
        }
        fn dispatch_tool(
            &self,
            _run: RunId,
            _tool: Tool,
        ) -> BoxFuture<'_, Result<DispatchOutcome, RunError>> {
            unreachable!("no tool dispatch expected")
        }
        fn observe_operation(
            &self,
            _reference: RecoveryRef,
        ) -> BoxFuture<'_, Result<OperationReply, RunError>> {
            unreachable!("no operation observation expected")
        }
        fn cancel_live(&self, _run: RunId) {}
        fn cancel_model(
            &self,
            _run: RunId,
            _attempt: ModelAttemptId,
        ) -> BoxFuture<'_, Result<(), RunError>> {
            Box::pin(async { Ok(()) })
        }
    }

    async fn seed_stopped_external_run(
        root: &RootStore,
        store: &Store,
        owner: &RunOwner,
        session: &str,
        admitted: bool,
        with_missing_return_call: bool,
    ) -> (RunId, ExternalTaskId, Option<(Uuid, CellId)>) {
        root.create_session(
            session,
            &format!("fp-{session}"),
            &json!({"title": session, "labels": [], "pinned": false}),
            1_000,
        )
        .await
        .expect("create session");
        let empty = ContentBlob::json(&json!({})).expect("empty blob");
        let text = MessageInput::from("stopped external turn".to_owned());
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: text.content_digest().expect("digest"),
                content: text.clone(),
                origin: None,
            },
            unprepared_content: text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .expect("input blob");
        let turn_id = Uuid::new_v4().to_string();
        let spec: RunSpec = serde_json::from_value(json!({
            "schemaVersion": SCHEMA_VERSION,
            "sessionId": session,
            "owner": owner,
            "turnId": turn_id,
            "origin": RunOrigin::Local,
            "trigger": Trigger::Message { message_id: format!("m-{}", Uuid::new_v4()) },
            "workspace": "/tmp",
            "permissionBasis": {
                "boundaryRevision": 1,
                "binding": { "id": Uuid::new_v4(), "permissionEpoch": 1 }
            },
            "permissionCeiling": {
                "sandbox": { "kind": "disabled" },
                "approval": { "kind": "never" }
            },
            "backend": {
                "kind": "executor",
                "selection": {
                    "executor": "external",
                    "settings": { "runtime": "antigravity" }
                },
                "descriptor": empty.reference()
            },
            "collaboration": "agent",
            "language": "en",
            "toolDiscovery": false,
            "memoryAdmission": "disabled",
            "automaticMemoryEpoch": null,
            "systemPrompt": empty.reference(),
            "toolSelection": empty.reference(),
            "input": input.reference(),
            "budget": { "retries": 0 }
        }))
        .expect("spec");

        let run = RunId::new();
        let head = store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(1_000),
                vec![input, empty.clone()],
            ))
            .await
            .expect("admit run")
            .head;
        let claim = store.claim(run).await.expect("claim");
        let task = ExternalTaskId::new();
        let activation = Uuid::new_v4().to_string();
        let task_desc = ContentBlob::json(&json!({
            "protocol": "maka.native-executor-task",
            "source": {
                "executor_id": "external",
                "package_id": "maka.agent.agent",
                "entry_id": "external",
                "activation": activation
            },
            "payload": {}
        }))
        .expect("task desc");
        let head = store
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_desc.reference().clone(),
                            live_workspace: true,
                        },
                        UnixMillis(1_010),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(1_020)),
                ],
                vec![task_desc],
            )
            .await
            .expect("admit task")
            .head;

        let tool_def = ToolDefinition {
            name: "Shell".into(),
            description: "shell".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let def_blob = ContentBlob::json(&tool_def).expect("def blob");
        let make_desc = |op: Uuid| {
            let key = ExternalEffectKey {
                task,
                operation: op,
            };
            let descriptor = ExternalEffectDescriptor {
                schema_version: SCHEMA_VERSION,
                protocol: "maka.external-host-effect".into(),
                execution: ExecutionIdentity {
                    session_id: session.into(),
                    turn_id: turn_id.clone(),
                    run_id: run,
                },
                key,
                origin: ToolOrigin::External {
                    task,
                    operation: op,
                    package_id: "maka.agent.agent".into(),
                    entry_id: "external".into(),
                    activation: activation.clone(),
                },
                operation_id: format!("external:{task}:{op}"),
                name: tool_def.name.clone(),
                input: json!({}),
                definition: tool_def.clone(),
                catalog_digest: empty.reference().digest.clone(),
                resources: vec![],
            };
            let stored = StoredExternalEffectDescriptor::with_definition_ref(
                &descriptor,
                def_blob.reference().clone(),
            );
            (key, ContentBlob::json(&stored).expect("desc blob"))
        };

        let (key, desc_blob) = make_desc(Uuid::new_v4());
        let mut blobs = vec![def_blob.clone(), desc_blob.clone()];
        let mut changes = vec![Change::new(
            Fact::ExternalEffect {
                event: ExternalEffectEvent::Prepared {
                    key,
                    descriptor: desc_blob.reference().clone(),
                },
            },
            UnixMillis(1_030),
        )];
        if admitted {
            changes.push(Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Admitted {
                        key,
                        approval: None,
                    },
                },
                UnixMillis(1_035),
            ));
        }
        let missing = if with_missing_return_call {
            let (call_key, call_desc) = make_desc(Uuid::new_v4());
            let cell = CellId::for_external(run, call_key);
            blobs.push(call_desc.clone());
            changes.extend([
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Prepared {
                            key: call_key,
                            descriptor: call_desc.reference().clone(),
                        },
                    },
                    UnixMillis(1_036),
                ),
                Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Admitted {
                            key: call_key,
                            approval: None,
                        },
                    },
                    UnixMillis(1_037),
                ),
            ]);
            Some((call_key.operation, cell))
        } else {
            None
        };
        changes.push(Change::new(
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::ExternalEffectUnknown {
                    task,
                    operation: key.operation,
                },
            },
            UnixMillis(1_040),
        ));

        changes.extend([
            Change::new(
                Fact::StopRequested {
                    diagnostic: "native_interrupted".into(),
                    requester: StopRequester::User,
                },
                UnixMillis(1_050),
            ),
            Change::new(
                Fact::ExternalTaskCleanupObserved {
                    task,
                    cleanup: OperationCleanup::Confirmed,
                },
                UnixMillis(1_060),
            ),
        ]);
        store
            .append(&claim, head, changes, blobs)
            .await
            .expect("seed stopped external run");
        (run, task, missing)
    }

    #[tokio::test]
    async fn engine_drive_converges_stopped_external_run_past_unadmitted_blocker_and_blocks_admitted()
     {
        let temp = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root = RootStore::open(root_owner, &migrations)
            .await
            .expect("open root");
        let data = root.data_writer().expect("data writer");
        let store = Store::new(
            data.clone(),
            DriverDomain::new(data).expect("driver domain"),
        )
        .expect("store");
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .expect("owner");
        let ports: Arc<dyn DriverPorts> = Arc::new(NoopPorts);
        let engine = Engine::new(store.clone());

        let (unadmitted_run, _, _) =
            seed_stopped_external_run(&root, &store, &owner, "s_drive_unadmitted", false, false)
                .await;
        let unadmitted_before = store.frontier(unadmitted_run).await.expect("frontier");
        assert!(unadmitted_before.recovery_failure().is_none());
        let unadmitted_claim = store.claim(unadmitted_run).await.expect("claim");
        let exit = engine
            .drive(unadmitted_claim, ports.clone(), CancellationToken::new())
            .await
            .expect("drive must terminate unadmitted historical blocker as Cancelled");
        assert!(matches!(
            exit,
            DriverExit::Terminal {
                run,
                terminal: Terminal::Cancelled,
            } if run == unadmitted_run
        ));
        assert_eq!(
            store
                .frontier(unadmitted_run)
                .await
                .expect("persisted frontier")
                .terminal,
            Some(Terminal::Cancelled)
        );

        let (admitted_run, _, _) =
            seed_stopped_external_run(&root, &store, &owner, "s_drive_admitted", true, false).await;
        let admitted_before = store.frontier(admitted_run).await.expect("frontier");
        assert!(admitted_before.recovery_failure().is_some());
        assert!(matches!(
            next(
                &admitted_before,
                &Live::default(),
                UnixMillis(2_000),
                None,
                false,
            ),
            Action::Idle
        ));
        let admitted_claim = store.claim(admitted_run).await.expect("claim");
        let admitted_exit = engine
            .drive(admitted_claim, ports, CancellationToken::new())
            .await
            .expect("admitted recovery failure terminates as Failed, never Cancelled");
        assert!(matches!(
            admitted_exit,
            DriverExit::Terminal {
                run,
                terminal: Terminal::Failed,
            } if run == admitted_run
        ));
        let admitted_after = store
            .frontier(admitted_run)
            .await
            .expect("admitted frontier");
        assert_eq!(admitted_after.terminal, Some(Terminal::Failed));
        assert!(admitted_after.blocks_followup());
        assert!(admitted_after.blocks_continuation());

        let (interrupt_ok_run, _, missing_ok) =
            seed_stopped_external_run(&root, &store, &owner, "s_interrupt_ok", false, true).await;
        let view_ok = store.frontier(interrupt_ok_run).await.expect("frontier");
        let missing_ok: BTreeMap<_, _> = missing_ok.into_iter().collect();
        assert!(view_ok.can_interrupt_host_calls(&missing_ok));

        let (interrupt_blocked_run, _, missing_blocked) =
            seed_stopped_external_run(&root, &store, &owner, "s_interrupt_blocked", true, true)
                .await;
        let view_blocked = store
            .frontier(interrupt_blocked_run)
            .await
            .expect("frontier");
        let missing_blocked: BTreeMap<_, _> = missing_blocked.into_iter().collect();
        assert!(!view_blocked.can_interrupt_host_calls(&missing_blocked));
    }

    #[test]
    fn ws_fallback_decision_matrix() {
        use maka_agent_facts::{
            accounting::Outcome,
            context::ModelFailureProtocol,
            durable::{AttemptRecovery as Rec, Fact::*, RecordedFact},
            input::{MessageInput, RunInput},
            model::{
                ModelPart, TextKind,
                retry_transport::RetryTransportPhase::{self, Fallback, Primary},
            },
        };
        use maka_agent_state::fold::{ModelClosure, RetryStreak};
        use maka_model::{ModelError, ProviderFailure, ProviderFailureReason as Reason};
        use maka_plugin_core::operation::OperationCleanup::Confirmed;

        struct S(RunView, ContentRef, i64);
        impl S {
            fn new(retries: u32) -> Self {
                let src = ContentBlob::new(Vec::new()).reference().clone();
                let (d, n, b, j) = (
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    serde_json::to_string(&src).unwrap(),
                );
                let spec: RunSpec = serde_json::from_str(&format!(
                    r#"{{"schemaVersion":{SCHEMA_VERSION},"sessionId":"ws","owner":{{"deployment":"{d}","namespace":["{n}"]}},"turnId":"t","origin":{{"kind":"local"}},"trigger":{{"kind":"message","message_id":"m"}},"workspace":"/","permissionBasis":{{"boundaryRevision":0,"binding":{{"id":"{b}","permissionEpoch":0}}}},"permissionCeiling":{{"sandbox":{{"kind":"disabled"}},"approval":{{"kind":"never"}}}},"backend":{{"kind":"model","binding":{{"connection_id":"c","connection_slug":"c","model":"m"}},"descriptor":{j}}},"collaboration":"agent","language":"en","toolDiscovery":false,"systemPrompt":{j},"toolSelection":{j},"input":{j},"budget":{{"retries":{retries}}}}}"#,
                )).unwrap();
                let mut s = Self(RunView::admitted(RunId::new(), spec).unwrap(), src, 1);
                s.put(RunAdmitted { spec: s.1.clone() });
                s
            }
            fn ok(&mut self, fact: Fact) -> bool {
                self.2 += 1;
                let (run, rev, at) = (self.0.run, self.0.revision + 1, UnixMillis(self.2));
                self.0
                    .apply(&RecordedFact {
                        schema_version: SCHEMA_VERSION,
                        id: FactId::new(),
                        run,
                        revision: rev,
                        at,
                        fact,
                    })
                    .is_ok()
            }
            fn put(&mut self, fact: Fact) {
                assert!(self.ok(fact));
            }
            fn admit(&mut self, step: StepId) -> ModelAttemptId {
                let a = ModelAttemptId::new();
                self.put(ModelAttemptPrepared { attempt: a, step });
                self.put(ModelAttemptAdmitted {
                    attempt: a,
                    upstream: json!({}),
                });
                a
            }
            fn step(&mut self) -> (StepId, ModelAttemptId) {
                let step = StepId::new();
                self.put(StepPrepared {
                    step,
                    request: self.1.clone(),
                    adjudications: vec![],
                });
                (step, self.admit(step))
            }
            fn end(&mut self, a: ModelAttemptId, end: Fact, rec: Option<Rec>) {
                self.put(end);
                if let Some(recovery) = rec {
                    self.put(AttemptRecoveryRecorded {
                        attempt: a,
                        recovery,
                    });
                }
                self.put(ModelCleanupObserved {
                    attempt: a,
                    cleanup: Confirmed,
                });
            }
            fn fail(&mut self, a: ModelAttemptId, thinking: bool, rec: Rec) {
                if thinking {
                    let part = ModelPart::Text {
                        text_kind: TextKind::Thinking,
                        text: "".into(),
                        provider_options: None,
                    };
                    self.put(ModelObserved {
                        attempt: a,
                        index: 0,
                        part,
                        continuation: None,
                    });
                }
                self.put(ModelSourceFailureCaptured {
                    attempt: a,
                    failure: self.1.clone(),
                });
                self.end(
                    a,
                    ModelInterrupted {
                        attempt: a,
                        diagnostic: "ws".into(),
                    },
                    Some(rec),
                );
            }
            fn charge(&mut self, attempt: ModelAttemptId, phase: RetryTransportPhase) -> i64 {
                let due = self.2 + 250;
                self.put(RetryCharged {
                    attempt,
                    phase,
                    due_at: UnixMillis(due),
                    diagnostic: "r".into(),
                });
                due
            }
            fn act_with_fallback(
                &self,
                at: i64,
                step: StepId,
                fail: Option<ProviderFailure>,
                fallback_availability: maka_agent_facts::model::retry_transport::FallbackAvailability,
            ) -> &'static str {
                let (j, d) = (serde_json::to_string(&self.1).unwrap(), &self.1.digest);
                let req = serde_json::from_str(&format!(
                    r#"{{"schemaVersion":{SCHEMA_VERSION},"step":"{step}","composition":{{"surface":{j},"dynamicContext":[],"toolCatalogDigest":"{d}"}},"sourceCapture":{j},"sourceDigest":"{d}","effectiveSourceDigest":"{d}","provenance":{j},"adjudications":[],"steering":[],"request":{j},"protocol":"maka.agent.native.model/v1","protocolVersion":1,"recoveryContract":{j},"requestContents":[{j}],"accounting":{{"binding":{{"connection_id":"c","connection_slug":"c","model":"m"}},"modelId":"m","purpose":"main"}}}}"#,
                )).unwrap();
                let lvl = ModelLevel {
                    handoff: None,
                    request: Some(req),
                    baseline: None,
                    fallback_availability,
                    codex: false,
                    input: RunInput::Message {
                        content: MessageInput::from("hi"),
                        request_fingerprint: None,
                        source_messages: vec![],
                    },
                    compaction: CompactionLevel::Fresh {
                        prepare: false,
                        adopt: false,
                    },
                    failure: fail.map(|f| ModelFailureProtocol {
                        failure: ModelError::Provider(f),
                        transport: None,
                    }),
                };
                match next(&self.0, &Live::default(), UnixMillis(at), Some(&lvl), false) {
                    Action::SelectTransport(_, Fallback) => "fb",
                    Action::ChargeRetry(_, Primary) => "c:p",
                    Action::ChargeRetry(_, Fallback) => "c:f",
                    Action::Wait(WaitReason::Retry { .. }, Some(_)) => "wait",
                    Action::Prepare(Preparation::Prefix { .. }) => "pfx",
                    Action::Prepare(Preparation::ResumeFromHistory) => "hist",
                    Action::Terminate(Terminal::Failed) => "fail",
                    _ => "other",
                }
            }
            fn act(
                &self,
                at: i64,
                step: StepId,
                fail: Option<ProviderFailure>,
                fb: bool,
            ) -> &'static str {
                use maka_agent_facts::model::retry_transport::FallbackAvailability as FA;
                self.act_with_fallback(
                    at,
                    step,
                    fail,
                    if fb {
                        FA::WarmIdlePrimary
                    } else {
                        FA::Unavailable
                    },
                )
            }
        }

        let err = |r, rep, ret| ProviderFailure::new(r, "e", rep, None).with_retained_output(ret);
        let closed = |attempt, outcome, d: Option<&str>| ModelClosed {
            attempt,
            outcome,
            diagnostic: d.map(str::to_owned),
            usage: Default::default(),
            protocol: json!({}),
        };
        let pfx = ContentBlob::new(b"p".to_vec()).reference().clone();
        let rec_pfx = || Rec::ProjectPrefixSafe {
            prefix: pfx.clone(),
            not_before: None,
        };
        let rec_frz = Rec::FrozenRetrySafe { not_before: None };

        let (mut h, f) = (S::new(9), err(Reason::StreamTruncated, false, true));
        let (st, a) = h.step();
        h.fail(a, true, rec_pfx());
        assert_eq!(h.act(h.2 + 1, st, Some(f.clone()), true), "fb");
        h.put(ModelTransportSelected {
            attempt: a,
            phase: Fallback,
        });
        assert_eq!(h.act(h.2 + 1, st, Some(f.clone()), true), "c:f");
        let due = h.charge(a, Fallback);
        assert_eq!(h.act(due - 1, st, Some(f.clone()), true), "wait");
        assert_eq!(h.act(due, st, Some(f), true), "pfx");

        let (mut c, f) = (S::new(9), err(Reason::StreamTruncated, false, false));
        let (st, a) = c.step();
        c.fail(a, false, Rec::ContinueFromHistory { not_before: None });
        assert_eq!(c.act(c.2 + 1, st, Some(f.clone()), true), "fb");
        c.put(ModelTransportSelected {
            attempt: a,
            phase: Fallback,
        });
        let due = c.charge(a, Fallback);
        assert_eq!(c.act(due, st, Some(f), true), "hist");

        let mut j = S::new(9);
        let (s1, a1) = j.step();
        j.end(
            a1,
            closed(a1, Outcome::Error, Some("429")),
            Some(rec_frz.clone()),
        );
        assert_eq!(
            j.act(j.2 + 1, s1, Some(err(Reason::RateLimit, true, false)), true),
            "c:p"
        );
        j.2 = j.charge(a1, Primary);
        let ok1 = j.admit(s1);
        j.end(ok1, closed(ok1, Outcome::Success, None), None);
        assert_eq!(
            (j.0.retry_streak, j.0.retry_phase),
            (RetryStreak::default(), Primary)
        );
        let (s2, a2) = j.step();
        j.fail(a2, false, rec_frz.clone());
        assert_eq!(
            j.act(
                j.2 + 1,
                s2,
                Some(err(Reason::StreamTruncated, true, false)),
                true
            ),
            "fb"
        );
        j.put(ModelTransportSelected {
            attempt: a2,
            phase: Fallback,
        });
        j.2 = j.charge(a2, Fallback);
        let ok2 = j.admit(s2);
        j.end(ok2, closed(ok2, Outcome::Success, None), None);
        assert_eq!(
            (j.0.retry_streak, j.0.retry_phase),
            (RetryStreak::default(), Fallback)
        );

        let (mut b, f) = (S::new(2), err(Reason::StreamTruncated, false, true));
        for round in 0..3 {
            let (st, a) = b.step();
            b.fail(a, true, rec_pfx());
            assert_eq!(
                b.act(b.2 + 1, st, Some(f.clone()), false),
                if round < 2 { "c:p" } else { "fail" }
            );
            if round < 2 {
                b.2 = b.charge(a, Primary);
            }
        }

        let mut s = S::new(0);
        let (st, a) = s.step();
        s.end(
            a,
            closed(a, Outcome::Aborted, Some(ModelClosure::STEERED_DIAGNOSTIC)),
            Some(rec_pfx()),
        );
        assert_eq!(s.act(s.2 + 1, st, None, true), "pfx");
        assert!(!s.ok(ModelTransportSelected {
            attempt: a,
            phase: Fallback
        }));
        let due = UnixMillis(s.2 + 10);
        assert!(!s.ok(RetryCharged {
            attempt: a,
            phase: Primary,
            due_at: due,
            diagnostic: "n".into()
        }));

        let mut p = S::new(9);
        let (st, a) = p.step();
        let sum = ModelAttemptId::new();
        p.put(ProactiveSummaryPrepared {
            step: StepId::new(),
            attempt: sum,
            request: p.1.clone(),
        });
        p.put(ModelAttemptAdmitted {
            attempt: sum,
            upstream: json!({}),
        });
        p.fail(a, false, rec_frz);
        assert_eq!(
            p.act(
                p.2 + 1,
                st,
                Some(err(Reason::StreamTruncated, true, false)),
                true
            ),
            "fb"
        );
        p.put(ModelTransportSelected {
            attempt: a,
            phase: Fallback,
        });
        assert_eq!(p.0.retry_phase, Fallback);

        use maka_agent_facts::model::retry_transport::FallbackAvailability as FA;
        // DeferredImmediatePrimary stays on Primary for an isolated transient drop when budget remains,
        // but still falls back when budget.retries == 0 or once Primary retry budget is exhausted.
        let mut d = S::new(9);
        let (st, a) = d.step();
        d.fail(a, false, Rec::FrozenRetrySafe { not_before: None });
        assert_eq!(
            d.act_with_fallback(
                d.2 + 1,
                st,
                Some(err(Reason::StreamTruncated, true, false)),
                FA::DeferredImmediatePrimary
            ),
            "c:p"
        );

        let mut z = S::new(0);
        let (st, a) = z.step();
        z.fail(a, false, Rec::FrozenRetrySafe { not_before: None });
        assert_eq!(
            z.act_with_fallback(
                z.2 + 1,
                st,
                Some(err(Reason::StreamTruncated, true, false)),
                FA::DeferredImmediatePrimary
            ),
            "fb"
        );

        let mut ex = S::new(1);
        let (st, a1) = ex.step();
        ex.end(
            a1,
            closed(a1, Outcome::Error, Some("429")),
            Some(Rec::FrozenRetrySafe { not_before: None }),
        );
        assert_eq!(
            ex.act_with_fallback(
                ex.2 + 1,
                st,
                Some(err(Reason::RateLimit, true, false)),
                FA::DeferredImmediatePrimary
            ),
            "c:p"
        );
        ex.2 = ex.charge(a1, Primary);
        let a2 = ex.admit(st);
        ex.end(
            a2,
            closed(a2, Outcome::Error, Some("429")),
            Some(Rec::FrozenRetrySafe { not_before: None }),
        );
        assert_eq!(
            ex.act_with_fallback(
                ex.2 + 1,
                st,
                Some(err(Reason::RateLimit, true, false)),
                FA::DeferredImmediatePrimary
            ),
            "fb"
        );
    }

    #[test]
    fn active_wait_defers_accept_cell_final_until_wait_settles() {
        use maka_agent_facts::{
            accounting::Outcome,
            cells::{CellEvent, CellOwner, CellVmBinding, SessionPublication},
            durable::{Fact::*, RecordedFact, ToolDecision, ToolDisplay},
            model::{ModelPart, ModelToolCall, ModelUsage, ToolInput},
            tool_call::ToolSettlement,
            tools::ToolSemantics,
        };
        use maka_plugin_core::operation::OperationCleanup::Confirmed;

        let src = ContentBlob::new(Vec::new()).reference().clone();
        let (d, n, b, j) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            serde_json::to_string(&src).unwrap(),
        );
        let spec: RunSpec = serde_json::from_str(&format!(
            r#"{{"schemaVersion":{SCHEMA_VERSION},"sessionId":"cell-wait","owner":{{"deployment":"{d}","namespace":["{n}"]}},"turnId":"t","origin":{{"kind":"local"}},"trigger":{{"kind":"message","message_id":"m"}},"workspace":"/","permissionBasis":{{"boundaryRevision":0,"binding":{{"id":"{b}","permissionEpoch":0}}}},"permissionCeiling":{{"sandbox":{{"kind":"disabled"}},"approval":{{"kind":"never"}}}},"backend":{{"kind":"model","binding":{{"connection_id":"c","connection_slug":"c","model":"m"}},"descriptor":{j}}},"collaboration":"agent","language":"en","toolDiscovery":false,"systemPrompt":{j},"toolSelection":{j},"input":{j},"budget":{{"retries":1}}}}"#,
        ))
        .unwrap();
        let run = RunId::new();
        let mut view = RunView::admitted(run, spec).unwrap();
        let mut rev = 1u64;
        let mut put = |view: &mut RunView, fact: Fact| {
            view.apply(&RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: rev,
                at: UnixMillis((rev as i64) * 10),
                fact,
            })
            .expect("fact applies");
            rev += 1;
        };
        put(&mut view, RunAdmitted { spec: src.clone() });

        let step1 = StepId::new();
        let attempt1 = ModelAttemptId::new();
        put(
            &mut view,
            StepPrepared {
                step: step1,
                request: src.clone(),
                adjudications: vec![],
            },
        );
        put(
            &mut view,
            ModelAttemptPrepared {
                attempt: attempt1,
                step: step1,
            },
        );
        put(
            &mut view,
            ModelAttemptAdmitted {
                attempt: attempt1,
                upstream: json!({}),
            },
        );
        let exec_key = ToolKey {
            attempt: attempt1,
            call: "call-exec".into(),
        };
        put(
            &mut view,
            ModelObserved {
                attempt: attempt1,
                index: 0,
                part: ModelPart::ToolCall {
                    call: ModelToolCall {
                        id: exec_key.call.clone(),
                        name: "exec".into(),
                        input: ToolInput::Json(json!({"code": "await sleep(1000)"})),
                        provider_options: None,
                        provider_executed: false,
                    },
                },
                continuation: None,
            },
        );
        put(
            &mut view,
            ModelClosed {
                attempt: attempt1,
                outcome: Outcome::Success,
                usage: ModelUsage::default(),
                diagnostic: None,
                protocol: json!({}),
            },
        );
        put(
            &mut view,
            ModelCleanupObserved {
                attempt: attempt1,
                cleanup: Confirmed,
            },
        );
        put(
            &mut view,
            ToolDecided {
                tool: exec_key.clone(),
                decision: ToolDecision::Approved {
                    input: src.clone(),
                    semantics: ToolSemantics::Parallel,
                    resources: vec![],
                    approval: None,
                    display: ToolDisplay {
                        title: None,
                        presentation: None,
                    },
                },
            },
        );
        put(
            &mut view,
            ToolAdmitted {
                tool: exec_key.clone(),
            },
        );
        let link = AgentStepLink {
            run,
            step: step1,
            attempt: attempt1,
        };
        let cell_id = CellId::for_agent(link, &exec_key.call);
        put(
            &mut view,
            Cell {
                event: CellEvent::Started {
                    cell: cell_id,
                    owner: CellOwner::Agent {
                        link,
                        call: exec_key.call.clone(),
                    },
                    source: src.clone(),
                },
            },
        );
        put(
            &mut view,
            Cell {
                event: CellEvent::VmBound {
                    cell: cell_id,
                    binding: CellVmBinding {
                        runtime: "v8".into(),
                        version: 1,
                        descriptor: src.clone(),
                    },
                },
            },
        );
        put(
            &mut view,
            LocalToolReturned {
                tool: exec_key.clone(),
                result: src.clone(),
                is_error: false,
                settlement: ToolSettlement::Returned,
                cell_observation: None,
            },
        );
        put(
            &mut view,
            ToolResultAccepted {
                tool: exec_key,
                outcome: AcceptedResult::Succeeded,
                result: src.clone(),
            },
        );

        let step2 = StepId::new();
        let attempt2 = ModelAttemptId::new();
        put(
            &mut view,
            StepPrepared {
                step: step2,
                request: src.clone(),
                adjudications: vec![],
            },
        );
        put(
            &mut view,
            ModelAttemptPrepared {
                attempt: attempt2,
                step: step2,
            },
        );
        put(
            &mut view,
            ModelAttemptAdmitted {
                attempt: attempt2,
                upstream: json!({}),
            },
        );
        let other_cell_id = CellId::for_agent(
            AgentStepLink {
                run,
                step: step2,
                attempt: attempt2,
            },
            "other-cell",
        );
        let other_wait_key = ToolKey {
            attempt: attempt2,
            call: "call-wait-other".into(),
        };
        put(
            &mut view,
            ModelObserved {
                attempt: attempt2,
                index: 0,
                part: ModelPart::ToolCall {
                    call: ModelToolCall {
                        id: other_wait_key.call.clone(),
                        name: "wait".into(),
                        input: ToolInput::Json(json!({"cell_id": other_cell_id.to_string()})),
                        provider_options: None,
                        provider_executed: false,
                    },
                },
                continuation: None,
            },
        );
        put(
            &mut view,
            Cell {
                event: CellEvent::Completed {
                    cell: cell_id,
                    result: src.clone(),
                    publication: SessionPublication {
                        values: BTreeMap::new(),
                        loaded_tools: None,
                    },
                },
            },
        );

        let now = UnixMillis(10_000);
        // A wait targeting a different cell must not defer AcceptCellFinal.
        assert!(matches!(
            next(&view, &Live::default(), now, None, false),
            Action::AcceptCellFinal(id) if id == cell_id
        ));

        let wait_key = ToolKey {
            attempt: attempt2,
            call: "call-wait-target".into(),
        };
        put(
            &mut view,
            ModelObserved {
                attempt: attempt2,
                index: 1,
                part: ModelPart::ToolCall {
                    call: ModelToolCall {
                        id: wait_key.call.clone(),
                        name: "wait".into(),
                        input: ToolInput::Json(json!({"cell_id": cell_id.to_string()})),
                        provider_options: None,
                        provider_executed: false,
                    },
                },
                continuation: None,
            },
        );
        put(
            &mut view,
            ModelClosed {
                attempt: attempt2,
                outcome: Outcome::Success,
                usage: ModelUsage::default(),
                diagnostic: None,
                protocol: json!({}),
            },
        );
        put(
            &mut view,
            ModelCleanupObserved {
                attempt: attempt2,
                cleanup: Confirmed,
            },
        );
        // Before dispatch, reconcile decides the wait instead of queueing AcceptCellFinal.
        assert!(!matches!(
            next(&view, &Live::default(), now, None, false),
            Action::AcceptCellFinal(id) if id == cell_id
        ));

        put(
            &mut view,
            ToolDecided {
                tool: wait_key.clone(),
                decision: ToolDecision::Approved {
                    input: src.clone(),
                    semantics: ToolSemantics::Parallel,
                    resources: vec![],
                    approval: None,
                    display: ToolDisplay {
                        title: None,
                        presentation: None,
                    },
                },
            },
        );
        put(
            &mut view,
            ToolAdmitted {
                tool: wait_key.clone(),
            },
        );
        let mut busy_live = Live::default();
        busy_live.work.insert(WorkKey::Tool(wait_key.clone()));
        assert!(!matches!(
            next(&view, &busy_live, now, None, false),
            Action::AcceptCellFinal(id) if id == cell_id
        ));

        // A wait stuck in ToolSettlement::Unknown after restart must not block AcceptCellFinal.
        let mut unknown_view = view.clone();
        let next_rev = unknown_view.revision + 1;
        unknown_view
            .apply(&RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: next_rev,
                at: UnixMillis((next_rev as i64) * 10),
                fact: LocalToolReturned {
                    tool: wait_key.clone(),
                    result: src.clone(),
                    is_error: false,
                    settlement: ToolSettlement::Unknown,
                    cell_observation: None,
                },
            })
            .expect("unknown local return applies");
        assert!(matches!(
            next(&unknown_view, &Live::default(), now, None, false),
            Action::AcceptCellFinal(id) if id == cell_id
        ));

        put(
            &mut view,
            LocalToolReturned {
                tool: wait_key.clone(),
                result: src.clone(),
                is_error: false,
                settlement: ToolSettlement::Returned,
                cell_observation: None,
            },
        );
        assert!(matches!(
            next(&view, &Live::default(), now, None, false),
            Action::Accept(ref key, AcceptedResult::Succeeded) if key == &wait_key
        ));

        put(
            &mut view,
            ToolResultAccepted {
                tool: wait_key,
                outcome: AcceptedResult::Succeeded,
                result: src,
            },
        );
        assert!(matches!(
            next(&view, &Live::default(), now, None, false),
            Action::AcceptCellFinal(id) if id == cell_id
        ));
    }

    #[test]
    fn required_tool_choice_stop_without_tools_triggers_one_fallback_and_blocks_early_final_reply()
    {
        use maka_agent_facts::{accounting::Outcome, model::ModelFinishReason};
        use maka_plugin_core::composition::InstanceId;
        use maka_sandbox::workspace::{BindingStamp, PermissionBasis};

        let source = ContentBlob::new(Vec::new()).reference().clone();
        let step1 = StepId::new();
        let attempt1 = ModelAttemptId::new();
        let mut view = RunView::admitted(
            RunId::new(),
            RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: "baka-fallback".into(),
                owner: RunOwner {
                    deployment: Uuid::new_v4(),
                    namespace: InstanceId(vec![Uuid::new_v4()]),
                },
                turn_id: "turn-1".into(),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: "msg-1".into(),
                },
                workspace: "/".into(),
                permission_basis: PermissionBasis {
                    boundary_revision: 0,
                    binding: BindingStamp {
                        id: Uuid::new_v4(),
                        permission_epoch: 0,
                    },
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Model {
                    binding: maka_agent_facts::execution::ModelBinding {
                        host_root_id: None,
                        connection_id: "c1".into(),
                        connection_slug: "c1".into(),
                        model: "m1".into(),
                    },
                    descriptor: source.clone(),
                },
                collaboration: Default::default(),
                language: Default::default(),
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                automatic_memory_epoch: None,
                memory_admission: Default::default(),
                memory_projection: None,
                work_facts_delta: None,
                system_prompt: source.clone(),
                tool_selection: source.clone(),
                input: source.clone(),
                budget: maka_agent_facts::durable::Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            },
        )
        .unwrap();
        let protocol = serde_json::to_value(maka_agent_facts::context::ModelClosureProtocol {
            model_time_ms: None,
            finish_reason: ModelFinishReason::Stop,
            provider_options: None,
            cache_read_reported: None,
            response_id: None,
            model: None,
            timestamp: None,
            compaction: None,
            summary: None,
        })
        .unwrap();
        for fact in [
            Fact::RunAdmitted {
                spec: source.clone(),
            },
            Fact::StepPrepared {
                step: step1,
                request: source.clone(),
                adjudications: vec![],
            },
            Fact::ModelAttemptPrepared {
                attempt: attempt1,
                step: step1,
            },
            Fact::ModelAttemptAdmitted {
                attempt: attempt1,
                upstream: serde_json::Value::Null,
            },
            Fact::ModelClosed {
                attempt: attempt1,
                outcome: Outcome::Success,
                diagnostic: None,
                usage: Default::default(),
                protocol,
            },
            Fact::ModelCleanupObserved {
                attempt: attempt1,
                cleanup: OperationCleanup::Confirmed,
            },
        ] {
            let recorded = maka_agent_facts::durable::RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: maka_agent_facts::durable::FactId::new(),
                run: view.run,
                revision: view.revision + 1,
                at: UnixMillis(1_000),
                fact,
            };
            view.apply(&recorded).unwrap();
        }
        let mut request = RequestSpec {
            schema_version: SCHEMA_VERSION,
            step: step1,
            composition: maka_agent_facts::composition::RequestComposition {
                surface: source.clone(),
                dynamic_context: vec![],
                tool_catalog_digest: source.digest.clone(),
                provider_options: None,
                max_output_tokens: None,
            },
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: true,
            required_tool_fallback_of: None,
            source_capture: source.clone(),
            source_digest: source.digest.clone(),
            effective_source_digest: source.digest.clone(),
            provenance: source.clone(),
            tool_contracts: None,
            projection: None,
            adjudications: vec![],
            steering: vec![],
            request: source,
            protocol: "policy".into(),
            protocol_version: 1,
            recovery_contract: ContentBlob::new(Vec::new()).reference().clone(),
            request_contents: vec![],
            accounting: maka_agent_facts::accounting::ModelEvidence {
                purpose: maka_agent_facts::context::ModelPurpose::Main,
                model_id: "m1".into(),
                binding: maka_agent_facts::execution::ModelBinding {
                    host_root_id: None,
                    connection_id: "c1".into(),
                    connection_slug: "c1".into(),
                    model: "m1".into(),
                },
                quote: None,
            },
        };
        let mut model = ModelLevel {
            handoff: None,
            input: RunInput::Message {
                content: MessageInput::from("hi"),
                request_fingerprint: None,
                source_messages: vec![],
            },
            compaction: CompactionLevel::None,
            baseline: None,
            request: Some(request.clone()),
            failure: None,
            fallback_availability:
                maka_agent_facts::model::retry_transport::FallbackAvailability::DeferredImmediatePrimary,
            codex: false,
        };
        let now = UnixMillis(1_000);

        assert!(!final_reply(&view, &request, now));
        assert!(matches!(
            next(&view, &Live::default(), now, Some(&model), false),
            Action::Prepare(Preparation::RequiredToolFallback { attempt }) if attempt == attempt1
        ));

        request.required_tool_fallback_of = Some(attempt1);
        model.request = Some(request.clone());
        assert!(final_reply(&view, &request, now));
        assert!(matches!(
            next(&view, &Live::default(), now, Some(&model), false),
            Action::Terminate(Terminal::Completed)
        ));

        // Carry-forward check: Stop -> RequiredToolFallback -> non-terminal tool -> ToolContinuation -> Stop must complete without a second fallback.
        let step2 = StepId::new();
        let attempt2 = ModelAttemptId::new();
        let tool_key = maka_agent_facts::durable::ToolKey {
            attempt: attempt2,
            call: "call-read-1".into(),
        };
        let tool_protocol = serde_json::to_value(maka_agent_facts::context::ModelClosureProtocol {
            model_time_ms: None,
            finish_reason: ModelFinishReason::ToolCalls,
            provider_options: None,
            cache_read_reported: None,
            response_id: None,
            model: None,
            timestamp: None,
            compaction: None,
            summary: None,
        })
        .unwrap();
        let stop_protocol = serde_json::to_value(maka_agent_facts::context::ModelClosureProtocol {
            model_time_ms: None,
            finish_reason: ModelFinishReason::Stop,
            provider_options: None,
            cache_read_reported: None,
            response_id: None,
            model: None,
            timestamp: None,
            compaction: None,
            summary: None,
        })
        .unwrap();
        let step3 = StepId::new();
        let attempt3 = ModelAttemptId::new();
        for fact in [
            Fact::StepPrepared {
                step: step2,
                request: request.request.clone(),
                adjudications: vec![],
            },
            Fact::ModelAttemptPrepared {
                attempt: attempt2,
                step: step2,
            },
            Fact::ModelAttemptAdmitted {
                attempt: attempt2,
                upstream: serde_json::Value::Null,
            },
            Fact::ModelObserved {
                attempt: attempt2,
                index: 0,
                continuation: None,
                part: maka_agent_facts::model::ModelPart::ToolCall {
                    call: maka_agent_facts::model::ModelToolCall {
                        id: "call-read-1".into(),
                        name: "SendUser".into(),
                        input: maka_agent_facts::model::ToolInput::Json(serde_json::json!({})),
                        provider_options: None,
                        provider_executed: false,
                    },
                },
            },
            Fact::ModelClosed {
                attempt: attempt2,
                outcome: Outcome::Success,
                diagnostic: None,
                usage: Default::default(),
                protocol: tool_protocol,
            },
            Fact::ModelCleanupObserved {
                attempt: attempt2,
                cleanup: OperationCleanup::Confirmed,
            },
            Fact::ToolDecided {
                tool: tool_key.clone(),
                decision: maka_agent_facts::durable::ToolDecision::Approved {
                    input: request.request.clone(),
                    semantics: maka_agent_facts::tools::ToolSemantics::Parallel,
                    resources: vec![],
                    approval: None,
                    display: maka_agent_facts::durable::ToolDisplay {
                        title: None,
                        presentation: None,
                    },
                },
            },
            Fact::ToolAdmitted {
                tool: tool_key.clone(),
            },
            Fact::LocalToolReturned {
                tool: tool_key.clone(),
                result: request.request.clone(),
                is_error: false,
                settlement: maka_agent_facts::tool_call::ToolSettlement::Returned,
                cell_observation: None,
            },
            Fact::ToolResultAccepted {
                tool: tool_key,
                outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                result: request.request.clone(),
            },
            Fact::StepPrepared {
                step: step3,
                request: request.request.clone(),
                adjudications: vec![],
            },
            Fact::ModelAttemptPrepared {
                attempt: attempt3,
                step: step3,
            },
            Fact::ModelAttemptAdmitted {
                attempt: attempt3,
                upstream: serde_json::Value::Null,
            },
            Fact::ModelClosed {
                attempt: attempt3,
                outcome: Outcome::Success,
                diagnostic: None,
                usage: Default::default(),
                protocol: stop_protocol,
            },
            Fact::ModelCleanupObserved {
                attempt: attempt3,
                cleanup: OperationCleanup::Confirmed,
            },
        ] {
            let recorded = maka_agent_facts::durable::RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: maka_agent_facts::durable::FactId::new(),
                run: view.run,
                revision: view.revision + 1,
                at: UnixMillis(2_000),
                fact,
            };
            view.apply(&recorded).unwrap();
        }
        let mut request3 = request.clone();
        request3.step = step3;
        request3.required_tool_choice = true;
        request3.required_tool_fallback_of = Some(attempt1);
        model.request = Some(request3.clone());
        assert!(final_reply(&view, &request3, now));
        assert!(matches!(
            next(&view, &Live::default(), now, Some(&model), false),
            Action::Terminate(Terminal::Completed)
        ));
    }

    #[tokio::test]
    async fn engine_drive_surfaces_local_authorization_refusal_without_unsupported_protocol_blocker()
     {
        use crate::ports::ModelObservation;
        use futures_util::stream;
        use maka_agent_facts::{
            accounting::ModelEvidence,
            composition::RequestComposition,
            context::ModelPurpose,
            input::{MessageInput, RunInput},
        };
        use maka_model::ModelError;

        struct LocalAuthPorts {
            store: Store,
            cause: String,
            confirm_cleanup: bool,
            assessed: Arc<std::sync::atomic::AtomicBool>,
        }

        impl DriverPorts for LocalAuthPorts {
            fn handoff_checkpoint<'a>(
                &'a self,
                _view: &'a RunView,
                _baseline: ContentBlob,
                _target: maka_agent_facts::configuration::ModelSelection,
                _candidate: Option<maka_agent_facts::context::SummaryOrigin>,
            ) -> BoxFuture<'a, Result<(), RunError>> {
                unreachable!("no handoff expected")
            }
            fn external(&self) -> Option<Arc<dyn ExternalPorts>> {
                None
            }
            fn cells(&self) -> Option<Arc<dyn CellPorts>> {
                None
            }
            fn publication(&self) -> Option<Arc<dyn ExternalPublicationPorts>> {
                None
            }
            fn now(&self) -> UnixMillis {
                UnixMillis(2_000)
            }
            fn prepare_step(
                self: Arc<Self>,
                view: RunView,
                _preparation: Preparation,
            ) -> BoxFuture<'static, Result<PreparedStep, RunError>> {
                Box::pin(async move {
                    let surface = ContentBlob::json(&json!({
                        "systemPrompt": null,
                        "tools": [],
                        "sources": [],
                    }))
                    .expect("surface blob");
                    let provenance = ContentBlob::json(&json!({
                        "resumeModel": null,
                        "compactionRequest": null,
                        "codexPreflight": null,
                        "estimatedInputTokens": 0,
                        "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                        "modelContext": null,
                        "previousCheckpointId": null,
                    }))
                    .expect("provenance blob");
                    let empty = ContentBlob::json(&json!({})).expect("empty blob");
                    let reference = empty.reference().clone();
                    let request = RequestSpec {
                        schema_version: SCHEMA_VERSION,
                        step: StepId::new(),
                        composition: RequestComposition {
                            surface: surface.reference().clone(),
                            dynamic_context: vec![],
                            tool_catalog_digest: crate::digest(&Vec::<serde_json::Value>::new())
                                .expect("tool digest"),
                            provider_options: None,
                            max_output_tokens: None,
                        },
                        summary_repair_of: None,
                        compaction_recovery: None,
                        required_tool_choice: false,
                        required_tool_fallback_of: None,
                        source_capture: reference.clone(),
                        source_digest: reference.digest.clone(),
                        effective_source_digest: reference.digest.clone(),
                        provenance: provenance.reference().clone(),
                        tool_contracts: None,
                        projection: None,
                        adjudications: vec![],
                        steering: vec![],
                        request: reference.clone(),
                        protocol: "maka.test".into(),
                        protocol_version: 1,
                        recovery_contract: reference.clone(),
                        request_contents: vec![],
                        accounting: ModelEvidence {
                            binding: match &view.spec.backend {
                                BackendSpec::Model { binding, .. } => binding.clone(),
                                other => panic!("expected model backend, got {other:?}"),
                            },
                            model_id: "m".into(),
                            purpose: ModelPurpose::Main,
                            quote: None,
                        },
                    };
                    Ok(PreparedStep {
                        notifications: vec![],
                        request,
                        contents: vec![surface, provenance, empty],
                        steering: None,
                        prompt: None,
                    })
                })
            }
            fn assess_recovery<'a>(
                &'a self,
                _view: &'a RunView,
                _attempt: ModelAttemptId,
                _request: RequestSpec,
            ) -> BoxFuture<'a, Result<RecoveryEvidence, RunError>> {
                self.assessed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async {
                    Ok(RecoveryEvidence {
                        recovery: AttemptRecovery::Blocked {
                            diagnostic: "cleanup unconfirmed".into(),
                        },
                        contents: vec![],
                    })
                })
            }
            fn validate_transport_selection<'a>(
                &'a self,
                _view: &'a RunView,
                _attempt: ModelAttemptId,
                _phase: maka_agent_facts::model::retry_transport::RetryTransportPhase,
            ) -> BoxFuture<'a, Result<(), RunError>> {
                unreachable!("no transport validation expected")
            }
            fn start_model(
                &self,
                run: RunId,
                _attempt: ModelAttemptId,
                _input: AdmittedModelInput,
                witness: crate::ModelWitness,
            ) -> BoxFuture<'_, Result<ModelConnection, RunError>> {
                let store = self.store.clone();
                let cause = self.cause.clone();
                let confirm_cleanup = self.confirm_cleanup;
                Box::pin(async move {
                    if !confirm_cleanup {
                        return Ok(Box::pin(stream::once(async move {
                            Err(RunError::Model(ModelError::LocalAuthorization(cause)))
                        })) as ModelConnection);
                    }
                    let fact = witness
                        .cleanup(OperationCleanup::Confirmed, UnixMillis(2_001))
                        .await?;
                    assert!(store.fact(run, fact).await?.is_some());
                    Ok(Box::pin(stream::iter(vec![
                        Ok(ModelObservation::Recorded { fact }),
                        Err(RunError::Model(ModelError::LocalAuthorization(cause))),
                    ])) as ModelConnection)
                })
            }
            fn observe_model(
                &self,
                _run: RunId,
                _attempt: ModelAttemptId,
                _descriptor: ContentRef,
                _after_index: u64,
                _witness: crate::ModelWitness,
            ) -> BoxFuture<'_, Result<ModelConnection, RunError>> {
                unreachable!("no model observation expected")
            }
            fn decide_tool<'a>(
                &'a self,
                _view: &'a RunView,
                _tool: &'a Tool,
            ) -> BoxFuture<'a, Result<PreparedDecision, RunError>> {
                unreachable!("no tool decision expected")
            }
            fn validate_tool<'a>(
                &'a self,
                _view: &'a RunView,
                _tool: &'a Tool,
            ) -> BoxFuture<'a, Result<ToolValidation, RunError>> {
                unreachable!("no tool validation expected")
            }
            fn lookup_original(
                &self,
                _run: RunId,
                _key: ToolKey,
            ) -> BoxFuture<'_, Result<OriginalLookup, RunError>> {
                unreachable!("no original lookup expected")
            }
            fn dispatch_tool(
                &self,
                _run: RunId,
                _tool: Tool,
            ) -> BoxFuture<'_, Result<DispatchOutcome, RunError>> {
                unreachable!("no tool dispatch expected")
            }
            fn observe_operation(
                &self,
                _reference: RecoveryRef,
            ) -> BoxFuture<'_, Result<OperationReply, RunError>> {
                unreachable!("no operation observation expected")
            }
            fn cancel_live(&self, _run: RunId) {}
            fn cancel_model(
                &self,
                _run: RunId,
                _attempt: ModelAttemptId,
            ) -> BoxFuture<'_, Result<(), RunError>> {
                Box::pin(async { Ok(()) })
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root = RootStore::open(root_owner, &migrations)
            .await
            .expect("open root");
        let data = root.data_writer().expect("data writer");
        let store = Store::new(
            data.clone(),
            DriverDomain::new(data).expect("driver domain"),
        )
        .expect("store");
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .expect("owner");
        let cause = "model input preparation failed: source authority changed: selected tool mcp__magpie__call_tool internal binding changed";
        async fn admit_model_run(
            root: &RootStore,
            store: Store,
            owner: RunOwner,
            session: &'static str,
        ) -> RunId {
            root.create_session(
                session,
                &format!("fp-{session}"),
                &json!({"title": session, "labels": [], "pinned": false}),
                1_000,
            )
            .await
            .expect("create session");
            let empty = ContentBlob::json(&json!({})).expect("empty blob");
            let input = ContentBlob::json(&RunInput::Message {
                content: MessageInput::from("hi"),
                source_messages: vec![],
                request_fingerprint: Some(format!("fp-{session}")),
            })
            .expect("input blob");
            let spec: RunSpec = serde_json::from_value(json!({
                "schemaVersion": SCHEMA_VERSION,
                "sessionId": session,
                "owner": owner,
                "turnId": format!("t-{session}"),
                "origin": { "kind": "local" },
                "trigger": { "kind": "message", "message_id": format!("m-{session}") },
                "workspace": "/",
                "permissionBasis": {
                    "boundaryRevision": 0,
                    "binding": { "id": Uuid::new_v4(), "permissionEpoch": 0 }
                },
                "permissionCeiling": {
                    "sandbox": { "kind": "disabled" },
                    "approval": { "kind": "never" }
                },
                "backend": {
                    "kind": "model",
                    "binding": { "connection_id": "c", "connection_slug": "c", "model": "m" },
                    "descriptor": empty.reference()
                },
                "collaboration": "agent",
                "language": "en",
                "toolDiscovery": false,
                "systemPrompt": empty.reference(),
                "toolSelection": empty.reference(),
                "input": input.reference(),
                "budget": { "retries": 0 }
            }))
            .expect("spec");
            let run = RunId::new();
            store
                .admit(Admission::with_identity(
                    run,
                    spec,
                    UnixMillis(1_000),
                    vec![input, empty],
                ))
                .await
                .expect("admit run");
            run
        }

        let engine = Engine::new(store.clone());

        // Confirmed cleanup: local authorization refusal is returned directly so queue failure
        // settles the Run with its real diagnostic and zero recovery blockers.
        let confirmed_run =
            admit_model_run(&root, store.clone(), owner.clone(), "s_local_auth_ok").await;
        let confirmed_claim = store.claim(confirmed_run).await.expect("claim");
        let confirmed_assessed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let confirmed_ports: Arc<dyn DriverPorts> = Arc::new(LocalAuthPorts {
            store: store.clone(),
            cause: cause.into(),
            confirm_cleanup: true,
            assessed: confirmed_assessed.clone(),
        });
        let err = match engine
            .drive(
                confirmed_claim.clone(),
                confirmed_ports,
                CancellationToken::new(),
            )
            .await
        {
            Err(err) => err,
            Ok(other) => {
                let facts = store.history(confirmed_run, 0, 64).await.expect("history");
                panic!(
                    "local authorization refusal must return directly: {other:?}; facts={facts:?}"
                );
            }
        };
        assert!(!confirmed_assessed.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            matches!(&err, RunError::Model(ModelError::LocalAuthorization(message)) if message == cause),
            "unexpected error: {err:?}"
        );
        let diagnostic = format!("Maka could not continue this turn: {err}");
        let exit = engine
            .fail_after_driver_error(&confirmed_claim, diagnostic.clone(), UnixMillis(2_002))
            .await
            .expect("fail_after_driver_error settles run");
        assert!(matches!(
            exit,
            DriverExit::Terminal {
                run,
                terminal: Terminal::Failed,
            } if run == confirmed_run
        ));
        let view = store.frontier(confirmed_run).await.expect("frontier");
        assert_eq!(view.terminal, Some(Terminal::Failed));
        assert!(!view.blocks_followup());
        assert!(view.blockers.is_empty());
        let facts = store
            .history(confirmed_run, 0, 64)
            .await
            .expect("run history");
        assert!(
            facts.iter().any(|recorded| matches!(
                &recorded.fact,
                Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    diagnostic: Some(recorded_diag),
                } if recorded_diag == &diagnostic
                    && recorded_diag.contains("selected tool mcp__magpie__call_tool internal binding changed")
                    && !recorded_diag.contains("adapter supplied no safe interrupted-attempt recovery evidence")
            )),
            "expected RunTerminated with concrete local authorization diagnostic, got: {facts:?}"
        );

        // Unconfirmed cleanup: keep the refusal on the interruption/reconciliation path rather
        // than terminating past an admitted attempt whose cleanup was never confirmed.
        let unconfirmed_run =
            admit_model_run(&root, store.clone(), owner, "s_local_auth_pending").await;
        let unconfirmed_claim = store.claim(unconfirmed_run).await.expect("claim");
        let unconfirmed_assessed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let unconfirmed_ports: Arc<dyn DriverPorts> = Arc::new(LocalAuthPorts {
            store: store.clone(),
            cause: cause.into(),
            confirm_cleanup: false,
            assessed: unconfirmed_assessed.clone(),
        });
        let unconfirmed_res = engine
            .drive(
                unconfirmed_claim,
                unconfirmed_ports,
                CancellationToken::new(),
            )
            .await;
        assert!(
            !matches!(
                unconfirmed_res,
                Err(RunError::Model(ModelError::LocalAuthorization(_)))
            ),
            "unconfirmed attempt must not bypass cleanup gating: {unconfirmed_res:?}"
        );
        assert!(unconfirmed_assessed.load(std::sync::atomic::Ordering::SeqCst));
        let unconfirmed_view = store.frontier(unconfirmed_run).await.expect("frontier");
        assert!(
            unconfirmed_view
                .attempts
                .values()
                .any(|attempt| attempt.interrupted.is_some()),
            "expected interruption recorded while cleanup is unconfirmed"
        );
    }
}
