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
use maka_agent_state::{
    SessionQuiescenceGuard, room::lifecycle::RoomHomes, session_catalog::promote_to_conversations,
    unarchived_descendants_in_tx,
};
use maka_event_log::{
    StoreError,
    root_store::{SessionArchive, SessionRemoval},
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
        self.prepare_lifecycle(input, None).await
    }

    pub(super) async fn prepare_lifecycle(
        self: &Arc<Self>,
        input: ChangeSession,
        work: Option<LifecycleWork>,
    ) -> Result<NativeMutation<SessionChanged>, String> {
        if !self.owns(&input.session_id) {
            return Ok(session_rejected(Rejection::SessionUnavailable));
        }
        let removing = matches!(
            input.action,
            SessionAction::Remove | SessionAction::RemoveKeepMembers
        );
        if removing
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
        let mut additional = Vec::new();
        let mut restore = Vec::new();
        let room_homes = if record.is_room {
            let mut homes = self
                .rooms()?
                .homes(&input.session_id)
                .await
                .map_err(|error| error.to_string())?;
            let confirmed: BTreeSet<_> = input.confirmed_member_ids.into_iter().collect();
            for member in &mut homes.members {
                match input.action {
                    SessionAction::Archive if !member.shared && !member.archived => {
                        member.archived = true;
                        additional.push(member.session.clone());
                    }
                    SessionAction::Restore if member.archived_with_room => {
                        member.archived = false;
                        additional.push(member.session.clone());
                    }
                    SessionAction::Remove
                        if !member.shared && confirmed.contains(&member.session) =>
                    {
                        additional.push(member.session.clone())
                    }
                    SessionAction::RemoveKeepMembers if member.archived => {
                        member.archived = false;
                        restore.push(member.session.clone());
                    }
                    _ => {}
                }
            }
            Some(homes)
        } else {
            if matches!(input.action, SessionAction::RemoveKeepMembers) {
                return Ok(session_rejected(Rejection::SessionUnavailable));
            }
            None
        };
        if matches!(input.action, SessionAction::Archive) {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        let mut cascade_descendants =
            matches!(input.action, SessionAction::Archive) && self.baka.is(&input.session_id);
        let producer = if matches!(input.action, SessionAction::Restore)
            || cascade_descendants
            || !restore.is_empty()
        {
            Some(Arc::new(self.producer_gate.clone().lock_owned().await))
        } else {
            None
        };
        if cascade_descendants {
            self.baka.load().await.map_err(|error| error.to_string())?;
            cascade_descendants = self.baka.is(&input.session_id);
        }
        // Scheduler ticks lock producer -> scheduler -> session ordering.
        let mut schedule_gate = if record.is_room
            && matches!(
                input.action,
                SessionAction::Archive | SessionAction::Remove | SessionAction::RemoveKeepMembers
            ) {
            Some(Arc::new(self.scheduler.gate.clone().lock_owned().await))
        } else {
            None
        };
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
                additional.clone()
            };
            let mut lock_ids = BTreeSet::new();
            lock_ids.insert(input.session_id.clone());
            lock_ids.extend(descendants.iter().chain(&restore).cloned());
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
        let guard = self
            .durable
            .quiescence_guard(self.run_owner(), input.session_id.clone())
            .map_err(|error| error.to_string())?;
        if !self
            .observe_quiescence_with_repair(&guard)
            .await?
            .admits_run()
        {
            return Ok(session_rejected(Rejection::Busy));
        }
        let mut additional_guards = Vec::with_capacity(descendants.len());
        for descendant in &descendants {
            let descendant_guard = self
                .durable
                .quiescence_guard(self.run_owner(), descendant.clone())
                .map_err(|error| error.to_string())?;
            if !self
                .observe_quiescence_with_repair(&descendant_guard)
                .await?
                .admits_run()
            {
                return Ok(session_rejected(Rejection::Busy));
            }
            additional_guards.push(descendant_guard);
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
            for id in std::iter::once(&input.session_id).chain(&descendants) {
                self.retire_caller_completions(id).await?;
            }
        }
        for id in &restore {
            self.retire_caller_completions(id).await?;
        }
        let writer = guard.data_writer().clone();
        let is_room = matches!(
            input.action,
            SessionAction::Archive | SessionAction::Remove | SessionAction::RemoveKeepMembers
        ) && self
            .rooms()?
            .exists(&input.session_id)
            .await
            .map_err(|error| error.to_string())?;
        let room_schedule = if is_room {
            Some((
                input.session_id.clone(),
                match input.action {
                    SessionAction::Archive => scheduler::RoomScheduleLifecycle::Archived,
                    SessionAction::Remove | SessionAction::RemoveKeepMembers => {
                        scheduler::RoomScheduleLifecycle::Removed
                    }
                    SessionAction::Restore => unreachable!("filtered above"),
                },
            ))
        } else {
            None
        };
        if room_schedule.is_none() {
            schedule_gate = None;
        }
        let statement = SessionLifecycle {
            work,
            owner: self.clone(),
            guard,
            additional_guards,
            ordered,
            producer: cascade_descendants.then(|| producer.clone()).flatten(),
            cleanup: removing.then(tokio::runtime::Handle::current),
            room_homes,
            action: input.action,
            room_schedule,
            schedule_gate,
            cascade_root: cascade_descendants
                .then(|| (self.prefix.clone(), input.session_id.clone())),
        };
        match input.action {
            SessionAction::Remove | SessionAction::RemoveKeepMembers => match self
                .store
                .prepare_session_removal(
                    SessionRemoval {
                        id: &input.session_id,
                        expected: input.expected_revision,
                        additional: &descendants,
                        restore: &restore,
                        now: now(),
                    },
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
            if guard.observe().await?.admits_run() {
                tokio::select! {
                    _ = self.stop.cancelled() => return Ok(()),
                    _ = wake.notified() => continue,
                    result = self.store.wait_session_retirement_work(session) => {
                        result.map_err(RetirementFailure::from)?;
                    }
                }
                if !guard.observe().await?.admits_run() {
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
pub(super) enum LifecycleWork {
    LeaveRoom(String),
}

struct SessionLifecycle {
    room_homes: Option<RoomHomes>,
    action: SessionAction,
    room_schedule: Option<(String, scheduler::RoomScheduleLifecycle)>,
    schedule_gate: Option<Arc<tokio::sync::OwnedMutexGuard<()>>>,
    work: Option<LifecycleWork>,
    guard: SessionQuiescenceGuard,
    additional_guards: Vec<SessionQuiescenceGuard>,
    ordered: Vec<Arc<runs::Ordered>>,
    producer: Option<Arc<tokio::sync::OwnedMutexGuard<()>>>,
    owner: Arc<Owner>,
    cleanup: Option<tokio::runtime::Handle>,
    cascade_root: Option<(String, String)>,
}
impl Owner {
    fn sync_removed_guest_bindings(
        self: &Arc<Self>,
        session: String,
        bindings: Vec<maka_agent_state::room::guest::RemovedGuestBinding>,
        runtime: &tokio::runtime::Handle,
    ) {
        if bindings.is_empty() || self.stop.is_cancelled() {
            return;
        }
        let owner = self.clone();
        self.workers.spawn_on(
            async move {
                let Ok(network) = owner.network() else {
                    return;
                };
                for binding in bindings {
                    if owner.stop.is_cancelled() {
                        return;
                    }
                    if binding.is_default {
                        let at = i64::try_from(now()).unwrap_or(0);
                        if let Err(error) = network
                            .sync_unbound_guest_agent(&binding.membership_id, at)
                            .await
                        {
                            tracing::debug!(
                                membership_id = %binding.membership_id,
                                %session,
                                %error,
                                "deferred remote default guest agent unbind after local session removal"
                            );
                        }
                    } else if let Err(error) = network
                        .core(
                            &binding.membership_id,
                            maka_agent_state::room::core::CoreRequest::Detach {
                                session_id: session.clone(),
                            },
                        )
                        .await
                    {
                        tracing::debug!(
                            membership_id = %binding.membership_id,
                            %session,
                            %error,
                            "failed to detach removed local session from remote joined room"
                        );
                    }
                }
            },
            runtime,
        );
    }
}

impl Statement for SessionLifecycle {
    type Value = (
        Arc<Owner>,
        String,
        Option<Vec<String>>,
        Option<tokio::runtime::Handle>,
        Option<String>,
        Vec<(
            String,
            Vec<maka_agent_state::room::guest::RemovedGuestBinding>,
        )>,
        Option<scheduler::RoomLifecycleSync>,
    );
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
        if let Some(gate) = &self.schedule_gate {
            retained.push(gate.clone());
        }
        retained
    }
    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        if let Some(homes) = &self.room_homes {
            homes.validate(connection)?;
            if matches!(self.action, SessionAction::Archive | SessionAction::Restore) {
                for guard in &self.additional_guards {
                    homes.mark_archived(
                        connection,
                        guard.session(),
                        matches!(self.action, SessionAction::Archive),
                    )?;
                }
            }
        } else if matches!(self.action, SessionAction::Restore) {
            connection.execute(
                "UPDATE agent_room_members SET archived_with_room=0 WHERE member_session=? AND archived_with_room=1",
                [self.guard.session()],
            )?;
        }
        let mut leaving = None;
        let (changed, notification, guest_bindings) = if self.cleanup.is_some() {
            let mut affected = Vec::new();
            let mut notification = Notification::NONE;
            let mut removed = Vec::new();
            if let Some(homes) = &self.room_homes {
                for member in &homes.members {
                    if self
                        .additional_guards
                        .binary_search_by(|guard| guard.session().cmp(&member.session))
                        .is_err()
                    {
                        promote_to_conversations(connection, &member.session, None)?;
                        affected.push(member.session.clone());
                    }
                }
            }
            let mut room_stmt = connection.prepare_cached(
                "SELECT DISTINCT session FROM agent_room_members WHERE member_session = ?1",
            )?;
            let at = i64::try_from(now()).unwrap_or(0);
            for guard in std::iter::once(&self.guard).chain(&self.additional_guards) {
                let released = self
                    .owner
                    .durable
                    .artifacts()
                    .retire_session_in_transaction(connection, guard, &self.owner.store)?;
                notification = notification.combine(released.notification);
                let session = guard.session();
                for room in room_stmt.query_map([session], |row| row.get::<_, String>(0))? {
                    affected.push(room?);
                }
                connection.execute(
                    "DELETE FROM agent_room_members WHERE member_session = ?1",
                    [session],
                )?;
                let (guest_changed, bindings) =
                    maka_agent_state::room::guest::detach_removed_local_session_in_tx(
                        connection, session, at,
                    )?;
                if guest_changed {
                    affected.push(session.to_owned());
                }
                removed.push((session.to_owned(), bindings));
            }
            if !affected.is_empty() {
                notification = notification.combine(Notification::METADATA.with_sessions(affected));
            }
            (true, notification, removed)
        } else {
            for guard in std::iter::once(&self.guard).chain(&self.additional_guards) {
                guard.validate_settled(connection)?;
            }
            let mut archive_room_notice = Notification::NONE;
            if matches!(self.action, SessionAction::Archive) {
                let mut room_stmt = connection.prepare_cached(
                    "SELECT DISTINCT session FROM agent_room_members WHERE member_session = ?1",
                )?;
                let mut rooms = Vec::new();
                for guard in std::iter::once(&self.guard).chain(&self.additional_guards) {
                    for room in
                        room_stmt.query_map([guard.session()], |row| row.get::<_, String>(0))?
                    {
                        rooms.push(room?);
                    }
                }
                if !rooms.is_empty() {
                    archive_room_notice = Notification::METADATA.with_sessions(rooms);
                }
            }
            if let Some((prefix, root)) = &self.cascade_root {
                if !unarchived_descendants_in_tx(connection, prefix, root)?.is_empty() {
                    return Err(StoreError::SessionBusy);
                }
                let result =
                    self.owner
                        .retire_baka_work(connection, root, self.guard.data_writer())?;
                (
                    result.changed,
                    result.notification.combine(archive_room_notice),
                    Vec::new(),
                )
            } else {
                match &self.work {
                    Some(LifecycleWork::LeaveRoom(membership)) => {
                        let notification = maka_agent_state::room::guest::leave_and_archive_in_tx(
                            connection,
                            membership,
                            self.guard.session(),
                            now() as i64,
                        )?;
                        leaving = Some(membership.clone());
                        (true, notification.combine(archive_room_notice), Vec::new())
                    }
                    None => (false, archive_room_notice, Vec::new()),
                }
            }
        };
        let (changed, notification, schedule_sync) =
            if let Some((room_id, lifecycle)) = &self.room_schedule {
                match scheduler::room_lifecycle_sync(
                    &self.owner.scheduler,
                    self.guard.data_writer(),
                    connection,
                    room_id,
                    *lifecycle,
                )? {
                    Some(sync) => (
                        changed || sync.changed,
                        notification.combine(sync.notification),
                        Some(sync.value),
                    ),
                    None => (changed, notification, None),
                }
            } else {
                (changed, notification, None)
            };
        Ok(Prepared {
            value: (
                self.owner.clone(),
                self.guard.session().to_owned(),
                (!matches!(self.action, SessionAction::Restore)).then(|| {
                    self.additional_guards
                        .iter()
                        .map(|g| g.session().to_owned())
                        .collect()
                }),
                self.cleanup.clone(),
                leaving,
                guest_bindings,
                schedule_sync,
            ),
            changed,
            notification: notification.with_topic(maka_event_log::CommitTopic::Queue),
        })
    }
    fn committed(
        (owner, session, retired, cleanup, leaving, guest_bindings, schedule_sync): Self::Value,
    ) {
        owner.baka.sessions_changed(&session, retired.as_deref());
        if let Some(sync) = schedule_sync {
            sync.commit();
        }
        if let Some(membership) = leaving {
            owner
                .network
                .as_ref()
                .expect("Room transport checked before archive")
                .leave_committed(&membership);
        }
        if let Some(runtime) = cleanup {
            for (removed, bindings) in guest_bindings {
                owner.sync_removed_guest_bindings(removed.clone(), bindings, &runtime);
                owner.finish_removed_session(removed, &runtime);
            }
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stopped_conversation_keeps_held_messages_through_archive_and_restore() {
        use crate::owner::settings_test_support::{last_user, tool_call, tools_after_last_user};
        use maka_event_log::connection::Query;
        use serde_json::{Value, json};

        let target = Arc::new(std::sync::OnceLock::<String>::new());
        let peer_target = target.clone();
        let read_report = Arc::new(tokio::sync::Notify::new());
        let reported = read_report.clone();
        let mock = mock_ai(Arc::new(Script::default()), move |_, request, n| {
            let target = peer_target.get().cloned();
            let reported = reported.clone();
            async move {
                if last_user(&request).contains("long job") {
                    std::future::pending::<()>().await;
                }
                if last_user(&request).contains("tell the other one")
                    && tools_after_last_user(&request) == 0
                {
                    return tool_call(
                        format!("send-{n}"),
                        "SessionSend",
                        json!({"sessionId": target.unwrap(), "message": "peer report"}),
                    );
                }
                if serde_json::to_string(&request.messages)
                    .unwrap()
                    .contains("peer report")
                    && !last_user(&request).contains("tell the other one")
                {
                    reported.notify_one();
                }
                reply("ok")
            }
        })
        .await;
        let fx = Boundary::open(mock, false).await;
        let stopped = fx.create_session_with_tools("Stopped", &[]).await;
        target.set(stopped.clone()).unwrap();
        let peer = fx.create_session_with_tools("Peer", &["SessionSend"]).await;
        let entries =
            async || fx.query("queue", json!({"sessionId": stopped})).await["entries"].clone();
        let stop_with_held_input = async || {
            let sent = fx.send(&stopped, json!("long job")).await;
            let work = json!({
                "sessionId": stopped,
                "target": {"kind": "message", "messageId": sent["messageId"]}
            });
            let state = async || fx.query("work", work.clone()).await["execution"].clone();
            wait_for("the run", async || {
                state().await["state"]["kind"] == "running"
            })
            .await;
            let run = state().await["runId"].clone();
            fx.mutate("stop", json!({"sessionId": stopped, "runId": run}))
                .await;
            wait_for("the stop", async || {
                state().await["state"]["kind"] == "cancelled"
                    && fx.query("observe", json!({"sessionId": stopped})).await["run"].is_null()
            })
            .await;
            let sent = fx.send(&peer, json!("tell the other one")).await;
            fx.wait_done(&peer, &sent).await;
            fx.wait_idle(&peer).await;
            let held = entries().await;
            assert_eq!(held.as_array().unwrap().len(), 1, "{held}");
            assert_eq!(held[0]["kind"], "held", "{held}");
            held
        };
        let change = async |action: &str| {
            let revision = fx.owner.session(&stopped).await.unwrap().revision;
            fx.mutate(
                "changeSession",
                json!({"sessionId": stopped, "expectedRevision": revision, "action": action}),
            )
            .await
        };

        let held = stop_with_held_input().await;
        let archived = change("archive").await;
        assert_eq!(archived["kind"], "changed", "{archived}");
        assert!(fx.owner.session(&stopped).await.unwrap().archived);
        let restored = change("restore").await;
        assert_eq!(restored["kind"], "changed", "{restored}");
        assert_eq!(entries().await, held);
        let sent = fx.send(&stopped, json!("carry on")).await;
        fx.wait_done(&stopped, &sent).await;
        fx.wait_idle(&stopped).await;
        tokio::time::timeout(Duration::from_secs(5), read_report.notified())
            .await
            .expect("the next run reads the held message");
        assert_eq!(entries().await, json!([]));

        stop_with_held_input().await;
        assert_eq!(change("archive").await["kind"], "changed");
        let removed = change("remove").await;
        assert_eq!(removed["kind"], "removed", "{removed}");
        assert!(
            fx.owner
                .store
                .get_session::<Value>(&stopped)
                .await
                .unwrap()
                .is_none()
        );
        struct QueuedItems(String);
        impl Query for QueuedItems {
            type Output = i64;
            fn execute(self, db: &rusqlite::Connection) -> Result<i64, StoreError> {
                Ok(db.query_row(
                    "SELECT COUNT(*) FROM agent_queue_items WHERE session = ?1",
                    [&self.0],
                    |row| row.get(0),
                )?)
            }
        }
        let data = fx.owner.store.data_writer().unwrap();
        wait_for("removal to clear the queue", async || {
            data.query(QueuedItems(stopped.clone())).await.unwrap() == 0
        })
        .await;
        fx.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn room_lifecycle_only_retires_exclusive_home_agents() {
        use serde_json::{Value, json};

        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await;
        let fx = Boundary::open(mock, false).await;
        let create = async |title: &str, home: Option<&str>| {
            let mut input = json!({
                "title": title, "labels": [],
                "workspace": { "kind": "directory", "path": fx.ws_path }
            });
            if let Some(room) = home {
                input["homeRoom"] = json!({"kind":"local", "roomSessionId":room});
                input["backend"] = fx.backend();
            } else {
                input["kind"] = json!("room");
            }
            let result = fx.mutate("create", input).await;
            assert_eq!(result["kind"], "created", "{result}");
            result["session"]["id"].as_str().unwrap().to_owned()
        };
        let manage = async |room: &str, action: Value| {
            fx.mutate("roomManage", json!({"sessionId":room, "action":action}))
                .await
        };
        let change = async |session: &str, action: &str| {
            let revision = fx.owner.session(session).await.unwrap().revision;
            let result = fx
                .mutate(
                    "changeSession",
                    json!({
                        "sessionId":session, "expectedRevision":revision, "action":action
                    }),
                )
                .await;
            assert_eq!(
                result["kind"],
                if action.starts_with("remove") {
                    "removed"
                } else {
                    "changed"
                },
                "{result}"
            );
        };

        let room = create("Project", None).await;
        let other = create("Other", None).await;
        let exclusive = create("Builder", Some(&room)).await;
        let shared = create("Shared", Some(&room)).await;
        let separate = create("Archived independently", Some(&room)).await;
        let detached = create("Detached", Some(&room)).await;
        let private = create("Private", Some(&room)).await;
        let retained = create("Retained", Some(&other)).await;
        let moved = create("Moved", Some(&room)).await;
        let existing = fx.create_session_with_tools("Existing", &[]).await;
        manage(
            &room,
            json!({
                "kind":"add_members",
                "memberSessionIds":[exclusive,shared,separate,detached,existing,private,moved]
            }),
        )
        .await;
        let sent = fx.send(&existing, json!("An existing conversation")).await;
        fx.wait_done(&existing, &sent).await;
        let sent = fx.send(&private, json!("Direct message")).await;
        fx.wait_done(&private, &sent).await;
        manage(
            &other,
            json!({"kind":"add_members","memberSessionIds":[shared,retained,moved]}),
        )
        .await;
        let removed = manage(
            &room,
            json!({"kind":"remove_members","memberSessionIds":[detached,existing,private,moved]}),
        )
        .await;
        assert_eq!(removed["archived"], json!([detached]));
        assert_eq!(removed["promoted"], json!([moved]), "{removed}");
        assert!(
            fx.owner
                .session(&moved)
                .await
                .unwrap()
                .configuration
                .home_room
                .is_none()
        );
        assert!(!fx.owner.session(&private).await.unwrap().archived);
        assert!(fx.owner.session(&detached).await.unwrap().archived);
        assert!(!fx.owner.session(&existing).await.unwrap().archived);
        change(&detached, "restore").await;
        assert!(
            fx.owner
                .session(&detached)
                .await
                .unwrap()
                .configuration
                .home_room
                .is_none()
        );

        change(&other, "archive").await;
        change(&separate, "archive").await;
        change(&room, "archive").await;
        assert!(fx.owner.session(&exclusive).await.unwrap().archived);
        assert!(!fx.owner.session(&shared).await.unwrap().archived);
        change(&room, "restore").await;
        let restored = fx.owner.session(&exclusive).await.unwrap();
        assert!(!restored.archived);
        assert_eq!(
            restored.configuration.home_room,
            Some(HomeRoomRef::Local {
                room_session_id: room.clone()
            })
        );
        assert!(fx.owner.session(&separate).await.unwrap().archived);

        let preview = manage(&room, json!({"kind":"preview_removal"})).await;
        let mut expected = [exclusive.clone(), separate.clone()];
        expected.sort();
        assert_eq!(preview["exclusiveSessionIds"], json!(expected));
        assert!(!fx.owner.session(&shared).await.unwrap().archived);
        let late = create("New since preview", Some(&room)).await;
        manage(
            &room,
            json!({"kind":"add_members","memberSessionIds":[late]}),
        )
        .await;
        let removed = fx.mutate("changeSession", json!({
            "sessionId":room, "expectedRevision":fx.owner.session(&room).await.unwrap().revision,
            "action":"remove", "confirmedMemberIds":preview["exclusiveSessionIds"]
        })).await;
        assert_eq!(removed["kind"], "removed", "{removed}");
        let unconfirmed = fx.owner.session(&late).await.unwrap();
        assert!(!unconfirmed.archived && unconfirmed.configuration.home_room.is_none());
        for id in [&exclusive, &separate] {
            assert!(
                fx.owner
                    .store
                    .get_session::<Value>(id)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let survivor = fx.owner.session(&shared).await.unwrap();
        assert!(!survivor.archived && survivor.configuration.home_room.is_none());

        change(&other, "restore").await;
        let restored_room = fx.query("roomState", json!({"sessionId": other})).await;
        assert!(
            restored_room["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|member| member["sessionId"] == shared)
        );
        change(&other, "archive").await;
        assert!(fx.owner.session(&retained).await.unwrap().archived);
        change(&other, "remove_keep_members").await;
        let kept = fx.owner.session(&retained).await.unwrap();
        assert!(!kept.archived && kept.configuration.home_room.is_none());
        fx.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn removing_and_archiving_room_member_updates_room_watchers_and_preserves_history() {
        use maka_agent_facts::{
            durable::{RunId, UnixMillis},
            room::{RoomAuthor, RoomPosition},
        };
        use maka_agent_state::room::{Post, RoomStore};
        use maka_event_log::connection::Query;

        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await;
        let fixture = Boundary::open(mock, false).await;
        let room_id = fixture.create_session_with_tools("Project Room", &[]).await;
        let member_id = fixture
            .create_session_with_tools("Builder Agent", &[])
            .await;

        let data = fixture.owner.store.data_writer().unwrap();
        let rooms = RoomStore::new(data.clone(), fixture.owner.run_owner());
        data.write(rooms.create_statement(room_id.clone()))
            .await
            .unwrap();
        data.write(rooms.add_members_statement(
            room_id.clone(),
            vec![member_id.clone()],
            UnixMillis(100),
        ))
        .await
        .unwrap();
        data.write(rooms.rename_member_statement(
            room_id.clone(),
            None,
            member_id.clone(),
            "Nick Builder".into(),
        ))
        .await
        .unwrap();
        data.write(
            rooms.post_statement(Post {
                session: room_id.clone(),
                id: "msg_builder_1".into(),
                at: UnixMillis(101),
                author: RoomAuthor::Session {
                    execution: ExecutionIdentity {
                        session_id: member_id.clone(),
                        turn_id: "turn_1".into(),
                        run_id: RunId::new(),
                    },
                },
                content: serde_json::from_value(serde_json::json!({
                    "text": "Historical message from Builder"
                }))
                .unwrap(),
                reply_to: None,
                mentions: Vec::new(),
                deliveries: Vec::new(),
                published_evidence: Vec::new(),
            }),
        )
        .await
        .unwrap();

        let invite_hash = [5u8; 32];
        rooms
            .issue_invite(maka_agent_state::room::invite::Invite {
                id: "inv_lifecycle_wm".into(),
                room: room_id.clone(),
                hash: invite_hash,
                label: "Guest".into(),
                mode: "collaborate".into(),
                max_uses: 1,
                expires_at: u64::MAX / 2,
            })
            .await
            .unwrap();
        let membership_id = rooms
            .redeem(
                "inv_lifecycle_wm".into(),
                invite_hash,
                maka_agent_state::room::invite::Redemption {
                    peer: "peer_lifecycle".into(),
                    join_id: "join_lifecycle".into(),
                    name: "Guest".into(),
                    agent: None,
                },
            )
            .await
            .unwrap();
        let membership = rooms
            .membership("peer_lifecycle", &membership_id)
            .await
            .unwrap();

        let preview = fixture
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId":room_id, "action":{"kind":"preview_removal"}
                }),
            )
            .await;
        assert_eq!(preview["externalHumanCount"], 1);
        assert_eq!(preview["exclusiveSessionIds"], serde_json::json!([]));

        let mut room_sub = fixture.owner.store.subscribe_session(&room_id).unwrap();
        let (_, rev_initial) = rooms.watch_watermark(&room_id).await.unwrap();
        let wm_initial = membership.watermark(&data).await.unwrap();

        // 1. Archive member: wakes room watcher, bumps agent_rooms.revision (remote watermark),
        //    updates watch_revision, and marks member archived.
        room_sub.borrow_and_update();
        let res = fixture
            .mutate(
                "changeSession",
                serde_json::json!({
                    "sessionId": member_id,
                    "action": "archive",
                    "expectedRevision": 1
                }),
            )
            .await;
        assert_eq!(res["kind"], "changed", "archive response: {res}");
        tokio::time::timeout(Duration::from_secs(2), room_sub.changed())
            .await
            .expect("room watcher notified on member archive")
            .unwrap();
        let (_, rev_archived) = rooms.watch_watermark(&room_id).await.unwrap();
        assert_ne!(rev_archived, rev_initial);
        let wm_archived = membership.watermark(&data).await.unwrap();
        assert!(
            wm_archived.revision > wm_initial.revision,
            "changeSession archive (prepared.rs) must advance Membership::watermark().revision"
        );
        let archived_state = rooms.state(&room_id).await.unwrap();
        assert!(
            archived_state
                .members
                .iter()
                .any(|m| m.session_id == member_id && m.archived && m.title == "Nick Builder")
        );

        // 2. Restore member: wakes room watcher again, advances remote watermark, restores archived=false.
        room_sub.borrow_and_update();
        let res = fixture
            .mutate(
                "changeSession",
                serde_json::json!({
                    "sessionId": member_id,
                    "action": "restore",
                    "expectedRevision": 2
                }),
            )
            .await;
        assert_eq!(res["kind"], "changed", "restore response: {res}");
        tokio::time::timeout(Duration::from_secs(2), room_sub.changed())
            .await
            .expect("room watcher notified on member restore")
            .unwrap();
        let (_, rev_restored) = rooms.watch_watermark(&room_id).await.unwrap();
        assert_ne!(rev_restored, rev_archived);
        let wm_restored = membership.watermark(&data).await.unwrap();
        assert!(
            wm_restored.revision > wm_archived.revision,
            "changeSession restore (prepared.rs) must advance Membership::watermark().revision"
        );
        let restored_state = rooms.state(&room_id).await.unwrap();
        assert!(
            restored_state
                .members
                .iter()
                .any(|m| m.session_id == member_id && !m.archived)
        );

        // 3. Remove member: deletes agent_room_members in the commit tx, wakes watcher,
        //    removes member from roomState.members, and keeps historical message readable.
        room_sub.borrow_and_update();
        let res = fixture
            .mutate(
                "changeSession",
                serde_json::json!({
                    "sessionId": member_id,
                    "action": "remove",
                    "expectedRevision": 3
                }),
            )
            .await;
        assert_eq!(res["kind"], "removed", "remove response: {res}");
        tokio::time::timeout(Duration::from_secs(2), room_sub.changed())
            .await
            .expect("room watcher notified on member removal")
            .unwrap();
        let (_, rev_removed) = rooms.watch_watermark(&room_id).await.unwrap();
        assert_ne!(rev_removed, rev_restored);

        struct MemberRowCount(String);
        impl Query for MemberRowCount {
            type Output = i64;
            fn execute(self, db: &rusqlite::Connection) -> Result<i64, StoreError> {
                Ok(db.query_row(
                    "SELECT COUNT(*) FROM agent_room_members WHERE member_session = ?1",
                    [&self.0],
                    |row| row.get(0),
                )?)
            }
        }
        assert_eq!(
            data.query(MemberRowCount(member_id.clone())).await.unwrap(),
            0
        );
        let after_state = rooms.state(&room_id).await.unwrap();
        assert!(
            !after_state
                .members
                .iter()
                .any(|m| m.session_id == member_id)
        );

        let page = rooms
            .page(room_id.clone(), None, RoomPosition::Tail, 20)
            .await
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].content.text,
            "Historical message from Builder"
        );
        assert!(matches!(
            &page.items[0].author,
            RoomAuthor::Session { execution } if execution.session_id == member_id
        ));

        fixture.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn removing_session_bound_to_joined_rooms_cleans_local_actors_and_syncs_remote_unbind() {
        use super::super::joined_rooms::{Publication, RoomJoinSource, RoomNetwork, RoomReceiver};
        use futures_util::stream::BoxStream;
        use maka_agent_facts::room::RoomCore;
        use maka_agent_state::room::{
            core::CoreRequest,
            guest::{BeginJoin, Change as GuestChange, Home, Joined, Update as GuestUpdate},
            projection::{RoomProjection, RoomRequest},
        };
        use maka_event_log::connection::Query;
        use std::sync::Mutex;

        #[derive(Default)]
        struct RecordingRoomNetwork {
            default_unbinds: Mutex<Vec<(String, Option<String>)>>,
            core_detaches: Mutex<Vec<(String, String)>>,
        }

        impl RoomNetwork for RecordingRoomNetwork {
            fn bind(&self, _receiver: RoomReceiver) {}
            fn direct_only(&self) -> Result<bool, String> {
                Ok(false)
            }
            fn preview<'a>(
                &'a self,
                _: &'a str,
            ) -> BoxFuture<'a, Result<RoomInvitePreview, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn watch<'a>(&'a self, _: &'a str) -> BoxStream<'a, Result<RoomWatermark, String>> {
                Box::pin(futures_util::stream::empty())
            }
            fn request<'a>(
                &'a self,
                _: &'a str,
                _: RoomRequest,
            ) -> BoxFuture<'a, Result<RoomProjection, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn publish<'a>(
                &'a self,
                _: &'a str,
                _: Publication,
                _: Vec<u8>,
            ) -> BoxFuture<'a, Result<String, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: &'a str,
            ) -> BoxFuture<'a, Result<(String, Vec<u8>), String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn set_avatar<'a>(
                &'a self,
                _: &'a str,
                _: bool,
                _: Option<Vec<u8>>,
            ) -> BoxFuture<'a, Result<Option<String>, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn join<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Option<String>,
                _: Option<String>,
                _: RoomJoinSource,
            ) -> BoxFuture<'a, Result<RoomJoined, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn leave_committed(&self, _: &str) {}
            fn issue<'a>(
                &'a self,
                _: &'a str,
                _: InviteMode,
                _: u32,
                _: u64,
            ) -> BoxFuture<'a, Result<RoomInviteCreated, String>> {
                Box::pin(async { Err("unused".into()) })
            }
            fn core<'a>(
                &'a self,
                id: &'a str,
                request: CoreRequest,
            ) -> BoxFuture<'a, Result<RoomCore, String>> {
                if let CoreRequest::Detach { session_id } = request {
                    self.core_detaches
                        .lock()
                        .unwrap()
                        .push((id.to_owned(), session_id));
                }
                Box::pin(async {
                    Ok(RoomCore {
                        layout: maka_room_runtime::RoomLayout::chat(),
                        actors: Vec::new(),
                    })
                })
            }
            fn update_guest_agent<'a>(
                &'a self,
                id: &'a str,
                local_session_id: Option<String>,
                _agent_title: Option<String>,
                _at: i64,
            ) -> BoxFuture<'a, Result<Option<String>, String>> {
                self.default_unbinds
                    .lock()
                    .unwrap()
                    .push((id.to_owned(), local_session_id));
                Box::pin(async { Ok(None) })
            }
        }

        let network = Arc::new(RecordingRoomNetwork::default());
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await;
        let fixture = Boundary::open_with_room_network(mock, network.clone()).await;
        let removed_session = fixture.create_session_with_tools("Guest Agent", &[]).await;
        let keep_session = fixture.create_session_with_tools("Keep Agent", &[]).await;
        let data = fixture.owner.store.data_writer().unwrap();

        let j_default = data
            .write(BeginJoin {
                home: Home {
                    peer_id: "peer_default".into(),
                    root_id: "root_default".into(),
                },
                invite_id: "inv_def_rm".into(),
                room_id: "remote_def".into(),
                room_title: "Remote Default".into(),
                home_name: "Host A".into(),
                mode: "collaborate".into(),
                routes_json: r#"{"relays":[]}"#.into(),
                local_session_id: Some(removed_session.clone()),
                human_display_name: "Alice".into(),
                at: 100,
            })
            .await
            .unwrap();
        data.write(GuestUpdate {
            membership_id: "mem_default".into(),
            change: GuestChange::Activate {
                new_agent: false,
                join_id: j_default.join_id,
                routes_json: None,
            },
            at: 101,
        })
        .await
        .unwrap();

        let j_attached = data
            .write(BeginJoin {
                home: Home {
                    peer_id: "peer_attached".into(),
                    root_id: "root_attached".into(),
                },
                invite_id: "inv_att_rm".into(),
                room_id: "remote_att".into(),
                room_title: "Remote Attached".into(),
                home_name: "Host B".into(),
                mode: "collaborate".into(),
                routes_json: r#"{"relays":[]}"#.into(),
                local_session_id: Some(keep_session.clone()),
                human_display_name: "Alice".into(),
                at: 102,
            })
            .await
            .unwrap();
        data.write(GuestUpdate {
            membership_id: "mem_attached".into(),
            change: GuestChange::Activate {
                new_agent: false,
                join_id: j_attached.join_id,
                routes_json: None,
            },
            at: 103,
        })
        .await
        .unwrap();
        data.write(GuestUpdate {
            membership_id: "mem_attached".into(),
            change: GuestChange::Attach(removed_session.clone()),
            at: 104,
        })
        .await
        .unwrap();

        struct SeedWake;
        impl Statement for SeedWake {
            type Value = ();
            type Output = ();
            fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                db.execute(
                    "INSERT INTO agent_room_guest_wakes(membership_id,op_id,message,settled)
                     VALUES('mem_default','op_rm_wake','msg_1',0)",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::NONE,
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        data.write(SeedWake).await.unwrap();

        let res = fixture
            .mutate(
                "changeSession",
                serde_json::json!({
                    "sessionId": removed_session,
                    "action": "remove",
                    "expectedRevision": 1
                }),
            )
            .await;
        assert_eq!(res["kind"], "removed", "remove response: {res}");

        // Local bindings and unsettled default wakes are cleaned immediately in the removal tx.
        assert_eq!(
            data.query(Joined("mem_default".into()))
                .await
                .unwrap()
                .unwrap()
                .local_session_id,
            None
        );
        assert_eq!(
            data.query(Joined("mem_attached".into()))
                .await
                .unwrap()
                .unwrap()
                .local_session_id
                .as_deref(),
            Some(keep_session.as_str())
        );

        struct CheckLocalClean(String);
        impl Query for CheckLocalClean {
            type Output = (i64, i64, String);
            fn execute(self, db: &rusqlite::Connection) -> Result<Self::Output, StoreError> {
                let remaining: i64 = db.query_row(
                    "SELECT COUNT(*) FROM agent_joined_room_actors WHERE local_session_id = ?1",
                    [&self.0],
                    |row| row.get(0),
                )?;
                let settled: i64 = db.query_row(
                    "SELECT settled FROM agent_room_guest_wakes WHERE op_id = 'op_rm_wake'",
                    [],
                    |row| row.get(0),
                )?;
                let terminal: String = db.query_row(
                    "SELECT terminal FROM agent_room_guest_wakes WHERE op_id = 'op_rm_wake'",
                    [],
                    |row| row.get(0),
                )?;
                Ok((remaining, settled, terminal))
            }
        }
        let (remaining, settled, terminal) = data
            .query(CheckLocalClean(removed_session.clone()))
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(settled, 1);
        assert_eq!(terminal, r#""cancelled""#);

        // Remote RoomNetwork receives both default unbind (is_default=1) and CoreRequest::Detach (is_default=0).
        wait_for("remote default unbind and non-default detach", || async {
            let unbinds = network.default_unbinds.lock().unwrap().len();
            let detaches = network.core_detaches.lock().unwrap().len();
            unbinds == 1 && detaches == 1
        })
        .await;
        assert_eq!(
            *network.default_unbinds.lock().unwrap(),
            vec![("mem_default".into(), None)]
        );
        assert_eq!(
            *network.core_detaches.lock().unwrap(),
            vec![("mem_attached".into(), removed_session)]
        );

        fixture.shutdown().await;
    }
}
