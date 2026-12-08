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

use crate::store::invalid;
use maka_agent_facts::{
    artifact::content_digest,
    durable::{RunOwner, UnixMillis},
};
use maka_event_log::{
    CommitTopic, StoreError,
    connection::Query,
    root_store::{DataChange, DataWriter},
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionGroupRecord {
    pub id: String,
    pub name: String,
    pub position: i64,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionGroupsSnapshot {
    pub revision: String,
    pub groups: Vec<SessionGroupRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssignSessionOutcome {
    Assigned {
        group_id: Option<String>,
        changed: bool,
    },
    NotFound,
    Invalid,
}

#[derive(Clone)]
pub struct SessionGroupStore {
    data: DataWriter,
    owner: RunOwner,
}

fn unsigned_integer(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| invalid("negative stored session group timestamp"))
}

fn owner_key(owner: &RunOwner) -> Result<String, StoreError> {
    serde_json::to_string(owner).map_err(Into::into)
}

fn read_group(
    c: &Connection,
    owner: &str,
    id: &str,
) -> Result<Option<SessionGroupRecord>, StoreError> {
    c.prepare_cached(
        "SELECT id, name, position, created_at, updated_at
         FROM agent_session_groups
         WHERE owner=?1 AND id=?2",
    )?
    .query_row(params![owner, id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })
    .optional()?
    .map(|(id, name, position, created_at, updated_at)| {
        Ok(SessionGroupRecord {
            id,
            name,
            position,
            created_at: unsigned_integer(created_at)?,
            updated_at: unsigned_integer(updated_at)?,
        })
    })
    .transpose()
}

fn read_all_groups(c: &Connection, owner: &str) -> Result<SessionGroupsSnapshot, StoreError> {
    let mut rows = c.prepare_cached(
        "SELECT id, name, position, created_at, updated_at
         FROM agent_session_groups
         WHERE owner=?1
         ORDER BY position ASC, created_at ASC, id ASC",
    )?;
    let raw = rows
        .query_map([owner], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut groups = Vec::with_capacity(raw.len());
    for (id, name, position, created_at, updated_at) in raw {
        groups.push(SessionGroupRecord {
            id,
            name,
            position,
            created_at: unsigned_integer(created_at)?,
            updated_at: unsigned_integer(updated_at)?,
        });
    }
    let revision_payload = groups
        .iter()
        .map(|g| (&g.id, &g.name, g.position, g.created_at, g.updated_at))
        .collect::<Vec<_>>();
    let revision = content_digest(&serde_json::to_vec(&(
        "maka.agent-session-groups.v1",
        owner,
        revision_payload,
    ))?);
    Ok(SessionGroupsSnapshot { revision, groups })
}

struct MappedStatement<S, F> {
    statement: S,
    map: F,
}

impl<S, F> Statement for MappedStatement<S, F>
where
    S: Statement,
    F: Fn(S::Value) -> Result<Value, StoreError> + Send + 'static,
{
    type Value = Value;
    type Output = Value;
    const PREPARE_OFF_THREAD: bool = S::PREPARE_OFF_THREAD;

    fn allows_optimistic_batch(&self) -> bool {
        self.statement.allows_optimistic_batch()
    }

    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        self.statement.retain()
    }

    fn prepare(self) -> Result<Self, StoreError> {
        Ok(Self {
            statement: self.statement.prepare()?,
            map: self.map,
        })
    }

    fn execute(&self, c: &Connection) -> Result<Prepared<Value>, StoreError> {
        let prepared = self.statement.execute(c)?;
        let value = (self.map)(prepared.value)?;
        Ok(Prepared {
            value,
            changed: prepared.changed,
            notification: prepared.notification,
        })
    }

    fn committed(value: Value) -> Value {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        S::isolated_rejection(error)
    }
}

impl SessionGroupStore {
    pub fn new(data: DataWriter, owner: RunOwner) -> Self {
        Self { data, owner }
    }

    pub async fn list(&self) -> Result<SessionGroupsSnapshot, StoreError> {
        let owner = owner_key(&self.owner)?;
        self.data.query(ListGroupsQuery { owner }).await
    }

    pub async fn get(&self, id: &str) -> Result<Option<SessionGroupRecord>, StoreError> {
        let owner = owner_key(&self.owner)?;
        self.data
            .query(GetGroupQuery {
                owner,
                id: id.to_owned(),
            })
            .await
    }

    pub async fn member_group_id(&self, session: &str) -> Result<Option<String>, StoreError> {
        let owner = owner_key(&self.owner)?;
        self.data
            .query(GetMemberGroupQuery {
                owner,
                session: session.to_owned(),
            })
            .await
    }

    pub fn prepare_create_result<F>(
        &self,
        id: String,
        name: String,
        at: UnixMillis,
        map: F,
    ) -> Result<DataChange, StoreError>
    where
        F: Fn(SessionGroupRecord) -> Result<Value, StoreError> + Send + 'static,
    {
        self.prepare_mapped(
            CreateGroupStatement {
                owner: self.owner.clone(),
                id,
                name,
                at,
            },
            map,
        )
    }

    pub fn prepare_rename_result<F>(
        &self,
        id: String,
        name: String,
        at: UnixMillis,
        map: F,
    ) -> Result<DataChange, StoreError>
    where
        F: Fn(Option<SessionGroupRecord>) -> Result<Value, StoreError> + Send + 'static,
    {
        self.prepare_mapped(
            RenameGroupStatement {
                owner: self.owner.clone(),
                id,
                name,
                at,
            },
            map,
        )
    }

    pub fn prepare_delete_result<F>(&self, id: String, map: F) -> Result<DataChange, StoreError>
    where
        F: Fn(bool) -> Result<Value, StoreError> + Send + 'static,
    {
        self.prepare_mapped(
            DeleteGroupStatement {
                owner: self.owner.clone(),
                id,
            },
            map,
        )
    }

    pub fn prepare_assign_session_result<F>(
        &self,
        session: String,
        group_id: Option<String>,
        at: UnixMillis,
        map: F,
    ) -> Result<DataChange, StoreError>
    where
        F: Fn(AssignSessionOutcome) -> Result<Value, StoreError> + Send + 'static,
    {
        self.prepare_mapped(
            AssignSessionStatement {
                owner: self.owner.clone(),
                session,
                group_id,
                at,
            },
            map,
        )
    }

    fn prepare_mapped<S, F>(&self, statement: S, map: F) -> Result<DataChange, StoreError>
    where
        S: Statement,
        F: Fn(S::Value) -> Result<Value, StoreError> + Send + 'static,
    {
        self.data
            .prepare_result(|_| Ok(MappedStatement { statement, map }))
    }

    pub async fn create(
        &self,
        id: String,
        name: String,
        at: UnixMillis,
    ) -> Result<SessionGroupRecord, StoreError> {
        self.data
            .write(CreateGroupStatement {
                owner: self.owner.clone(),
                id,
                name,
                at,
            })
            .await
    }

    pub async fn rename(
        &self,
        id: String,
        name: String,
        at: UnixMillis,
    ) -> Result<Option<SessionGroupRecord>, StoreError> {
        self.data
            .write(RenameGroupStatement {
                owner: self.owner.clone(),
                id,
                name,
                at,
            })
            .await
    }

    pub async fn delete(&self, id: String) -> Result<bool, StoreError> {
        self.data
            .write(DeleteGroupStatement {
                owner: self.owner.clone(),
                id,
            })
            .await
    }

    pub async fn assign_session(
        &self,
        session: String,
        group_id: Option<String>,
        at: UnixMillis,
    ) -> Result<AssignSessionOutcome, StoreError> {
        self.data
            .write(AssignSessionStatement {
                owner: self.owner.clone(),
                session,
                group_id,
                at,
            })
            .await
    }
}

struct ListGroupsQuery {
    owner: String,
}
impl Query for ListGroupsQuery {
    type Output = SessionGroupsSnapshot;
    fn execute(self, c: &Connection) -> Result<SessionGroupsSnapshot, StoreError> {
        read_all_groups(c, &self.owner)
    }
}

struct GetGroupQuery {
    owner: String,
    id: String,
}
impl Query for GetGroupQuery {
    type Output = Option<SessionGroupRecord>;
    fn execute(self, c: &Connection) -> Result<Option<SessionGroupRecord>, StoreError> {
        read_group(c, &self.owner, &self.id)
    }
}

struct GetMemberGroupQuery {
    owner: String,
    session: String,
}
impl Query for GetMemberGroupQuery {
    type Output = Option<String>;
    fn execute(self, c: &Connection) -> Result<Option<String>, StoreError> {
        c.prepare_cached(
            "SELECT group_id FROM agent_session_group_members WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![&self.owner, &self.session], |r| r.get(0))
        .optional()
        .map_err(Into::into)
    }
}

struct CreateGroupStatement {
    owner: RunOwner,
    id: String,
    name: String,
    at: UnixMillis,
}

impl Statement for CreateGroupStatement {
    type Value = SessionGroupRecord;
    type Output = SessionGroupRecord;

    fn execute(&self, c: &Connection) -> Result<Prepared<SessionGroupRecord>, StoreError> {
        let owner = owner_key(&self.owner)?;
        let at_u64 = unsigned_integer(self.at.0)?;
        let next_pos: i64 = c.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM agent_session_groups WHERE owner=?1",
            [&owner],
            |r| r.get(0),
        )?;
        c.execute(
            "INSERT INTO agent_session_groups(id, owner, name, position, created_at, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?5)",
            params![&self.id, &owner, &self.name, next_pos, self.at.0],
        )?;
        let record = SessionGroupRecord {
            id: self.id.clone(),
            name: self.name.clone(),
            position: next_pos,
            created_at: at_u64,
            updated_at: at_u64,
        };
        Ok(Prepared {
            value: record,
            changed: true,
            notification: Notification::NONE.with_topic(CommitTopic::SessionGroups),
        })
    }

    fn committed(value: SessionGroupRecord) -> SessionGroupRecord {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

struct RenameGroupStatement {
    owner: RunOwner,
    id: String,
    name: String,
    at: UnixMillis,
}

impl Statement for RenameGroupStatement {
    type Value = Option<SessionGroupRecord>;
    type Output = Option<SessionGroupRecord>;

    fn execute(&self, c: &Connection) -> Result<Prepared<Option<SessionGroupRecord>>, StoreError> {
        let owner = owner_key(&self.owner)?;
        let at_u64 = unsigned_integer(self.at.0)?;
        let Some(existing) = read_group(c, &owner, &self.id)? else {
            return Ok(Prepared {
                value: None,
                changed: false,
                notification: Notification::NONE,
            });
        };
        if existing.name == self.name {
            return Ok(Prepared {
                value: Some(existing),
                changed: false,
                notification: Notification::NONE,
            });
        }
        c.execute(
            "UPDATE agent_session_groups SET name=?1, updated_at=?2 WHERE owner=?3 AND id=?4",
            params![&self.name, self.at.0, &owner, &self.id],
        )?;
        let updated = SessionGroupRecord {
            name: self.name.clone(),
            updated_at: at_u64,
            ..existing
        };
        Ok(Prepared {
            value: Some(updated),
            changed: true,
            notification: Notification::NONE.with_topic(CommitTopic::SessionGroups),
        })
    }

    fn committed(value: Option<SessionGroupRecord>) -> Option<SessionGroupRecord> {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

struct DeleteGroupStatement {
    owner: RunOwner,
    id: String,
}

impl Statement for DeleteGroupStatement {
    type Value = bool;
    type Output = bool;

    fn execute(&self, c: &Connection) -> Result<Prepared<bool>, StoreError> {
        let owner = owner_key(&self.owner)?;
        // SQLite PRAGMA recursive_triggers defaults to OFF, so ON DELETE CASCADE
        // will not fire AFTER DELETE triggers on agent_session_group_members.
        // Delete members explicitly via the (group_id, owner) index first so
        // agent_catalog_revision advances when and only when members are cleared.
        let removed_members = c.execute(
            "DELETE FROM agent_session_group_members WHERE group_id=?1 AND owner=?2",
            params![&self.id, &owner],
        )?;
        let deleted = c.execute(
            "DELETE FROM agent_session_groups WHERE id=?1 AND owner=?2",
            params![&self.id, &owner],
        )? > 0;
        let notification = if !deleted {
            Notification::NONE
        } else if removed_members > 0 {
            Notification::METADATA.with_topic(CommitTopic::SessionGroups)
        } else {
            Notification::NONE.with_topic(CommitTopic::SessionGroups)
        };
        Ok(Prepared {
            value: deleted,
            changed: deleted,
            notification,
        })
    }

    fn committed(value: bool) -> bool {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

struct AssignSessionStatement {
    owner: RunOwner,
    session: String,
    group_id: Option<String>,
    at: UnixMillis,
}

impl Statement for AssignSessionStatement {
    type Value = AssignSessionOutcome;
    type Output = AssignSessionOutcome;

    fn execute(&self, c: &Connection) -> Result<Prepared<AssignSessionOutcome>, StoreError> {
        let owner = owner_key(&self.owner)?;
        let _ = unsigned_integer(self.at.0)?;
        let at = self.at.0;
        let session_state: Option<(bool, bool)> = c
            .prepare_cached(
                "SELECT s.archived,
                        EXISTS(SELECT 1 FROM agent_rooms r WHERE r.owner=?1 AND r.session=s.id)
                 FROM session_control s
                 JOIN session_creations cr
                   ON cr.session_id=s.id AND cr.ready=1 AND cr.visible=1
                 WHERE s.id=?2
                   AND NOT EXISTS(
                       SELECT 1 FROM session_retirements d
                       WHERE d.session_id=s.id AND d.remove_session=1
                   )",
            )?
            .query_row(params![&owner, &self.session], |r| {
                Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))
            })
            .optional()?;
        let Some((archived, is_room)) = session_state else {
            return Ok(Prepared {
                value: AssignSessionOutcome::NotFound,
                changed: false,
                notification: Notification::NONE,
            });
        };
        if is_room {
            return Ok(Prepared {
                value: AssignSessionOutcome::Invalid,
                changed: false,
                notification: Notification::NONE,
            });
        }
        let changed = match &self.group_id {
            Some(group_id) => {
                if archived {
                    return Ok(Prepared {
                        value: AssignSessionOutcome::Invalid,
                        changed: false,
                        notification: Notification::NONE,
                    });
                }
                let exists: bool = c
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM agent_session_groups WHERE owner=?1 AND id=?2)",
                    )?
                    .query_row(params![&owner, group_id], |r| r.get(0))?;
                if !exists {
                    return Ok(Prepared {
                        value: AssignSessionOutcome::NotFound,
                        changed: false,
                        notification: Notification::NONE,
                    });
                }
                let current: Option<String> = c
                    .prepare_cached(
                        "SELECT group_id FROM agent_session_group_members WHERE owner=?1 AND session=?2",
                    )?
                    .query_row(params![&owner, &self.session], |r| r.get(0))
                    .optional()?;
                if current.as_deref() == Some(group_id.as_str()) {
                    false
                } else {
                    c.execute(
                        "INSERT INTO agent_session_group_members(owner, session, group_id, updated_at)
                         VALUES(?1, ?2, ?3, ?4)
                         ON CONFLICT(owner, session) DO UPDATE SET
                             group_id=excluded.group_id,
                             updated_at=excluded.updated_at",
                        params![&owner, &self.session, group_id, at],
                    )?;
                    true
                }
            }
            None => {
                c.execute(
                    "DELETE FROM agent_session_group_members WHERE owner=?1 AND session=?2",
                    params![&owner, &self.session],
                )? > 0
            }
        };
        Ok(Prepared {
            value: AssignSessionOutcome::Assigned {
                group_id: self.group_id.clone(),
                changed,
            },
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: AssignSessionOutcome) -> AssignSessionOutcome {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}
