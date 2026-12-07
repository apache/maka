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

use super::{
    DriverModel, Fact, FrozenCellKnowledge, HistorySource, ModelPurpose, RunError, RunView,
};
use maka_agent_facts::cells::{CellEvent, CellId, CellView};
use maka_agent_facts::durable::{AcceptedResult, FactId, ModelAttemptId, RunId, StepId, ToolKey};
use maka_agent_facts::model::ModelPart;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default)]
pub(super) struct RecordedInputs {
    pub unfinished_provider_calls: BTreeSet<ToolKey>,
    pub cells: BTreeMap<CellId, FrozenCellKnowledge>,
    pub active_cells: BTreeMap<CellId, CellView>,
    pub steering: BTreeSet<(RunId, String)>,
    pub notifications: BTreeSet<(RunId, FactId)>,
    pub step_purposes: BTreeMap<StepId, ModelPurpose>,
    pub attempt_steps: BTreeMap<ModelAttemptId, StepId>,
}

impl DriverModel {
    #[expect(
        clippy::too_many_arguments,
        reason = "Incremental input recovery shares prefetched facts, step replay cache, and observed tool calls with TailReplay"
    )]
    pub(super) async fn recorded_inputs_from(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        covered_through: u64,
        start_after: u64,
        mut original: RecordedInputs,
        prefetched: Option<(
            u64,
            &[std::sync::Arc<maka_agent_facts::durable::RecordedFact>],
        )>,
        step_cache: &mut BTreeMap<StepId, super::replay_cache::ReplayStep>,
        tool_calls: &mut BTreeMap<ToolKey, maka_agent_facts::model::ModelToolCall>,
    ) -> Result<RecordedInputs, RunError> {
        let mut recovered = BTreeMap::new();
        let mut after = start_after;
        loop {
            let page = self
                .replay_history_prefetched(reader, view, after, prefetched)
                .await?;
            if page.is_empty() {
                break;
            }
            for fact in page {
                after = fact.revision;
                match &fact.fact {
                    Fact::ModelObserved {
                        attempt,
                        part: ModelPart::ToolCall { call },
                        ..
                    } => {
                        let key = ToolKey {
                            attempt: *attempt,
                            call: call.id.clone(),
                        };
                        tool_calls
                            .entry(key.clone())
                            .or_insert_with(|| call.clone());
                        if call.provider_executed {
                            original.unfinished_provider_calls.insert(key);
                        }
                    }
                    Fact::ModelObserved {
                        attempt,
                        part: ModelPart::ToolResult { id, .. },
                        ..
                    } => {
                        original.unfinished_provider_calls.remove(&ToolKey {
                            attempt: *attempt,
                            call: id.clone(),
                        });
                    }
                    Fact::Cell { event } => {
                        let cell = event.cell();
                        if recovered.contains_key(&cell) || original.cells.contains_key(&cell) {
                            continue;
                        }
                        if matches!(event, CellEvent::Started { .. }) {
                            let source = CellView::started(event).map_err(|error| {
                                RunError::ReconciliationRequired(error.to_string())
                            })?;
                            original.active_cells.insert(cell, source);
                        } else {
                            original
                                .active_cells
                                .get_mut(&cell)
                                .ok_or_else(|| {
                                    RunError::ReconciliationRequired(
                                        "Cell knowledge lost its original start".into(),
                                    )
                                })?
                                .apply(event)
                                .map_err(|error| {
                                    RunError::ReconciliationRequired(error.to_string())
                                })?;
                        }
                    }
                    Fact::ToolResultAccepted {
                        outcome: AcceptedResult::CellRecovered { cell },
                        ..
                    } => {
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            recovered.entry(*cell)
                            && !original.cells.contains_key(cell)
                        {
                            let source = original.active_cells.remove(cell).ok_or_else(|| {
                                RunError::ReconciliationRequired(
                                    "Cell knowledge is absent from the original tool acceptance"
                                        .into(),
                                )
                            })?;
                            // Later cleanup can advance the Run without changing this accepted result.
                            entry.insert(FrozenCellKnowledge {
                                cell: *cell,
                                through: fact.revision,
                                children: source.children,
                            });
                        }
                    }
                    _ => {}
                }
                if let Fact::ModelAttemptPrepared { attempt, step } = &fact.fact {
                    original.attempt_steps.insert(*attempt, *step);
                }
                if let Fact::StepPrepared { step, .. } = &fact.fact {
                    let replay = if let Some(cached) = step_cache.get(step) {
                        cached.clone()
                    } else {
                        let loaded = self.replay_step(reader, view.run, *step).await?;
                        step_cache.insert(*step, loaded.clone());
                        loaded
                    };
                    original.step_purposes.insert(*step, replay.purpose);
                    if replay.purpose != ModelPurpose::Main {
                        continue;
                    }
                    if fact.revision <= covered_through {
                        for reference in &replay.steering {
                            let source: maka_agent_facts::message::RootSourceMessage =
                                reader.decode(view.run, reference).await?;
                            original
                                .steering
                                .insert((view.run, source.message.message_id));
                        }
                        original.notifications.extend(
                            replay
                                .notifications
                                .iter()
                                .map(|notice| (view.run, notice.id)),
                        );
                    }
                    for knowledge in replay.recovered_cells {
                        // A consumed observation never acquires later child knowledge.
                        recovered.remove(&knowledge.cell);
                        original.active_cells.remove(&knowledge.cell);
                        original
                            .cells
                            .entry(knowledge.cell)
                            .or_insert_with(|| knowledge.clone());
                    }
                }
            }
        }
        if view.terminal.is_some() {
            for (cell, source) in std::mem::take(&mut original.active_cells) {
                if !original.cells.contains_key(&cell)
                    && !recovered.contains_key(&cell)
                    && !source.has_unsettled_effects()
                    && matches!(
                        source.status,
                        maka_agent_facts::cells::CellStatus::Completed { .. }
                            | maka_agent_facts::cells::CellStatus::Interrupted { .. }
                    )
                {
                    recovered.insert(
                        cell,
                        FrozenCellKnowledge {
                            cell,
                            through: view.revision,
                            children: source.children,
                        },
                    );
                }
            }
        }
        original.cells.append(&mut recovered);
        Ok(original)
    }
}
