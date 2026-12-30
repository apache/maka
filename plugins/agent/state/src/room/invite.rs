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
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub struct ActiveInvite {
    pub id: String,
    pub mode: String,
    pub max_uses: u32,
    pub uses: u32,
    pub expires_at: u64,
}

pub struct Invite {
    pub id: String,
    pub room: String,
    pub hash: [u8; 32],
    pub label: String,
    pub mode: String,
    pub max_uses: u32,
    pub expires_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentHint {
    pub session_id: String,
    pub title: String,
}

const MAX_DISPLAY_NAME_BYTES: usize = 128;
pub const MAX_ROOM_INVITE_USES: u32 = 1000;

pub fn validate_invite_max_uses(max_uses: u32) -> Result<(), StoreError> {
    if max_uses == 0 {
        return Err(invalid("Invite must allow at least one use"));
    }
    if max_uses > MAX_ROOM_INVITE_USES {
        return Err(invalid(format!(
            "Invite max uses must be at most {MAX_ROOM_INVITE_USES}"
        )));
    }
    Ok(())
}

pub fn validate_display_name(raw: &str) -> Result<&str, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid("Display name must not be empty"));
    }
    if trimmed.len() > MAX_DISPLAY_NAME_BYTES {
        return Err(invalid("Display name must be 128 UTF-8 bytes or fewer"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(invalid("Display name must not contain control characters"));
    }
    Ok(trimmed)
}

pub(super) fn non_empty_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamedGuestMember {
    pub membership_id: String,
    pub human_display_name: String,
    pub agent_title: Option<String>,
}

pub struct Redemption {
    pub peer: String,
    pub join_id: String,
    pub name: String,
    pub agent: Option<AgentHint>,
}

pub(super) struct Member {
    pub room: String,
    pub name: String,
    pub title: String,
    pub agent: Option<String>,
    pub agent_session_hint: Option<String>,
    pub chat_only: bool,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Watermark {
    pub through: u64,
    pub revision: u64,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemberEvent {
    Title(String),
    Revoked,
    Wake {
        op_id: Uuid,
        message_id: String,
        hop: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_session: Option<String>,
    },
}

fn shared_title(db: &Connection, owner: &str, room: &str) -> Result<String, StoreError> {
    db.query_row("SELECT coalesce(s.configuration->>'title',s.id)
         FROM agent_rooms r JOIN session_control s ON s.id=r.session
         WHERE r.owner=? AND r.session=? AND s.archived=0
           AND coalesce(s.configuration->>'incognito',0)=0
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)", params![owner, room], |row| row.get(0))
        .optional()?
        .ok_or(StoreError::SessionNotFound)
}

fn membership_archived(
    db: &Connection,
    owner: &str,
    peer: &str,
    membership: &str,
) -> Result<bool, StoreError> {
    Ok(db
        .query_row(
            "SELECT 1
             FROM agent_room_memberships m
             JOIN agent_rooms r ON r.owner=m.owner AND r.session=m.room
             JOIN session_control s ON s.id=r.session
             WHERE m.owner=? AND m.peer_id=? AND m.membership_id=? AND m.status='active'
               AND s.archived=1
               AND coalesce(s.configuration->>'incognito',0)=0
               AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
            params![owner, peer, membership],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub(super) fn authorize(
    db: &Connection,
    owner: &str,
    peer: &str,
    membership: &str,
) -> Result<Member, StoreError> {
    let (room, name, agent, agent_session_hint, chat_only): (
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
    ) = db
        .query_row(
            "SELECT room,human_display_name,CASE WHEN mode='collaborate' THEN agent_title END,CASE WHEN mode='collaborate' THEN agent_session_hint END,mode='chat_only' FROM agent_room_chat_members
         WHERE owner=? AND peer_id=? AND membership_id=? AND status='active'",
            params![owner, peer, membership],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .ok_or(StoreError::SessionNotFound)?;
    let title = shared_title(db, owner, &room)?;
    Ok(Member {
        room,
        name,
        title,
        agent,
        agent_session_hint,
        chat_only,
    })
}

pub(super) struct Read<F>(pub(super) F);
impl<T: Send + 'static, F> Query for Read<F>
where
    F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
{
    type Output = T;
    fn execute(self, db: &Connection) -> Result<T, StoreError> {
        (self.0)(db)
    }
}

pub(super) struct Write<F>(pub(super) F);
impl<T: Send + 'static, F> Statement for Write<F>
where
    F: Fn(&Connection) -> Result<Prepared<T>, StoreError> + Send + 'static,
{
    type Value = T;
    type Output = T;
    fn execute(&self, db: &Connection) -> Result<Prepared<T>, StoreError> {
        (self.0)(db)
    }
    fn committed(value: T) -> T {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

fn change<T>(value: T, room: Option<String>) -> Prepared<T> {
    Prepared {
        value,
        changed: true,
        notification: Notification::METADATA.with_sessions(room),
    }
}

impl RoomStore {
    pub async fn shared_title(&self, room: &str) -> Result<String, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let room = room.to_owned();
        self.data
            .query(Read(move |db: &Connection| shared_title(db, &owner, &room)))
            .await
    }

    pub async fn active_invites(&self, room: String) -> Result<Vec<ActiveInvite>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        self.data
            .query(Read(move |db: &Connection| {
                shared_title(db, &owner, &room)?;
                let mut stmt = db.prepare_cached(
                    "SELECT invite_id,mode,max_uses,uses,expires_at FROM agent_room_invites
                 WHERE owner=? AND room=? AND revoked_at IS NULL
                   AND expires_at>unixepoch('subsec')*1000 AND uses<max_uses
                 ORDER BY created_at DESC,invite_id",
                )?;
                Ok(stmt
                    .query_map(params![owner, room], |row| {
                        Ok(ActiveInvite {
                            id: row.get(0)?,
                            mode: row.get(1)?,
                            max_uses: row.get(2)?,
                            uses: row.get(3)?,
                            expires_at: row.get(4)?,
                        })
                    })?
                    .collect::<Result<_, _>>()?)
            }))
            .await
    }

    pub async fn issue_invite(&self, invite: Invite) -> Result<(), StoreError> {
        validate_invite_max_uses(invite.max_uses)?;
        let owner = serde_json::to_string(&self.owner)?;
        let op = Write(move |db: &Connection| {
            shared_title(db, &owner, &invite.room)?;
            db.execute(
                "INSERT INTO agent_room_invites(invite_id,owner,room,secret_hash,label,mode,max_uses,expires_at,created_at)
                        VALUES(?,?,?,?,?,?,?,?,cast(unixepoch('subsec')*1000 AS INTEGER))",
                params![
                    invite.id,
                    owner,
                    invite.room,
                    invite.hash,
                    invite.label,
                    invite.mode,
                    invite.max_uses,
                    integer(invite.expires_at)?
                ],
            )?;
            Ok(change((), None))
        });
        self.data.write(op).await
    }

    pub async fn revoke_invite(&self, id: String, room: Option<String>) -> Result<(), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let op = Write(move |db: &Connection| {
            if db.execute(
                "UPDATE agent_room_invites SET revoked_at=cast(unixepoch('subsec')*1000 AS INTEGER)
                       WHERE owner=?1 AND invite_id=?2 AND revoked_at IS NULL AND (?3 IS NULL OR room=?3)",
                params![owner, id,room],
            )? == 0
            {
                return Err(StoreError::SessionNotFound);
            }
            Ok(change((), None))
        });
        self.data.write(op).await
    }

    pub async fn preview_invite(&self, id: String, hash: [u8; 32]) -> Result<String, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let op = Read(move |db: &Connection| {
            let room: String = db
                .query_row("SELECT room FROM agent_room_invites WHERE owner=? AND invite_id=? AND secret_hash=?
                   AND revoked_at IS NULL AND expires_at>unixepoch('subsec')*1000 AND uses<max_uses", params![owner, id, hash], |r| r.get(0))
                .optional()?
                .ok_or(StoreError::SessionNotFound)?;
            shared_title(db, &owner, &room)
        });
        self.data.query(op).await
    }

    pub async fn verify_redeemable(
        &self,
        id: String,
        hash: [u8; 32],
        peer: String,
        join_id: String,
    ) -> Result<(), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let op = Read(move |db: &Connection| {
            let (room, usable): (String, bool) = db
                .query_row(
                    "SELECT room, revoked_at IS NULL AND expires_at>unixepoch('subsec')*1000 AND uses<max_uses
                     FROM agent_room_invites WHERE owner=? AND invite_id=? AND secret_hash=?",
                    params![owner, id, hash],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or(StoreError::SessionNotFound)?;
            shared_title(db, &owner, &room)?;
            if let Some(valid) = db
                .query_row(
                    "SELECT status='active' AND invite_id=? FROM agent_room_memberships
                     WHERE owner=? AND room=? AND peer_id=? AND join_id=?",
                    params![id, owner, room, peer, join_id],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
            {
                return if valid {
                    Ok(())
                } else {
                    Err(StoreError::SessionNotFound)
                };
            }
            if !usable {
                return Err(StoreError::SessionNotFound);
            }
            Ok(())
        });
        self.data.query(op).await
    }

    pub async fn redeem(
        &self,
        id: String,
        hash: [u8; 32],
        guest: Redemption,
    ) -> Result<String, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let membership = Uuid::new_v4().to_string();
        let op = Write(move |db: &Connection| {
            let room: String = db
                .query_row("SELECT room FROM agent_room_invites WHERE owner=? AND invite_id=? AND secret_hash=?", params![owner, id, hash], |r| r.get(0))
                .optional()?
                .ok_or(StoreError::SessionNotFound)?;
            let title = shared_title(db, &owner, &room)?;
            if let Some((previous, valid)) = db
                .query_row(
                    "SELECT membership_id, status='active' AND invite_id=? FROM agent_room_memberships
                 WHERE owner=? AND room=? AND peer_id=? AND join_id=?",
                    params![id, owner, room, guest.peer, guest.join_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
                )
                .optional()?
            {
                if !valid {
                    return Err(StoreError::SessionNotFound);
                }
                return Ok(Prepared {
                    value: previous,
                    changed: false,
                    notification: Notification::NONE,
                });
            }
            if db.execute("UPDATE agent_room_invites SET uses=uses+1 WHERE invite_id=?
                    AND revoked_at IS NULL AND expires_at>unixepoch('subsec')*1000 AND uses<max_uses", [&id])? == 0 {
                return Err(StoreError::SessionNotFound);
            }
            db.execute(
                "INSERT INTO agent_room_memberships(membership_id,owner,room,peer_id,join_id,invite_id,human_display_name,mode,status,created_at)
                    SELECT ?,owner,room,?,?,invite_id,?,mode,'active',cast(unixepoch('subsec')*1000 AS INTEGER)
                    FROM agent_room_invites WHERE invite_id=?",
                params![
                    membership,
                    guest.peer,
                    guest.join_id,
                    guest.name,
                    id
                ],
            )?;
            if let Some(agent) = &guest.agent {
                set_default_agent(db, &membership, Some(&agent.title), Some(&agent.session_id))?;
            }
            db.execute("INSERT INTO agent_room_membership_outbox(membership_id,kind,payload) VALUES(?,'title',?)", params![membership, title])?;
            bump(db, &owner, &room)?;
            bump_catalog(db)?;
            Ok(change(membership.clone(), Some(room)))
        });
        self.data.write(op).await
    }

    pub async fn revoke_member(&self, id: &str, peer: Option<String>) -> Result<(), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let id = id.to_owned();
        let op = Write(move |db: &Connection| {
            let (room, active): (String, bool) = db
                .query_row("SELECT room,status='active' FROM agent_room_memberships WHERE owner=?1 AND membership_id=?2 AND (?3 IS NULL OR peer_id=?3)", params![owner, id, peer], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
                .ok_or(StoreError::SessionNotFound)?;
            if !active {
                return Ok(Prepared {
                    value: (),
                    changed: false,
                    notification: Notification::NONE,
                });
            }
            revoke_active(db, &owner, &room, &id, peer.is_none())?;
            let mut result = change((), Some(room));
            result.notification = result.notification.with_sessions([core::member_route(&id)]);
            Ok(result)
        });
        self.data.write(op).await
    }

    pub async fn authorize_member(&self, peer: &str, id: &str) -> Result<(), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let (peer, id) = (peer.to_owned(), id.to_owned());
        self.data
            .query(Read(move |db: &Connection| {
                authorize(db, &owner, &peer, &id).map(|_| ())
            }))
            .await
    }

    pub fn set_guest_avatar_statement(
        &self,
        peer: String,
        membership_id: String,
        agent: bool,
        avatar_id: Option<String>,
        upload: Option<crate::artifacts::PreparedUpload>,
    ) -> SetGuestAvatarStatement {
        SetGuestAvatarStatement {
            owner: self.owner.clone(),
            peer,
            membership_id,
            agent,
            avatar_id,
            upload,
        }
    }

    pub fn rename_guest_member_statement(
        &self,
        room: String,
        membership_id: String,
        human_display_name: Option<String>,
        agent_title: Option<String>,
    ) -> impl Statement<Value = RenamedGuestMember, Output = RenamedGuestMember> + 'static {
        let owner = self.owner.clone();
        Write(move |db: &Connection| {
            let owner = serde_json::to_string(&owner)?;
            super::ensure_room_writable(db, &owner, &room)?;
            let (renamed, changed) = rename_guest_membership_tx(
                db,
                &owner,
                &room,
                &membership_id,
                human_display_name.as_deref(),
                agent_title.as_deref(),
            )?;
            if changed {
                Ok(change(renamed, Some(room.clone())))
            } else {
                Ok(Prepared {
                    value: renamed,
                    changed: false,
                    notification: Notification::NONE,
                })
            }
        })
    }

    pub async fn membership(&self, peer: &str, id: &str) -> Result<Membership, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let peer = peer.to_owned();
        let id = id.to_owned();
        let op = Read(move |db: &Connection| {
            let room = db
                .query_row("SELECT room FROM agent_room_memberships WHERE owner=? AND peer_id=? AND membership_id=?", params![owner, peer, id], |r| r.get(0))
                .optional()?
                .ok_or(StoreError::SessionNotFound)?;
            Ok(Membership {
                owner,
                peer,
                id,
                room,
            })
        });
        self.data.query(op).await
    }
}

pub(super) fn revoke_active(
    db: &Connection,
    owner: &str,
    room: &str,
    id: &str,
    notify: bool,
) -> Result<bool, StoreError> {
    if db.execute(
        "UPDATE agent_room_memberships SET status='revoked',revoked_at=cast(unixepoch('subsec')*1000 AS INTEGER)
         WHERE membership_id=? AND owner=? AND room=? AND status='active'",
        params![id, owner, room],
    )? == 0 {
        return Ok(false);
    }
    db.execute("UPDATE agent_room_membership_outbox SET status='cancelled',payload=NULL WHERE membership_id=? AND status='pending' AND terminal IS NULL", [id])?;
    if notify {
        db.execute(
            "INSERT INTO agent_room_membership_outbox(membership_id,kind) VALUES(?,'revoked')",
            [id],
        )?;
    }
    bump(db, owner, room)?;
    bump_catalog(db)?;
    Ok(true)
}

pub(super) fn rename_guest_membership_tx(
    db: &Connection,
    owner: &str,
    room: &str,
    membership_id: &str,
    human_display_name: Option<&str>,
    agent_title: Option<&str>,
) -> Result<(RenamedGuestMember, bool), StoreError> {
    if human_display_name.is_none() && agent_title.is_none() {
        return Err(invalid("At least one display name must be provided"));
    }
    let next_human = human_display_name.map(validate_display_name).transpose()?;
    let next_agent = agent_title.map(validate_display_name).transpose()?;
    let (current_human, current_agent, mode): (String, Option<String>, String) = db
        .query_row(
            "SELECT human_display_name,agent_title,mode FROM agent_room_chat_members
             WHERE owner=? AND room=? AND membership_id=? AND status='active'",
            params![owner, room, membership_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(StoreError::SessionNotFound)?;
    if next_agent.is_some() && (mode != "collaborate" || current_agent.is_none()) {
        return Err(invalid("Guest membership has no bound agent"));
    }
    let resolved_human = next_human.unwrap_or(&current_human).to_owned();
    let resolved_agent = match next_agent {
        Some(title) => Some(title.to_owned()),
        None => current_agent.clone(),
    };
    let changed = resolved_human != current_human || resolved_agent != current_agent;
    if changed {
        db.execute(
            "UPDATE agent_room_memberships SET human_display_name=?
             WHERE owner=? AND room=? AND membership_id=? AND status='active'",
            params![resolved_human, owner, room, membership_id],
        )?;
        if let Some(title) = next_agent {
            db.execute(
                "UPDATE agent_room_actors SET title=? WHERE membership_id=? AND is_default=1",
                params![title, membership_id],
            )?;
        }
        bump(db, owner, room)?;
    }
    Ok((
        RenamedGuestMember {
            membership_id: membership_id.to_owned(),
            human_display_name: resolved_human,
            agent_title: if mode == "collaborate" {
                resolved_agent
            } else {
                None
            },
        },
        changed,
    ))
}

pub struct SetGuestAvatarStatement {
    owner: RunOwner,
    peer: String,
    membership_id: String,
    agent: bool,
    avatar_id: Option<String>,
    upload: Option<crate::artifacts::PreparedUpload>,
}

impl Statement for SetGuestAvatarStatement {
    type Value = Option<String>;
    type Output = Option<String>;

    fn retain(&self) -> Vec<std::sync::Arc<dyn Send + Sync>> {
        self.upload.iter().flat_map(Statement::retain).collect()
    }

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let member = authorize(db, &owner, &self.peer, &self.membership_id)?;
        super::ensure_room_writable(db, &owner, &member.room)?;
        if self.agent && (member.chat_only || member.agent.is_none()) {
            return Err(invalid("Guest membership has no bound agent"));
        }
        if let Some(id) = &self.avatar_id
            && !maka_agent_facts::room::is_valid_room_avatar_id(id)
        {
            return Err(invalid("Invalid Room avatar identifier"));
        }
        if self.avatar_id.is_some() != self.upload.is_some() {
            return Err(invalid(
                "Room avatar update requires matching artifact payload",
            ));
        }
        let current: Option<String> = if self.agent {
            db.query_row(
                "SELECT agent_avatar_id FROM agent_room_chat_members WHERE owner=? AND room=? AND membership_id=? AND status='active'",
                params![owner, member.room, self.membership_id],
                |r| r.get(0),
            )?
        } else {
            db.query_row(
                "SELECT human_avatar_id FROM agent_room_memberships WHERE owner=? AND room=? AND membership_id=? AND status='active'",
                params![owner, member.room, self.membership_id],
                |r| r.get(0),
            )?
        };
        let mut upload_changed = false;
        if let Some(upload) = &self.upload {
            let uploaded = upload.execute(db)?;
            upload_changed = uploaded.changed;
        }
        let column_changed = current != self.avatar_id;
        if column_changed {
            if self.agent {
                db.execute(
                    "UPDATE agent_room_actors SET avatar_id=? WHERE membership_id=? AND is_default=1",
                    params![self.avatar_id, self.membership_id],
                )?;
            } else {
                db.execute(
                    "UPDATE agent_room_memberships SET human_avatar_id=?1 WHERE owner=?2 AND room=?3 AND membership_id=?4 AND status='active'",
                    params![self.avatar_id, owner, member.room, self.membership_id],
                )?;
            }
            bump(db, &owner, &member.room)?;
        }
        let changed = column_changed || upload_changed;
        Ok(Prepared {
            value: self.avatar_id.clone(),
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions(Some(member.room))
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

fn set_default_agent(
    db: &Connection,
    member: &str,
    title: Option<&str>,
    hint: Option<&str>,
) -> Result<(), StoreError> {
    db.execute(
        "DELETE FROM agent_room_actors WHERE membership_id=? AND is_default=1 AND (? IS NULL OR session_hint IS NOT ?)",
        params![member, title, hint],
    )?;
    if let Some(title) = title {
        db.execute(
            "INSERT INTO agent_room_actors(membership_id,actor_id,session_hint,title,is_default)
             VALUES(?,lower(hex(randomblob(16))),?,?,1)
             ON CONFLICT(membership_id,session_hint) DO UPDATE SET title=excluded.title,is_default=1
             ON CONFLICT(membership_id) WHERE is_default=1 DO UPDATE SET title=excluded.title",
            params![member, hint, title],
        )?;
    }
    Ok(())
}

pub(super) fn update_guest_agent_binding_tx(
    db: &Connection,
    owner: &str,
    room: &str,
    membership_id: &str,
    agent_title: Option<&str>,
    agent_session_hint: Option<&str>,
) -> Result<bool, StoreError> {
    super::ensure_room_writable(db, owner, room)?;
    let next_title = agent_title.map(validate_display_name).transpose()?;
    let next_hint = match (next_title, agent_session_hint) {
        (None, Some(_)) => {
            return Err(invalid("Agent session hint requires an agent title"));
        }
        (None, None) => None,
        (Some(_), Some(hint)) => Some(super::core::validate_session_id(hint)?),
        (Some(_), None) => None,
    };
    let (current_title, current_hint, mode): (Option<String>, Option<String>, String) = db
        .query_row(
            "SELECT agent_title,agent_session_hint,mode FROM agent_room_chat_members
             WHERE owner=? AND room=? AND membership_id=? AND status='active'",
            params![owner, room, membership_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(StoreError::SessionNotFound)?;
    if mode != "collaborate" {
        return Err(invalid("Chat-only memberships cannot bind an agent"));
    }
    let binding_changed =
        next_title != current_title.as_deref() || next_hint != current_hint.as_deref();
    if binding_changed {
        set_default_agent(db, membership_id, next_title, next_hint)?;
        bump_catalog(db)?;
        if next_title.is_none() || next_hint != current_hint.as_deref() {
            db.execute(
                "UPDATE agent_rooms SET default_responder=NULL
                 WHERE owner=?1 AND session=?2 AND default_responder=?3",
                params![owner, room, format!("guest_agent_{membership_id}")],
            )?;
        }
    }
    let wakes_cancelled = if next_title.is_none() {
        db.execute(
            "UPDATE agent_room_membership_outbox SET status='cancelled',payload=NULL
             WHERE membership_id=? AND kind='wake' AND status='pending' AND terminal IS NULL",
            [membership_id],
        )? != 0
    } else if next_hint != current_hint.as_deref() {
        db.execute(
            "UPDATE agent_room_membership_outbox SET status='cancelled',payload=NULL
             WHERE membership_id=? AND kind='wake' AND status='pending' AND acknowledged=0 AND terminal IS NULL",
            [membership_id],
        )? != 0
    } else {
        false
    };
    let changed = binding_changed || wakes_cancelled;
    if changed {
        bump(db, owner, room)?;
    }
    Ok(changed)
}

pub(super) fn bump(db: &Connection, owner: &str, room: &str) -> Result<(), StoreError> {
    db.execute(
        "UPDATE agent_rooms SET revision=revision+1 WHERE owner=? AND session=?",
        params![owner, room],
    )?;
    Ok(())
}

/// The session list counts a Room's Agents, so who is inside is part of its structure.
pub(super) fn bump_catalog(db: &Connection) -> Result<(), StoreError> {
    db.execute(
        "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
        [],
    )?;
    Ok(())
}

#[derive(Clone)]
pub struct Membership {
    owner: String,
    peer: String,
    id: String,
    pub room: String,
}

impl Membership {
    pub async fn is_revoked(&self, data: &DataWriter) -> Result<bool, StoreError> {
        let m = self.clone();
        data.query(Read(move |db: &Connection| {
            match authorize(db, &m.owner, &m.peer, &m.id) {
                Ok(_) => Ok(false),
                Err(StoreError::SessionNotFound)
                    if membership_archived(db, &m.owner, &m.peer, &m.id)? =>
                {
                    Ok(false)
                }
                Err(StoreError::SessionNotFound) => Ok(true),
                Err(error) => Err(error),
            }
        }))
        .await
    }

    pub fn verify_post(&self, db: &Connection, mentions: &[String]) -> Result<(), StoreError> {
        authorize(db, &self.owner, &self.peer, &self.id)?;
        if !mentions.is_empty() {
            let members = super::projection::roster(db, &self.owner, &self.room)?;
            if !mentions
                .iter()
                .all(|id| members.iter().any(|member| member.address == *id))
            {
                return Err(invalid("Mention target left the room"));
            }
        }
        Ok(())
    }

    pub async fn watermark(&self, data: &DataWriter) -> Result<Watermark, StoreError> {
        let m = self.clone();
        data.query(Read(move |db: &Connection| {
            authorize(db, &m.owner, &m.peer, &m.id)?;
            let revision = db.query_row(
                "SELECT revision FROM agent_rooms WHERE owner=? AND session=?",
                params![m.owner, m.room],
                |r| r.get(0),
            )?;
            Ok(Watermark {
                through: tail(db, &m.owner, &m.room)?,
                revision,
            })
        }))
        .await
    }

    pub async fn watch_attachment(
        &self,
        data: &DataWriter,
        message: &str,
        attachment: &str,
    ) -> Result<(), StoreError> {
        let mut changes = data.subscribe_session(&self.room)?;
        loop {
            let m = self.clone();
            let message = message.to_owned();
            let attachment = attachment.to_owned();
            data.query(Read(move |db: &Connection| {
                authorize(db, &m.owner, &m.peer, &m.id)?;
                if message.is_empty() {
                    Ok(())
                } else {
                    super::projection::visible_attachment(
                        db,
                        &m.owner,
                        &m.room,
                        &message,
                        &attachment,
                    )
                    .map(|_| ())
                }
            }))
            .await?;
            changes.changed().await?;
        }
    }

    pub async fn pending(
        &self,
        data: &DataWriter,
    ) -> Result<Option<(i64, MemberEvent)>, StoreError> {
        let m = self.clone();
        let op = Read(move |db: &Connection| {
            let mut stmt = db.prepare_cached(
                "SELECT id,kind,payload,op_id,hop FROM agent_room_membership_outbox
                WHERE membership_id=? AND status='pending' AND acknowledged=0 AND terminal IS NULL ORDER BY id LIMIT 1",
            )?;
            let mut rows = stmt.query([&m.id])?;
            if let Some(row) = rows.next()? {
                let id = row.get(0)?;
                let kind: String = row.get(1)?;
                let authorized = if kind != "revoked" {
                    match authorize(db, &m.owner, &m.peer, &m.id) {
                        Ok(member) => Some(member),
                        Err(StoreError::SessionNotFound)
                            if membership_archived(db, &m.owner, &m.peer, &m.id)? =>
                        {
                            return Ok(None);
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    None
                };
                let event = match kind.as_str() {
                    "revoked" => MemberEvent::Revoked,
                    "title" => MemberEvent::Title(row.get(2)?),
                    "wake" => {
                        let Some(member) = authorized else {
                            return Ok(None);
                        };
                        if member.agent.is_none() {
                            return Ok(None);
                        }
                        MemberEvent::Wake {
                            message_id: row.get(2)?,
                            op_id: Uuid::parse_str(&row.get::<_, String>(3)?)
                                .map_err(|_| invalid("Invalid wake"))?,
                            hop: row.get(4)?,
                            target_session: member.agent_session_hint,
                        }
                    }
                    _ => return Err(invalid("Unsupported Room event")),
                };
                Ok(Some((id, event)))
            } else {
                match authorize(db, &m.owner, &m.peer, &m.id) {
                    Ok(_) => Ok(None),
                    Err(StoreError::SessionNotFound)
                        if membership_archived(db, &m.owner, &m.peer, &m.id)? =>
                    {
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            }
        });
        data.query(op).await
    }

    pub async fn complete(
        &self,
        data: &DataWriter,
        op_id: Uuid,
        terminal: Terminal,
    ) -> Result<(), StoreError> {
        let m = self.clone();
        let op = op_id.to_string();
        let outcome = serde_json::to_string(&terminal)?;
        data.write(Write(move |db: &Connection| {
            authorize(db, &m.owner, &m.peer, &m.id)?;
            let changed = db.execute(
                "UPDATE agent_room_membership_outbox SET terminal=?, acknowledged=1
                 WHERE membership_id=? AND op_id=? AND terminal IS NULL AND status='pending'",
                params![outcome, m.id, op],
            )?;
            if changed == 0 {
                db.query_row(
                    "SELECT 1 FROM agent_room_membership_outbox
                     WHERE membership_id=? AND op_id=? AND (terminal=? OR status='cancelled')",
                    params![m.id, op, outcome],
                    |_| Ok(()),
                )
                .optional()?
                .ok_or(StoreError::SessionNotFound)?;
                return Ok(Prepared {
                    value: (),
                    changed: false,
                    notification: Notification::NONE,
                });
            }
            bump(db, &m.owner, &m.room)?;
            Ok(change((), Some(m.room.clone())))
        }))
        .await
    }

    pub async fn ack(&self, data: &DataWriter, event: i64) -> Result<(), StoreError> {
        let m = self.clone();
        let op = Write(move |db: &Connection| {
            if db.execute(
                "UPDATE agent_room_membership_outbox SET acknowledged=1
                 WHERE membership_id=? AND id=? AND kind='wake' AND status='pending' AND acknowledged=0",
                params![m.id, event],
            )? != 0 {
                bump(db, &m.owner, &m.room)?;
                return Ok(change((), Some(m.room.clone())));
            }
            let changed = db.execute(
                "DELETE FROM agent_room_membership_outbox WHERE membership_id=? AND id=? AND kind!='wake'",
                params![m.id, event],
            )? != 0;
            Ok(Prepared {
                value: (),
                changed,
                notification: Notification::NONE,
            })
        });
        data.write(op).await
    }
}
