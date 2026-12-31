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
    input::extract_room_session_references,
    room::is_valid_room_avatar_id,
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
                let targets = normalize_mentions(&m.room, &names, &text, &mentions)?;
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
                        mentions: normalize_mentions(room, &members, text, mentions)?,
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
            } else if (member.archived || member.plan.is_some())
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
               AND (s.archived = 1 OR ?4)
               AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id = s.id AND d.remove_session = 1)",
        )?;
        for session_id in missing_archived_hosts {
            let seat = super::seat_of(db, owner, room, &session_id)?;
            if let Some((name, avatar_id)) = host_stmt
                .query_row(params![owner, room, &seat, seat != session_id], |row| {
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
    item.mentions = message
        .mentions
        .into_iter()
        .map(|id| member_id(room, &id))
        .collect();
    let projected_mentions: HashSet<&str> = item.mentions.iter().map(String::as_str).collect();
    item.text = project_inline_mentions(room, &message.content.text, &projected_mentions);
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

fn project_inline_mentions(room: &str, text: &str, projected_mentions: &HashSet<&str>) -> String {
    if projected_mentions.is_empty() || !text.contains("maka://") {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut last_copied = 0;
    let mut out: Option<String> = None;
    let mut at_line_start = true;
    let mut unclosed_code_lens: HashSet<usize> = HashSet::new();

    while i < bytes.len() {
        if at_line_start && let Some(end) = skip_fenced_code_block(text, i) {
            i = end;
            at_line_start = true;
            continue;
        }
        if bytes[i] == b'\n' {
            i += 1;
            at_line_start = true;
            continue;
        }
        at_line_start = false;

        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            if !unclosed_code_lens.contains(&ticks) {
                if let Some(end) = find_closing_backticks(bytes, i, ticks) {
                    at_line_start = end > 0 && bytes[end - 1] == b'\n';
                    i = end;
                } else {
                    unclosed_code_lens.insert(ticks);
                }
            }
            continue;
        }

        if bytes[i] == b'\\' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'\\' | b'[') {
            i += 2;
            continue;
        }

        if bytes[i] != b'[' {
            i += 1;
            continue;
        }

        let mut j = i + 1;
        let mut raw_label = String::new();
        let mut closed = false;
        let mut nested_open = None;
        while j < bytes.len() {
            let ch = text[j..].chars().next().unwrap();
            if ch == '\\' && j + 1 < bytes.len() {
                let next = text[j + 1..].chars().next().unwrap();
                raw_label.push(next);
                j += 1 + next.len_utf8();
                continue;
            }
            if ch == '[' {
                nested_open = Some(j);
                break;
            }
            if ch == ']' {
                closed = true;
                j += 1;
                break;
            }
            if ch == '\n' || ch == '\r' {
                break;
            }
            raw_label.push(ch);
            j += ch.len_utf8();
        }
        if let Some(next_bracket) = nested_open {
            i = next_bracket;
            continue;
        }
        if !closed || !raw_label.starts_with('@') {
            i += 1;
            continue;
        }

        let (uri_start, id_start, allow_qualified) = match &text[j..] {
            suffix if suffix.starts_with("(maka://session/") => {
                (j + 1, j + "(maka://session/".len(), false)
            }
            suffix if suffix.starts_with("(maka://root/") => (j + 1, j + 1, true),
            _ => {
                i += 1;
                continue;
            }
        };
        let Some(rel_end) = text[id_start..].find([')', '\n', '\r']) else {
            i += 1;
            continue;
        };
        let close_paren = id_start + rel_end;
        if bytes[close_paren] != b')' {
            i += 1;
            continue;
        }
        let candidate = text[id_start..close_paren].trim_end_matches('/');
        let valid_target = if allow_qualified {
            use maka_agent_facts::read::ResourceAddress;
            if let Ok(Some(ResourceAddress::RootSession(address))) =
                ResourceAddress::parse(candidate)
            {
                matches!(
                    address.into_parts().1,
                    ResourceAddress::Session {
                        through: None,
                        before: None,
                        ..
                    }
                )
            } else {
                false
            }
        } else {
            maka_agent_facts::interaction::entity_id(candidate).is_ok()
        };
        if valid_target {
            let projected = member_id(room, candidate);
            if projected_mentions.contains(projected.as_str()) {
                let replacement = format!("maka://session/{projected}");
                if text[uri_start..close_paren] != replacement {
                    let buf = out.get_or_insert_with(|| String::with_capacity(text.len() + 32));
                    buf.push_str(&text[last_copied..uri_start]);
                    buf.push_str(&replacement);
                    last_copied = close_paren;
                }
            }
        }
        i = close_paren + 1;
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&text[last_copied..]);
            buf
        }
        None => text.to_owned(),
    }
}

fn skip_fenced_code_block(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = start;
    let mut indent = 0;
    while pos < bytes.len() && bytes[pos] == b' ' && indent < 3 {
        pos += 1;
        indent += 1;
    }
    if pos >= bytes.len() || (bytes[pos] != b'`' && bytes[pos] != b'~') {
        return None;
    }
    let fence_byte = bytes[pos];
    let fence_start = pos;
    while pos < bytes.len() && bytes[pos] == fence_byte {
        pos += 1;
    }
    let fence_len = pos - fence_start;
    if fence_len < 3 {
        return None;
    }
    let line_end = text[pos..]
        .find('\n')
        .map_or(text.len(), |rel| pos + rel + 1);
    if fence_byte == b'`' && text[pos..line_end].contains('`') {
        return None;
    }
    let mut cursor = line_end;
    while cursor < bytes.len() {
        let next_end = text[cursor..]
            .find('\n')
            .map_or(text.len(), |rel| cursor + rel + 1);
        let line = &bytes[cursor..next_end];
        let mut p = 0;
        let mut close_indent = 0;
        while p < line.len() && line[p] == b' ' && close_indent < 3 {
            p += 1;
            close_indent += 1;
        }
        let run_start = p;
        while p < line.len() && line[p] == fence_byte {
            p += 1;
        }
        if p - run_start >= fence_len
            && line[p..]
                .iter()
                .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            return Some(next_end);
        }
        cursor = next_end;
    }
    Some(text.len())
}

fn find_closing_backticks(bytes: &[u8], start: usize, ticks: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] == b'`' {
            let run_start = pos;
            while pos < bytes.len() && bytes[pos] == b'`' {
                pos += 1;
            }
            if pos - run_start == ticks {
                return Some(pos);
            }
        } else {
            pos += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_message_maps_inline_mentions_to_projected_member_ids() {
        let room = "room_proj_1";
        let remote_root = "a".repeat(64);
        let remote_uri = format!("maka://root/{remote_root}/session/s_remote");
        let message = RoomMessage {
            id: "m1".into(),
            sequence: 1,
            at: 1,
            author: RoomAuthor::Human,
            content: format!(
                "ping [@Local](maka://session/s_local) [@Remote]({remote_uri}) [@Guest](maka://session/guest_agent_g1) [@Owner](maka://session/human) [notes](maka://session/s_local) `[@Local](maka://session/s_local)`"
            )
            .into(),
            reply_to: None,
            mentions: vec![
                "s_local".into(),
                remote_uri.clone(),
                "guest_agent_g1".into(),
                "human".into(),
            ],
            deliveries: Vec::new(),
            delivery_states: Vec::new(),
            published_evidence: Vec::new(),
            edited_at: None,
            deleted_at: None,
            reactions: Vec::new(),
            pinned: false,
        };

        let projected = project_message(room, message, &HashMap::new());
        let local_projected = member_id(room, "s_local");
        let remote_projected = member_id(room, &remote_uri);
        assert_eq!(
            projected.mentions,
            vec![
                local_projected.clone(),
                remote_projected.clone(),
                "guest_agent_g1".to_owned(),
                "human".to_owned(),
            ]
        );
        assert_eq!(
            projected.text,
            format!(
                "ping [@Local](maka://session/{local_projected}) [@Remote](maka://session/{remote_projected}) [@Guest](maka://session/guest_agent_g1) [@Owner](maka://session/human) [notes](maka://session/s_local) `[@Local](maka://session/s_local)`"
            )
        );
        let inline_ids: Vec<String> =
            extract_room_session_references(projected.text.split('`').next().unwrap())
                .into_iter()
                .filter(|r| r.explicit_mention)
                .map(|r| r.session_id)
                .collect();
        assert_eq!(
            inline_ids,
            vec![
                local_projected,
                remote_projected,
                "guest_agent_g1".to_owned(),
                "human".to_owned(),
            ]
        );
    }

    #[test]
    fn project_message_leaves_structured_only_mentions_and_fenced_code_untouched() {
        let room = "room_proj_2";
        let text = "```\n[@Local](maka://session/s_local)\n```\nPlease review this.";
        let message = RoomMessage {
            id: "m2".into(),
            sequence: 2,
            at: 2,
            author: RoomAuthor::Human,
            content: text.to_owned().into(),
            reply_to: None,
            mentions: vec!["s_local".into()],
            deliveries: Vec::new(),
            delivery_states: Vec::new(),
            published_evidence: Vec::new(),
            edited_at: None,
            deleted_at: None,
            reactions: Vec::new(),
            pinned: false,
        };

        let projected = project_message(room, message, &HashMap::new());
        assert_eq!(projected.text, text);
        assert_eq!(projected.mentions, vec![member_id(room, "s_local")]);
    }
}
