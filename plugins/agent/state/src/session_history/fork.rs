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
use crate::store::invalid;
use maka_agent_facts::{cells::CellView, session::ForkPosition};
use maka_plugin_core::operation::OperationCleanup;
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeMap;

pub(crate) const FORK_ADMITTED_RUNS_SQL: &str = "SELECT run FROM agent_session_history INDEXED BY agent_session_history_kind WHERE namespace_id=? AND kind='run_admitted' AND kind NOT IN ('cell','external_task_observed','external_effect') ORDER BY sequence";
pub(crate) const FORK_RUN_END_SQL: &str = "SELECT max(f.sequence) FROM agent_facts f INDEXED BY agent_facts_run_sequence JOIN agent_session_history h ON h.sequence=f.sequence WHERE f.run=? AND h.namespace_id=? AND h.kind<>?";
pub(crate) const FORK_VALIDATE_BASELINE_SQL: &str = "SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_run WHERE namespace_id=? AND run=? AND step IS NULL AND kind='run_terminated' AND kind NOT IN ('cell','external_task_observed','external_effect')";

impl SessionHistory {
    pub async fn fork_cut(&self, position: ForkPosition) -> Result<HistoryCut, StoreError> {
        self.query_hot(ForkCut(self.namespace.clone(), position))
            .await
    }
}

struct ForkCut(HistoryNamespace, ForkPosition);
impl Query for ForkCut {
    type Output = HistoryCut;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let latest = sql::capture_at(c, &self.0.owner, &self.0.session, None)?;
        let ranges = ranges(c, &self.0)?;
        let turns = turns(&ranges);
        let limit = match &self.1 {
            ForkPosition::Start => 0,
            ForkPosition::End => latest.through_sequence,
            ForkPosition::BeforeSourceTurn { .. } | ForkPosition::ThroughSourceTurn { .. } => {
                return Err(invalid(
                    "source-qualified fork positions require a bound fork snapshot",
                ));
            }
            ForkPosition::BeforeTurn { turn_id } | ForkPosition::ThroughTurn { turn_id } => {
                maka_agent_facts::interaction::entity_id(turn_id).map_err(invalid)?;
                let &(first, last) = turns
                    .get(turn_id)
                    .ok_or_else(|| invalid("fork Turn is not in this source history"))?;
                if matches!(self.1, ForkPosition::BeforeTurn { .. }) {
                    first - 1
                } else {
                    last
                }
            }
        };
        let through: u64 = match crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)? {
            Some(namespace_id) => c
                .query_row(
                    "SELECT sequence FROM agent_session_history WHERE namespace_id=? AND sequence<=? ORDER BY sequence DESC LIMIT 1",
                    params![namespace_id, sql::bind_u64(limit)?],
                    |row| sql::read_u64(row, 0),
                )
                .optional()?
                .unwrap_or(0),
            None => 0,
        };
        let cut = sql::capture_at(c, &self.0.owner, &self.0.session, Some(through))?;
        validate_ranges(c, &ranges, &turns, &cut)?;
        Ok(cut)
    }
}

pub(in crate::session_history) const TITLE_DIAGNOSTIC_KIND: &str = "session_title_failed";
pub(in crate::session_history) fn extends_turn(kind: &str) -> bool {
    kind != TITLE_DIAGNOSTIC_KIND
}

pub(in crate::session_history) struct Range {
    pub(in crate::session_history) run: RunId,
    pub(in crate::session_history) turn: String,
    pub(in crate::session_history) first: u64,
    pub(in crate::session_history) last: u64,
}
pub(in crate::session_history) fn ranges(
    c: &Connection,
    history: &HistoryNamespace,
) -> Result<Vec<Range>, StoreError> {
    let Some(namespace_id) = crate::namespace::find_owner_id(c, &history.owner, &history.session)?
    else {
        return Ok(vec![]);
    };
    let mut statement = c.prepare_cached(FORK_ADMITTED_RUNS_SQL)?;
    let mut rows = statement.query(params![namespace_id])?;
    let mut last = c.prepare_cached(FORK_RUN_END_SQL)?;
    let mut ranges = vec![];
    while let Some(row) = rows.next()? {
        let run = sql::identity(row.get(0)?)?;
        let source = sql::run_source(c, history, run)?;
        let end = last.query_row(
            params![run.to_string(), namespace_id, TITLE_DIAGNOSTIC_KIND],
            |row| sql::read_u64(row, 0),
        )?;
        ranges.push(Range {
            run,
            turn: source.spec.turn_id,
            first: source.admission_sequence,
            last: end,
        });
    }
    Ok(ranges)
}
fn turns(ranges: &[Range]) -> BTreeMap<String, (u64, u64)> {
    let mut turns = BTreeMap::<String, (u64, u64)>::new();
    for range in ranges {
        turns
            .entry(range.turn.clone())
            .and_modify(|(first, last)| {
                *first = (*first).min(range.first);
                *last = (*last).max(range.last);
            })
            .or_insert((range.first, range.last));
    }
    turns
}

// Recheck immediately before guarded capture, not merely when selecting a cut:
// a late fact can split a previously complete Turn or retain an original effect.
pub(super) fn validate_current(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
) -> Result<(), StoreError> {
    sql::validate_cut(c, &history.owner, &history.session, cut)?;
    let ranges = ranges(c, history)?;
    validate_ranges(c, &ranges, &turns(&ranges), cut)
}
fn validate_ranges(
    c: &Connection,
    ranges: &[Range],
    turns: &BTreeMap<String, (u64, u64)>,
    cut: &HistoryCut,
) -> Result<(), StoreError> {
    if turns
        .values()
        .any(|&(first, last)| first <= cut.through_sequence && last > cut.through_sequence)
    {
        return Err(invalid("fork source cut splits a complete Turn"));
    }
    for range in ranges
        .iter()
        .filter(|range| range.first <= cut.through_sequence)
    {
        // The canonical writer maintains pending indexes. Do not replay every
        // completed model item or materialize the source transcript to fork it.
        let view = crate::sql::load(c, range.run, &[], false)?;
        let retired_bridge = view.settled_interrupted_host_calls();
        // Unknown policy is shared with the catalog, except retired terminal runs whose
        // physical obligations are settled may fork without losing their catalog flag.
        let unknown = crate::session_catalog::has_unknown_effects(&view, true);
        if view.terminal.is_none()
            || unknown
            || view.attempts.values().any(|attempt| {
                (attempt.closed.is_none() && attempt.interrupted.is_none())
                    || attempt.cleanup != OperationCleanup::Confirmed
            })
            || view.tools.values().any(|tool| {
                crate::fold::tool_pending(tool) && !tool.retired_on_terminal(view.terminal.as_ref())
            })
            || (!retired_bridge
                && view
                    .cells
                    .values()
                    .any(|cell| cell_blocks_fork(cell, view.terminal.as_ref())))
            || view.external.as_ref().is_some_and(|task| {
                task.admitted
                    && ((task.closed.is_none()
                        && !view.closed_native_process()
                        && view.terminal != Some(maka_agent_facts::durable::Terminal::Cancelled))
                        || task.cleanup != OperationCleanup::Confirmed
                        || task
                            .effects
                            .values()
                            .any(|effect| !view.external_effect_retired(effect)))
            })
        {
            return Err(invalid(
                "fork source has unresolved original effects or cleanup",
            ));
        }
    }
    Ok(())
}

fn cell_blocks_fork(cell: &CellView, terminal: Option<&Terminal>) -> bool {
    match terminal {
        Some(Terminal::Cancelled | Terminal::Failed) => cell.has_unsettled_effects(),
        Some(Terminal::Completed) => cell.settlement_pending(),
        None => true,
    }
}

pub struct GuardedFork<S> {
    history: HistoryNamespace,
    cut: HistoryCut,
    guard: maka_event_log::root_store::SessionRevisionGuard,
    statement: S,
    baseline: Option<RunId>,
}
impl SessionHistory {
    pub fn guard_fork<S: Statement>(
        &self,
        cut: HistoryCut,
        guard: maka_event_log::root_store::SessionRevisionGuard,
        statement: S,
    ) -> Result<GuardedFork<S>, StoreError> {
        if !guard.same_root(&self.data)
            || guard.session_id() != self.namespace.session
            || cut.owner != self.namespace.owner
            || cut.session != self.namespace.session
        {
            return Err(invalid(
                "fork publication differs from its original source scope",
            ));
        }
        Ok(GuardedFork {
            history: self.namespace.clone(),
            cut,
            guard,
            statement,
            baseline: None,
        })
    }
}
impl<S: Statement> Statement for GuardedFork<S> {
    type Value = S::Value;
    type Output = S::Output;
    const PREPARE_OFF_THREAD: bool = S::PREPARE_OFF_THREAD;
    fn retain(&self) -> Vec<std::sync::Arc<dyn Send + Sync>> {
        self.statement.retain()
    }
    fn allows_optimistic_batch(&self) -> bool {
        self.statement.allows_optimistic_batch()
    }
    fn prepare(mut self) -> Result<Self, StoreError> {
        self.statement = self.statement.prepare()?;
        Ok(self)
    }
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        self.guard.validate(c)?;
        let owner = serde_json::to_string(&self.history.owner)?;
        let thawed = crate::cold_archive::ensure_thawed_in_tx(c, &owner, &self.history.session)?;
        if let Some(marker) = self.baseline {
            validate_baseline(c, &self.history, &self.cut, marker)?;
        } else {
            validate_current(c, &self.history, &self.cut)?;
        }
        let mut prepared = self.statement.execute(c)?;
        prepared.changed |= thawed;
        Ok(prepared)
    }
    fn committed(value: Self::Value) -> Self::Output {
        S::committed(value)
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::SessionRevisionConflict { .. }
                | StoreError::SessionNotFound
                | StoreError::InvalidTransition(_)
        ) || S::isolated_rejection(error)
    }
}

impl<S: Statement> GuardedFork<S> {
    pub(in crate::session_history) fn baseline(mut self, marker: Option<RunId>) -> Self {
        self.baseline = marker;
        self
    }
}
pub(in crate::session_history) fn validate_baseline(
    c: &Connection,
    history: &HistoryNamespace,
    cut: &HistoryCut,
    marker: RunId,
) -> Result<(), StoreError> {
    sql::validate_cut(c, &history.owner, &history.session, cut)?;
    let source = sql::run_source(c, history, marker)?;
    let view = crate::sql::load(c, marker, &[], false)?;
    if source.admission_sequence > cut.through_sequence
        || !matches!(source.spec.backend, BackendSpec::Historical {})
        || matches!(source.spec.origin, RunOrigin::Local)
        || view.terminal != Some(Terminal::Completed)
        || view.revision != 2
    {
        return Err(invalid(
            "fork baseline is not an actual completed historical marker",
        ));
    }
    let Some(namespace_id) = crate::namespace::find_owner_id(c, &history.owner, &history.session)?
    else {
        return Err(rusqlite::Error::QueryReturnedNoRows.into());
    };
    let through = c.query_row(
        FORK_VALIDATE_BASELINE_SQL,
        params![namespace_id, marker.to_string()],
        |row| sql::read_u64(row, 0),
    )?;
    if through != cut.through_sequence {
        return Err(invalid(
            "fork baseline guard is not its actual complete marker fence",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        cells::{CellEvent, CellOwner},
        tool_call::ToolSettlement,
        tools::ToolSemantics,
    };

    #[test]
    fn interrupted_cell_needs_a_known_child_outcome_but_no_delivery_to_a_stopped_model() {
        let owner = CellOwner::Agent {
            link: AgentStepLink {
                run: RunId::new(),
                step: StepId::new(),
                attempt: ModelAttemptId::new(),
            },
            call: "call".into(),
        };
        let cell = owner.cell_id().unwrap();
        let content = crate::ContentBlob::json(&"value").unwrap();
        let evidence = || content.reference().clone();
        let mut view = CellView::started(&CellEvent::Started {
            cell,
            owner,
            source: evidence(),
        })
        .unwrap();
        assert!(cell_blocks_fork(&view, None));
        view.apply(&CellEvent::VmCleanupUnconfirmed {
            cell,
            binding: None,
            diagnostic: "unconfirmed".into(),
        })
        .unwrap();
        assert!(cell_blocks_fork(&view, Some(&Terminal::Cancelled)));
        let operation = uuid::Uuid::new_v4();
        view.apply(&CellEvent::ChildPrepared {
            cell,
            operation,
            name: "Read".into(),
            semantics: ToolSemantics::Parallel,
            input: evidence(),
            resources: vec![],
        })
        .unwrap();
        view.apply(&CellEvent::ChildAdmitted { cell, operation })
            .unwrap();
        view.apply(&CellEvent::Interrupted {
            cell,
            report: evidence(),
        })
        .unwrap();
        for settlement in [ToolSettlement::Unknown, ToolSettlement::Returned] {
            view.apply(&CellEvent::LocalChildReturned {
                cell,
                operation,
                result: evidence(),
                is_error: false,
                settlement,
            })
            .unwrap();
            assert!(view.pending());
            for terminal in [Terminal::Cancelled, Terminal::Failed] {
                assert_eq!(
                    cell_blocks_fork(&view, Some(&terminal)),
                    settlement == ToolSettlement::Unknown
                );
            }
        }
        view.apply(&CellEvent::FinalNotificationQueued {
            cell,
            notification: FactId::new(),
            content: evidence(),
        })
        .unwrap();
        assert!(view.pending());
        assert!(!cell_blocks_fork(&view, Some(&Terminal::Cancelled)));
    }
}
