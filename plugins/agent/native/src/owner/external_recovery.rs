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
use super::{Owner, RunAccess, now};
use maka_agent_engine::{DriverExit, Engine, RunError};
use maka_agent_facts::{
    durable::{BackendSpec, ExecutionIdentity, RunId, UnixMillis},
    message::MessageOrigin,
};
use maka_agent_state::{
    DriverClaim, SessionObligation, SessionQuiescence, SessionQuiescenceGuard, Store,
    external_effects::{MissingReturn, MissingReturnScope},
    fold::RunView,
};
use serde_json::Value;
use uuid::Uuid;

pub(super) fn is_recovery_message(
    message: &maka_agent_facts::input::DeliveredMessage,
    session: &str,
) -> bool {
    matches!(&message.origin, Some(MessageOrigin::Session { execution, .. })
        if execution.session_id == session && message.message_id == format!("m_{}", recovery_request_id(execution.run_id)))
}

pub(super) fn recovery_request_id(run: RunId) -> String {
    format!("recover-external-{run}")
}

impl RunAccess {
    pub(super) async fn missing_tool_returns<'a>(
        &'a self,
        state: &Store,
    ) -> Result<&'a [MissingReturn], RunError> {
        // Session Runs are admitted in order. The original receipts themselves may still advance.
        Ok(self
            .missing_returns
            .get_or_try_init(|| {
                state.missing_external_returns(self.spec(), MissingReturnScope::AllPending)
            })
            .await?
            .as_slice())
    }

    pub(super) async fn recent_missing_tool_returns(
        &self,
        state: &Store,
    ) -> Result<Vec<MissingReturn>, RunError> {
        Ok(state
            .missing_external_returns(
                self.spec(),
                MissingReturnScope::SinceLastCompleted {
                    before_run: self.execution().run_id,
                },
            )
            .await?)
    }
}

pub(super) async fn context(
    state: &Store,
    session: &str,
    calls: &[MissingReturn],
) -> Result<String, RunError> {
    let mut results = Vec::new();
    for &MissingReturn {
        run,
        key,
        cell: cell_id,
    } in calls
    {
        let descriptor = state.external_effect_descriptor(run, key).await?;
        let cell = state.cells().read(session, cell_id).await?;
        let mut result = serde_json::json!({
            "callId": descriptor.operation_id, "tool":descriptor.name, "result":"outcome_unknown"
        });
        if let Some(cell) = cell {
            result["cellId"] = serde_json::json!(cell.id);
            result["children"] = Value::Array(cell.children.iter().map(|(operation, child)| {
                serde_json::json!({"callId":operation, "tool":child.name, "title":child.display.as_ref().map(|d| &d.title),
                    "result":if child.known() {"recorded"} else if child.admitted {"outcome_unknown"} else {"not_dispatched"},
                    "operation":child.reference.as_ref().map(|r| r.operation)})
            }).collect());
            if matches!(
                cell.status,
                maka_agent_facts::cells::CellStatus::Completed { .. }
            ) {
                result["result"] = serde_json::json!("cell_completed");
            }
        }
        results.push(result);
    }
    Ok(format!(
        "[Host tool recovery] {}\nThese calls have already been admitted. Their effects may still be running. Do not repeat them. Inspect the current state to continue. For completed cells use wait with the original cellId to read the result.",
        Value::Array(results)
    ))
}

pub(super) async fn previous_shell(
    state: &Store,
    access: &RunAccess,
    command: &str,
) -> Result<Option<Uuid>, RunError> {
    for &MissingReturn { cell: cell_id, .. } in access.missing_tool_returns(state).await? {
        let cells = state.cells();
        let Some(cell) = cells.read(&access.execution().session_id, cell_id).await? else {
            continue;
        };
        for (call_id, child) in &cell.children {
            if child.name != "Shell" || !child.admitted || child.known() {
                continue;
            }
            let original = cells
                .content(&access.execution().session_id, cell_id, child.input.clone())
                .await?;
            let args: Value = serde_json::from_slice(&original).map_err(RunError::Json)?;
            if args.get("command").and_then(Value::as_str) == Some(command) {
                return Ok(Some(*call_id));
            }
        }
    }
    Ok(None)
}

impl Owner {
    pub(super) async fn followup_blocked(&self, view: &RunView) -> Result<bool, String> {
        if view.external.is_none() || view.terminal.is_none() {
            return Ok(view.blocks_followup());
        }
        Engine::new(self.durable.clone())
            .blocks_followup(
                view,
                self,
                &self.revision.activation,
                UnixMillis(now() as i64),
            )
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn repair_historical_lost_bridge(
        &self,
        session: &str,
    ) -> Result<bool, String> {
        let Some(latest) = self.latest_session_run(session).await? else {
            return Ok(false);
        };
        if latest.external.is_none() || !latest.blocks_followup() {
            return Ok(false);
        }
        Ok(!self.followup_blocked(&latest).await?)
    }

    pub(super) async fn repair_lost_bridge_for_quiescence(
        &self,
        session: &str,
        observed: SessionQuiescence,
    ) -> Result<bool, String> {
        if !matches!(
            observed,
            SessionQuiescence::Busy(SessionObligation::ExternalEffect | SessionObligation::Cell)
        ) {
            return Ok(false);
        }
        self.repair_historical_lost_bridge(session).await
    }

    pub(super) async fn observe_quiescence_with_repair(
        &self,
        guard: &SessionQuiescenceGuard,
    ) -> Result<SessionQuiescence, String> {
        let initial = guard.observe().await.map_err(|error| error.to_string())?;
        if !self
            .repair_lost_bridge_for_quiescence(guard.session(), initial)
            .await?
        {
            return Ok(initial);
        }
        guard.observe().await.map_err(|error| error.to_string())
    }

    pub(super) async fn interrupt_lost_bridge(
        &self,
        state: &Store,
        claim: &DriverClaim,
        view: &RunView,
    ) -> Result<Option<DriverExit>, RunError> {
        if !matches!(&view.spec.backend, BackendSpec::Executor { selection, .. }
            if selection.executor == "external" && selection.settings.runtime.as_deref() == Some("antigravity"))
            || view.cells.values().any(|cell| cell.has_unsettled_effects())
        {
            return Ok(None);
        }
        let at = UnixMillis(now() as i64);
        let exit = Engine::new(state.clone())
            .interrupt_lost_bridge(claim, view, &self.revision.activation, at)
            .await?;
        if matches!(exit, Some(DriverExit::Terminal { .. }))
            && !view.stopped
            && !view.cancelled_by_risk
            && !view.finish_requested()
            && view
                .spec
                .budget
                .deadline
                .is_none_or(|deadline| at < deadline)
            && view
                .external
                .as_ref()
                .is_some_and(|task| task.closed.is_none())
            && matches!(&view.spec.trigger, maka_agent_facts::durable::Trigger::Message { message_id }
                if !message_id.starts_with("m_recover-external-"))
        {
            let source = ExecutionIdentity {
                session_id: view.spec.session_id.clone(),
                turn_id: view.spec.turn_id.clone(),
                run_id: view.run,
            };
            let queued = async {
                let route = self.route_for_run(view).await?;
                self.prepare_notification(&source, &route, &recovery_request_id(view.run),
                    |_| "Continue the interrupted turn. Inspect the original tool results and current state before taking further action.".into(),
                    MessageOrigin::Session { execution: source.clone(), hop_count: None }
                ).await
            }.await;
            if let Err(error) = queued {
                tracing::warn!(run = %view.run, %error, "Could not enqueue the interrupted Antigravity turn");
            }
        }
        Ok(exit)
    }
}
