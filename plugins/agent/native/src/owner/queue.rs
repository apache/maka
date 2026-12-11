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

mod controls;
use super::capture_budget::{GOAL_ALLOWANCE_CHANGED, QueuedBudget};
use super::scheduler::Retry;
use super::*;

use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use maka_agent_facts::durable::*;
use maka_agent_facts::tools::ToolError;
use maka_agent_state::{
    Admission, ContentBlob, ReadyCause,
    queue::{Consume, QueueCommand, QueueEdit, RequestId},
};
use maka_plugin_core::operation::OperationCleanup;
use tokio::time::Instant;

const RETRY_LOG_INTERVAL: Duration = Duration::from_secs(60);

type AdmissionWaits = FuturesUnordered<BoxFuture<'static, ()>>;
type AdmissionGuards = (runs::Ordered, Option<tokio::sync::OwnedMutexGuard<()>>);

#[derive(Clone, Copy, Default)]
struct AdmissionEpochs {
    observation: u64,
    queue: u64,
    sources: u64,
}

struct AdmissionResult {
    session: String,
    request: RequestId,
    attempt: AdmissionEpochs,
    result: Result<AdmissionOutcome, AdmissionError>,
}

type AdmissionJob = BoxFuture<'static, AdmissionResult>;

// A `Deferred` attempt leaves the pending head in place, so its completion must
// not re-scan the same request; only an external observation may retry it.
#[derive(Debug, PartialEq, Eq)]
enum AdmissionOutcome {
    Settled,
    Deferred,
    Rescan,
}

// An auxiliary write raced the observation; the next pass must re-read it.
enum Admitted {
    Run(RunId),
    Deferred,
    Rescan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockScope {
    /// Cannot succeed for this request within the current activation.
    Activation,
    /// Blocked until a Queue topic commit advances `AdmissionEpochs::queue`.
    Queue,
}

struct BlockedAdmission {
    request: RequestId,
    scope: BlockScope,
    error: String,
    queue_epoch: u64,
}

impl BlockedAdmission {
    fn is_parked(&self, request: &RequestId, queue_epoch: u64) -> bool {
        &self.request == request
            && match self.scope {
                BlockScope::Activation => true,
                BlockScope::Queue => self.queue_epoch == queue_epoch,
            }
    }
}

struct RetryAdmission {
    request: RequestId,
    retry: Retry,
    attempts: u32,
    last_error: String,
    last_logged_at: Instant,
    suppressed_logs: u64,
}

impl RetryAdmission {
    fn is_waiting(&self, request: &RequestId, now: Instant) -> bool {
        &self.request == request && self.retry.at() > now
    }
}

#[derive(Default)]
struct Admissions {
    in_flight: BTreeSet<String>,
    deferred: BTreeMap<String, RequestId>,
    blocked: BTreeMap<String, BlockedAdmission>,
    retries: BTreeMap<String, RetryAdmission>,
    jobs: FuturesUnordered<AdmissionJob>,
}

impl Admissions {
    fn retry_at(&self, now: Instant) -> Option<Instant> {
        self.retries
            .iter()
            .filter(|(session, _)| !self.in_flight.contains(*session))
            .map(|(_, entry)| entry.retry.at())
            // A deadline that already elapsed woke us once. Re-arming it would
            // spin through failed scans instead of the producer-wide backoff.
            .filter(|at| *at > now)
            .min()
    }

    fn wake_retries_now(&mut self, now: Instant) {
        for (session, entry) in &mut self.retries {
            if !self.in_flight.contains(session) {
                entry.retry = entry.retry.wake_now(now);
            }
        }
    }

    fn is_skipped(
        &self,
        session: &str,
        request: &RequestId,
        queue_epoch: u64,
        now: Instant,
    ) -> bool {
        self.deferred
            .get(session)
            .is_some_and(|deferred| deferred == request)
            || self
                .blocked
                .get(session)
                .is_some_and(|blocked| blocked.is_parked(request, queue_epoch))
            || self
                .retries
                .get(session)
                .is_some_and(|retried| retried.is_waiting(request, now))
    }

    fn retain_pending(
        &mut self,
        unresolved: &BTreeSet<String>,
        pending: &BTreeMap<String, RequestId>,
    ) {
        self.retries.retain(|session, entry| {
            unresolved.contains(session) || pending.get(session) == Some(&entry.request)
        });
        self.blocked.retain(|session, entry| {
            unresolved.contains(session) || pending.get(session) == Some(&entry.request)
        });
    }
}

fn settle_admission(
    admissions: &mut Admissions,
    current: AdmissionEpochs,
    outcome: AdmissionResult,
    now: Instant,
) {
    let AdmissionResult {
        session,
        request,
        attempt,
        result,
    } = outcome;
    admissions.in_flight.remove(&session);
    match result {
        Ok(AdmissionOutcome::Settled | AdmissionOutcome::Rescan) => {
            admissions.deferred.remove(&session);
            admissions.blocked.remove(&session);
            admissions.retries.remove(&session);
        }
        Ok(AdmissionOutcome::Deferred) => {
            admissions.blocked.remove(&session);
            admissions.retries.remove(&session);
            // The attempt may predate an observation that already made this
            // request admissible.
            if attempt.observation == current.observation {
                admissions.deferred.insert(session, request);
            }
        }
        Err(AdmissionError::Retry(error)) => {
            admissions.deferred.remove(&session);
            admissions.blocked.remove(&session);
            let previous = admissions
                .retries
                .get(&session)
                .filter(|entry| entry.request == request);
            let mut next_retry = Retry::after_failure(previous.map(|entry| entry.retry), now);
            // A capability/source change that arrived while this attempt was in
            // flight or in the same biased select wave must not be lost behind
            // backoff; wake once while preserving delay and log-throttle state.
            if attempt.sources != current.sources {
                next_retry = next_retry.wake_now(now);
            }
            let attempts = previous.map_or(1, |entry| entry.attempts.saturating_add(1));
            let (last_logged_at, suppressed_logs) = match previous {
                Some(entry)
                    if entry.last_error == error
                        && now.saturating_duration_since(entry.last_logged_at)
                            < RETRY_LOG_INTERVAL =>
                {
                    let suppressed = entry.suppressed_logs.saturating_add(1);
                    tracing::debug!(
                        %session,
                        %error,
                        attempt = attempts,
                        suppressed,
                        next_retry_ms = next_retry.delay().as_millis() as u64,
                        "Original queued admission retry deferred"
                    );
                    (entry.last_logged_at, suppressed)
                }
                Some(entry) => {
                    tracing::error!(
                        %session,
                        %error,
                        attempt = attempts,
                        suppressed = entry.suppressed_logs,
                        next_retry_ms = next_retry.delay().as_millis() as u64,
                        "Original queued admission requires reconciliation"
                    );
                    (now, 0)
                }
                None => {
                    tracing::error!(
                        %session,
                        %error,
                        attempt = attempts,
                        next_retry_ms = next_retry.delay().as_millis() as u64,
                        "Original queued admission requires reconciliation"
                    );
                    (now, 0)
                }
            };
            admissions.retries.insert(
                session,
                RetryAdmission {
                    request,
                    retry: next_retry,
                    attempts,
                    last_error: error,
                    last_logged_at,
                    suppressed_logs,
                },
            );
        }
        Err(AdmissionError::BlockedUntilQueueChange(error)) => {
            admissions.deferred.remove(&session);
            admissions.retries.remove(&session);
            let already_logged = admissions.blocked.get(&session).is_some_and(|entry| {
                entry.request == request && entry.scope == BlockScope::Queue && entry.error == error
            });
            if !already_logged {
                tracing::warn!(
                    %session,
                    %error,
                    "Queued admission is blocked until the queue changes"
                );
            }
            admissions.blocked.insert(
                session,
                BlockedAdmission {
                    request,
                    scope: BlockScope::Queue,
                    error,
                    queue_epoch: attempt.queue,
                },
            );
        }
        Err(AdmissionError::Permanent(error)) => {
            admissions.deferred.remove(&session);
            admissions.retries.remove(&session);
            let already_logged = admissions.blocked.get(&session).is_some_and(|entry| {
                entry.request == request
                    && entry.scope == BlockScope::Activation
                    && entry.error == error
            });
            if !already_logged {
                tracing::warn!(%session, %error, "Queued admission is permanently blocked");
            }
            admissions.blocked.insert(
                session,
                BlockedAdmission {
                    request,
                    scope: BlockScope::Activation,
                    error,
                    queue_epoch: current.queue,
                },
            );
        }
    }
}

impl Owner {
    pub fn activated(self: &Arc<Self>) {
        if self.store.checkpoint_execution().is_none() {
            self.recover_removed_sessions();
        }
        self.scheduler.bind(self);
        self.todo.bind(self);
        self.recall
            .authority
            .set(Arc::downgrade(self))
            .expect("Recall bound once");
        self.bot.bind(self);
        self.goals.bind(self);
        // Managed execution owns one ordinary Session, not Root-wide producers.
        if self.store.checkpoint_execution().is_none() {
            self.start_goals();
            self.start_schedules();
            self.start_bot_wake();
            self.start_channels();
            self.start_completion_notifications();
            self.start_automatic_memory();
            self.start_root_delivery();
        }
        let owner = self.clone();
        self.producers.spawn(async move { owner.schedule().await });
    }

    /// The SQL levels choose runnable work. Notices only invalidate that read.
    async fn schedule(self: Arc<Self>) {
        let mut queue = self
            .store
            .subscribe_topic(maka_event_log::CommitTopic::Queue);
        let mut runs = self
            .store
            .subscribe_topic(maka_event_log::CommitTopic::RunScheduling);
        let mut completions = self
            .store
            .subscribe_topic(maka_event_log::CommitTopic::MessageCompletions);
        let root = match self.store.owned_root() {
            Ok(root) => root,
            Err(_) => return,
        };
        if let Some(execution) = self.store.checkpoint_execution()
            && let Err(error) = execution.check().await
        {
            tracing::error!(%error, "Execution authority refused queue recovery");
            return;
        }
        if let Err(error) = self
            .durable
            .queue()
            .recover_undelivered_steering(
                self.run_owner(),
                self.store
                    .checkpoint_execution()
                    .map(|e| e.grant().binding.source.session.clone()),
                UnixMillis(now() as i64),
            )
            .await
        {
            tracing::error!(%error, "Failed to recover undelivered steering");
        }
        let mut sources = root.capability_changes();
        let mut cause = ReadyCause::CapabilitySourceChanged;
        let mut cold_probe = true;
        let mut authority_due: Option<UnixMillis> = None;
        let mut retry: Option<Retry> = None;
        let mut admissions = Admissions::default();
        let mut epochs = AdmissionEpochs::default();
        let mut completed: Option<AdmissionResult> = None;
        loop {
            if self.stop.is_cancelled() {
                return;
            }
            // One commit usually publishes several topics. Consume them together
            // so a single scan serves the whole wave, and settle completed
            // attempts against the newest observation rather than the one that
            // dispatched them.
            let mut observed = false;
            let mut queue_observed = false;
            let mut sources_observed = false;
            match sources.has_changed() {
                Ok(true) => {
                    sources.borrow_and_update();
                    cause = ReadyCause::CapabilitySourceChanged;
                    observed = true;
                    sources_observed = true;
                }
                Ok(false) => {}
                Err(_) => return,
            }
            match queue.has_changed() {
                Ok(true) => {
                    queue.borrow_and_update();
                    observed = true;
                    queue_observed = true;
                }
                Ok(false) => {}
                Err(_) => return,
            }
            for subscription in [&mut runs, &mut completions] {
                match subscription.has_changed() {
                    Ok(true) => {
                        subscription.borrow_and_update();
                        observed = true;
                    }
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
            if observed {
                epochs.observation = epochs.observation.wrapping_add(1);
                admissions.deferred.clear();
            }
            if queue_observed {
                epochs.queue = epochs.queue.wrapping_add(1);
            }
            if sources_observed {
                epochs.sources = epochs.sources.wrapping_add(1);
                admissions.wake_retries_now(Instant::now());
            }
            if let Some(outcome) = completed.take() {
                settle_admission(&mut admissions, epochs, outcome, Instant::now());
            }
            // Coalesce the completions already available so one scan serves the
            // whole wave instead of rescanning once per job.
            while let Some(outcome) = admissions.jobs.next().now_or_never().flatten() {
                settle_admission(&mut admissions, epochs, outcome, Instant::now());
            }
            let first_failure = retry.is_none();
            let at = UnixMillis(now() as i64);
            promote_authority_due(at, &mut authority_due, &mut cause);
            let mut failed = false;
            match self.reconcile_model_readers(cold_probe).await {
                Ok(()) => cold_probe = false,
                Err(_) => {
                    if first_failure {
                        tracing::error!(
                            stage = "model_cleanup_reconciliation_failed",
                            "Agent model cleanup reconciliation failed"
                        );
                    }
                    failed = true;
                }
            }
            let scan_now = Instant::now();
            let mut admission_waits = match self
                .schedule_ready_at(at, cause, &mut admissions, epochs, scan_now)
                .await
            {
                Ok((waits, wake_failed)) => {
                    failed |= wake_failed;
                    waits
                }
                Err(error) => {
                    if first_failure {
                        tracing::error!(
                            stage = "ready_reconciliation_failed",
                            %error,
                            "Agent ready reconciliation failed"
                        );
                    }
                    failed = true;
                    AdmissionWaits::new()
                }
            };
            if cause == ReadyCause::CapabilitySourceChanged {
                match self
                    .durable
                    .next_due_after_with_cause(self.run_owner(), at, cause)
                    .await
                {
                    Ok(due) => authority_due = due,
                    Err(_) => {
                        if first_failure {
                            tracing::error!(
                                stage = "authority_due_read_failed",
                                "Agent source-driven due read failed"
                            );
                        }
                        failed = true;
                    }
                }
            }
            let ordinary_due = match self.durable.next_due_after(self.run_owner(), at).await {
                Ok(due) => due,
                Err(_) => {
                    if first_failure {
                        tracing::error!(stage = "due_read_failed", "Agent due read failed");
                    }
                    failed = true;
                    None
                }
            };
            // The scan skipped deadlines that were still in its future, so keep
            // them armed even if the scan ran past them; a failed scan instead
            // leaves the producer backoff in charge.
            let admission_retry_at = if failed {
                admissions.retry_at(Instant::now())
            } else {
                admissions.retry_at(scan_now)
            };
            // A failed read must keep the original cause so the retry still sweeps
            // authority-blocked runs; only a fully successful read resets it.
            settle_reads(failed, &mut cause, &mut retry, Instant::now());
            if failed {
                // The failed pass may have missed the change that made a parked
                // session admissible, so re-evaluate deferred and queue-blocked
                // sessions (activation-permanent blocks remain parked).
                epochs.observation = epochs.observation.wrapping_add(1);
                epochs.queue = epochs.queue.wrapping_add(1);
                admissions.deferred.clear();
            }
            let due = ordinary_due.into_iter().chain(authority_due).min();
            let deadline = async {
                match due {
                    Some(due) => {
                        tokio::time::sleep(Duration::from_millis(
                            due.0.saturating_sub(now() as i64).max(0) as u64,
                        ))
                        .await
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            let retry_at = retry.map(Retry::at);
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => return,
                outcome = admissions.jobs.next(), if !admissions.jobs.is_empty() => {
                    completed = Some(outcome.expect("admission job is present"));
                },
                changed = sources.changed() => {
                    if changed.is_err() { return; }
                    cause = ReadyCause::CapabilitySourceChanged;
                    epochs.observation = epochs.observation.wrapping_add(1);
                    epochs.sources = epochs.sources.wrapping_add(1);
                    admissions.deferred.clear();
                    admissions.wake_retries_now(Instant::now());
                },
                changed = queue.changed() => {
                    if changed.is_err() { return; }
                    epochs.observation = epochs.observation.wrapping_add(1);
                    epochs.queue = epochs.queue.wrapping_add(1);
                    admissions.deferred.clear();
                },
                changed = runs.changed() => {
                    if changed.is_err() { return; }
                    epochs.observation = epochs.observation.wrapping_add(1);
                    admissions.deferred.clear();
                },
                _ = self.wake_notify.notified() => {
                    epochs.observation = epochs.observation.wrapping_add(1);
                    admissions.deferred.clear();
                },
                changed = completions.changed() => {
                    if changed.is_err() { return; }
                    epochs.observation = epochs.observation.wrapping_add(1);
                    admissions.deferred.clear();
                },
                _ = admission_waits.next(), if !admission_waits.is_empty() => {},
                _ = deadline => {
                    epochs.observation = epochs.observation.wrapping_add(1);
                    admissions.deferred.clear();
                    if authority_due.is_some_and(|due| due.0 <= now() as i64) {
                        cause = ReadyCause::CapabilitySourceChanged;
                        authority_due = None;
                    }
                },
                () = async {
                    if let Some(at) = retry_at {
                        tokio::time::sleep_until(at).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {},
                () = async {
                    if let Some(at) = admission_retry_at {
                        tokio::time::sleep_until(at).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {},
            }
        }
    }

    async fn schedule_ready_at(
        self: &Arc<Self>,
        at: UnixMillis,
        cause: ReadyCause,
        admissions: &mut Admissions,
        attempt: AdmissionEpochs,
        now: Instant,
    ) -> Result<(AdmissionWaits, bool), String> {
        if let Some(execution) = self.store.checkpoint_execution() {
            execution.check().await.map_err(|e| e.to_string())?;
        }
        let waits = AdmissionWaits::new();
        // A per-Run wake failure must not abort other Runs, but it does leave a
        // ready Run without a future deadline, so the caller arms a bounded retry.
        let mut wake_failed = false;
        let mut sessions = BTreeSet::new();
        let mut after = None;
        loop {
            let page = self
                .durable
                .ready_runs_with_cause(self.run_owner(), at, after, 64, cause)
                .await
                .map_err(|e| e.to_string())?;
            if page.is_empty() {
                break;
            }
            for entry in page {
                after = Some(entry.admission_sequence);
                if !self.execution_contains_session(&entry.session_id) {
                    continue;
                }
                if let maka_agent_state::DriverPurpose::LateExternalCleanup { task } = entry.purpose
                {
                    if let Err(error) = self.wake_cleanup(entry.run, entry.session_id, task).await {
                        tracing::error!(run = %entry.run, %error, "Original cleanup source could not be scheduled");
                        wake_failed = true;
                    }
                    continue;
                }
                {
                    let runs = self.runs.state().await;
                    if runs
                        .preparing
                        .get(&entry.session_id)
                        .is_some_and(|preparing| preparing.run == entry.run)
                        || runs
                            .controls
                            .get(&entry.session_id)
                            .is_some_and(|control| control.execution.run_id == entry.run)
                        || runs
                            .finishing
                            .get(&entry.session_id)
                            .is_some_and(|finishing| *finishing == entry.run)
                    {
                        continue;
                    }
                }
                // One unreadable Run must not stop admission for every other session.
                if let Err(error) = self.wake_run(entry.run).await {
                    tracing::error!(run = %entry.run, %error, "Agent Run could not be scheduled");
                    wake_failed = true;
                }
            }
        }
        let mut pending: BTreeMap<String, RequestId> = BTreeMap::new();
        // An unreadable queue or an attempt still in flight says nothing about
        // whether the request left the queue, so keep its backoff until it settles.
        let mut unresolved = BTreeSet::new();
        let mut after = None;
        loop {
            let page = self
                .durable
                .queue()
                .ready(self.run_owner(), after.clone(), 64)
                .await
                .map_err(|e| e.to_string())?;
            if page.is_empty() {
                break;
            }
            for ready in page {
                after = Some(ready.cursor);
                let session = ready.entry.request.spec.session_id.clone();
                if !self.execution_contains_session(&session) {
                    continue;
                }
                if !ready.entry.placement.is_followup() {
                    continue;
                }
                // `ready` is ordered by position, so one attempt per session per
                // scan; dedupe before the extra read instead of querying it once
                // per Goal row.
                if !sessions.insert(session.clone()) {
                    continue;
                }
                if self.runs.state().await.busy(&session) {
                    // Busy is not a failed attempt; the Run transition will wake
                    // the scan again when this request becomes admissible. Keep
                    // any blocked entry unresolved until the session is idle.
                    admissions.retries.remove(&session);
                    unresolved.insert(session);
                    continue;
                }
                if admissions.in_flight.contains(&session) {
                    unresolved.insert(session);
                    continue;
                }
                let entry = if matches!(ready.entry.request.spec.trigger, Trigger::Goal { .. }) {
                    match self
                        .durable
                        .queue()
                        .admittable_followup(self.run_owner(), session.clone(), self.prefix.clone())
                        .await
                    {
                        Ok(Some((_, entry))) => entry,
                        Ok(None) => continue,
                        Err(error) => {
                            tracing::error!(%session, %error, "Goal queue readiness is unavailable");
                            wake_failed = true;
                            unresolved.insert(session);
                            continue;
                        }
                    }
                } else {
                    ready.entry
                };
                // The attempted request may differ from the ready head when a
                // user message passes a waiting Goal.
                let request = entry.request.id.clone();
                // Only tracked sessions need the pending snapshot; building it
                // for every entry clones ids and grows the map for nothing.
                if admissions.retries.contains_key(&session)
                    || admissions.blocked.contains_key(&session)
                {
                    pending.insert(session.clone(), request.clone());
                }
                if admissions.is_skipped(&session, &request, attempt.queue, now) {
                    continue;
                }
                let is_goal = matches!(entry.request.spec.trigger, Trigger::Goal { .. });
                let (ordered, goal) = match self.queue_admission(&session, is_goal) {
                    Ok(guards) => guards,
                    Err(wait) => {
                        // Lock contention is not a failed attempt; preserve any
                        // existing retry backoff or block state while waiting
                        // for unlock.
                        unresolved.insert(session);
                        waits.push(wait);
                        continue;
                    }
                };
                let job = {
                    let owner = self.clone();
                    let session = session.clone();
                    let request = request.clone();
                    self.workers.spawn(async move {
                        owner.admit_queued(&session, request, ordered, goal).await
                    })
                };
                admissions.in_flight.insert(session.clone());
                admissions.jobs.push(Box::pin(async move {
                    let result = match job.await {
                        Ok(result) => result,
                        Err(error) => Err(AdmissionError::Retry(format!(
                            "agent_admission_task_failed: {error}"
                        ))),
                    };
                    AdmissionResult {
                        session,
                        request,
                        attempt,
                        result,
                    }
                }));
            }
        }
        admissions.retain_pending(&unresolved, &pending);
        // A queue write can wake us before its admission locks are released.
        // Retry on unlock even if there are no further durable changes.
        Ok((waits, wake_failed))
    }

    pub(super) fn queue_admission(
        &self,
        session: &str,
        is_goal: bool,
    ) -> Result<AdmissionGuards, BoxFuture<'static, ()>> {
        let goal = if is_goal {
            match self.goals.gate.clone().try_lock_owned() {
                Ok(goal) => Some(goal),
                Err(_) => {
                    let gate = self.goals.gate.clone();
                    return Err(async move { drop(gate.lock_owned().await) }.boxed());
                }
            }
        } else {
            None
        };
        match self.runs.try_ordered(session) {
            Ok(ordered) => Ok((ordered, goal)),
            Err(_) => {
                let runs = self.runs.clone();
                let session = session.to_owned();
                Err(async move { drop(runs.ordered(&session).await) }.boxed())
            }
        }
    }

    async fn admit_queued(
        self: &Arc<Self>,
        session: &str,
        request: RequestId,
        ordered: runs::Ordered,
        goal: Option<tokio::sync::OwnedMutexGuard<()>>,
    ) -> Result<AdmissionOutcome, AdmissionError> {
        if self.stop.is_cancelled() {
            return Ok(AdmissionOutcome::Settled);
        }
        self.require_execution(session).await?;
        let Some(original) = self
            .durable
            .queue()
            .entry(session.into(), request.clone())
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(AdmissionOutcome::Settled);
        };
        self.require_execution_spec(&original.request.spec).await?;
        let busy = {
            let runs = ordered.state().await;
            runs.closing || runs.busy(session)
        };
        if busy {
            return Ok(AdmissionOutcome::Deferred);
        }
        if let Some(run) = self
            .durable
            .latest_run(session.into())
            .await
            .map_err(|e| e.to_string())?
        {
            let latest = self
                .durable
                .frontier(run)
                .await
                .map_err(|e| e.to_string())?;
            if latest.terminal.is_none() || latest.blocks_followup() {
                return Ok(AdmissionOutcome::Deferred);
            }
        }
        if matches!(original.request.spec.trigger, Trigger::Goal { .. }) && goal.is_none() {
            return Err("agent_goal_admission_source_changed".into());
        }
        let Some((queue_revision, entry)) = self
            .durable
            .queue()
            .admittable_followup(self.run_owner(), session.into(), self.prefix.clone())
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(AdmissionOutcome::Settled);
        };
        if entry.request.id != request {
            // The head is not this request (for example another owner's row);
            // leave it parked until an observation changes the head.
            return Ok(AdmissionOutcome::Deferred);
        }
        let current = self.mutable_session(session).await?;
        if current.archived {
            // Restore commits with the Queue topic, which wakes this producer again.
            return Err(AdmissionError::BlockedUntilQueueChange(
                "agent_session_configuration_changed".into(),
            ));
        }
        // This is a current Root capability check, not acceptance of the saved permission basis.
        let scope = self
            .current_work_scope(session, &current.configuration)
            .await
            .map_err(|e| e.to_string())?;
        let basis = match &entry.request.spec.budget_basis {
            Some(reference) => Some(
                self.durable
                    .queue()
                    .content(session.into(), request.clone(), reference.clone())
                    .await
                    .map_err(|error| error.to_string())?,
            ),
            None => None,
        };
        let at = UnixMillis(now() as i64);
        let mut queued = entry.request.clone();
        let guard = match self
            .prepare_queued_budget(&mut queued.spec, basis, &queued.message_id)
            .await?
        {
            QueuedBudget::Ready(guard) => guard,
            QueuedBudget::Limited => return Ok(AdmissionOutcome::Deferred),
        };
        let replacement = match &mut queued.spec.backend {
            BackendSpec::Executor {
                selection,
                descriptor,
            } if selection.executor == "external"
                && selection.settings.runtime.is_some()
                && queued.spec.budget_basis.is_none()
                && matches!(&queued.spec.trigger, Trigger::Message { .. }) =>
            {
                // Executors are captured once per activation; a disabled runtime
                // or invalid selection cannot heal until a new activation starts.
                let accepted = self
                    .executors
                    .select(selection.clone())
                    .map_err(AdmissionError::Permanent)?
                    .accepted;
                let current = ContentBlob::json(&accepted)
                    .map_err(|error| AdmissionError::Permanent(error.to_string()))?;
                if current.reference() == descriptor {
                    None
                } else {
                    *descriptor = current.reference().clone();
                    Some(current)
                }
            }
            BackendSpec::Executor { selection, .. } => {
                // Any queued executor request that cannot be selected in this
                // activation would fail restoration immediately after admission.
                self.executors
                    .select(selection.clone())
                    .map_err(AdmissionError::Permanent)?;
                None
            }
            _ => None,
        };
        let (lease, effects) = scope.accept(self.stop.child_token());
        let committed: Result<Admitted, String> = async {
            let selected = lease.store();
            let custody = selected.work_custody().map_err(|error| error.to_string())?;
            let writer = self
                .store
                .data_writer_for_work(custody.as_ref(), session)
                .map_err(|error| error.to_string())?;
            let state = self
                .durable
                .with_data_writer(writer.clone())
                .map_err(|error| error.to_string())?;
            // A pending message has no admitted execution. Keep its identity,
            // input and policy, and commit the current executor before consuming it.
            let expected_revision = if let Some(descriptor) = replacement {
                let update = state
                    .queue()
                    .execute(
                        session.into(),
                        QueueCommand {
                            id: FactId::new(),
                            at,
                            expected_revision: queue_revision,
                            edit: QueueEdit::Update {
                                request: Box::new(queued.clone()),
                            },
                        },
                        vec![descriptor],
                    )
                    .await;
                match update {
                    Ok(commit) => commit.revision,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::RevisionConflict { .. }
                        ) =>
                    {
                        return Ok(Admitted::Deferred);
                    }
                    Err(error) => return Err(error.to_string()),
                }
            } else {
                queue_revision
            };
            let mut contents = Vec::new();
            let mut guard = guard;
            use maka_agent_facts::memory::MemoryAdmission;
            if queued.spec.budget_basis.is_none()
                && matches!(
                    queued.spec.memory_admission,
                    MemoryAdmission::Enabled | MemoryAdmission::Disabled
                )
            {
                let policy = self
                    .configuration
                    .runtime_policy()
                    .await
                    .map_err(|error| error.to_string())?;
                let eligible = matches!(queued.spec.backend, BackendSpec::Model { .. })
                    && queued.spec.workspace == current.configuration.workspace.path
                    && queued.spec.permission_basis == current.configuration.permission_basis();
                let kind = self.memory_admission(&current.configuration, eligible, &policy);
                queued.spec.memory_admission = kind;
                queued.spec.memory_projection = None;
                if kind == MemoryAdmission::Enabled {
                    let capture = self
                        .pin_capture(session, &current.configuration, policy.revision)
                        .await?;
                    let memory = writer
                        .query(capture.clone())
                        .await
                        .map_err(|error| error.to_string())?;
                    if let Some(memory) = memory {
                        let blob = ContentBlob::json(&memory).map_err(|error| error.to_string())?;
                        queued.spec.memory_projection = Some(blob.reference().clone());
                        contents.push(blob);
                    }
                    guard = Some(Arc::new(capture));
                    if self
                        .configuration
                        .runtime_policy()
                        .await
                        .map_err(|error| error.to_string())?
                        .revision
                        != policy.revision
                    {
                        self.wake_notify.notify_one();
                        return Ok(Admitted::Rescan);
                    }
                }
            }
            let mut admission = Admission::new(queued.spec, at, contents).with_queue(Consume {
                session: session.into(),
                requests: vec![request],
                expected_revision,
            });
            if let Some(guard) = guard {
                admission = admission.with_guard(guard);
            }
            if goal.is_some() {
                admission = admission.with_goal_completion_owner(self.prefix.clone());
            }
            let run = admission.run();
            for retry in [false, true] {
                let error = match state.admit(admission.clone()).await {
                    Ok(_) => return Ok(Admitted::Run(run)),
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::SessionBusy
                        ) =>
                    {
                        // The descendant's queue or Run transition will wake the scheduler.
                        return Ok(Admitted::Deferred);
                    }
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::InvalidTransition(reason)
                                if reason == GOAL_ALLOWANCE_CHANGED
                        ) =>
                    {
                        // An auxiliary write raced the observation. Re-read the
                        // budget on the next pass, including any newly hit limit.
                        self.wake_notify.notify_one();
                        return Ok(Admitted::Rescan);
                    }
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::RevisionConflict { .. }
                        ) =>
                    {
                        self.wake_notify.notify_one();
                        return Ok(Admitted::Rescan);
                    }
                    Err(error) => error,
                };
                if !matches!(
                    error.underlying(),
                    maka_event_log::StoreError::CommitUnknown(_)
                        | maka_event_log::StoreError::OperationUnknown
                ) {
                    return Err(error.to_string());
                }
                // The FIFO read settles the original SQL write. The queue cut
                // is consumed atomically with admission, before any tools run.
                if state
                    .admission_recorded(&admission)
                    .await
                    .map_err(|error| error.to_string())?
                {
                    return Ok(Admitted::Run(run));
                }
                if retry {
                    return Err(error.to_string());
                }
            }
            unreachable!("admission retries once after the original write is proven absent")
        }
        .await;
        if effects.settle().await.is_err() {
            lease.retain_unconfirmed(());
            return Err("agent_admission_cleanup_unconfirmed".into());
        }
        lease.finish();
        match committed? {
            Admitted::Run(run) => {
                drop(ordered);
                drop(goal);
                self.wake_run(run).await?;
                Ok(AdmissionOutcome::Settled)
            }
            Admitted::Deferred => Ok(AdmissionOutcome::Deferred),
            Admitted::Rescan => Ok(AdmissionOutcome::Rescan),
        }
    }

    pub(super) async fn wake_run(self: &Arc<Self>, run: RunId) -> Result<(), String> {
        let view = self
            .durable
            .frontier(run)
            .await
            .map_err(|e| e.to_string())?;
        if view.spec.owner != self.run_owner() || !matches!(view.spec.origin, RunOrigin::Local) {
            return Ok(());
        }
        if !self.execution_contains_session(&view.spec.session_id) {
            return Ok(());
        }
        self.require_execution_spec(&view.spec).await?;
        {
            let mut runs = self.runs.state().await;
            if view.terminal.is_some() {
                if runs
                    .failed_frontiers
                    .get(&view.spec.session_id)
                    .is_some_and(|(failed_run, _)| *failed_run == run)
                {
                    runs.failed_frontiers.remove(&view.spec.session_id);
                }
                return Ok(());
            }
            if !runs.can_probe(&view.spec.session_id, run, view.revision) {
                return Ok(());
            }
        }
        let cancellation = self.stop.child_token();
        let Some(claim) = self
            .durable
            .reserve_driver(
                run,
                maka_agent_state::DriverPurpose::Business,
                cancellation.clone(),
            )
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        let mut runs = self.runs.state().await;
        if !runs.can_probe(&view.spec.session_id, run, view.revision) {
            claim.deactivate();
            return Ok(());
        }
        let revision = view.revision;
        let session = view.spec.session_id;
        runs.failed_frontiers.remove(&session);
        let owner = self.clone();
        let token = cancellation.clone();
        let target = session.clone();
        let job = self.workers.spawn(async move {
            let activity = super::cleanup_driver::DriverActivity(claim.clone());
            let ordered = tokio::select! {
                biased;
                _ = token.cancelled() => None,
                ordered = owner.runs.ordered(&target) => Some(ordered),
            };
            let admitted = if let Some(ordered) = ordered {
                let state = ordered.state().await;
                let current = !state.closing
                    && !token.is_cancelled()
                    && state
                        .preparing
                        .get(&target)
                        .is_some_and(|preparing| preparing.run == run);
                drop(state);
                drop(ordered);
                current
            } else {
                false
            };
            if admitted {
                let (cleanup, retry_ready) = owner
                    .clone()
                    .drive_local(claim, activity, target, revision, token)
                    .await;
                owner.physical_availability_changed_after(retry_ready);
                return cleanup;
            }
            let mut state = owner.runs.state().await;
            if state
                .preparing
                .get(&target)
                .is_some_and(|preparing| preparing.run == run)
            {
                state.preparing.remove(&target);
            }
            drop(state);
            drop(claim);
            drop(activity);
            owner.physical_availability_changed();
            OperationCleanup::Confirmed
        });
        let completion = async move {
            match job.await {
                Ok(cleanup) => cleanup,
                Err(_) => OperationCleanup::Unconfirmed,
            }
        }
        .boxed()
        .shared();
        runs.preparing.insert(
            session,
            PreparingRun {
                run,
                cancellation,
                completion,
            },
        );
        drop(runs);
        Ok(())
    }

    async fn drive_local(
        self: Arc<Self>,
        mut claim: maka_agent_state::DriverClaim,
        activity: super::cleanup_driver::DriverActivity,
        session: String,
        scheduled_revision: u64,
        cancellation: CancellationToken,
    ) -> (OperationCleanup, bool) {
        let mut activity = Some(activity);
        let run = claim.run();
        let initial = async {
            let root = self
                .store
                .owned_root()
                .map_err(|error| ("root_source_read_failed", RunError::from(error)))?;
            let view = self
                .durable
                .frontier(run)
                .await
                .map_err(|error| ("run_frontier_read_failed", RunError::from(error)))?;
            Ok::<_, (&'static str, RunError)>((root, view))
        }
        .await;
        let (root, view) = match initial {
            Ok(current) => current,
            Err((stage, error)) => {
                tracing::error!(%run, %error, stage, "Agent Run capability probe could not start");
                drop(activity.take());
                let mut runs = self.runs.state().await;
                if runs
                    .preparing
                    .get(&session)
                    .is_some_and(|preparing| preparing.run == run)
                {
                    runs.preparing.remove(&session);
                }
                runs.failed_frontiers
                    .insert(session, (run, scheduled_revision));
                drop(runs);
                return (OperationCleanup::Confirmed, false);
            }
        };
        let mut sources = root.capability_changes();
        sources.borrow_and_update();
        let turn = view.spec.turn_id.clone();
        let mut revision = view.revision;
        let mut view = Some(view);
        let mut retries = 0;
        let mut taken_over = false;
        let (result, cleanup) = loop {
            let current = view
                .take()
                .expect("driver view is read before each attempt");
            let (result, cleanup) = self
                .run_with_capabilities(current, claim.clone(), cancellation.clone())
                .await;
            drop(activity.take());
            let transient = matches!(cleanup, OperationCleanup::Confirmed)
                && result.as_ref().is_err_and(transient_driver_error);
            if !transient || retries == DRIVER_RETRY_DELAYS.len() {
                break (result, cleanup);
            }
            let cancelled = tokio::select! {
                biased;
                _ = cancellation.cancelled() => true,
                _ = tokio::time::sleep(DRIVER_RETRY_DELAYS[retries]) => false,
            };
            if cancelled {
                break (Err(RunError::Cancelled), cleanup);
            }
            retries += 1;
            let retried = async {
                let fresh = self
                    .durable
                    .reserve_driver(
                        run,
                        maka_agent_state::DriverPurpose::Business,
                        cancellation.clone(),
                    )
                    .await?;
                Ok::<_, maka_event_log::StoreError>(match fresh {
                    Some(fresh) => Some((fresh, self.durable.frontier(run).await?)),
                    None => None,
                })
            }
            .await;
            match retried {
                Ok(Some((fresh, current))) => {
                    activity = Some(super::cleanup_driver::DriverActivity(fresh.clone()));
                    claim = fresh;
                    revision = current.revision;
                    view = Some(current);
                }
                Ok(None) => {
                    taken_over = true;
                    break (Ok(maka_agent_engine::DriverExit::Retired { run }), cleanup);
                }
                Err(error) => break (Err(error.into()), cleanup),
            }
        };
        let result = match result {
            Err(error)
                if !taken_over
                    && matches!(cleanup, OperationCleanup::Confirmed)
                    && !self.stop.is_cancelled()
                    && !cancellation.is_cancelled()
                    && fails_run(&error) =>
            {
                let diagnostic = format!("Maka could not continue this turn: {error}");
                match Engine::new(self.durable.clone())
                    .fail_after_driver_error(&claim, diagnostic, UnixMillis(now() as i64))
                    .await
                {
                    Ok(exit) => {
                        tracing::error!(%run, %error, "Agent Run failed after a driver error");
                        Ok(exit)
                    }
                    Err(failure) => {
                        tracing::error!(%run, %error, %failure, "Agent Run failure could not be recorded");
                        Err(error)
                    }
                }
            }
            result => result,
        };
        if matches!(&cleanup, OperationCleanup::Unconfirmed) {
            tracing::error!(stage = "queue_cleanup_unconfirmed", cause = "cleanup_unconfirmed", consequence = "resources_retained", run_id = %run, session_id = %session, turn_id = %turn, activation = %self.revision.activation, outcome = ?result, "Agent original Root work remains unconfirmed");
        } else if let Err(error) = &result {
            let cause = match error {
                RunError::Store(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::EventConflict
                    ) =>
                {
                    "store_event_conflict"
                }
                RunError::Store(error)
                    if matches!(error.underlying(), maka_event_log::StoreError::Sqlite(_)) =>
                {
                    "store_sqlite"
                }
                RunError::Store(_)
                | RunError::Commit(_)
                | RunError::PublicationUncertain { .. } => "store_unavailable",
                RunError::Internal(_) => "worker_failed",
                _ => "execution_failed",
            };
            let error_variant = match error {
                RunError::Blocked(_) => "blocked",
                RunError::PublicationUncertain { .. } => "publication_uncertain",
                RunError::Busy => "busy",
                RunError::ContinuationChanged => "continuation_changed",
                RunError::ReconciliationRequired(_) => "reconciliation_required",
                RunError::InvalidInput(_) => "invalid_input",
                RunError::FrozenMemoryDenied(_) => "frozen_memory_denied",
                RunError::ModelUnavailable => "model_unavailable",
                RunError::AuthenticationRequired => "authentication_required",
                RunError::IsolationUnavailable(_) => "isolation_unavailable",
                RunError::CompactionFailed(_) | RunError::CompactionMismatch => "compaction_failed",
                RunError::Cancelled => "cancelled",
                RunError::ModelIncomplete => "model_incomplete",
                RunError::Commit(_) => "commit",
                RunError::Store(_) => "store",
                RunError::Model(_) => "model",
                RunError::Tool(_) => "tool",
                RunError::CleanupUnconfirmed => "cleanup_unconfirmed",
                RunError::Internal(_) => "internal",
                RunError::Json(_) => "json",
                RunError::Preparation(_) => "preparation",
                RunError::InvalidImage(_) => "invalid_image",
                RunError::PreparationCleanup(_) => "preparation_cleanup",
            };
            let tool_error_variant = match error {
                RunError::Tool(error) => match error {
                    ToolError::Failed(_) => "failed",
                    ToolError::Native(_) => "native",
                    ToolError::Io { .. } => "io",
                    ToolError::Persistence(_) => "persistence",
                    ToolError::OutcomeUnknown(_) => "outcome_unknown",
                    ToolError::OperationUnknown { .. } => "operation_unknown",
                    ToolError::OperationCleanupUnconfirmed { .. } => {
                        "operation_cleanup_unconfirmed"
                    }
                    ToolError::CleanupUnconfirmed(_) => "cleanup_unconfirmed",
                },
                _ => "none",
            };
            tracing::error!(stage = "queue_advance_failed", cause, error_variant, tool_error_variant, consequence = "operation_failed", run_id = %run, session_id = %session, turn_id = %turn, activation = %self.revision.activation, "Agent driver operation failed after physical settlement");
        }
        let authority_unavailable = match &result {
            Ok(maka_agent_engine::DriverExit::Blocked { blockers, .. }) => {
                blockers.iter().any(|(_, reason)| {
                    matches!(reason, BlockerKind::CurrentAuthorityUnavailable { .. })
                })
            }
            Err(RunError::Blocked(reason)) => matches!(
                reason.as_ref(),
                BlockerKind::CurrentAuthorityUnavailable { .. }
            ),
            _ => false,
        };
        let retry = self
            .finish_local_probe(
                run,
                &session,
                authority_unavailable,
                (result.is_err() && !authority_unavailable).then_some(revision),
                &sources,
            )
            .await;
        drop(root);
        (cleanup, retry)
    }
    pub(super) async fn finish_local_probe(
        &self,
        run: RunId,
        session: &str,
        authority_unavailable: bool,
        failed_revision: Option<u64>,
        sources: &tokio::sync::watch::Receiver<()>,
    ) -> bool {
        let mut runs = self.runs.state().await;
        if runs
            .preparing
            .get(session)
            .is_some_and(|preparing| preparing.run == run)
        {
            runs.preparing.remove(session);
        }
        if runs
            .controls
            .get(session)
            .is_some_and(|control| control.execution.run_id == run)
        {
            runs.controls.remove(session);
        }
        if runs
            .finishing
            .get(session)
            .is_some_and(|finishing| *finishing == run)
        {
            runs.finishing.remove(session);
        }
        if let Some(revision) = failed_revision {
            runs.failed_frontiers
                .insert(session.into(), (run, revision));
        }
        drop(runs);
        // The actual Root is retained by the probing caller until this check.
        let changed = sources
            .has_changed()
            .expect("live probing Root retains its source sender");
        !authority_unavailable || changed
    }
}

const DRIVER_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(4),
    Duration::from_secs(16),
];

fn transient_driver_error(error: &RunError) -> bool {
    use maka_event_log::StoreError;
    let RunError::Store(error) = error else {
        return false;
    };
    match error.underlying() {
        StoreError::WriterBusy | StoreError::CommitUnknown(_) | StoreError::OperationUnknown => {
            true
        }
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(failure, _)) => matches!(
            failure.code,
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
        ),
        _ => false,
    }
}

/// Whether a driver error leaves a Run that no driver will advance again.
fn fails_run(error: &RunError) -> bool {
    !error.is_cleanup_unconfirmed()
        && !matches!(error, RunError::Cancelled)
        && !matches!(error, RunError::Blocked(reason)
            if matches!(reason.as_ref(), BlockerKind::CurrentAuthorityUnavailable { .. }))
}

impl Runs {
    fn can_probe(&self, session: &str, run: RunId, revision: u64) -> bool {
        !self.closing
            && !self.busy(session)
            && self.failed_frontiers.get(session) != Some(&(run, revision))
    }
}

fn promote_authority_due(at: UnixMillis, due: &mut Option<UnixMillis>, cause: &mut ReadyCause) {
    if due.is_some_and(|due| due <= at) {
        *due = None;
        *cause = ReadyCause::CapabilitySourceChanged;
    }
}

fn settle_reads(failed: bool, cause: &mut ReadyCause, retry: &mut Option<Retry>, now: Instant) {
    if failed {
        *retry = Some(Retry::after_failure(*retry, now));
    } else {
        *retry = None;
        *cause = ReadyCause::Ordinary;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_api::contract::{
        BackendPreference, Workspace, WorkspaceAccess, WorkspacePermissions,
    };
    use maka_agent_api::executor::{ExternalConfiguration, Selection};
    use maka_agent_api::session::StoredSessionConfiguration;
    use maka_agent_facts::durable::{
        BackendSpec, Budget, FactId, RunOrigin, RunSpec, Trigger, UnixMillis,
    };
    use maka_agent_facts::execution::CollaborationMode;
    use maka_agent_facts::executor::Settings;
    use maka_agent_facts::input::RunInput;
    use maka_agent_facts::language::Language;
    use maka_agent_facts::memory::MemoryAdmission;
    use maka_agent_state::queue::{Placement as QueuePlacement, PreparedRequest};
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::{RootStore, SessionCreationRequest},
    };
    use maka_host_runtime::application::{
        NativeActivation, NativeRegistry,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use serde_json::json;
    use tokio::sync::{Mutex as AsyncMutex, oneshot};

    const TEST_AGENT_KEY: Uuid = Uuid::from_u128(0xA6E1);
    const TEST_GATEWAY_KEY: Uuid = Uuid::from_u128(0x6A72);

    fn req(id: &str) -> RequestId {
        RequestId(id.into())
    }

    fn outcome(
        session: &str,
        request: &str,
        attempt: AdmissionEpochs,
        result: Result<AdmissionOutcome, AdmissionError>,
    ) -> AdmissionResult {
        AdmissionResult {
            session: session.into(),
            request: req(request),
            attempt,
            result,
        }
    }

    #[test]
    fn permanent_error_parks_across_observations_and_queue_changes_until_request_changes() {
        let mut admissions = Admissions::default();
        let start = Instant::now();
        let attempt = AdmissionEpochs {
            observation: 1,
            queue: 1,
            sources: 0,
        };
        // Unrelated commits advanced epochs while the attempt was in flight;
        // activation-permanent blocks must still park instead of re-spawning.
        let current = AdmissionEpochs {
            observation: 4,
            queue: 2,
            sources: 1,
        };
        admissions.in_flight.insert("s1".into());
        settle_admission(
            &mut admissions,
            current,
            outcome(
                "s1",
                "req-codex",
                attempt,
                Err(AdmissionError::Permanent(
                    "invalid executor input or output: External agent runtime is not enabled: codex"
                        .into(),
                )),
            ),
            start,
        );

        assert!(!admissions.in_flight.contains("s1"));
        assert!(admissions.retries.is_empty());
        assert_eq!(admissions.retry_at(start), None);
        assert!(admissions.is_skipped("s1", &req("req-codex"), current.queue, start));

        admissions.deferred.clear();
        assert!(admissions.is_skipped("s1", &req("req-codex"), current.queue + 10, start));
        assert_eq!(admissions.retry_at(start), None);

        assert!(!admissions.is_skipped("s1", &req("req-next"), current.queue + 10, start));
        let pending = BTreeMap::from([("s1".into(), req("req-next"))]);
        admissions.retain_pending(&BTreeSet::new(), &pending);
        assert!(admissions.blocked.is_empty());
    }

    #[test]
    fn queue_blocked_error_parks_until_queue_epoch_advances() {
        let mut admissions = Admissions::default();
        let start = Instant::now();
        let epochs = AdmissionEpochs {
            observation: 2,
            queue: 3,
            sources: 0,
        };
        admissions.in_flight.insert("s-arch".into());
        settle_admission(
            &mut admissions,
            epochs,
            outcome(
                "s-arch",
                "req-1",
                epochs,
                Err(AdmissionError::BlockedUntilQueueChange(
                    "agent_session_configuration_changed".into(),
                )),
            ),
            start,
        );

        assert_eq!(admissions.retry_at(start), None);
        admissions.deferred.clear();
        assert!(admissions.is_skipped("s-arch", &req("req-1"), 3, start));
        assert!(!admissions.is_skipped("s-arch", &req("req-1"), 4, start));

        let next_epochs = AdmissionEpochs {
            observation: 5,
            queue: 4,
            sources: 0,
        };
        settle_admission(
            &mut admissions,
            next_epochs,
            outcome(
                "s-arch",
                "req-1",
                next_epochs,
                Err(AdmissionError::BlockedUntilQueueChange(
                    "agent_session_configuration_changed".into(),
                )),
            ),
            start + Duration::from_secs(1),
        );
        assert!(admissions.is_skipped("s-arch", &req("req-1"), 4, start + Duration::from_secs(1)));
    }

    #[test]
    fn retry_error_backs_off_exponentially_throttles_logs_and_wakes_on_source_change() {
        let mut admissions = Admissions::default();
        let epochs = AdmissionEpochs::default();
        let t0 = Instant::now();

        let expected_delays = [1u64, 2, 4, 8, 16, 30, 30];
        let mut now = t0;
        for (index, &secs) in expected_delays.iter().enumerate() {
            admissions.in_flight.insert("s-retry".into());
            settle_admission(
                &mut admissions,
                epochs,
                outcome(
                    "s-retry",
                    "req-1",
                    epochs,
                    Err(AdmissionError::Retry("database busy".into())),
                ),
                now,
            );
            let entry = admissions.retries.get("s-retry").expect("retry recorded");
            assert_eq!(entry.attempts, (index + 1) as u32);
            assert_eq!(entry.retry.delay(), Duration::from_secs(secs));
            assert_eq!(
                admissions.retry_at(now),
                Some(now + Duration::from_secs(secs))
            );
            assert!(admissions.is_skipped(
                "s-retry",
                &req("req-1"),
                epochs.queue,
                now + Duration::from_millis(5),
            ));
            assert!(!admissions.is_skipped(
                "s-retry",
                &req("req-1"),
                epochs.queue,
                now + Duration::from_secs(secs),
            ));
            if index == 0 {
                assert_eq!(entry.suppressed_logs, 0);
                assert_eq!(entry.last_logged_at, t0);
            } else if now.saturating_duration_since(t0) < RETRY_LOG_INTERVAL {
                assert_eq!(entry.suppressed_logs, index as u64);
                assert_eq!(entry.last_logged_at, t0);
            } else {
                // Attempt 7 at t0 + 61s crosses RETRY_LOG_INTERVAL and resets suppression.
                assert_eq!(entry.suppressed_logs, 0);
                assert_eq!(entry.last_logged_at, now);
            }
            now += Duration::from_secs(secs);
        }

        let last_logged = admissions
            .retries
            .get("s-retry")
            .expect("retry recorded")
            .last_logged_at;
        let soon = last_logged + Duration::from_secs(2);
        settle_admission(
            &mut admissions,
            epochs,
            outcome(
                "s-retry",
                "req-1",
                epochs,
                Err(AdmissionError::Retry("workspace locked".into())),
            ),
            soon,
        );
        let entry = admissions.retries.get("s-retry").expect("retry recorded");
        assert_eq!(entry.suppressed_logs, 0);
        assert_eq!(entry.last_logged_at, soon);

        let wake_time = soon + Duration::from_millis(50);
        assert!(admissions.is_skipped("s-retry", &req("req-1"), epochs.queue, wake_time));
        admissions.wake_retries_now(wake_time);
        assert!(!admissions.is_skipped("s-retry", &req("req-1"), epochs.queue, wake_time));

        let unresolved = BTreeSet::from(["s-retry".into()]);
        admissions.retain_pending(&unresolved, &BTreeMap::new());
        assert!(admissions.retries.contains_key("s-retry"));

        settle_admission(
            &mut admissions,
            epochs,
            outcome("s-retry", "req-1", epochs, Ok(AdmissionOutcome::Settled)),
            wake_time,
        );
        assert!(admissions.retries.is_empty());
        assert_eq!(admissions.retry_at(wake_time), None);
    }

    #[test]
    fn in_flight_retry_wakes_immediately_when_sources_epoch_advances_preserving_backoff_and_throttle()
     {
        let mut admissions = Admissions::default();
        let t0 = Instant::now();
        let initial = AdmissionEpochs {
            observation: 1,
            queue: 0,
            sources: 1,
        };
        admissions.in_flight.insert("s-race".into());
        settle_admission(
            &mut admissions,
            initial,
            outcome(
                "s-race",
                "req-1",
                initial,
                Err(AdmissionError::Retry("workspace unavailable".into())),
            ),
            t0,
        );
        let t1 = t0 + Duration::from_secs(1);
        admissions.in_flight.insert("s-race".into());
        settle_admission(
            &mut admissions,
            initial,
            outcome(
                "s-race",
                "req-1",
                initial,
                Err(AdmissionError::Retry("workspace unavailable".into())),
            ),
            t1,
        );
        assert_eq!(
            admissions.retries["s-race"].retry.delay(),
            Duration::from_secs(2)
        );
        assert_eq!(admissions.retries["s-race"].suppressed_logs, 1);

        // Capability change arrives while attempt #3 is in flight (or in the
        // same biased select wave before settle_admission runs).
        let t2 = t1 + Duration::from_secs(2);
        admissions.in_flight.insert("s-race".into());
        let after_source = AdmissionEpochs {
            observation: 2,
            queue: 0,
            sources: 2,
        };
        admissions.wake_retries_now(t2);
        settle_admission(
            &mut admissions,
            after_source,
            outcome(
                "s-race",
                "req-1",
                initial,
                Err(AdmissionError::Retry("workspace unavailable".into())),
            ),
            t2,
        );
        let entry = admissions.retries.get("s-race").expect("retry preserved");
        assert_eq!(entry.attempts, 3);
        assert_eq!(entry.retry.delay(), Duration::from_secs(4));
        assert_eq!(entry.suppressed_logs, 2);
        assert_eq!(entry.last_logged_at, t0);
        assert!(!admissions.is_skipped("s-race", &req("req-1"), after_source.queue, t2));

        // If the immediate post-source-change retry still fails at the new
        // sources epoch, backoff resumes from the preserved step without spinning.
        let t3 = t2 + Duration::from_millis(5);
        admissions.in_flight.insert("s-race".into());
        settle_admission(
            &mut admissions,
            after_source,
            outcome(
                "s-race",
                "req-1",
                after_source,
                Err(AdmissionError::Retry("workspace unavailable".into())),
            ),
            t3,
        );
        let entry = admissions.retries.get("s-race").expect("retry backed off");
        assert_eq!(entry.retry.delay(), Duration::from_secs(8));
        assert_eq!(entry.suppressed_logs, 3);
        assert!(admissions.is_skipped(
            "s-race",
            &req("req-1"),
            after_source.queue,
            t3 + Duration::from_millis(5),
        ));
        assert_eq!(admissions.retry_at(t3), Some(t3 + Duration::from_secs(8)));
    }

    struct QueueTestFixture {
        owner: Option<Arc<Owner>>,
        store: Option<Arc<RootStore>>,
        deployment: Uuid,
        revision: u64,
        agent_pkg: Package,
        gateway_pkg: Package,
        host: Option<Arc<Host>>,
        ws_path: String,
        _temp: tempfile::TempDir,
    }

    fn build_queue_test_packages() -> (Package, Package) {
        let agent_manifest = json!({
            "schemaVersion": 1,
            "id": "test.queue.agent",
            "displayName": "test.queue.agent",
            "description": "queue admission test",
            "application": Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.queue.agent".into(),
                    },
                    configuration: crate::configuration_schema().into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        crate::EXPORT.into(),
                        Export {
                            contract: crate::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        });
        let agent_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&agent_manifest).expect("manifest json"),
        )]))
        .expect("agent package");
        let gateway_manifest = json!({
            "schemaVersion": 1,
            "id": "test.queue.gateway",
            "displayName": "test.queue.gateway",
            "description": "queue test gateway",
            "application": Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.queue.gateway".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        });
        let gateway_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&gateway_manifest).expect("gateway manifest json"),
        )]))
        .expect("gateway package");
        (agent_pkg, gateway_pkg)
    }

    async fn activate_queue_host(
        store: Arc<RootStore>,
        deployment: Uuid,
        expected_revision: u64,
        agent_pkg: &Package,
        gateway_pkg: &Package,
        external: Option<ExternalConfiguration>,
    ) -> (Arc<Owner>, Arc<Host>) {
        let data = store.data_writer().expect("data writer");
        let state = maka_agent_state::Store::new(
            data.clone(),
            maka_agent_state::DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");

        let (tx, rx) = oneshot::channel::<Arc<Owner>>();
        let tx = Arc::new(AsyncMutex::new(Some(tx)));
        let catalog = Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
        ));
        let helper = std::env::current_exe().expect("current exe");
        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.queue.agent".into(),
                Arc::new(move |ctx, input| {
                    let tx = tx.clone();
                    let catalog = catalog.clone();
                    let state = state.clone();
                    let helper = helper.clone();
                    Box::pin(async move {
                        let owner = Owner::open(
                            ctx,
                            input,
                            catalog,
                            state,
                            helper,
                            crate::Resources::default(),
                        )
                        .await
                        .expect("open owner");
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(owner.clone());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .expect("insert queue test agent");
        native
            .insert(
                "test.queue.gateway".into(),
                Arc::new(|_, _| {
                    Box::pin(async move {
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .expect("insert queue test gateway");

        let mut values = json!({
            "permissions": {
                "access": "danger_full_access",
                "requestPermissions": true
            },
            "tools": []
        });
        if let Some(external) = external {
            values["external"] = serde_json::to_value(external).expect("external json");
        }
        let source = store
            .commit_application(
                deployment,
                expected_revision,
                serde_json::from_value(json!({
                    "instances": {
                        "agent": {
                            "key": TEST_AGENT_KEY,
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": { "values": values }
                        },
                        "gateway": {
                            "key": TEST_GATEWAY_KEY,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "agent": [{ "kind": "instance", "path": ["agent"], "export": crate::EXPORT }]
                            }
                        }
                    }
                }))
                .expect("application spec"),
                vec![],
                vec![agent_pkg.clone(), gateway_pkg.clone()],
            )
            .await
            .expect("commit application");

        let configuration = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [TEST_GATEWAY_KEY],
                    "import": "agent",
                    "grant": {
                        "methods": ["queue"],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        if expected_revision == 0 {
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");
        }
        let host = Host::open_with_options(
            store,
            deployment,
            native,
            None,
            configuration,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .expect("open host");

        let owner = rx.await.expect("owner activated");
        (owner, host)
    }

    async fn open_queue_fixture(external: Option<ExternalConfiguration>) -> QueueTestFixture {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws_dir = temp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace dir");
        let ws_dir = std::fs::canonicalize(&ws_dir).expect("canonical workspace dir");
        let root = Arc::new(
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
        let store = Arc::new(
            RootStore::open(root, &migrations)
                .await
                .expect("open root store"),
        );
        let (agent_pkg, gateway_pkg) = build_queue_test_packages();
        let deployment = Uuid::new_v4();
        let (owner, host) = activate_queue_host(
            store.clone(),
            deployment,
            0,
            &agent_pkg,
            &gateway_pkg,
            external,
        )
        .await;
        QueueTestFixture {
            owner: Some(owner),
            store: Some(store),
            deployment,
            revision: 1,
            agent_pkg,
            gateway_pkg,
            host: Some(host),
            ws_path: ws_dir.to_string_lossy().into_owned(),
            _temp: temp,
        }
    }

    impl QueueTestFixture {
        fn owner(&self) -> &Arc<Owner> {
            self.owner.as_ref().expect("active test owner")
        }

        async fn reactivate(&mut self, external: Option<ExternalConfiguration>) {
            if let Some(owner) = self.owner.take() {
                owner.stop.cancel();
                owner.workers.close();
                owner.workers.wait().await;
            }
            if let Some(host) = self.host.take() {
                host.shutdown().await.expect("shutdown prior host");
            }
            // Drop all handles holding the exclusive RootOwner lock before reopening.
            self.store.take();
            let root = Arc::new(
                RootOwner::open(
                    &self._temp.path().join("root"),
                    &RootNamespaces {
                        ownership: self._temp.path().join("ownership"),
                        control: self._temp.path().join("control"),
                    },
                )
                .expect("reopen root"),
            );
            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root, &migrations)
                    .await
                    .expect("reopen root store"),
            );
            let (owner, host) = activate_queue_host(
                store.clone(),
                self.deployment,
                self.revision,
                &self.agent_pkg,
                &self.gateway_pkg,
                external,
            )
            .await;
            self.revision += 1;
            self.store = Some(store);
            self.owner = Some(owner);
            self.host = Some(host);
        }
    }

    async fn create_external_session(fixture: &QueueTestFixture, session_id: &str, runtime: &str) {
        let now_ms = now();
        let selection = Selection {
            executor: "external".into(),
            settings: Settings {
                runtime: Some(runtime.into()),
                ..Settings::default()
            },
        };
        let workspace = Workspace {
            path: fixture.ws_path.clone(),
            project_id: None,
            worktree: None,
        };
        let permissions = WorkspacePermissions {
            access: WorkspaceAccess::DangerFullAccess,
            request_permissions: true,
        };
        let writer = fixture.owner().store.data_writer().expect("data writer");
        let create_stmt = fixture
            .owner()
            .store
            .prepare_session_creation(
                SessionCreationRequest {
                    id: session_id,
                    fingerprint: &format!("fp-{session_id}"),
                    owner_scope: &fixture.owner().prefix,
                    workspace: move |_| workspace,
                    project: None,
                    now: now_ms,
                },
                &writer,
                move |binding| {
                    let stored = StoredSessionConfiguration {
                        incognito: false,
                        parent_session_id: None,
                        backend: Some(BackendPreference::Executor {
                            selection: selection.clone(),
                        }),
                        applied_role: None,
                        collaboration_mode: CollaborationMode::default(),
                        tools: None,
                        compaction_prompt: None,
                        system_prompt: None,
                        title: "Queue Test".into(),
                        title_is_manual: false,
                        pinned: false,
                        labels: Vec::new(),
                        workspace: binding,
                        permissions: permissions.clone(),
                        native_access_before_external: None,
                        boundary_revision: 0,
                    };
                    Ok(serde_json::to_value(stored)?)
                },
            )
            .await
            .expect("prepare session creation");
        writer.write(create_stmt).await.expect("create session");
    }

    async fn enqueue_external_followup_on_session(
        fixture: &QueueTestFixture,
        session_id: &str,
        runtime: &str,
        expected_revision: u64,
    ) -> RequestId {
        let now_ms = now();
        let selection = Selection {
            executor: "external".into(),
            settings: Settings {
                runtime: Some(runtime.into()),
                ..Settings::default()
            },
        };
        let current = fixture
            .owner()
            .mutable_session(session_id)
            .await
            .expect("read created session");

        let descriptor = ContentBlob::json(&json!({
            "selection": selection,
            "import": "external",
            "member": 0,
            "basis": "prior-activation-basis",
        }))
        .expect("descriptor blob");
        let system_prompt = ContentBlob::json(&json!({ "text": "" })).expect("prompt blob");
        let tool_selection = ContentBlob::json(&json!([])).expect("tool selection blob");
        let request_id = RequestId(format!("req_{}", Uuid::new_v4().simple()));
        let message_id = format!("m_{}", Uuid::new_v4().simple());
        let raw_message: MessageInput =
            serde_json::from_value(json!({ "text": "hello" })).expect("message input");
        let source = RootSourceMessage {
            message: DeliveredMessage {
                origin: None,
                message_id: message_id.clone(),
                submitted_content_digest: raw_message
                    .content_digest()
                    .expect("message content digest"),
                content: raw_message.clone(),
            },
            unprepared_content: raw_message.clone(),
            submitted_placement: Placement::NextTurn,
            disposition: MessageDisposition::Followup,
            submitted_intent: None,
            from_channel: false,
        };
        let input = ContentBlob::json(&RunInput::Message {
            content: raw_message,
            request_fingerprint: None,
            source_messages: vec![source.clone()],
        })
        .expect("input blob");
        let source_msg = ContentBlob::json(&source).expect("source blob");
        let resources = ContentBlob::json(&json!({})).expect("resources blob");

        let resolved_perms = maka_sandbox::Permissions {
            sandbox: maka_sandbox::Sandbox::Disabled,
            approval: maka_sandbox::Approval::Never,
        };
        let spec = RunSpec {
            schema_version: 1,
            owner: fixture.owner().run_owner(),
            session_id: session_id.into(),
            turn_id: format!("t_{}", Uuid::new_v4().simple()),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: message_id.clone(),
            },
            workspace: fixture.ws_path.clone(),
            permission_basis: current.configuration.permission_basis(),
            permission_ceiling: resolved_perms,
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Executor {
                selection,
                descriptor: descriptor.reference().clone(),
            },
            collaboration: CollaborationMode::default(),
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            memory_admission: MemoryAdmission::Disabled,
            automatic_memory_epoch: None,
            system_prompt: system_prompt.reference().clone(),
            tool_selection: tool_selection.reference().clone(),
            input: input.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        };
        let prepared = PreparedRequest {
            id: request_id.clone(),
            message_id,
            spec,
            enqueue_memory_epoch: None,
            source: source_msg.reference().clone(),
            resources: resources.reference().clone(),
            required_tools: BTreeSet::new(),
        };
        let command = QueueCommand {
            id: FactId::new(),
            at: UnixMillis(now_ms as i64),
            expected_revision,
            edit: QueueEdit::Enqueue {
                request: Box::new(prepared),
                placement: QueuePlacement::Followup,
            },
        };
        fixture
            .owner()
            .durable
            .queue()
            .execute(
                session_id.into(),
                command,
                vec![
                    descriptor,
                    system_prompt,
                    tool_selection,
                    input,
                    source_msg,
                    resources,
                ],
            )
            .await
            .expect("enqueue followup");
        request_id
    }

    async fn enqueue_external_followup(
        fixture: &QueueTestFixture,
        session_id: &str,
        runtime: &str,
    ) -> RequestId {
        create_external_session(fixture, session_id, runtime).await;
        enqueue_external_followup_on_session(fixture, session_id, runtime, 0).await
    }

    #[tokio::test]
    async fn disabled_external_runtime_is_classified_permanent_and_does_not_spin() {
        let external: ExternalConfiguration = serde_json::from_value(json!({
            "runtimes": {
                "claude": true,
                "codex": false
            }
        }))
        .expect("external config");
        let fixture = open_queue_fixture(Some(external)).await;
        let session = format!("{}{}", fixture.owner().prefix, Uuid::new_v4().simple());
        let request = enqueue_external_followup(&fixture, &session, "codex").await;

        let ordered = fixture.owner().runs.ordered(&session).await;
        let direct = fixture
            .owner()
            .admit_queued(&session, request.clone(), ordered, None)
            .await;
        match direct {
            Err(AdmissionError::Permanent(message)) => {
                assert!(
                    message.contains("External agent runtime is not enabled: codex"),
                    "unexpected permanent error: {message}"
                );
            }
            other => panic!("expected Permanent admission error, got {other:?}"),
        }

        let mut admissions = Admissions::default();
        let mut epochs = AdmissionEpochs::default();
        let (_, wake_failed) = fixture
            .owner()
            .schedule_ready_at(
                UnixMillis(now() as i64),
                ReadyCause::Ordinary,
                &mut admissions,
                epochs,
                Instant::now(),
            )
            .await
            .expect("scan 1");
        assert!(!wake_failed);
        assert_eq!(admissions.in_flight.len(), 1);

        let completed = admissions
            .jobs
            .next()
            .await
            .expect("admission job finished");
        assert!(matches!(
            completed.result,
            Err(AdmissionError::Permanent(ref message))
                if message.contains("External agent runtime is not enabled: codex")
        ));
        settle_admission(&mut admissions, epochs, completed, Instant::now());
        assert!(admissions.retries.is_empty());
        assert_eq!(admissions.retry_at(Instant::now()), None);
        assert_eq!(
            admissions
                .blocked
                .get(&session)
                .map(|entry| (&entry.request, entry.scope)),
            Some((&request, BlockScope::Activation))
        );

        epochs.observation += 5;
        epochs.queue += 2;
        admissions.deferred.clear();

        let (_, wake_failed) = fixture
            .owner()
            .schedule_ready_at(
                UnixMillis(now() as i64),
                ReadyCause::Ordinary,
                &mut admissions,
                epochs,
                Instant::now(),
            )
            .await
            .expect("scan 2");
        assert!(!wake_failed);
        assert!(
            admissions.in_flight.is_empty(),
            "must not re-spawn blocked request"
        );
        assert!(admissions.jobs.is_empty());
        assert_eq!(admissions.retry_at(Instant::now()), None);
    }

    #[tokio::test]
    async fn missing_external_executor_is_classified_permanent_and_parks() {
        let fixture = open_queue_fixture(None).await;
        let session = format!("{}{}", fixture.owner().prefix, Uuid::new_v4().simple());
        let request = enqueue_external_followup(&fixture, &session, "codex").await;

        let ordered = fixture.owner().runs.ordered(&session).await;
        let direct = fixture
            .owner()
            .admit_queued(&session, request, ordered, None)
            .await;
        assert_eq!(
            direct,
            Err(AdmissionError::Permanent(
                "agent_executor_unavailable".into()
            ))
        );
    }

    #[tokio::test]
    async fn retrying_session_backoff_does_not_block_unrelated_ready_session() {
        let fixture = open_queue_fixture(None).await;
        let s1 = format!("{}{}", fixture.owner().prefix, Uuid::new_v4().simple());
        let s2 = format!("{}{}", fixture.owner().prefix, Uuid::new_v4().simple());
        let req1 = enqueue_external_followup(&fixture, &s1, "codex").await;
        let _req2 = enqueue_external_followup(&fixture, &s2, "codex").await;

        let mut admissions = Admissions::default();
        let epochs = AdmissionEpochs::default();
        let scan_now = Instant::now();
        let mut backoff = Retry::after_failure(None, scan_now);
        for _ in 0..5 {
            backoff = Retry::after_failure(Some(backoff), scan_now);
        }
        assert_eq!(backoff.delay(), Duration::from_secs(30));
        admissions.retries.insert(
            s1.clone(),
            RetryAdmission {
                request: req1,
                retry: backoff,
                attempts: 6,
                last_error: "database busy".into(),
                last_logged_at: scan_now,
                suppressed_logs: 5,
            },
        );

        let (_, wake_failed) = fixture
            .owner()
            .schedule_ready_at(
                UnixMillis(now() as i64),
                ReadyCause::Ordinary,
                &mut admissions,
                epochs,
                scan_now,
            )
            .await
            .expect("multi-session scan");
        assert!(!wake_failed);
        assert!(!admissions.in_flight.contains(&s1));
        assert!(admissions.in_flight.contains(&s2));
        assert_eq!(admissions.jobs.len(), 1);
        assert_eq!(admissions.retry_at(scan_now), Some(backoff.at()));

        let completed = admissions.jobs.next().await.expect("s2 job completed");
        assert_eq!(completed.session, s2);
    }

    #[tokio::test]
    async fn retracting_blocked_head_and_enabling_runtime_in_new_activation_unblock_queue() {
        let codex_disabled: ExternalConfiguration = serde_json::from_value(json!({
            "runtimes": {
                "claude": true,
                "codex": false
            },
            "commands": {
                "claude": { "executable": "/nonexistent-test-claude-bin" }
            }
        }))
        .expect("codex disabled config");
        let mut fixture = open_queue_fixture(Some(codex_disabled)).await;

        let s_retract = format!("{}{}", fixture.owner().prefix, Uuid::new_v4().simple());
        let blocked_req = enqueue_external_followup(&fixture, &s_retract, "codex").await;
        let next_req =
            enqueue_external_followup_on_session(&fixture, &s_retract, "claude", 1).await;

        let s_enable = format!("{}{}", fixture.owner().prefix, Uuid::new_v4().simple());
        let enable_req = enqueue_external_followup(&fixture, &s_enable, "codex").await;

        let mut admissions = Admissions::default();
        let mut epochs = AdmissionEpochs::default();
        let (_, wake_failed) = fixture
            .owner()
            .schedule_ready_at(
                UnixMillis(now() as i64),
                ReadyCause::Ordinary,
                &mut admissions,
                epochs,
                Instant::now(),
            )
            .await
            .expect("initial scan");
        assert!(!wake_failed);
        assert_eq!(admissions.in_flight.len(), 2);
        while let Some(completed) = admissions.jobs.next().await {
            settle_admission(&mut admissions, epochs, completed, Instant::now());
        }
        assert_eq!(
            admissions.blocked.get(&s_retract).map(|b| &b.request),
            Some(&blocked_req)
        );
        assert_eq!(
            admissions.blocked.get(&s_enable).map(|b| &b.request),
            Some(&enable_req)
        );

        // Retracting the blocked head unblocks the queued follower on the next scan.
        fixture
            .owner()
            .durable
            .queue()
            .execute(
                s_retract.clone(),
                QueueCommand {
                    id: FactId::new(),
                    at: UnixMillis(now() as i64),
                    expected_revision: 2,
                    edit: QueueEdit::Retract {
                        request: blocked_req,
                    },
                },
                Vec::new(),
            )
            .await
            .expect("retract blocked head");
        epochs.queue += 1;

        let (_, wake_failed) = fixture
            .owner()
            .schedule_ready_at(
                UnixMillis(now() as i64),
                ReadyCause::Ordinary,
                &mut admissions,
                epochs,
                Instant::now(),
            )
            .await
            .expect("post-retract scan");
        assert!(!wake_failed);
        assert!(admissions.in_flight.contains(&s_retract));
        assert!(!admissions.in_flight.contains(&s_enable));
        assert!(!admissions.blocked.contains_key(&s_retract));

        let completed = admissions.jobs.next().await.expect("follower admitted");
        assert_eq!(completed.session, s_retract);
        assert_eq!(completed.request, next_req);
        assert_eq!(completed.result, Ok(AdmissionOutcome::Settled));
        assert!(
            fixture
                .owner()
                .durable
                .latest_run(s_retract.clone())
                .await
                .expect("read s_retract latest run")
                .is_some()
        );

        // Enabling codex triggers a new Owner activation that admits the
        // previously parked codex request from durable queue state.
        let codex_enabled: ExternalConfiguration = serde_json::from_value(json!({
            "runtimes": {
                "claude": true,
                "codex": true
            },
            "commands": {
                "claude": { "executable": "/nonexistent-test-claude-bin" },
                "codex": { "executable": "/nonexistent-test-codex-bin" }
            }
        }))
        .expect("codex enabled config");
        fixture.reactivate(Some(codex_enabled)).await;

        let ordered = fixture.owner().runs.ordered(&s_enable).await;
        let admitted = fixture
            .owner()
            .admit_queued(&s_enable, enable_req, ordered, None)
            .await;
        assert_eq!(admitted, Ok(AdmissionOutcome::Settled));
        assert!(
            fixture
                .owner()
                .durable
                .queue()
                .read(s_enable.clone())
                .await
                .expect("read queue")
                .entries
                .is_empty()
        );
        assert!(
            fixture
                .owner()
                .durable
                .latest_run(s_enable)
                .await
                .expect("read s_enable latest run")
                .is_some()
        );

        fixture.owner().stop.cancel();
        fixture.owner().workers.close();
        fixture.owner().workers.wait().await;
    }
}
