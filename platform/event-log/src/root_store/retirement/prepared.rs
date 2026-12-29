/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */
use super::super::*;
use crate::{
    sessions::{SessionMutation, SessionRemovalResult, SessionRetirement, metadata, removal},
    writeback::{Notification, Prepared, Statement},
};
use serde_json::Value;

pub struct SessionArchive<'a> {
    pub id: &'a str,
    pub expected: u64,
    pub additional: &'a [String],
    pub archived: bool,
    pub now: u64,
}

pub struct SessionRemoval<'a> {
    pub id: &'a str,
    pub expected: u64,
    pub additional: &'a [String],
    pub restore: &'a [String],
    pub now: u64,
}

impl RootStore {
    /// Return a guarded response choice, not visible metadata or a receipt.
    /// The original provider commits it with the concrete domain statement.
    pub async fn prepare_session_archived<T, S>(
        &self,
        id: &str,
        expected: u64,
        archived: bool,
        now: u64,
        writer: &DataWriter,
        statement: S,
    ) -> Result<(SessionRecord<T>, DataChange), StoreError>
    where
        T: DeserializeOwned + Send + 'static,
        S: Statement,
    {
        self.prepare_sessions_archived(
            SessionArchive {
                id,
                expected,
                additional: &[],
                archived,
                now,
            },
            writer,
            statement,
        )
        .await
    }

    pub async fn prepare_sessions_archived<T, S>(
        &self,
        request: SessionArchive<'_>,
        writer: &DataWriter,
        statement: S,
    ) -> Result<(SessionRecord<T>, DataChange), StoreError>
    where
        T: DeserializeOwned + Send + 'static,
        S: Statement,
    {
        let (record, change) = self
            .sessions_archive_statement(request, writer, statement)
            .await?;
        Ok((record, writer.prepare(change)))
    }

    pub async fn sessions_archive_statement<T, S>(
        &self,
        request: SessionArchive<'_>,
        writer: &DataWriter,
        statement: S,
    ) -> Result<
        (
            SessionRecord<T>,
            impl Statement<Output = S::Output> + use<T, S>,
        ),
        StoreError,
    >
    where
        T: DeserializeOwned + Send + 'static,
        S: Statement,
    {
        let SessionArchive {
            id,
            expected,
            additional,
            archived,
            now,
        } = request;
        if !self.data_writer()?.same_root(writer) {
            return Err(invalid("foreign Root data writer"));
        }
        crate::sessions::validate_time(now)?;
        validate_expected(expected)?;
        let additional: Vec<String> = additional
            .iter()
            .filter(|extra| extra.as_str() != id)
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let custody = Arc::new(self.exclusive_metadata_many(id, &additional).await?);
        let session = id.to_owned();
        let extras = additional.clone();
        let preview = custody
            .connection
            .read(move |db| {
                if !catalog::session_visible(db, &session)? {
                    return Err(StoreError::SessionNotFound);
                }
                for extra in &extras {
                    if catalog::session_visible(db, extra)? {
                        metadata::preview_archived::<Value>(db, extra, None, archived, now)?;
                    }
                }
                match metadata::preview_archived::<Value>(
                    db,
                    &session,
                    Some(expected),
                    archived,
                    now,
                )?
                .0
                {
                    SessionMutation::Committed(record) => Ok(record),
                    SessionMutation::RevisionConflict { expected, actual } => {
                        Err(StoreError::SessionRevisionConflict { expected, actual })
                    }
                }
            })
            .await?;
        let configuration: T = serde_json::from_value(preview.configuration.clone())?;
        let record = (*preview).clone().map_configuration(|_| configuration);
        let change = RetirementChange {
            choice: Choice::Archive {
                preview,
                expected,
                additional,
                archived,
                now,
            },
            statement,
            custody,
        };
        Ok((record, change))
    }

    pub async fn prepare_archive_result<S: Statement>(
        &self,
        sessions: Vec<String>,
        now: u64,
        writer: &DataWriter,
        statement: S,
    ) -> Result<DataChange, StoreError>
    where
        S::Value: Serialize,
    {
        self.validate_data_writer(writer)?;
        crate::sessions::validate_time(now)?;
        let Some((first, rest)) = sessions.split_first() else {
            return writer.prepare_result(|_| Ok(statement));
        };
        let custody = Arc::new(self.exclusive_metadata_many(first, rest).await?);
        writer.prepare_result(|_| {
            Ok(RetirementChange {
                choice: Choice::ArchiveOnly { sessions, now },
                statement,
                custody,
            })
        })
    }

    pub async fn prepare_session_removal<S: Statement>(
        &self,
        request: SessionRemoval<'_>,
        writer: &DataWriter,
        statement: S,
    ) -> Result<(SessionRetirement, DataChange), StoreError> {
        if !self.data_writer()?.same_root(writer) {
            return Err(invalid("foreign Root data writer"));
        }
        let SessionRemoval {
            id,
            expected,
            additional,
            restore,
            now,
        } = request;
        validate_expected(expected)?;
        crate::sessions::validate_time(now)?;
        let others: Vec<_> = additional.iter().chain(restore).cloned().collect();
        let custody = Arc::new(self.exclusive_metadata_many(id, &others).await?);
        let session = id.to_owned();
        let preview = custody
            .connection
            .read(
                move |db| match removal::preview_removal(db, &session, expected)?.0 {
                    SessionRemovalResult::Accepted(state) => Ok(state),
                    SessionRemovalResult::RevisionConflict { expected, actual } => {
                        Err(StoreError::SessionRevisionConflict { expected, actual })
                    }
                },
            )
            .await?;
        let change = writer.prepare(RetirementChange {
            choice: Choice::Remove {
                session: id.to_owned(),
                expected,
                preview,
                additional: additional.to_vec(),
                restore: restore.to_vec(),
                now,
            },
            statement,
            custody,
        });
        Ok((preview, change))
    }
}

fn invalid(message: &str) -> StoreError {
    StoreError::InvalidTransition(message.into())
}

fn validate_expected(expected: u64) -> Result<(), StoreError> {
    if expected == 0 || expected > 9_007_199_254_740_991 {
        return Err(invalid("invalid expected Session revision"));
    }
    Ok(())
}

enum Choice {
    Archive {
        preview: Box<SessionRecord>,
        expected: u64,
        additional: Vec<String>,
        archived: bool,
        now: u64,
    },
    ArchiveOnly {
        sessions: Vec<String>,
        now: u64,
    },
    Remove {
        additional: Vec<String>,
        restore: Vec<String>,
        now: u64,
        session: String,
        expected: u64,
        preview: SessionRetirement,
    },
}
struct RetirementChange<S> {
    choice: Choice,
    statement: S,
    custody: Arc<EventLog>,
}
impl<S: Statement> Statement for RetirementChange<S> {
    type Value = S::Value;
    type Output = S::Output;
    const PREPARE_OFF_THREAD: bool = S::PREPARE_OFF_THREAD;

    fn allows_optimistic_batch(&self) -> bool {
        self.statement.allows_optimistic_batch()
    }
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        let mut inputs = self.statement.retain();
        inputs.push(self.custody.clone());
        inputs
    }
    fn prepare(mut self) -> Result<Self, StoreError> {
        self.statement = self.statement.prepare()?;
        Ok(self)
    }
    fn execute(&self, connection: &SqliteConnection) -> Result<Prepared<Self::Value>, StoreError> {
        let mut changed_sessions = Vec::new();
        let mut notify = |id: &str, inactive: bool| {
            changed_sessions.push(id.to_owned());
            if inactive {
                changed_sessions.push(crate::commits::inactive_session_route(id));
            }
        };
        match &self.choice {
            Choice::Archive {
                preview,
                expected,
                additional,
                archived,
                now,
            } => {
                if !catalog::session_visible(connection, &preview.id)? {
                    return Err(StoreError::SessionNotFound);
                }
                let (outcome, changed) = metadata::apply_archived::<Value>(
                    connection,
                    &preview.id,
                    Some(*expected),
                    *archived,
                    *now,
                )?;
                match outcome {
                    SessionMutation::Committed(record) if &record == preview => {}
                    SessionMutation::Committed(_) => {
                        return Err(invalid("prepared Session metadata changed"));
                    }
                    SessionMutation::RevisionConflict { expected, actual } => {
                        return Err(StoreError::SessionRevisionConflict { expected, actual });
                    }
                }
                if changed {
                    notify(&preview.id, *archived);
                    for room in removal::bump_rooms_containing_member(connection, &preview.id)? {
                        notify(&room, false);
                    }
                }
                apply_archives(connection, additional, *archived, *now, &mut notify)?;
            }
            Choice::ArchiveOnly { sessions, now } => {
                apply_archives(connection, sessions, true, *now, &mut notify)?;
            }
            Choice::Remove {
                session,
                expected,
                preview,
                additional,
                restore,
                now,
            } => {
                let (outcome, changed) = removal::apply_removal(connection, session, *expected)?;
                match outcome {
                    SessionRemovalResult::Accepted(state) if &state == preview => {}
                    SessionRemovalResult::Accepted(_) => {
                        return Err(invalid("prepared Session retirement changed"));
                    }
                    SessionRemovalResult::RevisionConflict { expected, actual } => {
                        return Err(StoreError::SessionRevisionConflict { expected, actual });
                    }
                }
                if changed {
                    for extra in additional {
                        let revision =
                            crate::workspace_bindings::current_session_revision(connection, extra)?
                                .ok_or(StoreError::SessionNotFound)?;
                        if !removal::apply_removal(connection, extra, revision)?.1 {
                            return Err(StoreError::SessionRetired);
                        }
                        notify(extra, true);
                    }
                    apply_archives(connection, restore, false, *now, &mut notify)?;
                    notify(session, true);
                    for room in removal::rooms_containing_member(connection, session)? {
                        notify(&room, false);
                    }
                }
            }
        }
        let domain = self.statement.execute(connection)?;
        let changed = !changed_sessions.is_empty();
        let root = if changed {
            Notification::METADATA.with_sessions(changed_sessions)
        } else {
            Notification::NONE
        };
        Ok(Prepared {
            value: domain.value,
            changed: changed || domain.changed,
            notification: domain.notification.combine(root),
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        S::committed(value)
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        S::isolated_rejection(error)
            || matches!(
                error,
                StoreError::SessionNotFound
                    | StoreError::SessionRetired
                    | StoreError::SessionBusy
                    | StoreError::SessionRevisionConflict { .. }
                    | StoreError::InvalidTransition(_)
            )
    }
}

fn apply_archives(
    connection: &SqliteConnection,
    sessions: &[String],
    archived: bool,
    now: u64,
    notify: &mut impl FnMut(&str, bool),
) -> Result<(), StoreError> {
    for session in sessions {
        if catalog::session_visible(connection, session)?
            && metadata::apply_archived::<Value>(connection, session, None, archived, now)?.1
        {
            notify(session, archived);
            for room in removal::bump_rooms_containing_member(connection, session)? {
                notify(&room, false);
            }
        }
    }
    Ok(())
}
