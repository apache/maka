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
#[cfg(test)]
pub(super) mod e2e_tests;
use super::capture_budget::{GOAL_ALLOWANCE_CHANGED, QueuedBudget};
use super::scheduler::Retry;
use super::*;

use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use maka_agent_api::executor::{NativeRuntime, NativeRuntimeSwitches};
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
    RuntimeDisabled(NativeRuntime),
    Rescan,
}

// An auxiliary write raced the observation; the next pass must re-read it.
enum Admitted {
    Run(RunId),
    Deferred,
    Rescan,
}

#[derive(Debug, PartialEq, Eq)]
enum BlockScope {
    Activation(String),
    Runtime(NativeRuntime),
    Queue { epoch: u64, error: String },
}

struct BlockedAdmission {
    request: RequestId,
    scope: BlockScope,
}

impl BlockedAdmission {
    fn is_parked(
        &self,
        request: &RequestId,
        queue_epoch: u64,
        runtimes: &NativeRuntimeSwitches,
    ) -> bool {
        &self.request == request
            && match &self.scope {
                BlockScope::Activation(_) => true,
                BlockScope::Runtime(runtime) => !runtimes.enabled(*runtime),
                BlockScope::Queue { epoch, .. } => *epoch == queue_epoch,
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
    runtimes: NativeRuntimeSwitches,
    in_flight: BTreeSet<String>,
    deferred: BTreeMap<String, RequestId>,
    blocked: BTreeMap<String, BlockedAdmission>,
    retries: BTreeMap<String, RetryAdmission>,
    jobs: FuturesUnordered<AdmissionJob>,
}

impl Admissions {
    fn park(&mut self, session: String, request: RequestId, scope: BlockScope) {
        self.deferred.remove(&session);
        self.retries.remove(&session);
        let already_logged = self.blocked.get(&session).is_some_and(|entry| {
            entry.request == request
                && match (&entry.scope, &scope) {
                    (BlockScope::Queue { error: old, .. }, BlockScope::Queue { error, .. }) => {
                        old == error
                    }
                    _ => entry.scope == scope,
                }
        });
        if !already_logged {
            match &scope {
                BlockScope::Activation(error) => {
                    tracing::warn!(%session, %error, "Queued admission is permanently blocked");
                }
                BlockScope::Runtime(runtime) => {
                    tracing::warn!(%session, runtime = runtime.as_str(), "Queued admission is waiting for the runtime");
                }
                BlockScope::Queue { error, .. } => {
                    tracing::warn!(%session, %error, "Queued admission is blocked until the queue changes");
                }
            }
        }
        self.blocked
            .insert(session, BlockedAdmission { request, scope });
    }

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
                .is_some_and(|blocked| blocked.is_parked(request, queue_epoch, &self.runtimes))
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
        Ok(AdmissionOutcome::RuntimeDisabled(runtime)) => {
            admissions.park(session, request, BlockScope::Runtime(runtime));
        }
        Err(AdmissionError::BlockedUntilQueueChange(error)) => {
            admissions.park(
                session,
                request,
                BlockScope::Queue {
                    epoch: attempt.queue,
                    error,
                },
            );
        }
        Err(AdmissionError::Permanent(error)) => {
            admissions.park(session, request, BlockScope::Activation(error));
        }
    }
}

impl Owner {
    pub fn activated(self: &Arc<Self>) {
        if self.store.checkpoint_execution().is_none() {
            self.recover_removed_sessions();
            let store = self.store.clone();
            self.background(move |stop| async move {
                let result = async {
                    let data = store.data_writer()?;
                    while !stop.is_cancelled() {
                        if !maka_agent_state::recall::backfill_step(&data).await? {
                            break;
                        }
                    }
                    Ok::<_, maka_event_log::StoreError>(())
                }
                .await;
                if let Err(error) = result {
                    tracing::error!(%error, "Recall index backfill stopped");
                }
            });
        }
        self.scheduler.bind(self);
        self.todo.bind(self);
        self.recall
            .authority
            .set(Arc::downgrade(self))
            .expect("Recall bound once");
        self.baka.bind(self);
        self.goals.bind(self);
        // Managed execution owns one ordinary Session, not Root-wide producers.
        if self.store.checkpoint_execution().is_none() {
            self.start_goals();
            self.start_schedules();
            self.start_baka_wake();
            self.start_baka_choice_expiry();
            self.start_channels();
            self.start_completion_notifications();
            self.start_root_delivery();
            if let Some(network) = &self.network {
                network.bind(joined_rooms::RoomReceiver(Arc::downgrade(self)));
            }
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
            failed |= self.reconcile_pending_cleanup().await;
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
                            .is_some_and(|finishing| finishing.run == entry.run)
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
        if !admissions.blocked.is_empty() {
            admissions.runtimes = self.executors.runtimes().native_switches();
        }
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
            if latest.terminal.is_none() || self.followup_blocked(&latest).await? {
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
        let (replacement, refreshed_editing_tools) = match &mut queued.spec.backend {
            BackendSpec::Executor {
                selection,
                descriptor,
            } if selection.executor == "external"
                && selection.settings.runtime.is_some()
                && queued.spec.budget_basis.is_none()
                && matches!(&queued.spec.trigger, Trigger::Message { .. }) =>
            {
                if selection.host_root_id.is_none()
                    && let Some(runtime) = selection
                        .settings
                        .runtime
                        .as_deref()
                        .and_then(|name| name.parse::<NativeRuntime>().ok())
                    && !self.executors.runtimes().native_switches().enabled(runtime)
                {
                    return Ok(AdmissionOutcome::RuntimeDisabled(runtime));
                }
                let accepted = self
                    .executors
                    .select(selection.clone())
                    .map_err(AdmissionError::Permanent)?
                    .accepted;
                let editing_tools = accepted.editing_tools();
                let current = ContentBlob::json(&accepted)
                    .map_err(|error| AdmissionError::Permanent(error.to_string()))?;
                let replacement = if current.reference() == descriptor {
                    None
                } else {
                    *descriptor = current.reference().clone();
                    Some(current)
                };
                (replacement, Some(editing_tools))
            }
            _ => (None, None),
        };
        let editing_tools = match refreshed_editing_tools {
            Some(editing) => editing,
            None => {
                self.queued_backend_editing_tools(session, &request, &queued.spec.backend)
                    .await?
            }
        };
        let selection_bytes = self
            .durable
            .queue()
            .content(
                session.into(),
                request.clone(),
                queued.spec.tool_selection.clone(),
            )
            .await
            .map_err(|error| error.to_string())?;
        let original_selection: crate::tools::SelectionSnapshot =
            serde_json::from_slice(&selection_bytes)
                .map_err(|error| AdmissionError::Permanent(error.to_string()))?;
        // Keep admission off the MCP startup/trust path so goals.gate never
        // blocks on external processes and driver_assembly owns MCP blockers.
        let live_base = self.mcp_projects.base();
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
            let guard = guard;
            use maka_agent_facts::memory::MemoryAdmission;
            if matches!(
                queued.spec.memory_admission,
                MemoryAdmission::Enabled | MemoryAdmission::Disabled
            ) {
                queued.spec.memory_projection = None;
                if self.is_baka_memory_session(session) && self.memory_read_enabled().await? {
                    queued.spec.memory_admission = MemoryAdmission::Enabled;
                    let backend_changed =
                        self.latest_session_run(session)
                            .await?
                            .is_some_and(|latest| {
                                match (&latest.spec.backend, &queued.spec.backend) {
                                    (
                                        BackendSpec::Model { binding: prev, .. },
                                        BackendSpec::Model { binding: curr, .. },
                                    ) => prev != curr,
                                    (
                                        BackendSpec::Executor {
                                            selection: prev, ..
                                        },
                                        BackendSpec::Executor {
                                            selection: curr, ..
                                        },
                                    ) => {
                                        prev.executor != curr.executor
                                            || prev.settings != curr.settings
                                    }
                                    _ => true,
                                }
                            });
                    if let Some(memory) = self
                        .capture_baka_memory_projection(session, backend_changed, true)
                        .await?
                    {
                        let blob = ContentBlob::json(memory.as_ref())
                            .map_err(|error| error.to_string())?;
                        queued.spec.memory_projection = Some(blob.reference().clone());
                        contents.push(blob);
                    }
                } else {
                    queued.spec.memory_admission = MemoryAdmission::Disabled;
                }
            }
            let rebound_selection = {
                let rebound = self.rebind_queued_selection(
                    session,
                    &queued.spec,
                    editing_tools,
                    &live_base,
                    &original_selection,
                );
                if rebound != original_selection {
                    let blob = ContentBlob::json(&rebound).map_err(|error| error.to_string())?;
                    let reference = blob.reference().clone();
                    queued.spec.tool_selection = reference.clone();
                    contents.push(blob);
                    Some((reference, Arc::new(rebound)))
                } else {
                    None
                }
            };
            let work_facts = if self.is_baka_memory_session(session)
                && matches!(
                    queued.spec.trigger,
                    Trigger::Message { .. } | Trigger::Schedule { .. } | Trigger::Goal { .. }
                )
                && let Some((text, write)) = self.work_facts_for_admission(session, &queued).await?
            {
                let content = MessageInput::from(text);
                let delta = ContentBlob::json(&DeliveredMessage {
                    message_id: format!("m_{}", Uuid::new_v4()),
                    origin: Some(MessageOrigin::WorkFactsDelta {}),
                    submitted_content_digest: content
                        .content_digest()
                        .map_err(|e| e.to_string())?,
                    content,
                })
                .map_err(|e| e.to_string())?;
                Some((delta, write))
            } else {
                None
            };
            let mut admission = Admission::new(queued.spec, at, contents).with_queue(Consume {
                session: session.into(),
                requests: vec![request],
                expected_revision,
            });
            if let Some((delta, write)) = work_facts {
                admission = admission.with_work_facts_delta(delta, write);
            }
            if let Some(guard) = guard {
                admission = admission.with_guard(guard);
            }
            if goal.is_some() {
                admission = admission.with_goal_completion_owner(self.prefix.clone());
            }
            let run = admission.run();
            for retry in [false, true] {
                let error = match state.admit(admission.clone()).await {
                    Ok(_) => {
                        if let Some((reference, snapshot)) = rebound_selection {
                            self.cache_selection_snapshot(reference, snapshot);
                        }
                        return Ok(Admitted::Run(run));
                    }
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
                    if let Some((reference, snapshot)) = rebound_selection {
                        self.cache_selection_snapshot(reference, snapshot);
                    }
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

    async fn queued_backend_editing_tools(
        &self,
        session: &str,
        request: &RequestId,
        backend: &BackendSpec,
    ) -> Result<Option<maka_agent_facts::execution::EditingTools>, AdmissionError> {
        match backend {
            BackendSpec::Model { descriptor, .. } => {
                let bytes = self
                    .durable
                    .queue()
                    .content(session.into(), request.clone(), descriptor.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let model = crate::model::AcceptedModel::from_backend(backend, &bytes)
                    .map_err(|error| AdmissionError::Permanent(error.to_string()))?;
                Ok(model.editing_tools)
            }
            BackendSpec::Executor { descriptor, .. } => {
                let bytes = self
                    .durable
                    .queue()
                    .content(session.into(), request.clone(), descriptor.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let accepted: crate::executor::Accepted = serde_json::from_slice(&bytes)
                    .map_err(|error| AdmissionError::Permanent(error.to_string()))?;
                Ok(accepted.editing_tools())
            }
            BackendSpec::Realtime { .. } | BackendSpec::Historical {} => Ok(None),
        }
    }

    fn rebind_queued_selection(
        &self,
        session: &str,
        spec: &RunSpec,
        editing_tools: Option<maka_agent_facts::execution::EditingTools>,
        live_base: &crate::mcp::Catalog,
        original: &crate::tools::SelectionSnapshot,
    ) -> crate::tools::SelectionSnapshot {
        let excluded_host_tools = host_capability_excluded_tools(spec.host_capabilities);
        let live_tools = self
            .select_run_tools(
                &live_base.tools,
                session,
                spec.allowed_tools.as_deref(),
                editing_tools,
                matches!(&spec.backend, BackendSpec::Model { .. }),
            )
            .excluding(excluded_host_tools);
        let uses_host_services = !matches!(
            &spec.backend,
            BackendSpec::Executor { selection, .. } if selection.executor != "external"
        );
        let empty_bindings = BTreeMap::new();
        let live_bindings = if uses_host_services {
            live_base.bindings.as_ref()
        } else {
            &empty_bindings
        };
        original.rebind_for_unadmitted(
            &live_tools,
            &self.tool_basis,
            live_bindings,
            uses_host_services,
            excluded_host_tools,
        )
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
        if !view.stopped && self.mcp_projects.client_closing(&view.spec.session_id) {
            return Ok(());
        }
        #[cfg(test)]
        e2e_tests::wait_for_reservation(&view.spec.session_id).await;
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
                let client_mcp = owner.mcp_projects.ready_client(&target);
                let mut state = ordered.state().await;
                if !state.closing
                    && !token.is_cancelled()
                    && let Some(preparing) =
                        state.preparing.get_mut(&target).filter(|p| p.run == run)
                {
                    preparing.client_mcp = client_mcp;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if admitted {
                let (cleanup, probe_authority) = owner
                    .clone()
                    .drive_local(claim, activity, target, revision, token)
                    .await;
                owner.physical_availability_changed_after(probe_authority);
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
                client_mcp: None,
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
        let mut probe_retries = 0;
        let root = match self.store.owned_root() {
            Ok(root) => root,
            Err(error) => {
                return self
                    .abandon_local_probe(
                        &claim,
                        activity,
                        &session,
                        scheduled_revision,
                        "root_source_read_failed",
                        RunError::from(error),
                    )
                    .await;
            }
        };
        let view = loop {
            let frontier = self.durable.frontier(run);
            #[cfg(test)]
            let frontier =
                e2e_tests::BusyRead::Frontier.read(&session, frontier, std::convert::identity);
            match frontier.await {
                Ok(view) => break view,
                Err(error) => {
                    let error = RunError::from(error);
                    let transient = transient_driver_error(&error);
                    if transient && probe_retries < DRIVER_RETRY_DELAYS.len() {
                        tracing::debug!(
                            %run,
                            %error,
                            stage = "run_frontier_read_failed",
                            retry = probe_retries + 1,
                            "Agent Run capability probe will retry"
                        );
                        let retirement = claim.retirement();
                        let cancelled = tokio::select! {
                            biased;
                            _ = retirement.cancelled() => true,
                            _ = tokio::time::sleep(DRIVER_RETRY_DELAYS[probe_retries]) => false,
                        };
                        probe_retries += 1;
                        if !cancelled {
                            continue;
                        }
                    }
                    return self
                        .abandon_local_probe(
                            &claim,
                            activity,
                            &session,
                            scheduled_revision,
                            "run_frontier_read_failed",
                            error,
                        )
                        .await;
                }
            }
        };
        let mut sources = root.capability_changes();
        sources.borrow_and_update();
        let turn = view.spec.turn_id.clone();
        let mut revision = view.revision;
        let mut view = Some(view);
        let mut retries = 0;
        let mut taken_over = false;
        let (result, mut cleanup) = loop {
            let current = view
                .take()
                .expect("driver view is read before each attempt");
            let (result, cleanup) = box_future(|| {
                self.run_with_capabilities(current, claim.clone(), cancellation.clone())
            })
            .await;
            drop(activity.take());
            let transient = matches!(cleanup, super::driver_cleanup::ScopeCleanup::Confirmed)
                && result.as_ref().is_err_and(transient_driver_error);
            if !transient {
                break (result, cleanup);
            }
            if cancellation.is_cancelled() {
                break (Ok(maka_agent_engine::DriverExit::Retired { run }), cleanup);
            }
            if retries == DRIVER_RETRY_DELAYS.len() {
                break (result, cleanup);
            }
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => {
                    break (Ok(maka_agent_engine::DriverExit::Retired { run }), cleanup);
                }
                _ = tokio::time::sleep(DRIVER_RETRY_DELAYS[retries]) => {}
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
                    Some(fresh) => {
                        let guard = super::cleanup_driver::DriverActivity(fresh.clone());
                        let frontier = self.durable.frontier(run);
                        #[cfg(test)]
                        let frontier = e2e_tests::BusyRead::RetryFrontier.read(
                            &session,
                            frontier,
                            std::convert::identity,
                        );
                        Some((fresh, guard, frontier.await?))
                    }
                    None => None,
                })
            }
            .await;
            match retried {
                Ok(Some((fresh, guard, current))) => {
                    activity = Some(guard);
                    claim = fresh;
                    revision = current.revision;
                    view = Some(current);
                }
                Ok(None) => {
                    taken_over = true;
                    break (Ok(maka_agent_engine::DriverExit::Retired { run }), cleanup);
                }
                Err(_) if cancellation.is_cancelled() => {
                    break (Ok(maka_agent_engine::DriverExit::Retired { run }), cleanup);
                }
                Err(error) => break (Err(error.into()), cleanup),
            }
        };
        let settle_error = result.is_err()
            && !taken_over
            && matches!(cleanup, super::driver_cleanup::ScopeCleanup::Confirmed)
            && !self.stop.is_cancelled();
        let cancelled = cancellation.is_cancelled() || claim.retirement().is_cancelled();
        let mut retry_without_pin = false;
        let result = match result {
            Err(error) if settle_error && cancelled && transient_driver_error(&error) => {
                Ok(maka_agent_engine::DriverExit::Retired { run })
            }
            Err(error) if settle_error && !cancelled && fails_run(&error) => {
                let diagnostic = format!("Maka could not continue this turn: {error}");
                let cleanup_store =
                    super::cleanup_driver::CleanupStore::acquire(&self, &session).await;
                match record_driver_failure(&session, &claim, &cleanup_store, &diagnostic).await {
                    FailureRecord::Recorded(exit) => {
                        cleanup_store.finish();
                        tracing::error!(%run, %error, "Agent Run failed after a driver error");
                        Ok(exit)
                    }
                    FailureRecord::Interrupted { error: failure } => {
                        cleanup_store.finish();
                        tracing::warn!(
                            %run,
                            %error,
                            %failure,
                            "Agent Run failure recording was interrupted; the scheduler will retry"
                        );
                        Ok(maka_agent_engine::DriverExit::Retired { run })
                    }
                    FailureRecord::Failed {
                        error: failure,
                        transient,
                    } => {
                        if let RunError::PublicationUncertain { publication, .. } = &failure {
                            self.retain_pending_cleanup(
                                &session,
                                cleanup_store,
                                (**publication).clone(),
                            )
                            .await;
                            cleanup = super::driver_cleanup::ScopeCleanup::Unconfirmed;
                        } else {
                            cleanup_store.finish();
                        }
                        if transient && transient_driver_error(&error) {
                            tracing::warn!(
                                %run,
                                %error,
                                %failure,
                                "Agent Run failure could not be recorded; the scheduler will retry"
                            );
                            retry_without_pin = true;
                        } else if transient {
                            tracing::error!(
                                %run,
                                %error,
                                %failure,
                                "Agent Run failure could not be recorded after a non-transient driver error"
                            );
                        } else {
                            tracing::error!(%run, %error, %failure, "Agent Run failure could not be recorded");
                        }
                        Err(error)
                    }
                }
            }
            result => result,
        };
        #[cfg(test)]
        e2e_tests::observe_driver_exit(&result);
        if matches!(&cleanup, super::driver_cleanup::ScopeCleanup::Unconfirmed) {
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
                (result.is_err() && !authority_unavailable && !retry_without_pin)
                    .then_some(revision),
                &sources,
            )
            .await;
        drop(root);
        let completion_cleanup = match cleanup {
            super::driver_cleanup::ScopeCleanup::Confirmed => OperationCleanup::Confirmed,
            super::driver_cleanup::ScopeCleanup::Pending
            | super::driver_cleanup::ScopeCleanup::Unconfirmed => OperationCleanup::Unconfirmed,
        };
        (completion_cleanup, retry)
    }

    async fn abandon_local_probe(
        &self,
        claim: &maka_agent_state::DriverClaim,
        activity: Option<super::cleanup_driver::DriverActivity>,
        session: &str,
        scheduled_revision: u64,
        stage: &'static str,
        error: RunError,
    ) -> (OperationCleanup, bool) {
        let run = claim.run();
        let cancelled = self.stop.is_cancelled() || claim.retirement().is_cancelled();
        let mut probe_authority = false;
        let mut pin = false;
        let mut unconfirmed = false;
        if cancelled {
            tracing::info!(%run, %error, stage, "Agent Run capability probe was cancelled");
            probe_authority = true;
        } else if !fails_run(&error) {
            tracing::error!(
                %run,
                %error,
                stage,
                "Agent Run capability probe failure could not be terminalized"
            );
            pin = true;
        } else {
            let diagnostic = format!("Maka could not continue this turn: {error}");
            let cleanup = super::cleanup_driver::CleanupStore::acquire(self, session).await;
            match record_driver_failure(session, claim, &cleanup, &diagnostic).await {
                FailureRecord::Recorded(_) => {
                    cleanup.finish();
                    tracing::error!(%run, %error, stage, "Agent Run reached a terminal state after a capability probe error");
                }
                FailureRecord::Interrupted { error: failure } => {
                    cleanup.finish();
                    tracing::warn!(
                        %run,
                        %error,
                        %failure,
                        stage,
                        "Agent Run failure recording was interrupted; the scheduler will retry"
                    );
                    probe_authority = true;
                }
                FailureRecord::Failed {
                    error: failure,
                    transient,
                } => {
                    if let RunError::PublicationUncertain { publication, .. } = &failure {
                        self.retain_pending_cleanup(session, cleanup, (**publication).clone())
                            .await;
                        unconfirmed = true;
                    } else {
                        cleanup.finish();
                    }
                    if transient && transient_driver_error(&error) {
                        tracing::warn!(
                            %run,
                            %error,
                            %failure,
                            stage,
                            "Agent Run failure could not be recorded; the scheduler will retry"
                        );
                        probe_authority = true;
                    } else if transient {
                        tracing::error!(
                            %run,
                            %error,
                            %failure,
                            stage,
                            "Agent Run failure could not be recorded after a non-transient probe error"
                        );
                        pin = true;
                    } else {
                        tracing::error!(%run, %error, %failure, stage, "Agent Run failure could not be recorded");
                        pin = true;
                    }
                }
            }
        }
        drop(activity);
        let mut runs = self.runs.state().await;
        if runs
            .preparing
            .get(session)
            .is_some_and(|preparing| preparing.run == run)
        {
            runs.preparing.remove(session);
        }
        if pin {
            runs.failed_frontiers
                .insert(session.to_owned(), (run, scheduled_revision));
        }
        drop(runs);
        let cleanup = if unconfirmed {
            OperationCleanup::Unconfirmed
        } else {
            OperationCleanup::Confirmed
        };
        (cleanup, probe_authority)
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
            .is_some_and(|finishing| finishing.run == run)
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

enum FailureRecord {
    Recorded(maka_agent_engine::DriverExit),
    Interrupted { error: RunError },
    Failed { error: RunError, transient: bool },
}

async fn record_driver_failure(
    session: &str,
    claim: &maka_agent_state::DriverClaim,
    cleanup: &super::cleanup_driver::CleanupStore,
    diagnostic: &str,
) -> FailureRecord {
    #[cfg(not(test))]
    let _ = session;
    let mut attempts = 0;
    loop {
        let settle = async {
            Engine::new(cleanup.store())
                .fail_after_driver_error(claim, diagnostic.to_owned(), UnixMillis(now() as i64))
                .await
        };
        #[cfg(test)]
        let settle = e2e_tests::BusyRead::Terminalize.read(session, settle, RunError::from);
        match settle.await {
            Ok(exit) => return FailureRecord::Recorded(exit),
            Err(error)
                if transient_driver_error(&error) && attempts < DRIVER_RETRY_DELAYS.len() =>
            {
                let retirement = claim.retirement();
                let interrupted = tokio::select! {
                    biased;
                    _ = retirement.cancelled() => true,
                    _ = tokio::time::sleep(DRIVER_RETRY_DELAYS[attempts]) => false,
                };
                if interrupted {
                    return FailureRecord::Interrupted { error };
                }
                attempts += 1;
            }
            Err(error) => {
                let transient = transient_driver_error(&error);
                return FailureRecord::Failed { error, transient };
            }
        }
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
    fn runtime_wait_survives_unrelated_changes_and_checks_availability_at_dispatch() {
        let mut admissions = Admissions::default();
        let now = Instant::now();
        let park = || {
            outcome(
                "s",
                "codex",
                AdmissionEpochs::default(),
                Ok(AdmissionOutcome::RuntimeDisabled(NativeRuntime::Codex)),
            )
        };
        settle_admission(&mut admissions, AdmissionEpochs::default(), park(), now);
        admissions.runtimes.claude = true;
        assert!(admissions.is_skipped("s", &req("codex"), 1, now));
        assert!(!admissions.is_skipped("s", &req("next"), 1, now));
        assert_eq!(admissions.retry_at(now), None);
        admissions.runtimes.codex = true;
        assert!(!admissions.is_skipped("s", &req("codex"), 1, now));
        settle_admission(&mut admissions, AdmissionEpochs::default(), park(), now);
        assert!(!admissions.is_skipped("s", &req("codex"), 1, now));
    }

    #[test]
    fn blocked_admissions_park_by_scope_and_unblock_when_head_or_queue_changes() {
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
                    "External agent runtime is not enabled: codex".into(),
                )),
            ),
            start,
        );
        assert_eq!(admissions.retry_at(start), None);
        admissions.deferred.clear();
        assert!(admissions.is_skipped("s1", &req("req-codex"), current.queue + 10, start));
        assert!(!admissions.is_skipped("s1", &req("req-next"), current.queue + 10, start));
        admissions.retain_pending(
            &BTreeSet::new(),
            &BTreeMap::from([("s1".into(), req("req-next"))]),
        );
        assert!(admissions.blocked.is_empty());

        let q_epochs = AdmissionEpochs {
            observation: 2,
            queue: 3,
            sources: 0,
        };
        settle_admission(
            &mut admissions,
            q_epochs,
            outcome(
                "s-arch",
                "req-1",
                q_epochs,
                Err(AdmissionError::BlockedUntilQueueChange(
                    "agent_session_configuration_changed".into(),
                )),
            ),
            start,
        );
        admissions.deferred.clear();
        assert!(admissions.is_skipped("s-arch", &req("req-1"), 3, start));
        assert!(!admissions.is_skipped("s-arch", &req("req-1"), 4, start));
    }

    #[test]
    fn retry_backs_off_throttles_logs_and_wakes_on_sources_epoch() {
        let mut admissions = Admissions::default();
        let epochs = AdmissionEpochs {
            observation: 0,
            queue: 0,
            sources: 1,
        };
        let t0 = Instant::now();
        let mut now = t0;
        for (i, secs) in [1u64, 2, 4, 8, 16, 30, 30].into_iter().enumerate() {
            admissions.in_flight.insert("s1".into());
            settle_admission(
                &mut admissions,
                epochs,
                outcome(
                    "s1",
                    "req-1",
                    epochs,
                    Err(AdmissionError::Retry("busy".into())),
                ),
                now,
            );
            let entry = &admissions.retries["s1"];
            assert_eq!(entry.retry.delay(), Duration::from_secs(secs));
            assert_eq!(
                admissions.retry_at(now),
                Some(now + Duration::from_secs(secs))
            );
            assert!(admissions.is_skipped("s1", &req("req-1"), 0, now + Duration::from_millis(5)));
            if i == 0 || now.saturating_duration_since(t0) >= RETRY_LOG_INTERVAL {
                assert_eq!(entry.suppressed_logs, 0);
                assert_eq!(entry.last_logged_at, now);
            } else {
                assert_eq!(entry.suppressed_logs, i as u64);
                assert_eq!(entry.last_logged_at, t0);
            }
            now += Duration::from_secs(secs);
        }

        // Error text change re-logs immediately; lock contention preserves backoff.
        let changed_at = admissions.retries["s1"].last_logged_at + Duration::from_secs(2);
        settle_admission(
            &mut admissions,
            epochs,
            outcome(
                "s1",
                "req-1",
                epochs,
                Err(AdmissionError::Retry("locked".into())),
            ),
            changed_at,
        );
        assert_eq!(admissions.retries["s1"].suppressed_logs, 0);
        admissions.retain_pending(&BTreeSet::from(["s1".into()]), &BTreeMap::new());
        assert!(admissions.retries.contains_key("s1"));

        // Capability change arriving while an attempt is in flight (or in the
        // same biased select wave) wakes immediately while preserving backoff
        // step and log-throttle state.
        let wake_at = changed_at + Duration::from_secs(1);
        let after_source = AdmissionEpochs {
            sources: 2,
            ..epochs
        };
        admissions.in_flight.insert("s1".into());
        admissions.wake_retries_now(wake_at);
        settle_admission(
            &mut admissions,
            after_source,
            outcome(
                "s1",
                "req-1",
                epochs,
                Err(AdmissionError::Retry("locked".into())),
            ),
            wake_at,
        );
        assert_eq!(
            admissions.retries["s1"].retry.delay(),
            Duration::from_secs(30)
        );
        assert_eq!(admissions.retries["s1"].suppressed_logs, 1);
        assert!(!admissions.is_skipped("s1", &req("req-1"), 0, wake_at));

        // Persisting failure at the new sources epoch resumes backoff without spinning.
        let post_wake = wake_at + Duration::from_millis(5);
        settle_admission(
            &mut admissions,
            after_source,
            outcome(
                "s1",
                "req-1",
                after_source,
                Err(AdmissionError::Retry("locked".into())),
            ),
            post_wake,
        );
        assert!(admissions.is_skipped(
            "s1",
            &req("req-1"),
            0,
            post_wake + Duration::from_millis(5)
        ));
        assert_eq!(
            admissions.retry_at(post_wake),
            Some(post_wake + Duration::from_secs(30))
        );
    }
}
