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

use super::super::scheduler::{BackgroundGrant, Retry};
use super::*;
use maka_agent_facts::durable::{Fact, Terminal, UnixMillis};
use maka_agent_state::{
    Change, Head,
    queue::{MessageResolution, QueueCommand, QueueEdit, RequestId},
};
use tokio::time::Instant;

impl Owner {
    pub(in crate::owner) fn start_goals(self: &Arc<Self>) {
        let owner = self.clone();
        self.producers.spawn(async move {
            let mut changes = match owner.store.subscribe_control_changes() {
                Ok(changes) => changes,
                Err(error) => { eprintln!("Goal: {error}"); return; }
            };
            let mut queue = owner.store.subscribe_topic(maka_event_log::CommitTopic::Queue);
            let mut runs = owner.store.subscribe_topic(maka_event_log::CommitTopic::RunScheduling);
            let mut completions = owner.store.subscribe_topic(maka_event_log::CommitTopic::MessageCompletions);
            let mut previous_error = None;
            let mut retry: Option<Retry> = None;
            let mut reconciled = false;
            loop {
                changes.borrow_and_update();
                queue.borrow_and_update();
                runs.borrow_and_update();
                completions.borrow_and_update();
                let Some(producer) = owner.producer().await else {
                    return;
                };
                let mut deadline = None;
                let mut errors = Vec::new();
                let mut failed = false;
                if !reconciled {
                    match owner.reconcile_removed_goals().await {
                        Ok(()) => reconciled = true,
                        Err(error) => {
                            errors.push(error);
                            failed = true;
                        }
                    }
                }
                if reconciled {
                    match owner.tick_goals().await {
                        Ok((at, tick_errors)) => {
                            deadline = at;
                            errors.extend(tick_errors);
                        }
                        Err(error) => {
                            errors.push(error);
                            failed = true;
                        }
                    }
                }
                if failed {
                    owner.goals.awake.store(true, Ordering::Release);
                }
                let error = (!errors.is_empty()).then(|| errors.join("\n"));
                // A failed tick and a per-Goal error both leave no future deadline,
                // so retain a bounded retry instead of letting select! sleep forever.
                retry = if error.is_some() {
                    Some(Retry::after_failure(retry, Instant::now()))
                } else {
                    None
                };
                if let Some(error) = &error
                    && previous_error.as_ref() != Some(error) { eprintln!("Goal: {error}"); }
                previous_error = error;
                drop(producer);
                let retry_at = retry.map(Retry::at);
                tokio::select! {
                    biased;
                    () = owner.stop.cancelled() => return,
                    () = owner.goals.wake.notified() => {},
                    changed = changes.changed() => if changed.is_err() { return; },
                    changed = queue.changed(), if owner.goals.keeps_host_awake() => if changed.is_err() { return; },
                    changed = runs.changed(), if owner.goals.keeps_host_awake() => if changed.is_err() { return; },
                    changed = completions.changed(), if owner.goals.keeps_host_awake() => if changed.is_err() { return; },
                    () = async {
                        if let Some(at) = deadline {
                            tokio::time::sleep(Duration::from_millis(at.saturating_sub(now()))).await;
                        } else { std::future::pending::<()>().await; }
                    } => {},
                    () = async {
                        if let Some(at) = retry_at {
                            tokio::time::sleep_until(at).await;
                        } else { std::future::pending::<()>().await; }
                    } => {},
                }
            }
        });
    }
    async fn tick_goals(self: &Arc<Self>) -> Result<(Option<u64>, Vec<String>), String> {
        use maka_goal::goal::Scheduled;
        let _gate = self.goals.gate.lock().await;
        // The ready check (`<= loaded_at`) and `next_deadline` (`> loaded_at`)
        // must stay complementary so a deadline crossed during this tick is
        // re-scheduled instead of being dropped.
        let loaded_at = now();
        let index = self.goals.repository.schedule().await.map_err(reason)?;
        let waiting: Vec<_> = index
            .sessions
            .values()
            .filter_map(|entry| match entry {
                Scheduled::Waiting { run, .. } => Some(*run),
                _ => None,
            })
            .collect();
        let finished = if waiting.is_empty() {
            Default::default()
        } else {
            self.durable
                .finished_or_stopped(self.run_owner(), waiting)
                .await
                .map_err(reason)?
        };
        let mut errors = Vec::new();
        for (session, entry) in index.sessions {
            if self.stop.is_cancelled() {
                break;
            }
            let ready = match entry {
                Scheduled::Ready => true,
                Scheduled::Due { at } => at <= loaded_at,
                Scheduled::Waiting { run, stop } => stop || finished.contains(&run),
            };
            if !ready {
                continue;
            }
            let result = match self.goals.repository.read(&session).await {
                Ok(Some(saved)) => self.tick_goal(saved).await,
                Ok(None) => Err("Goal schedule points to missing source".into()),
                Err(error) => Err(reason(error)),
            };
            if let Err(error) = result {
                errors.push(error);
            }
        }
        let index = self.goals.repository.schedule().await.map_err(reason)?;
        self.goals.awake.store(
            !index.sessions.is_empty() || !errors.is_empty(),
            Ordering::Release,
        );
        Ok((index.next_deadline(loaded_at), errors))
    }
    async fn tick_goal(self: &Arc<Self>, mut saved: Saved<BackgroundGrant>) -> Result<(), String> {
        let session = saved.goal.session_id.clone();
        if let Some(pending) = saved.goal.pending.clone() {
            let superseded = pending.superseded();
            let (run, managed) = match pending {
                Pending::Existing { run, managed } | Pending::SupersededRun { run, managed } => {
                    (run, managed)
                }
                Pending::Dispatch { request } | Pending::SupersededDispatch { request } => {
                    let key = request.operation_id.clone();
                    let message_id = format!("m_{key}");
                    match self
                        .durable
                        .queue()
                        .resolve_message(session.clone(), message_id.clone())
                        .await
                        .map_err(reason)?
                    {
                        MessageResolution::Delivered { run, shared } => {
                            saved.goal.pending = Some(if superseded {
                                Pending::SupersededRun {
                                    run,
                                    managed: !shared,
                                }
                            } else {
                                Pending::Existing {
                                    run,
                                    managed: !shared,
                                }
                            });
                            return self.goals.save(saved).await;
                        }
                        MessageResolution::Cancelled | MessageResolution::Missing if superseded => {
                            saved.goal.pending = None;
                            return self.goals.save(saved).await;
                        }
                        MessageResolution::Cancelled => {
                            saved
                                .goal
                                .settled(Terminal::Cancelled, self.goal_meter(&session).await)?;
                            return self.goals.save(saved).await;
                        }
                        MessageResolution::Pending => {
                            if superseded || saved.goal.status != Status::Active {
                                let _ordered = self.runs.ordered(&session).await;
                                let queue = self.durable.queue();
                                // Re-observe after obtaining the admission order, before retracting.
                                if matches!(
                                    queue
                                        .resolve_message(session.clone(), message_id)
                                        .await
                                        .map_err(reason)?,
                                    MessageResolution::Pending
                                ) {
                                    let current =
                                        queue.read(session.clone()).await.map_err(reason)?;
                                    queue
                                        .execute(
                                            session.clone(),
                                            QueueCommand {
                                                id: Default::default(),
                                                at: UnixMillis(now() as i64),
                                                expected_revision: current.revision,
                                                edit: QueueEdit::Retract {
                                                    request: RequestId(key),
                                                },
                                            },
                                            vec![],
                                        )
                                        .await
                                        .map_err(reason)?;
                                }
                            }
                            return Ok(());
                        }
                        MessageResolution::Missing => {
                            if saved.goal.status == Status::Active
                                && saved.goal.arm.token_budget.is_some()
                            {
                                saved.goal.meter(self.goal_meter(&session).await?)?;
                            }
                            if saved.goal.status != Status::Active {
                                saved.goal.pending = None;
                                return self.goals.save(saved).await;
                            }
                            if !self.goal_session_tree_idle(&session).await? {
                                return Ok(());
                            }
                            let basis = match self.prepare_goal_continuation(&saved.goal).await {
                                Ok(basis) => basis,
                                Err(error) => {
                                    tracing::info!(cause = %error, "Goal is awaiting updated conversation settings");
                                    saved.goal.pause_for_settings();
                                    saved.goal.pending = None;
                                    return self.goals.save(saved).await;
                                }
                            };
                            let message = request.content;
                            let source = RootSourceMessage {
                                message: DeliveredMessage {
                                    origin: Some(maka_agent_facts::message::MessageOrigin::Goal {
                                        goal_id: saved.goal.id.to_string(),
                                        objective: saved.goal.arm.objective.clone(),
                                    }),
                                    message_id,
                                    submitted_content_digest: message
                                        .content_digest()
                                        .map_err(reason)?,
                                    content: message.clone(),
                                },
                                unprepared_content: message,
                                submitted_placement: Placement::CurrentTurn,
                                disposition: MessageDisposition::TurnStarted,
                                submitted_intent: None,
                                from_channel: false,
                            };
                            self.enqueue_background(
                                &session,
                                source,
                                &basis,
                                &key,
                                ["GoalStatus".to_owned()].into(),
                                false,
                            )
                            .await?;
                            return Ok(());
                        }
                    }
                }
            };
            let view = self.durable.frontier(run).await.map_err(reason)?;
            if view.spec.session_id != session || view.spec.owner != self.run_owner() {
                return Err("goal_execution_identity_changed".into());
            }
            if let Some(terminal) = view.terminal.clone() {
                let failure = if terminal == Terminal::Failed {
                    // A new iteration follows the same settlement rules as any follow-up.
                    if self.followup_blocked(&view).await? {
                        return Ok(());
                    }
                    Some(self.iteration_failure(&view).await?)
                } else {
                    None
                };
                saved
                    .goal
                    .settled(terminal, self.goal_meter(&session).await)?;
                if let Some(failure) = failure {
                    saved.goal.failed(failure);
                }
                return self.goals.save(saved).await;
            }
            if view.stopped && saved.goal.status == Status::Active {
                saved.goal.status = Status::Paused;
                self.goals.save(saved).await?;
                return Ok(());
            }
            // The initial user Run is observed, not owned by Goal. Only a Goal-produced
            // request may be stopped by Goal control; sibling/user Runs are untouched.
            if managed
                && matches!(saved.goal.status, Status::Cancelled | Status::Paused)
                && !view.stopped
            {
                self.durable
                    .control(
                        run,
                        Head::from(&view),
                        vec![Change::new(
                            Fact::StopRequested {
                                diagnostic: maka_agent_state::queue::GOAL_CONTROL_STOP.into(),
                                requester: maka_agent_facts::durable::StopRequester::Internal,
                            },
                            UnixMillis(now() as i64),
                        )],
                        vec![],
                    )
                    .await
                    .map_err(reason)?;
                self.wake_notify.notify_one();
            }
            return Ok(());
        }
        if saved.goal.status != Status::Active || !self.goal_session_tree_idle(&session).await? {
            return Ok(());
        }
        saved.goal.meter(self.goal_meter(&session).await?)?;
        if saved.goal.status == Status::Active {
            if let Err(error) = self.prepare_goal_continuation(&saved.goal).await {
                tracing::info!(cause = %error, "Goal is awaiting updated conversation settings");
                saved.goal.pause_for_settings();
                return self.goals.save(saved).await;
            }
            if !saved.goal.reserve().map_err(reason)? {
                return Ok(());
            }
        }
        self.goals.save(saved).await
    }
    async fn prepare_goal_continuation(
        &self,
        goal: &maka_goal::goal::Goal<BackgroundGrant>,
    ) -> Result<CapturedRun, String> {
        let basis = self
            .prepare_background(&goal.arm.grant, BackgroundKind::Goal(goal.id))
            .await?;
        self.check_goal_tools(&basis)?;
        Ok(basis)
    }
}

impl Owner {
    async fn iteration_failure(
        &self,
        view: &maka_agent_state::fold::RunView,
    ) -> Result<maka_goal::goal::IterationFailure, String> {
        let (retry_at, needs_user) = match model_failure(view)? {
            Some(maka_model::ModelError::Provider(failure)) => {
                failure.validate().map_err(reason)?;
                (
                    failure.retry_at_unix_ms(),
                    failure.reason() == maka_model::ProviderFailureReason::QuotaExhausted,
                )
            }
            Some(
                maka_model::ModelError::Http {
                    status: 401 | 403, ..
                }
                | maka_model::ModelError::RequestEncodingRejected { .. }
                | maka_model::ModelError::LocalAuthorization(_),
            ) => (None, true),
            _ => (None, false),
        };
        let mut diagnostic = None;
        let mut end = view.revision;
        while diagnostic.is_none() && end > 0 {
            let start = end.saturating_sub(32);
            let page = self
                .durable
                .history(view.run, start, (end - start) as u32)
                .await
                .map_err(reason)?;
            diagnostic = page.into_iter().rev().find_map(|fact| match fact.fact {
                Fact::RunTerminated { diagnostic, .. } => Some(diagnostic),
                _ => None,
            });
            end = start;
        }
        Ok(maka_goal::goal::IterationFailure {
            diagnostic: diagnostic
                .flatten()
                .or_else(|| view.recovery_failure_diagnostic()),
            retry_at,
            needs_user,
        })
    }
}

fn model_failure(
    view: &maka_agent_state::fold::RunView,
) -> Result<Option<maka_model::ModelError>, String> {
    let Some(closed) = view
        .current_attempt
        .and_then(|attempt| view.attempts.get(&attempt))
        .and_then(|attempt| attempt.closed.as_ref())
    else {
        return Ok(None);
    };
    closed
        .protocol
        .get("failure")
        .filter(|value| !value.is_null())
        .map(|failure| serde_json::from_value(failure.clone()).map_err(reason))
        .transpose()
}
