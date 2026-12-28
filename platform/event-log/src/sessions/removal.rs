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

use super::{MAX_SAFE_INTEGER, advance_catalog, invalid, validate_id};
use crate::{EventLog, StoreError};
use rusqlite::{OptionalExtension, params};

mod plan;
pub use plan::{RemovalPlan, RemoveFamilyResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRetirement {
    Removing,
    Removed,
    Archiving,
    Archived,
}

impl SessionRetirement {
    pub fn removes(self) -> bool {
        matches!(self, Self::Removing | Self::Removed)
    }

    pub fn pending(self) -> bool {
        matches!(self, Self::Removing | Self::Archiving)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRemovalResult {
    Accepted(SessionRetirement),
    RevisionConflict { expected: u64, actual: u64 },
}

/// Rooms referencing `session` as a member, so committed session deletion can
/// wake Room watchers without marking the Room itself inactive.
pub(crate) fn rooms_containing_member(
    connection: &rusqlite::Connection,
    session: &str,
) -> Result<Vec<String>, StoreError> {
    let has_table: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_room_members')",
        [],
        |row| row.get(0),
    )?;
    if !has_table {
        return Ok(Vec::new());
    }
    let mut stmt = connection.prepare_cached(
        "SELECT DISTINCT session FROM agent_room_members WHERE member_session = ?1",
    )?;
    let rows = stmt.query_map(params![session], |row| row.get::<_, String>(0))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Rooms referencing a session as a member, advancing agent_rooms.revision
/// inside the caller's transaction so remote Stream::View watermarks observe
/// member archive/restore transitions.
pub(crate) fn bump_rooms_containing_member(
    connection: &rusqlite::Connection,
    session: &str,
) -> Result<Vec<String>, StoreError> {
    let rooms = rooms_containing_member(connection, session)?;
    if rooms.is_empty() {
        return Ok(rooms);
    }
    let has_rooms: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_rooms')",
        [],
        |row| row.get(0),
    )?;
    if has_rooms {
        let mut stmt = connection.prepare_cached(
            "UPDATE agent_rooms SET revision = revision + 1
             WHERE session IN (
                 SELECT session FROM agent_room_members WHERE member_session = ?1
             )",
        )?;
        stmt.execute(params![session])?;
    }
    Ok(rooms)
}

/// A durable admission fence, not a ban on settling already accepted effects.
pub(crate) fn require_accepting(
    connection: &rusqlite::Connection,
    session: &str,
) -> Result<(), StoreError> {
    if read(connection, session)?.is_some() {
        return Err(StoreError::SessionRetired);
    }
    Ok(())
}

pub(crate) fn require_mutable(
    connection: &rusqlite::Connection,
    session: &str,
) -> Result<(), StoreError> {
    match read(connection, session)? {
        None | Some(SessionRetirement::Archived) => Ok(()),
        Some(SessionRetirement::Archiving) => Err(StoreError::SessionBusy),
        Some(_) => Err(StoreError::SessionRetired),
    }
}

pub(crate) fn read(
    connection: &rusqlite::Connection,
    session: &str,
) -> Result<Option<SessionRetirement>, StoreError> {
    Ok(connection
        .query_row(
            "SELECT remove_session, completed FROM session_retirements WHERE session_id=?",
            params![session],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?
        .map(|(remove, completed)| match (remove, completed) {
            (true, false) => SessionRetirement::Removing,
            (true, true) => SessionRetirement::Removed,
            (false, false) => SessionRetirement::Archiving,
            (false, true) => SessionRetirement::Archived,
        }))
}

pub(crate) fn preview_removal(
    connection: &rusqlite::Connection,
    session: &str,
    expected: u64,
) -> Result<(SessionRemovalResult, bool), StoreError> {
    if let Some(state) = read(connection, session)? {
        match state {
            SessionRetirement::Removing | SessionRetirement::Removed => {
                return Ok((SessionRemovalResult::Accepted(state), false));
            }
            SessionRetirement::Archiving => return Err(StoreError::SessionBusy),
            SessionRetirement::Archived => {}
        }
    }
    let actual = crate::workspace_bindings::current_session_revision(connection, session)?
        .ok_or(StoreError::SessionNotFound)?;
    if actual != expected {
        return Ok((
            SessionRemovalResult::RevisionConflict { expected, actual },
            false,
        ));
    }
    if actual >= MAX_SAFE_INTEGER {
        return Err(invalid("session revision exhausted"));
    }
    Ok((
        SessionRemovalResult::Accepted(SessionRetirement::Removing),
        true,
    ))
}

pub(crate) fn apply_removal(
    connection: &rusqlite::Connection,
    session: &str,
    expected: u64,
) -> Result<(SessionRemovalResult, bool), StoreError> {
    let (outcome, changed) = preview_removal(connection, session, expected)?;
    if changed {
        plan::fence(connection, session, plan::Action::Remove)?;
    }
    Ok((outcome, changed))
}

impl EventLog {
    /// Check durable owners before deleting external resources, not just before
    /// deleting their metadata. The removal fence prevents new owners appearing.
    pub async fn session_retirement_ready(&self, session: &str) -> Result<bool, StoreError> {
        validate_id(session)?;
        let session = session.to_owned();
        self.connection
            .read(move |connection| {
                let tx = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Deferred,
                )?;
                if !read(&tx, &session)?.is_some_and(SessionRetirement::pending) {
                    return Ok(false);
                }
                settled(&tx, &session)
            })
            .await
    }

    /// Private cleanup metadata remains until resources are released. Ordinary
    /// Session queries no longer expose a logically removed Session.
    pub async fn retiring_session<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        session: &str,
    ) -> Result<Option<super::SessionRecord<T>>, StoreError> {
        validate_id(session)?;
        let session = session.to_owned();
        self.connection
            .read(move |connection| {
                let tx = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Deferred,
                )?;
                if !read(&tx, &session)?.is_some_and(SessionRetirement::pending) {
                    return Ok(None);
                }
                super::read(&tx, &session)
            })
            .await
    }

    /// Retrying an accepted removal observes its receipt before today's revision.
    /// The caller must authorize this exact Session independently of the receipt.
    pub async fn begin_session_removal(
        &self,
        session: &str,
        expected: u64,
    ) -> Result<SessionRemovalResult, StoreError> {
        validate_id(session)?;
        if expected == 0 || expected > MAX_SAFE_INTEGER {
            return Err(invalid("invalid expected Session revision"));
        }
        let session = session.to_owned();
        let commits = self.commits.session(&session);
        self.connection
            .run(move |connection| {
                let tx = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                let (outcome, changed) = apply_removal(&tx, &session, expected)?;
                if changed {
                    tx.commit().map_err(StoreError::CommitUnknown)?;
                    commits.sessions_deactivated();
                }
                Ok(outcome)
            })
            .await
    }

    pub async fn session_retirement(
        &self,
        session: &str,
    ) -> Result<Option<SessionRetirement>, StoreError> {
        validate_id(session)?;
        let session = session.to_owned();
        self.connection
            .read(move |connection| read(connection, &session))
            .await
    }

    /// Bounded recovery scan; the fence is durable even if its requester vanished.
    /// Only pending removals are returned. `remove_session=0` fences come from
    /// family removal and are not settleable here; the keyset cursor resumes
    /// strictly after `after`.
    pub async fn pending_session_retirements(
        &self,
        after: Option<&str>,
    ) -> Result<Vec<String>, StoreError> {
        if let Some(after) = after {
            validate_id(after)?;
        }
        let after = after.map(str::to_owned);
        self.connection
            .read(move |connection| pending_retirements(connection, after.as_deref()))
            .await
    }

    /// The Host has drained live owners and released its workspace resources.
    /// Domain owners must settle their own obligations before this call. The
    /// base row remains as retained identity for independently owned history.
    pub async fn finish_session_retirement(
        &self,
        session: &str,
    ) -> Result<SessionRetirement, StoreError> {
        validate_id(session)?;
        let session = session.to_owned();
        let commits = self.commits.session(&session);
        self.connection
            .run(move |connection| {
                let tx = rusqlite::Transaction::new_unchecked(
                    connection,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                let state = read(&tx, &session)?.ok_or(StoreError::SessionNotFound)?;
                if !state.pending() || !settled(&tx, &session)? {
                    return Ok(state);
                }
                if state == SessionRetirement::Removing {
                    tx.execute(
                        "DELETE FROM session_processes WHERE session_id=? AND cleaned=1",
                        params![&session],
                    )?;
                }
                tx.execute(
                    "UPDATE session_retirements SET completed=1 WHERE session_id=?",
                    params![&session],
                )?;
                advance_catalog(&tx)?;
                tx.commit().map_err(StoreError::CommitUnknown)?;
                commits.metadata();
                Ok(if state == SessionRetirement::Removing {
                    SessionRetirement::Removed
                } else {
                    SessionRetirement::Archived
                })
            })
            .await
    }
}

fn pending_retirements(
    connection: &rusqlite::Connection,
    after: Option<&str>,
) -> Result<Vec<String>, StoreError> {
    Ok(connection
        .prepare_cached(
            "SELECT session_id FROM session_retirements WHERE completed=0 AND remove_session=1
             AND (?1 IS NULL OR session_id>?1) ORDER BY session_id LIMIT 32",
        )?
        .query_map(params![after], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?)
}

fn settled(connection: &rusqlite::Connection, session: &str) -> Result<bool, StoreError> {
    let unsettled: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_processes WHERE session_id=?1 AND cleaned=0)
         OR EXISTS(SELECT 1 FROM host_effects WHERE outcome IS NULL
            AND json_extract(request, '$.boundary.boundary.sessionId')=?1)",
        params![session],
        |row| row.get(0),
    )?;
    Ok(!unsettled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection() -> rusqlite::Connection {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE session_retirements(
                     session_id TEXT PRIMARY KEY,
                     remove_session INTEGER NOT NULL,
                     completed INTEGER NOT NULL
                 );",
            )
            .unwrap();
        connection
    }

    fn insert(
        connection: &rusqlite::Connection,
        session: &str,
        remove_session: bool,
        completed: bool,
    ) {
        connection
            .execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed)
                 VALUES (?1, ?2, ?3)",
                params![session, remove_session, completed],
            )
            .unwrap();
    }

    #[test]
    fn pending_retirements_returns_only_unfinished_removals() {
        let connection = connection();
        insert(&connection, "a", true, false);
        insert(&connection, "b", false, false);
        insert(&connection, "c", true, true);
        insert(&connection, "d", false, true);
        insert(&connection, "e", true, false);

        assert_eq!(
            pending_retirements(&connection, None).unwrap(),
            vec!["a", "e"]
        );
        assert_eq!(
            pending_retirements(&connection, Some("a")).unwrap(),
            vec!["e"]
        );
        assert!(
            pending_retirements(&connection, Some("e"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pending_retirements_pages_by_session_id_without_overlap() {
        let connection = connection();
        insert(&connection, "session-archive", false, false);
        insert(&connection, "session-completed", true, true);
        for index in 0..40 {
            insert(&connection, &format!("session-{index:02}"), true, false);
        }
        let mut after = None;
        let mut seen = Vec::new();
        let mut pages = 0;
        loop {
            let page = pending_retirements(&connection, after.as_deref()).unwrap();
            if page.is_empty() {
                break;
            }
            pages += 1;
            assert!(pages <= 2, "cursor did not advance");
            assert!(page.len() <= 32);
            assert!(page.windows(2).all(|pair| pair[0] < pair[1]));
            after = page.last().cloned();
            seen.extend(page);
        }
        assert_eq!(seen.len(), 40);
        let mut unique = seen.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 40);
    }
}
