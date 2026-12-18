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
use maka_agent_api::contract::cross_root::{CrossRootAttachment, MAX_HOPS};
use maka_agent_facts::{
    attachment::AttachmentKind,
    read::ResourceAddress,
    room::{RoomAuthor, RoomMember, RoomPosition},
};
use maka_agent_state::room::{
    guest::{Binding, Bindings, Joined, Received},
    invite::Membership,
    projection::{RoomProjection, RoomRequest},
};
use maka_capabilities::call::{Attachments, Scope, immutable_bytes};
use maka_event_log::{
    StoreError,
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

pub trait RoomNetwork: std::marker::Send + Sync {
    fn bind(&self, receiver: RoomReceiver);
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
    fn join<'a>(
        &'a self,
        uri: &'a str,
        name: &'a str,
        session: Option<String>,
    ) -> BoxFuture<'a, Result<String, String>>;
    fn leave<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn issue<'a>(
        &'a self,
        room: &'a str,
        mode: InviteMode,
        max_uses: u32,
        expires: u64,
    ) -> BoxFuture<'a, Result<(String, String), String>>;
}

#[derive(Clone)]
pub struct RoomReceiver(pub(super) Weak<Owner>);

pub(crate) enum Ingress {
    Wake {
        member: String,
        op: Uuid,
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

impl RoomReceiver {
    fn owner(&self) -> Result<Arc<Owner>, String> {
        self.0.upgrade().ok_or_else(|| "agent_closed".into())
    }
    pub fn run_owner(&self) -> Result<maka_agent_facts::durable::RunOwner, String> {
        Ok(self.owner()?.run_owner())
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

    pub async fn wake(
        &self,
        id: &str,
        op: Uuid,
        message_id: String,
        hop: u8,
    ) -> Result<(), String> {
        let owner = self.owner()?;
        let writer = owner.store.data_writer().map_err(|e| e.to_string())?;
        let binding = writer
            .query(Joined(id.into()))
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Missing membership")?;
        let session = binding.local_session_id.ok_or("Room has no bound agent")?;
        if writer
            .query(Received(id.into(), op))
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(());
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
            return Ok(());
        }
        let room = format!(
            "maka://root/{}/session/{}",
            binding.home.root_id, binding.room_id
        );
        let message = rooms::guest_envelope(&room, &page, &post);
        let origin = MessageOrigin::Room {
            root_id: Some(binding.home.root_id.clone()),
            session_id: binding.room_id,
            message_id,
            author: projected_author(&binding.home.root_id, &post.author, &page),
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
                    member: id.into(),
                    op,
                    origin,
                }),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        if result["kind"] == "queued" {
            return Ok(());
        }
        if result["kind"] == "rejected" {
            writer
                .write(maka_agent_state::room::guest::RecordRejected(id.into(), op))
                .await
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        Err(format!("Room wake rejected: {result}"))
    }
}

fn projected_author(root: &str, id: &str, page: &RoomProjection) -> RoomAuthor {
    let name = || {
        page.members
            .iter()
            .find(|m| m.id == id)
            .map_or_else(|| id.into(), |m| m.name.clone())
    };
    if let Some(member) = id.strip_prefix("guest_agent_") {
        RoomAuthor::GuestAgent {
            membership_id: member.into(),
            display_name: name(),
        }
    } else if let Some(member) = id.strip_prefix("guest_human_") {
        RoomAuthor::GuestHuman {
            membership_id: member.into(),
            display_name: name(),
        }
    } else if id == "human" {
        RoomAuthor::RemoteHuman {
            root_id: root.into(),
        }
    } else {
        RoomAuthor::Remote {
            root_id: root.into(),
            session_id: id.into(),
        }
    }
}

impl Owner {
    pub(super) fn network(&self) -> Result<&dyn RoomNetwork, String> {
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
            Ingress::Wake { member, op, origin } => {
                let key = self.send_key(operation, &input.session_id);
                let message = input.message.clone().into();
                let prepared = self
                    .prepare_agent_send(
                        input,
                        message,
                        Some(origin.clone()),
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
                                    member: member.clone(),
                                    op: *op,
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
    member: String,
    op: Uuid,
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
        let inserted = db.execute(
            "INSERT INTO agent_room_guest_wakes(membership_id,op_id,message)
            SELECT membership_id,?,? FROM agent_joined_remote_rooms WHERE membership_id=? AND local_session_id=? AND state='active' AND mode='collaborate'",
            rusqlite::params![self.op.to_string(), self.value.message_id, self.member, self.value.session_id],
        )?;
        if inserted == 0 {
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
            })
            .await
            .map_err(|e| e.to_string())?;
        if found.len() > 1 {
            return Err("Ambiguous Room home".into());
        }
        let Some(binding) = found.pop() else {
            return Ok(None);
        };
        if let Some(exec) = scope.identity.agent()
            && binding.session.as_deref() != Some(&exec.session_id)
        {
            return Err("Room is not bound to this Agent".into());
        }
        Ok(Some(binding))
    }

    pub(super) async fn send_joined(
        &self,
        binding: Binding,
        input: SessionSendInput,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SendResult>, String> {
        if input.backend.is_some() || input.expected_run_id.is_some() {
            return Err("Room posts have no backend or run".into());
        }
        let caller = scope.identity.agent();
        let source = caller
            .map(|c| c.session_id.as_str())
            .or(binding.session.as_deref());
        let sources = self
            .prepare_caller_attachment_manifests(source, &input.attachments, scope)
            .await?;
        let bundle = self.attachment_bundle(&sources, true).await?;
        let session_id = binding.uri();
        let landmark = caller
            .filter(|c| self.bot.is(&c.session_id))
            .map(|_| reply_label(&binding.title, &input.message));
        let post = Publication {
            operation: operation.operation,
            agent: caller.is_some(),
            text: input.message,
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
            let items = std::mem::take(&mut page.items)
                .into_iter()
                .map(|m| {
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
                        author: projected_author(&binding.root, &m.author, &page),
                        author_name: page
                            .members
                            .iter()
                            .find(|a| a.id == m.author)
                            .map(|a| a.name.clone()),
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
            members: page
                .members
                .into_iter()
                .map(|m| RoomMember::projected(m.id, m.name, None))
                .collect(),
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
                for m in page.members {
                    markdown.push_str(&format!("Member {} {:?}\n", m.id, m.name));
                }
                for pin in page.pinned {
                    markdown.push_str(&format!("Pinned [{}] {}\n", pin.id, pin.text));
                }
                for post in page.items {
                    markdown.push_str(&format!(
                        "\n### [{} · {}]\n{}\n",
                        post.id, post.author, post.text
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
