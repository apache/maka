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

//! Waking the Baka when a watched worker finishes a run or waits on input. The
//! worker stays an ordinary Session; the Baka only keeps a durable watch per worker
//! so that each finished run or pending interaction is reported to it once, even
//! across restarts.
use super::*;
use crate::owner::notifications::{
    NotificationAdmission, NotificationBackend, ReturnRoute, WakeSource,
};
use maka_agent_facts::durable::{ExecutionIdentity, RunId, Terminal};
use maka_agent_state::queue::{MessageResolution, PreparedEnqueue, RequestId, WorkerReportStatus};
use maka_event_log::{
    StoreError as RootError,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use std::collections::{BTreeSet, HashSet};

pub(super) const WATCH_PREFIX: &str = "watch/";
const POLL: Duration = Duration::from_secs(2);

pub(super) fn watch_key(worker: &str) -> String {
    format!("{WATCH_PREFIX}{worker}")
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(in crate::owner) struct Watch {
    pub(super) mode: WorkMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::owner) delivery_epoch: Option<uuid::Uuid>,
    pub(super) adopted: bool,
    pub(super) work_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) remote: Option<super::work::RemoteWork>,
    /// The last finished logical Run already reported to the Baka.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) notified: Option<RunId>,
    pub(super) report: Report,
    pub(super) created_at: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) reviews: Vec<(RunId, Terminal)>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) reviewing: BTreeMap<RunId, Terminal>,
}

impl Watch {
    pub(super) fn is_settled(&self, run: RunId) -> bool {
        self.notified == Some(run) && self.report == Report::Idle
    }

    pub(in crate::owner) fn accepts_completion(&self, finished: Option<RunId>) -> bool {
        self.mode == WorkMode::Delegated && finished.is_none_or(|run| !self.is_settled(run))
    }

    fn has_newer_result(&self, run: RunId) -> bool {
        let latest = self.remote.as_ref().map_or(self.notified, |remote| {
            let snapshot = &remote.snapshot;
            snapshot
                .run
                .filter(|_| !snapshot.member.working && !snapshot.member.archived)
        });
        latest.is_some_and(|latest| latest != run)
    }
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Report {
    #[default]
    Idle,
    Pending,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchedSessionMeta {
    #[serde(default)]
    title: String,
}

struct WakeCandidates {
    awaiting_completions: bool,
    baka: SessionRecord<ResolvedConfiguration>,
    terminal: Vec<TerminalWake>,
    interactions: Vec<(WakeSource, String)>,
}

struct TerminalWake {
    source: WakeSource,
    watch: Watch,
    title: String,
    terminal: Terminal,
}

struct EnqueueWake {
    storage: Arc<maka_host_runtime::storage::Storage>,
    writer: DataWriter,
    key: String,
    revision: u64,
    enqueue: PreparedEnqueue,
}

impl Statement for EnqueueWake {
    type Value = bool;
    type Output = bool;

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        self.enqueue.retain()
    }

    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<bool>, RootError> {
        if self.storage.has_live_revision_in_transaction(
            db,
            &self.key,
            self.revision,
            &self.writer,
        )? {
            let queued = self.enqueue.execute(db)?;
            return Ok(Prepared {
                value: true,
                changed: queued.changed,
                notification: queued.notification,
            });
        }
        Ok(Prepared {
            value: false,
            changed: false,
            notification: Notification::NONE,
        })
    }

    fn committed(queued: bool) -> bool {
        queued
    }

    fn isolated_rejection(error: &RootError) -> bool {
        PreparedEnqueue::isolated_rejection(error)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::owner) struct WakePassOutcome {
    awaiting_completions: bool,
    needs_poll_retry: bool,
}

impl Baka {
    pub(in crate::owner) fn ensure_no_local_watch(
        &self,
        db: &rusqlite::Connection,
        writer: &DataWriter,
        session: &str,
    ) -> Result<(), RootError> {
        if self
            .storage
            .read_in_transaction(db, &watch_key(session), writer)?
            .is_some_and(|record| matches!(record.data, Data::Present(_)))
        {
            return Err(RootError::InvalidTransition(
                "baka_work_binding_conflict".into(),
            ));
        }
        Ok(())
    }

    /// Record the watch for `worker`, keeping what was already reported.
    #[cfg(test)]
    pub(super) async fn watch_mutation(&self, worker: &str) -> Result<Mutation, StoreError> {
        let key = watch_key(worker);
        let (revision, watch) = self.read::<Watch>(&key).await?;
        Self::mutation(key, revision, &watch.unwrap_or_default())
    }

    pub(super) async fn watches(
        &self,
    ) -> Result<Vec<(String, Option<u64>, Result<Watch, StoreError>)>, StoreError> {
        self.scan(WATCH_PREFIX).await
    }

    pub(super) async fn scan<T: serde::de::DeserializeOwned>(
        &self,
        prefix: &str,
    ) -> Result<Vec<(String, Option<u64>, Result<T, StoreError>)>, StoreError> {
        let mut found = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .storage
                .live_scan(Scan {
                    prefix: prefix.into(),
                    after: after.take(),
                })
                .await?;
            for entry in page.entries {
                if let Some(value) = entry.record.data.value() {
                    let key = entry.key[prefix.len()..].to_owned();
                    let decoded = serde_json::from_value(value.clone())
                        .map_err(|error| StoreError::Unavailable(error.to_string()));
                    found.push((key, Some(entry.record.revision), decoded));
                }
            }
            match page.next_after {
                Some(next) => after = Some(next),
                None => return Ok(found),
            }
        }
    }

    pub(in crate::owner) async fn has_watch(&self, worker: &str) -> Result<bool, StoreError> {
        Ok(self
            .storage
            .read(watch_key(worker))
            .await?
            .is_some_and(|record| record.data.value().is_some()))
    }

    pub(in crate::owner) async fn mark_completion(
        &self,
        worker: &str,
        invocation: RunId,
        latest: bool,
        review: Option<Terminal>,
    ) -> Result<(), StoreError> {
        let (revision, watch) = self.read::<Watch>(&watch_key(worker)).await?;
        let Some(mut watch) = watch else {
            return Ok(());
        };
        if watch.mode != WorkMode::Delegated || watch.reviewing.contains_key(&invocation) {
            return Ok(());
        }
        if let Some(status) = review {
            watch.reviewing.insert(invocation, status);
        } else if !latest || watch.notified == Some(invocation) {
            return Ok(());
        }
        if latest {
            self.mark_notified(worker, revision, watch, invocation)
                .await
        } else {
            self.storage
                .batch(vec![Self::mutation(watch_key(worker), revision, &watch)?])
                .await?;
            Ok(())
        }
    }

    pub(in crate::owner) async fn completion_watch(
        &self,
        worker: &str,
    ) -> Result<Option<(u64, Watch)>, String> {
        let (revision, watch) = self
            .read::<Watch>(&watch_key(worker))
            .await
            .map_err(|e| e.to_string())?;
        Ok(revision.zip(watch))
    }

    async fn mark_notified(
        &self,
        worker: &str,
        revision: Option<u64>,
        mut watch: Watch,
        run: RunId,
    ) -> Result<(), StoreError> {
        if watch
            .reviews
            .last()
            .is_some_and(|(pending, _)| *pending == run)
            && let Some((_, terminal)) = watch.reviews.pop()
        {
            watch.reviewing.insert(run, terminal);
        }
        if watch
            .remote
            .as_ref()
            .is_none_or(|remote| remote.snapshot.run == Some(run))
        {
            watch.notified = Some(run);
            watch.report = if watch.mode == WorkMode::Delegated {
                Report::Pending
            } else {
                Report::Idle
            };
        }
        self.storage
            .batch(vec![Self::mutation(watch_key(worker), revision, &watch)?])
            .await?;
        // A held or already consumed notice won't produce another RunFinished event.
        self.changed.send_replace(());
        Ok(())
    }
}

impl Owner {
    pub(in crate::owner) async fn enqueue_baka_wake(
        &self,
        worker: &str,
        revision: u64,
        enqueue: PreparedEnqueue,
    ) -> Result<bool, String> {
        let writer = self.store.data_writer().map_err(|e| e.to_string())?;
        writer
            .write(EnqueueWake {
                storage: self.baka.storage.clone(),
                writer: writer.clone(),
                key: watch_key(worker),
                revision,
                enqueue,
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub(in crate::owner) async fn prepare_baka_watch(
        &self,
        scope: &maka_capabilities::call::Scope,
        worker: &str,
        mode: Option<WorkMode>,
    ) -> Result<Vec<Mutation>, String> {
        let Some(source) = scope.identity.agent() else {
            let Some(mode) = mode else {
                return Ok(Vec::new());
            };
            self.require_work_baka().await?;
            return Watch::adopted(mode, None, now())
                .initial_mutations(worker, &self.data_source.state_domain)
                .map_err(|error| error.to_string());
        };
        if !self.is_baka_session(&source.session_id).await? || !self.owns(worker) {
            if mode.is_some() {
                return Err("Only Baka can set workMode for a new local Agent conversation".into());
            }
            return Ok(Vec::new());
        }
        let backend = if source.is_automation() {
            self.automation_backend(&source.session_id).await?
        } else {
            self.session(&source.session_id)
                .await?
                .configuration
                .backend
        };
        if let Some(preference) = backend {
            NotificationBackend::from_preference(&preference)?;
        } else if !source.is_automation() {
            self.return_route(source).await?;
        }
        Watch {
            mode: mode.unwrap_or_default(),
            created_at: now(),
            ..Default::default()
        }
        .initial_mutations(worker, &self.data_source.state_domain)
        .map_err(|error| error.to_string())
    }

    #[cfg(test)]
    pub(super) async fn stop_baka_wake(&self) {
        self.baka_wake_stop.cancel();
        let mut stopped = self.baka_wake_stopped.subscribe();
        let _ = stopped.wait_for(|done| *done).await;
    }

    pub(in crate::owner) fn start_baka_wake(self: &Arc<Self>) {
        if !self.settings.baka {
            return;
        }
        #[cfg(test)]
        self.baka_wake_stopped.send_replace(false);
        let owner = self.clone();
        self.background(move |stop| async move {
            use maka_event_log::CommitTopic;

            #[cfg(test)]
            struct StopGuard(tokio::sync::watch::Sender<bool>);
            #[cfg(test)]
            impl Drop for StopGuard {
                fn drop(&mut self) {
                    self.0.send_replace(true);
                }
            }
            #[cfg(test)]
            let _stop_guard = StopGuard(owner.baka_wake_stopped.clone());
            #[cfg(test)]
            let wake_stop = owner.baka_wake_stop.clone();

            let mut commits = owner.store.subscribe_topic(CommitTopic::BakaWatches);
            let mut runs = owner.store.subscribe_topic(CommitTopic::RunFinished);
            let mut completions = owner.store.subscribe_topic(CommitTopic::MessageCompletions);
            let mut interactions = owner.store.subscribe_topic(CommitTopic::Interactions);
            let mut registration = owner.baka_changes();
            let mut previous_error = None;
            loop {
                commits.borrow_and_update();
                runs.borrow_and_update();
                completions.borrow_and_update();
                interactions.borrow_and_update();
                registration.borrow_and_update();
                if stop.is_cancelled() {
                    return;
                }
                #[cfg(test)]
                if wake_stop.is_cancelled() {
                    return;
                }
                let result = owner.run_baka_wake_pass().await;
                let outcome = match result {
                    Ok(Some(outcome)) => {
                        previous_error = None;
                        outcome
                    }
                    Ok(None) => return,
                    Err(error) => {
                        if previous_error.as_ref() != Some(&error) && !stop.is_cancelled() {
                            eprintln!("Baka worker wake: {error}");
                        }
                        previous_error = Some(error);
                        WakePassOutcome {
                            awaiting_completions: false,
                            needs_poll_retry: true,
                        }
                    }
                };
                #[cfg(test)]
                if wake_stop.is_cancelled() {
                    return;
                }
                let wait_next = async {
                    tokio::select! {
                        () = stop.cancelled() => false,
                        () = tokio::time::sleep(POLL), if outcome.needs_poll_retry => true,
                        result = commits.changed() => result.is_ok(),
                        result = runs.changed(), if owner.baka.session().is_some() => result.is_ok(),
                        result = completions.changed(), if outcome.awaiting_completions => result.is_ok(),
                        result = interactions.changed(), if owner.baka.session().is_some() => result.is_ok(),
                        result = registration.changed() => result.is_ok(),
                    }
                };
                #[cfg(test)]
                let should_continue = tokio::select! {
                    () = wake_stop.cancelled() => false,
                    keep_going = wait_next => keep_going,
                };
                #[cfg(not(test))]
                let should_continue = wait_next.await;
                if !should_continue {
                    return;
                }
                // Coalesce a burst of completed worker runs.
                let coalesce = async {
                    tokio::select! {
                        () = stop.cancelled() => false,
                        () = tokio::time::sleep(Duration::from_millis(250)) => true,
                    }
                };
                #[cfg(test)]
                let keep_going = tokio::select! {
                    () = wake_stop.cancelled() => false,
                    ok = coalesce => ok,
                };
                #[cfg(not(test))]
                let keep_going = coalesce.await;
                if !keep_going {
                    return;
                }
            }
        });
    }

    /// Runs a Baka wake pass while ensuring external dynamic-effort classification
    /// executes outside `producer_gate`, then reacquires the lock and revalidates state.
    pub(in crate::owner) async fn run_baka_wake_pass(
        self: &Arc<Self>,
    ) -> Result<Option<WakePassOutcome>, String> {
        let Some(producer) = self.producer().await else {
            return Ok(None);
        };
        self.baka.load().await.map_err(|error| error.to_string())?;
        let mut effort_requests = Vec::new();
        let collect_pass = match self.dynamic_effort_language().await {
            Some(language) => crate::owner::decisions::EffortPass::Collect {
                language,
                requests: &mut effort_requests,
            },
            None => crate::owner::decisions::EffortPass::None,
        };
        let pass1 = self.wake_baka_pass_inner(collect_pass).await;
        drop(producer);
        if effort_requests.is_empty() {
            return pass1.map(Some);
        }
        let efforts = self.classify_notification_efforts(effort_requests).await;
        let Some(producer) = self.producer().await else {
            return Ok(None);
        };
        self.baka.load().await.map_err(|error| error.to_string())?;
        let pass2 = self
            .wake_baka_pass_inner(crate::owner::decisions::EffortPass::Apply(&efforts))
            .await;
        drop(producer);
        match (pass2, pass1) {
            (Ok(outcome), Ok(_)) => Ok(Some(outcome)),
            (Err(err), _) | (_, Err(err)) => Err(err),
        }
    }

    /// Report each finished worker run to the Baka once. A Baka that is busy keeps the
    /// report pending; it is retried on the next pass.
    #[cfg(test)]
    async fn wake_baka_pass(self: &Arc<Self>) -> Result<WakePassOutcome, String> {
        self.wake_baka_pass_inner(crate::owner::decisions::EffortPass::None)
            .await
    }

    async fn wake_baka_pass_inner(
        self: &Arc<Self>,
        effort_pass: crate::owner::decisions::EffortPass<'_>,
    ) -> Result<WakePassOutcome, String> {
        let Some(candidates) = self.baka_wake_candidates().await? else {
            return Ok(WakePassOutcome::default());
        };
        self.deliver_baka_wakes(candidates, effort_pass).await
    }

    async fn persist_review_progress(
        &self,
        worker: &str,
        revision: Option<u64>,
        watch: &Watch,
    ) -> Result<(), String> {
        let mutation =
            Baka::mutation(watch_key(worker), revision, watch).map_err(|e| e.to_string())?;
        match self.baka.storage.batch(vec![mutation]).await {
            Ok(_) => self.baka.changed.send_replace(()),
            Err(StoreError::Conflict { .. }) => (),
            Err(e) => return Err(e.to_string()),
        }
        Ok(())
    }

    async fn baka_wake_candidates(self: &Arc<Self>) -> Result<Option<WakeCandidates>, String> {
        let Some(baka) = self.baka.session() else {
            return Ok(None);
        };
        let watches = self.baka.watches().await.map_err(|e| e.to_string())?;
        if watches.is_empty() {
            return Ok(None);
        }
        let mut awaiting = Vec::new();
        let mut older_reviews = BTreeSet::new();
        for (worker, _, watch) in &watches {
            let Ok(watch) = watch else { continue };
            for &run in watch.reviewing.keys() {
                awaiting.push((worker.clone(), run));
                if watch.has_newer_result(run) {
                    older_reviews.insert(run);
                }
            }
            if let Some(run) = watch.notified
                && watch.report == Report::Pending
                && !watch.reviewing.contains_key(&run)
            {
                awaiting.push((worker.clone(), run));
            }
        }
        let mut reports = self
            .durable
            .queue()
            .worker_reports(baka.clone(), awaiting, older_reviews)
            .await
            .map_err(|e| e.to_string())?;
        let worker_ids: Vec<String> = watches
            .iter()
            .filter(|(_, _, watch)| watch.as_ref().is_ok_and(|w| w.remote.is_none()))
            .map(|(worker, _, _)| worker.clone())
            .collect();
        let mut sessions = self
            .store
            .get_sessions::<WatchedSessionMeta>(worker_ids)
            .await
            .map_err(|_| "agent_store_unavailable")?;
        let mut eligible = Vec::with_capacity(sessions.len());
        let mut terminal_candidates = Vec::new();
        let mut interaction_candidates = Vec::new();
        for (worker, revision, watch) in watches {
            let mut watch = match watch {
                Ok(watch) => watch,
                Err(error) => {
                    tracing::debug!(%error, worker, "unreadable Baka worker watch");
                    continue;
                }
            };
            // A published answer has a durable receipt but no Baka run to consume a notice.
            if let Some(run) = watch.notified
                && watch.report == Report::Pending
                && reports.get(&run) != Some(&WorkerReportStatus::Consumed)
                && self
                    .baka
                    .has_message(&baka, &delivery::delivery_id(&worker, run))
                    .await?
            {
                reports.insert(run, WorkerReportStatus::Consumed);
            }
            let previous = watch.reviewing.len();
            watch
                .reviewing
                .retain(|run, _| reports.get(run) != Some(&WorkerReportStatus::Consumed));
            let reviewed = previous != watch.reviewing.len();
            if let Some(remote) = &watch.remote {
                if remote.manager_session_id != baka {
                    continue;
                }
                let snapshot = &remote.snapshot;
                if let Some(run) = snapshot.run
                    && watch.reviews.is_empty()
                    && watch.reviewing.is_empty()
                    && watch.notified == Some(run)
                    && reports.get(&run) == Some(&WorkerReportStatus::Consumed)
                    && watch.report == Report::Pending
                    && !snapshot.member.working
                {
                    let mark_read = (!watch.adopted
                        && !snapshot.member.archived
                        && !snapshot.member.failed
                        && !snapshot.member.waiting
                        && snapshot
                            .terminal
                            .as_ref()
                            .is_some_and(|t| *t != Terminal::Failed))
                    .then(|| (worker.clone(), run));
                    self.settle_worker(&baka, &worker, revision, watch, mark_read)
                        .await?;
                    continue;
                }
                if reviewed {
                    self.persist_review_progress(&worker, revision, &watch)
                        .await?;
                    continue;
                }
                if watch.mode == WorkMode::Direct || snapshot.member.archived {
                    continue;
                }
                let retry = watch
                    .reviewing
                    .iter()
                    .find(|(run, _)| reports.get(run) == Some(&WorkerReportStatus::Recoverable));
                if let Some((run, terminal)) = watch
                    .reviews
                    .last()
                    .map(|(run, status)| (run, status))
                    .or(retry)
                {
                    terminal_candidates.push(TerminalWake {
                        source: WakeSource {
                            worker,
                            revision: revision.expect("live watch revision"),
                            run: *run,
                            older_review: watch.reviewing.contains_key(run)
                                && watch.has_newer_result(*run),
                        },
                        title: snapshot.member.title.clone(),
                        terminal: terminal.clone(),
                        watch,
                    });
                    continue;
                }
                let Some(run) = snapshot.run else {
                    continue;
                };
                let recoverable_orphan = watch.report == Report::Pending
                    && watch.notified == Some(run)
                    && !snapshot.member.working
                    && snapshot.terminal.is_some()
                    && reports.get(&run) == Some(&WorkerReportStatus::Recoverable);
                if watch.notified == Some(run) && !recoverable_orphan {
                    continue;
                }
                let source = WakeSource {
                    worker,
                    revision: revision.expect("live watch revision"),
                    run,
                    older_review: false,
                };
                if let Some(terminal) = &snapshot.terminal {
                    terminal_candidates.push(TerminalWake {
                        source,
                        title: snapshot.member.title.clone(),
                        terminal: terminal.clone(),
                        watch,
                    });
                } else if let Some(interaction) = &snapshot.interaction {
                    for request in interaction.requests() {
                        interaction_candidates.push((source.clone(), request.clone()));
                    }
                }
                continue;
            }
            let stored = sessions.remove(&worker);
            let archived = stored.as_ref().is_some_and(|s| s.archived);
            if archived && watch.work_item_id.is_some() {
                continue;
            }
            let Some(stored) = stored.filter(|s| !s.archived) else {
                self.forget_work(&worker, revision, &watch, archived)
                    .await?;
                continue;
            };
            if watch.mode == WorkMode::Direct {
                continue;
            }
            if reviewed
                && (!watch.reviewing.is_empty()
                    || !watch.notified.is_some_and(|run| {
                        reports.get(&run) == Some(&WorkerReportStatus::Consumed)
                    }))
            {
                self.persist_review_progress(&worker, revision, &watch)
                    .await?;
                continue;
            }
            if let Some((&run, terminal)) = watch
                .reviewing
                .iter()
                .find(|(run, _)| reports.get(run) == Some(&WorkerReportStatus::Recoverable))
            {
                terminal_candidates.push(TerminalWake {
                    source: WakeSource {
                        worker,
                        revision: revision.expect("live watch revision"),
                        run,
                        older_review: watch.has_newer_result(run),
                    },
                    title: stored.configuration.title,
                    terminal: terminal.clone(),
                    watch,
                });
                continue;
            }
            eligible.push((
                worker,
                revision.expect("live watch revision"),
                watch,
                stored.configuration.title,
            ));
        }
        drop(sessions);
        if eligible.is_empty()
            && terminal_candidates.is_empty()
            && interaction_candidates.is_empty()
        {
            return Ok(None);
        }
        let baka_session = match self.session(&baka).await {
            Ok(session) => session,
            // A deleted Baka cannot report anything; stale worker watches were retired above.
            Err(error) if error == "agent_session_unavailable" => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if baka_session.archived {
            return Ok(None);
        }
        // Read latest_runs before completions/busy so active (non-terminal) runs neither
        // trigger 2s polling nor open a stale "no completion" snapshot before run termination.
        let eligible_ids: Vec<String> = eligible
            .iter()
            .map(|(worker, _, _, _)| worker.clone())
            .collect();
        let latest_runs = self
            .durable
            .latest_runs(eligible_ids)
            .await
            .map_err(|e| e.to_string())?;
        let mut active_candidates = Vec::new();
        let mut awaiting_completions = false;
        for (worker, revision, watch, title) in eligible {
            let Some(latest) = latest_runs.get(&worker) else {
                continue;
            };
            if watch.is_settled(latest.run) {
                continue;
            }
            if watch.notified == Some(latest.run) {
                if reports.get(&latest.run) == Some(&WorkerReportStatus::Consumed)
                    && watch.reviewing.is_empty()
                {
                    if !self
                        .store
                        .workers_with_message_completions(&self.prefix, vec![worker.clone()], &baka)
                        .await
                        .map_err(|e| e.to_string())?
                        .is_empty()
                    {
                        awaiting_completions = true;
                        continue;
                    }
                    let mark_read = (!watch.adopted
                        && latest.terminal.is_some()
                        && latest.terminal != Some(Terminal::Failed))
                    .then(|| (worker.clone(), latest.run));
                    self.settle_worker(&baka, &worker, Some(revision), watch, mark_read)
                        .await?;
                    continue;
                }
                if reports.get(&latest.run) != Some(&WorkerReportStatus::Recoverable)
                    || latest.terminal.is_none()
                {
                    continue;
                }
            }
            let source = WakeSource {
                worker,
                revision,
                run: latest.run,
                older_review: false,
            };
            if let Some(terminal) = latest.terminal.clone() {
                terminal_candidates.push(TerminalWake {
                    source,
                    title,
                    terminal,
                    watch,
                });
            } else {
                active_candidates.push(source);
            }
        }
        let active_runs: BTreeSet<RunId> =
            active_candidates.iter().map(|source| source.run).collect();
        let pending_requests = if active_runs.is_empty() {
            BTreeMap::new()
        } else {
            self.durable
                .pending_interaction_requests(self.run_owner(), active_runs)
                .await
                .map_err(|e| e.to_string())?
        };
        for source in active_candidates {
            let Some(requests) = pending_requests.get(&source.run) else {
                continue;
            };
            for request in requests {
                interaction_candidates.push((source.clone(), request.clone()));
            }
        }
        if !awaiting_completions
            && terminal_candidates.is_empty()
            && interaction_candidates.is_empty()
        {
            return Ok(None);
        }
        Ok(Some(WakeCandidates {
            awaiting_completions,
            baka: baka_session,
            terminal: terminal_candidates,
            interactions: interaction_candidates,
        }))
    }

    async fn deliver_baka_wakes(
        self: &Arc<Self>,
        candidates: WakeCandidates,
        mut effort_pass: crate::owner::decisions::EffortPass<'_>,
    ) -> Result<WakePassOutcome, String> {
        let WakeCandidates {
            awaiting_completions,
            baka: baka_session,
            terminal: terminal_candidates,
            interactions: interaction_candidates,
        } = candidates;
        let baka = baka_session.id;
        let mut interaction_completion_runs: BTreeMap<String, BTreeSet<RunId>> = BTreeMap::new();
        if !interaction_candidates.is_empty() {
            let workers: BTreeSet<String> = interaction_candidates
                .iter()
                .filter(|(wake, _)| self.owns(&wake.worker))
                .map(|(watch, ..)| watch.worker.clone())
                .collect();
            for worker in workers {
                let runs = self.completion_watch_runs(&worker, &baka).await?;
                interaction_completion_runs.insert(worker, runs);
            }
        }
        let candidate_ids: Vec<String> = terminal_candidates
            .iter()
            .filter(|candidate| candidate.watch.remote.is_none())
            .map(|candidate| candidate.source.worker.clone())
            .collect();
        let (workers_with_completions, busy_workers) = if candidate_ids.is_empty() {
            (BTreeSet::new(), HashSet::new())
        } else {
            let workers_with_completions = self
                .store
                .workers_with_message_completions(&self.prefix, candidate_ids, &baka)
                .await
                .map_err(|e| e.to_string())?;
            let busy_workers: HashSet<String> = {
                let runs = self.runs.lock().await;
                terminal_candidates
                    .iter()
                    .filter(|candidate| {
                        candidate.watch.remote.is_none()
                            && !workers_with_completions.contains(&candidate.source.worker)
                            && runs.busy(&candidate.source.worker)
                    })
                    .map(|candidate| candidate.source.worker.clone())
                    .collect()
            };
            (workers_with_completions, busy_workers)
        };
        let mut outcome = WakePassOutcome {
            awaiting_completions,
            ..Default::default()
        };
        let mut unreadable = Vec::new();
        for TerminalWake {
            source: wake,
            title,
            terminal,
            watch,
        } in terminal_candidates
        {
            let worker = &wake.worker;
            let run = wake.run;
            if workers_with_completions.contains(worker) {
                outcome.awaiting_completions = true;
                continue;
            }
            // In-memory busy release has no commit topic, so retry via POLL only once SQLite
            // already recorded a terminal run while the driver lock is still unwinding.
            if busy_workers.contains(worker) {
                outcome.needs_poll_retry = true;
                continue;
            }
            if self
                .baka
                .has_message(&baka, &delivery::delivery_id(worker, run))
                .await?
            {
                if !self.remember(&wake, watch, None).await? {
                    outcome.needs_poll_retry |= self.owns(worker);
                }
                continue;
            }
            let Some(RequestId(identity)) = self
                .durable
                .queue()
                .worker_report_delivery(baka.clone(), worker.clone(), run, wake.older_review)
                .await
                .map_err(|e| e.to_string())?
            else {
                if !self.remember(&wake, watch, Some(terminal)).await? {
                    outcome.needs_poll_retry |= self.owns(worker);
                }
                continue;
            };
            let result = match terminal {
                Terminal::Completed => WorkerResult::Completed,
                Terminal::Failed => WorkerResult::Failed,
                Terminal::Cancelled => WorkerResult::Cancelled,
            };
            let (source, route) = match self
                .baka_wake_source_and_route(&baka, &baka_session.configuration)
                .await
            {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    outcome.needs_poll_retry |= self.owns(worker);
                    continue;
                }
                Err(error) => {
                    unreadable.push(format!("backend for {worker}: {error}"));
                    continue;
                }
            };
            let run_label = run.to_string();
            let inline = if let Some(remote) = &watch.remote {
                let summary = remote
                    .snapshot
                    .summary
                    .as_deref()
                    .filter(|_| remote.snapshot.run == Some(run));
                crate::owner::completions::inline_reply(summary)
            } else {
                match self.run_result(worker, run, &terminal).await {
                    Ok(result) => result.inline(),
                    Err(error) => {
                        unreadable.push(format!("result for {worker}: {error}"));
                        continue;
                    }
                }
            };
            if let crate::owner::decisions::EffortPass::Collect { language, requests } =
                effort_pass.reborrow()
                && let Some(model) = route.model.as_ref()
                && Self::model_supports_dynamic_effort(model)
            {
                let message: MessageInput =
                    (worker_message(language, worker, &title, &run_label, result)
                        + inline.as_str())
                    .into();
                requests.push(crate::owner::decisions::NotificationEffortRequest {
                    recipient: baka.clone(),
                    identity,
                    model: model.clone(),
                    origin: wake.origin(),
                    message,
                });
                continue;
            }
            let effort = effort_pass.applied(&baka, &identity);
            if self
                .admit_baka_wake(
                    (&source, &route),
                    &identity,
                    |language| {
                        worker_message(language, worker, &title, &run_label, result)
                            + inline.as_str()
                    },
                    &wake,
                    effort,
                    &mut outcome,
                )
                .await?
                && !self.remember(&wake, watch, Some(terminal)).await?
            {
                outcome.needs_poll_retry |= self.owns(worker);
            }
        }
        let mut pending_by_worker: BTreeMap<String, Option<HashSet<String>>> = BTreeMap::new();
        for (wake, request) in interaction_candidates {
            let worker = &wake.worker;
            let run = wake.run;
            let identity =
                crate::owner::completions::interaction_attention_identity(worker, run, &request);
            if self
                .durable
                .queue()
                .entry_enqueued_at(baka.clone(), RequestId(identity.clone()))
                .await
                .map_err(|e| e.to_string())?
                .is_some()
            {
                continue;
            }
            // A matching completion watch owns all attention for its Run and recipient, delivering
            // each as live caller steering; Baka wake must not enqueue deferred copies first.
            if let Some(runs) = interaction_completion_runs.get(worker) {
                if runs.contains(&run) {
                    outcome.awaiting_completions = true;
                    continue;
                }
                if !pending_by_worker.contains_key(worker) {
                    let loaded = match self.pending_interactions(worker).await {
                        Ok(pending) => Some(
                            pending
                                .entries
                                .into_iter()
                                .map(|entry| entry.request_id)
                                .collect(),
                        ),
                        Err(error) => {
                            tracing::debug!(%error, worker, "Baka worker interaction recheck deferred");
                            outcome.needs_poll_retry = true;
                            None
                        }
                    };
                    pending_by_worker.insert(worker.clone(), loaded);
                }
                let Some(pending) = pending_by_worker.get(worker) else {
                    continue;
                };
                if !pending
                    .as_ref()
                    .is_some_and(|pending| pending.contains(&request))
                {
                    continue;
                }
            }
            let (source, route) = match self
                .baka_wake_source_and_route(&baka, &baka_session.configuration)
                .await
            {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    outcome.needs_poll_retry |= self.owns(worker);
                    continue;
                }
                Err(error) => {
                    unreadable.push(format!("backend for {worker}: {error}"));
                    continue;
                }
            };
            let run_label = run.to_string();
            if let crate::owner::decisions::EffortPass::Collect { language, requests } =
                effort_pass.reborrow()
                && let Some(model) = route.model.as_ref()
                && Self::model_supports_dynamic_effort(model)
            {
                let message: MessageInput =
                    crate::owner::completions::interaction_attention_message(
                        language, worker, &request, &run_label,
                    )
                    .into();
                requests.push(crate::owner::decisions::NotificationEffortRequest {
                    recipient: baka.clone(),
                    identity,
                    model: model.clone(),
                    origin: wake.origin(),
                    message,
                });
                continue;
            }
            let effort = effort_pass.applied(&baka, &identity);
            self.admit_baka_wake(
                (&source, &route),
                &identity,
                |language| {
                    crate::owner::completions::interaction_attention_message(
                        language, worker, &request, &run_label,
                    )
                },
                &wake,
                effort,
                &mut outcome,
            )
            .await?;
        }
        // The caller reports a repeated error once.
        if unreadable.is_empty() {
            Ok(outcome)
        } else {
            Err(unreadable.join("\n"))
        }
    }

    async fn admit_baka_wake(
        &self,
        (source, route): (&ExecutionIdentity, &ReturnRoute),
        identity: &str,
        render: impl FnOnce(Language) -> String,
        wake: &WakeSource,
        effort: Option<&crate::owner::decisions::ClassifiedNotificationEffort>,
        outcome: &mut WakePassOutcome,
    ) -> Result<bool, String> {
        let local = self.owns(&wake.worker);
        let admission = self
            .prepare_baka_notification(source, route, identity, render, wake, effort)
            .await?;
        let admitted = match admission {
            NotificationAdmission::Superseded => return Ok(false),
            NotificationAdmission::Deferred => false,
            NotificationAdmission::Queued(request) => self.admit_notification(&request).await?,
        };
        outcome.needs_poll_retry |= !admitted && local;
        Ok(admitted)
    }

    async fn completion_watch_runs(
        &self,
        worker: &str,
        recipient: &str,
    ) -> Result<BTreeSet<RunId>, String> {
        let mut after = None;
        let mut runs = BTreeSet::new();
        loop {
            let page = self
                .store
                .message_completions_for_recipient(
                    &self.prefix,
                    worker,
                    recipient,
                    after.as_deref(),
                )
                .await
                .map_err(|e| e.to_string())?;
            for entry in page.entries {
                let resolution = self
                    .durable
                    .queue()
                    .resolve_message(entry.session_id, entry.message_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if let MessageResolution::Delivered { run, .. } = resolution {
                    runs.insert(run);
                }
            }
            match page.last {
                Some(last) => after = Some(last),
                None => return Ok(runs),
            }
        }
    }

    async fn baka_wake_source_and_route(
        &self,
        baka: &str,
        configuration: &maka_agent_api::session::ResolvedConfiguration,
    ) -> Result<Option<(ExecutionIdentity, ReturnRoute)>, String> {
        let Some(baka_run) = self
            .durable
            .latest_run(baka.to_owned())
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let baka_view = self
            .durable
            .frontier(baka_run)
            .await
            .map_err(|e| e.to_string())?;
        let source = ExecutionIdentity {
            session_id: baka.to_owned(),
            turn_id: baka_view.spec.turn_id,
            run_id: baka_run,
        };
        let backend = match configuration.backend.as_ref() {
            Some(preference) => NotificationBackend::from_preference(preference),
            None => self
                .notification_target(baka_run, &baka_view.spec.backend)
                .await
                .map(|(backend, _)| backend),
        }?;
        let route = self
            .resolve_notification_route(
                backend,
                baka,
                configuration.workspace.clone(),
                configuration.binding,
            )
            .await?;
        Ok(Some((source, route)))
    }

    async fn remember(
        &self,
        wake: &WakeSource,
        mut watch: Watch,
        review: Option<Terminal>,
    ) -> Result<bool, String> {
        let expected_report = if watch.mode == WorkMode::Delegated {
            Report::Pending
        } else {
            Report::Idle
        };
        if watch.reviewing.contains_key(&wake.run)
            || (watch.notified == Some(wake.run)
                && watch.report == expected_report
                && watch.reviews.is_empty())
        {
            return Ok(true);
        }
        if let Some(status) = review {
            watch.reviewing.insert(wake.run, status);
        }
        match self
            .baka
            .mark_notified(&wake.worker, Some(wake.revision), watch, wake.run)
            .await
        {
            Ok(()) => Ok(true),
            // A concurrent refresh keeps the older report marker; the original message
            // identity makes a repeat admission a no-op.
            Err(StoreError::Conflict { .. }) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[derive(Clone, Copy)]
enum WorkerResult {
    Completed,
    Failed,
    Cancelled,
}

fn worker_message(
    language: Language,
    worker: &str,
    title: &str,
    invocation: &str,
    result: WorkerResult,
) -> String {
    let outcome = match result {
        WorkerResult::Completed => "completed",
        WorkerResult::Failed => "failed",
        WorkerResult::Cancelled => "cancelled",
    };
    maka_agent_facts::i18n::baka::worker_wake(language, invocation, outcome, title, worker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::provider::Credential;
    use maka_agent_facts::{
        configuration::{CatalogMutationResult, ModelSelection},
        durable::{
            BackendSpec, Budget, Fact, RunOrigin, RunSpec, SCHEMA_VERSION, Terminal, Trigger,
            UnixMillis,
        },
        execution::{CollaborationMode, ModelBinding},
        executor::BackendPreference,
        input::RunInput,
    };
    use maka_agent_state::{
        Admission, Change, ContentBlob, DriverDomain, Store as AgentStateStore,
    };
    use maka_capabilities::call::{Attachments, Identity};
    use maka_config::{
        ConfigurationStore,
        oauth::enrollment::{LoginCompletion, LoginPreparation},
    };
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{
        NativeActivation, NativeRegistry, NativeServices,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Mutex as StdMutex;
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    const TEST_MODEL: &str = "gpt-5.2";

    fn test_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]);
        Package::new(files).expect("test package")
    }

    fn wake_request_id(worker: &str, run: RunId) -> RequestId {
        RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{worker}/{run}").as_bytes(),
            ))[..32]
                .to_owned(),
        )
    }

    struct WakeFixture {
        _dir: tempfile::TempDir,
        host: Arc<Host>,
        owner: Arc<Owner>,
        services: NativeServices,
        store: Arc<RootStore>,
        deployment: Uuid,
        host_config: HostConfiguration,
        connection_id: String,
    }

    impl WakeFixture {
        async fn open() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let root_owner = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .expect("create root"),
            );
            let config = Arc::new(
                ConfigurationStore::for_root(root_owner.clone())
                    .await
                    .expect("open config store"),
            );
            let provider = json!({
                "packageId": "maka.providers",
                "entryId": "maka.providers",
                "scope": "profile",
                "name": "openai-compatible"
            });
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "wake-fixture",
                            "name": "Wake Fixture",
                            "provider": provider,
                            "configuration": { "baseUrl": "http://127.0.0.1:9/v1" },
                            "enabled": true,
                            "enabledModelIds": [TEST_MODEL],
                            "modelOverrides": {
                                TEST_MODEL: { "contextWindow": 128000, "codeMode": false }
                            }
                        }
                    }))
                    .expect("connection request"),
                )
                .await
                .expect("create connection")
            else {
                panic!("expected committed connection");
            };
            let LoginPreparation::Ready(login) = config
                .prepare_oauth_login(
                    serde_json::from_value(json!({
                        "expectedCredential": null,
                        "attemptId": Uuid::new_v4(),
                        "target": {
                            "kind": "existing",
                            "expected": {
                                "connectionId": connection.connection_id,
                                "revision": connection.revision,
                                "provider": provider,
                                "slug": "wake-fixture",
                                "configuration": { "baseUrl": "http://127.0.0.1:9/v1" }
                            },
                            "configuration": { "baseUrl": "http://127.0.0.1:9/v1" }
                        },
                        "authentication": { "method": "api-key", "input": { "apiKey": "wake-test-key" } }
                    }))
                    .expect("login input"),
                )
                .await
                .expect("prepare credential")
            else {
                panic!("expected ready login");
            };
            assert!(login.claim().await.expect("claim login"));
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "wake-test-key".into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .expect("complete login"),
                LoginCompletion::Committed(_)
            ));
            let connection_id = connection.connection_id;

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root_owner, &migrations)
                    .await
                    .expect("open root store"),
            );
            let data = store.data_writer().expect("data writer");
            let state = AgentStateStore::new(
                data.clone(),
                DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");

            let (owner_tx, owner_rx) = oneshot::channel();
            let owner_tx = Arc::new(StdMutex::new(Some(owner_tx)));
            let (svc_tx, svc_rx) = oneshot::channel();
            let svc_tx = Arc::new(StdMutex::new(Some(svc_tx)));
            let catalog = Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            ));
            let helper = std::env::current_exe().expect("current exe");
            let state_for_agent = state.clone();

            let mut native = NativeRegistry::default();
            native
                .insert(
                    crate::IMPLEMENTATION.into(),
                    Arc::new(move |context, configuration| {
                        let catalog = catalog.clone();
                        let state = state_for_agent.clone();
                        let helper = helper.clone();
                        let owner_tx = owner_tx.clone();
                        Box::pin(async move {
                            match Owner::open(
                                context,
                                configuration,
                                catalog,
                                state,
                                helper,
                                crate::Resources::default(),
                            )
                            .await
                            {
                                Ok(owner) => {
                                    if let Some(tx) = owner_tx.lock().expect("owner tx").take() {
                                        owner.scheduler_stop.cancel();
                                        let _ = tx.send(owner.clone());
                                    }
                                    let service = Arc::new(crate::service::Agent(owner));
                                    NativeActivation {
                                        exports: Ok(BTreeMap::from([(
                                            crate::EXPORT.into(),
                                            maka_plugin_core::runtime::Published {
                                                contract: crate::contract(),
                                                value: service.clone()
                                                    as Arc<
                                                        dyn maka_host_runtime::application::Handler,
                                                    >,
                                            },
                                        )])),
                                        owner: service,
                                    }
                                }
                                Err(error) => error.activation(),
                            }
                        })
                    }),
                )
                .expect("insert agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let svc_tx = svc_tx.clone();
                        Box::pin(async move {
                            if let Some(tx) = svc_tx.lock().expect("svc tx").take() {
                                let _ = tx.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let agent_pkg = test_pkg(
                "test.agent.wake",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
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
            );
            let gateway_pkg = test_pkg(
                "test.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.gateway".into(),
                        },
                        configuration: json!({ "type": "object" }).into(),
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
            );

            let deployment = Uuid::new_v4();
            let agent_key = Uuid::from_u128(0xB071);
            let gateway_key = Uuid::from_u128(0x6A71);
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "baka": {
                                "key": agent_key,
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "baka": true,
                                        "permissions": { "access": "read_only", "requestPermissions": false },
                                        "tools": []
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{ "kind": "instance", "path": ["baka"], "export": crate::EXPORT }]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");
            let host_config = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": { "methods": ["openBaka", "changeBakaWorkItem"], "recovery": false }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&host_config).expect("host config"),
                )
                .await
                .expect("select launch");

            let host = Host::open_with_options(
                store.clone(),
                deployment,
                native,
                None,
                host_config.clone(),
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open host");
            let owner = owner_rx.await.expect("agent owner");
            owner.stop_scheduler().await;
            let services = svc_rx.await.expect("gateway services");
            Self {
                _dir: dir,
                host,
                owner,
                services,
                store,
                deployment,
                host_config,
                connection_id,
            }
        }

        async fn reopen_owner(&mut self, pause_wake: bool) {
            self.owner.stop.cancel();
            tokio::time::timeout(Duration::from_secs(5), async {
                while !self
                    .host
                    .retire(false, true, false)
                    .await
                    .expect("retire host before reopen")
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("retire host timeout before reopen");

            let data = self.store.data_writer().expect("data writer");
            let state = AgentStateStore::new(
                data.clone(),
                DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");
            let (owner_tx, owner_rx) = oneshot::channel();
            let owner_tx = Arc::new(StdMutex::new(Some(owner_tx)));
            let (svc_tx, svc_rx) = oneshot::channel();
            let svc_tx = Arc::new(StdMutex::new(Some(svc_tx)));
            let catalog = Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            ));
            let helper = std::env::current_exe().expect("current exe");
            let mut native = NativeRegistry::default();
            native
                .insert(
                    crate::IMPLEMENTATION.into(),
                    Arc::new(move |context, configuration| {
                        let catalog = catalog.clone();
                        let state = state.clone();
                        let helper = helper.clone();
                        let owner_tx = owner_tx.clone();
                        Box::pin(async move {
                            match Owner::open(
                                context,
                                configuration,
                                catalog,
                                state,
                                helper,
                                crate::Resources::default(),
                            )
                            .await
                            {
                                Ok(owner) => {
                                    if let Some(tx) = owner_tx.lock().expect("owner tx").take() {
                                        owner.scheduler_stop.cancel();
                                        if pause_wake {
                                            owner.baka_wake_stop.cancel();
                                        }
                                        let _ = tx.send(owner.clone());
                                    }
                                    let service = Arc::new(crate::service::Agent(owner));
                                    NativeActivation {
                                        exports: Ok(BTreeMap::from([(
                                            crate::EXPORT.into(),
                                            maka_plugin_core::runtime::Published {
                                                contract: crate::contract(),
                                                value: service.clone()
                                                    as Arc<
                                                        dyn maka_host_runtime::application::Handler,
                                                    >,
                                            },
                                        )])),
                                        owner: service,
                                    }
                                }
                                Err(error) => error.activation(),
                            }
                        })
                    }),
                )
                .expect("insert agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let svc_tx = svc_tx.clone();
                        Box::pin(async move {
                            if let Some(tx) = svc_tx.lock().expect("svc tx").take() {
                                let _ = tx.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            self.host = Host::open_with_options(
                self.store.clone(),
                self.deployment,
                native,
                None,
                self.host_config.clone(),
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("reopen host");
            self.owner = owner_rx.await.expect("reopened agent owner");
            self.owner.stop_scheduler().await;
            self.services = svc_rx.await.expect("reopened gateway services");
        }

        fn session_id(&self, _label: &str) -> String {
            format!("{}{}", self.owner.prefix, Uuid::new_v4().simple())
        }

        async fn mutate(&self, method: &str, input: Value) -> Value {
            let req = self
                .services
                .request(
                    Identity::Remote {
                        request_id: Uuid::new_v4(),
                    },
                    CancellationToken::new(),
                )
                .expect("request");
            let reply = req
                .mutate(
                    "agent",
                    0,
                    method.into(),
                    input,
                    Uuid::new_v4(),
                    json!({}),
                    Attachments::new(),
                )
                .expect("mutate")
                .await
                .expect("mutation reply");
            let Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } = reply.receipt
            else {
                panic!("unexpected {method} reply: {reply:?}");
            };
            value
        }

        async fn open_baka(&self) -> String {
            let value = self.mutate("openBaka", json!({})).await;
            let baka_id = value["sessionId"]
                .as_str()
                .expect("baka sessionId")
                .to_owned();
            let stored = self
                .store
                .get_session::<StoredSessionConfiguration>(&baka_id)
                .await
                .expect("get baka")
                .expect("baka exists");
            let connection_id = self.connection_id.clone();
            self.store
                .update_session_metadata::<StoredSessionConfiguration, _>(
                    &baka_id,
                    stored.revision,
                    move |cfg| {
                        cfg.backend = Some(BackendPreference::model(
                            ModelSelection {
                                host_root_id: None,
                                connection_id,
                                model_id: TEST_MODEL.into(),
                                service_tier: None,
                            },
                            None,
                        ));
                        Ok(())
                    },
                )
                .await
                .expect("set baka backend");
            baka_id
        }

        async fn create_worker_from(
            &self,
            template_session: &str,
            id: &str,
            title: &str,
            parent: Option<&str>,
        ) {
            let base = self
                .store
                .get_session::<StoredSessionConfiguration>(template_session)
                .await
                .expect("get template")
                .expect("template exists")
                .configuration;
            let mut config = base;
            config.title = title.into();
            config.parent_session_id = parent.map(ToOwned::to_owned);
            self.store
                .create_session(id, id, &config, 1_000)
                .await
                .expect("create worker");
        }

        async fn watch_worker(&self, worker: &str, notified: Option<RunId>) {
            let key = watch_key(worker);
            let existing = self
                .owner
                .baka
                .storage
                .read(key.clone())
                .await
                .expect("read");
            let rev = existing.map(|r| r.revision);
            self.owner
                .baka
                .storage
                .batch(vec![
                    Baka::mutation(
                        key,
                        rev,
                        &Watch {
                            notified,
                            ..Watch::default()
                        },
                    )
                    .expect("watch mutation"),
                ])
                .await
                .expect("commit watch");
        }

        async fn establish_question(&self, worker: &str, run: RunId, request_id: &str) {
            use maka_agent_facts::interaction::{
                InteractionQuestion, InteractionRecord, InteractionRequest, QuestionOption,
            };
            for attempt in 0..8 {
                let claim = self.owner.durable.claim(run).await.expect("claim run");
                let view = self.owner.durable.frontier(run).await.expect("frontier");
                let record = InteractionRecord {
                    execution: ExecutionIdentity {
                        session_id: worker.to_owned(),
                        turn_id: view.spec.turn_id.clone(),
                        run_id: run,
                    },
                    request_id: request_id.to_owned(),
                    created_at: 1_000,
                    request: InteractionRequest::Question {
                        tool_use_id: "tool_ask".into(),
                        questions: vec![InteractionQuestion {
                            question: "Approve?".into(),
                            options: vec![
                                QuestionOption {
                                    label: "Yes".into(),
                                    description: None,
                                },
                                QuestionOption {
                                    label: "No".into(),
                                    description: None,
                                },
                            ],
                        }],
                    },
                    outcome: None,
                };
                match self
                    .owner
                    .durable
                    .interactions()
                    .establish(&claim, (&view).into(), record, None, vec![])
                    .await
                {
                    Ok(_) => return,
                    Err(maka_event_log::StoreError::RevisionConflict { .. }) if attempt < 7 => {
                        tokio::task::yield_now().await;
                    }
                    Err(error) => panic!("establish question: {error}"),
                }
            }
            panic!("establish question revision retries exhausted");
        }

        async fn answer_question(&self, worker: &str, request_id: &str) {
            self.owner
                .durable
                .interactions()
                .commit_outcome(
                    worker,
                    request_id,
                    maka_agent_facts::interaction::InteractionOutcome::QuestionAnswer {
                        answers: vec![Some("Yes".into())],
                        committed_at: 1_001,
                    },
                )
                .await
                .expect("answer question");
        }

        async fn admit_run(&self, session: &str, at: i64) -> RunId {
            let resolved = self.owner.session(session).await.expect("resolve session");
            let input = ContentBlob::json(&RunInput::Message {
                content: "wake test".to_owned().into(),
                request_fingerprint: None,
                source_messages: vec![],
            })
            .expect("input blob");
            let reference = input.reference().clone();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session.into(),
                owner: self.owner.run_owner(),
                turn_id: Uuid::new_v4().to_string(),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: format!("m_{at}_{}", Uuid::new_v4().simple()),
                },
                workspace: resolved.configuration.workspace.path.clone(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: resolved.configuration.binding,
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Model {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: self.connection_id.clone(),
                        connection_slug: "wake-fixture".into(),
                        model: TEST_MODEL.into(),
                    },
                    descriptor: reference.clone(),
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: reference.clone(),
                tool_selection: reference.clone(),
                input: reference,
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            let admission = Admission::new(spec, UnixMillis(at), vec![input]);
            let run = admission.run();
            self.owner
                .durable
                .admit(admission)
                .await
                .expect("admit run");
            run
        }

        async fn admit_queued_message(
            &self,
            session: &str,
            request_id: &str,
            message_id: &str,
            at: i64,
        ) -> RunId {
            use maka_agent_facts::{
                durable::FactId,
                input::{DeliveredMessage, MessageInput},
                message::{MessageDisposition, Placement as MessagePlacement, RootSourceMessage},
            };
            use maka_agent_state::queue::{
                Consume, Placement as QueuePlacement, PreparedRequest, QueueCommand, QueueEdit,
                RequestId,
            };

            let resolved = self.owner.session(session).await.expect("resolve session");
            let input = ContentBlob::json(&RunInput::Message {
                content: "queued wake test".to_owned().into(),
                request_fingerprint: None,
                source_messages: vec![],
            })
            .expect("input blob");
            let reference = input.reference().clone();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session.into(),
                owner: self.owner.run_owner(),
                turn_id: Uuid::new_v4().to_string(),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: message_id.into(),
                },
                workspace: resolved.configuration.workspace.path.clone(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: resolved.configuration.binding,
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Model {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: self.connection_id.clone(),
                        connection_slug: "wake-fixture".into(),
                        model: TEST_MODEL.into(),
                    },
                    descriptor: reference.clone(),
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: reference.clone(),
                tool_selection: reference.clone(),
                input: reference.clone(),
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            let message: MessageInput = "queued wake test".to_owned().into();
            let source = ContentBlob::json(&RootSourceMessage {
                message: DeliveredMessage {
                    message_id: message_id.into(),
                    origin: None,
                    submitted_content_digest: message.content_digest().expect("digest"),
                    content: message.clone(),
                },
                unprepared_content: message,
                submitted_placement: MessagePlacement::NextTurn,
                disposition: MessageDisposition::Followup,
                submitted_intent: None,
                from_channel: false,
            })
            .expect("source blob");
            let queue = self.owner.durable.queue();
            let revision = queue
                .revision(session.to_owned())
                .await
                .expect("queue revision");
            queue
                .execute(
                    session.to_owned(),
                    QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(at),
                        expected_revision: revision,
                        edit: QueueEdit::Enqueue {
                            placement: QueuePlacement::Followup,
                            request: Box::new(PreparedRequest {
                                id: RequestId(request_id.into()),
                                message_id: message_id.into(),
                                enqueue_memory_epoch: None,
                                source: source.reference().clone(),
                                resources: reference.clone(),
                                spec: spec.clone(),
                                required_tools: Default::default(),
                            }),
                        },
                    },
                    vec![input, source],
                )
                .await
                .expect("enqueue followup");
            let revision = queue
                .revision(session.to_owned())
                .await
                .expect("queue revision after enqueue");
            let admission = Admission::new(spec, UnixMillis(at), vec![]).with_queue(Consume {
                session: session.into(),
                requests: vec![RequestId(request_id.into())],
                expected_revision: revision,
            });
            let run = admission.run();
            self.owner
                .durable
                .admit(admission)
                .await
                .expect("admit queued run");
            run
        }

        async fn admit_run_with_origin(
            &self,
            session: &str,
            at: i64,
            origin: Option<maka_agent_facts::message::MessageOrigin>,
        ) -> RunId {
            use maka_agent_facts::{
                input::{DeliveredMessage, MessageInput},
                message::{MessageDisposition, Placement as MessagePlacement, RootSourceMessage},
            };

            let resolved = self.owner.session(session).await.expect("resolve session");
            let message: MessageInput = format!("wake test {at}").into();
            let source_messages = origin
                .map(|origin| RootSourceMessage {
                    message: DeliveredMessage {
                        message_id: format!("src_{at}_{}", Uuid::new_v4().simple()),
                        origin: Some(origin),
                        submitted_content_digest: message.content_digest().expect("digest"),
                        content: message.clone(),
                    },
                    unprepared_content: message.clone(),
                    submitted_placement: MessagePlacement::NextTurn,
                    disposition: MessageDisposition::Followup,
                    submitted_intent: None,
                    from_channel: false,
                })
                .into_iter()
                .collect();
            let input = ContentBlob::json(&RunInput::Message {
                content: "wake test".to_owned().into(),
                request_fingerprint: None,
                source_messages,
            })
            .expect("input blob");
            let reference = input.reference().clone();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session.into(),
                owner: self.owner.run_owner(),
                turn_id: Uuid::new_v4().to_string(),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: format!("msg_{at}_{}", Uuid::new_v4().simple()),
                },
                workspace: resolved.configuration.workspace.path.clone(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: resolved.configuration.binding,
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Model {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: self.connection_id.clone(),
                        connection_slug: "wake-fixture".into(),
                        model: TEST_MODEL.into(),
                    },
                    descriptor: reference.clone(),
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: reference.clone(),
                tool_selection: reference.clone(),
                input: reference,
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            let admission = Admission::new(spec, UnixMillis(at), vec![input]);
            let run = admission.run();
            self.owner
                .durable
                .admit(admission)
                .await
                .expect("admit run");
            run
        }

        async fn complete_run(&self, session: &str, at: i64) -> RunId {
            // RunScheduling can dispatch a real driver between admission and RunTerminated.
            let _runs = self.owner.runs.state().await;
            let run = self.admit_run(session, at).await;
            self.finish_run(run, Terminal::Completed, at + 1).await;
            run
        }

        async fn finish_run(&self, run: RunId, terminal: Terminal, at: i64) {
            let claim = self.owner.durable.claim(run).await.expect("claim run");
            let view = self.owner.durable.frontier(run).await.expect("frontier");
            self.owner
                .durable
                .append(
                    &claim,
                    (&view).into(),
                    vec![Change::new(
                        Fact::RunTerminated {
                            terminal,
                            diagnostic: None,
                        },
                        UnixMillis(at),
                    )],
                    vec![],
                )
                .await
                .expect("terminate run");
        }

        async fn close(self) {
            self.owner.stop.cancel();
            tokio::time::timeout(Duration::from_secs(5), async {
                while !self
                    .host
                    .retire(false, true, false)
                    .await
                    .expect("retire host")
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("retire host timeout");
        }
    }

    #[tokio::test]
    async fn baka_watches_live_scan_skips_forgotten_tombstones_and_preserves_terminal_notified_watch()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let root_store = Arc::new(
            RootStore::open(root_owner, ROOT_MIGRATIONS)
                .await
                .expect("open root store"),
        );
        let baka = Baka::new(root_store.clone(), "s_watch_".into());

        // Create >64 watches (exceeding one scan page) and forget 68 of them to leave tombstones.
        let mut mutations = Vec::new();
        for index in 0..70u32 {
            mutations.push(
                Baka::mutation(
                    watch_key(&format!("s_watch_{index:03}")),
                    None,
                    &Watch::default(),
                )
                .expect("watch mutation"),
            );
        }
        let records = baka.storage.batch(mutations).await.expect("seed watches");
        for (index, record) in records.iter().enumerate().take(68) {
            let mutations = baka
                .detach_mutations(&format!("s_watch_{index:03}"), Some(record.revision), None)
                .await
                .expect("detach mutations");
            baka.storage.batch(mutations).await.expect("forget watch");
        }
        let notified_run = RunId::new();
        baka.mark_notified(
            "s_watch_069",
            Some(records[69].revision),
            Watch::default(),
            notified_run,
        )
        .await
        .expect("mark notified");

        // Raw scan still observes tombstones; Baka::watches() uses live_scan and skips all 68 tombstones.
        let raw = baka
            .storage
            .scan(Scan {
                prefix: WATCH_PREFIX.into(),
                after: None,
            })
            .await
            .expect("raw scan");
        assert!(
            raw.entries
                .iter()
                .any(|entry| entry.record.data.value().is_none()),
            "forget() must leave tombstone rows in plugin_data"
        );

        let live = baka.watches().await.expect("live watches");
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].0, "s_watch_068");
        assert_eq!(live[0].2.as_ref().expect("watch 068").notified, None);
        assert_eq!(live[1].0, "s_watch_069");
        assert_eq!(
            live[1].2.as_ref().expect("watch 069").notified,
            Some(notified_run)
        );
        assert!(!baka.has_watch("s_watch_000").await.expect("has_watch 000"));
        assert!(baka.has_watch("s_watch_069").await.expect("has_watch 069"));

        drop(baka);
        Arc::try_unwrap(root_store)
            .ok()
            .expect("unique root_store")
            .close()
            .await
            .expect("close store");
    }

    #[tokio::test]
    async fn wake_baka_pass_batch_parity_across_all_worker_states_and_preserves_notified_idempotency()
     {
        let mut fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_id = fx.open_baka().await;
        let w_archived = fx.session_id("w_archived");
        let w_reparented = fx.session_id("w_reparented");
        let w_missing = fx.session_id("w_missing");
        let w_active = fx.session_id("w_active");
        let w_completed = fx.session_id("w_completed");
        let w_notified = fx.session_id("w_notified");
        let w_completion = fx.session_id("w_completion");
        let other_parent = fx.session_id("other_parent");

        fx.create_worker_from(&baka_id, &other_parent, "Other", None)
            .await;
        fx.complete_run(&baka_id, 100).await;

        fx.create_worker_from(&baka_id, &w_archived, "Archived", Some(&baka_id))
            .await;
        fx.store
            .set_session_archived::<StoredSessionConfiguration>(&w_archived, true, 102)
            .await
            .expect("archive worker");
        fx.create_worker_from(&baka_id, &w_reparented, "Reparented", Some(&other_parent))
            .await;
        fx.create_worker_from(&baka_id, &w_active, "Active", Some(&baka_id))
            .await;
        fx.create_worker_from(&baka_id, &w_completed, "Completed", Some(&baka_id))
            .await;
        fx.create_worker_from(&baka_id, &w_notified, "AlreadyNotified", Some(&baka_id))
            .await;
        fx.create_worker_from(&baka_id, &w_completion, "WithCompletion", Some(&baka_id))
            .await;

        // Mark w_active busy AND running (terminal=None) to prove non-terminal busy workers
        // do NOT arm POLL retry.
        let active_shield =
            futures_util::FutureExt::shared(Box::pin(futures_util::future::pending::<
                maka_plugin_core::operation::OperationCleanup,
            >())
                as futures_util::future::BoxFuture<
                    'static,
                    maka_plugin_core::operation::OperationCleanup,
                >);
        fx.owner.runs.lock().await.preparing.insert(
            w_active.clone(),
            crate::owner::PreparingRun {
                run: RunId::new(),
                client_mcp: None,
                cancellation: CancellationToken::new(),
                completion: active_shield,
            },
        );
        let _active_run = fx.admit_run(&w_active, 200).await;
        let completed_run = fx.complete_run(&w_completed, 201).await;
        let notified_run = fx.complete_run(&w_notified, 203).await;
        let completion_run = fx.complete_run(&w_completion, 205).await;

        fx.store
            .register_message_completion(
                &fx.owner.prefix,
                &w_completion,
                "m_comp",
                &baka_id,
                json!({}),
            )
            .await
            .expect("register completion");

        fx.watch_worker(&w_archived, None).await;
        fx.watch_worker(&w_reparented, None).await;
        fx.watch_worker(&w_missing, None).await;
        fx.watch_worker(&w_active, None).await;
        fx.watch_worker(&w_completed, None).await;
        fx.watch_worker(&w_notified, Some(notified_run)).await;
        fx.watch_worker(&w_completion, None).await;

        // First pass: retires archived/missing, notifies w_completed once, skips
        // busy non-terminal w_active and already-notified w_notified, and reports
        // awaiting_completions=true with needs_poll_retry=false for w_completion.
        let outcome_1 = fx.owner.wake_baka_pass().await.expect("wake_baka_pass 1");
        assert_eq!(
            outcome_1,
            WakePassOutcome {
                awaiting_completions: true,
                needs_poll_retry: false,
            },
            "terminal worker waiting on completion must await CommitTopic::MessageCompletions without arming POLL, and active busy workers must not arm POLL"
        );

        assert!(!fx.owner.baka.has_watch(&w_archived).await.unwrap());
        assert!(fx.owner.baka.has_watch(&w_reparented).await.unwrap());
        assert!(!fx.owner.baka.has_watch(&w_missing).await.unwrap());
        assert!(fx.owner.baka.has_watch(&w_active).await.unwrap());
        assert!(fx.owner.baka.has_watch(&w_completed).await.unwrap());
        assert!(fx.owner.baka.has_watch(&w_notified).await.unwrap());
        assert!(fx.owner.baka.has_watch(&w_completion).await.unwrap());

        // Terminal watch for w_completed MUST remain persisted with notified=Some(completed_run).
        let watches: BTreeMap<String, Option<RunId>> = fx
            .owner
            .baka
            .watches()
            .await
            .expect("watches")
            .into_iter()
            .map(|(worker, _, watch)| (worker, watch.expect("decode watch").notified))
            .collect();
        assert_eq!(watches.get(&w_completed), Some(&Some(completed_run)));
        assert_eq!(watches.get(&w_notified), Some(&Some(notified_run)));
        assert_eq!(watches.get(&w_active), Some(&None));
        assert_eq!(watches.get(&w_completion), Some(&None));

        let completed_identity = wake_request_id(&w_completed, completed_run);
        let notified_identity = wake_request_id(&w_notified, notified_run);
        let completion_identity = wake_request_id(&w_completion, completion_run);
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), completed_identity.clone())
                .await
                .expect("queue entry completed")
                .is_some()
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), notified_identity.clone())
                .await
                .expect("queue entry notified")
                .is_none()
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), completion_identity.clone())
                .await
                .expect("queue entry completion")
                .is_none()
        );

        // Settle message completion on w_completion, then re-run wake_baka_pass().
        let comp_entries = fx
            .store
            .message_completions_for_recipient(&fx.owner.prefix, &w_completion, &baka_id, None)
            .await
            .expect("scan completions")
            .entries;
        for entry in comp_entries {
            fx.store
                .settle_message_completion(&fx.owner.prefix, &entry.key, None)
                .await
                .expect("settle completion");
        }

        let outcome_2 = fx.owner.wake_baka_pass().await.expect("wake_baka_pass 2");
        assert_eq!(
            outcome_2,
            WakePassOutcome::default(),
            "once all workers are settled or actively running (non-terminal), neither completion wait nor POLL retry may be armed"
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), completion_identity)
                .await
                .expect("queue entry completion after settle")
                .is_some()
        );
        let watches_after_2: BTreeMap<String, Option<RunId>> = fx
            .owner
            .baka
            .watches()
            .await
            .expect("watches 2")
            .into_iter()
            .map(|(worker, _, watch)| (worker, watch.expect("decode watch").notified))
            .collect();
        assert_eq!(
            watches_after_2.get(&w_completion),
            Some(&Some(completion_run))
        );

        // Repeated re-scan within the same Owner must NEVER duplicate terminal notifications.
        let rev_before_rescan = fx
            .owner
            .durable
            .queue()
            .revision(baka_id.clone())
            .await
            .expect("rev before rescan");
        let outcome_3 = fx.owner.wake_baka_pass().await.expect("wake_baka_pass 3");
        assert_eq!(outcome_3, WakePassOutcome::default());
        let rev_after_rescan = fx
            .owner
            .durable
            .queue()
            .revision(baka_id.clone())
            .await
            .expect("rev after rescan");
        assert_eq!(rev_before_rescan, rev_after_rescan);

        // Cross-restart idempotency: retire Host/Owner, reopen a fresh Host/Owner on the same
        // RootStore, reload Baka registration from SQLite, and re-run wake_baka_pass().
        fx.owner.runs.lock().await.preparing.remove(&w_active);
        drop(gate);
        fx.reopen_owner(false).await;
        let gate_reopened = fx.owner.producer_gate.lock().await;
        fx.owner
            .baka
            .load()
            .await
            .expect("reload baka after restart");
        assert_eq!(fx.owner.baka.session().as_deref(), Some(baka_id.as_str()));
        let rev_before_restart_pass = fx
            .owner
            .durable
            .queue()
            .revision(baka_id.clone())
            .await
            .expect("rev before restart pass");
        let outcome_reopened = fx
            .owner
            .wake_baka_pass()
            .await
            .expect("wake_baka_pass after restart");
        assert_eq!(outcome_reopened, WakePassOutcome::default());
        let rev_after_restart_pass = fx
            .owner
            .durable
            .queue()
            .revision(baka_id.clone())
            .await
            .expect("rev after restart pass");
        assert_eq!(
            rev_before_restart_pass, rev_after_restart_pass,
            "reopened Owner must not re-enqueue already-notified terminal runs"
        );
        let watches_reopened: BTreeMap<String, Option<RunId>> = fx
            .owner
            .baka
            .watches()
            .await
            .expect("watches after restart")
            .into_iter()
            .map(|(worker, _, watch)| (worker, watch.expect("decode watch").notified))
            .collect();
        assert_eq!(
            watches_reopened.get(&w_completed),
            Some(&Some(completed_run))
        );
        assert_eq!(watches_reopened.get(&w_notified), Some(&Some(notified_run)));
        assert_eq!(
            watches_reopened.get(&w_completion),
            Some(&Some(completion_run))
        );
        assert!(!watches_reopened.contains_key(&w_archived));
        assert_eq!(watches_reopened.get(&w_reparented), Some(&None));
        assert!(!watches_reopened.contains_key(&w_missing));

        drop(gate_reopened);
        fx.close().await;
    }

    #[tokio::test]
    async fn start_baka_wake_idle_zero_poll_event_driven_wake_and_busy_retry() {
        let fx = WakeFixture::open().await;
        let baka_id = fx.open_baka().await;
        let w_idle = fx.session_id("w_idle");
        let w_running = fx.session_id("w_running");
        let w_comp_wait = fx.session_id("w_comp_wait");
        let w_idle_comp = fx.session_id("w_idle_comp");
        let w_event = fx.session_id("w_event");
        let w_busy = fx.session_id("w_busy");

        let baka_run = fx.complete_run(&baka_id, 100).await;

        for (id, title) in [
            (&w_idle, "Idle"),
            (&w_running, "ActiveRunning"),
            (&w_comp_wait, "CompWait"),
            (&w_idle_comp, "IdleComp"),
            (&w_event, "Event"),
            (&w_busy, "Busy"),
        ] {
            fx.create_worker_from(&baka_id, id, title, Some(&baka_id))
                .await;
        }

        let idle_run = fx.complete_run(&w_idle, 110).await;
        fx.watch_worker(&w_idle, Some(idle_run)).await;
        fx.watch_worker(&w_event, None).await;

        // Keep an actively running (non-terminal) AND in-memory busy worker during the idle
        // window to verify it never triggers 2s polling.
        let running_shield =
            futures_util::FutureExt::shared(Box::pin(futures_util::future::pending::<
                maka_plugin_core::operation::OperationCleanup,
            >())
                as futures_util::future::BoxFuture<
                    'static,
                    maka_plugin_core::operation::OperationCleanup,
                >);
        fx.owner.runs.lock().await.preparing.insert(
            w_running.clone(),
            crate::owner::PreparingRun {
                run: RunId::new(),
                client_mcp: None,
                cancellation: CancellationToken::new(),
                completion: running_shield,
            },
        );
        let _running_run = fx.admit_run(&w_running, 112).await;
        fx.watch_worker(&w_running, None).await;

        // Wait for the initial start_baka_wake pass (triggered by open_baka) to settle and park idle.
        tokio::time::sleep(Duration::from_millis(600)).await;

        // Archive w_idle (emits CommitTopic::Queue only, not BakaWatches/RunFinished/baka_changes).
        // Under idle 0-polling (even with an active non-terminal busy worker), start_baka_wake
        // must NOT sweep w_idle over POLL + 600ms.
        fx.store
            .set_session_archived::<StoredSessionConfiguration>(&w_idle, true, 120)
            .await
            .expect("archive idle worker");
        tokio::time::sleep(POLL + Duration::from_millis(600)).await;
        assert!(
            fx.owner.baka.has_watch(&w_idle).await.expect("has_watch"),
            "start_baka_wake must not poll when idle or while a worker run is still non-terminal"
        );

        // Terminal worker waiting on MessageCompletions must listen on CommitTopic::MessageCompletions
        // without arming POLL, then wake immediately when the completion settles.
        let idle_comp_run = fx.complete_run(&w_idle_comp, 121).await;
        fx.watch_worker(&w_idle_comp, Some(idle_comp_run)).await;
        let comp_shield =
            futures_util::FutureExt::shared(Box::pin(futures_util::future::pending::<
                maka_plugin_core::operation::OperationCleanup,
            >())
                as futures_util::future::BoxFuture<
                    'static,
                    maka_plugin_core::operation::OperationCleanup,
                >);
        fx.owner.runs.lock().await.preparing.insert(
            w_comp_wait.clone(),
            crate::owner::PreparingRun {
                run: RunId::new(),
                client_mcp: None,
                cancellation: CancellationToken::new(),
                completion: comp_shield,
            },
        );
        let comp_wait_run = fx.admit_run(&w_comp_wait, 123).await;
        // Register a valid CompletionRequest for a Held queued message on w_comp_wait so
        // start_completion_notifications keeps the completion live until this test settles it.
        let baka_resolved = fx.owner.session(&baka_id).await.expect("resolve baka");
        let baka_view = fx
            .owner
            .durable
            .frontier(baka_run)
            .await
            .expect("baka view");
        let held_input = ContentBlob::json(&RunInput::Message {
            content: "held followup".to_owned().into(),
            request_fingerprint: None,
            source_messages: vec![],
        })
        .expect("held input");
        let held_ref = held_input.reference().clone();
        let held_msg_input: maka_agent_facts::input::MessageInput =
            "held followup".to_owned().into();
        let held_source = ContentBlob::json(&maka_agent_facts::message::RootSourceMessage {
            message: maka_agent_facts::input::DeliveredMessage {
                message_id: "m_wait".into(),
                origin: Some(MessageOrigin::Session {
                    execution: ExecutionIdentity {
                        session_id: baka_id.clone(),
                        turn_id: baka_view.spec.turn_id.clone(),
                        run_id: baka_run,
                    },
                    hop_count: None,
                }),
                submitted_content_digest: held_msg_input.content_digest().expect("digest"),
                content: held_msg_input.clone(),
            },
            unprepared_content: held_msg_input,
            submitted_placement: maka_agent_facts::message::Placement::NextTurn,
            disposition: maka_agent_facts::message::MessageDisposition::Followup,
            submitted_intent: None,
            from_channel: false,
        })
        .expect("held source");
        let mut held_spec = fx
            .owner
            .durable
            .frontier(comp_wait_run)
            .await
            .expect("comp view")
            .spec;
        held_spec.trigger = Trigger::Message {
            message_id: "m_wait".into(),
        };
        let queue_rev = fx
            .owner
            .durable
            .queue()
            .revision(w_comp_wait.clone())
            .await
            .expect("queue rev");
        fx.owner
            .durable
            .queue()
            .execute(
                w_comp_wait.clone(),
                maka_agent_state::queue::QueueCommand {
                    id: maka_agent_facts::durable::FactId::new(),
                    at: UnixMillis(123),
                    expected_revision: queue_rev,
                    edit: maka_agent_state::queue::QueueEdit::Enqueue {
                        placement: maka_agent_state::queue::Placement::Held,
                        request: Box::new(maka_agent_state::queue::PreparedRequest {
                            id: RequestId("m_wait".into()),
                            message_id: "m_wait".into(),
                            enqueue_memory_epoch: None,
                            source: held_source.reference().clone(),
                            resources: held_ref,
                            spec: held_spec,
                            required_tools: Default::default(),
                        }),
                    },
                },
                vec![held_input, held_source],
            )
            .await
            .expect("enqueue held message");
        fx.store
            .register_message_completion(
                &fx.owner.prefix,
                &w_comp_wait,
                "m_wait",
                &baka_id,
                json!({
                    "source": {
                        "sessionId": baka_id,
                        "turnId": baka_view.spec.turn_id,
                        "runId": baka_run,
                    },
                    "model": {
                        "connectionId": fx.connection_id,
                        "modelId": TEST_MODEL,
                    },
                    "workspace": baka_resolved.configuration.workspace,
                    "binding": baka_resolved.configuration.binding,
                }),
            )
            .await
            .expect("register pending completion");
        fx.watch_worker(&w_comp_wait, None).await;
        fx.finish_run(comp_wait_run, Terminal::Completed, 124).await;
        fx.owner.runs.lock().await.preparing.remove(&w_comp_wait);
        // Let the RunFinished pass observe awaiting_completions=true and park without POLL.
        tokio::time::sleep(Duration::from_millis(500)).await;
        fx.store
            .set_session_archived::<StoredSessionConfiguration>(&w_idle_comp, true, 125)
            .await
            .expect("archive idle_comp worker");
        tokio::time::sleep(POLL + Duration::from_millis(600)).await;
        assert!(
            fx.owner
                .baka
                .has_watch(&w_idle_comp)
                .await
                .expect("has_watch idle_comp"),
            "awaiting CommitTopic::MessageCompletions must not arm 2s POLL"
        );
        let comp_entries = fx
            .store
            .message_completions_for_recipient(&fx.owner.prefix, &w_comp_wait, &baka_id, None)
            .await
            .expect("scan w_comp_wait completions")
            .entries;
        let comp_wake_start = std::time::Instant::now();
        for entry in comp_entries {
            fx.store
                .settle_message_completion(&fx.owner.prefix, &entry.key, None)
                .await
                .expect("settle w_comp_wait completion");
        }
        let comp_wait_identity = RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{w_comp_wait}/{comp_wait_run}").as_bytes(),
            ))[..32]
                .to_owned(),
        );
        tokio::time::timeout(Duration::from_millis(1200), async {
            loop {
                if fx
                    .owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), comp_wait_identity.clone())
                    .await
                    .expect("queue entry comp_wait")
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("settling MessageCompletions must wake start_baka_wake immediately");
        assert!(
            comp_wake_start.elapsed() < POLL,
            "completion-settled wake took {:?}, expected < {POLL:?}",
            comp_wake_start.elapsed()
        );
        assert!(
            !fx.owner
                .baka
                .has_watch(&w_idle_comp)
                .await
                .expect("has_watch idle_comp after wake")
        );

        let wake_start = std::time::Instant::now();
        let event_run = fx.complete_run(&w_event, 129).await;
        let event_identity = RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{w_event}/{event_run}").as_bytes(),
            ))[..32]
                .to_owned(),
        );
        tokio::time::timeout(Duration::from_millis(1200), async {
            loop {
                if fx
                    .owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), event_identity.clone())
                    .await
                    .expect("queue entry")
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("RunFinished must wake start_baka_wake immediately without waiting for POLL");
        assert!(
            wake_start.elapsed() < POLL,
            "event-driven wake took {:?}, expected < {POLL:?}",
            wake_start.elapsed()
        );
        assert!(
            !fx.owner.baka.has_watch(&w_idle).await.expect("has_watch"),
            "event-triggered pass must retire archived w_idle watch"
        );

        // Simulate in-memory busy race: worker commits RunFinished while still busy in owner.runs.
        let completion = futures_util::FutureExt::shared(Box::pin(futures_util::future::pending::<
            maka_plugin_core::operation::OperationCleanup,
        >())
            as futures_util::future::BoxFuture<
                'static,
                maka_plugin_core::operation::OperationCleanup,
            >);
        fx.owner.runs.lock().await.preparing.insert(
            w_busy.clone(),
            crate::owner::PreparingRun {
                run: RunId::new(),
                client_mcp: None,
                cancellation: CancellationToken::new(),
                completion,
            },
        );
        fx.watch_worker(&w_busy, None).await;
        let busy_run = fx.admit_run(&w_busy, 140).await;
        fx.finish_run(busy_run, Terminal::Completed, 141).await;
        // Let the RunFinished-triggered pass observe busy(&w_busy) == true and arm POLL retry.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let busy_identity = RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{w_busy}/{busy_run}").as_bytes(),
            ))[..32]
                .to_owned(),
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), busy_identity.clone())
                .await
                .expect("queue entry")
                .is_none(),
            "busy worker must defer notification until busy clears"
        );

        // Release in-memory busy marker with NO further DB commits; POLL retry must deliver.
        fx.owner.runs.lock().await.preparing.remove(&w_busy);
        tokio::time::timeout(POLL + Duration::from_secs(2), async {
            loop {
                if fx
                    .owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), busy_identity.clone())
                    .await
                    .expect("queue entry")
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("armed POLL retry must deliver notification after busy clears");

        fx.owner.runs.lock().await.preparing.remove(&w_running);
        fx.close().await;
    }

    async fn chats(fx: &WakeFixture, baka: &str) -> Vec<String> {
        let input = serde_json::from_value(json!({
            "kind":"agent", "filter":"all", "rootsOnly":true, "position":{"kind":"start"}
        }))
        .unwrap();
        let page = crate::service::catalog_page_for_tool(
            &fx.owner,
            &input,
            false,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        let mut titles = Vec::new();
        for row in page.sessions {
            if row.id == baka {
                continue;
            }
            assert_eq!(row.parent_session_id.as_deref(), Some(baka));
            assert_eq!(row.baka_chat, Some(true));
            titles.push(row.title);
        }
        titles.sort();
        titles
    }

    #[tokio::test]
    async fn baka_chats_follow_takeover_handback_and_detach_across_reopen() {
        let mut fx = WakeFixture::open().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("worker");
        let adopted = fx.session_id("adopted");
        let running = fx.session_id("running");
        for (id, title) in [
            (&fx.session_id("legacy"), "Review #123"),
            (&running, "Watch PRs"),
            (&worker, "Release"),
            (&adopted, "Docs"),
        ] {
            fx.create_worker_from(&baka, id, title, Some(&baka)).await;
        }
        fx.admit_run(&running, 100).await;
        fx.watch_worker(&worker, None).await;
        let change = "changeBakaWorkItem";
        fx.mutate(change, json!({"kind":"adopt","sessionId":adopted}))
            .await;
        assert_eq!(chats(&fx, &baka).await, ["Docs"]);
        fx.mutate(
            change,
            json!({"kind":"set_mode","id":worker,"mode":"direct"}),
        )
        .await;
        assert_eq!(chats(&fx, &baka).await, ["Docs", "Release"]);
        fx.mutate(
            change,
            json!({"kind":"set_mode","id":worker,"mode":"delegated"}),
        )
        .await;
        assert_eq!(chats(&fx, &baka).await, ["Docs"]);
        fx.mutate(change, json!({"kind":"detach_item","id":worker}))
            .await;
        fx.mutate(change, json!({"kind":"detach","sessionId":adopted}))
            .await;
        assert_eq!(chats(&fx, &baka).await, ["Docs", "Release"]);
        fx.reopen_owner(true).await;
        assert_eq!(chats(&fx, &baka).await, ["Docs", "Release"]);
        fx.close().await;
    }

    #[tokio::test]
    async fn archived_baka_workers_keep_only_user_chats_after_wake_and_restore() {
        let fx = WakeFixture::open().await;
        fx.owner.stop_baka_wake().await;
        let baka = fx.open_baka().await;
        let direct = fx.session_id("direct");
        let adopted = fx.session_id("adopted");
        let delegated = fx.session_id("delegated");
        let workers = [&direct, &adopted, &delegated];
        for (id, title) in workers.into_iter().zip(["Release", "Docs", "Review"]) {
            fx.create_worker_from(&baka, id, title, Some(&baka)).await;
        }
        fx.watch_worker(&direct, None).await;
        fx.watch_worker(&delegated, None).await;
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"set_mode","id":direct,"mode":"direct"}),
        )
        .await;
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":adopted}),
        )
        .await;
        assert_eq!(chats(&fx, &baka).await, ["Docs", "Release"]);
        for worker in workers {
            fx.store
                .set_session_archived::<Value>(worker, true, now())
                .await
                .unwrap();
        }
        fx.owner.wake_baka_pass().await.unwrap();
        for worker in workers {
            assert!(!fx.owner.baka.has_watch(worker).await.unwrap());
            fx.store
                .set_session_archived::<Value>(worker, false, now())
                .await
                .unwrap();
        }
        assert!(fx.owner.baka_work_items().await.unwrap().items.is_empty());
        assert_eq!(chats(&fx, &baka).await, ["Docs", "Release"]);
        fx.close().await;
    }

    #[tokio::test]
    async fn wake_discards_candidates_after_direct_detach_or_watch_revision_change() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let root_run = fx.admit_run(&baka, 100).await;
        fx.establish_question(&baka, root_run, "manager_question")
            .await;
        let completed = fx.session_id("completed");
        let failed = fx.session_id("failed");
        let detached = fx.session_id("detached");
        let direct = fx.session_id("direct");
        let restored = fx.session_id("restored");
        for worker in [&completed, &failed, &detached, &direct, &restored] {
            fx.create_worker_from(&baka, worker, "Worker", Some(&baka))
                .await;
            fx.watch_worker(worker, None).await;
        }
        let finished = fx.complete_run(&completed, 200).await;
        let pending = fx.admit_run(&detached, 202).await;
        fx.establish_question(&detached, pending, "detached_question")
            .await;
        let blocked = fx.admit_run(&direct, 203).await;
        fx.establish_question(&direct, blocked, "direct_question")
            .await;
        let restored_run = fx.complete_run(&restored, 204).await;

        let failure = {
            let _runs = fx.owner.runs.state().await;
            let run = fx.admit_run(&failed, 206).await;
            fx.finish_run(run, Terminal::Failed, 207).await;
            run
        };
        let candidates = fx.owner.baka_wake_candidates().await.unwrap().unwrap();
        let change = "changeBakaWorkItem";
        for worker in [&completed, &failed, &direct, &restored] {
            fx.mutate(
                change,
                json!({"kind":"set_mode","id":worker,"mode":"direct"}),
            )
            .await;
        }
        fx.mutate(change, json!({"kind":"detach","sessionId":detached}))
            .await;
        fx.mutate(
            change,
            json!({"kind":"set_mode","id":restored,"mode":"delegated"}),
        )
        .await;

        let queue = fx.owner.durable.queue();
        let before = queue.revision(baka.clone()).await.unwrap();
        let outcome = fx
            .owner
            .deliver_baka_wakes(candidates, crate::owner::decisions::EffortPass::None)
            .await
            .unwrap();
        assert_eq!(outcome, WakePassOutcome::default());
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), before);

        fx.owner.wake_baka_pass().await.unwrap();
        let attention = RequestId(crate::owner::completions::interaction_attention_identity(
            &direct,
            blocked,
            "direct_question",
        ));
        let handed_back = wake_request_id(&restored, restored_run);
        let suppressed = wake_request_id(&completed, finished);
        let failure = wake_request_id(&failed, failure);
        for id in [attention.clone(), failure.clone(), suppressed, handed_back] {
            assert!(queue.entry(baka.clone(), id).await.unwrap().is_none());
        }
        assert!(!fx.owner.baka.has_watch(&detached).await.unwrap());

        for worker in [&direct, &failed] {
            fx.mutate(
                change,
                json!({"kind":"set_mode","id":worker,"mode":"delegated"}),
            )
            .await;
        }
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(
            queue
                .entry(baka.clone(), attention)
                .await
                .unwrap()
                .is_some()
        );
        assert!(queue.entry(baka.clone(), failure).await.unwrap().is_none());
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_or_cancelled_baka_does_not_settle_delivered_worker_results() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        for (at, terminal) in [(100, Terminal::Failed), (200, Terminal::Cancelled)] {
            let worker = fx.session_id("worker");
            fx.create_worker_from(&baka, &worker, "Release", Some(&baka))
                .await;
            fx.watch_worker(&worker, None).await;
            let run = fx.admit_run(&worker, at).await;
            fx.finish_run(run, Terminal::Completed, at + 1).await;
            let request = wake_request_id(&worker, run).0;
            let recipient = fx
                .admit_queued_message(&baka, &request, &format!("m_{request}"), at + 2)
                .await;
            fx.owner
                .baka
                .mark_completion(&worker, run, true, Some(Terminal::Completed))
                .await
                .unwrap();
            fx.finish_run(recipient, terminal, at + 3).await;
            fx.owner.wake_baka_pass().await.unwrap();
            let tasks = fx.owner.baka_work_items().await.unwrap();
            assert!(
                tasks
                    .items
                    .iter()
                    .any(|item| item.members[0].session_id == worker)
            );
            for item in tasks.items {
                assert_eq!(item.bucket, WorkBucket::InProgress);
                assert!(!item.members[0].archived);
            }
        }
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn local_delivery_waits_for_the_previous_review_even_when_completions_arrive_reversed() {
        check_previous_local_review(Terminal::Completed).await;
    }

    #[tokio::test]
    async fn failed_older_local_review_uses_the_remaining_wake_identity_once() {
        check_previous_local_review(Terminal::Failed).await;
    }

    async fn check_previous_local_review(result: Terminal) {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("older_review");
        fx.create_worker_from(&baka, &worker, "review", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let ordered = fx.owner.runs.ordered(&baka).await;
        let runs = fx.owner.runs.state().await;
        let review = fx.admit_run(&worker, 100).await;
        fx.finish_run(review, Terminal::Failed, 101).await;
        let latest = fx.admit_run(&worker, 102).await;
        fx.finish_run(latest, Terminal::Completed, 103).await;
        let id = crate::owner::completions::finished_run_identity(&worker, review);
        let reader = fx
            .admit_queued_message(&baka, &id, &format!("m_{id}"), 104)
            .await;
        drop(runs);
        let message_id = delivery::delivery_id(&worker, latest);
        fx.owner
            .baka
            .storage
            .batch(vec![
                Baka::mutation(
                    call_key(&baka, &message_id),
                    None,
                    &Call {
                        message_id,
                        first: 1,
                        count: 1,
                        fingerprint: "published".into(),
                        proactive: false,
                    },
                )
                .unwrap(),
            ])
            .await
            .unwrap();
        fx.owner
            .baka
            .mark_completion(&worker, latest, true, None)
            .await
            .unwrap();
        fx.owner
            .baka
            .mark_completion(&worker, review, false, Some(Terminal::Failed))
            .await
            .unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        let bucket = async || {
            fx.owner
                .baka_work_items()
                .await
                .unwrap()
                .items
                .remove(0)
                .bucket
        };
        assert_eq!(bucket().await, WorkBucket::InProgress);
        fx.finish_run(reader, result.clone(), 105).await;
        if result == Terminal::Failed {
            let active = fx.admit_run(&baka, 106).await;
            drop(ordered);
            fx.owner.wake_baka_pass().await.unwrap();
            let queue = fx.owner.durable.queue();
            let retry = wake_request_id(&worker, review);
            let entry = queue
                .entry(baka.clone(), retry.clone())
                .await
                .unwrap()
                .unwrap();
            let revision = queue.revision(baka.clone()).await.unwrap();
            fx.owner.wake_baka_pass().await.unwrap();
            assert_eq!(queue.revision(baka.clone()).await.unwrap(), revision);
            let _ordered = fx.owner.runs.ordered(&baka).await;
            fx.finish_run(active, Terminal::Completed, 107).await;
            let accepted = fx
                .owner
                .durable
                .admit(
                    Admission::new(entry.request.spec, UnixMillis(108), vec![]).with_queue(
                        maka_agent_state::queue::Consume {
                            session: baka.clone(),
                            requests: vec![retry],
                            expected_revision: revision,
                        },
                    ),
                )
                .await
                .unwrap()
                .facts[0]
                .run;
            fx.finish_run(accepted, Terminal::Completed, 109).await;
        } else {
            drop(ordered);
        }
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(bucket().await, WorkBucket::Done);
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_older_remote_review_requeues_once_and_settles_after_success() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let member = maka_agent_api::contract::WorkMemberRef {
            root_id: "a".repeat(64),
            session_id: fx.session_id("remote"),
        };
        let worker = member.qualified_id();
        let binding = Uuid::new_v4();
        fx.owner
            .begin_remote_creation(&baka, &member.root_id, binding, WorkMode::Delegated)
            .await
            .unwrap();
        fx.owner
            .register_remote_creation(
                &baka,
                binding,
                maka_agent_api::contract::cross_root::WorkSnapshot {
                    member: WorkMember {
                        root_id: member.root_id,
                        session_id: member.session_id,
                        title: "Remote build".into(),
                        adopted: false,
                        archived: false,
                        working: false,
                        waiting: false,
                        failed: false,
                        preview: None,
                        updated_at: now(),
                    },
                    output_sequence: 0,
                    run: None,
                    terminal: None,
                    summary: None,
                    interaction: None,
                },
            )
            .await
            .unwrap();
        let key = watch_key(&worker);
        let review = RunId::new();
        let latest = RunId::new();
        let wake = wake_request_id(&worker, review);
        let runs = fx.owner.runs.state().await;
        let reader = fx
            .admit_queued_message(&baka, &wake.0, &format!("m_{}", wake.0), 100)
            .await;
        fx.finish_run(reader, Terminal::Failed, 101).await;
        drop(runs);
        let (rev, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let mut watch = watch.unwrap();
        let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
        snapshot.run = Some(latest);
        snapshot.terminal = Some(Terminal::Completed);
        watch.notified = Some(latest);
        watch.report = Report::Pending;
        watch.reviews.push((review, Terminal::Failed));
        fx.owner
            .baka
            .mark_notified(&worker, rev, watch, review)
            .await
            .unwrap();
        let message_id = delivery::delivery_id(&worker, latest);
        fx.owner
            .baka
            .storage
            .batch(vec![
                Baka::mutation(
                    call_key(&baka, &message_id),
                    None,
                    &Call {
                        message_id,
                        first: 1,
                        count: 1,
                        fingerprint: "published".into(),
                        proactive: false,
                    },
                )
                .unwrap(),
            ])
            .await
            .unwrap();
        let queue = fx.owner.durable.queue();
        let active = fx.admit_run(&baka, 103).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let retry = RequestId(crate::owner::completions::finished_run_identity(
            &worker, review,
        ));
        let entry = queue
            .entry(baka.clone(), retry.clone())
            .await
            .unwrap()
            .unwrap();
        let revision = queue.revision(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), revision);
        let _ordered = fx.owner.runs.ordered(&baka).await;
        fx.finish_run(active, Terminal::Completed, 109).await;
        let accepted = fx
            .owner
            .durable
            .admit(
                Admission::new(entry.request.spec, UnixMillis(110), vec![]).with_queue(
                    maka_agent_state::queue::Consume {
                        session: baka.clone(),
                        requests: vec![retry],
                        expected_revision: revision,
                    },
                ),
            )
            .await
            .unwrap()
            .facts[0]
            .run;
        fx.finish_run(accepted, Terminal::Completed, 111).await;
        drop(_ordered);
        fx.owner.wake_baka_pass().await.unwrap();
        let (_, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let watch = watch.unwrap();
        assert!(watch.reviewing.is_empty());
        assert!(watch.report == Report::Idle);
        assert_eq!(watch.notified, Some(latest));
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn remote_watch_reports_pending_and_terminal_snapshots_once_only_while_delegated() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let root_run = fx.admit_run(&baka, 100).await;
        fx.establish_question(&baka, root_run, "manager_question")
            .await;
        let member = maka_agent_api::contract::WorkMemberRef {
            root_id: "a".repeat(64),
            session_id: fx.session_id("remote"),
        };
        let worker = member.qualified_id();
        let binding = Uuid::new_v4();
        fx.owner
            .begin_remote_creation(&baka, &member.root_id, binding, WorkMode::Delegated)
            .await
            .unwrap();
        fx.owner
            .register_remote_creation(
                &baka,
                binding,
                maka_agent_api::contract::cross_root::WorkSnapshot {
                    member: WorkMember {
                        root_id: member.root_id,
                        session_id: member.session_id,
                        title: "Remote build".into(),
                        adopted: false,
                        archived: false,
                        working: false,
                        waiting: false,
                        failed: false,
                        preview: None,
                        updated_at: now(),
                    },
                    output_sequence: 0,
                    run: None,
                    terminal: None,
                    summary: None,
                    interaction: None,
                },
            )
            .await
            .unwrap();
        let key = watch_key(&worker);
        let run = RunId::new();
        let (rev, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let mut watch = watch.unwrap();
        let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
        snapshot.run = Some(run);
        snapshot.interaction = Some(
            maka_agent_api::contract::cross_root::WorkInteraction::Parallel(vec![
                "confirm_build".into(),
                "confirm_deploy".into(),
            ]),
        );
        snapshot.member.working = true;
        snapshot.member.waiting = true;
        let storage = &fx.owner.baka.storage;
        storage
            .batch(vec![Baka::mutation(key.clone(), rev, &watch).unwrap()])
            .await
            .unwrap();
        let stale = fx.owner.baka_wake_candidates().await.unwrap().unwrap();
        let change = "changeBakaWorkItem";
        fx.mutate(
            change,
            json!({"kind":"set_mode","id":worker,"mode":"direct"}),
        )
        .await;
        let queue = fx.owner.durable.queue();
        let before = queue.revision(baka.clone()).await.unwrap();
        fx.owner
            .deliver_baka_wakes(stale, crate::owner::decisions::EffortPass::None)
            .await
            .unwrap();
        assert_eq!(
            fx.owner.wake_baka_pass().await.unwrap(),
            WakePassOutcome::default()
        );
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), before);

        fx.mutate(
            change,
            json!({"kind":"set_mode","id":worker,"mode":"delegated"}),
        )
        .await;
        let attention = RequestId(crate::owner::completions::interaction_attention_identity(
            &worker,
            run,
            "confirm_build",
        ));
        let finished = wake_request_id(&worker, run);
        let assert_wake = async |id: RequestId, expected: &str| {
            assert_eq!(
                fx.owner.wake_baka_pass().await.unwrap(),
                WakePassOutcome::default()
            );
            let queued = queue
                .entry(baka.clone(), id.clone())
                .await
                .unwrap()
                .unwrap();
            let body = queue
                .content(baka.clone(), id, queued.request.source)
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains(&worker) && body.contains(expected), "{body}");
            assert!(!body.contains("maka://session/maka://"), "{body}");
            let revision = queue.revision(baka.clone()).await.unwrap();
            assert_eq!(
                fx.owner.wake_baka_pass().await.unwrap(),
                WakePassOutcome::default()
            );
            assert_eq!(queue.revision(baka.clone()).await.unwrap(), revision);
        };
        assert_wake(attention, "confirm_build").await;
        assert_wake(
            RequestId(crate::owner::completions::interaction_attention_identity(
                &worker,
                run,
                "confirm_deploy",
            )),
            "confirm_deploy",
        )
        .await;
        assert!(
            queue
                .entry(baka.clone(), finished.clone())
                .await
                .unwrap()
                .is_none()
        );
        let (rev, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let mut watch = watch.unwrap();
        let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
        snapshot.interaction = None;
        snapshot.terminal = Some(Terminal::Failed);
        snapshot.summary = Some("build failed on remote".into());
        snapshot.output_sequence = 1;
        snapshot.member.working = false;
        snapshot.member.waiting = false;
        snapshot.member.failed = true;
        storage
            .batch(vec![Baka::mutation(key.clone(), rev, &watch).unwrap()])
            .await
            .unwrap();
        assert_wake(finished, "build failed on remote").await;
        let (rev, stored) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let mut watch = stored.unwrap();
        assert_eq!(watch.notified, Some(run));

        // Recovery can include a failure and a newer published result in one version.
        let missed = RunId::new();
        let published = RunId::new();
        let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
        snapshot.run = Some(published);
        snapshot.terminal = Some(Terminal::Completed);
        snapshot.member.failed = false;
        snapshot.summary = None;
        watch.notified = Some(published);
        watch.report = Report::Pending;
        watch.reviews.push((missed, Terminal::Failed));
        let message_id = delivery::delivery_id(&worker, published);
        storage
            .batch(vec![
                Baka::mutation(key.clone(), rev, &watch).unwrap(),
                Baka::mutation(
                    call_key(&baka, &message_id),
                    None,
                    &Call {
                        message_id,
                        first: 1,
                        count: 1,
                        fingerprint: "published".into(),
                        proactive: false,
                    },
                )
                .unwrap(),
            ])
            .await
            .unwrap();
        assert_wake(wake_request_id(&worker, missed), &missed.to_string()).await;
        assert!(
            queue
                .entry(baka.clone(), wake_request_id(&worker, published))
                .await
                .unwrap()
                .is_none()
        );
        let (_, stored) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let stored = stored.unwrap();
        assert_eq!(stored.notified, Some(published));
        assert!(stored.reviews.is_empty());
        assert_eq!(stored.reviewing.get(&missed), Some(&Terminal::Failed));
        fx.owner.wake_baka_pass().await.unwrap();
        let items = fx.owner.baka_work_items().await.unwrap();
        assert!(
            items
                .items
                .iter()
                .any(|item| item.id == worker && item.bucket == WorkBucket::InProgress)
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn wake_baka_pass_notifies_pending_interaction_once_and_skips_answered() {
        let mut fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_id = fx.open_baka().await;
        fx.complete_run(&baka_id, 100).await;

        let pending = fx.session_id("w_pending");
        let answered = fx.session_id("w_answered");
        fx.create_worker_from(&baka_id, &pending, "Pending", Some(&baka_id))
            .await;
        fx.create_worker_from(&baka_id, &answered, "Answered", Some(&baka_id))
            .await;
        let pending_run = fx.admit_run(&pending, 200).await;
        let answered_run = fx.admit_run(&answered, 201).await;
        fx.watch_worker(&pending, None).await;
        fx.watch_worker(&answered, None).await;
        fx.establish_question(&pending, pending_run, "req_pending")
            .await;
        fx.establish_question(&answered, answered_run, "req_answered")
            .await;
        fx.answer_question(&answered, "req_answered").await;

        let outcome = fx.owner.wake_baka_pass().await.expect("wake pass");
        assert_eq!(outcome, WakePassOutcome::default());
        let identity = RequestId(crate::owner::completions::interaction_attention_identity(
            &pending,
            pending_run,
            "req_pending",
        ));
        let queued = fx
            .owner
            .durable
            .queue()
            .entry(baka_id.clone(), identity.clone())
            .await
            .expect("queue")
            .expect("pending interaction must wake the Baka");
        let body = fx
            .owner
            .durable
            .queue()
            .content(
                baka_id.clone(),
                identity.clone(),
                queued.request.source.clone(),
            )
            .await
            .expect("notification content");
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("SessionRespond"), "{body}");
        assert!(body.contains("req_pending"), "{body}");
        assert!(body.contains("baka_worker"), "{body}");
        let answered_identity =
            RequestId(crate::owner::completions::interaction_attention_identity(
                &answered,
                answered_run,
                "req_answered",
            ));
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), answered_identity)
                .await
                .expect("queue")
                .is_none(),
            "answered interaction must not notify the Baka"
        );

        let enqueued_at = fx
            .owner
            .durable
            .queue()
            .entry_enqueued_at(baka_id.clone(), identity.clone())
            .await
            .expect("enqueued_at")
            .expect("queued interaction notice");
        let revision = fx
            .owner
            .durable
            .queue()
            .read(baka_id.clone())
            .await
            .expect("read queue")
            .revision;
        let outcome = fx.owner.wake_baka_pass().await.expect("second wake pass");
        assert_eq!(outcome, WakePassOutcome::default());
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .read(baka_id.clone())
                .await
                .expect("read queue")
                .revision,
            revision,
            "the same pending interaction must not enqueue a second notice"
        );
        assert!(fx.owner.baka.has_watch(&pending).await.unwrap());
        assert!(fx.owner.baka.has_watch(&answered).await.unwrap());

        drop(gate);
        fx.reopen_owner(false).await;
        let gate = fx.owner.producer_gate.lock().await;
        fx.owner
            .baka
            .load()
            .await
            .expect("reload baka after restart");
        let outcome = fx
            .owner
            .wake_baka_pass()
            .await
            .expect("wake pass after restart");
        assert_eq!(outcome, WakePassOutcome::default());
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .entry_enqueued_at(baka_id.clone(), identity.clone())
                .await
                .expect("enqueued_at after restart"),
            Some(enqueued_at),
            "durable queue entry must prevent a repeat notice after restart"
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn wake_baka_pass_notifies_all_parallel_pending_interactions_once() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_id = fx.open_baka().await;
        fx.complete_run(&baka_id, 100).await;
        let worker = fx.session_id("w_parallel");
        fx.create_worker_from(&baka_id, &worker, "Parallel", Some(&baka_id))
            .await;
        let run = fx.admit_run(&worker, 200).await;
        fx.watch_worker(&worker, None).await;
        fx.establish_question(&worker, run, "req_a").await;
        fx.establish_question(&worker, run, "req_b").await;

        let outcome = fx.owner.wake_baka_pass().await.expect("wake pass");
        assert_eq!(outcome, WakePassOutcome::default());
        for request in ["req_a", "req_b"] {
            let identity = RequestId(crate::owner::completions::interaction_attention_identity(
                &worker, run, request,
            ));
            let queued = fx
                .owner
                .durable
                .queue()
                .entry(baka_id.clone(), identity.clone())
                .await
                .expect("queue")
                .unwrap_or_else(|| {
                    panic!("{request} must notify the Baka while the other stays pending")
                });
            let body = fx
                .owner
                .durable
                .queue()
                .content(baka_id.clone(), identity, queued.request.source.clone())
                .await
                .expect("notification content");
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains(request), "{body}");
        }
        let revision = fx
            .owner
            .durable
            .queue()
            .read(baka_id.clone())
            .await
            .expect("read queue")
            .revision;
        fx.answer_question(&worker, "req_a").await;
        let outcome = fx.owner.wake_baka_pass().await.expect("second wake pass");
        assert_eq!(outcome, WakePassOutcome::default());
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .read(baka_id.clone())
                .await
                .expect("read queue")
                .revision,
            revision,
            "each parallel pending interaction must notify exactly once"
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn interaction_completion_watch_keeps_steering_for_matching_run() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_id = fx.open_baka().await;
        let baka_run = fx.admit_run(&baka_id, 100).await;
        let worker = fx.session_id("w_steer");
        fx.create_worker_from(&baka_id, &worker, "Steered", Some(&baka_id))
            .await;
        let run = fx
            .admit_queued_message(&worker, "req_queued", "msg_watch", 200)
            .await;
        fx.watch_worker(&worker, None).await;
        fx.establish_question(&worker, run, "req_watch_a").await;
        fx.establish_question(&worker, run, "req_watch_b").await;

        let baka_resolved = fx.owner.session(&baka_id).await.expect("resolve baka");
        let baka_view = fx
            .owner
            .durable
            .frontier(baka_run)
            .await
            .expect("baka view");
        fx.store
            .register_message_completion(
                &fx.owner.prefix,
                &worker,
                "msg_watch",
                &baka_id,
                json!({
                    "source": {
                        "sessionId": baka_id,
                        "turnId": baka_view.spec.turn_id,
                        "runId": baka_run,
                    },
                    "model": {
                        "connectionId": fx.connection_id,
                        "modelId": TEST_MODEL,
                    },
                    "workspace": baka_resolved.configuration.workspace,
                    "binding": baka_resolved.configuration.binding,
                }),
            )
            .await
            .expect("register completion");
        let identities: Vec<RequestId> = ["req_watch_a", "req_watch_b"]
            .into_iter()
            .map(|request| {
                RequestId(crate::owner::completions::interaction_attention_identity(
                    &worker, run, request,
                ))
            })
            .collect();

        let outcome = fx.owner.wake_baka_pass().await.expect("wake pass");
        assert_eq!(
            outcome,
            WakePassOutcome {
                awaiting_completions: true,
                needs_poll_retry: false,
            },
            "matching completion watch must own all pending interactions for its run"
        );
        for identity in &identities {
            assert!(
                fx.owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), identity.clone())
                    .await
                    .expect("queue")
                    .is_none(),
                "Baka wake must not preempt a matching completion watch with a deferred copy"
            );
        }

        fx.owner
            .deliver_completions_at(1_001)
            .await
            .expect("deliver completions");
        for identity in &identities {
            let queued = fx
                .owner
                .durable
                .queue()
                .entry(baka_id.clone(), identity.clone())
                .await
                .expect("queue")
                .expect("completion watch must enqueue every parallel attention");
            assert_eq!(
                queued.placement,
                maka_agent_state::queue::Placement::Completion { caller: baka_run },
                "an active Baka turn must receive every parallel attention as live steering"
            );
        }
        let revision = fx
            .owner
            .durable
            .queue()
            .read(baka_id.clone())
            .await
            .expect("read queue")
            .revision;
        let outcome = fx.owner.wake_baka_pass().await.expect("second wake pass");
        assert_eq!(outcome, WakePassOutcome::default());
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .read(baka_id.clone())
                .await
                .expect("read queue")
                .revision,
            revision,
            "the delivered interactions must not be enqueued twice"
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn unrelated_completion_watch_does_not_defer_another_runs_interaction() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_id = fx.open_baka().await;
        fx.complete_run(&baka_id, 100).await;
        let worker = fx.session_id("w_unrelated");
        fx.create_worker_from(&baka_id, &worker, "Earlier", Some(&baka_id))
            .await;
        {
            let _runs = fx.owner.runs.state().await;
            let earlier = fx
                .admit_queued_message(&worker, "req_earlier", "msg_earlier", 200)
                .await;
            fx.finish_run(earlier, Terminal::Completed, 201).await;
        }
        fx.store
            .register_message_completion(
                &fx.owner.prefix,
                &worker,
                "msg_earlier",
                &baka_id,
                json!({}),
            )
            .await
            .expect("register earlier completion");
        let current = fx
            .admit_queued_message(&worker, "req_current", "msg_current", 202)
            .await;
        fx.watch_worker(&worker, None).await;
        fx.establish_question(&worker, current, "req_live").await;

        let outcome = fx.owner.wake_baka_pass().await.expect("wake pass");
        assert_eq!(
            outcome,
            WakePassOutcome::default(),
            "a completion watch for an older run must not defer the current run"
        );
        let identity = RequestId(crate::owner::completions::interaction_attention_identity(
            &worker, current, "req_live",
        ));
        let queued = fx
            .owner
            .durable
            .queue()
            .entry(baka_id.clone(), identity)
            .await
            .expect("queue")
            .expect("unwatched current run must be notified by Baka wake");
        assert_eq!(
            queued.placement,
            maka_agent_state::queue::Placement::Followup,
            "only a matching run completion watch owns live steering"
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn room_worker_wake_stays_non_proactive_after_worker_starts_non_room_run() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_id = fx.open_baka().await;
        let worker = fx.session_id("w_room_then_normal");
        fx.create_worker_from(&baka_id, &worker, "Worker", Some(&baka_id))
            .await;
        let room_origin = || MessageOrigin::RoomSpace {
            room_id: "room".into(),
            space_id: "space".into(),
            seat_id: "seat".into(),
        };
        let room_run = fx
            .admit_run_with_origin(&worker, 200, Some(room_origin()))
            .await;
        let normal_run = fx.admit_run_with_origin(&worker, 201, None).await;
        let baka_wake_room = fx
            .admit_run_with_origin(
                &baka_id,
                300,
                Some(MessageOrigin::BakaWorker {
                    session_id: worker.clone(),
                    run_id: Some(room_run),
                }),
            )
            .await;
        assert!(
            !fx.owner
                .is_proactive_baka_run(baka_wake_room)
                .await
                .expect("proactive check"),
            "a delayed Room notice must stay non-proactive after the worker starts a normal run"
        );
        let baka_wake_normal = fx
            .admit_run_with_origin(
                &baka_id,
                301,
                Some(MessageOrigin::BakaWorker {
                    session_id: worker.clone(),
                    run_id: Some(normal_run),
                }),
            )
            .await;
        assert!(
            fx.owner
                .is_proactive_baka_run(baka_wake_normal)
                .await
                .expect("proactive check")
        );
        fx.admit_run_with_origin(&worker, 202, Some(room_origin()))
            .await;
        let baka_wake_still_normal = fx
            .admit_run_with_origin(
                &baka_id,
                302,
                Some(MessageOrigin::BakaWorker {
                    session_id: worker.clone(),
                    run_id: Some(normal_run),
                }),
            )
            .await;
        assert!(
            fx.owner
                .is_proactive_baka_run(baka_wake_still_normal)
                .await
                .expect("proactive check"),
            "a later Room run must not silence an earlier normal worker notice"
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn start_baka_wake_reports_pending_interaction_before_run_finishes() {
        let fx = WakeFixture::open().await;
        let baka_id = fx.open_baka().await;
        fx.complete_run(&baka_id, 100).await;
        let worker = fx.session_id("w_interaction_event");
        fx.create_worker_from(&baka_id, &worker, "Waiting", Some(&baka_id))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.admit_run(&worker, 200).await;
        tokio::time::sleep(Duration::from_millis(300)).await;

        let started = std::time::Instant::now();
        fx.establish_question(&worker, run, "req_event").await;
        let identity = RequestId(crate::owner::completions::interaction_attention_identity(
            &worker,
            run,
            "req_event",
        ));
        tokio::time::timeout(Duration::from_millis(1500), async {
            loop {
                if fx
                    .owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), identity.clone())
                    .await
                    .expect("queue entry")
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("pending interaction must wake start_baka_wake immediately");
        assert!(
            started.elapsed() < POLL,
            "interaction-triggered wake took {:?}, expected < {POLL:?}",
            started.elapsed()
        );
        let terminal_identity = RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{worker}/{run}").as_bytes(),
            ))[..32]
                .to_owned(),
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka_id.clone(), terminal_identity)
                .await
                .expect("queue entry")
                .is_none(),
            "an active run must not produce a terminal worker notification"
        );

        fx.close().await;
    }
    #[tokio::test]
    async fn steering_interrupt_handoff_settles_baka_work_item_after_successor_completes() {
        use maka_agent_facts::{
            durable::FactId,
            input::{DeliveredMessage, MessageInput},
            message::{
                MessageDisposition, Placement as MessagePlacement, RootSourceMessage,
                finished_run_identity,
            },
        };
        use maka_agent_state::queue::{
            Consume, Followup, Placement as QueuePlacement, PreparedEnqueue, PreparedRequest,
            QueueCommand, QueueEdit, RequestId,
        };

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("w_handoff_settle");
        fx.create_worker_from(&baka, &worker, "Steering Handoff", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let _ordered = fx.owner.runs.ordered(&baka).await;
        let (worker_run, successor_run) = {
            let _runs = fx.owner.runs.state().await;
            let worker_run = fx.admit_run(&worker, 100).await;
            fx.finish_run(worker_run, Terminal::Completed, 101).await;

            let report_id = finished_run_identity(&worker, worker_run);
            let first_baka_run = fx
                .admit_queued_message(&baka, &report_id, &format!("m_{report_id}"), 110)
                .await;
            fx.owner
                .baka
                .mark_completion(&worker, worker_run, true, Some(Terminal::Completed))
                .await
                .expect("mark completion");

            let first_view = fx
                .owner
                .durable
                .frontier(first_baka_run)
                .await
                .expect("first view");
            let mut handoff_spec = first_view.spec.clone();
            handoff_spec.turn_id = Uuid::new_v4().to_string();
            handoff_spec.trigger = Trigger::Message {
                message_id: "m_steering_handoff".into(),
            };
            let input = ContentBlob::json(&RunInput::Message {
                content: "interrupt baka".to_owned().into(),
                request_fingerprint: None,
                source_messages: vec![],
            })
            .expect("input");
            let reference = input.reference().clone();
            handoff_spec.input = reference.clone();
            handoff_spec.system_prompt = reference.clone();
            handoff_spec.tool_selection = reference.clone();
            if let BackendSpec::Model { descriptor, .. } = &mut handoff_spec.backend {
                *descriptor = reference.clone();
            }
            let msg: MessageInput = "interrupt baka".to_owned().into();
            let source = ContentBlob::json(&RootSourceMessage {
                message: DeliveredMessage {
                    message_id: "m_steering_handoff".into(),
                    origin: None,
                    submitted_content_digest: msg.content_digest().expect("digest"),
                    content: msg.clone(),
                },
                unprepared_content: msg,
                submitted_placement: MessagePlacement::NextTurn,
                disposition: MessageDisposition::Followup,
                submitted_intent: None,
                from_channel: false,
            })
            .expect("source");
            let rev = fx
                .owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev");
            fx.store
                .data_writer()
                .expect("writer")
                .write(PreparedEnqueue {
                    session: baka.clone(),
                    command: QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(120),
                        expected_revision: rev,
                        edit: QueueEdit::Enqueue {
                            request: Box::new(PreparedRequest {
                                id: RequestId("steering_handoff".into()),
                                message_id: "m_steering_handoff".into(),
                                enqueue_memory_epoch: None,
                                source: source.reference().clone(),
                                resources: reference,
                                spec: handoff_spec.clone(),
                                required_tools: Default::default(),
                            }),
                            placement: QueuePlacement::Followup,
                        },
                    },
                    contents: vec![input.clone(), source],
                    followup: Some(Followup::Interrupt {
                        run: first_baka_run,
                        stop: FactId::new(),
                    }),
                })
                .await
                .expect("interrupt enqueue");
            fx.finish_run(first_baka_run, Terminal::Cancelled, 121)
                .await;

            let rev_after = fx
                .owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev after");
            let successor_run = fx
                .owner
                .durable
                .admit(
                    maka_agent_state::Admission::new(handoff_spec, UnixMillis(122), vec![input])
                        .with_queue(Consume {
                            session: baka.clone(),
                            requests: vec![RequestId("steering_handoff".into())],
                            expected_revision: rev_after,
                        }),
                )
                .await
                .expect("admit successor")
                .facts[0]
                .run;
            (worker_run, successor_run)
        };
        let _ = worker_run;

        fx.owner.wake_baka_pass().await.expect("wake while running");
        let items = fx.owner.baka_work_items().await.expect("work items");
        let item = items
            .items
            .iter()
            .find(|item| item.members[0].session_id == worker)
            .expect("worker item");
        assert_eq!(item.bucket, WorkBucket::InProgress);

        fx.finish_run(successor_run, Terminal::Completed, 130).await;
        fx.owner.wake_baka_pass().await.expect("wake after settle");
        let items = fx.owner.baka_work_items().await.expect("work items");
        let item = items
            .items
            .iter()
            .find(|item| item.members[0].session_id == worker)
            .expect("worker item");
        assert_eq!(item.bucket, WorkBucket::Done);

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn non_baka_parent_stopped_by_steering_interrupt_receives_completion_as_followup() {
        use maka_agent_facts::{
            durable::FactId,
            input::{DeliveredMessage, MessageInput},
            message::{
                MessageDisposition, Placement as MessagePlacement, RootSourceMessage,
                finished_run_identity,
            },
        };
        use maka_agent_state::queue::{
            Followup, Placement as QueuePlacement, PreparedEnqueue, PreparedRequest, QueueCommand,
            QueueEdit, RequestId,
        };

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka_template = fx.open_baka().await;
        let parent = fx.session_id("parent_non_baka");
        let worker = fx.session_id("worker_non_baka");
        fx.create_worker_from(&baka_template, &parent, "Parent", None)
            .await;
        fx.create_worker_from(&parent, &worker, "Child", None).await;

        let worker_run = {
            let _ordered = fx.owner.runs.ordered(&parent).await;
            let parent_run = fx.admit_run(&parent, 110).await;
            let parent_view = fx
                .owner
                .durable
                .frontier(parent_run)
                .await
                .expect("parent view");
            let parent_resolved = fx.owner.session(&parent).await.expect("parent resolved");
            let worker_run = fx
                .admit_queued_message(&worker, "req_child", "msg_child", 120)
                .await;
            fx.finish_run(worker_run, Terminal::Completed, 121).await;

            fx.store
                .register_message_completion(
                    &fx.owner.prefix,
                    &worker,
                    "msg_child",
                    &parent,
                    json!({
                        "source": {
                            "sessionId": parent,
                            "turnId": parent_view.spec.turn_id,
                            "runId": parent_run,
                        },
                        "model": {
                            "connectionId": fx.connection_id,
                            "modelId": TEST_MODEL,
                        },
                        "workspace": parent_resolved.configuration.workspace,
                        "binding": parent_resolved.configuration.binding,
                    }),
                )
                .await
                .expect("register completion");

            let mut steer_spec = parent_view.spec.clone();
            steer_spec.turn_id = Uuid::new_v4().to_string();
            steer_spec.trigger = Trigger::Message {
                message_id: "m_parent_interrupt".into(),
            };
            let input = ContentBlob::json(&RunInput::Message {
                content: "interrupt parent".to_owned().into(),
                request_fingerprint: None,
                source_messages: vec![],
            })
            .expect("input");
            let reference = input.reference().clone();
            steer_spec.input = reference.clone();
            steer_spec.system_prompt = reference.clone();
            steer_spec.tool_selection = reference.clone();
            if let BackendSpec::Model { descriptor, .. } = &mut steer_spec.backend {
                *descriptor = reference.clone();
            }
            let msg: MessageInput = "interrupt parent".to_owned().into();
            let source = ContentBlob::json(&RootSourceMessage {
                message: DeliveredMessage {
                    message_id: "m_parent_interrupt".into(),
                    origin: None,
                    submitted_content_digest: msg.content_digest().expect("digest"),
                    content: msg.clone(),
                },
                unprepared_content: msg,
                submitted_placement: MessagePlacement::NextTurn,
                disposition: MessageDisposition::Followup,
                submitted_intent: None,
                from_channel: false,
            })
            .expect("source");
            let rev = fx
                .owner
                .durable
                .queue()
                .revision(parent.clone())
                .await
                .expect("rev");
            fx.store
                .data_writer()
                .expect("writer")
                .write(PreparedEnqueue {
                    session: parent.clone(),
                    command: QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(130),
                        expected_revision: rev,
                        edit: QueueEdit::Enqueue {
                            request: Box::new(PreparedRequest {
                                id: RequestId("parent_interrupt".into()),
                                message_id: "m_parent_interrupt".into(),
                                enqueue_memory_epoch: None,
                                source: source.reference().clone(),
                                resources: reference,
                                spec: steer_spec,
                                required_tools: Default::default(),
                            }),
                            placement: QueuePlacement::Followup,
                        },
                    },
                    contents: vec![input, source],
                    followup: Some(Followup::Interrupt {
                        run: parent_run,
                        stop: FactId::new(),
                    }),
                })
                .await
                .expect("stop parent with steering_interrupt");
            fx.finish_run(parent_run, Terminal::Cancelled, 131).await;
            worker_run
        };

        fx.owner
            .deliver_completions_at(140)
            .await
            .expect("deliver completions");
        let comp_id = RequestId(finished_run_identity(&worker, worker_run));
        let queued = fx
            .owner
            .durable
            .queue()
            .entry(parent.clone(), comp_id)
            .await
            .expect("queue entry")
            .expect("completion must be preserved for a STEERING_INTERRUPT parent");
        assert_eq!(queued.placement, QueuePlacement::Followup);

        drop(gate);
        fx.close().await;
    }

    impl WakeFixture {
        async fn claimed_run(&self, session: &str, at: i64) -> maka_agent_state::DriverClaim {
            let _runs = self.owner.runs.state().await;
            let run = self.admit_run(session, at).await;
            self.owner.durable.claim(run).await.unwrap()
        }

        async fn read_report(&self, baka: &str, reader: RunId, worker: &str, run: RunId) {
            let (lease, _effects) = self
                .owner
                .current_work_scope(baka, &self.owner.session(baka).await.unwrap().configuration)
                .await
                .unwrap()
                .accept(CancellationToken::new());
            let turn_id = self
                .owner
                .durable
                .frontier(reader)
                .await
                .unwrap()
                .spec
                .turn_id;
            let scope = maka_capabilities::call::Issuer::default()
                .issue_with_work(
                    Identity::Agent {
                        execution: ExecutionIdentity {
                            session_id: baka.into(),
                            turn_id,
                            run_id: reader,
                        },
                        operation_id: None,
                    },
                    (),
                    CancellationToken::new(),
                    lease.store().work_custody().unwrap(),
                )
                .unwrap();
            let result = self
                .owner
                .session_read_tool(
                    serde_json::from_value(json!({"sessionId":worker})).unwrap(),
                    &scope,
                )
                .await
                .unwrap();
            assert_eq!(result.run.unwrap().run_id, run);
        }

        async fn retire_reader(&self, claim: &maka_agent_state::DriverClaim) {
            use maka_agent_facts::durable::StopRequester;
            let reader = claim.run();
            let view = self.owner.durable.frontier(reader).await.unwrap();
            let diagnostic = "The external executor changed while the run was interrupted";
            self.owner
                .durable
                .append(
                    claim,
                    (&view).into(),
                    vec![
                        Change::new(
                            Fact::StopRequested {
                                diagnostic: diagnostic.into(),
                                requester: StopRequester::Internal,
                            },
                            UnixMillis(121),
                        ),
                        Change::new(
                            Fact::RunTerminated {
                                terminal: Terminal::Cancelled,
                                diagnostic: Some(diagnostic.into()),
                            },
                            UnixMillis(121),
                        ),
                    ],
                    vec![],
                )
                .await
                .unwrap();
        }

        async fn consume_report(
            &self,
            baka: &str,
            blocker: RunId,
            expected: RequestId,
            at: i64,
        ) -> maka_agent_state::DriverClaim {
            use maka_agent_state::queue::Consume;
            let queue = self.owner.durable.queue();
            let pending = queue.read(baka.into()).await.unwrap();
            let [entry] = pending.entries.as_slice() else {
                panic!("expected exactly one queued report")
            };
            assert_eq!(entry.request.id, expected);
            let _ordered = self.owner.runs.ordered(baka).await;
            let _runs = self.owner.runs.state().await;
            self.finish_run(blocker, Terminal::Completed, at).await;
            let admission = Admission::new(entry.request.spec.clone(), UnixMillis(at + 1), vec![])
                .with_queue(Consume {
                    session: baka.into(),
                    requests: vec![expected],
                    expected_revision: pending.revision,
                });
            let recipient = admission.run();
            self.owner.durable.admit(admission).await.unwrap();
            self.owner.durable.claim(recipient).await.unwrap()
        }

        async fn interrupted_report(&self, baka: &str, worker: &str, user_stop: bool) -> RunId {
            use maka_agent_facts::{
                durable::{FactId, StopRequester},
                message::{MessageOrigin, finished_run_identity},
            };
            self.create_worker_from(baka, worker, "Worker", Some(baka))
                .await;
            self.watch_worker(worker, None).await;
            let first = self.complete_run(worker, 100).await;
            let run = self.complete_run(worker, 102).await;
            self.complete_run(baka, 110).await;
            let (source, route) = self
                .owner
                .baka_wake_source_and_route(
                    baka,
                    &self.owner.session(baka).await.unwrap().configuration,
                )
                .await
                .unwrap()
                .unwrap();
            let first_report = finished_run_identity(worker, first);
            let claim = {
                let _runs = self.owner.runs.state().await;
                let reader = self
                    .admit_queued_message(baka, &first_report, &format!("m_{first_report}"), 120)
                    .await;
                self.owner.durable.claim(reader).await.unwrap()
            };
            let reader = claim.run();
            let request = self
                .owner
                .prepare_notification(
                    &source,
                    &route,
                    &finished_run_identity(worker, run),
                    |_| "completed".into(),
                    MessageOrigin::SessionCompletion {
                        session_id: worker.into(),
                        message_id: "m_worker".into(),
                    },
                )
                .await
                .unwrap()
                .unwrap();
            self.owner
                .baka
                .mark_completion(worker, run, true, Some(Terminal::Completed))
                .await
                .unwrap();
            self.read_report(baka, reader, worker, run).await;
            assert_eq!(
                self.owner
                    .durable
                    .queue()
                    .resolve_message(baka.into(), request.message_id)
                    .await
                    .unwrap(),
                MessageResolution::Cancelled
            );
            if user_stop {
                self.store
                    .data_writer()
                    .unwrap()
                    .write(self.owner.durable.stop_run_statement(
                        reader,
                        FactId::new(),
                        UnixMillis(121),
                        StopRequester::User,
                    ))
                    .await
                    .unwrap();
                self.finish_run(reader, Terminal::Cancelled, 122).await;
            } else {
                self.retire_reader(&claim).await;
            }
            let reports = self
                .owner
                .durable
                .queue()
                .worker_reports(
                    baka.into(),
                    vec![(worker.into(), first), (worker.into(), run)],
                    BTreeSet::new(),
                )
                .await
                .unwrap();
            let expected = if user_stop {
                WorkerReportStatus::Waiting
            } else {
                WorkerReportStatus::Recoverable
            };
            assert_eq!(
                reports,
                BTreeMap::from([(first, expected), (run, expected)])
            );
            run
        }
    }

    #[tokio::test]
    async fn parallel_session_reads_claim_all_worker_reports_in_one_turn() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let mut reports = Vec::new();
        for _ in 0..8 {
            let worker = fx.session_id("worker");
            let run = fx.interrupted_report(&baka, &worker, false).await;
            reports.push((worker, run));
        }
        let reader = fx.claimed_run(&baka, 130).await;
        futures_util::future::join_all(
            reports
                .iter()
                .map(|(worker, run)| fx.read_report(&baka, reader.run(), worker, *run)),
        )
        .await;
        fx.finish_run(reader.run(), Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let tasks = fx.owner.baka_work_items().await.unwrap();
        assert_eq!(tasks.items.len(), reports.len());
        assert!(
            tasks
                .items
                .iter()
                .all(|item| item.bucket == WorkBucket::Done)
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .read(baka)
                .await
                .unwrap()
                .entries
                .is_empty()
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn retired_direct_wake_is_replaced_once_or_claimed_by_session_read() {
        use maka_agent_facts::message::finished_run_identity;
        for read in [false, true] {
            let fx = WakeFixture::open().await;
            let gate = fx.owner.producer_gate.lock().await;
            let baka = fx.open_baka().await;
            let worker = fx.session_id("worker");
            fx.create_worker_from(&baka, &worker, "Worker", Some(&baka))
                .await;
            fx.watch_worker(&worker, None).await;
            let blocker = fx.claimed_run(&baka, 100).await;
            let run = fx.complete_run(&worker, 110).await;
            fx.owner.wake_baka_pass().await.unwrap();
            let recipient = fx
                .consume_report(&baka, blocker.run(), wake_request_id(&worker, run), 115)
                .await;
            fx.retire_reader(&recipient).await;

            let reader = fx.claimed_run(&baka, 130).await;
            let queue = fx.owner.durable.queue();
            let replacement = RequestId(finished_run_identity(&worker, run));
            assert!(
                queue
                    .entry(baka.clone(), replacement.clone())
                    .await
                    .unwrap()
                    .is_none()
            );
            if read {
                fx.read_report(&baka, reader.run(), &worker, run).await;
                fx.finish_run(reader.run(), Terminal::Completed, 131).await;
                fx.owner.wake_baka_pass().await.unwrap();
                assert!(
                    queue
                        .entry(baka.clone(), replacement)
                        .await
                        .unwrap()
                        .is_none()
                );
            } else {
                fx.owner.wake_baka_pass().await.unwrap();
                let revision = queue.revision(baka.clone()).await.unwrap();
                fx.owner.wake_baka_pass().await.unwrap();
                assert_eq!(queue.revision(baka.clone()).await.unwrap(), revision);
                let retry = fx
                    .consume_report(&baka, reader.run(), replacement, 140)
                    .await;
                fx.finish_run(retry.run(), Terminal::Completed, 142).await;
                fx.owner.wake_baka_pass().await.unwrap();
            }
            assert_eq!(
                fx.owner.baka_work_items().await.unwrap().items[0].bucket,
                WorkBucket::Done
            );
            assert!(queue.read(baka).await.unwrap().entries.is_empty());
            drop(gate);
            fx.close().await;
        }
    }

    #[tokio::test]
    async fn retired_reader_reopens_and_delivers_one_replacement() {
        let mut fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("worker");
        let run = fx.interrupted_report(&baka, &worker, false).await;
        fx.owner.stop.cancel();
        drop(gate);
        fx.reopen_owner(true).await;
        let blocker = fx.claimed_run(&baka, 130).await;
        fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
        let queue = fx.owner.durable.queue();
        let pending = queue.read(baka.clone()).await.unwrap();
        let [entry] = pending.entries.as_slice() else {
            panic!("expected exactly one replacement wake")
        };
        assert_eq!(entry.request.id, wake_request_id(&worker, run));
        fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
        assert_eq!(
            queue.revision(baka.clone()).await.unwrap(),
            pending.revision
        );
        let replacement = fx
            .consume_report(&baka, blocker.run(), entry.request.id.clone(), 140)
            .await;
        fx.finish_run(replacement.run(), Terminal::Completed, 142)
            .await;
        fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        fx.close().await;
    }

    #[tokio::test]
    async fn session_read_takes_over_a_retired_reader_before_or_after_requeue() {
        for requeued in [false, true] {
            let fx = WakeFixture::open().await;
            let gate = fx.owner.producer_gate.lock().await;
            let baka = fx.open_baka().await;
            let worker = fx.session_id("worker");
            let run = fx.interrupted_report(&baka, &worker, false).await;
            let claim = fx.claimed_run(&baka, 130).await;
            let candidates = fx.owner.baka_wake_candidates().await.unwrap().unwrap();
            let deliver = fx
                .owner
                .deliver_baka_wakes(candidates, crate::owner::decisions::EffortPass::None);
            if requeued {
                deliver.await.unwrap();
                fx.read_report(&baka, claim.run(), &worker, run).await;
            } else {
                fx.read_report(&baka, claim.run(), &worker, run).await;
                deliver.await.unwrap();
            }
            let queue = fx.owner.durable.queue();
            let wake = wake_request_id(&worker, run);
            assert_eq!(
                queue
                    .resolve_message(baka.clone(), format!("m_{}", wake.0))
                    .await
                    .unwrap(),
                if requeued {
                    MessageResolution::Cancelled
                } else {
                    MessageResolution::Missing
                }
            );
            fx.finish_run(claim.run(), Terminal::Completed, 131).await;
            queue.rebuild(baka.clone()).await.unwrap();
            fx.owner.wake_baka_pass().await.unwrap();
            assert_eq!(
                fx.owner.baka_work_items().await.unwrap().items[0].bucket,
                WorkBucket::Done
            );
            assert!(queue.read(baka).await.unwrap().entries.is_empty());
            drop(gate);
            fx.close().await;
        }
    }

    #[tokio::test]
    async fn user_stopped_reader_is_neither_requeued_nor_replaced() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("worker");
        let run = fx.interrupted_report(&baka, &worker, true).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let claim = fx.claimed_run(&baka, 130).await;
        fx.read_report(&baka, claim.run(), &worker, run).await;
        fx.finish_run(claim.run(), Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka, wake_request_id(&worker, run))
                .await
                .unwrap()
                .is_none()
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn wake_baka_pass_recovers_orphaned_cancelled_completion_once_and_settles() {
        use maka_agent_facts::{
            durable::FactId,
            input::{DeliveredMessage, MessageInput},
            message::{
                MessageDisposition, MessageOrigin, Placement as MessagePlacement,
                RootSourceMessage, finished_run_identity,
            },
        };
        use maka_agent_state::queue::{
            Consume, Followup, MessageResolution, Placement as QueuePlacement, PreparedEnqueue,
            PreparedRequest, QueueCommand, QueueEdit, RequestId,
        };

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        fx.complete_run(&baka, 100).await;

        let orphan_worker = fx.session_id("w_orphan");
        let claimed_worker = fx.session_id("w_claimed");
        for (worker, title) in [
            (&orphan_worker, "Orphan Worker"),
            (&claimed_worker, "Claimed Worker"),
        ] {
            fx.create_worker_from(&baka, worker, title, Some(&baka))
                .await;
            fx.watch_worker(worker, None).await;
        }
        let orphan_run = fx.complete_run(&orphan_worker, 110).await;
        let claimed_run = fx.complete_run(&claimed_worker, 112).await;

        let enqueue_comp = |worker: &str,
                            run: RunId,
                            caller: RunId,
                            caller_view: maka_agent_state::fold::RunView,
                            at: i64| {
            let fx = &fx;
            let baka = baka.clone();
            let worker = worker.to_owned();
            async move {
                let comp_id = finished_run_identity(&worker, run);
                let mut spec = caller_view.spec.clone();
                spec.turn_id = Uuid::new_v4().to_string();
                spec.trigger = Trigger::Message {
                    message_id: format!("m_{comp_id}"),
                };
                let input = ContentBlob::json(&RunInput::Message {
                    content: "completion".to_owned().into(),
                    request_fingerprint: None,
                    source_messages: vec![],
                })
                .expect("input");
                let reference = input.reference().clone();
                spec.input = reference.clone();
                spec.system_prompt = reference.clone();
                spec.tool_selection = reference.clone();
                if let BackendSpec::Model { descriptor, .. } = &mut spec.backend {
                    *descriptor = reference.clone();
                }
                let msg: MessageInput = "completion".to_owned().into();
                let source = ContentBlob::json(&RootSourceMessage {
                    message: DeliveredMessage {
                        message_id: format!("m_{comp_id}"),
                        origin: Some(MessageOrigin::SessionCompletion {
                            session_id: worker.clone(),
                            message_id: "m_worker".into(),
                        }),
                        submitted_content_digest: msg.content_digest().expect("digest"),
                        content: msg.clone(),
                    },
                    unprepared_content: msg,
                    submitted_placement: MessagePlacement::NextTurn,
                    disposition: MessageDisposition::Followup,
                    submitted_intent: None,
                    from_channel: false,
                })
                .expect("source");
                let rev = fx
                    .owner
                    .durable
                    .queue()
                    .revision(baka.clone())
                    .await
                    .expect("rev");
                fx.owner
                    .durable
                    .queue()
                    .execute(
                        baka,
                        QueueCommand {
                            id: FactId::new(),
                            at: UnixMillis(at),
                            expected_revision: rev,
                            edit: QueueEdit::Enqueue {
                                request: Box::new(PreparedRequest {
                                    id: RequestId(comp_id.clone()),
                                    message_id: format!("m_{comp_id}"),
                                    enqueue_memory_epoch: None,
                                    source: source.reference().clone(),
                                    resources: reference,
                                    spec,
                                    required_tools: Default::default(),
                                }),
                                placement: QueuePlacement::Completion { caller },
                            },
                        },
                        vec![input, source],
                    )
                    .await
                    .expect("enqueue comp");
                RequestId(comp_id)
            }
        };

        // 1. Historical orphan: Placement::Completion whose caller stopped via STEERING_INTERRUPT,
        // cancelled before delivery (accepted_run IS NULL) by pre-fix stop_completions.
        {
            let _ordered = fx.owner.runs.ordered(&baka).await;
            let interrupted_caller = fx.admit_run(&baka, 115).await;
            let caller_view = fx
                .owner
                .durable
                .frontier(interrupted_caller)
                .await
                .expect("caller view");
            let orphan_comp = enqueue_comp(
                &orphan_worker,
                orphan_run,
                interrupted_caller,
                caller_view.clone(),
                120,
            )
            .await;

            let mut steer_spec = caller_view.spec.clone();
            steer_spec.turn_id = Uuid::new_v4().to_string();
            steer_spec.trigger = Trigger::Message {
                message_id: "m_orphan_interrupt".into(),
            };
            let steer_input = ContentBlob::json(&RunInput::Message {
                content: "interrupt baka".to_owned().into(),
                request_fingerprint: None,
                source_messages: vec![],
            })
            .expect("steer input");
            let steer_ref = steer_input.reference().clone();
            steer_spec.input = steer_ref.clone();
            steer_spec.system_prompt = steer_ref.clone();
            steer_spec.tool_selection = steer_ref.clone();
            if let BackendSpec::Model { descriptor, .. } = &mut steer_spec.backend {
                *descriptor = steer_ref.clone();
            }
            let steer_msg: MessageInput = "interrupt baka".to_owned().into();
            let steer_source = ContentBlob::json(&RootSourceMessage {
                message: DeliveredMessage {
                    message_id: "m_orphan_interrupt".into(),
                    origin: None,
                    submitted_content_digest: steer_msg.content_digest().expect("digest"),
                    content: steer_msg.clone(),
                },
                unprepared_content: steer_msg,
                submitted_placement: MessagePlacement::NextTurn,
                disposition: MessageDisposition::Followup,
                submitted_intent: None,
                from_channel: false,
            })
            .expect("steer source");
            let rev = fx
                .owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev");
            fx.store
                .data_writer()
                .expect("writer")
                .write(PreparedEnqueue {
                    session: baka.clone(),
                    command: QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(121),
                        expected_revision: rev,
                        edit: QueueEdit::Enqueue {
                            request: Box::new(PreparedRequest {
                                id: RequestId("orphan_interrupt".into()),
                                message_id: "m_orphan_interrupt".into(),
                                enqueue_memory_epoch: None,
                                source: steer_source.reference().clone(),
                                resources: steer_ref,
                                spec: steer_spec.clone(),
                                required_tools: Default::default(),
                            }),
                            placement: QueuePlacement::Followup,
                        },
                    },
                    contents: vec![steer_input.clone(), steer_source],
                    followup: Some(Followup::Interrupt {
                        run: interrupted_caller,
                        stop: FactId::new(),
                    }),
                })
                .await
                .expect("steering interrupt");
            fx.finish_run(interrupted_caller, Terminal::Cancelled, 122)
                .await;

            // Simulate pre-fix stop_completions retracting orphan_comp before delivery.
            let rev = fx
                .owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev");
            fx.owner
                .durable
                .queue()
                .execute(
                    baka.clone(),
                    QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(123),
                        expected_revision: rev,
                        edit: QueueEdit::Retract {
                            request: orphan_comp,
                        },
                    },
                    vec![],
                )
                .await
                .expect("simulate pre-fix cancellation");

            let rev = fx
                .owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev");
            let handoff_run = fx
                .owner
                .durable
                .admit(
                    maka_agent_state::Admission::new(
                        steer_spec,
                        UnixMillis(124),
                        vec![steer_input],
                    )
                    .with_queue(Consume {
                        session: baka.clone(),
                        requests: vec![RequestId("orphan_interrupt".into())],
                        expected_revision: rev,
                    }),
                )
                .await
                .expect("admit handoff")
                .facts[0]
                .run;
            fx.finish_run(handoff_run, Terminal::Completed, 125).await;
        }
        fx.owner
            .baka
            .mark_completion(&orphan_worker, orphan_run, true, Some(Terminal::Completed))
            .await
            .expect("mark orphan pending");

        // 2. Control: claimed completion (state='cancelled' AND accepted_run IS NOT NULL) where the
        // reader run was cancelled must NOT be treated as an orphan.
        {
            let _ordered = fx.owner.runs.ordered(&baka).await;
            let reader_run = fx.admit_run(&baka, 126).await;
            let reader_view = fx
                .owner
                .durable
                .frontier(reader_run)
                .await
                .expect("reader view");
            let claimed_comp =
                enqueue_comp(&claimed_worker, claimed_run, reader_run, reader_view, 127).await;
            let rev = fx
                .owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev");
            fx.owner
                .durable
                .queue()
                .execute(
                    baka.clone(),
                    QueueCommand {
                        id: FactId::new(),
                        at: UnixMillis(128),
                        expected_revision: rev,
                        edit: QueueEdit::ClaimCompletion {
                            request: claimed_comp,
                            reader: reader_run,
                        },
                    },
                    vec![],
                )
                .await
                .expect("claim completion");
            fx.finish_run(reader_run, Terminal::Cancelled, 129).await;
        }
        fx.owner
            .baka
            .mark_completion(
                &claimed_worker,
                claimed_run,
                true,
                Some(Terminal::Completed),
            )
            .await
            .expect("mark claimed pending");

        // Keep an unrelated active run on Baka while testing wake-pass queueing so
        // admit_notification leaves the replacement wake Pending until this test admits it.
        let active_baka_run = {
            let _ordered = fx.owner.runs.ordered(&baka).await;
            fx.admit_run(&baka, 130).await
        };

        fx.owner
            .wake_baka_pass()
            .await
            .expect("first orphan recovery pass");
        let orphan_wake = wake_request_id(&orphan_worker, orphan_run);
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .resolve_message(baka.clone(), format!("m_{}", orphan_wake.0))
                .await
                .expect("resolve orphan wake"),
            MessageResolution::Pending,
            "orphan watch must receive a replacement baka_worker wake"
        );
        let claimed_wake = wake_request_id(&claimed_worker, claimed_run);
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka.clone(), claimed_wake)
                .await
                .expect("claimed wake entry")
                .is_none(),
            "claimed completion with accepted_run IS NOT NULL must not be re-emitted as an orphan"
        );

        let rev_after_recovery = fx
            .owner
            .durable
            .queue()
            .revision(baka.clone())
            .await
            .expect("rev after recovery");
        fx.owner
            .wake_baka_pass()
            .await
            .expect("second pass must be idempotent");
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .revision(baka.clone())
                .await
                .expect("rev after second pass"),
            rev_after_recovery,
            "orphan recovery must enqueue the replacement wake at most once"
        );

        {
            let _ordered = fx.owner.runs.ordered(&baka).await;
            fx.finish_run(active_baka_run, Terminal::Completed, 149)
                .await;
            let wake_entry = fx
                .owner
                .durable
                .queue()
                .entry(baka.clone(), orphan_wake.clone())
                .await
                .expect("wake entry")
                .expect("queued wake entry");
            let wake_run = fx
                .owner
                .durable
                .admit(
                    maka_agent_state::Admission::new(
                        wake_entry.request.spec,
                        UnixMillis(150),
                        vec![],
                    )
                    .with_queue(Consume {
                        session: baka.clone(),
                        requests: vec![orphan_wake],
                        expected_revision: rev_after_recovery,
                    }),
                )
                .await
                .expect("admit replacement wake")
                .facts[0]
                .run;
            fx.finish_run(wake_run, Terminal::Completed, 151).await;
        }

        fx.owner
            .wake_baka_pass()
            .await
            .expect("settle after replacement wake completes");
        let items = fx.owner.baka_work_items().await.expect("work items");
        let orphan_item = items
            .items
            .iter()
            .find(|item| item.members[0].session_id == orphan_worker)
            .expect("orphan item");
        assert_eq!(orphan_item.bucket, WorkBucket::Done);
        let claimed_item = items
            .items
            .iter()
            .find(|item| item.members[0].session_id == claimed_worker)
            .expect("claimed item");
        assert_eq!(claimed_item.bucket, WorkBucket::InProgress);

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn session_stop_cancelled_completion_is_not_resurrected_by_baka_wake_pass() {
        use maka_agent_facts::{
            durable::{FactId, StopRequester},
            input::{DeliveredMessage, MessageInput},
            message::{
                MessageDisposition, MessageOrigin, Placement as MessagePlacement,
                RootSourceMessage, finished_run_identity,
            },
        };
        use maka_agent_state::queue::{
            MessageResolution, Placement as QueuePlacement, PreparedRequest, QueueCommand,
            QueueEdit, RequestId,
        };

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        fx.complete_run(&baka, 100).await;

        let pending_worker = fx.session_id("w_session_stop_pending");
        let unnotified_worker = fx.session_id("w_session_stop_unnotified");
        for (worker, title) in [
            (&pending_worker, "Session Stopped Pending"),
            (&unnotified_worker, "Session Stopped Unnotified"),
        ] {
            fx.create_worker_from(&baka, worker, title, Some(&baka))
                .await;
            fx.watch_worker(worker, None).await;
        }
        let pending_run = fx.admit_run(&pending_worker, 110).await;
        fx.finish_run(pending_run, Terminal::Completed, 111).await;
        let unnotified_run = fx.admit_run(&unnotified_worker, 112).await;
        fx.finish_run(unnotified_run, Terminal::Completed, 113)
            .await;

        {
            let _ordered = fx.owner.runs.ordered(&baka).await;
            let caller_run = fx.admit_run(&baka, 115).await;
            let caller_view = fx
                .owner
                .durable
                .frontier(caller_run)
                .await
                .expect("caller view");

            for (worker, run, at) in [
                (&pending_worker, pending_run, 120),
                (&unnotified_worker, unnotified_run, 121),
            ] {
                let comp_id = finished_run_identity(worker, run);
                let mut spec = caller_view.spec.clone();
                spec.turn_id = Uuid::new_v4().to_string();
                spec.trigger = Trigger::Message {
                    message_id: format!("m_{comp_id}"),
                };
                let input = ContentBlob::json(&RunInput::Message {
                    content: "completion".to_owned().into(),
                    request_fingerprint: None,
                    source_messages: vec![],
                })
                .expect("input");
                let reference = input.reference().clone();
                spec.input = reference.clone();
                spec.system_prompt = reference.clone();
                spec.tool_selection = reference.clone();
                if let BackendSpec::Model { descriptor, .. } = &mut spec.backend {
                    *descriptor = reference.clone();
                }
                let msg: MessageInput = "completion".to_owned().into();
                let source = ContentBlob::json(&RootSourceMessage {
                    message: DeliveredMessage {
                        message_id: format!("m_{comp_id}"),
                        origin: Some(MessageOrigin::SessionCompletion {
                            session_id: worker.clone(),
                            message_id: "m_worker".into(),
                        }),
                        submitted_content_digest: msg.content_digest().expect("digest"),
                        content: msg.clone(),
                    },
                    unprepared_content: msg,
                    submitted_placement: MessagePlacement::NextTurn,
                    disposition: MessageDisposition::Followup,
                    submitted_intent: None,
                    from_channel: false,
                })
                .expect("source");
                let rev = fx
                    .owner
                    .durable
                    .queue()
                    .revision(baka.clone())
                    .await
                    .expect("rev");
                fx.owner
                    .durable
                    .queue()
                    .execute(
                        baka.clone(),
                        QueueCommand {
                            id: FactId::new(),
                            at: UnixMillis(at),
                            expected_revision: rev,
                            edit: QueueEdit::Enqueue {
                                request: Box::new(PreparedRequest {
                                    id: RequestId(comp_id.clone()),
                                    message_id: format!("m_{comp_id}"),
                                    enqueue_memory_epoch: None,
                                    source: source.reference().clone(),
                                    resources: reference,
                                    spec,
                                    required_tools: Default::default(),
                                }),
                                placement: QueuePlacement::Completion { caller: caller_run },
                            },
                        },
                        vec![input, source],
                    )
                    .await
                    .expect("enqueue completion");
            }

            // Real SessionStop triggers stop_completions, cancelling both completions before delivery.
            fx.store
                .data_writer()
                .expect("writer")
                .write(fx.owner.durable.stop_run_statement(
                    caller_run,
                    FactId::new(),
                    UnixMillis(125),
                    StopRequester::Session {
                        session_id: "s_peer_controller".into(),
                    },
                ))
                .await
                .expect("stop caller via SessionStop");
            fx.finish_run(caller_run, Terminal::Cancelled, 126).await;
        }

        for (worker, run) in [
            (&pending_worker, pending_run),
            (&unnotified_worker, unnotified_run),
        ] {
            let comp_id = finished_run_identity(worker, run);
            assert_eq!(
                fx.owner
                    .durable
                    .queue()
                    .resolve_message(baka.clone(), format!("m_{comp_id}"))
                    .await
                    .expect("resolve cancelled completion"),
                MessageResolution::Cancelled
            );
            assert!(
                fx.owner
                    .durable
                    .queue()
                    .has_effective_entry(baka.clone(), RequestId(comp_id), true)
                    .await
                    .expect("has_effective_entry"),
                "intentionally cancelled SessionStop completion must stay effective so wake pass will not resurrect it"
            );
        }

        fx.owner
            .baka
            .mark_completion(
                &pending_worker,
                pending_run,
                true,
                Some(Terminal::Completed),
            )
            .await
            .expect("mark pending watch");
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .worker_reports(
                    baka.clone(),
                    vec![
                        (pending_worker.clone(), pending_run),
                        (unnotified_worker.clone(), unnotified_run),
                    ],
                    BTreeSet::new(),
                )
                .await
                .expect("worker reports"),
            BTreeMap::from([
                (pending_run, WorkerReportStatus::Waiting),
                (unnotified_run, WorkerReportStatus::Waiting)
            ]),
            "SessionStop cancellations must never qualify as steering_interrupt orphans"
        );

        fx.owner
            .wake_baka_pass()
            .await
            .expect("wake pass after SessionStop");
        for (worker, run) in [
            (&pending_worker, pending_run),
            (&unnotified_worker, unnotified_run),
        ] {
            let wake_id = wake_request_id(worker, run);
            assert!(
                fx.owner
                    .durable
                    .queue()
                    .entry(baka.clone(), wake_id)
                    .await
                    .expect("check wake entry")
                    .is_none(),
                "SessionStop cancelled completion must not be resurrected as a baka_worker wake"
            );
        }

        drop(gate);
        fx.close().await;
    }

    impl WakeFixture {
        async fn agent_scope(
            &self,
            baka: &str,
            reader: RunId,
        ) -> (Box<dyn std::any::Any>, maka_capabilities::call::Scope) {
            let (lease, _effects) = self
                .owner
                .current_work_scope(baka, &self.owner.session(baka).await.unwrap().configuration)
                .await
                .unwrap()
                .accept(CancellationToken::new());
            let turn_id = self
                .owner
                .durable
                .frontier(reader)
                .await
                .unwrap()
                .spec
                .turn_id;
            let scope = maka_capabilities::call::Issuer::default()
                .issue_with_work(
                    Identity::Agent {
                        execution: ExecutionIdentity {
                            session_id: baka.into(),
                            turn_id,
                            run_id: reader,
                        },
                        operation_id: None,
                    },
                    (),
                    CancellationToken::new(),
                    lease.store().work_custody().unwrap(),
                )
                .unwrap();
            (Box::new(lease), scope)
        }

        async fn finish_and_admit_pending(
            &self,
            baka: &str,
            active: RunId,
            finish_at: i64,
            request: RequestId,
            admit_at: i64,
        ) -> RunId {
            let _ordered = self.owner.runs.ordered(baka).await;
            self.finish_run(active, Terminal::Completed, finish_at)
                .await;
            let queue = self.owner.durable.queue();
            let entry = queue
                .entry(baka.to_owned(), request.clone())
                .await
                .unwrap()
                .expect("pending queue entry");
            let revision = queue.revision(baka.to_owned()).await.unwrap();
            self.owner
                .durable
                .admit(
                    Admission::new(entry.request.spec, UnixMillis(admit_at), vec![]).with_queue(
                        maka_agent_state::queue::Consume {
                            session: baka.to_owned(),
                            requests: vec![request],
                            expected_revision: revision,
                        },
                    ),
                )
                .await
                .unwrap()
                .facts[0]
                .run
        }

        async fn setup_failed_completion_reader_with_reader(
            &self,
            baka: &str,
            worker: &str,
            at: i64,
        ) -> (RunId, RunId) {
            let runs = self.owner.runs.state().await;
            let run = self.admit_run(worker, at).await;
            self.finish_run(run, Terminal::Completed, at + 1).await;
            let comp_id = finished_run_identity(worker, run);
            let reader = self
                .admit_queued_message(baka, &comp_id, &format!("m_{comp_id}"), at + 2)
                .await;
            drop(runs);
            self.owner
                .baka
                .mark_completion(worker, run, true, Some(Terminal::Completed))
                .await
                .unwrap();
            self.finish_run(reader, Terminal::Failed, at + 3).await;
            (run, reader)
        }

        async fn setup_failed_completion_reader(&self, baka: &str, worker: &str, at: i64) -> RunId {
            self.setup_failed_completion_reader_with_reader(baka, worker, at)
                .await
                .0
        }

        async fn admit_realtime_run(&self, session: &str, at: i64) -> RunId {
            let resolved = self.owner.session(session).await.expect("resolve session");
            let input = ContentBlob::json(&RunInput::Realtime {
                provider: "voice".into(),
                model: "live".into(),
            })
            .expect("realtime input blob");
            let reference = input.reference().clone();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session.into(),
                owner: self.owner.run_owner(),
                turn_id: Uuid::new_v4().to_string(),
                origin: RunOrigin::Local,
                trigger: Trigger::Realtime,
                workspace: resolved.configuration.workspace.path.clone(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: resolved.configuration.binding,
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Realtime {
                    provider: "voice".into(),
                    model: "live".into(),
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: reference.clone(),
                tool_selection: reference.clone(),
                input: reference,
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            let admission = Admission::new(spec, UnixMillis(at), vec![input]);
            let run = admission.run();
            self.owner
                .durable
                .admit(admission)
                .await
                .expect("admit realtime run");
            run
        }

        async fn admit_continuation_run(&self, session: &str, source: RunId, at: i64) -> RunId {
            use maka_agent_facts::{
                continuation::{
                    ContinuationClaim, REPLAY_VERSION, ReplayEvidence, RunBoundary, SessionBase,
                },
                durable::ExecutionIdentity,
            };
            let original = self
                .owner
                .durable
                .frontier(source)
                .await
                .expect("load source run");
            let history = maka_agent_state::session_history::SessionHistory::new(
                self.owner.store.data_writer().expect("data writer"),
                self.owner.run_owner(),
                session.to_owned(),
            );
            let resolved_source = history
                .continuation_source(source, original.revision)
                .await
                .expect("continuation source");
            let claim = ContinuationClaim {
                id: format!("cont_{at}_{}", Uuid::new_v4().simple()),
                source: RunBoundary {
                    execution: ExecutionIdentity {
                        session_id: session.to_owned(),
                        turn_id: original.spec.turn_id.clone(),
                        run_id: source,
                    },
                    high_water: original.revision,
                    digest: resolved_source.digest,
                },
                base: SessionBase {
                    high_water: resolved_source.base.through_sequence,
                    digest: resolved_source.base.digest,
                },
                replay: ReplayEvidence {
                    version: REPLAY_VERSION,
                    digest: format!("sha256:{}", "0".repeat(64)),
                    route_identity: format!("sha256:{}", "1".repeat(64)),
                },
            };
            let input = ContentBlob::json(&RunInput::Continuation {
                claim: Box::new(claim),
                request_fingerprint: format!("cont_fp_{at}"),
            })
            .expect("continuation input");
            let resolved = self.owner.session(session).await.expect("resolve session");
            let mut spec = original.spec.clone();
            spec.turn_id = Uuid::new_v4().to_string();
            spec.trigger = Trigger::Continuation { source };
            spec.permission_basis = resolved.configuration.permission_basis();
            spec.input = input.reference().clone();
            let admission = Admission::new(spec, UnixMillis(at), vec![input]);
            let run = admission.run();
            self.owner
                .durable
                .admit(admission)
                .await
                .expect("admit continuation run");
            run
        }
    }

    #[tokio::test]
    async fn superseded_failed_reader_retries_once_on_spare_identity_and_settles() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("failed_retry");
        fx.create_worker_from(&baka, &worker, "PR review", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

        let queue = fx.owner.durable.queue();
        let wake = wake_request_id(&worker, run);
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "tip failed reader must stay continuable rather than auto-requeueing"
        );
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(
            queue
                .entry(baka.clone(), wake.clone())
                .await
                .unwrap()
                .is_none()
        );

        let later = fx.admit_run(&baka, 106).await;
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "in-flight later turn must not trigger auto-requeue before finishing"
        );
        fx.finish_run(later, Terminal::Completed, 107).await;
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Recoverable)])
        );
        let active = fx.admit_run(&baka, 108).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(
            queue
                .entry(baka.clone(), wake.clone())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );

        let rev_after_first = queue.revision(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), rev_after_first);

        let retry_run = fx
            .finish_and_admit_pending(&baka, active, 109, wake, 110)
            .await;
        fx.finish_run(retry_run, Terminal::Completed, 111).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        let (_, watch) = fx
            .owner
            .baka
            .read::<Watch>(&watch_key(&worker))
            .await
            .unwrap();
        let watch = watch.unwrap();
        assert!(watch.report == Report::Idle);
        assert!(watch.reviewing.is_empty());

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn double_failed_reader_stops_retrying_and_allows_session_read_claim() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("double_failed");
        fx.create_worker_from(&baka, &worker, "Double fail", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

        let superseding = fx.admit_run(&baka, 106).await;
        fx.finish_run(superseding, Terminal::Completed, 107).await;
        let active = fx.admit_run(&baka, 108).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let wake = wake_request_id(&worker, run);
        let second_reader = fx
            .finish_and_admit_pending(&baka, active, 109, wake.clone(), 110)
            .await;
        fx.finish_run(second_reader, Terminal::Failed, 111).await;

        let later = fx.admit_run(&baka, 115).await;
        fx.finish_run(later, Terminal::Completed, 116).await;

        let queue = fx.owner.durable.queue();
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)])
        );
        let rev_after_double_fail = queue.revision(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            queue.revision(baka.clone()).await.unwrap(),
            rev_after_double_fail
        );
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );

        let claim = fx.claimed_run(&baka, 120).await;
        fx.read_report(&baka, claim.run(), &worker, run).await;
        fx.finish_run(claim.run(), Terminal::Completed, 121).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        let (_, watch) = fx
            .owner
            .baka
            .read::<Watch>(&watch_key(&worker))
            .await
            .unwrap();
        assert!(watch.unwrap().report == Report::Idle);

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_reader_is_claimed_by_session_read_and_resource_read() {
        for requeued in [false, true] {
            let fx = WakeFixture::open().await;
            let gate = fx.owner.producer_gate.lock().await;
            let baka = fx.open_baka().await;
            let worker = fx.session_id("claim_session_read");
            fx.create_worker_from(&baka, &worker, "SessionRead claim", Some(&baka))
                .await;
            fx.watch_worker(&worker, None).await;
            let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

            if requeued {
                let completed = fx.admit_run(&baka, 110).await;
                fx.finish_run(completed, Terminal::Completed, 111).await;
            }
            let claim = fx.claimed_run(&baka, 120).await;
            if requeued {
                fx.owner.wake_baka_pass().await.unwrap();
            }
            fx.read_report(&baka, claim.run(), &worker, run).await;
            fx.finish_run(claim.run(), Terminal::Completed, 121).await;
            fx.owner.wake_baka_pass().await.unwrap();

            assert_eq!(
                fx.owner.baka_work_items().await.unwrap().items[0].bucket,
                WorkBucket::Done
            );
            assert!(
                fx.owner
                    .durable
                    .queue()
                    .read(baka)
                    .await
                    .unwrap()
                    .entries
                    .is_empty()
            );
            drop(gate);
            fx.close().await;
        }

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("claim_resource_read");
        fx.create_worker_from(&baka, &worker, "Resource read claim", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

        let claim = fx.claimed_run(&baka, 120).await;
        let (_lease, scope) = fx.agent_scope(&baka, claim.run()).await;
        let rendered = fx
            .owner
            .render_session_resource_snapshot(&worker, None, None, &scope)
            .await
            .unwrap();
        assert_eq!(rendered.terminal_run, Some(run));
        let stale_through = rendered.through.map(|seq| seq.saturating_sub(1));
        let stale = fx
            .owner
            .render_session_resource_snapshot(&worker, stale_through, None, &scope)
            .await
            .unwrap();
        assert_eq!(stale.terminal_run, None);

        fx.owner
            .claim_completion_on_resource_read(&worker, rendered.terminal_run.unwrap(), &scope)
            .await
            .unwrap();
        fx.finish_run(claim.run(), Terminal::Completed, 121).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_reader_race_with_user_turn_without_session_read_settles_on_retry() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("race_user_turn");
        fx.create_worker_from(&baka, &worker, "User race", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

        let runs = fx.owner.runs.state().await;
        let user_turn = fx
            .admit_queued_message(&baka, "req_user_followup", "m_user_followup", 110)
            .await;
        drop(runs);

        fx.owner.wake_baka_pass().await.unwrap();
        let wake = wake_request_id(&worker, run);
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka.clone(), wake.clone())
                .await
                .unwrap()
                .is_none(),
            "in-flight user turn gets first chance to read before retry enqueues"
        );

        fx.finish_run(user_turn, Terminal::Completed, 111).await;
        assert_eq!(
            fx.owner
                .durable
                .queue()
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Recoverable)])
        );
        let active = fx.admit_run(&baka, 112).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(baka.clone(), wake.clone())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );

        let retry_run = fx
            .finish_and_admit_pending(&baka, active, 113, wake, 120)
            .await;
        fx.finish_run(retry_run, Terminal::Completed, 121).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .read(baka)
                .await
                .unwrap()
                .entries
                .is_empty()
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn group_work_member_failed_reader_recovers_and_settles_group() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let ok_worker = fx.session_id("group_ok");
        let fail_worker = fx.session_id("group_fail");
        fx.create_worker_from(&baka, &ok_worker, "Member A", Some(&baka))
            .await;
        fx.create_worker_from(&baka, &fail_worker, "Member B", Some(&baka))
            .await;
        fx.watch_worker(&ok_worker, None).await;
        fx.watch_worker(&fail_worker, None).await;

        let (group_id, group_write) = fx
            .owner
            .group_work(
                WorkGroup {
                    id: None,
                    title: "Combined task".into(),
                    member_session_ids: vec![ok_worker.clone(), fail_worker.clone()],
                    choice_ids: vec![],
                    blocked: false,
                },
                &baka,
            )
            .await
            .unwrap();
        fx.owner
            .store
            .data_writer()
            .unwrap()
            .write(group_write)
            .await
            .unwrap();

        let runs = fx.owner.runs.state().await;
        let ok_run = fx.admit_run(&ok_worker, 100).await;
        fx.finish_run(ok_run, Terminal::Completed, 101).await;
        let ok_comp = finished_run_identity(&ok_worker, ok_run);
        let ok_reader = fx
            .admit_queued_message(&baka, &ok_comp, &format!("m_{ok_comp}"), 102)
            .await;
        fx.finish_run(ok_reader, Terminal::Completed, 103).await;
        drop(runs);
        fx.owner
            .baka
            .mark_completion(&ok_worker, ok_run, true, Some(Terminal::Completed))
            .await
            .unwrap();

        let fail_run = fx
            .setup_failed_completion_reader(&baka, &fail_worker, 110)
            .await;

        let superseding = fx.admit_run(&baka, 115).await;
        fx.finish_run(superseding, Terminal::Completed, 116).await;
        let active = fx.admit_run(&baka, 117).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let items = fx.owner.baka_work_items().await.unwrap().items;
        let group = items.iter().find(|item| item.id == group_id).unwrap();
        assert_eq!(group.bucket, WorkBucket::InProgress);

        let retry = fx
            .finish_and_admit_pending(
                &baka,
                active,
                118,
                wake_request_id(&fail_worker, fail_run),
                120,
            )
            .await;
        fx.finish_run(retry, Terminal::Completed, 121).await;
        fx.owner.wake_baka_pass().await.unwrap();

        let items = fx.owner.baka_work_items().await.unwrap().items;
        let group = items.iter().find(|item| item.id == group_id).unwrap();
        assert_eq!(group.bucket, WorkBucket::Done);

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn remote_failed_reader_retries_once_and_settles() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let member = maka_agent_api::contract::WorkMemberRef {
            root_id: "b".repeat(64),
            session_id: fx.session_id("remote_failed"),
        };
        let worker = member.qualified_id();
        let binding = Uuid::new_v4();
        fx.owner
            .begin_remote_creation(&baka, &member.root_id, binding, WorkMode::Delegated)
            .await
            .unwrap();
        fx.owner
            .register_remote_creation(
                &baka,
                binding,
                maka_agent_api::contract::cross_root::WorkSnapshot {
                    member: WorkMember {
                        root_id: member.root_id.clone(),
                        session_id: member.session_id.clone(),
                        title: "Remote check".into(),
                        adopted: false,
                        archived: false,
                        working: false,
                        waiting: false,
                        failed: false,
                        preview: None,
                        updated_at: now(),
                    },
                    output_sequence: 0,
                    run: None,
                    terminal: None,
                    summary: None,
                    interaction: None,
                },
            )
            .await
            .unwrap();

        let latest = RunId::new();
        let wake = wake_request_id(&worker, latest);
        let runs = fx.owner.runs.state().await;
        let reader = fx
            .admit_queued_message(&baka, &wake.0, &format!("m_{}", wake.0), 100)
            .await;
        fx.finish_run(reader, Terminal::Failed, 101).await;
        drop(runs);

        let key = watch_key(&worker);
        let (rev, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let mut watch = watch.unwrap();
        let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
        snapshot.run = Some(latest);
        snapshot.terminal = Some(Terminal::Completed);
        fx.owner
            .baka
            .mark_notified(&worker, rev, watch, latest)
            .await
            .unwrap();

        let superseding = fx.admit_run(&baka, 105).await;
        fx.finish_run(superseding, Terminal::Completed, 106).await;
        let active = fx.admit_run(&baka, 107).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let comp = RequestId(finished_run_identity(&worker, latest));
        let retry = fx
            .finish_and_admit_pending(&baka, active, 108, comp, 110)
            .await;
        fx.finish_run(retry, Terminal::Completed, 111).await;

        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn user_stopped_reader_is_never_claimed_by_resource_read() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("user_stop_resource_read");
        let run = fx.interrupted_report(&baka, &worker, true).await;

        let claim = fx.claimed_run(&baka, 130).await;
        let (_lease, scope) = fx.agent_scope(&baka, claim.run()).await;
        let rendered = fx
            .owner
            .render_session_resource_snapshot(&worker, None, None, &scope)
            .await
            .unwrap();
        assert_eq!(rendered.terminal_run, Some(run));
        fx.owner
            .claim_completion_on_resource_read(&worker, run, &scope)
            .await
            .unwrap();
        fx.finish_run(claim.run(), Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn realtime_call_does_not_supersede_failed_tip_reader() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("realtime_no_supersede");
        fx.create_worker_from(&baka, &worker, "Realtime guard", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

        let call = fx.admit_realtime_run(&baka, 110).await;
        fx.finish_run(call, Terminal::Completed, 111).await;

        let queue = fx.owner.durable.queue();
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)])
        );
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(
            queue
                .entry(baka, wake_request_id(&worker, run))
                .await
                .unwrap()
                .is_none()
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_superseding_turn_does_not_auto_requeue_over_tip_failure() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("failed_later_tip");
        fx.create_worker_from(&baka, &worker, "Tip failure guard", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let run = fx.setup_failed_completion_reader(&baka, &worker, 100).await;

        let later_failed = fx.admit_run(&baka, 110).await;
        fx.finish_run(later_failed, Terminal::Failed, 111).await;

        let queue = fx.owner.durable.queue();
        let wake = wake_request_id(&worker, run);
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "auto-requeue must not block continueRun on a failed tip turn"
        );
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(
            queue
                .entry(baka.clone(), wake.clone())
                .await
                .unwrap()
                .is_none()
        );

        let recovered = fx.admit_run(&baka, 120).await;
        fx.finish_run(recovered, Terminal::Completed, 121).await;
        let active = fx.admit_run(&baka, 122).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let retry = fx
            .finish_and_admit_pending(&baka, active, 123, wake, 130)
            .await;
        fx.finish_run(retry, Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_continuation_successor_recovers_after_later_completed_turn() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("failed_cont_successor");
        fx.create_worker_from(&baka, &worker, "Continuation failure", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let (run, reader) = fx
            .setup_failed_completion_reader_with_reader(&baka, &worker, 100)
            .await;

        let cont = fx.admit_continuation_run(&baka, reader, 110).await;
        fx.finish_run(cont, Terminal::Failed, 111).await;

        let queue = fx.owner.durable.queue();
        let wake = wake_request_id(&worker, run);
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "tip failed continuation stays continuable before a later turn completes"
        );

        let later = fx.admit_run(&baka, 120).await;
        fx.finish_run(later, Terminal::Completed, 121).await;
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Recoverable)])
        );
        let active = fx.admit_run(&baka, 122).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let retry = fx
            .finish_and_admit_pending(&baka, active, 123, wake, 130)
            .await;
        fx.finish_run(retry, Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        drop(gate);
        fx.close().await;
    }

    async fn steering_handoff_reader(fx: &WakeFixture, baka: &str, worker: &str) -> (RunId, RunId) {
        use maka_agent_facts::{
            durable::FactId,
            input::{DeliveredMessage, MessageInput},
            message::{MessageDisposition, Placement as MessagePlacement, RootSourceMessage},
        };
        use maka_agent_state::queue::{
            Followup, Placement as QueuePlacement, PreparedEnqueue, PreparedRequest, QueueCommand,
            QueueEdit,
        };

        fx.create_worker_from(baka, worker, "Interrupt handoff", Some(baka))
            .await;
        fx.watch_worker(worker, None).await;

        let runs = fx.owner.runs.state().await;
        let run = fx.admit_run(worker, 100).await;
        fx.finish_run(run, Terminal::Completed, 101).await;
        let comp_id = finished_run_identity(worker, run);
        let reader = fx
            .admit_queued_message(baka, &comp_id, &format!("m_{comp_id}"), 102)
            .await;
        drop(runs);
        fx.owner
            .baka
            .mark_completion(worker, run, true, Some(Terminal::Completed))
            .await
            .unwrap();

        let reader_view = fx.owner.durable.frontier(reader).await.unwrap();
        let mut steer_spec = reader_view.spec.clone();
        steer_spec.turn_id = Uuid::new_v4().to_string();
        steer_spec.trigger = Trigger::Message {
            message_id: "m_failed_handoff".into(),
        };
        let steer_input = ContentBlob::json(&RunInput::Message {
            content: "interrupt reader".to_owned().into(),
            request_fingerprint: None,
            source_messages: vec![],
        })
        .unwrap();
        let steer_ref = steer_input.reference().clone();
        steer_spec.input = steer_ref.clone();
        steer_spec.system_prompt = steer_ref.clone();
        steer_spec.tool_selection = steer_ref.clone();
        if let BackendSpec::Model { descriptor, .. } = &mut steer_spec.backend {
            *descriptor = steer_ref.clone();
        }
        let steer_msg: MessageInput = "interrupt reader".to_owned().into();
        let steer_source = ContentBlob::json(&RootSourceMessage {
            message: DeliveredMessage {
                message_id: "m_failed_handoff".into(),
                origin: None,
                submitted_content_digest: steer_msg.content_digest().unwrap(),
                content: steer_msg.clone(),
            },
            unprepared_content: steer_msg,
            submitted_placement: MessagePlacement::NextTurn,
            disposition: MessageDisposition::Followup,
            submitted_intent: None,
            from_channel: false,
        })
        .unwrap();
        let handoff_req = RequestId("req_failed_handoff".into());
        let rev = fx
            .owner
            .durable
            .queue()
            .revision(baka.to_owned())
            .await
            .unwrap();
        fx.store
            .data_writer()
            .unwrap()
            .write(PreparedEnqueue {
                session: baka.to_owned(),
                command: QueueCommand {
                    id: FactId::new(),
                    at: UnixMillis(105),
                    expected_revision: rev,
                    edit: QueueEdit::Enqueue {
                        request: Box::new(PreparedRequest {
                            id: handoff_req.clone(),
                            message_id: "m_failed_handoff".into(),
                            enqueue_memory_epoch: None,
                            source: steer_source.reference().clone(),
                            resources: steer_ref,
                            spec: steer_spec,
                            required_tools: Default::default(),
                        }),
                        placement: QueuePlacement::Followup,
                    },
                },
                contents: vec![steer_input, steer_source],
                followup: Some(Followup::Interrupt {
                    run: reader,
                    stop: FactId::new(),
                }),
            })
            .await
            .unwrap();
        fx.finish_run(reader, Terminal::Cancelled, 106).await;

        let queue = fx.owner.durable.queue();
        assert_eq!(
            queue
                .worker_reports(
                    baka.to_owned(),
                    vec![(worker.to_owned(), run)],
                    BTreeSet::new()
                )
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "pending steering handoff keeps report occupied"
        );

        let handoff_run = {
            let _ordered = fx.owner.runs.ordered(baka).await;
            let entry = queue
                .entry(baka.to_owned(), handoff_req.clone())
                .await
                .unwrap()
                .expect("pending handoff");
            let revision = queue.revision(baka.to_owned()).await.unwrap();
            fx.owner
                .durable
                .admit(
                    Admission::new(entry.request.spec, UnixMillis(110), vec![]).with_queue(
                        maka_agent_state::queue::Consume {
                            session: baka.to_owned(),
                            requests: vec![handoff_req],
                            expected_revision: revision,
                        },
                    ),
                )
                .await
                .unwrap()
                .facts[0]
                .run
        };
        (run, handoff_run)
    }

    #[tokio::test]
    async fn report_lifecycle_active_retry_owns_a_mixed_handoff_chain_until_completion() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("mixed_handoff");
        let (run, steering) = steering_handoff_reader(&fx, &baka, &worker).await;
        fx.finish_run(steering, Terminal::Failed, 111).await;
        {
            let _runs = fx.owner.runs.state().await;
            let successor = fx.admit_continuation_run(&baka, steering, 115).await;
            let reader = fx.owner.durable.claim(successor).await.unwrap();
            fx.retire_reader(&reader).await;
        }

        let blocker = fx.claimed_run(&baka, 130).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let wake = wake_request_id(&worker, run);
        let retry = fx
            .consume_report(&baka, blocker.run(), wake.clone(), 140)
            .await;
        let queue = fx.owner.durable.queue();
        queue.rebuild(baka.clone()).await.unwrap();
        assert_eq!(
            queue
                .claimable_completion(
                    baka.clone(),
                    RequestId(finished_run_identity(&worker, run)),
                    Some(wake),
                )
                .await
                .unwrap(),
            None
        );
        fx.owner.wake_baka_pass().await.unwrap();
        assert!(queue.read(baka.clone()).await.unwrap().entries.is_empty());
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );

        fx.finish_run(retry.run(), Terminal::Completed, 142).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        assert!(queue.read(baka).await.unwrap().entries.is_empty());
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn report_lifecycle_full_read_claims_an_exhausted_wake_after_a_retired_retry() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("wake_first");
        fx.create_worker_from(&baka, &worker, "Wake first", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let blocker = fx.claimed_run(&baka, 90).await;
        let run = fx.complete_run(&worker, 100).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let wake = wake_request_id(&worker, run);
        let first = fx
            .consume_report(&baka, blocker.run(), wake.clone(), 105)
            .await;
        fx.finish_run(first.run(), Terminal::Failed, 107).await;
        fx.complete_run(&baka, 108).await;
        let blocker = fx.claimed_run(&baka, 110).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let completion = RequestId(finished_run_identity(&worker, run));
        let retry = fx
            .consume_report(&baka, blocker.run(), completion.clone(), 115)
            .await;
        fx.retire_reader(&retry).await;

        let reader = fx.claimed_run(&baka, 130).await;
        let queue = fx.owner.durable.queue();
        let revision = queue.revision(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            queue
                .claimable_completion(baka.clone(), completion, Some(wake.clone()))
                .await
                .unwrap(),
            Some((revision, wake))
        );
        fx.read_report(&baka, reader.run(), &worker, run).await;
        queue.rebuild(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );
        fx.finish_run(reader.run(), Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        assert!(queue.read(baka).await.unwrap().entries.is_empty());
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn replaced_steering_successor_allows_session_read_to_settle_the_report() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("replaced_steering_successor");
        let (run, successor) = steering_handoff_reader(&fx, &baka, &worker).await;
        let retired = fx.owner.durable.claim(successor).await.unwrap();
        fx.retire_reader(&retired).await;
        drop(retired);

        let later = fx.claimed_run(&baka, 130).await;
        fx.finish_run(later.run(), Terminal::Completed, 131).await;
        let reader = fx.claimed_run(&baka, 140).await;
        fx.read_report(&baka, reader.run(), &worker, run).await;
        fx.finish_run(reader.run(), Terminal::Completed, 141).await;

        let queue = fx.owner.durable.queue();
        queue.rebuild(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        assert!(queue.read(baka).await.unwrap().entries.is_empty());
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn replaced_continuation_successor_redelivers_the_report_once() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("replaced_continuation_successor");
        fx.create_worker_from(&baka, &worker, "Continuation", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;
        let (run, reader) = fx
            .setup_failed_completion_reader_with_reader(&baka, &worker, 100)
            .await;
        let successor = fx.admit_continuation_run(&baka, reader, 110).await;
        let retired = fx.owner.durable.claim(successor).await.unwrap();
        fx.retire_reader(&retired).await;
        drop(retired);

        let blocker = fx.claimed_run(&baka, 130).await;
        let queue = fx.owner.durable.queue();
        fx.owner.wake_baka_pass().await.unwrap();
        let revision = queue.revision(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), revision);
        let retry = fx
            .consume_report(&baka, blocker.run(), wake_request_id(&worker, run), 140)
            .await;
        fx.finish_run(retry.run(), Terminal::Completed, 142).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );
        assert!(queue.read(baka).await.unwrap().entries.is_empty());
        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_steering_interrupt_handoff_recovers_after_later_completed_turn() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("failed_interrupt_handoff");
        let (run, handoff_run) = steering_handoff_reader(&fx, &baka, &worker).await;
        let queue = fx.owner.durable.queue();
        fx.finish_run(handoff_run, Terminal::Failed, 111).await;
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "tip failed handoff stays continuable before a later turn completes"
        );

        let later = fx.admit_run(&baka, 120).await;
        fx.finish_run(later, Terminal::Completed, 121).await;
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Recoverable)])
        );
        let active = fx.admit_run(&baka, 122).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let retry = fx
            .finish_and_admit_pending(&baka, active, 123, wake_request_id(&worker, run), 130)
            .await;
        fx.finish_run(retry, Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn archived_group_work_member_with_pending_review_does_not_block_group_done() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let ok_worker = fx.session_id("group_arch_ok");
        let archived_worker = fx.session_id("group_arch_fail");
        fx.create_worker_from(&baka, &ok_worker, "Member A", Some(&baka))
            .await;
        fx.create_worker_from(&baka, &archived_worker, "Member B", Some(&baka))
            .await;
        fx.watch_worker(&ok_worker, None).await;
        fx.watch_worker(&archived_worker, None).await;

        let (group_id, group_write) = fx
            .owner
            .group_work(
                WorkGroup {
                    id: None,
                    title: "Archived member group".into(),
                    member_session_ids: vec![ok_worker.clone(), archived_worker.clone()],
                    choice_ids: vec![],
                    blocked: false,
                },
                &baka,
            )
            .await
            .unwrap();
        fx.owner
            .store
            .data_writer()
            .unwrap()
            .write(group_write)
            .await
            .unwrap();

        let runs = fx.owner.runs.state().await;
        let ok_run = fx.admit_run(&ok_worker, 100).await;
        fx.finish_run(ok_run, Terminal::Completed, 101).await;
        let ok_comp = finished_run_identity(&ok_worker, ok_run);
        let ok_reader = fx
            .admit_queued_message(&baka, &ok_comp, &format!("m_{ok_comp}"), 102)
            .await;
        fx.finish_run(ok_reader, Terminal::Completed, 103).await;
        drop(runs);
        fx.owner
            .baka
            .mark_completion(&ok_worker, ok_run, true, Some(Terminal::Completed))
            .await
            .unwrap();

        let _fail_run = fx
            .setup_failed_completion_reader(&baka, &archived_worker, 110)
            .await;

        let items = fx.owner.baka_work_items().await.unwrap().items;
        let group = items.iter().find(|item| item.id == group_id).unwrap();
        assert_eq!(group.bucket, WorkBucket::InProgress);

        fx.store
            .set_session_archived::<StoredSessionConfiguration>(&archived_worker, true, 120)
            .await
            .unwrap();
        fx.owner.wake_baka_pass().await.unwrap();

        let items = fx.owner.baka_work_items().await.unwrap().items;
        let group = items.iter().find(|item| item.id == group_id).unwrap();
        assert_eq!(group.bucket, WorkBucket::Done);

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn active_observation_does_not_claim_run_that_finishes_before_render() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("active_obs_toctou");
        fx.create_worker_from(&baka, &worker, "Active TOCTOU", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;

        let run = fx.admit_run(&worker, 100).await;

        let claim = fx.claimed_run(&baka, 105).await;
        let (_lease, scope) = fx.agent_scope(&baka, claim.run()).await;
        let active_observed = crate::service::history_observation_for_tool(
            &fx.owner,
            &scope,
            crate::contract::SessionRead {
                session_id: worker.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            active_observed.run.as_ref().map(|active| active.run_id),
            Some(run)
        );
        assert_eq!(active_observed.latest_run_id, Some(run));

        // Finish the same worker run and fail its initial Baka reader after the active observation.
        fx.finish_run(run, Terminal::Completed, 106).await;
        let comp_id = finished_run_identity(&worker, run);
        let runs = fx.owner.runs.state().await;
        let reader = fx
            .admit_queued_message(&baka, &comp_id, &format!("m_{comp_id}"), 107)
            .await;
        drop(runs);
        fx.owner
            .baka
            .mark_completion(&worker, run, true, Some(Terminal::Completed))
            .await
            .unwrap();
        fx.finish_run(reader, Terminal::Failed, 108).await;

        // Admit a later Baka turn so the failed report is actively claimable, then render
        // from the pre-completion observation: terminal_run must remain None even though the
        // same worker run finished before the overview lookup and shares the tail entry turn_id.
        let claim2 = fx.claimed_run(&baka, 120).await;
        let (_lease2, scope2) = fx.agent_scope(&baka, claim2.run()).await;
        let stale = fx
            .owner
            .render_session_markdown_for_observation(
                &worker,
                active_observed,
                None,
                None,
                None,
                &scope2,
            )
            .await
            .unwrap();
        assert_eq!(stale.terminal_run, None);
        assert!(
            fx.owner
                .durable
                .queue()
                .claimable_completion(
                    baka.clone(),
                    RequestId(comp_id),
                    Some(wake_request_id(&worker, run)),
                )
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::InProgress
        );

        // A fresh observation taken after completion yields terminal_run and settles cleanly.
        let fresh = fx
            .owner
            .render_session_resource_snapshot(&worker, None, None, &scope2)
            .await
            .unwrap();
        assert_eq!(fresh.terminal_run, Some(run));
        fx.owner
            .claim_completion_on_resource_read(&worker, run, &scope2)
            .await
            .unwrap();
        fx.finish_run(claim.run(), Terminal::Completed, 121).await;
        fx.finish_run(claim2.run(), Terminal::Completed, 122).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn failed_checkpoint_handoff_successor_recovers_after_later_completed_turn() {
        use maka_agent_facts::{
            accounting::{ModelEvidence, Outcome},
            composition::{CompositionSurface, RequestComposition},
            context::{
                CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
                ModelClosureProtocol, ModelPurpose, PreparedContextBreakdown, SummaryResult,
                TextSummary,
            },
            durable::{ModelAttemptId, RequestSpec, StepId},
            history_snapshot::RequestSource,
            model::{ModelFinishReason, ModelUsage},
        };
        use maka_plugin_core::operation::OperationCleanup;

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let worker = fx.session_id("checkpoint_handoff_fail");
        fx.create_worker_from(&baka, &worker, "Checkpoint handoff", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;

        let runs = fx.owner.runs.state().await;
        let run = fx.admit_run(&worker, 100).await;
        fx.finish_run(run, Terminal::Completed, 101).await;
        let comp_id = finished_run_identity(&worker, run);
        let reader = fx
            .admit_queued_message(&baka, &comp_id, &format!("m_{comp_id}"), 102)
            .await;
        drop(runs);
        fx.owner
            .baka
            .mark_completion(&worker, run, true, Some(Terminal::Completed))
            .await
            .unwrap();

        // Compact reader into a baseline and complete it before admitting CheckpointHandoff.
        let claim = fx.owner.durable.claim(reader).await.unwrap();
        let view = fx.owner.durable.frontier(reader).await.unwrap();
        let cut = maka_agent_state::session_history::SessionHistory::new(
            fx.owner.store.data_writer().unwrap(),
            fx.owner.run_owner(),
            baka.clone(),
        )
        .capture()
        .await
        .unwrap();
        let empty = ContentBlob::json(&serde_json::json!({})).unwrap();
        let dummy = empty.reference().clone();
        let source_capture = ContentBlob::json(&RequestSource {
            cut: cut.clone(),
            current: cut.clone(),
            current_revision: view.revision,
        })
        .unwrap();
        let provenance = ContentBlob::json(&serde_json::json!({
            "resumeModel": null,
            "compactionRequest": null,
            "codexPreflight": null,
            "routeIdentity": null,
            "requestCompression": null,
            "estimatedInputTokens": 100,
            "breakdown": PreparedContextBreakdown::default(),
            "modelContext": null,
            "previousCheckpointId": null,
        }))
        .unwrap();
        let summary_step = StepId::new();
        let summary_attempt = ModelAttemptId::new();
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: None,
            tools: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
        let summary_req = ContentBlob::json(&RequestSpec {
            schema_version: SCHEMA_VERSION,
            step: summary_step,
            composition: RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context: Vec::new(),
                tool_catalog_digest: dummy.digest.clone(),
                provider_options: None,
                max_output_tokens: None,
            },
            summary_repair_of: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            compaction_recovery: None,
            source_capture: source_capture.reference().clone(),
            source_digest: dummy.digest.clone(),
            effective_source_digest: dummy.digest.clone(),
            provenance: provenance.reference().clone(),
            tool_contracts: None,
            projection: None,
            adjudications: Vec::new(),
            steering: Vec::new(),
            request: dummy.clone(),
            protocol: "maka.agent.native.model/v1".into(),
            protocol_version: 1,
            recovery_contract: dummy.clone(),
            request_contents: vec![dummy.clone()],
            accounting: ModelEvidence {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: fx.connection_id.clone(),
                    connection_slug: "wake-fixture".into(),
                    model: TEST_MODEL.into(),
                },
                model_id: TEST_MODEL.into(),
                purpose: ModelPurpose::Summary,
                quote: None,
            },
        })
        .unwrap();
        let summary_text = "compacted summary body".to_string();
        let closure = serde_json::to_value(&ModelClosureProtocol {
            model_time_ms: Some(10),
            finish_reason: ModelFinishReason::Stop,
            provider_options: None,
            cache_read_reported: None,
            response_id: None,
            model: Some(TEST_MODEL.into()),
            timestamp: None,
            compaction: None,
            summary: Some(SummaryResult::Text {
                summary: TextSummary {
                    text: summary_text.clone(),
                },
            }),
        })
        .unwrap();
        let baseline = ContentBlob::json(&CompactedContext {
            source_capture: source_capture.reference().clone(),
            checkpoint: ContextCheckpoint {
                mode: CheckpointMode::Standalone,
                covered_through: cut.through_sequence,
                source_digest: dummy.digest.clone(),
                previous_checkpoint_id: None,
                summary: CheckpointContent::Text(summary_text),
                summary_step_id: summary_step,
            },
            native: None,
            summary_origin: None,
            memory_projection: None,
            work_facts_delta: None,
        })
        .unwrap();
        fx.owner
            .durable
            .append(
                &claim,
                (&view).into(),
                vec![
                    Change::new(
                        Fact::StepPrepared {
                            step: summary_step,
                            request: summary_req.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        UnixMillis(103),
                    ),
                    Change::new(
                        Fact::ModelAttemptPrepared {
                            attempt: summary_attempt,
                            step: summary_step,
                        },
                        UnixMillis(104),
                    ),
                    Change::new(
                        Fact::ModelAttemptAdmitted {
                            attempt: summary_attempt,
                            upstream: serde_json::json!({}),
                        },
                        UnixMillis(105),
                    ),
                    Change::new(
                        Fact::ModelClosed {
                            attempt: summary_attempt,
                            outcome: Outcome::Success,
                            diagnostic: None,
                            usage: ModelUsage {
                                input_tokens: Some(100),
                                output_tokens: Some(20),
                                cache_read_tokens: None,
                                cache_write_tokens: None,
                                reasoning_tokens: None,
                            },
                            protocol: closure,
                        },
                        UnixMillis(106),
                    ),
                    Change::new(
                        Fact::ModelCleanupObserved {
                            attempt: summary_attempt,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis(107),
                    ),
                    Change::new(
                        Fact::ContextCompacted {
                            baseline: baseline.reference().clone(),
                        },
                        UnixMillis(108),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(109),
                    ),
                ],
                vec![
                    empty,
                    surface,
                    source_capture,
                    provenance,
                    summary_req,
                    baseline,
                ],
            )
            .await
            .unwrap();

        let mut handoff_spec = view.spec.clone();
        handoff_spec.trigger = Trigger::CheckpointHandoff { source: reader };
        let handoff_input =
            ContentBlob::json(&RunInput::CheckpointHandoff { source: reader }).unwrap();
        handoff_spec.input = handoff_input.reference().clone();
        let handoff_admission = Admission::new(handoff_spec, UnixMillis(110), vec![handoff_input]);
        let handoff = handoff_admission.run();
        fx.owner.durable.admit(handoff_admission).await.unwrap();
        fx.finish_run(handoff, Terminal::Failed, 111).await;

        let queue = fx.owner.durable.queue();
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Waiting)]),
            "completed source with a failed CheckpointHandoff tip must stay continuable"
        );

        let later = fx.admit_run(&baka, 120).await;
        fx.finish_run(later, Terminal::Completed, 121).await;
        assert_eq!(
            queue
                .worker_reports(baka.clone(), vec![(worker.clone(), run)], BTreeSet::new())
                .await
                .unwrap(),
            BTreeMap::from([(run, WorkerReportStatus::Recoverable)])
        );
        let active = fx.admit_run(&baka, 122).await;
        fx.owner.wake_baka_pass().await.unwrap();
        let retry = fx
            .finish_and_admit_pending(&baka, active, 123, wake_request_id(&worker, run), 130)
            .await;
        fx.finish_run(retry, Terminal::Completed, 131).await;
        fx.owner.wake_baka_pass().await.unwrap();

        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn multi_chunk_final_reply_read_claims_failed_reader_and_truncated_oversized_reply_does_not()
     {
        use maka_agent_facts::{
            accounting::{ModelEvidence, Outcome},
            composition::{CompositionSurface, RequestComposition},
            context::{ModelClosureProtocol, ModelPurpose, PreparedContextBreakdown},
            durable::{ModelAttemptId, RequestSpec, StepId},
            history_snapshot::RequestSource,
            model::{ModelFinishReason, ModelPart, ModelUsage, TextKind},
        };
        use maka_plugin_core::operation::OperationCleanup;

        async fn append_reply(fx: &WakeFixture, session: &str, run: RunId, body: String, at: i64) {
            let claim = fx.owner.durable.claim(run).await.unwrap();
            let view = fx.owner.durable.frontier(run).await.unwrap();
            let cut = maka_agent_state::session_history::SessionHistory::new(
                fx.owner.store.data_writer().unwrap(),
                fx.owner.run_owner(),
                session.to_owned(),
            )
            .capture()
            .await
            .unwrap();
            let empty = ContentBlob::json(&serde_json::json!({})).unwrap();
            let dummy = empty.reference().clone();
            let source_capture = ContentBlob::json(&RequestSource {
                cut: cut.clone(),
                current: cut,
                current_revision: view.revision,
            })
            .unwrap();
            let provenance = ContentBlob::json(&serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": null,
                "requestCompression": null,
                "estimatedInputTokens": 50,
                "breakdown": PreparedContextBreakdown::default(),
                "modelContext": null,
                "previousCheckpointId": null,
            }))
            .unwrap();
            let step = StepId::new();
            let attempt = ModelAttemptId::new();
            let surface = ContentBlob::json(&CompositionSurface {
                system_prompt: None,
                tools: Vec::new(),
                sources: Vec::new(),
            })
            .unwrap();
            let req = ContentBlob::json(&RequestSpec {
                schema_version: SCHEMA_VERSION,
                step,
                composition: RequestComposition {
                    surface: surface.reference().clone(),
                    dynamic_context: Vec::new(),
                    tool_catalog_digest: dummy.digest.clone(),
                    provider_options: None,
                    max_output_tokens: None,
                },
                summary_repair_of: None,
                required_tool_choice: false,
                required_tool_fallback_of: None,
                compaction_recovery: None,
                source_capture: source_capture.reference().clone(),
                source_digest: dummy.digest.clone(),
                effective_source_digest: dummy.digest.clone(),
                provenance: provenance.reference().clone(),
                tool_contracts: None,
                projection: None,
                adjudications: Vec::new(),
                steering: Vec::new(),
                request: dummy.clone(),
                protocol: "maka.agent.native.model/v1".into(),
                protocol_version: 1,
                recovery_contract: dummy.clone(),
                request_contents: vec![dummy.clone()],
                accounting: ModelEvidence {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: fx.connection_id.clone(),
                        connection_slug: "wake-fixture".into(),
                        model: TEST_MODEL.into(),
                    },
                    model_id: TEST_MODEL.into(),
                    purpose: ModelPurpose::Main,
                    quote: None,
                },
            })
            .unwrap();
            let closure = serde_json::to_value(&ModelClosureProtocol {
                model_time_ms: Some(10),
                finish_reason: ModelFinishReason::Stop,
                provider_options: None,
                cache_read_reported: None,
                response_id: None,
                model: Some(TEST_MODEL.into()),
                timestamp: None,
                compaction: None,
                summary: None,
            })
            .unwrap();
            fx.owner
                .durable
                .append(
                    &claim,
                    (&view).into(),
                    vec![
                        Change::new(
                            Fact::StepPrepared {
                                step,
                                request: req.reference().clone(),
                                adjudications: Vec::new(),
                            },
                            UnixMillis(at),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared { attempt, step },
                            UnixMillis(at + 1),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt,
                                upstream: serde_json::json!({}),
                            },
                            UnixMillis(at + 2),
                        ),
                        Change::new(
                            Fact::ModelObserved {
                                attempt,
                                index: 0,
                                part: ModelPart::Text {
                                    text_kind: TextKind::Text,
                                    text: body.into(),
                                    provider_options: None,
                                },
                                continuation: None,
                            },
                            UnixMillis(at + 3),
                        ),
                        Change::new(
                            Fact::ModelClosed {
                                attempt,
                                outcome: Outcome::Success,
                                diagnostic: None,
                                usage: ModelUsage {
                                    input_tokens: Some(50),
                                    output_tokens: Some(500),
                                    cache_read_tokens: None,
                                    cache_write_tokens: None,
                                    reasoning_tokens: None,
                                },
                                protocol: closure,
                            },
                            UnixMillis(at + 4),
                        ),
                        Change::new(
                            Fact::ModelCleanupObserved {
                                attempt,
                                cleanup: OperationCleanup::Confirmed,
                            },
                            UnixMillis(at + 5),
                        ),
                    ],
                    vec![empty, surface, source_capture, provenance, req],
                )
                .await
                .unwrap();
        }

        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;

        // 1. 48 KiB final reply splits into 2 history chunks (>32 KiB) and is fully covered.
        let worker = fx.session_id("multi_chunk_reply");
        fx.create_worker_from(&baka, &worker, "Long reply", Some(&baka))
            .await;
        fx.watch_worker(&worker, None).await;

        let runs = fx.owner.runs.state().await;
        let run = fx.admit_run(&worker, 100).await;
        let long_reply = format!(
            "HEAD-MARKER
{}
TAIL-MARKER",
            "a".repeat(48 * 1024)
        );
        append_reply(&fx, &worker, run, long_reply, 101).await;
        fx.finish_run(run, Terminal::Completed, 110).await;
        let comp_id = finished_run_identity(&worker, run);
        let reader = fx
            .admit_queued_message(&baka, &comp_id, &format!("m_{comp_id}"), 112)
            .await;
        drop(runs);
        fx.owner
            .baka
            .mark_completion(&worker, run, true, Some(Terminal::Completed))
            .await
            .unwrap();
        fx.finish_run(reader, Terminal::Failed, 113).await;

        let claim = fx.claimed_run(&baka, 120).await;
        let (_lease, scope) = fx.agent_scope(&baka, claim.run()).await;
        let rendered = fx
            .owner
            .render_session_resource_snapshot(&worker, None, None, &scope)
            .await
            .unwrap();
        assert!(rendered.markdown.contains("HEAD-MARKER"));
        assert!(rendered.markdown.contains("TAIL-MARKER"));
        assert_eq!(rendered.terminal_run, Some(run));

        fx.owner
            .claim_completion_on_resource_read(&worker, run, &scope)
            .await
            .unwrap();
        fx.finish_run(claim.run(), Terminal::Completed, 121).await;
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            fx.owner.baka_work_items().await.unwrap().items[0].bucket,
            WorkBucket::Done
        );

        // 2. Oversized (>192 KiB, >6 history pages) final reply is not covered from offset 0 -> no claim.
        let huge_worker = fx.session_id("oversized_reply");
        fx.create_worker_from(&baka, &huge_worker, "Huge reply", Some(&baka))
            .await;
        fx.watch_worker(&huge_worker, None).await;
        let huge_run = fx.admit_run(&huge_worker, 200).await;
        append_reply(&fx, &huge_worker, huge_run, "b".repeat(220 * 1024), 201).await;
        fx.finish_run(huge_run, Terminal::Completed, 210).await;

        let claim2 = fx.claimed_run(&baka, 220).await;
        let (_lease2, scope2) = fx.agent_scope(&baka, claim2.run()).await;
        let huge_rendered = fx
            .owner
            .render_session_resource_snapshot(&huge_worker, None, None, &scope2)
            .await
            .unwrap();
        assert_eq!(huge_rendered.terminal_run, None);

        drop(gate);
        fx.close().await;
    }

    #[tokio::test]
    async fn archived_remote_member_with_failed_reviewing_does_not_enqueue_retry() {
        let fx = WakeFixture::open().await;
        let gate = fx.owner.producer_gate.lock().await;
        let baka = fx.open_baka().await;
        let member = maka_agent_api::contract::WorkMemberRef {
            root_id: "c".repeat(64),
            session_id: fx.session_id("remote_archived_reviewing"),
        };
        let worker = member.qualified_id();
        let binding = Uuid::new_v4();
        fx.owner
            .begin_remote_creation(&baka, &member.root_id, binding, WorkMode::Delegated)
            .await
            .unwrap();
        fx.owner
            .register_remote_creation(
                &baka,
                binding,
                maka_agent_api::contract::cross_root::WorkSnapshot {
                    member: WorkMember {
                        root_id: member.root_id.clone(),
                        session_id: member.session_id.clone(),
                        title: "Archived remote".into(),
                        adopted: false,
                        archived: false,
                        working: false,
                        waiting: false,
                        failed: false,
                        preview: None,
                        updated_at: now(),
                    },
                    output_sequence: 0,
                    run: None,
                    terminal: None,
                    summary: None,
                    interaction: None,
                },
            )
            .await
            .unwrap();

        let review_run = RunId::new();
        let wake = wake_request_id(&worker, review_run);
        let runs = fx.owner.runs.state().await;
        let reader = fx
            .admit_queued_message(&baka, &wake.0, &format!("m_{}", wake.0), 100)
            .await;
        fx.finish_run(reader, Terminal::Failed, 101).await;
        drop(runs);

        let key = watch_key(&worker);
        let (rev, watch) = fx.owner.baka.read::<Watch>(&key).await.unwrap();
        let mut watch = watch.unwrap();
        watch.reviewing.insert(review_run, Terminal::Completed);
        let snapshot = &mut watch.remote.as_mut().unwrap().snapshot;
        snapshot.run = Some(review_run);
        snapshot.terminal = Some(Terminal::Completed);
        snapshot.member.archived = true;
        fx.owner
            .baka
            .storage
            .batch(vec![Baka::mutation(key, rev, &watch).unwrap()])
            .await
            .unwrap();

        let later = fx.admit_run(&baka, 105).await;
        fx.finish_run(later, Terminal::Completed, 106).await;

        let queue = fx.owner.durable.queue();
        assert_eq!(
            queue
                .worker_reports(
                    baka.clone(),
                    vec![(worker.clone(), review_run)],
                    BTreeSet::new()
                )
                .await
                .unwrap(),
            BTreeMap::from([(review_run, WorkerReportStatus::Recoverable)])
        );
        let rev_before = queue.revision(baka.clone()).await.unwrap();
        fx.owner.wake_baka_pass().await.unwrap();
        assert_eq!(
            queue.revision(baka.clone()).await.unwrap(),
            rev_before,
            "archived remote member must not enqueue a stale retry"
        );
        assert!(
            queue
                .entry(baka, RequestId(finished_run_identity(&worker, review_run)))
                .await
                .unwrap()
                .is_none()
        );

        drop(gate);
        fx.close().await;
    }
}
