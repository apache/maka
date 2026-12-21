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

use super::scheduler::Retry;
use super::*;
use maka_agent_state::{SessionQuiescenceGuard, unarchived_descendants_in_tx};
use maka_event_log::{
    StoreError,
    root_store::SessionArchive,
    sessions::SessionRetirement,
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::operation::RecoveryRef;
use std::collections::BTreeMap;
use tokio::time::Instant;

enum RetirementFailure {
    Retryable(String),
    Permanent(String),
}

impl RetirementFailure {
    fn retryable(error: impl ToString) -> Self {
        Self::Retryable(error.to_string())
    }

    fn permanent(error: impl ToString) -> Self {
        Self::Permanent(error.to_string())
    }

    fn store_is_retryable(error: &StoreError) -> bool {
        matches!(Self::classify(error), Self::Retryable(_))
    }

    fn classify(error: &StoreError) -> Self {
        match Self::leaf(error) {
            StoreError::RollbackFailed { .. } => Self::permanent(error),
            StoreError::WriterBusy | StoreError::SessionBusy | StoreError::OperationUnknown => {
                Self::retryable(error)
            }
            StoreError::CommitUnknown(cause) if Self::sqlite_is_retryable(cause) => {
                Self::retryable(error)
            }
            StoreError::Sqlite(cause) if Self::sqlite_is_retryable(cause) => Self::retryable(error),
            StoreError::Io(cause) if Self::io_is_retryable(cause) => Self::retryable(error),
            _ => Self::permanent(error),
        }
    }

    fn sqlite_is_retryable(error: &rusqlite::Error) -> bool {
        matches!(
            error,
            rusqlite::Error::SqliteFailure(failure, _)
                if matches!(
                    failure.code,
                    rusqlite::ErrorCode::DatabaseBusy
                        | rusqlite::ErrorCode::DatabaseLocked
                        | rusqlite::ErrorCode::OperationInterrupted
                        | rusqlite::ErrorCode::SystemIoFailure
                        | rusqlite::ErrorCode::DiskFull
                        | rusqlite::ErrorCode::CannotOpen
                )
        )
    }

    fn io_is_retryable(error: &std::io::Error) -> bool {
        matches!(
            error.kind(),
            std::io::ErrorKind::Interrupted
                | std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::ConnectionReset
        )
    }

    fn leaf(error: &StoreError) -> &StoreError {
        match error {
            StoreError::Shared(inner)
            | StoreError::StatementRejected { cause: inner, .. }
            | StoreError::CompletionUnresolved { cause: inner } => Self::leaf(inner),
            error => error,
        }
    }
}

impl From<StoreError> for RetirementFailure {
    fn from(error: StoreError) -> Self {
        Self::classify(&error)
    }
}

impl From<super::goal::GoalRetirementError> for RetirementFailure {
    fn from(error: super::goal::GoalRetirementError) -> Self {
        match error {
            super::goal::GoalRetirementError::Permanent(error) => Self::Permanent(error),
            super::goal::GoalRetirementError::Retryable(error) => Self::Retryable(error),
        }
    }
}

/// Coalesces retirement work per Session. A request that arrives while a task
/// owns the slot only marks it for another pass and wakes the task; the owner
/// observes that mark before releasing the slot, so the request cannot be
/// dropped in the gap between the task finishing and its slot being removed.
#[derive(Default)]
pub(super) struct RetirementSlots {
    slots: std::sync::Mutex<BTreeMap<String, RetirementSlot>>,
}

struct RetirementSlot {
    token: Arc<()>,
    wake: Arc<tokio::sync::Notify>,
    rerun: bool,
}

struct Reservation {
    token: Arc<()>,
    wake: Arc<tokio::sync::Notify>,
}

impl RetirementSlots {
    fn reserve(&self, session: &str) -> Option<Reservation> {
        let mut slots = self.lock();
        match slots.get_mut(session) {
            Some(slot) => {
                slot.rerun = true;
                slot.wake.notify_one();
                None
            }
            None => {
                let token = Arc::new(());
                let wake = Arc::new(tokio::sync::Notify::new());
                slots.insert(
                    session.to_owned(),
                    RetirementSlot {
                        token: token.clone(),
                        wake: wake.clone(),
                        rerun: false,
                    },
                );
                Some(Reservation { token, wake })
            }
        }
    }

    fn settle(&self, session: &str, token: &Arc<()>) -> bool {
        let mut slots = self.lock();
        match slots.get_mut(session) {
            Some(slot) if Arc::ptr_eq(&slot.token, token) => {
                if slot.rerun {
                    slot.rerun = false;
                    true
                } else {
                    slots.remove(session);
                    false
                }
            }
            _ => false,
        }
    }

    fn release(&self, session: &str, token: &Arc<()>) {
        let mut slots = self.lock();
        if slots
            .get(session)
            .is_some_and(|slot| Arc::ptr_eq(&slot.token, token))
        {
            slots.remove(session);
        }
    }

    fn take_rerun(&self, session: &str, token: &Arc<()>) -> bool {
        let mut slots = self.lock();
        match slots.get_mut(session) {
            Some(slot) if Arc::ptr_eq(&slot.token, token) => std::mem::take(&mut slot.rerun),
            _ => false,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, RetirementSlot>> {
        self.slots.lock().unwrap_or_else(|error| error.into_inner())
    }
}

struct InFlightRetirement {
    owner: Arc<Owner>,
    session: String,
    token: Arc<()>,
    wake: Arc<tokio::sync::Notify>,
    armed: bool,
}

impl InFlightRetirement {
    fn settle(&mut self) -> bool {
        let rerun = self
            .owner
            .retirements_in_flight
            .settle(&self.session, &self.token);
        if !rerun {
            self.armed = false;
        }
        rerun
    }

    fn take_rerun(&self) -> bool {
        self.owner
            .retirements_in_flight
            .take_rerun(&self.session, &self.token)
    }
}

impl Drop for InFlightRetirement {
    fn drop(&mut self) {
        if self.armed {
            self.owner
                .retirements_in_flight
                .release(&self.session, &self.token);
        }
    }
}

impl Owner {
    pub async fn change_session(
        self: &Arc<Self>,
        input: ChangeSession,
        _operation: &RecoveryRef,
    ) -> Result<NativeMutation<SessionChanged>, String> {
        if !self.owns(&input.session_id) {
            return Ok(session_rejected(Rejection::SessionUnavailable));
        }
        if matches!(input.action, SessionAction::Archive) {
            self.bot.load().await.map_err(|error| error.to_string())?;
        }
        let mut cascade_descendants =
            matches!(input.action, SessionAction::Archive) && self.bot.is(&input.session_id);
        let producer = if matches!(input.action, SessionAction::Restore) || cascade_descendants {
            Some(Arc::new(self.producer_gate.clone().lock_owned().await))
        } else {
            None
        };
        if cascade_descendants {
            self.bot.load().await.map_err(|error| error.to_string())?;
            cascade_descendants = self.bot.is(&input.session_id);
        }
        let (descendants, ordered) = loop {
            if self.stop.is_cancelled() {
                return Ok(session_rejected(Rejection::Closed));
            }
            let descendants = if cascade_descendants {
                self.durable
                    .unarchived_descendants(&self.prefix, &input.session_id)
                    .await
                    .map_err(|error| error.to_string())?
            } else {
                Vec::new()
            };
            let mut lock_ids = BTreeSet::new();
            lock_ids.insert(input.session_id.clone());
            lock_ids.extend(descendants.iter().cloned());
            let mut ordered = Vec::with_capacity(lock_ids.len());
            for id in &lock_ids {
                ordered.push(Arc::new(self.runs.ordered(id).await));
            }
            if !cascade_descendants {
                break (descendants, ordered);
            }
            let refreshed = self
                .durable
                .unarchived_descendants(&self.prefix, &input.session_id)
                .await
                .map_err(|error| error.to_string())?;
            if refreshed == descendants {
                break (descendants, ordered);
            }
        };
        {
            let runs = self.runs.state().await;
            if runs.closing || self.stop.is_cancelled() {
                return Ok(session_rejected(Rejection::Closed));
            }
            if std::iter::once(&input.session_id)
                .chain(&descendants)
                .any(|id| runs.busy(id) || self.mcp_projects.has_any_client(id))
            {
                return Ok(session_rejected(Rejection::Busy));
            }
        }
        if matches!(input.action, SessionAction::Remove)
            && self
                .store
                .session_retirement(&input.session_id)
                .await
                .map_err(|error| error.to_string())?
                .is_some_and(SessionRetirement::removes)
        {
            self.finish_removed_session(
                input.session_id.clone(),
                &tokio::runtime::Handle::current(),
            );
            return Ok(NativeMutation::Returned(SessionChanged::Removed {
                session_id: input.session_id,
            }));
        }
        let guard = self
            .durable
            .quiescence_guard(self.run_owner(), input.session_id.clone())
            .map_err(|error| error.to_string())?;
        if !guard
            .observe()
            .await
            .map_err(|error| error.to_string())?
            .is_quiescent()
        {
            return Ok(session_rejected(Rejection::Busy));
        }
        let mut additional_guards = Vec::with_capacity(descendants.len());
        for descendant in &descendants {
            let descendant_guard = self
                .durable
                .quiescence_guard(self.run_owner(), descendant.clone())
                .map_err(|error| error.to_string())?;
            if !descendant_guard
                .observe()
                .await
                .map_err(|error| error.to_string())?
                .is_quiescent()
            {
                return Ok(session_rejected(Rejection::Busy));
            }
            additional_guards.push(descendant_guard);
        }
        let Some(mut record) = self
            .canonical_catalog()?
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(session_rejected(Rejection::SessionUnavailable));
        };
        if record.metadata.revision != input.expected_revision {
            return Ok(NativeMutation::Returned(SessionChanged::RevisionConflict {
                expected: input.expected_revision,
                actual: record.metadata.revision,
            }));
        }
        if !matches!(input.action, SessionAction::Restore) {
            for id in std::iter::once(&input.session_id).chain(&descendants) {
                self.titles
                    .cancel_and_wait(id)
                    .await
                    .map_err(|()| "agent_session_change_unknown".to_owned())?;
            }
        }
        if record.metadata.archived && matches!(input.action, SessionAction::Restore) {
            self.retire_caller_completions(&input.session_id).await?;
        }
        let writer = guard.data_writer().clone();
        let statement = SessionLifecycle {
            owner: self.clone(),
            guard,
            additional_guards,
            ordered,
            producer: cascade_descendants.then(|| producer.clone()).flatten(),
            cleanup: matches!(input.action, SessionAction::Remove)
                .then(tokio::runtime::Handle::current),
            cascade_root: cascade_descendants
                .then(|| (self.prefix.clone(), input.session_id.clone())),
        };
        match input.action {
            SessionAction::Remove => match self
                .store
                .prepare_session_removal(
                    &input.session_id,
                    input.expected_revision,
                    &writer,
                    statement,
                )
                .await
            {
                Ok((_, change)) => Ok(NativeMutation::Commit {
                    value: SessionChanged::Removed {
                        session_id: input.session_id,
                    },
                    change,
                }),
                Err(error) => session_change_error(error),
            },
            SessionAction::Archive | SessionAction::Restore => match self
                .store
                .prepare_sessions_archived::<serde_json::Value, _>(
                    SessionArchive {
                        id: &input.session_id,
                        expected: input.expected_revision,
                        additional: &descendants,
                        archived: matches!(input.action, SessionAction::Archive),
                        now: now(),
                    },
                    &writer,
                    statement,
                )
                .await
            {
                Ok((metadata, change)) => {
                    record.metadata = metadata;
                    Ok(NativeMutation::Commit {
                        value: SessionChanged::Changed {
                            session: Box::new(crate::service::summary(self, record)?),
                        },
                        change,
                    })
                }
                Err(error) => session_change_error(error),
            },
        }
    }

    fn finish_removed_session(self: &Arc<Self>, session: String, runtime: &tokio::runtime::Handle) {
        if self.stop.is_cancelled() {
            return;
        }
        let Some(reservation) = self.retirements_in_flight.reserve(&session) else {
            return;
        };
        let owner = self.clone();
        let mut in_flight = InFlightRetirement {
            owner: owner.clone(),
            session: session.clone(),
            token: reservation.token,
            wake: reservation.wake,
            armed: true,
        };
        let mut attempt = Some(self.workers.spawn_on(
            {
                let owner = owner.clone();
                let session = session.clone();
                let wake = in_flight.wake.clone();
                async move { owner.finish_removed_session_inner(&session, &wake).await }
            },
            runtime,
        ));
        let supervisor_runtime = runtime.clone();
        self.producers.spawn_on(
            async move {
                let mut reported = false;
                let mut retry = None;
                loop {
                    if owner.stop.is_cancelled() {
                        return;
                    }
                    let attempt = match attempt.take() {
                        Some(attempt) => attempt,
                        None => {
                            let Some(producer) = owner.producer().await else {
                                return;
                            };
                            let workers = owner.workers.clone();
                            let task_owner = owner.clone();
                            let task_session = session.clone();
                            let task_wake = in_flight.wake.clone();
                            let attempt = workers.spawn_on(
                                async move {
                                    task_owner
                                        .finish_removed_session_inner(&task_session, &task_wake)
                                        .await
                                },
                                &supervisor_runtime,
                            );
                            drop(producer);
                            attempt
                        }
                    };
                    let outcome = tokio::select! {
                        _ = owner.stop.cancelled() => return,
                        outcome = attempt => outcome,
                    };
                    let outcome = match outcome {
                        Ok(outcome) => outcome,
                        Err(error) => {
                            tracing::error!(%session, %error, "Session retirement task failed");
                            return;
                        }
                    };
                    match outcome {
                        Ok(()) => {
                            if !in_flight.settle() {
                                return;
                            }
                            reported = false;
                            retry = None;
                        }
                        Err(RetirementFailure::Permanent(error)) => {
                            tracing::error!(%session, %error, "Session retirement cannot settle");
                            if !in_flight.settle() {
                                return;
                            }
                            reported = false;
                            retry = None;
                        }
                        Err(RetirementFailure::Retryable(error)) => {
                            if reported {
                                tracing::debug!(
                                    %session,
                                    %error,
                                    "Session retirement remains unsettled; retrying"
                                );
                            } else {
                                tracing::warn!(
                                    %session,
                                    %error,
                                    "Session retirement remains unsettled; retrying"
                                );
                                reported = true;
                            }
                            let next = Retry::after_failure(retry, Instant::now());
                            retry = Some(next);
                            tokio::select! {
                                _ = owner.stop.cancelled() => return,
                                _ = in_flight.wake.notified() => {
                                    in_flight.take_rerun();
                                    retry = None;
                                }
                                _ = tokio::time::sleep_until(next.at()) => {}
                            }
                        }
                    }
                }
            },
            runtime,
        );
    }
    async fn finish_removed_session_inner(
        &self,
        session: &str,
        wake: &tokio::sync::Notify,
    ) -> Result<(), RetirementFailure> {
        let mut changed = self.store.subscribe_session(session)?;
        let guard = self
            .durable
            .quiescence_guard(self.run_owner(), session.into())?;
        loop {
            changed.borrow_and_update();
            if self.stop.is_cancelled() {
                return Ok(());
            }
            match self.store.session_retirement(session).await {
                Ok(Some(SessionRetirement::Removed)) => {
                    self.retire_goal(session)
                        .await
                        .map_err(RetirementFailure::from)?;
                    return Ok(());
                }
                Ok(None) => return Ok(()),
                Ok(Some(SessionRetirement::Removing)) => {}
                Ok(Some(_)) => {
                    return Err(RetirementFailure::permanent(
                        "agent_session_retirement_changed",
                    ));
                }
                Err(error) => return Err(RetirementFailure::from(error)),
            }
            if guard.observe().await?.is_quiescent() {
                tokio::select! {
                    _ = self.stop.cancelled() => return Ok(()),
                    _ = wake.notified() => continue,
                    result = self.store.wait_session_retirement_work(session) => {
                        result.map_err(RetirementFailure::from)?;
                    }
                }
                if !guard.observe().await?.is_quiescent() {
                    continue;
                }
                let ready = self.store.session_retirement_ready(session).await?;
                if ready {
                    self.executors
                        .remove_sessions(&[session.to_owned()])
                        .await
                        .map_err(RetirementFailure::retryable)?;
                    self.retire_goal(session)
                        .await
                        .map_err(RetirementFailure::from)?;
                    self.durable
                        .release_removed_session(self.run_owner(), session.to_owned())
                        .await?;
                    match self.store.finish_session_retirement(session).await {
                        Ok(SessionRetirement::Removed) => return Ok(()),
                        Ok(SessionRetirement::Removing) => {}
                        Ok(_) => {
                            return Err(RetirementFailure::permanent(
                                "agent_session_retirement_changed",
                            ));
                        }
                        Err(error) => return Err(RetirementFailure::from(error)),
                    }
                }
            }
            tokio::select! {
                _ = self.stop.cancelled() => return Ok(()),
                _ = wake.notified() => {}
                result = changed.changed() => result.map_err(RetirementFailure::from)?,
            }
        }
    }
    pub(super) fn recover_removed_sessions(self: &Arc<Self>) {
        let owner = self.clone();
        self.producers.spawn(async move {
            let mut after = None;
            let mut reported = false;
            let mut retry = None;
            loop {
                if owner.stop.is_cancelled() {
                    return;
                }
                let result = {
                    let Some(_producer) = owner.producer().await else {
                        return;
                    };
                    owner.recover_removed_sessions_page(&mut after).await
                };
                match result {
                    Ok(true) => {
                        reported = false;
                        retry = None;
                    }
                    Ok(false) => return,
                    Err(error) if !RetirementFailure::store_is_retryable(&error) => {
                        tracing::error!(%error, "Session retirement recovery is unavailable");
                        return;
                    }
                    Err(error) => {
                        if reported {
                            tracing::debug!(
                                %error,
                                "Session retirement recovery is unavailable; retrying"
                            );
                        } else {
                            tracing::warn!(
                                %error,
                                "Session retirement recovery is unavailable; retrying"
                            );
                            reported = true;
                        }
                        let next = Retry::after_failure(retry, Instant::now());
                        retry = Some(next);
                        tokio::select! {
                            _ = owner.stop.cancelled() => return,
                            _ = tokio::time::sleep_until(next.at()) => {}
                        }
                    }
                }
            }
        });
    }
    async fn recover_removed_sessions_page(
        self: &Arc<Self>,
        after: &mut Option<String>,
    ) -> Result<bool, StoreError> {
        let runtime = tokio::runtime::Handle::current();
        let sessions = self
            .store
            .pending_session_retirements(after.as_deref())
            .await?;
        if sessions.is_empty() {
            return Ok(false);
        }
        for session in &sessions {
            if self.owns(session) {
                self.finish_removed_session(session.clone(), &runtime);
            }
        }
        *after = sessions.last().cloned();
        Ok(true)
    }
    pub(super) async fn reconcile_removed_goals(&self) -> Result<(), String> {
        let sessions = {
            let _gate = self.goals.gate.lock().await;
            self.goals
                .repository
                .schedule()
                .await
                .map_err(|error| error.to_string())?
                .sessions
                .into_keys()
                .collect::<Vec<_>>()
        };
        let mut errors = Vec::new();
        for session in sessions {
            if self.stop.is_cancelled() {
                return Ok(());
            }
            match self.store.session_retirement(&session).await {
                Ok(Some(SessionRetirement::Removed)) => {
                    if let Err(error) = self.retire_goal(&session).await {
                        errors.push(format!("{session}: {error}"));
                    }
                }
                Ok(_) => {}
                Err(error) => errors.push(format!("{session}: {error}")),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }
}
struct SessionLifecycle {
    guard: SessionQuiescenceGuard,
    additional_guards: Vec<SessionQuiescenceGuard>,
    ordered: Vec<Arc<runs::Ordered>>,
    producer: Option<Arc<tokio::sync::OwnedMutexGuard<()>>>,
    owner: Arc<Owner>,
    cleanup: Option<tokio::runtime::Handle>,
    cascade_root: Option<(String, String)>,
}
impl Statement for SessionLifecycle {
    type Value = (Arc<Owner>, String, Option<tokio::runtime::Handle>);
    type Output = ();
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained: Vec<Arc<dyn std::marker::Send + Sync>> = self
            .ordered
            .iter()
            .cloned()
            .map(|ordered| ordered as Arc<dyn std::marker::Send + Sync>)
            .collect();
        if let Some(producer) = &self.producer {
            retained.push(producer.clone());
        }
        retained
    }
    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        let (changed, notification) = if self.cleanup.is_some() {
            let released = self
                .owner
                .durable
                .artifacts()
                .retire_session_in_transaction(connection, &self.guard, &self.owner.store)?;
            (released.changed, released.notification)
        } else {
            self.guard.validate(connection)?;
            for extra in &self.additional_guards {
                extra.validate(connection)?;
            }
            if let Some((prefix, root)) = &self.cascade_root
                && !unarchived_descendants_in_tx(connection, prefix, root)?.is_empty()
            {
                return Err(StoreError::SessionBusy);
            }
            (false, Notification::NONE)
        };
        Ok(Prepared {
            value: (
                self.owner.clone(),
                self.guard.session().to_owned(),
                self.cleanup.clone(),
            ),
            changed,
            notification: notification.with_topic(maka_event_log::CommitTopic::Queue),
        })
    }
    fn committed((owner, session, cleanup): Self::Value) {
        owner.bot.session_changed(&session);
        if let Some(runtime) = cleanup {
            owner.finish_removed_session(session, &runtime);
        }
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
fn session_rejected(reason: Rejection) -> NativeMutation<SessionChanged> {
    NativeMutation::Returned(SessionChanged::Rejected { reason })
}
fn session_change_error(error: StoreError) -> Result<NativeMutation<SessionChanged>, String> {
    Ok(match error {
        StoreError::SessionRevisionConflict { expected, actual } => {
            NativeMutation::Returned(SessionChanged::RevisionConflict { expected, actual })
        }
        StoreError::SessionBusy => session_rejected(Rejection::Busy),
        StoreError::SessionNotFound | StoreError::SessionRetired => {
            session_rejected(Rejection::SessionUnavailable)
        }
        error => return Err(format!("agent_session_change_unknown: {error}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai, reply};
    use rusqlite::{ErrorCode, ffi};
    use std::time::Duration;

    async fn wait_for(label: &str, mut check: impl AsyncFnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !check().await {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
    }

    fn sqlite_failure(code: ErrorCode) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(
            ffi::Error {
                code,
                extended_code: 0,
            },
            None,
        )
    }

    fn sqlite(code: ErrorCode) -> StoreError {
        StoreError::Sqlite(sqlite_failure(code))
    }

    #[test]
    fn retirement_failure_retries_only_transient_store_errors() {
        for error in [
            StoreError::WriterBusy,
            StoreError::SessionBusy,
            StoreError::OperationUnknown,
            StoreError::CommitUnknown(sqlite_failure(ErrorCode::DatabaseBusy)),
            StoreError::Io(std::io::Error::from(std::io::ErrorKind::Interrupted)),
            sqlite(ErrorCode::DatabaseBusy),
            sqlite(ErrorCode::DatabaseLocked),
            sqlite(ErrorCode::OperationInterrupted),
            sqlite(ErrorCode::SystemIoFailure),
            sqlite(ErrorCode::DiskFull),
            sqlite(ErrorCode::CannotOpen),
        ] {
            assert!(RetirementFailure::store_is_retryable(&error), "{error:?}");
        }
        for error in [
            StoreError::UnsupportedDatabase,
            StoreError::SessionNotFound,
            StoreError::SessionRetired,
            StoreError::ConnectionClosed,
            StoreError::InvalidTransition("foreign".into()),
            StoreError::Poisoned,
            StoreError::Migration("failed".into()),
            StoreError::Initialization,
            StoreError::Shared(Arc::new(StoreError::Poisoned)),
            StoreError::CommitUnknown(rusqlite::Error::InvalidQuery),
            StoreError::Io(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
            StoreError::Io(std::io::Error::other("unclassified")),
            StoreError::RollbackFailed {
                cause: Arc::new(sqlite(ErrorCode::DatabaseBusy)),
                cleanup: rusqlite::Error::InvalidQuery,
            },
            sqlite(ErrorCode::DatabaseCorrupt),
            sqlite(ErrorCode::NotADatabase),
        ] {
            assert!(!RetirementFailure::store_is_retryable(&error), "{error:?}");
        }
    }

    #[test]
    fn retirement_failure_classifies_wrapped_causes() {
        for error in [
            StoreError::Shared(Arc::new(sqlite(ErrorCode::DatabaseBusy))),
            StoreError::StatementRejected {
                diagnostic: "write rejected".into(),
                cause: Arc::new(sqlite(ErrorCode::DatabaseBusy)),
            },
            StoreError::CompletionUnresolved {
                cause: Arc::new(sqlite(ErrorCode::DatabaseBusy)),
            },
        ] {
            assert!(RetirementFailure::store_is_retryable(&error), "{error:?}");
        }
        assert!(!RetirementFailure::store_is_retryable(
            &StoreError::RollbackFailed {
                cause: Arc::new(sqlite(ErrorCode::DatabaseBusy)),
                cleanup: rusqlite::Error::InvalidQuery,
            }
        ));
        assert!(!RetirementFailure::store_is_retryable(&StoreError::Shared(
            Arc::new(StoreError::RollbackFailed {
                cause: Arc::new(sqlite(ErrorCode::DatabaseBusy)),
                cleanup: rusqlite::Error::InvalidQuery,
            })
        )));
    }

    #[test]
    fn deterministic_goal_errors_stop_retiring() {
        assert!(matches!(
            super::super::goal::GoalRetirementError::from(maka_goal::goal::Error::Invalid(
                "corrupt schedule".into()
            )),
            super::super::goal::GoalRetirementError::Permanent(_)
        ));
        assert!(matches!(
            super::super::goal::GoalRetirementError::from(maka_goal::goal::Error::Storage(
                maka_plugin_core::storage::StoreError::Retired
            )),
            super::super::goal::GoalRetirementError::Permanent(_)
        ));
        assert!(matches!(
            super::super::goal::GoalRetirementError::from(maka_goal::goal::Error::Storage(
                maka_plugin_core::storage::StoreError::Unavailable("busy".into())
            )),
            super::super::goal::GoalRetirementError::Retryable(_)
        ));
    }

    #[test]
    fn retirement_slots_observe_a_rerun_before_releasing() {
        let slots = RetirementSlots::default();
        let first = slots
            .reserve("session")
            .expect("first request owns the slot");
        assert!(slots.reserve("session").is_none(), "duplicate coalesces");
        assert!(slots.settle("session", &first.token));
        assert!(!slots.settle("session", &first.token));

        let second = slots.reserve("session").expect("fresh reservation");
        assert!(!Arc::ptr_eq(&first.token, &second.token));
        slots.release("session", &first.token);
        assert!(
            slots.reserve("session").is_none(),
            "an old task must not release the new slot"
        );
        assert!(slots.settle("session", &second.token));
        assert!(!slots.settle("session", &second.token));
        assert!(slots.reserve("session").is_some());
    }

    #[test]
    fn retirement_slots_consume_wake_rerun_once() {
        let slots = RetirementSlots::default();
        let first = slots.reserve("session").expect("first reservation");
        assert!(slots.reserve("session").is_none(), "duplicate coalesces");
        assert!(slots.take_rerun("session", &first.token));
        assert!(!slots.take_rerun("session", &first.token));
        assert!(!slots.settle("session", &first.token));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn active_retirement_keeps_host_awake_until_work_releases() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await;
        let mut fixture = Boundary::open(mock, false).await;
        let session = fixture
            .create_session_with_tools("retirement work fence", &[])
            .await;
        let seed_session = session.clone();
        let (store, fence) = fixture
            .reactivate_external_with_root_seed(None, async move |store| {
                let fence = store
                    .try_session_work_fence(&seed_session)
                    .await
                    .unwrap()
                    .expect("work fence");
                let db = store
                    .owned_root()
                    .unwrap()
                    .canonical_path()
                    .join(maka_event_log::root::ROOT_DATABASE);
                let connection = rusqlite::Connection::open(db).unwrap();
                connection
                    .execute(
                        "INSERT INTO session_retirements(session_id, remove_session, completed)
                         VALUES (?1, 1, 0)",
                        rusqlite::params![&seed_session],
                    )
                    .unwrap();
                drop(connection);
                (store.clone(), fence)
            })
            .await;

        wait_for("active retirement", || async {
            !fixture.is_idle(false).await
        })
        .await;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                !fixture.is_idle(false).await,
                "active retirement must keep the Host awake"
            );
        }
        assert!(
            store
                .pending_session_retirements(None)
                .await
                .unwrap()
                .contains(&session)
        );

        drop(fence);
        wait_for("retirement completion", || async {
            !store
                .pending_session_retirements(None)
                .await
                .unwrap()
                .contains(&session)
        })
        .await;
        wait_for("idle after retirement", || async {
            fixture.is_idle(false).await
        })
        .await;
        let db = store
            .owned_root()
            .unwrap()
            .canonical_path()
            .join(maka_event_log::root::ROOT_DATABASE);
        let (remove_session, completed) = rusqlite::Connection::open(db)
            .unwrap()
            .query_row(
                "SELECT remove_session, completed FROM session_retirements WHERE session_id = ?1",
                rusqlite::params![&session],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
            )
            .unwrap();
        assert!(remove_session && completed);
    }
}
