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
    cross_root::{CROSS_ROOT_ATTACHMENT_SLOT, RelaySource, RoomRelay, related_id},
    send::{PreparedAgentSend, PreparedSend, QueuedSend},
    *,
};
use futures_util::{StreamExt, stream::BoxStream};
use maka_agent_api::contract::cross_root::{CrossRootAttachment, MAX_HOPS};
use maka_agent_facts::{
    attachment::AttachmentKind,
    read::ResourceAddress,
    room::{
        RoomActor, RoomAuthor, RoomMember, RoomPosition, RoomReaction, format_guest_agent_label,
    },
};
use maka_agent_state::room::{
    core::CoreRequest,
    guest::{ActiveRooms, BindableAgent, Binding, Bindings, Joined, JoinedState, Received},
    invite::{Membership, validate_display_name, validate_invite_max_uses},
    projection::{ProjectedMember, ProjectedMessage, RoomProjection, RoomRequest},
};

const _: () = assert!(
    maka_agent_api::contract::MAX_ROOM_INVITE_USES
        == maka_agent_state::room::invite::MAX_ROOM_INVITE_USES
);
use maka_capabilities::call::{Attachments, Scope, immutable_bytes};
use maka_event_log::{
    StoreError,
    connection::Query,
    writeback::{Prepared, Statement},
};
use serde_json::json;
use std::sync::Weak;

#[derive(Serialize, Deserialize)]
pub struct Publication {
    pub operation: Uuid,
    pub agent: bool,
    pub text: String,
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
    pub attachments: Vec<CrossRootAttachment>,
    pub hop: u8,
}

pub enum RoomJoinSource {
    JoinRoom { new_agent: bool },
    SessionManage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    Delivered,
    BindingMismatch,
}

pub enum SpaceBridgeCommand {
    Message(serde_json::Value),
    Binary(Vec<u8>),
}

#[derive(Clone)]
pub struct SpaceBridgeTx {
    pub cmd: tokio::sync::mpsc::UnboundedSender<SpaceBridgeCommand>,
    pub media: Option<maka_room_media::Client>,
}

pub struct RemoteSpaceConnection {
    pub ui_source: String,
    pub content_hash: String,
    pub capabilities: Vec<String>,
    pub ui_runtime: maka_plugin_core::package::RoomSpaceUiRuntime,
    pub ui_entry: Option<String>,
    pub ui_assets: std::collections::BTreeMap<String, Vec<u8>>,
    pub is_community: bool,
    pub tx: SpaceBridgeTx,
    pub reliable_rx: tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
    pub datagram_rx: Option<crate::room_space::DatagramRx>,
}

pub trait RoomNetwork: std::marker::Send + Sync {
    fn bind(&self, receiver: RoomReceiver);
    fn direct_only(&self) -> Result<bool, String>;
    fn preview<'a>(&'a self, uri: &'a str) -> BoxFuture<'a, Result<RoomInvitePreview, String>>;
    fn watch<'a>(&'a self, id: &'a str) -> BoxStream<'a, Result<RoomWatermark, String>>;
    fn request<'a>(
        &'a self,
        id: &'a str,
        request: RoomRequest,
    ) -> BoxFuture<'a, Result<RoomProjection, String>>;
    fn publish<'a>(
        &'a self,
        id: &'a str,
        post: Publication,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<String, String>>;
    fn attachment<'a>(
        &'a self,
        id: &'a str,
        message: &'a str,
        file: &'a str,
    ) -> BoxFuture<'a, Result<(String, Vec<u8>), String>>;
    fn set_avatar<'a>(
        &'a self,
        id: &'a str,
        agent: bool,
        bytes: Option<Vec<u8>>,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;
    fn join<'a>(
        &'a self,
        uri: &'a str,
        name: &'a str,
        session: Option<String>,
        agent_display_name: Option<String>,
        source: RoomJoinSource,
    ) -> BoxFuture<'a, Result<RoomJoined, String>>;
    fn leave_committed(&self, id: &str);
    fn issue<'a>(
        &'a self,
        room: &'a str,
        mode: InviteMode,
        max_uses: u32,
        expires: u64,
    ) -> BoxFuture<'a, Result<RoomInviteCreated, String>>;
    fn core<'a>(
        &'a self,
        id: &'a str,
        request: CoreRequest,
    ) -> BoxFuture<'a, Result<maka_agent_facts::room::RoomCore, String>>;
    fn update_guest_agent<'a>(
        &'a self,
        id: &'a str,
        local_session_id: Option<String>,
        agent_title: Option<String>,
        at: i64,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;
    /// Synchronize a default-seat unbind triggered by local session removal.
    /// Implementations must re-check under the room binding lock that the
    /// default seat has not been rebound before mutating remote or local state.
    fn sync_unbound_guest_agent<'a>(
        &'a self,
        id: &'a str,
        at: i64,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.update_guest_agent(id, None, None, at)
                .await
                .map(|_| ())
        })
    }
    fn delegated_space_connect<'a>(
        &'a self,
        _room: &'a str,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<RemoteSpaceConnection, String>> {
        Box::pin(async { Err("Delegated space transport unavailable".into()) })
    }
    fn space_connect<'a>(
        &'a self,
        _id: &'a str,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<RemoteSpaceConnection, String>> {
        Box::pin(async { Err("Room space transport unavailable".into()) })
    }
    fn space_observe<'a>(
        &'a self,
        _target: crate::room_space::NetworkSeat,
        _caller_session: &'a str,
    ) -> BoxFuture<'a, Result<maka_agent_api::contract::RoomSpaceObserveOutput, String>> {
        Box::pin(async { Err("Room space transport unavailable".into()) })
    }
    fn space_act<'a>(
        &'a self,
        _target: crate::room_space::NetworkSeat,
        _caller_session: &'a str,
        _action: &'a str,
        _params: serde_json::Value,
        _turn: Option<&'a str>,
    ) -> BoxFuture<'a, Result<maka_agent_api::contract::RoomSpaceActOutput, String>> {
        Box::pin(async { Err("Room space transport unavailable".into()) })
    }
}

#[derive(Clone)]
pub struct RoomReceiver(pub(crate) Weak<Owner>);

#[derive(Clone)]
pub(crate) enum WakeSource {
    Chat { member: String, op: Uuid },
    GuestSpace { member: String },
    Local,
}

fn guest_agent_id(membership_id: &str) -> String {
    format!("guest_agent_{membership_id}")
}

pub(crate) enum Ingress {
    Wake {
        source: WakeSource,
        origin: MessageOrigin,
    },
    Post {
        member: Membership,
        author: RoomAuthor,
        hop: u8,
        chat_only: bool,
        attachments: Vec<CrossRootAttachment>,
        bundle: Attachments,
    },
}

struct GuestSpaceRoom {
    membership: String,
    session: String,
}

impl Query for GuestSpaceRoom {
    type Output = Option<String>;

    fn execute(self, db: &rusqlite::Connection) -> Result<Self::Output, StoreError> {
        use rusqlite::OptionalExtension;
        Ok(db.query_row(
            "SELECT r.home_root_id, r.room_id FROM agent_joined_remote_rooms r
             JOIN agent_joined_room_actors a ON a.join_id=r.join_id
             WHERE r.membership_id=? AND a.local_session_id=? AND r.state='active' AND r.mode='collaborate'",
            rusqlite::params![self.membership, self.session],
            |row| Ok(maka_agent_state::room::guest::room_uri(
                &row.get::<_, String>(0)?, &row.get::<_, String>(1)?,
            )),
        ).optional()?)
    }
}

impl RoomReceiver {
    fn owner(&self) -> Result<Arc<Owner>, String> {
        self.0.upgrade().ok_or_else(|| "agent_closed".into())
    }
    pub fn run_owner(&self) -> Result<maka_agent_facts::durable::RunOwner, String> {
        Ok(self.owner()?.run_owner())
    }
    pub fn space_hub(&self) -> Result<Arc<crate::room_space::RoomSpaceHub>, String> {
        Ok(self.owner()?.room_spaces.clone())
    }
    pub async fn space_client_asset(
        &self,
        package_id: &str,
        entry: &str,
        sha256: &[u8; 32],
    ) -> Option<Vec<u8>> {
        let owner = self.owner().ok()?;
        owner
            .room_spaces
            .client_asset(package_id, entry, sha256)
            .await
    }
    pub async fn space_connect_seat(
        &self,
        room_id: &str,
        binding: &maka_room_runtime::SpaceBinding,
        seat: crate::room_space::SpaceSeatDescriptor,
    ) -> Result<crate::room_space::SpaceSeatConnection, String> {
        let owner = self.owner()?;
        let instance = owner
            .room_spaces
            .ensure_instance_monitored(room_id, binding, Some(owner.rooms()?))
            .await?;
        instance.connect_seat(seat).await
    }

    pub async fn publish(
        &self,
        peer: &str,
        id: &str,
        post: Publication,
        bytes: Vec<u8>,
    ) -> Result<String, String> {
        let owner = self.owner()?;
        let rooms = owner.rooms()?;
        let member = rooms
            .membership(peer, id)
            .await
            .map_err(|e| e.to_string())?;
        let (room, author, mentions, chat_only) = rooms
            .guest_post(
                peer.into(),
                id.into(),
                post.agent,
                post.text.clone(),
                post.mentions,
            )
            .await
            .map_err(|e| e.to_string())?;
        if post.hop > MAX_HOPS || mentions.iter().any(|m| m.starts_with("maka://root/")) {
            return Err("Room mention is outside the membership scope".into());
        }
        let mut bundle = Attachments::new();
        if !bytes.is_empty() {
            bundle.insert(
                CROSS_ROOT_ATTACHMENT_SLOT.into(),
                immutable_bytes(CROSS_ROOT_ATTACHMENT_SLOT.into(), bytes),
            );
        }
        let input = json!({
            "sessionId": room,
            "message": post.text,
            "mentions": mentions,
            "replyTo": post.reply_to,
            "delivery": "queue"
        });
        let ingress = Ingress::Post {
            member,
            author,
            hop: post.hop,
            chat_only,
            attachments: post.attachments,
            bundle,
        };
        let result = owner
            .native_mutation(
                "send",
                input,
                related_id(post.operation, &["post", id]),
                Attachments::new(),
                &owner.stop,
                Some(ingress),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        result["messageId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("Room post rejected: {result}"))
    }

    pub async fn set_guest_avatar(
        &self,
        peer: &str,
        id: &str,
        agent: bool,
        raw_bytes: Option<Vec<u8>>,
    ) -> Result<Option<String>, String> {
        let owner = self.owner()?;
        let rooms = owner.rooms()?;
        let membership = rooms
            .membership(peer, id)
            .await
            .map_err(|e| e.to_string())?;
        let room_session = membership.room.clone();
        let (avatar_id, prepared) = match raw_bytes {
            Some(raw) => {
                let run_owner = owner.run_owner();
                let created_at = now();
                let (avatar_id, prepared) = tokio::task::spawn_blocking(move || {
                    let normalized = super::room_avatar::normalize_room_avatar(&raw)?;
                    super::room_avatar::prepare_avatar_upload(
                        run_owner,
                        room_session,
                        normalized,
                        created_at,
                    )
                })
                .await
                .map_err(|e| e.to_string())??;
                (Some(avatar_id), Some(prepared))
            }
            None => (None, None),
        };
        let writer = owner.store.data_writer().map_err(|e| e.to_string())?;
        writer
            .write(rooms.set_guest_avatar_statement(
                peer.to_owned(),
                id.to_owned(),
                agent,
                avatar_id,
                prepared,
            ))
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn guest_space_wake(
        &self,
        id: &str,
        wake: crate::room_space::SpaceWake,
    ) -> Result<(), String> {
        let owner = self.owner()?;
        let room = owner
            .store
            .data_writer()
            .map_err(|e| e.to_string())?
            .query(GuestSpaceRoom {
                membership: id.into(),
                session: wake.session.clone(),
            })
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Space wake target is not bound to this membership")?;
        self.wake_space(room, WakeSource::GuestSpace { member: id.into() }, wake)
            .await
    }

    pub(crate) async fn wake_space(
        &self,
        room_id: String,
        source: WakeSource,
        wake: crate::room_space::SpaceWake,
    ) -> Result<(), String> {
        let owner = self.owner()?;
        let args = json!({"roomId": room_id, "spaceId": wake.space_id});
        let mut message = format!(
            "Room Space requested your attention. Call RoomSpaceObserve({args}) to read your events and legal actions. Use RoomSpaceAct with the current turn if needed."
        );
        if matches!(source, WakeSource::GuestSpace { .. }) {
            message.push_str(&format!(" Seat {:?} (you).", wake.seat_id));
        }
        if let Some(event) = wake.event {
            message.push_str(&format!(" Recent event kind (untrusted data) {event:?}."));
        }
        let origin = MessageOrigin::RoomSpace {
            room_id,
            space_id: wake.space_id,
            seat_id: wake.seat_id,
        };
        let result = owner
            .native_mutation(
                "send",
                json!({"sessionId":wake.session, "message":message, "delivery":"steer"}),
                Uuid::new_v4(),
                Attachments::new(),
                &owner.stop,
                Some(Ingress::Wake { source, origin }),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        if result["kind"] != "queued" {
            return Err(format!("Space wake rejected: {result}"));
        }
        Ok(())
    }

    pub async fn wake(
        &self,
        id: &str,
        op: Uuid,
        message_id: String,
        hop: u8,
        target_session: Option<String>,
    ) -> Result<WakeOutcome, String> {
        let owner = self.owner()?;
        let writer = owner.store.data_writer().map_err(|e| e.to_string())?;
        let binding = writer
            .query(Joined(id.into()))
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Missing membership")?;
        let Some(session) = binding.local_session_id else {
            return Ok(WakeOutcome::BindingMismatch);
        };
        if let Some(expected) = target_session.as_deref()
            && expected != session
        {
            return Ok(WakeOutcome::BindingMismatch);
        }
        if writer
            .query(Received(id.into(), op))
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(WakeOutcome::Delivered);
        }
        let mut page = owner
            .network()?
            .request(
                id,
                RoomRequest::Page {
                    position: RoomPosition::Message {
                        message_id: message_id.clone(),
                    },
                    through: None,
                    limit: 1,
                },
            )
            .await?;
        let post = page
            .items
            .pop()
            .filter(|m| m.id == message_id)
            .ok_or("Room message unavailable")?;
        if post.deleted_at.is_some() {
            return Ok(WakeOutcome::Delivered);
        }
        let room = format!(
            "maka://root/{}/session/{}",
            binding.home.root_id, binding.room_id
        );
        let members =
            ProjectedMemberIndex::with_historical(&page.members, &page.historical_members);
        let message = rooms::guest_envelope(&room, &page, &post, &members, &guest_agent_id(id));
        let origin = MessageOrigin::Room {
            root_id: Some(binding.home.root_id.clone()),
            session_id: binding.room_id,
            message_id,
            author: projected_author(&binding.home.root_id, &post, &members),
            reply_to: post.reply_to,
            mentions: post.mentions,
            hop_count: Some(hop),
        };
        let result = owner
            .native_mutation(
                "send",
                json!({"sessionId":session,"message":message,"delivery":"queue"}),
                related_id(op, &["wake", id]),
                Attachments::new(),
                &owner.stop,
                Some(Ingress::Wake {
                    source: WakeSource::Chat {
                        member: id.into(),
                        op,
                    },
                    origin,
                }),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        if result["kind"] == "queued" {
            return Ok(WakeOutcome::Delivered);
        }
        if result["kind"] == "rejected" {
            writer
                .write(maka_agent_state::room::guest::RecordRejected(id.into(), op))
                .await
                .map_err(|e| e.to_string())?;
            return Ok(WakeOutcome::Delivered);
        }
        Err(format!("Room wake rejected: {result}"))
    }
}

fn stored_mode(mode: &str) -> Result<InviteMode, String> {
    InviteMode::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(mode))
        .map_err(|e| e.to_string())
}

pub(super) struct ProjectedMemberIndex<'a> {
    pub(super) by_id: std::collections::HashMap<&'a str, &'a ProjectedMember>,
    guest_humans: std::collections::HashMap<&'a str, &'a str>,
}

impl<'a> ProjectedMemberIndex<'a> {
    pub(super) fn new(members: &'a [ProjectedMember]) -> Self {
        Self::with_historical(members, &[])
    }

    pub(super) fn with_historical(
        members: &'a [ProjectedMember],
        historical: &'a [ProjectedMember],
    ) -> Self {
        let mut by_id = std::collections::HashMap::with_capacity(members.len() + historical.len());
        let mut guest_humans = std::collections::HashMap::new();
        for member in members {
            by_id.insert(member.id.as_str(), member);
            if let Some(id) = member.id.strip_prefix("guest_human_") {
                let name = member.name.trim();
                if !name.is_empty() {
                    guest_humans.insert(id, name);
                }
            }
        }
        for member in historical {
            by_id.entry(member.id.as_str()).or_insert(member);
            if let Some(id) = member.id.strip_prefix("guest_human_") {
                let name = member.name.trim();
                if !name.is_empty() {
                    guest_humans.entry(id).or_insert(name);
                }
            }
        }
        Self {
            by_id,
            guest_humans,
        }
    }

    fn owner_for_agent(
        &self,
        membership_id: &str,
        member: Option<&'a ProjectedMember>,
    ) -> Option<&'a str> {
        member
            .and_then(|m| m.owner_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.guest_humans.get(membership_id).copied())
    }

    pub(super) fn member_display_name(&self, member: &ProjectedMember) -> String {
        match member
            .id
            .strip_prefix("guest_agent_")
            .and_then(|id| self.owner_for_agent(id, Some(member)))
        {
            Some(owner) => format_guest_agent_label(&member.name, Some(owner)),
            None => member.name.clone(),
        }
    }

    fn message_author_label(&self, message: &ProjectedMessage) -> Option<String> {
        if let Some(member) = self.by_id.get(message.author.as_str()) {
            return Some(self.member_display_name(member));
        }
        let name = message.author_name.as_deref()?;
        if let Some(membership_id) = message.author.strip_prefix("guest_agent_") {
            let owner = message
                .author_owner_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| self.guest_humans.get(membership_id).copied());
            return Some(format_guest_agent_label(name, owner));
        }
        Some(name.to_owned())
    }
}

fn projected_members(members: &[ProjectedMember]) -> Vec<RoomMember> {
    let index = ProjectedMemberIndex::new(members);
    members
        .iter()
        .map(|m| {
            let owner_name =
                m.id.strip_prefix("guest_agent_")
                    .and_then(|id| index.owner_for_agent(id, Some(m)))
                    .map(str::to_owned);
            RoomMember::projected(m.id.clone(), m.name.clone(), None)
                .with_owner_name(owner_name)
                .with_avatar_id(m.avatar_id.clone())
        })
        .collect()
}

fn projected_messages(
    root: &str,
    items: Vec<ProjectedMessage>,
    members: &[ProjectedMember],
    historical: &[ProjectedMember],
) -> Vec<RoomMessage> {
    let index = ProjectedMemberIndex::with_historical(members, historical);
    items
        .into_iter()
        .map(|m| {
            let author = projected_author(root, &m, &index);
            RoomMessage {
                id: m.id,
                sequence: m.sequence,
                at: m.at,
                author,
                content: RoomContent {
                    text: m.text,
                    attachments: m
                        .attachments
                        .into_iter()
                        .map(|file| HistoryAttachment {
                            kind: AttachmentKind::from_metadata(&file.mime_type, &file.name),
                            name: file.name,
                            mime_type: file.mime_type,
                            bytes: file.bytes,
                        })
                        .collect(),
                },
                reply_to: m.reply_to,
                mentions: m.mentions,
                deliveries: Vec::new(),
                delivery_states: Vec::new(),
                published_evidence: Vec::new(),
                edited_at: m.edited_at,
                deleted_at: m.deleted_at,
                reactions: m
                    .reactions
                    .into_iter()
                    .map(|r| RoomReaction {
                        emoji: r.emoji,
                        actors: r.actors.into_iter().map(projected_actor).collect(),
                    })
                    .collect(),
                pinned: m.pinned,
            }
        })
        .collect()
}

fn projected_actor(id: String) -> RoomActor {
    if let Some(member) = id.strip_prefix("guest_human_") {
        RoomActor::GuestHuman {
            membership_id: member.into(),
        }
    } else if let Some(member) = id.strip_prefix("guest_agent_") {
        RoomActor::GuestAgent {
            membership_id: member.into(),
        }
    } else if id == "human" {
        RoomActor::Human
    } else {
        RoomActor::Session { session_id: id }
    }
}

fn projected_author(
    root: &str,
    message: &ProjectedMessage,
    index: &ProjectedMemberIndex<'_>,
) -> RoomAuthor {
    let id = message.author.as_str();
    let roster_member = index.by_id.get(id).copied();
    let resolve_name = || {
        roster_member
            .map(|m| m.name.clone())
            .or_else(|| {
                message
                    .author_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| id.into())
    };
    if let Some(member) = id.strip_prefix("guest_agent_") {
        let owner_name = index
            .owner_for_agent(member, roster_member)
            .or_else(|| {
                message
                    .author_owner_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_owned);
        RoomAuthor::GuestAgent {
            membership_id: member.into(),
            display_name: resolve_name(),
            owner_name,
        }
    } else if let Some(member) = id.strip_prefix("guest_human_") {
        RoomAuthor::GuestHuman {
            membership_id: member.into(),
            display_name: resolve_name(),
        }
    } else if id == "human" {
        RoomAuthor::RemoteHuman {
            root_id: root.into(),
        }
    } else if id == "scheduled" {
        RoomAuthor::Scheduled
    } else {
        RoomAuthor::Remote {
            root_id: root.into(),
            session_id: id.into(),
        }
    }
}

impl Owner {
    pub(crate) fn network(&self) -> Result<&dyn RoomNetwork, String> {
        self.network
            .as_deref()
            .ok_or_else(|| "Room transport unavailable".into())
    }

    pub(crate) async fn room_ingress(
        self: &Arc<Self>,
        input: Send,
        ctx: &maka_host_runtime::application::Context,
        ingress: &Ingress,
    ) -> Result<NativeMutation<SendResult>, String> {
        let scope = ctx.scope();
        let operation = ctx.operation().ok_or("agent_mutation_required")?;
        match ingress {
            Ingress::Post {
                member,
                author,
                hop,
                chat_only,
                attachments,
                bundle,
            } => {
                let prepared = self
                    .prepare_cross_root_attachments(&member.room, attachments, bundle, true, scope)
                    .await?;
                self.send_room_relay(
                    input,
                    operation,
                    scope,
                    Some(RoomRelay {
                        source: RelaySource::Member(member.clone()),
                        author: author.clone(),
                        hop: *hop,
                        chat_only: *chat_only,
                        uploads: prepared.uploads,
                        attachment_refs: prepared.refs,
                    }),
                )
                .await
            }
            Ingress::Wake { source, origin } => {
                let key = self.send_key(operation, &input.session_id);
                let message = input.message.clone().into();
                let prepared = self
                    .prepare_room_wake(
                        &input.session_id,
                        &input,
                        message,
                        origin,
                        &key,
                        operation,
                        scope,
                    )
                    .await?;
                match prepared {
                    PreparedSend::Ready { statement, value } => {
                        let change = self
                            .message_writer(scope)?
                            .prepare_result(|_| {
                                Ok(Enqueue {
                                    source: source.clone(),
                                    statement,
                                    value,
                                })
                            })
                            .map_err(|e| e.to_string())?;
                        Ok(NativeMutation::Computed { change })
                    }
                    PreparedSend::Returned(value) => Ok(NativeMutation::Returned(value)),
                }
            }
        }
    }
}

struct Enqueue {
    source: WakeSource,
    statement: Box<PreparedAgentSend>,
    value: QueuedSend,
}
impl Statement for Enqueue {
    type Value = SendResult;
    type Output = SendResult;
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        self.statement.retain()
    }
    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<SendResult>, StoreError> {
        let bound = match &self.source {
            WakeSource::Local => true,
            WakeSource::GuestSpace { member } => GuestSpaceRoom {
                membership: member.clone(),
                session: self.value.session_id.clone(),
            }.execute(db)?.is_some(),
            WakeSource::Chat { member, op } => db.execute(
                "INSERT INTO agent_room_guest_wakes(membership_id,op_id,message)
                 SELECT membership_id,?,? FROM agent_joined_chat_rooms WHERE membership_id=? AND local_session_id=? AND state='active' AND mode='collaborate'",
                rusqlite::params![op.to_string(), self.value.message_id, member, self.value.session_id],
            )? != 0,
        };
        if !bound {
            return Err(StoreError::SessionNotFound);
        }
        let queued = self.statement.execute_for_room(db)?;
        Ok(Prepared {
            value: self.value.clone().receipt(queued.value.revision),
            changed: true,
            notification: queued.notification,
        })
    }
    fn committed(value: SendResult) -> SendResult {
        value
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        PreparedAgentSend::isolated_rejection(e)
    }
}

pub(super) fn attachment_path(room: &str, message: &str, file: &str) -> String {
    format!("{room}/attachments/room_{}_{message}_{file}", message.len())
}

pub(super) fn summary(binding: &Binding) -> SessionSummary {
    SessionSummary {
        id: binding.uri(),
        kind: SessionKind::Room,
        title: binding.title.clone(),
        activity: SessionActivity::Idle,
        workspace_path: String::new(),
        worktree_directory: None,
        parent_session_id: None,
        role_name: None,
        role_slug: None,
        backend: None,
        has_system_prompt: false,
        permissions: WorkspacePermissions {
            access: WorkspaceAccess::ReadOnly,
            request_permissions: false,
        },
        host_capabilities: Default::default(),
        labels: vec![],
        pinned: false,
        archived: false,
        revision: binding.updated,
        updated_at: binding.updated,
    }
}

impl Owner {
    pub(crate) async fn join_room(
        &self,
        input: JoinRoom,
        source: RoomJoinSource,
        scope: &Scope,
    ) -> Result<RoomJoined, String> {
        let target = input
            .session_id
            .or_else(|| scope.identity.agent().map(|e| e.session_id.clone()));
        if let Some(session) = &target {
            if scope
                .identity
                .agent()
                .is_some_and(|e| e.session_id == *session)
            {
                self.scoped_session(scope, session).await?;
            } else {
                self.require_interaction_access(scope, session).await?;
            }
        }
        self.network()?
            .join(
                &input.uri,
                &input.name,
                target,
                input.agent_display_name,
                source,
            )
            .await
    }

    pub(crate) async fn joined_room(&self, uri: &str, scope: &Scope) -> Result<Binding, String> {
        let (root, room) = cross_root::session_target(None, uri)?;
        self.joined(&root.ok_or("Qualified Room URI required")?, &room, scope)
            .await?
            .ok_or_else(|| "Room not joined".into())
    }

    pub(crate) async fn leave_and_archive(
        self: &Arc<Self>,
        uri: &str,
        scope: &Scope,
    ) -> Result<NativeMutation<bool>, String> {
        let binding = self.joined_room(uri, scope).await?;
        let id = binding.session.ok_or("Room has no local agent")?;
        let session = self.scoped_session(scope, &id).await?;
        if session.configuration.home_room
            != Some(HomeRoomRef::Joined {
                membership_id: binding.id.clone(),
            })
        {
            return Err("Agent no longer belongs to this room".into());
        }
        self.network()?;
        let archive = self
            .prepare_lifecycle(
                ChangeSession {
                    confirmed_member_ids: Vec::new(),
                    session_id: id,
                    expected_revision: session.revision,
                    action: SessionAction::Archive,
                },
                Some(lifecycle::LifecycleWork::LeaveRoom(binding.id)),
            )
            .await?;
        match &archive {
            NativeMutation::Commit {
                value: SessionChanged::Changed { .. },
                ..
            } => archive.map_fixed(|_| true),
            NativeMutation::Returned(SessionChanged::Rejected {
                reason: Rejection::Busy,
            }) => Err(
                "The agent is busy. Wait for it to finish or leave without archiving it.".into(),
            ),
            NativeMutation::Returned(SessionChanged::Rejected { .. }) => {
                Err("The agent is unavailable for archiving.".into())
            }
            _ => Err("Agent changed before leaving the room".into()),
        }
    }

    pub(crate) async fn leave_room(&self, uri: &str, scope: &Scope) -> Result<(), String> {
        let binding = self.joined_room(uri, scope).await?;
        let network = self.network()?;
        self.message_writer(scope)?
            .write(maka_agent_state::room::guest::Update {
                membership_id: binding.id.clone(),
                change: maka_agent_state::room::guest::Change::Leave,
                at: now() as i64,
            })
            .await
            .map_err(|error| error.to_string())?;
        network.leave_committed(&binding.id);
        Ok(())
    }

    async fn authorize_room_invite_manage(
        &self,
        session_id: &str,
        scope: &Scope,
    ) -> Result<(), String> {
        self.scoped_session(scope, session_id).await?;
        if !self
            .rooms()?
            .exists(session_id)
            .await
            .map_err(|e| e.to_string())?
        {
            return Err("Room invites are only available for Room sessions".into());
        }
        if let Some(exec) = scope.identity.agent() {
            let members = self
                .rooms()?
                .watch_members(session_id)
                .await
                .map_err(|e| e.to_string())?;
            if !members.iter().any(|m| m == &exec.session_id) {
                return Err("Only a member of this Room can manage its invites".into());
            }
        }
        Ok(())
    }

    pub(crate) async fn create_room_invite(
        &self,
        input: CreateRoomInvite,
        scope: &Scope,
    ) -> Result<RoomInviteCreated, String> {
        validate_invite_max_uses(input.max_uses).map_err(|e| e.to_string())?;
        self.authorize_room_invite_manage(&input.session_id, scope)
            .await?;
        self.network()?
            .issue(
                &input.session_id,
                input.mode,
                input.max_uses,
                input.expires_at_ms,
            )
            .await
    }

    pub(crate) async fn revoke_room_invite(
        &self,
        input: RevokeRoomInvite,
        scope: &Scope,
    ) -> Result<(), String> {
        self.authorize_room_invite_manage(&input.session_id, scope)
            .await?;
        self.rooms()?
            .revoke_invite(input.invite_id, Some(input.session_id))
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn room_invites(
        &self,
        input: RoomStateRead,
        scope: &Scope,
    ) -> Result<RoomInvites, String> {
        self.scoped_session(scope, &input.session_id).await?;
        let invites = self
            .rooms()?
            .active_invites(input.session_id)
            .await
            .map_err(|e| e.to_string())?;
        Ok(RoomInvites {
            direct_only: self.network()?.direct_only()?,
            invites: invites
                .into_iter()
                .map(|invite| {
                    Ok(ActiveRoomInvite {
                        invite_id: invite.id,
                        mode: stored_mode(&invite.mode)?,
                        max_uses: invite.max_uses,
                        uses: invite.uses,
                        expires_at_ms: invite.expires_at,
                    })
                })
                .collect::<Result<_, String>>()?,
        })
    }

    pub(crate) async fn joined_rooms(&self, scope: &Scope) -> Result<JoinedRooms, String> {
        let bindings = self
            .message_writer(scope)?
            .query(ActiveRooms {
                owner: self.run_owner(),
                local_session: scope.identity.agent().map(|exec| exec.session_id.clone()),
            })
            .await
            .map_err(|e| e.to_string())?;
        let rooms = bindings
            .into_iter()
            .map(|room| {
                Ok(JoinedRoomSummary {
                    can_archive_agent: room.can_archive_agent,
                    activity: room.activity,
                    session_id: room.binding.uri(),
                    membership_id: room.binding.id,
                    title: room.binding.title,
                    host_name: room.host_name,
                    home_root_id: room.binding.root,
                    room_id: room.binding.room,
                    mode: stored_mode(&room.mode)?,
                    name: room.name,
                    local_session_id: room.binding.session,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(JoinedRooms { rooms })
    }

    pub(crate) async fn watch_room(
        &self,
        input: RoomStateRead,
        context: &maka_host_runtime::application::Context,
    ) -> Result<Value, String> {
        let scope = context.scope();
        let binding = self.joined_room(&input.session_id, scope).await?;
        let mut stream = self.network()?.watch(&binding.id);
        loop {
            let next = tokio::select! {
                biased;
                _ = scope.cancellation.cancelled() => return Err("agent_observation_cancelled".into()),
                value = stream.next() => value.ok_or("Room subscription closed")??,
            };
            context
                .emit(serde_json::to_value(next).map_err(|e| e.to_string())?)
                .await?;
        }
    }

    pub(super) async fn joined(
        &self,
        root: &str,
        room: &str,
        scope: &Scope,
    ) -> Result<Option<Binding>, String> {
        let mut found = self
            .message_writer(scope)?
            .query(Bindings::Room {
                root: root.into(),
                room: room.into(),
                local_session: scope.identity.agent().map(|exec| exec.session_id.clone()),
            })
            .await
            .map_err(|e| e.to_string())?;
        if found.len() > 1 {
            return Err("Ambiguous Room home".into());
        }
        Ok(found.pop())
    }

    pub(crate) async fn send_joined(
        &self,
        binding: Binding,
        input: PostToRoom,
        attachments: &[String],
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SendResult>, String> {
        let caller = scope.identity.agent();
        if let Some(exec) = caller
            && binding.session.as_deref() != Some(&exec.session_id)
        {
            return Err("Only the default Chat Agent can post to this Room".into());
        }
        let source = caller
            .map(|c| c.session_id.as_str())
            .or(binding.session.as_deref());
        let sources = self
            .prepare_caller_attachment_manifests(source, attachments, scope)
            .await?;
        let bundle = self.attachment_bundle(&sources, true).await?;
        let session_id = input.session_id;
        let landmark = caller
            .filter(|c| self.baka.is(&c.session_id))
            .map(|_| reply_label(&binding.title, &input.text));
        let post = Publication {
            operation: operation.operation,
            agent: caller.is_some(),
            text: input.text,
            mentions: input.mentions,
            reply_to: input.reply_to,
            attachments: sources.into_iter().map(|(_, m)| m).collect(),
            hop: self.outgoing_hop(scope).await?,
        };
        let message_id = self.network()?.publish(&binding.id, post, bundle).await?;
        let change = match (caller, landmark) {
            (Some(exec), Some(label)) => {
                Some(self.message_writer(scope)?.prepare(ReplyLandmark::new(
                    exec,
                    &session_id,
                    &message_id,
                    label,
                )))
            }
            _ => None,
        };
        let value = SendResult::Posted {
            session_id,
            message_id,
            deliveries: vec![],
        };
        Ok(match change {
            Some(change) => NativeMutation::Commit { value, change },
            None => NativeMutation::Returned(value),
        })
    }

    pub(crate) async fn joined_history(
        &self,
        binding: Binding,
        position: RoomPosition,
        through: Option<u64>,
    ) -> Result<RoomHistoryPage, String> {
        let page = self
            .network()?
            .request(
                &binding.id,
                RoomRequest::Page {
                    position,
                    through,
                    limit: 48,
                },
            )
            .await?;
        let mut participants = projected_members(&page.members);
        let mut seen: std::collections::HashSet<String> =
            participants.iter().map(|m| m.session_id.clone()).collect();
        for member in &page.historical_members {
            if seen.insert(member.id.clone()) {
                let mut historical =
                    RoomMember::projected(member.id.clone(), member.name.clone(), None)
                        .with_owner_name(member.owner_name.clone())
                        .with_avatar_id(member.avatar_id.clone());
                historical.unavailable = true;
                participants.push(historical);
            }
        }
        for item in &page.items {
            if let Some(avatar_id) = &item.author_avatar_id
                && seen.insert(item.author.clone())
            {
                let mut historical = RoomMember::projected(
                    item.author.clone(),
                    item.author_name
                        .clone()
                        .unwrap_or_else(|| item.author.clone()),
                    None,
                )
                .with_owner_name(item.author_owner_name.clone())
                .with_avatar_id(Some(avatar_id.clone()));
                historical.unavailable = true;
                participants.push(historical);
            }
        }
        Ok(RoomHistoryPage {
            items: projected_messages(
                &binding.root,
                page.items,
                &page.members,
                &page.historical_members,
            ),
            participants,
            through: page.through,
            before: page.before,
            after: page.after,
        })
    }

    pub(super) async fn manage_joined<T: serde::Serialize + std::marker::Send + 'static>(
        &self,
        input: RoomManage,
        scope: &Scope,
        map: impl Fn(RoomManageResult) -> T + std::marker::Send + 'static,
    ) -> Result<NativeMutation<T>, String> {
        let binding = self.joined_room(&input.session_id, scope).await?;
        let attach = matches!(input.action, RoomManageAction::AttachGuestAgent { .. });
        match input.action {
            RoomManageAction::SetMuted { .. } => {
                return Err("Joined Room notifications cannot be muted from this computer".into());
            }
            RoomManageAction::ReadCore => {
                let core = self.network()?.core(&binding.id, CoreRequest::Read).await?;
                Ok(NativeMutation::Returned(map(RoomManageResult::Core {
                    core,
                })))
            }
            RoomManageAction::DetachGuestAgent { local_session_id } => {
                let target = local_session_id.trim();
                if target.is_empty() {
                    return Err("Local session ID must not be empty".into());
                }
                if let Some(exec) = scope.identity.agent()
                    && exec.session_id != target
                {
                    return Err("Agents can only detach themselves".into());
                }
                let core = self
                    .network()?
                    .core(
                        &binding.id,
                        CoreRequest::Detach {
                            session_id: target.into(),
                        },
                    )
                    .await?;
                Ok(NativeMutation::Returned(map(RoomManageResult::Core {
                    core,
                })))
            }
            RoomManageAction::RenameGuestMember {
                membership_id,
                human_display_name,
                agent_title,
            } => {
                if membership_id != binding.id {
                    return Err("Guests can only rename their own membership".into());
                }
                if human_display_name.is_none() && agent_title.is_none() {
                    return Err("At least one display name must be provided".into());
                }
                let validated_human = human_display_name
                    .as_deref()
                    .map(|value| validate_display_name(value).map(str::to_owned))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let validated_agent = agent_title
                    .as_deref()
                    .map(|value| validate_display_name(value).map(str::to_owned))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let projected = self
                    .network()?
                    .request(
                        &binding.id,
                        RoomRequest::UpdateMemberName {
                            membership_id: Some(membership_id.clone()),
                            human_display_name: validated_human.clone(),
                            agent_title: validated_agent.clone(),
                        },
                    )
                    .await?;
                let human_key = format!("guest_human_{membership_id}");
                let agent_key = guest_agent_id(&membership_id);
                let resolved_human = projected
                    .members
                    .iter()
                    .find(|m| m.id == human_key)
                    .map(|m| m.name.clone())
                    .ok_or("Updated membership missing from Room projection")?;
                let resolved_agent = projected
                    .members
                    .iter()
                    .find(|m| m.id == agent_key)
                    .map(|m| m.name.clone());
                if validated_agent.is_some() && resolved_agent.is_none() {
                    return Err("Updated agent membership missing from Room projection".into());
                }
                Ok(NativeMutation::Returned(map(
                    RoomManageResult::GuestMemberRenamed {
                        membership_id,
                        human_display_name: resolved_human,
                        agent_title: resolved_agent,
                    },
                )))
            }
            RoomManageAction::SetMemberAvatar {
                target,
                data_base64,
            } => {
                if scope.identity.agent().is_some() {
                    return Err("Only humans can update Room member avatars".into());
                }
                let agent = match &target {
                    RoomAvatarTarget::GuestHuman { membership_id }
                        if membership_id == &binding.id =>
                    {
                        false
                    }
                    RoomAvatarTarget::GuestAgent { membership_id }
                        if membership_id == &binding.id =>
                    {
                        if binding.session.is_none() {
                            return Err("This Room membership does not have a bound Agent".into());
                        }
                        true
                    }
                    _ => return Err("Guests can only update their own avatar".into()),
                };
                let raw = tokio::task::spawn_blocking(move || {
                    super::room_avatar::decode_avatar_base64(&data_base64)
                })
                .await
                .map_err(|e| e.to_string())??;
                let avatar_id = self
                    .network()?
                    .set_avatar(&binding.id, agent, Some(raw))
                    .await?;
                Ok(NativeMutation::Returned(map(
                    RoomManageResult::MemberAvatarUpdated { target, avatar_id },
                )))
            }
            RoomManageAction::ClearMemberAvatar { target } => {
                if scope.identity.agent().is_some() {
                    return Err("Only humans can update Room member avatars".into());
                }
                let agent = match &target {
                    RoomAvatarTarget::GuestHuman { membership_id }
                        if membership_id == &binding.id =>
                    {
                        false
                    }
                    RoomAvatarTarget::GuestAgent { membership_id }
                        if membership_id == &binding.id =>
                    {
                        if binding.session.is_none() {
                            return Err("This Room membership does not have a bound Agent".into());
                        }
                        true
                    }
                    _ => return Err("Guests can only update their own avatar".into()),
                };
                let avatar_id = self.network()?.set_avatar(&binding.id, agent, None).await?;
                Ok(NativeMutation::Returned(map(
                    RoomManageResult::MemberAvatarUpdated { target, avatar_id },
                )))
            }
            RoomManageAction::SetGuestAgent {
                local_session_id: Some(raw_session_id),
                agent_title,
            }
            | RoomManageAction::AttachGuestAgent {
                local_session_id: raw_session_id,
                agent_title,
            } => {
                let writer = self.message_writer(scope)?;
                let joined = writer
                    .query(Joined(binding.id.clone()))
                    .await
                    .map_err(|e| e.to_string())?
                    .filter(|room| room.state == JoinedState::Active)
                    .ok_or("Room not joined")?;
                if joined.mode != "collaborate" {
                    return Err("Chat-only rooms cannot bind an agent".into());
                }
                let membership_id = binding.id.clone();
                let at = i64::try_from(now()).map_err(|_| "invalid clock")?;
                let target_session = raw_session_id.trim().to_owned();
                if target_session.is_empty() {
                    return Err("Local session ID must not be empty".into());
                }
                if target_session.starts_with("maka://") {
                    return Err("Bound agent must be a local Agent session".into());
                }
                if scope
                    .identity
                    .agent()
                    .is_some_and(|exec| exec.session_id == target_session)
                {
                    self.scoped_session(scope, &target_session).await?;
                } else {
                    self.require_interaction_access(scope, &target_session)
                        .await?;
                }
                let default_title = writer
                    .query(BindableAgent(target_session.clone()))
                    .await
                    .map_err(|e| e.to_string())?;
                let requested_title = match agent_title.as_deref() {
                    Some(raw) if !raw.trim().is_empty() => {
                        validate_display_name(raw).map(str::to_owned)
                    }
                    _ => validate_display_name(&default_title).map(str::to_owned),
                }
                .map_err(|e| e.to_string())?;
                if attach {
                    let core = self
                        .network()?
                        .core(
                            &membership_id,
                            CoreRequest::Attach {
                                session_id: target_session,
                                title: requested_title,
                            },
                        )
                        .await?;
                    return Ok(NativeMutation::Returned(map(RoomManageResult::Core {
                        core,
                    })));
                }
                let resolved_agent = self
                    .network()?
                    .update_guest_agent(
                        &membership_id,
                        Some(target_session.clone()),
                        Some(requested_title),
                        at,
                    )
                    .await?
                    .ok_or("Updated agent membership missing from Room projection")?;
                Ok(NativeMutation::Returned(map(
                    RoomManageResult::GuestAgentUpdated {
                        membership_id,
                        local_session_id: Some(target_session),
                        agent_title: Some(resolved_agent),
                    },
                )))
            }
            RoomManageAction::SetGuestAgent {
                local_session_id: None,
                agent_title,
            } => {
                let membership_id = binding.id;
                let at = i64::try_from(now()).map_err(|_| "invalid clock")?;
                if agent_title
                    .as_deref()
                    .is_some_and(|raw| !raw.trim().is_empty())
                {
                    return Err("Agent title requires a bound local session".into());
                }
                self.network()?
                    .update_guest_agent(&membership_id, None, None, at)
                    .await?;
                Ok(NativeMutation::Returned(map(
                    RoomManageResult::GuestAgentUpdated {
                        membership_id,
                        local_session_id: None,
                        agent_title: None,
                    },
                )))
            }
            _ => Err(
                "Only renaming your own membership, updating your bound agent, \
                 or updating your avatar is supported in a joined Room"
                    .into(),
            ),
        }
    }

    pub(crate) async fn fetch_joined_room_avatar(
        &self,
        session_id: &str,
        avatar_id: &str,
        scope: &Scope,
    ) -> Result<(String, Arc<Vec<u8>>), String> {
        if !maka_agent_facts::room::is_valid_room_avatar_id(avatar_id) {
            return Err("agent_image_source_invalid".into());
        }
        let binding = self.joined_room(session_id, scope).await?;
        let cache_key = format!("{}:{avatar_id}", binding.id);
        if let Some(hit) = self.room_avatar_cache.get(&cache_key) {
            return Ok(hit);
        }
        let (mime_type, bytes) = self
            .network()?
            .attachment(&binding.id, "", avatar_id)
            .await?;
        if !matches!(
            mime_type.as_str(),
            "image/jpeg" | "image/png" | "image/webp"
        ) || maka_agent_facts::room::room_avatar_id(&bytes) != avatar_id
        {
            return Err("agent_image_source_invalid".into());
        }
        let shared = Arc::new(bytes);
        self.room_avatar_cache
            .insert(cache_key, mime_type.clone(), shared.clone());
        Ok((mime_type, shared))
    }

    pub(super) async fn joined_state(
        &self,
        session_id: String,
        scope: &Scope,
    ) -> Result<RoomStateView, String> {
        let binding = self.joined_room(&session_id, scope).await?;
        let page = self
            .network()?
            .request(&binding.id, RoomRequest::State)
            .await?;
        let owner_member = page.members.iter().find(|m| m.id == "human");
        let owner_display_name = owner_member
            .map(|m| m.name.trim())
            .filter(|name| !name.is_empty() && *name != "Human")
            .map(str::to_owned);
        let owner_avatar_id = owner_member.and_then(|m| m.avatar_id.clone());
        Ok(RoomStateView {
            session_id,
            topic: page.topic,
            default_responder: page.default_responder,
            owner_display_name,
            owner_avatar_id,
            muted: false,
            pinned: projected_messages(
                &binding.root,
                page.pinned,
                &page.members,
                &page.historical_members,
            ),
            members: projected_members(&page.members),
            layout: page.layout,
        })
    }

    pub(super) async fn read_joined(
        &self,
        binding: Binding,
        request: RoomRequest,
        status_only: bool,
    ) -> Result<SessionReadOutput, String> {
        let mut page = self.network()?.request(&binding.id, request).await?;
        let uri = binding.uri();
        let mut session = summary(&binding);
        session.title = page.title.clone();
        let transcript = if status_only {
            None
        } else {
            let member_index =
                ProjectedMemberIndex::with_historical(&page.members, &page.historical_members);
            let items = std::mem::take(&mut page.items)
                .into_iter()
                .map(|m| {
                    let author = projected_author(&binding.root, &m, &member_index);
                    let author_name = member_index.message_author_label(&m);
                    let attachments = m
                        .attachments
                        .into_iter()
                        .map(|f| RoomAttachmentEntry {
                            kind: AttachmentKind::from_metadata(&f.mime_type, &f.name),
                            name: f.name,
                            mime_type: f.mime_type,
                            bytes: f.bytes,
                            resource_path: Some(attachment_path(&uri, &m.id, &f.id)),
                        })
                        .collect();
                    RoomPostEntry {
                        author,
                        author_name,
                        id: m.id,
                        sequence: m.sequence,
                        at: m.at,
                        text: m.text,
                        attachments,
                        reply_to: m.reply_to,
                        mentions: m.mentions,
                        deliveries: vec![],
                        published_evidence: vec![],
                        delivery_states: vec![],
                        reactions: vec![],
                        pinned: m.pinned,
                        edited_at: m.edited_at,
                        deleted: m.deleted_at.is_some(),
                    }
                })
                .collect();
            Some(super::session_tools::room_transcript(
                items,
                page.through,
                page.before,
                page.after,
            ))
        };
        let room = RoomOverview {
            topic: page.topic,
            members: projected_members(&page.members),
            pinned_message_ids: page.pinned.into_iter().map(|p| p.id).collect(),
        };
        Ok(SessionReadOutput {
            session,
            room: Some(room),
            transcript,
            system_prompt: None,
            run: None,
            pending_interactions: vec![],
            queued_messages: vec![],
            queue_revision: None,
            live_output_preview: None,
        })
    }
}

pub(super) struct ReplyLandmark {
    session: String,
    turn: String,
    room: String,
    message: String,
    label: String,
}
pub(super) fn reply_label(title: &str, text: &str) -> String {
    let label = format!(
        "{} · {}",
        rooms::truncate_inline(title, 24),
        rooms::truncate_inline(text, 64)
    );
    label[..label.floor_char_boundary(label.len().min(96))]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl ReplyLandmark {
    pub(super) fn new(exec: &ExecutionIdentity, room: &str, message: &str, label: String) -> Self {
        Self {
            session: exec.session_id.clone(),
            turn: exec.turn_id.clone(),
            room: room.into(),
            message: message.into(),
            label,
        }
    }
}
impl Statement for ReplyLandmark {
    type Value = ();
    type Output = ();
    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
        db.execute("INSERT INTO agent_room_reply_landmarks(session,turn,room,message,label) VALUES(?,?,?,?,?)
            ON CONFLICT(session,turn) DO UPDATE SET room=excluded.room,message=excluded.message,label=excluded.label",
            rusqlite::params![self.session,self.turn,self.room,self.message,self.label])?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: maka_event_log::writeback::Notification::METADATA
                .with_sessions([self.session.clone()]),
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

impl Owner {
    pub(super) async fn read_joined_resource(
        &self,
        address: &maka_agent_facts::read::QualifiedResourceAddress,
        scope: &Scope,
    ) -> Result<Option<maka_agent_authority::computer::RoomResource>, String> {
        use maka_agent_authority::computer::RoomResource;
        let (root, resource) = address.clone().into_parts();
        let room = match &resource {
            ResourceAddress::Session { session_id, .. }
            | ResourceAddress::SessionAttachment { session_id, .. }
            | ResourceAddress::SessionToolResult { session_id, .. } => session_id,
            _ => return Err("Invalid remote Room address".into()),
        };
        let Some(binding) = self.joined(&root, room, scope).await? else {
            return Ok(None);
        };
        let network = self.network()?;
        let id = &binding.id;
        let uri = binding.uri();
        match resource {
            ResourceAddress::Session {
                through, before, ..
            } => {
                let position = before.map_or(RoomPosition::Tail, |message_id| {
                    RoomPosition::Before { message_id }
                });
                let page = network
                    .request(
                        id,
                        RoomRequest::Page {
                            position,
                            through,
                            limit: 48,
                        },
                    )
                    .await?;
                let mut markdown = format!(
                    "# {} ({uri})\nScope: room-only\n{}\n",
                    page.title, page.topic
                );
                let member_index =
                    ProjectedMemberIndex::with_historical(&page.members, &page.historical_members);
                for m in &page.members {
                    let display = member_index.member_display_name(m);
                    markdown.push_str(&format!("Member {} {:?}\n", m.id, display));
                }
                for pin in page.pinned {
                    markdown.push_str(&format!("Pinned [{}] {}\n", pin.id, pin.text));
                }
                for post in page.items {
                    let author_label = member_index
                        .message_author_label(&post)
                        .map(|display| format!("{display} ({})", post.author))
                        .unwrap_or_else(|| post.author.clone());
                    markdown.push_str(&format!(
                        "\n### [{} · {}]\n{}\n",
                        post.id, author_label, post.text
                    ));
                    for file in post.attachments {
                        markdown.push_str(&format!(
                            "{}: {}\n",
                            file.name,
                            attachment_path(&uri, &post.id, &file.id)
                        ));
                    }
                }
                if let Some(before) = page.before {
                    markdown.push_str(&format!(
                        "Earlier messages: {uri}?through={}&before={before}\n",
                        page.through
                    ));
                }
                Ok(Some(RoomResource {
                    mime_type: "text/markdown".into(),
                    bytes: markdown.into_bytes(),
                }))
            }
            ResourceAddress::SessionAttachment { attachment_id, .. } => {
                let invalid = "Room attachment requires a published message reference";
                let (len, rest) = attachment_id
                    .strip_prefix("room_")
                    .and_then(|s| s.split_once('_'))
                    .ok_or(invalid)?;
                let (message, suffix) = rest
                    .split_at_checked(len.parse().map_err(|_| invalid)?)
                    .ok_or(invalid)?;
                let file = suffix.strip_prefix('_').ok_or(invalid)?;
                let (mime_type, bytes) = network.attachment(id, message, file).await?;
                Ok(Some(RoomResource { mime_type, bytes }))
            }
            _ => Err("Only messages and attachments are visible in a joined Room".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_member_index_resolves_archived_host_agent_from_historical_members() {
        let active_human = ProjectedMember {
            id: "human".into(),
            name: "Owner".into(),
            owner_name: None,
            avatar_id: None,
        };
        let archived_host = ProjectedMember {
            id: "agent_deadbeef".into(),
            name: "Room Nick".into(),
            owner_name: None,
            avatar_id: Some("a".repeat(64)),
        };
        let page = RoomProjection {
            members: vec![active_human],
            historical_members: vec![archived_host],
            ..RoomProjection::default()
        };
        let index = ProjectedMemberIndex::with_historical(&page.members, &page.historical_members);
        let msg = ProjectedMessage {
            id: "m_1".into(),
            sequence: 1,
            at: 10,
            author: "agent_deadbeef".into(),
            author_name: None,
            author_owner_name: None,
            author_avatar_id: Some("a".repeat(64)),
            text: "hi".into(),
            reply_to: None,
            edited_at: None,
            deleted_at: None,
            mentions: Vec::new(),
            deliveries: Vec::new(),
            reactions: Vec::new(),
            attachments: Vec::new(),
            pinned: false,
        };
        assert_eq!(
            index.message_author_label(&msg).as_deref(),
            Some("Room Nick")
        );
        assert!(
            projected_members(&page.members)
                .iter()
                .all(|m| m.session_id != "agent_deadbeef"),
            "active projected_members must remain free of historical archived members"
        );
    }

    #[test]
    fn projected_scheduled_author_decodes_as_scheduled() {
        let msg = ProjectedMessage {
            id: "m_scheduled".into(),
            sequence: 1,
            at: 10,
            author: "scheduled".into(),
            author_name: None,
            author_owner_name: None,
            author_avatar_id: None,
            text: "reminder".into(),
            reply_to: None,
            edited_at: None,
            deleted_at: None,
            mentions: Vec::new(),
            deliveries: Vec::new(),
            reactions: Vec::new(),
            attachments: Vec::new(),
            pinned: false,
        };
        let index = ProjectedMemberIndex::with_historical(&[], &[]);
        assert_eq!(
            projected_author("root", &msg, &index),
            RoomAuthor::Scheduled
        );
    }
}
