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
use maka_agent_state::{SessionQuiescenceGuard, unarchived_descendants_in_tx};
use maka_event_log::{
    StoreError,
    root_store::SessionArchive,
    sessions::SessionRetirement,
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::operation::RecoveryRef;
use std::collections::BTreeSet;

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
        let cleanup = matches!(input.action, SessionAction::Remove).then(|| {
            (
                self.clone(),
                input.session_id.clone(),
                tokio::runtime::Handle::current(),
            )
        });
        let statement = SessionLifecycle {
            guard,
            additional_guards,
            ordered,
            producer: cascade_descendants.then(|| producer.clone()).flatten(),
            cleanup,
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
        let owner = self.clone();
        self.workers.spawn_on(async move {
            if let Err(error) = owner.finish_removed_session_inner(&session).await {
                tracing::error!(%session, %error, "Original session retirement remains unsettled");
            }
        }, runtime);
    }
    async fn finish_removed_session_inner(&self, session: &str) -> Result<(), String> {
        let mut changed = self
            .store
            .subscribe_session(session)
            .map_err(|error| error.to_string())?;
        let guard = self
            .durable
            .quiescence_guard(self.run_owner(), session.into())
            .map_err(|error| error.to_string())?;
        loop {
            changed.borrow_and_update();
            if self.stop.is_cancelled() {
                return Ok(());
            }
            match self
                .store
                .session_retirement(session)
                .await
                .map_err(|error| error.to_string())?
            {
                Some(SessionRetirement::Removed) => {
                    self.retire_goal(session).await?;
                    return Ok(());
                }
                None => return Ok(()),
                Some(SessionRetirement::Removing) => {}
                _ => return Err("agent_session_retirement_changed".into()),
            }
            if guard
                .observe()
                .await
                .map_err(|error| error.to_string())?
                .is_quiescent()
            {
                tokio::select! {
                    _ = self.stop.cancelled() => return Ok(()),
                    result = self.store.wait_session_retirement_work(session) => result.map_err(|error| error.to_string())?,
                }
                if !guard
                    .observe()
                    .await
                    .map_err(|error| error.to_string())?
                    .is_quiescent()
                {
                    continue;
                }
                if self
                    .store
                    .session_retirement_ready(session)
                    .await
                    .map_err(|error| error.to_string())?
                {
                    self.executors
                        .remove_sessions(&[session.to_owned()])
                        .await?;
                    self.retire_goal(session).await?;
                    self.durable
                        .release_removed_session(self.run_owner(), session.to_owned())
                        .await
                        .map_err(|error| error.to_string())?;
                    match self.store.finish_session_retirement(session).await {
                        Ok(SessionRetirement::Removed) => return Ok(()),
                        Ok(SessionRetirement::Removing) | Err(StoreError::SessionBusy) => {}
                        Ok(_) => return Err("agent_session_retirement_changed".into()),
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
            tokio::select! {
                _ = self.stop.cancelled() => return Ok(()),
                result = changed.changed() => result.map_err(|error| error.to_string())?,
            }
        }
    }
    pub(super) fn recover_removed_sessions(self: &Arc<Self>) {
        let owner = self.clone();
        self.workers.spawn(async move {
            let mut after = None;
            loop {
                if owner.stop.is_cancelled() {
                    return;
                }
                let sessions = match owner
                    .store
                    .pending_session_retirements(after.as_deref())
                    .await
                {
                    Ok(sessions) => sessions,
                    Err(error) => {
                        tracing::error!(%error, "Session retirement recovery is unavailable");
                        return;
                    }
                };
                if sessions.is_empty() {
                    return;
                }
                for session in &sessions {
                    if owner.owns(session) {
                        owner.finish_removed_session(
                            session.clone(),
                            &tokio::runtime::Handle::current(),
                        );
                    }
                }
                after = sessions.last().cloned();
            }
        });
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
    cleanup: Option<(Arc<Owner>, String, tokio::runtime::Handle)>,
    cascade_root: Option<(String, String)>,
}
impl Statement for SessionLifecycle {
    type Value = Option<(Arc<Owner>, String, tokio::runtime::Handle)>;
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
        let (changed, notification) = if let Some((owner, _, _)) = &self.cleanup {
            let released = owner.durable.artifacts().retire_session_in_transaction(
                connection,
                &self.guard,
                &owner.store,
            )?;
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
            value: self.cleanup.clone(),
            changed,
            notification: notification.with_topic(maka_event_log::CommitTopic::Queue),
        })
    }
    fn committed(cleanup: Self::Value) {
        if let Some((owner, session, runtime)) = cleanup {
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
