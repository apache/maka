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
use maka_agent_facts::{
    cells::{CellEvent, CellId, CellInterruption, CellOwner, CellStatus, CellView},
    external_effects::{ExternalEffectEvent, ExternalEffectKey},
    tool_call::ToolOrigin,
};
use maka_plugin_core::operation::OperationCleanup;
use std::collections::BTreeMap;

struct LostReturns {
    facts: Vec<Fact>,
    contents: Vec<ContentBlob>,
}

impl Engine {
    pub(super) async fn interrupted_host_cell(
        &self,
        view: &RunView,
        cell: &CellView,
    ) -> Result<Option<(Fact, ContentBlob)>, RunError> {
        if !matches!(&view.spec.backend, BackendSpec::Executor { selection, .. } if selection.executor == "external")
            || view.spec.origin != RunOrigin::Local
            || !matches!(cell.owner, CellOwner::External { run, key } if run == view.run
                && view.external.as_ref().is_some_and(|task| task.task == key.task && task.live_workspace))
            || !matches!(cell.status, CellStatus::Running)
            || (cell.vm.is_some() && view.terminal != Some(Terminal::Failed))
            || cell.vm_uncertainty.is_some()
            || !cell.children.is_empty()
            || !cell.notifications.is_empty()
            || !self
                .store
                .cell_started_before_host(view.run, cell.id)
                .await?
        {
            return Ok(None);
        }
        let diagnostic = if let Some(vm) = &cell.vm {
            if vm.runtime != maka_code_runtime::JAVASCRIPT_VM {
                return Ok(None);
            }
            let bytes = self
                .store
                .cells()
                .content(&view.spec.session_id, cell.id, vm.descriptor.clone())
                .await?;
            let binding = maka_code_runtime::VmBinding {
                runtime: vm.runtime.clone(),
                version: vm.version,
                descriptor: serde_json::from_slice(&bytes).map_err(StoreError::from)?,
            };
            match maka_code_runtime::observe_binding(&binding).await {
                maka_code_runtime::RuntimeVmObservation::Gone(proof) => {
                    let Some(process) = proof.process() else {
                        return Ok(None);
                    };
                    format!(
                        "Original VM process is confirmed gone: {:?}",
                        process.identity()
                    )
                }
                maka_code_runtime::RuntimeVmObservation::Alive => return Ok(None),
                maka_code_runtime::RuntimeVmObservation::Unobservable { diagnostic } => {
                    tracing::warn!(cell=%cell.id, %diagnostic, "Original Cell VM lifetime is unobservable");
                    return Ok(None);
                }
            }
        } else {
            "Host exited before releasing the external script".into()
        };
        let report = ContentBlob::json(&CellInterruption {
            cell: cell.id,
            diagnostic,
            children: BTreeMap::new(),
            prior_output: None,
        })?;
        Ok(Some((
            Fact::Cell {
                event: CellEvent::Interrupted {
                    cell: cell.id,
                    report: report.reference().clone(),
                },
            },
            report,
        )))
    }

    async fn lost_returns(
        &self,
        view: &RunView,
        activation: &str,
    ) -> Result<Option<LostReturns>, RunError> {
        let Some(task) = view.external.as_ref().filter(|task| {
            task.live_workspace
                && task.admitted
                && task.binding.is_some()
                && task.cleanup == OperationCleanup::Confirmed
                && task.publication.is_none()
        }) else {
            return Ok(None);
        };
        if view.spec.origin != RunOrigin::Local
            || !matches!(&view.spec.backend, BackendSpec::Executor { selection, .. } if selection.executor == "external")
        {
            return Ok(None);
        }
        let mut calls = BTreeMap::new();
        for (&operation, effect) in &task.effects {
            if !effect.unsettled() {
                continue;
            }
            if effect.returned.is_some()
                || effect.reference.is_some()
                || effect.missing_return.is_some()
            {
                return Ok(None);
            }
            let key = ExternalEffectKey {
                task: task.task,
                operation,
            };
            let call = self.store.external_effect_descriptor(view.run, key).await?;
            if !matches!(&call.origin, ToolOrigin::External { activation: original, .. } if original != activation)
            {
                return Ok(None);
            }
            let cell = match call.name.as_str() {
                "exec" => CellId::for_external(view.run, key),
                "wait" => {
                    let Some(cell) = call
                        .input
                        .get("cell_id")
                        .and_then(|v| v.as_str())
                        .and_then(|id| id.parse::<uuid::Uuid>().ok())
                        .and_then(|id| CellId::try_from(id).ok())
                    else {
                        return Ok(None);
                    };
                    cell
                }
                _ => return Ok(None),
            };
            calls.insert(operation, cell);
        }
        if !view.can_interrupt_host_calls(&calls) {
            return Ok(None);
        }
        let mut facts = Vec::new();
        let mut contents = Vec::new();
        for cell in view.cells.values() {
            match cell.status {
                CellStatus::Running => {
                    let Some((event, report)) = self.interrupted_host_cell(view, cell).await?
                    else {
                        return Ok(None);
                    };
                    facts.push(event);
                    contents.push(report);
                }
                CellStatus::Completed {
                    accepted: false, ..
                } => return Ok(None),
                _ if cell.vm_uncertainty.is_some() => return Ok(None),
                _ => {}
            }
        }
        facts.extend(
            calls
                .into_iter()
                .map(|(operation, cell)| Fact::ExternalEffect {
                    event: ExternalEffectEvent::ReturnUnavailable {
                        key: ExternalEffectKey {
                            task: task.task,
                            operation,
                        },
                        cell,
                    },
                }),
        );
        Ok(Some(LostReturns { facts, contents }))
    }

    pub async fn interrupt_lost_bridge(
        &self,
        claim: &DriverClaim,
        view: &RunView,
        activation: &str,
        at: UnixMillis,
    ) -> Result<Option<DriverExit>, RunError> {
        let Some(LostReturns {
            mut facts,
            contents,
        }) = self.lost_returns(view, activation).await?
        else {
            return Ok(None);
        };
        let terminal = if view.stopped || view.cancelled_by_risk {
            Terminal::Cancelled
        } else {
            Terminal::Failed
        };
        facts.extend(termination_facts(
            view,
            terminal.clone(),
            Some("The original tool result could not be recovered.".into()),
        ));
        if self.publish(Some(claim), view, facts, contents, at).await? {
            return Ok(Some(DriverExit::Terminal {
                run: view.run,
                terminal,
            }));
        }
        Ok(None)
    }

    pub async fn blocks_followup(
        &self,
        initial: &RunView,
        activation: &str,
        at: UnixMillis,
    ) -> Result<bool, RunError> {
        let mut current;
        let mut view = initial;
        while view.blocks_followup() {
            if view.terminal.is_none() {
                return Ok(true);
            }
            let Some(LostReturns { facts, contents }) = self.lost_returns(view, activation).await?
            else {
                return Ok(true);
            };
            let publication = PendingPublication {
                run: view.run,
                claim: None,
                head: Head::from(view),
                changes: facts
                    .into_iter()
                    .map(|fact| Change::new(fact, at))
                    .collect(),
                contents,
                steering: None,
            };
            match self
                .store
                .observe_at_head(
                    view.run,
                    publication.head,
                    publication.changes.clone(),
                    publication.contents.clone(),
                )
                .await
            {
                Ok(_) => {}
                Err(error) => match error.underlying() {
                    StoreError::RevisionConflict { .. } => {}
                    StoreError::CommitUnknown(_) | StoreError::OperationUnknown => {
                        let read = self
                            .store
                            .publication(view.run, publication.fact_ids().collect(), None)
                            .await?;
                        if !publication.original_recorded(&read.facts)?
                            && read.head == publication.head
                        {
                            return Err(error.into());
                        }
                    }
                    _ => return Err(error.into()),
                },
            }
            current = self.store.frontier(initial.run).await?;
            view = &current;
        }
        Ok(false)
    }
}
