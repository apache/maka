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

pub use super::core::SelfAgentBinding;
use super::core::{RosterEntry, RosterScope, agent_id, home_roster, member_id, participant_id};
use super::*;
use maka_agent_facts::{
    artifact::{ArtifactKind, PublishedArtifact, upload_artifact_id},
    attachment::{AttachmentKind, AttachmentRef, StorageRef},
    input::{RoomMentionTarget, extract_room_session_references, normalize_plain_room_mentions},
    room::{format_guest_agent_label, is_valid_room_avatar_id},
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RoomRequest {
    State,
    Page {
        position: RoomPosition,
        through: Option<u64>,
        limit: usize,
    },
    Search {
        query: String,
        limit: usize,
    },
    Post {
        text: String,
        mentions: Vec<String>,
        reply_to: Option<String>,
    },
    React {
        message_id: String,
        emoji: String,
        remove: bool,
    },
    Edit {
        message_id: String,
        text: String,
    },
    Delete {
        message_id: String,
    },
    Attachment {
        message_id: String,
        attachment_id: String,
    },
    UpdateMemberName {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        membership_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        human_display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_title: Option<String>,
    },
    UpdateAgentBinding {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_session_hint: Option<String>,
    },
}

#[derive(Default, Serialize, Deserialize, Debug)]
pub struct RoomProjection {
    pub title: String,
    pub topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_responder: Option<String>,
    pub members: Vec<ProjectedMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub historical_members: Vec<ProjectedMember>,
    pub items: Vec<ProjectedMessage>,
    pub through: u64,
    pub before: Option<String>,
    pub after: Option<String>,
    pub pinned: Vec<ProjectedMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_agent: Option<SelfAgentBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<maka_room_runtime::RoomLayout>,
    #[serde(skip)]
    pub attachment: Option<(String, AttachmentRef)>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ProjectedMember {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_id: Option<String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedMessage {
    pub id: String,
    pub sequence: u64,
    pub at: u64,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_owner_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_avatar_id: Option<String>,
    pub text: String,
    pub reply_to: Option<String>,
    pub edited_at: Option<u64>,
    pub deleted_at: Option<u64>,
    pub mentions: Vec<String>,
    pub deliveries: Vec<ProjectedDelivery>,
    pub reactions: Vec<ProjectedReaction>,
    pub attachments: Vec<ProjectedAttachment>,
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ProjectedReaction {
    pub emoji: String,
    pub actors: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ProjectedDelivery {
    pub member: String,
    pub state: DeliveryState,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Queued,
    Working,
    Waiting,
    Replied,
    Reacted,
    Silent,
    Failed,
    Stopped,
    Rejected,
}

struct Project {
    store: RoomStore,
    peer: String,
    membership: String,
    request: RoomRequest,
}

impl RoomStore {
    pub async fn guest_post(
        &self,
        peer: String,
        id: String,
        agent: bool,
        text: String,
        mentions: Vec<String>,
    ) -> Result<(String, RoomAuthor, Vec<String>, bool), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        self.data
            .query(super::invite::Read(move |db: &Connection| {
                let m = super::invite::authorize(db, &owner, &peer, &id)?;
                let names = roster(db, &owner, &m.room)?;
                let self_address = if agent {
                    format!("guest_agent_{id}")
                } else {
                    format!("guest_human_{id}")
                };
                let targets = resolve_guest_mentions(
                    &m.room,
                    &names,
                    &self_address,
                    m.chat_only,
                    &text,
                    &mentions,
                )?;
                let author = if agent {
                    RoomAuthor::GuestAgent {
                        membership_id: id,
                        display_name: m.agent.ok_or(StoreError::SessionNotFound)?,
                        owner_name: super::invite::non_empty_name(&m.name),
                    }
                } else {
                    RoomAuthor::GuestHuman {
                        membership_id: id,
                        display_name: m.name,
                    }
                };
                Ok((m.room, author, targets, m.chat_only))
            }))
            .await
    }

    pub async fn project(
        &self,
        peer_id: &str,
        membership_id: &str,
        request: RoomRequest,
    ) -> Result<RoomProjection, StoreError> {
        let project = Project {
            store: self.clone(),
            peer: peer_id.to_owned(),
            membership: membership_id.to_owned(),
            request,
        };
        match project.request {
            RoomRequest::State
            | RoomRequest::Page { .. }
            | RoomRequest::Search { .. }
            | RoomRequest::Attachment { .. } => self.data.query(project).await,
            RoomRequest::Post { .. }
            | RoomRequest::React { .. }
            | RoomRequest::Edit { .. }
            | RoomRequest::Delete { .. }
            | RoomRequest::UpdateMemberName { .. }
            | RoomRequest::UpdateAgentBinding { .. } => self.data.write(project).await,
        }
    }
}

impl Query for Project {
    type Output = RoomProjection;

    fn execute(self, db: &Connection) -> Result<RoomProjection, StoreError> {
        let owner = serde_json::to_string(&self.store.owner)?;
        let member = super::invite::authorize(db, &owner, &self.peer, &self.membership)?;
        let room = &member.room;
        if !matches!(&self.request,RoomRequest::Attachment{message_id,..} if message_id.is_empty())
        {
            super::core::require_chat(db, &owner, room)?;
        }
        if let RoomRequest::Attachment {
            message_id,
            attachment_id,
        } = self.request
        {
            let storage = visible_attachment(db, &owner, room, &message_id, &attachment_id)?;
            return Ok(RoomProjection {
                title: member.title,
                attachment: Some((message_id, storage)),
                ..RoomProjection::default()
            });
        }
        let self_agent = super::core::load_self_agent_binding(
            db,
            &self.membership,
            member.chat_only,
            member.agent_session_hint,
            member.agent,
        )?;
        let active_roster = roster(db, &owner, room)?;
        let include_layout = matches!(self.request, RoomRequest::State);
        let mut view = match self.request {
            RoomRequest::State => RoomProjection::load_with_items(
                db,
                &owner,
                room,
                member.title,
                active_roster,
                Vec::new(),
                None,
                None,
                None,
                None,
                member.chat_only,
            )?,
            RoomRequest::Page {
                position,
                through,
                limit,
            } => {
                let page = Page {
                    owner: self.store.owner,
                    session: room.clone(),
                    through,
                    position,
                    limit: limit.min(100) as u32,
                }
                .execute(db)?;
                RoomProjection::load_with_items(
                    db,
                    &owner,
                    room,
                    member.title,
                    active_roster,
                    page.items,
                    Some(page.participants),
                    Some(page.through),
                    page.before,
                    page.after,
                    member.chat_only,
                )?
            }
            RoomRequest::Search { query, limit } => {
                let messages = SearchQuery {
                    owner: self.store.owner,
                    session: room.clone(),
                    query,
                    limit: limit.min(100) as u32,
                }
                .execute(db)?
                .into_iter()
                .map(|hit| hit.message)
                .collect();
                RoomProjection::load_with_items(
                    db,
                    &owner,
                    room,
                    member.title,
                    active_roster,
                    messages,
                    None,
                    None,
                    None,
                    None,
                    member.chat_only,
                )?
            }
            _ => unreachable!(),
        };
        if include_layout {
            let mut layout = super::core::layout(db, &owner, room)?;
            super::core::strip_guest_layout(&mut layout);
            view.layout = Some(layout);
        }
        view.self_agent = self_agent;
        Ok(view)
    }
}

impl Statement for Project {
    type Value = RoomProjection;
    type Output = RoomProjection;

    fn execute(&self, db: &Connection) -> Result<Prepared<RoomProjection>, StoreError> {
        let owner = serde_json::to_string(&self.store.owner)?;
        let member = super::invite::authorize(db, &owner, &self.peer, &self.membership)?;
        let room = &member.room;
        if let RoomRequest::UpdateMemberName {
            membership_id,
            human_display_name,
            agent_title,
        } = &self.request
        {
            if let Some(target) = membership_id
                && target != &self.membership
            {
                return Err(invalid("Guests can only rename their own membership"));
            }
            let (_, changed) = super::invite::rename_guest_membership_tx(
                db,
                &owner,
                room,
                &self.membership,
                human_display_name.as_deref(),
                agent_title.as_deref(),
            )?;
            let updated = super::invite::authorize(db, &owner, &self.peer, &self.membership)?;
            let self_agent = super::core::load_self_agent_binding(
                db,
                &self.membership,
                updated.chat_only,
                updated.agent_session_hint,
                updated.agent,
            )?;
            let members = roster(db, &owner, room)?;
            let mut view =
                RoomProjection::load(db, &owner, room, updated.title, members, updated.chat_only)?;
            view.self_agent = self_agent;
            return Ok(Prepared {
                value: view,
                changed,
                notification: if changed {
                    Notification::METADATA.with_sessions(Some(room.clone()))
                } else {
                    Notification::NONE
                },
            });
        }
        if let RoomRequest::UpdateAgentBinding {
            agent_title,
            agent_session_hint,
        } = &self.request
        {
            let changed = super::invite::update_guest_agent_binding_tx(
                db,
                &owner,
                room,
                &self.membership,
                agent_title.as_deref(),
                agent_session_hint.as_deref(),
            )?;
            let updated = super::invite::authorize(db, &owner, &self.peer, &self.membership)?;
            let self_agent = super::core::load_self_agent_binding(
                db,
                &self.membership,
                updated.chat_only,
                updated.agent_session_hint,
                updated.agent,
            )?;
            let removed = member.agent_session_hint.as_deref().filter(|old| {
                self_agent
                    .as_ref()
                    .and_then(|agent| agent.session_hint.as_deref())
                    != Some(*old)
            });
            let members = roster(db, &owner, room)?;
            let mut view =
                RoomProjection::load(db, &owner, room, updated.title, members, updated.chat_only)?;
            view.self_agent = self_agent;
            return Ok(Prepared {
                value: view,
                changed,
                notification: if changed {
                    Notification::METADATA
                        .with_sessions(Some(room.clone()))
                        .with_sessions(removed.map(|session| {
                            super::core::guest_agent_route(&self.membership, session)
                        }))
                } else {
                    Notification::NONE
                },
            });
        }
        let members = roster(db, &owner, room)?;
        let at = crate::sql::now()?;
        let actor = RoomActor::GuestHuman {
            membership_id: self.membership.clone(),
        };
        let prepared = match &self.request {
            RoomRequest::Post {
                text,
                mentions,
                reply_to,
            } => {
                if text.trim().is_empty() {
                    return Err(invalid("Room post cannot be empty"));
                }
                let self_address = format!("guest_human_{}", self.membership);
                let resolved_mentions = resolve_guest_mentions(
                    room,
                    &members,
                    &self_address,
                    member.chat_only,
                    text,
                    mentions,
                )?;
                self.store
                    .post_statement(Post {
                        session: room.clone(),
                        id: format!("m_{}", uuid::Uuid::new_v4().simple()),
                        at,
                        author: RoomAuthor::GuestHuman {
                            membership_id: self.membership.clone(),
                            display_name: member.name,
                        },
                        content: text.clone().into(),
                        reply_to: reply_to.clone(),
                        mentions: resolved_mentions,
                        deliveries: Vec::new(),
                        published_evidence: Vec::new(),
                    })
                    .execute(db)?
            }
            RoomRequest::React {
                message_id,
                emoji,
                remove,
            } => {
                let reaction = self
                    .store
                    .react_statement(
                        room.clone(),
                        message_id.clone(),
                        actor,
                        emoji.clone(),
                        Some(!remove),
                        at,
                    )
                    .execute(db)?;
                let message = Get {
                    owner: self.store.owner.clone(),
                    session: room.clone(),
                    message_id: message_id.clone(),
                }
                .execute(db)?
                .ok_or_else(|| invalid("Room message was not found"))?;
                Prepared {
                    value: message,
                    changed: reaction.changed,
                    notification: reaction.notification,
                }
            }
            RoomRequest::Edit { message_id, text } => self
                .store
                .edit_message_statement(room.clone(), message_id.clone(), actor, text.clone(), at)
                .execute(db)?,
            RoomRequest::Delete { message_id } => self
                .store
                .delete_message_statement(room.clone(), message_id.clone(), actor, at)
                .execute(db)?,
            _ => unreachable!(),
        };
        let self_agent = super::core::load_self_agent_binding(
            db,
            &self.membership,
            member.chat_only,
            member.agent_session_hint,
            member.agent,
        )?;
        let mut view = RoomProjection::load_with_items(
            db,
            &owner,
            room,
            member.title,
            members,
            vec![prepared.value],
            None,
            None,
            None,
            None,
            member.chat_only,
        )?;
        view.self_agent = self_agent;
        Ok(Prepared {
            value: view,
            changed: prepared.changed,
            notification: prepared.notification,
        })
    }

    fn committed(value: RoomProjection) -> RoomProjection {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        isolated_rejection(error)
    }
}

fn actor_id(room: &str, actor: RoomActor) -> String {
    match actor {
        RoomActor::Human => "human".into(),
        RoomActor::Session { session_id } => agent_id(room, &session_id),
        RoomActor::GuestHuman { membership_id } => format!("guest_human_{membership_id}"),
        RoomActor::GuestAgent { membership_id } => format!("guest_agent_{membership_id}"),
    }
}

pub(super) fn visible_attachment(
    db: &Connection,
    owner: &str,
    room: &str,
    message: &str,
    attachment: &str,
) -> Result<AttachmentRef, StoreError> {
    if message.is_empty() {
        if !is_valid_room_avatar_id(attachment) {
            return Err(invalid("Room attachment is unavailable"));
        }
        let artifact_id = upload_artifact_id(room, attachment);
        let record_json: String = db
            .prepare_cached(
                "SELECT record_json FROM agent_artifacts WHERE owner=?1 AND session=?2 AND artifact=?3",
            )?
            .query_row(params![owner, room, artifact_id], |row| row.get(0))
            .optional()?
            .ok_or_else(|| invalid("Room attachment is unavailable"))?;
        let record: PublishedArtifact = serde_json::from_str(&record_json)?;
        let mime_type = record
            .artifact
            .mime_type
            .filter(|mime| matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp"))
            .ok_or_else(|| invalid("Room attachment is unavailable"))?;
        if record.artifact.kind != ArtifactKind::Image
            || !record.artifact.name.starts_with(attachment)
        {
            return Err(invalid("Room attachment is unavailable"));
        }
        return Ok(AttachmentRef {
            kind: AttachmentKind::Image,
            name: record.artifact.name,
            mime_type,
            bytes: record.payload.bytes,
            storage_ref: StorageRef::SessionFile {
                session_id: room.to_owned(),
                relative_path: artifact_id,
            },
        });
    }
    get_raw(db, owner, room, message)?
        .filter(|message| message.deleted_at.is_none())
        .and_then(|message| message.content.attachments)
        .into_iter()
        .flatten()
        .find(|file| attachment_key(room, file) == Some(attachment))
        .ok_or_else(|| invalid("Room attachment is unavailable"))
}

fn attachment_key<'a>(room: &str, file: &'a AttachmentRef) -> Option<&'a str> {
    match &file.storage_ref {
        StorageRef::SessionFile {
            session_id,
            relative_path,
        } if session_id == room => Some(relative_path),
        _ => None,
    }
}

fn load_historical_guest_members(
    db: &Connection,
    owner: &str,
    room: &str,
    active_members: &[ProjectedMember],
    messages: &[RoomMessage],
    pinned: &[RoomMessage],
    preloaded_participants: Option<Vec<RoomMember>>,
) -> Result<Vec<ProjectedMember>, StoreError> {
    let mut seen: std::collections::HashSet<String> =
        active_members.iter().map(|m| m.id.clone()).collect();
    let mut historical = Vec::new();
    let mut referenced = BTreeSet::new();
    let mut referenced_sessions = BTreeSet::new();
    for msg in messages.iter().chain(pinned.iter()) {
        super::collect_message_guests(msg, &mut referenced);
        super::collect_message_sessions(msg, &mut referenced_sessions);
    }
    if let Some(participants) = preloaded_participants {
        for member in participants {
            let is_guest = member.session_id.starts_with("guest_human_")
                || member.session_id.starts_with("guest_agent_");
            if member.unavailable {
                if is_guest && seen.insert(member.session_id.clone()) {
                    historical.push(ProjectedMember {
                        id: member.session_id,
                        name: member.title,
                        owner_name: member.owner_name,
                        avatar_id: member.avatar_id.filter(|v| is_valid_room_avatar_id(v)),
                    });
                }
            } else if member.archived
                && member.added_at.is_some()
                && member.root_id.is_none()
                && !is_guest
                && referenced_sessions.contains(&member.session_id)
            {
                let id = member_id(room, &member.session_id);
                if seen.insert(id.clone()) {
                    historical.push(ProjectedMember {
                        id,
                        name: member.title,
                        owner_name: None,
                        avatar_id: member.avatar_id.filter(|v| is_valid_room_avatar_id(v)),
                    });
                }
            }
        }
    }
    let missing_archived_hosts: Vec<String> = referenced_sessions
        .into_iter()
        .filter(|id| {
            !id.starts_with("guest_human_")
                && !id.starts_with("guest_agent_")
                && !seen.contains(&member_id(room, id))
        })
        .collect();
    if !missing_archived_hosts.is_empty() {
        let mut host_stmt = db.prepare_cached(
            "SELECT COALESCE(NULLIF(TRIM(m.display_name), ''), NULLIF(TRIM(s.configuration->>'title'), ''), s.id),
                    m.avatar_id
             FROM agent_room_members m
             JOIN session_control s ON s.id = m.member_session
             WHERE m.owner = ?1 AND m.session = ?2 AND m.member_session = ?3
               AND s.archived = 1
               AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id = s.id AND d.remove_session = 1)",
        )?;
        for session_id in missing_archived_hosts {
            if let Some((name, avatar_id)) = host_stmt
                .query_row(params![owner, room, &session_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .optional()?
            {
                let id = member_id(room, &session_id);
                if seen.insert(id.clone()) {
                    historical.push(ProjectedMember {
                        id,
                        name,
                        owner_name: None,
                        avatar_id: avatar_id.filter(|v| is_valid_room_avatar_id(v)),
                    });
                }
            }
        }
    }
    let missing: Vec<String> = referenced
        .into_iter()
        .filter(|id| !seen.contains(&format!("guest_human_{id}")))
        .collect();
    if !missing.is_empty() {
        let mut pk_stmt = db.prepare_cached(
            "SELECT human_display_name,CASE WHEN mode='collaborate' THEN agent_title END,human_avatar_id,agent_avatar_id
             FROM agent_room_chat_members WHERE membership_id=?1 AND owner=?2 AND room=?3",
        )?;
        for id in missing {
            if let Some((human_name, agent_title, human_avatar, agent_avatar)) = pk_stmt
                .query_row(params![&id, owner, room], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                })
                .optional()?
            {
                let owner_name = super::invite::non_empty_name(&human_name);
                let human_key = format!("guest_human_{id}");
                if seen.insert(human_key.clone()) {
                    historical.push(ProjectedMember {
                        id: human_key,
                        name: human_name,
                        owner_name: None,
                        avatar_id: human_avatar.filter(|v| is_valid_room_avatar_id(v)),
                    });
                }
                if let Some(title) = agent_title {
                    let agent_key = format!("guest_agent_{id}");
                    if seen.insert(agent_key.clone()) {
                        historical.push(ProjectedMember {
                            id: agent_key,
                            name: title,
                            owner_name,
                            avatar_id: agent_avatar.filter(|v| is_valid_room_avatar_id(v)),
                        });
                    }
                }
            }
        }
    }
    Ok(historical)
}

fn project_message(
    room: &str,
    message: RoomMessage,
    guest_avatars: &HashMap<String, String>,
) -> ProjectedMessage {
    let (author, author_name, author_owner_name) = match message.author {
        RoomAuthor::Human => (actor_id(room, RoomActor::Human), None, None),
        RoomAuthor::RemoteHuman { root_id } => {
            (participant_id("human", room, &root_id), None, None)
        }
        RoomAuthor::Session { execution } => (agent_id(room, &execution.session_id), None, None),
        RoomAuthor::Remote {
            root_id,
            session_id,
        } => (
            agent_id(room, &format!("maka://root/{root_id}/session/{session_id}")),
            None,
            None,
        ),
        RoomAuthor::GuestHuman {
            membership_id,
            display_name,
        } => (
            actor_id(room, RoomActor::GuestHuman { membership_id }),
            Some(display_name),
            None,
        ),
        RoomAuthor::GuestAgent {
            membership_id,
            display_name,
            owner_name,
        } => (
            actor_id(room, RoomActor::GuestAgent { membership_id }),
            Some(display_name),
            owner_name,
        ),
        RoomAuthor::Scheduled => ("scheduled".into(), None, None),
    };
    let mut item = ProjectedMessage {
        id: message.id,
        sequence: message.sequence,
        at: message.at,
        author_avatar_id: guest_avatars.get(&author).cloned(),
        author,
        author_name,
        author_owner_name,
        text: String::new(),
        reply_to: message.reply_to,
        edited_at: message.edited_at,
        deleted_at: message.deleted_at,
        mentions: Vec::new(),
        deliveries: Vec::new(),
        reactions: Vec::new(),
        attachments: Vec::new(),
        pinned: message.pinned,
    };
    if item.deleted_at.is_some() {
        return item;
    }
    item.text = message.content.text;
    item.mentions = message
        .mentions
        .into_iter()
        .map(|id| member_id(room, &id))
        .collect();
    item.attachments = message
        .content
        .attachments
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let id = attachment_key(room, &file)?.to_owned();
            Some(ProjectedAttachment {
                id,
                name: file.name,
                mime_type: file.mime_type,
                bytes: file.bytes,
            })
        })
        .collect();
    item.reactions = message
        .reactions
        .into_iter()
        .map(|reaction| ProjectedReaction {
            emoji: reaction.emoji,
            actors: reaction
                .actors
                .into_iter()
                .map(|actor| actor_id(room, actor))
                .collect(),
        })
        .collect();
    item.deliveries = message
        .delivery_states
        .into_iter()
        .map(|delivery| ProjectedDelivery {
            member: member_id(room, delivery.session_id()),
            state: match delivery {
                RoomDeliveryState::Queued { .. } => DeliveryState::Queued,
                RoomDeliveryState::Working { .. } => DeliveryState::Working,
                RoomDeliveryState::Waiting { .. } => DeliveryState::Waiting,
                RoomDeliveryState::Replied { .. } => DeliveryState::Replied,
                RoomDeliveryState::Reacted { .. } => DeliveryState::Reacted,
                RoomDeliveryState::Silent { .. } => DeliveryState::Silent,
                RoomDeliveryState::Failed { .. } => DeliveryState::Failed,
                RoomDeliveryState::Stopped { .. } => DeliveryState::Stopped,
                RoomDeliveryState::Rejected { .. } => DeliveryState::Rejected,
            },
        })
        .collect();
    item
}

pub(super) fn roster(
    db: &Connection,
    owner: &str,
    room: &str,
) -> Result<Vec<RosterEntry>, StoreError> {
    let mut members = home_roster(db, owner, room, RosterScope::Visible)?;
    let mut guests = db.prepare_cached(
        "SELECT membership_id,human_display_name,agent_title,human_avatar_id,agent_avatar_id FROM agent_room_chat_members
         WHERE owner=? AND room=? AND status='active' ORDER BY membership_id",
    )?;
    let mut rows = guests.query(params![owner, room])?;
    while let Some(row) = rows.next()? {
        let membership_id: String = row.get(0)?;
        let human_name: String = row.get(1)?;
        let human_avatar: Option<String> = row.get(3)?;
        let agent_avatar: Option<String> = row.get(4)?;
        let owner_name = super::invite::non_empty_name(&human_name);
        members.push(RosterEntry {
            address: format!("guest_human_{membership_id}"),
            name: human_name,
            owner_name: None,
            avatar_id: human_avatar.filter(|v| is_valid_room_avatar_id(v)),
        });
        if let Some(name) = row.get(2)? {
            members.push(RosterEntry {
                address: format!("guest_agent_{membership_id}"),
                name,
                owner_name,
                avatar_id: agent_avatar.filter(|v| is_valid_room_avatar_id(v)),
            });
        }
    }
    Ok(members)
}

fn project_members(room: &str, members: Vec<RosterEntry>) -> Vec<ProjectedMember> {
    members
        .into_iter()
        .map(|entry| ProjectedMember {
            id: member_id(room, &entry.address),
            name: entry.name,
            owner_name: entry.owner_name,
            avatar_id: entry.avatar_id,
        })
        .collect()
}

impl RoomProjection {
    fn load(
        db: &Connection,
        owner: &str,
        room: &str,
        title: String,
        members: Vec<RosterEntry>,
        chat_only: bool,
    ) -> Result<Self, StoreError> {
        if !super::core::has_chat(db, owner, room)? {
            return Ok(Self {
                title,
                members: project_members(room, members),
                ..Self::default()
            });
        }
        Self::load_with_items(
            db,
            owner,
            room,
            title,
            members,
            Vec::new(),
            None,
            None,
            None,
            None,
            chat_only,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_with_items(
        db: &Connection,
        owner: &str,
        room: &str,
        title: String,
        members: Vec<RosterEntry>,
        items: Vec<RoomMessage>,
        preloaded_participants: Option<Vec<RoomMember>>,
        through_override: Option<u64>,
        before: Option<String>,
        after: Option<String>,
        chat_only: bool,
    ) -> Result<Self, StoreError> {
        let members = project_members(room, members);
        const MAX_PINNED_MESSAGES: u32 = 32;
        const MAX_PINNED_PREVIEW_CHARS: usize = 512;
        let mut pinned = load_pinned_messages(db, owner, room, Some(MAX_PINNED_MESSAGES))?;
        enrich_messages(db, owner, room, &mut pinned)?;
        let historical_members = load_historical_guest_members(
            db,
            owner,
            room,
            &members,
            &items,
            &pinned,
            preloaded_participants,
        )?;
        let avatar_lookup: HashMap<String, String> = members
            .iter()
            .chain(historical_members.iter())
            .filter_map(|m| m.avatar_id.as_ref().map(|a| (m.id.clone(), a.clone())))
            .collect();
        let through = match through_override {
            Some(value) => value,
            None => tail(db, owner, room)?,
        };
        let projected_items = items
            .into_iter()
            .map(|message| project_message(room, message, &avatar_lookup))
            .collect();
        let projected_pinned = pinned
            .into_iter()
            .map(|message| {
                let mut item = project_message(room, message, &avatar_lookup);
                if item.text.chars().count() > MAX_PINNED_PREVIEW_CHARS {
                    let truncated: String =
                        item.text.chars().take(MAX_PINNED_PREVIEW_CHARS).collect();
                    item.text = format!("{truncated}…");
                }
                item
            })
            .collect();
        let default_responder = if chat_only {
            None
        } else {
            super::active_default_responder_tx(db, owner, room)?
                .filter(|address| !address.starts_with("maka://root/"))
                .map(|address| member_id(room, &address))
                .filter(|projected_id| members.iter().any(|m| m.id == *projected_id))
        };
        Ok(Self {
            title,
            topic: db.query_row(
                "SELECT topic FROM agent_rooms WHERE owner=? AND session=?",
                params![owner, room],
                |r| r.get(0),
            )?,
            default_responder,
            members,
            historical_members,
            through,
            before,
            after,
            items: projected_items,
            pinned: projected_pinned,
            self_agent: None,
            layout: None,
            attachment: None,
        })
    }
}

fn normalize_mentions(
    room: &str,
    members: &[RosterEntry],
    text: &str,
    mentions: &[String],
) -> Result<Vec<String>, StoreError> {
    let inline = extract_room_session_references(text);
    let mut targets = mentions
        .iter()
        .map(String::as_str)
        .chain(
            inline
                .iter()
                .filter(|reference| reference.explicit_mention)
                .map(|reference| reference.session_id.as_str()),
        )
        .peekable();
    if targets.peek().is_none() {
        return Ok(Vec::new());
    }
    let mut aliases = HashMap::new();
    for entry in members {
        aliases.insert(member_id(room, &entry.address), entry.address.as_str());
        aliases.insert(entry.address.clone(), entry.address.as_str());
    }
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for target in targets {
        let target = target.trim();
        let id = target.strip_prefix("maka://session/").unwrap_or(target);
        let id = aliases
            .get(id)
            .copied()
            .ok_or_else(|| invalid("Mention target is not a Room member"))?;
        if seen.insert(id) {
            normalized.push(id.to_owned());
        }
    }
    Ok(normalized)
}

fn resolve_guest_mentions(
    room: &str,
    members: &[RosterEntry],
    self_address: &str,
    chat_only: bool,
    text: &str,
    explicit_mentions: &[String],
) -> Result<Vec<String>, StoreError> {
    if chat_only || !text.contains('@') {
        return normalize_mentions(room, members, text, explicit_mentions);
    }
    let scan_text = normalize_guest_post_text(room, members, self_address, text, explicit_mentions);
    normalize_mentions(room, members, &scan_text, explicit_mentions)
}

fn normalize_guest_post_text(
    room: &str,
    members: &[RosterEntry],
    self_address: &str,
    text: &str,
    explicit_mentions: &[String],
) -> String {
    if !text.contains('@') {
        return text.to_owned();
    }
    let mut aliases = HashMap::new();
    for entry in members {
        aliases.insert(member_id(room, &entry.address), entry.address.as_str());
        aliases.insert(entry.address.clone(), entry.address.as_str());
    }
    let preferred_addresses: HashSet<&str> = explicit_mentions
        .iter()
        .filter_map(|target| {
            let trimmed = target.trim();
            let id = trimmed.strip_prefix("maka://session/").unwrap_or(trimmed);
            aliases.get(id).copied()
        })
        .collect();

    let mut targets = Vec::new();
    for entry in members {
        let excluded = entry.address == self_address
            || entry.address == "human"
            || entry.address.starts_with("guest_human_")
            || entry.address.starts_with("maka://root/");
        let target = (!excluded).then(|| member_id(room, &entry.address));
        let preferred = !excluded && preferred_addresses.contains(entry.address.as_str());
        if entry.address.starts_with("guest_agent_") {
            let qualified = format_guest_agent_label(&entry.name, entry.owner_name.as_deref());
            targets.push(RoomMentionTarget {
                display_name: qualified.clone(),
                target: target.clone(),
                preferred,
            });
            if qualified != entry.name {
                targets.push(RoomMentionTarget {
                    display_name: entry.name.clone(),
                    target,
                    preferred,
                });
            }
        } else {
            targets.push(RoomMentionTarget {
                display_name: entry.name.clone(),
                target,
                preferred,
            });
        }
    }
    normalize_plain_room_mentions(text, &targets)
}

#[cfg(test)]
mod plain_mention_tests {
    use super::*;

    fn roster_entry(address: &str, name: &str, owner_name: Option<&str>) -> RosterEntry {
        RosterEntry {
            address: address.into(),
            name: name.into(),
            owner_name: owner_name.map(str::to_owned),
            avatar_id: None,
        }
    }

    #[test]
    fn resolves_collab_guest_plain_mentions_and_skips_humans_self_remote_and_chat_only() {
        let room = "s_room_1";
        let remote_addr = format!("maka://root/{}/session/s_remote", "b".repeat(64));
        let members = vec![
            roster_entry("human", "Owner", None),
            roster_entry("s_dev", "开发工程师", None),
            roster_entry("guest_human_m1", "Alice", None),
            roster_entry("guest_human_m2", "Bob", None),
            roster_entry("guest_agent_m1", "Baka", Some("Alice")),
            roster_entry("guest_agent_m2", "Baka", Some("Bob")),
            roster_entry(&remote_addr, "RemoteDev", None),
        ];

        let text = "请@开发工程师 和 @Baka · Bob 看看，忽略 @Owner @Bob @Alice @RemoteDev";
        let collab_targets =
            resolve_guest_mentions(room, &members, "guest_human_m1", false, text, &[]).unwrap();
        assert_eq!(
            collab_targets,
            vec!["s_dev".to_owned(), "guest_agent_m2".to_owned()]
        );

        let self_agent_targets = resolve_guest_mentions(
            room,
            &members,
            "guest_agent_m1",
            false,
            "@Baka · Alice 不要唤醒自己，@开发工程师 帮忙看下",
            &[],
        )
        .unwrap();
        assert_eq!(self_agent_targets, vec!["s_dev".to_owned()]);

        let chat_only_targets = resolve_guest_mentions(
            room,
            &members,
            "guest_human_m1",
            true,
            "@Owner @开发工程师 @Baka · Bob 仅聊天不唤醒",
            &[],
        )
        .unwrap();
        assert!(chat_only_targets.is_empty());
    }

    #[test]
    fn guest_plain_mentions_fail_closed_on_duplicates_and_disambiguate_with_explicit_mentions() {
        let room = "s_room_2";
        let members = vec![
            roster_entry("guest_human_m1", "Alice", None),
            roster_entry("s_dev_1", "开发工程师", None),
            roster_entry("s_dev_2", "开发工程师", None),
        ];
        let dev2_projected = member_id(room, "s_dev_2");

        let ambiguous = resolve_guest_mentions(
            room,
            &members,
            "guest_human_m1",
            false,
            "@开发工程师 看一下",
            &[],
        )
        .unwrap();
        assert!(ambiguous.is_empty());

        let disambiguated = resolve_guest_mentions(
            room,
            &members,
            "guest_human_m1",
            false,
            "@开发工程师 看一下",
            std::slice::from_ref(&dev2_projected),
        )
        .unwrap();
        assert_eq!(disambiguated, vec!["s_dev_2".to_owned()]);
    }
}
