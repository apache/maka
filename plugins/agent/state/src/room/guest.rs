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

use super::{
    Connection, Notification, OptionalExtension, Prepared, Query, Statement, StoreError, invalid,
    isolated_rejection, params,
};
use crate::session_catalog::{member_activity_sql, read_member_activity};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    pub peer_id: String,
    pub root_id: String,
}

pub struct BeginJoin {
    pub home: Home,
    pub invite_id: String,
    pub room_id: String,
    pub room_title: String,
    pub home_name: String,
    pub mode: String,
    pub routes_json: String,
    pub local_session_id: Option<String>,
    pub human_display_name: String,
    pub at: i64,
}

pub struct Join {
    pub join_id: String,
    pub membership_id: Option<String>,
    pub human_display_name: String,
    pub agent: Option<super::invite::AgentHint>,
    pub key_file: String,
}

impl Statement for BeginJoin {
    type Value = Join;
    type Output = Join;

    fn execute(&self, db: &Connection) -> Result<Prepared<Join>, StoreError> {
        let Self {
            home: Home { peer_id, root_id },
            invite_id,
            room_id,
            room_title,
            home_name,
            mode,
            routes_json,
            local_session_id,
            human_display_name,
            at,
        } = self;
        db.execute(
            "INSERT INTO agent_room_guest_identities(home_peer_id,home_root_id,key_file)
             VALUES (?,?,?) ON CONFLICT(home_peer_id,home_root_id) DO NOTHING",
            params![
                peer_id,
                root_id,
                format!("room-guest-{}.ed25519", Uuid::new_v4())
            ],
        )?;
        db.execute(
            "DELETE FROM agent_joined_remote_rooms WHERE home_peer_id=? AND home_root_id=? AND room_id=? AND state='pending' AND invite_id!=?",
            params![peer_id, root_id, room_id, invite_id],
        )?;
        let join_id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO agent_joined_remote_rooms(join_id,invite_id,home_root_id,home_peer_id,room_id,room_title,home_name,mode,routes_json,human_display_name,state,joined_at,updated_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,'pending',?,?)
             ON CONFLICT(home_peer_id,home_root_id,room_id) WHERE state!='revoked'
             DO UPDATE SET room_title=excluded.room_title,home_name=excluded.home_name,
                mode=excluded.mode,routes_json=excluded.routes_json,updated_at=excluded.updated_at
             WHERE state='pending'",
            params![
                join_id, invite_id, root_id, peer_id, room_id, room_title, home_name, mode,
                routes_json, human_display_name, at, at
            ],
        )?;
        if let Some(session) = local_session_id {
            db.execute(
                "INSERT INTO agent_joined_room_actors SELECT join_id,?,1 FROM agent_joined_remote_rooms WHERE join_id=?",
                params![session,join_id],
            )?;
        }
        let (mut value, session) = db
            .query_row("SELECT membership_id,human_display_name,local_session_id,key_file,join_id
             FROM agent_joined_chat_rooms JOIN agent_room_guest_identities USING(home_peer_id,home_root_id)
             WHERE home_peer_id=? AND home_root_id=? AND room_id=? AND state IN ('pending','active')", params![peer_id, root_id, room_id], |row| {
                Ok((
                    Join {
                        membership_id: row.get(0)?,
                        human_display_name: row.get(1)?,
                        agent: None,
                        key_file: row.get(3)?,
                        join_id: row.get(4)?,
                    },
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .optional()?
            .ok_or_else(|| invalid("Room departure is in progress"))?;
        if &session != local_session_id
            && !(value.membership_id.is_some() && local_session_id.is_none())
        {
            return Err(invalid("Room is already bound to another local identity"));
        }
        if value.membership_id.is_none()
            && let Some(session_id) = session
        {
            let title = bindable_agent_title(db, &session_id)?;
            value.agent = Some(super::invite::AgentHint { session_id, title });
        }
        Ok(Prepared {
            value,
            changed: true,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Join) -> Join {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedGuestBinding {
    pub membership_id: String,
    pub is_default: bool,
}

/// Remove a deleted local session from agent_joined_room_actors inside the removal
/// transaction, cancelling unsettled guest wakes for default seats and returning active
/// collaborative memberships that also need remote unbind/detach synchronization.
pub fn detach_removed_local_session_in_tx(
    db: &Connection,
    session: &str,
    at: i64,
) -> Result<(bool, Vec<RemovedGuestBinding>), StoreError> {
    let mut stmt = db.prepare_cached(
        "SELECT a.join_id, r.membership_id, a.is_default, r.state, r.mode
         FROM agent_joined_room_actors a
         JOIN agent_joined_remote_rooms r ON r.join_id = a.join_id
         WHERE a.local_session_id = ?1 AND r.membership_id IS NOT NULL
         ORDER BY r.membership_id ASC, a.is_default DESC",
    )?;
    let rows: Vec<(String, String, bool, String, String)> = stmt
        .query_map([session], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get::<_, i64>(2)? != 0,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut changed = false;
    let mut remote_sync = Vec::new();
    for (join_id, membership_id, is_default, state, mode) in rows {
        if is_default {
            let wakes = db.execute(
                "UPDATE agent_room_guest_wakes
                 SET terminal=COALESCE(terminal,'\"cancelled\"'),settled=1
                 WHERE membership_id=? AND settled=0",
                [&membership_id],
            )?;
            changed |= wakes > 0;
        }
        let deleted = db.execute(
            "DELETE FROM agent_joined_room_actors
             WHERE join_id=?1 AND local_session_id=?2 AND is_default=?3",
            params![join_id, session, i64::from(is_default)],
        )?;
        if deleted > 0 {
            changed = true;
            if state == "active" {
                db.execute(
                    "UPDATE agent_joined_remote_rooms SET updated_at=?1 WHERE membership_id=?2",
                    params![at, membership_id],
                )?;
                if mode == "collaborate" {
                    remote_sync.push(RemovedGuestBinding {
                        membership_id,
                        is_default,
                    });
                }
            }
        }
    }
    let leftover = db.execute(
        "DELETE FROM agent_joined_room_actors WHERE local_session_id=?1",
        [session],
    )?;
    changed |= leftover > 0;
    Ok((changed, remote_sync))
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum JoinedState {
    Active,
    Leaving,
    Revoked,
}

fn bindable_agent_title(db: &Connection, session_id: &str) -> Result<String, StoreError> {
    db.query_row(
        "SELECT COALESCE(NULLIF(trim(configuration->>'title'), ''), id)
         FROM session_control s
         WHERE id=? AND archived=0
           AND coalesce(configuration->>'incognito',0)=0
           AND NOT EXISTS (SELECT 1 FROM agent_rooms WHERE session=s.id)
           AND NOT EXISTS (SELECT 1 FROM session_retirements WHERE session_id=s.id AND remove_session=1)",
        [session_id],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(StoreError::SessionNotFound)
}

pub struct BindableAgent(pub String);
impl Query for BindableAgent {
    type Output = String;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        bindable_agent_title(db, &self.0)
    }
}

#[derive(Debug)]
pub struct JoinedRoom {
    pub local_session_id: Option<String>,
    pub home: Home,
    pub room_id: String,
    pub room_title: String,
    pub mode: String,
    pub state: JoinedState,
    pub routes_json: String,
    pub key_file: Option<String>,
}

pub struct Joined(pub String);
impl Query for Joined {
    type Output = Option<JoinedRoom>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = db.prepare("SELECT home_peer_id,home_root_id,room_id,room_title,mode,state,routes_json,key_file,local_session_id
             FROM agent_joined_chat_rooms LEFT JOIN agent_room_guest_identities USING(home_peer_id,home_root_id)
             WHERE membership_id=?")?;
        let mut rows = stmt.query([self.0])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(JoinedRoom {
            home: Home {
                peer_id: row.get(0)?,
                root_id: row.get(1)?,
            },
            room_id: row.get(2)?,
            room_title: row.get(3)?,
            mode: row.get(4)?,
            state: match row
                .get_ref(5)?
                .as_str()
                .map_err(|_| invalid("invalid guest state"))?
            {
                "active" => JoinedState::Active,
                "leaving" => JoinedState::Leaving,
                "revoked" => JoinedState::Revoked,
                _ => return Err(invalid("invalid guest state")),
            },
            routes_json: row.get(6)?,
            key_file: row.get(7)?,
            local_session_id: row.get(8)?,
        }))
    }
}

/// Non-default local sessions currently attached to a joined remote Room.
pub struct AttachedLocalSessions(pub String);
impl Query for AttachedLocalSessions {
    type Output = Vec<String>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = db.prepare_cached(
            "SELECT a.local_session_id
             FROM agent_joined_room_actors a
             JOIN agent_joined_remote_rooms r ON r.join_id = a.join_id
             WHERE r.membership_id = ?1 AND a.is_default = 0
             ORDER BY a.local_session_id ASC",
        )?;
        Ok(stmt
            .query_map([self.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }
}

pub struct Resume;
impl Query for Resume {
    type Output = Vec<String>;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = db.prepare("SELECT membership_id FROM agent_joined_remote_rooms WHERE state IN ('active','leaving')")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }
}

pub struct Deny(pub String);

impl Statement for Deny {
    type Value = Option<String>;
    type Output = Self::Value;
    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let removed = db
            .query_row(
                "DELETE FROM agent_joined_remote_rooms WHERE join_id=? AND state='pending'
             RETURNING home_peer_id,home_root_id",
                [&self.0],
                read_home,
            )
            .optional()?;
        let value = removed
            .as_ref()
            .map(|home| release(db, home))
            .transpose()?
            .flatten();
        Ok(Prepared {
            value,
            changed: removed.is_some(),
            notification: Notification::NONE,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

fn read_home(row: &rusqlite::Row<'_>) -> rusqlite::Result<Home> {
    Ok(Home {
        peer_id: row.get(0)?,
        root_id: row.get(1)?,
    })
}

fn release(db: &Connection, home: &Home) -> Result<Option<String>, StoreError> {
    Ok(db
        .query_row("DELETE FROM agent_room_guest_identities
         WHERE home_peer_id=?1 AND home_root_id=?2 AND NOT EXISTS (
            SELECT 1 FROM agent_joined_remote_rooms WHERE home_peer_id=?1 AND home_root_id=?2 AND state!='revoked')
         RETURNING key_file", params![home.peer_id, home.root_id], |row| {
            row.get(0)
        })
        .optional()?)
}

pub enum Change {
    Activate {
        new_agent: bool,
        join_id: String,
        routes_json: Option<String>,
    },
    Title(String),
    Routes(String),
    LocalSession(Option<String>),
    Attach(String),
    Detach(String),
    Leave,
    Revoke,
}

fn strip_relay_grants_json(raw: &str) -> Result<Option<String>, StoreError> {
    let mut value: serde_json::Value = serde_json::from_str(raw)?;
    let mut stripped = false;
    if let Some(relays) = value.get_mut("relays").and_then(|v| v.as_array_mut()) {
        for relay in relays {
            if let Some(obj) = relay.as_object_mut()
                && obj.remove("relayGrant").is_some()
            {
                stripped = true;
            }
        }
    }
    if stripped {
        Ok(Some(serde_json::to_string(&value)?))
    } else {
        Ok(None)
    }
}

pub struct Update {
    pub membership_id: String,
    pub change: Change,
    pub at: i64,
}

impl Statement for Update {
    type Value = Option<String>;
    type Output = Option<String>;

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let Self {
            membership_id: id,
            change,
            at,
        } = self;
        let mut key = None;
        let mut notify_sessions: Vec<String> = Vec::new();
        let change = match change {
            Change::Detach(session) if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_joined_chat_rooms WHERE membership_id=? AND local_session_id=?)",
                params![id, session], |row| row.get::<_, bool>(0),
            )? => &Change::LocalSession(None),
            change => change,
        };
        let changed = match change {
            Change::Activate {
                new_agent,
                join_id,
                routes_json,
            } => {
                let home = db
                    .query_row(
                        "UPDATE agent_joined_remote_rooms
                         SET membership_id=?1,state='active',routes_json=COALESCE(?2,routes_json),updated_at=?3
                         WHERE join_id=?4 AND (state='pending' OR (state='active' AND membership_id=?1))
                         RETURNING home_peer_id,home_root_id",
                        params![id, routes_json, at, join_id],
                        read_home,
                    )
                    .optional()?
                    .ok_or_else(|| invalid("guest join no longer pending"))?;
                if *new_agent {
                    let session: Option<String> = db.query_row(
                        "UPDATE session_control
                         SET configuration=json_set(configuration,'$.homeRoom',json_object('kind','joined','membershipId',?1))
                         WHERE id=(SELECT local_session_id FROM agent_joined_room_actors WHERE join_id=?2 AND is_default=1)
                         AND NOT archived AND NOT COALESCE(json_extract(configuration,'$.pinned'),0)
                         AND json_extract(configuration,'$.homeRoom') IS NULL RETURNING id",
                        params![id, join_id],
                        |row| row.get(0),
                    ).optional()?;
                    if let Some(session) = session {
                        maka_event_log::sessions::advance_revision(db, &session)?;
                        notify_sessions.push(session);
                    }
                }
                if let Some(routes_json) = routes_json {
                    db.execute(
                        "UPDATE agent_joined_remote_rooms SET routes_json=?1,updated_at=?2
                         WHERE home_peer_id=?3 AND home_root_id=?4 AND state IN ('active','leaving') AND routes_json!=?1",
                        params![routes_json, at, home.peer_id, home.root_id],
                    )?;
                }
                1
            }
            Change::Title(title) => db.execute("UPDATE agent_joined_remote_rooms SET room_title=?,updated_at=? WHERE membership_id=? AND state='active'", params![title, at, id])?,
            Change::Routes(routes_json) => {
                let home = db
                    .query_row(
                        "SELECT home_peer_id,home_root_id FROM agent_joined_remote_rooms
                         WHERE membership_id=?1 AND state IN ('active','leaving')",
                        [id],
                        read_home,
                    )
                    .optional()?;
                if let Some(home) = home {
                    db.execute(
                        "UPDATE agent_joined_remote_rooms SET routes_json=?1,updated_at=?2
                         WHERE home_peer_id=?3 AND home_root_id=?4 AND state IN ('active','leaving') AND routes_json!=?1",
                        params![routes_json, at, home.peer_id, home.root_id],
                    )?
                } else {
                    0
                }
            }
            Change::Attach(session) | Change::Detach(session) => {
                let join_id: String = db
                    .query_row("SELECT join_id FROM agent_joined_remote_rooms WHERE membership_id=? AND state='active' AND mode='collaborate'", [id], |r| r.get(0))
                    .optional()?
                    .ok_or(StoreError::SessionNotFound)?;
                let count = if matches!(change, Change::Attach(_)) {
                    bindable_agent_title(db, session)?;
                    db.execute("INSERT INTO agent_joined_room_actors VALUES(?,?,0) ON CONFLICT DO NOTHING", params![join_id, session])?
                } else {
                    db.execute("DELETE FROM agent_joined_room_actors WHERE join_id=? AND local_session_id=? AND is_default=0", params![join_id, session])?
                };
                if count > 0 {
                    db.execute("UPDATE agent_joined_remote_rooms SET updated_at=? WHERE membership_id=?", params![at, id])?;
                    notify_sessions.push(session.clone());
                }
                count
            }
            Change::LocalSession(next_session) => {
                let current: Option<Option<String>> = db
                    .query_row(
                        "SELECT local_session_id FROM agent_joined_chat_rooms
                         WHERE membership_id=? AND state='active'",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(previous) = current else {
                    return Err(StoreError::SessionNotFound);
                };
                if let Some(prev) = previous.as_ref() {
                    notify_sessions.push(prev.clone());
                }
                if let Some(next) = next_session.as_ref()
                    && !notify_sessions.iter().any(|s| s == next)
                {
                    notify_sessions.push(next.clone());
                }
                let cleared_wakes = if next_session.is_none() {
                    db.execute(
                        "UPDATE agent_room_guest_wakes
                         SET terminal=COALESCE(terminal,'\"cancelled\"'),settled=1
                         WHERE membership_id=? AND settled=0",
                        [id],
                    )?
                } else {
                    0
                };
                if &previous != next_session {
                    db.execute(
                        "DELETE FROM agent_joined_room_actors WHERE join_id=(SELECT join_id FROM agent_joined_remote_rooms WHERE membership_id=?) AND is_default=1",
                        [id],
                    )?;
                    if let Some(session) = next_session {
                        db.execute(
                            "INSERT INTO agent_joined_room_actors
                             SELECT join_id,?,1 FROM agent_joined_remote_rooms WHERE membership_id=?
                             ON CONFLICT(join_id,local_session_id) DO UPDATE SET is_default=1",
                            params![session, id],
                        )?;
                    }
                    db.execute("UPDATE agent_joined_remote_rooms SET updated_at=? WHERE membership_id=?", params![at, id])?
                } else {
                    cleared_wakes
                }
            }
            Change::Leave => db.execute("UPDATE agent_joined_remote_rooms SET state='leaving',updated_at=? WHERE membership_id=? AND state='active'", params![at, id])?,
            Change::Revoke => {
                let row = db
                    .query_row(
                        "SELECT home_peer_id,home_root_id,routes_json FROM agent_joined_remote_rooms
                         WHERE membership_id=?1 AND state IN ('active','leaving')",
                        [id],
                        |row| Ok((read_home(row)?, row.get::<_, String>(2)?)),
                    )
                    .optional()?;
                if let Some((home, current_routes)) = row {
                    let stripped = strip_relay_grants_json(&current_routes)?;
                    db.execute(
                        "UPDATE agent_joined_remote_rooms
                         SET state='revoked',routes_json=COALESCE(?1,routes_json),updated_at=?2
                         WHERE membership_id=?3 AND state IN ('active','leaving')",
                        params![stripped, at, id],
                    )?;
                    key = release(db, &home)?;
                    1
                } else {
                    0
                }
            }
        };
        if changed != 0 && !matches!(change, Change::Routes(_)) {
            db.execute(
                "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
                [],
            )?;
        }
        let notification = if matches!(change, Change::Routes(_)) {
            Notification::NONE
        } else if notify_sessions.is_empty() {
            Notification::METADATA
        } else {
            Notification::METADATA.with_sessions(notify_sessions)
        };
        Ok(Prepared {
            value: key,
            changed: changed != 0,
            notification,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct Received(pub String, pub Uuid);
impl Query for Received {
    type Output = bool;
    fn execute(self, db: &Connection) -> Result<bool, StoreError> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_room_guest_wakes WHERE membership_id=? AND op_id=?)",
            params![self.0, self.1.to_string()],
            |row| row.get(0),
        )?)
    }
}

pub struct RecordRejected(pub String, pub Uuid);
impl Statement for RecordRejected {
    type Value = ();
    type Output = ();
    fn execute(&self, db: &Connection) -> Result<Prepared<()>, StoreError> {
        let terminal = serde_json::to_string(&super::Terminal::Failed)?;
        let changed = db.execute(
            "INSERT OR IGNORE INTO agent_room_guest_wakes(membership_id,op_id,message,terminal,settled)
             SELECT membership_id,?,NULL,?,0 FROM agent_joined_remote_rooms
             WHERE membership_id=? AND state='active'",
            params![self.1.to_string(), terminal, self.0],
        )? != 0;
        let session: Option<String> = db
            .query_row(
                "SELECT local_session_id FROM agent_joined_chat_rooms WHERE membership_id=?",
                [&self.0],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(Prepared {
            value: (),
            changed,
            notification: Notification::NONE.with_sessions(session),
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(e: &StoreError) -> bool {
        isolated_rejection(e)
    }
}

pub struct UnsettledWakeSessions(pub String);
impl Query for UnsettledWakeSessions {
    type Output = Vec<String>;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let mut wake_stmt = db.prepare_cached(
            "SELECT message FROM agent_room_guest_wakes
             WHERE membership_id=? AND settled=0 AND terminal IS NULL AND message IS NOT NULL",
        )?;
        let messages: Vec<String> = wake_stmt
            .query_map([&self.0], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        // Drive from the small agent_queue_heads table so SQLite seeks UNIQUE(session, message)
        // instead of scanning agent_queue_items when statistics are absent.
        let mut session_stmt = db.prepare_cached(
            "SELECT q.session
             FROM agent_queue_heads h
             CROSS JOIN agent_queue_items q ON q.session=h.session AND q.message=?
             LIMIT 1",
        )?;
        let mut sessions = Vec::new();
        for message in messages {
            if let Some(session) = session_stmt
                .query_row([&message], |r| r.get::<_, String>(0))
                .optional()?
                && !sessions.iter().any(|s| s == &session)
            {
                sessions.push(session);
            }
        }
        Ok(sessions)
    }
}

pub struct Completion(pub String);
impl Query for Completion {
    type Output = Option<(Uuid, super::Terminal)>;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let row: Option<(String, String)> = db
            .prepare_cached(
                "SELECT w.op_id,w.terminal FROM agent_room_guest_wakes w
             JOIN agent_joined_remote_rooms j ON j.membership_id=w.membership_id
             WHERE w.membership_id=? AND w.settled=0 AND w.terminal IS NOT NULL AND j.state='active'
             LIMIT 1",
            )?
            .query_row([self.0], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        row.map(|(id, status)| {
            Ok((
                Uuid::parse_str(&id).map_err(|_| invalid("Invalid wake"))?,
                serde_json::from_str(&status)?,
            ))
        })
        .transpose()
    }
}

pub struct Settle(pub String, pub Uuid);
impl Statement for Settle {
    type Value = ();
    type Output = ();
    fn execute(&self, db: &Connection) -> Result<Prepared<()>, StoreError> {
        let changed = db.execute(
            "UPDATE agent_room_guest_wakes SET settled=1 WHERE membership_id=? AND op_id=? AND settled=0",
            params![self.0, self.1.to_string()],
        )? != 0;
        Ok(Prepared {
            value: (),
            changed,
            notification: Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(e: &StoreError) -> bool {
        isolated_rejection(e)
    }
}

pub struct ActiveMembership {
    pub peer: String,
    pub root: String,
    pub room: String,
}
impl Query for ActiveMembership {
    type Output = Option<(String, String)>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        Ok(db.query_row(
            "SELECT membership_id,room_title FROM agent_joined_remote_rooms
             WHERE home_peer_id=? AND home_root_id=? AND room_id=? AND state!='revoked' AND state='active'",
             params![self.peer,self.root,self.room],|row| Ok((row.get(0)?,row.get(1)?))
        ).optional()?)
    }
}

pub struct LeavingMembership {
    pub home: Home,
    pub room: String,
}
impl Query for LeavingMembership {
    type Output = Option<String>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        Ok(db
            .query_row(
                "SELECT membership_id FROM agent_joined_remote_rooms
                 WHERE home_peer_id=? AND home_root_id=? AND room_id=? AND state!='revoked' AND state='leaving'",
                params![self.home.peer_id, self.home.root_id, self.room],
                |row| row.get(0),
            )
            .optional()?)
    }
}

static EXCLUSIVE_AGENT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "s.id=j.local_session_id AND s.catalog_unpinned=1
             AND json_extract(s.configuration,'$.homeRoom.kind')='joined'
             AND json_extract(s.configuration,'$.homeRoom.membershipId')=j.membership_id
             AND NOT {}",
        super::lifecycle::SHARED
    )
});

pub fn leave_and_archive_in_tx(
    db: &Connection,
    membership_id: &str,
    session: &str,
    at: i64,
) -> Result<Notification, StoreError> {
    let exclusive = db
        .prepare_cached(&format!(
        "SELECT EXISTS(SELECT 1 FROM agent_joined_chat_rooms j JOIN session_control s ON s.id=?2
                       WHERE j.membership_id=?1 AND j.state='active' AND {})", *EXCLUSIVE_AGENT
    ))?
        .query_row(params![membership_id, session], |row| row.get::<_, bool>(0))?;
    if !exclusive {
        return Err(invalid("The agent is no longer exclusive to this room"));
    }
    Ok(Update {
        membership_id: membership_id.to_owned(),
        change: Change::Leave,
        at,
    }
    .execute(db)?
    .notification)
}

pub struct ActiveRooms {
    pub owner: super::RunOwner,
    pub local_session: Option<String>,
}

pub struct ActiveRoom {
    pub can_archive_agent: bool,
    pub activity: super::RoomParticipantActivity,
    pub binding: Binding,
    pub host_name: String,
    pub mode: String,
    pub name: String,
}
impl Query for ActiveRooms {
    type Output = Vec<ActiveRoom>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let activity = member_activity_sql(
            "agent_joined_room_actors",
            "m.local_session_id",
            "m.join_id=j.join_id AND (?2 IS NULL OR m.local_session_id=?2)",
        );
        let mut stmt = db.prepare_cached(&format!(
            "SELECT membership_id,home_root_id,room_id,room_title,updated_at,COALESCE(?2,local_session_id),
                    home_name,mode,human_display_name,{activity},
                    EXISTS(SELECT 1 FROM session_control s WHERE s.archived=0 AND {})
             FROM agent_joined_chat_rooms j
             WHERE state='active' AND (?2 IS NULL OR EXISTS(SELECT 1 FROM agent_joined_room_actors a WHERE a.join_id=j.join_id AND a.local_session_id=?2))
             ORDER BY joined_at DESC,membership_id", *EXCLUSIVE_AGENT
        ))?;
        let owner = serde_json::to_string(&self.owner)?;
        Ok(stmt
            .query_map(params![owner, self.local_session], |row| {
                Ok(ActiveRoom {
                    can_archive_agent: row.get(10)?,
                    activity: read_member_activity(row, 9)?,
                    binding: Binding::read(row)?,
                    host_name: row.get(6)?,
                    mode: row.get(7)?,
                    name: row.get(8)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }
}

pub struct Binding {
    pub id: String,
    pub root: String,
    pub room: String,
    pub title: String,
    pub updated: u64,
    pub session: Option<String>,
}
impl Binding {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            root: row.get(1)?,
            room: row.get(2)?,
            title: row.get(3)?,
            updated: row.get(4)?,
            session: row.get(5)?,
        })
    }

    pub fn uri(&self) -> String {
        room_uri(&self.root, &self.room)
    }
}

pub fn room_uri(root: &str, room: &str) -> String {
    format!("maka://root/{root}/session/{room}")
}

pub enum Bindings {
    Room {
        root: String,
        room: String,
        local_session: Option<String>,
    },
    Page {
        after: String,
        limit: usize,
        query: Option<String>,
        session: Option<String>,
    },
}
impl Query for Bindings {
    type Output = Vec<Binding>;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        match self {
            Self::Room {
                root,
                room,
                local_session,
            } => {
                let mut stmt = db.prepare_cached(
                    "SELECT membership_id,home_root_id,room_id,room_title,updated_at,local_session_id,
                            ?3 IS NULL OR EXISTS(SELECT 1 FROM agent_joined_room_actors a
                                WHERE a.join_id=r.join_id AND a.local_session_id=?3)
                     FROM agent_joined_chat_rooms r
                     WHERE state='active' AND home_root_id=?1 AND room_id=?2 LIMIT 2",
                )?;
                stmt.query_and_then(params![root, room, local_session], |row| {
                    if !row.get::<_, bool>(6)? {
                        return Err(invalid("Room is not bound to this Agent"));
                    }
                    Ok(Binding::read(row)?)
                })?
                .collect()
            }
            Self::Page {
                after,
                limit,
                query,
                session,
            } => {
                let mut stmt = db.prepare_cached(
                    "SELECT membership_id,home_root_id,room_id,room_title,updated_at,COALESCE(?3,local_session_id)
                     FROM agent_joined_chat_rooms
                   WHERE state='active' AND membership_id>?1 AND instr(lower(room_title),?2)>0
                     AND (?3 IS NULL OR EXISTS(SELECT 1 FROM agent_joined_room_actors a WHERE a.join_id=agent_joined_chat_rooms.join_id AND a.local_session_id=?3))
                   ORDER BY membership_id LIMIT ?4",
                )?;
                Ok(stmt
                    .query_map(
                        params![after, query.unwrap_or_default(), session, limit],
                        Binding::read,
                    )?
                    .collect::<Result<_, _>>()?)
            }
        }
    }
}
