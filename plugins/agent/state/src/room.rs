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

pub mod core;
pub use core::strip_guest_layout;
pub mod guest;
pub mod invite;
pub mod lifecycle;
pub mod projection;

use crate::{artifacts::PreparedUpload, store::invalid};
use maka_agent_facts::{
    durable::{BackendSpec, Fact, RunId, RunOwner, StopRequester, Terminal, UnixMillis},
    executor::{BackendPreference, NativeRuntime, Selection},
    input::MessageInput,
    room::{
        PublishedEvidence, RoomActor, RoomAuthor, RoomDelivery, RoomDeliveryState, RoomMember,
        RoomMemberPlan, RoomMessage, RoomPage, RoomParticipantActivity, RoomPosition, RoomReaction,
        RoomSearchMatch, RoomSearchPage, RoomSharedRoom, RoomState, is_valid_room_avatar_id,
    },
};
use maka_event_log::{
    CommitTopic, StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone)]
pub struct RoomStore {
    data: DataWriter,
    owner: RunOwner,
    local_root: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeAvatarTarget {
    Owner,
    LocalMember { session_id: String },
    RemoteMember { root_id: String, session_id: String },
}

#[derive(Clone, Debug)]
pub struct Post {
    pub session: String,
    pub id: String,
    pub at: UnixMillis,
    pub author: RoomAuthor,
    pub content: MessageInput,
    pub reply_to: Option<String>,
    pub mentions: Vec<String>,
    pub deliveries: Vec<RoomDelivery>,
    pub published_evidence: Vec<PublishedEvidence>,
}

/// Snapshot of recent Room context used to orient a mentioned Agent without extra round-trips.
#[derive(Clone, Debug)]
pub struct RoomContextSnapshot {
    pub topic: String,
    pub owner_display_name: Option<String>,
    pub members: Vec<RoomMember>,
    pub pinned: Vec<RoomMessage>,
    pub recent: Vec<RoomMessage>,
    pub has_earlier: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamedMember {
    pub root_id: Option<String>,
    pub session_id: String,
    pub display_name: Option<String>,
    pub title: String,
}

impl RoomStore {
    pub fn new(data: DataWriter, owner: RunOwner) -> Self {
        Self {
            data,
            owner,
            local_root: None,
        }
    }

    pub fn with_local_root(mut self, local_root: impl Into<String>) -> Self {
        self.local_root = Some(local_root.into());
        self
    }

    pub fn create_statement(&self, session: String) -> CreateRoom {
        self.create_with_layout(session, maka_room_runtime::RoomLayout::chat())
    }

    pub fn create_with_layout(
        &self,
        session: String,
        layout: maka_room_runtime::RoomLayout,
    ) -> CreateRoom {
        CreateRoom {
            owner: self.owner.clone(),
            session,
            layout,
        }
    }

    pub fn post_statement(&self, post: Post) -> PostStatement {
        PostStatement {
            owner: self.owner.clone(),
            post,
            hop: 0,
            implicit_guest_target: None,
            skip_auto_enroll: None,
        }
    }

    pub fn set_topic_statement(&self, session: String, topic: String) -> SetTopicStatement {
        SetTopicStatement {
            owner: self.owner.clone(),
            session,
            topic,
        }
    }

    pub fn set_muted_statement(&self, session: String, muted: bool) -> SetMutedStatement {
        SetMutedStatement {
            owner: self.owner.clone(),
            session,
            muted,
        }
    }

    pub fn set_default_responder_statement(
        &self,
        session: String,
        default_responder: Option<String>,
    ) -> SetDefaultResponderStatement {
        SetDefaultResponderStatement {
            owner: self.owner.clone(),
            session,
            default_responder,
        }
    }

    pub fn add_members_statement(
        &self,
        session: String,
        member_sessions: Vec<String>,
        at: UnixMillis,
    ) -> AddMembersStatement {
        AddMembersStatement {
            owner: self.owner.clone(),
            session,
            member_sessions,
            at,
        }
    }

    pub fn remove_members_statement(
        &self,
        session: String,
        member_sessions: Vec<String>,
    ) -> RemoveMembersStatement {
        RemoveMembersStatement {
            owner: self.owner.clone(),
            session,
            member_sessions,
        }
    }

    pub fn remote_member_statement(
        &self,
        room: String,
        root: String,
        session: String,
        added_at: Option<UnixMillis>,
    ) -> RemoteMemberStatement {
        RemoteMemberStatement {
            owner: self.owner.clone(),
            room,
            root,
            session,
            added_at,
            member_title: None,
            root_name: None,
        }
    }

    pub fn rename_member_statement(
        &self,
        room: String,
        root_id: Option<String>,
        session_id: String,
        display_name: String,
    ) -> RenameMemberStatement {
        RenameMemberStatement {
            owner: self.owner.clone(),
            room,
            root_id,
            session_id,
            display_name,
        }
    }

    pub fn set_home_avatar_statement(
        &self,
        session: String,
        target: HomeAvatarTarget,
        avatar_id: Option<String>,
        upload: Option<PreparedUpload>,
    ) -> SetHomeAvatarStatement {
        SetHomeAvatarStatement {
            owner: self.owner.clone(),
            session,
            target,
            avatar_id,
            upload,
        }
    }

    pub fn react_statement(
        &self,
        session: String,
        message_id: String,
        actor: RoomActor,
        emoji: String,
        add: Option<bool>,
        at: UnixMillis,
    ) -> ReactStatement {
        ReactStatement {
            owner: self.owner.clone(),
            session,
            message_id,
            actor,
            emoji,
            add,
            at,
        }
    }

    pub fn pin_statement(
        &self,
        session: String,
        message_id: String,
        pinned: bool,
        at: UnixMillis,
    ) -> PinStatement {
        PinStatement {
            owner: self.owner.clone(),
            session,
            message_id,
            pinned,
            at,
        }
    }

    pub fn edit_message_statement(
        &self,
        session: String,
        message_id: String,
        actor: RoomActor,
        text: String,
        at: UnixMillis,
    ) -> EditMessageStatement {
        EditMessageStatement {
            owner: self.owner.clone(),
            session,
            message_id,
            actor,
            text,
            at,
        }
    }

    pub fn delete_message_statement(
        &self,
        session: String,
        message_id: String,
        actor: RoomActor,
        at: UnixMillis,
    ) -> DeleteMessageStatement {
        DeleteMessageStatement {
            owner: self.owner.clone(),
            session,
            message_id,
            actor,
            at,
        }
    }

    pub fn stop_message_statement(
        &self,
        session: String,
        message_id: String,
        member_session_id: Option<String>,
        control_seed: Vec<u8>,
        at: UnixMillis,
    ) -> StopMessageStatement {
        StopMessageStatement {
            owner: self.owner.clone(),
            session,
            message_id,
            member_session_id,
            control_seed,
            at,
        }
    }

    pub async fn exists(&self, session: &str) -> Result<bool, StoreError> {
        self.data
            .query(Exists(self.owner.clone(), session.to_owned()))
            .await
    }

    pub async fn get(
        &self,
        session: &str,
        message_id: &str,
    ) -> Result<Option<RoomMessage>, StoreError> {
        self.data
            .query(Get {
                owner: self.owner.clone(),
                session: session.to_owned(),
                message_id: message_id.to_owned(),
            })
            .await
    }

    pub async fn has_message(&self, session: &str, message_id: &str) -> Result<bool, StoreError> {
        self.data
            .query(HasMessage {
                owner: self.owner.clone(),
                session: session.to_owned(),
                message_id: message_id.to_owned(),
            })
            .await
    }

    pub async fn capture(&self, session: &str) -> Result<u64, StoreError> {
        self.data
            .query(Capture(self.owner.clone(), session.to_owned()))
            .await
    }

    /// Monotonic watermark that advances on Room messages, metadata/member/reaction/pin changes,
    /// and member run activity changes so watchers stay live without polling.
    pub async fn watch_watermark(&self, session: &str) -> Result<(u64, u64), StoreError> {
        self.data
            .query(WatchWatermark(self.owner.clone(), session.to_owned()))
            .await
    }

    pub async fn watch_members(&self, session: &str) -> Result<Vec<String>, StoreError> {
        self.data
            .query(WatchMembers(self.owner.clone(), session.to_owned()))
            .await
    }

    pub async fn watch_shared_rooms(&self, session: &str) -> Result<Vec<String>, StoreError> {
        self.data
            .query(WatchSharedRooms(self.owner.clone(), session.to_owned()))
            .await
    }

    pub async fn state(&self, session: &str) -> Result<RoomState, StoreError> {
        self.data
            .query(StateQuery {
                owner: self.owner.clone(),
                session: session.to_owned(),
            })
            .await
    }

    pub async fn active_default_responder(
        &self,
        session: &str,
    ) -> Result<Option<String>, StoreError> {
        self.data
            .query(DefaultResponderQuery {
                owner: self.owner.clone(),
                session: session.to_owned(),
            })
            .await
    }

    pub fn is_active_default_responder_in_tx(
        &self,
        c: &Connection,
        session: &str,
        target: &str,
    ) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        Ok(active_default_responder_tx(c, &owner, session)?.as_deref() == Some(target))
    }

    /// The conversations that answer for these: a check of a plan goes to the seat of its plan.
    pub async fn seats(
        &self,
        session: &str,
        members: Vec<String>,
    ) -> Result<Vec<String>, StoreError> {
        self.data
            .query(SeatsQuery {
                owner: self.owner.clone(),
                session: session.to_owned(),
                members,
            })
            .await
    }

    pub async fn context_snapshot(
        &self,
        session: &str,
        recent_limit: u32,
        extra_session_ids: Vec<String>,
    ) -> Result<RoomContextSnapshot, StoreError> {
        self.data
            .query(ContextSnapshotQuery {
                owner: self.owner.clone(),
                session: session.to_owned(),
                recent_limit,
                extra_session_ids,
            })
            .await
    }

    pub async fn search(
        &self,
        session: &str,
        query: String,
        limit: u32,
        before_sequence: Option<u64>,
    ) -> Result<RoomSearchPage, StoreError> {
        self.data
            .query(SearchQuery {
                owner: self.owner.clone(),
                session: session.to_owned(),
                query,
                limit,
                before_sequence,
            })
            .await
    }

    pub async fn page(
        &self,
        session: String,
        through: Option<u64>,
        position: RoomPosition,
        limit: u32,
    ) -> Result<RoomPage, StoreError> {
        self.data
            .query(Page {
                owner: self.owner.clone(),
                session,
                through,
                position,
                limit,
            })
            .await
    }
}

pub struct CreateRoom {
    layout: maka_room_runtime::RoomLayout,
    owner: RunOwner,
    session: String,
}

impl Statement for CreateRoom {
    type Value = ();
    type Output = ();

    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let changed = c.execute(
            "INSERT INTO agent_rooms(owner,session) VALUES(?,?) ON CONFLICT(owner,session) DO NOTHING",
            params![owner, &self.session],
        )? > 0;
        if changed {
            core::store_layout(c, &owner, &self.session, &self.layout)?;
        }
        Ok(Prepared {
            value: (),
            changed,
            notification: Notification::METADATA.with_sessions([self.session.clone()]),
        })
    }

    fn committed(_: ()) {}

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct PostStatement {
    owner: RunOwner,
    post: Post,
    hop: u8,
    implicit_guest_target: Option<String>,
    skip_auto_enroll: Option<String>,
}

impl PostStatement {
    pub fn with_hop(mut self, hop: u8) -> Self {
        self.hop = hop;
        self
    }

    pub fn with_implicit_guest_target(mut self, target: Option<String>) -> Self {
        self.implicit_guest_target = target;
        self
    }

    pub fn with_skip_auto_enroll(mut self, target: Option<String>) -> Self {
        self.skip_auto_enroll = target;
        self
    }
}

impl Statement for PostStatement {
    type Value = RoomMessage;
    type Output = RoomMessage;

    fn execute(&self, c: &Connection) -> Result<Prepared<RoomMessage>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let Post {
            session,
            id,
            at,
            author,
            content,
            reply_to,
            mentions,
            deliveries,
            published_evidence,
        } = self.post.clone();
        ensure_room_writable(c, &owner, &session)?;
        core::require_chat(c, &owner, &session)?;
        let mut message = RoomMessage {
            id,
            sequence: 0,
            at: unsigned(at.0)?,
            author,
            content,
            reply_to,
            mentions,
            deliveries,
            published_evidence,
            edited_at: None,
            deleted_at: None,
            reactions: Vec::new(),
            pinned: false,
            delivery_states: Vec::new(),
        };
        let saved_owner_name = match &mut message.author {
            RoomAuthor::GuestAgent { owner_name, .. } => owner_name.take(),
            _ => None,
        };
        let existing = get_raw(c, &owner, &session, &message.id)?;
        for target in message
            .mentions
            .iter()
            .chain(self.implicit_guest_target.iter())
        {
            let Some(member) = target.strip_prefix("guest_agent_") else {
                continue;
            };
            if message.deliveries.iter().any(|d| d.session_id() == target) {
                continue;
            }
            if let Some(previous) = existing
                .as_ref()
                .and_then(|post| post.deliveries.iter().find(|d| d.session_id() == target))
            {
                message.deliveries.push(previous.clone());
                continue;
            }
            let op = uuid::Uuid::new_v4().to_string();
            let author_chat_only = match &message.author {
                RoomAuthor::GuestHuman { membership_id, .. } => c
                    .query_row(
                        "SELECT mode='chat_only' FROM agent_room_memberships WHERE membership_id=?",
                        [membership_id],
                        |r| r.get::<_, bool>(0),
                    )
                    .optional()?
                    .unwrap_or(false),
                _ => false,
            };
            let own = matches!(&message.author, RoomAuthor::GuestAgent {membership_id,..} if membership_id==member);
            let eligible = !author_chat_only && !own && c.execute(
                "INSERT INTO agent_room_membership_outbox(membership_id,kind,payload,op_id,hop)
                SELECT membership_id,'wake',?1,?2,?3 FROM agent_room_chat_members
                WHERE membership_id=?4 AND owner=?5 AND room=?6 AND status='active' AND mode='collaborate' AND agent_title IS NOT NULL",
                params![message.id, op, self.hop, member, owner, session],
            )? != 0;
            message.deliveries.push(if eligible {
                RoomDelivery::Accepted {
                    session_id: target.clone(),
                    message_id: op,
                }
            } else {
                RoomDelivery::Rejected {
                    session_id: target.clone(),
                    reason: "agent_room_member_unavailable".into(),
                }
            });
        }
        if let Some(mut existing) = existing {
            message.sequence = existing.sequence;
            message.at = existing.at;
            if message != existing {
                return Err(StoreError::EventConflict);
            }
            if let RoomAuthor::GuestAgent { owner_name, .. } = &mut existing.author {
                *owner_name = saved_owner_name;
            }
            return Ok(Prepared {
                value: existing,
                changed: false,
                notification: Notification::NONE,
            });
        }
        if let Some(reply) = &message.reply_to
            && message_sequence(c, &owner, &session, reply)?.is_none()
        {
            return Err(invalid("Room reply message is unavailable"));
        }
        message.sequence = tail(c, &owner, &session)? + 1;
        c.execute(
            "INSERT INTO agent_room_messages(owner,session,sequence,message,at,reply_to,body_json) VALUES(?,?,?,?,?,?,?)",
            params![
                owner,
                session,
                integer(message.sequence)?,
                message.id,
                at.0,
                message.reply_to,
                serde_json::to_string(&message)?,
            ],
        )?;
        c.execute(
            "INSERT INTO agent_catalog_sessions(owner,session,last_sequence) VALUES(?,?,?) ON CONFLICT(owner,session) DO UPDATE SET last_sequence=excluded.last_sequence",
            params![owner, session, integer(message.sequence)?],
        )?;
        if !matches!(&message.author, RoomAuthor::Human) {
            c.execute(
                "UPDATE agent_catalog_sessions SET unread_count=unread_count+1 WHERE owner=? AND session=?",
                params![owner, session],
            )?;
        }
        crate::session_catalog::refresh_activity_at(c, &owner, &session)?;
        // Auto-enroll active participants (agent author + accepted mention targets) into the Roster.
        let mut auto_members: Vec<&str> = Vec::new();
        if let RoomAuthor::Session { execution } = &message.author {
            auto_members.push(&execution.session_id);
        }
        for delivery in &message.deliveries {
            if let RoomDelivery::Accepted { session_id, .. } = delivery
                && !session_id.starts_with("guest_agent_")
                && self.skip_auto_enroll.as_deref() != Some(session_id.as_str())
            {
                auto_members.push(session_id);
            }
        }
        let mut enrolled_members: Vec<String> = Vec::new();
        for member in auto_members {
            if member == session {
                continue;
            }
            let agent: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_control s WHERE s.id=?2 AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1))
                    AND NOT EXISTS(SELECT 1 FROM agent_rooms r WHERE r.owner=?1 AND r.session=?2)",
                params![owner, member],
                |row| row.get(0),
            )?;
            if agent {
                enrolled_members.extend(seat_member(c, &owner, &session, member, at)?);
            }
        }
        if let RoomAuthor::GuestAgent { owner_name, .. } = &mut message.author {
            *owner_name = saved_owner_name;
        }
        Ok(Prepared {
            value: message,
            changed: true,
            notification: Notification::METADATA
                .with_sessions([session])
                .with_sessions(enrolled_members),
        })
    }

    fn committed(value: RoomMessage) -> RoomMessage {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct RemoteMemberStatement {
    owner: RunOwner,
    room: String,
    root: String,
    session: String,
    added_at: Option<UnixMillis>,
    member_title: Option<String>,
    root_name: Option<String>,
}

impl RemoteMemberStatement {
    pub fn with_metadata(
        mut self,
        member_title: Option<String>,
        root_name: Option<String>,
    ) -> Self {
        self.member_title = member_title.filter(|v| !v.trim().is_empty());
        self.root_name = root_name.filter(|v| !v.trim().is_empty());
        self
    }
}

impl Statement for RemoteMemberStatement {
    type Value = bool;
    type Output = bool;

    fn execute(&self, db: &Connection) -> Result<Prepared<bool>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(db, &owner, &self.room)?;
        let changed = match self.added_at {
            Some(at) => db.execute(
                "INSERT INTO agent_room_remote_members(owner, session, member_root, member_session, added_at, member_title, root_name)
                 VALUES(?,?,?,?,?,?,?)
                 ON CONFLICT(owner, session, member_root, member_session) DO UPDATE SET
                   member_title = COALESCE(excluded.member_title, agent_room_remote_members.member_title),
                   root_name = COALESCE(excluded.root_name, agent_room_remote_members.root_name)
                 WHERE excluded.member_title IS NOT NULL OR excluded.root_name IS NOT NULL",
                params![owner, self.room, self.root, self.session, at.0, self.member_title, self.root_name],
            )?,
            None => db.execute(
                "DELETE FROM agent_room_remote_members WHERE owner=? AND session=? AND member_root=? AND member_session=?",
                params![owner, self.room, self.root, self.session],
            )?,
        } != 0;
        if changed {
            invite::bump_catalog(db)?;
        }
        Ok(Prepared {
            value: changed,
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.room.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(changed: bool) -> bool {
        changed
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct RenameMemberStatement {
    owner: RunOwner,
    room: String,
    root_id: Option<String>,
    session_id: String,
    display_name: String,
}

impl Statement for RenameMemberStatement {
    type Value = RenamedMember;
    type Output = RenamedMember;

    fn execute(&self, db: &Connection) -> Result<Prepared<RenamedMember>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(db, &owner, &self.room)?;
        let trimmed = self.display_name.trim();
        let next_alias = if trimmed.is_empty() {
            None
        } else {
            Some(invite::validate_display_name(trimmed)?.to_owned())
        };
        let (changed, title) = match &self.root_id {
            None if self.session_id == "human" => {
                let current: Option<String> = db
                    .query_row(
                        "SELECT owner_display_name FROM agent_rooms WHERE owner=? AND session=?",
                        params![owner, &self.room],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .ok_or(StoreError::SessionNotFound)?
                    .and_then(|value| invite::non_empty_name(&value));
                let changed = current != next_alias;
                if changed {
                    db.execute(
                        "UPDATE agent_rooms SET owner_display_name=?, revision=revision+1 WHERE owner=? AND session=?",
                        params![next_alias, owner, &self.room],
                    )?;
                    db.execute(
                        "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
                        [],
                    )?;
                }
                (
                    changed,
                    next_alias.clone().unwrap_or_else(|| "Human".to_owned()),
                )
            }
            None => {
                let member = seat_of(db, &owner, &self.room, &self.session_id)?;
                let (current, session_title): (Option<String>, String) = db
                    .query_row(
                        "SELECT m.display_name, COALESCE(json_extract(s.configuration, '$.title'), s.id)
                         FROM agent_room_members m
                         JOIN session_control s ON s.id=m.member_session
                         WHERE m.owner=?1 AND m.session=?2 AND m.member_session=?3
                           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
                        params![owner, &self.room, &member],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .ok_or(StoreError::SessionNotFound)?;
                let current = current.and_then(|value| invite::non_empty_name(&value));
                let changed = current != next_alias;
                if changed {
                    db.execute(
                        "UPDATE agent_room_members SET display_name=? WHERE owner=? AND session=? AND member_session=?",
                        params![next_alias, owner, &self.room, &member],
                    )?;
                    db.execute(
                        "UPDATE agent_rooms SET revision=revision+1 WHERE owner=? AND session=?",
                        params![owner, &self.room],
                    )?;
                    db.execute(
                        "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
                        [],
                    )?;
                }
                (changed, next_alias.clone().unwrap_or(session_title))
            }
            Some(root_id) => {
                let (current, member_title): (Option<String>, Option<String>) = db
                    .query_row(
                        "SELECT display_name, member_title FROM agent_room_remote_members
                         WHERE owner=? AND session=? AND member_root=? AND member_session=?",
                        params![owner, &self.room, root_id, &self.session_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .ok_or(StoreError::SessionNotFound)?;
                let current = current.and_then(|value| invite::non_empty_name(&value));
                let changed = current != next_alias;
                if changed {
                    db.execute(
                        "UPDATE agent_room_remote_members SET display_name=?
                         WHERE owner=? AND session=? AND member_root=? AND member_session=?",
                        params![next_alias, owner, &self.room, root_id, &self.session_id],
                    )?;
                    db.execute(
                        "UPDATE agent_rooms SET revision=revision+1 WHERE owner=? AND session=?",
                        params![owner, &self.room],
                    )?;
                    db.execute(
                        "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
                        [],
                    )?;
                }
                let title = next_alias
                    .clone()
                    .or_else(|| member_title.and_then(|value| invite::non_empty_name(&value)))
                    .unwrap_or_else(|| self.session_id.clone());
                (changed, title)
            }
        };
        Ok(Prepared {
            value: RenamedMember {
                root_id: self.root_id.clone(),
                session_id: self.session_id.clone(),
                display_name: next_alias,
                title,
            },
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.room.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: RenamedMember) -> RenamedMember {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct SetTopicStatement {
    owner: RunOwner,
    session: String,
    topic: String,
}

impl Statement for SetTopicStatement {
    type Value = String;
    type Output = String;

    fn execute(&self, c: &Connection) -> Result<Prepared<String>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let topic = self.topic.trim().to_owned();
        if topic.chars().count() > 2000 {
            return Err(invalid("Room topic exceeds maximum length"));
        }
        let changed = c.execute(
            "UPDATE agent_rooms SET topic=? WHERE owner=? AND session=? AND topic<>?",
            params![topic, owner, &self.session, topic],
        )? > 0;
        Ok(Prepared {
            value: topic,
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: String) -> String {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct SetMutedStatement {
    owner: RunOwner,
    session: String,
    muted: bool,
}

impl Statement for SetMutedStatement {
    type Value = bool;
    type Output = bool;

    fn execute(&self, c: &Connection) -> Result<Prepared<bool>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        let changed = c.execute(
            "UPDATE agent_rooms SET muted=?1 WHERE owner=?2 AND session=?3 AND muted<>?1",
            params![self.muted, owner, &self.session],
        )? > 0;
        Ok(Prepared {
            value: self.muted,
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: bool) -> bool {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct SetDefaultResponderStatement {
    owner: RunOwner,
    session: String,
    default_responder: Option<String>,
}

fn parse_remote_member_address(address: &str) -> Option<(&str, &str)> {
    let rest = address.strip_prefix("maka://root/")?;
    let (root_id, session_id) = rest.split_once("/session/")?;
    if root_id.is_empty() || session_id.is_empty() || session_id.contains('/') {
        return None;
    }
    Some((root_id, session_id))
}

pub(super) fn is_active_agent_member(
    c: &Connection,
    owner: &str,
    room: &str,
    target: &str,
) -> Result<bool, StoreError> {
    if target.is_empty()
        || target == room
        || target == "human"
        || target.starts_with("guest_human_")
    {
        return Ok(false);
    }
    if let Some(membership_id) = target.strip_prefix("guest_agent_") {
        let active: bool = c.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM agent_room_chat_members
                WHERE owner=?1 AND room=?2 AND membership_id=?3
                  AND status='active' AND mode='collaborate' AND agent_title IS NOT NULL
            )",
            params![owner, room, membership_id],
            |row| row.get(0),
        )?;
        return Ok(active);
    }
    if let Some((root_id, session_id)) = parse_remote_member_address(target) {
        let active: bool = c.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM agent_room_remote_members
                WHERE owner=?1 AND session=?2 AND member_root=?3 AND member_session=?4
            )",
            params![owner, room, root_id, session_id],
            |row| row.get(0),
        )?;
        return Ok(active);
    }
    let active: bool = c.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM agent_room_members m
            JOIN session_control s ON s.id=m.member_session
            WHERE m.owner=?1 AND m.session=?2 AND m.member_session=?3
              AND s.archived=0
              AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
        )",
        params![owner, room, target],
        |row| row.get(0),
    )?;
    Ok(active)
}

pub(super) fn active_default_responder_tx(
    c: &Connection,
    owner: &str,
    room: &str,
) -> Result<Option<String>, StoreError> {
    let stored: Option<String> = c
        .query_row(
            "SELECT default_responder FROM agent_rooms WHERE owner=? AND session=?",
            params![owner, room],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    match stored {
        Some(target) if is_active_agent_member(c, owner, room, &target)? => Ok(Some(target)),
        _ => Ok(None),
    }
}

impl Statement for SetDefaultResponderStatement {
    type Value = Option<String>;
    type Output = Option<String>;

    fn execute(&self, c: &Connection) -> Result<Prepared<Option<String>>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let next = self
            .default_responder
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| seat_of(c, &owner, &self.session, value))
            .transpose()?;
        if let Some(target) = next.as_deref()
            && !is_active_agent_member(c, &owner, &self.session, target)?
        {
            return Err(invalid(
                "Default responder must be an active agent member in this Room",
            ));
        }
        let changed = c.execute(
            "UPDATE agent_rooms SET default_responder=?1 WHERE owner=?2 AND session=?3 AND default_responder IS NOT ?1",
            params![next, owner, &self.session],
        )? > 0;
        Ok(Prepared {
            value: next,
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: Option<String>) -> Option<String> {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct AddMembersStatement {
    owner: RunOwner,
    session: String,
    member_sessions: Vec<String>,
    at: UnixMillis,
}

impl Statement for AddMembersStatement {
    type Value = Vec<String>;
    type Output = Vec<String>;

    fn execute(&self, c: &Connection) -> Result<Prepared<Vec<String>>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        let mut added = Vec::new();
        let mut moved = Vec::new();
        let mut changed = false;
        for member in &self.member_sessions {
            if member == &self.session {
                return Err(invalid("Cannot add a Room to itself as a member"));
            }
            if exists(c, &owner, member)? {
                return Err(invalid(
                    "Room members must be Agent conversations, not Rooms",
                ));
            }
            let valid_agent: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_control s WHERE s.id=? AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1))",
                params![member],
                |row| row.get(0),
            )?;
            if !valid_agent {
                return Err(StoreError::SessionNotFound);
            }
            let seated = seat_member(c, &owner, &self.session, member, self.at)?;
            if !seated.is_empty() {
                changed = true;
                added.push(member.clone());
                moved.extend(seated);
            }
        }
        let notification = if changed {
            Notification::METADATA
                .with_sessions([self.session.clone()])
                .with_sessions(moved)
        } else {
            Notification::NONE
        };
        Ok(Prepared {
            value: added,
            changed,
            notification,
        })
    }

    fn committed(value: Vec<String>) -> Vec<String> {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct RemoveMembersStatement {
    owner: RunOwner,
    session: String,
    member_sessions: Vec<String>,
}

impl Statement for RemoveMembersStatement {
    type Value = Vec<String>;
    type Output = Vec<String>;

    fn execute(&self, c: &Connection) -> Result<Prepared<Vec<String>>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        let mut removed = Vec::new();
        for member in &self.member_sessions {
            let mut member = member.clone();
            let changed = if let Some(id) = member.strip_prefix("guest_human_") {
                invite::revoke_active(c, &owner, &self.session, id, true)?
            } else {
                member = seat_of(c, &owner, &self.session, &member)?;
                c.execute(
                    "DELETE FROM agent_room_members WHERE owner=? AND session=? AND member_session=?",
                    params![owner, &self.session, member],
                )? > 0
            };
            if changed {
                removed.push(member.clone());
            }
        }
        let changed = !removed.is_empty();
        Ok(Prepared {
            changed,
            notification: if changed {
                Notification::METADATA
                    .with_sessions([self.session.clone()])
                    .with_sessions(removed.iter().map(|member| {
                        match member.strip_prefix("guest_human_") {
                            Some(id) => core::member_route(id),
                            None => core::local_member_route(&self.session, member),
                        }
                    }))
                    .with_sessions(
                        removed
                            .iter()
                            .filter(|m| !m.starts_with("guest_human_"))
                            .cloned(),
                    )
            } else {
                Notification::NONE
            },
            value: removed,
        })
    }

    fn committed(value: Vec<String>) -> Vec<String> {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct ReactStatement {
    owner: RunOwner,
    session: String,
    message_id: String,
    actor: RoomActor,
    emoji: String,
    add: Option<bool>,
    at: UnixMillis,
}

impl Statement for ReactStatement {
    type Value = bool;
    type Output = bool;

    fn execute(&self, c: &Connection) -> Result<Prepared<bool>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let emoji = self.emoji.trim();
        if emoji.is_empty() || emoji.chars().count() > 16 || emoji.chars().any(char::is_control) {
            return Err(invalid("Room reaction emoji is invalid"));
        }
        let Some(existing) = get_raw(c, &owner, &self.session, &self.message_id)? else {
            return Err(invalid("Room message was not found"));
        };
        if existing.deleted_at.is_some() {
            return Err(invalid("Cannot react to a deleted Room message"));
        }
        let actor_key = self.actor.storage_key();
        let present: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_room_reactions WHERE owner=? AND session=? AND message=? AND actor=? AND emoji=?)",
            params![owner, &self.session, &self.message_id, actor_key, emoji],
            |row| row.get(0),
        )?;
        let should_add = self.add.unwrap_or(!present);
        let (changed, now_present) = if should_add {
            let n = c.execute(
                "INSERT OR IGNORE INTO agent_room_reactions(owner,session,message,actor,emoji,at) VALUES(?,?,?,?,?,?)",
                params![owner, &self.session, &self.message_id, actor_key, emoji, self.at.0],
            )?;
            (n > 0, true)
        } else {
            let n = c.execute(
                "DELETE FROM agent_room_reactions WHERE owner=? AND session=? AND message=? AND actor=? AND emoji=?",
                params![owner, &self.session, &self.message_id, actor_key, emoji],
            )?;
            (n > 0, false)
        };
        Ok(Prepared {
            value: now_present,
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: bool) -> bool {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct PinStatement {
    owner: RunOwner,
    session: String,
    message_id: String,
    pinned: bool,
    at: UnixMillis,
}

impl Statement for PinStatement {
    type Value = bool;
    type Output = bool;

    fn execute(&self, c: &Connection) -> Result<Prepared<bool>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let Some(existing) = get_raw(c, &owner, &self.session, &self.message_id)? else {
            return Err(invalid("Room message was not found"));
        };
        if self.pinned && existing.deleted_at.is_some() {
            return Err(invalid("Cannot pin a deleted Room message"));
        }
        let changed = if self.pinned {
            c.execute(
                "INSERT OR IGNORE INTO agent_room_pins(owner,session,message,pinned_at) VALUES(?,?,?,?)",
                params![owner, &self.session, &self.message_id, self.at.0],
            )? > 0
        } else {
            c.execute(
                "DELETE FROM agent_room_pins WHERE owner=? AND session=? AND message=?",
                params![owner, &self.session, &self.message_id],
            )? > 0
        };
        Ok(Prepared {
            value: self.pinned,
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
            } else {
                Notification::NONE
            },
        })
    }

    fn committed(value: bool) -> bool {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct EditMessageStatement {
    owner: RunOwner,
    session: String,
    message_id: String,
    actor: RoomActor,
    text: String,
    at: UnixMillis,
}

impl Statement for EditMessageStatement {
    type Value = RoomMessage;
    type Output = RoomMessage;

    fn execute(&self, c: &Connection) -> Result<Prepared<RoomMessage>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let Some(mut existing) = get_raw(c, &owner, &self.session, &self.message_id)? else {
            return Err(invalid("Room message was not found"));
        };
        if existing.deleted_at.is_some() {
            return Err(invalid("Cannot edit a deleted Room message"));
        }
        if !can_mutate_message(&existing.author, &self.actor) {
            return Err(invalid(
                "Only the author or the Room owner may edit this Room message",
            ));
        }
        if self.text.trim().is_empty()
            && existing
                .content
                .attachments
                .as_ref()
                .is_none_or(Vec::is_empty)
        {
            return Err(invalid("Edited Room message cannot be empty"));
        }
        let edited_at = unsigned(self.at.0)?;
        existing.content.text = self.text.clone();
        existing.content.display_text = None;
        existing.edited_at = Some(edited_at);
        c.execute(
            "UPDATE agent_room_messages SET body_json=?, edited_at=? WHERE owner=? AND session=? AND message=?",
            params![
                serde_json::to_string(&existing)?,
                self.at.0,
                owner,
                &self.session,
                &self.message_id,
            ],
        )?;
        enrich_messages(
            c,
            &owner,
            &self.session,
            std::slice::from_mut(&mut existing),
        )?;
        Ok(Prepared {
            value: existing,
            changed: true,
            notification: Notification::METADATA.with_sessions([self.session.clone()]),
        })
    }

    fn committed(value: RoomMessage) -> RoomMessage {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

pub struct DeleteMessageStatement {
    owner: RunOwner,
    session: String,
    message_id: String,
    actor: RoomActor,
    at: UnixMillis,
}

impl Statement for DeleteMessageStatement {
    type Value = RoomMessage;
    type Output = RoomMessage;

    fn execute(&self, c: &Connection) -> Result<Prepared<RoomMessage>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let Some(mut existing) = get_raw(c, &owner, &self.session, &self.message_id)? else {
            return Err(invalid("Room message was not found"));
        };
        if !can_mutate_message(&existing.author, &self.actor) {
            return Err(invalid(
                "Only the author or the Room owner may delete this Room message",
            ));
        }
        if existing.deleted_at.is_some() {
            return Ok(Prepared {
                value: existing,
                changed: false,
                notification: Notification::NONE,
            });
        }
        let deleted_at = unsigned(self.at.0)?;
        existing.deleted_at = Some(deleted_at);
        existing.content.text.clear();
        existing.content.display_text = None;
        existing.content.attachments = None;
        c.execute(
            "UPDATE agent_room_messages SET body_json=?, deleted_at=? WHERE owner=? AND session=? AND message=?",
            params![
                serde_json::to_string(&existing)?,
                self.at.0,
                owner,
                self.session,
                self.message_id,
            ],
        )?;
        if !matches!(&existing.author, RoomAuthor::Human) {
            c.execute(
                "UPDATE agent_catalog_sessions SET unread_count=MAX(unread_count-1,0)
                 WHERE owner=?1 AND session=?2
                   AND ?3 > COALESCE((SELECT read_through FROM agent_catalog_controls WHERE owner=?1 AND session=?2),0)",
                params![owner, self.session, integer(existing.sequence)?],
            )?;
        }
        c.execute(
            "DELETE FROM agent_room_pins WHERE owner=? AND session=? AND message=?",
            params![owner, self.session, self.message_id],
        )?;
        c.execute(
            "DELETE FROM agent_room_reactions WHERE owner=? AND session=? AND message=?",
            params![owner, self.session, self.message_id],
        )?;
        enrich_messages(
            c,
            &owner,
            &self.session,
            std::slice::from_mut(&mut existing),
        )?;
        Ok(Prepared {
            value: existing,
            changed: true,
            notification: Notification::METADATA.with_sessions([self.session.clone()]),
        })
    }

    fn committed(value: RoomMessage) -> RoomMessage {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

/// Outcome of conservatively stopping one Room message's local member tasks.
pub struct StoppedRoomMessage {
    pub message: RoomMessage,
    pub retracted: Vec<String>,
    pub stopped: Vec<String>,
    pub skipped_shared: Vec<String>,
}

pub struct StopMessageStatement {
    owner: RunOwner,
    session: String,
    message_id: String,
    member_session_id: Option<String>,
    control_seed: Vec<u8>,
    at: UnixMillis,
}

impl Statement for StopMessageStatement {
    type Value = StoppedRoomMessage;
    type Output = StoppedRoomMessage;

    fn execute(&self, c: &Connection) -> Result<Prepared<StoppedRoomMessage>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        core::require_chat(c, &owner, &self.session)?;
        let Some(mut existing) = get_raw(c, &owner, &self.session, &self.message_id)? else {
            return Err(invalid("Room message was not found"));
        };
        let mut changed = false;
        let mut notification = Notification::NONE;
        let mut retracted: Vec<String> = Vec::new();
        let mut stopped: Vec<String> = Vec::new();
        let mut skipped_shared: Vec<String> = Vec::new();
        let mut affected: BTreeSet<String> = BTreeSet::new();
        for delivery in &existing.deliveries {
            let RoomDelivery::Accepted {
                session_id,
                message_id: delivered_message_id,
            } = delivery
            else {
                continue;
            };
            if session_id.starts_with("guest_agent_") {
                continue;
            }
            if let Some(member) = &self.member_session_id
                && member != session_id
            {
                continue;
            }
            match resolve_local_delivery(
                c,
                &owner,
                &self.session,
                &existing,
                session_id,
                delivered_message_id,
            )? {
                LocalDeliveryResolution::Pending { request } => {
                    let command_id = crate::queue::derived_fact_id(
                        b"room-stop-retract",
                        &[
                            &self.control_seed,
                            session_id.as_bytes(),
                            delivered_message_id.as_bytes(),
                        ],
                    );
                    if crate::queue::retract_pending_request(
                        c,
                        session_id,
                        crate::queue::RequestId(request),
                        command_id,
                        self.at,
                    )? {
                        changed = true;
                        affected.insert(session_id.clone());
                        retracted.push(session_id.clone());
                    }
                }
                LocalDeliveryResolution::Delivered {
                    run: Some(run),
                    shared,
                    live: true,
                    stopped: false,
                    ..
                } => {
                    // A shared delivery was steered into an already-running Run
                    // (e.g. a direct chat); stopping that Run is out of scope.
                    if shared {
                        skipped_shared.push(session_id.clone());
                        continue;
                    }
                    let stop_id = crate::queue::derived_fact_id(
                        b"room-stop-run",
                        &[
                            &self.control_seed,
                            session_id.as_bytes(),
                            delivered_message_id.as_bytes(),
                        ],
                    );
                    // Session-requested stop keeps the Room recorded as requester
                    // without tripping user-stop session holding; retract_pending
                    // keeps unrelated queued messages in the target session untouched.
                    let outcome = crate::store::StopRun {
                        run,
                        change: crate::Change {
                            id: stop_id,
                            at: self.at,
                            fact: Fact::StopRequested {
                                diagnostic: crate::queue::SESSION_STOP.into(),
                                requester: StopRequester::Session {
                                    session_id: self.session.clone(),
                                },
                            },
                        },
                        retract_pending: false,
                    }
                    .execute(c)?;
                    notification = notification.combine(outcome.notification);
                    if matches!(outcome.value, crate::store::StopOutcome::Requested { .. }) {
                        changed = true;
                        affected.insert(session_id.clone());
                        stopped.push(session_id.clone());
                    }
                }
                _ => {}
            }
        }
        enrich_messages(
            c,
            &owner,
            &self.session,
            std::slice::from_mut(&mut existing),
        )?;
        if changed {
            c.execute(
                "UPDATE agent_rooms SET revision=revision+1 WHERE owner=? AND session=?",
                params![&owner, &self.session],
            )?;
            let mut notice = Notification::METADATA.with_sessions(
                affected
                    .iter()
                    .cloned()
                    .chain(std::iter::once(self.session.clone())),
            );
            if !retracted.is_empty() {
                notice = notice.with_topic(CommitTopic::Queue);
            }
            notification = notification.combine(notice);
        }
        Ok(Prepared {
            value: StoppedRoomMessage {
                message: existing,
                retracted,
                stopped,
                skipped_shared,
            },
            changed,
            notification,
        })
    }

    fn committed(value: StoppedRoomMessage) -> StoppedRoomMessage {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

fn can_mutate_message(author: &RoomAuthor, actor: &RoomActor) -> bool {
    match (author, actor) {
        (_, RoomActor::Human) => true,
        (RoomAuthor::Session { execution }, RoomActor::Session { session_id }) => {
            execution.session_id == *session_id
        }
        (
            RoomAuthor::GuestHuman { membership_id, .. },
            RoomActor::GuestHuman {
                membership_id: actor_id,
            },
        )
        | (
            RoomAuthor::GuestAgent { membership_id, .. },
            RoomActor::GuestAgent {
                membership_id: actor_id,
            },
        ) => membership_id == actor_id,
        _ => false,
    }
}

pub(super) fn ensure_room_writable(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    let available: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_rooms r JOIN session_control s ON s.id=r.session WHERE r.owner=? AND r.session=? AND s.archived=0 AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1))",
        params![owner, session],
        |row| row.get(0),
    )?;
    if !available {
        return Err(StoreError::SessionNotFound);
    }
    Ok(())
}

fn isolated_rejection(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::SessionNotFound
    )
}

struct Exists(RunOwner, String);

impl Query for Exists {
    type Output = bool;

    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        exists(c, &serde_json::to_string(&self.0)?, &self.1)
    }
}

struct Get {
    owner: RunOwner,
    session: String,
    message_id: String,
}

struct HasMessage {
    owner: RunOwner,
    session: String,
    message_id: String,
}

impl Query for HasMessage {
    type Output = bool;

    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        Ok(message_sequence(c, &owner, &self.session, &self.message_id)?.is_some())
    }
}

struct Capture(RunOwner, String);

impl Query for Capture {
    type Output = u64;

    fn execute(self, c: &Connection) -> Result<u64, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        if !exists(c, &owner, &self.1)? {
            return Err(StoreError::SessionNotFound);
        }
        tail(c, &owner, &self.1)
    }
}

struct WatchWatermark(RunOwner, String);

struct WatchMembers(RunOwner, String);
impl Query for WatchMembers {
    type Output = Vec<String>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        Ok(c.prepare_cached(
            "SELECT member_session FROM agent_room_members
             WHERE owner=? AND session=?
               AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=member_session AND d.remove_session=1)",
        )?
        .query_map(params![owner, self.1], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
    }
}

/// Shared-room SQL shared by the roster projection, the watcher subscription set, and the
/// watermark fingerprint so all three agree on which peer rooms a member links.
pub const LOAD_ROOM_SHARED_ROOMS_SQL: &str = "SELECT m.member_session, r.session, COALESCE(NULLIF(TRIM(json_extract(rs.configuration, '$.title')), ''), r.session)
     FROM agent_room_members m
     JOIN agent_rooms r ON r.owner=m.owner AND r.session=m.session
     JOIN session_control rs ON rs.id=r.session
     WHERE +m.owner=?1
       AND m.member_session IN (
         SELECT member_session FROM agent_room_members
         WHERE owner=?1 AND session=?2
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=member_session AND d.remove_session=1)
       )
       AND m.session<>?2
       AND COALESCE(rs.archived, 0)=0
       AND COALESCE(json_extract(rs.configuration, '$.incognito'), 0)=0
       AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=rs.id AND d.remove_session=1)
     ORDER BY m.member_session ASC, rs.created_at ASC, r.session ASC";

pub const WATCH_SHARED_ROOMS_SQL: &str = "SELECT DISTINCT m.session FROM agent_room_members m
     JOIN agent_rooms r ON r.owner=m.owner AND r.session=m.session
     JOIN session_control rs ON rs.id=r.session
     WHERE +m.owner=?1
       AND m.member_session IN (
         SELECT member_session FROM agent_room_members
         WHERE owner=?1 AND session=?2
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=member_session AND d.remove_session=1)
       )
       AND m.session<>?2
       AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=rs.id AND d.remove_session=1)
     ORDER BY m.session ASC";

pub const WATCH_REVISION_SHARED_ROOMS_SQL: &str = "SELECT m.member_session, r.session, COALESCE(NULLIF(TRIM(json_extract(rs.configuration, '$.title')), ''), r.session)
     FROM agent_room_members m
     JOIN agent_rooms r ON r.owner=m.owner AND r.session=m.session
     JOIN session_control rs ON rs.id=r.session
     WHERE +m.owner=?1
       AND m.member_session IN (SELECT member_session FROM agent_room_members WHERE owner=?1 AND session=?2)
       AND m.session<>?2
       AND COALESCE(rs.archived, 0)=0
       AND COALESCE(json_extract(rs.configuration, '$.incognito'), 0)=0
       AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=rs.id AND d.remove_session=1)
     ORDER BY m.member_session ASC, m.session ASC";

struct WatchSharedRooms(RunOwner, String);
impl Query for WatchSharedRooms {
    type Output = Vec<String>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        // Intentionally keeps archived/incognito peer rooms so unarchiving or toggling
        // incognito off wakes watchers of the current Room.
        Ok(c.prepare_cached(WATCH_SHARED_ROOMS_SQL)?
            .query_map(params![owner, self.1], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }
}

fn watch_revision(c: &Connection, owner: &str, session: &str) -> Result<u64, StoreError> {
    let room_row: Option<(i64, Option<String>)> = c
        .query_row(
            "SELECT revision, owner_display_name FROM agent_rooms WHERE owner=? AND session=?",
            params![owner, session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((room_rev, owner_display_name)) = room_row else {
        return Err(StoreError::SessionNotFound);
    };
    // Fingerprint ONLY this Room's revision + its own members' live/blocked/pending/terminal/title
    // state so reactions or streaming in other Rooms never trigger cross-room refreshes.
    let mut hash: u64 = 0xcbf29ce484222325;
    let mix_u64 = |h: &mut u64, v: u64| {
        for b in v.to_le_bytes() {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x100000001b3);
        }
    };
    let mix_bytes = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x100000001b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x100000001b3);
    };
    mix_u64(&mut hash, unsigned(room_rev)?);
    if let Some(name) = owner_display_name {
        mix_bytes(&mut hash, name.as_bytes());
    }
    let mut stmt = c.prepare_cached(
        "SELECT m.member_session,
                COALESCE(NULLIF(TRIM(m.display_name), ''), json_extract(s.configuration, '$.title'), s.id),
                s.id IS NOT NULL,
                COALESCE(s.archived, 0),
                COALESCE(json_extract(s.configuration, '$.backend'), ''),
                COALESCE(json_extract(s.configuration, '$.appliedRole.backendLabel'), ''),
                EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=m.member_session AND w.live=1),
                EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=m.member_session AND w.live=1 AND w.blocked=1),
                (SELECT COUNT(*) FROM agent_interaction_pending p
                    JOIN agent_interaction_requests q ON q.request=p.request
                    JOIN agent_run_specs spec ON spec.run=q.run
                    JOIN agent_catalog_runs r ON r.run=q.run
                    WHERE p.session=m.member_session AND spec.owner=?1 AND r.live=1),
                COALESCE((SELECT r.admission_sequence FROM agent_catalog_runs r WHERE r.owner=?1 AND r.session=m.member_session ORDER BY r.admission_sequence DESC LIMIT 1), 0),
                COALESCE((SELECT r.stopped FROM agent_catalog_runs r WHERE r.owner=?1 AND r.session=m.member_session ORDER BY r.admission_sequence DESC LIMIT 1), 0),
                COALESCE((SELECT r.terminal FROM agent_catalog_runs r WHERE r.owner=?1 AND r.session=m.member_session ORDER BY r.admission_sequence DESC LIMIT 1), ''),
                COALESCE((SELECT h.revision FROM agent_queue_heads h WHERE h.session=m.member_session), 0)
         FROM agent_room_members m
         LEFT JOIN session_control s ON s.id=m.member_session
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
         WHERE m.owner=?1 AND m.session=?2
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=m.member_session AND d.remove_session=1)
         ORDER BY m.member_session ASC",
    )?;
    let rows = stmt.query_map(params![owner, session], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, i64>(12)?,
        ))
    })?;
    for row in rows {
        let (
            id,
            title,
            exists,
            archived,
            backend,
            applied_label,
            live,
            blocked,
            pending,
            seq,
            stopped,
            terminal,
            queue_revision,
        ) = row?;
        mix_bytes(&mut hash, id.as_bytes());
        if let Some(t) = title {
            mix_bytes(&mut hash, t.as_bytes());
        }
        mix_u64(&mut hash, exists as u64);
        mix_u64(&mut hash, archived as u64);
        mix_bytes(&mut hash, backend.as_bytes());
        mix_bytes(&mut hash, applied_label.as_bytes());
        mix_u64(&mut hash, live as u64);
        mix_u64(&mut hash, blocked as u64);
        mix_u64(&mut hash, pending as u64);
        mix_u64(&mut hash, seq as u64);
        mix_u64(&mut hash, stopped as u64);
        mix_bytes(&mut hash, terminal.as_bytes());
        mix_u64(&mut hash, queue_revision as u64);
    }
    let mut other_rooms = c.prepare_cached(WATCH_REVISION_SHARED_ROOMS_SQL)?;
    let mut rows = other_rooms.query(params![owner, session])?;
    while let Some(row) = rows.next()? {
        mix_bytes(&mut hash, row.get::<_, String>(0)?.as_bytes());
        mix_bytes(&mut hash, row.get::<_, String>(1)?.as_bytes());
        mix_bytes(&mut hash, row.get::<_, String>(2)?.as_bytes());
    }
    let mut statement = c.prepare_cached(
        "SELECT member_root, member_session, COALESCE(NULLIF(TRIM(display_name), ''), member_title, '')
         FROM agent_room_remote_members
         WHERE owner=? AND session=? ORDER BY member_root, member_session",
    )?;
    let mut rows = statement.query(params![owner, session])?;
    while let Some(row) = rows.next()? {
        mix_bytes(&mut hash, row.get::<_, String>(0)?.as_bytes());
        mix_bytes(&mut hash, row.get::<_, String>(1)?.as_bytes());
        mix_bytes(&mut hash, row.get::<_, String>(2)?.as_bytes());
    }
    // Mask to 53 bits so JSON -> JS number preserves exact equality.
    Ok(hash & ((1u64 << 53) - 1))
}

impl Query for WatchWatermark {
    type Output = (u64, u64);

    fn execute(self, c: &Connection) -> Result<(u64, u64), StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        let revision = watch_revision(c, &owner, &self.1)?;
        let through = tail(c, &owner, &self.1)?;
        Ok((through, revision))
    }
}

impl Query for Get {
    type Output = Option<RoomMessage>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let Some(mut msg) = get_raw(c, &owner, &self.session, &self.message_id)? else {
            return Ok(None);
        };
        if !core::has_chat(c, &owner, &self.session)? {
            return Ok(None);
        }
        enrich_messages(c, &owner, &self.session, std::slice::from_mut(&mut msg))?;
        Ok(Some(msg))
    }
}

struct StateQuery {
    owner: RunOwner,
    session: String,
}

pub struct SetHomeAvatarStatement {
    owner: RunOwner,
    session: String,
    target: HomeAvatarTarget,
    avatar_id: Option<String>,
    upload: Option<PreparedUpload>,
}

impl Statement for SetHomeAvatarStatement {
    type Value = Option<String>;
    type Output = Option<String>;

    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        self.upload.iter().flat_map(Statement::retain).collect()
    }

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        ensure_room_writable(c, &owner, &self.session)?;
        if let Some(id) = &self.avatar_id
            && !is_valid_room_avatar_id(id)
        {
            return Err(invalid("Invalid Room avatar identifier"));
        }
        if self.avatar_id.is_some() != self.upload.is_some() {
            return Err(invalid(
                "Room avatar update requires matching artifact payload",
            ));
        }
        let member = match &self.target {
            HomeAvatarTarget::LocalMember { session_id } => {
                Some(seat_of(c, &owner, &self.session, session_id)?)
            }
            _ => None,
        };
        let current: Option<String> = match &self.target {
            HomeAvatarTarget::Owner => c
                .query_row(
                    "SELECT owner_avatar_id FROM agent_rooms WHERE owner=? AND session=?",
                    params![owner, self.session],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(StoreError::SessionNotFound)?,
            HomeAvatarTarget::LocalMember { .. } => c
                .query_row(
                    "SELECT avatar_id FROM agent_room_members WHERE owner=? AND session=? AND member_session=?",
                    params![owner, self.session, member],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| invalid("Room member was not found"))?,
            HomeAvatarTarget::RemoteMember {
                root_id,
                session_id,
            } => c
                .query_row(
                    "SELECT avatar_id FROM agent_room_remote_members WHERE owner=? AND session=? AND member_root=? AND member_session=?",
                    params![owner, self.session, root_id, session_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| invalid("Room member was not found"))?,
        };
        let mut upload_changed = false;
        if let Some(upload) = &self.upload {
            let uploaded = upload.execute(c)?;
            upload_changed = uploaded.changed;
        }
        let column_changed = current != self.avatar_id;
        if column_changed {
            match &self.target {
                HomeAvatarTarget::Owner => {
                    c.execute(
                        "UPDATE agent_rooms SET owner_avatar_id=?1 WHERE owner=?2 AND session=?3",
                        params![self.avatar_id, owner, self.session],
                    )?;
                }
                HomeAvatarTarget::LocalMember { .. } => {
                    c.execute(
                        "UPDATE agent_room_members SET avatar_id=?1 WHERE owner=?2 AND session=?3 AND member_session=?4",
                        params![self.avatar_id, owner, self.session, member],
                    )?;
                }
                HomeAvatarTarget::RemoteMember {
                    root_id,
                    session_id,
                } => {
                    c.execute(
                        "UPDATE agent_room_remote_members SET avatar_id=?1 WHERE owner=?2 AND session=?3 AND member_root=?4 AND member_session=?5",
                        params![self.avatar_id, owner, self.session, root_id, session_id],
                    )?;
                }
            }
            c.execute(
                "UPDATE agent_rooms SET revision=revision+1 WHERE owner=? AND session=?",
                params![owner, self.session],
            )?;
        }
        let changed = column_changed || upload_changed;
        Ok(Prepared {
            value: self.avatar_id.clone(),
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions([self.session.clone()])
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

impl Query for StateQuery {
    type Output = RoomState;

    fn execute(self, c: &Connection) -> Result<RoomState, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let layout = core::layout(c, &owner, &self.session)?;
        if !layout
            .spaces
            .iter()
            .any(|space| space.package.as_str() == maka_room_runtime::CHAT_PACKAGE)
        {
            return Err(invalid("Chat is not mounted in this Room"));
        }
        let (topic, owner_display_name, owner_avatar_id, muted): (
            String,
            Option<String>,
            Option<String>,
            bool,
        ) = c.query_row(
            "SELECT topic, owner_display_name, owner_avatar_id, muted FROM agent_rooms WHERE owner=? AND session=?",
            params![owner, self.session],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let default_responder = active_default_responder_tx(c, &owner, &self.session)?;
        let owner_display_name =
            owner_display_name.and_then(|value| invite::non_empty_name(&value));
        let owner_avatar_id = owner_avatar_id.filter(|id| is_valid_room_avatar_id(id));
        let (mut members, configs) = load_members(c, &owner, &self.session)?;
        let shared = load_room_shared_rooms(c, &owner, &self.session)?;
        for member in &mut members {
            if member.root_id.is_some() {
                continue;
            }
            member.shared_rooms = shared.get(&member.session_id).cloned().unwrap_or_default();
            if let Some(config) = configs.get(&member.session_id) {
                member.backend_label =
                    resolve_member_backend_label(c, &self.owner, &member.session_id, config)?;
            }
        }
        let mut pinned = load_pinned_messages(c, &owner, &self.session, None)?;
        enrich_messages(c, &owner, &self.session, &mut pinned)?;
        Ok(RoomState {
            session_id: self.session,
            topic,
            default_responder,
            owner_display_name,
            owner_avatar_id,
            muted,
            members,
            pinned,
            layout: Some(layout),
        })
    }
}

struct DefaultResponderQuery {
    owner: RunOwner,
    session: String,
}

impl Query for DefaultResponderQuery {
    type Output = Option<String>;

    fn execute(self, c: &Connection) -> Result<Option<String>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        active_default_responder_tx(c, &owner, &self.session)
    }
}

struct SeatsQuery {
    owner: RunOwner,
    session: String,
    members: Vec<String>,
}

impl Query for SeatsQuery {
    type Output = Vec<String>;

    fn execute(self, c: &Connection) -> Result<Vec<String>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let mut seats = Vec::with_capacity(self.members.len());
        for member in &self.members {
            let seat = seat_of(c, &owner, &self.session, member)?;
            if !seats.contains(&seat) {
                seats.push(seat);
            }
        }
        Ok(seats)
    }
}

struct ContextSnapshotQuery {
    owner: RunOwner,
    session: String,
    recent_limit: u32,
    extra_session_ids: Vec<String>,
}

impl Query for ContextSnapshotQuery {
    type Output = RoomContextSnapshot;

    fn execute(self, c: &Connection) -> Result<RoomContextSnapshot, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        core::require_chat(c, &owner, &self.session)?;
        let (topic, owner_display_name): (String, Option<String>) = c.query_row(
            "SELECT topic, owner_display_name FROM agent_rooms WHERE owner=? AND session=?",
            params![owner, self.session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let owner_display_name =
            owner_display_name.and_then(|value| invite::non_empty_name(&value));
        let mut recent: Vec<RoomMessage> = c
            .prepare_cached(
                "SELECT body_json, edited_at, deleted_at FROM agent_room_messages WHERE owner=? AND session=? ORDER BY sequence DESC LIMIT ?",
            )?
            .query_map(params![owner, self.session, self.recent_limit], decode_row)?
            .collect::<Result<Vec<_>, _>>()?;
        recent.reverse();
        let has_earlier = recent.first().is_some_and(|m| m.sequence > 1);
        let mut pinned = load_pinned_messages(c, &owner, &self.session, Some(5))?;
        resolve_guest_authors(c, &owner, &self.session, &mut recent)?;
        resolve_guest_authors(c, &owner, &self.session, &mut pinned)?;

        let mut member_ids = BTreeSet::new();
        for id in &self.extra_session_ids {
            member_ids.insert(id.clone());
        }
        for msg in recent.iter().chain(pinned.iter()) {
            collect_message_sessions(msg, &mut member_ids);
        }
        let (roster, _) = load_members(c, &owner, &self.session)?;
        let roster_meta = load_roster_meta(c, &owner, &self.session)?;
        let mut known_ids: HashSet<String> = roster.iter().map(|m| m.session_id.clone()).collect();
        let mut members = roster;
        let extra: Vec<String> = member_ids
            .into_iter()
            .filter(|id| known_ids.insert(id.clone()))
            .collect();
        if !extra.is_empty() {
            members.extend(resolve_participants(c, &owner, &extra, &roster_meta)?.0);
        }
        Ok(RoomContextSnapshot {
            topic,
            owner_display_name,
            members,
            pinned,
            recent,
            has_earlier,
        })
    }
}

struct SearchQuery {
    owner: RunOwner,
    session: String,
    query: String,
    limit: u32,
    before_sequence: Option<u64>,
}

impl Query for SearchQuery {
    type Output = RoomSearchPage;

    fn execute(self, c: &Connection) -> Result<RoomSearchPage, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        core::require_chat(c, &owner, &self.session)?;
        if self.query.trim().is_empty() {
            return Ok(RoomSearchPage {
                items: Vec::new(),
                next_before_sequence: None,
            });
        }
        let needle = self.query.as_str();
        let max_sequence = match self.before_sequence {
            Some(seq) if seq <= 1 => {
                return Ok(RoomSearchPage {
                    items: Vec::new(),
                    next_before_sequence: None,
                });
            }
            Some(seq) => integer(seq - 1)?,
            None => i64::MAX,
        };
        let limit = self.limit.clamp(1, 100);
        let fetch_limit = limit + 1;
        let mut messages: Vec<RoomMessage> = if needle.chars().count() >= 3 {
            let escaped = format!(r#""{}""#, needle.replace('"', r#""""#));
            c.prepare_cached(
                "SELECT m.body_json, m.edited_at, m.deleted_at
                 FROM agent_room_search s
                 JOIN agent_room_search_docs d ON d.doc_id=s.rowid
                 JOIN agent_room_messages m ON m.owner=d.owner AND m.session=d.session AND m.message=d.message
                 WHERE d.owner=?1 AND d.session=?2 AND m.deleted_at IS NULL AND m.sequence<=?3
                   AND agent_room_search MATCH ?4
                 ORDER BY m.sequence DESC LIMIT ?5",
            )?
            .query_map(
                params![owner, self.session, max_sequence, escaped, fetch_limit],
                decode_row,
            )?
            .collect::<Result<Vec<_>, _>>()?
        } else if needle.is_ascii() {
            c.prepare_cached(
                "SELECT body_json, edited_at, deleted_at
                 FROM agent_room_messages
                 WHERE owner=?1 AND session=?2 AND deleted_at IS NULL AND sequence<=?3
                   AND instr(lower(COALESCE(json_extract(body_json, '$.content.text'), '')), lower(?4)) > 0
                 ORDER BY sequence DESC LIMIT ?5",
            )?
            .query_map(
                params![owner, self.session, max_sequence, needle, fetch_limit],
                decode_row,
            )?
            .collect::<Result<Vec<_>, _>>()?
        } else {
            // SQLite's built-in lower() folds ASCII only; read the already-extracted FTS
            // body column via agent_room_search_docs to avoid per-row json_extract on body_json.
            let fold = |s: &str| {
                s.to_lowercase()
                    .replace('ς', "σ")
                    .replace('ſ', "s")
                    .replace('K', "k")
            };
            let needle_folded = fold(needle);
            let mut scan_stmt = c.prepare_cached(
                "SELECT m.sequence, s.body
                 FROM agent_room_messages m
                 JOIN agent_room_search_docs d
                   ON d.owner=m.owner AND d.session=m.session AND d.message=m.message
                 JOIN agent_room_search s ON s.rowid=d.doc_id
                 WHERE m.owner=?1 AND m.session=?2 AND m.deleted_at IS NULL AND m.sequence<=?3
                 ORDER BY m.sequence DESC",
            )?;
            let mut rows = scan_stmt.query(params![owner, self.session, max_sequence])?;
            let mut matched_sequences = Vec::with_capacity(fetch_limit as usize);
            while let Some(row) = rows.next()? {
                let text = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
                if fold(text).contains(&needle_folded) {
                    matched_sequences.push(row.get::<_, i64>(0)?);
                    if matched_sequences.len() >= fetch_limit as usize {
                        break;
                    }
                }
            }
            drop(rows);
            let mut fetch_stmt = c.prepare_cached(
                "SELECT body_json, edited_at, deleted_at
                 FROM agent_room_messages
                 WHERE owner=?1 AND session=?2 AND sequence=?3",
            )?;
            let mut matched = Vec::with_capacity(matched_sequences.len());
            for sequence in matched_sequences {
                matched.push(
                    fetch_stmt.query_row(params![owner, self.session, sequence], decode_row)?,
                );
            }
            matched
        };
        let has_more = messages.len() > limit as usize;
        if has_more {
            messages.truncate(limit as usize);
        }
        let next_before_sequence = has_more
            .then(|| messages.last().map(|message| message.sequence))
            .flatten();
        enrich_messages(c, &owner, &self.session, &mut messages)?;
        Ok(RoomSearchPage {
            items: messages
                .into_iter()
                .map(|message| {
                    let snippet = build_snippet(&message.content.text, needle);
                    RoomSearchMatch { message, snippet }
                })
                .collect(),
            next_before_sequence,
        })
    }
}

struct Page {
    owner: RunOwner,
    session: String,
    through: Option<u64>,
    position: RoomPosition,
    limit: u32,
}

impl Query for Page {
    type Output = RoomPage;

    fn execute(self, c: &Connection) -> Result<RoomPage, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        if self.limit == 0 {
            return Err(invalid("Room page limit must be positive"));
        }
        core::require_chat(c, &owner, &self.session)?;
        let latest = tail(c, &owner, &self.session)?;
        let through = self.through.unwrap_or(latest);
        if through > latest {
            return Err(invalid("Room history cut exceeds its message tail"));
        }
        let mut items = match self.position {
            RoomPosition::Around { message_id } => {
                let target = anchor(c, &owner, &self.session, &message_id, through)?;
                let half = u64::from(self.limit / 2);
                let before_limit = self.limit / 2;
                let mut before_items: Vec<RoomMessage> = if target > 1 && before_limit > 0 {
                    c.prepare_cached(
                        "SELECT body_json, edited_at, deleted_at FROM agent_room_messages WHERE owner=? AND session=? AND sequence>=1 AND sequence<? ORDER BY sequence DESC LIMIT ?",
                    )?
                    .query_map(
                        params![owner, self.session, integer(target)?, before_limit],
                        decode_row,
                    )?
                    .collect::<Result<Vec<_>, _>>()?
                } else {
                    Vec::new()
                };
                before_items.reverse();
                let remaining = self.limit.saturating_sub(before_items.len() as u32).max(1);
                let after_items: Vec<RoomMessage> = c
                    .prepare_cached(
                        "SELECT body_json, edited_at, deleted_at FROM agent_room_messages WHERE owner=? AND session=? AND sequence>=? AND sequence<=? ORDER BY sequence ASC LIMIT ?",
                    )?
                    .query_map(
                        params![
                            owner,
                            self.session,
                            integer(target)?,
                            integer(through)?,
                            remaining
                        ],
                        decode_row,
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                let _ = half;
                before_items.extend(after_items);
                before_items
            }
            position => {
                let mut from = 1;
                let mut until = through;
                let reverse = matches!(position, RoomPosition::Tail | RoomPosition::Before { .. });
                match position {
                    RoomPosition::Start | RoomPosition::Tail => {}
                    RoomPosition::Before { message_id } => {
                        until = anchor(c, &owner, &self.session, &message_id, through)? - 1;
                    }
                    RoomPosition::After { message_id } => {
                        from = anchor(c, &owner, &self.session, &message_id, through)? + 1;
                    }
                    RoomPosition::Message { message_id } => {
                        from = anchor(c, &owner, &self.session, &message_id, through)?;
                    }
                    RoomPosition::Around { .. } => unreachable!(),
                }
                let direction = if reverse { "DESC" } else { "ASC" };
                let sql = format!(
                    "SELECT body_json, edited_at, deleted_at FROM agent_room_messages WHERE owner=? AND session=? AND sequence>=? AND sequence<=? ORDER BY sequence {direction} LIMIT ?"
                );
                let mut rows = c
                    .prepare_cached(&sql)?
                    .query_map(
                        params![
                            owner,
                            self.session,
                            integer(from)?,
                            integer(until)?,
                            self.limit
                        ],
                        decode_row,
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                if reverse {
                    rows.reverse();
                }
                rows
            }
        };

        enrich_messages(c, &owner, &self.session, &mut items)?;

        let mut participant_ids = BTreeSet::new();
        let mut guest_membership_ids = BTreeSet::new();
        for msg in &items {
            collect_message_sessions(msg, &mut participant_ids);
            collect_message_guests(msg, &mut guest_membership_ids);
        }
        let roster_meta = load_roster_meta(c, &owner, &self.session)?;
        for id in roster_meta.keys() {
            participant_ids.insert(id.clone());
        }
        let ids: Vec<String> = participant_ids
            .into_iter()
            .filter(|id| !id.starts_with("guest_human_") && !id.starts_with("guest_agent_"))
            .collect();
        let mut participants = resolve_participants(c, &owner, &ids, &roster_meta)?.0;
        participants.extend(load_remote_members(c, &owner, &self.session)?);
        participants.extend(load_page_guests(
            c,
            &owner,
            &self.session,
            &guest_membership_ids,
        )?);

        let before = items
            .first()
            .filter(|m| m.sequence > 1)
            .map(|m| m.id.clone());
        let after = items
            .last()
            .filter(|m| m.sequence < through)
            .map(|m| m.id.clone());
        Ok(RoomPage {
            items,
            through,
            before,
            after,
            participants,
        })
    }
}

pub(crate) fn collect_message_sessions(msg: &RoomMessage, ids: &mut BTreeSet<String>) {
    if let RoomAuthor::Session { execution } = &msg.author {
        ids.insert(execution.session_id.clone());
    }
    for m in &msg.mentions {
        ids.insert(m.clone());
    }
    for d in &msg.deliveries {
        ids.insert(d.session_id().to_owned());
    }
    for r in &msg.reactions {
        for actor in &r.actors {
            if let RoomActor::Session { session_id } = actor {
                ids.insert(session_id.clone());
            }
        }
    }
}

fn decode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoomMessage> {
    let json: String = row.get(0)?;
    let edited_at: Option<i64> = row.get(1)?;
    let deleted_at: Option<i64> = row.get(2)?;
    let mut msg: RoomMessage = serde_json::from_str(&json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    if let Some(ts) = edited_at.and_then(|v| u64::try_from(v).ok()) {
        msg.edited_at = Some(ts);
    }
    if let Some(ts) = deleted_at.and_then(|v| u64::try_from(v).ok()) {
        msg.deleted_at = Some(ts);
    }
    Ok(msg)
}

#[derive(Clone)]
struct RosterMeta {
    added_at: u64,
    display_name: Option<String>,
    avatar_id: Option<String>,
    plan_id: Option<String>,
}

/// The plan that opened this conversation for one of its checks.
fn plan_of(c: &Connection, session: &str) -> Result<Option<String>, StoreError> {
    Ok(
        c.prepare_cached(
            "SELECT configuration ->> '$.scheduleId' FROM session_control WHERE id=?",
        )?
        .query_row([session], |row| row.get(0))
        .optional()?
        .flatten(),
    )
}

fn session_title(c: &Connection, session: &str) -> Result<Option<String>, StoreError> {
    Ok(c.query_row(
        "SELECT NULLIF(TRIM(configuration ->> '$.title'), '') FROM session_control WHERE id=?",
        [session],
        |row| row.get(0),
    )
    .optional()?
    .flatten())
}

/// The conversation that holds this one's seat: itself, or the latest check of the same plan.
fn seat_of(c: &Connection, owner: &str, room: &str, session: &str) -> Result<String, StoreError> {
    let Some(plan) = plan_of(c, session)? else {
        return Ok(session.to_owned());
    };
    Ok(c.query_row(
        "SELECT m.member_session FROM agent_room_members m
         WHERE m.owner=? AND m.session=? AND m.plan_id=?
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=m.member_session AND d.remove_session=1)",
        params![owner, room, plan],
        |row| row.get(0),
    )
    .optional()?
    .unwrap_or_else(|| session.to_owned()))
}

/// Gives a conversation its seat and returns the conversations whose seat changed. The checks of
/// one plan share a seat, and the latest check that is neither archived nor removed holds it.
fn seat_member(
    c: &Connection,
    owner: &str,
    room: &str,
    member: &str,
    at: UnixMillis,
) -> Result<Vec<String>, StoreError> {
    let plan = plan_of(c, member)?;
    if let Some(plan) = &plan {
        let seat: Option<(String, bool)> = c
            .query_row(
                "WITH checks(id, open, created_at) AS (
                     SELECT s.id,
                            s.archived=0 AND NOT EXISTS(SELECT 1 FROM session_retirements d
                                WHERE d.session_id=s.id AND d.remove_session=1),
                            s.created_at
                     FROM session_control s)
                 SELECT m.member_session,
                        COALESCE((next.open, next.created_at, next.id) > (held.open, held.created_at, held.id), 1)
                 FROM agent_room_members m
                 JOIN checks next ON next.id=?4
                 LEFT JOIN checks held ON held.id=m.member_session
                 WHERE m.owner=?1 AND m.session=?2 AND m.plan_id=?3",
                params![owner, room, plan, member],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((seat, takes_over)) = seat {
            if !takes_over {
                return Ok(Vec::new());
            }
            c.execute(
                "UPDATE agent_room_members SET member_session=? WHERE owner=? AND session=? AND member_session=?",
                params![member, owner, room, seat],
            )?;
            c.execute(
                "UPDATE agent_rooms SET revision=revision+1,
                     default_responder=CASE default_responder WHEN ?3 THEN ?4 ELSE default_responder END
                 WHERE owner=?1 AND session=?2",
                params![owner, room, seat, member],
            )?;
            invite::bump_catalog(c)?;
            return Ok(vec![member.to_owned(), seat]);
        }
    }
    let inserted = c.execute(
        "INSERT OR IGNORE INTO agent_room_members(owner,session,member_session,added_at,plan_id) VALUES(?,?,?,?,?)",
        params![owner, room, member, at.0, plan],
    )?;
    Ok(if inserted > 0 {
        vec![member.to_owned()]
    } else {
        Vec::new()
    })
}

pub(crate) fn collect_message_guests(msg: &RoomMessage, ids: &mut BTreeSet<String>) {
    match &msg.author {
        RoomAuthor::GuestHuman { membership_id, .. }
        | RoomAuthor::GuestAgent { membership_id, .. } => {
            ids.insert(membership_id.clone());
        }
        _ => {}
    }
    for m in &msg.mentions {
        if let Some(id) = m
            .strip_prefix("guest_human_")
            .or_else(|| m.strip_prefix("guest_agent_"))
        {
            ids.insert(id.to_owned());
        }
    }
    for r in &msg.reactions {
        for actor in &r.actors {
            match actor {
                RoomActor::GuestHuman { membership_id }
                | RoomActor::GuestAgent { membership_id } => {
                    ids.insert(membership_id.clone());
                }
                _ => {}
            }
        }
    }
}

fn load_roster_meta(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<HashMap<String, RosterMeta>, StoreError> {
    let mut map = HashMap::new();
    let mut stmt = c.prepare_cached(
        "SELECT member_session, added_at, display_name, avatar_id, plan_id FROM agent_room_members WHERE owner=? AND session=? ORDER BY added_at ASC, member_session ASC",
    )?;
    let rows = stmt.query_map(params![owner, session], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    for row in rows {
        let (id, at, display_name, avatar_id, plan_id) = row?;
        map.insert(
            id,
            RosterMeta {
                added_at: unsigned(at)?,
                display_name: display_name.and_then(|value| invite::non_empty_name(&value)),
                avatar_id: avatar_id.filter(|v| is_valid_room_avatar_id(v)),
                plan_id,
            },
        );
    }
    Ok(map)
}

fn load_remote_members(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<Vec<RoomMember>, StoreError> {
    let mut members = Vec::new();
    let mut statement = c.prepare_cached(
        "SELECT member_root, member_session, added_at, display_name, member_title, root_name, avatar_id FROM agent_room_remote_members
         WHERE owner=? AND session=? ORDER BY added_at, member_root, member_session",
    )?;
    let mut rows = statement.query(params![owner, session])?;
    while let Some(row) = rows.next()? {
        let root_id: String = row.get(0)?;
        let id: String = row.get(1)?;
        let display_name: Option<String> = row.get(3)?;
        let title: Option<String> = row.get(4)?;
        let root_name: Option<String> = row.get(5)?;
        let avatar_id: Option<String> = row.get(6)?;
        members.push(RoomMember {
            root_id: Some(root_id),
            root_name: root_name.filter(|n| !n.trim().is_empty()),
            title: display_name
                .and_then(|value| invite::non_empty_name(&value))
                .or_else(|| title.and_then(|value| invite::non_empty_name(&value)))
                .unwrap_or_else(|| id.clone()),
            owner_name: None,
            session_id: id,
            role_name: None,
            role_slug: None,
            backend_label: None,
            shared_rooms: Vec::new(),
            workspace_path: String::new(),
            activity: RoomParticipantActivity::Idle,
            pending_interactions: 0,
            archived: false,
            unavailable: false,
            added_at: Some(unsigned(row.get(2)?)?),
            avatar_id: avatar_id.filter(|v| is_valid_room_avatar_id(v)),
            plan: None,
        });
    }
    Ok(members)
}

struct GuestMembershipRow<'a> {
    id: &'a str,
    human_name: String,
    agent_title: Option<String>,
    at: Option<u64>,
    human_avatar: Option<String>,
    agent_avatar: Option<String>,
    active: bool,
}

fn push_guest_membership_members(members: &mut Vec<RoomMember>, row: GuestMembershipRow<'_>) {
    let GuestMembershipRow {
        id,
        human_name,
        agent_title,
        at,
        human_avatar,
        agent_avatar,
        active,
    } = row;
    let owner_name = invite::non_empty_name(&human_name);
    let mut human = RoomMember::projected(format!("guest_human_{id}"), human_name, at)
        .with_avatar_id(human_avatar);
    human.unavailable = !active;
    members.push(human);
    if let Some(title) = agent_title {
        let mut agent = RoomMember::projected(format!("guest_agent_{id}"), title, at)
            .with_owner_name(owner_name)
            .with_avatar_id(agent_avatar);
        agent.unavailable = !active;
        members.push(agent);
    }
}

fn load_page_guests(
    c: &Connection,
    owner: &str,
    session: &str,
    referenced: &BTreeSet<String>,
) -> Result<Vec<RoomMember>, StoreError> {
    let mut members = Vec::new();
    let mut active_ids = std::collections::HashSet::new();
    let mut active_stmt = c.prepare_cached(
        "SELECT membership_id,human_display_name,CASE WHEN mode='collaborate' THEN agent_title END,created_at,human_avatar_id,agent_avatar_id
         FROM agent_room_chat_members WHERE owner=? AND room=? AND status='active'
         ORDER BY created_at,membership_id",
    )?;
    let mut rows = active_stmt.query(params![owner, session])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let human_name: String = row.get(1)?;
        let agent_title: Option<String> = row.get(2)?;
        let at = Some(unsigned(row.get(3)?)?);
        let human_avatar: Option<String> = row.get(4)?;
        let agent_avatar: Option<String> = row.get(5)?;
        active_ids.insert(id.clone());
        push_guest_membership_members(
            &mut members,
            GuestMembershipRow {
                id: &id,
                human_name,
                agent_title,
                at,
                human_avatar,
                agent_avatar,
                active: true,
            },
        );
    }
    let missing: Vec<&str> = referenced
        .iter()
        .filter(|id| !active_ids.contains(id.as_str()))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        let mut pk_stmt = c.prepare_cached(
            "SELECT human_display_name,CASE WHEN mode='collaborate' THEN agent_title END,created_at,human_avatar_id,agent_avatar_id
             FROM agent_room_chat_members WHERE membership_id=?1 AND owner=?2 AND room=?3",
        )?;
        for id in missing {
            if let Some((human_name, agent_title, at, human_avatar, agent_avatar)) = pk_stmt
                .query_row(params![id, owner, session], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })
                .optional()?
            {
                push_guest_membership_members(
                    &mut members,
                    GuestMembershipRow {
                        id,
                        human_name,
                        agent_title,
                        at: Some(unsigned(at)?),
                        human_avatar,
                        agent_avatar,
                        active: false,
                    },
                );
            }
        }
    }
    Ok(members)
}

fn load_members(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(Vec<RoomMember>, HashMap<String, String>), StoreError> {
    let mut ordered_ids = Vec::new();
    let mut roster_meta = HashMap::new();
    let mut stmt = c.prepare_cached(
        "SELECT member_session, added_at, display_name, avatar_id, plan_id FROM agent_room_members
         WHERE owner=? AND session=?
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=member_session AND d.remove_session=1)
         ORDER BY added_at ASC, member_session ASC",
    )?;
    let rows = stmt.query_map(params![owner, session], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    for row in rows {
        let (id, at, display_name, avatar_id, plan_id) = row?;
        ordered_ids.push(id.clone());
        roster_meta.insert(
            id,
            RosterMeta {
                added_at: unsigned(at)?,
                display_name: display_name.and_then(|value| invite::non_empty_name(&value)),
                avatar_id: avatar_id.filter(|v| is_valid_room_avatar_id(v)),
                plan_id,
            },
        );
    }
    let (mut members, configs) = resolve_participants(c, owner, &ordered_ids, &roster_meta)?;
    members.extend(load_remote_members(c, owner, session)?);
    let mut guests = c.prepare_cached(
        "SELECT membership_id,human_display_name,CASE WHEN mode='collaborate' THEN agent_title END,created_at,human_avatar_id,agent_avatar_id
         FROM agent_room_chat_members WHERE owner=? AND room=? AND status='active'
         ORDER BY created_at,membership_id",
    )?;
    let mut rows = guests.query(params![owner, session])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let human_name: String = row.get(1)?;
        let at = Some(unsigned(row.get(3)?)?);
        let human_avatar: Option<String> = row.get(4)?;
        let agent_avatar: Option<String> = row.get(5)?;
        let owner_name = invite::non_empty_name(&human_name);
        members.push(
            RoomMember::projected(format!("guest_human_{id}"), human_name, at)
                .with_avatar_id(human_avatar),
        );
        if let Some(title) = row.get(2)? {
            members.push(
                RoomMember::projected(format!("guest_agent_{id}"), title, at)
                    .with_owner_name(owner_name)
                    .with_avatar_id(agent_avatar),
            );
        }
    }
    Ok((members, configs))
}

fn resolve_participants(
    c: &Connection,
    owner: &str,
    ids: &[String],
    roster_meta: &HashMap<String, RosterMeta>,
) -> Result<(Vec<RoomMember>, HashMap<String, String>), StoreError> {
    if ids.is_empty() {
        return Ok((Vec::new(), HashMap::new()));
    }
    let mut result = Vec::with_capacity(ids.len());
    let mut configs = HashMap::new();
    let mut seats: HashMap<String, Option<RosterMeta>> = HashMap::new();
    let mut stmt = c.prepare_cached(
        "SELECT
            COALESCE(json_extract(s.configuration, '$.title'), s.id) AS title,
            json_extract(s.configuration, '$.appliedRole.name') AS role_name,
            json_extract(s.configuration, '$.appliedRole.slug') AS role_slug,
            COALESCE(json_extract(b.workspace_json, '$.path'), '') AS workspace_path,
            s.archived,
            s.configuration,
            EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.live=1) AS working,
            EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=s.id AND w.live=1 AND w.blocked=1) AS blocked,
            s.created_at,
            (SELECT COUNT(*) FROM agent_interaction_pending p
                JOIN agent_interaction_requests q ON q.request=p.request
                JOIN agent_run_specs spec ON spec.run=q.run
                JOIN agent_catalog_runs r ON r.run=q.run
                WHERE p.session=s.id AND spec.owner=?1 AND r.live=1) AS pending_count,
            s.configuration ->> '$.scheduleId' AS plan_id
         FROM session_control s
         LEFT JOIN workspace_bindings b ON b.id=json_extract(s.configuration, '$.workspace.id')
         WHERE s.id=?2
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
    )?;
    for id in ids {
        let own = roster_meta.get(id);
        let row = stmt
            .query_row(params![owner, id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, bool>(6)?,
                    r.get::<_, bool>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, Option<String>>(10)?,
                ))
            })
            .optional()?;
        let plan_id = match (own, &row) {
            (Some(meta), _) => meta.plan_id.clone(),
            (None, Some(row)) => row.10.clone(),
            (None, None) => plan_of(c, id)?,
        };
        // An earlier check goes by the name and the picture of the seat its plan holds.
        let meta = match (own, &plan_id) {
            (None, Some(plan)) => {
                if !seats.contains_key(plan) {
                    let mut seat = roster_meta
                        .iter()
                        .find(|(_, meta)| meta.plan_id.as_ref() == Some(plan))
                        .map(|(id, meta)| (id, meta.clone()));
                    if let Some((id, meta)) = &mut seat
                        && meta.display_name.is_none()
                    {
                        meta.display_name = session_title(c, id)?;
                    }
                    seats.insert(plan.clone(), seat.map(|(_, meta)| meta));
                }
                seats[plan].as_ref()
            }
            _ => own,
        };
        if let Some((
            title,
            role_name,
            role_slug,
            workspace_path,
            archived,
            configuration,
            working,
            blocked,
            created_at,
            pending,
            _,
        )) = row
        {
            let pending_interactions = u32::try_from(pending.max(0)).unwrap_or(u32::MAX);
            let activity = if blocked || pending_interactions > 0 {
                RoomParticipantActivity::Waiting
            } else if working {
                RoomParticipantActivity::Working
            } else {
                RoomParticipantActivity::Idle
            };
            let display_title = meta
                .and_then(|entry| entry.display_name.clone())
                .unwrap_or_else(|| title.clone());
            configs.insert(id.clone(), configuration);
            result.push(RoomMember {
                root_id: None,
                root_name: None,
                session_id: id.clone(),
                title: display_title,
                owner_name: None,
                role_name,
                role_slug,
                backend_label: None,
                shared_rooms: Vec::new(),
                workspace_path,
                activity,
                pending_interactions,
                archived,
                unavailable: false,
                added_at: meta.map(|entry| entry.added_at),
                avatar_id: meta.and_then(|entry| entry.avatar_id.clone()),
                plan: match plan_id {
                    Some(id) => Some(RoomMemberPlan {
                        id,
                        checked_at: unsigned(created_at)?,
                    }),
                    None => None,
                },
            });
        } else {
            result.push(RoomMember {
                root_id: None,
                root_name: None,
                session_id: id.clone(),
                title: meta
                    .and_then(|entry| entry.display_name.clone())
                    .unwrap_or_else(|| short_session_label(id)),
                owner_name: None,
                role_name: None,
                role_slug: None,
                backend_label: None,
                shared_rooms: Vec::new(),
                workspace_path: String::new(),
                activity: RoomParticipantActivity::Idle,
                pending_interactions: 0,
                archived: false,
                unavailable: true,
                added_at: meta.map(|entry| entry.added_at),
                avatar_id: meta.and_then(|entry| entry.avatar_id.clone()),
                plan: None,
            });
        }
    }
    Ok((result, configs))
}

fn load_room_shared_rooms(
    c: &Connection,
    owner: &str,
    room: &str,
) -> Result<HashMap<String, Vec<RoomSharedRoom>>, StoreError> {
    // `+m.owner=?1` disqualifies the covering (owner,session,member_session) primary key,
    // forcing SQLite to seek the agent_room_members_member index without ANALYZE statistics.
    let mut stmt = c.prepare_cached(LOAD_ROOM_SHARED_ROOMS_SQL)?;
    let mut map: HashMap<String, Vec<RoomSharedRoom>> = HashMap::new();
    let rows = stmt.query_map(params![owner, room], |row| {
        Ok((
            row.get::<_, String>(0)?,
            RoomSharedRoom {
                session_id: row.get(1)?,
                title: row.get(2)?,
            },
        ))
    })?;
    for row in rows {
        let (member, shared) = row?;
        map.entry(member).or_default().push(shared);
    }
    Ok(map)
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn format_executor_selection(selection: &Selection) -> Option<String> {
    let runtime_label = non_empty(selection.settings.runtime.as_deref()).map(|rt| {
        rt.parse::<NativeRuntime>()
            .map(|n| n.name().to_owned())
            .unwrap_or_else(|_| rt.to_owned())
    });
    if let Some(model) = non_empty(selection.settings.model.as_deref()) {
        return Some(match runtime_label {
            Some(label) => format!("{label} · {model}"),
            None => model,
        });
    }
    if let Some(label) = runtime_label {
        return Some(label);
    }
    non_empty(Some(selection.executor.as_str()))
}

fn format_backend_preference(pref: &BackendPreference) -> Option<String> {
    match pref {
        BackendPreference::Model { model_id, .. } => non_empty(Some(model_id.as_str())),
        BackendPreference::Executor { selection } => format_executor_selection(selection),
    }
}

fn format_backend_spec(spec: &BackendSpec) -> Option<String> {
    match spec {
        BackendSpec::Model { binding, .. } => non_empty(Some(binding.model.as_str())),
        BackendSpec::Executor { selection, .. } => format_executor_selection(selection),
        BackendSpec::Realtime { .. } | BackendSpec::Historical {} => None,
    }
}

fn resolve_member_backend_label(
    c: &Connection,
    owner: &RunOwner,
    session_id: &str,
    config_json: &str,
) -> Result<Option<String>, StoreError> {
    let value = serde_json::from_str::<serde_json::Value>(config_json).ok();
    if let Some(backend_val) = value
        .as_ref()
        .and_then(|v| v.get("backend"))
        .filter(|v| !v.is_null())
        && let Ok(pref) = serde_json::from_value::<BackendPreference>(backend_val.clone())
    {
        return Ok(format_backend_preference(&pref));
    }
    if let Some((_, spec)) = crate::store::latest_message_backend(c, owner, session_id)?
        && let Some(label) = format_backend_spec(&spec)
    {
        return Ok(Some(label));
    }
    Ok(value.and_then(|v| non_empty(v["appliedRole"]["backendLabel"].as_str())))
}

fn short_session_label(id: &str) -> String {
    if id.len() > 12 {
        format!("{}…", &id[..12])
    } else {
        id.to_owned()
    }
}

fn load_pinned_messages(
    c: &Connection,
    owner: &str,
    session: &str,
    limit: Option<u32>,
) -> Result<Vec<RoomMessage>, StoreError> {
    let items = if let Some(limit) = limit {
        let mut stmt = c.prepare_cached(
            "SELECT m.body_json, m.edited_at, m.deleted_at
             FROM agent_room_pins p
             JOIN agent_room_messages m ON m.owner=p.owner AND m.session=p.session AND m.message=p.message
             WHERE p.owner=? AND p.session=? AND m.deleted_at IS NULL
             ORDER BY p.pinned_at DESC, m.sequence DESC
             LIMIT ?",
        )?;
        stmt.query_map(params![owner, session, limit], decode_row)?
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let mut stmt = c.prepare_cached(
            "SELECT m.body_json, m.edited_at, m.deleted_at
             FROM agent_room_pins p
             JOIN agent_room_messages m ON m.owner=p.owner AND m.session=p.session AND m.message=p.message
             WHERE p.owner=? AND p.session=? AND m.deleted_at IS NULL
             ORDER BY p.pinned_at DESC, m.sequence DESC",
        )?;
        stmt.query_map(params![owner, session], decode_row)?
            .collect::<Result<Vec<_>, _>>()?
    };
    Ok(items)
}

fn resolve_guest_authors(
    c: &Connection,
    owner: &str,
    session: &str,
    messages: &mut [RoomMessage],
) -> Result<(), StoreError> {
    let mut membership_ids = HashSet::new();
    for msg in messages.iter() {
        match &msg.author {
            RoomAuthor::GuestHuman { membership_id, .. }
            | RoomAuthor::GuestAgent { membership_id, .. } => {
                membership_ids.insert(membership_id.as_str());
            }
            _ => {}
        }
    }
    if membership_ids.is_empty() {
        return Ok(());
    }
    let mut stmt = c.prepare_cached(
        "SELECT human_display_name, agent_title
         FROM agent_room_chat_members WHERE membership_id=? AND owner=? AND room=?",
    )?;
    let mut guest_names: HashMap<String, (String, Option<String>)> =
        HashMap::with_capacity(membership_ids.len());
    for membership_id in membership_ids {
        if let Some(names) = stmt
            .query_row(params![membership_id, owner, session], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .optional()?
        {
            guest_names.insert(membership_id.to_owned(), names);
        }
    }
    for msg in messages.iter_mut() {
        match &mut msg.author {
            RoomAuthor::GuestHuman {
                membership_id,
                display_name,
            } => {
                if let Some((human_name, _)) = guest_names.get(membership_id) {
                    *display_name = human_name.clone();
                }
            }
            RoomAuthor::GuestAgent {
                membership_id,
                display_name,
                owner_name,
            } => {
                if let Some((human_name, agent_title)) = guest_names.get(membership_id) {
                    if let Some(title) = agent_title {
                        *display_name = title.clone();
                    }
                    *owner_name = invite::non_empty_name(human_name);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Resolution of one local Room delivery against the queue and its Run chain.
/// Shared by the read projection and the stop write path so stoppability can
/// never diverge between what clients see and what StopMessage acts on.
enum LocalDeliveryResolution {
    Replied {
        reply_message_id: String,
    },
    Missing,
    Pending {
        request: String,
    },
    Cancelled,
    Delivered {
        run: Option<RunId>,
        shared: bool,
        live: bool,
        blocked: bool,
        stopped: bool,
        terminal: Option<Terminal>,
        pending_count: u32,
    },
}

fn resolve_local_delivery(
    c: &Connection,
    owner: &str,
    room: &str,
    message: &RoomMessage,
    target_session: &str,
    delivered_message_id: &str,
) -> Result<LocalDeliveryResolution, StoreError> {
    let seq = integer(message.sequence)?;
    if let Some(reply_message_id) = c
        .prepare_cached(
            "SELECT message FROM agent_room_messages INDEXED BY agent_room_messages_reply_to
             WHERE owner=?1 AND session=?2 AND sequence>?3 AND deleted_at IS NULL
               AND reply_to=?4
               AND json_extract(body_json, '$.author.execution.sessionId')=?5
             ORDER BY sequence ASC
             LIMIT 1",
        )?
        .query_row(params![owner, room, seq, message.id, target_session], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    {
        return Ok(LocalDeliveryResolution::Replied { reply_message_id });
    }
    // The handoff CTE walks checkpoint_handoff successors from the delivered
    // Run so a stopped Room message also covers the Run that took over its
    // checkpoint; CROSS JOIN keeps SQLite driving from handoff into
    // agent_queue_items_accepted_run(session, accepted_run) instead of scanning
    // every historical accepted request for the session.
    let row: Option<(
        String,
        String,
        Option<String>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<String>,
        i64,
        bool,
    )> = c
        .prepare_cached(
            "WITH RECURSIVE handoff(run, depth) AS (
                 SELECT COALESCE(q.accepted_run, q.target_run), 0
                 FROM agent_queue_items q
                 WHERE q.session=?1 AND q.message=?2
                 UNION ALL
                 SELECT x.run, h.depth + 1
                 FROM handoff h
                 JOIN agent_continuation_successors x ON x.source_run = h.run
                 JOIN agent_run_specs s ON s.run = x.run
                 JOIN contents b ON b.id = s.spec_content_id
                 WHERE h.run IS NOT NULL
                   AND json_extract(maka_content_text(b.payload, b.encoding), '$.trigger.kind') = 'checkpoint_handoff'
             )
             SELECT q.state, q.request,
                    (SELECT run FROM handoff ORDER BY depth DESC LIMIT 1),
                    r.live, r.blocked, r.stopped, r.terminal,
                    CASE WHEN q.state = 'delivered' AND COALESCE(r.live, 0) <> 0 THEN
                        (SELECT COUNT(*) FROM agent_interaction_pending p
                         JOIN agent_interaction_requests req ON req.request = p.request
                         WHERE p.session = q.session
                           AND req.run = (SELECT run FROM handoff ORDER BY depth DESC LIMIT 1))
                    ELSE 0 END,
                    CASE WHEN q.state = 'delivered' AND COALESCE(r.live, 0) <> 0 THEN
                        COALESCE(q.shared, 0) <> 0 OR EXISTS (
                            SELECT 1 FROM handoff h
                            CROSS JOIN agent_queue_items o
                              ON o.session = q.session
                             AND o.accepted_run = h.run
                            WHERE h.run IS NOT NULL
                              AND o.accepted_run IS NOT NULL
                              AND o.message <> q.message
                        )
                    ELSE 0 END
             FROM agent_queue_items q
             LEFT JOIN agent_catalog_runs r
               ON r.run = (SELECT run FROM handoff ORDER BY depth DESC LIMIT 1)
             WHERE q.session=?1 AND q.message=?2",
        )?
        .query_row(params![target_session, delivered_message_id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })
        .optional()?;
    let Some((
        state,
        request,
        resolved_run,
        live,
        blocked,
        stopped,
        terminal_json,
        pending_count,
        shared,
    )) = row
    else {
        return Ok(LocalDeliveryResolution::Missing);
    };
    match state.as_str() {
        "pending" => Ok(LocalDeliveryResolution::Pending { request }),
        "cancelled" => Ok(LocalDeliveryResolution::Cancelled),
        _ => {
            let run = match resolved_run {
                Some(raw) => Some(
                    RunId::try_from(
                        uuid::Uuid::parse_str(&raw)
                            .map_err(|_| invalid("invalid delivered Run"))?,
                    )
                    .map_err(invalid)?,
                ),
                None => None,
            };
            Ok(LocalDeliveryResolution::Delivered {
                run,
                shared,
                live: live.unwrap_or(false),
                blocked: blocked.unwrap_or(false),
                stopped: stopped.unwrap_or(false),
                terminal: terminal_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Terminal>(s).ok()),
                pending_count: u32::try_from(pending_count.max(0)).unwrap_or(u32::MAX),
            })
        }
    }
}

fn enrich_messages(
    c: &Connection,
    owner: &str,
    session: &str,
    messages: &mut [RoomMessage],
) -> Result<(), StoreError> {
    if messages.is_empty() {
        return Ok(());
    }
    resolve_guest_authors(c, owner, session, messages)?;
    // Load pins for this room.
    let mut pinned_set = HashSet::new();
    {
        let mut stmt =
            c.prepare_cached("SELECT message FROM agent_room_pins WHERE owner=? AND session=?")?;
        for row in stmt.query_map(params![owner, session], |r| r.get::<_, String>(0))? {
            pinned_set.insert(row?);
        }
    }
    // Load reactions for messages in this slice.
    let mut reaction_stmt = c.prepare_cached(
        "SELECT actor, emoji FROM agent_room_reactions WHERE owner=? AND session=? AND message=? ORDER BY at ASC, actor ASC",
    )?;
    // Claim only explicit reply_to responses so a reply to message m2 never cross-attributes to m1.
    let mut remote_reply_stmt = c.prepare_cached(
        "SELECT message FROM agent_room_messages INDEXED BY agent_room_messages_reply_to
         WHERE owner=?1 AND session=?2 AND sequence>?3 AND deleted_at IS NULL
           AND reply_to=?4
           AND json_extract(body_json, '$.author.kind')='remote'
           AND json_extract(body_json, '$.author.rootId')=?5
           AND json_extract(body_json, '$.author.sessionId')=?6
         ORDER BY sequence ASC
         LIMIT 1",
    )?;
    let mut remote_receipt = c.prepare_cached(
        "SELECT next_attempt,
                receipt_json IS NOT NULL,
                COALESCE(
                    json_extract(receipt_json, '$.error'),
                    CASE json_extract(receipt_json, '$.kind')
                      WHEN 'rejected' THEN json_extract(receipt_json, '$.reason')
                    END),
                remote_status,
                last_error
         FROM agent_cross_root_outbox WHERE owner=? AND op_id=? AND room=?",
    )?;
    for msg in messages.iter_mut() {
        msg.pinned = pinned_set.contains(&msg.id);
        // Reactions grouped by emoji strictly preserving first-added insertion order.
        let mut reaction_index: HashMap<String, usize> = HashMap::new();
        let mut reactions: Vec<RoomReaction> = Vec::new();
        for row in reaction_stmt.query_map(params![owner, session, msg.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (actor_key, emoji) = row?;
            let actor = RoomActor::from_storage_key(&actor_key).map_err(invalid)?;
            if let Some(&idx) = reaction_index.get(&emoji) {
                reactions[idx].actors.push(actor);
            } else {
                reaction_index.insert(emoji.clone(), reactions.len());
                reactions.push(RoomReaction {
                    emoji,
                    actors: vec![actor],
                });
            }
        }
        msg.reactions = reactions;

        // Derived delivery states from single-source-of-truth queue/run/room tables.
        let mut states = Vec::with_capacity(msg.deliveries.len());
        let seq = integer(msg.sequence)?;
        for delivery in &msg.deliveries {
            match delivery {
                RoomDelivery::RemotePending {
                    root_id,
                    session_id,
                    op_id,
                } => {
                    let qualified = format!("maka://root/{root_id}/session/{session_id}");
                    let delivery_id = op_id.to_string();
                    if let Some(reply_id) = remote_reply_stmt
                        .query_row(
                            params![owner, session, seq, msg.id, root_id, session_id],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()?
                    {
                        states.push(RoomDeliveryState::Replied {
                            session_id: qualified,
                            message_id: delivery_id,
                            reply_message_id: reply_id,
                        });
                        continue;
                    }
                    struct RemoteOutboxRow {
                        next_attempt: Option<i64>,
                        has_receipt: bool,
                        rejection: Option<String>,
                        remote_status: Option<String>,
                        last_error: Option<String>,
                    }
                    let outbox: Option<RemoteOutboxRow> = remote_receipt
                        .query_row(params![owner, &delivery_id, session], |row| {
                            Ok(RemoteOutboxRow {
                                next_attempt: row.get(0)?,
                                has_receipt: row.get(1)?,
                                rejection: row.get(2)?,
                                remote_status: row.get(3)?,
                                last_error: row.get(4)?,
                            })
                        })
                        .optional()?;
                    if let Some(RemoteOutboxRow {
                        next_attempt,
                        has_receipt,
                        rejection,
                        remote_status,
                        last_error,
                    }) = outbox
                    {
                        if let Some(reason) = rejection {
                            states.push(RoomDeliveryState::Rejected {
                                session_id: qualified,
                                reason,
                            });
                        } else {
                            match remote_status.as_deref() {
                                Some("failed") => states.push(RoomDeliveryState::Failed {
                                    session_id: qualified,
                                    message_id: delivery_id,
                                    reason: last_error,
                                }),
                                Some("cancelled") => states.push(RoomDeliveryState::Stopped {
                                    session_id: qualified,
                                    message_id: delivery_id,
                                }),
                                Some("completed") => states.push(RoomDeliveryState::Silent {
                                    session_id: qualified,
                                    message_id: delivery_id,
                                }),
                                _ if has_receipt => states.push(RoomDeliveryState::Working {
                                    session_id: qualified,
                                    message_id: delivery_id,
                                    stoppable: false,
                                    stopping: false,
                                }),
                                _ if next_attempt.is_some() => {
                                    states.push(RoomDeliveryState::Queued {
                                        session_id: qualified,
                                        message_id: delivery_id,
                                        stoppable: false,
                                    })
                                }
                                _ => {}
                            }
                        }
                    }
                }
                RoomDelivery::Rejected { session_id, reason } => {
                    states.push(RoomDeliveryState::Rejected {
                        session_id: session_id.clone(),
                        reason: reason.clone(),
                    });
                }
                RoomDelivery::Accepted {
                    session_id: target_session,
                    message_id: delivered_message_id,
                } => {
                    if let Some(member) = target_session.strip_prefix("guest_agent_") {
                        let session_id = target_session.clone();
                        let message_id = delivered_message_id.clone();
                        let Some((ack, cancelled, outcome, reply)): Option<(
                            bool,
                            bool,
                            Option<String>,
                            Option<String>,
                        )> = c
                            .prepare_cached(
                                "SELECT acknowledged,status='cancelled',terminal,
                                    (SELECT message FROM agent_room_messages INDEXED BY agent_room_messages_reply_to WHERE owner=?1 AND session=?2 AND reply_to=?3 AND deleted_at IS NULL
                                        AND body_json->>'$.author.kind'='guest_agent' AND body_json->>'$.author.membershipId'=?4 ORDER BY sequence LIMIT 1)
                                 FROM agent_room_membership_outbox WHERE membership_id=?4 AND op_id=?5",
                            )?
                            .query_row(
                                params![owner, session, msg.id, member, message_id],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                            )
                            .optional()?
                        else {
                            states.push(RoomDeliveryState::Stopped {
                                session_id,
                                message_id,
                            });
                            continue;
                        };
                        states.push(if let Some(reply_message_id) = reply {
                            RoomDeliveryState::Replied {
                                session_id,
                                message_id,
                                reply_message_id,
                            }
                        } else {
                            match outcome.as_deref().map(serde_json::from_str).transpose()? {
                                Some(Terminal::Completed) => RoomDeliveryState::Silent {
                                    session_id,
                                    message_id,
                                },
                                Some(Terminal::Failed) => RoomDeliveryState::Failed {
                                    session_id,
                                    message_id,
                                    reason: None,
                                },
                                Some(Terminal::Cancelled) => RoomDeliveryState::Stopped {
                                    session_id,
                                    message_id,
                                },
                                None if cancelled => RoomDeliveryState::Stopped {
                                    session_id,
                                    message_id,
                                },
                                None if ack => RoomDeliveryState::Working {
                                    session_id,
                                    message_id,
                                    stoppable: false,
                                    stopping: false,
                                },
                                None => RoomDeliveryState::Queued {
                                    session_id,
                                    message_id,
                                    stoppable: false,
                                },
                            }
                        });
                        continue;
                    }
                    let state = match resolve_local_delivery(
                        c,
                        owner,
                        session,
                        msg,
                        target_session,
                        delivered_message_id,
                    )? {
                        LocalDeliveryResolution::Replied { reply_message_id } => {
                            RoomDeliveryState::Replied {
                                session_id: target_session.clone(),
                                message_id: delivered_message_id.clone(),
                                reply_message_id,
                            }
                        }
                        LocalDeliveryResolution::Missing => RoomDeliveryState::Queued {
                            session_id: target_session.clone(),
                            message_id: delivered_message_id.clone(),
                            stoppable: false,
                        },
                        LocalDeliveryResolution::Pending { .. } => RoomDeliveryState::Queued {
                            session_id: target_session.clone(),
                            message_id: delivered_message_id.clone(),
                            stoppable: true,
                        },
                        LocalDeliveryResolution::Cancelled => RoomDeliveryState::Stopped {
                            session_id: target_session.clone(),
                            message_id: delivered_message_id.clone(),
                        },
                        LocalDeliveryResolution::Delivered {
                            shared,
                            live,
                            blocked,
                            stopped,
                            terminal,
                            pending_count,
                            ..
                        } => {
                            if live {
                                let stoppable = !shared && !stopped;
                                let stopping = !shared && stopped;
                                if blocked || pending_count > 0 {
                                    RoomDeliveryState::Waiting {
                                        session_id: target_session.clone(),
                                        message_id: delivered_message_id.clone(),
                                        pending_count: pending_count.max(1),
                                        stoppable,
                                        stopping,
                                    }
                                } else {
                                    RoomDeliveryState::Working {
                                        session_id: target_session.clone(),
                                        message_id: delivered_message_id.clone(),
                                        stoppable,
                                        stopping,
                                    }
                                }
                            } else if matches!(terminal, Some(Terminal::Failed)) {
                                RoomDeliveryState::Failed {
                                    session_id: target_session.clone(),
                                    message_id: delivered_message_id.clone(),
                                    reason: None,
                                }
                            } else if stopped || matches!(terminal, Some(Terminal::Cancelled)) {
                                RoomDeliveryState::Stopped {
                                    session_id: target_session.clone(),
                                    message_id: delivered_message_id.clone(),
                                }
                            } else if terminal.is_some() {
                                if let Some(reacted_emoji) = msg.reactions.iter().find_map(|r| {
                                    r.actors
                                        .iter()
                                        .any(|a| {
                                            matches!(
                                                a,
                                                RoomActor::Session { session_id }
                                                    if session_id == target_session
                                            )
                                        })
                                        .then(|| r.emoji.clone())
                                }) {
                                    RoomDeliveryState::Reacted {
                                        session_id: target_session.clone(),
                                        message_id: delivered_message_id.clone(),
                                        emoji: reacted_emoji,
                                    }
                                } else {
                                    RoomDeliveryState::Silent {
                                        session_id: target_session.clone(),
                                        message_id: delivered_message_id.clone(),
                                    }
                                }
                            } else {
                                RoomDeliveryState::Queued {
                                    session_id: target_session.clone(),
                                    message_id: delivered_message_id.clone(),
                                    stoppable: false,
                                }
                            }
                        }
                    };
                    states.push(state);
                }
            }
        }
        msg.delivery_states = states;
    }
    Ok(())
}

fn fold_snippet_char(ch: char, out: &mut String) {
    for lower in ch.to_lowercase() {
        match lower {
            'ς' => out.push('σ'),
            'ſ' => out.push('s'),
            'K' => out.push('k'),
            other => out.push(other),
        }
    }
}

fn build_snippet(text: &str, needle: &str) -> String {
    let single_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = single_line.chars().collect();
    let mut folded = String::with_capacity(single_line.len());
    // Maps each byte offset in `folded` back to the originating index in `chars`, avoiding
    // out-of-bounds slices when Unicode lowercasing expands one scalar into several (e.g. 'İ').
    let mut byte_to_orig: Vec<usize> = Vec::with_capacity(single_line.len());
    for (orig_idx, &ch) in chars.iter().enumerate() {
        let before = folded.len();
        fold_snippet_char(ch, &mut folded);
        byte_to_orig.resize(folded.len(), orig_idx);
        debug_assert!(folded.len() >= before);
    }
    let mut needle_folded = String::with_capacity(needle.len());
    for ch in needle.chars() {
        fold_snippet_char(ch, &mut needle_folded);
    }
    if !needle_folded.is_empty()
        && let Some(byte_pos) = folded.find(&needle_folded)
    {
        let match_end_byte = (byte_pos + needle_folded.len()).min(byte_to_orig.len());
        let orig_start = byte_to_orig.get(byte_pos).copied().unwrap_or(0);
        let orig_end = match_end_byte
            .checked_sub(1)
            .and_then(|idx| byte_to_orig.get(idx).copied())
            .map_or(orig_start, |idx| (idx + 1).min(chars.len()));
        let start = orig_start.saturating_sub(36);
        let end = (orig_end + 64).min(chars.len());
        let mut out = String::new();
        if start > 0 {
            out.push('…');
        }
        out.extend(&chars[start..end]);
        if end < chars.len() {
            out.push('…');
        }
        out
    } else {
        let mut out: String = chars.iter().take(120).collect();
        if chars.len() > 120 {
            out.push('…');
        }
        out
    }
}

fn exists(c: &Connection, owner: &str, session: &str) -> Result<bool, StoreError> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_rooms WHERE owner=? AND session=?)",
        params![owner, session],
        |row| row.get(0),
    )?)
}

fn get_raw(
    c: &Connection,
    owner: &str,
    session: &str,
    message_id: &str,
) -> Result<Option<RoomMessage>, StoreError> {
    c.query_row(
        "SELECT body_json, edited_at, deleted_at FROM agent_room_messages WHERE owner=? AND session=? AND message=?",
        params![owner, session, message_id],
        decode_row,
    )
    .optional()
    .map_err(StoreError::from)
}

fn anchor(
    c: &Connection,
    owner: &str,
    session: &str,
    message_id: &str,
    through: u64,
) -> Result<u64, StoreError> {
    message_sequence(c, owner, session, message_id)?
        .filter(|sequence| *sequence <= through)
        .ok_or_else(|| invalid("Room message is outside the history cut"))
}

fn message_sequence(
    c: &Connection,
    owner: &str,
    session: &str,
    message_id: &str,
) -> Result<Option<u64>, StoreError> {
    let sequence: Option<i64> = c
        .query_row(
            "SELECT sequence FROM agent_room_messages WHERE owner=? AND session=? AND message=?",
            params![owner, session, message_id],
            |row| row.get(0),
        )
        .optional()?;
    sequence.map(unsigned).transpose()
}

fn tail(c: &Connection, owner: &str, session: &str) -> Result<u64, StoreError> {
    let sequence: i64 = c.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM agent_room_messages WHERE owner=? AND session=?",
        params![owner, session],
        |row| row.get(0),
    )?;
    unsigned(sequence)
}

fn integer(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| invalid("Room sequence exceeds SQLite integer range"))
}

fn unsigned(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| invalid("Room sequence cannot be negative"))
}
