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

use super::{DriverExit, exit, termination_facts};
use crate::{
    Engine, RunError,
    reconcile::{self, Action, Live},
};
use maka_agent_facts::durable::*;
use maka_agent_state::{
    ContentBlob, DriverClaim,
    fold::{RunView, tool_key},
};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, Receipt};

fn portless_reconciliation(view: &RunView, at: UnixMillis, complete_at_budget: bool) -> Action {
    let live = Live {
        observed: if complete_at_budget {
            Default::default()
        } else {
            view.tools.values().map(|tool| tool.key.clone()).collect()
        },
        looked_up: view.tools.values().map(|tool| tool.key.clone()).collect(),
        publication_prepared: view
            .external
            .as_ref()
            .and_then(|task| task.publication.as_ref())
            .map(|publication| std::iter::once(publication.id).collect())
            .unwrap_or_default(),
        publication_looked_up: view
            .external
            .as_ref()
            .and_then(|task| task.publication.as_ref())
            .map(|publication| publication.items.values().map(|item| item.key).collect())
            .unwrap_or_default(),
        publication_observed: view
            .external
            .as_ref()
            .and_then(|task| task.publication.as_ref())
            .map(|publication| publication.items.values().map(|item| item.key).collect())
            .unwrap_or_default(),
        ..Live::default()
    };
    reconcile::next(view, &live, at, None, complete_at_budget)
}

impl Engine {
    /// Close the lost conversation turn without acknowledging the original tool's physical cleanup.
    pub async fn interrupt_external_returns(
        &self,
        claim: &DriverClaim,
        view: &RunView,
        task: ExternalTaskId,
        calls: &std::collections::BTreeMap<uuid::Uuid, maka_agent_facts::cells::CellId>,
        at: UnixMillis,
    ) -> Result<Option<DriverExit>, RunError> {
        use maka_agent_facts::external_effects::{ExternalEffectEvent, ExternalEffectKey};
        let mut facts: Vec<_> = calls
            .iter()
            .map(|(&operation, &cell)| Fact::ExternalEffect {
                event: ExternalEffectEvent::ReturnUnavailable {
                    key: ExternalEffectKey { task, operation },
                    cell,
                },
            })
            .collect();
        let terminal = if view.stopped || view.cancelled_by_risk {
            Terminal::Cancelled
        } else {
            Terminal::Failed
        };
        facts.extend(termination_facts(
            view,
            terminal,
            Some("The original tool result could not be recovered.".into()),
        ));
        if self.publish(Some(claim), view, facts, vec![], at).await? {
            return Ok(Some(exit(&self.store.frontier(claim.run()).await?)));
        }
        Ok(None)
    }

    /// Fail a Run whose driver stopped with an error, so its session can admit queued work.
    pub async fn fail_after_driver_error(
        &self,
        claim: &DriverClaim,
        diagnostic: String,
        at: UnixMillis,
    ) -> Result<DriverExit, RunError> {
        loop {
            let view = self.store.frontier(claim.run()).await?;
            if view.terminal.is_some() {
                return Ok(exit(&view));
            }
            let terminal = if view.cancelled_by_risk
                || (view.stopped
                    && view.external.as_ref().is_some_and(|task| {
                        task.admitted
                            && task.closed.is_none()
                            && task.cleanup == OperationCleanup::Confirmed
                            && task.effects.values().all(|effect| !effect.unsettled())
                    })) {
                Terminal::Cancelled
            } else {
                Terminal::Failed
            };
            let mut facts: Vec<Fact> = view
                .waits
                .iter()
                .filter(|(_, wait)| wait.satisfied.is_none() && wait.cancelled.is_none())
                .map(|(wait, _)| Fact::WaitCancelled {
                    wait: *wait,
                    diagnostic: diagnostic.clone(),
                })
                .collect();
            if terminal == Terminal::Failed && view.recovery_failure().is_none() {
                for (attempt, state) in &view.attempts {
                    if state.closed.is_none()
                        && state.interrupted.is_none()
                        && (view.current_attempt == Some(*attempt)
                            || view.proactive_summary == Some(*attempt))
                    {
                        facts.push(Fact::ModelInterrupted {
                            attempt: *attempt,
                            diagnostic: diagnostic.clone(),
                        });
                    }
                }
                if let Some(task) = &view.external {
                    if !view.external_terminal_allowed(&Terminal::Failed) {
                        for (operation, effect) in &task.effects {
                            if effect.unsettled() {
                                facts.push(Fact::Blocked {
                                    blocker: BlockerId::new(),
                                    reason: BlockerKind::ExternalEffectUnknown {
                                        task: task.task,
                                        operation: *operation,
                                    },
                                });
                            }
                        }
                        if task.closed.is_none()
                            && !(view.stopped && task.cleanup == OperationCleanup::Confirmed)
                        {
                            facts.push(Fact::Blocked {
                                blocker: BlockerId::new(),
                                reason: BlockerKind::ExternalTaskUnobservable {
                                    descriptor: task.descriptor.clone(),
                                },
                            });
                        }
                    }
                    if let Some(publication) = &task.publication
                        && !publication.applied()
                        && !publication.abandoned
                        && !(publication.settled() && !publication.unknown())
                    {
                        facts.push(Fact::Blocked {
                            blocker: BlockerId::new(),
                            reason: BlockerKind::ExternalPublicationUnavailable {
                                publication: publication.id,
                                diagnostic: diagnostic.clone(),
                            },
                        });
                    }
                }
                for tool in view.tools.values().filter(|tool| tool.accepted.is_none()) {
                    let reason = if let Some(reference) = &tool.original
                        && !matches!(
                            &tool.receipt,
                            Some(Receipt::Recorded {
                                outcome: OperationOutcome::Returned { .. }
                                    | OperationOutcome::NotExecuted { .. },
                                ..
                            })
                        ) {
                        BlockerKind::OperationUnknown {
                            tool: tool.key.clone(),
                            reference: reference.clone(),
                        }
                    } else if tool.admitted
                        && tool.original.is_none()
                        && tool.prohibited_before_host.is_none()
                        && tool.local_returned.as_ref().is_none_or(|returned| {
                            returned.settlement
                                == maka_agent_facts::tool_call::ToolSettlement::Unknown
                        })
                    {
                        BlockerKind::OriginalAdmissionUnknown {
                            tool: tool.key.clone(),
                        }
                    } else if tool.call.provider_executed && tool.provider_result.is_none() {
                        BlockerKind::ProviderEffectUnknown {
                            attempt: tool.key.attempt,
                            call: tool.key.call.clone(),
                        }
                    } else {
                        BlockerKind::ResourcesUnavailable {
                            tool: tool.key.clone(),
                        }
                    };
                    facts.push(Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason,
                    });
                }
            }
            facts.push(Fact::RunTerminated {
                terminal,
                diagnostic: Some(diagnostic.clone()),
            });
            let published = match self.publish(Some(claim), &view, facts, vec![], at).await {
                Err(RunError::PublicationUncertain { publication, .. }) => {
                    publication.reconcile(&self.store).await?;
                    false
                }
                result => result?,
            };
            if published {
                return Ok(exit(&self.store.frontier(claim.run()).await?));
            }
        }
    }

    /// Settle an old native executor Run using only its canonical state. A
    /// different executor must never observe or submit work as the old one.
    pub async fn retire_replaced_native_executor(
        &self,
        claim: &DriverClaim,
        at: UnixMillis,
    ) -> Result<Option<DriverExit>, RunError> {
        loop {
            let view = self.store.frontier(claim.run()).await?;
            if view.terminal.is_some() {
                return Ok(Some(exit(&view)));
            }
            if !matches!(&view.spec.backend, BackendSpec::Executor { selection, .. } if selection.executor == "external")
            {
                return Err(RunError::InvalidInput(
                    "Expected a native external executor Run".into(),
                ));
            }
            if self.resolve_recovered_cells(claim, &view, at).await? {
                continue;
            }
            let diagnostic = "The external executor changed while the run was interrupted";
            let mut facts = Vec::new();
            let (terminal, diagnostic) = match &view.external {
                _ if view.cancelled_by_risk => (Terminal::Cancelled, Some(diagnostic.into())),
                Some(task) if !task.admitted => (Terminal::Cancelled, Some(diagnostic.into())),
                Some(task) => match &task.closed {
                    Some(closed) => {
                        if task
                            .publication
                            .as_ref()
                            .is_some_and(|publication| !publication.applied())
                            || (closed.outcome == Terminal::Completed
                                && !task.live_workspace
                                && task.publication.is_none())
                        {
                            return Ok(None);
                        }
                        if view.stopped {
                            (Terminal::Cancelled, Some(diagnostic.into()))
                        } else {
                            (closed.outcome.clone(), closed.diagnostic.clone())
                        }
                    }
                    None => {
                        if task.cleanup != OperationCleanup::Confirmed
                            || task.effects.values().any(|effect| effect.unsettled())
                        {
                            return Ok(None);
                        }
                        if !view.stopped {
                            facts.push(Fact::StopRequested {
                                diagnostic: diagnostic.into(),
                                requester: StopRequester::Internal,
                            });
                        }
                        (Terminal::Cancelled, Some(diagnostic.into()))
                    }
                },
                None if view.stopped => (Terminal::Cancelled, Some(diagnostic.into())),
                None => (Terminal::Failed, Some(diagnostic.into())),
            };
            if view.has_unsettled_recovery_for(&terminal) {
                return Ok(None);
            }
            let pending_cells = match terminal {
                Terminal::Completed => view.cells.values().any(|cell| cell.pending()),
                Terminal::Cancelled | Terminal::Failed => view
                    .cells
                    .values()
                    .any(|cell| cell.has_unsettled_effects() && !cell.settled_for_cancellation()),
            };
            if pending_cells {
                return Ok(None);
            }
            facts.extend(
                view.waits
                    .iter()
                    .filter(|(_, wait)| wait.satisfied.is_none() && wait.cancelled.is_none())
                    .map(|(wait, _)| Fact::WaitCancelled {
                        wait: *wait,
                        diagnostic: "The original executor is no longer available".into(),
                    }),
            );
            facts.push(Fact::RunTerminated {
                terminal,
                diagnostic,
            });
            let published = match self.publish(Some(claim), &view, facts, vec![], at).await {
                Err(RunError::PublicationUncertain { publication, .. }) => {
                    publication.reconcile(&self.store).await?;
                    false
                }
                result => result?,
            };
            if published {
                return Ok(Some(exit(&self.store.frontier(claim.run()).await?)));
            }
        }
    }

    /// Record unavailable current authority without inventing a logical failure
    /// or a replacement capability from the persisted Run specification.
    pub async fn current_authority_unavailable(
        &self,
        claim: DriverClaim,
        stage: AuthorityStage,
        diagnostic: String,
        at: UnixMillis,
    ) -> Result<DriverExit, RunError> {
        loop {
            let view = self.store.frontier(claim.run()).await?;
            if view.terminal.is_some() {
                return Ok(exit(&view));
            }
            if self.resolve_recovered_cells(&claim, &view, at).await? {
                continue;
            }
            let recovery = if view.cancelled_by_risk {
                None
            } else {
                reconcile::recovery_action(&view, &Live::default())
            };
            let probe_original = match recovery {
                Some(Action::Accept(key, outcome)) => {
                    let (facts, result) = self.tool_acceptance(&view, key, outcome).await?;
                    self.publish(Some(&claim), &view, facts, vec![result], at)
                        .await?;
                    continue;
                }
                action => action.is_some(),
            };
            if view.recovery_failure().is_some() && !view.cancelled_by_risk && !probe_original {
                self.publish(
                    Some(&claim),
                    &view,
                    termination_facts(&view, Terminal::Failed, None),
                    vec![],
                    at,
                )
                .await?;
                continue;
            }
            let mut source_blocker = None;
            if !probe_original
                && (view.stopped
                    || view.cancelled_by_risk
                    || view
                        .spec
                        .budget
                        .deadline
                        .is_some_and(|deadline| at >= deadline)
                    || view
                        .spec
                        .budget
                        .tokens
                        .is_some_and(|limit| view.tokens >= limit))
            {
                // Without ports, only canonical evidence can be drained. A Cell
                // needing physical observation remains explicitly unavailable.
                let complete_at_budget = self.complete_at_budget(&view, at).await?;
                let action = portless_reconciliation(&view, at, complete_at_budget);
                let (facts, contents) = match action {
                    Action::AbandonPublication(id)=>(vec![Fact::ExternalPublication{event:maka_agent_facts::external_publication::ExternalPublicationEvent::Abandoned{id}}],vec![]),
                    Action::CancelWait(wait) => (
                        vec![Fact::WaitCancelled {
                            wait,
                            diagnostic: "Run admission fence closed".into(),
                        }],
                        vec![],
                    ),
                    Action::Satisfy(wait) => {
                        let evidence = ContentBlob::json(
                            &serde_json::json!({"run": view.run, "revision": view.revision, "at": at}),
                        )?;
                        (vec![Fact::WaitSatisfied {
                            wait,
                            evidence: evidence.reference().clone(),
                        }], vec![evidence])
                    }
                    Action::Reject(tool, rejection) => {
                        let display = view.tools[&tool_key(&tool)].decision.as_ref()
                            .map(|decision| decision.display().clone()).unwrap_or_default();
                        (vec![Fact::ToolDecided {
                            tool,
                            decision: ToolDecision::Rejected { rejection, display },
                        }], vec![])
                    },
                    Action::Accept(key, outcome) => {
                        let (facts, result) = self.tool_acceptance(&view, key, outcome).await?;
                        (facts, vec![result])
                    }
                    Action::Interrupt(attempt, diagnostic) => (
                        vec![Fact::ModelInterrupted {
                            attempt,
                            diagnostic,
                        }],
                        vec![],
                    ),
                    Action::Terminate(terminal) => (
                        termination_facts(&view, terminal, None),
                        vec![],
                    ),
                    // Without live ports, an unsettled external effect may still settle via
                    // late facts or require restored authority; stay on CurrentAuthorityUnavailable.
                    Action::Block(BlockerKind::ExternalEffectUnknown { .. }) => (vec![], vec![]),
                    Action::Block(reason) => {
                        source_blocker = Some(reason);
                        (vec![], vec![])
                    }
                    Action::ObserveCell(cell) => {
                        source_blocker = Some(BlockerKind::CodeCellRecoveryUnavailable {
                            cell: cell.to_string(),
                        });
                        (vec![], vec![])
                    }
                    _ => (vec![], vec![]),
                };
                if !facts.is_empty() {
                    self.publish(Some(&claim), &view, facts, contents, at)
                        .await?;
                    continue;
                }
            }

            let mut facts = Vec::new();
            if !view.blockers.values().any(|blocker| {
                blocker.decision.is_none()
                    && blocker.resolved_by.is_none()
                    && matches!(
                        &blocker.reason,
                        BlockerKind::CurrentAuthorityUnavailable { stage: existing, .. }
                            if existing == &stage
                    )
            }) {
                facts.push(Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: BlockerKind::CurrentAuthorityUnavailable {
                        stage: stage.clone(),
                        diagnostic: diagnostic.clone(),
                    },
                });
            }
            if let Some(reason) = source_blocker
                && !view.blockers.values().any(|blocker| {
                    blocker.decision.is_none()
                        && blocker.resolved_by.is_none()
                        && blocker.reason == reason
                })
            {
                facts.push(Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason,
                });
            }
            if let Some(request) = view.stop_request
                && view.stop_assessed != Some(request)
            {
                facts.push(Fact::StopAssessed { request });
            }
            if facts.is_empty() {
                return Ok(exit(&view));
            }
            if self.publish(Some(&claim), &view, facts, vec![], at).await? {
                return Ok(exit(&self.store.frontier(claim.run()).await?));
            }
        }
    }

    /// Called by `drive` only after Native supplied the actual live DriverPorts.
    pub(super) async fn resolve_authority(
        &self,
        claim: &DriverClaim,
        view: &RunView,
        at: UnixMillis,
    ) -> Result<bool, RunError> {
        let mut facts = Vec::new();
        let mut contents = Vec::new();
        for (id, blocker) in &view.blockers {
            if blocker.decision.is_some() || blocker.resolved_by.is_some() {
                continue;
            }
            if let BlockerKind::CurrentAuthorityUnavailable { stage, .. } = &blocker.reason {
                let evidence = ContentBlob::json(&serde_json::json!({
                    "kind": "live_native_driver_ports",
                    "stage": stage,
                }))?;
                facts.push(Fact::BlockerResolved {
                    blocker: *id,
                    evidence: evidence.reference().clone(),
                });
                contents.push(evidence);
            }
        }
        if facts.is_empty() {
            return Ok(false);
        }
        self.publish(Some(claim), view, facts, contents, at).await
    }
}
